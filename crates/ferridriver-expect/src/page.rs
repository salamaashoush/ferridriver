//! Page web-first matchers — url, title, accessibility, page-quality, and
//! unified audit assertions. Snapshot/screenshot/aria matchers live in
//! `ferridriver-test` because they need the test-runner's snapshot directory
//! + image pipeline.

use std::borrow::Borrow;
use std::fmt::Write as _;
use std::sync::Arc;

use ferridriver::Page;
use ferridriver::accessibility::{AccessibilityOptions, AccessibilityReport};
use ferridriver::audit::{AuditOptions, UnifiedAuditReport};
use ferridriver::audits::{AuditCategory, PageQualityOptions, PageQualityReport};
use ferridriver::expect::ExpectParams;

use crate::AssertionFailure;
use crate::builder::{AsSubject, Expect};
use crate::value::StringOrRegex;
use crate::web::{Printed, Receiver, WebAssert, expected_text};

const MAX_DISPLAYED_RULES: usize = 5;
const MAX_DISPLAYED_SELECTORS: usize = 3;
const DEFAULT_PASSING_SCORE: u8 = 90;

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
  fn finish_page_audit(&self, result: Result<(), AssertionFailure>) -> Result<(), AssertionFailure> {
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

  /// Assert that the page passes all Lighthouse page-quality binary audits
  /// (SEO and Best Practices). Informative advisories and not-applicable audits
  /// do not fail this check.
  ///
  /// Supports `.not()` and `.soft()`.
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when `check_page_quality` fails or when
  /// binary audit failures disagree with the expectation (inverted under `.not()`).
  pub async fn to_pass_page_quality(&self) -> Result<(), AssertionFailure> {
    self.to_pass_page_quality_with(PageQualityOptions::default()).await
  }

  /// Assert that the page passes all selected Lighthouse page-quality binary
  /// audits under the provided [`PageQualityOptions`].
  ///
  /// Supports `.not()` and `.soft()`.
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when `check_page_quality` fails or when
  /// binary audit failures disagree with the expectation (inverted under `.not()`).
  pub async fn to_pass_page_quality_with(&self, options: PageQualityOptions) -> Result<(), AssertionFailure> {
    let page = self.subject.borrow();
    let span = page
      .begin_expect_trace("toPassPageQuality", serde_json::json!({ "isNot": self.is_not }))
      .await;
    let outcome = match page.check_page_quality().options(options).await {
      Ok(report) => evaluate_page_quality(&report, self.is_not),
      Err(err) => Err(audit_error_failure("toPassPageQuality", self.is_not, &err)),
    };
    if let Some(span) = span {
      page
        .finish_expect_trace(span, outcome.as_ref().err().map(|e| e.message.clone()))
        .await;
    }
    self.finish_page_audit(outcome)
  }

  /// Run a unified Lighthouse-style [`Page::audit`] and assert that the page
  /// passes.
  ///
  /// - When `options.budget` is `Some(_)`, asserts [`UnifiedAuditReport::passed_budget`]
  ///   and reports every [`ferridriver::audits::BudgetViolation`] on failure.
  /// - When `options.budget` is `None`, asserts zero accessibility violations,
  ///   zero failing page-quality binary audits, and every measured Lighthouse
  ///   category score (`performance`, `accessibility`, `best_practices`, `seo`)
  ///   is at least `90`.
  ///
  /// Supports `.not()` and `.soft()`.
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when `page.audit()` fails or when the
  /// audit verdict disagrees with the expectation (inverted under `.not()`).
  pub async fn to_pass_audit(&self, options: AuditOptions) -> Result<(), AssertionFailure> {
    let page = self.subject.borrow();
    let has_budget = options.budget.is_some();
    let span = page
      .begin_expect_trace("toPassAudit", serde_json::json!({ "isNot": self.is_not }))
      .await;
    let outcome = match page.audit().options(options).await {
      Ok(report) => evaluate_audit(&report, has_budget, self.is_not),
      Err(err) => Err(audit_error_failure("toPassAudit", self.is_not, &err)),
    };
    if let Some(span) = span {
      page
        .finish_expect_trace(span, outcome.as_ref().err().map(|e| e.message.clone()))
        .await;
    }
    self.finish_page_audit(outcome)
  }
}

