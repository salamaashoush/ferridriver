//! `CdpSessionJs`: `QuickJS` binding for raw Chrome `DevTools` Protocol
//! access.
//!
//! Mirrors Playwright's `CDPSession` (`client/cdpSession.ts`):
//! `send(method, params?)`, `detach()`, and per-protocol-event
//! listeners (`on` / `once` / `off`; the special event name `'event'`
//! is the every-event wildcard receiving `{ method, params }`). Created
//! via `browser.newBrowserCDPSession()` or
//! `browserContext.newCDPSession(page)`; Chromium-only.

use rquickjs::function::Opt;
use rquickjs::{Ctx, JsLifetime, Value, class::Trace};

use crate::bindings::convert::{FerriResultCtxExt, json_to_js, serde_from_js};
use crate::bindings::page::{PageCallbacks, with_page_callbacks};

/// Bounded per-context CDP-event pump queue: protocol events can storm
/// (e.g. `Network.*` with all domains enabled); `try_send` drops beyond
/// this rather than exhausting memory — same policy as the page-event
/// pump.
const CDP_PUMP_CAPACITY: usize = 1024;

enum CdpPumpPayload {
  Json(serde_json::Value),
  Close(ferridriver::CdpSession),
}

type CdpPumpMsg = (u64, bool, CdpPumpPayload);

#[derive(JsLifetime)]
struct CdpEventPumpUd(tokio::sync::mpsc::Sender<CdpPumpMsg>);

/// Get (or lazily start) this context's CDP-listener pump. Same
/// single-owner-VM discipline as the WS pump: the pump future runs on
/// the session's VM event loop, so JS callbacks never execute off the
/// interpreter thread.
fn ensure_cdp_pump(ctx: &Ctx<'_>) -> tokio::sync::mpsc::Sender<CdpPumpMsg> {
  if let Some(ud) = ctx.userdata::<CdpEventPumpUd>() {
    return ud.0.clone();
  }
  let (tx, mut rx) = tokio::sync::mpsc::channel::<CdpPumpMsg>(CDP_PUMP_CAPACITY);
  let pump_ctx = ctx.clone();
  ctx.spawn(async move {
    while let Some((id, remove_after, payload)) = rx.recv().await {
      let Ok(Some(saved)) = with_page_callbacks(&pump_ctx, |r| {
        let cb = r.get_cdp_listener(id);
        if remove_after {
          r.remove_cdp_listener(id);
        }
        cb
      }) else {
        continue;
      };
      let Ok(f) = saved.restore(&pump_ctx) else { continue };
      let Ok(arg) = (match payload {
        CdpPumpPayload::Json(value) => json_to_js(&pump_ctx, &value),
        CdpPumpPayload::Close(session) => {
          rquickjs::class::Class::instance(pump_ctx.clone(), CdpSessionJs::new(session))
            .and_then(|instance| rquickjs::IntoJs::into_js(instance, &pump_ctx))
        },
      }) else {
        continue;
      };
      // A throwing listener is swallowed so one bad handler can't kill
      // the pump (same policy as the page-event pump).
      let fut = async {
        let ret: rquickjs::Result<Value<'_>> = f.call((arg,));
        if let Ok(v) = ret
          && let Some(promise) = v.as_promise()
        {
          let _ = promise.clone().into_future::<Value<'_>>().await;
        }
      };
      fut.await;
    }
  });
  let _ = ctx.store_userdata(CdpEventPumpUd(tx.clone()));
  tx
}

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "CDPSession")]
pub struct CdpSessionJs {
  #[qjs(skip_trace)]
  inner: ferridriver::CdpSession,
  /// Core listener ids registered through THIS wrapper, so a dropped
  /// session's listeners can be released via `off`.
  #[qjs(skip_trace)]
  core_ids: std::cell::RefCell<Vec<(u64, ferridriver::cdp_session::CdpListenerId)>>,
}

impl CdpSessionJs {
  #[must_use]
  pub fn new(inner: ferridriver::CdpSession) -> Self {
    Self {
      inner,
      core_ids: std::cell::RefCell::new(Vec::new()),
    }
  }
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JsCdpSendOptions {
  timeout: Option<f64>,
}

#[rquickjs::methods]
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
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<()> {
    self.register(&ctx, &event, handler, false)
  }

  /// One-shot variant of `on`.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing from this context.
  #[qjs(rename = "once")]
  pub fn once<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<()> {
    self.register(&ctx, &event, handler, true)
  }

  /// Remove a previously registered listener (matched by JS function
  /// identity).
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing or a saved listener cannot be restored into
  /// this context.
  #[qjs(rename = "off")]
  pub fn off<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    event: String,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<()> {
    let saved = with_page_callbacks(&ctx, |r| r.cdp_listeners_for_event(&event))?;
    let mut victims: Vec<u64> = Vec::new();
    for (id, sp) in saved {
      let stored = sp.restore(&ctx)?;
      if stored.as_value() == handler.as_value() {
        victims.push(id);
      }
    }
    for id in victims {
      with_page_callbacks(&ctx, |r| r.remove_cdp_listener(id))?;
      let mut core_ids = self.core_ids.borrow_mut();
      if let Some(pos) = core_ids.iter().position(|(rid, _)| *rid == id) {
        let (_, core_id) = core_ids.remove(pos);
        self.inner.off(core_id);
      }
    }
    Ok(())
  }
}

impl CdpSessionJs {
  fn register<'js>(
    &self,
    ctx: &Ctx<'js>,
    event: &str,
    handler: rquickjs::Function<'js>,
    once: bool,
  ) -> rquickjs::Result<()> {
    let id = with_page_callbacks(ctx, PageCallbacks::next_route_id)?;
    let saved = crate::bindings::page::SavedCallback::save(ctx, handler);
    with_page_callbacks(ctx, |r| r.insert_cdp_listener(id, event.to_string(), saved))?;
    let pump = ensure_cdp_pump(ctx);
    let core_id = match event {
      "close" => {
        let session = self.inner.clone();
        let cb: ferridriver::cdp_session::CdpCloseCallback = std::sync::Arc::new(move || {
          // Close fires at most once, so always release the saved callback.
          let _ = pump.try_send((id, true, CdpPumpPayload::Close(session.clone())));
        });
        if once {
          self.inner.once_close(cb)
        } else {
          self.inner.on_close(cb)
        }
      },
      "event" => {
        let cb: ferridriver::cdp_session::CdpWildcardCallback = std::sync::Arc::new(move |method, params| {
          let payload = serde_json::json!({ "method": method, "params": params });
          let _ = pump.try_send((id, once, CdpPumpPayload::Json(payload)));
        });
        if once {
          self.inner.once_event(cb)
        } else {
          self.inner.on_event(cb)
        }
      },
      _ => {
        let cb: ferridriver::cdp_session::CdpEventCallback = std::sync::Arc::new(move |payload| {
          // Backend thread — never touch the VM here; buffer through the
          // pump (dropped beyond capacity, same as the page-event pump).
          let _ = pump.try_send((id, once, CdpPumpPayload::Json(payload)));
        });
        if once {
          self.inner.once(event, cb)
        } else {
          self.inner.on(event, cb)
        }
      },
    };
    self.core_ids.borrow_mut().push((id, core_id));
    Ok(())
  }
}
