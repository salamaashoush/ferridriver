//! What annotation adds to [`Page`].

use std::future::Future;
use std::sync::Arc;

use crate::{
  AnnotateOptions, AnnotateSupport, AnnotationBatch, AnnotationHub, AnnotationHubEvent, AnnotationStore, BatchNotifyFn,
  CollectSession, EditRequest, ExternalSurfaceGuard, FlowRequest, PinInput, PinPatch, PointInspectResult,
  StagedPinView, VerifyOptions, VerifyReport, existing_state, page_state, set_store_source,
};
use ferridriver::error::Result;
use ferridriver::page::Page;

/// Annotation on a [`Page`]: import this to call [`annotate`](Self::annotate) and the rest on one.
pub trait PageAnnotations {
  /// Check whether this page's backend supports live visual UI annotation.
  #[must_use]
  fn annotate_support(&self) -> AnnotateSupport;

  /// Return the surface-agnostic [`AnnotationHub`] owned by this page.
  fn annotation_hub(&self) -> impl Future<Output = Arc<AnnotationHub>> + Send;

  /// Hover inspection at viewport CSS coordinates `(x, y)` for remote
  /// or headless annotation surfaces (zero `Debugger` activation, zero HUD DOM).
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::FerriError::Unsupported`] for a browser that draws nothing, or a protocol error.
  fn inspect_point_for_annotation(
    self: &Arc<Self>,
    x: f64,
    y: f64,
  ) -> impl Future<Output = Result<Option<PointInspectResult>>> + Send;

  /// Stage an annotation pin from any surface (remote viewer, SDK, or headless client)
  /// with its element and where it comes from resolved.
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::FerriError::Unsupported`] for a browser that draws nothing, or a protocol error.
  fn stage_annotation_pin(
    self: &Arc<Self>,
    input: PinInput,
    options: &AnnotateOptions,
  ) -> impl Future<Output = Result<StagedPinView>> + Send;

  /// Apply an incremental [`PinPatch`] to a staged annotation pin.
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::FerriError::InvalidArgument`] if no staged pin matches `pin_id`.
  fn update_staged_annotation_pin(
    &self,
    pin_id: &str,
    patch: PinPatch,
  ) -> impl Future<Output = Result<StagedPinView>> + Send;

  /// Try changes live on a staged pin's element, replacing earlier ones. An empty list puts
  /// the element back.
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::FerriError::InvalidArgument`] for an unknown pin or a malformed change.
  fn try_annotation_edits(
    self: &Arc<Self>,
    pin_id: &str,
    edits: Vec<EditRequest>,
  ) -> impl Future<Output = Result<StagedPinView>> + Send;

  /// Hold the page's timers, animations, media, and hover menus still, or let them go on.
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::FerriError::Unsupported`] for a browser that draws nothing, or a protocol error.
  fn set_annotation_freeze(self: &Arc<Self>, frozen: bool) -> impl Future<Output = Result<()>> + Send;

  /// Record what is done on the page, or take what was just done, as a flow. Answers the staged
  /// flow of a request that makes one.
  ///
  /// # Errors
  ///
  /// Returns an error if the page cannot be recorded or nothing was done.
  fn record_annotation_flow(
    self: &Arc<Self>,
    request: FlowRequest,
    options: &AnnotateOptions,
  ) -> impl Future<Output = Result<Option<StagedPinView>>> + Send;

  /// Delete a staged annotation pin by `pin_id`.
  fn delete_staged_annotation_pin(&self, pin_id: &str) -> impl Future<Output = bool> + Send;

  /// Clear all staged annotation pins on this page and disable pooled `Debugger` domains.
  fn clear_staged_annotations(&self) -> impl Future<Output = ()> + Send;

  /// Finalize all currently staged annotation pins into an [`AnnotationBatch`],
  /// compositing the 1-RTT annotated PNG and publishing to the page's [`AnnotationStore`]
  /// and [`AnnotationHub`] subscribers.
  ///
  /// # Errors
  ///
  /// Returns an error if no pins are currently staged or finalization fails.
  fn submit_staged_annotations(
    self: &Arc<Self>,
    options: &AnnotateOptions,
  ) -> impl Future<Output = Result<AnnotationBatch>> + Send;

  /// Resolve and immediately submit a one-shot list of [`PinInput`]s into an
  /// [`AnnotationBatch`] without mutating unrelated staged pins.
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::FerriError::InvalidArgument`] if `pins` is empty or
  /// [`ferridriver::FerriError::Unsupported`] for a browser that draws nothing.
  fn submit_annotations(
    self: &Arc<Self>,
    pins: Vec<PinInput>,
    options: &AnnotateOptions,
  ) -> impl Future<Output = Result<AnnotationBatch>> + Send;

  /// Attach an external annotation surface (e.g., remote canvas/`WebRTC`/Wayland viewer)
  /// to this page's [`AnnotationHub`], returning an RAII [`ExternalSurfaceGuard`], an
  /// initial [`AnnotationHubEvent::Snapshot`], and a live broadcast event receiver.
  fn attach_annotation_surface(
    self: &Arc<Self>,
  ) -> impl Future<
    Output = (
      ExternalSurfaceGuard,
      AnnotationHubEvent,
      tokio::sync::broadcast::Receiver<AnnotationHubEvent>,
    ),
  > + Send;

  /// Mode A (all-in-one): activate the annotation HUD, wait for the
  /// human to place pins and click **Send to Agent**, resolve 3-tier provenance, and
  /// return the finalized [`AnnotationBatch`].
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::FerriError::Unsupported`] for a browser that draws nothing, or a timeout /
  /// cancellation error if the user cancels or does not submit in time.
  fn annotate(self: &Arc<Self>, options: AnnotateOptions) -> impl Future<Output = Result<AnnotationBatch>> + Send;

  /// Mode A in two steps: ask for a batch, returning a [`CollectSession`] whose
  /// [`CollectSession::wait_for_submit`] can run without holding any outer session mutex.
  ///
  /// `on_batch` hears about batches sent after the session timed out.
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::FerriError::Unsupported`] for a browser that draws nothing, or a protocol error.
  fn begin_annotate_collect(
    self: &Arc<Self>,
    options: AnnotateOptions,
    on_batch: Option<BatchNotifyFn>,
  ) -> impl Future<Output = Result<CollectSession>> + Send;

  /// Mode A for people on attached surfaces: ask for a batch without mounting a HUD.
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::FerriError::Unsupported`] for a browser that draws nothing.
  fn begin_remote_annotate_collect(
    self: &Arc<Self>,
    options: &AnnotateOptions,
  ) -> impl Future<Output = Result<CollectSession>> + Send;

  /// Mode B: enable the always-on floating annotation HUD (`Alt+Shift+A` toggle).
  ///
  /// Batches queued by the human are pushed into `store` (defaulting to the page's
  /// own [`AnnotationStore`] when `None`) and optionally notified via `on_batch`.
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::FerriError::Unsupported`] for a browser that draws nothing, or a protocol error.
  fn enable_annotations(
    self: &Arc<Self>,
    options: AnnotateOptions,
    store: Option<Arc<AnnotationStore>>,
    on_batch: Option<BatchNotifyFn>,
  ) -> impl Future<Output = Result<()>> + Send;

  /// Disable an active Mode B annotation HUD on this page.
  fn disable_annotations(&self) -> impl Future<Output = ()> + Send;

  /// Return whether live visual annotation (Mode A, Mode B HUD, or an attached external surface)
  /// is currently active on this page.
  fn is_annotating(&self) -> impl Future<Output = bool> + Send;

  /// Whether the in-page annotation HUD is mounted on this page.
  fn has_annotation_hud(&self) -> impl Future<Output = bool> + Send;

  /// Return the [`AnnotationStore`] currently attached to this page.
  fn annotation_store(&self) -> impl Future<Output = Arc<AnnotationStore>> + Send;

  /// Replace the [`AnnotationStore`] attached to this page.
  fn set_annotation_store(&self, store: Arc<AnnotationStore>) -> impl Future<Output = ()> + Send;

  /// Use the store `source` gives from now on, asking for it only once something is
  /// annotated on this page.
  fn set_annotation_store_source(
    &self,
    source: Arc<dyn Fn() -> Arc<AnnotationStore> + Send + Sync>,
  ) -> impl Future<Output = ()> + Send;

  /// Return all batches currently retained in this page's attached [`AnnotationStore`].
  fn annotations(&self) -> impl Future<Output = Vec<AnnotationBatch>> + Send;

  /// Mode C: perform closed-loop visual verification on `batch` after code edits
  /// and HMR settle, updating the batch's state in the attached store and flashing
  /// a confirmation toast if the Mode B HUD is mounted.
  ///
  /// # Errors
  ///
  /// Returns a CDP or screenshot error if page verification cannot execute.
  fn verify_annotations(
    self: &Arc<Self>,
    batch: &AnnotationBatch,
    options: &VerifyOptions,
  ) -> impl Future<Output = Result<VerifyReport>> + Send;
}

