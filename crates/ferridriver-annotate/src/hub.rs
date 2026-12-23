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

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, RwLock, Weak};

use rustc_hash::FxHashMap;
use tokio::sync::{Mutex as AsyncMutex, broadcast, watch};

use ferridriver::backend::AnyPage;
use ferridriver::cdp_session::CdpSession;
use ferridriver::error::{FerriError, Result};
use ferridriver::page::Page;
use ferridriver::private_world::{PrivateNode, PrivateWorld};

use super::bridge::{RawBatchSubmit, RawPinEvent, RawPinUpdate, resolve_pin, resolve_related};
use super::flow::{Flow, FlowEdit, FlowView, Ground};
use super::freeze::Freezer;
use super::location::{
  PinNode, fetch_border_box, harvest_pin_target_with_classes, harvest_region_children, offset_rect, resolve_point,
};
use super::persist::DraftPin;
use super::recording::{FlowRecorder, TakenFlow, save_start_state};
use super::resolver::{
  LayoutFacts, PageSourceMaps, ProvenanceResolver, ResolvedElementProvenance, collect_causal_context,
};
use super::store::{AnnotationStore, PinReply};
use super::types::{
  AnnotateOptions, Annotation, AnnotationBatch, AnnotationBatchState, AnnotationHubEvent, AnnotationIntent,
  AnnotationKind, CssProvenance, EditRequest, FlowRequest, MessageRole, PinEdit, PinInput, PinPatch, PinStatus,
  PinTarget, PinVerifyStatus, RelatedElement, SentBatchView, SentPinView, StagedPinView, VerifyReport, ViewportRect,
};
use super::verify::capture_pin_baseline;
use super::{
  BatchNotifyFn, Feedback, build_preview_label, capture_error_baselines, composite, format_pin_delta_summary, now_ms,
  query_viewport_metrics, raw_pin_to_target, require_support, synthesize_interactive_locator,
};

/// Pins one page can hold unsubmitted. Each keeps a full screenshot in memory.
pub const MAX_STAGED_PINS: usize = 64;

/// Elements one pin can be about besides its main one.
pub(crate) const MAX_RELATED: usize = 11;

/// Limits on a freehand drawing.
const MAX_STROKES: usize = 40;
const MAX_STROKE_POINTS: usize = 400;

/// Changes one pin can try on the live page.
const MAX_EDITS: usize = 30;

/// Sent batches surfaces are told about.
const MAX_SENT_VIEWS: usize = 10;

/// Tells hubs apart in a store they share.
static NEXT_HUB_ID: AtomicU64 = AtomicU64::new(1);

/// Broadcast channel capacity for live [`AnnotationHubEvent`] surface fanout.
pub(crate) const EVENT_BROADCAST_CAPACITY: usize = 64;

/// Pool of [`ProvenanceResolver`] instances keyed by CDP renderer session ID,
/// supporting both the main page and out-of-process iframe (`OOPIF`) targets.
pub(crate) struct ResolverPool {
  resolvers: FxHashMap<Option<String>, ProvenanceResolver>,
  /// For browsers whose scripts are read through the page instead.
  page_maps: Option<PageSourceMaps>,
  workspace_root: Option<PathBuf>,
}

impl ResolverPool {
  #[must_use]
  pub(crate) fn new(workspace_root: Option<PathBuf>) -> Self {
    Self {
      resolvers: FxHashMap::default(),
      page_maps: None,
      workspace_root,
    }
  }

  /// Record a workspace root if none has been configured yet.
  pub(crate) fn set_workspace_root(&mut self, workspace_root: Option<PathBuf>) {
    if self.workspace_root.is_none() && workspace_root.is_some() {
      self.workspace_root = workspace_root;
    }
  }

  /// Resolve 3-tier provenance for `node` using the resolver attached to `node.page`'s
  /// renderer session (lazily attaching a dedicated CDP session for `OOPIF` targets, or
  /// falling back gracefully to the main page's resolver).
  pub(crate) async fn resolve_for_node(
    &mut self,
    main_page: &Arc<Page>,
    node: &PinNode,
    resolve_sources: bool,
  ) -> Option<ResolvedElementProvenance> {
    let world = PrivateWorld::of(main_page).await.ok()?;
    let AnyPage::Cdp(cdp) = main_page.inner() else {
      let maps = self.page_maps.get_or_insert_with(PageSourceMaps::default);
      maps.set_policy(main_page.navigation_policy().await);
      return maps
        .resolve(
          main_page,
          &world,
          &node.node,
          self.workspace_root.as_deref(),
          resolve_sources,
        )
        .await;
    };
    let backend_node_id = world.backend_node_id(&node.node).await.ok()??;
    let layout = LayoutFacts::read(&world, &node.node).await;
    let renderer = match node.node.frame() {
      Some(frame) => cdp.renderer_for_frame(frame).await.ok()?,
      None => None,
    };
    let page = renderer.as_deref().unwrap_or(cdp);
    let main_sid = cdp.primary_session_id().map(str::to_owned);
    let target_sid = page.primary_session_id().map(str::to_owned);

    if !self.resolvers.contains_key(&target_sid) {
      if target_sid == main_sid {
        if let Ok(res) = ProvenanceResolver::for_page(main_page, self.workspace_root.clone()).await {
          self.resolvers.insert(target_sid.clone(), res);
        }
      } else {
        // Lazily attach a dedicated CDP session directly to the OOPIF renderer target.
        // Not `session_parts`' target id: for an iframe's process that is the main page's.
        let (transport, _) = page.session_parts();
        let cdp_target_id = page.main_frame_id_or_target();
        let policy = main_page.navigation_policy().await;
        match CdpSession::attach_to_target(transport, cdp_target_id, None).await {
          Ok(session) => {
            let res = ProvenanceResolver::new(session, self.workspace_root.clone(), policy);
            self.resolvers.insert(target_sid.clone(), res);
          },
          Err(err) => {
            tracing::debug!(
              %err,
              session_id = ?target_sid,
              "OOPIF provenance session attach failed; falling back to main page resolver"
            );
            if !self.resolvers.contains_key(&main_sid)
              && let Ok(res) = ProvenanceResolver::for_page(main_page, self.workspace_root.clone()).await
            {
              self.resolvers.insert(main_sid.clone(), res);
            }
          },
        }
      }
    }

    let resolver = if self.resolvers.contains_key(&target_sid) {
      self.resolvers.get_mut(&target_sid)
    } else {
      self.resolvers.get_mut(&main_sid)
    }?;

    Some(resolver.resolve_element(backend_node_id, layout, resolve_sources).await)
  }

  /// Ephemerally disable the `Debugger` domain across all pooled resolvers.
  pub(crate) async fn disable_debuggers(&mut self) {
    for resolver in self.resolvers.values_mut() {
      resolver.disable_debugger().await;
    }
  }

  /// Disable domains and detach every pooled [`CdpSession`].
  pub(crate) async fn close(&mut self) {
    let drained = std::mem::take(&mut self.resolvers);
    for (_, resolver) in drained {
      resolver.close().await;
    }
  }
}

/// RAII guard representing one attached external annotation surface (e.g., a
/// remote viewer WebSocket or canvas overlay client).
///
/// Increments [`AnnotationHub::external_surface_count`] on attach and decrements
/// it automatically on drop.
#[derive(Debug)]
pub struct ExternalSurfaceGuard {
  external_surfaces: Arc<AtomicUsize>,
}

impl ExternalSurfaceGuard {
  fn acquire(external_surfaces: Arc<AtomicUsize>) -> Self {
    external_surfaces.fetch_add(1, Ordering::AcqRel);
    Self { external_surfaces }
  }
}

impl Drop for ExternalSurfaceGuard {
  fn drop(&mut self) {
    let _ = self
      .external_surfaces
      .try_update(Ordering::AcqRel, Ordering::Acquire, |c| Some(c.saturating_sub(1)));
  }
}

/// RAII guard for an agent waiting on this page's session for a batch.
///
/// Dropping it withdraws the request; [`AnnotationHubEvent::CollectEnded`] follows once
/// no other agent is waiting.
pub struct RemoteCollectGuard {
  hub: Arc<AnnotationHub>,
  store: Arc<AnnotationStore>,
  collect_id: u64,
}

impl std::fmt::Debug for RemoteCollectGuard {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RemoteCollectGuard")
      .field("collect_id", &self.collect_id)
      .finish_non_exhaustive()
  }
}

impl Drop for RemoteCollectGuard {
  fn drop(&mut self) {
    if !self.store.end_collect(self.collect_id) {
      let _ = self.hub.event_tx.send(AnnotationHubEvent::CollectEnded);
    }
  }
}

/// What the page looked like when a pin was captured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewportMetrics {
  pub size: (f64, f64),
  pub dpr: f64,
  pub scroll: (f64, f64),
}

impl Default for ViewportMetrics {
  fn default() -> Self {
    Self {
      size: (1280.0, 720.0),
      dpr: 1.0,
      scroll: (0.0, 0.0),
    }
  }
}

/// Clean screenshot together with the page state its pixels belong to.
#[derive(Clone)]
struct Capture {
  png: Option<Arc<[u8]>>,
  /// Where `png` is kept while the pin is unsent, if the store is on disk.
  file: Option<PathBuf>,
  metrics: ViewportMetrics,
  url: String,
}

impl Capture {
  async fn take(page: &Page) -> Self {
    let mut metrics = query_viewport_metrics(page).await;
    let mut url = page.url();
    for attempt in 0.. {
      let png = match page.screenshot().await {
        Ok(png) => Some(Arc::from(png)),
        Err(err) => {
          tracing::warn!(%err, "annotation screenshot failed");
          None
        },
      };
      let (metrics_after, url_after) = (query_viewport_metrics(page).await, page.url());
      let settled = metrics_after == metrics && url_after == url;
      (metrics, url) = (metrics_after, url_after);
      if settled || attempt == 2 {
        return Self {
          png,
          file: None,
          metrics,
          url,
        };
      }
    }
    Self {
      png: None,
      file: None,
      metrics,
      url,
    }
  }

  /// Whether a rect measured for `other` lands on the same pixels of this screenshot.
  fn shows(&self, other: &Self) -> bool {
    self.metrics == other.metrics && self.url == other.url
  }
}

/// Element behind a staged pin, for re-measuring it. Holds the renderer session
/// rather than the page, which owns this hub.
/// Capture-on-drop state for a single staged pin.
#[derive(Clone)]
struct StagedPinEntry {
  annotation: Annotation,
  capture: Capture,
  node: Option<PinNode>,
  /// Where the target is now, as opposed to `annotation.target.rect`, where it was.
  live_rect: ViewportRect,
  visible: bool,
  /// Elements of `annotation.related`, and where they are now.
  related: Vec<(PinNode, ViewportRect)>,
  /// Inline style the element had before a remote surface tried changes on it.
  tried: Vec<TriedEdit>,
  preview_label: Option<String>,
  /// The flow as recorded, for one that can still be edited.
  taken: Option<Arc<TakenFlow>>,
  edit: FlowEdit,
}

/// Inline value to put back when a tried change is reverted.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TriedEdit {
  property: String,
  inline: String,
  priority: String,
  before: String,
  after: String,
}

