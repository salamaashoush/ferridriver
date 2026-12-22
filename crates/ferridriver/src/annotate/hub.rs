//! Surface-agnostic annotation hub (`AnnotationHub`) and OOPIF-aware
//! provenance resolver pool (`ResolverPool`).
//!
//! Decouples the annotation lifecycle from any specific UI surface so that:
//! - the local isolated-world HUD (Mode B),
//! - remote canvas / `WebRTC` / Wayland viewers, and
//! - direct Rust / MCP / SDK callers
//!
//! all share the exact same staged pin state, pure-CDP hit-testing, 3-tier
//! provenance resolution, Rust PNG compositor, batch store, and live event fanout.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use rustc_hash::FxHashMap;
use tokio::sync::{Mutex as AsyncMutex, broadcast};

use crate::backend::AnyPage;
use crate::cdp_session::CdpSession;
use crate::error::{FerriError, Result};
use crate::page::Page;

use super::bridge::{AnnotateHudHandle, RawBatchSubmit, RawPinEvent, RawPinUpdate};
use super::location::{
  ResolvedPinNode, harvest_pin_target_with_classes, harvest_region_children, offset_rect, resolve_via_location,
};
use super::resolver::{ProvenanceResolver, ResolvedElementProvenance, collect_causal_context};
use super::store::AnnotationStore;
use super::types::{
  AnnotateOptions, Annotation, AnnotationBatch, AnnotationBatchState, AnnotationHubEvent, AnnotationKind,
  CssProvenance, PinInput, PinPatch, PinTarget, PinVerifyStatus, StagedPinView, VerifyReport,
};
use super::{
  BatchNotifyFn, build_preview_label, capture_error_baselines, composite, now_ms, query_viewport_metrics,
  raw_pin_to_target, require_cdp_page, synthesize_interactive_locator,
};

/// Broadcast channel capacity for finalized [`AnnotationBatch`] notifications.
pub(crate) const BATCH_BROADCAST_CAPACITY: usize = 16;

/// Broadcast channel capacity for live [`AnnotationHubEvent`] surface fanout.
pub(crate) const EVENT_BROADCAST_CAPACITY: usize = 64;

/// Pool of [`ProvenanceResolver`] instances keyed by CDP renderer session ID,
/// supporting both the main page and out-of-process iframe (`OOPIF`) targets.
pub(crate) struct ResolverPool {
  resolvers: FxHashMap<Option<String>, ProvenanceResolver>,
  workspace_root: Option<PathBuf>,
}

