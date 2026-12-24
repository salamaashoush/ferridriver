//! Page event registration, wait helpers, and URL/predicate matchers.

use std::pin::Pin;
use std::sync::Arc;

use napi::Result;
use napi::bindgen_prelude::{JsObjectValue as _, JsValue as _};
use napi_derive::napi;

use ferridriver::events::EventWait;

use crate::error::IntoNapi;

use super::Page;

/// The live object a page event carries to its listener / waiter —
/// Playwright's per-event `PageEventsMap` union materialised as a
/// 10-way `Either`. `frameattached` / `framedetached` / `framenavigated`
/// deliver a live `Frame`; `load` / `domcontentloaded` / `close`
/// deliver the `Page` itself; `pageerror` a native `Error`; everything
/// else its lifecycle class. Shared by `page.on` / `page.once`
/// (threadsafe-function dispatch) and `page.waitForEvent`.
pub(crate) type PageWaitForEventResult = napi::bindgen_prelude::Either11<
  crate::identity::RequestObject,
  crate::identity::ResponseObject,
  crate::identity::SocketObject,
  crate::identity::DialogObject,
  crate::file_chooser::FileChooser,
  crate::download::Download,
  crate::console_message::ConsoleMessage,
  crate::web_error::JsErrorValue,
  crate::identity::FrameObject,
  crate::identity::PageObject,
  crate::identity::WorkerObject,
>;

/// Lift a core [`PageEvent`] into the live-object union listeners
/// receive. Mirrors Playwright's listener argument per event type.
fn live_event_arg(page: &ferridriver::Page, ev: ferridriver::events::PageEvent) -> PageWaitForEventResult {
  use ferridriver::events::PageEvent;
  use napi::bindgen_prelude::Either11;
  match ev {
    PageEvent::Request(r) | PageEvent::RequestFinished(r) | PageEvent::RequestFailed(r) => {
      Either11::A(crate::identity::RequestObject::of_page(r, page.clone()))
    },
    PageEvent::Response(r) => Either11::B(crate::identity::ResponseObject::of_page(r, page.clone())),
    PageEvent::WebSocket(ws) => Either11::C(crate::identity::SocketObject(ws)),
    PageEvent::Dialog(d) | PageEvent::DialogClosed(d) => Either11::D(crate::identity::DialogObject(d)),
    PageEvent::FileChooser(fc) => Either11::E(crate::file_chooser::FileChooser::from_core(fc)),
    PageEvent::Download(d) => Either11::F(crate::download::Download::from_core(d)),
    PageEvent::Console(msg) => Either11::G(crate::console_message::ConsoleMessage::from_core(msg)),
    // Playwright's `'pageerror'` listener receives a native JS `Error`;
    // `JsErrorValue::to_napi_value` constructs one on the JS thread.
    PageEvent::PageError(err) => Either11::H(crate::web_error::JsErrorValue::from_details(err.error())),
    PageEvent::FrameAttached(info)
    | PageEvent::FrameNavigated(info)
    | PageEvent::FrameNavigatedWithinDocument(info) => {
      Either11::I(crate::identity::FrameObject(page.frame_for_id(&info.frame_id)))
    },
    PageEvent::FrameDetached { frame_id } => Either11::I(crate::identity::FrameObject(page.frame_for_id(&frame_id))),
    PageEvent::Load | PageEvent::DomContentLoaded | PageEvent::Close | PageEvent::Crash => {
      Either11::J(crate::identity::PageObject(page.clone()))
    },
    PageEvent::Popup(popup) => Either11::J(crate::identity::PageObject(popup)),
    PageEvent::Worker(worker) => Either11::K(crate::identity::WorkerObject(worker)),
  }
}

/// High-level page API, mirrors Playwright's Page interface.
/// Predicate return: a `(req|res|url) => boolean | Promise<boolean>`
/// function resolves to either arm.
pub(crate) type PredReturn = napi::Either<bool, napi::bindgen_prelude::Promise<bool>>;

