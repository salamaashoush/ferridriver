//! A regression test out of a batch that passed.

use std::fmt::Write as _;

use ferridriver_codegen::emitter::{CodeEmitter as _, GherkinEmitter, TypeScriptPlainEmitter};

use super::edits::TEXT_EDIT;
use super::judge::asks_for_removal;
use super::locate::{non_blank, pin_page_url, same_document_url, test_id_selector};
use crate::flow::FlowStep;
use crate::types::{Annotation, AnnotationBatch, GraduatedCheck, PinEdit, PinTarget, PinVerifyResult, PinVerifyStatus};

/// Generate a runnable `ferridriver-script` JS regression check and equivalent
/// Gherkin BDD snippet from an annotation batch and its verification results.
#[must_use]
pub fn generate_graduated_check(batch: &AnnotationBatch, results: &[PinVerifyResult]) -> GraduatedCheck {
  let mut script = String::new();
  let _ = writeln!(script, "// Graduated visual check for annotation batch {}", batch.id);
  let _ = writeln!(script, "const consoleErrors = [];");
  let _ = writeln!(script, "const pageErrors = [];");
  let _ = writeln!(
    script,
    "page.on('console', (msg) => {{ if (msg.type() === 'error') consoleErrors.push(msg.text()); }});"
  );
  let _ = writeln!(script, "page.on('pageerror', (err) => pageErrors.push(String(err)));");
  let _ = writeln!(script, "await page.goto({});", quote_js(&batch.url));

  let mut bdd = String::new();
  let scenario_title = if batch.title.trim().is_empty() {
    batch.url.as_str()
  } else {
    batch.title.as_str()
  };
  let _ = writeln!(
    bdd,
    "Feature: Visual regression checks ({})",
    sanitize_inline(&batch.id)
  );
  let _ = writeln!(
    bdd,
    "  Scenario: Verify annotated UI on {}",
    sanitize_inline(scenario_title)
  );
  let _ = writeln!(bdd, "    Given I navigate to {}", quote_gherkin(&batch.url));

  let mut done: Option<&[FlowStep]> = None;

  for pin in &batch.pins {
    let result = results.iter().find(|r| r.pin_id == pin.id);
    let pin_status = result.map_or(PinVerifyStatus::Verified, |r| r.status);
    let note_summary = sanitize_inline(&pin.note);
    let on_page = pin_page_url(pin).is_none_or(|url| same_document_url(url, &batch.url));
    let locator = preferred_graduated_locator(&pin.target).filter(|_| on_page);

    let _ = writeln!(script);
    let _ = writeln!(script, "// Pin #{}: {note_summary}", pin.number);

    let steps = pin.flow.as_deref().map_or(&[][..], |flow| flow.steps.as_slice());
    if !steps.is_empty() && done != Some(steps) {
      let (typescript, gherkin) = (TypeScriptPlainEmitter, GherkinEmitter::new());
      for step in steps {
        script.push_str(&typescript.action(&step.action));
        bdd.push_str(&gherkin.action(&step.action));
      }
      done = Some(steps);
    }

    let Some(locator) = locator else {
      let _ = writeln!(script, "// No element on this page to assert on.");
      continue;
    };
    let pin_var = format!("pin{}", pin.number);
    let _ = write!(script, "const {pin_var} = page");
    for frame in &pin.target.frame_path {
      let _ = write!(script, ".frameLocator({})", quote_js(frame));
    }
    let _ = writeln!(script, ".locator({});", quote_js(&locator));
    let locator = pin.target.frame_path.iter().rfold(locator, |inner, frame| {
      format!("{frame} >> internal:control=enter-frame >> {inner}")
    });
    if pin_status == PinVerifyStatus::Removed && asks_for_removal(pin) {
      let _ = writeln!(script, "await expect({pin_var}).not.toBeVisible();");
      let _ = writeln!(bdd, "    Then {} should not be visible", quote_gherkin(&locator));
    } else {
      let _ = writeln!(script, "await expect({pin_var}).toBeVisible();");
      let _ = writeln!(
        script,
        "const {pin_var}Clipped = await {pin_var}.evaluate((el) => {{ const cs = getComputedStyle(el); return (el.clientWidth > 0 && el.scrollWidth > el.clientWidth + 1 && (cs.overflowX === 'hidden' || cs.overflowX === 'clip')) || (el.clientHeight > 0 && el.scrollHeight > el.clientHeight + 1 && (cs.overflowY === 'hidden' || cs.overflowY === 'clip')); }});"
      );
      let _ = writeln!(script, "expect({pin_var}Clipped).toBe(false);");
      let _ = writeln!(bdd, "    Then {} should be visible", quote_gherkin(&locator));
      let checks = result.map_or(&[][..], |r| r.edits.as_slice());
      for (index, edit) in pin.edits.iter().enumerate() {
        // The browser may spell the value the source produces differently than the one tried live.
        let value = checks
          .get(index)
          .filter(|check| check.met && !check.actual.ends_with('\u{2026}'))
          .map_or(edit.after.as_str(), |check| check.actual.as_str());
        write_edit_assertion(&mut script, &mut bdd, &pin_var, &locator, pin, edit, value);
      }
    }
  }

  let _ = writeln!(script);
  let _ = writeln!(
    script,
    "const hasHorizontalOverflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 1);"
  );
  let _ = writeln!(script, "expect(hasHorizontalOverflow).toBe(false);");
  let _ = writeln!(script, "expect(consoleErrors).toHaveLength(0);");
  let _ = writeln!(script, "expect(pageErrors).toHaveLength(0);");

  let _ = writeln!(
    bdd,
    "    # Invariants: zero horizontal overflow and zero console/page errors"
  );

  GraduatedCheck { script, bdd }
}

