//! Mode C closed-loop visual verification for live UI annotations.
//!
//! After an agent edits source code in response to an [`AnnotationBatch`],
//! [`verify_batch`] settles the page, replays any recorded `Alt`-passthrough
//! steps, re-locates each pin and answers three separate questions about it:
//! was it found again, did anything about it change since it was dropped, and did a
//! guardrail regress. It composites a side-by-side `Before | After` PNG, and optionally
//! graduates a runnable regression check (`ferridriver-script` + Gherkin BDD).

mod before_after;
mod edits;
mod errors;
mod graduate;
mod guardrails;
mod judge;
mod locate;
mod look;
mod probes;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferridriver::error::Result;
use ferridriver::page::Page;

use super::flow::{FlowReplay, FlowStep};
use super::types::{
  AnnotationBatch, AnnotationKind, ElementBaseline, PinBaseline, PinTarget, PinVerifyResult, VerifyOptions,
  VerifyReport,
};

use before_after::{build_diff_header_label, compose_before_after, save_before_after};
pub(crate) use errors::is_ignorable_favicon_error;
use errors::{ErrorWatch, document_errors, new_errors};
pub use graduate::generate_graduated_check;
use guardrails::{apply_mobile_overflow, build_batch_guardrails, check_mobile_overflow};
pub use judge::{compute_geometry_delta, compute_style_deltas};
use judge::{judge_flow, judge_pin, pin_passed, replay_apart};
pub(crate) use locate::test_id_selector;
use locate::{RelocateOutcome, Subject, pin_page_url, relocate, same_document_url};
use look::{PinLook, compare_pixels, is_new_document, pin_before_png, read_png, redo_steps, watch_pin};
use probes::{read_page_state, scroll_to, settle_page};

/// Record what `target` looks like right after its pin was dropped. [`verify_batch`] compares
/// against it, so call this before the page can move on.
pub(crate) async fn capture_pin_baseline(page: &Page, target: &PinTarget) -> Option<PinBaseline> {
  let state = read_page_state(page).await.ok()?;
  let subject = Subject {
    target,
    baseline: None,
    before_styles: &[],
    edits: &[],
    rewords: false,
  };
  let element = match relocate(page, &subject).await {
    RelocateOutcome::Unique(located) => {
      let tripped = located.info.tripped();
      Some(ElementBaseline {
        identity: located.info.identity,
        siblings: located.info.siblings,
        style: located.info.style,
        offset_x: located.info.offset.0,
        offset_y: located.info.offset.1,
        width: located.info.rect.width,
        height: located.info.rect.height,
        hovered: located.info.hovered,
        tripped,
      })
    },
    RelocateOutcome::Ambiguous | RelocateOutcome::Removed | RelocateOutcome::Failed(_) => None,
  };
  let mut known_errors: Vec<u32> = document_errors(page).iter().map(|error| error.signature).collect();
  known_errors.sort_unstable();
  known_errors.dedup();
  Some(PinBaseline {
    document_origin_ms: state.document_origin_ms,
    scroll_x: state.scroll_x,
    scroll_y: state.scroll_y,
    viewport_width: state.viewport_width,
    viewport_height: state.viewport_height,
    horizontal_overflow: state.horizontal_overflow,
    known_errors,
    element,
  })
}

