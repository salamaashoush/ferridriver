//! The surfaces that show a hub: how they attach, and what they are told.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::{broadcast, watch};

use super::AnnotationHub;
use super::staged::{StagedPinEntry, StagedSession};
use super::views::format_verify_summary;
use crate::persist::DraftPin;
use crate::store::AnnotationStore;
use crate::types::{AnnotationHubEvent, VerifyReport};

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
impl AnnotationHub {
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

  /// Send every surface the full state.
  pub fn broadcast_snapshot(&self) {
    let _ = self.event_tx.send(self.snapshot());
  }

  pub(super) fn sync_views(&self, session: &StagedSession) {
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
}
