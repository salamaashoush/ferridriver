//! Generic remote visual annotation verbs (`annotate.inspect`, `annotate.pin`,
//! `annotate.pin_update`, `annotate.pin_delete`, `annotate.clear`,
//! `annotate.submit`, `annotate.verify`).
//!
//! Thin protocol wrappers delegating straight to [`Page`]'s surface-agnostic
//! remote annotation methods so session-wire clients (remote viewers, canvas /
//! WebRTC shells, SDKs) share the exact same CDP hit-test, 3-tier provenance,
//! compositing, and verification engine with zero duplicated logic.

use std::sync::Arc;

use ferridriver::annotate::{AnnotationBatch, AnnotationStore, PointInspectResult, StagedPinView, VerifyReport};
use ferridriver::{Browser, Page};

use crate::browser_dispatch::page_with_target_id;
use crate::drive::{Outcome, page, parse};
use crate::protocol::{
  ANNOTATE_CLEAR_VERB, ANNOTATE_INSPECT_VERB, ANNOTATE_PIN_DELETE_VERB, ANNOTATE_PIN_UPDATE_VERB, ANNOTATE_PIN_VERB,
  ANNOTATE_SUBMIT_VERB, ANNOTATE_VERIFY_VERB, AnnotateClearRequest, AnnotateClearResult, AnnotateInspectRequest,
  AnnotatePinDeleteRequest, AnnotatePinDeleteResult, AnnotatePinRequest, AnnotatePinUpdateRequest,
  AnnotateSubmitRequest, AnnotateVerifyRequest,
};

async fn resolve_target_page(browser: &Browser, context: &str, target: Option<&str>) -> Outcome<Arc<Page>> {
  match target {
    Some(id) => page_with_target_id(browser, context, id)
      .await
      .map_err(|e| e.to_string()),
    None => page(browser, context).await,
  }
}

fn parse_optional_object<T: serde::de::DeserializeOwned + Default>(verb: &str, args: serde_json::Value) -> Outcome<T> {
  if args.is_null() {
    return Ok(T::default());
  }
  parse(verb, args)
}

pub(crate) fn parse_inspect(args: serde_json::Value) -> Outcome<AnnotateInspectRequest> {
  parse(ANNOTATE_INSPECT_VERB, args)
}

pub(crate) fn parse_pin(args: serde_json::Value) -> Outcome<AnnotatePinRequest> {
  parse(ANNOTATE_PIN_VERB, args)
}

pub(crate) fn parse_pin_update(args: serde_json::Value) -> Outcome<AnnotatePinUpdateRequest> {
  parse(ANNOTATE_PIN_UPDATE_VERB, args)
}

pub(crate) fn parse_pin_delete(args: serde_json::Value) -> Outcome<AnnotatePinDeleteRequest> {
  parse(ANNOTATE_PIN_DELETE_VERB, args)
}

pub(crate) fn parse_clear(args: serde_json::Value) -> Outcome<AnnotateClearRequest> {
  parse_optional_object(ANNOTATE_CLEAR_VERB, args)
}

pub(crate) fn parse_submit(args: serde_json::Value) -> Outcome<AnnotateSubmitRequest> {
  parse_optional_object(ANNOTATE_SUBMIT_VERB, args)
}

pub(crate) fn parse_verify(args: serde_json::Value) -> Outcome<AnnotateVerifyRequest> {
  parse_optional_object(ANNOTATE_VERIFY_VERB, args)
}

/// Resolve the batch targeted by [`ANNOTATE_VERIFY_VERB`]: explicit `batch_id`
/// if provided, otherwise the most recently submitted batch in `store`.
pub(crate) fn resolve_batch_for_verify(store: &AnnotationStore, batch_id: Option<&str>) -> Outcome<AnnotationBatch> {
  match batch_id {
    Some(id) => store
      .get(id)
      .ok_or_else(|| format!("annotation batch '{id}' not found")),
    None => store
      .latest()
      .ok_or_else(|| "no annotation batches available to verify".to_owned()),
  }
}

/// Pure-CDP hover/point inspection at viewport CSS coordinates `(x, y)`.
pub(crate) async fn inspect(
  browser: &Browser,
  context: &str,
  args: serde_json::Value,
) -> Outcome<Option<PointInspectResult>> {
  let req = parse_inspect(args)?;
  let target = resolve_target_page(browser, context, req.page.as_deref()).await?;
  target
    .inspect_point_for_annotation(req.x, req.y)
    .await
    .map_err(|e| e.to_string())
}

/// Stage an annotation pin using pure-CDP target resolution and 3-tier provenance.
pub(crate) async fn pin(browser: &Browser, context: &str, args: serde_json::Value) -> Outcome<StagedPinView> {
  let req = parse_pin(args)?;
  let target = resolve_target_page(browser, context, req.page.as_deref()).await?;
  let options = req.options.unwrap_or_default();
  Box::pin(target.stage_annotation_pin(req.input, &options))
    .await
    .map_err(|e| e.to_string())
}

