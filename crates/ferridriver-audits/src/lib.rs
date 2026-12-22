//! Lighthouse-compatible SEO, Best Practices, and Security header audits
//! over a single-round-trip DOM snapshot plus main-document headers and
//! `/robots.txt`.
//!
//! Each audit is a pure function over [`Artifacts`], ported from
//! Lighthouse's own source and checked against recorded Lighthouse
//! verdicts (`cargo test -p ferridriver-perf --test lighthouse`).
//!
//! Twenty-four audits are implemented across two Lighthouse categories:
//!
//! - **SEO (11)**: `document-title`, `meta-description`, `image-alt`,
//!   `canonical`, `hreflang`, `crawlable-anchors`, `link-text`,
//!   `http-status-code`, `is-crawlable`, `robots-txt`, and
//!   `structured-data` (`informative`).
//! - **Best Practices (8 binary + 5 security advisories)**: `doctype`,
//!   `charset`, `viewport`, `image-aspect-ratio`, `image-size-responsive`,
//!   `paste-preventing-inputs`, `is-on-https`, `errors-in-console`, plus
//!   the five Trust-and-Safety header audits (`csp-xss`, `has-hsts`,
//!   `origin-isolation`, `clickjacking-mitigation`, `trusted-types-xss`).
//!
//! [`http_status_code`] and [`is_crawlable`] return `None` when
//! [`Artifacts::main_document`] was not collected; audits with nothing to
//! evaluate (such as `canonical`, `hreflang`, `robots-txt`, or
//! `structured-data` when absent) return [`ScoreDisplayMode::NotApplicable`]
//! with `score: None` so they are excluded from category score denominators.
//!
//! # The one place this cannot see what Lighthouse sees
//!
//! `crawlable-anchors` asks whether an anchor carrying no `href` and no
//! href-associated attribute has an event listener; Lighthouse answers
//! with CDP's `DOMDebugger.getEventListeners`. Nothing page-side can
//! enumerate listeners, and no `BiDi` command exposes them at all, so
//! [`Anchor::has_inline_handler`] answers the part that IS visible: an
//! `onclick` attribute. Chrome reports inline handlers as listeners too,
//! so the two agree on `<a onclick="...">`; they part company on an
//! anchor whose only handler was registered with `addEventListener`,
//! which Lighthouse fails and this passes. Stated rather than papered
//! over, and the same on all four backends.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

pub mod audit;
pub mod heap;
pub mod page;
pub mod report;
pub mod robots;
pub mod security;

mod artifacts;
mod best_practices;
mod quality;
mod seo;
#[cfg(test)]
mod tests;

pub use ferridriver_heap;
pub use ferridriver_perf;
pub use page::PageAudits;

/// Everything needed to audit a page and set the options of an audit.
pub mod prelude {
  pub use crate::page::{AuditAction, PageAudits, PageQualityAction, PerformanceAction, PresetAction};
}

pub use artifacts::{
  Anchor, Artifacts, ConsoleErrorArtifact, Dimensions, Doctype, Image, Input, Link, MainDocument, Meta, Rect,
  RobotsTxt, StructuredDataArtifact, Viewport, gather_source, parse_artifacts,
};
pub use best_practices::{
  charset, doctype, errors_in_console, image_aspect_ratio, image_size_responsive, is_on_https, paste_preventing_inputs,
  viewport,
};
pub use report::{
  AuditBudget, AuditMetrics, AuditReport, AuditScores, BudgetViolation, render_html_report, render_markdown_report,
  render_terminal_report,
};
pub use security::{
  SECURITY_AUDIT_IDS, clickjacking_mitigation, csp_xss, has_hsts, origin_isolation, trusted_types_xss,
};
pub use seo::{
  canonical, crawlable_anchors, document_title, hreflang, http_status_code, image_alt, is_crawlable, link_text,
  meta_description, robots_txt, robots_txt_url, structured_data,
};

const fn default_include_not_applicable() -> bool {
  true
}

