//! High-level `Page` convenience methods for live visual UI annotation
//! (Modes A, B, and C).

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use crate::annotate::{
  self, AnnotateOptions, AnnotateSupport, AnnotationBatch, AnnotationStore, BatchNotifyFn, CollectSession,
  PendingCollectSubmit, VerifyOptions, VerifyReport,
};
use crate::error::Result;
use crate::page::Page;

impl Page {
  /// Check whether this page's backend supports live visual UI annotation.
  #[must_use]
  pub fn annotate_support(&self) -> AnnotateSupport {
    AnnotateSupport::for_page(&self.inner)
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

  /// Return whether live visual annotation (Mode A or Mode B HUD) is currently active on this page.
  pub async fn is_annotating(&self) -> bool {
    if matches!(&self.inner, crate::backend::AnyPage::Cdp(cdp) if cdp.is_annotate_active()) {
      return true;
    }
    self.annotate_state.lock().await.is_mode_b_active()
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
    let mut state = self.annotate_state.lock().await;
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
    if report.passed {
      state.show_toast_if_active("Verified ✓ — Click to annotate again");
    } else {
      state.show_toast_if_active("Verification found regressions");
    }
    Ok(report)
  }
}
