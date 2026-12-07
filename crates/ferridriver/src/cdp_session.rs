//! `CDPSession` — raw Chrome `DevTools` Protocol access.
//!
//! Playwright: `browser.newBrowserCDPSession()` and
//! `browserContext.newCDPSession(page)` return a `CDPSession` with
//! `send(method, params?)`, `detach()`, and per-protocol-event listeners
//! (`client/cdpSession.ts`). Chromium-only — the `WebKit` and `BiDi`
//! backends return a typed [`FerriError::Unsupported`].
//!
//! Session creation mirrors `crConnection.ts`: a page session attaches
//! via root `Target.attachToTarget { targetId, flatten: true }`
//! (`crConnection.ts:236`), a browser session via
//! `Target.attachToBrowserTarget` (`crConnection.ts:101`) — both yield a
//! dedicated `sessionId` so user traffic never rides the session that
//! drives the page. Events are delivered over a lossless, wire-ordered
//! wildcard tap scoped strictly to that session id.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use rustc_hash::FxHashMap;

use crate::abort::AbortSignal;
use crate::backend::cdp::transport::CdpTransport;
use crate::error::{FerriError, Result};

/// Per-command options for [`CdpSession::send_with_options`].
///
/// Mirrors Playwright's `cdpSession.send(method, params?, options?: { timeout?: number; signal?: AbortSignal })`.
#[derive(Debug, Clone, Default)]
pub struct CdpSendOptions {
  /// Maximum time to wait for the protocol reply. `None` or [`Duration::ZERO`]
  /// waits without an extra per-command timeout.
  pub timeout: Option<Duration>,
  /// Optional cancellation signal; aborts the wait with [`FerriError::Aborted`].
  pub signal: Option<AbortSignal>,
}

/// Callback invoked with a protocol event's `params` object.
pub type CdpEventCallback = Arc<dyn Fn(serde_json::Value) + Send + Sync>;

/// Identifier returned by [`CdpSession::on`] for [`CdpSession::off`].
pub type CdpListenerId = u64;

struct Listener {
  id: CdpListenerId,
  callback: CdpEventCallback,
  once: bool,
}

#[derive(Default)]
struct ListenerRegistry {
  /// Exact protocol method (`"Network.requestWillBeSent"`) → listeners.
  by_method: FxHashMap<String, Vec<Listener>>,
  /// Listeners for every event (Playwright's `'event'` wildcard —
  /// invoked with `{ method, params }`).
  wildcard: Vec<Listener>,
}

struct SessionInner {
  transport: Arc<CdpTransport>,
  session_id: Arc<str>,
  /// Session id tapped for incoming events. Matches `session_id` on Chromium;
  /// on Lightpanda (which emits target events only on the target's first
  /// session) this points at the page's primary session while `session_id`
  /// remains the dedicated session for `send` and `detach`.
  event_session_id: Arc<str>,
  detached: AtomicBool,
  listeners: std::sync::Mutex<ListenerRegistry>,
  next_listener_id: AtomicU64,
  pump_started: AtomicBool,
  /// Requests that the pump run every event already queued, then answer.
  flushes: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<tokio::sync::oneshot::Sender<()>>>,
  /// Captured at attach time (always inside the driver's tokio
  /// runtime) so listener registration can spawn the event pump from
  /// ANY thread — NAPI `session.on(...)` runs on the Node main thread,
  /// where `tokio::spawn` would panic.
  runtime: tokio::runtime::Handle,
}

/// A raw CDP session attached to a page target or the browser target.
#[derive(Clone)]
pub struct CdpSession {
  inner: Arc<SessionInner>,
}

