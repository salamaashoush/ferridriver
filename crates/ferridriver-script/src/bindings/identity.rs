//! One JS object per context, page and frame, as Playwright's channel owners
//! give: `page.mainFrame() === page.frames()[0]`, and `frame.page()` is
//! the page the frame came from. Every binding that hands a page or a
//! frame to script goes through here.

use std::cell::RefCell;

use ferridriver::{BrowserContext, Frame, Page};
use rquickjs::{Class, Ctx, JsLifetime, Persistent};

use crate::bindings::android::AndroidDeviceJs;
use crate::bindings::context::BrowserContextJs;
use crate::bindings::dialog::DialogJs;
use crate::bindings::frame::FrameJs;
use crate::bindings::page::PageJs;

#[derive(Default)]
struct Wrappers {
  contexts: Vec<(BrowserContext, Persistent<Class<'static, BrowserContextJs>>)>,
  pages: Vec<(Page, Persistent<Class<'static, PageJs>>)>,
  frames: Vec<(Frame, Persistent<Class<'static, FrameJs>>)>,
  dialogs: Vec<(ferridriver::dialog::Dialog, Persistent<Class<'static, DialogJs>>)>,
  workers: Vec<(
    ferridriver::worker::Worker,
    Persistent<Class<'static, crate::bindings::worker::WorkerJs>>,
  )>,
  android_devices: Vec<(
    ferridriver::android::AndroidDevice,
    Persistent<Class<'static, AndroidDeviceJs>>,
  )>,
}

impl Wrappers {
  /// Forget closed pages and detached frames, whose objects script can
  /// still hold but no binding will hand out again.
  fn prune(&mut self) {
    self.contexts.retain(|(context, _)| !context.is_closed());
    self.pages.retain(|(page, _)| !page.is_closed());
    self.workers.retain(|(worker, _)| !worker.is_closed());
    self.android_devices.retain(|(device, _)| !device.is_closed());
    self
      .frames
      .retain(|(frame, _)| !frame.is_detached() && !frame.page().is_closed());
    // A closed dialog is kept a while: its `dialogclosed` event may still
    // be on its way to script, and must hand over the same object.
    while self.dialogs.len() > MAX_CLOSED_DIALOGS {
      let Some(oldest_closed) = self.dialogs.iter().position(|(d, _)| d.is_closed()) else {
        break;
      };
      self.dialogs.remove(oldest_closed);
    }
  }
}

const MAX_CLOSED_DIALOGS: usize = 16;

#[derive(JsLifetime)]
struct WrappersUserData(RefCell<Wrappers>);

fn with_wrappers<R>(ctx: &Ctx<'_>, f: impl FnOnce(&mut Wrappers) -> R) -> R {
  if ctx.userdata::<WrappersUserData>().is_none() {
    let _ = ctx.store_userdata(WrappersUserData(RefCell::new(Wrappers::default())));
  }
  match ctx.userdata::<WrappersUserData>() {
    Some(ud) => f(&mut ud.0.borrow_mut()),
    None => f(&mut Wrappers::default()),
  }
}

/// The device's object, made on first sight: `android.devices()` hands
/// out the same `AndroidDevice` for a device until it is closed.
pub(crate) fn android_device_object<'js>(
  ctx: &Ctx<'js>,
  device: ferridriver::android::AndroidDevice,
) -> rquickjs::Result<Class<'js, AndroidDeviceJs>> {
  let known = with_wrappers(ctx, |w| {
    w.android_devices
      .iter()
      .find(|(known, _)| *known == device)
      .map(|(_, object)| object.clone())
  });
  if let Some(object) = known {
    return object.restore(ctx);
  }
  let object = Class::instance(ctx.clone(), AndroidDeviceJs::new(device.clone()))?;
  let saved = Persistent::save(ctx, object.clone());
  with_wrappers(ctx, |w| {
    w.prune();
    w.android_devices.push((device, saved));
  });
  Ok(object)
}

/// The context's object, made on first sight.
pub(crate) fn context_object<'js>(
  ctx: &Ctx<'js>,
  context: BrowserContext,
) -> rquickjs::Result<Class<'js, BrowserContextJs>> {
  let known = with_wrappers(ctx, |w| {
    w.contexts
      .iter()
      .find(|(known, _)| *known == context)
      .map(|(_, object)| object.clone())
  });
  if let Some(object) = known {
    return object.restore(ctx);
  }
  let object = Class::instance(ctx.clone(), BrowserContextJs::new(std::sync::Arc::new(context.clone())))?;
  let saved = Persistent::save(ctx, object.clone());
  with_wrappers(ctx, |w| {
    w.prune();
    w.contexts.push((context, saved));
  });
  Ok(object)
}