impl StagedPinEntry {
  fn to_draft(&self) -> DraftPin {
    DraftPin {
      annotation: self.annotation.clone(),
      viewport: self.capture.metrics.size,
      dpr: self.capture.metrics.dpr,
      scroll: self.capture.metrics.scroll,
      png: self.capture.file.clone(),
    }
  }

  /// Bring back a pin whose page is gone. Its element has to be found again by whoever
  /// draws it; until then it is listed but not shown on the page.
  fn from_draft(draft: DraftPin) -> Self {
    let png = draft.png.as_ref().and_then(|path| match std::fs::read(path) {
      Ok(bytes) => Some(Arc::from(bytes)),
      Err(err) => {
        tracing::warn!(%err, path = %path.display(), "screenshot of an unsent pin is gone");
        None
      },
    });
    Self {
      capture: Capture {
        png,
        file: draft.png,
        metrics: ViewportMetrics {
          size: draft.viewport,
          dpr: draft.dpr,
          scroll: draft.scroll,
        },
        url: draft.annotation.page_url.clone().unwrap_or_default(),
      },
      node: None,
      live_rect: draft.annotation.target.rect,
      visible: false,
      related: Vec::new(),
      tried: Vec::new(),
      preview_label: build_preview_label(&draft.annotation),
      // Its pictures went with the process that recorded it.
      taken: draft.annotation.flow.as_deref().map(|flow| {
        Arc::new(TakenFlow {
          flow: flow.clone(),
          pictures: Vec::new(),
        })
      }),
      edit: FlowEdit::default(),
      annotation: draft.annotation,
    }
  }

  fn to_view(&self) -> StagedPinView {
    StagedPinView {
      pin_id: self.annotation.id.clone(),
      number: self.annotation.number,
      kind: self.annotation.kind,
      intent: self.annotation.intent,
      note: self.annotation.note.clone(),
      flow: self.taken.as_ref().map(|taken| taken.flow.view_with(&self.edit)),
      rect: self.live_rect,
      tag: self.annotation.target.tag.clone(),
      exact_selector: self.annotation.target.exact_selector.clone(),
      preview_label: self.preview_label.clone(),
      author: self.annotation.author.clone(),
      page_url: self.annotation.page_url.clone(),
      visible: self.visible,
      frame_path: self.annotation.target.frame_path.clone(),
      related_selectors: self
        .annotation
        .related
        .iter()
        .filter_map(|related| related.target.exact_selector.clone())
        .collect(),
      related_rects: self.related.iter().map(|(_, rect)| *rect).collect(),
      strokes: {
        let dropped_at = self.annotation.target.rect;
        let moved = (self.live_rect.x - dropped_at.x, self.live_rect.y - dropped_at.y);
        self
          .annotation
          .strokes
          .iter()
          .map(|stroke| stroke.iter().map(|(x, y)| (x + moved.0, y + moved.1)).collect())
          .collect()
      },
      edits: self.annotation.edits.clone(),
      created_at_ms: self.annotation.created_at_ms,
    }
  }

  fn is_untouched_draft(&self) -> bool {
    self.annotation.kind != AnnotationKind::Flow
      && self.annotation.note.trim().is_empty()
      && self.annotation.edits.is_empty()
  }
}

/// Mutable staging buffer protected by [`AnnotationHub::staged`].
#[derive(Default)]
struct StagedSession {
  pins: Vec<StagedPinEntry>,
  next_pin_seq: u64,
  tampered: bool,
  started_at_ms: Option<u64>,
}

impl StagedSession {
  fn allocate_pin_id(&mut self, requested: Option<&str>) -> String {
    if let Some(id) = requested.map(str::trim).filter(|id| !id.is_empty()) {
      return id.to_owned();
    }
    loop {
      self.next_pin_seq = self.next_pin_seq.saturating_add(1);
      let candidate = format!("pin_{}", self.next_pin_seq);
      if !self.pins.iter().any(|p| p.annotation.id == candidate) {
        return candidate;
      }
    }
  }

  fn contains(&self, pin_id: &str) -> bool {
    self.pins.iter().any(|p| p.annotation.id == pin_id)
  }

  /// Insert `entry`, replacing a pin with the same id in place.
  fn upsert(&mut self, entry: StagedPinEntry) {
    self.started_at_ms.get_or_insert(entry.annotation.created_at_ms);
    if let Some(existing) = self.pins.iter_mut().find(|p| p.annotation.id == entry.annotation.id) {
      *existing = entry;
    } else {
      self.pins.push(entry);
    }
    self.renumber();
  }

  fn renumber(&mut self) {
    for (idx, entry) in self.pins.iter_mut().enumerate() {
      entry.annotation.number = pin_number(idx);
    }
    if self.pins.is_empty() {
      self.started_at_ms = None;
      self.tampered = false;
    }
  }

  fn view(&self, pin_id: &str) -> Option<StagedPinView> {
    self
      .pins
      .iter()
      .find(|p| p.annotation.id == pin_id)
      .map(StagedPinEntry::to_view)
  }

  fn views(&self) -> Vec<StagedPinView> {
    self.pins.iter().map(StagedPinEntry::to_view).collect()
  }
}