/// Apply an incremental [`ferridriver::annotate::PinPatch`] to a staged pin.
pub(crate) async fn pin_update(browser: &Browser, context: &str, args: serde_json::Value) -> Outcome<StagedPinView> {
  let req = parse_pin_update(args)?;
  let target = resolve_target_page(browser, context, req.page.as_deref()).await?;
  target
    .update_staged_annotation_pin(&req.pin_id, req.patch)
    .await
    .map_err(|e| e.to_string())
}

/// Delete a staged annotation pin by `pinId`.
pub(crate) async fn pin_delete(
  browser: &Browser,
  context: &str,
  args: serde_json::Value,
) -> Outcome<AnnotatePinDeleteResult> {
  let req = parse_pin_delete(args)?;
  let target = resolve_target_page(browser, context, req.page.as_deref()).await?;
  let deleted = target.delete_staged_annotation_pin(&req.pin_id).await;
  Ok(AnnotatePinDeleteResult { deleted })
}

/// Clear all staged annotation pins on the target page.
pub(crate) async fn clear(browser: &Browser, context: &str, args: serde_json::Value) -> Outcome<AnnotateClearResult> {
  let req = parse_clear(args)?;
  let target = resolve_target_page(browser, context, req.page.as_deref()).await?;
  target.clear_staged_annotations().await;
  Ok(AnnotateClearResult { cleared: true })
}

/// Finalize staged pins (when `pins` is omitted) or resolve and submit a
/// one-shot list of pins (when `pins` is supplied).
pub(crate) async fn submit(browser: &Browser, context: &str, args: serde_json::Value) -> Outcome<AnnotationBatch> {
  let req = parse_submit(args)?;
  let target = resolve_target_page(browser, context, req.page.as_deref()).await?;
  let options = req.options.unwrap_or_default();
  let result = match req.pins {
    Some(pins) => Box::pin(target.submit_annotations(pins, &options)).await,
    None => Box::pin(target.submit_staged_annotations(&options)).await,
  };
  result.map_err(|e| e.to_string())
}