fn write_edit_assertion(
  script: &mut String,
  bdd: &mut String,
  pin_var: &str,
  locator: &str,
  pin: &Annotation,
  edit: &PinEdit,
  value: &str,
) {
  let locator = quote_gherkin(locator);
  if edit.property != TEXT_EDIT {
    let property = &edit.property;
    let _ = writeln!(
      script,
      "await expect({pin_var}).toHaveCSS({}, {});",
      quote_js(property),
      quote_js(value)
    );
    let _ = writeln!(
      bdd,
      "    And {locator} should have CSS {} with value {}",
      quote_gherkin(property),
      quote_gherkin(value)
    );
    return;
  }
  let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
  // The element's own text is all of it unless it had children contributing more.
  let whole = pin
    .target
    .inner_text
    .as_deref()
    .is_none_or(|text| words(text) == words(&edit.before));
  let (method, step) = if whole {
    ("toHaveText", "should have text")
  } else {
    ("toContainText", "should contain text")
  };
  let _ = writeln!(script, "await expect({pin_var}).{method}({});", quote_js(value));
  let _ = writeln!(bdd, "    And {locator} {step} {}", quote_gherkin(value));
}

fn preferred_graduated_locator(target: &PinTarget) -> Option<String> {
  non_blank(target.interactive_locator.as_deref())
    .or_else(|| non_blank(target.exact_selector.as_deref()))
    .map(str::to_owned)
    .or_else(|| test_id_selector(target))
}

pub(super) fn quote_js(raw: &str) -> String {
  serde_json::to_string(raw).unwrap_or_else(|_| "\"\"".to_string())
}

fn quote_gherkin(raw: &str) -> String {
  let mut out = String::with_capacity(raw.len() + 2);
  out.push('"');
  for ch in raw.chars() {
    match ch {
      '\\' | '"' => {
        out.push('\\');
        out.push(ch);
      },
      '\n' | '\r' => out.push(' '),
      _ => out.push(ch),
    }
  }
  out.push('"');
  out
}

fn sanitize_inline(raw: &str) -> String {
  raw
    .chars()
    .map(|ch| match ch {
      '\n' | '\r' | '\u{2028}' | '\u{2029}' => ' ',
      _ => ch,
    })
    .collect()
}