impl ResolverPool {
  #[must_use]
  pub(crate) fn new(workspace_root: Option<PathBuf>) -> Self {
    Self {
      resolvers: FxHashMap::default(),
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
    main_page: &Page,
    node: &ResolvedPinNode,
    resolve_sources: bool,
  ) -> Option<ResolvedElementProvenance> {
    let main_sid = match main_page.inner() {
      AnyPage::Cdp(cdp) => cdp.primary_session_id().map(str::to_owned),
      _ => None,
    };
    let target_sid = node.page.primary_session_id().map(str::to_owned);

    if !self.resolvers.contains_key(&target_sid) {
      if target_sid == main_sid {
        if let Ok(res) = ProvenanceResolver::for_page(main_page, self.workspace_root.clone()).await {
          self.resolvers.insert(target_sid.clone(), res);
        }
      } else {
        // Lazily attach a dedicated CDP session directly to the OOPIF renderer target.
        let (transport, cdp_target_id) = node.page.session_parts();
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

    Some(resolver.resolve_element(node.backend_node_id, resolve_sources).await)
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

/// RAII guard representing an active remote collect prompt on an [`AnnotationHub`].
///
/// Emits [`AnnotationHubEvent::CollectEnded`] and clears `active_prompt` automatically
/// when dropped unless [`Self::disarm`] was called.
pub struct RemoteCollectGuard {
  hub: Option<Arc<AnnotationHub>>,
}

impl std::fmt::Debug for RemoteCollectGuard {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RemoteCollectGuard")
      .field("armed", &self.hub.is_some())
      .finish()
  }
}

impl RemoteCollectGuard {
  /// Wrap an [`AnnotationHub`] so dropping this guard calls [`AnnotationHub::notify_collect_ended`].
  #[must_use]
  pub fn new(hub: Arc<AnnotationHub>) -> Self {
    Self { hub: Some(hub) }
  }

  /// Disarm this guard so dropping it will not emit [`AnnotationHubEvent::CollectEnded`].
  pub fn disarm(&mut self) {
    self.hub = None;
  }
}

impl Drop for RemoteCollectGuard {
  fn drop(&mut self) {
    if let Some(hub) = self.hub.take() {
      hub.notify_collect_ended();
    }
  }
}

/// Capture-on-drop state for a single staged pin.
#[derive(Clone)]
struct StagedPinEntry {
  annotation: Annotation,
  clean_png: Option<Vec<u8>>,
  viewport: (f64, f64),
  dpr: f64,
  preview_label: Option<String>,
}

impl StagedPinEntry {
  fn to_view(&self) -> StagedPinView {
    StagedPinView {
      pin_id: self.annotation.id.clone(),
      number: self.annotation.number,
      kind: self.annotation.kind,
      intent: self.annotation.intent,
      note: self.annotation.note.clone(),
      rect: self.annotation.target.rect,
      tag: self.annotation.target.tag.clone(),
      exact_selector: self.annotation.target.exact_selector.clone(),
      preview_label: self.preview_label.clone(),
      author: self.annotation.author.clone(),
      created_at_ms: self.annotation.created_at_ms,
    }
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
    if let Some(id) = requested
      && !id.trim().is_empty()
    {
      return id.trim().to_owned();
    }
    loop {
      self.next_pin_seq = self.next_pin_seq.saturating_add(1);
      let candidate = format!("pin_{}", self.next_pin_seq);
      if !self.pins.iter().any(|p| p.annotation.id == candidate) {
        return candidate;
      }
    }
  }

  fn renumber(&mut self) {
    for (idx, entry) in self.pins.iter_mut().enumerate() {
      entry.annotation.number = u32::try_from(idx + 1).unwrap_or(u32::MAX);
    }
  }

  fn views(&self) -> Vec<StagedPinView> {
    self.pins.iter().map(StagedPinEntry::to_view).collect()
  }
}

/// Surface-agnostic annotation coordinator owned by each [`Page`].
///
/// Manages staged pins, capture-on-drop screenshots, pure-CDP target harvesting,
/// `OOPIF`-aware 3-tier provenance resolution, batch finalization, store persistence,
/// and live broadcast fanout to local and remote annotation surfaces.
pub struct AnnotationHub {
  store: RwLock<Arc<AnnotationStore>>,
  staged: AsyncMutex<StagedSession>,
  staged_views: RwLock<Vec<StagedPinView>>,
  resolvers: AsyncMutex<ResolverPool>,
  staged_count: Arc<AtomicUsize>,
  batch_tx: broadcast::Sender<AnnotationBatch>,
  event_tx: broadcast::Sender<AnnotationHubEvent>,
  active_prompt: RwLock<Option<String>>,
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
    let (batch_tx, _) = broadcast::channel(BATCH_BROADCAST_CAPACITY);
    let (event_tx, _) = broadcast::channel(EVENT_BROADCAST_CAPACITY);
    Self {
      store: RwLock::new(store),
      staged: AsyncMutex::new(StagedSession::default()),
      staged_views: RwLock::new(Vec::new()),
      resolvers: AsyncMutex::new(ResolverPool::new(None)),
      staged_count: Arc::new(AtomicUsize::new(0)),
      batch_tx,
      event_tx,
      active_prompt: RwLock::new(None),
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
    let mut guard = self.store.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = store;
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
    let active_prompt = self
      .active_prompt
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone();
    let staged = self
      .staged_views
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone();
    let pending_batches = self.store().pending_count();
    let snapshot = AnnotationHubEvent::Snapshot {
      active_prompt,
      staged,
      pending_batches,
    };
    (guard, snapshot, rx)
  }

  /// Subscribe to finalized [`AnnotationBatch`]es and the shared staged pin counter.
  #[must_use]
  pub fn subscribe_batches(&self) -> (broadcast::Receiver<AnnotationBatch>, Arc<AtomicUsize>) {
    (self.batch_tx.subscribe(), Arc::clone(&self.staged_count))
  }

  /// Notify all attached surfaces that an agent has requested user annotations.
  pub fn notify_collect_requested(&self, prompt: Option<String>, timeout_ms: u64) {
    {
      let mut guard = self
        .active_prompt
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      guard.clone_from(&prompt);
    }
    let _ = self
      .event_tx
      .send(AnnotationHubEvent::CollectRequested { prompt, timeout_ms });
  }

  /// Notify all attached surfaces that an active collect request has ended.
  pub fn notify_collect_ended(&self) {
    {
      let mut guard = self
        .active_prompt
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      *guard = None;
    }
    let _ = self.event_tx.send(AnnotationHubEvent::CollectEnded);
  }

  /// Broadcast [`AnnotationHubEvent::CollectRequested`] and return an RAII
  /// [`RemoteCollectGuard`] that emits [`AnnotationHubEvent::CollectEnded`] on drop.
  #[must_use]
  pub fn begin_remote_collect(self: &Arc<Self>, prompt: Option<String>, timeout_ms: u64) -> RemoteCollectGuard {
    self.notify_collect_requested(prompt, timeout_ms);
    RemoteCollectGuard::new(Arc::clone(self))
  }

  /// Broadcast a Mode C [`VerifyReport`] outcome to all attached surfaces.
  pub fn notify_batch_verified(&self, report: &VerifyReport) {
    let summary = format_verify_summary(report);
    let _ = self.event_tx.send(AnnotationHubEvent::BatchVerified {
      batch_id: report.batch_id.clone(),
      passed: report.passed,
      summary,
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
  /// CDP (`resolve_via_location`, `harvest_pin_target`, `OOPIF`-aware `ResolverPool`,
  /// and causal context), updates staged state, and broadcasts [`AnnotationHubEvent::PinStaged`]
  /// along with [`AnnotationHubEvent::PinPreviewReady`] when a preview label resolves.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::Unsupported`] on non-Chromium backends.
  pub async fn stage_pin(&self, page: &Arc<Page>, input: PinInput, options: &AnnotateOptions) -> Result<StagedPinView> {
    let _cdp = require_cdp_page(page)?;
    let requested_id = input.pin_id.clone();

    let mut entry = Box::pin(self.capture_pin_from_input(page, input, options)).await;

    let view = {
      let mut session = self.staged.lock().await;
      let pin_id = session.allocate_pin_id(requested_id.as_deref());
      entry.annotation.id = pin_id;
      session.started_at_ms.get_or_insert(entry.annotation.created_at_ms);

      if let Some(existing) = session.pins.iter_mut().find(|p| p.annotation.id == entry.annotation.id) {
        *existing = entry;
      } else {
        session.pins.push(entry);
      }
      session.renumber();
      self.staged_count.store(session.pins.len(), Ordering::Relaxed);
      self.sync_views(&session);
      session
        .pins
        .iter()
        .find(|p| p.annotation.id == requested_id.as_deref().unwrap_or(""))
        .or_else(|| session.pins.last())
        .map(StagedPinEntry::to_view)
    };

    let Some(view) = view else {
      return Err(FerriError::backend("staged pin disappeared during insertion"));
    };

    let _ = self.event_tx.send(AnnotationHubEvent::PinStaged { pin: view.clone() });
    if let Some(ref label) = view.preview_label {
      let _ = self.event_tx.send(AnnotationHubEvent::PinPreviewReady {
        pin_id: view.pin_id.clone(),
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
    let view = {
      let mut session = self.staged.lock().await;
      let Some(entry) = session.pins.iter_mut().find(|p| p.annotation.id == pin_id) else {
        return Err(FerriError::invalid_argument(
          "pin_id",
          format!("no staged annotation pin with id `{pin_id}`"),
        ));
      };
      apply_pin_patch(&mut entry.annotation, &patch);
      entry.preview_label = build_preview_label(&entry.annotation);
      let updated_view = entry.to_view();
      self.sync_views(&session);
      updated_view
    };

    let _ = self.event_tx.send(AnnotationHubEvent::PinUpdated { pin: view.clone() });
    Ok(view)
  }

  /// Delete a staged pin by `pin_id`, broadcasting [`AnnotationHubEvent::PinDeleted`]
  /// when a pin was removed.
  pub async fn delete_pin(&self, pin_id: &str) -> bool {
    let removed = {
      let mut session = self.staged.lock().await;
      let before = session.pins.len();
      session.pins.retain(|p| p.annotation.id != pin_id);
      if session.pins.len() < before {
        session.renumber();
        if session.pins.is_empty() {
          session.started_at_ms = None;
          session.tampered = false;
        }
        self.staged_count.store(session.pins.len(), Ordering::Relaxed);
        self.sync_views(&session);
        true
      } else {
        false
      }
    };

    if removed {
      let _ = self.event_tx.send(AnnotationHubEvent::PinDeleted {
        pin_id: pin_id.to_owned(),
      });
    }
    removed
  }

  /// Clear all staged pins, reset [`Self::staged_count`] to 0, and ephemerally disable
  /// pooled CDP `Debugger` domains.
  pub async fn clear_staged(&self) {
    {
      let mut session = self.staged.lock().await;
      session.pins.clear();
      session.tampered = false;
      session.started_at_ms = None;
      self.staged_count.store(0, Ordering::Relaxed);
      self.sync_views(&session);
    }
    self.disable_debuggers().await;
  }

  /// Finalize all currently staged pins into an [`AnnotationBatch`].
  ///
  /// - Filters out untouched empty-note draft pins **only** when at least one other pin
  ///   carries a non-empty note (if all staged pins are empty, keeps all of them).
  /// - Snapshots `console_error_baseline` and `page_error_baseline` right at submit time
  ///   so pre-submit page interactions do not cause false Mode C regressions.
  /// - Composites the single-RTT `annotated.png`, writes artifacts when `options.artifact_dir`
  ///   is set, pushes the batch into [`Self::store`], invokes `on_batch`, broadcasts
  ///   [`AnnotationBatch`] and [`AnnotationHubEvent::BatchFinalized`], clears staged state,
  ///   and disables pooled `Debugger` domains.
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
    let (entries, tampered, started_at_ms) = {
      let mut session = self.staged.lock().await;
      if session.pins.is_empty() {
        return Err(FerriError::invalid_argument(
          "staged",
          "no staged annotation pins to submit",
        ));
      }
      let entries = std::mem::take(&mut session.pins);
      let tampered = session.tampered;
      let started_at_ms = session.started_at_ms.take();
      session.tampered = false;
      self.staged_count.store(0, Ordering::Relaxed);
      self.sync_views(&session);
      (entries, tampered, started_at_ms)
    };

    let result = Box::pin(self.finalize_entries(page, entries, tampered, started_at_ms, options, on_batch)).await;
    self.disable_debuggers().await;
    result
  }

  /// Resolve and immediately submit a one-shot list of [`PinInput`]s without mutating
  /// any unrelated staged pins.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] if `pins` is empty or [`FerriError::Unsupported`]
  /// on non-Chromium backends.
  pub async fn submit_one_shot(
    &self,
    page: &Arc<Page>,
    pins: Vec<PinInput>,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
  ) -> Result<AnnotationBatch> {
    if pins.is_empty() {
      return Err(FerriError::invalid_argument(
        "pins",
        "cannot submit an empty annotation batch",
      ));
    }
    let _cdp = require_cdp_page(page)?;

    let started_at_ms = now_ms();
    let mut entries = Vec::with_capacity(pins.len());
    for (idx, input) in pins.into_iter().enumerate() {
      let requested_id = input.pin_id.clone();
      let mut entry = Box::pin(self.capture_pin_from_input(page, input, options)).await;
      let number = u32::try_from(idx + 1).unwrap_or(u32::MAX);
      entry.annotation.number = number;
      entry.annotation.id = requested_id
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| format!("pin_{number}"));
      entries.push(entry);
    }

    let result = Box::pin(self.finalize_entries(page, entries, false, Some(started_at_ms), options, on_batch)).await;
    self.disable_debuggers().await;
    result
  }

  /// Stage a pin dropped from the local isolated-world Mode B HUD through this hub.
  pub(crate) async fn stage_hud_pin(
    &self,
    page: &Arc<Page>,
    handle: &AnnotateHudHandle,
    raw: &RawPinEvent,
    options: &AnnotateOptions,
  ) -> StagedPinView {
    let entry = Box::pin(self.capture_pin_from_hud(page, handle, raw, options)).await;
    let pin_id = entry.annotation.id.clone();

    let view = {
      let mut session = self.staged.lock().await;
      session.tampered |= raw.tampered;
      session.started_at_ms.get_or_insert(entry.annotation.created_at_ms);
      if let Some(existing) = session.pins.iter_mut().find(|p| p.annotation.id == pin_id) {
        *existing = entry;
      } else {
        session.pins.push(entry);
      }
      session.renumber();
      self.staged_count.store(session.pins.len(), Ordering::Relaxed);
      self.sync_views(&session);
      session.pins.iter().find(|p| p.annotation.id == pin_id).map_or_else(
        || StagedPinView {
          pin_id: pin_id.clone(),
          number: raw.number,
          kind: raw.kind,
          intent: raw.intent,
          note: raw.note.clone(),
          rect: raw.rect,
          tag: raw.tag.clone(),
          exact_selector: raw.exact_selector.clone(),
          preview_label: None,
          author: None,
          created_at_ms: raw.created_at_ms,
        },
        StagedPinEntry::to_view,
      )
    };

    let _ = self.event_tx.send(AnnotationHubEvent::PinStaged { pin: view.clone() });
    if let Some(ref label) = view.preview_label {
      let _ = self.event_tx.send(AnnotationHubEvent::PinPreviewReady {
        pin_id: view.pin_id.clone(),
        preview_label: label.clone(),
      });
    }
    view
  }

  /// Apply a local Mode B HUD incremental pin update through this hub.
  pub(crate) async fn update_hud_pin(&self, update: &RawPinUpdate) -> Option<StagedPinView> {
    if update.tampered {
      let mut session = self.staged.lock().await;
      session.tampered = true;
    }
    let patch = PinPatch {
      intent: Some(update.intent),
      note: Some(update.note.clone()),
      rect: update.rect,
      selected_text: None,
      tag: update.tag.clone(),
      id: update.id.clone(),
      test_id: update.test_id.clone(),
      inner_text: update.inner_text.clone(),
      outer_html: update.outer_html.clone(),
      is_fixed: update.is_fixed,
      exact_selector: update.exact_selector.clone(),
      author: None,
    };
    self.update_pin(&update.pin_id, patch).await.ok()
  }

  /// Reconcile a local Mode B HUD [`RawBatchSubmit`] with staged pins and finalize
  /// through the shared hub pipeline.
  pub(crate) async fn submit_hud_batch(
    &self,
    page: &Arc<Page>,
    handle: &AnnotateHudHandle,
    submit: RawBatchSubmit,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
  ) -> Result<AnnotationBatch> {
    let (staged_entries, prior_tampered, started_at_ms) = {
      let mut session = self.staged.lock().await;
      let entries = std::mem::take(&mut session.pins);
      let tampered = session.tampered;
      let started = session.started_at_ms.take();
      session.tampered = false;
      self.staged_count.store(0, Ordering::Relaxed);
      self.sync_views(&session);
      (entries, tampered, started)
    };

    let mut staged_by_id: FxHashMap<String, StagedPinEntry> = staged_entries
      .into_iter()
      .map(|e| (e.annotation.id.clone(), e))
      .collect();

    let mut tampered = prior_tampered || submit.tampered;
    let mut reconciled = Vec::with_capacity(submit.pins.len());

    for raw_pin in submit.pins {
      tampered |= raw_pin.tampered;
      if let Some(mut existing) = staged_by_id.remove(&raw_pin.pin_id) {
        existing.annotation.intent = raw_pin.intent;
        existing.annotation.note = raw_pin.note;
        if raw_pin.rect.is_non_empty() {
          existing.annotation.target.rect = raw_pin.rect;
        }
        reconciled.push(existing);
      } else {
        let captured = Box::pin(self.capture_pin_from_hud(page, handle, &raw_pin, options)).await;
        reconciled.push(captured);
      }
    }

    let result = Box::pin(self.finalize_entries(page, reconciled, tampered, started_at_ms, options, on_batch)).await;
    self.disable_debuggers().await;
    result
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

  /// Reset `staged_count` synchronously when shutting down a local HUD without active external surfaces.
  pub(crate) fn reset_staged_count_if_no_external_surface(&self) {
    if !self.has_external_surface() {
      self.staged_count.store(0, Ordering::Relaxed);
    }
  }

  fn sync_views(&self, session: &StagedSession) {
    let mut guard = self
      .staged_views
      .write()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = session.views();
  }

  fn current_active_prompt(&self) -> Option<String> {
    self
      .active_prompt
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone()
  }

  async fn capture_pin_from_input(
    &self,
    page: &Arc<Page>,
    input: PinInput,
    options: &AnnotateOptions,
  ) -> StagedPinEntry {
    let (viewport, dpr) = query_viewport_metrics(page).await;
    let clean_png = page.screenshot().await.ok();

    let mut target = input.target_hint.unwrap_or_default();
    if let Some(rect) = input.rect
      && rect.is_non_empty()
    {
      target.rect = rect;
    }
    if input.selected_text.is_some() && target.selected_text.is_none() {
      target.selected_text = input.selected_text;
    }

    let mut extra_classes = input.classes;
    let mut source = None;
    let mut css: Option<CssProvenance> = None;

    if input.kind == AnnotationKind::Region {
      if target.tag.is_empty() {
        target.tag.push_str("region");
      }
      if target.region_children.is_empty() && target.rect.is_non_empty() {
        target.region_children = harvest_region_children(page, target.rect).await;
      }
    } else if let Ok(cdp) = require_cdp_page(page) {
      let coords = match (input.client_x, input.client_y) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some((x, y)),
        _ if target.rect.is_non_empty() => Some((
          target.rect.x + target.rect.width * 0.5,
          target.rect.y + target.rect.height * 0.5,
        )),
        _ => None,
      };

      if let Some((x, y)) = coords
        && let Ok(Some(resolved_node)) = resolve_via_location(&cdp, x, y).await
      {
        if !resolved_node.frame_path.is_empty() && target.frame_path.is_empty() {
          target.frame_path.clone_from(&resolved_node.frame_path);
        }

        // Remote callers often supply only (x, y) with no HUD DOM metadata; harvest cleanly via CDP.
        if target.tag.is_empty() || target.exact_selector.is_none() || !target.rect.is_non_empty() {
          let (harvested, harvested_classes) = harvest_pin_target_with_classes(&resolved_node).await;
          merge_missing_target_fields(&mut target, harvested);
          if extra_classes.is_empty() {
            extra_classes = harvested_classes;
          }
        }

        let prov = {
          let mut pool = self.resolvers.lock().await;
          pool.set_workspace_root(options.workspace_root.clone());
          pool
            .resolve_for_node(page, &resolved_node, options.resolve_sources)
            .await
        };

        if let Some(prov) = prov {
          apply_resolved_provenance(&mut target, &mut source, &mut css, prov, resolved_node.frame_offset);
        }
      }
    }

    if !extra_classes.is_empty() {
      let css_entry = css.get_or_insert_with(CssProvenance::default);
      if css_entry.classes.is_empty() {
        css_entry.classes = extra_classes;
      }
    }

    if target.interactive_locator.is_none() {
      target.interactive_locator = synthesize_interactive_locator(&target);
    }

    let causal = if options.include_causal_context {
      let ctx = collect_causal_context(page, 10_000).await;
      if ctx.failed_requests.is_empty() && ctx.console_errors.is_empty() {
        None
      } else {
        Some(ctx)
      }
    } else {
      None
    };

    let created_at_ms = input.created_at_ms.filter(|&t| t > 0).unwrap_or_else(now_ms);
    let annotation = Annotation {
      id: input.pin_id.unwrap_or_default(),
      number: 0,
      kind: input.kind,
      intent: input.intent,
      note: input.note,
      trusted_human_input: input.trusted_human_input,
      author: input.author,
      target,
      source,
      css,
      causal,
      setup_steps: input.setup_steps,
      drop_crop_artifact: None,
      created_at_ms,
    };
    let preview_label = build_preview_label(&annotation);

    StagedPinEntry {
      annotation,
      clean_png,
      viewport,
      dpr,
      preview_label,
    }
  }

  async fn capture_pin_from_hud(
    &self,
    page: &Arc<Page>,
    handle: &AnnotateHudHandle,
    raw: &RawPinEvent,
    options: &AnnotateOptions,
  ) -> StagedPinEntry {
    let (viewport, dpr) = query_viewport_metrics(page).await;
    let clean_png = page.screenshot().await.ok();

    let mut target = raw_pin_to_target(raw);
    let mut source = None;
    let mut css: Option<CssProvenance> = None;

    if raw.kind != AnnotationKind::Region
      && let Ok(Some(resolved_node)) = handle.resolve_pin_backend_node_id(raw).await
    {
      if !resolved_node.frame_path.is_empty() {
        target.frame_path.clone_from(&resolved_node.frame_path);
      }

      let prov = {
        let mut pool = self.resolvers.lock().await;
        pool.set_workspace_root(options.workspace_root.clone());
        pool
          .resolve_for_node(page, &resolved_node, options.resolve_sources)
          .await
      };

      if let Some(prov) = prov {
        apply_resolved_provenance(&mut target, &mut source, &mut css, prov, resolved_node.frame_offset);
      }
    }

    if !raw.classes.is_empty() {
      let css_entry = css.get_or_insert_with(CssProvenance::default);
      if css_entry.classes.is_empty() {
        css_entry.classes.clone_from(&raw.classes);
      }
    }

    if target.interactive_locator.is_none() {
      target.interactive_locator = synthesize_interactive_locator(&target);
    }

    let causal = if options.include_causal_context {
      let ctx = collect_causal_context(page, 10_000).await;
      if ctx.failed_requests.is_empty() && ctx.console_errors.is_empty() {
        None
      } else {
        Some(ctx)
      }
    } else {
      None
    };

    let annotation = Annotation {
      id: raw.pin_id.clone(),
      number: raw.number,
      kind: raw.kind,
      intent: raw.intent,
      note: raw.note.clone(),
      trusted_human_input: true,
      author: None,
      target,
      source,
      css,
      causal,
      setup_steps: raw.setup_steps.clone(),
      drop_crop_artifact: None,
      created_at_ms: if raw.created_at_ms > 0 {
        raw.created_at_ms
      } else {
        now_ms()
      },
    };
    let preview_label = build_preview_label(&annotation);

    StagedPinEntry {
      annotation,
      clean_png,
      viewport,
      dpr,
      preview_label,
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
    let filtered = filter_untouched_draft_entries(entries);
    if filtered.is_empty() {
      return Err(FerriError::invalid_argument(
        "pins",
        "cannot finalize an empty annotation batch",
      ));
    }

    // Snapshot console/page error baselines RIGHT AT SUBMIT TIME so pre-submit clicks
    // do not trigger false Mode C post-settle regressions.
    let (console_error_baseline, page_error_baseline) = capture_error_baselines(page);

    let store = self.store();
    let batch_id = store.next_batch_id();

    let (mut viewport, mut dpr) = query_viewport_metrics(page).await;
    let mut best_clean_png: Option<Vec<u8>> = None;
    let mut pins = Vec::with_capacity(filtered.len());

    for (idx, mut entry) in filtered.into_iter().enumerate() {
      if entry.clean_png.is_some() {
        best_clean_png = entry.clean_png;
        viewport = entry.viewport;
        dpr = entry.dpr;
      }
      entry.annotation.number = u32::try_from(idx + 1).unwrap_or(u32::MAX);
      if entry.annotation.target.interactive_locator.is_none() {
        entry.annotation.target.interactive_locator = synthesize_interactive_locator(&entry.annotation.target);
      }
      pins.push(entry.annotation);
    }

    let clean_png = match best_clean_png {
      Some(bytes) => Some(bytes),
      None => page.screenshot().await.ok(),
    };

    let mut before_clean_path = None;
    let mut annotated_image_path = None;
    let mut before_clean_uri = None;
    let mut annotated_image_uri = None;

    if let Some(ref clean_bytes) = clean_png {
      let annotated_bytes = composite::composite_annotated_png(clean_bytes, viewport, &pins).ok();

      if let Some(ref root) = options.artifact_dir {
        let batch_dir = root.join("annotations").join(&batch_id);
        if std::fs::create_dir_all(&batch_dir).is_ok() {
          let clean_path = batch_dir.join("before-clean.png");
          if std::fs::write(&clean_path, clean_bytes).is_ok() {
            before_clean_uri = Some(format!("artifact://annotations/{batch_id}/before-clean.png"));
            before_clean_path = Some(clean_path);
          }
          if let Some(ref ann_bytes) = annotated_bytes {
            let ann_path = batch_dir.join("annotated.png");
            if std::fs::write(&ann_path, ann_bytes).is_ok() {
              annotated_image_uri = Some(format!("artifact://annotations/{batch_id}/annotated.png"));
              annotated_image_path = Some(ann_path);
            }
          }
        }
      }
    }

    let url = page.url();
    let title = page.title().await.unwrap_or_default();
    let batch = AnnotationBatch {
      id: batch_id,
      state: AnnotationBatchState::Pending,
      url: url.clone(),
      title,
      viewport_width: viewport.0,
      viewport_height: viewport.1,
      device_pixel_ratio: dpr,
      prompt: options.prompt.clone().or_else(|| self.current_active_prompt()),
      pins,
      before_clean_path,
      annotated_image_path,
      before_clean_uri,
      annotated_image_uri,
      tampered,
      created_at_ms: started_at_ms.unwrap_or_else(now_ms),
      console_error_baseline,
      page_error_baseline,
      last_verification: None,
    };

    store.push_batch(batch.clone());
    if let Some(notify) = on_batch {
      notify(&batch);
    }
    let _ = self.batch_tx.send(batch.clone());
    let _ = self.event_tx.send(AnnotationHubEvent::BatchFinalized {
      batch_id: batch.id.clone(),
      pin_count: batch.pins.len(),
      url,
    });

    Ok(batch)
  }
}

/// Filter out untouched empty-note draft pins ONLY if at least one other pin has a note.
fn filter_untouched_draft_entries(entries: Vec<StagedPinEntry>) -> Vec<StagedPinEntry> {
  let has_noted = entries.iter().any(|e| !e.annotation.note.trim().is_empty());
  if has_noted {
    entries
      .into_iter()
      .filter(|e| !e.annotation.note.trim().is_empty())
      .collect()
  } else {
    entries
  }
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

fn apply_resolved_provenance(
  target: &mut PinTarget,
  source: &mut Option<super::types::SourceProvenance>,
  css: &mut Option<CssProvenance>,
  prov: ResolvedElementProvenance,
  frame_offset: (f64, f64),
) {
  *source = prov.source;
  *css = prov.css;
  if prov.ax.role.is_some() {
    target.role = prov.ax.role;
  }
  if prov.ax.accessible_name.is_some() {
    target.accessible_name = prov.ax.accessible_name;
  }
  if !prov.ax.states.is_empty() {
    target.states = prov.ax.states;
  }
  if let Some(box_rect) = prov.border_box
    && box_rect.is_non_empty()
    && !target.rect.is_non_empty()
  {
    target.rect = offset_rect(box_rect, frame_offset);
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
  let regressed = report
    .pins
    .iter()
    .filter(|p| p.status == PinVerifyStatus::Regressed)
    .count();
  let removed = report
    .pins
    .iter()
    .filter(|p| p.status == PinVerifyStatus::Removed)
    .count();
  let ambiguous = report
    .pins
    .iter()
    .filter(|p| p.status == PinVerifyStatus::Ambiguous)
    .count();
  format!(
    "Verification failed ({} pin(s): {regressed} regressed, {removed} removed, {ambiguous} ambiguous)",
    report.pins.len()
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::annotate::types::{AnnotationAuthor, AnnotationIntent, GuardrailReport, ViewportRect};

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
        setup_steps: Vec::new(),
        drop_crop_artifact: None,
        created_at_ms: 1_700_000_000_000,
      },
      clean_png: None,
      viewport: (1280.0, 720.0),
      dpr: 1.0,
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
        staged: Vec::new(),
        pending_batches: 0,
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
          staged: Vec::new(),
          pending_batches: 0,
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
      hub.staged_count.store(session.pins.len(), Ordering::Relaxed);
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
  fn filter_untouched_draft_entries_drops_empty_only_when_noted_exists() {
    let mixed = vec![sample_entry("pin_1", 1, "Fix padding"), sample_entry("pin_2", 2, "   ")];
    let kept = filter_untouched_draft_entries(mixed);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].annotation.id, "pin_1");

    let all_empty = vec![sample_entry("pin_1", 1, ""), sample_entry("pin_2", 2, "  ")];
    let kept_all = filter_untouched_draft_entries(all_empty);
    assert_eq!(kept_all.len(), 2);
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
