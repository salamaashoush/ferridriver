//! Page web-first matchers — url, title, and accessibility. Snapshot/screenshot/aria matchers live in
//! `ferridriver-test` because they need the test-runner's snapshot directory
//! + image pipeline.

use std::borrow::Borrow;
use std::fmt::Write as _;
use std::sync::Arc;

use ferridriver::Page;
use ferridriver::accessibility::{AccessibilityOptions, AccessibilityReport};
use ferridriver::expect::ExpectParams;

use crate::AssertionFailure;
use crate::builder::{AsSubject, Expect};
use crate::value::StringOrRegex;
use crate::web::{Printed, Receiver, WebAssert, expected_text};

pub(crate) const MAX_DISPLAYED_RULES: usize = 5;
pub(crate) const MAX_DISPLAYED_SELECTORS: usize = 3;

impl<P: AsSubject<Page>> Expect<P> {
  async fn page_text(
    &self,
    method: &'static str,
    expression: &str,
    expected: StringOrRegex,
    substring: bool,
    normalize: bool,
    ignore_case: Option<bool>,
  ) -> Result<(), AssertionFailure> {
    let mut params = ExpectParams::new(expression, self.is_not);
    params.expected_text = Some(vec![expected_text(&expected, substring, normalize, ignore_case)]);
    WebAssert {
      method,
      receiver: Receiver::Page(self.subject.as_subject()),
      params,
      printed: Printed::Text { expected, substring },
      timeout: self.timeout,
      is_soft: self.is_soft,
      message: self.message.as_deref(),
      location: self.location,
    }
    .run()
    .await
  }

  /// Playwright: `toHaveTitle(titleOrRegExp, options?)`. The title is
  /// compared with its whitespace normalized.
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when the page title, whitespace-normalized, does not match
  /// `expected` by the timeout; see [the failure rules](Expect#failures).
  pub async fn to_have_title(&self, expected: impl Into<StringOrRegex>) -> Result<(), AssertionFailure> {
    self
      .page_text("toHaveTitle", "to.have.title", expected.into(), false, true, None)
      .await
  }

  /// ferridriver-only: the title contains `expected`.
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when the page title, whitespace-normalized, does not contain
  /// `expected` by the timeout; see [the failure rules](Expect#failures).
  pub async fn to_contain_title(&self, expected: &str) -> Result<(), AssertionFailure> {
    self
      .page_text("toContainTitle", "to.have.title", expected.into(), true, true, None)
      .await
  }

  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when the page URL does not match `expected` by the timeout;
  /// see [the failure rules](Expect#failures).
  pub async fn to_have_url(&self, expected: impl Into<StringOrRegex>) -> Result<(), AssertionFailure> {
    self.to_have_url_with(expected, false).await
  }

  /// Playwright: `toHaveURL(urlOrRegExp, options?: { ignoreCase?, timeout? })`.
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when the page URL does not match `expected`
  /// (case-insensitively when `ignore_case`) by the timeout; see [the failure
  /// rules](Expect#failures).
  pub async fn to_have_url_with(
    &self,
    expected: impl Into<StringOrRegex>,
    ignore_case: bool,
  ) -> Result<(), AssertionFailure> {
    self
      .page_text(
        "toHaveURL",
        "to.have.url",
        expected.into(),
        false,
        false,
        ignore_case.then_some(true),
      )
      .await
  }

  /// ferridriver-only: the URL contains `expected`.
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when the page URL does not contain `expected` by the timeout;
  /// see [the failure rules](Expect#failures).
  pub async fn to_contain_url(&self, expected: &str) -> Result<(), AssertionFailure> {
    self
      .page_text("toContainURL", "to.have.url", expected.into(), true, false, None)
      .await
  }
}

impl<P: Borrow<Arc<Page>>> Expect<P> {
  pub(crate) fn finish_page_audit(&self, result: Result<(), AssertionFailure>) -> Result<(), AssertionFailure> {
    result.or_else(|mut failure| {
      if let Some(prefix) = &self.message {
        failure.message = format!("{prefix}: {}", failure.message);
      }
      crate::soft::absorb(failure.with_soft(self.is_soft))
    })
  }

