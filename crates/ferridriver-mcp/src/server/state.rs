//! Shared browser state and per-context lock-free caches for [`crate::server::McpServer`].

use super::event_bridge::EventBridgeHandle;
use arc_swap::ArcSwap;
use dashmap::DashMap;
use ferridriver::state::{BrowserState, ContextLogHandles};
use ferridriver_annotate::{AnnotationStore, Inbox, RedactFn, sanitize_session_filename};
use rustc_hash::FxHashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::sync::{Mutex, RwLock, broadcast};

/// Per-session cached diagnostics artifacts (performance trace report and compact V8 heap snapshots).
///
/// Heap snapshots stored here must always be compacted via [`ferridriver_audits::heap::HeapSnapshot::into_compact`]
/// so raw `.heapsnapshot` JSON buffers are never retained in memory.
#[derive(Debug, Default)]
pub(crate) struct SessionDiagnostics {
  pub(crate) last_trace: Option<Arc<ferridriver_perf::Report>>,
  pub(crate) heap_baseline: Option<Arc<ferridriver_audits::heap::HeapSnapshot>>,
  pub(crate) heap_latest: Option<Arc<ferridriver_audits::heap::HeapSnapshot>>,
}

/// Metadata and handle for an initialized MCP client peer.
#[derive(Clone)]
pub(crate) struct ConnectedPeer {
  pub(crate) peer: rmcp::Peer<rmcp::RoleServer>,
  pub(crate) client_name: String,
  #[expect(dead_code, reason = "retained for peer diagnostics alongside client_name")]
  pub(crate) client_version: String,
  pub(crate) is_claude_code: bool,
}

/// Whether the initialized MCP client supports Claude Code channel push notifications.
pub(crate) fn is_claude_channel_client(info: &rmcp::model::InitializeRequestParams) -> bool {
  info.client_info.name.to_ascii_lowercase().contains("claude")
    || info
      .capabilities
      .experimental
      .as_ref()
      .is_some_and(|exp| exp.contains_key("claude/channel"))
}

/// RAII cleanup guard attached to [`SharedState`] so when the last server
/// handle drops after starting at least one event bridge, all event descriptors
/// owned by this PID are guaranteed to be cleaned up.
struct EventBridgeCleanupGuard {
  pid: u32,
  had_bridges: AtomicBool,
}

impl Drop for EventBridgeCleanupGuard {
  fn drop(&mut self) {
    if self.had_bridges.load(Ordering::Relaxed) {
      ferridriver_annotate::remove_all_event_descriptors_for_pid(self.pid);
    }
  }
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
  /// Where annotation stores are saved and read from. Off until configured.
  annotation_files: Arc<std::sync::RwLock<AnnotationFiles>>,
  /// Broadcast channel carrying updated MCP resource URIs for 2026-07-28 `subscriptions/listen`.
  resource_updates_tx: broadcast::Sender<String>,
  /// Multi-peer legacy MCP 2025-11-25 `resources/subscribe` registry (`uri -> [(sub_id, peer)]`).
  legacy_subscribers: LegacySubscribers,
  /// Monotonic subscriber ID allocator for pruning dead legacy peers.
  next_sub_id: Arc<AtomicU64>,
  /// Registry of initialized MCP client peers (`peer_id -> ConnectedPeer`).
  connected_peers: Arc<DashMap<u64, ConnectedPeer>>,
  /// Monotonic peer ID allocator for [`Self::connected_peers`].
  next_peer_id: Arc<AtomicU64>,
  /// Per-session loopback annotation event bridges (`session -> EventBridgeHandle`).
  event_bridges: Arc<DashMap<String, Arc<EventBridgeHandle>>>,
  /// Serializes lazy per-session event bridge startup to avoid descriptor races.
  event_bridge_init_lock: Arc<Mutex<()>>,
  /// Process-wide PID descriptor cleanup guard invoked when the last clone drops.
  event_bridge_guard: Arc<EventBridgeCleanupGuard>,
}

