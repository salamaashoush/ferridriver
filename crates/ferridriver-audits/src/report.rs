//! Unified Lighthouse-style audit report types, budget evaluator, and
//! Markdown / Terminal / zero-dependency HTML renderers.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::{AuditResult, CategoryScores, PageQualityReport, ScoreDisplayMode};

/// Unified 0–100 Lighthouse category scores across Performance, Accessibility,
/// Best Practices, SEO, and Security headers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditScores {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub performance: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessibility: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub best_practices: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub seo: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub security: Option<u8>,
}

impl From<CategoryScores> for AuditScores {
  fn from(scores: CategoryScores) -> Self {
    Self {
      performance: None,
      accessibility: None,
      best_practices: scores.best_practices,
      seo: scores.seo,
      security: scores.security,
    }
  }
}

/// Core Web Vitals and accessibility counts evaluated alongside category scores.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditMetrics {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub lcp_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub fcp_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tbt_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cls: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub a11y_violations: Option<usize>,
}

/// Thresholds for gating CI runs or regression checks against an [`AuditReport`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditBudget {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub min_performance: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub min_accessibility: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub min_best_practices: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub min_seo: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub min_security: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_lcp_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_fcp_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_tbt_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_cls: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_a11y_violations: Option<usize>,
}

/// One threshold exceeded during [`AuditBudget::evaluate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetViolation {
  pub metric: String,
  pub actual: String,
  pub threshold: String,
}

impl AuditBudget {
  /// Compare measured scores and metrics against configured thresholds.
  ///
  /// Metrics that were not measured (`None`) are skipped rather than treated as
  /// failures so partial category runs can share a single budget definition.
  #[must_use]
  pub fn evaluate(&self, scores: &AuditScores, metrics: &AuditMetrics) -> Vec<BudgetViolation> {
    let mut violations = Vec::new();

    check_min_score(&mut violations, "performance", scores.performance, self.min_performance);
    check_min_score(
      &mut violations,
      "accessibility",
      scores.accessibility,
      self.min_accessibility,
    );
    check_min_score(
      &mut violations,
      "best-practices",
      scores.best_practices,
      self.min_best_practices,
    );
    check_min_score(&mut violations, "seo", scores.seo, self.min_seo);
    check_min_score(&mut violations, "security", scores.security, self.min_security);

    check_max_ms(&mut violations, "lcp", metrics.lcp_ms, self.max_lcp_ms);
    check_max_ms(&mut violations, "fcp", metrics.fcp_ms, self.max_fcp_ms);
    check_max_ms(&mut violations, "tbt", metrics.tbt_ms, self.max_tbt_ms);

    if let (Some(actual), Some(max)) = (metrics.cls, self.max_cls)
      && actual > max
    {
      violations.push(BudgetViolation {
        metric: "cls".into(),
        actual: format!("{actual:.3}"),
        threshold: format!("<= {max:.3}"),
      });
    }

    if let (Some(actual), Some(max)) = (metrics.a11y_violations, self.max_a11y_violations)
      && actual > max
    {
      violations.push(BudgetViolation {
        metric: "a11y-violations".into(),
        actual: actual.to_string(),
        threshold: format!("<= {max}"),
      });
    }

    violations
  }
}

fn check_min_score(violations: &mut Vec<BudgetViolation>, metric: &str, actual: Option<u8>, min: Option<u8>) {
  if let (Some(actual), Some(min)) = (actual, min)
    && actual < min
  {
    violations.push(BudgetViolation {
      metric: metric.into(),
      actual: actual.to_string(),
      threshold: format!(">= {min}"),
    });
  }
}

fn check_max_ms(violations: &mut Vec<BudgetViolation>, metric: &str, actual: Option<f64>, max: Option<f64>) {
  if let (Some(actual), Some(max)) = (actual, max)
    && actual > max
  {
    violations.push(BudgetViolation {
      metric: metric.into(),
      actual: format!("{actual:.0}ms"),
      threshold: format!("<= {max:.0}ms"),
    });
  }
}

