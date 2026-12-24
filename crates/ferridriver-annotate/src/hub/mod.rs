//! Surface-agnostic annotation hub (`AnnotationHub`) and OOPIF-aware
//! provenance resolver pool (`ResolverPool`).
//!
//! Decouples the annotation lifecycle from any specific UI surface so that:
//! - the local in-page HUD (Mode B),
//! - remote canvas / `WebRTC` / Wayland viewers, and
//! - direct Rust / MCP / SDK callers
//!
//! all share the exact same staged pin state, hit-testing, 3-tier
//! provenance resolution, Rust PNG compositor, batch store, and live event fanout.

mod capture;
mod flows;
mod resolvers;
mod staged;
mod submit;
mod surfaces;
mod views;

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use ferridriver::error::Result;
use ferridriver::page::{Page, WeakPage};
use rustc_hash::FxHashMap;
use tokio::sync::{Mutex as AsyncMutex, broadcast, watch};

use super::freeze::Freezer;
use super::persist::DraftPin;
use super::recording::FlowRecorder;
use super::require_support;
use super::store::{AnnotationStore, PinReply};
use super::types::{AnnotationHubEvent, MessageRole, StagedPinView, ViewportRect};

pub(crate) use capture::ViewportMetrics;
pub(crate) use resolvers::ResolverPool;
use staged::{StagedPinEntry, StagedSession};
pub use surfaces::{ExternalSurfaceGuard, RemoteCollectGuard};
pub use views::sent_pin_view;
pub(crate) use views::verify_status_counts;

/// Pins one page can hold unsubmitted. Each keeps a full screenshot in memory.
pub const MAX_STAGED_PINS: usize = 64;

/// Elements one pin can be about besides its main one.
pub(crate) const MAX_RELATED: usize = 11;

/// Tells hubs apart in a store they share.
static NEXT_HUB_ID: AtomicU64 = AtomicU64::new(1);

/// Broadcast channel capacity for live [`AnnotationHubEvent`] surface fanout.
pub(crate) const EVENT_BROADCAST_CAPACITY: usize = 64;

/// Surface-agnostic annotation coordinator owned by each browser page.
///
/// Manages staged pins, capture-on-drop screenshots, target harvesting,
/// `OOPIF`-aware 3-tier provenance resolution, batch finalization, store persistence,
/// and live broadcast fanout to local and remote annotation surfaces.
pub struct AnnotationHub {
  id: u64,
  /// Closed flag of the page this hub belongs to, known once it captured something.
  page_closed: OnceLock<Arc<AtomicBool>>,
  /// The page itself, weakly: it owns this hub.
  page: OnceLock<WeakPage>,
  drafts: RwLock<Vec<DraftPin>>,
  freezer: AsyncMutex<Freezer>,
  /// Records the page's browser context while somebody can annotate it.
  flows: RwLock<Option<Arc<FlowRecorder>>>,
  frozen: AtomicBool,
  store: RwLock<Arc<AnnotationStore>>,
  /// Serializes staging, edits, and submission in arrival order. Capturing a pin takes
  /// seconds, and an edit or submit sent meanwhile must see the finished pin.
  ops: AsyncMutex<()>,
  staged: AsyncMutex<StagedSession>,
  staged_views: RwLock<Vec<StagedPinView>>,
  /// Where sent pins are now, by pin id, and whether that is in view.
  sent_rects: RwLock<FxHashMap<String, (Option<ViewportRect>, bool)>>,
  resolvers: AsyncMutex<ResolverPool>,
  staged_count: Arc<AtomicUsize>,
  event_tx: broadcast::Sender<AnnotationHubEvent>,
  cancelled: watch::Sender<u64>,
  external_surfaces: Arc<AtomicUsize>,
}

impl std::fmt::Debug for AnnotationHub {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("AnnotationHub")
      .field("staged_count", &self.staged_count.load(Ordering::Relaxed))
      .field("external_surfaces", &self.external_surfaces.load(Ordering::Relaxed))
      .finish_non_exhaustive()
  }
}

impl AnnotationHub {
  /// Construct a new [`AnnotationHub`] backed by `store`.
  #[must_use]
  pub fn new(store: Arc<AnnotationStore>) -> Self {
    Self {
      id: NEXT_HUB_ID.fetch_add(1, Ordering::Relaxed),
      page_closed: OnceLock::new(),
      page: OnceLock::new(),
      drafts: RwLock::new(Vec::new()),
      freezer: AsyncMutex::new(Freezer::default()),
      frozen: AtomicBool::new(false),
      flows: RwLock::default(),
      store: RwLock::new(store),
      ops: AsyncMutex::new(()),
      staged: AsyncMutex::new(StagedSession::default()),
      staged_views: RwLock::new(Vec::new()),
      sent_rects: RwLock::new(FxHashMap::default()),
      resolvers: AsyncMutex::new(ResolverPool::new(None)),
      staged_count: Arc::new(AtomicUsize::new(0)),
      event_tx: broadcast::channel(EVENT_BROADCAST_CAPACITY).0,
      cancelled: watch::Sender::new(0),
      external_surfaces: Arc::new(AtomicUsize::new(0)),
    }
  }

  /// Return the currently attached [`AnnotationStore`].
  #[must_use]
  pub fn store(&self) -> Arc<AnnotationStore> {
    let guard = self.store.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(&guard)
  }

