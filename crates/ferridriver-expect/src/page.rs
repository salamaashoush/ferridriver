//! Page web-first matchers — url, title, and accessibility. Snapshot/screenshot/aria matchers live in
//! `ferridriver-test` because they need the test-runner's snapshot directory
//! + image pipeline.

use std::borrow::Borrow;
use std::fmt::Write as _;
use std::time::Duration;

use ferridriver::Page;
use ferridriver::accessibility::{AccessibilityOptions, AccessibilityReport};

use crate::AssertionFailure;
use crate::builder::{AsSubject, Expect};
use crate::matcher_call::{IgnoreCaseOptions, Matcher};
use crate::value::StringOrRegex;
use crate::web::{Asked, Comparison, Receiver};

pub(crate) const MAX_DISPLAYED_RULES: usize = 5;
pub(crate) const MAX_DISPLAYED_SELECTORS: usize = 3;

impl<P: AsSubject<Page>> Expect<P> {
  fn page_text<'a, O: Default + Send + 'a>(&'a self, ask: impl FnOnce(O) -> Asked + Send + 'a) -> Matcher<'a, O> {
    self.web_matcher(Receiver::Page(self.subject.as_subject()), |options| Ok(ask(options)))
  }

  /// Playwright: `toHaveTitle(titleOrRegExp, options?)`. The title is
  /// compared with its whitespace normalized.
  pub fn to_have_title(&self, expected: impl Into<StringOrRegex>) -> Matcher<'_> {
    let expected = expected.into();
    let how = Comparison {
      normalize: true,
      ..Comparison::default()
    };
    self.page_text(move |()| Asked::text("toHaveTitle", "to.have.title", expected, how))
  }

  /// ferridriver-only: the title contains `expected`.
  pub fn to_contain_title(&self, expected: &str) -> Matcher<'_> {
    let expected = expected.into();
    let how = Comparison {
      substring: true,
      normalize: true,
      ..Comparison::default()
    };
    self.page_text(move |()| Asked::text("toContainTitle", "to.have.title", expected, how))
  }

  /// Playwright: `toHaveURL(urlOrRegExp, options?: { ignoreCase?, timeout? })`.
  /// A string is resolved against the context's `baseURL` first, so
  /// `/login` and `http://acme.test` (for `http://acme.test/`) both match.
  pub fn to_have_url(&self, expected: impl Into<StringOrRegex>) -> Matcher<'_, IgnoreCaseOptions> {
    let expected = expected.into();
    let on_page = Expect {
      subject: self.subject.as_subject(),
      timeout: self.timeout,
      is_not: self.is_not,
      is_soft: self.is_soft,
      message: self.message.clone(),
      location: self.location,
    };
    Matcher::new(move |options: IgnoreCaseOptions, timeout| {
      Box::pin(async move {
        let expected = match expected {
          StringOrRegex::String(url) => on_page.subject.resolve_with_base_url(&url).await.into(),
          pattern @ StringOrRegex::Regex { .. } => pattern,
        };
        let how = Comparison {
          ignore_case: options.ignore_case,
          ..Comparison::default()
        };
        let matcher = on_page.page_text(move |()| Asked::text("toHaveURL", "to.have.url", expected, how));
        match timeout {
          Some(limit) => matcher.timeout(limit).await,
          None => matcher.await,
        }
      })
    })
  }

  /// ferridriver-only: the URL contains `expected`.
  pub fn to_contain_url(&self, expected: &str) -> Matcher<'_> {
    let expected = expected.into();
    let how = Comparison {
      substring: true,
      ..Comparison::default()
    };
    self.page_text(move |()| Asked::text("toContainURL", "to.have.url", expected, how))
  }
}

/// How an audit matcher reports.
#[derive(Clone, Copy)]
pub(crate) struct AuditCall<'a> {
  pub page: &'a Page,
  pub method: &'static str,
  pub is_not: bool,
  is_soft: bool,
  message: Option<&'a str>,
}

impl AuditCall<'_> {
  /// Trace `judge`, bound it by the call's own `timeout`, and word its
  /// failure. An audit runs once, so the configured expect timeout, which
  /// is for retrying, does not cut it short.
  pub(crate) async fn run(
    self,
    timeout: Option<Duration>,
    judge: impl Future<Output = Result<(), AssertionFailure>>,
  ) -> Result<(), AssertionFailure> {
    let span = self
      .page
      .begin_expect_trace(self.method, serde_json::json!({ "isNot": self.is_not }))
      .await;
    let outcome = match timeout.filter(|limit| !limit.is_zero()) {
      Some(limit) => tokio::time::timeout(limit, judge).await.unwrap_or_else(|_| {
        let late = format!("the audit took longer than {}ms", limit.as_millis());
        Err(audit_error_failure(self.method, self.is_not, &late))
      }),
      None => judge.await,
    };
    if let Some(span) = span {
      self
        .page
        .finish_expect_trace(span, outcome.as_ref().err().map(|e| e.message.clone()))
        .await;
    }
    outcome.or_else(|mut failure| {
      if let Some(prefix) = self.message {
        failure.message = format!("{prefix}: {}", failure.message);
      }
      crate::soft::absorb(failure.with_soft(self.is_soft))
    })
  }
}

impl<P: Borrow<Page>> Expect<P> {
  pub(crate) fn audit_call(&self, method: &'static str) -> AuditCall<'_> {
    AuditCall {
      page: self.subject.borrow(),
      method,
      is_not: self.is_not,
      is_soft: self.is_soft,
      message: self.message.as_deref(),
    }
  }

  /// Assert that the page has zero axe-core accessibility violations, among
  /// the rules and regions the options leave in.
  ///
  /// Supports `.not()` (asserts at least one violation exists) and
  /// `.soft()`. Fails when `check_accessibility` does.
  pub fn to_be_accessible(&self) -> Matcher<'_, AccessibilityOptions> {
    let call = self.audit_call("toBeAccessible");
    Matcher::new(move |options, timeout| {
      Box::pin(call.run(timeout, async move {
        match call.page.check_accessibility().options(options).await {
          Ok(report) => evaluate_accessibility(&report, call.is_not),
          Err(err) => Err(audit_error_failure(call.method, call.is_not, &err)),
        }
      }))
    })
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