fn pin_number(idx: usize) -> u32 {
  u32::try_from(idx + 1).unwrap_or(u32::MAX)
}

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
  page: OnceLock<Weak<Page>>,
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

  fn bind_page(&self, page: &Arc<Page>) {
    let _ = self.page_closed.set(page.inner().shared().closed_flag());
    let _ = self.page.set(Arc::downgrade(page));
  }

  /// Take over unsent pins whose page is gone, so a crash, a closed tab, or a restart does
  /// not cost the person what they wrote.
  pub(crate) async fn adopt_drafts(&self, page: &Arc<Page>) {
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

  /// Sent batches as surfaces should show them, newest first.
  #[must_use]
  pub fn sent_views(&self) -> Vec<SentBatchView> {
    let mut batches = self.store().list();
    batches.retain(|batch| batch.state != AnnotationBatchState::Dismissed);
    let mut views: Vec<SentBatchView> = batches.iter().rev().take(MAX_SENT_VIEWS).map(sent_batch_view).collect();
    let rects = self
      .sent_rects
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    for pin in views.iter_mut().flat_map(|batch| &mut batch.pins) {
      if let Some((rect, visible)) = rects.get(&pin.pin_id) {
        pin.rect = rect.unwrap_or(pin.rect);
        pin.visible = *visible;
      }
    }
    drop(rects);
    views
  }

  /// Whether the page is held still.
  #[must_use]
  pub fn is_frozen(&self) -> bool {
    self.frozen.load(Ordering::Acquire)
  }

  /// Start keeping what the person does, for flows and for how they got to a pin.
  pub(crate) async fn watch_flows(&self, page: &Arc<Page>) {
    if self.flow_recorder().is_some() {
      return;
    }
    match FlowRecorder::of(page).await {
      Ok(recorder) => {
        *self.flows.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(recorder);
      },
      Err(err) => tracing::debug!(%err, "cannot record flows on this page"),
    }
  }

  pub(crate) fn forget_flows(&self) {
    *self.flows.write().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
  }

  fn flow_recorder(&self) -> Option<Arc<FlowRecorder>> {
    self
      .flows
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone()
  }

  /// Steps of the flow being recorded, `None` when none is.
  #[must_use]
  pub fn recorded_steps(&self) -> Option<usize> {
    *self.flow_recorder()?.recorded().borrow()
  }

  /// Wait until [`Self::recorded_steps`] may have changed.
  pub(crate) async fn steps_changed(&self) {
    let changed = match self.flow_recorder() {
      Some(recorder) => recorder.recorded().changed().await.is_ok(),
      None => false,
    };
    if !changed {
      std::future::pending::<()>().await;
    }
  }

  /// Start or end recording a flow, or take one of what was just done. Ending one stages it like
  /// a pin, to be edited and sent.
  ///
  /// # Errors
  ///
  /// Returns an error if the page cannot be recorded or nothing was done.
  pub(crate) async fn record_flow(
    &self,
    page: &Arc<Page>,
    request: FlowRequest,
    options: &AnnotateOptions,
  ) -> Result<Option<StagedPinView>> {
    require_support(page)?;
    self.watch_flows(page).await;
    let recorder = self
      .flow_recorder()
      .ok_or_else(|| FerriError::backend("this page cannot be recorded"))?;
    let taken = match request {
      FlowRequest::Start => {
        recorder.start().await;
        self.broadcast_snapshot();
        return Ok(None);
      },
      FlowRequest::Discard => {
        recorder.stop().await;
        self.broadcast_snapshot();
        return Ok(None);
      },
      FlowRequest::Stop => recorder.stop().await,
      FlowRequest::Recent => recorder.recent().await,
    };
    self.broadcast_snapshot();
    let taken = taken.ok_or_else(|| FerriError::invalid_argument("flow", "nothing was done on the page"))?;
    Box::pin(self.stage_flow(page, taken, options)).await.map(Some)
  }

  /// See whether a staged flow goes wrong again by itself and which steps it takes, if it may be
  /// done again without asking.
  pub(crate) async fn prove_flow(&self, page: &Arc<Page>, pin_id: &str) {
    let recorded = self.taken_flow(pin_id).await;
    let Some(taken) = recorded.filter(|taken| taken.flow.replays_freely()) else {
      return;
    };
    let proof = async {
      let ground = Ground::prepare(page, &taken.flow).await?;
      let proof = ground.prove(&taken.flow).await;
      ground.leave().await;
      proof
    };
    let proof = match Box::pin(proof).await {
      Ok(proof) => proof,
      Err(err) => {
        tracing::debug!(%err, pin_id, "the flow could not be done again");
        return;
      },
    };
    let mut session = self.staged.lock().await;
    let Some(entry) = session.pins.iter_mut().find(|pin| pin.annotation.id == pin_id) else {
      return;
    };
    let mut proven = (*taken).clone();
    proven.flow.proof = Some(proof);
    entry.annotation.flow = Some(Box::new(proven.flow.edited(&entry.edit)));
    entry.taken = Some(Arc::new(proven));
    self.sync_views(&session);
    drop(session);
    self.broadcast_snapshot();
  }

  async fn taken_flow(&self, pin_id: &str) -> Option<Arc<TakenFlow>> {
    let session = self.staged.lock().await;
    let entry = session.pins.iter().find(|pin| pin.annotation.id == pin_id)?;
    entry.taken.clone()
  }

  async fn stage_flow(
    &self,
    page: &Arc<Page>,
    mut taken: TakenFlow,
    options: &AnnotateOptions,
  ) -> Result<StagedPinView> {
    let _ops = self.ops.lock().await;
    let capture = Capture::take(page).await;
    (taken.flow.viewport_width, taken.flow.viewport_height) = capture.metrics.size;
    let mut annotation = Annotation {
      id: self.staged.lock().await.allocate_pin_id(None),
      number: 0,
      kind: AnnotationKind::Flow,
      intent: AnnotationIntent::Bug,
      note: String::new(),
      trusted_human_input: true,
      author: None,
      target: PinTarget::default(),
      source: None,
      css: None,
      causal: None,
      flow: Some(Box::new(taken.flow.clone())),
      page_url: Some(capture.url.clone()),
      baseline: capture_pin_baseline(page, &PinTarget::default()).await,
      related: Vec::new(),
      edits: Vec::new(),
      proposed_image_uri: None,
      strokes: Vec::new(),
      status: PinStatus::Open,
      thread: Vec::new(),
      drop_crop_artifact: None,
      before_clean_path: None,
      created_at_ms: now_ms(),
    };
    if options.include_causal_context {
      annotation.causal = Some(collect_causal_context(page, 10_000).await);
    }
    let pin_id = annotation.id.clone();
    let entry = StagedPinEntry {
      preview_label: None,
      live_rect: ViewportRect::default(),
      visible: false,
      node: None,
      related: Vec::new(),
      tried: Vec::new(),
      taken: Some(Arc::new(taken)),
      edit: FlowEdit::default(),
      annotation,
      capture,
    };
    let view = {
      let mut session = self.staged.lock().await;
      session.upsert(entry);
      self.sync_views(&session);
      session
        .view(&pin_id)
        .ok_or_else(|| FerriError::backend("the flow was discarded meanwhile"))?
    };
    let _ = self.event_tx.send(AnnotationHubEvent::PinStaged { pin: view.clone() });
    Ok(view)
  }

  /// Make the page ready to be frozen. Timers set before this cannot be held.
  pub(crate) async fn prepare_freeze(&self, page: &Arc<Page>) {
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
  pub async fn set_frozen(&self, page: &Arc<Page>, frozen: bool, guard_pointer: bool) -> Result<()> {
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
  pub(crate) async fn refresh_freeze(&self, page: &Arc<Page>, guard_pointer: bool) {
    if self.is_frozen() {
      self.freezer.lock().await.refresh(page, guard_pointer).await;
    }
  }

  /// Let the page go on and take the freezing script out.
  pub(crate) async fn release_page(&self, page: &Page) {
    self.freezer.lock().await.uninstall(page).await;
    self.frozen.store(false, Ordering::Release);
  }

  /// Whether at least one external annotation surface is currently attached.
  #[must_use]
  pub fn has_external_surface(&self) -> bool {
    self.external_surfaces.load(Ordering::Acquire) > 0
  }

  /// Number of external annotation surfaces currently attached.
  #[must_use]
  pub fn external_surface_count(&self) -> usize {
    self.external_surfaces.load(Ordering::Acquire)
  }

  /// Shared atomic counter tracking the number of currently staged pins.
  #[must_use]
  pub fn staged_count(&self) -> Arc<AtomicUsize> {
    Arc::clone(&self.staged_count)
  }

  /// Staged pins as surfaces should draw them.
  #[must_use]
  pub fn staged_views(&self) -> Vec<StagedPinView> {
    self
      .staged_views
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone()
  }

  /// Current state of the hub as an [`AnnotationHubEvent::Snapshot`].
  #[must_use]
  pub fn snapshot(&self) -> AnnotationHubEvent {
    let store = self.store();
    let (collecting, active_prompt) = store.active_collect();
    AnnotationHubEvent::Snapshot {
      active_prompt,
      collecting,
      staged: self.staged_views(),
      pending_batches: store.pending_count(),
      sent: self.sent_views(),
      frozen: self.is_frozen(),
      recording: self.recorded_steps(),
    }
  }

  /// Subscribe to live [`AnnotationHubEvent`]s without counting as a surface.
  #[must_use]
  pub(crate) fn subscribe_events(&self) -> broadcast::Receiver<AnnotationHubEvent> {
    self.event_tx.subscribe()
  }

  /// Attach an external annotation surface to this hub.
  ///
  /// Returns:
  /// 1. An [`ExternalSurfaceGuard`] that decrements the surface count on drop,
  /// 2. An initial [`AnnotationHubEvent::Snapshot`] reflecting current hub state, and
  /// 3. A live broadcast receiver subscribed to all subsequent [`AnnotationHubEvent`]s.
  #[must_use]
  pub fn attach_surface(
    &self,
  ) -> (
    ExternalSurfaceGuard,
    AnnotationHubEvent,
    broadcast::Receiver<AnnotationHubEvent>,
  ) {
    let rx = self.event_tx.subscribe();
    let guard = ExternalSurfaceGuard::acquire(Arc::clone(&self.external_surfaces));
    (guard, self.snapshot(), rx)
  }

  /// Watch that changes when the person cancels the local HUD.
  pub(crate) fn watch_cancelled(&self) -> watch::Receiver<u64> {
    self.cancelled.subscribe()
  }

  /// Record that the person cancelled: staged pins are discarded.
  pub(crate) async fn cancel(&self) {
    self.clear_staged().await;
    self.cancelled.send_modify(|count| *count = count.wrapping_add(1));
  }

  /// Announce that an agent is waiting for a batch. The request is shared by every page
  /// of the session and lasts until the returned [`RemoteCollectGuard`] drops.
  #[must_use]
  pub fn begin_remote_collect(self: &Arc<Self>, prompt: Option<String>, timeout_ms: u64) -> RemoteCollectGuard {
    let store = self.store();
    let collect_id = store.begin_collect(prompt.clone());
    let _ = self
      .event_tx
      .send(AnnotationHubEvent::CollectRequested { prompt, timeout_ms });
    RemoteCollectGuard {
      hub: Arc::clone(self),
      store,
      collect_id,
    }
  }

  /// Broadcast a Mode C [`VerifyReport`] outcome to all attached surfaces.
  pub fn notify_batch_verified(&self, report: &VerifyReport) {
    let _ = self.event_tx.send(AnnotationHubEvent::BatchVerified {
      batch_id: report.batch_id.clone(),
      passed: report.passed,
      summary: format_verify_summary(report),
    });
  }

  /// Broadcast a brief human-readable toast message to all attached surfaces.
  pub fn notify_toast(&self, message: impl Into<String>) {
    let _ = self.event_tx.send(AnnotationHubEvent::Toast {
      message: message.into(),
    });
  }

  /// Stage a pin from any surface (remote viewer, SDK, or headless client).
  ///
  /// Captures a clean PNG immediately on drop, resolves the target node purely over
  /// CDP, updates staged state, and broadcasts [`AnnotationHubEvent::PinStaged`] along
  /// with [`AnnotationHubEvent::PinPreviewReady`] when a preview label resolves.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::Unsupported`] for a browser that draws nothing, and
  /// [`FerriError::InvalidArgument`] when [`MAX_STAGED_PINS`] are staged already or
  /// nothing is found at the pin's position.
  pub async fn stage_pin(&self, page: &Arc<Page>, input: PinInput, options: &AnnotateOptions) -> Result<StagedPinView> {
    require_support(page)?;
    self.bind_page(page);
    let _ops = self.ops.lock().await;
    let requested_id = input.pin_id.as_deref().map(str::trim).map(str::to_owned);
    self.ensure_room(requested_id.as_deref()).await?;

    let mut entry = Box::pin(self.capture_pin_from_input(page, input, options)).await?;
    self.keep_screenshot(&mut entry).await;
    let mut session = self.staged.lock().await;
    entry.annotation.id = session.allocate_pin_id(requested_id.as_deref());
    self.commit_staged(&mut session, entry)
  }

  /// Save an unsent pin's screenshot next to the store's file, if it has one.
  async fn keep_screenshot(&self, entry: &mut StagedPinEntry) {
    let (Some(dir), Some(png)) = (self.store().drafts_dir(), entry.capture.png.clone()) else {
      return;
    };
    let path = dir.join(format!(
      "{}-{}.png",
      now_ms(),
      NEXT_HUB_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let written = {
      let path = path.clone();
      tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&path, &png)
      })
      .await
    };
    match written {
      Ok(Ok(())) => entry.capture.file = Some(path),
      Ok(Err(err)) => tracing::warn!(%err, "cannot keep the screenshot of an unsent pin"),
      Err(err) => tracing::warn!(%err, "cannot keep the screenshot of an unsent pin"),
    }
  }

  async fn ensure_room(&self, pin_id: Option<&str>) -> Result<()> {
    let session = self.staged.lock().await;
    if session.pins.len() < MAX_STAGED_PINS || pin_id.is_some_and(|id| session.contains(id)) {
      return Ok(());
    }
    Err(FerriError::invalid_argument(
      "pins",
      format!("{MAX_STAGED_PINS} annotation pins are staged already; submit or delete some first"),
    ))
  }

  fn commit_staged(&self, session: &mut StagedSession, entry: StagedPinEntry) -> Result<StagedPinView> {
    let pin_id = entry.annotation.id.clone();
    session.upsert(entry);
    self.sync_views(session);
    let view = session
      .view(&pin_id)
      .ok_or_else(|| FerriError::backend("staged pin disappeared during insertion"))?;

    let _ = self.event_tx.send(AnnotationHubEvent::PinStaged { pin: view.clone() });
    if let Some(ref label) = view.preview_label {
      let _ = self.event_tx.send(AnnotationHubEvent::PinPreviewReady {
        pin_id,
        preview_label: label.clone(),
      });
    }
    Ok(view)
  }

  /// Apply an incremental [`PinPatch`] to an already-staged pin and broadcast
  /// [`AnnotationHubEvent::PinUpdated`].
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] if no staged pin matches `pin_id`.
  pub async fn update_pin(&self, pin_id: &str, patch: PinPatch) -> Result<StagedPinView> {
    let _ops = self.ops.lock().await;
    let mut session = self.staged.lock().await;
    let Some(entry) = session.pins.iter_mut().find(|p| p.annotation.id == pin_id) else {
      return Err(FerriError::invalid_argument(
        "pin_id",
        format!("no staged annotation pin with id `{pin_id}`"),
      ));
    };
    apply_pin_patch(&mut entry.annotation, &patch);
    if let (Some(edit), Some(taken)) = (&patch.flow, &entry.taken) {
      entry.annotation.flow = Some(Box::new(taken.flow.edited(edit)));
      entry.edit.clone_from(edit);
    }
    if let Some(rect) = patch.rect.filter(|rect| rect.is_non_empty()) {
      entry.live_rect = rect;
    }
    entry.preview_label = build_preview_label(&entry.annotation);
    let view = entry.to_view();
    self.sync_views(&session);
    drop(session);

    let _ = self.event_tx.send(AnnotationHubEvent::PinUpdated { pin: view.clone() });
    Ok(view)
  }

  /// Delete a staged pin by `pin_id`, broadcasting [`AnnotationHubEvent::PinDeleted`]
  /// and a snapshot with the new numbering when a pin was removed.
  pub async fn delete_pin(&self, pin_id: &str) -> bool {
    let _ops = self.ops.lock().await;
    let mut session = self.staged.lock().await;
    if !session.contains(pin_id) {
      return false;
    }
    let removed: Vec<StagedPinEntry> = session.pins.extract_if(.., |p| p.annotation.id == pin_id).collect();
    session.renumber();
    self.sync_views(&session);
    drop(session);
    self.revert_tried(removed).await;

    let _ = self.event_tx.send(AnnotationHubEvent::PinDeleted {
      pin_id: pin_id.to_owned(),
    });
    self.broadcast_snapshot();
    true
  }

  /// Clear all staged pins and ephemerally disable pooled CDP `Debugger` domains.
  pub async fn clear_staged(&self) {
    let _ops = self.ops.lock().await;
    {
      let mut session = self.staged.lock().await;
      let cleared = std::mem::take(&mut session.pins);
      session.renumber();
      self.sync_views(&session);
      drop(session);
      self.revert_tried(cleared).await;
    }
    self.broadcast_snapshot();
    self.disable_debuggers().await;
  }

  /// Try changes on a staged pin's element, live on the page, replacing those tried before.
  /// An empty list puts the element back.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] for an unknown pin, one without an element, or
  /// a malformed change, and a CDP error when the element cannot be reached.
  pub async fn try_edits(&self, page: &Arc<Page>, pin_id: &str, edits: Vec<EditRequest>) -> Result<StagedPinView> {
    if edits.len() > MAX_EDITS {
      return Err(FerriError::invalid_argument(
        "edits",
        format!("a pin takes at most {MAX_EDITS} changes"),
      ));
    }
    require_support(page)?;
    let _ops = self.ops.lock().await;
    let (node, tried) = {
      let session = self.staged.lock().await;
      let entry = session.pins.iter().find(|p| p.annotation.id == pin_id).ok_or_else(|| {
        FerriError::invalid_argument("pin_id", format!("no staged annotation pin with id `{pin_id}`"))
      })?;
      let node = entry
        .node
        .clone()
        .ok_or_else(|| FerriError::invalid_argument("pin_id", "only a pin on an element can be adjusted"))?;
      (node, entry.tried.clone())
    };
    let world = PrivateWorld::of(page).await?;
    let tried: Vec<TriedEdit> = apply_edits(&world, &node.node, &tried, &edits).await?;

    let mut session = self.staged.lock().await;
    let entry = session
      .pins
      .iter_mut()
      .find(|p| p.annotation.id == pin_id)
      .ok_or_else(|| FerriError::invalid_argument("pin_id", "the pin was deleted meanwhile"))?;
    entry.annotation.edits = tried
      .iter()
      .map(|edit| PinEdit {
        property: edit.property.clone(),
        before: edit.before.clone(),
        after: edit.after.clone(),
      })
      .collect();
    entry.tried = tried;
    let view = entry.to_view();
    self.sync_views(&session);
    drop(session);
    let _ = self.event_tx.send(AnnotationHubEvent::PinUpdated { pin: view.clone() });
    Ok(view)
  }

  /// Put elements back that a remote surface changed for pins that are no longer staged.
  async fn revert_tried(&self, entries: Vec<StagedPinEntry>) {
    let Some(page) = self.page.get().and_then(Weak::upgrade) else {
      return;
    };
    let Ok(world) = PrivateWorld::of(&page).await else {
      return;
    };
    for entry in entries {
      if let Some(ref node) = entry.node
        && !entry.tried.is_empty()
        && let Err(err) = apply_edits(&world, &node.node, &entry.tried, &[]).await
      {
        tracing::debug!(%err, "cannot put a tried change back");
      }
    }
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

  /// Send every surface the full state.
  pub fn broadcast_snapshot(&self) {
    let _ = self.event_tx.send(self.snapshot());
  }

  /// Finalize staged pins into an [`AnnotationBatch`].
  ///
  /// Pins without a note stay staged as long as another pin has one: several people
  /// share this buffer, and such a pin is usually one somebody is still writing.
  ///
  /// Composites the annotated PNG, writes artifacts when `options.artifact_dir` is set,
  /// pushes the batch into [`Self::store`], and broadcasts
  /// [`AnnotationHubEvent::BatchFinalized`].
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] if no pins are currently staged.
  pub async fn submit_staged(
    &self,
    page: &Arc<Page>,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
  ) -> Result<AnnotationBatch> {
    let _ops = self.ops.lock().await;
    self.submit_where(page, options, on_batch, true).await
  }

  async fn submit_where(
    &self,
    page: &Arc<Page>,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
    keep_drafts: bool,
  ) -> Result<AnnotationBatch> {
    let (entries, tampered, started_at_ms, left_over) = {
      let mut session = self.staged.lock().await;
      if session.pins.is_empty() {
        return Err(FerriError::invalid_argument(
          "staged",
          "no staged annotation pins to submit",
        ));
      }
      let tampered = session.tampered;
      let started_at_ms = session.started_at_ms;
      let (entries, drafts) = split_untouched_drafts(std::mem::take(&mut session.pins), keep_drafts);
      session.started_at_ms = drafts.first().map(|draft| draft.annotation.created_at_ms);
      session.pins = drafts;
      session.renumber();
      self.sync_views(&session);
      (entries, tampered, started_at_ms, !session.pins.is_empty())
    };

    let result = Box::pin(self.finalize_entries(page, entries, tampered, started_at_ms, options, on_batch)).await;
    if left_over {
      self.broadcast_snapshot();
    }
    self.disable_debuggers().await;
    result
  }

  /// Resolve and immediately submit a one-shot list of [`PinInput`]s without mutating
  /// any unrelated staged pins.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] if `pins` is empty, has more than
  /// [`MAX_STAGED_PINS`] entries, or points at nothing, or [`FerriError::Unsupported`]
  /// for a browser that draws nothing.
  pub async fn submit_one_shot(
    &self,
    page: &Arc<Page>,
    pins: Vec<PinInput>,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
  ) -> Result<AnnotationBatch> {
    if pins.is_empty() || pins.len() > MAX_STAGED_PINS {
      return Err(FerriError::invalid_argument(
        "pins",
        format!(
          "an annotation batch takes 1 to {MAX_STAGED_PINS} pins, got {}",
          pins.len()
        ),
      ));
    }
    require_support(page)?;
    let _ops = self.ops.lock().await;

    let started_at_ms = now_ms();
    let mut batch = StagedSession::default();
    for input in pins {
      let requested_id = input.pin_id.clone();
      let mut entry = Box::pin(self.capture_pin_from_input(page, input, options)).await?;
      entry.annotation.id = batch.allocate_pin_id(requested_id.as_deref());
      batch.upsert(entry);
    }

    let result = Box::pin(self.finalize_entries(page, batch.pins, false, Some(started_at_ms), options, on_batch)).await;
    self.disable_debuggers().await;
    result
  }

  /// Stage a pin dropped or moved to another element in the local HUD.
  pub(crate) async fn stage_hud_pin(
    &self,
    page: &Arc<Page>,
    raw: &RawPinEvent,
    options: &AnnotateOptions,
  ) -> Result<StagedPinView> {
    let _ops = self.ops.lock().await;
    self.ensure_room(Some(&raw.pin_id)).await?;
    let mut entry = Box::pin(self.capture_pin_from_hud(page, raw, options)).await?;
    self.keep_screenshot(&mut entry).await;
    let mut session = self.staged.lock().await;
    if let Some(existing) = session.pins.iter().find(|p| p.annotation.id == raw.pin_id)
      && existing.annotation.target.exact_selector == entry.annotation.target.exact_selector
    {
      // Only further elements were picked: what was tried on the first one still stands.
      entry.annotation.edits.clone_from(&existing.annotation.edits);
    }
    session.tampered |= raw.tampered;
    self.commit_staged(&mut session, entry)
  }

  /// Apply a local HUD note or intent edit.
  pub(crate) async fn update_hud_pin(&self, update: RawPinUpdate) {
    if update.tampered {
      self.staged.lock().await.tampered = true;
    }
    let patch = PinPatch {
      intent: Some(update.intent),
      note: Some(update.note),
      flow: update.flow,
      ..PinPatch::default()
    };
    if let Err(err) = self.update_pin(&update.pin_id, patch).await {
      tracing::debug!(%err, "annotation HUD edited a pin that is not staged");
      return;
    }
    let mut session = self.staged.lock().await;
    let Some(entry) = session.pins.iter_mut().find(|p| p.annotation.id == update.pin_id) else {
      return;
    };
    let mut edits = update.edits;
    edits.truncate(MAX_EDITS);
    if entry.annotation.edits != edits {
      entry.annotation.edits = edits;
      self.sync_views(&session);
    }
  }

  /// Finalize a local HUD submission: every pin staged on this page, including those
  /// dropped in iframes, on earlier documents, or from remote surfaces.
  pub(crate) async fn submit_hud_batch(
    &self,
    page: &Arc<Page>,
    submit: RawBatchSubmit,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
  ) -> Result<AnnotationBatch> {
    let _ops = self.ops.lock().await;
    let mut tampered = submit.tampered;
    for raw in submit.pins {
      tampered |= raw.tampered;
      let mut session = self.staged.lock().await;
      if let Some(existing) = session.pins.iter_mut().find(|p| p.annotation.id == raw.pin_id) {
        existing.annotation.intent = raw.intent;
        existing.annotation.note = raw.note;
      } else {
        drop(session);
        let entry = Box::pin(self.capture_pin_from_hud(page, &raw, options)).await?;
        self.staged.lock().await.upsert(entry);
      }
    }
    self.staged.lock().await.tampered |= tampered;
    self.submit_where(page, options, on_batch, false).await
  }

  /// Re-measure pins and broadcast a snapshot when any moved, so surfaces that draw over a
  /// video of the page follow scrolling, layout, and navigation.
  pub async fn refresh_pins(&self, page: &Arc<Page>) {
    if require_support(page).is_err() {
      return;
    }
    let sent_moved = self.refresh_sent(page).await;
    let staged_moved = self.staged_count.load(Ordering::Relaxed) > 0 && self.refresh_staged(page).await;
    if sent_moved || staged_moved {
      self.broadcast_snapshot();
    }
  }

  /// Find the elements of sent pins again. By selector: the agent's edit usually replaced
  /// the element itself.
  async fn refresh_sent(&self, page: &Arc<Page>) -> bool {
    const MEASURE_JS: &str = r"(pins => {
      const [width, height] = [innerWidth, innerHeight];
      const find = selector => {
        let root = document, found = null;
        for (const part of selector.split(' >> ')) {
          if (found) root = found.shadowRoot;
          const matches = root ? root.querySelectorAll(part) : [];
          if (matches.length !== 1) return null;
          found = matches[0];
        }
        return found;
      };
      return pins.map(({ selector, area }) => {
        let rect = null;
        try {
          if (area) rect = { x: area.x - scrollX, y: area.y - scrollY, width: area.width, height: area.height };
          else rect = find(selector)?.getBoundingClientRect().toJSON() ?? null;
        } catch {}
        if (!rect) return [null, false];
        const { x, y, width: w, height: h } = rect;
        return [{ x, y, width: w, height: h }, w > 0 && h > 0 && x < width && y < height && x + w > 0 && y + h > 0];
      });
    })";
    let mut batches = self.store().list();
    batches.retain(|batch| batch.state != AnnotationBatchState::Dismissed);
    let url = page.url();
    let (mut here, mut elsewhere) = (Vec::new(), Vec::new());
    for (batch, pin) in batches
      .iter()
      .rev()
      .take(MAX_SENT_VIEWS)
      .flat_map(|batch| batch.pins.iter().map(move |pin| (batch, pin)))
    {
      let same_page = without_fragment(pin.page_url.as_deref().unwrap_or(&batch.url)) == without_fragment(&url);
      let area = (pin.kind == AnnotationKind::Region)
        .then_some(pin.baseline.as_ref())
        .flatten()
        .map(|baseline| offset_rect(pin.target.rect, (baseline.scroll_x, baseline.scroll_y)));
      match pin.target.exact_selector {
        _ if !same_page || !pin.target.frame_path.is_empty() => elsewhere.push(pin.id.clone()),
        ref selector if selector.is_some() || area.is_some() => {
          here.push((
            pin.id.clone(),
            serde_json::json!({ "selector": selector, "area": area }),
          ));
        },
        _ => elsewhere.push(pin.id.clone()),
      }
    }

    let mut rects: FxHashMap<String, (Option<ViewportRect>, bool)> =
      elsewhere.into_iter().map(|id| (id, (None, false))).collect();
    if !here.is_empty() {
      let (ids, pins): (Vec<String>, Vec<serde_json::Value>) = here.into_iter().unzip();
      let expression = format!("{MEASURE_JS}({})", serde_json::Value::Array(pins));
      let Ok(Some(measured)) = page.inner().evaluate(&expression).await else {
        return false;
      };
      let Ok(measured) = serde_json::from_value::<Vec<(Option<ViewportRect>, bool)>>(measured) else {
        return false;
      };
      rects.extend(ids.into_iter().zip(measured));
    }
    let mut current = self
      .sent_rects
      .write()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let moved = *current != rects;
    *current = rects;
    moved
  }

  async fn refresh_staged(&self, page: &Arc<Page>) -> bool {
    let pins: Vec<StagedPinEntry> = self.staged.lock().await.pins.clone();
    let metrics = query_viewport_metrics(page).await;
    let url = page.url();
    let viewport = ViewportRect {
      x: 0.0,
      y: 0.0,
      width: metrics.size.0,
      height: metrics.size.1,
    };

    let Ok(world) = PrivateWorld::of(page).await else {
      return false;
    };
    let mut measured = Vec::with_capacity(pins.len());
    for pin in pins {
      let dropped_at = pin.capture.metrics.scroll;
      let scrolled = (dropped_at.0 - metrics.scroll.0, dropped_at.1 - metrics.scroll.1);
      let rect = match pin.node {
        Some(ref node) => fetch_border_box(&world, &node.scrolled(scrolled)).await,
        None => (pin.capture.url == url).then(|| offset_rect(pin.annotation.target.rect, scrolled)),
      };
      let mut related = Vec::with_capacity(pin.related.len());
      for (node, last) in &pin.related {
        let rect = fetch_border_box(&world, &node.scrolled(scrolled)).await;
        related.push(rect.unwrap_or(*last));
      }
      let visible = rect.is_some_and(|rect| rect.intersect(viewport).is_some());
      measured.push((pin.annotation.id, rect, visible, related));
    }

    let mut session = self.staged.lock().await;
    let mut moved = false;
    for (pin_id, rect, visible, related) in measured {
      let Some(entry) = session.pins.iter_mut().find(|p| p.annotation.id == pin_id) else {
        continue;
      };
      let rect = rect.unwrap_or(entry.live_rect);
      if rect != entry.live_rect || visible != entry.visible {
        entry.live_rect = rect;
        entry.visible = visible;
        moved = true;
      }
      for ((_, last), rect) in entry.related.iter_mut().zip(related) {
        moved |= *last != rect;
        *last = rect;
      }
    }
    if moved {
      self.sync_views(&session);
    }
    moved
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

  fn sync_views(&self, session: &StagedSession) {
    self.staged_count.store(session.pins.len(), Ordering::Relaxed);
    *self
      .staged_views
      .write()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = session.views();
    let drafts: Vec<DraftPin> = session.pins.iter().map(StagedPinEntry::to_draft).collect();
    let changed = {
      let mut guard = self.drafts.write().unwrap_or_else(std::sync::PoisonError::into_inner);
      let changed = *guard != drafts;
      *guard = drafts;
      changed
    };
    if changed {
      self.save_drafts();
    }
  }

  async fn capture_pin_from_input(
    &self,
    page: &Arc<Page>,
    input: PinInput,
    options: &AnnotateOptions,
  ) -> Result<StagedPinEntry> {
    require_support(page)?;
    let strokes = checked_strokes(input.strokes)?;
    if input.related_points.len() > MAX_RELATED {
      return Err(FerriError::invalid_argument(
        "related_points",
        format!("a pin takes at most {MAX_RELATED} further elements"),
      ));
    }
    let capture = Capture::take(page).await;

    let hinted = input.target_hint.is_some();
    let mut target = input.target_hint.unwrap_or_default();
    if let Some(rect) = input.rect.filter(|rect| rect.is_non_empty()) {
      target.rect = rect;
    }
    if target.selected_text.is_none() {
      target.selected_text = input.selected_text;
    }

    let mut classes = input.classes;
    let mut node = None;
    if input.kind == AnnotationKind::Region {
      if !target.rect.is_non_empty() {
        return Err(FerriError::invalid_argument(
          "rect",
          "a region pin needs a non-empty rect",
        ));
      }
      if target.tag.is_empty() {
        target.tag.push_str("region");
      }
      if target.region_children.is_empty() {
        target.region_children = harvest_region_children(page, target.rect).await;
      }
    } else {
      let point = match (input.client_x, input.client_y) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some((x, y)),
        _ if target.rect.is_non_empty() => Some((
          target.rect.x + target.rect.width * 0.5,
          target.rect.y + target.rect.height * 0.5,
        )),
        _ => None,
      };
      if let Some((x, y)) = point {
        node = resolve_point(page, x, y).await?;
      }
      if let Some(ref resolved) = node {
        let (harvested, harvested_classes) =
          harvest_pin_target_with_classes(&PrivateWorld::of(page).await?, resolved).await;
        // The caller's rect may describe whatever was hovered a moment earlier.
        if input.kind == AnnotationKind::Element && harvested.rect.is_non_empty() {
          target.rect = harvested.rect;
        }
        merge_missing_target_fields(&mut target, harvested);
        if classes.is_empty() {
          classes = harvested_classes;
        }
      } else if !hinted {
        return Err(FerriError::invalid_argument("pin", "no element at the pin's position"));
      }
    }

    let mut related = Vec::new();
    for (x, y) in input.related_points {
      if let Some(found) = resolve_point(page, x, y).await? {
        related.push(found);
      }
    }

    let annotation = Annotation {
      id: input.pin_id.unwrap_or_default(),
      number: 0,
      kind: input.kind,
      intent: input.intent,
      note: input.note,
      trusted_human_input: input.trusted_human_input,
      author: input.author,
      target,
      source: None,
      css: None,
      causal: None,
      flow: None,
      page_url: Some(capture.url.clone()),
      baseline: None,
      related: Vec::new(),
      edits: Vec::new(),
      proposed_image_uri: None,
      strokes,
      status: PinStatus::Open,
      thread: Vec::new(),
      drop_crop_artifact: None,
      before_clean_path: None,
      created_at_ms: input.created_at_ms.filter(|&t| t > 0).unwrap_or_else(now_ms),
    };
    Ok(Box::pin(self.enrich(page, annotation, node, related, classes, capture, options)).await)
  }

  async fn capture_pin_from_hud(
    &self,
    page: &Arc<Page>,
    raw: &RawPinEvent,
    options: &AnnotateOptions,
  ) -> Result<StagedPinEntry> {
    require_support(page)?;
    let strokes = checked_strokes(raw.strokes.clone())?;
    let mut capture = Capture::take(page).await;
    if let Some(ref dropped_on) = raw.page_url
      && *dropped_on != capture.url
    {
      // The page navigated first, so the screenshot shows something else.
      capture.png = None;
      capture.url.clone_from(dropped_on);
    }
    let mut target = raw_pin_to_target(raw);

    let picked = match resolve_pin(page, raw).await {
      Ok(picked) => picked,
      Err(err) => {
        tracing::debug!(%err, pin_id = %raw.pin_id, "annotation HUD target did not resolve");
        None
      },
    };
    if let Some(ref picked) = picked {
      target.frame_path.clone_from(&picked.frame_path);
      target.rect = offset_rect(target.rect, picked.frame_offset);
    }
    if raw.is_top_frame && !raw.is_fixed {
      // The person may have scrolled between dropping the pin and the screenshot.
      let (now_x, now_y) = capture.metrics.scroll;
      target.rect = offset_rect(target.rect, (raw.scroll_x - now_x, raw.scroll_y - now_y));
    }
    let moved = (target.rect.x - raw.rect.x, target.rect.y - raw.rect.y);
    let strokes = strokes
      .into_iter()
      .map(|stroke| stroke.into_iter().map(|(x, y)| (x + moved.0, y + moved.1)).collect())
      .collect();

    let annotation = Annotation {
      id: raw.pin_id.clone(),
      number: raw.number,
      kind: raw.kind,
      intent: raw.intent,
      note: raw.note.clone(),
      trusted_human_input: true,
      author: None,
      target,
      source: None,
      css: None,
      causal: None,
      flow: None,
      page_url: Some(capture.url.clone()),
      baseline: None,
      related: Vec::new(),
      edits: Vec::new(),
      proposed_image_uri: None,
      strokes,
      status: PinStatus::Open,
      thread: Vec::new(),
      drop_crop_artifact: None,
      before_clean_path: None,
      created_at_ms: if raw.created_at_ms > 0 {
        raw.created_at_ms
      } else {
        now_ms()
      },
    };
    let node = picked.filter(|_| raw.kind != AnnotationKind::Region);
    let related = resolve_related(page, raw).await;
    Ok(Box::pin(self.enrich(page, annotation, node, related, raw.classes.clone(), capture, options)).await)
  }

  /// Attach source, CSS, and causal context to a pin whose target is known.
  async fn enrich(
    &self,
    page: &Arc<Page>,
    mut annotation: Annotation,
    node: Option<PinNode>,
    related: Vec<PinNode>,
    classes: Vec<String>,
    capture: Capture,
    options: &AnnotateOptions,
  ) -> StagedPinEntry {
    if capture.url == page.url() {
      annotation.baseline = capture_pin_baseline(page, &annotation.target).await;
    }
    if let (Some(baseline), Some(recorder)) = (&annotation.baseline, self.flow_recorder()) {
      #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a time since 1970 in milliseconds"
      )]
      let loaded = baseline.document_origin_ms.max(0.0) as u64;
      annotation.flow = recorder.leading_to(loaded).map(Box::new);
    }
    if let Some(ref node) = node {
      let provenance = {
        let mut pool = self.resolvers.lock().await;
        pool.set_workspace_root(options.workspace_root.clone());
        Box::pin(pool.resolve_for_node(page, node, options.resolve_sources)).await
      };
      if let Some(provenance) = provenance {
        apply_resolved_provenance(&mut annotation, provenance);
      }
    }
    let mut related_nodes = Vec::with_capacity(related.len());
    for node in &related {
      let Ok(world) = PrivateWorld::of(page).await else {
        break;
      };
      let (target, classes) = harvest_pin_target_with_classes(&world, node).await;
      let mut element = RelatedElement {
        baseline: capture_pin_baseline(page, &target).await,
        target,
        source: None,
        css: None,
      };
      let provenance = {
        let mut pool = self.resolvers.lock().await;
        Box::pin(pool.resolve_for_node(page, node, options.resolve_sources)).await
      };
      if let Some(provenance) = provenance {
        element.source = provenance.source;
        element.css = provenance.css;
      }
      if !classes.is_empty() {
        let css = element.css.get_or_insert_with(CssProvenance::default);
        if css.classes.is_empty() {
          css.classes = classes;
        }
      }
      if element.target.interactive_locator.is_none() {
        element.target.interactive_locator = synthesize_interactive_locator(&element.target);
      }
      related_nodes.push((node.clone(), element.target.rect));
      annotation.related.push(element);
    }
    if !classes.is_empty() {
      let css = annotation.css.get_or_insert_with(CssProvenance::default);
      if css.classes.is_empty() {
        css.classes = classes;
      }
    }
    if annotation.target.interactive_locator.is_none() {
      annotation.target.interactive_locator = synthesize_interactive_locator(&annotation.target);
    }
    if options.include_causal_context {
      let causal = collect_causal_context(page, 10_000).await;
      if !causal.failed_requests.is_empty() || !causal.console_errors.is_empty() {
        annotation.causal = Some(causal);
      }
    }

    StagedPinEntry {
      preview_label: build_preview_label(&annotation),
      live_rect: annotation.target.rect,
      visible: true,
      // Text and region pins mark an area, not the element's own box.
      node: node.filter(|_| annotation.kind == AnnotationKind::Element),
      related: related_nodes,
      tried: Vec::new(),
      taken: None,
      edit: FlowEdit::default(),
      annotation,
      capture,
    }
  }

  async fn finalize_entries(
    &self,
    page: &Arc<Page>,
    entries: Vec<StagedPinEntry>,
    tampered: bool,
    started_at_ms: Option<u64>,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
  ) -> Result<AnnotationBatch> {
    // Errors the person triggered before submitting are not regressions of the fix.
    let (console_error_baseline, page_error_baseline) = capture_error_baselines(page);
    let store = self.store();
    let batch_id = store.next_batch_id();
    let title = page.title().await.unwrap_or_default();

    let Some(base) = entries
      .iter()
      .rev()
      .find(|entry| entry.capture.png.is_some())
      .or_else(|| entries.last())
      .map(|entry| entry.capture.clone())
    else {
      return Err(FerriError::invalid_argument(
        "pins",
        "cannot finalize an empty annotation batch",
      ));
    };

    // Changes tried on the page are still applied: show the agent what they look like.
    let url_now = page.url();
    let shows_edits = |entry: &StagedPinEntry| !entry.annotation.edits.is_empty() && entry.capture.url == url_now;
    let proposed = if entries.iter().any(shows_edits) {
      page
        .screenshot()
        .await
        .map_err(|err| tracing::warn!(%err, "cannot capture the changes tried on the page"))
        .ok()
    } else {
      None
    };
    let edited: Vec<bool> = entries.iter().map(shows_edits).collect();
    let flows: Vec<_> = entries
      .iter()
      .map(|entry| (entry.taken.clone(), entry.edit.clone()))
      .collect();
    self.revert_tried(entries.clone()).await;

    let mut pins = Vec::with_capacity(entries.len());
    let mut captures = Vec::with_capacity(entries.len());
    for (idx, entry) in entries.into_iter().enumerate() {
      let mut annotation = entry.annotation;
      annotation.number = pin_number(idx);
      pins.push(annotation);
      captures.push(entry.capture);
    }

    let artifact_dir = options.artifact_dir.clone();
    let (dir_id, image_base) = (batch_id.clone(), base.clone());
    let (pins, images) = tokio::task::spawn_blocking(move || {
      let mut pins = pins;
      let images = write_batch_images(artifact_dir.as_deref(), &dir_id, &image_base, &captures, &mut pins);
      if let (Some(png), Some((dir, uri_base))) = (proposed, images.dir.as_ref()) {
        let saved = save_image(dir, uri_base, "proposed.png", &png);
        for (pin, _) in pins.iter_mut().zip(&edited).filter(|(_, edited)| **edited) {
          pin.proposed_image_uri = saved.as_ref().map(|image| image.uri.clone());
        }
      }
      for (pin, (taken, edit)) in pins.iter_mut().zip(&flows) {
        if let (Some(taken), Some(flow)) = (taken, pin.flow.as_mut()) {
          save_start_state(&flow.id);
          if let Some((dir, uri_base)) = images.dir.as_ref() {
            save_step_pictures(dir, uri_base, pin.number, taken, edit, flow);
          }
        }
      }
      (pins, images)
    })
    .await
    .map_err(|err| FerriError::backend(format!("rendering annotation screenshots failed: {err}")))?;

    let batch = AnnotationBatch {
      id: batch_id,
      state: AnnotationBatchState::Pending,
      url: base.url.clone(),
      title,
      viewport_width: base.metrics.size.0,
      viewport_height: base.metrics.size.1,
      device_pixel_ratio: base.metrics.dpr,
      prompt: store.active_collect().1.or_else(|| options.prompt.clone()),
      pins,
      before_clean_path: images.clean.as_ref().map(|image| image.path.clone()),
      annotated_image_path: images.annotated.as_ref().map(|image| image.path.clone()),
      before_clean_uri: images.clean.map(|image| image.uri),
      annotated_image_uri: images.annotated.map(|image| image.uri),
      tampered,
      created_at_ms: started_at_ms.unwrap_or_else(now_ms),
      console_error_baseline,
      page_error_baseline,
      last_verification: None,
    };

    store.push_batch(batch.clone());
    if let Some(notify) = on_batch {
      notify(&Feedback::Batch(Box::new(batch.clone())));
    }
    let _ = self.event_tx.send(AnnotationHubEvent::BatchFinalized {
      batch_id: batch.id.clone(),
      pin_count: batch.pins.len(),
      pin_ids: batch.pins.iter().map(|pin| pin.id.clone()).collect(),
      url: batch.url.clone(),
    });

    Ok(batch)
  }
}

