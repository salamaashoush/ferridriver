//! Unified Lighthouse-style page auditing: Performance, Accessibility,
//! Best Practices, SEO, and Security headers.
//!
//! Available when the `audit` Cargo feature is enabled (on by default).
//!
//! - [`Page::analyze_performance`] records a Chrome trace (plus optional JS/CSS
//!   coverage and Blink selector stats) and runs `ferridriver-perf` directly on
//!   the raw UTF-8 trace bytes from [`Page::stop_tracing_raw`] with zero
//!   intermediate `serde_json::Value` DOM parsing.
//! - [`Page::audit`] orchestrates Performance, Accessibility (`axe-core`), Best
//!   Practices, SEO, and Security header checks in one call, computes unified
//!   0–100 category scores, evaluates optional CI [`AuditBudget`] thresholds,
//!   and renders Markdown, terminal, or self-contained HTML reports.

use std::fmt::Write as _;
use std::path::PathBuf;

use crate::{
  AuditBudget, AuditCategory, AuditMetrics, AuditReport, AuditScores, BudgetViolation, PageQualityOptions,
  PageQualityReport, render_html_report, render_markdown_report, render_terminal_report,
};
use ferridriver_perf::{
  AnalyzeOptions, CoverageData, CoverageEntrySummary, Report as PerformanceReport, ScoringPreset,
};
use serde::{Deserialize, Serialize};

use ferridriver::accessibility::{AccessibilityOptions, AccessibilityReport};
use ferridriver::coverage::{CssCoverageEntry, JsCoverageEntry};
use ferridriver::error::{FerriError, Result};
use ferridriver::options::{LoadState, ViewportSize};
use ferridriver::page::Page;

use crate::page::PageAudits as _;

/// Chrome tracing category that enables Blink `SelectorStats` events for the
/// `SlowCSSSelector` insight.
pub const BLINK_SELECTOR_STATS_CATEGORY: &str = "disabled-by-default-blink.debug";

/// Exact Lighthouse 13.7.0 mobile emulated viewport (`412×823`, Moto G Power).
pub const LIGHTHOUSE_MOBILE_VIEWPORT: (u32, u32) = (412, 823);

/// Exact Lighthouse 13.7.0 mobile device scale factor (`1.75`).
pub const LIGHTHOUSE_MOBILE_DEVICE_SCALE_FACTOR: f64 = 1.75;

/// Exact Lighthouse 13.7.0 desktop emulated viewport (`1350×940`).
pub const LIGHTHOUSE_DESKTOP_VIEWPORT: (u32, u32) = (1350, 940);

/// Exact Lighthouse 13.7.0 desktop device scale factor (`1.0`).
pub const LIGHTHOUSE_DESKTOP_DEVICE_SCALE_FACTOR: f64 = 1.0;

/// Return the exact Lighthouse 13.7.0 viewport `(width, height)` for `preset`.
#[must_use]
pub const fn preset_viewport(preset: ScoringPreset) -> (u32, u32) {
  match preset {
    ScoringPreset::Mobile => LIGHTHOUSE_MOBILE_VIEWPORT,
    ScoringPreset::Desktop => LIGHTHOUSE_DESKTOP_VIEWPORT,
  }
}

/// Return the exact Lighthouse 13.7.0 device scale factor for `preset`.
#[must_use]
pub const fn preset_device_scale_factor(preset: ScoringPreset) -> f64 {
  match preset {
    ScoringPreset::Mobile => LIGHTHOUSE_MOBILE_DEVICE_SCALE_FACTOR,
    ScoringPreset::Desktop => LIGHTHOUSE_DESKTOP_DEVICE_SCALE_FACTOR,
  }
}

const DEFAULT_SETTLE_FRAMES: u32 = 3;
const DEFAULT_REPORT_ITEMS: usize = 5;

const fn default_settle_frames() -> u32 {
  DEFAULT_SETTLE_FRAMES
}

const fn default_emulate_viewport() -> bool {
  true
}