/// Unified pure-Rust audit report combining scores, Web Vitals, page-quality
/// audits, and budget evaluation results.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditReport {
  #[serde(default)]
  pub url: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub title: Option<String>,
  #[serde(default)]
  pub scores: AuditScores,
  #[serde(default)]
  pub metrics: AuditMetrics,
  #[serde(default)]
  pub quality: PageQualityReport,
  #[serde(default)]
  pub budget_violations: Vec<BudgetViolation>,
}

impl AuditReport {
  /// Build a unified report directly from a [`PageQualityReport`].
  #[must_use]
  pub fn from_quality(url: impl Into<String>, quality: PageQualityReport) -> Self {
    let scores = AuditScores::from(quality.scores);
    Self {
      url: url.into(),
      title: None,
      scores,
      metrics: AuditMetrics::default(),
      quality,
      budget_violations: Vec::new(),
    }
  }

  /// Evaluate `budget` against this report's scores and metrics and store any
  /// violations on [`Self::budget_violations`].
  pub fn apply_budget(&mut self, budget: &AuditBudget) {
    self.budget_violations = budget.evaluate(&self.scores, &self.metrics);
  }

  /// Render a compact, LLM-friendly Markdown summary.
  #[must_use]
  pub fn to_markdown(&self, max_items_per_audit: usize) -> String {
    render_markdown_report(self, max_items_per_audit)
  }

  /// Render a human-readable terminal scorecard.
  #[must_use]
  pub fn to_terminal(&self, max_items_per_audit: usize) -> String {
    render_terminal_report(self, max_items_per_audit)
  }

  /// Render a self-contained single-file HTML Lighthouse-style scorecard.
  #[must_use]
  pub fn to_html(&self) -> String {
    render_html_report(self)
  }
}

fn fmt_score_opt(score: Option<u8>) -> String {
  score.map_or_else(|| "N/A".into(), |s| format!("{s}/100"))
}

/// Render a compact Markdown summary for an [`AuditReport`].
#[must_use]
pub fn render_markdown_report(report: &AuditReport, max_items_per_audit: usize) -> String {
  let mut out = String::new();
  if report.url.is_empty() {
    out.push_str("# Lighthouse Audit Report\n\n");
  } else {
    let _ = writeln!(out, "# Lighthouse Audit Report — {}\n", report.url);
  }
  if let Some(title) = &report.title
    && !title.is_empty()
  {
    let _ = writeln!(out, "**Title:** {title}\n");
  }

  out.push_str("## Scores\n\n");
  out.push_str("| Category | Score |\n| --- | --- |\n");
  if let Some(v) = report.scores.performance {
    let _ = writeln!(out, "| Performance | {v}/100 |");
  }
  if let Some(v) = report.scores.accessibility {
    let _ = writeln!(out, "| Accessibility | {v}/100 |");
  }
  let _ = writeln!(
    out,
    "| Best Practices | {} |",
    fmt_score_opt(report.scores.best_practices)
  );
  let _ = writeln!(out, "| SEO | {} |", fmt_score_opt(report.scores.seo));
  let _ = writeln!(
    out,
    "| Security (advisory) | {} |",
    fmt_score_opt(report.scores.security)
  );

  let has_metrics = report.metrics.lcp_ms.is_some()
    || report.metrics.fcp_ms.is_some()
    || report.metrics.tbt_ms.is_some()
    || report.metrics.cls.is_some()
    || report.metrics.a11y_violations.is_some();
  if has_metrics {
    out.push_str("\n## Key Metrics\n\n");
    if let Some(v) = report.metrics.lcp_ms {
      let _ = writeln!(out, "- **LCP:** {v:.0} ms");
    }
    if let Some(v) = report.metrics.fcp_ms {
      let _ = writeln!(out, "- **FCP:** {v:.0} ms");
    }
    if let Some(v) = report.metrics.tbt_ms {
      let _ = writeln!(out, "- **TBT:** {v:.0} ms");
    }
    if let Some(v) = report.metrics.cls {
      let _ = writeln!(out, "- **CLS:** {v:.3}");
    }
    if let Some(v) = report.metrics.a11y_violations {
      let _ = writeln!(out, "- **Accessibility violations:** {v}");
    }
  }

  if !report.budget_violations.is_empty() {
    out.push_str("\n## Budget Violations\n\n");
    for v in &report.budget_violations {
      let _ = writeln!(
        out,
        "- **{}**: actual `{}` (budget `{}`)",
        v.metric, v.actual, v.threshold
      );
    }
  }

  out.push('\n');
  out.push_str(&report.quality.to_markdown(max_items_per_audit));
  out
}