struct SavedImage {
  path: PathBuf,
  uri: String,
}

#[derive(Default)]
struct BatchImages {
  dir: Option<(PathBuf, String)>,
  clean: Option<SavedImage>,
  annotated: Option<SavedImage>,
}

/// Render and save the batch's screenshots.
///
/// A rect only fits the screenshot taken in the same document at the same scroll
/// position. Pins that do not fit `base` get their own pair of images.
fn write_batch_images(
  artifact_dir: Option<&Path>,
  batch_id: &str,
  base: &Capture,
  captures: &[Capture],
  pins: &mut [Annotation],
) -> BatchImages {
  let Some(root) = artifact_dir else {
    return BatchImages::default();
  };
  let (dir, uri_base) = match create_batch_dir(root, batch_id) {
    Ok(created) => created,
    Err(err) => {
      tracing::warn!(%err, root = %root.display(), "cannot create annotation artifact directory");
      return BatchImages::default();
    },
  };

  let mut images = BatchImages {
    dir: Some((dir.clone(), uri_base.clone())),
    ..BatchImages::default()
  };
  let mut done = vec![false; pins.len()];
  while let Some(first) = done.iter().position(|done| !done) {
    let Some(reference) = captures.get(first) else { break };
    let group: Vec<usize> = captures
      .iter()
      .enumerate()
      .filter(|(_, capture)| capture.shows(reference))
      .map(|(idx, _)| idx)
      .collect();
    for &idx in &group {
      if let Some(done) = done.get_mut(idx) {
        *done = true;
      }
    }
    // The newest screenshot shows menus the person opened for the last pin.
    let Some((png, metrics)) = group
      .iter()
      .rev()
      .filter_map(|&idx| captures.get(idx))
      .find_map(|capture| Some((capture.png.clone()?, capture.metrics)))
    else {
      continue;
    };
    let shown: Vec<Annotation> = group.iter().filter_map(|&idx| pins.get(idx).cloned()).collect();
    let is_base = reference.shows(base);
    let suffix = if is_base {
      String::new()
    } else {
      format!("-{}", first + 1)
    };

    let clean = save_image(&dir, &uri_base, &format!("before-clean{suffix}.png"), &png);
    let annotated = match composite::composite_annotated_png(&png, metrics.size, &shown) {
      Ok(bytes) => save_image(&dir, &uri_base, &format!("annotated{suffix}.png"), &bytes),
      Err(err) => {
        tracing::warn!(%err, %batch_id, "cannot draw annotation pins");
        None
      },
    };
    if is_base {
      images.clean = clean;
      images.annotated = annotated;
    } else {
      for idx in group {
        if let Some(pin) = pins.get_mut(idx) {
          pin.drop_crop_artifact = annotated.as_ref().map(|image| image.uri.clone());
          pin.before_clean_path = clean.as_ref().map(|image| image.path.clone());
        }
      }
    }
  }
  images
}