/// The page's object, made on first sight.
pub(crate) fn page_object<'js>(ctx: &Ctx<'js>, page: Page) -> rquickjs::Result<Class<'js, PageJs>> {
  let key = page.backend_page_id();
  let known = with_wrappers(ctx, |w| {
    w.pages
      .iter()
      .find(|(p, _)| p.backend_page_id() == key)
      .map(|(_, object)| object.clone())
  });
  if let Some(object) = known {
    return object.restore(ctx);
  }
  let object = Class::instance(ctx.clone(), crate::bindings::page::pagejs_for_ctx(ctx, page.clone()))?;
  adopt_page(ctx, &object, page);
  Ok(object)
}

/// Record `object` as the page's object, for a page whose object was made
/// before anything asked for it.
pub(crate) fn adopt_page<'js>(ctx: &Ctx<'js>, object: &Class<'js, PageJs>, page: Page) {
  let saved = Persistent::save(ctx, object.clone());
  with_wrappers(ctx, |w| {
    w.prune();
    w.pages.push((page, saved));
  });
}

/// The frame's object, made on first sight.
pub(crate) fn frame_object<'js>(ctx: &Ctx<'js>, frame: Frame) -> rquickjs::Result<Class<'js, FrameJs>> {
  let page_key = frame.page().backend_page_id();
  let known = with_wrappers(ctx, |w| {
    w.frames
      .iter()
      .find(|(f, _)| f.id() == frame.id() && f.page().backend_page_id() == page_key)
      .map(|(_, object)| object.clone())
  });
  if let Some(object) = known {
    return object.restore(ctx);
  }
  let object = Class::instance(ctx.clone(), FrameJs::new(frame.clone()))?;
  let saved = Persistent::save(ctx, object.clone());
  with_wrappers(ctx, |w| {
    w.prune();
    w.frames.push((frame, saved));
  });
  Ok(object)
}

/// The dialog's object, the same for its `dialog` and `dialogclosed`
/// events.
pub(crate) fn dialog_object<'js>(
  ctx: &Ctx<'js>,
  dialog: ferridriver::dialog::Dialog,
) -> rquickjs::Result<Class<'js, DialogJs>> {
  let known = with_wrappers(ctx, |w| {
    w.dialogs
      .iter()
      .find(|(d, _)| d.is_same(&dialog))
      .map(|(_, object)| object.clone())
  });
  if let Some(object) = known {
    return object.restore(ctx);
  }
  let object = Class::instance(ctx.clone(), DialogJs::new(dialog.clone()))?;
  let saved = Persistent::save(ctx, object.clone());
  with_wrappers(ctx, |w| {
    w.prune();
    w.dialogs.push((dialog, saved));
  });
  Ok(object)
}

/// The worker's object, the same one for its `worker` event, every
/// `page.workers()` and its `close` wait.
pub(crate) fn worker_object<'js>(
  ctx: &Ctx<'js>,
  worker: ferridriver::worker::Worker,
) -> rquickjs::Result<Class<'js, crate::bindings::worker::WorkerJs>> {
  let known = with_wrappers(ctx, |w| {
    w.workers
      .iter()
      .find(|(known, _)| known.is_same(&worker))
      .map(|(_, object)| object.clone())
  });
  if let Some(object) = known {
    return object.restore(ctx);
  }
  let object = Class::instance(ctx.clone(), crate::bindings::worker::WorkerJs::new(worker.clone()))?;
  let saved = Persistent::save(ctx, object.clone());
  with_wrappers(ctx, |w| {
    w.prune();
    w.workers.push((worker, saved));
  });
  Ok(object)
}