/// Return type of an `addLocatorHandler` handler: `void | Promise<void>`.
/// The registry awaits the promise arm before continuing the original action.
pub(crate) type LocatorHandlerReturn = napi::Either<(), napi::bindgen_prelude::Promise<()>>;

/// Options for `page.addLocatorHandler(locator, handler, options?)`.
/// Mirrors Playwright `{ times?: number, noWaitAfter?: boolean }`.
#[napi(object)]
pub struct AddLocatorHandlerOptions {
  pub times: Option<u32>,
  pub no_wait_after: Option<bool>,
}

/// Carries a URL string into JS as a real `URL` instance — the
/// `route(predicate)` predicate receives `(url: URL)`. The conversion
/// runs on the JS thread (same `ToNapiValue`-builds-an-object trick as
/// `web_error::JsErrorValue`), so no borrowed handle escapes a
/// threadsafe-function arg transform.
pub struct JsUrl(String);

impl JsUrl {
  pub(crate) fn new(url: String) -> Self {
    Self(url)
  }
}

#[expect(unsafe_code, reason = "napi-rs declares ToNapiValue::to_napi_value unsafe")]
impl napi::bindgen_prelude::ToNapiValue for JsUrl {
  unsafe fn to_napi_value(raw_env: napi::sys::napi_env, val: Self) -> napi::Result<napi::sys::napi_value> {
    let env = napi::Env::from_raw(raw_env);
    let url_ctor = env
      .get_global()?
      .get_named_property_unchecked::<napi::bindgen_prelude::Function<'_, napi::JsString<'_>, ()>>("URL")?;
    let s = env.create_string(&val.0)?;
    let instance = url_ctor.new_instance(s)?;
    Ok(instance.raw())
  }
}

/// A URL matcher captured synchronously but built inside the returned
/// `AsyncBlock`, so an invalid glob/regex rejects the JS promise
/// instead of throwing synchronously (Playwright `route` returns a
/// `Promise`).
pub(crate) enum MatcherSpec {
  Glob(String),
  Regex { source: String, flags: Option<String> },
}

impl MatcherSpec {
  pub(crate) fn build(self) -> Result<ferridriver::url_matcher::UrlMatcher> {
    match self {
      Self::Glob(g) => ferridriver::url_matcher::UrlMatcher::glob(g).map_err(crate::error::to_napi),
      Self::Regex { source, flags } => {
        ferridriver::url_matcher::UrlMatcher::regex_from_source(&source, flags.as_deref().unwrap_or(""))
          .map_err(crate::error::to_napi)
      },
    }
  }
}

/// `waitForURL`'s `url`: a glob, a `RegExp`, or a `(url: URL) => boolean |
/// Promise<boolean>` that is called back on the JS thread for each URL.
pub(crate) type UrlArg<'a> = napi::bindgen_prelude::Either3<
  String,
  crate::types::JsRegExpLike,
  napi::bindgen_prelude::Function<'a, JsUrl, PredReturn>,
>;

pub(crate) fn url_condition(url: UrlArg<'_>) -> Result<ferridriver::url_matcher::UrlCondition> {
  use napi::bindgen_prelude::Either3;
  let predicate = match url {
    Either3::A(glob) => return Ok(crate::types::string_or_regex_to_rust(napi::Either::A(glob))?.into()),
    Either3::B(regex) => return Ok(crate::types::string_or_regex_to_rust(napi::Either::B(regex))?.into()),
    Either3::C(predicate) => predicate,
  };
  let predicate = Arc::new(
    predicate
      .build_threadsafe_function::<JsUrl>()
      .callee_handled::<false>()
      .weak::<false>()
      .max_queue_size::<0>()
      .build()?,
  );
  Ok(ferridriver::url_matcher::UrlCondition::predicate(move |url| {
    let predicate = Arc::clone(&predicate);
    async move {
      let rejected = |e: napi::Error| ferridriver::FerriError::backend(e.reason);
      match predicate.call_async_catch(JsUrl::new(url)).await.map_err(rejected)? {
        napi::Either::A(matched) => Ok(matched),
        napi::Either::B(promise) => promise.await.map_err(rejected),
      }
    }
  }))
}

