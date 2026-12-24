//! Context-level event emitter and `waitForEvent` helpers.

use std::sync::Arc;

use rquickjs::class::Class;
use rquickjs::function::{Opt, This};
use rquickjs::{Ctx, Value};

use super::BrowserContextJs;
use crate::bindings::convert::FerriResultCtxExt;
use crate::bindings::listeners::{self, Emitter, Mode};

/// Lift a context event into the live class instance Playwright hands a
/// listener — the same mapping `waitForEvent` performs.
pub(super) fn context_event_to_js<'js>(
  ctx: &Ctx<'js>,
  event: ferridriver::events::ContextEvent,
) -> rquickjs::Result<Value<'js>> {
  use ferridriver::events::ContextEvent;
  use rquickjs::IntoJs;
  match event {
    ContextEvent::Dialog(d) | ContextEvent::DialogClosed(d) => {
      crate::bindings::identity::dialog_object(ctx, d)?.into_js(ctx)
    },
    ContextEvent::WebError(err) => {
      Class::instance(ctx.clone(), crate::bindings::web_error::WebErrorJs::new(err))?.into_js(ctx)
    },
    ContextEvent::Download(d) => {
      Class::instance(ctx.clone(), crate::bindings::download::DownloadJs::new(d))?.into_js(ctx)
    },
    ContextEvent::FrameAttached { page, frame_id }
    | ContextEvent::FrameDetached { page, frame_id }
    | ContextEvent::FrameNavigated { page, frame_id } => {
      crate::bindings::identity::frame_object(ctx, page.frame_for_id(&frame_id))?.into_js(ctx)
    },
    ContextEvent::Page(page) | ContextEvent::PageClose(page) | ContextEvent::PageLoad(page) => {
      crate::bindings::identity::page_object(ctx, page)?.into_js(ctx)
    },
    ContextEvent::Console(message) => Class::instance(
      ctx.clone(),
      crate::bindings::console_message::ConsoleMessageJs::new(message),
    )?
    .into_js(ctx),
    ContextEvent::Request { page, request }
    | ContextEvent::RequestFinished { page, request }
    | ContextEvent::RequestFailed { page, request } => crate::bindings::identity::RequestObject {
      request,
      page: Some(page),
    }
    .into_js(ctx),
    ContextEvent::Response { page, response } => crate::bindings::identity::ResponseObject {
      response,
      page: Some(page),
    }
    .into_js(ctx),
    ContextEvent::ServiceWorker(worker) => crate::bindings::identity::worker_object(ctx, worker)?.into_js(ctx),
    ContextEvent::Close(context) => crate::bindings::identity::context_object(ctx, context)?.into_js(ctx),
  }
}

impl BrowserContextJs {
  fn emitter(&self) -> Emitter {
    Emitter::Context(self.inner.name().to_string())
  }

  /// Shared core for `on`, `once` and their `prepend` variants.
  pub(super) fn register_listener<'js>(
    &self,
    ctx: &Ctx<'js>,
    event: &str,
    listener: rquickjs::Function<'js>,
    once: bool,
    front: bool,
  ) -> rquickjs::Result<()> {
    let context = Arc::clone(&self.inner);
    let mode = Mode { once, front };
    listeners::listen(ctx, self.emitter(), event, listener, mode, |delivery| {
      let callback = move |happened: ferridriver::events::ContextEvent| {
        delivery.send(move |ctx| Ok(vec![context_event_to_js(ctx, happened)?]));
      };
      let id = match (once, front) {
        (false, false) => context.on(event, callback),
        (true, false) => context.once(event, callback),
        (false, true) => context.prepend_listener(event, callback),
        (true, true) => context.prepend_once_listener(event, callback),
      };
      Box::new(move || context.off(id))
    })
  }

  pub(super) fn off_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    event: &str,
    listener: Option<&Value<'js>>,
  ) -> rquickjs::Result<()> {
    listeners::off(ctx, &self.emitter(), event, listener.and_then(Value::as_function))
  }

  pub(super) fn remove_all_listeners_impl<'js>(
    this: This<Class<'js, Self>>,
    ctx: &Ctx<'js>,
    event: Option<&str>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let emitter = this.0.borrow().emitter();
    listeners::remove_all(ctx, &emitter, event)?;
    match options.0.filter(|v| !v.is_undefined() && !v.is_null()) {
      Some(options) => listeners::quiesce(ctx, &emitter, event, &options),
      None => Ok(this.0.into_value()),
    }
  }

  pub(super) fn listeners_impl<'js>(&self, ctx: &Ctx<'js>, event: &str) -> rquickjs::Result<Vec<Value<'js>>> {
    listeners::listeners(ctx, &self.emitter(), event)
  }

  pub(super) fn wait_for_event_impl<'js>(
    &self,
    ctx: Ctx<'js>,
    event: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::promise::Promised<impl std::future::Future<Output = rquickjs::Result<Value<'js>>> + 'js> {
    let armed = crate::bindings::convert::arm_now(&ctx, || {
      let mut timeout_ms: Option<f64> = None;
      let mut predicate: Option<rquickjs::Function<'js>> = None;
      if let Some(value) = options.0 {
        if let Some(n) = value.as_number() {
          timeout_ms = Some(n);
        } else if let Some(f) = value.as_function() {
          predicate = Some(f.clone());
        } else if let Some(bag) = value.as_object() {
          let timeout: Value<'js> = bag.get("timeout")?;
          timeout_ms = timeout.as_number();
          let found: Value<'js> = bag.get("predicate")?;
          predicate = found.as_function().cloned();
        }
      }
      let mut wait = self.inner.wait_for_event(event);
      if let Some(timeout) = timeout_ms {
        wait = wait.timeout(crate::bindings::convert::ms_f64_to_u64(timeout));
      }
      Ok((wait, predicate))
    });
    rquickjs::promise::Promised::from(async move {
      let (wait, predicate) = armed.map_err(|deferred| deferred.raise(&ctx))?;
      let Some(predicate) = predicate else {
        return context_event_to_js(&ctx, wait.await.into_js_with(&ctx)?);
      };
      wait
        .first_accepted(async |ev| {
          let arg = context_event_to_js(&ctx, ev)?;
          let accepted = crate::bindings::page::call_predicate_truthy(&predicate, arg.clone(), &ctx).await?;
          Ok(accepted.then_some(arg))
        })
        .await
        .into_js_with(&ctx)?
    })
  }
}
