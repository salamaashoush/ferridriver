//! Recording what a person does on the page, and pinning it.

use std::sync::Arc;

use ferridriver::error::{FerriError, Result};
use ferridriver::page::Page;

use super::AnnotationHub;
use super::capture::Capture;
use super::staged::StagedPinEntry;
use crate::flow::{FlowEdit, Ground};
use crate::recording::{FlowRecorder, TakenFlow};
use crate::resolver::collect_causal_context;
use crate::types::{
  AnnotateOptions, Annotation, AnnotationHubEvent, AnnotationIntent, AnnotationKind, FlowRequest, PinStatus, PinTarget,
  StagedPinView, ViewportRect,
};
use crate::verify::capture_pin_baseline;
use crate::{now_ms, require_support};

impl AnnotationHub {
  /// Start keeping what the person does, for flows and for how they got to a pin.
  pub(crate) async fn watch_flows(&self, page: &Page) {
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

  pub(super) fn flow_recorder(&self) -> Option<Arc<FlowRecorder>> {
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
    page: &Page,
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
  pub(crate) async fn prove_flow(&self, page: &Page, pin_id: &str) {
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

  async fn stage_flow(&self, page: &Page, mut taken: TakenFlow, options: &AnnotateOptions) -> Result<StagedPinView> {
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
}
