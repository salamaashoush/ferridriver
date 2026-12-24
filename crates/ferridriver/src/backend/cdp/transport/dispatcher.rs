//! `CdpDispatcher` message routing, response correlation, and lifecycle dispatch.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use ferridriver_cdp_proto::CdpEvent;
use ferridriver_cdp_proto::page::Frame;
use tokio::sync::{broadcast, oneshot};

use crate::backend::NavLifecycle;
use crate::backend::json_scan;
use crate::error::{FerriError, Result};

use super::{
  AtomicU64, CdpDispatcher, CdpMessage, CdpResult, EVENT_BROADCAST_CAPACITY, EventTap, IframeTargetEvent,
  IframeTargetSubscription, LifecycleTracker, PendingCommand, PendingEntry, RttStats, SessionDirty, attached_session,
  global_rtt_stats, is_clean_session_command, lock_or_recover, rtt_stats_enabled, send_to_taps, send_to_taps_read,
  truncate_for_log,
};

impl CdpDispatcher {
  pub(crate) fn new() -> Self {
    let (event_tx, _) = broadcast::channel(EVENT_BROADCAST_CAPACITY);
    Self {
      disconnected: std::sync::atomic::AtomicBool::new(false),
      next_id: AtomicU64::new(1),
      pending: Arc::new(DashMap::default()),
      lifecycle_trackers: Arc::new(DashMap::default()),
      iframe_targets: std::sync::Mutex::default(),
      context_snapshots: std::sync::Mutex::default(),
      event_tx: arc_swap::ArcSwapOption::from(Some(Arc::new(event_tx))),
      method_event_txs: Arc::new(DashMap::default()),
      domain_event_txs: Arc::new(DashMap::default()),
      method_taps: Arc::new(DashMap::default()),
      domain_taps: Arc::new(DashMap::default()),
      wildcard_taps: Arc::new(std::sync::Mutex::new(Vec::new())),
      has_wildcard_taps: std::sync::atomic::AtomicBool::new(false),
      rtt_stats: Arc::new(std::sync::Mutex::new(RttStats::default())),
      session_dirty: std::sync::Mutex::default(),
      permissions_dirty_contexts: std::sync::Mutex::default(),
      permissions_dirty_global: std::sync::atomic::AtomicBool::new(false),
      cookies_dirty_contexts: std::sync::Mutex::default(),
      cookies_dirty_global: std::sync::atomic::AtomicBool::new(false),
    }
  }

  pub(crate) fn take_session_dirty(&self, session_id: &str) -> SessionDirty {
    lock_or_recover(&self.session_dirty)
      .remove(session_id)
      .unwrap_or_default()
  }

  pub(crate) fn reset_session_dirty(&self, session_id: &str) {
    lock_or_recover(&self.session_dirty).remove(session_id);
  }

  fn mark_session_dirty(&self, session_id: &str, pointer: bool, network: bool, session_state: bool) {
    if !pointer && !network && !session_state {
      return;
    }
    let mut map = lock_or_recover(&self.session_dirty);
    if let Some(flags) = map.get_mut(session_id) {
      flags.pointer |= pointer;
      flags.network |= network;
      flags.session_state |= session_state;
    } else {
      map.insert(
        session_id.to_string(),
        SessionDirty {
          pointer,
          session_state,
          network,
        },
      );
    }
  }

  pub(crate) fn mark_pointer_dirty(&self, session_id: &str) {
    self.mark_session_dirty(session_id, true, false, false);
  }

  pub(crate) fn mark_session_state_dirty(&self, session_id: &str) {
    self.mark_session_dirty(session_id, false, false, true);
  }

  pub(crate) fn take_permissions_dirty(&self, browser_context_id: &str) -> bool {
    let ctx_dirty = lock_or_recover(&self.permissions_dirty_contexts).remove(browser_context_id);
    ctx_dirty || self.permissions_dirty_global.load(Ordering::Acquire)
  }

