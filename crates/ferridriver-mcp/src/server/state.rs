//! Shared browser state and per-context lock-free caches for [`crate::server::McpServer`].

use arc_swap::ArcSwap;
use dashmap::DashMap;
use ferridriver::annotate::AnnotationStore;
use ferridriver::state::{BrowserState, ContextLogHandles};
use rustc_hash::FxHashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::{Mutex, RwLock, broadcast};

/// Per-session cached diagnostics artifacts (performance trace report and compact V8 heap snapshots).
///
/// Heap snapshots stored here must always be compacted via [`ferridriver::heap::HeapSnapshot::into_compact`]
/// so raw `.heapsnapshot` JSON buffers are never retained in memory.
#[derive(Debug, Default)]
pub(crate) struct SessionDiagnostics {
  pub(crate) last_trace: Option<Arc<ferridriver_perf::Report>>,
  pub(crate) heap_baseline: Option<Arc<ferridriver::heap::HeapSnapshot>>,
  pub(crate) heap_latest: Option<Arc<ferridriver::heap::HeapSnapshot>>,
}

/// Shared state for the MCP server.
///
/// Hot paths (`ref_map` reads, log reads) use extracted `Arc` handles cached in
/// `DashMap`s and bypass the `RwLock` entirely. Cold paths (instance init, page
/// management) use the `RwLock<BrowserState>`.
#[derive(Clone)]
pub struct SharedState {
  /// The underlying browser state. Write-locked only for mutations
  /// (`ensure_instance`, `open_page`, `close_page`, `shutdown`, `connect`).
  /// Read-locked for lookups that extract `Arc` handles.
  inner: Arc<RwLock<BrowserState>>,
  /// Cached `ref_map` handles per context — wait-free reads via `ArcSwap`.
  ref_maps: Arc<DashMap<String, RefMapHandle>>,
  /// Cached log handles per context.
  log_handles: Arc<DashMap<String, ContextLogHandles>>,
  /// Per-context serialization locks (replaces nested `Mutex<HashMap<..>>`).
  pub(super) context_locks: Arc<DashMap<String, Arc<Mutex<()>>>>,
  /// Per-session cached trace reports and compact heap snapshots.
  diagnostics: Arc<DashMap<String, SessionDiagnostics>>,
  /// Per-session live visual UI annotation stores.
  annotations: Arc<DashMap<String, Arc<AnnotationStore>>>,
  /// Broadcast channel carrying updated MCP resource URIs for 2026-07-28 `subscriptions/listen`.
  resource_updates_tx: broadcast::Sender<String>,
  /// Multi-peer legacy MCP 2025-11-25 `resources/subscribe` registry (`uri -> [(sub_id, peer)]`).
  legacy_subscribers: LegacySubscribers,
  /// Monotonic subscriber ID allocator for pruning dead legacy peers.
  next_sub_id: Arc<AtomicU64>,
}

/// Type alias for the `ArcSwap`-wrapped ref map used for wait-free reads.
type RefMapHandle = Arc<ArcSwap<FxHashMap<String, i64>>>;

/// One legacy `resources/subscribe` peer entry tagged with a monotonic subscriber ID.
type LegacySubscriberEntry = (u64, rmcp::Peer<rmcp::RoleServer>);

/// Shared map from resource URI to subscribed legacy peers.
type LegacySubscribers = Arc<DashMap<String, Vec<LegacySubscriberEntry>>>;

/// Capacity of the `resource_updates_tx` broadcast channel.
const RESOURCE_UPDATES_CAPACITY: usize = 64;

impl SharedState {
  pub(super) fn new(browser_state: BrowserState) -> Self {
    let (resource_updates_tx, _) = broadcast::channel(RESOURCE_UPDATES_CAPACITY);
    Self {
      inner: browser_state.into_shared(),
      ref_maps: Arc::new(DashMap::new()),
      log_handles: Arc::new(DashMap::new()),
      context_locks: Arc::new(DashMap::new()),
      diagnostics: Arc::new(DashMap::new()),
      annotations: Arc::new(DashMap::new()),
      resource_updates_tx,
      legacy_subscribers: Arc::new(DashMap::new()),
      next_sub_id: Arc::new(AtomicU64::new(1)),
    }
  }

