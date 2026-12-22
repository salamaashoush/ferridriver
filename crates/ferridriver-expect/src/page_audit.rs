//! Lighthouse-style audit assertions on a page. Needs the `audit` feature.

use std::borrow::Borrow;
use std::fmt::Write as _;
use std::sync::Arc;

use ferridriver::Page;
use ferridriver::accessibility::AccessibilityReport;
use ferridriver_audits::audit::{AuditOptions, UnifiedAuditReport};
use ferridriver_audits::{AuditCategory, PageAudits as _, PageQualityOptions, PageQualityReport};

use crate::AssertionFailure;
use crate::builder::Expect;
use crate::page::{MAX_DISPLAYED_RULES, MAX_DISPLAYED_SELECTORS, audit_error_failure, fmt_score};

const DEFAULT_PASSING_SCORE: u8 = 90;

impl<P: Borrow<Arc<Page>>> Expect<P> {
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
  ///   and reports every [`ferridriver_audits::BudgetViolation`] on failure.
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
  use ferridriver_audits::ferridriver_perf::ScoringPreset;
  use ferridriver_audits::{
    AuditItem, AuditResult, AuditScores, BudgetViolation, CategoryScores, PageQualitySummary, ScoreDisplayMode,
  };

  use crate::page::tests::sample_a11y_violation_report;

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