/// Which audits to run and how to filter the report.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageQualityOptions {
  /// Audit ids to run, e.g. `meta-description`. Empty runs every audit
  /// matching `categories` and not listed in `exclude`.
  #[serde(default)]
  pub only: Vec<String>,
  /// Audit ids to skip.
  #[serde(default)]
  pub exclude: Vec<String>,
  /// Restrict to specific Lighthouse categories. Empty includes all categories.
  #[serde(default)]
  pub categories: Vec<AuditCategory>,
  /// Whether to keep `not-applicable` audits in [`PageQualityReport::audits`].
  /// Defaults to `true`.
  #[serde(default = "default_include_not_applicable")]
  pub include_not_applicable: bool,
}

impl Default for PageQualityOptions {
  fn default() -> Self {
    Self {
      only: Vec::new(),
      exclude: Vec::new(),
      categories: Vec::new(),
      include_not_applicable: true,
    }
  }
}

impl PageQualityOptions {
  /// Whether `id` is in the run. Also decides what
  /// `check_page_quality` has to collect beyond the DOM: narrowing to
  /// audits that need neither the main document nor `/robots.txt`
  /// leaves both uncollected.
  #[must_use]
  pub fn wants(&self, id: &str) -> bool {
    if self.exclude.iter().any(|skip| skip == id) {
      return false;
    }
    if !self.only.is_empty() && !self.only.iter().any(|want| want == id) {
      return false;
    }
    if !self.categories.is_empty()
      && let Some(cat) = audit_category(id)
      && !self.categories.contains(&cat)
    {
      return false;
    }
    true
  }

  /// Whether any selected audit inspects `Artifacts::main_document`.
  #[must_use]
  pub fn needs_main_document(&self) -> bool {
    const MAIN_DOC_AUDITS: [&str; 10] = [
      "http-status-code",
      "is-crawlable",
      "canonical",
      "hreflang",
      "charset",
      "csp-xss",
      "has-hsts",
      "origin-isolation",
      "clickjacking-mitigation",
      "trusted-types-xss",
    ];
    MAIN_DOC_AUDITS.iter().any(|id| self.wants(id))
  }

  /// Whether any selected audit inspects `Artifacts::robots_txt`.
  #[must_use]
  pub fn needs_robots_txt(&self) -> bool {
    self.wants("is-crawlable") || self.wants("robots-txt")
  }
}

/// Which Lighthouse category an audit belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuditCategory {
  Seo,
  BestPractices,
}

/// How Lighthouse displays and scores an audit result.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScoreDisplayMode {
  /// Pass (`1.0`) or fail (`0.0`); included in weighted category scores.
  #[default]
  Binary,
  /// Advisory / diagnostic audit; excluded from binary category scores.
  Informative,
  /// Audit did not apply to this page; excluded from category score denominators.
  NotApplicable,
}

/// One element an audit objected to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditItem {
  /// A CSS selector locating the element.
  pub selector: String,
  /// The element's opening tag, header, or URL, truncated.
  pub snippet: String,
  /// Whatever the audit has to say about this element: the offending
  /// link text, the two aspect ratios, the size it should have been.
  #[serde(default)]
  pub detail: String,
}

/// One audit's verdict.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditResult {
  /// Lighthouse's own audit id, e.g. `image-aspect-ratio`.
  pub id: String,
  pub category: AuditCategory,
  /// Lighthouse's title for the state this audit is in.
  pub title: String,
  pub passed: bool,
  /// Why it failed, where the audit has more to say than its title.
  #[serde(default)]
  pub explanation: Option<String>,
  /// The elements behind a failure, which is the part anyone acts on.
  #[serde(default)]
  pub items: Vec<AuditItem>,
  /// Scoring display mode (`binary`, `informative`, or `not-applicable`).
  #[serde(default)]
  pub score_display_mode: ScoreDisplayMode,
  /// Normalized Lighthouse score (`0.0..=1.0`), or `None` for informative/N/A audits.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub score: Option<f64>,
  /// Lighthouse category weight for weighted category scoring.
  #[serde(default)]
  pub weight: u32,
  /// Documentation URL explaining how to resolve failures.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub help_url: Option<String>,
}

/// Aggregate 0–100 Lighthouse category scores computed from a [`PageQualityReport`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryScores {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub seo: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub best_practices: Option<u8>,
  /// Advisory 0–100 score across the five security header checks.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub security: Option<u8>,
}

