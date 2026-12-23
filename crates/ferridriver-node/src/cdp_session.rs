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

/// Cross-thread payload handed to `CDPSession` JS event listeners.
///
/// Protocol events and wildcard `'event'` listeners deliver JSON payloads;
/// `'close'` delivers the live [`CDPSession`] wrapper (matching Playwright 1.59).
pub enum CdpEventArg {
  Json(serde_json::Value),
  Session(ferridriver::CdpSession),
}

#[expect(unsafe_code, reason = "napi-rs declares ToNapiValue::to_napi_value unsafe")]
impl napi::bindgen_prelude::ToNapiValue for CdpEventArg {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> napi::Result<napi::sys::napi_value> {
    match val {
      // SAFETY: `env` is the live environment napi-rs handed this conversion.
      Self::Json(value) => unsafe { serde_json::Value::to_napi_value(env, value) },
      // SAFETY: `env` is the live environment napi-rs handed this conversion.
      Self::Session(session) => unsafe { CDPSession::to_napi_value(env, CDPSession::wrap(session)) },
    }
  }
}

type EventTsfn =
  napi::threadsafe_function::ThreadsafeFunction<CdpEventArg, (), CdpEventArg, napi::Status, false, true, 0>;

/// Raw CDP session attached to a page target or the browser target.
#[napi]
pub struct CDPSession {
  inner: ferridriver::CdpSession,
  /// Listener-id registry so `off(event, listener)` can match the JS
  /// function by identity (`env.strict_equals`), like `page.off`.
  listeners: crate::emitter::ListenerRegistry<CdpEventArg, ferridriver::cdp_session::CdpListenerId>,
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

  /// Register a protocol-event or lifecycle listener. `'close'` fires once
  /// with the session when detached/closed; `'event'` is the lazy wildcard
  /// receiving `{ method, params }`; any other name listens for that CDP
  /// method's `params`.
  #[napi(
    ts_args_type = "event: 'close' | 'event' | string, listener: (arg: any) => void",
    ts_return_type = "this"
  )]
  pub fn on<'env>(
    &self,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: napi::bindgen_prelude::Function<'static, CdpEventArg, ()>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    self.register(&event, &listener, false)?;
    Ok(this.object)
  }

  /// Node's `addListener`, an alias of [`Self::on`].
  #[napi(
    ts_args_type = "event: 'close' | 'event' | string, listener: (arg: any) => void",
    ts_return_type = "this"
  )]
  pub fn add_listener<'env>(
    &self,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: napi::bindgen_prelude::Function<'static, CdpEventArg, ()>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    self.register(&event, &listener, false)?;
    Ok(this.object)
  }

  /// [`Self::on`], called before the listeners already there.
  #[napi(
    ts_args_type = "event: 'close' | 'event' | string, listener: (arg: any) => void",
    ts_return_type = "this"
  )]
  pub fn prepend_listener<'env>(
    &self,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: napi::bindgen_prelude::Function<'static, CdpEventArg, ()>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    let id = self.register(&event, &listener, false)?;
    self.inner.bring_to_front(id);
    Ok(this.object)
  }

  /// One-shot variant of [`Self::on`].
  #[napi(
    ts_args_type = "event: 'close' | 'event' | string, listener: (arg: any) => void",
    ts_return_type = "this"
  )]
  pub fn once<'env>(
    &self,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: napi::bindgen_prelude::Function<'static, CdpEventArg, ()>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    self.register(&event, &listener, true)?;
    Ok(this.object)
  }

  /// Remove `listener` from `event`, or every listener of `event`.
  #[napi(
    ts_args_type = "event: 'close' | 'event' | string, listener?: (arg: any) => void",
    ts_return_type = "this"
  )]
  pub fn off<'env>(
    &self,
    env: napi::Env,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: Option<napi::bindgen_prelude::Function<'static, CdpEventArg, ()>>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    for id in self.listeners.take_matching(env, &event, listener.as_ref())? {
      self.inner.off(id);
    }
    Ok(this.object)
  }

  /// Node's `removeListener`, an alias of [`Self::off`].
  #[napi(
    ts_args_type = "event: 'close' | 'event' | string, listener?: (arg: any) => void",
    ts_return_type = "this"
  )]
  pub fn remove_listener<'env>(
    &self,
    env: napi::Env,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: Option<napi::bindgen_prelude::Function<'static, CdpEventArg, ()>>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    for id in self.listeners.take_matching(env, &event, listener.as_ref())? {
      self.inner.off(id);
    }
    Ok(this.object)
  }
}

impl CDPSession {
  fn register(
    &self,
    event: &str,
    listener: &napi::bindgen_prelude::Function<'static, CdpEventArg, ()>,
    once: bool,
  ) -> Result<ferridriver::cdp_session::CdpListenerId> {
    let fn_ref = listener.create_ref()?;
    let tsfn: EventTsfn = listener
      .build_threadsafe_function()
      .callee_handled::<false>()
      .weak::<true>()
      .max_queue_size::<0>()
      .build()?;
    let id = match event {
      "close" => {
        let session = self.inner.clone();
        let cb: ferridriver::cdp_session::CdpCloseCallback = std::sync::Arc::new(move || {
          tsfn.call(
            CdpEventArg::Session(session.clone()),
            napi::threadsafe_function::ThreadsafeFunctionCallMode::NonBlocking,
          );
        });
        if once {
          self.inner.once_close(cb)
        } else {
          self.inner.on_close(cb)
        }
      },
      "event" => {
        let cb: ferridriver::cdp_session::CdpWildcardCallback = std::sync::Arc::new(move |method, params| {
          tsfn.call(
            CdpEventArg::Json(serde_json::json!({ "method": method, "params": params })),
            napi::threadsafe_function::ThreadsafeFunctionCallMode::NonBlocking,
          );
        });
        if once {
          self.inner.once_event(cb)
        } else {
          self.inner.on_event(cb)
        }
      },
      _ => {
        let cb: ferridriver::cdp_session::CdpEventCallback = std::sync::Arc::new(move |params| {
          tsfn.call(
            CdpEventArg::Json(params),
            napi::threadsafe_function::ThreadsafeFunctionCallMode::NonBlocking,
          );
        });
        if once {
          self.inner.once(event, cb)
        } else {
          self.inner.on(event, cb)
        }
      },
    };
    self.listeners.record(event, id, fn_ref);
    Ok(id)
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