/// Create a directory of its own for a batch. Every session numbers its batches from
/// one, and sessions and restarts share an artifact root.
fn create_batch_dir(root: &Path, batch_id: &str) -> std::io::Result<(PathBuf, String)> {
  let parent = root.join("annotations");
  std::fs::create_dir_all(&parent)?;
  let mut name = batch_id.to_owned();
  let mut attempt = 1_u32;
  loop {
    let dir = parent.join(&name);
    match std::fs::create_dir(&dir) {
      Ok(()) => return Ok((dir, format!("artifact://annotations/{name}"))),
      Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 10_000 => {
        attempt += 1;
        name = format!("{batch_id}-{attempt}");
      },
      Err(err) => return Err(err),
    }
  }
}

/// Write the pictures of the steps a flow kept, and name them on its steps.
fn save_step_pictures(dir: &Path, uri_base: &str, pin: u32, taken: &TakenFlow, edit: &FlowEdit, flow: &mut Flow) {
  for (recorded, png) in &taken.pictures {
    let left_out = |number: u32| edit.left_out.contains(&number);
    let kept = (!left_out(*recorded)).then(|| (1..*recorded).filter(|&number| !left_out(number)).count());
    if let Some(step) = kept.and_then(|index| flow.steps.get_mut(index)) {
      let name = format!("flow-{pin}-step-{}.png", step.number);
      step.image_uri = save_image(dir, uri_base, &name, png).map(|image| image.uri);
    }
  }
}

