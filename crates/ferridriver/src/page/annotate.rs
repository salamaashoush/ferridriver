//! High-level `Page` convenience methods for live visual UI annotation
//! (Modes A, B, and C).

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use crate::annotate::{
  self, AnnotateOptions, AnnotateSupport, AnnotationBatch, AnnotationHub, AnnotationHubEvent, AnnotationStore,
  BatchNotifyFn, CollectSession, ExternalSurfaceGuard, PendingCollectSubmit, PinInput, PinPatch, PointInspectResult,
  StagedPinView, VerifyOptions, VerifyReport,
};
use crate::error::Result;
use crate::page::Page;

impl Page {
  /// Check whether this page's backend supports live visual UI annotation.
  #[must_use]
  pub fn annotate_support(&self) -> AnnotateSupport {
    AnnotateSupport::for_page(&self.inner)
  }

  /// Return the surface-agnostic [`AnnotationHub`] owned by this page.
  pub async fn annotation_hub(&self) -> Arc<AnnotationHub> {
    let state = self.annotate_state.lock().await;
    state.hub()
  }

  /// Pure-CDP hover/point inspection at viewport CSS coordinates `(x, y)` for remote
  /// or headless annotation surfaces (zero `Debugger` activation, zero HUD DOM).
  ///
  /// # Errors
  ///
  /// Returns [`crate::FerriError::Unsupported`] on non-Chromium backends or a CDP error.
  pub async fn inspect_point_for_annotation(self: &Arc<Self>, x: f64, y: f64) -> Result<Option<PointInspectResult>> {
    annotate::location::inspect_point(self, x, y).await
  }

  /// Stage an annotation pin from any surface (remote viewer, SDK, or headless client)
  /// using pure-CDP target resolution and 3-tier provenance.
  ///
  /// # Errors
  ///
  /// Returns [`crate::FerriError::Unsupported`] on non-Chromium backends or a CDP error.
  pub async fn stage_annotation_pin(
    self: &Arc<Self>,
    input: PinInput,
    options: &AnnotateOptions,
  ) -> Result<StagedPinView> {
    let hub = self.annotation_hub().await;
    Box::pin(hub.stage_pin(self, input, options)).await
  }

  /// Apply an incremental [`PinPatch`] to a staged annotation pin.
  ///
  /// # Errors
  ///
  /// Returns [`crate::FerriError::InvalidArgument`] if no staged pin matches `pin_id`.
  pub async fn update_staged_annotation_pin(&self, pin_id: &str, patch: PinPatch) -> Result<StagedPinView> {
    let hub = self.annotation_hub().await;
    hub.update_pin(pin_id, patch).await
  }

  /// Delete a staged annotation pin by `pin_id`.
  pub async fn delete_staged_annotation_pin(&self, pin_id: &str) -> bool {
    let hub = self.annotation_hub().await;
    hub.delete_pin(pin_id).await
  }

  /// Clear all staged annotation pins on this page and disable pooled `Debugger` domains.
  pub async fn clear_staged_annotations(&self) {
    let hub = self.annotation_hub().await;
    hub.clear_staged().await;
  }

  /// Finalize all currently staged annotation pins into an [`AnnotationBatch`],
  /// compositing the 1-RTT annotated PNG and publishing to the page's [`AnnotationStore`]
  /// and [`AnnotationHub`] subscribers.
  ///
  /// # Errors
  ///
  /// Returns an error if no pins are currently staged or finalization fails.
  pub async fn submit_staged_annotations(self: &Arc<Self>, options: &AnnotateOptions) -> Result<AnnotationBatch> {
    let hub = self.annotation_hub().await;
    Box::pin(hub.submit_staged(self, options, None)).await
  }

  /// Resolve and immediately submit a one-shot list of [`PinInput`]s into an
  /// [`AnnotationBatch`] without mutating unrelated staged pins.
  ///
  /// # Errors
  ///
  /// Returns [`crate::FerriError::InvalidArgument`] if `pins` is empty or
  /// [`crate::FerriError::Unsupported`] on non-Chromium backends.
  pub async fn submit_annotations(
    self: &Arc<Self>,
    pins: Vec<PinInput>,
    options: &AnnotateOptions,
  ) -> Result<AnnotationBatch> {
    let hub = self.annotation_hub().await;
    Box::pin(hub.submit_one_shot(self, pins, options, None)).await
  }

  /// Attach an external annotation surface (e.g., remote canvas/`WebRTC`/Wayland viewer)
  /// to this page's [`AnnotationHub`], returning an RAII [`ExternalSurfaceGuard`], an
  /// initial [`AnnotationHubEvent::Snapshot`], and a live broadcast event receiver.
  pub async fn attach_annotation_surface(
    &self,
  ) -> (
    ExternalSurfaceGuard,
    AnnotationHubEvent,
    tokio::sync::broadcast::Receiver<AnnotationHubEvent>,
  ) {
    let hub = self.annotation_hub().await;
    hub.attach_surface()
  }