/// Resolve a predicate's `boolean | Promise<boolean>` return.
pub(crate) async fn resolve_pred(r: PredReturn) -> bool {
  match r {
    napi::Either::A(b) => b,
    napi::Either::B(p) => p.await.unwrap_or(false),
  }
}

type PredTsfn<A> = napi::threadsafe_function::ThreadsafeFunction<A, PredReturn, A, napi::Status, false, false, 0>;

fn predicate_tsfn<A>(predicate: &napi::bindgen_prelude::Function<'_, A, PredReturn>) -> Result<PredTsfn<A>>
where
  A: napi::bindgen_prelude::JsValuesTupleIntoVec + 'static,
{
  predicate
    .build_threadsafe_function::<A>()
    .callee_handled::<false>()
    .weak::<false>()
    .max_queue_size::<0>()
    .build()
}

/// Ask a wait's predicate about `arg`. What it throws or rejects with is what
/// the wait rejects with.
async fn accepts<A>(predicate: &PredTsfn<A>, arg: A) -> Result<bool>
where
  A: napi::bindgen_prelude::JsValuesTupleIntoVec + Send + 'static,
{
  match predicate.call_async_catch(arg).await? {
    napi::Either::A(accepted) => Ok(accepted),
    napi::Either::B(promise) => promise.await,
  }
}

/// `optionsOrPredicate` of a `waitForEvent`: a bare timeout in milliseconds, a
/// predicate, or a `{ predicate?, timeout?, signal? }` bag.
pub(crate) type WaitOptionsArg<'a, A> = Option<
  napi::bindgen_prelude::Either3<
    f64,
    napi::bindgen_prelude::Function<'a, A, PredReturn>,
    napi::bindgen_prelude::Object<'a>,
  >,
>;

pub(crate) struct WaitOptions<A: napi::bindgen_prelude::JsValuesTupleIntoVec + 'static> {
  timeout: Option<u64>,
  signal: Option<ferridriver::abort::AbortSignal>,
  predicate: Option<PredTsfn<A>>,
}

impl<A> WaitOptions<A>
where
  A: napi::bindgen_prelude::JsValuesTupleIntoVec + Send + 'static,
{
  pub(crate) fn parse(options: WaitOptionsArg<'_, A>) -> Result<Self> {
    use napi::bindgen_prelude::{Either3, Function};
    let mut wait = Self {
      timeout: None,
      signal: None,
      predicate: None,
    };
    match options {
      None => {},
      Some(Either3::A(timeout)) => wait.timeout = Some(crate::types::f64_to_u64(timeout)),
      Some(Either3::B(predicate)) => wait.predicate = Some(predicate_tsfn(&predicate)?),
      Some(Either3::C(bag)) => {
        wait.timeout = bag.get::<f64>("timeout")?.map(crate::types::f64_to_u64);
        wait.signal = crate::abort::take(&mut Some(bag.get::<crate::abort::Signal>("signal")?));
        let predicate = bag.get::<Function<'_, A, PredReturn>>("predicate")?;
        wait.predicate = predicate.as_ref().map(predicate_tsfn).transpose()?;
      },
    }
    Ok(wait)
  }

  /// What `wait` brings, as `show` hands it to the predicate and to the
  /// caller.
  pub(crate) fn first<E, T>(
    self,
    wait: EventWait<E, T>,
    show: impl Fn(T) -> A,
  ) -> Pin<Box<impl Future<Output = Result<A>>>>
  where
    E: ferridriver::EmitterEvent,
    T: Clone + Send + 'static,
  {
    Box::pin(async move {
      let wait = match self.timeout {
        Some(timeout) => wait.timeout(timeout),
        None => wait,
      };
      let show = &show;
      crate::abort::race(self.signal, async move {
        let Some(predicate) = self.predicate else {
          return Ok(show(wait.await.into_napi()?));
        };
        let predicate = &predicate;
        let found = wait.first_accepted(|event| async move {
          let accepted = accepts(predicate, show(event.clone())).await?;
          Ok::<_, napi::Error>(accepted.then_some(event))
        });
        Ok(show(found.await.into_napi()??))
      })
      .await
    })
  }
}