/// Counts of audits by verdict bucket.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageQualitySummary {
  #[serde(default)]
  pub passed: usize,
  #[serde(default)]
  pub failed: usize,
  #[serde(default)]
  pub informative: usize,
  #[serde(default)]
  pub not_applicable: usize,
}

/// Combined verdicts, category scores, and summary counts from running page-quality audits.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageQualityReport {
  pub audits: Vec<AuditResult>,
  #[serde(default)]
  pub scores: CategoryScores,
  #[serde(default)]
  pub summary: PageQualitySummary,
}

impl PageQualityReport {
  /// Failing binary audits, which are the actionable gate failures.
  #[must_use]
  pub fn failures(&self) -> Vec<&AuditResult> {
    self
      .audits
      .iter()
      .filter(|audit| audit.score_display_mode == ScoreDisplayMode::Binary && !audit.passed)
      .collect()
  }

  /// Informative audits (such as security headers or structured data) that
  /// reported warnings or recommendations.
  #[must_use]
  pub fn warnings(&self) -> Vec<&AuditResult> {
    self
      .audits
      .iter()
      .filter(|audit| {
        audit.score_display_mode == ScoreDisplayMode::Informative && (!audit.passed || !audit.items.is_empty())
      })
      .collect()
  }

  /// All audits belonging to `category`.
  #[must_use]
  pub fn by_category(&self, category: AuditCategory) -> Vec<&AuditResult> {
    self.audits.iter().filter(|audit| audit.category == category).collect()
  }

  /// Render a compact, LLM-friendly Markdown summary of this report.
  #[must_use]
  pub fn to_markdown(&self, max_items_per_audit: usize) -> String {
    let mut out = String::new();
    let fmt_score = |score: Option<u8>| score.map_or_else(|| "N/A".to_string(), |s| format!("{s}/100"));
    let _ = writeln!(
      out,
      "**Category Scores:** SEO {} | Best Practices {} | Security {}",
      fmt_score(self.scores.seo),
      fmt_score(self.scores.best_practices),
      fmt_score(self.scores.security)
    );
    let _ = writeln!(
      out,
      "**Summary:** {} passed, {} failed, {} informative, {} not applicable",
      self.summary.passed, self.summary.failed, self.summary.informative, self.summary.not_applicable
    );

    let failures = self.failures();
    if !failures.is_empty() {
      out.push_str("\n## Failures\n\n");
      for audit in failures {
        write_markdown_audit(&mut out, audit, max_items_per_audit);
      }
    }

    let warnings = self.warnings();
    if !warnings.is_empty() {
      out.push_str("\n## Warnings & Security Advisories\n\n");
      for audit in warnings {
        write_markdown_audit(&mut out, audit, max_items_per_audit);
      }
    }

    let passed_ids: Vec<&str> = self
      .audits
      .iter()
      .filter(|a| a.score_display_mode == ScoreDisplayMode::Binary && a.passed)
      .map(|a| a.id.as_str())
      .collect();
    if !passed_ids.is_empty() {
      let _ = writeln!(out, "\n**Passed ({}):** {}", passed_ids.len(), passed_ids.join(", "));
    }

    out
  }
}

fn write_markdown_audit(out: &mut String, audit: &AuditResult, max_items: usize) {
  let _ = writeln!(out, "- **`{}`** — {}", audit.id, audit.title);
  if let Some(exp) = &audit.explanation {
    let _ = writeln!(out, "  - {exp}");
  }
  if max_items > 0 {
    for item in audit.items.iter().take(max_items) {
      let loc = if item.selector.is_empty() {
        item.snippet.as_str()
      } else {
        item.selector.as_str()
      };
      match (loc.is_empty(), item.detail.is_empty()) {
        (false, false) => {
          let _ = writeln!(out, "  - `{loc}`: {}", item.detail);
        },
        (false, true) => {
          let _ = writeln!(out, "  - `{loc}`");
        },
        (true, false) => {
          let _ = writeln!(out, "  - {}", item.detail);
        },
        (true, true) => {},
      }
    }
    if audit.items.len() > max_items {
      let _ = writeln!(out, "  - ... and {} more", audit.items.len() - max_items);
    }
  }
}