/// Page-side settle helper: wait (up to 2 s) for pending `<img>` loads, wait
/// briefly for web fonts and `first-contentful-paint`, and flush `frames`
/// `requestAnimationFrame` callbacks plus a macrotask tick so Chrome commits
/// FCP/LCP paint markers into the trace before `Tracing.end`.
const SETTLE_FRAMES_JS: &str = r"
(async (frames) => {
  try {
    const imgs = Array.from(document.images || []).filter(i => !i.complete);
    if (imgs.length) {
      const allImgs = Promise.all(imgs.map(img => new Promise(resolve => {
        if (img.complete) return resolve();
        img.addEventListener('load', resolve, { once: true });
        img.addEventListener('error', resolve, { once: true });
      })));
      await Promise.race([allImgs, new Promise(resolve => setTimeout(resolve, 2000))]);
    }
    if (document.fonts && document.fonts.ready) {
      await Promise.race([document.fonts.ready, new Promise(resolve => setTimeout(resolve, 500))]);
    }
    if (typeof performance !== 'undefined' && performance.getEntriesByType) {
      const hasFcp = () => performance.getEntriesByType('paint').some(e => e.name === 'first-contentful-paint');
      if (!hasFcp() && typeof PerformanceObserver !== 'undefined') {
        await new Promise(resolve => {
          let done = false;
          const finish = () => { if (!done) { done = true; try { obs.disconnect(); } catch (_) {} resolve(); } };
          const obs = new PerformanceObserver(list => {
            if (list.getEntries().some(e => e.name === 'first-contentful-paint')) finish();
          });
          try {
            obs.observe({ type: 'paint', buffered: true });
          } catch (_) {
            finish();
            return;
          }
          setTimeout(finish, 500);
        });
      }
    }
    const count = Math.max(0, frames | 0);
    for (let i = 0; i < count; i++) {
      await new Promise(resolve => requestAnimationFrame(() => resolve()));
    }
    await new Promise(resolve => setTimeout(resolve, 0));
  } catch (_) {}
})
";

/// Options for [`Page::analyze_performance`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerformanceOptions {
  /// Optional URL to navigate to while tracing. When `None`, traces either a
  /// reload (if [`Self::reload`] is `true`) or the already-loaded page.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  /// Reload the current page while tracing when [`Self::url`] is `None`.
  /// Defaults to `false`.
  #[serde(default)]
  pub reload: bool,
  /// Lighthouse scoring and Lantern throttling preset. Defaults to
  /// [`ScoringPreset::Mobile`].
  #[serde(default)]
  pub preset: ScoringPreset,
  /// Collect V8 JS and Blink CSS coverage during the trace to power
  /// `UnusedJavaScript` and `UnusedCSS` insights. Defaults to `false`.
  #[serde(default)]
  pub include_coverage: bool,
  /// Enable Blink CSS selector statistics (`disabled-by-default-blink.debug`)
  /// during the trace for the `SlowCSSSelector` insight. Defaults to `false`.
  #[serde(default)]
  pub include_selector_stats: bool,
  /// Optional file path to save the raw Chrome trace JSON bytes to.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub save_trace_path: Option<PathBuf>,
  /// Number of `requestAnimationFrame` cycles to wait after load (and image
  /// settling) so FCP/LCP paint markers commit before stopping the trace.
  /// Defaults to `3`.
  #[serde(default = "default_settle_frames")]
  pub settle_frames: u32,
  /// Optional custom Chrome trace categories override. When `None`, uses
  /// [`ferridriver::trace_categories::DEFAULT`].
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub categories: Option<Vec<String>>,
}

impl Default for PerformanceOptions {
  fn default() -> Self {
    Self {
      url: None,
      reload: false,
      preset: ScoringPreset::Mobile,
      include_coverage: false,
      include_selector_stats: false,
      save_trace_path: None,
      settle_frames: DEFAULT_SETTLE_FRAMES,
      categories: None,
    }
  }
}

/// Top-level Lighthouse category selector for [`Page::audit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuditCategorySelection {
  Performance,
  Accessibility,
  BestPractices,
  Seo,
}

/// Options for [`Page::audit`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditOptions {
  /// Optional URL to navigate to before/during auditing.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  /// Whether to reload when [`Self::url`] is `None`. Defaults to `true` when
  /// [`AuditCategorySelection::Performance`] is selected and `url` is `None`,
  /// otherwise `false`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub reload: Option<bool>,
  /// Lighthouse performance scoring preset. Defaults to
  /// [`ScoringPreset::Mobile`].
  #[serde(default)]
  pub preset: ScoringPreset,
  /// Categories to include. Empty runs all four (`Performance`,
  /// `Accessibility`, `BestPractices`, `Seo`).
  #[serde(default)]
  pub categories: Vec<AuditCategorySelection>,
  /// Collect JS & CSS coverage during the performance trace.
  #[serde(default)]
  pub include_coverage: bool,
  /// Enable Blink CSS selector stats during the performance trace.
  #[serde(default)]
  pub include_selector_stats: bool,
  /// Optional path to write the raw Chrome performance trace JSON.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub save_trace_path: Option<PathBuf>,
  /// Options forwarded to [`Page::check_accessibility`].
  #[serde(default)]
  pub accessibility: AccessibilityOptions,
  /// Options forwarded to [`Page::check_page_quality`].
  #[serde(default)]
  pub page_quality: PageQualityOptions,
  /// Optional CI budget thresholds evaluated against the combined scores and
  /// Core Web Vitals.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub budget: Option<AuditBudget>,
  /// Emulate the Lighthouse 13.7.0 viewport for [`Self::preset`] (`412×823`
  /// Mobile / `1350×940` Desktop) during the audit and restore the caller's
  /// prior viewport afterwards. Defaults to `true`.
  #[serde(default = "default_emulate_viewport")]
  pub emulate_viewport: bool,
}