  pub(crate) fn take_cookies_dirty(&self, browser_context_id: &str) -> bool {
    let ctx_dirty = lock_or_recover(&self.cookies_dirty_contexts).remove(browser_context_id);
    ctx_dirty || self.cookies_dirty_global.load(Ordering::Acquire)
  }

  pub(crate) fn tap_iframe_targets(&self) -> IframeTargetSubscription {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut targets = lock_or_recover(&self.iframe_targets);
    if self.is_disconnected() {
      let _ = sender.send(IframeTargetEvent::Closed);
    } else {
      for event in &targets.attached {
        let _ = sender.send(IframeTargetEvent::Target(Arc::clone(event)));
      }
      targets.taps.push(sender.clone());
    }
    IframeTargetSubscription {
      events: receiver,
      checkpoints: sender,
    }
  }

  pub(crate) fn tap_event_methods(
    &self,
    methods: &'static [&'static str],
    session_id: Option<&str>,
  ) -> tokio::sync::mpsc::UnboundedReceiver<Arc<CdpMessage>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    for method in methods {
      self.method_taps.entry(method).or_default().push(EventTap {
        session: session_id.map(str::to_string),
        tx: tx.clone(),
        tree: false,
        strict: false,
      });
    }
    if self.is_disconnected() {
      self.method_taps.clear();
    }
    rx
  }

  /// Lossless, wire-ordered tap of EVERY event carried by exactly one
  /// session (strict match — browser-scoped events do not leak into a
  /// page-session stream). Backs the public `CDPSession` event surface.
  pub(crate) fn tap_all_events(&self, session_id: &str) -> tokio::sync::mpsc::UnboundedReceiver<Arc<CdpMessage>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut taps = lock_or_recover(&self.wildcard_taps);
    if !self.is_disconnected() {
      taps.push(EventTap {
        session: Some(session_id.to_string()),
        tx,
        tree: false,
        strict: true,
      });
      self.has_wildcard_taps.store(true, Ordering::Release);
    }
    rx
  }

  pub(crate) fn tap_event_domains(
    &self,
    domains: &'static [&'static str],
    session_id: Option<&str>,
  ) -> tokio::sync::mpsc::UnboundedReceiver<Arc<CdpMessage>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    for domain in domains {
      self.domain_taps.entry(domain).or_default().push(EventTap {
        session: session_id.map(str::to_string),
        tx: tx.clone(),
        tree: false,
        strict: false,
      });
    }
    if self.is_disconnected() {
      self.domain_taps.clear();
    }
    rx
  }

  /// See [`CdpTransport::tap_requests`]. Frames that are there already are
  /// replayed as if they attached now.
  pub(crate) fn tap_requests(&self, session_id: Option<&str>) -> tokio::sync::mpsc::UnboundedReceiver<Arc<CdpMessage>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let targets = lock_or_recover(&self.iframe_targets);
    for (domain, tree) in [("Page", false), ("Network", true), ("Target", true)] {
      self.domain_taps.entry(domain).or_default().push(EventTap {
        session: session_id.map(str::to_string),
        tx: tx.clone(),
        tree,
        strict: false,
      });
    }
    let mut tree = vec![session_id];
    for message in &targets.attached {
      if let Some(child) = attached_session(message)
        && tree.contains(&message.session())
      {
        tree.push(Some(child));
        self.grow_taps(message.session(), child, Some(&tx));
        let _ = tx.send(Arc::clone(message));
      }
    }
    drop(targets);
    if self.is_disconnected() {
      self.domain_taps.clear();
    }
    rx
  }

  /// Have the taps of `parent` that follow its tree, or `only` that one, hear
  /// of `child` as well.
  fn grow_taps(
    &self,
    parent: Option<&str>,
    child: &str,
    only: Option<&tokio::sync::mpsc::UnboundedSender<Arc<CdpMessage>>>,
  ) {
    for domain in ["Network", "Target"] {
      let Some(mut taps) = self.domain_taps.get_mut(domain) else {
        continue;
      };
      let grown: Vec<EventTap> = taps
        .iter()
        .filter(|tap| tap.tree && tap.session.is_some() && tap.session.as_deref() == parent)
        .filter(|tap| only.is_none_or(|only| only.same_channel(&tap.tx)))
        .map(|tap| EventTap {
          session: Some(child.to_string()),
          tx: tap.tx.clone(),
          tree: true,
          strict: true,
        })
        .collect();
      taps.extend(grown);
    }
  }

  fn cut_taps(&self, session: &str) {
    for domain in ["Network", "Target"] {
      if let Some(mut taps) = self.domain_taps.get_mut(domain) {
        taps.retain(|tap| !tap.tree || tap.session.as_deref() != Some(session));
      }
    }
  }

  pub(crate) fn register_lifecycle_tracker(&self, session_id: &str, tracker: LifecycleTracker) {
    // Replay and registration share the event lock so live events cannot overtake the snapshot.
    let snapshots = lock_or_recover(&self.context_snapshots);
    if let Some(contexts) = snapshots.0.get(session_id) {
      for context in contexts.values() {
        (tracker.frame_observer)(&context.message);
      }
    }
    self.lifecycle_trackers.insert(session_id.to_string(), tracker);
    if self.is_disconnected() {
      self.lifecycle_trackers.clear();
    }
  }

  /// Drop the lifecycle tracker and every tap belonging to
  /// `session_id`. See [`CdpTransport::unregister_session`].
  pub(crate) fn unregister_session(&self, session_id: &str) {
    if session_id.is_empty() {
      return;
    }
    self.lifecycle_trackers.remove(session_id);
    lock_or_recover(&self.iframe_targets).forget_session(session_id);
    let drop_session = |taps: &mut Vec<EventTap>| taps.retain(|t| t.session.as_deref() != Some(session_id));
    for mut entry in self.method_taps.iter_mut() {
      drop_session(entry.value_mut());
    }
    for mut entry in self.domain_taps.iter_mut() {
      drop_session(entry.value_mut());
    }
    {
      let mut wildcard = lock_or_recover(&self.wildcard_taps);
      drop_session(&mut wildcard);
      if wildcard.is_empty() {
        self.has_wildcard_taps.store(false, Ordering::Release);
      }
    }
  }

  pub(crate) fn subscribe_events(&self) -> broadcast::Receiver<Arc<CdpMessage>> {
    self
      .event_tx
      .load()
      .as_ref()
      .map_or_else(|| broadcast::channel(1).1, |sender| sender.subscribe())
  }

  pub(crate) fn subscribe_event_method(&self, method: &'static str) -> broadcast::Receiver<Arc<CdpMessage>> {
    let receiver = match self.method_event_txs.entry(method) {
      Entry::Occupied(entry) => entry.get().subscribe(),
      Entry::Vacant(entry) => {
        let (tx, rx) = broadcast::channel(EVENT_BROADCAST_CAPACITY);
        entry.insert(tx);
        rx
      },
    };
    if self.is_disconnected() {
      self.method_event_txs.clear();
    }
    receiver
  }

  pub(crate) fn subscribe_event_domain(&self, domain: &'static str) -> broadcast::Receiver<Arc<CdpMessage>> {
    let receiver = match self.domain_event_txs.entry(domain) {
      Entry::Occupied(entry) => entry.get().subscribe(),
      Entry::Vacant(entry) => {
        let (tx, rx) = broadcast::channel(EVENT_BROADCAST_CAPACITY);
        entry.insert(tx);
        rx
      },
    };
    if self.is_disconnected() {
      self.domain_event_txs.clear();
    }
    receiver
  }

  /// Drain every in-flight `send_command` oneshot and deliver a
  /// `target_closed` error. Called by the reader task on EOF / error
  /// so callers don't block on responses that will never arrive.
  /// Whether the connection to the browser has ended.
  ///
  /// Set once by the reader task on EOF. A browser that crashed or was
  /// OOM-killed leaves its instance entry behind otherwise, and every
  /// later session routed to that name gets `TargetClosed` forever
  /// instead of a fresh browser.
  pub(crate) fn is_disconnected(&self) -> bool {
    self.disconnected.load(std::sync::atomic::Ordering::Acquire)
  }

  pub(crate) fn fail_all_pending(&self, reason: &str) {
    self.disconnected.store(true, std::sync::atomic::Ordering::Release);
    self.event_tx.store(None);
    self.method_event_txs.clear();
    self.domain_event_txs.clear();
    self.method_taps.clear();
    self.domain_taps.clear();
    lock_or_recover(&self.wildcard_taps).clear();
    self.has_wildcard_taps.store(false, Ordering::Release);
    lock_or_recover(&self.context_snapshots).0.clear();
    lock_or_recover(&self.session_dirty).clear();
    lock_or_recover(&self.permissions_dirty_contexts).clear();
    lock_or_recover(&self.cookies_dirty_contexts).clear();
    self.lifecycle_trackers.clear();
    {
      let mut targets = lock_or_recover(&self.iframe_targets);
      targets.attached.clear();
      for tap in &targets.taps {
        let _ = tap.send(IframeTargetEvent::Closed);
      }
      targets.taps.clear();
    }
    // `DashMap::iter_mut` would hold shard locks; collect keys first.
    let keys: Vec<u64> = self.pending.iter().map(|e| *e.key()).collect();
    for id in keys {
      if let Some((_, entry)) = self.pending.remove(&id) {
        let _ = entry.tx.send(Err(FerriError::target_closed(Some(reason.to_string()))));
      }
    }
  }

  pub(crate) fn pending_command(&self, id: u64) -> PendingCommand<'_> {
    PendingCommand {
      dispatcher: self,
      id: Some(id),
    }
  }

  #[cfg(test)]
  pub(crate) fn pending_count(&self) -> usize {
    self.pending.len()
  }

  /// Drop the in-flight entry for `id` after a send failure or response
  /// timeout. Without this the entry lives in the map until transport
  /// teardown — a browser that stops responding but keeps the pipe open
  /// grows the map by one entry per retried command.
  pub(crate) fn forget_pending(&self, id: u64) {
    self.pending.remove(&id);
  }

  fn fail_session_pending(&self, detached_session: &[u8]) {
    if let Ok(session) = std::str::from_utf8(detached_session) {
      lock_or_recover(&self.context_snapshots).0.remove(session);
    }
    let requests: Vec<u64> = self
      .pending
      .iter()
      .filter(|entry| {
        entry
          .session_id
          .as_deref()
          .is_some_and(|id| id.as_bytes() == detached_session)
      })
      .map(|entry| *entry.key())
      .collect();
    for id in requests {
      if let Some((_, entry)) = self.pending.remove(&id) {
        let _ = entry
          .tx
          .send(Err(FerriError::target_closed(Some("CDP session detached".into()))));
      }
    }
  }

  /// Write a command as NUL-terminated JSON and register for its answer.
  ///
  /// Fails at once when the transport is known to be dead: the writer has
  /// stopped reading by then, and the caller would wait its whole budget
  /// for an answer that can never come.
  pub(crate) fn build_command<P: serde::Serialize + ?Sized>(
    &self,
    session_id: Option<&str>,
    method: &str,
    params: &P,
  ) -> Result<(u64, Vec<u8>, oneshot::Receiver<CdpResult>)> {
    use std::io::Write as _;

    if self.is_disconnected() {
      return Err(FerriError::target_closed(Some(format!(
        "browser connection is closed (sending {method})"
      ))));
    }
    let id = self.next_id.fetch_add(1, Ordering::Relaxed);
    let mut data = Vec::with_capacity(128 + method.len() + session_id.map_or(0, str::len));
    let _ = write!(data, r#"{{"id":{id},"method":"{method}","params":"#);
    let params_start = data.len();
    serde_json::to_writer(&mut data, params).map_err(|e| FerriError::Backend(format!("Serialize: {e}")))?;
    let params_end = data.len();

    self.record_dirty(session_id, method, &data[params_start..params_end]);

    if let Some(sid) = session_id {
      let _ = write!(data, r#","sessionId":"{sid}"}}"#);
    } else {
      data.push(b'}');
    }
    data.push(0);

    if tracing::enabled!(target: "ferridriver::cdp::send", tracing::Level::DEBUG) {
      let params_str = std::str::from_utf8(&data[params_start..params_end]).unwrap_or("");
      tracing::debug!(
        target: "ferridriver::cdp::send",
        id,
        method,
        params = truncate_for_log(params_str, 200),
        "CDP >>",
      );
    }

    let rx = self.register_command(id, session_id, method)?;
    Ok((id, data, rx))
  }

  fn record_dirty(&self, session_id: Option<&str>, method: &str, params_bytes: &[u8]) {
    if method == "Browser.grantPermissions" {
      let ctx = json_scan::json_string(json_scan::json_field(params_bytes, b"browserContextId"));
      if let Ok(ctx_id) = std::str::from_utf8(ctx)
        && !ctx_id.is_empty()
      {
        lock_or_recover(&self.permissions_dirty_contexts).insert(ctx_id.to_string());
      } else {
        self.permissions_dirty_global.store(true, Ordering::Release);
      }
    } else if method == "Storage.setCookies" {
      let ctx = json_scan::json_string(json_scan::json_field(params_bytes, b"browserContextId"));
      if let Ok(ctx_id) = std::str::from_utf8(ctx)
        && !ctx_id.is_empty()
      {
        lock_or_recover(&self.cookies_dirty_contexts).insert(ctx_id.to_string());
      } else {
        self.cookies_dirty_global.store(true, Ordering::Release);
      }
    }
    if let Some(sid) = session_id {
      let pointer = method == "Input.dispatchTouchEvent"
        || (method == "Input.dispatchMouseEvent"
          && !(json_scan::json_string(json_scan::json_field(params_bytes, b"type")) == b"mouseMoved"
            && minus_one(json_scan::json_field(params_bytes, b"x"))
            && minus_one(json_scan::json_field(params_bytes, b"y"))));
      let network = matches!(
        method,
        "Network.setCookie" | "Network.setCookies" | "Storage.setCookies" | "Page.reload"
      ) || (method == "Page.navigate"
        && json_scan::json_string(json_scan::json_field(params_bytes, b"url")) != b"about:blank");
      let session_state = !is_clean_session_command(method);
      self.mark_session_dirty(sid, pointer, network, session_state);
    }
  }

  pub(super) fn register_command(
    &self,
    id: u64,
    session_id: Option<&str>,
    method: &str,
  ) -> Result<oneshot::Receiver<CdpResult>> {
    let (tx, rx) = oneshot::channel();
    let stats_enabled = rtt_stats_enabled();
    let entry = PendingEntry {
      tx,
      session_id: session_id.map(Into::into),
      // Allocate the method String only when stats are enabled —
      // saves the per-command alloc when stats are off (the common
      // path).
      method: if stats_enabled {
        method.to_string()
      } else {
        String::new()
      },
      send_at: stats_enabled.then(Instant::now),
    };
    self.pending.insert(id, entry);
    if self.is_disconnected() {
      self.pending.remove(&id);
      return Err(FerriError::target_closed(Some(format!(
        "browser connection closed while registering {method}"
      ))));
    }
    Ok(rx)
  }

  /// Dispatch a raw CDP message (response or event). Called by the reader task.
  pub(crate) fn dispatch_message(&self, raw: &[u8]) {
    if self.is_disconnected() {
      return;
    }
    let env = json_scan::scan_envelope(raw);
    let id = env.id;

    if id > 0 {
      // Response
      let payload = if env.error.is_empty() {
        let result = if env.result.is_empty() { b"{}" } else { env.result };
        Ok(result.into())
      } else {
        let msg_bytes = json_scan::error_message(env.error);
        let msg_str = std::str::from_utf8(msg_bytes).unwrap_or("CDP error");
        if msg_str == "Session with given id not found." {
          Err(FerriError::target_closed(Some(msg_str.to_owned())))
        } else {
          Err(FerriError::protocol("CDP", msg_str))
        }
      };
      if tracing::enabled!(target: "ferridriver::cdp::recv", tracing::Level::DEBUG) {
        tracing::debug!(
          target: "ferridriver::cdp::recv",
          id,
          ok = payload.is_ok(),
          payload = truncate_for_log(&String::from_utf8_lossy(raw), 200),
          "CDP << response",
        );
      }
      if let Some((_, entry)) = self.pending.remove(&id) {
        if rtt_stats_enabled()
          && let Some(send_at) = entry.send_at
        {
          let elapsed = send_at.elapsed().as_nanos();
          lock_or_recover(&self.rtt_stats).record(&entry.method, elapsed);
          lock_or_recover(global_rtt_stats()).record(&entry.method, elapsed);
        }
        let _ = entry.tx.send(payload);
      }
    } else {
      self.dispatch_event(&env);
    }
  }

  fn dispatch_event(&self, env: &json_scan::Envelope<'_>) {
    // Event
    let method = env.method;
    let session_id = env.session_id;
    let method_str = std::str::from_utf8(method).unwrap_or("");
    let sid_str = std::str::from_utf8(session_id).unwrap_or("");

    if !sid_str.is_empty() {
      if method_str == "Network.requestWillBeSent" {
        self.mark_session_dirty(sid_str, false, true, false);
      } else if method_str == "Target.attachedToTarget" {
        // Out-of-process iframe or child target attached under this session.
        self.mark_session_dirty(sid_str, false, false, true);
      }
    }

    let detached_session = match method_str {
      "Inspector.detached" => session_id,
      "Target.detachedFromTarget" => json_scan::json_string(json_scan::json_field(env.params, b"sessionId")),
      _ => b"",
    };
    if !detached_session.is_empty() {
      self.fail_session_pending(detached_session);
    }

    tracing::trace!(
      target: "ferridriver::cdp::recv",
      method = method_str,
      "CDP << event",
    );

    let is_context = matches!(
      method_str,
      "Runtime.executionContextCreated"
        | "Runtime.executionContextDestroyed"
        | "Runtime.executionContextsCleared"
        | "Runtime.bindingCalled"
        | "Page.frameDetached"
    );
    let is_target = matches!(method_str, "Target.attachedToTarget" | "Target.detachedFromTarget");
    let listeners = self.listeners(method_str, sid_str);
    let tracked = is_tracked(method_str) && self.lifecycle_trackers.contains_key(sid_str);
    if !(is_context || is_target || tracked || listeners.any()) {
      return;
    }
    let Some(message) = CdpMessage::new(method_str, sid_str, env.params).map(Arc::new) else {
      return;
    };
    if is_context {
      // Held over the tracker's turn, so that one registered meanwhile sees
      // the event live or replayed, never both and never neither.
      let mut snapshots = lock_or_recover(&self.context_snapshots);
      snapshots.observe(sid_str, &message);
      self.dispatch_lifecycle(&message, sid_str);
    } else if tracked {
      self.dispatch_lifecycle(&message, sid_str);
    }
    if is_target {
      let mut targets = lock_or_recover(&self.iframe_targets);
      targets.dispatch(&message);
      if let Some(child) = attached_session(&message) {
        self.grow_taps(message.session(), child, None);
      }
    }
    self.fanout_event(&message, sid_str, listeners);
    if let Some(CdpEvent::TargetDetachedFromTarget(gone)) = message.event() {
      self.cut_taps(&gone.session_id);
    }
  }

  /// Who listens for an event of `method` on the session `sid`.
  fn listeners(&self, method: &str, sid: &str) -> Listeners {
    let listening = |tx: &broadcast::Sender<Arc<CdpMessage>>| tx.receiver_count() > 0;
    let tapped = |taps: &Vec<EventTap>| taps.iter().any(|tap| tap.matches_session(sid));
    let domain = method.split_once('.').map(|(domain, _)| domain);
    Listeners {
      global: self.event_tx.load_full().filter(|tx| listening(tx)),
      method: self
        .method_event_txs
        .get(method)
        .map(|entry| entry.clone())
        .filter(listening),
      domain: domain
        .and_then(|domain| self.domain_event_txs.get(domain).map(|entry| entry.clone()))
        .filter(listening),
      method_taps: self.method_taps.get(method).is_some_and(|taps| tapped(&taps)),
      domain_taps: domain.is_some_and(|domain| self.domain_taps.get(domain).is_some_and(|taps| tapped(&taps))),
      wildcard_taps: self.has_wildcard_taps.load(Ordering::Acquire) && tapped(&lock_or_recover(&self.wildcard_taps)),
    }
  }

  fn fanout_event(&self, message: &Arc<CdpMessage>, sid: &str, listeners: Listeners) {
    let method = message.method();
    // Taps first: state trackers must see the event before any
    // best-effort broadcast consumer can react to it. Deliver under a
    // shared shard read lock and only take an exclusive write lock to
    // prune if a receiver was dropped.
    if listeners.method_taps {
      Self::deliver_to_taps(&self.method_taps, method, sid, message);
    }
    if listeners.domain_taps
      && let Some((domain, _)) = method.split_once('.')
    {
      Self::deliver_to_taps(&self.domain_taps, domain, sid, message);
    }
    if listeners.wildcard_taps {
      let mut wildcard = lock_or_recover(&self.wildcard_taps);
      send_to_taps(&mut wildcard, sid, message);
      if wildcard.is_empty() {
        self.has_wildcard_taps.store(false, Ordering::Release);
      }
    }
    if let Some(sender) = listeners.global {
      let _ = sender.send(Arc::clone(message));
    }
    for sender in [listeners.method, listeners.domain].into_iter().flatten() {
      let _ = sender.send(Arc::clone(message));
    }
  }

  fn deliver_to_taps(taps_map: &DashMap<&'static str, Vec<EventTap>>, key: &str, sid_str: &str, msg: &Arc<CdpMessage>) {
    let prune = taps_map
      .get(key)
      .is_some_and(|taps| send_to_taps_read(&taps, sid_str, msg));
    if prune && let Some(mut taps) = taps_map.get_mut(key) {
      taps.retain(|tap| !tap.tx.is_closed());
    }
  }

  /// Tell a page's [`Navigations`](crate::backend::navigation::Navigations)
  /// of its main frame. A child frame's commit names its parent, and its
  /// lifecycle events a loader that is not the page's.
  fn dispatch_lifecycle(&self, message: &CdpMessage, key: &str) {
    let Some(tracker) = self.lifecycle_trackers.get(key) else {
      return;
    };
    (tracker.frame_observer)(message);
    let Some(event) = message.event() else {
      return;
    };
    let navigations = &tracker.navigations;
    match event {
      CdpEvent::PageFrameNavigated(event) if event.frame.parent_id.is_none() => {
        navigations.committed(&event.frame.loader_id, &navigated_frame(&event.frame).url);
      },
      CdpEvent::PageNavigatedWithinDocument(event)
        if *lock_or_recover(&tracker.frames).main_frame_id() == *event.frame_id =>
      {
        navigations.moved_within("");
      },
      // Chromium names the request of a document after its loader.
      CdpEvent::NetworkRequestWillBeSent(event)
        if event.request_id == event.loader_id
          && event.frame_id.as_deref() == Some(&*lock_or_recover(&tracker.frames).main_frame_id()) =>
      {
        navigations.pending(&event.request_id, &event.loader_id);
      },
      CdpEvent::NetworkLoadingFailed(event) => navigations.request_failed(&event.request_id, &event.error_text),
      // A form or a script asks for its navigation, and this says so before
      // the input is answered; it starts only later.
      CdpEvent::PageFrameRequestedNavigation(event)
        if event.disposition == ferridriver_cdp_proto::page::ClientNavigationDisposition::CurrentTab
          && *lock_or_recover(&tracker.frames).main_frame_id() == *event.frame_id =>
      {
        navigations.started("", "");
      },
      CdpEvent::PageFrameStartedNavigating(event)
        if *lock_or_recover(&tracker.frames).main_frame_id() == *event.frame_id =>
      {
        navigations.started("", "");
      },
      CdpEvent::PageLifecycleEvent(event) => match event.name.as_str() {
        "DOMContentLoaded" => navigations.fired_in(&event.loader_id, NavLifecycle::DomContentLoaded),
        "load" => navigations.fired_in(&event.loader_id, NavLifecycle::Load),
        _ => {},
      },
      CdpEvent::InspectorTargetCrashed => navigations.crashed(),
      _ => {},
    }
  }
}

/// Who listens for one event.
struct Listeners {
  global: Option<Arc<broadcast::Sender<Arc<CdpMessage>>>>,
  method: Option<broadcast::Sender<Arc<CdpMessage>>>,
  domain: Option<broadcast::Sender<Arc<CdpMessage>>>,
  method_taps: bool,
  domain_taps: bool,
  wildcard_taps: bool,
}

impl Listeners {
  fn any(&self) -> bool {
    self.global.is_some()
      || self.method.is_some()
      || self.domain.is_some()
      || self.method_taps
      || self.domain_taps
      || self.wildcard_taps
  }
}

/// Whether the lifecycle of a page follows events of `method`.
fn is_tracked(method: &str) -> bool {
  matches!(
    method,
    "Page.frameAttached"
      | "Page.frameNavigated"
      | "Page.navigatedWithinDocument"
      | "Page.frameRequestedNavigation"
      | "Page.frameStartedNavigating"
      | "Page.lifecycleEvent"
      | "Network.requestWillBeSent"
      | "Network.loadingFailed"
      | "Inspector.targetCrashed"
  )
}

fn minus_one(number: &[u8]) -> bool {
  matches!(number, b"-1" | b"-1.0")
}

pub(in crate::backend::cdp) fn navigated_frame(frame: &Frame) -> crate::backend::FrameInfo {
  crate::backend::FrameInfo {
    frame_id: frame.id.clone(),
    parent_frame_id: frame.parent_id.clone(),
    name: frame.name.clone().unwrap_or_default(),
    url: frame.url.clone() + frame.url_fragment.as_deref().unwrap_or_default(),
  }
}

pub(super) fn frame_event(event: &CdpEvent) -> Option<crate::events::PageEvent> {
  use crate::events::PageEvent;
  let unnamed = |frame_id: &str, parent: Option<&str>, url: &str| crate::backend::FrameInfo {
    frame_id: frame_id.to_owned(),
    parent_frame_id: parent.map(str::to_owned),
    name: String::new(),
    url: url.to_owned(),
  };
  Some(match event {
    CdpEvent::PageFrameAttached(event) => {
      PageEvent::FrameAttached(unnamed(&event.frame_id, Some(&event.parent_frame_id), ""))
    },
    CdpEvent::PageFrameDetached(event) => PageEvent::FrameDetached {
      frame_id: event.frame_id.clone(),
    },
    CdpEvent::PageFrameNavigated(event) => PageEvent::FrameNavigated(navigated_frame(&event.frame)),
    CdpEvent::PageNavigatedWithinDocument(event) => {
      PageEvent::FrameNavigatedWithinDocument(unnamed(&event.frame_id, None, &event.url))
    },
    _ => return None,
  })
}

impl Drop for CdpDispatcher {
  fn drop(&mut self) {
    // Dump per-method RTT stats on transport teardown when stats
    // collection is enabled. Catches clean shutdowns where the
    // dispatcher Arc reaches zero before process exit. NAPI / cargo
    // test paths typically exit via `process::exit()` while reader /
    // writer tokio tasks still hold dispatcher clones — for those,
    // [`global_rtt_stats`] aggregates per-dispatcher buckets and is
    // dumped via the libc atexit hook registered in
    // [`rtt_stats_enabled`].
    if rtt_stats_enabled() {
      let local = lock_or_recover(&self.rtt_stats);
      local.dump();
    }
  }
}
