//! Shared browser state and per-context lock-free caches for [`crate::server::McpServer`].

use arc_swap::ArcSwap;
use dashmap::DashMap;
use ferridriver::state::{BrowserState, ContextLogHandles};
use rustc_hash::FxHashMap;
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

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

/// Per-session active in-process `ferrimock` router and its context-route disposable.
pub(crate) struct SessionMockState {
  pub(crate) router: Arc<ferridriver::mock::MockRouter>,
  pub(crate) disposable: Arc<ferridriver::Disposable>,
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
  /// Per-session active `ferrimock` routers mounted on the session's `ContextRef`.
  mocks: Arc<DashMap<String, SessionMockState>>,
}

/// Type alias for the `ArcSwap`-wrapped ref map used for wait-free reads.
type RefMapHandle = Arc<ArcSwap<FxHashMap<String, i64>>>;

impl SharedState {
  pub(super) fn new(browser_state: BrowserState) -> Self {
    Self {
      inner: browser_state.into_shared(),
      ref_maps: Arc::new(DashMap::new()),
      log_handles: Arc::new(DashMap::new()),
      context_locks: Arc::new(DashMap::new()),
      diagnostics: Arc::new(DashMap::new()),
      mocks: Arc::new(DashMap::new()),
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

  /// Retrieve the active in-process `MockRouter` for `context`, if any.
  pub(crate) fn mock_router(&self, context: &str) -> Option<Arc<ferridriver::mock::MockRouter>> {
    self.mocks.get(context).map(|entry| Arc::clone(&entry.router))
  }

  /// Install or replace the active `MockRouter` + `Disposable` for `context`,
  /// returning any replaced `Disposable` so the caller can dispose it cleanly
  /// outside the `DashMap` guard.
  pub(crate) fn set_mock_state(
    &self,
    context: &str,
    router: Arc<ferridriver::mock::MockRouter>,
    disposable: ferridriver::Disposable,
  ) -> Option<Arc<ferridriver::Disposable>> {
    self
      .mocks
      .insert(
        context.to_string(),
        SessionMockState {
          router,
          disposable: Arc::new(disposable),
        },
      )
      .map(|prev| prev.disposable)
  }

  /// Remove and return the active `SessionMockState` for `context`.
  pub(crate) fn take_mock_state(&self, context: &str) -> Option<SessionMockState> {
    self.mocks.remove(context).map(|(_, state)| state)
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

  /// Invalidate all caches (after shutdown).
  pub(crate) fn invalidate_all(&self) {
    self.ref_maps.clear();
    self.log_handles.clear();
    self.diagnostics.clear();
    self.mocks.clear();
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
