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

use ferridriver_cdp_proto::{CdpEvent, Command};
use rustc_hash::FxHashMap;

use crate::abort::AbortSignal;
use crate::backend::cdp::transport::{CdpMessage, CdpTransport};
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

/// Callback invoked for every protocol event on the session with `(method, params)`.
pub type CdpWildcardCallback = Arc<dyn Fn(String, serde_json::Value) + Send + Sync>;

/// Callback handed every event ferridriver has a type for.
type TypedCallback = Arc<dyn Fn(&CdpEvent) + Send + Sync>;

/// Callback invoked once when the session closes (via `detach()` or transport/target close).
pub type CdpCloseCallback = Arc<dyn Fn() + Send + Sync>;

/// Identifier returned by [`CdpSession::on`] for [`CdpSession::off`].
pub type CdpListenerId = u64;

struct Listener {
  id: CdpListenerId,
  callback: CdpEventCallback,
  once: bool,
}

struct WildcardListener {
  id: CdpListenerId,
  callback: CdpWildcardCallback,
  once: bool,
}

struct CloseListener {
  id: CdpListenerId,
  callback: CdpCloseCallback,
}

#[derive(Default)]
struct ListenerRegistry {
  /// Exact protocol method (`"Network.requestWillBeSent"`) → listeners.
  by_method: FxHashMap<String, Vec<Listener>>,
  /// Listeners for every event (Playwright's `'event'` wildcard —
  /// invoked lazily with `(method, params)`).
  wildcard: Vec<WildcardListener>,
  /// Listeners for events by their type.
  typed: Vec<(CdpListenerId, TypedCallback)>,
  /// Listeners for session close (Playwright's `'close'`).
  close: Vec<CloseListener>,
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
  /// Whether `'close'` has already fired (ensures strictly-once delivery).
  close_emitted: AtomicBool,
  /// Broadcast channel notified once when the session closes.
  close_tx: tokio::sync::broadcast::Sender<()>,
  /// Fast-path guard: `true` only while at least one wildcard `'event'`
  /// listener is registered, so normal runs avoid wildcard cloning/dispatch.
  has_wildcard: AtomicBool,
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
  /// Attach a session of its own to a target.
  ///
  /// # Errors
  ///
  /// Returns a protocol error when the target is gone.
  pub async fn attach_to_target(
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
    let (close_tx, _) = tokio::sync::broadcast::channel(8);
    Self {
      inner: Arc::new(SessionInner {
        transport,
        session_id,
        event_session_id,
        detached: AtomicBool::new(false),
        close_emitted: AtomicBool::new(false),
        close_tx,
        has_wildcard: AtomicBool::new(false),
        listeners: std::sync::Mutex::new(ListenerRegistry::default()),
        next_listener_id: AtomicU64::new(1),
        pump_started: AtomicBool::new(false),
        flushes: std::sync::OnceLock::new(),
        runtime: tokio::runtime::Handle::current(),
      }),
    }
  }

