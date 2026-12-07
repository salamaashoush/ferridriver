//! `CDPSession` — NAPI binding for raw Chrome `DevTools` Protocol access.
//!
//! Mirrors Playwright's `CDPSession` (`client/cdpSession.ts`):
//! `send(method, params?)`, `detach()`, and per-protocol-event
//! listeners. Created via `browser.newBrowserCDPSession()` or
//! `browserContext.newCDPSession(page)`; Chromium-only.

use std::time::Duration;

use napi::Result;
use napi_derive::napi;

use crate::error::IntoNapi;

/// Options for `CDPSession.send(method, params?, options?)`.
#[napi(object, object_to_js = false)]
#[derive(Default)]
pub struct CdpSendOptions {
  pub timeout: Option<f64>,
  #[napi(ts_type = "AbortSignal")]
  pub signal: Option<crate::abort::Signal>,
}
crate::abort::signalled!(CdpSendOptions);

fn lower_cdp_send_options(mut options: Option<CdpSendOptions>) -> ferridriver::CdpSendOptions {
  let signal = crate::abort::take(&mut options);
  let timeout = options
    .and_then(|o| o.timeout)
    .map(|ms| Duration::from_millis(crate::types::f64_to_u64(ms)));
  ferridriver::CdpSendOptions { timeout, signal }
}

type EventTsfn =
  napi::threadsafe_function::ThreadsafeFunction<serde_json::Value, (), serde_json::Value, napi::Status, false, true, 0>;

/// Raw CDP session attached to a page target or the browser target.
#[napi]
pub struct CDPSession {
  inner: ferridriver::CdpSession,
  /// Listener-id registry so `off(event, listener)` can match the JS
  /// function by identity (`env.strict_equals`), like `page.off`.
  listeners: crate::emitter::ListenerRegistry<serde_json::Value, ferridriver::cdp_session::CdpListenerId>,
}

impl CDPSession {
  pub(crate) fn wrap(inner: ferridriver::CdpSession) -> Self {
    Self {
      inner,
      listeners: crate::emitter::ListenerRegistry::new(),
    }
  }
}

#[napi]
#[expect(
  clippy::needless_pass_by_value,
  reason = "napi-derive takes JS strings, functions and option bags only by value"
)]
impl CDPSession {
  /// Playwright: `cdpSession.send(method, params?, options?)`. Sends a raw
  /// protocol command on this session and resolves with the result.
  #[napi(
    ts_args_type = "method: string, params?: object, options?: { timeout?: number, signal?: AbortSignal }",
    ts_return_type = "Promise<any>"
  )]
  pub async fn send(
    &self,
    method: String,
    params: Option<serde_json::Value>,
    options: Option<CdpSendOptions>,
  ) -> Result<serde_json::Value> {
    let send_opts = lower_cdp_send_options(options);
    self
      .inner
      .send_with_options(
        &method,
        params.unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new())),
        send_opts,
      )
      .await
      .into_napi()
  }

  /// Playwright: `cdpSession.detach()`. Detaches the session; further
  /// `send` calls reject.
  #[napi]
  pub async fn detach(&self) -> Result<()> {
    self.inner.detach().await.into_napi()
  }

  /// Register a protocol-event listener. The listener receives the
  /// event's `params` object; the special event name `'event'` receives
  /// every event as `{ method, params }` (Playwright wildcard).
  #[napi(ts_args_type = "event: string, listener: (params: any) => void")]
  pub fn on(
    &self,
    event: String,
    listener: napi::bindgen_prelude::Function<'static, serde_json::Value, ()>,
  ) -> Result<()> {
    self.register(&event, &listener, false)
  }

  /// One-shot variant of [`Self::on`].
  #[napi(ts_args_type = "event: string, listener: (params: any) => void")]
  pub fn once(
    &self,
    event: String,
    listener: napi::bindgen_prelude::Function<'static, serde_json::Value, ()>,
  ) -> Result<()> {
    self.register(&event, &listener, true)
  }

  /// Remove a previously registered listener (matched by function
  /// identity, like `page.off`).
  #[napi(ts_args_type = "event: string, listener: (params: any) => void")]
  pub fn off(
    &self,
    env: napi::Env,
    event: String,
    listener: napi::bindgen_prelude::Function<'static, serde_json::Value, ()>,
  ) -> Result<()> {
    for id in self.listeners.take_matching(env, &event, &listener)? {
      self.inner.off(id);
    }
    Ok(())
  }
}

impl CDPSession {
  fn register(
    &self,
    event: &str,
    listener: &napi::bindgen_prelude::Function<'static, serde_json::Value, ()>,
    once: bool,
  ) -> Result<()> {
    let fn_ref = listener.create_ref()?;
    let tsfn: EventTsfn = listener
      .build_threadsafe_function()
      .callee_handled::<false>()
      .weak::<true>()
      .max_queue_size::<0>()
      .build()?;
    let callback: ferridriver::cdp_session::CdpEventCallback = std::sync::Arc::new(move |params| {
      tsfn.call(
        params,
        napi::threadsafe_function::ThreadsafeFunctionCallMode::NonBlocking,
      );
    });
    let id = match (event, once) {
      ("event", false) => self.inner.on_any(callback),
      ("event", true) => self.inner.once_any(callback),
      (_, false) => self.inner.on(event, callback),
      (_, true) => self.inner.once(event, callback),
    };
    self.listeners.record(event, id, fn_ref);
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn lower_cdp_send_options_maps_timeout_and_defaults() {
    let default = lower_cdp_send_options(None);
    assert!(default.timeout.is_none());
    assert!(default.signal.is_none());

    let opts = lower_cdp_send_options(Some(CdpSendOptions {
      timeout: Some(250.0),
      signal: None,
    }));
    assert_eq!(opts.timeout, Some(Duration::from_millis(250)));
    assert!(opts.signal.is_none());
  }
}