  /// Assert that the page has zero axe-core accessibility violations.
  ///
  /// Supports `.not()` (asserts at least one violation exists) and `.soft()`.
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when `check_accessibility` fails or when
  /// the violation count disagrees with the expectation (inverted under `.not()`).
  pub async fn to_be_accessible(&self) -> Result<(), AssertionFailure> {
    self.to_be_accessible_with(AccessibilityOptions::default()).await
  }

  /// Assert that the page has zero axe-core accessibility violations under the
  /// provided [`AccessibilityOptions`].
  ///
  /// Supports `.not()` and `.soft()`.
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when `check_accessibility` fails or when
  /// the violation count disagrees with the expectation (inverted under `.not()`).
  pub async fn to_be_accessible_with(&self, options: AccessibilityOptions) -> Result<(), AssertionFailure> {
    let page = self.subject.borrow();
    let span = page
      .begin_expect_trace("toBeAccessible", serde_json::json!({ "isNot": self.is_not }))
      .await;
    let outcome = match page.check_accessibility().options(options).await {
      Ok(report) => evaluate_accessibility(&report, self.is_not),
      Err(err) => Err(audit_error_failure("toBeAccessible", self.is_not, &err)),
    };
    if let Some(span) = span {
      page
        .finish_expect_trace(span, outcome.as_ref().err().map(|e| e.message.clone()))
        .await;
    }
    self.finish_page_audit(outcome)
  }
}

pub(crate) fn audit_error_failure(method: &str, is_not: bool, err: &dyn std::fmt::Display) -> AssertionFailure {
  let not = if is_not { ".not" } else { "" };
  AssertionFailure::new(
    format!("expect(page){not}.{method}() failed"),
    Some(format!("Error: {err}")),
  )
}

pub(crate) fn fmt_score(score: Option<u8>) -> String {
  score.map_or_else(|| "N/A".to_owned(), |s| format!("{s}/100"))
}

fn evaluate_accessibility(report: &AccessibilityReport, is_not: bool) -> Result<(), AssertionFailure> {
  let raw_pass = report.violations.is_empty();
  let pass = if is_not { !raw_pass } else { raw_pass };
  if pass {
    return Ok(());
  }

  let not = if is_not { ".not" } else { "" };
  let header = format!("expect(page){not}.toBeAccessible() failed");
  let score = fmt_score(report.lighthouse_score());
  let mut detail = String::new();

  if is_not {
    let _ = writeln!(detail, "Expected: at least 1 accessibility violation");
    let _ = write!(
      detail,
      "Received: 0 violations (Lighthouse score: {score}, {} rule(s) passed)",
      report.passes.len()
    );
  } else {
    let node_count = report.violation_count();
    let rule_count = report.violations.len();
    let _ = writeln!(detail, "Expected: 0 accessibility violations");
    let _ = writeln!(
      detail,
      "Received: {node_count} violation(s) across {rule_count} rule(s) (Lighthouse score: {score})"
    );
    detail.push_str("Top violations:");
    let ordered = report.violations_by_impact();
    for rule in ordered.iter().take(MAX_DISPLAYED_RULES) {
      let impact = rule.impact.as_deref().unwrap_or("unknown");
      let _ = write!(
        detail,
        "\n  - [{impact}] {}: {} ({} node(s))",
        rule.id,
        rule.help,
        rule.nodes.len()
      );
      let selectors: Vec<String> = rule
        .nodes
        .iter()
        .take(MAX_DISPLAYED_SELECTORS)
        .map(|node| {
          if node.target.is_empty() {
            "<unknown>".to_owned()
          } else {
            node.target.join(" | ")
          }
        })
        .collect();
      if !selectors.is_empty() {
        let extra = rule.nodes.len().saturating_sub(selectors.len());
        let _ = write!(detail, "\n    Selectors: {}", selectors.join(", "));
        if extra > 0 {
          let _ = write!(detail, " (+{extra} more)");
        }
      }
    }
    if ordered.len() > MAX_DISPLAYED_RULES {
      let remaining = ordered.len() - MAX_DISPLAYED_RULES;
      let _ = write!(detail, "\n  ... and {remaining} more rule(s)");
    }
  }

  Err(AssertionFailure::new(header, Some(detail)))
}