/// Render a readable terminal scorecard for an [`AuditReport`].
#[must_use]
pub fn render_terminal_report(report: &AuditReport, max_items_per_audit: usize) -> String {
  let mut out = String::new();
  out.push_str("============================================================\n");
  if report.url.is_empty() {
    out.push_str("  FERRIDRIVER AUDIT REPORT\n");
  } else {
    let _ = writeln!(out, "  FERRIDRIVER AUDIT REPORT: {}", report.url);
  }
  out.push_str("============================================================\n");

  let rows: [(&str, Option<u8>); 5] = [
    ("Performance", report.scores.performance),
    ("Accessibility", report.scores.accessibility),
    ("Best Practices", report.scores.best_practices),
    ("SEO", report.scores.seo),
    ("Security", report.scores.security),
  ];
  for (label, score) in rows {
    if let Some(val) = score {
      let filled = usize::from(val) / 5;
      let empty = 20usize.saturating_sub(filled);
      let band = if val >= 90 {
        "GOOD"
      } else if val >= 50 {
        "WARN"
      } else {
        "FAIL"
      };
      let _ = writeln!(
        out,
        "  {label:<16} [{}{}] {:>3}/100 ({band})",
        "#".repeat(filled),
        "-".repeat(empty),
        val
      );
    }
  }

  let s = &report.quality.summary;
  let _ = writeln!(
    out,
    "\n  Audits: {} passed, {} failed, {} informative, {} n/a",
    s.passed, s.failed, s.informative, s.not_applicable
  );

  if !report.budget_violations.is_empty() {
    out.push_str("\n  BUDGET VIOLATIONS:\n");
    for v in &report.budget_violations {
      let _ = writeln!(out, "    [X] {}: {} (expected {})", v.metric, v.actual, v.threshold);
    }
  }

  let failures = report.quality.failures();
  if !failures.is_empty() {
    out.push_str("\n  FAILURES:\n");
    for audit in failures {
      let _ = writeln!(out, "    [FAIL] {} — {}", audit.id, audit.title);
      if let Some(exp) = &audit.explanation {
        let _ = writeln!(out, "           {exp}");
      }
      for item in audit.items.iter().take(max_items_per_audit) {
        let target = if item.selector.is_empty() {
          &item.snippet
        } else {
          &item.selector
        };
        if item.detail.is_empty() {
          let _ = writeln!(out, "           - {target}");
        } else {
          let _ = writeln!(out, "           - {target}: {}", item.detail);
        }
      }
      if audit.items.len() > max_items_per_audit {
        let _ = writeln!(
          out,
          "           ... and {} more",
          audit.items.len() - max_items_per_audit
        );
      }
    }
  }

  let warnings = report.quality.warnings();
  if !warnings.is_empty() {
    out.push_str("\n  WARNINGS / SECURITY ADVISORIES:\n");
    for audit in warnings {
      let _ = writeln!(out, "    [WARN] {} — {}", audit.id, audit.title);
      for item in audit.items.iter().take(max_items_per_audit) {
        let _ = writeln!(out, "           - {}", item.detail);
      }
    }
  }

  out
}