// ── The audits ──────────────────────────────────────────────────────────

/// Every audit id this crate implements, in the order they are reported.
pub const AUDIT_IDS: [&str; 24] = [
  "doctype",
  "charset",
  "viewport",
  "document-title",
  "meta-description",
  "canonical",
  "hreflang",
  "crawlable-anchors",
  "link-text",
  "image-alt",
  "image-aspect-ratio",
  "image-size-responsive",
  "paste-preventing-inputs",
  "is-on-https",
  "errors-in-console",
  "structured-data",
  "http-status-code",
  "is-crawlable",
  "robots-txt",
  "csp-xss",
  "has-hsts",
  "origin-isolation",
  "clickjacking-mitigation",
  "trusted-types-xss",
];

fn audit_category(id: &str) -> Option<AuditCategory> {
  match id {
    "document-title" | "meta-description" | "canonical" | "hreflang" | "crawlable-anchors" | "link-text"
    | "image-alt" | "http-status-code" | "is-crawlable" | "robots-txt" | "structured-data" => Some(AuditCategory::Seo),
    "doctype"
    | "charset"
    | "viewport"
    | "image-aspect-ratio"
    | "image-size-responsive"
    | "paste-preventing-inputs"
    | "is-on-https"
    | "errors-in-console"
    | "csp-xss"
    | "has-hsts"
    | "origin-isolation"
    | "clickjacking-mitigation"
    | "trusted-types-xss" => Some(AuditCategory::BestPractices),
    _ => None,
  }
}

/// Exact Lighthouse 13.7.0 `core/config/default-config.js` weight for
/// `is-crawlable` (`93 / 23 = 4.043478260869565`).
pub(crate) const LIGHTHOUSE_IS_CRAWLABLE_WEIGHT: f64 = 93.0 / 23.0;

/// Exact Lighthouse 13.7.0 floating-point weight for an SEO audit.
///
/// Keeps [`AuditResult::weight`] as `u32` (`4` for `is-crawlable`) on the wire
/// for backwards compatibility while matching Lighthouse 13.7.0 SEO scores to
/// the exact integer.
pub(crate) fn lighthouse_seo_weight(id: &str, wire_weight: u32) -> f64 {
  if id == "is-crawlable" {
    LIGHTHOUSE_IS_CRAWLABLE_WEIGHT
  } else {
    f64::from(wire_weight)
  }
}

/// Lighthouse 13.7.0 (`core/config/default-config.js`) category weight and
/// official documentation URL for each audit.
fn audit_metadata(id: &str) -> (u32, Option<&'static str>) {
  match id {
    "doctype" => (
      1,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/doctype/"),
    ),
    "charset" => (
      1,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/charset/"),
    ),
    "viewport" => (1, Some("https://developer.chrome.com/docs/lighthouse/pwa/viewport/")),
    "document-title" => (
      1,
      Some("https://developer.chrome.com/docs/lighthouse/seo/document-title/"),
    ),
    "meta-description" => (
      1,
      Some("https://developer.chrome.com/docs/lighthouse/seo/meta-description/"),
    ),
    "canonical" => (1, Some("https://developer.chrome.com/docs/lighthouse/seo/canonical/")),
    "hreflang" => (1, Some("https://developer.chrome.com/docs/lighthouse/seo/hreflang/")),
    "crawlable-anchors" => (
      1,
      Some("https://developer.chrome.com/docs/lighthouse/seo/crawlable-anchors/"),
    ),
    "link-text" => (1, Some("https://developer.chrome.com/docs/lighthouse/seo/link-text/")),
    "image-alt" => (
      1,
      Some("https://developer.chrome.com/docs/lighthouse/accessibility/image-alt/"),
    ),
    "image-aspect-ratio" => (
      1,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/image-aspect-ratio/"),
    ),
    "image-size-responsive" => (
      1,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/image-size-responsive/"),
    ),
    "paste-preventing-inputs" => (
      3,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/paste-preventing-inputs/"),
    ),
    "is-on-https" => (
      5,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/is-on-https/"),
    ),
    "errors-in-console" => (
      1,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/errors-in-console/"),
    ),
    "structured-data" => (
      0,
      Some("https://developer.chrome.com/docs/lighthouse/seo/structured-data/"),
    ),
    "http-status-code" => (
      1,
      Some("https://developer.chrome.com/docs/lighthouse/seo/http-status-code/"),
    ),
    "is-crawlable" => (
      4,
      Some("https://developer.chrome.com/docs/lighthouse/seo/is-crawlable/"),
    ),
    "robots-txt" => (1, Some("https://developer.chrome.com/docs/lighthouse/seo/robots-txt/")),
    "csp-xss" => (
      0,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/csp-xss/"),
    ),
    "has-hsts" => (
      0,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/has-hsts/"),
    ),
    "origin-isolation" => (
      0,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/origin-isolation/"),
    ),
    "clickjacking-mitigation" => (
      0,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/clickjacking-mitigation/"),
    ),
    "trusted-types-xss" => (
      0,
      Some("https://developer.chrome.com/docs/lighthouse/best-practices/trusted-types-xss/"),
    ),
    _ => (1, None),
  }
}

