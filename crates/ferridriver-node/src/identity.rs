//! One JS object per browser, context, page, frame, dialog, request and
//! response, as Playwright's channel owners give:
//! `page.mainFrame() === page.frames()[0]`, the `Page` a frame reports is the
//! one whose listeners and mouse state the caller set up, and the request of a
//! `requestfinished` is the one its `request` event brought. Bindings return [`PageObject`] / [`FrameObject`] /
//! [`DialogObject`]; the lookup runs when the value crosses into JS,
//! which is also where an async method's result lands.
//!
//! Like Playwright's client, which keeps an object until the server
//! disposes it, the cache holds each object strongly until its page
//! closes or its frame detaches. A weak hold is not an option: upgrading
//! one whose object was collected but not yet finalized fails inside
//! napi, and napi-rs aborts the process on it.

use std::cell::RefCell;
use std::mem::ManuallyDrop;

use napi::bindgen_prelude::{JavaScriptClassExt, Reference, ToNapiValue, TypeName, ValueType};
use napi::{Env, sys};

use crate::android::{AndroidDevice, AndroidWebView};
use crate::browser::Browser;
use crate::context::BrowserContext;
use crate::dialog::Dialog;
use crate::frame::Frame;
use crate::network::{Request, Response, WebSocket};
use crate::page::Page;
use crate::worker::Worker;

/// Closed dialogs kept so a late `dialogclosed` hands over the same
/// object the `dialog` event did.
const MAX_CLOSED_DIALOGS: usize = 16;

/// Requests, and responses, kept past the event that brought them. Nothing
/// says when script is done with one, so the oldest go, as Playwright's
/// server disposes of its oldest dispatchers.
const MAX_EXCHANGES: usize = 1000;

/// Entries are released only through [`Cache::retain`], on the JS thread.
/// `ManuallyDrop` keeps thread teardown from releasing them after the
/// environment is gone, which napi reports as a failure.
struct Cache<K, T: 'static> {
  entries: Vec<(K, ManuallyDrop<Reference<T>>)>,
}

impl<K, T: 'static> Cache<K, T> {
  const fn new() -> Self {
    Self { entries: Vec::new() }
  }

  fn find(&self, env: Env, is_it: impl Fn(&K) -> bool) -> napi::Result<Option<Reference<T>>> {
    match self.entries.iter().find(|(k, _)| is_it(k)) {
      Some((_, reference)) => Reference::clone(reference, env).map(Some),
      None => Ok(None),
    }
  }

  fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
    let mut i = 0;
    while i < self.entries.len() {
      if keep(&self.entries[i].0) {
        i += 1;
      } else {
        let (_, reference) = self.entries.remove(i);
        drop(ManuallyDrop::into_inner(reference));
      }
    }
  }

  fn keep_newest(&mut self, count: usize) {
    while self.entries.len() > count {
      drop(ManuallyDrop::into_inner(self.entries.remove(0).1));
    }
  }

  fn insert(&mut self, env: Env, key: K, reference: &Reference<T>) -> napi::Result<()> {
    self.entries.push((key, ManuallyDrop::new(reference.clone(env)?)));
    Ok(())
  }
}

thread_local! {
  static BROWSERS: RefCell<Cache<ferridriver::Browser, Browser>> = const { RefCell::new(Cache::new()) };
  static REQUESTS: RefCell<Cache<ferridriver::network::Request, Request>> = const { RefCell::new(Cache::new()) };
  static RESPONSES: RefCell<Cache<ferridriver::network::Response, Response>> = const { RefCell::new(Cache::new()) };
  static SOCKETS: RefCell<Cache<ferridriver::network::WebSocket, WebSocket>> = const { RefCell::new(Cache::new()) };
  static CONTEXTS: RefCell<Cache<ferridriver::BrowserContext, BrowserContext>> = const { RefCell::new(Cache::new()) };
  static PAGES: RefCell<Cache<ferridriver::Page, Page>> = const { RefCell::new(Cache::new()) };
  static FRAMES: RefCell<Cache<ferridriver::Frame, Frame>> = const { RefCell::new(Cache::new()) };
  static DIALOGS: RefCell<Cache<ferridriver::dialog::Dialog, Dialog>> = const { RefCell::new(Cache::new()) };
  static WORKERS: RefCell<Cache<ferridriver::worker::Worker, Worker>> = const { RefCell::new(Cache::new()) };
  static ANDROID_DEVICES: RefCell<Cache<ferridriver::android::AndroidDevice, AndroidDevice>> =
    const { RefCell::new(Cache::new()) };
  static ANDROID_WEB_VIEWS: RefCell<Cache<ferridriver::android::AndroidWebView, AndroidWebView>> =
    const { RefCell::new(Cache::new()) };
}