const HTML_STYLES: &str = r#":root {
  --bg: #f8fafc;
  --surface: #ffffff;
  --border: #e2e8f0;
  --text: #0f172a;
  --muted: #475569;
  --good: #0cce6b;
  --warn: #ffa400;
  --fail: #ff4e42;
  --na: #94a3b8;
  --code-bg: #f1f5f9;
}
@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) {
    --bg: #0b1120;
    --surface: #111827;
    --border: #1f2937;
    --text: #f8fafc;
    --muted: #94a3b8;
    --code-bg: #1e293b;
  }
}
:root[data-theme="dark"] {
  --bg: #0b1120;
  --surface: #111827;
  --border: #1f2937;
  --text: #f8fafc;
  --muted: #94a3b8;
  --code-bg: #1e293b;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
  background: var(--bg);
  color: var(--text);
  line-height: 1.5;
}
.wrap { max-width: 980px; margin: 0 auto; padding: 24px 20px 64px; }
header {
  display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between;
  gap: 12px; border-bottom: 1px solid var(--border); padding-bottom: 16px; margin-bottom: 24px;
}
header h1 { margin: 0; font-size: 1.35rem; }
.url { color: var(--muted); font-size: 0.9rem; word-break: break-all; }
.theme-btn {
  background: var(--surface); color: var(--text); border: 1px solid var(--border);
  border-radius: 8px; padding: 6px 12px; cursor: pointer; font-size: 0.85rem;
}
.gauges {
  display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
  gap: 16px; margin-bottom: 24px;
}
.gauge-card {
  background: var(--surface); border: 1px solid var(--border); border-radius: 12px;
  padding: 16px; text-align: center;
}
.gauge-label { margin-top: 8px; font-weight: 600; font-size: 0.9rem; }
.metrics {
  display: grid; grid-template-columns: repeat(auto-fit, minmax(140px, 1fr));
  gap: 12px; margin-bottom: 24px;
}
.metric-card {
  background: var(--surface); border: 1px solid var(--border); border-radius: 10px; padding: 12px 14px;
}
.metric-name { font-size: 0.78rem; color: var(--muted); text-transform: uppercase; letter-spacing: 0.04em; }
.metric-val { font-size: 1.25rem; font-weight: 700; margin-top: 2px; }
.banner-fail {
  background: rgba(255, 78, 66, 0.12); border: 1px solid var(--fail); border-radius: 10px;
  padding: 14px 16px; margin-bottom: 24px;
}
.banner-fail h2 { margin: 0 0 8px; font-size: 1rem; color: var(--fail); }
section { margin-bottom: 24px; }
section h2 { font-size: 1.05rem; margin: 0 0 10px; }
details.audit {
  background: var(--surface); border: 1px solid var(--border); border-radius: 10px;
  margin-bottom: 8px; padding: 10px 14px;
}
details.audit summary {
  cursor: pointer; display: flex; align-items: center; gap: 10px; font-weight: 500;
}
.dot { width: 10px; height: 10px; border-radius: 50%; flex: 0 0 10px; }
.dot.pass { background: var(--good); }
.dot.fail { background: var(--fail); }
.dot.warn { background: var(--warn); }
.dot.na { background: var(--na); }
.audit-id { color: var(--muted); font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.82rem; margin-left: auto; }
.audit-body { margin-top: 10px; padding-top: 10px; border-top: 1px solid var(--border); font-size: 0.9rem; }
.item-list { list-style: none; padding: 0; margin: 8px 0 0; }
.item-list li {
  background: var(--code-bg); border-radius: 6px; padding: 6px 10px; margin-bottom: 6px;
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.82rem; word-break: break-word;
}
.summary-bar { color: var(--muted); font-size: 0.88rem; margin-bottom: 18px; }
a { color: inherit; }
"#;