/// Run the selected audits over gathered artifacts and compute category scores.
#[must_use]
pub fn run(artifacts: &Artifacts, options: &PageQualityOptions) -> PageQualityReport {
  run_with_options(artifacts, options)
}

/// Run the selected audits with full [`PageQualityOptions`] filtering and
/// weighted category scoring.
#[must_use]
pub fn run_with_options(artifacts: &Artifacts, options: &PageQualityOptions) -> PageQualityReport {
  let mut evaluated = Vec::with_capacity(AUDIT_IDS.len());

  for id in AUDIT_IDS {
    if !options.wants(id) {
      continue;
    }
    match id {
      "doctype" => evaluated.push(doctype(artifacts)),
      "charset" => evaluated.push(charset(artifacts)),
      "viewport" => evaluated.push(viewport(artifacts)),
      "document-title" => evaluated.push(document_title(artifacts)),
      "meta-description" => evaluated.push(meta_description(artifacts)),
      "canonical" => evaluated.push(canonical(artifacts)),
      "hreflang" => evaluated.push(hreflang(artifacts)),
      "crawlable-anchors" => evaluated.push(crawlable_anchors(artifacts)),
      "link-text" => evaluated.push(link_text(artifacts)),
      "image-alt" => evaluated.push(image_alt(artifacts)),
      "image-aspect-ratio" => evaluated.push(image_aspect_ratio(artifacts)),
      "image-size-responsive" => evaluated.push(image_size_responsive(artifacts)),
      "paste-preventing-inputs" => evaluated.push(paste_preventing_inputs(artifacts)),
      "is-on-https" => evaluated.push(is_on_https(artifacts)),
      "errors-in-console" => evaluated.push(errors_in_console(artifacts)),
      "structured-data" => evaluated.push(structured_data(artifacts)),
      "http-status-code" => evaluated.extend(http_status_code(artifacts)),
      "is-crawlable" => evaluated.extend(is_crawlable(artifacts)),
      "robots-txt" => evaluated.push(robots_txt(artifacts)),
      "csp-xss" => evaluated.push(csp_xss(artifacts)),
      "has-hsts" => evaluated.push(has_hsts(artifacts)),
      "origin-isolation" => evaluated.push(origin_isolation(artifacts)),
      "clickjacking-mitigation" => evaluated.push(clickjacking_mitigation(artifacts)),
      "trusted-types-xss" => evaluated.push(trusted_types_xss(artifacts)),
      _ => {},
    }
  }

  let scores = compute_scores(&evaluated);

  let mut summary = PageQualitySummary::default();
  for audit in &evaluated {
    match audit.score_display_mode {
      ScoreDisplayMode::Binary if audit.passed => summary.passed += 1,
      ScoreDisplayMode::Binary => summary.failed += 1,
      ScoreDisplayMode::Informative => summary.informative += 1,
      ScoreDisplayMode::NotApplicable => summary.not_applicable += 1,
    }
  }

  let audits = if options.include_not_applicable {
    evaluated
  } else {
    evaluated
      .into_iter()
      .filter(|audit| audit.score_display_mode != ScoreDisplayMode::NotApplicable)
      .collect()
  };

  PageQualityReport {
    audits,
    scores,
    summary,
  }
}