/// A page on its way to JS, as the object that already stands for it.
pub struct PageObject(pub ferridriver::Page);

/// A context on its way to JS, as the object that already stands for it.
pub struct ContextObject(pub ferridriver::BrowserContext);

#[expect(unsafe_code, reason = "napi-rs declares ToNapiValue::to_napi_value unsafe")]
impl ToNapiValue for ContextObject {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
    let js_env = Env::from_raw(env);
    let found = CONTEXTS.with(|contexts| contexts.borrow().find(js_env, |context| *context == val.0))?;
    let reference = if let Some(reference) = found {
      reference
    } else {
      let reference = BrowserContext::wrap(val.0.clone()).into_reference(js_env)?;
      CONTEXTS.with(|contexts| {
        let mut contexts = contexts.borrow_mut();
        contexts.retain(|context| !context.is_closed());
        contexts.insert(js_env, val.0, &reference)
      })?;
      reference
    };
    // SAFETY: `env` is the live environment napi-rs handed this conversion,
    // and `reference` was cloned or created against it on this thread.
    unsafe { Reference::to_napi_value(env, reference) }
  }
}

impl TypeName for ContextObject {
  fn type_name() -> &'static str {
    "BrowserContext"
  }

  fn value_type() -> ValueType {
    ValueType::Object
  }
}

/// A frame on its way to JS, as the object that already stands for it.
pub struct FrameObject(pub ferridriver::Frame);

/// A dialog on its way to JS: the same object for its `dialog` and
/// `dialogclosed` events.
pub struct DialogObject(pub ferridriver::dialog::Dialog);

#[expect(unsafe_code, reason = "napi-rs declares ToNapiValue::to_napi_value unsafe")]
impl ToNapiValue for PageObject {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
    let js_env = Env::from_raw(env);
    let key = val.0.backend_page_id();
    let found = PAGES.with(|pages| pages.borrow().find(js_env, |p| p.backend_page_id() == key))?;
    let reference = if let Some(reference) = found {
      reference
    } else {
      let reference = Page::wrap(val.0.clone()).into_reference(js_env)?;
      PAGES.with(|pages| {
        let mut pages = pages.borrow_mut();
        pages.retain(|page| !page.is_closed());
        pages.insert(js_env, val.0, &reference)
      })?;
      reference
    };
    // SAFETY: `env` is the live environment napi-rs handed this conversion,
    // and `reference` was cloned or created against it on this thread.
    unsafe { Reference::to_napi_value(env, reference) }
  }
}

/// A device on its way to JS: `android.devices()` hands out the same
/// object for a device until it is closed.
#[derive(Clone)]
pub struct AndroidDeviceObject(pub ferridriver::android::AndroidDevice);

#[expect(unsafe_code, reason = "napi-rs declares ToNapiValue::to_napi_value unsafe")]
impl ToNapiValue for AndroidDeviceObject {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
    let js_env = Env::from_raw(env);
    let found = ANDROID_DEVICES.with(|devices| devices.borrow().find(js_env, |device| *device == val.0))?;
    let reference = if let Some(reference) = found {
      reference
    } else {
      let reference = AndroidDevice::from_core(val.0.clone()).into_reference(js_env)?;
      ANDROID_DEVICES.with(|devices| {
        let mut devices = devices.borrow_mut();
        devices.retain(|device| !device.is_closed());
        devices.insert(js_env, val.0, &reference)
      })?;
      reference
    };
    // SAFETY: `env` is the live environment napi-rs handed this conversion,
    // and `reference` was cloned or created against it on this thread.
    unsafe { Reference::to_napi_value(env, reference) }
  }
}

/// A web view on its way to JS: the same object each time a device
/// lists, finds or announces it.
#[derive(Clone)]
pub struct AndroidWebViewObject(pub ferridriver::android::AndroidWebView);

