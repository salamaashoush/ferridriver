//! `CdpSessionJs`: `QuickJS` binding for raw Chrome `DevTools` Protocol
//! access.
//!
//! Mirrors Playwright's `CDPSession` (`client/cdpSession.ts`):
//! `send(method, params?)`, `detach()`, and per-protocol-event
//! listeners (`on` / `once` / `off`; the special event name `'event'`
//! is the every-event wildcard receiving `{ method, params }`). Created
//! via `browser.newBrowserCDPSession()` or
//! `browserContext.newCDPSession(page)`; Chromium-only.

use rquickjs::class::Class;
use rquickjs::function::{Opt, This};
use rquickjs::{Ctx, JsLifetime, Value, class::Trace};

use crate::bindings::convert::{FerriResultCtxExt, json_to_js, serde_from_js};
use crate::bindings::listeners::{self, Emitter, Mode, ObjectId};

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "CDPSession")]
pub struct CdpSessionJs {
  #[qjs(skip_trace)]
  inner: ferridriver::CdpSession,
  #[qjs(skip_trace)]
  id: ObjectId,
}

impl CdpSessionJs {
  #[must_use]
  pub fn new(inner: ferridriver::CdpSession) -> Self {
    Self {
      inner,
      id: ObjectId::next(),
    }
  }
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JsCdpSendOptions {
  timeout: Option<f64>,
}

#[rquickjs::methods]
#[expect(
  clippy::needless_pass_by_value,
  reason = "rquickjs hands methods their Ctx and JS arguments by value"
)]
impl CdpSessionJs {
  /// Playwright: `cdpSession.send(method, params?, options?: { timeout?, signal? })`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` for `params` or `options` that do not convert,
  /// or the core error when the session is detached, aborted, timed out, or the
  /// protocol answers with an error.
  #[qjs(rename = "send")]
  pub async fn send<'js>(
    &self,
    call_site: crate::bindings::CallSite,
    ctx: Ctx<'js>,
    method: String,
    params: Opt<Value<'js>>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let params_json = match params.0 {
      Some(v) if !v.is_undefined() && !v.is_null() => serde_from_js(&ctx, v)?,
      _ => serde_json::Value::Object(serde_json::Map::new()),
    };
    let timeout = match options.0 {
      Some(v) if !v.is_undefined() && !v.is_null() => {
        let parsed: JsCdpSendOptions = serde_from_js(&ctx, v)?;
        parsed
          .timeout
          .map(|ms| std::time::Duration::from_millis(crate::bindings::convert::f64_to_u64(ms)))
      },
      _ => None,
    };
    call_site
      .scope(async move {
        let send_opts = ferridriver::CdpSendOptions {
          timeout,
          signal: ferridriver::abort::current(),
        };
        let result = self
          .inner
          .send_with_options(&method, params_json, send_opts)
          .await
          .into_js_with(&ctx)?;
        json_to_js(&ctx, &result)
      })
      .await
  }

  /// Playwright: `cdpSession.detach()`.
  ///
  /// # Errors
  ///
  /// Rejects with the core error when the session cannot be detached.
  #[qjs(rename = "detach")]
  pub async fn detach(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
    self.inner.detach().await.into_js_with(&ctx)
  }

  /// Register a protocol-event listener. `'event'` is the every-event
  /// wildcard (receives `{ method, params }`).
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing from this context.
  #[qjs(rename = "on")]
  pub fn on<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    this.0.borrow().register(&ctx, &event, handler, Mode::default())?;
    Ok(this.0)
  }

  /// Node's `addListener`, an alias of `on`.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing from this context.
  #[qjs(rename = "addListener")]
  pub fn add_listener<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    this.0.borrow().register(&ctx, &event, handler, Mode::default())?;
    Ok(this.0)
  }

  /// `on`, called before the listeners already there.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing from this context.
  #[qjs(rename = "prependListener")]
  pub fn prepend_listener<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    let mode = Mode {
      front: true,
      ..Mode::default()
    };
    this.0.borrow().register(&ctx, &event, handler, mode)?;
    Ok(this.0)
  }

  /// One-shot variant of `on`.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing from this context.
  #[qjs(rename = "once")]
  pub fn once<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    let mode = Mode {
      once: true,
      ..Mode::default()
    };
    this.0.borrow().register(&ctx, &event, handler, mode)?;
    Ok(this.0)
  }

  /// Remove `handler` from `event` (matched by JS function identity), or
  /// every listener of `event`.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing from this context.
  #[qjs(rename = "off")]
  pub fn off<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: Opt<rquickjs::Function<'js>>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    listeners::off(&ctx, &Emitter::Cdp(this.0.borrow().id), &event, handler.0.as_ref())?;
    Ok(this.0)
  }

  /// Node's `removeListener`, an alias of `off`.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing from this context.
  #[qjs(rename = "removeListener")]
  pub fn remove_listener<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: Opt<rquickjs::Function<'js>>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    listeners::off(&ctx, &Emitter::Cdp(this.0.borrow().id), &event, handler.0.as_ref())?;
    Ok(this.0)
  }
}

impl CdpSessionJs {
  fn register<'js>(
    &self,
    ctx: &Ctx<'js>,
    event: &str,
    handler: rquickjs::Function<'js>,
    mode: Mode,
  ) -> rquickjs::Result<()> {
    let (session, id) = (self.inner.clone(), self.id);
    listeners::listen(ctx, Emitter::Cdp(id), event, handler, mode, |event, delivery| {
      let core_id = match event {
        "close" => {
          let closed = session.clone();
          session.on_close(move || {
            let inner = closed.clone();
            delivery.send(move |ctx| Ok(vec![Class::instance(ctx.clone(), Self { inner, id })?.into_value()]));
          })
        },
        "event" => {
          let callback = move |method: String, params: serde_json::Value| {
            let payload = serde_json::json!({ "method": method, "params": params });
            delivery.send(move |ctx| Ok(vec![json_to_js(ctx, &payload)?]));
          };
          if mode.once {
            session.once_event(callback)
          } else {
            session.on_event(callback)
          }
        },
        _ => {
          let callback = move |payload: serde_json::Value| {
            delivery.send(move |ctx| Ok(vec![json_to_js(ctx, &payload)?]));
          };
          if mode.once {
            session.once(event, callback)
          } else {
            session.on(event, callback)
          }
        },
      };
      if mode.front {
        session.bring_to_front(core_id);
      }
      Box::new(move || session.off(core_id))
    })
  }
}