impl Default for AuditOptions {
  fn default() -> Self {
    Self {
      url: None,
      reload: None,
      preset: ScoringPreset::default(),
      categories: Vec::new(),
      include_coverage: false,
      include_selector_stats: false,
      save_trace_path: None,
      accessibility: AccessibilityOptions::default(),
      page_quality: PageQualityOptions::default(),
      budget: None,
      emulate_viewport: default_emulate_viewport(),
    }
  }
}

/// Combined result returned by [`Page::audit`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedAuditReport {
  pub url: String,
  pub preset: ScoringPreset,
  pub scores: AuditScores,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub metrics: Option<AuditMetrics>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub performance: Option<PerformanceReport>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessibility: Option<AccessibilityReport>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessibility_error: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page_quality: Option<PageQualityReport>,
  pub budget_violations: Vec<BudgetViolation>,
}

impl UnifiedAuditReport {
  /// Returns `true` when no configured [`AuditBudget`] thresholds were
  /// violated (or when no budget was supplied).
  #[must_use]
  pub fn passed_budget(&self) -> bool {
    self.budget_violations.is_empty()
  }

  /// Convert into a pure-Rust [`crate::AuditReport`] so all
  /// `ferridriver-audits` renderers work seamlessly.
  #[must_use]
  pub fn to_audit_report(&self) -> AuditReport {
    AuditReport {
      url: self.url.clone(),
      title: None,
      scores: self.scores,
      metrics: self.metrics.clone().unwrap_or_default(),
      quality: self.page_quality.clone().unwrap_or_default(),
      budget_violations: self.budget_violations.clone(),
    }
  }

  /// Render a compact, LLM-friendly Markdown summary combining the unified
  /// scorecard, page-quality checks, performance insights, and accessibility
  /// findings.
  #[must_use]
  pub fn to_markdown(&self) -> String {
    let mut out = render_markdown_report(&self.to_audit_report(), DEFAULT_REPORT_ITEMS);
    if let Some(perf) = &self.performance {
      out.push('\n');
      out.push_str(&perf.to_markdown(DEFAULT_REPORT_ITEMS));
    }
    if let Some(a11y) = &self.accessibility {
      out.push('\n');
      out.push_str(&a11y.to_markdown(DEFAULT_REPORT_ITEMS));
    } else if let Some(err) = &self.accessibility_error {
      let _ = writeln!(out, "\n## Accessibility\n\n> Skipped: {err}");
    }
    out
  }

  /// Render a human-readable terminal scorecard.
  #[must_use]
  pub fn to_terminal(&self) -> String {
    let mut out = render_terminal_report(&self.to_audit_report(), DEFAULT_REPORT_ITEMS);
    if let Some(err) = &self.accessibility_error {
      let _ = writeln!(out, "\n  Accessibility skipped: {err}");
    }
    out
  }

  /// Render a self-contained single-file HTML Lighthouse-style scorecard.
  #[must_use]
  pub fn to_html(&self) -> String {
    render_html_report(&self.to_audit_report())
  }
}

fn resolve_trace_categories(custom: Option<Vec<String>>, include_selector_stats: bool) -> Option<Vec<String>> {
  match (custom, include_selector_stats) {
    (Some(mut cats), true) => {
      if !cats.iter().any(|c| c == BLINK_SELECTOR_STATS_CATEGORY) {
        cats.push(BLINK_SELECTOR_STATS_CATEGORY.to_string());
      }
      Some(cats)
    },
    (Some(cats), false) => Some(cats),
    (None, true) => {
      let mut cats: Vec<String> = ferridriver::trace_categories::DEFAULT
        .iter()
        .map(|s| (*s).to_string())
        .collect();
      cats.push(BLINK_SELECTOR_STATS_CATEGORY.to_string());
      Some(cats)
    },
    (None, false) => None,
  }
}

fn build_coverage_data(js_entries: Vec<JsCoverageEntry>, css_entries: Vec<CssCoverageEntry>) -> CoverageData {
  let to_u64 = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);

  let js = js_entries
    .into_iter()
    .filter(|entry| !entry.url.is_empty())
    .map(|entry| {
      let total = to_u64(entry.total_bytes());
      let unused = to_u64(entry.unused_bytes());
      CoverageEntrySummary {
        url: entry.url,
        total_bytes: total,
        used_bytes: total.saturating_sub(unused),
        unused_bytes: unused,
      }
    })
    .collect();

  let css = css_entries
    .into_iter()
    .filter(|entry| !entry.url.is_empty())
    .map(|entry| {
      let total = to_u64(entry.total_bytes());
      let unused = to_u64(entry.unused_bytes());
      CoverageEntrySummary {
        url: entry.url,
        total_bytes: total,
        used_bytes: total.saturating_sub(unused),
        unused_bytes: unused,
      }
    })
    .collect();

  CoverageData { js, css }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResolvedCategories(u8);

