use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::capture::{Capture, ViewportMetrics};
use super::staged::{StagedPinEntry, split_untouched_drafts};
use super::submit::{create_batch_dir, write_batch_images};
use super::{AnnotationHub, MAX_STAGED_PINS};
use crate::flow::FlowEdit;
use crate::store::AnnotationStore;
use crate::types::{
  Annotation, AnnotationHubEvent, AnnotationKind, PinInput, PinPatch, PinStatus, PinTarget, VerifyReport,
};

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
