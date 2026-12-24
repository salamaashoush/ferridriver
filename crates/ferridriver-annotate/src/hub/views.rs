//! What surfaces show of pins and batches.

use super::AnnotationHub;
use crate::flow::FlowView;
use crate::types::{
  Annotation, AnnotationBatch, AnnotationBatchState, AnnotationHubEvent, AnnotationKind, PinVerifyStatus,
  SentBatchView, SentPinView, StagedPinView, VerifyReport,
};
use crate::{build_preview_label, format_pin_delta_summary};

/// Sent batches surfaces are told about.
pub(super) const MAX_SENT_VIEWS: usize = 10;
impl AnnotationHub {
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

pub(super) fn without_fragment(url: &str) -> &str {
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

pub(super) fn format_verify_summary(report: &VerifyReport) -> String {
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