  /// Whether this session has been detached or its underlying connection closed.
  #[must_use]
  pub fn is_closed(&self) -> bool {
    self.inner.close_emitted.load(Ordering::Acquire)
      || self.inner.detached.load(Ordering::Acquire)
      || self.inner.transport.is_disconnected()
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

  /// Send a command of [`crate::cdp`] and read its answer by type.
  ///
  /// ```no_run
  /// # async fn hold(session: ferridriver::cdp_session::CdpSession) -> ferridriver::Result<()> {
  /// use ferridriver::cdp::runtime::Evaluate;
  /// let answer = session
  ///   .execute(&Evaluate { expression: "1 + 1", ..Evaluate::default() })
  ///   .await?;
  /// assert_eq!(answer.result.value, Some(2.into()));
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// Those of [`Self::send_with_options`].
  pub async fn execute<C: Command>(&self, command: &C) -> Result<C::Response> {
    self.execute_with_options(command, CdpSendOptions::default()).await
  }

  /// [`Self::execute`] with a timeout and a cancellation signal of its own.
  ///
  /// # Errors
  ///
  /// Those of [`Self::send_with_options`].
  pub async fn execute_with_options<C: Command>(&self, command: &C, options: CdpSendOptions) -> Result<C::Response> {
    let answer = self.inner.transport.send(Some(&self.inner.session_id), command);
    self.race(C::METHOD, options, answer).await
  }

  async fn race<T>(
    &self,
    method: &str,
    options: CdpSendOptions,
    answer: impl std::future::Future<Output = Result<T>>,
  ) -> Result<T> {
    if self.inner.detached.load(Ordering::SeqCst) {
      return Err(FerriError::target_closed(Some(
        "Session already detached. Most likely the page has been closed.".to_string(),
      )));
    }
    let signal = options.signal.or_else(crate::abort::current);
    race_cdp_send(method, options.timeout, signal, answer).await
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
    let answer = self
      .inner
      .transport
      .send_raw(Some(&self.inner.session_id), method, &params);
    self.race(method, options, answer).await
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
    let detach_result = self
      .inner
      .transport
      .send(
        None,
        &ferridriver_cdp_proto::target::DetachFromTarget {
          session_id: Some(&self.inner.session_id),
          ..Default::default()
        },
      )
      .await;
    emit_close(&self.inner);
    detach_result?;
    Ok(())
  }

  /// Register a listener for one protocol event method. The callback
  /// receives the event's `params` object. Mirrors
  /// `cdpSession.on('Network.requestWillBeSent', params => ...)`.
  pub fn on(&self, method: &str, callback: CdpEventCallback) -> CdpListenerId {
    self.register_method(method, callback, false)
  }

  /// One-shot variant of [`Self::on`].
  pub fn once(&self, method: &str, callback: CdpEventCallback) -> CdpListenerId {
    self.register_method(method, callback, true)
  }

  /// Have `callback` see every event of this session that [`crate::cdp`] has
  /// a type for.
  pub fn listen(&self, callback: impl Fn(&CdpEvent) + Send + Sync + 'static) -> CdpListenerId {
    let id = self.inner.next_listener_id.fetch_add(1, Ordering::Relaxed);
    self
      .inner
      .listeners
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .typed
      .push((id, Arc::new(callback)));
    self.ensure_pump();
    id
  }

  /// Register a lazy wildcard listener for EVERY protocol event on this
  /// session (Playwright 1.59 `'event'`). Delivers `(method, params)` only
  /// when at least one wildcard subscriber is active.
  pub fn on_event(&self, callback: CdpWildcardCallback) -> CdpListenerId {
    self.register_wildcard(callback, false)
  }

  /// One-shot variant of [`Self::on_event`].
  pub fn once_event(&self, callback: CdpWildcardCallback) -> CdpListenerId {
    self.register_wildcard(callback, true)
  }

  /// Listener for EVERY protocol event on this session. The callback
  /// receives the `{ method, params }` envelope (Playwright's `'event'`
  /// wildcard, `client/cdpSession.ts:33`).
  pub fn on_any(&self, callback: CdpEventCallback) -> CdpListenerId {
    self.on_event(Arc::new(move |method, params| {
      callback(serde_json::json!({ "method": method, "params": params }));
    }))
  }

  /// One-shot variant of [`Self::on_any`].
  pub fn once_any(&self, callback: CdpEventCallback) -> CdpListenerId {
    self.once_event(Arc::new(move |method, params| {
      callback(serde_json::json!({ "method": method, "params": params }));
    }))
  }

  /// Register a lifecycle listener invoked once when this session closes
  /// (either via [`Self::detach`] or because the underlying target/transport
  /// closed). Mirrors Playwright 1.59's `cdpSession.on('close', ...)`.
  pub fn on_close(&self, callback: CdpCloseCallback) -> CdpListenerId {
    self.register_close(callback)
  }

  /// One-shot variant of [`Self::on_close`] (equivalent since `'close'`
  /// fires at most once).
  pub fn once_close(&self, callback: CdpCloseCallback) -> CdpListenerId {
    self.register_close(callback)
  }

  /// Subscribe to the idempotent `'close'` broadcast notification.
  #[must_use]
  pub fn subscribe_close(&self) -> tokio::sync::broadcast::Receiver<()> {
    let rx = self.inner.close_tx.subscribe();
    self.ensure_pump();
    rx
  }

  /// Have listener `id` called before the others of its event, as Node's
  /// `prependListener` does.
  pub fn bring_to_front(&self, id: CdpListenerId) {
    let mut registry = self
      .inner
      .listeners
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    registry.wildcard.sort_by_key(|l| l.id != id);
    registry.close.sort_by_key(|l| l.id != id);
    for listeners in registry.by_method.values_mut() {
      listeners.sort_by_key(|l| l.id != id);
    }
  }

  /// Remove a previously registered listener (method, wildcard `'event'`,
  /// or `'close'`).
  pub fn off(&self, id: CdpListenerId) {
    let mut registry = self
      .inner
      .listeners
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    registry.wildcard.retain(|l| l.id != id);
    if registry.wildcard.is_empty() {
      self.inner.has_wildcard.store(false, Ordering::Release);
    }
    registry.typed.retain(|(typed, _)| *typed != id);
    registry.close.retain(|l| l.id != id);
    for listeners in registry.by_method.values_mut() {
      listeners.retain(|l| l.id != id);
    }
  }

  fn register_method(&self, method: &str, callback: CdpEventCallback, once: bool) -> CdpListenerId {
    let id = self.inner.next_listener_id.fetch_add(1, Ordering::Relaxed);
    {
      let mut registry = self
        .inner
        .listeners
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      registry
        .by_method
        .entry(method.to_string())
        .or_default()
        .push(Listener { id, callback, once });
    }
    self.ensure_pump();
    id
  }

  fn register_wildcard(&self, callback: CdpWildcardCallback, once: bool) -> CdpListenerId {
    let id = self.inner.next_listener_id.fetch_add(1, Ordering::Relaxed);
    {
      let mut registry = self
        .inner
        .listeners
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      registry.wildcard.push(WildcardListener { id, callback, once });
      self.inner.has_wildcard.store(true, Ordering::Release);
    }
    self.ensure_pump();
    id
  }

  fn register_close(&self, callback: CdpCloseCallback) -> CdpListenerId {
    let id = self.inner.next_listener_id.fetch_add(1, Ordering::Relaxed);
    if !self.inner.close_emitted.load(Ordering::Acquire) {
      let mut registry = self
        .inner
        .listeners
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      if !self.inner.close_emitted.load(Ordering::Acquire) {
        registry.close.push(CloseListener { id, callback });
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
  /// lossless session tap and dispatches to registered callbacks, and
  /// watches for target detach / transport close to emit `'close'` once.
  fn ensure_pump(&self) {
    if self.inner.pump_started.swap(true, Ordering::SeqCst) {
      return;
    }
    let mut rx = self.inner.transport.tap_all_events(&self.inner.event_session_id);
    let mut detached_rx = self
      .inner
      .transport
      .tap_event_methods(&["Target.detachedFromTarget"], None);
    let mut transport_closed = self.inner.transport.closed();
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
            let Some(event) = event else {
              if let Some(inner) = inner.upgrade() {
                emit_close(&inner);
              }
              break;
            };
            let Some(inner) = inner.upgrade() else { break };
            dispatch(&inner, &event);
          },
          detached = detached_rx.recv() => {
            if let Some(event) = detached {
              let Some(inner) = inner.upgrade() else { break };
              let gone = match event.event() {
                Some(CdpEvent::TargetDetachedFromTarget(event)) => Some(event.session_id.as_str()),
                _ => None,
              };
              if gone == Some(&*inner.session_id) || gone == Some(&*inner.event_session_id) {
                while let Ok(ev) = rx.try_recv() {
                  dispatch(&inner, &ev);
                }
                emit_close(&inner);
                break;
              }
            } else {
              if let Some(inner) = inner.upgrade() {
                emit_close(&inner);
              }
              break;
            }
          },
          () = &mut transport_closed => {
            if let Some(inner) = inner.upgrade() {
              emit_close(&inner);
            }
            break;
          },
        }
      }
    });
  }
}