impl CdpSession {
  pub(crate) async fn attach_to_target(
    transport: Arc<CdpTransport>,
    target_id: &str,
    event_session_override: Option<&str>,
  ) -> Result<Self> {
    let result = transport
      .send(
        None,
        &ferridriver_cdp_proto::target::AttachToTarget {
          target_id,
          flatten: Some(true),
        },
      )
      .await?;
    let event_session_id = event_session_override.map_or_else(|| Arc::from(result.session_id.as_str()), Arc::from);
    Ok(Self::from_sessions(
      transport,
      Arc::from(result.session_id),
      event_session_id,
    ))
  }

  pub(crate) async fn attach_to_browser_target(transport: Arc<CdpTransport>) -> Result<Self> {
    let result = transport
      .send(None, &ferridriver_cdp_proto::target::AttachToBrowserTarget {})
      .await?;
    let sid: Arc<str> = Arc::from(result.session_id);
    Ok(Self::from_sessions(transport, Arc::clone(&sid), sid))
  }

  fn from_sessions(transport: Arc<CdpTransport>, session_id: Arc<str>, event_session_id: Arc<str>) -> Self {
    Self {
      inner: Arc::new(SessionInner {
        transport,
        session_id,
        event_session_id,
        detached: AtomicBool::new(false),
        listeners: std::sync::Mutex::new(ListenerRegistry::default()),
        next_listener_id: AtomicU64::new(1),
        pump_started: AtomicBool::new(false),
        flushes: std::sync::OnceLock::new(),
        runtime: tokio::runtime::Handle::current(),
      }),
    }
  }

  /// Send a raw protocol command on this session. Playwright:
  /// `cdpSession.send(method, params?)`.
  ///
  /// # Errors
  ///
  /// Errors if the session was detached or the protocol reports an error.
  pub async fn send(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
    self.send_with_options(method, params, CdpSendOptions::default()).await
  }

  /// Send a raw protocol command on this session with optional per-command
  /// timeout and cancellation signal. Playwright:
  /// `cdpSession.send(method, params?, options?: { timeout?: number; signal?: AbortSignal })`.
  ///
  /// # Errors
  ///
  /// Errors if the session was detached, the abort signal fired, the timeout
  /// elapsed, or the protocol reports an error.
  pub async fn send_with_options(
    &self,
    method: &str,
    params: serde_json::Value,
    options: CdpSendOptions,
  ) -> Result<serde_json::Value> {
    if self.inner.detached.load(Ordering::SeqCst) {
      return Err(FerriError::target_closed(Some(
        "Session already detached. Most likely the page has been closed.".to_string(),
      )));
    }
    let signal = options.signal.or_else(crate::abort::current);
    let fut = self
      .inner
      .transport
      .send_command(Some(&self.inner.session_id), method, &params);
    race_cdp_send(method, options.timeout, signal, fut).await
  }

  /// Detach the session. Playwright: `cdpSession.detach()` —
  /// `Runtime.runIfWaitingForDebugger` first (backend quirk,
  /// `crConnection.ts:181-184`), then root
  /// `Target.detachFromTarget { sessionId }`.
  ///
  /// # Errors
  ///
  /// Errors if the session was already detached or the protocol call fails.
  pub async fn detach(&self) -> Result<()> {
    if self.inner.detached.swap(true, Ordering::SeqCst) {
      return Err(FerriError::target_closed(Some(
        "Session already detached. Most likely the page has been closed.".to_string(),
      )));
    }
    let _ = self
      .inner
      .transport
      .send(
        Some(&self.inner.session_id),
        &ferridriver_cdp_proto::runtime::RunIfWaitingForDebugger {},
      )
      .await;
    self
      .inner
      .transport
      .send(
        None,
        &ferridriver_cdp_proto::target::DetachFromTarget {
          session_id: Some(&self.inner.session_id),
          target_id: None,
        },
      )
      .await?;
    Ok(())
  }

  /// Register a listener for one protocol event method. The callback
  /// receives the event's `params` object. Mirrors
  /// `cdpSession.on('Network.requestWillBeSent', params => ...)`.
  pub fn on(&self, method: &str, callback: CdpEventCallback) -> CdpListenerId {
    self.register(Some(method), callback, false)
  }