  /// Swap the attached [`AnnotationStore`] (e.g., when MCP binds its session store).
  pub fn set_store(&self, store: Arc<AnnotationStore>) {
    let previous = {
      let mut guard = self.store.write().unwrap_or_else(std::sync::PoisonError::into_inner);
      if Arc::ptr_eq(&guard, &store) {
        return;
      }
      std::mem::replace(&mut *guard, store)
    };
    previous.set_drafts(self.id, None, Vec::new());
    self.save_drafts();
  }

  /// Hand this page's unsent pins to the store, which keeps them for a later page.
  fn save_drafts(&self) {
    let drafts = self
      .drafts
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone();
    self
      .store()
      .set_drafts(self.id, self.page_closed.get().cloned(), drafts);
  }

  fn bind_page(&self, page: &Page) {
    let _ = self.page_closed.set(page.inner().shared().closed_flag());
    let _ = self.page.set(page.downgrade());
  }

  /// Take over unsent pins whose page is gone, so a crash, a closed tab, or a restart does
  /// not cost the person what they wrote.
  pub(crate) async fn adopt_drafts(&self, page: &Page) {
    self.bind_page(page);
    let _ops = self.ops.lock().await;
    let orphaned = self.store().take_orphaned_drafts();
    if orphaned.is_empty() {
      return;
    }
    let entries =
      tokio::task::spawn_blocking(move || orphaned.into_iter().map(StagedPinEntry::from_draft).collect::<Vec<_>>())
        .await
        .unwrap_or_default();
    {
      let mut session = self.staged.lock().await;
      for entry in entries {
        if session.pins.len() < MAX_STAGED_PINS && !session.contains(&entry.annotation.id) {
          session.upsert(entry);
        }
      }
      self.sync_views(&session);
    }
    self.broadcast_snapshot();
  }

  /// Another process's HUD took the page over: let it have the unsent pins too.
  pub(crate) async fn hand_over_drafts(&self) {
    let _ops = self.ops.lock().await;
    let mut session = self.staged.lock().await;
    let mut drafts: Vec<DraftPin> = session.pins.iter().map(StagedPinEntry::to_draft).collect();
    if drafts.is_empty() {
      return;
    }
    // This process deletes its screenshots with its pins, and the taker keeps its own.
    for draft in &mut drafts {
      if let Some(ref path) = draft.png {
        let copy = path.with_extension("handed-over.png");
        draft.png = std::fs::copy(path, &copy).ok().map(|_| copy);
      }
    }
    if self.store().hand_over(drafts) {
      session.pins.clear();
      session.renumber();
      self.sync_views(&session);
      drop(session);
      self.broadcast_snapshot();
    }
  }

  /// Whether the page is held still.
  #[must_use]
  pub fn is_frozen(&self) -> bool {
    self.frozen.load(Ordering::Acquire)
  }

  /// Make the page ready to be frozen. Timers set before this cannot be held.
  pub(crate) async fn prepare_freeze(&self, page: &Page) {
    if let Err(err) = self.freezer.lock().await.install(page).await {
      tracing::debug!(%err, "cannot prepare freezing the page");
    }
  }

  /// Hold the page's timers, animations, media, and hover menus still, or let them go on.
  ///
  /// `guard_pointer` also keeps pointer and focus events from the page.
  ///
  /// # Errors
  ///
  /// Returns a CDP error when the page cannot be reached.
  pub async fn set_frozen(&self, page: &Page, frozen: bool, guard_pointer: bool) -> Result<()> {
    require_support(page)?;
    let result = {
      let mut freezer = self.freezer.lock().await;
      let result = freezer.set(page, frozen, guard_pointer).await;
      self.frozen.store(freezer.is_frozen(), Ordering::Release);
      result
    };
    self.broadcast_snapshot();
    result
  }

  /// Hold a document that loaded while the page is frozen.
  pub(crate) async fn refresh_freeze(&self, page: &Page, guard_pointer: bool) {
    if self.is_frozen() {
      self.freezer.lock().await.refresh(page, guard_pointer).await;
    }
  }

  /// Let the page go on and take the freezing script out.
  pub(crate) async fn release_page(&self, page: &Page) {
    self.freezer.lock().await.uninstall(page).await;
    self.frozen.store(false, Ordering::Release);
  }

  /// Shared atomic counter tracking the number of currently staged pins.
  #[must_use]
  pub fn staged_count(&self) -> Arc<AtomicUsize> {
    Arc::clone(&self.staged_count)
  }

  /// Hand the agent a person's message about a sent pin.
  ///
  /// # Errors
  ///
  /// See [`AnnotationStore::post_message`].
  pub fn reply(
    &self,
    batch_id: &str,
    pin: &str,
    text: &str,
    author: Option<super::types::AnnotationAuthor>,
  ) -> Result<PinReply> {
    let pin = self
      .store()
      .post_message(batch_id, pin, MessageRole::Human, text, author, None)?;
    Ok(PinReply {
      batch_id: batch_id.to_owned(),
      pin,
    })
  }

  /// Ephemerally disable the `Debugger` domain across all pooled resolvers.
  pub(crate) async fn disable_debuggers(&self) {
    let mut pool = self.resolvers.lock().await;
    pool.disable_debuggers().await;
  }

  /// Close and detach all pooled provenance resolvers.
  pub(crate) async fn close_resolvers(&self) {
    let mut pool = self.resolvers.lock().await;
    pool.close().await;
  }
}

impl Drop for AnnotationHub {
  fn drop(&mut self) {
    self.store().orphan_drafts(self.id);
  }
}

#[cfg(test)]
mod tests;