/// Render a clean, zero-dependency, self-contained single-file HTML
/// Lighthouse-style scorecard report with dark/light mode support.
#[must_use]
pub fn render_html_report(report: &AuditReport) -> String {
  let page_title = report
    .title
    .as_deref()
    .filter(|t| !t.is_empty())
    .unwrap_or("Ferridriver Audit Report");
  let escaped_title = escape_html(page_title);
  let escaped_url = escape_html(&report.url);

  let mut out = String::with_capacity(8192);
  let _ = write!(
    out,
    "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{escaped_title}</title>\n<style>\n{HTML_STYLES}</style>\n</head>\n<body>\n<div class=\"wrap\">\n<header>\n  <div>\n    <h1>{escaped_title}</h1>\n    <div class=\"url\">{escaped_url}</div>\n  </div>\n  <button class=\"theme-btn\" type=\"button\" onclick=\"const r=document.documentElement;r.dataset.theme=r.dataset.theme==='dark'?'light':'dark'\">Toggle Theme</button>\n</header>\n<div class=\"gauges\">\n"
  );

  for (label, score) in [
    ("Performance", report.scores.performance),
    ("Accessibility", report.scores.accessibility),
    ("Best Practices", report.scores.best_practices),
    ("SEO", report.scores.seo),
    ("Security", report.scores.security),
  ] {
    render_svg_gauge(&mut out, label, score);
  }
  out.push_str("</div>\n");

  let s = &report.quality.summary;
  let _ = writeln!(
    out,
    "<div class=\"summary-bar\">Audits: <strong>{}</strong> passed &middot; <strong>{}</strong> failed &middot; <strong>{}</strong> informative &middot; <strong>{}</strong> not applicable</div>",
    s.passed, s.failed, s.informative, s.not_applicable
  );

  render_html_metrics_and_budget(&mut out, report);
  render_html_sections(&mut out, report);

  out.push_str("</div>\n</body>\n</html>\n");
  out
}

fn render_html_metrics_and_budget(out: &mut String, report: &AuditReport) {
  let mut metric_cards = Vec::new();
  if let Some(v) = report.metrics.lcp_ms {
    metric_cards.push(("LCP", format!("{v:.0} ms")));
  }
  if let Some(v) = report.metrics.fcp_ms {
    metric_cards.push(("FCP", format!("{v:.0} ms")));
  }
  if let Some(v) = report.metrics.tbt_ms {
    metric_cards.push(("TBT", format!("{v:.0} ms")));
  }
  if let Some(v) = report.metrics.cls {
    metric_cards.push(("CLS", format!("{v:.3}")));
  }
  if let Some(v) = report.metrics.a11y_violations {
    metric_cards.push(("A11y Violations", v.to_string()));
  }
  if !metric_cards.is_empty() {
    out.push_str("<div class=\"metrics\">\n");
    for (name, val) in metric_cards {
      let _ = writeln!(
        out,
        "  <div class=\"metric-card\"><div class=\"metric-name\">{}</div><div class=\"metric-val\">{}</div></div>",
        escape_html(name),
        escape_html(&val)
      );
    }
    out.push_str("</div>\n");
  }

  if !report.budget_violations.is_empty() {
    out.push_str("<div class=\"banner-fail\"><h2>Budget Violations</h2><ul class=\"item-list\">\n");
    for v in &report.budget_violations {
      let _ = writeln!(
        out,
        "  <li><strong>{}</strong>: actual {} (budget {})</li>",
        escape_html(&v.metric),
        escape_html(&v.actual),
        escape_html(&v.threshold)
      );
    }
    out.push_str("</ul></div>\n");
  }
}

fn render_html_sections(out: &mut String, report: &AuditReport) {
  let failures = report.quality.failures();
  if !failures.is_empty() {
    out.push_str("<section><h2>Failures</h2>\n");
    for audit in failures {
      render_html_audit(out, audit, "fail", true);
    }
    out.push_str("</section>\n");
  }

  let warnings = report.quality.warnings();
  if !warnings.is_empty() {
    out.push_str("<section><h2>Security &amp; Informative Advisories</h2>\n");
    for audit in warnings {
      render_html_audit(out, audit, "warn", false);
    }
    out.push_str("</section>\n");
  }

  let passed_audits: Vec<&AuditResult> = report
    .quality
    .audits
    .iter()
    .filter(|a| {
      (a.score_display_mode == ScoreDisplayMode::Binary && a.passed)
        || (a.score_display_mode == ScoreDisplayMode::Informative && a.passed && a.items.is_empty())
    })
    .collect();
  if !passed_audits.is_empty() {
    let _ = writeln!(out, "<section><h2>Passed Audits ({})</h2>", passed_audits.len());
    for audit in passed_audits {
      render_html_audit(out, audit, "pass", false);
    }
    out.push_str("</section>\n");
  }

  let na_audits: Vec<&AuditResult> = report
    .quality
    .audits
    .iter()
    .filter(|a| a.score_display_mode == ScoreDisplayMode::NotApplicable)
    .collect();
  if !na_audits.is_empty() {
    let _ = writeln!(out, "<section><h2>Not Applicable ({})</h2>", na_audits.len());
    for audit in na_audits {
      render_html_audit(out, audit, "na", false);
    }
    out.push_str("</section>\n");
  }
}