fn save_image(dir: &Path, uri_base: &str, name: &str, bytes: &[u8]) -> Option<SavedImage> {
  let path = dir.join(name);
  match std::fs::write(&path, bytes) {
    Ok(()) => Some(SavedImage {
      path,
      uri: format!("{uri_base}/{name}"),
    }),
    Err(err) => {
      tracing::warn!(%err, path = %path.display(), "cannot save annotation screenshot");
      None
    },
  }
}

/// Split off pins without a note, unless that would leave nothing to submit.
fn split_untouched_drafts(
  entries: Vec<StagedPinEntry>,
  keep_drafts: bool,
) -> (Vec<StagedPinEntry>, Vec<StagedPinEntry>) {
  if !keep_drafts || entries.iter().all(StagedPinEntry::is_untouched_draft) {
    return (entries, Vec::new());
  }
  entries.into_iter().partition(|entry| !entry.is_untouched_draft())
}

/// Refuse a drawing that is too large or has points that are not numbers.
fn checked_strokes(strokes: Vec<Vec<(f64, f64)>>) -> Result<Vec<Vec<(f64, f64)>>> {
  let points_ok = |stroke: &Vec<(f64, f64)>| {
    stroke.len() <= MAX_STROKE_POINTS && stroke.iter().all(|(x, y)| x.is_finite() && y.is_finite())
  };
  if strokes.len() > MAX_STROKES || !strokes.iter().all(points_ok) {
    return Err(FerriError::invalid_argument(
      "strokes",
      format!("a drawing takes at most {MAX_STROKES} strokes of {MAX_STROKE_POINTS} points"),
    ));
  }
  Ok(strokes)
}