#[expect(unsafe_code, reason = "napi-rs declares ToNapiValue::to_napi_value unsafe")]
impl ToNapiValue for AndroidWebViewObject {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
    let js_env = Env::from_raw(env);
    let found = ANDROID_WEB_VIEWS.with(|views| views.borrow().find(js_env, |view| *view == val.0))?;
    let reference = if let Some(reference) = found {
      reference
    } else {
      let reference = AndroidWebView::from_core(val.0.clone()).into_reference(js_env)?;
      ANDROID_WEB_VIEWS.with(|views| {
        let mut views = views.borrow_mut();
        views.retain(|view| !view.is_closed());
        views.insert(js_env, val.0, &reference)
      })?;
      reference
    };
    // SAFETY: `env` is the live environment napi-rs handed this conversion,
    // and `reference` was cloned or created against it on this thread.
    unsafe { Reference::to_napi_value(env, reference) }
  }
}

impl TypeName for AndroidWebViewObject {
  fn type_name() -> &'static str {
    "AndroidWebView"
  }

  fn value_type() -> ValueType {
    ValueType::Object
  }
}

impl TypeName for AndroidDeviceObject {
  fn type_name() -> &'static str {
    "AndroidDevice"
  }

  fn value_type() -> ValueType {
    ValueType::Object
  }
}

#[expect(unsafe_code, reason = "napi-rs declares ToNapiValue::to_napi_value unsafe")]
impl ToNapiValue for FrameObject {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
    let js_env = Env::from_raw(env);
    let page_key = val.0.page().backend_page_id();
    let found = FRAMES.with(|frames| {
      frames.borrow().find(js_env, |f| {
        f.id() == val.0.id() && f.page().backend_page_id() == page_key
      })
    })?;
    let reference = if let Some(reference) = found {
      reference
    } else {
      let reference = Frame::wrap(val.0.clone()).into_reference(js_env)?;
      FRAMES.with(|frames| {
        let mut frames = frames.borrow_mut();
        frames.retain(|frame| !frame.is_detached() && !frame.page().is_closed());
        frames.insert(js_env, val.0, &reference)
      })?;
      reference
    };
    // SAFETY: `env` is the live environment napi-rs handed this conversion,
    // and `reference` was cloned or created against it on this thread.
    unsafe { Reference::to_napi_value(env, reference) }
  }
}

#[expect(unsafe_code, reason = "napi-rs declares ToNapiValue::to_napi_value unsafe")]
impl ToNapiValue for DialogObject {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
    let js_env = Env::from_raw(env);
    let found = DIALOGS.with(|dialogs| dialogs.borrow().find(js_env, |d| d.is_same(&val.0)))?;
    let reference = if let Some(reference) = found {
      reference
    } else {
      let reference = Dialog::from_core(val.0.clone()).into_reference(js_env)?;
      DIALOGS.with(|dialogs| {
        let mut dialogs = dialogs.borrow_mut();
        let mut closed = dialogs.entries.iter().filter(|(d, _)| d.is_closed()).count();
        dialogs.retain(|dialog| {
          if closed > MAX_CLOSED_DIALOGS && dialog.is_closed() {
            closed -= 1;
            return false;
          }
          true
        });
        dialogs.insert(js_env, val.0, &reference)
      })?;
      reference
    };
    // SAFETY: `env` is the live environment napi-rs handed this conversion,
    // and `reference` was cloned or created against it on this thread.
    unsafe { Reference::to_napi_value(env, reference) }
  }
}

impl TypeName for DialogObject {
  fn type_name() -> &'static str {
    "Dialog"
  }

  fn value_type() -> ValueType {
    ValueType::Object
  }
}

impl TypeName for PageObject {
  fn type_name() -> &'static str {
    "Page"
  }

  fn value_type() -> ValueType {
    ValueType::Object
  }
}

impl TypeName for FrameObject {
  fn type_name() -> &'static str {
    "Frame"
  }

  fn value_type() -> ValueType {
    ValueType::Object
  }
}

/// A worker on its way to JS: the same object for its `worker` event,
/// every `page.workers()` and its `close` wait.
pub struct WorkerObject(pub ferridriver::worker::Worker);