/// Run Mode C closed-loop visual verification on `batch` against the live `page`.
///
/// # Errors
///
/// Returns an error if the page cannot be read, if taking the post-edit verification screenshot
/// or writing verification artifacts to `options.artifact_dir` fails, or if a requested mobile
/// overflow check cannot run.
pub async fn verify_batch(page: &Page, batch: &AnnotationBatch, options: &VerifyOptions) -> Result<VerifyReport> {
  let initial = read_page_state(page).await?;
  let errors = ErrorWatch::start(page, initial.now);
  let deadline = Instant::now() + Duration::from_millis(options.settle_timeout_ms.max(100));
  settle_page(page, options.settle_timeout_ms).await;
  let verified_at_ms = now_epoch_ms();

  let mut looks: Vec<Option<PinLook>> = Vec::with_capacity(batch.pins.len());
  let mut redone: Option<&[FlowStep]> = None;
  let mut shared_after: Option<Vec<u8>> = None;

  let mut replays: Vec<Option<Result<FlowReplay>>> = Vec::with_capacity(batch.pins.len());
  for pin in &batch.pins {
    if let Some(flow) = pin.flow.as_ref().filter(|_| pin.kind == AnnotationKind::Flow) {
      looks.push(None);
      replays.push(Some(Box::pin(replay_apart(page, flow, options.replay_anywhere)).await));
      continue;
    }
    replays.push(None);
    if pin_page_url(pin).is_some_and(|url| !same_document_url(url, &page.url())) {
      looks.push(None);
      continue;
    }
    let mut document = read_page_state(page).await?.document_origin_ms;
    let steps = pin.flow.as_deref().map(|flow| flow.steps.as_slice());
    if steps.is_some() && redone != steps && is_new_document(pin, document) {
      Box::pin(redo_steps(page, pin, options.replay_anywhere)).await;
      redone = steps;
    }

    let before_path = pin_before_png(pin, batch);
    let before_png = read_png(before_path).await;
    let mut look = Box::pin(watch_pin(
      page,
      pin,
      batch,
      before_png.as_deref(),
      &mut document,
      deadline,
      options.replay_anywhere,
    ))
    .await;
    if let Some(before_png) = before_png {
      let after_png = compare_pixels(page, pin, batch, &before_png, &mut look).await?;
      if before_path == batch.before_clean_path.as_deref() {
        shared_after = Some(after_png);
      }
    }
    looks.push(Some(look));
  }

  // One more round trip, so errors raised while replaying have been delivered.
  let current = read_page_state(page).await?;
  let recent_errors = errors.finish();
  let document_errors = document_errors(page);

  let before_after = compose_before_after(batch, &looks, shared_after, &current).await;
  let mut pin_results: Vec<PinVerifyResult> = batch
    .pins
    .iter()
    .zip(looks)
    .zip(replays)
    .map(|((pin, look), replay)| {
      if let Some(replay) = replay {
        return judge_flow(pin, replay);
      }
      let errors = new_errors(pin, &current, &recent_errors, &document_errors);
      judge_pin(pin, look, &current, errors)
    })
    .collect();

  scroll_to(page, (initial.scroll_x, initial.scroll_y)).await;
  let mobile_horizontal_overflow = if options.check_mobile_overflow {
    let overflow = Box::pin(check_mobile_overflow(page)).await?;
    apply_mobile_overflow(&mut pin_results, overflow);
    Some(overflow)
  } else {
    None
  };
  let batch_guardrails = build_batch_guardrails(&pin_results, &current, mobile_horizontal_overflow);
  let passed = batch_guardrails.passed()
    && batch
      .pins
      .iter()
      .zip(&pin_results)
      .all(|(pin, result)| pin_passed(pin, result));

  let saved = match (before_after, &options.artifact_dir) {
    (Some(composite), Some(dir)) => {
      let png = composite.render(&build_diff_header_label(batch, &pin_results, passed))?;
      Some(save_before_after(dir, verified_at_ms, &png).await?)
    },
    _ => None,
  };
  let (before_after_path, before_after_uri) = saved.unzip();

  let graduated = options.graduate.then(|| generate_graduated_check(batch, &pin_results));

  Ok(VerifyReport {
    batch_id: batch.id.clone(),
    passed,
    verified_at_ms,
    pins: pin_results,
    guardrails: batch_guardrails,
    before_after_path,
    before_after_uri,
    graduated,
  })
}

fn now_epoch_ms() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .ok()
    .and_then(|d| u64::try_from(d.as_millis()).ok())
    .unwrap_or(0)
}

#[cfg(test)]
mod tests;
