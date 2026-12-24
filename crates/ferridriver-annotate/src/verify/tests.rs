use super::edits::{MAX_REPORTED_VALUE_CHARS, check_edits, same_css_value};
use super::errors::is_ignorable_favicon_error;
use super::graduate::generate_graduated_check;
use super::guardrails::is_contrast_failed;
use super::judge::{asks_for_removal, compute_geometry_delta, compute_style_deltas};
use super::locate::{is_positional, same_document_url, test_id_selector};
use crate::flow::{Flow, FlowStep};
use crate::resolver::compute_wcag_contrast_ratio;
use crate::types::{
  Annotation, AnnotationBatch, EditCheck, GuardrailKind, GuardrailReport, PinEdit, PinTarget, PinVerifyResult,
  PinVerifyStatus, StyleDelta, ViewportRect,
};

use crate::types::{AnnotationBatchState, AnnotationIntent, AnnotationKind};
use ferridriver_codegen::{Action, ClickOptions, RecordedAction};

fn sample_batch() -> AnnotationBatch {
  AnnotationBatch {
    id: "ann_01".to_string(),
    state: AnnotationBatchState::Pending,
    url: "http://localhost:3000/checkout".to_string(),
    title: "Checkout".to_string(),
    viewport_width: 1280.0,
    viewport_height: 720.0,
    device_pixel_ratio: 2.0,
    prompt: None,
    pins: vec![Annotation {
      id: "pin_1".to_string(),
      number: 1,
      kind: AnnotationKind::Element,
      intent: AnnotationIntent::Layout,
      note: "Increase button padding".to_string(),
      trusted_human_input: true,
      author: None,
      target: PinTarget {
        interactive_locator: Some("button[data-testid=\"pay-now\"]".to_string()),
        exact_selector: Some("#checkout-footer > button.primary".to_string()),
        tag: "button".to_string(),
        test_id: Some("pay-now".to_string()),
        rect: ViewportRect {
          x: 100.0,
          y: 200.0,
          width: 120.0,
          height: 36.0,
        },
        ..PinTarget::default()
      },
      source: None,
      css: None,
      causal: None,
      flow: Some(Box::new(Flow {
        url: "http://localhost:3000/checkout".to_string(),
        steps: vec![FlowStep {
          number: 1,
          action: RecordedAction::on_first_page(Action::Click {
            selector: "#open-summary".to_string(),
            locator: "locator('#open-summary')".to_string(),
            options: ClickOptions::default(),
          }),
          at_ms: 0,
          note: None,
          image_uri: None,
          after: None,
        }],
        ..Flow::default()
      })),
      page_url: None,
      drop_crop_artifact: None,
      before_clean_path: None,
      baseline: None,
      related: Vec::new(),
      edits: Vec::new(),
      proposed_image_uri: None,
      strokes: Vec::new(),
      status: crate::types::PinStatus::Open,
      thread: Vec::new(),
      created_at_ms: 1_700_000_000_000,
    }],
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
fn guardrail_report_passed_semantics() {
  let clean = GuardrailReport::default();
  assert!(clean.passed());

  let mut with_overflow = clean.clone();
  with_overflow.horizontal_overflow = true;
  assert!(!with_overflow.passed());

  let mut with_console_err = clean.clone();
  with_console_err.post_settle_console_errors = 1;
  assert!(!with_console_err.passed());

  let mut with_mobile_ok = clean.clone();
  with_mobile_ok.mobile_horizontal_overflow = Some(false);
  assert!(with_mobile_ok.passed());

  let mut with_mobile_fail = clean;
  with_mobile_fail.mobile_horizontal_overflow = Some(true);
  assert!(!with_mobile_fail.passed());
}

#[test]
fn geometry_and_style_deltas_are_factual() {
  let before = ViewportRect {
    x: 10.0,
    y: 20.0,
    width: 100.0,
    height: 40.0,
  };
  let after = ViewportRect {
    x: 14.0,
    y: 18.0,
    width: 124.0,
    height: 48.0,
  };
  let delta = compute_geometry_delta(before, after);
  assert!((delta.dx - 4.0).abs() < f64::EPSILON);
  assert!((delta.dy - (-2.0)).abs() < f64::EPSILON);
  assert!((delta.dw - 24.0).abs() < f64::EPSILON);
  assert!((delta.dh - 8.0).abs() < f64::EPSILON);

  let before_styles = vec![
    ("padding".to_string(), "8px 12px".to_string()),
    ("color".to_string(), "rgb(15, 23, 42)".to_string()),
  ];
  let after_styles = vec![
    ("padding".to_string(), "12px 20px".to_string()),
    ("color".to_string(), "rgb(15, 23, 42)".to_string()),
  ];
  let style_deltas = compute_style_deltas(&before_styles, &after_styles);
  assert_eq!(
    style_deltas,
    vec![StyleDelta {
      property: "padding".to_string(),
      before: "8px 12px".to_string(),
      after: "12px 20px".to_string(),
    }]
  );
}

#[test]
fn wcag_contrast_ratio_calculation() {
  let white = ["rgb(255, 255, 255)".to_string()];
  let black_on_white = compute_wcag_contrast_ratio("rgb(0, 0, 0)", &white);
  assert!(black_on_white.is_some_and(|r| (r - 21.0).abs() < 0.05));
  assert!(!is_contrast_failed(true, black_on_white, 14.0, 400));

  let low = compute_wcag_contrast_ratio("rgb(180, 180, 180)", &white);
  assert!(low.is_some_and(|r| r < 3.0));
  assert!(is_contrast_failed(true, low, 14.0, 400));
  assert!(!is_contrast_failed(false, low, 14.0, 400));
}

#[test]
fn graduated_check_includes_setup_locator_and_invariants() {
  let batch = sample_batch();
  let results = vec![PinVerifyResult {
    pin_id: "pin_1".to_string(),
    number: 1,
    status: PinVerifyStatus::Verified,
    relocated: true,
    changed: Some(true),
    healthy: true,
    matched_by: Some("exact_selector".to_string()),
    geometry_delta: None,
    style_deltas: Vec::new(),
    pixel_diff_percent: Some(8.5),
    edits: Vec::new(),
    related: Vec::new(),
    replay: None,
    guardrails: GuardrailReport::default(),
  }];

  let graduated = generate_graduated_check(&batch, &results);
  assert!(
    graduated
      .script
      .contains("await page.goto(\"http://localhost:3000/checkout\");")
  );
  assert!(
    graduated
      .script
      .contains("await page.locator('#open-summary').click();")
  );
  assert!(
    graduated
      .script
      .contains("page.locator(\"button[data-testid=\\\"pay-now\\\"]\")")
  );
  assert!(graduated.script.contains("await expect(pin1).toBeVisible();"));
  assert!(graduated.script.contains("expect(hasHorizontalOverflow).toBe(false);"));
  assert!(graduated.script.contains("expect(consoleErrors).toHaveLength(0);"));

  assert!(
    graduated
      .bdd
      .contains("Given I navigate to \"http://localhost:3000/checkout\"")
  );
  assert!(graduated.bdd.contains("When I click \"#open-summary\""));
  assert!(
    graduated
      .bdd
      .contains("Then \"button[data-testid=\\\"pay-now\\\"]\" should be visible")
  );
}

#[test]
fn favicon_404_console_errors_are_ignored_while_real_errors_remain() {
  assert!(is_ignorable_favicon_error(
    "Failed to load resource: the server responded with a status of 404 (Not Found)",
    "http://localhost:3000/favicon.ico",
  ));
  assert!(is_ignorable_favicon_error(
    "Failed to load resource: net::ERR_ABORTED",
    "https://example.com/favicon.ico?v=1",
  ));
  assert!(is_ignorable_favicon_error(
    "GET http://localhost:3000/favicon.ico 404 (Not Found)",
    "",
  ));

  // Real 404s on API or page assets must NOT be ignored.
  assert!(!is_ignorable_favicon_error(
    "Failed to load resource: the server responded with a status of 404 (Not Found)",
    "http://localhost:3000/api/checkout",
  ));
  // Non-network JS errors mentioning unrelated scripts must NOT be ignored.
  assert!(!is_ignorable_favicon_error(
    "Uncaught TypeError: Cannot read properties of undefined",
    "http://localhost:3000/app.js",
  ));
}

fn pin_noted(note: &str) -> Annotation {
  let mut pin = sample_batch().pins.remove(0);
  pin.note = note.to_string();
  pin.target.inner_text = Some("Pay now".to_string());
  pin
}

#[test]
fn only_a_note_about_the_element_itself_asks_for_removal() {
  for note in [
    "remove this",
    "Delete it.",
    "please remove the Pay button",
    "drop",
    "Remove this entire button",
  ] {
    assert!(asks_for_removal(&pin_noted(note)), "{note}");
  }
  for note in [
    "remove the button border",
    "don't remove this",
    "bigger, then remove it",
    "remove padding",
    "",
  ] {
    assert!(!asks_for_removal(&pin_noted(note)), "{note}");
  }
}

#[test]
fn positional_selectors_are_the_ones_a_sibling_can_take_over() {
  for selector in ["ul > li:nth-of-type(2)", "main > button", "#list > li", "p"] {
    assert!(is_positional(selector), "{selector}");
  }
  for selector in [
    "#pay",
    "main > #pay",
    "[data-testid=\"a > b\"]",
    "role=button[name=\"Pay now\"]",
  ] {
    assert!(!is_positional(selector), "{selector}");
  }
}

#[test]
fn test_id_selector_uses_the_attribute_the_id_came_from() {
  let target = |html: &str| PinTarget {
    test_id: Some("save \"x\"".to_string()),
    outer_html: Some(html.to_string()),
    ..PinTarget::default()
  };
  assert_eq!(
    test_id_selector(&target("<button class=\"b\" data-cy=\"save &quot;x&quot;\">")).as_deref(),
    Some("[data-cy=\"save \\\"x\\\"\"]")
  );
  assert_eq!(
    test_id_selector(&target("")).as_deref(),
    Some("[data-testid=\"save \\\"x\\\"\"]")
  );
}

#[test]
fn documents_differ_by_url_and_client_side_route() {
  assert!(same_document_url("https://a.test/x#top", "https://a.test/x"));
  assert!(!same_document_url("https://a.test/#/cart", "https://a.test/#/home"));
  assert!(!same_document_url("https://a.test/x?id=1", "https://a.test/x?id=2"));
}

#[test]
fn graduated_check_enters_frames_and_never_asserts_an_unwanted_removal() {
  let mut batch = sample_batch();
  batch.pins[0].note = "bigger\u{2028}alert(1)".to_string();
  batch.pins[0].target.frame_path = vec!["#checkout".to_string()];
  let mut region = batch.pins[0].clone();
  region.id = "pin_2".to_string();
  region.number = 2;
  region.kind = AnnotationKind::Region;
  region.target = PinTarget {
    tag: "region".to_string(),
    ..PinTarget::default()
  };
  batch.pins.push(region);
  let removed = PinVerifyResult {
    pin_id: "pin_1".to_string(),
    number: 1,
    status: PinVerifyStatus::Removed,
    relocated: false,
    changed: Some(true),
    healthy: true,
    matched_by: None,
    geometry_delta: None,
    style_deltas: Vec::new(),
    pixel_diff_percent: None,
    edits: Vec::new(),
    related: Vec::new(),
    replay: None,
    guardrails: GuardrailReport::default(),
  };
  let check = generate_graduated_check(&batch, &[removed]);
  assert!(check.script.contains("page.frameLocator(\"#checkout\").locator("));
  assert!(check.script.contains("await expect(pin1).toBeVisible();"));
  assert!(!check.script.contains("pin2 ="));
  assert!(!check.script.contains('\u{2028}'));
  assert!(check.bdd.contains("#checkout >> internal:control=enter-frame >> "));
}

#[test]
fn a_preexisting_problem_passes_until_another_joins_it() {
  let mut report = GuardrailReport {
    contrast_failed: true,
    preexisting: vec![GuardrailKind::ContrastFailed],
    ..GuardrailReport::default()
  };
  assert!(report.passed());
  report.element_clipped = true;
  assert!(!report.passed());
}

#[test]
fn css_values_match_across_notations_but_never_the_old_value() {
  let same = same_css_value;
  assert!(same("padding", "4px 8px", "8px 12px", "8.4px 12px"));
  assert!(!same("padding", "4px 8px", "8px 12px", "8px 12px 8px"));
  assert!(!same("border-top-width", "0px", "1px", "0px"));
  assert!(!same("letter-spacing", "0px", "0.5px", "0.1px"));
  assert!(same(
    "color",
    "rgb(0, 0, 0)",
    "rgb(21, 93, 252)",
    "oklch(0.546 0.245 262.881)"
  ));
  assert!(same("color", "rgb(0, 0, 0)", "#155DFC", "rgb(21, 93, 252)"));
  assert!(!same("color", "rgb(20, 20, 20)", "rgb(21, 21, 21)", "rgb(20, 20, 20)"));
  assert!(same("background-color", "red", "transparent", "rgba(0, 0, 0, 0)"));
  assert!(same("font-weight", "400", "bold", "700"));
  assert!(same("font-weight", "700", "400", "normal"));
  assert!(!same("font-weight", "400", "700", "600"));
  assert!(same("opacity", "1", "0.3", "0.30000001"));
  assert!(same(
    "box-shadow",
    "none",
    "rgb(0, 0, 0) 0px 2px 4px 0px",
    "rgba(0, 0, 0, 1) 0px 2.5px 4px 0px"
  ));
  assert!(same("display", "block", "flex", " Flex "));
  assert!(!same("display", "block", "flex", ""));
}

#[test]
fn unmet_edits_name_wanted_and_actual_without_repeating_page_sized_values() {
  let edits = [
    PinEdit {
      property: "background-image".to_string(),
      before: "none".to_string(),
      after: "url(a.png)".to_string(),
    },
    PinEdit {
      property: "text".to_string(),
      before: "Pay".to_string(),
      after: "Pay\n now".to_string(),
    },
  ];
  let actual = [
    ("u".repeat(1_000_000), String::new()),
    ("now".to_string(), "Pay now".to_string()),
  ];
  let checks = check_edits(&edits, &actual);
  assert!(!checks[0].met && checks[0].actual.chars().count() == MAX_REPORTED_VALUE_CHARS + 1);
  assert!(checks[1].met);
  assert_eq!(checks[1].wanted, "Pay now");
  assert!(check_edits(&edits, &[]).iter().all(|check| !check.met));
}

#[test]
fn graduated_check_asserts_the_edits() {
  let mut batch = sample_batch();
  batch.pins[0].target.inner_text = Some("Pay now".to_string());
  batch.pins[0].edits = vec![
    PinEdit {
      property: "color".to_string(),
      before: "rgb(0, 0, 0)".to_string(),
      after: "rgb(21, 93, 252)".to_string(),
    },
    PinEdit {
      property: "text".to_string(),
      before: "Pay".to_string(),
      after: "Buy".to_string(),
    },
  ];
  let mut check = generate_graduated_check(&batch, &[]);
  assert!(
    check
      .script
      .contains(r#"await expect(pin1).toHaveCSS("color", "rgb(21, 93, 252)");"#)
  );
  assert!(check.script.contains(r#"await expect(pin1).toContainText("Buy");"#));
  assert!(
    check
      .bdd
      .contains(r#"should have CSS "color" with value "rgb(21, 93, 252)""#)
  );

  // The source spells the color its own way, and that is what the check will read.
  let result = PinVerifyResult {
    pin_id: "pin_1".to_string(),
    number: 1,
    status: PinVerifyStatus::Verified,
    relocated: true,
    changed: Some(true),
    healthy: true,
    matched_by: None,
    geometry_delta: None,
    style_deltas: Vec::new(),
    pixel_diff_percent: None,
    edits: vec![EditCheck {
      property: "color".to_string(),
      wanted: "rgb(21, 93, 252)".to_string(),
      actual: "oklch(0.546 0.245 262.881)".to_string(),
      met: true,
    }],
    related: Vec::new(),
    replay: None,
    guardrails: GuardrailReport::default(),
  };
  batch.pins[0].target.inner_text = Some("Pay".to_string());
  check = generate_graduated_check(&batch, &[result]);
  assert!(
    check
      .script
      .contains(r#"toHaveCSS("color", "oklch(0.546 0.245 262.881)")"#)
  );
  assert!(check.script.contains(r#"await expect(pin1).toHaveText("Buy");"#));
}