fn audit_error_failure(method: &str, is_not: bool, err: &dyn std::fmt::Display) -> AssertionFailure {
  let not = if is_not { ".not" } else { "" };
  AssertionFailure::new(
    format!("expect(page){not}.{method}() failed"),
    Some(format!("Error: {err}")),
  )
}

fn fmt_score(score: Option<u8>) -> String {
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

fn evaluate_page_quality(report: &PageQualityReport, is_not: bool) -> Result<(), AssertionFailure> {
  let failures = report.failures();
  let raw_pass = failures.is_empty();
  let pass = if is_not { !raw_pass } else { raw_pass };
  if pass {
    return Ok(());
  }

  let not = if is_not { ".not" } else { "" };
  let header = format!("expect(page){not}.toPassPageQuality() failed");
  let scores_line = format!(
    "Scores:   SEO {} | Best Practices {} | Security {}",
    fmt_score(report.scores.seo),
    fmt_score(report.scores.best_practices),
    fmt_score(report.scores.security)
  );
  let mut detail = String::new();

  if is_not {
    let _ = writeln!(detail, "Expected: at least 1 failing page-quality audit");
    let _ = writeln!(detail, "Received: 0 failing audits ({} passed)", report.summary.passed);
    detail.push_str(&scores_line);
  } else {
    let _ = writeln!(detail, "Expected: 0 failing page-quality audits");
    let _ = writeln!(
      detail,
      "Received: {} failing audit(s) ({} passed, {} informative, {} n/a)",
      failures.len(),
      report.summary.passed,
      report.summary.informative,
      report.summary.not_applicable
    );
    let _ = writeln!(detail, "{scores_line}");
    detail.push_str("Failing audits:");
    for audit in failures.iter().take(MAX_DISPLAYED_RULES) {
      let category = match audit.category {
        AuditCategory::Seo => "seo",
        AuditCategory::BestPractices => "best-practices",
      };
      let _ = write!(detail, "\n  - {} ({category}): {}", audit.id, audit.title);
      if let Some(explanation) = &audit.explanation {
        let _ = write!(detail, "\n    Explanation: {explanation}");
      }
      for item in audit.items.iter().take(MAX_DISPLAYED_SELECTORS) {
        let loc = if item.selector.is_empty() {
          item.snippet.as_str()
        } else {
          item.selector.as_str()
        };
        match (loc.is_empty(), item.detail.is_empty()) {
          (false, false) => {
            let _ = write!(detail, "\n    Item: {loc} — {}", item.detail);
          },
          (false, true) => {
            let _ = write!(detail, "\n    Item: {loc}");
          },
          (true, false) => {
            let _ = write!(detail, "\n    Item: {}", item.detail);
          },
          (true, true) => {},
        }
      }
      if audit.items.len() > MAX_DISPLAYED_SELECTORS {
        let remaining = audit.items.len() - MAX_DISPLAYED_SELECTORS;
        let _ = write!(detail, "\n    ... and {remaining} more item(s)");
      }
    }
    if failures.len() > MAX_DISPLAYED_RULES {
      let remaining = failures.len() - MAX_DISPLAYED_RULES;
      let _ = write!(detail, "\n  ... and {remaining} more failing audit(s)");
    }
  }

  Err(AssertionFailure::new(header, Some(detail)))
}

fn evaluate_audit(report: &UnifiedAuditReport, has_budget: bool, is_not: bool) -> Result<(), AssertionFailure> {
  let a11y_violations = report
    .accessibility
    .as_ref()
    .map_or(0, AccessibilityReport::violation_count);
  let quality_failures: Vec<&str> = report
    .page_quality
    .as_ref()
    .map_or_default(|pq| pq.failures().into_iter().map(|a| a.id.as_str()).collect());

  let low_scores: Vec<(&str, u8)> = [
    ("performance", report.scores.performance),
    ("accessibility", report.scores.accessibility),
    ("best-practices", report.scores.best_practices),
    ("seo", report.scores.seo),
  ]
  .into_iter()
  .filter_map(|(name, score)| score.filter(|&v| v < DEFAULT_PASSING_SCORE).map(|v| (name, v)))
  .collect();

  let raw_pass = if has_budget {
    report.passed_budget()
  } else {
    a11y_violations == 0 && quality_failures.is_empty() && low_scores.is_empty()
  };
  let pass = if is_not { !raw_pass } else { raw_pass };
  if pass {
    return Ok(());
  }

  let not = if is_not { ".not" } else { "" };
  let header = format!("expect(page){not}.toPassAudit() failed");
  let mut detail = String::new();
  if !report.url.is_empty() {
    let _ = writeln!(detail, "URL:      {}", report.url);
  }
  let _ = writeln!(
    detail,
    "Scores:   Performance {} | Accessibility {} | Best Practices {} | SEO {} | Security {}",
    fmt_score(report.scores.performance),
    fmt_score(report.scores.accessibility),
    fmt_score(report.scores.best_practices),
    fmt_score(report.scores.seo),
    fmt_score(report.scores.security)
  );

  if is_not {
    if has_budget {
      let _ = write!(
        detail,
        "Expected: at least 1 budget violation\nReceived: all configured budget thresholds passed"
      );
    } else {
      let _ = write!(
        detail,
        "Expected: audit failure (violations or score < {DEFAULT_PASSING_SCORE})\nReceived: 0 violations and all measured scores >= {DEFAULT_PASSING_SCORE}"
      );
    }
  } else if has_budget {
    let _ = writeln!(detail, "Expected: 0 budget violations");
    let _ = writeln!(
      detail,
      "Received: {} budget violation(s):",
      report.budget_violations.len()
    );
    for v in &report.budget_violations {
      let _ = writeln!(
        detail,
        "  - {}: actual {} (expected {})",
        v.metric, v.actual, v.threshold
      );
    }
    if detail.ends_with('\n') {
      detail.pop();
    }
  } else {
    let _ = writeln!(
      detail,
      "Expected: 0 violations and all measured category scores >= {DEFAULT_PASSING_SCORE}"
    );
    detail.push_str("Failures:");
    for (category, score) in &low_scores {
      let _ = write!(
        detail,
        "\n  - {category} score: {score}/100 (expected >= {DEFAULT_PASSING_SCORE})"
      );
    }
    if a11y_violations > 0 {
      let _ = write!(detail, "\n  - accessibility: {a11y_violations} violation(s)");
    }
    if !quality_failures.is_empty() {
      let _ = write!(detail, "\n  - page quality: {}", quality_failures.join(", "));
    }
  }

  Err(AssertionFailure::new(header, Some(detail)))
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferridriver::accessibility::{AccessibilityNode, AccessibilityRule};
  use ferridriver::audits::{
    AuditItem, AuditResult, AuditScores, BudgetViolation, CategoryScores, PageQualitySummary, ScoreDisplayMode,
  };
  use ferridriver::ferridriver_perf::ScoringPreset;

  fn sample_a11y_violation_report() -> AccessibilityReport {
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

  #[test]
  fn page_quality_matcher_passes_fails_and_negates() {
    let clean = PageQualityReport {
      audits: vec![
        AuditResult {
          id: "document-title".into(),
          category: AuditCategory::Seo,
          title: "Document has a <title> element".into(),
          passed: true,
          explanation: None,
          items: Vec::new(),
          score_display_mode: ScoreDisplayMode::Binary,
          score: Some(1.0),
          weight: 1,
          help_url: None,
        },
        // Informative security advisory does NOT fail binary page-quality check.
        AuditResult {
          id: "has-hsts".into(),
          category: AuditCategory::BestPractices,
          title: "No HSTS header".into(),
          passed: false,
          explanation: Some("Advisory".into()),
          items: Vec::new(),
          score_display_mode: ScoreDisplayMode::Informative,
          score: None,
          weight: 0,
          help_url: None,
        },
      ],
      scores: CategoryScores {
        seo: Some(100),
        best_practices: Some(100),
        security: Some(0),
      },
      summary: PageQualitySummary {
        passed: 1,
        failed: 0,
        informative: 1,
        not_applicable: 0,
      },
    };
    assert!(evaluate_page_quality(&clean, false).is_ok());
    let neg_err = evaluate_page_quality(&clean, true).unwrap_err();
    assert!(neg_err.message.contains(".not.toPassPageQuality()"));

    let failing = PageQualityReport {
      audits: vec![AuditResult {
        id: "meta-description".into(),
        category: AuditCategory::Seo,
        title: "Document does not have a meta description".into(),
        passed: false,
        explanation: Some("Add a <meta name=\"description\"> tag".into()),
        items: vec![AuditItem {
          selector: "head".into(),
          snippet: "<head>".into(),
          detail: "missing meta description".into(),
        }],
        score_display_mode: ScoreDisplayMode::Binary,
        score: Some(0.0),
        weight: 1,
        help_url: None,
      }],
      scores: CategoryScores {
        seo: Some(0),
        best_practices: Some(100),
        security: None,
      },
      summary: PageQualitySummary {
        passed: 0,
        failed: 1,
        informative: 0,
        not_applicable: 0,
      },
    };
    assert!(evaluate_page_quality(&failing, true).is_ok());
    let err = evaluate_page_quality(&failing, false).unwrap_err();
    let detail = err.diff.unwrap_or_default();
    assert!(detail.contains("SEO 0/100 | Best Practices 100/100"), "{detail}");
    assert!(detail.contains("meta-description (seo)"), "{detail}");
    assert!(detail.contains("Add a <meta name=\"description\"> tag"), "{detail}");
  }

  #[test]
  fn unified_audit_matcher_handles_budget_and_default_modes() {
    let budgeted_fail = UnifiedAuditReport {
      url: "https://example.com".into(),
      preset: ScoringPreset::Mobile,
      scores: AuditScores {
        performance: Some(72),
        accessibility: Some(85),
        best_practices: Some(100),
        seo: Some(100),
        security: Some(60),
      },
      metrics: None,
      performance: None,
      accessibility: None,
      accessibility_error: None,
      page_quality: None,
      budget_violations: vec![
        BudgetViolation {
          metric: "performance".into(),
          actual: "72".into(),
          threshold: ">= 90".into(),
        },
        BudgetViolation {
          metric: "lcp".into(),
          actual: "3200ms".into(),
          threshold: "<= 2500ms".into(),
        },
      ],
    };

    let err = evaluate_audit(&budgeted_fail, true, false).unwrap_err();
    assert!(err.message.contains("expect(page).toPassAudit() failed"));
    let detail = err.diff.unwrap_or_default();
    assert!(detail.contains("2 budget violation(s)"), "{detail}");
    assert!(detail.contains("performance: actual 72 (expected >= 90)"), "{detail}");
    assert!(detail.contains("lcp: actual 3200ms (expected <= 2500ms)"), "{detail}");
    assert!(evaluate_audit(&budgeted_fail, true, true).is_ok());

    let passing_default = UnifiedAuditReport {
      url: "https://example.com".into(),
      preset: ScoringPreset::Desktop,
      scores: AuditScores {
        performance: Some(96),
        accessibility: Some(100),
        best_practices: Some(100),
        seo: Some(100),
        security: Some(40),
      },
      metrics: None,
      performance: None,
      accessibility: Some(AccessibilityReport::default()),
      accessibility_error: None,
      page_quality: Some(PageQualityReport::default()),
      budget_violations: Vec::new(),
    };
    assert!(evaluate_audit(&passing_default, false, false).is_ok());
    assert!(evaluate_audit(&passing_default, false, true).is_err());

    let failing_default = UnifiedAuditReport {
      accessibility: Some(sample_a11y_violation_report()),
      scores: AuditScores {
        performance: Some(82),
        accessibility: Some(37),
        best_practices: Some(100),
        seo: Some(100),
        security: None,
      },
      ..passing_default
    };
    let err = evaluate_audit(&failing_default, false, false).unwrap_err();
    let detail = err.diff.unwrap_or_default();
    assert!(detail.contains("performance score: 82/100"), "{detail}");
    assert!(detail.contains("accessibility: 3 violation(s)"), "{detail}");
  }
}