impl PageAnnotations for Page {
  fn annotate_support(&self) -> AnnotateSupport {
    AnnotateSupport::for_page(self.inner())
  }

  async fn annotation_hub(&self) -> Arc<AnnotationHub> {
    let state = page_state(self);
    let state = state.lock().await;
    state.hub()
  }

  async fn inspect_point_for_annotation(self: &Arc<Self>, x: f64, y: f64) -> Result<Option<PointInspectResult>> {
    crate::location::inspect_point(self, x, y).await
  }

  async fn stage_annotation_pin(self: &Arc<Self>, input: PinInput, options: &AnnotateOptions) -> Result<StagedPinView> {
    let hub = self.annotation_hub().await;
    Box::pin(hub.stage_pin(self, input, options)).await
  }

  async fn update_staged_annotation_pin(&self, pin_id: &str, patch: PinPatch) -> Result<StagedPinView> {
    let hub = self.annotation_hub().await;
    hub.update_pin(pin_id, patch).await
  }

  async fn try_annotation_edits(self: &Arc<Self>, pin_id: &str, edits: Vec<EditRequest>) -> Result<StagedPinView> {
    self.annotation_hub().await.try_edits(self, pin_id, edits).await
  }

  async fn set_annotation_freeze(self: &Arc<Self>, frozen: bool) -> Result<()> {
    let guard_pointer = !self.has_annotation_hud().await;
    let hub = self.annotation_hub().await;
    hub.set_frozen(self, frozen, guard_pointer).await
  }