fn sent_batch_view(batch: &AnnotationBatch) -> SentBatchView {
  SentBatchView {
    id: batch.id.clone(),
    state: batch.state,
    url: batch.url.clone(),
    created_at_ms: batch.created_at_ms,
    pins: batch
      .pins
      .iter()
      .map(|pin| sent_pin_view(pin, batch.last_verification.as_ref()))
      .collect(),
  }
}

fn without_fragment(url: &str) -> &str {
  url.split_once('#').map_or(url, |(page, _)| page)
}

/// What a surface shows of a pin that is a flow.
fn flow_view(pin: &Annotation) -> Option<FlowView> {
  let flow = pin.flow.as_ref().filter(|_| pin.kind == AnnotationKind::Flow)?;
  Some(flow.view())
}

/// A sent pin as surfaces should show it.
#[must_use]
pub fn sent_pin_view(pin: &Annotation, verification: Option<&VerifyReport>) -> SentPinView {
  let verified = verification.and_then(|report| report.pins.iter().find(|result| result.pin_id == pin.id));
  SentPinView {
    pin_id: pin.id.clone(),
    number: pin.number,
    kind: pin.kind,
    intent: pin.intent,
    note: pin.note.clone(),
    flow: flow_view(pin),
    tag: pin.target.tag.clone(),
    rect: pin.target.rect,
    visible: true,
    exact_selector: pin.target.exact_selector.clone(),
    frame_path: pin.target.frame_path.clone(),
    preview_label: build_preview_label(pin),
    author: pin.author.clone(),
    page_url: pin.page_url.clone(),
    status: pin.status,
    verified: verified.map(|result| result.status),
    verified_detail: verified
      .map(format_pin_delta_summary)
      .filter(|detail| !detail.is_empty()),
    thread: pin.thread.clone(),
  }
}

impl Drop for AnnotationHub {
  fn drop(&mut self) {
    self.store().orphan_drafts(self.id);
  }
}

/// Replace the changes tried on `element` and report what each did to its computed value.
async fn apply_edits(
  world: &PrivateWorld,
  node: &PrivateNode,
  tried: &[TriedEdit],
  edits: &[EditRequest],
) -> Result<Vec<TriedEdit>> {
  const APPLY_JS: &str = r"function(undo, edits) {
    const textNode = () => {
      const own = [...this.childNodes].filter(n => n.nodeType === 3 && n.nodeValue.trim());
      return own.length === 1 ? own[0] : null;
    };
    const read = name => name === 'text'
      ? (textNode()?.nodeValue ?? '').trim()
      : getComputedStyle(this).getPropertyValue(name).trim();
    // Check everything first, so that a bad change leaves the element as it is.
    for (const { property, value } of edits) {
      if (property.startsWith('transition')) throw new Error(`${property} cannot be tried on the page`);
      if (property === 'text' ? !textNode() : !CSS.supports(property, value)) {
        throw new Error(property === 'text'
          ? 'this element has no text of its own to change'
          : `not a value for ${property}: ${value}`);
      }
    }
    const put = (property, value, priority) => value
      ? this.style.setProperty(property, value, priority)
      : this.style.removeProperty(property);
    for (const { property, inline, priority } of undo) {
      if (property === 'text') { const node = textNode(); if (node) node.nodeValue = inline; }
      else put(property, inline, priority);
    }
    // With a transition running, the old value would read back as the new one.
    const moves = [this.style.getPropertyValue('transition'), this.style.getPropertyPriority('transition')];
    this.style.setProperty('transition', 'none', 'important');
    const applied = edits.map(({ property, value }) => {
      const before = read(property);
      let inline = '', priority = '';
      if (property === 'text') {
        const node = textNode();
        inline = node.nodeValue;
        node.nodeValue = value;
      } else {
        inline = this.style.getPropertyValue(property);
        priority = this.style.getPropertyPriority(property);
        this.style.setProperty(property, value, 'important');
      }
      return { property, inline, priority, before, after: read(property) };
    });
    getComputedStyle(this).transitionProperty;
    put('transition', ...moves);
    return applied;
  }";
  let undo: Vec<serde_json::Value> = tried
    .iter()
    .map(|edit| serde_json::json!({ "property": edit.property, "inline": edit.inline, "priority": edit.priority }))
    .collect();
  let gone = || FerriError::invalid_argument("pin_id", "the pinned element is gone");
  let applied = world
    .call(node, APPLY_JS, &[undo.into(), serde_json::to_value(edits)?])
    .await
    .map_err(|error| FerriError::invalid_argument("edits", error.to_string()))?;
  Ok(serde_json::from_value(applied.ok_or_else(gone)?)?)
}

fn merge_missing_target_fields(target: &mut PinTarget, harvested: PinTarget) {
  if target.tag.is_empty() {
    target.tag = harvested.tag;
  }
  if target.id.is_none() {
    target.id = harvested.id;
  }
  if target.test_id.is_none() {
    target.test_id = harvested.test_id;
  }
  if target.exact_selector.is_none() {
    target.exact_selector = harvested.exact_selector;
  }
  if target.role.is_none() {
    target.role = harvested.role;
  }
  if target.accessible_name.is_none() {
    target.accessible_name = harvested.accessible_name;
  }
  if target.inner_text.is_none() {
    target.inner_text = harvested.inner_text;
  }
  if target.outer_html.is_none() {
    target.outer_html = harvested.outer_html;
  }
  if !target.rect.is_non_empty() && harvested.rect.is_non_empty() {
    target.rect = harvested.rect;
  }
  if !target.is_fixed && harvested.is_fixed {
    target.is_fixed = true;
  }
  if target.frame_path.is_empty() && !harvested.frame_path.is_empty() {
    target.frame_path = harvested.frame_path;
  }
}

fn apply_resolved_provenance(annotation: &mut Annotation, prov: ResolvedElementProvenance) {
  annotation.source = prov.source;
  annotation.css = prov.css;
  let target = &mut annotation.target;
  if prov.ax.role.is_some() {
    target.role = prov.ax.role;
  }
  if prov.ax.accessible_name.is_some() {
    target.accessible_name = prov.ax.accessible_name;
  }
  if !prov.ax.states.is_empty() {
    target.states = prov.ax.states;
  }
}

fn apply_pin_patch(ann: &mut Annotation, patch: &PinPatch) {
  if let Some(intent) = patch.intent {
    ann.intent = intent;
  }
  if let Some(ref note) = patch.note {
    ann.note.clone_from(note);
  }
  if let Some(rect) = patch.rect
    && rect.is_non_empty()
  {
    ann.target.rect = rect;
  }
  if patch.selected_text.is_some() {
    ann.target.selected_text.clone_from(&patch.selected_text);
  }
  if let Some(ref tag) = patch.tag {
    ann.target.tag.clone_from(tag);
  }
  if patch.id.is_some() {
    ann.target.id.clone_from(&patch.id);
  }
  if patch.test_id.is_some() {
    ann.target.test_id.clone_from(&patch.test_id);
  }
  if patch.inner_text.is_some() {
    ann.target.inner_text.clone_from(&patch.inner_text);
  }
  if patch.outer_html.is_some() {
    ann.target.outer_html.clone_from(&patch.outer_html);
  }
  if let Some(is_fixed) = patch.is_fixed {
    ann.target.is_fixed = is_fixed;
  }
  if patch.exact_selector.is_some() {
    ann.target.exact_selector.clone_from(&patch.exact_selector);
  }
  if patch.author.is_some() {
    ann.author.clone_from(&patch.author);
  }
}

fn format_verify_summary(report: &VerifyReport) -> String {
  if report.passed {
    return format!("Verified {} pin(s) with zero regressions", report.pins.len());
  }
  if !report.guardrails.issues.is_empty() {
    return report.guardrails.issues.join("; ");
  }
  let counts = verify_status_counts(report);
  format!("Verification failed ({})", counts.join(", "))
}