impl ResolvedCategories {
  const PERFORMANCE: u8 = 1 << 0;
  const ACCESSIBILITY: u8 = 1 << 1;
  const BEST_PRACTICES: u8 = 1 << 2;
  const SEO: u8 = 1 << 3;
  const ALL: u8 = Self::PERFORMANCE | Self::ACCESSIBILITY | Self::BEST_PRACTICES | Self::SEO;

  fn from_selection(categories: &[AuditCategorySelection]) -> Self {
    if categories.is_empty() {
      return Self(Self::ALL);
    }
    let mut mask = 0_u8;
    for category in categories {
      mask |= match category {
        AuditCategorySelection::Performance => Self::PERFORMANCE,
        AuditCategorySelection::Accessibility => Self::ACCESSIBILITY,
        AuditCategorySelection::BestPractices => Self::BEST_PRACTICES,
        AuditCategorySelection::Seo => Self::SEO,
      };
    }
    Self(mask)
  }

  const fn performance(self) -> bool {
    (self.0 & Self::PERFORMANCE) != 0
  }

  const fn accessibility(self) -> bool {
    (self.0 & Self::ACCESSIBILITY) != 0
  }

  const fn best_practices(self) -> bool {
    (self.0 & Self::BEST_PRACTICES) != 0
  }

  const fn seo(self) -> bool {
    (self.0 & Self::SEO) != 0
  }

  const fn wants_page_quality(self) -> bool {
    self.best_practices() || self.seo()
  }

  const fn has_non_accessibility(self) -> bool {
    self.performance() || self.best_practices() || self.seo()
  }
}

/// The thresholds of `budget` on a category that was audited and gave no
/// value: a check that could not be made is not one that passed.
fn unmeasured(
  budget: &AuditBudget,
  selected: ResolvedCategories,
  scores: &AuditScores,
  metrics: &AuditMetrics,
) -> Vec<BudgetViolation> {
  let at_least = |min: u8| format!(">= {min}");
  let within = |max: f64| format!("<= {max:.0}ms");
  let checks = [
    (
      "performance",
      selected.performance(),
      scores.performance.is_none(),
      budget.min_performance.map(at_least),
    ),
    (
      "accessibility",
      selected.accessibility(),
      scores.accessibility.is_none(),
      budget.min_accessibility.map(at_least),
    ),
    (
      "best-practices",
      selected.best_practices(),
      scores.best_practices.is_none(),
      budget.min_best_practices.map(at_least),
    ),
    (
      "seo",
      selected.seo(),
      scores.seo.is_none(),
      budget.min_seo.map(at_least),
    ),
    (
      "security",
      selected.best_practices(),
      scores.security.is_none(),
      budget.min_security.map(at_least),
    ),
    (
      "lcp",
      selected.performance(),
      metrics.lcp_ms.is_none(),
      budget.max_lcp_ms.map(within),
    ),
    (
      "fcp",
      selected.performance(),
      metrics.fcp_ms.is_none(),
      budget.max_fcp_ms.map(within),
    ),
    (
      "tbt",
      selected.performance(),
      metrics.tbt_ms.is_none(),
      budget.max_tbt_ms.map(within),
    ),
    (
      "cls",
      selected.performance(),
      metrics.cls.is_none(),
      budget.max_cls.map(|max| format!("<= {max:.3}")),
    ),
    (
      "a11y-violations",
      selected.accessibility(),
      metrics.a11y_violations.is_none(),
      budget.max_a11y_violations.map(|max| format!("<= {max}")),
    ),
  ];
  checks
    .into_iter()
    .filter(|(_, asked, missing, _)| *asked && *missing)
    .filter_map(|(metric, _, _, threshold)| {
      Some(BudgetViolation {
        metric: metric.into(),
        actual: "not measured".into(),
        threshold: threshold?,
      })
    })
    .collect()
}