  async fn record_annotation_flow(
    self: &Arc<Self>,
    request: FlowRequest,
    options: &AnnotateOptions,
  ) -> Result<Option<StagedPinView>> {
    let hub = self.annotation_hub().await;
    Box::pin(crate::record_flow(self, &hub, request, options)).await
  }

  async fn delete_staged_annotation_pin(&self, pin_id: &str) -> bool {
    let hub = self.annotation_hub().await;
    hub.delete_pin(pin_id).await
  }

  async fn clear_staged_annotations(&self) {
    let hub = self.annotation_hub().await;
    hub.clear_staged().await;
  }

  async fn submit_staged_annotations(self: &Arc<Self>, options: &AnnotateOptions) -> Result<AnnotationBatch> {
    let hub = self.annotation_hub().await;
    Box::pin(hub.submit_staged(self, options, None)).await
  }

  async fn submit_annotations(
    self: &Arc<Self>,
    pins: Vec<PinInput>,
    options: &AnnotateOptions,
  ) -> Result<AnnotationBatch> {
    let hub = self.annotation_hub().await;
    Box::pin(hub.submit_one_shot(self, pins, options, None)).await
  }

  async fn attach_annotation_surface(
    self: &Arc<Self>,
  ) -> (
    ExternalSurfaceGuard,
    AnnotationHubEvent,
    tokio::sync::broadcast::Receiver<AnnotationHubEvent>,
  ) {
    let hub = self.annotation_hub().await;
    if self.annotate_support() != AnnotateSupport::Unsupported {
      hub.prepare_freeze(self).await;
      Box::pin(hub.watch_flows(self)).await;
      hub.adopt_drafts(self).await;
    }
    hub.attach_surface()
  }

  async fn annotate(self: &Arc<Self>, options: AnnotateOptions) -> Result<AnnotationBatch> {
    let session = self.begin_annotate_collect(options, None).await?;
    Box::pin(session.wait_for_submit()).await
  }

  async fn begin_annotate_collect(
    self: &Arc<Self>,
    options: AnnotateOptions,
    on_batch: Option<BatchNotifyFn>,
  ) -> Result<CollectSession> {
    Box::pin(crate::begin_collect(self, options, on_batch)).await
  }

  async fn begin_remote_annotate_collect(self: &Arc<Self>, options: &AnnotateOptions) -> Result<CollectSession> {
    crate::begin_remote_collect(self, options).await
  }

  async fn enable_annotations(
    self: &Arc<Self>,
    options: AnnotateOptions,
    store: Option<Arc<AnnotationStore>>,
    on_batch: Option<BatchNotifyFn>,
  ) -> Result<()> {
    let target_store = match store {
      Some(s) => s,
      None => self.annotation_store().await,
    };
    Box::pin(crate::enable_mode_b(self, options, target_store, on_batch)).await
  }

  async fn disable_annotations(&self) {
    Box::pin(crate::disable_mode_b(self)).await;
  }

  async fn is_annotating(&self) -> bool {
    let Some(state) = existing_state(self) else {
      return false;
    };
    let state = state.lock().await;
    state.is_hud_mounted() || state.hub().has_external_surface()
  }

  async fn has_annotation_hud(&self) -> bool {
    match existing_state(self) {
      Some(state) => state.lock().await.is_hud_mounted(),
      None => false,
    }
  }

  async fn annotation_store(&self) -> Arc<AnnotationStore> {
    self.annotation_hub().await.store()
  }

  async fn set_annotation_store(&self, store: Arc<AnnotationStore>) {
    self.annotation_hub().await.set_store(store);
  }

  async fn set_annotation_store_source(&self, source: Arc<dyn Fn() -> Arc<AnnotationStore> + Send + Sync>) {
    if let Some(state) = existing_state(self) {
      state.lock().await.hub().set_store(source());
    }
    set_store_source(self, source);
  }

  async fn annotations(&self) -> Vec<AnnotationBatch> {
    let store = self.annotation_store().await;
    store.list()
  }

  async fn verify_annotations(
    self: &Arc<Self>,
    batch: &AnnotationBatch,
    options: &VerifyOptions,
  ) -> Result<VerifyReport> {
    let report = crate::verify_batch(self, batch, options).await?;
    let state = page_state(self);
    let state = state.lock().await;
    state.hub().store().mark_verified(&batch.id, report.clone());
    state.notify_verified(&report);
    Ok(report)
  }
}