#[expect(unsafe_code, reason = "napi-rs declares ToNapiValue::to_napi_value unsafe")]
impl ToNapiValue for WorkerObject {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
    let js_env = Env::from_raw(env);
    let found = WORKERS.with(|workers| workers.borrow().find(js_env, |w| w.is_same(&val.0)))?;
    let reference = if let Some(reference) = found {
      reference
    } else {
      let reference = Worker::from_core(val.0.clone()).into_reference(js_env)?;
      WORKERS.with(|workers| {
        let mut workers = workers.borrow_mut();
        workers.retain(|worker| !worker.is_closed());
        workers.insert(js_env, val.0, &reference)
      })?;
      reference
    };
    // SAFETY: `env` is the live environment napi-rs handed this conversion,
    // and `reference` was cloned or created against it on this thread.
    unsafe { Reference::to_napi_value(env, reference) }
  }
}

impl TypeName for WorkerObject {
  fn type_name() -> &'static str {
    "Worker"
  }

  fn value_type() -> ValueType {
    ValueType::Object
  }
}

type Known<K, T> = std::thread::LocalKey<RefCell<Cache<K, T>>>;

/// The object that stands for `key`, made by `wrap` on first sight, when
/// `release` also gets to let go of others.
fn known_object<K: Clone + PartialEq, T: JavaScriptClassExt>(
  env: sys::napi_env,
  known: &'static Known<K, T>,
  key: &K,
  wrap: impl FnOnce() -> T,
  release: impl FnOnce(&mut Cache<K, T>),
) -> napi::Result<Reference<T>> {
  let env = Env::from_raw(env);
  if let Some(reference) = known.with(|known| known.borrow().find(env, |candidate| candidate == key))? {
    return Ok(reference);
  }
  let reference = wrap().into_reference(env)?;
  known.with(|known| {
    let mut known = known.borrow_mut();
    release(&mut known);
    known.insert(env, key.clone(), &reference)
  })?;
  Ok(reference)
}

macro_rules! object_type {
  ($object:ty, $name:literal, |$value:ident, $env:ident| $reference:expr) => {
    #[expect(unsafe_code, reason = "napi-rs declares ToNapiValue::to_napi_value unsafe")]
    impl ToNapiValue for $object {
      unsafe fn to_napi_value($env: sys::napi_env, $value: Self) -> napi::Result<sys::napi_value> {
        let reference = $reference?;
        // SAFETY: `env` is the live environment napi-rs handed this
        // conversion, and `reference` was cloned or created against it on
        // this thread.
        unsafe { Reference::to_napi_value($env, reference) }
      }
    }

    impl TypeName for $object {
      fn type_name() -> &'static str {
        $name
      }

      fn value_type() -> ValueType {
        ValueType::Object
      }
    }
  };
}

/// A browser on its way to JS, as the object that already stands for it.
pub struct BrowserObject(pub ferridriver::Browser);

object_type!(BrowserObject, "Browser", |val, env| known_object(
  env,
  &BROWSERS,
  &val.0,
  || Browser::wrap(val.0.clone()),
  |known| known.retain(ferridriver::Browser::is_connected),
));

/// A request on its way to JS, as the object that already stands for it.
pub struct RequestObject {
  pub request: ferridriver::network::Request,
  pub page: Option<ferridriver::Page>,
}

impl RequestObject {
  pub(crate) fn of_page(request: ferridriver::network::Request, page: ferridriver::Page) -> Self {
    Self {
      request,
      page: Some(page),
    }
  }
}

object_type!(RequestObject, "Request", |val, env| known_object(
  env,
  &REQUESTS,
  &val.request,
  || Request::from_core(val.request.clone(), val.page),
  |known| known.keep_newest(MAX_EXCHANGES - 1),
));

/// A response on its way to JS, as the object that already stands for it.
pub struct ResponseObject {
  pub response: ferridriver::network::Response,
  pub page: Option<ferridriver::Page>,
}

impl ResponseObject {
  pub(crate) fn of_page(response: ferridriver::network::Response, page: ferridriver::Page) -> Self {
    Self {
      response,
      page: Some(page),
    }
  }
}

object_type!(ResponseObject, "Response", |val, env| known_object(
  env,
  &RESPONSES,
  &val.response,
  || Response::from_core(val.response.clone(), val.page),
  |known| known.keep_newest(MAX_EXCHANGES - 1),
));

/// A socket on its way to JS: the same object for its `websocket` event and
/// its `close`.
pub struct SocketObject(pub ferridriver::network::WebSocket);

object_type!(SocketObject, "WebSocket", |val, env| known_object(
  env,
  &SOCKETS,
  &val.0,
  || WebSocket::from_core(val.0.clone()),
  |known| known.retain(|socket| !socket.is_closed()),
));