/// `options` of `waitForRequest` and `waitForResponse`: Playwright's bag, or a
/// bare timeout in milliseconds.
pub(crate) type WaitTimeout = Option<napi::Either<f64, crate::types::TimeoutOptions>>;

/// `waitForRequest` / `waitForResponse`: the first thing `wait` brings that
/// the URL matcher or the predicate takes.
pub(super) fn wait_for_exchange<T, A>(
  page: &ferridriver::Page,
  env: napi::Env,
  wait: EventWait<ferridriver::events::PageEvent, T>,
  url: napi::bindgen_prelude::Either3<
    String,
    crate::types::JsRegExpLike,
    napi::bindgen_prelude::Function<'_, A, PredReturn>,
  >,
  options: WaitTimeout,
  url_of: fn(&T) -> &str,
  lift: fn(T, ferridriver::Page) -> A,
) -> Result<napi::bindgen_prelude::AsyncBlock<A>>
where
  T: Clone + Send + Sync + 'static,
  A: napi::bindgen_prelude::JsValuesTupleIntoVec + napi::bindgen_prelude::ToNapiValue + Send + 'static,
{
  use napi::bindgen_prelude::Either3;
  let (timeout, signal) = match options {
    Some(napi::Either::A(timeout)) => (Some(timeout), None),
    Some(napi::Either::B(bag)) => (bag.timeout, crate::abort::take(&mut Some(bag.signal))),
    None => (None, None),
  };
  let mut options = WaitOptions {
    timeout: timeout.map(crate::types::f64_to_u64),
    signal,
    predicate: None,
  };
  let matcher = match url {
    Either3::A(glob) => Some(MatcherSpec::Glob(glob)),
    Either3::B(regex) => Some(MatcherSpec::Regex {
      source: regex.source,
      flags: regex.flags,
    }),
    Either3::C(predicate) => {
      options.predicate = Some(predicate_tsfn(&predicate)?);
      None
    },
  };
  let page = page.clone();
  napi::bindgen_prelude::AsyncBlockBuilder::new(async move {
    let wait = match matcher.map(MatcherSpec::build).transpose()? {
      Some(matcher) => wait.matching(move |found| matcher.matches(url_of(found))),
      None => wait,
    };
    options.first(wait, |found| lift(found, page.clone())).await
  })
  .build(&env)
}

impl Page {
  /// Shared body of `on` / `once`: build the threadsafe dispatch, keep
  /// a `FunctionRef` for `off(event, listener)` identity matching, and
  /// register on the core emitter (which filters by event name).
  pub(super) fn register_listener(
    &self,
    event: &str,
    listener: &napi::bindgen_prelude::Function<'_, PageWaitForEventResult, ()>,
    once: bool,
    front: bool,
  ) -> Result<()> {
    let fn_ref = listener.create_ref()?;
    let tsfn = listener
      .build_threadsafe_function()
      .callee_handled::<false>()
      .weak::<true>()
      .max_queue_size::<0>()
      .build()?;
    let page = self.inner.clone();
    let callback = move |ev: ferridriver::events::PageEvent| {
      tsfn.call(
        live_event_arg(&page, ev),
        napi::threadsafe_function::ThreadsafeFunctionCallMode::NonBlocking,
      );
    };
    let id = match (once, front) {
      (false, false) => self.inner.on(event, callback),
      (true, false) => self.inner.once(event, callback),
      (false, true) => self.inner.prepend_listener(event, callback),
      (true, true) => self.inner.prepend_once_listener(event, callback),
    };
    self.listener_regs.record(event, id.0, fn_ref);
    Ok(())
  }
}

#[napi]
impl Page {
  // ── Events (waitForEvent / waitForResponse) ─────────────────────────