fn build_unified_report(
  url: String,
  preset: ScoringPreset,
  performance: Option<PerformanceReport>,
  accessibility: Option<AccessibilityReport>,
  accessibility_error: Option<String>,
  page_quality: Option<PageQualityReport>,
  budget: Option<(&AuditBudget, ResolvedCategories)>,
) -> UnifiedAuditReport {
  let mut scores = page_quality.as_ref().map_or_default(|pq| AuditScores::from(pq.scores));
  scores.performance = performance.as_ref().and_then(|p| p.score.as_ref().map(|s| s.overall));
  scores.accessibility = accessibility.as_ref().and_then(AccessibilityReport::lighthouse_score);

  let measured = AuditMetrics {
    lcp_ms: performance.as_ref().and_then(|p| {
      p.simulated
        .as_ref()
        .and_then(|s| s.lcp_ms)
        .or(p.metrics.largest_contentful_paint)
    }),
    fcp_ms: performance.as_ref().and_then(|p| {
      p.simulated
        .as_ref()
        .and_then(|s| s.fcp_ms)
        .or(p.metrics.first_contentful_paint)
    }),
    tbt_ms: performance.as_ref().and_then(|p| {
      p.simulated
        .as_ref()
        .and_then(|s| s.tbt_ms)
        .or(p.metrics.total_blocking_time)
    }),
    cls: performance.as_ref().map(|p| p.metrics.cumulative_layout_shift),
    a11y_violations: accessibility.as_ref().map(AccessibilityReport::violation_count),
  };
  let has_metrics = measured.lcp_ms.is_some()
    || measured.fcp_ms.is_some()
    || measured.tbt_ms.is_some()
    || measured.cls.is_some()
    || measured.a11y_violations.is_some();

  let budget_violations = budget.map_or_default(|(b, selected)| {
    let mut violations = b.evaluate(&scores, &measured);
    violations.extend(unmeasured(b, selected, &scores, &measured));
    violations
  });

  UnifiedAuditReport {
    url,
    preset,
    scores,
    metrics: has_metrics.then_some(measured),
    performance,
    accessibility,
    accessibility_error,
    page_quality,
    budget_violations,
  }
}