/// Fire `'close'` strictly once per session lifetime and drop retained
/// close callbacks.
fn emit_close(inner: &SessionInner) {
  if inner.close_emitted.swap(true, Ordering::AcqRel) {
    return;
  }
  inner.detached.store(true, Ordering::Release);
  let _ = inner.close_tx.send(());
  let close_cbs: Vec<CdpCloseCallback> = {
    let mut registry = inner
      .listeners
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    registry.close.drain(..).map(|l| l.callback).collect()
  };
  for cb in close_cbs {
    cb();
  }
}

/// Hand one session event to the listeners registered for it: method
/// listeners get `params`, wildcard listeners lazily get `(method, params)`
/// only when at least one wildcard subscriber is active.
fn dispatch(inner: &SessionInner, message: &CdpMessage) {
  if inner.detached.load(Ordering::Acquire) {
    return;
  }
  let method = message.method();
  let has_wildcard = inner.has_wildcard.load(Ordering::Acquire);
  let (typed, method_cbs, wildcard_cbs) = {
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
      if listeners.is_empty() {
        registry.by_method.remove(method);
      }
    }
    let wildcard_cbs: Vec<CdpWildcardCallback> = if has_wildcard {
      let cbs = registry.wildcard.iter().map(|l| Arc::clone(&l.callback)).collect();
      registry.wildcard.retain(|l| !l.once);
      if registry.wildcard.is_empty() {
        inner.has_wildcard.store(false, Ordering::Release);
      }
      cbs
    } else {
      Vec::new()
    };
    let typed: Vec<TypedCallback> = registry
      .typed
      .iter()
      .map(|(_, callback)| Arc::clone(callback))
      .collect();
    (typed, method_cbs, wildcard_cbs)
  };
  if !typed.is_empty()
    && let Some(event) = message.event()
  {
    for callback in typed {
      callback(event);
    }
  }
  if method_cbs.is_empty() && wildcard_cbs.is_empty() {
    return;
  }
  let params: serde_json::Value = serde_json::from_str(message.params()).unwrap_or_default();
  let method_count = method_cbs.len();
  let wildcard_count = wildcard_cbs.len();
  if method_count == 1 && wildcard_count == 0 {
    if let Some(cb) = method_cbs.into_iter().next() {
      cb(params);
    }
    return;
  }
  if method_count == 0 && wildcard_count == 1 {
    if let Some(cb) = wildcard_cbs.into_iter().next() {
      cb(method.to_string(), params);
    }
    return;
  }
  for cb in method_cbs {
    cb(params.clone());
  }
  if !wildcard_cbs.is_empty() {
    let method_owned = method.to_string();
    for (idx, cb) in wildcard_cbs.into_iter().enumerate() {
      if idx + 1 == wildcard_count {
        cb(method_owned, params);
        break;
      }
      cb(method_owned.clone(), params.clone());
    }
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

  fn test_session(session_id: &str) -> (CdpSession, Arc<crate::backend::cdp::transport::CdpDispatcher>) {
    let dispatcher = Arc::new(crate::backend::cdp::transport::CdpDispatcher::new());
    let transport = Arc::new(CdpTransport::from_test_dispatcher(Arc::clone(&dispatcher)));
    let sid: Arc<str> = Arc::from(session_id);
    let session = CdpSession::from_sessions(transport, Arc::clone(&sid), sid);
    (session, dispatcher)
  }

  #[tokio::test]
  async fn close_event_fires_once_on_target_detach_and_is_idempotent() {
    let (session, dispatcher) = test_session("sess-close-1");
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count_cb = Arc::clone(&count);
    session.on_close(Arc::new(move || {
      count_cb.fetch_add(1, Ordering::SeqCst);
    }));
    let mut close_rx = session.subscribe_close();
    assert!(!session.is_closed());

    // Unrelated session detach must not close this session.
    dispatcher.dispatch_message(br#"{"method":"Target.detachedFromTarget","params":{"sessionId":"other-sess"}}"#);
    session.flush().await;
    assert!(!session.is_closed());
    assert_eq!(count.load(Ordering::SeqCst), 0);

    // Matching session detach emits 'close' once.
    dispatcher.dispatch_message(br#"{"method":"Target.detachedFromTarget","params":{"sessionId":"sess-close-1"}}"#);
    tokio::time::timeout(Duration::from_secs(2), close_rx.recv())
      .await
      .expect("close broadcast")
      .expect("channel open");
    assert!(session.is_closed());
    assert_eq!(count.load(Ordering::SeqCst), 1);

    // Subsequent disconnect + explicit emit_close must NOT fire a second time.
    dispatcher.fail_all_pending("transport closed");
    emit_close(&session.inner);
    assert_eq!(count.load(Ordering::SeqCst), 1);
  }

  #[tokio::test]
  async fn close_event_fires_once_on_transport_disconnect_and_respects_off() {
    let (session, dispatcher) = test_session("sess-close-2");
    let fired = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let removed = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let fired_cb = Arc::clone(&fired);
    session.once_close(Arc::new(move || {
      fired_cb.fetch_add(1, Ordering::SeqCst);
    }));
    let removed_cb = Arc::clone(&removed);
    let removed_id = session.on_close(Arc::new(move || {
      removed_cb.fetch_add(1, Ordering::SeqCst);
    }));
    session.off(removed_id);

    let mut close_rx = session.subscribe_close();
    dispatcher.fail_all_pending("eof");
    tokio::time::timeout(Duration::from_secs(2), close_rx.recv())
      .await
      .expect("close on disconnect")
      .expect("channel open");

    assert!(session.is_closed());
    assert_eq!(fired.load(Ordering::SeqCst), 1);
    assert_eq!(removed.load(Ordering::SeqCst), 0);
  }

  #[tokio::test]
  async fn wildcard_event_forwards_lazily_and_clears_fast_path_flag() {
    let (session, dispatcher) = test_session("sess-wild-1");
    assert!(!session.inner.has_wildcard.load(Ordering::Acquire));

    let method_seen = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let method_seen_cb = Arc::clone(&method_seen);
    session.on(
      "Page.loadEventFired",
      Arc::new(move |params| {
        method_seen_cb.lock().unwrap().push(params);
      }),
    );
    // Method-only subscription keeps wildcard fast-path disabled.
    assert!(!session.inner.has_wildcard.load(Ordering::Acquire));

    dispatcher
      .dispatch_message(br#"{"sessionId":"sess-wild-1","method":"Page.loadEventFired","params":{"timestamp":1.5}}"#);
    session.flush().await;
    assert_eq!(method_seen.lock().unwrap().len(), 1);

    // Subscribe wildcard 'event' (both persistent and once).
    let wild_seen = Arc::new(std::sync::Mutex::new(Vec::<(String, serde_json::Value)>::new()));
    let wild_seen_cb = Arc::clone(&wild_seen);
    let wild_id = session.on_event(Arc::new(move |method, params| {
      wild_seen_cb.lock().unwrap().push((method, params));
    }));
    let once_seen = Arc::new(std::sync::Mutex::new(Vec::<(String, serde_json::Value)>::new()));
    let once_seen_cb = Arc::clone(&once_seen);
    session.once_event(Arc::new(move |method, params| {
      once_seen_cb.lock().unwrap().push((method, params));
    }));
    assert!(session.inner.has_wildcard.load(Ordering::Acquire));

    dispatcher.dispatch_message(
      br#"{"sessionId":"sess-wild-1","method":"Network.requestWillBeSent","params":{"requestId":"r1"}}"#,
    );
    dispatcher
      .dispatch_message(br#"{"sessionId":"sess-wild-1","method":"Runtime.consoleAPICalled","params":{"type":"log"}}"#);
    session.flush().await;

    assert_eq!(
      *wild_seen.lock().unwrap(),
      vec![
        (
          "Network.requestWillBeSent".to_string(),
          serde_json::json!({ "requestId": "r1" }),
        ),
        (
          "Runtime.consoleAPICalled".to_string(),
          serde_json::json!({ "type": "log" }),
        ),
      ]
    );
    assert_eq!(
      *once_seen.lock().unwrap(),
      vec![(
        "Network.requestWillBeSent".to_string(),
        serde_json::json!({ "requestId": "r1" }),
      )]
    );

    // Removing the last wildcard listener flips the lazy fast-path flag back to false.
    session.off(wild_id);
    assert!(!session.inner.has_wildcard.load(Ordering::Acquire));

    dispatcher.dispatch_message(
      br#"{"sessionId":"sess-wild-1","method":"Page.frameNavigated","params":{"frame":{"id":"f1"}}}"#,
    );
    session.flush().await;
    assert_eq!(wild_seen.lock().unwrap().len(), 2);
  }
}