  /// Wait for a specific event. Playwright API:
  /// `page.waitForEvent(event, optionsOrPredicate?)` — the second
  /// argument is a predicate function, a `{ predicate?, timeout? }`
  /// bag, or (ferridriver extension) a bare timeout in ms. Resolves to
  /// the same live object the matching `page.on` listener would receive
  /// (`ConsoleMessage` / `Request` / `Response` / `WebSocket` /
  /// `Dialog` / `FileChooser` / `Download` / `Frame` / `Page`, native
  /// `Error` for `'pageerror'`) — matches Playwright's `PageEventsMap`.
  /// The predicate receives that live object and the wait resolves on
  /// the first event for which it returns truthy.
  #[napi(
    ts_args_type = "event: 'console' | 'request' | 'response' | 'requestfinished' | 'requestfailed' | 'websocket' | 'dialog' | 'dialogclosed' | 'filechooser' | 'download' | 'frameattached' | 'framedetached' | 'framenavigated' | 'load' | 'domcontentloaded' | 'close' | 'crash' | 'pageerror' | 'popup' | 'worker', optionsOrPredicate?: number | ((data: ConsoleMessage | Request | Response | WebSocket | Dialog | FileChooser | Download | Frame | Page | Error) => boolean | Promise<boolean>) | { predicate?: (data: ConsoleMessage | Request | Response | WebSocket | Dialog | FileChooser | Download | Frame | Page | Error) => boolean | Promise<boolean>; timeout?: number; signal?: AbortSignal }",
    ts_return_type = "Promise<Request | Response | WebSocket | Dialog | FileChooser | Download | ConsoleMessage | Error | Frame | Page | Worker>"
  )]
  pub fn wait_for_event(
    &self,
    env: napi::Env,
    event: String,
    options_or_predicate: WaitOptionsArg<'_, PageWaitForEventResult>,
  ) -> Result<napi::bindgen_prelude::AsyncBlock<PageWaitForEventResult>> {
    let page = self.inner.clone();
    let mut event = event;
    event.make_ascii_lowercase();
    // Listening from the call, before the promise is returned.
    let wait = page.wait_for_event(event);
    let options = WaitOptions::parse(options_or_predicate)?;
    napi::bindgen_prelude::AsyncBlockBuilder::new(async move {
      options.first(wait, |event| live_event_arg(&page, event)).await
    })
    .build(&env)
  }

  /// Wait for a network response matching a URL pattern.
  /// Playwright API: `page.waitForResponse(urlOrPredicate)`.
  /// `url` accepts a glob string or a native JS `RegExp`.
  /// Returns the live `Response` object (Playwright parity).
  ///
  /// Listener registration is synchronous: the broadcast receiver is
  /// acquired before the JS `Promise` is constructed, so a follow-up
  /// `page.evaluate("fetch(...)")` on the JS caller side cannot race
  /// past the listener and fire the matching response before we are
  /// subscribed. Without this, an `async fn` boundary would defer the
  /// subscribe to the first poll of the future — which under heavy
  /// parallel load (bun's parallel runner) can land after the
  /// triggering event has already flown. Mirrors
  /// `helper.waitForEvent` in
  /// `packages/playwright-core/src/server/helper.ts`.
  #[napi(
    ts_args_type = "urlOrPredicate: string | RegExp | ((response: Response) => boolean | Promise<boolean>), options?: number | { timeout?: number; signal?: AbortSignal }",
    ts_return_type = "Promise<Response>"
  )]
  pub fn wait_for_response(
    &self,
    env: napi::Env,
    url: napi::bindgen_prelude::Either3<
      String,
      crate::types::JsRegExpLike,
      napi::bindgen_prelude::Function<'_, crate::identity::ResponseObject, PredReturn>,
    >,
    options: WaitTimeout,
  ) -> Result<napi::bindgen_prelude::AsyncBlock<crate::identity::ResponseObject>> {
    wait_for_exchange(
      &self.inner,
      env,
      self.inner.wait_for_event(ferridriver::event::Response),
      url,
      options,
      ferridriver::network::Response::url,
      crate::identity::ResponseObject::of_page,
    )
  }
}