pub(crate) async fn analyze_performance_impl(page: &Page, opts: PerformanceOptions) -> Result<PerformanceReport> {
  let mut js_cov_started = false;
  let mut css_cov_started = false;

  if opts.include_coverage {
    let coverage = page.coverage();
    coverage.start_js_coverage().reset_on_navigation(true).await?;
    js_cov_started = true;
    if let Err(err) = coverage.start_css_coverage().reset_on_navigation(true).await {
      let _ = coverage.stop_js_coverage().await;
      return Err(err);
    }
    css_cov_started = true;
  }

  let categories = resolve_trace_categories(opts.categories, opts.include_selector_stats);
  let tracing = ferridriver::options::PageTracingOptions { categories };
  if let Err(err) = page.start_tracing().options(tracing).await {
    cleanup_coverage(page, js_cov_started, css_cov_started).await;
    return Err(err);
  }

  let nav_result = if let Some(ref url) = opts.url {
    page.goto(url).wait_until(LoadState::Load).await.map(|_| ())
  } else if opts.reload {
    page.reload().wait_until(LoadState::Load).await.map(|_| ())
  } else {
    Ok(())
  };
  if let Err(err) = nav_result {
    let _ = page.stop_tracing_raw().await;
    cleanup_coverage(page, js_cov_started, css_cov_started).await;
    return Err(err);
  }

  // Best-effort settle: wait for in-flight images and N animation frames so
  // FCP/LCP paint markers commit before ending the trace. Never fail the
  // audit if the page/frame closed mid-settle.
  if let Ok(arg) = ferridriver::protocol::serializers::argument_from_serde(&opts.settle_frames) {
    let _ = page.evaluate_serialized(SETTLE_FRAMES_JS, arg, Some(true)).await;
  }

  let raw_bytes = match page.stop_tracing_raw().await {
    Ok(bytes) => bytes,
    Err(err) => {
      cleanup_coverage(page, js_cov_started, css_cov_started).await;
      return Err(err);
    },
  };

  let coverage = if opts.include_coverage {
    let cov = page.coverage();
    let js_entries = if js_cov_started {
      cov.stop_js_coverage().await?
    } else {
      Vec::new()
    };
    let css_entries = if css_cov_started {
      cov.stop_css_coverage().await?
    } else {
      Vec::new()
    };
    Some(build_coverage_data(js_entries, css_entries))
  } else {
    None
  };

  if let Some(ref path) = opts.save_trace_path {
    if let Some(parent) = path.parent()
      && !parent.as_os_str().is_empty()
    {
      tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(path, &raw_bytes).await?;
  }

  let analyze_opts = AnalyzeOptions {
    preset: opts.preset,
    coverage: coverage.as_ref(),
    ..AnalyzeOptions::default()
  };
  ferridriver_perf::analyze_json_with_options(&raw_bytes, &analyze_opts)
    .map_err(|e| FerriError::backend(format!("failed to analyze performance trace: {e}")))
}

async fn cleanup_coverage(page: &Page, js_started: bool, css_started: bool) {
  if !js_started && !css_started {
    return;
  }
  let cov = page.coverage();
  if js_started {
    let _ = cov.stop_js_coverage().await;
  }
  if css_started {
    let _ = cov.stop_css_coverage().await;
  }
}

pub(crate) async fn audit_impl(page: &Page, opts: AuditOptions) -> Result<UnifiedAuditReport> {
  let saved_viewport = if opts.emulate_viewport {
    let current = page.viewport_size();
    let (target_w, target_h) = preset_viewport(opts.preset);
    let target = ViewportSize::from((i64::from(target_w), i64::from(target_h)));
    if current == Some(target) {
      None
    } else {
      page.set_viewport_size(target).await?;
      current
    }
  } else {
    None
  };

  let outcome = Box::pin(run_audit_body(page, opts)).await;

  if let Some(size) = saved_viewport {
    let _ = page.set_viewport_size(size).await;
  }

  outcome
}

async fn run_audit_body(page: &Page, opts: AuditOptions) -> Result<UnifiedAuditReport> {
  let selected = ResolvedCategories::from_selection(&opts.categories);

  let performance = if selected.performance() {
    let should_reload = opts.reload.unwrap_or_else(|| opts.url.is_none());
    let perf_opts = PerformanceOptions {
      url: opts.url.clone(),
      reload: should_reload,
      preset: opts.preset,
      include_coverage: opts.include_coverage,
      include_selector_stats: opts.include_selector_stats,
      save_trace_path: opts.save_trace_path.clone(),
      ..PerformanceOptions::default()
    };
    Some(analyze_performance_impl(page, perf_opts).await?)
  } else {
    let should_reload = opts.reload.unwrap_or(false);
    if let Some(ref url) = opts.url {
      page.goto(url).wait_until(LoadState::Load).await?;
    } else if should_reload {
      page.reload().wait_until(LoadState::Load).await?;
    }
    None
  };

  let page_quality = if selected.wants_page_quality() {
    let mut pq_opts = opts.page_quality;
    if pq_opts.categories.is_empty() && (selected.best_practices() != selected.seo()) {
      pq_opts.categories = vec![if selected.best_practices() {
        AuditCategory::BestPractices
      } else {
        AuditCategory::Seo
      }];
    }
    Some(page.check_page_quality().options(pq_opts).await?)
  } else {
    None
  };

  let mut accessibility = None;
  let mut accessibility_error = None;
  if selected.accessibility() {
    match page.check_accessibility().options(opts.accessibility).await {
      Ok(report) => {
        accessibility = Some(report);
      },
      Err(err) if selected.has_non_accessibility() && err.is_unsupported() => {
        accessibility_error = Some(err.to_string());
      },
      Err(err) => return Err(err),
    }
  }

  let url = performance
    .as_ref()
    .map(|p| p.url.as_str())
    .filter(|u| !u.is_empty())
    .map_or_else(|| page.url(), str::to_string);

  Ok(build_unified_report(
    url,
    opts.preset,
    performance,
    accessibility,
    accessibility_error,
    page_quality,
    opts.budget.as_ref().map(|budget| (budget, selected)),
  ))
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferridriver::accessibility::{AccessibilityNode, AccessibilityRule};
  use ferridriver::coverage::CoverageRange;
  use serde_json::json;

  #[test]
  fn performance_options_defaults_and_trace_category_resolution() {
    let opts = PerformanceOptions::default();
    assert!(opts.url.is_none());
    assert!(!opts.reload);
    assert_eq!(opts.preset, ScoringPreset::Mobile);
    assert!(!opts.include_coverage);
    assert!(!opts.include_selector_stats);
    assert!(opts.save_trace_path.is_none());
    assert_eq!(opts.settle_frames, 3);
    assert!(opts.categories.is_none());

    // Default without selector stats stays None (uses trace_categories::DEFAULT).
    assert!(resolve_trace_categories(None, false).is_none());

    // Selector stats appends blink debug category to DEFAULT.
    let with_stats = resolve_trace_categories(None, true);
    assert!(
      with_stats
        .as_ref()
        .is_some_and(|cats| cats.iter().any(|c| c == BLINK_SELECTOR_STATS_CATEGORY)
          && cats.len() == ferridriver::trace_categories::DEFAULT.len() + 1)
    );

    // Custom categories with selector stats does not duplicate if already present.
    let custom = vec![
      "-*".to_string(),
      BLINK_SELECTOR_STATS_CATEGORY.to_string(),
      "devtools.timeline".to_string(),
    ];
    let resolved = resolve_trace_categories(Some(custom), true);
    assert_eq!(
      resolved.as_ref().map(|cats| cats
        .iter()
        .filter(|c| c.as_str() == BLINK_SELECTOR_STATS_CATEGORY)
        .count()),
      Some(1)
    );
  }

  #[test]
  fn build_coverage_data_maps_js_and_css_entries() {
    let js_entries = vec![
      JsCoverageEntry {
        url: "https://site.example/app.js".into(),
        script_id: "1".into(),
        source: Some("a".repeat(100)),
        functions: serde_json::from_value(json!([{
          "functionName": "",
          "ranges": [
            { "startOffset": 0, "endOffset": 100, "count": 1 },
            { "startOffset": 40, "endOffset": 100, "count": 0 }
          ]
        }]))
        .unwrap(),
      },
      // Anonymous script without URL is filtered out.
      JsCoverageEntry {
        url: String::new(),
        script_id: "2".into(),
        source: Some("x".repeat(50)),
        functions: Vec::new(),
      },
    ];
    let css_entries = vec![CssCoverageEntry {
      url: "https://site.example/app.css".into(),
      text: Some("b".repeat(200)),
      ranges: vec![CoverageRange { start: 0, end: 50 }],
    }];

    let data = build_coverage_data(js_entries, css_entries);
    assert_eq!(data.js.len(), 1);
    assert_eq!(data.js[0].url, "https://site.example/app.js");
    assert_eq!(data.js[0].total_bytes, 100);
    assert_eq!(data.js[0].used_bytes, 40);
    assert_eq!(data.js[0].unused_bytes, 60);

    assert_eq!(data.css.len(), 1);
    assert_eq!(data.css[0].url, "https://site.example/app.css");
    assert_eq!(data.css[0].total_bytes, 200);
    assert_eq!(data.css[0].used_bytes, 50);
    assert_eq!(data.css[0].unused_bytes, 150);
  }

  #[test]
  fn resolved_categories_handles_empty_and_subsets() {
    let all = ResolvedCategories::from_selection(&[]);
    assert!(all.performance() && all.accessibility() && all.best_practices() && all.seo());
    assert!(all.wants_page_quality());
    assert!(all.has_non_accessibility());

    let a11y_only = ResolvedCategories::from_selection(&[AuditCategorySelection::Accessibility]);
    assert!(a11y_only.accessibility());
    assert!(!a11y_only.performance() && !a11y_only.best_practices() && !a11y_only.seo());
    assert!(!a11y_only.wants_page_quality());
    assert!(!a11y_only.has_non_accessibility());
  }

  #[test]
  fn a_budget_is_not_met_by_what_was_not_measured() {
    let budget = AuditBudget {
      min_accessibility: Some(90),
      max_a11y_violations: Some(0),
      ..Default::default()
    };
    let unmet = |categories: &[AuditCategorySelection]| {
      let report = build_unified_report(
        "https://site.example/".into(),
        ScoringPreset::Mobile,
        None,
        None,
        Some("axe-core is not installed".into()),
        None,
        Some((&budget, ResolvedCategories::from_selection(categories))),
      );
      let unmet = report.budget_violations.into_iter();
      unmet.map(|v| (v.metric, v.actual)).collect::<Vec<_>>()
    };
    let not_measured = |metric: &str| (metric.to_string(), "not measured".to_string());
    assert_eq!(
      unmet(&[]),
      [not_measured("accessibility"), not_measured("a11y-violations")]
    );
    assert!(
      unmet(&[AuditCategorySelection::Seo]).is_empty(),
      "a budget may name categories this audit leaves out"
    );
  }

  #[test]
  fn unified_audit_report_scores_budget_and_renderers() {
    let quality = crate::run_with_options(
      &crate::Artifacts {
        url: "https://site.example/".into(),
        document_title: "Example".into(),
        ..Default::default()
      },
      &PageQualityOptions::default(),
    );
    let a11y = AccessibilityReport {
      violations: vec![AccessibilityRule {
        id: "image-alt".into(),
        impact: Some("critical".into()),
        help: "Images must have alternate text".into(),
        help_url: "https://dequeuniversity.com/rules/axe/4.12/image-alt".into(),
        tags: vec!["wcag2a".into()],
        nodes: vec![AccessibilityNode {
          target: vec!["img.hero".into()],
          html: "<img class=\"hero\" src=\"/hero.png\">".into(),
          failure_summary: "Fix any of the following: Element does not have an alt attribute".into(),
        }],
      }],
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
    };
    let budget = AuditBudget {
      min_accessibility: Some(90),
      max_a11y_violations: Some(0),
      ..Default::default()
    };

    let report = build_unified_report(
      "https://site.example/".into(),
      ScoringPreset::Desktop,
      None,
      Some(a11y),
      None,
      Some(quality),
      Some((&budget, ResolvedCategories::from_selection(&[]))),
    );
    assert_eq!(report.scores.accessibility, Some(41));
    assert_eq!(report.metrics.as_ref().and_then(|m| m.a11y_violations), Some(1));
    assert!(!report.passed_budget());
    assert_eq!(report.budget_violations.len(), 2);

    let audit_report = report.to_audit_report();
    assert_eq!(audit_report.url, "https://site.example/");
    assert_eq!(audit_report.scores.accessibility, Some(41));

    let md = report.to_markdown();
    assert!(md.contains("https://site.example/"), "{md}");
    assert!(md.contains("Budget Violations"), "{md}");
    assert!(md.contains("Accessibility Report"), "{md}");

    let term = report.to_terminal();
    assert!(term.contains("FERRIDRIVER AUDIT REPORT"), "{term}");
    assert!(term.contains("BUDGET VIOLATIONS"), "{term}");

    let html = report.to_html();
    assert!(html.contains("<!DOCTYPE html>"), "{html}");
    assert!(html.contains("https://site.example/"), "{html}");

    // Also verify accessibility_error renders gracefully when axe is skipped.
    let skipped = build_unified_report(
      "https://site.example/".into(),
      ScoringPreset::Mobile,
      None,
      None,
      Some("axe-core is not installed".into()),
      None,
      None,
    );
    assert!(skipped.passed_budget());
    assert!(skipped.to_markdown().contains("Skipped: axe-core is not installed"));
    assert!(
      skipped
        .to_terminal()
        .contains("Accessibility skipped: axe-core is not installed")
    );
  }

  #[test]
  fn lighthouse_viewport_presets_and_emulate_viewport_defaults() -> serde_json::Result<()> {
    assert_eq!(LIGHTHOUSE_MOBILE_VIEWPORT, (412, 823));
    assert_eq!(LIGHTHOUSE_DESKTOP_VIEWPORT, (1350, 940));
    assert_eq!(preset_viewport(ScoringPreset::Mobile), (412, 823));
    assert_eq!(preset_viewport(ScoringPreset::Desktop), (1350, 940));
    assert!((preset_device_scale_factor(ScoringPreset::Mobile) - 1.75).abs() < f64::EPSILON);
    assert!((preset_device_scale_factor(ScoringPreset::Desktop) - 1.0).abs() < f64::EPSILON);

    // Default `AuditOptions` enables Lighthouse viewport emulation.
    assert!(AuditOptions::default().emulate_viewport);

    // Backwards-compatible serde: missing field defaults to `true`, explicit `false` disables.
    let from_empty: AuditOptions = serde_json::from_str("{}")?;
    assert!(from_empty.emulate_viewport);
    let disabled: AuditOptions = serde_json::from_str(r#"{"emulateViewport":false}"#)?;
    assert!(!disabled.emulate_viewport);
    Ok(())
  }

  #[test]
  fn unified_audit_report_prefers_simulated_metrics_with_observed_fallback() {
    let base_perf = || {
      let mut perf = ferridriver_perf::analyze_values(&[]);
      perf.url = "https://site.example/".into();
      perf.metrics = ferridriver_perf::Metrics {
        first_contentful_paint: Some(120.0),
        largest_contentful_paint: Some(250.0),
        total_blocking_time: Some(15.0),
        cumulative_layout_shift: 0.02,
        ..Default::default()
      };
      perf
    };

    // When Lantern simulated projections are present, use them for FCP/LCP/TBT.
    let mut with_sim = base_perf();
    with_sim.simulated = Some(ferridriver_perf::SimulatedMetrics {
      preset: "mobile".into(),
      fcp_ms: Some(1450.0),
      lcp_ms: Some(2300.0),
      tbt_ms: Some(85.0),
    });
    let sim_report = build_unified_report(
      "https://site.example/".into(),
      ScoringPreset::Mobile,
      Some(with_sim),
      None,
      None,
      None,
      None,
    );
    assert_eq!(sim_report.metrics.as_ref().and_then(|m| m.fcp_ms), Some(1450.0));
    assert_eq!(sim_report.metrics.as_ref().and_then(|m| m.lcp_ms), Some(2300.0));
    assert_eq!(sim_report.metrics.as_ref().and_then(|m| m.tbt_ms), Some(85.0));
    assert_eq!(sim_report.metrics.as_ref().and_then(|m| m.cls), Some(0.02));

    // When simulated metrics are absent (or partially absent), fall back to observed.
    let mut partial_sim = base_perf();
    partial_sim.simulated = Some(ferridriver_perf::SimulatedMetrics {
      preset: "desktop".into(),
      fcp_ms: Some(410.0),
      lcp_ms: None,
      tbt_ms: None,
    });
    let fallback_report = build_unified_report(
      "https://site.example/".into(),
      ScoringPreset::Desktop,
      Some(partial_sim),
      None,
      None,
      None,
      None,
    );
    assert_eq!(fallback_report.metrics.as_ref().and_then(|m| m.fcp_ms), Some(410.0));
    assert_eq!(fallback_report.metrics.as_ref().and_then(|m| m.lcp_ms), Some(250.0));
    assert_eq!(fallback_report.metrics.as_ref().and_then(|m| m.tbt_ms), Some(15.0));
  }
}