/// Type alias for the `ArcSwap`-wrapped ref map used for wait-free reads.
type RefMapHandle = Arc<ArcSwap<FxHashMap<String, i64>>>;

/// One legacy `resources/subscribe` peer entry tagged with a monotonic subscriber ID.
type LegacySubscriberEntry = (u64, rmcp::Peer<rmcp::RoleServer>);

/// Shared map from resource URI to subscribed legacy peers.
type LegacySubscribers = Arc<DashMap<String, Vec<LegacySubscriberEntry>>>;

/// Where annotation stores live on disk, and where other processes leave feedback.
#[derive(Default)]
struct AnnotationFiles {
  dir: Option<PathBuf>,
  redact: Option<RedactFn>,
  inboxes: Vec<Inbox>,
}

impl AnnotationFiles {
  fn saved_path(&self, session: &str) -> Option<PathBuf> {
    // Different names may sanitize to one file name.
    let mut hasher = rustc_hash::FxHasher::default();
    std::hash::Hash::hash(session, &mut hasher);
    let tag = std::hash::Hasher::finish(&hasher);
    let name = sanitize_session_filename(session);
    self
      .dir
      .as_ref()
      .map(|dir| dir.join(format!("{name}-{:08x}.json", tag & 0xffff_ffff)))
  }
}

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
      annotation_files: Arc::default(),
      resource_updates_tx,
      legacy_subscribers: Arc::new(DashMap::new()),
      next_sub_id: Arc::new(AtomicU64::new(1)),
      connected_peers: Arc::new(DashMap::new()),
      next_peer_id: Arc::new(AtomicU64::new(1)),
      event_bridges: Arc::new(DashMap::new()),
      event_bridge_init_lock: Arc::new(Mutex::new(())),
      event_bridge_guard: Arc::new(EventBridgeCleanupGuard {
        pid: std::process::id(),
        had_bridges: AtomicBool::new(false),
      }),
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

  /// The lock that serializes the calls on `context`.
  pub(super) fn context_lock(&self, context: &str) -> Arc<Mutex<()>> {
    self
      .context_locks
      .entry(context.to_string())
      .or_insert_with(|| Arc::new(Mutex::new(())))
      .clone()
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
  pub(crate) fn set_heap_baseline(&self, context: &str, snapshot: Arc<ferridriver_audits::heap::HeapSnapshot>) {
    let mut entry = self.diagnostics.entry(context.to_string()).or_default();
    entry.heap_baseline = Some(Arc::clone(&snapshot));
    entry.heap_latest = Some(snapshot);
  }

  /// Store a compact heap snapshot as the latest snapshot for `context`.
  pub(crate) fn set_heap_latest(&self, context: &str, snapshot: Arc<ferridriver_audits::heap::HeapSnapshot>) {
    self.diagnostics.entry(context.to_string()).or_default().heap_latest = Some(snapshot);
  }

  /// Retrieve the cached heap baseline snapshot for `context`.
  pub(crate) fn heap_baseline(&self, context: &str) -> Option<Arc<ferridriver_audits::heap::HeapSnapshot>> {
    let entry = self.diagnostics.get(context)?;
    entry.heap_baseline.as_ref().map(Arc::clone)
  }

  /// Retrieve the latest cached heap snapshot for `context`.
  pub(crate) fn heap_latest(&self, context: &str) -> Option<Arc<ferridriver_audits::heap::HeapSnapshot>> {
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
      .or_insert_with(|| Arc::new(self.open_annotation_store(session)));
    Arc::clone(entry.value())
  }

  fn open_annotation_store(&self, session: &str) -> AnnotationStore {
    let files = self
      .annotation_files
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let store = match files.saved_path(session) {
      Some(path) => AnnotationStore::open(&path, files.redact.clone()),
      None => AnnotationStore::new(),
    };
    for inbox in &files.inboxes {
      store.read_inbox(inbox.clone());
    }
    store
  }

  /// Keep annotation stores opened from now on in `dir`, with secrets taken out by `redact`.
  pub(crate) fn save_annotations_in(&self, dir: PathBuf, redact: RedactFn) {
    let mut files = self
      .annotation_files
      .write()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    files.dir = Some(dir);
    files.redact = Some(redact);
  }

  /// Take feedback a `ferridriver annotate` window leaves in `inbox`.
  pub(crate) fn read_annotation_inbox(&self, inbox: &Inbox) {
    {
      let mut files = self
        .annotation_files
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      if files.inboxes.contains(inbox) {
        return;
      }
      files.inboxes.push(inbox.clone());
    }
    for entry in self.annotations.iter() {
      entry.value().read_inbox(inbox.clone());
    }
  }

  /// The store of `session`, without creating one that would be empty.
  fn known_annotation_store(&self, session: &str) -> Option<Arc<AnnotationStore>> {
    if let Some(entry) = self.annotations.get(session) {
      return Some(Arc::clone(entry.value()));
    }
    let has_something = {
      let files = self
        .annotation_files
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      files.saved_path(session).is_some_and(|path| path.is_file()) || files.inboxes.iter().any(Inbox::has_items)
    };
    has_something.then(|| self.annotation_store(session))
  }

  /// Return the number of pending annotation batches for `session` without
  /// allocating an [`AnnotationStore`] when none exists yet.
  pub(crate) fn pending_annotations_count(&self, session: &str) -> usize {
    self.known_annotation_store(session).map_or(0, |store| {
      store.collect_inbox();
      store.pending_count()
    })
  }

  /// Number of pins of `session` with a message from a person no agent has seen.
  pub(crate) fn unread_annotation_replies(&self, session: &str) -> usize {
    self
      .known_annotation_store(session)
      .map_or(0, |store| store.unread_replies())
  }

  /// Subscribe to the resource-update URI broadcast stream (used by MCP 2026-07-28 `subscriptions/listen`).
  pub(crate) fn subscribe_resource_updates(&self) -> broadcast::Receiver<String> {
    self.resource_updates_tx.subscribe()
  }

  /// Register an initialized MCP peer so server-initiated notifications
  /// (such as `notifications/claude/channel`) and host-aware guidance can inspect
  /// and target live clients.
  pub(crate) fn register_connected_peer(&self, peer: rmcp::Peer<rmcp::RoleServer>) -> u64 {
    let peer_id = self.next_peer_id.fetch_add(1, Ordering::Relaxed);
    let peer_info = peer.peer_info();
    let (client_name, client_version, is_claude_code) = match peer_info.as_deref() {
      Some(info) => (
        info.client_info.name.clone(),
        info.client_info.version.clone(),
        is_claude_channel_client(info),
      ),
      None => (String::new(), String::new(), false),
    };

    self.connected_peers.retain(|_, existing| {
      if existing.peer.is_transport_closed() {
        return false;
      }
      if let (Some(a), Some(b)) = (peer_info.as_ref(), existing.peer.peer_info().as_ref()) {
        return !Arc::ptr_eq(a, b);
      }
      true
    });

    self.connected_peers.insert(
      peer_id,
      ConnectedPeer {
        peer,
        client_name,
        client_version,
        is_claude_code,
      },
    );
    peer_id
  }

  /// Remove disconnected peers by their assigned registry IDs.
  pub(crate) fn remove_connected_peers(&self, ids: &[u64]) {
    for id in ids {
      self.connected_peers.remove(id);
    }
  }

  /// Whether at least one active MCP resource subscriber (legacy `resources/subscribe`
  /// for `uri` or modern `subscriptions/listen`) is listening.
  pub(crate) fn has_active_resource_subscriber(&self, uri: &str) -> bool {
    if self.resource_updates_tx.receiver_count() > 0 {
      return true;
    }
    self
      .legacy_subscribers
      .get(uri)
      .is_some_and(|list| list.value().iter().any(|(_, peer)| !peer.is_transport_closed()))
  }

  /// Whether at least one live Claude Code / `claude/channel`-capable peer is connected.
  pub(crate) fn has_claude_channel_peer(&self) -> bool {
    self
      .connected_peers
      .iter()
      .any(|entry| entry.value().is_claude_code && !entry.value().peer.is_transport_closed())
  }

  /// Return a connected live peer's client name, if known.
  pub(crate) fn connected_client_name(&self) -> Option<String> {
    let mut fallback: Option<String> = None;
    for entry in self.connected_peers.iter() {
      let info = entry.value();
      if info.peer.is_transport_closed() || info.client_name.trim().is_empty() {
        continue;
      }
      if info.is_claude_code {
        return Some(info.client_name.clone());
      }
      if fallback.is_none() {
        fallback = Some(info.client_name.clone());
      }
    }
    fallback
  }

  /// Snapshot all live Claude Code / `claude/channel`-capable connected peers.
  pub(crate) fn claude_channel_peers(&self) -> Vec<(u64, rmcp::Peer<rmcp::RoleServer>)> {
    self
      .connected_peers
      .iter()
      .filter(|entry| entry.value().is_claude_code && !entry.value().peer.is_transport_closed())
      .map(|entry| (*entry.key(), entry.value().peer.clone()))
      .collect()
  }

  /// Lazily start (or return the active) loopback [`EventBridgeHandle`] for `session`.
  pub(crate) async fn ensure_event_bridge(&self, session: &str) -> Option<Arc<EventBridgeHandle>> {
    if let Some(existing) = self.event_bridges.get(session) {
      return Some(Arc::clone(existing.value()));
    }
    let _init_guard = self.event_bridge_init_lock.lock().await;
    if let Some(existing) = self.event_bridges.get(session) {
      return Some(Arc::clone(existing.value()));
    }
    match EventBridgeHandle::start(session.to_string(), Some(self.annotation_store(session))).await {
      Ok(handle) => {
        self.event_bridge_guard.had_bridges.store(true, Ordering::Relaxed);
        let arc = Arc::new(handle);
        self.event_bridges.insert(session.to_string(), Arc::clone(&arc));
        Some(arc)
      },
      Err(err) => {
        tracing::warn!(session = %session, %err, "failed to start annotation event bridge");
        None
      },
    }
  }

  /// Borrow the active loopback [`EventBridgeHandle`] for `session`, if one has been started.
  pub(crate) fn get_event_bridge(&self, session: &str) -> Option<Arc<EventBridgeHandle>> {
    self.event_bridges.get(session).map(|entry| Arc::clone(entry.value()))
  }

  /// Drop the active event bridge for `session`, stopping its listener and removing its descriptor.
  pub(crate) fn remove_event_bridge(&self, session: &str) {
    self.event_bridges.remove(session);
  }

  /// Stop all active event bridges and remove any remaining descriptors owned by this PID.
  pub(crate) fn shutdown_event_bridges(&self) {
    let had = !self.event_bridges.is_empty() || self.event_bridge_guard.had_bridges.load(Ordering::Relaxed);
    self.event_bridges.clear();
    if had {
      ferridriver_annotate::remove_all_event_descriptors_for_pid(std::process::id());
    }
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

  /// Every context with the URL and title its pages answer.
  pub(crate) async fn list_contexts(&self) -> Vec<ferridriver::state::ContextInfo> {
    BrowserState::list_contexts(&self.inner).await
  }

  /// Whether this server started the browser of `instance`, rather than attach to it.
  pub(crate) async fn instance_is_launched(&self, instance: &str) -> bool {
    let instances = self.list_instances().await;
    instances.iter().any(|info| info.instance == instance && info.launched)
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

  /// Get a clone of the inner `Arc<RwLock<BrowserState>>` for constructing `BrowserContext`.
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