  /// Write-lock the inner state (for mutations).
  pub(crate) async fn write(&self) -> tokio::sync::RwLockWriteGuard<'_, BrowserState> {
    self.inner.write().await
  }

  /// Read-lock the inner state (for lookups).
  pub(crate) async fn read(&self) -> tokio::sync::RwLockReadGuard<'_, BrowserState> {
    self.inner.read().await
  }

  /// Current generation of the browser instance backing `context`'s
  /// session, or `None` if no such instance is live. Used to detect a
  /// browser-session swap (relaunch/reconnect) so a stale script VM is
  /// discarded rather than left holding handles into a dead session.
  pub(crate) async fn instance_generation(&self, context: &str) -> Option<u64> {
    let state = self.inner.read().await;
    let key = state.session_key(context);
    state.instance_generation(key.instance.as_ref())
  }

  /// Parse a session key against the state's configured instance names.
  pub(crate) async fn session_key(&self, raw: &str) -> ferridriver::state::SessionKey {
    self.inner.read().await.session_key(raw)
  }

  /// The configured instance names, for a caller that must parse several
  /// keys without retaking the lock each time.
  pub(crate) async fn known_instances(&self) -> ferridriver::state::KnownInstances {
    self.inner.read().await.known_instances()
  }

  /// Get a cached `ArcSwap` handle for storing `ref_map`s (wait-free store).
  pub(crate) async fn ref_map_handle(&self, context: &str) -> Option<RefMapHandle> {
    if let Some(entry) = self.ref_maps.get(context) {
      return Some(Arc::clone(entry.value()));
    }
    let state = self.inner.read().await;
    let handle = state.ref_map_handle(context)?;
    drop(state);
    self.ref_maps.insert(context.to_string(), Arc::clone(&handle));
    Some(handle)
  }

  /// Get cached log handles for a context (no `BrowserState` lock after first call).
  pub(crate) async fn log_handles_for(&self, context: &str) -> Option<ContextLogHandles> {
    if let Some(entry) = self.log_handles.get(context) {
      return Some(entry.value().clone());
    }
    let state = self.inner.read().await;
    let handles = state.log_handles(context)?;
    drop(state);
    self.log_handles.insert(context.to_string(), handles.clone());
    Some(handles)
  }

  /// Store the latest performance trace report for `context`.
  pub(crate) fn set_last_trace(&self, context: &str, report: Arc<ferridriver_perf::Report>) {
    self.diagnostics.entry(context.to_string()).or_default().last_trace = Some(report);
  }

  /// Retrieve the last cached performance trace report for `context`.
  pub(crate) fn last_trace(&self, context: &str) -> Option<Arc<ferridriver_perf::Report>> {
    let entry = self.diagnostics.get(context)?;
    entry.last_trace.as_ref().map(Arc::clone)
  }

  /// Store a compact heap snapshot as both the baseline and latest snapshot for `context`.
  pub(crate) fn set_heap_baseline(&self, context: &str, snapshot: Arc<ferridriver::heap::HeapSnapshot>) {
    let mut entry = self.diagnostics.entry(context.to_string()).or_default();
    entry.heap_baseline = Some(Arc::clone(&snapshot));
    entry.heap_latest = Some(snapshot);
  }

  /// Store a compact heap snapshot as the latest snapshot for `context`.
  pub(crate) fn set_heap_latest(&self, context: &str, snapshot: Arc<ferridriver::heap::HeapSnapshot>) {
    self.diagnostics.entry(context.to_string()).or_default().heap_latest = Some(snapshot);
  }

  /// Retrieve the cached heap baseline snapshot for `context`.
  pub(crate) fn heap_baseline(&self, context: &str) -> Option<Arc<ferridriver::heap::HeapSnapshot>> {
    let entry = self.diagnostics.get(context)?;
    entry.heap_baseline.as_ref().map(Arc::clone)
  }

  /// Retrieve the latest cached heap snapshot for `context`.
  pub(crate) fn heap_latest(&self, context: &str) -> Option<Arc<ferridriver::heap::HeapSnapshot>> {
    let entry = self.diagnostics.get(context)?;
    entry.heap_latest.as_ref().map(Arc::clone)
  }

  /// Drop cached trace reports and heap snapshots for `context`.
  pub(crate) fn clear_diagnostics(&self, context: &str) {
    self.diagnostics.remove(context);
  }

  /// Return (or lazily create) the per-session [`AnnotationStore`].
  pub(crate) fn annotation_store(&self, session: &str) -> Arc<AnnotationStore> {
    if let Some(entry) = self.annotations.get(session) {
      return Arc::clone(entry.value());
    }
    let entry = self
      .annotations
      .entry(session.to_string())
      .or_insert_with(|| Arc::new(AnnotationStore::new()));
    Arc::clone(entry.value())
  }

  /// Return the number of pending annotation batches for `session` without
  /// allocating an [`AnnotationStore`] when none exists yet.
  pub(crate) fn pending_annotations_count(&self, session: &str) -> usize {
    let Some(entry) = self.annotations.get(session) else {
      return 0;
    };
    entry.value().pending_count()
  }

  /// Subscribe to the resource-update URI broadcast stream (used by MCP 2026-07-28 `subscriptions/listen`).
  pub(crate) fn subscribe_resource_updates(&self) -> broadcast::Receiver<String> {
    self.resource_updates_tx.subscribe()
  }

  /// Register a legacy MCP 2025-11-25 `resources/subscribe` peer for `uri`.
  pub(crate) fn add_legacy_subscriber(&self, uri: &str, peer: rmcp::Peer<rmcp::RoleServer>) -> u64 {
    let sub_id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
    let peer_info = peer.peer_info();
    let mut list = self.legacy_subscribers.entry(uri.to_string()).or_default();
    // Prune closed peers and deduplicate repeated subscriptions from the same session peer.
    list.retain(|(_, existing)| {
      if existing.is_transport_closed() {
        return false;
      }
      if let (Some(a), Some(b)) = (peer_info.as_ref(), existing.peer_info().as_ref()) {
        return !Arc::ptr_eq(a, b);
      }
      true
    });
    list.push((sub_id, peer));
    sub_id
  }

  /// Unregister a legacy MCP 2025-11-25 `resources/subscribe` peer for `uri`.
  pub(crate) fn remove_legacy_subscriber(&self, uri: &str, peer: &rmcp::Peer<rmcp::RoleServer>) {
    let peer_info = peer.peer_info();
    let mut remove_key = false;
    if let Some(mut list) = self.legacy_subscribers.get_mut(uri) {
      list.retain(|(_, existing)| {
        if existing.is_transport_closed() {
          return false;
        }
        match (peer_info.as_ref(), existing.peer_info().as_ref()) {
          (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
          (None, None) => false,
          _ => true,
        }
      });
      remove_key = list.is_empty();
    }
    if remove_key {
      self.legacy_subscribers.remove(uri);
    }
  }

  /// Publish a resource update notification for `uri` to all modern (`subscriptions/listen`)
  /// and legacy (`resources/subscribe`) subscribers, pruning dead peers automatically.
  pub(crate) fn publish_resource_updated(&self, uri: &str) {
    let _ = self.resource_updates_tx.send(uri.to_string());

    let peers: Vec<(u64, rmcp::Peer<rmcp::RoleServer>)> = match self.legacy_subscribers.get(uri) {
      Some(entry) => entry.value().clone(),
      None => return,
    };
    if peers.is_empty() {
      return;
    }

    let Ok(handle) = tokio::runtime::Handle::try_current() else {
      return;
    };
    let registry = Arc::clone(&self.legacy_subscribers);
    let uri_owned = uri.to_string();
    handle.spawn(async move {
      let mut dead_ids: Vec<u64> = Vec::new();
      for (sub_id, peer) in peers {
        if peer.is_transport_closed() {
          dead_ids.push(sub_id);
          continue;
        }
        let param = rmcp::model::ResourceUpdatedNotificationParam::new(uri_owned.clone());
        if peer.notify_resource_updated(param).await.is_err() {
          dead_ids.push(sub_id);
        }
      }
      if !dead_ids.is_empty() {
        let mut remove_key = false;
        if let Some(mut list) = registry.get_mut(&uri_owned) {
          list.retain(|(id, _)| !dead_ids.contains(id));
          remove_key = list.is_empty();
        }
        if remove_key {
          registry.remove(&uri_owned);
        }
      }
    });
  }

  /// Live metadata for `instance`, or `None` if no instance with that name is currently live.
  pub(crate) async fn instance_info(&self, instance: &str) -> Option<ferridriver::state::InstanceInfo> {
    self.inner.read().await.instance_info(instance)
  }

  /// Browser product backing `instance`, or `None` if no such instance exists.
  pub(crate) async fn instance_browser_kind(&self, instance: &str) -> Option<ferridriver::options::BrowserKind> {
    self.inner.read().await.instance_browser_kind(instance)
  }

  /// Default browser product configured on the underlying [`BrowserState`].
  pub(crate) async fn default_browser_kind(&self) -> ferridriver::options::BrowserKind {
    self.inner.read().await.default_browser_kind()
  }

  /// Live metadata snapshots for all currently installed instances, sorted by instance name.
  pub(crate) async fn list_instances(&self) -> Vec<ferridriver::state::InstanceInfo> {
    self.inner.read().await.list_instances()
  }

  /// Whether a live browser `instance` was launched headless (`None` if not yet launched).
  pub(crate) async fn instance_is_headless(&self, instance: &str) -> Option<bool> {
    self.inner.read().await.instance_is_headless(instance)
  }

  /// Default headless setting on the underlying [`BrowserState`].
  pub(crate) async fn default_is_headless(&self) -> bool {
    self.inner.read().await.default_is_headless()
  }

  /// Connect `instance` to an existing Chrome CDP WebSocket/HTTP URL.
  pub(crate) async fn connect_to_url(&self, instance: &str, url: &str) -> ferridriver::Result<usize> {
    let mut state = self.inner.write().await;
    Box::pin(state.connect_to_url(instance, url)).await
  }

  /// Remove the per-context serialization lock for `session` once its
  /// browser-side context and script session have been released, so
  /// long-lived servers with dynamic session names do not accumulate
  /// unbounded entries in `context_locks`.
  pub fn remove_context_lock(&self, session: &str) {
    self.context_locks.remove(session);
  }

  /// Invalidate caches for a context (after `close_page`, new page, etc.).
  ///
  /// The per-context serialization lock deliberately survives: dropping
  /// it while a tool call holds the guard means the next caller mints a
  /// fresh mutex and runs concurrently with the guard holder, which is
  /// exactly what the lock exists to prevent. Cold-starting a context
  /// invalidates from inside such a guard, so this was reachable. The
  /// entries are one small `Arc` per distinct session name.
  pub(crate) fn invalidate_context(&self, context: &str) {
    self.ref_maps.remove(context);
    self.log_handles.remove(context);
  }

  /// Invalidate `ref_maps`, `log_handles`, and `diagnostics` for every context
  /// belonging to `instance`, while keeping per-session `annotations` intact.
  pub(crate) async fn invalidate_instance_contexts(&self, instance: &str) {
    let known = self.known_instances().await;
    self
      .ref_maps
      .retain(|k, _| ferridriver::state::SessionKey::parse_with(k, &known).instance.as_ref() != instance);
    self
      .log_handles
      .retain(|k, _| ferridriver::state::SessionKey::parse_with(k, &known).instance.as_ref() != instance);
    self
      .diagnostics
      .retain(|k, _| ferridriver::state::SessionKey::parse_with(k, &known).instance.as_ref() != instance);
  }

  /// Invalidate all caches (after shutdown).
  pub(crate) fn invalidate_all(&self) {
    self.ref_maps.clear();
    self.log_handles.clear();
    self.diagnostics.clear();
    self.context_locks.clear();
  }

  /// Get a clone of the inner `Arc<RwLock<BrowserState>>` for `BrowserState::launch_instance`.
  pub(crate) fn raw_state(&self) -> Arc<RwLock<BrowserState>> {
    Arc::clone(&self.inner)
  }

  /// Get a clone of the inner `Arc<RwLock<BrowserState>>` for constructing `ContextRef`.
  pub(crate) fn state_arc(&self) -> Arc<RwLock<BrowserState>> {
    Arc::clone(&self.inner)
  }
}

/// Backward-compat type alias.
pub type State = SharedState;

/// Backward-compat free function: derive context from session only.
#[must_use]
pub fn ctx(s: Option<&String>) -> &str {
  s.map_or("default", String::as_str)
}

// Backward-compat alias so existing tool code keeps compiling during transition.
pub use self::ctx as sess;