/// Pins that did not pass, by reason: `["2 regressed", "1 unchanged"]`.
pub(crate) fn verify_status_counts(report: &VerifyReport) -> Vec<String> {
  [
    (PinVerifyStatus::Regressed, "regressed"),
    (PinVerifyStatus::Incomplete, "incomplete"),
    (PinVerifyStatus::Unchanged, "unchanged"),
    (PinVerifyStatus::Removed, "removed"),
    (PinVerifyStatus::Ambiguous, "ambiguous"),
    (PinVerifyStatus::OtherPage, "on another page"),
  ]
  .into_iter()
  .filter_map(|(status, label)| {
    let count = report.pins.iter().filter(|pin| pin.status == status).count();
    (count > 0).then(|| format!("{count} {label}"))
  })
  .collect()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::types::{AnnotationAuthor, AnnotationIntent, GuardrailReport, ViewportRect};

  fn capture_at(url: &str, scroll_y: f64) -> Capture {
    Capture {
      png: None,
      file: None,
      metrics: ViewportMetrics {
        scroll: (0.0, scroll_y),
        ..ViewportMetrics::default()
      },
      url: url.to_owned(),
    }
  }

  fn blank_png() -> Arc<[u8]> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1280, 720, image::Rgba([255, 255, 255, 255]))
      .write_to(&mut bytes, image::ImageFormat::Png)
      .unwrap();
    Arc::from(bytes.into_inner())
  }

  #[test]
  fn pins_from_another_scroll_position_or_page_get_their_own_screenshot() {
    let dir = tempfile::tempdir().unwrap();
    let captures: Vec<Capture> = [
      ("https://a.test/", 0.0),
      ("https://a.test/", 900.0),
      ("https://b.test/", 0.0),
    ]
    .into_iter()
    .map(|(url, scroll)| Capture {
      png: Some(blank_png()),
      ..capture_at(url, scroll)
    })
    .collect();
    let mut pins: Vec<Annotation> = (1..=3)
      .map(|n| sample_entry(&format!("pin_{n}"), n, "note").annotation)
      .collect();

    let images = write_batch_images(Some(dir.path()), "ann_01", &captures[2], &captures, &mut pins);

    assert_eq!(
      images.annotated.map(|image| image.uri).as_deref(),
      Some("artifact://annotations/ann_01/annotated.png")
    );
    assert_eq!(
      pins[0].drop_crop_artifact.as_deref(),
      Some("artifact://annotations/ann_01/annotated-1.png")
    );
    assert_eq!(
      pins[1].drop_crop_artifact.as_deref(),
      Some("artifact://annotations/ann_01/annotated-2.png")
    );
    assert_eq!(pins[2].drop_crop_artifact, None);
    assert!(pins[0].before_clean_path.as_ref().is_some_and(|path| path.is_file()));
  }

  #[test]
  fn batches_of_two_sessions_do_not_overwrite_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let (first, _) = create_batch_dir(dir.path(), "ann_01").unwrap();
    let (second, uri) = create_batch_dir(dir.path(), "ann_01").unwrap();
    assert_ne!(first, second);
    assert_eq!(uri, "artifact://annotations/ann_01-2");
  }

  #[tokio::test]
  async fn staging_is_bounded() {
    let hub = AnnotationHub::new(Arc::new(AnnotationStore::new()));
    {
      let mut session = hub.staged.lock().await;
      for n in 1..=MAX_STAGED_PINS {
        session.upsert(sample_entry(&format!("pin_{n}"), 0, "note"));
      }
    }
    assert!(hub.ensure_room(Some("pin_new")).await.is_err());
    assert!(hub.ensure_room(Some("pin_1")).await.is_ok());
  }

  fn sample_entry(id: &str, number: u32, note: &str) -> StagedPinEntry {
    StagedPinEntry {
      annotation: Annotation {
        id: id.to_owned(),
        number,
        kind: AnnotationKind::Element,
        intent: AnnotationIntent::Fix,
        note: note.to_owned(),
        trusted_human_input: true,
        author: Some(AnnotationAuthor {
          id: "u_1".to_owned(),
          name: "Alice".to_owned(),
          color: Some("#2563eb".to_owned()),
        }),
        target: PinTarget {
          tag: "button".to_owned(),
          exact_selector: Some("#save".to_owned()),
          rect: ViewportRect {
            x: 10.0,
            y: 20.0,
            width: 80.0,
            height: 32.0,
          },
          ..PinTarget::default()
        },
        source: None,
        css: None,
        causal: None,
        flow: None,
        page_url: Some("https://example.com/".to_owned()),
        drop_crop_artifact: None,
        before_clean_path: None,
        baseline: None,
        related: Vec::new(),
        edits: Vec::new(),
        proposed_image_uri: None,
        strokes: Vec::new(),
        status: PinStatus::default(),
        thread: Vec::new(),
        created_at_ms: 1_700_000_000_000,
      },
      capture: capture_at("https://example.com/", 0.0),
      node: None,
      live_rect: ViewportRect::default(),
      visible: true,
      related: Vec::new(),
      tried: Vec::new(),
      taken: None,
      edit: FlowEdit::default(),
      preview_label: Some("#save".to_owned()),
    }
  }

  #[test]
  fn external_surface_guard_tracks_attach_and_drop_raii() {
    let hub = AnnotationHub::new(Arc::new(AnnotationStore::new()));
    assert!(!hub.has_external_surface());
    assert_eq!(hub.external_surface_count(), 0);

    let (guard1, snap1, _rx1) = hub.attach_surface();
    assert!(hub.has_external_surface());
    assert_eq!(hub.external_surface_count(), 1);
    assert_eq!(
      snap1,
      AnnotationHubEvent::Snapshot {
        active_prompt: None,
        collecting: false,
        staged: Vec::new(),
        pending_batches: 0,
        sent: Vec::new(),
        frozen: false,
        recording: None,
      }
    );

    {
      let (_guard2, _snap2, _rx2) = hub.attach_surface();
      assert_eq!(hub.external_surface_count(), 2);
    }
    assert_eq!(hub.external_surface_count(), 1);
    assert!(hub.has_external_surface());

    drop(guard1);
    assert_eq!(hub.external_surface_count(), 0);
    assert!(!hub.has_external_surface());
  }

  #[test]
  fn hub_broadcasts_collect_lifecycle_verified_and_toast_events() {
    let store = Arc::new(AnnotationStore::new());
    let hub = Arc::new(AnnotationHub::new(store));
    let (_guard, snap_initial, mut rx) = hub.attach_surface();
    assert!(matches!(
      snap_initial,
      AnnotationHubEvent::Snapshot {
        active_prompt: None,
        ..
      }
    ));

    {
      let _collect_guard = hub.begin_remote_collect(Some("Check header spacing".to_owned()), 60_000);
      assert_eq!(
        rx.try_recv().ok(),
        Some(AnnotationHubEvent::CollectRequested {
          prompt: Some("Check header spacing".to_owned()),
          timeout_ms: 60_000,
        })
      );

      // A late-joining surface receives the active prompt in its initial Snapshot.
      let (_g2, snap_mid, _rx2) = hub.attach_surface();
      assert_eq!(
        snap_mid,
        AnnotationHubEvent::Snapshot {
          active_prompt: Some("Check header spacing".to_owned()),
          collecting: true,
          staged: Vec::new(),
          pending_batches: 0,
          sent: Vec::new(),
          frozen: false,
          recording: None,
        }
      );
    }
    // Dropping RemoteCollectGuard emits CollectEnded and clears active_prompt.
    assert_eq!(rx.try_recv().ok(), Some(AnnotationHubEvent::CollectEnded));

    let report = VerifyReport {
      batch_id: "ann_01".to_owned(),
      passed: true,
      verified_at_ms: 1_700_000_001_000,
      pins: Vec::new(),
      guardrails: GuardrailReport::default(),
      before_after_path: None,
      before_after_uri: None,
      graduated: None,
    };
    hub.notify_batch_verified(&report);
    assert_eq!(
      rx.try_recv().ok(),
      Some(AnnotationHubEvent::BatchVerified {
        batch_id: "ann_01".to_owned(),
        passed: true,
        summary: "Verified 0 pin(s) with zero regressions".to_owned(),
      })
    );

    hub.notify_toast("Saved batch");
    assert_eq!(
      rx.try_recv().ok(),
      Some(AnnotationHubEvent::Toast {
        message: "Saved batch".to_owned(),
      })
    );
  }

  #[tokio::test]
  async fn hub_update_delete_and_clear_staged_sync_events_and_snapshot() {
    let hub = AnnotationHub::new(Arc::new(AnnotationStore::new()));
    {
      let mut session = hub.staged.lock().await;
      session.pins.push(sample_entry("pin_1", 1, "Initial note"));
      session.pins.push(sample_entry("pin_2", 2, ""));
      hub.sync_views(&session);
    }

    let (_guard, snapshot, mut rx) = hub.attach_surface();
    match snapshot {
      AnnotationHubEvent::Snapshot { staged, .. } => {
        assert_eq!(staged.len(), 2);
        assert_eq!(staged[0].pin_id, "pin_1");
        assert_eq!(staged[0].note, "Initial note");
      },
      other => {
        assert!(matches!(other, AnnotationHubEvent::Snapshot { .. }));
      },
    }

    let updated = hub
      .update_pin(
        "pin_1",
        PinPatch {
          intent: Some(AnnotationIntent::Layout),
          note: Some("Align button baseline".to_owned()),
          ..PinPatch::default()
        },
      )
      .await;
    assert!(updated.is_ok());
    if let Ok(view) = updated {
      assert_eq!(view.intent, AnnotationIntent::Layout);
      assert_eq!(view.note, "Align button baseline");
      assert_eq!(rx.try_recv().ok(), Some(AnnotationHubEvent::PinUpdated { pin: view }));
    }

    assert!(hub.update_pin("missing_pin", PinPatch::default()).await.is_err());

    assert!(hub.delete_pin("pin_1").await);
    assert!(!hub.delete_pin("pin_1").await);
    assert_eq!(hub.staged_count().load(Ordering::Relaxed), 1);
    assert_eq!(
      rx.try_recv().ok(),
      Some(AnnotationHubEvent::PinDeleted {
        pin_id: "pin_1".to_owned(),
      })
    );

    hub.clear_staged().await;
    assert_eq!(hub.staged_count().load(Ordering::Relaxed), 0);
  }

  #[test]
  fn untouched_drafts_stay_behind_only_when_another_pin_has_a_note() {
    let mixed = vec![sample_entry("pin_1", 1, "Fix padding"), sample_entry("pin_2", 2, "   ")];
    let (submitted, drafts) = split_untouched_drafts(mixed.clone(), true);
    assert_eq!(submitted[0].annotation.id, "pin_1");
    assert_eq!(drafts[0].annotation.id, "pin_2");

    let (submitted, drafts) = split_untouched_drafts(mixed, false);
    assert_eq!((submitted.len(), drafts.len()), (2, 0));

    let all_empty = vec![sample_entry("pin_1", 1, ""), sample_entry("pin_2", 2, "  ")];
    let (submitted, drafts) = split_untouched_drafts(all_empty, true);
    assert_eq!((submitted.len(), drafts.len()), (2, 0));
  }

  #[test]
  fn pin_input_patch_author_and_hub_event_serde_roundtrip() -> serde_json::Result<()> {
    let author = AnnotationAuthor {
      id: "usr_42".to_owned(),
      name: "Bob".to_owned(),
      color: Some("#10b981".to_owned()),
    };
    let input = PinInput {
      pin_id: Some("pin_custom".to_owned()),
      kind: AnnotationKind::Element,
      intent: AnnotationIntent::Bug,
      note: "Submit button clips on narrow screens".to_owned(),
      client_x: Some(240.0),
      client_y: Some(180.0),
      author: Some(author.clone()),
      ..PinInput::default()
    };
    let input_json = serde_json::to_string(&input)?;
    let input_rt: PinInput = serde_json::from_str(&input_json)?;
    assert_eq!(input_rt, input);
    assert!(input_rt.trusted_human_input);

    let patch = PinPatch {
      intent: Some(AnnotationIntent::Copy),
      note: Some("Fix typo".to_owned()),
      author: Some(author),
      ..PinPatch::default()
    };
    let patch_json = serde_json::to_string(&patch)?;
    let patch_rt: PinPatch = serde_json::from_str(&patch_json)?;
    assert_eq!(patch_rt, patch);

    // Backward compatibility: Annotation JSON without `author` deserializes cleanly.
    let legacy_ann_json = r#"{
      "id": "pin_1",
      "number": 1,
      "kind": "element",
      "intent": "fix",
      "note": "Legacy pin",
      "trustedHumanInput": true,
      "target": {
        "tag": "button",
        "rect": { "x": 0.0, "y": 0.0, "width": 40.0, "height": 20.0 }
      },
      "createdAtMs": 1700000000000
    }"#;
    let legacy_ann: Annotation = serde_json::from_str(legacy_ann_json)?;
    assert!(legacy_ann.author.is_none());

    let ev = AnnotationHubEvent::CollectRequested {
      prompt: Some("Review checkout".to_owned()),
      timeout_ms: 120_000,
    };
    let ev_val = serde_json::to_value(&ev)?;
    assert_eq!(
      ev_val.get("type").and_then(serde_json::Value::as_str),
      Some("collect_requested")
    );
    let ev_rt: AnnotationHubEvent = serde_json::from_value(ev_val)?;
    assert_eq!(ev_rt, ev);

    Ok(())
  }
}