/// Run Mode C closed-loop verification on a stored annotation batch.
pub(crate) async fn verify(browser: &Browser, context: &str, args: serde_json::Value) -> Outcome<VerifyReport> {
  let req = parse_verify(args)?;
  let target = resolve_target_page(browser, context, req.page.as_deref()).await?;
  let store = target.annotation_store().await;
  let batch = resolve_batch_for_verify(&store, req.batch_id.as_deref())?;
  let options = req.options.unwrap_or_default();
  Box::pin(target.verify_annotations(&batch, &options))
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
  use ferridriver::annotate::{AnnotationBatchState, AnnotationIntent, AnnotationKind};

  use super::*;

  fn sample_batch(id: &str) -> AnnotationBatch {
    AnnotationBatch {
      id: id.to_owned(),
      state: AnnotationBatchState::Pending,
      url: "https://example.com/".to_owned(),
      title: "Example".to_owned(),
      viewport_width: 1280.0,
      viewport_height: 720.0,
      device_pixel_ratio: 1.0,
      prompt: None,
      pins: Vec::new(),
      before_clean_path: None,
      annotated_image_path: None,
      before_clean_uri: None,
      annotated_image_uri: None,
      tampered: false,
      created_at_ms: 1_700_000_000_000,
      console_error_baseline: 0,
      page_error_baseline: 0,
      last_verification: None,
    }
  }

  #[test]
  fn parse_inspect_accepts_coordinates_and_rejects_missing_fields() {
    let req = parse_inspect(serde_json::json!({ "x": 120.5, "y": 240.25 })).unwrap();
    assert!((req.x - 120.5).abs() < f64::EPSILON);
    assert!((req.y - 240.25).abs() < f64::EPSILON);
    assert!(req.page.is_none());

    let targeted = parse_inspect(serde_json::json!({ "x": 1.0, "y": 2.0, "page": "T1" })).unwrap();
    assert_eq!(targeted.page.as_deref(), Some("T1"));

    let err = parse_inspect(serde_json::json!({ "x": 10.0 })).unwrap_err();
    assert!(err.contains("malformed annotate.inspect request"), "{err}");
  }

  #[test]
  fn parse_pin_decodes_plain_pin_input_and_optional_page_and_options() {
    let plain = parse_pin(serde_json::json!({
      "kind": "element",
      "intent": "layout",
      "note": "Align header CTA",
      "clientX": 412.5,
      "clientY": 88.25,
    }))
    .unwrap();
    assert_eq!(plain.input.kind, AnnotationKind::Element);
    assert_eq!(plain.input.intent, AnnotationIntent::Layout);
    assert_eq!(plain.input.note, "Align header CTA");
    assert_eq!(plain.input.client_x, Some(412.5));
    assert_eq!(plain.input.client_y, Some(88.25));
    assert!(plain.page.is_none());
    assert!(plain.options.is_none());

    let with_extras = parse_pin(serde_json::json!({
      "note": "Check button",
      "clientX": 10.0,
      "clientY": 20.0,
      "page": "P2",
      "options": { "resolveSources": false, "includeCausalContext": false },
    }))
    .unwrap();
    assert_eq!(with_extras.page.as_deref(), Some("P2"));
    let opts = with_extras.options.expect("options parsed");
    assert!(!opts.resolve_sources);
    assert!(!opts.include_causal_context);

    let bad_page = parse_pin(serde_json::json!({ "note": "x", "page": 42 })).unwrap_err();
    assert!(bad_page.contains("target id"), "{bad_page}");
  }

  #[test]
  fn parse_pin_update_and_delete_support_camel_and_snake_case() {
    let upd = parse_pin_update(serde_json::json!({
      "pinId": "pin_1",
      "patch": { "intent": "copy", "note": "Fix typo" },
    }))
    .unwrap();
    assert_eq!(upd.pin_id, "pin_1");
    assert_eq!(upd.patch.intent, Some(AnnotationIntent::Copy));
    assert_eq!(upd.patch.note.as_deref(), Some("Fix typo"));

    let upd_snake = parse_pin_update(serde_json::json!({
      "pin_id": "pin_2",
      "patch": { "note": "Updated" },
    }))
    .unwrap();
    assert_eq!(upd_snake.pin_id, "pin_2");

    let missing_patch = parse_pin_update(serde_json::json!({ "pinId": "pin_1" })).unwrap_err();
    assert!(
      missing_patch.contains("malformed annotate.pin_update request"),
      "{missing_patch}"
    );

    let del = parse_pin_delete(serde_json::json!({ "pinId": "pin_3" })).unwrap();
    assert_eq!(del.pin_id, "pin_3");

    let del_snake = parse_pin_delete(serde_json::json!({ "pin_id": "pin_4", "page": "T9" })).unwrap();
    assert_eq!(del_snake.pin_id, "pin_4");
    assert_eq!(del_snake.page.as_deref(), Some("T9"));

    let missing_id = parse_pin_delete(serde_json::json!({})).unwrap_err();
    assert!(
      missing_id.contains("malformed annotate.pin_delete request"),
      "{missing_id}"
    );
  }

  #[test]
  fn parse_clear_submit_and_verify_accept_empty_and_null_args() {
    assert!(parse_clear(serde_json::json!({})).unwrap().page.is_none());
    assert!(parse_clear(serde_json::Value::Null).unwrap().page.is_none());
    assert_eq!(
      parse_clear(serde_json::json!({ "page": "T1" }))
        .unwrap()
        .page
        .as_deref(),
      Some("T1")
    );

    let submit_default = parse_submit(serde_json::Value::Null).unwrap();
    assert!(submit_default.pins.is_none());
    assert!(submit_default.options.is_none());

    let submit_oneshot = parse_submit(serde_json::json!({
      "pins": [{ "clientX": 5.0, "clientY": 6.0, "note": "One-shot" }],
      "options": { "prompt": "Review hero", "resolveSources": false },
    }))
    .unwrap();
    assert_eq!(submit_oneshot.pins.as_ref().map(Vec::len), Some(1));
    assert_eq!(
      submit_oneshot.options.as_ref().and_then(|o| o.prompt.as_deref()),
      Some("Review hero")
    );

    let verify_default = parse_verify(serde_json::Value::Null).unwrap();
    assert!(verify_default.batch_id.is_none());
    assert!(verify_default.options.is_none());

    let verify_camel = parse_verify(serde_json::json!({
      "batchId": "ann_02",
      "options": { "checkMobileOverflow": true, "graduate": true },
    }))
    .unwrap();
    assert_eq!(verify_camel.batch_id.as_deref(), Some("ann_02"));
    let v_opts = verify_camel.options.expect("verify options");
    assert!(v_opts.check_mobile_overflow);
    assert!(v_opts.graduate);

    let verify_snake = parse_verify(serde_json::json!({ "batch_id": "ann_03" })).unwrap();
    assert_eq!(verify_snake.batch_id.as_deref(), Some("ann_03"));
  }

  #[test]
  fn resolve_batch_for_verify_handles_empty_unknown_and_latest_batches() {
    let store = AnnotationStore::new();

    let empty_err = resolve_batch_for_verify(&store, None).unwrap_err();
    assert!(empty_err.contains("no annotation batches"), "{empty_err}");

    let unknown_empty = resolve_batch_for_verify(&store, Some("ann_99")).unwrap_err();
    assert!(
      unknown_empty.contains("ann_99") && unknown_empty.contains("not found"),
      "{unknown_empty}"
    );

    store.push_batch(sample_batch("ann_01"));
    store.push_batch(sample_batch("ann_02"));

    let unknown = resolve_batch_for_verify(&store, Some("ann_missing")).unwrap_err();
    assert!(
      unknown.contains("ann_missing") && unknown.contains("not found"),
      "{unknown}"
    );

    let explicit = resolve_batch_for_verify(&store, Some("ann_01")).unwrap();
    assert_eq!(explicit.id, "ann_01");

    let latest = resolve_batch_for_verify(&store, None).unwrap();
    assert_eq!(latest.id, "ann_02");
  }
}