#[cfg(test)]
pub(crate) mod tests {
  use super::*;
  use ferridriver::accessibility::{AccessibilityNode, AccessibilityRule};

  pub(crate) fn sample_a11y_violation_report() -> AccessibilityReport {
    AccessibilityReport {
      violations: vec![
        AccessibilityRule {
          id: "color-contrast".into(),
          impact: Some("serious".into()),
          help: "Elements must meet minimum color contrast ratio thresholds".into(),
          help_url: "https://dequeuniversity.com/rules/axe/4.12/color-contrast".into(),
          tags: vec!["wcag2aa".into()],
          nodes: vec![AccessibilityNode {
            target: vec!["p.muted".into()],
            html: "<p class=\"muted\">Low contrast</p>".into(),
            failure_summary: "Fix contrast".into(),
          }],
        },
        AccessibilityRule {
          id: "image-alt".into(),
          impact: Some("critical".into()),
          help: "Images must have alternate text".into(),
          help_url: "https://dequeuniversity.com/rules/axe/4.12/image-alt".into(),
          tags: vec!["wcag2a".into()],
          nodes: vec![
            AccessibilityNode {
              target: vec!["img.hero".into()],
              html: "<img class=\"hero\">".into(),
              failure_summary: "Missing alt".into(),
            },
            AccessibilityNode {
              target: vec!["img.logo".into()],
              html: "<img class=\"logo\">".into(),
              failure_summary: "Missing alt".into(),
            },
          ],
        },
      ],
      passes: vec![AccessibilityRule {
        id: "document-title".into(),
        impact: None,
        help: "Documents must have <title> element".into(),
        help_url: String::new(),
        tags: Vec::new(),
        nodes: Vec::new(),
      }],
      engine: "axe-core/4.12.0".into(),
      ..Default::default()
    }
  }

  #[test]
  fn accessibility_matcher_passes_fails_and_negates() {
    let clean = AccessibilityReport {
      passes: vec![AccessibilityRule {
        id: "document-title".into(),
        impact: None,
        help: "Title".into(),
        help_url: String::new(),
        tags: Vec::new(),
        nodes: Vec::new(),
      }],
      ..Default::default()
    };
    assert!(evaluate_accessibility(&clean, false).is_ok());

    let negated_fail = evaluate_accessibility(&clean, true).unwrap_err();
    assert!(
      negated_fail
        .message
        .contains("expect(page).not.toBeAccessible() failed")
    );
    let detail = negated_fail.diff.unwrap_or_default();
    assert!(detail.contains("100/100"), "{detail}");

    let dirty = sample_a11y_violation_report();
    assert!(evaluate_accessibility(&dirty, true).is_ok());

    let err = evaluate_accessibility(&dirty, false).unwrap_err();
    assert!(err.message.contains("expect(page).toBeAccessible() failed"));
    let detail = err.diff.unwrap_or_default();
    assert!(detail.contains("3 violation(s) across 2 rule(s)"), "{detail}");
    assert!(detail.contains("Lighthouse score: 29/100"), "{detail}");
    // Worst-first order: critical `image-alt` appears before serious `color-contrast`.
    let alt_pos = detail.find("[critical] image-alt").unwrap_or(usize::MAX);
    let contrast_pos = detail.find("[serious] color-contrast").unwrap_or(usize::MAX);
    assert!(alt_pos < contrast_pos, "{detail}");
    assert!(detail.contains("img.hero, img.logo"), "{detail}");
  }
}