  /// One-shot variant of [`Self::on`].
  pub fn once(&self, method: &str, callback: CdpEventCallback) -> CdpListenerId {
    self.register(Some(method), callback, true)
  }

  /// Listener for EVERY protocol event on this session. The callback
  /// receives the full `{ method, params }` envelope (Playwright's
  /// `'event'` wildcard, `client/cdpSession.ts:33`).
  pub fn on_any(&self, callback: CdpEventCallback) -> CdpListenerId {
    self.register(None, callback, false)
  }

  /// One-shot variant of [`Self::on_any`].
  pub fn once_any(&self, callback: CdpEventCallback) -> CdpListenerId {
    self.register(None, callback, true)
  }

  /// Remove a previously registered listener.
  pub fn off(&self, id: CdpListenerId) {
    let mut registry = self
      .inner
      .listeners
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    registry.wildcard.retain(|l| l.id != id);
    for listeners in registry.by_method.values_mut() {
      listeners.retain(|l| l.id != id);
    }
  }

  fn register(&self, method: Option<&str>, callback: CdpEventCallback, once: bool) -> CdpListenerId {
    let id = self.inner.next_listener_id.fetch_add(1, Ordering::Relaxed);
    {
      let mut registry = self
        .inner
        .listeners
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      let listener = Listener { id, callback, once };
      match method {
        Some(m) => registry.by_method.entry(m.to_string()).or_default().push(listener),
        None => registry.wildcard.push(listener),
      }
    }
    self.ensure_pump();
    id
  }

  /// Wait until every event that reached this session before the call
  /// has been handed to its listeners. A command's reply arrives after
  /// the events sent ahead of it, so after awaiting one this sees them all.
  pub async fn flush(&self) {
    let Some(flushes) = self.inner.flushes.get() else {
      return;
    };
    let (done, drained) = tokio::sync::oneshot::channel();
    if flushes.send(done).is_ok() {
      let _ = drained.await;
    }
  }

  /// Spawn the event pump on first listener registration: drains the
  /// lossless session tap and dispatches to registered callbacks.
  fn ensure_pump(&self) {
    if self.inner.pump_started.swap(true, Ordering::SeqCst) {
      return;
    }
    let mut rx = self.inner.transport.tap_all_events(&self.inner.event_session_id);
    let (flush_tx, mut flushes) = tokio::sync::mpsc::unbounded_channel::<tokio::sync::oneshot::Sender<()>>();
    let _ = self.inner.flushes.set(flush_tx);
    let inner = Arc::downgrade(&self.inner);
    self.inner.runtime.spawn(async move {
      loop {
        tokio::select! {
          biased;
          Some(done) = flushes.recv() => {
            while let Ok(event) = rx.try_recv() {
              let Some(inner) = inner.upgrade() else { return };
              dispatch(&inner, &event);
            }
            let _ = done.send(());
          },
          event = rx.recv() => {
            let Some(event) = event else { break };
            let Some(inner) = inner.upgrade() else { break };
            dispatch(&inner, &event);
          },
        }
      }
    });
  }
}

/// Hand one session event to the listeners registered for it: method
/// listeners get `params`, wildcard listeners the `{ method, params }`
/// envelope (Playwright's `'event'`).
fn dispatch(inner: &SessionInner, event: &serde_json::Value) {
  if inner.detached.load(Ordering::SeqCst) {
    return;
  }
  let Some(method) = event.get("method").and_then(serde_json::Value::as_str) else {
    return;
  };
  let params = event.get("params").cloned().unwrap_or(serde_json::Value::Null);
  let (method_cbs, wildcard_cbs) = {
    let mut registry = inner
      .listeners
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let method_cbs: Vec<CdpEventCallback> = registry
      .by_method
      .get(method)
      .map_or_default(|ls| ls.iter().map(|l| Arc::clone(&l.callback)).collect());
    if let Some(listeners) = registry.by_method.get_mut(method) {
      listeners.retain(|l| !l.once);
    }
    let wildcard_cbs: Vec<CdpEventCallback> = registry.wildcard.iter().map(|l| Arc::clone(&l.callback)).collect();
    registry.wildcard.retain(|l| !l.once);
    (method_cbs, wildcard_cbs)
  };
  for cb in method_cbs {
    cb(params.clone());
  }
  for cb in wildcard_cbs {
    cb(serde_json::json!({ "method": method, "params": params.clone() }));
  }
}