fn render_svg_gauge(out: &mut String, label: &str, score: Option<u8>) {
  // Circumference for r=40 is 2 * pi * 40 ≈ 251.327
  const CIRCUMFERENCE: f64 = 251.327;
  let (color, text, dash_offset) = match score {
    Some(val) => {
      let color = if val >= 90 {
        "var(--good)"
      } else if val >= 50 {
        "var(--warn)"
      } else {
        "var(--fail)"
      };
      let offset = CIRCUMFERENCE * (1.0 - f64::from(val.min(100)) / 100.0);
      (color, val.to_string(), offset)
    },
    None => ("var(--na)", "—".into(), CIRCUMFERENCE),
  };

  let _ = writeln!(
    out,
    r#"  <div class="gauge-card">
    <svg width="96" height="96" viewBox="0 0 96 96" aria-label="{label}: {text}">
      <circle cx="48" cy="48" r="40" fill="none" stroke="var(--border)" stroke-width="8"/>
      <circle cx="48" cy="48" r="40" fill="none" stroke="{color}" stroke-width="8" stroke-linecap="round"
        stroke-dasharray="{CIRCUMFERENCE:.1}" stroke-dashoffset="{dash_offset:.1}" transform="rotate(-90 48 48)"/>
      <text x="48" y="54" text-anchor="middle" font-size="22" font-weight="700" fill="var(--text)">{text}</text>
    </svg>
    <div class="gauge-label">{label}</div>
  </div>"#,
    label = escape_html(label),
    text = escape_html(&text),
  );
}

fn render_html_audit(out: &mut String, audit: &AuditResult, dot_class: &str, open: bool) {
  let open_attr = if open { " open" } else { "" };
  let _ = writeln!(
    out,
    "<details class=\"audit\"{open_attr}><summary><span class=\"dot {dot_class}\"></span><span>{}</span><span class=\"audit-id\">{}</span></summary>",
    escape_html(&audit.title),
    escape_html(&audit.id),
  );
  if audit.explanation.is_some() || !audit.items.is_empty() || audit.help_url.is_some() {
    out.push_str("<div class=\"audit-body\">");
    if let Some(exp) = &audit.explanation {
      let _ = writeln!(out, "<p>{}</p>", escape_html(exp));
    }
    if !audit.items.is_empty() {
      out.push_str("<ul class=\"item-list\">");
      for item in &audit.items {
        let mut line = String::new();
        if !item.selector.is_empty() {
          line.push_str(&item.selector);
        }
        if !item.snippet.is_empty() {
          if !line.is_empty() {
            line.push_str(" | ");
          }
          line.push_str(&item.snippet);
        }
        if !item.detail.is_empty() {
          if !line.is_empty() {
            line.push_str(" — ");
          }
          line.push_str(&item.detail);
        }
        let _ = writeln!(out, "<li>{}</li>", escape_html(&line));
      }
      out.push_str("</ul>");
    }
    if let Some(url) = &audit.help_url {
      let _ = writeln!(
        out,
        "<p><a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">Documentation &rarr;</a></p>",
        escape_html(url)
      );
    }
    out.push_str("</div>");
  }
  out.push_str("</details>\n");
}

pub(crate) fn escape_html(input: &str) -> String {
  let mut out = String::with_capacity(input.len());
  for ch in input.chars() {
    match ch {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&#39;"),
      _ => out.push(ch),
    }
  }
  out
}