fn compute_scores(audits: &[AuditResult]) -> CategoryScores {
  CategoryScores {
    seo: weighted_binary_score(audits, AuditCategory::Seo),
    best_practices: weighted_binary_score(audits, AuditCategory::BestPractices),
    security: security_score(audits),
  }
}

fn weighted_binary_score(audits: &[AuditResult], category: AuditCategory) -> Option<u8> {
  let mut weighted_sum = 0.0_f64;
  let mut total_weight = 0.0_f64;
  for audit in audits {
    if audit.category != category || audit.score_display_mode != ScoreDisplayMode::Binary {
      continue;
    }
    let Some(score) = audit.score else {
      continue;
    };
    let w = match category {
      AuditCategory::Seo => lighthouse_seo_weight(&audit.id, audit.weight),
      AuditCategory::BestPractices => f64::from(audit.weight),
    };
    if w <= 0.0 {
      continue;
    }
    weighted_sum += w * score.clamp(0.0, 1.0);
    total_weight += w;
  }
  if total_weight <= 0.0 {
    return None;
  }
  #[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0.0..=100.0"
  )]
  let pct = ((weighted_sum / total_weight) * 100.0).round().clamp(0.0, 100.0) as u8;
  Some(pct)
}

fn security_score(audits: &[AuditResult]) -> Option<u8> {
  let mut passed_count = 0_u32;
  let mut total_count = 0_u32;
  for audit in audits {
    if !SECURITY_AUDIT_IDS.contains(&audit.id.as_str()) {
      continue;
    }
    if audit.score_display_mode != ScoreDisplayMode::Informative {
      continue;
    }
    total_count += 1;
    if audit.passed {
      passed_count += 1;
    }
  }
  if total_count == 0 {
    return None;
  }
  #[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0.0..=100.0"
  )]
  let pct = ((f64::from(passed_count) / f64::from(total_count)) * 100.0)
    .round()
    .clamp(0.0, 100.0) as u8;
  Some(pct)
}

pub(crate) fn passed(id: &str, category: AuditCategory, title: &str) -> AuditResult {
  let (weight, help_url) = audit_metadata(id);
  AuditResult {
    id: id.into(),
    category,
    title: title.into(),
    passed: true,
    explanation: None,
    items: Vec::new(),
    score_display_mode: ScoreDisplayMode::Binary,
    score: Some(1.0),
    weight,
    help_url: help_url.map(str::to_string),
  }
}

pub(crate) fn failed(
  id: &str,
  category: AuditCategory,
  title: &str,
  explanation: Option<&str>,
  items: Vec<AuditItem>,
) -> AuditResult {
  let (weight, help_url) = audit_metadata(id);
  AuditResult {
    id: id.into(),
    category,
    title: title.into(),
    passed: false,
    explanation: explanation.map(str::to_string),
    items,
    score_display_mode: ScoreDisplayMode::Binary,
    score: Some(0.0),
    weight,
    help_url: help_url.map(str::to_string),
  }
}

pub(crate) fn informative(
  id: &str,
  category: AuditCategory,
  title: &str,
  passed: bool,
  explanation: Option<&str>,
  items: Vec<AuditItem>,
) -> AuditResult {
  let (weight, help_url) = audit_metadata(id);
  AuditResult {
    id: id.into(),
    category,
    title: title.into(),
    passed,
    explanation: explanation.map(str::to_string),
    items,
    score_display_mode: ScoreDisplayMode::Informative,
    score: None,
    weight,
    help_url: help_url.map(str::to_string),
  }
}

pub(crate) fn not_applicable(id: &str, category: AuditCategory, title: &str) -> AuditResult {
  let (weight, help_url) = audit_metadata(id);
  AuditResult {
    id: id.into(),
    category,
    title: title.into(),
    passed: true,
    explanation: None,
    items: Vec::new(),
    score_display_mode: ScoreDisplayMode::NotApplicable,
    score: None,
    weight,
    help_url: help_url.map(str::to_string),
  }
}