/// Race a CDP command future against an optional per-command timeout and
/// optional [`AbortSignal`]. Pre-aborted signals fail immediately without
/// polling `fut`.
async fn race_cdp_send<T>(
  method: &str,
  timeout: Option<Duration>,
  signal: Option<AbortSignal>,
  fut: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
  if let Some(ref sig) = signal
    && sig.is_aborted()
  {
    return Err(sig.error());
  }
  let timed = async {
    match timeout.filter(|d| !d.is_zero()) {
      Some(duration) => {
        let timeout_ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        tokio::time::timeout(duration, fut)
          .await
          .map_err(|_| FerriError::timeout(format!("cdpSession.send({method})"), timeout_ms))?
      },
      None => fut.await,
    }
  };
  match signal {
    Some(sig) => {
      tokio::select! {
        biased;
        result = timed => result,
        () = sig.aborted() => Err(sig.error()),
      }
    },
    None => timed.await,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn race_cdp_send_resolves_when_command_completes_before_timeout() {
    let res = race_cdp_send("Runtime.evaluate", Some(Duration::from_secs(1)), None, async {
      Ok::<_, FerriError>(serde_json::json!({ "ok": true }))
    })
    .await
    .unwrap();
    assert_eq!(res, serde_json::json!({ "ok": true }));
  }

  #[tokio::test]
  async fn race_cdp_send_times_out_when_deadline_elapses() {
    let err = race_cdp_send(
      "Page.navigate",
      Some(Duration::from_millis(15)),
      None,
      std::future::pending::<Result<serde_json::Value>>(),
    )
    .await
    .unwrap_err();
    assert!(err.is_timeout_error(), "expected timeout error, got {err:?}");
    assert!(err.to_string().contains("Page.navigate"));
  }

  #[tokio::test]
  async fn race_cdp_send_zero_timeout_does_not_expire_immediately() {
    let res = race_cdp_send("Browser.getVersion", Some(Duration::ZERO), None, async {
      tokio::time::sleep(Duration::from_millis(5)).await;
      Ok::<_, FerriError>(42)
    })
    .await
    .unwrap();
    assert_eq!(res, 42);
  }

  #[tokio::test]
  async fn race_cdp_send_refuses_already_aborted_signal_without_running_future() {
    let ran = Arc::new(AtomicBool::new(false));
    let ran_inner = Arc::clone(&ran);
    let signal = AbortSignal::refused("already cancelled");
    let err = race_cdp_send("DOM.getDocument", None, Some(signal), async move {
      ran_inner.store(true, Ordering::SeqCst);
      Ok::<_, FerriError>(())
    })
    .await
    .unwrap_err();
    assert_eq!(err.name(), "AbortError");
    assert_eq!(err.to_string(), crate::abort::ABORTED);
    assert!(!ran.load(Ordering::SeqCst));
  }

  #[tokio::test]
  async fn race_cdp_send_aborts_in_flight_command_when_signal_fires() {
    let signal = AbortSignal::new();
    let aborter = signal.clone();
    tokio::spawn(async move {
      tokio::time::sleep(Duration::from_millis(10)).await;
      aborter.abort("user aborted");
    });
    let err = race_cdp_send(
      "Runtime.evaluate",
      Some(Duration::from_secs(5)),
      Some(signal),
      std::future::pending::<Result<serde_json::Value>>(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.name(), "AbortError");
    assert_eq!(err.to_string(), "user aborted");
  }
}