  /// Mode A (all-in-one): activate the isolated-world annotation HUD, wait for the
  /// human to place pins and click **Send to Agent**, resolve 3-tier provenance, and
  /// return the finalized [`AnnotationBatch`].
  ///
  /// # Errors
  ///
  /// Returns [`crate::FerriError::Unsupported`] on non-Chromium backends, or a timeout /
  /// cancellation error if the user cancels or does not submit in time.
  pub async fn annotate(self: &Arc<Self>, options: AnnotateOptions) -> Result<AnnotationBatch> {
    let store = self.annotation_store().await;
    let session = annotate::begin_collect(self, options).await?;
    let pending = session.wait_for_submit().await?;
    Box::pin(annotate::finalize_collect(self, pending, Some(&store))).await
  }

  /// Mode A (3-phase lock-free Phase 1): attach and activate the HUD, returning a
  /// [`CollectSession`] whose [`CollectSession::wait_for_submit`] can run without
  /// holding any outer session mutex.
  ///
  /// # Errors
  ///
  /// Returns [`crate::FerriError::Unsupported`] on non-Chromium backends or a CDP error.
  pub async fn begin_annotate_collect(self: &Arc<Self>, options: AnnotateOptions) -> Result<CollectSession> {
    annotate::begin_collect(self, options).await
  }

  /// Mode A (3-phase lock-free Phase 3): finalize a submitted batch from
  /// [`CollectSession::wait_for_submit`], compositing the 1-RTT annotated PNG and
  /// storing it in `store` (or the page's attached store if `None`).
  ///
  /// # Errors
  ///
  /// Returns an error if batch finalization fails.
  pub async fn finalize_annotate_collect(
    self: &Arc<Self>,
    pending: PendingCollectSubmit,
    store: Option<&AnnotationStore>,
  ) -> Result<AnnotationBatch> {
    let fallback = if store.is_none() {
      Some(self.annotation_store().await)
    } else {
      None
    };
    let target_store = store.or(fallback.as_deref());
    Box::pin(annotate::finalize_collect(self, pending, target_store)).await
  }

  /// Mode B: enable the always-on floating annotation HUD (`Alt+Shift+A` toggle).
  ///
  /// Batches queued by the human are pushed into `store` (defaulting to the page's
  /// own [`AnnotationStore`] when `None`) and optionally notified via `on_batch`.
  ///
  /// # Errors
  ///
  /// Returns [`crate::FerriError::Unsupported`] on non-Chromium backends or a CDP error.
  pub async fn enable_annotations(
    self: &Arc<Self>,
    options: AnnotateOptions,
    store: Option<Arc<AnnotationStore>>,
    on_batch: Option<BatchNotifyFn>,
  ) -> Result<()> {
    let target_store = match store {
      Some(s) => s,
      None => self.annotation_store().await,
    };
    annotate::enable_mode_b(self, options, target_store, on_batch).await
  }

  /// Disable an active Mode B annotation HUD on this page.
  pub async fn disable_annotations(&self) {
    annotate::disable_mode_b(self).await;
  }

  /// Return whether live visual annotation (Mode A, Mode B HUD, or an attached external surface)
  /// is currently active on this page.
  pub async fn is_annotating(&self) -> bool {
    if matches!(&self.inner, crate::backend::AnyPage::Cdp(cdp) if cdp.is_annotate_active()) {
      return true;
    }
    let state = self.annotate_state.lock().await;
    state.is_mode_b_active() || state.hub().has_external_surface()
  }

  /// Subscribe to finalized batches and live staged pin count from an active
  /// Mode B annotation HUD on this page, or `None` when Mode B is not enabled.
  pub async fn subscribe_annotation_batches(
    &self,
  ) -> Option<(tokio::sync::broadcast::Receiver<AnnotationBatch>, Arc<AtomicUsize>)> {
    let state = self.annotate_state.lock().await;
    state.subscribe_mode_b()
  }

  /// Return the [`AnnotationStore`] currently attached to this page.
  pub async fn annotation_store(&self) -> Arc<AnnotationStore> {
    let state = self.annotate_state.lock().await;
    state.store()
  }

  /// Replace the [`AnnotationStore`] attached to this page.
  pub async fn set_annotation_store(&self, store: Arc<AnnotationStore>) {
    let state = self.annotate_state.lock().await;
    state.set_store(store);
  }

  /// Return all batches currently retained in this page's attached [`AnnotationStore`].
  pub async fn annotations(&self) -> Vec<AnnotationBatch> {
    let store = self.annotation_store().await;
    store.list()
  }

  /// Mode C: perform closed-loop visual verification on `batch` after code edits
  /// and HMR settle, updating the batch's state in the attached store and flashing
  /// a confirmation toast if the Mode B HUD is mounted.
  ///
  /// # Errors
  ///
  /// Returns a CDP or screenshot error if page verification cannot execute.
  pub async fn verify_annotations(
    self: &Arc<Self>,
    batch: &AnnotationBatch,
    options: &VerifyOptions,
  ) -> Result<VerifyReport> {
    let report = annotate::verify_batch(self, batch, options).await?;
    let state = self.annotate_state.lock().await;
    state.store().mark_verified(&batch.id, report.clone());
    state.hub().notify_batch_verified(&report);
    if report.passed {
      state.show_toast_if_active("Verified ✓ — Click to annotate again");
    } else {
      state.show_toast_if_active("Verification found regressions");
    }
    Ok(report)
  }
}
