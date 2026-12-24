//! `ferridriver audit` — Lighthouse-style page auditing, CI quality budgets,
//! and offline Chrome trace / V8 heap snapshot analysis.

use ferridriver_audits::PageAudits as _;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use ferridriver::accessibility::AccessibilityReport;
use ferridriver::coverage::{CoverageRange, CssCoverageEntry, FunctionCoverage, JsCoverageEntry};
use ferridriver::options::{
  BrowserContextOptions, BrowserKind, BrowserSelection, LaunchOptions, StorageStateInput, ViewportOption,
};
use ferridriver_audits::audit::{
  AuditCategorySelection, AuditOptions, BLINK_SELECTOR_STATS_CATEGORY, UnifiedAuditReport, preset_device_scale_factor,
  preset_viewport,
};
use ferridriver_audits::heap::{HeapSnapshot, LeakOptions};
use ferridriver_audits::{AuditBudget, AuditMetrics, AuditScores, PageQualityReport};
use ferridriver_config::FerridriverConfig;
use ferridriver_perf::{self, AnalyzeOptions, CoverageData, CoverageEntrySummary, ScoringPreset};
use ferridriver_session::{ScriptKind, ScriptRequest};
use serde::Deserialize;

use crate::cli::{self, AuditFormat, OfflineAuditFormat};
use crate::commands::{instance, session};
use crate::ui;

const TRACE_REPORT_MAX_ITEMS: usize = 10;
const DEFAULT_HEAP_TOP_CLASSES: usize = 15;

pub(crate) async fn run(config: FerridriverConfig, args: cli::AuditArgs) -> anyhow::Result<()> {
  match args.subcommand {
    Some(cli::AuditSubcommand::Trace(trace_args)) => run_trace(trace_args).await,
    Some(cli::AuditSubcommand::Heap(heap_args)) => run_heap(heap_args).await,
    None => Box::pin(run_live(config, args)).await,
  }
}

// ── Offline: `ferridriver audit trace` ───────────────────────────────────────

async fn run_trace(args: cli::AuditTraceArgs) -> anyhow::Result<()> {
  let bytes = tokio::fs::read(&args.file)
    .await
    .with_context(|| format!("reading trace {}", args.file.display()))?;
  let opts = AnalyzeOptions {
    preset: args.preset.into(),
    ..AnalyzeOptions::default()
  };
  let report = ferridriver_perf::analyze_json_with_options(&bytes, &opts)
    .map_err(|e| anyhow::anyhow!("analyzing trace {}: {e}", args.file.display()))?;

  let format = OfflineAuditFormat::resolve(args.format.as_deref(), ui::json());
  let rendered = if let Some(key) = args.insight.as_deref() {
    let Some(insight) = report.insight(key) else {
      let available: Vec<&str> = report.insights.iter().map(|i| i.key.as_str()).collect();
      return Err(crate::error::usage(format!(
        "unknown insight '{key}' in {}; available insights: {}",
        args.file.display(),
        available.join(", ")
      )));
    };
    match format {
      OfflineAuditFormat::Json => serde_json::to_string_pretty(insight)?,
      OfflineAuditFormat::Markdown => insight.to_markdown(None),
    }
  } else {
    match format {
      OfflineAuditFormat::Json => serde_json::to_string_pretty(&report)?,
      OfflineAuditFormat::Markdown => report.to_markdown(TRACE_REPORT_MAX_ITEMS),
    }
  };

  emit_output(&rendered, args.output.as_deref(), "trace analysis").await
}

// ── Offline: `ferridriver audit heap` ────────────────────────────────────────

async fn run_heap(args: cli::AuditHeapArgs) -> anyhow::Result<()> {
  let before = HeapSnapshot::from_file(&args.snapshot)
    .await
    .with_context(|| format!("loading heap snapshot {}", args.snapshot.display()))?;
  let format = OfflineAuditFormat::resolve(args.format.as_deref(), ui::json());

  let rendered = if let Some(after_path) = args.diff.as_deref() {
    let after = HeapSnapshot::from_file(after_path)
      .await
      .with_context(|| format!("loading heap snapshot {}", after_path.display()))?;
    let mut opts = LeakOptions::default();
    if let Some(top) = args.top {
      opts.top_classes = top;
    }
    let report = after.detect_leaks(&before, &opts);
    match format {
      OfflineAuditFormat::Json => serde_json::to_string_pretty(&report)?,
      OfflineAuditFormat::Markdown => report.to_markdown(),
    }
  } else {
    let top = args.top.unwrap_or(DEFAULT_HEAP_TOP_CLASSES);
    let report = before.summary_report(top);
    match format {
      OfflineAuditFormat::Json => serde_json::to_string_pretty(&report)?,
      OfflineAuditFormat::Markdown => report.to_markdown(),
    }
  };

  emit_output(&rendered, args.output.as_deref(), "heap report").await
}

// ── Live: `ferridriver audit <URL>` ──────────────────────────────────────────

async fn run_live(config: FerridriverConfig, args: cli::AuditArgs) -> anyhow::Result<()> {
  if args.url.is_none() && args.session.is_none() {
    return Err(crate::error::usage(
      "provide a URL to audit, `--session <ID>`, or a subcommand (`trace`, `heap`)",
    ));
  }

  let categories = parse_categories(&args.categories)?;
  let budget = (!args.budget.is_empty())
    .then(|| parse_budget_specs(&args.budget))
    .transpose()?;

  if let Some(storage_path) = args.storage_state.as_deref()
    && !storage_path.exists()
  {
    return Err(crate::error::usage(format!(
      "--storage-state {} does not exist",
      storage_path.display()
    )));
  }

  let audit_opts = AuditOptions {
    url: args.url.clone(),
    reload: args.reload.then_some(true),
    preset: args.preset.into(),
    categories,
    include_coverage: args.coverage,
    include_selector_stats: args.selector_stats,
    save_trace_path: args.save_trace.clone(),
    budget,
    emulate_viewport: args.session.is_none(),
    ..AuditOptions::default()
  };

  let report = if let Some(session_id) = args.session.as_deref() {
    Box::pin(run_live_on_session(session_id, args.context.as_deref(), &audit_opts)).await?
  } else if let Some(instance_name) = args.instance.as_deref() {
    Box::pin(run_live_on_instance(config, instance_name, &args, audit_opts)).await?
  } else {
    Box::pin(run_live_standalone(config, &args, audit_opts)).await?
  };

  let format = args.resolved_format(ui::json());
  let rendered = match format {
    AuditFormat::Terminal => report.to_terminal(),
    AuditFormat::Markdown => report.to_markdown(),
    AuditFormat::Json => serde_json::to_string_pretty(&report)?,
    AuditFormat::Html => report.to_html(),
  };

  emit_output(&rendered, args.output.as_deref(), "audit report").await?;

  if !report.passed_budget() {
    ui::stderrln!(
      "{}",
      ui::failure(&format!(
        "audit failed {} budget check(s):",
        report.budget_violations.len()
      ))
    );
    for violation in &report.budget_violations {
      ui::stderrln!(
        "  {} {}: {} (expected {})",
        ui::glyph_fail(),
        violation.metric,
        violation.actual,
        violation.threshold
      );
    }
    return Err(crate::error::AlreadyReported(ferridriver_test::exit::FAILED).into());
  }

  Ok(())
}

fn lighthouse_context_options(preset: ScoringPreset, storage_state: Option<PathBuf>) -> BrowserContextOptions {
  let (width, height) = preset_viewport(preset);
  let is_mobile = matches!(preset, ScoringPreset::Mobile);
  BrowserContextOptions {
    viewport: ViewportOption::Size {
      width: i64::from(width),
      height: i64::from(height),
    },
    device_scale_factor: Some(preset_device_scale_factor(preset)),
    is_mobile: Some(is_mobile),
    has_touch: Some(is_mobile),
    storage_state: storage_state.map(StorageStateInput::Path),
    ..BrowserContextOptions::default()
  }
}

async fn run_live_standalone(
  config: FerridriverConfig,
  args: &cli::AuditArgs,
  audit_opts: AuditOptions,
) -> anyhow::Result<UnifiedAuditReport> {
  let (configured_browser, configured_backend) = config.mcp.browser_choices();
  let configured_transport = config.mcp.transport();
  let browser_choice = args.browser.or(configured_browser).unwrap_or(BrowserKind::Chromium);
  let backend_choice = args.browser.is_none().then_some(configured_backend).flatten();
  let transport_choice = args.browser.is_none().then_some(configured_transport).flatten();
  let selection = BrowserSelection::resolve_with_transport(Some(browser_choice), backend_choice, transport_choice)?;

  let headless = if args.headed { false } else { config.mcp.headless() };
  let launch_opts = LaunchOptions {
    headless: Some(headless),
    ..LaunchOptions::default()
  };

  let browser = ferridriver::BrowserType::with_backend(selection.browser, selection.backend)
    .launch()
    .options(launch_opts)
    .await
    .with_context(|| format!("launching {} for audit", selection.browser.name()))?;

  let outcome: anyhow::Result<UnifiedAuditReport> = async {
    let context = browser
      .new_context()
      .options(lighthouse_context_options(
        audit_opts.preset,
        args.storage_state.clone(),
      ))
      .await
      .context("creating browser context for audit")?;
    let page = context.new_page().await.context("opening audit page")?;

    page.audit().options(audit_opts).await.context("running page audit")
  }
  .await;

  let close_result = browser.close().await;
  match (outcome, close_result) {
    (Ok(report), Ok(())) => Ok(report),
    (Err(err), Ok(())) => Err(err),
    (Ok(_), Err(close_err)) => Err(close_err.into()),
    (Err(err), Err(close_err)) => Err(err.context(format!("browser cleanup also failed: {close_err}"))),
  }
}

async fn run_live_on_instance(
  config: FerridriverConfig,
  instance_name: &str,
  args: &cli::AuditArgs,
  audit_opts: AuditOptions,
) -> anyhow::Result<UnifiedAuditReport> {
  let provisioned = Box::pin(instance::provision_instance(
    *config.mcp,
    instance_name,
    args.headed,
    args.storage_state.is_some(),
    None,
  ))
  .await?;
  let owns_browser = provisioned.created_session || provisioned.launched;

  let outcome: anyhow::Result<UnifiedAuditReport> = async {
    let page = if let Some(storage_path) = args.storage_state.clone() {
      let context = provisioned
        .browser
        .new_context()
        .options(lighthouse_context_options(audit_opts.preset, Some(storage_path)))
        .await
        .context("creating browser context with --storage-state")?;
      context.new_page().await.context("opening audit page")?
    } else {
      provisioned.page
    };

    page.audit().options(audit_opts).await.context("running page audit")
  }
  .await;

  if owns_browser {
    let close_result = provisioned.browser.close().await;
    match (outcome, close_result) {
      (Ok(report), Ok(())) => Ok(report),
      (Err(err), Ok(())) => Err(err),
      (Ok(_), Err(close_err)) => Err(close_err.into()),
      (Err(err), Err(close_err)) => Err(err.context(format!("browser cleanup also failed: {close_err}"))),
    }
  } else {
    outcome
  }
}

/// Script executed inside a live `--session` host to gather trace, coverage,
/// page-quality, and accessibility data on the session's active page.
const SESSION_AUDIT_SCRIPT: &str = r"
const cfg = args[0];
const settleFrames = async (frames) => {
  try {
    await page.evaluate(async (n) => {
      try {
        const imgs = Array.from(document.images || []).filter((i) => !i.complete);
        if (imgs.length) {
          const allImgs = Promise.all(imgs.map((img) => new Promise((resolve) => {
            if (img.complete) return resolve();
            img.addEventListener('load', resolve, { once: true });
            img.addEventListener('error', resolve, { once: true });
          })));
          await Promise.race([allImgs, new Promise((resolve) => setTimeout(resolve, 2000))]);
        }
        const count = Math.max(0, n | 0);
        for (let i = 0; i < count; i++) {
          await new Promise((resolve) => requestAnimationFrame(() => resolve()));
        }
      } catch (_) {}
    }, frames);
  } catch (_) {}
};

let traceEvents = null;
let jsCoverage = [];
let cssCoverage = [];

if (cfg.wantPerformance) {
  let jsStarted = false;
  let cssStarted = false;
  try {
    if (cfg.includeCoverage) {
      await page.coverage.startJSCoverage({ resetOnNavigation: true });
      jsStarted = true;
      await page.coverage.startCSSCoverage({ resetOnNavigation: true });
      cssStarted = true;
    }
    await page.startTracing(cfg.traceCategories);
    try {
      if (cfg.url) {
        await page.goto(cfg.url, { waitUntil: 'load' });
      } else if (cfg.shouldReload) {
        await page.reload({ waitUntil: 'load' });
      }
      await settleFrames(2);
    } finally {
      traceEvents = await page.stopTracing();
    }
    if (jsStarted) {
      jsCoverage = await page.coverage.stopJSCoverage();
      jsStarted = false;
    }
    if (cssStarted) {
      cssCoverage = await page.coverage.stopCSSCoverage();
      cssStarted = false;
    }
  } catch (err) {
    if (jsStarted) { try { await page.coverage.stopJSCoverage(); } catch (_) {} }
    if (cssStarted) { try { await page.coverage.stopCSSCoverage(); } catch (_) {} }
    throw err;
  }
} else if (cfg.url) {
  await page.goto(cfg.url, { waitUntil: 'load' });
} else if (cfg.shouldReload) {
  await page.reload({ waitUntil: 'load' });
}

let pageQuality = null;
if (cfg.wantPageQuality) {
  const pqOpts = cfg.qualityOnly && cfg.qualityOnly.length > 0 ? { only: cfg.qualityOnly } : {};
  pageQuality = await page.checkPageQuality(pqOpts);
}

let accessibility = null;
let accessibilityError = null;
if (cfg.wantAccessibility) {
  try {
    accessibility = await page.checkAccessibility();
  } catch (err) {
    const msg = String(err && err.message ? err.message : err);
    if (cfg.hasNonAccessibility && msg.toLowerCase().includes('axe')) {
      accessibilityError = msg;
    } else {
      throw err;
    }
  }
}

return {
  url: page.url(),
  traceEvents,
  jsCoverage,
  cssCoverage,
  pageQuality,
  accessibility,
  accessibilityError,
};
";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionAuditPayload {
  url: String,
  #[serde(default)]
  trace_events: Option<Vec<serde_json::Value>>,
  #[serde(default)]
  js_coverage: Vec<RawJsCoverageEntry>,
  #[serde(default)]
  css_coverage: Vec<RawCssCoverageEntry>,
  #[serde(default)]
  page_quality: Option<PageQualityReport>,
  #[serde(default)]
  accessibility: Option<AccessibilityReport>,
  #[serde(default)]
  accessibility_error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawJsCoverageEntry {
  #[serde(default)]
  url: String,
  #[serde(default)]
  script_id: String,
  #[serde(default)]
  source: Option<String>,
  #[serde(default)]
  functions: Vec<FunctionCoverage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCssCoverageEntry {
  #[serde(default)]
  url: String,
  #[serde(default)]
  text: Option<String>,
  #[serde(default)]
  ranges: Vec<RawCoverageRange>,
}

#[derive(Deserialize)]
struct RawCoverageRange {
  start: u64,
  end: u64,
}

async fn run_live_on_session(
  session_id: &str,
  context: Option<&str>,
  opts: &AuditOptions,
) -> anyhow::Result<UnifiedAuditReport> {
  let all = opts.categories.is_empty();
  let want_performance = all || opts.categories.contains(&AuditCategorySelection::Performance);
  let want_accessibility = all || opts.categories.contains(&AuditCategorySelection::Accessibility);
  let want_best_practices = all || opts.categories.contains(&AuditCategorySelection::BestPractices);
  let want_seo = all || opts.categories.contains(&AuditCategorySelection::Seo);
  let want_page_quality = want_best_practices || want_seo;
  let has_non_accessibility = want_performance || want_page_quality;
  let should_reload = opts.reload.unwrap_or_else(|| want_performance && opts.url.is_none());

  let trace_categories = opts.include_selector_stats.then(|| {
    let mut cats: Vec<String> = ferridriver::trace_categories::DEFAULT
      .iter()
      .map(|s| (*s).to_string())
      .collect();
    cats.push(BLINK_SELECTOR_STATS_CATEGORY.to_string());
    cats
  });

  let quality_only = session_quality_only(want_best_practices, want_seo);

  let config_arg = serde_json::json!({
    "url": opts.url,
    "shouldReload": should_reload,
    "wantPerformance": want_performance,
    "wantAccessibility": want_accessibility,
    "wantPageQuality": want_page_quality,
    "hasNonAccessibility": has_non_accessibility,
    "includeCoverage": opts.include_coverage,
    "traceCategories": trace_categories,
    "qualityOnly": quality_only,
  });

  let request = ScriptRequest {
    kind: ScriptKind::Source,
    code: SESSION_AUDIT_SCRIPT.to_string(),
    source_map: None,
    module_name: None,
    args: vec![config_arg],
    timeout_ms: None,
    trace: false,
    code_language: None,
    page_state: false,
  };

  let script_result = session::run_on_session(session_id, context, request, false, &session::RunSinks::default())
    .await
    .with_context(|| format!("auditing session '{session_id}'"))?;

  let value = match script_result.outcome {
    ferridriver_script::Outcome::Ok { success } => success.value,
    ferridriver_script::Outcome::Error { error } => {
      anyhow::bail!("auditing session '{session_id}': {}", error.message);
    },
  };

  let payload: SessionAuditPayload =
    serde_json::from_value(value).context("decoding audit payload returned from session")?;

  let coverage = opts
    .include_coverage
    .then(|| build_session_coverage(payload.js_coverage, payload.css_coverage));

  let performance = if let Some(trace_events) = payload.trace_events {
    if let Some(save_path) = opts.save_trace_path.as_deref() {
      write_parent_dirs(save_path).await?;
      let raw = serde_json::to_vec(&trace_events).context("serializing performance trace")?;
      tokio::fs::write(save_path, raw)
        .await
        .with_context(|| format!("writing trace {}", save_path.display()))?;
    }
    let analyze_opts = AnalyzeOptions {
      preset: opts.preset,
      coverage: coverage.as_ref(),
      ..AnalyzeOptions::default()
    };
    Some(ferridriver_perf::analyze_values_with_options(
      &trace_events,
      &analyze_opts,
    ))
  } else {
    None
  };

  let url = performance
    .as_ref()
    .map(|p| p.url.as_str())
    .filter(|u| !u.is_empty())
    .map_or(payload.url, str::to_string);

  Ok(assemble_unified_report(
    url,
    opts.preset,
    performance,
    payload.accessibility,
    payload.accessibility_error,
    payload.page_quality,
    opts.budget.as_ref(),
  ))
}

fn session_quality_only(want_best_practices: bool, want_seo: bool) -> Vec<&'static str> {
  if want_best_practices == want_seo {
    return Vec::new();
  }
  ferridriver_audits::AUDIT_IDS
    .iter()
    .copied()
    .filter(|id| {
      let is_seo = matches!(
        *id,
        "document-title"
          | "meta-description"
          | "canonical"
          | "hreflang"
          | "crawlable-anchors"
          | "link-text"
          | "image-alt"
          | "http-status-code"
          | "is-crawlable"
          | "robots-txt"
          | "structured-data"
      );
      if want_seo { is_seo } else { !is_seo }
    })
    .collect()
}

fn build_session_coverage(js_raw: Vec<RawJsCoverageEntry>, css_raw: Vec<RawCssCoverageEntry>) -> CoverageData {
  let to_u64 = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
  let js = js_raw
    .into_iter()
    .filter(|e| !e.url.is_empty())
    .map(|e| {
      let entry = JsCoverageEntry {
        url: e.url,
        script_id: e.script_id,
        source: e.source,
        functions: e.functions,
      };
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

  let css = css_raw
    .into_iter()
    .filter(|e| !e.url.is_empty())
    .map(|e| {
      let entry = CssCoverageEntry {
        url: e.url,
        text: e.text,
        ranges: e
          .ranges
          .into_iter()
          .map(|r| CoverageRange {
            start: r.start,
            end: r.end,
          })
          .collect(),
      };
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

fn assemble_unified_report(
  url: String,
  preset: ScoringPreset,
  performance: Option<ferridriver_perf::Report>,
  accessibility: Option<AccessibilityReport>,
  accessibility_error: Option<String>,
  page_quality: Option<PageQualityReport>,
  budget: Option<&AuditBudget>,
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
  let budget_violations = budget.map_or_default(|b| b.evaluate(&scores, &measured));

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

// ── Parsers & Output Helpers ─────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum BudgetOp {
  Eq,
  Gte,
  Lte,
}

/// Parse CI budget assertions (repeatable or comma-separated) into an [`AuditBudget`].
///
/// Supports `key=value`, `key>=value` (minimum score keys), and `key<=value`
/// (maximum metric keys).
pub(crate) fn parse_budget_specs(specs: &[String]) -> anyhow::Result<AuditBudget> {
  let mut budget = AuditBudget::default();

  for raw_group in specs {
    for part in raw_group.split(',') {
      let entry = part.trim();
      if entry.is_empty() {
        continue;
      }

      let (raw_key, op, raw_val) = split_budget_expr(entry)?;
      let key = raw_key.trim().to_ascii_lowercase();
      let val = raw_val.trim();
      if key.is_empty() || val.is_empty() {
        return Err(crate::error::usage(format!(
          "invalid budget expression '{entry}'; expected KEY=VALUE, KEY>=VALUE, or KEY<=VALUE"
        )));
      }

      match key.as_str() {
        "performance" | "perf" => {
          budget.min_performance = Some(parse_min_score(&key, op, val)?);
        },
        "accessibility" | "a11y" => {
          budget.min_accessibility = Some(parse_min_score(&key, op, val)?);
        },
        "best-practices" | "best_practices" => {
          budget.min_best_practices = Some(parse_min_score(&key, op, val)?);
        },
        "seo" => {
          budget.min_seo = Some(parse_min_score(&key, op, val)?);
        },
        "security" => {
          budget.min_security = Some(parse_min_score(&key, op, val)?);
        },
        "lcp" | "lcp-ms" | "lcp_ms" => {
          budget.max_lcp_ms = Some(parse_max_ms(&key, op, val)?);
        },
        "fcp" | "fcp-ms" | "fcp_ms" => {
          budget.max_fcp_ms = Some(parse_max_ms(&key, op, val)?);
        },
        "tbt" | "tbt-ms" | "tbt_ms" => {
          budget.max_tbt_ms = Some(parse_max_ms(&key, op, val)?);
        },
        "cls" => {
          budget.max_cls = Some(parse_max_f64(&key, op, val)?);
        },
        "a11y-violations" | "a11y_violations" => {
          budget.max_a11y_violations = Some(parse_max_usize(&key, op, val)?);
        },
        _ => {
          return Err(crate::error::usage(format!(
            "unknown budget metric '{raw_key}'; expected one of: performance, accessibility, best-practices, seo, security, lcp, fcp, tbt, cls, a11y-violations"
          )));
        },
      }
    }
  }

  Ok(budget)
}

fn split_budget_expr(entry: &str) -> anyhow::Result<(&str, BudgetOp, &str)> {
  if let Some((k, v)) = entry.split_once(">=") {
    Ok((k, BudgetOp::Gte, v))
  } else if let Some((k, v)) = entry.split_once("<=") {
    Ok((k, BudgetOp::Lte, v))
  } else if let Some((k, v)) = entry.split_once('=') {
    Ok((k, BudgetOp::Eq, v))
  } else {
    Err(crate::error::usage(format!(
      "invalid budget expression '{entry}'; expected KEY=VALUE, KEY>=VALUE, or KEY<=VALUE"
    )))
  }
}

fn parse_min_score(key: &str, op: BudgetOp, val: &str) -> anyhow::Result<u8> {
  if op == BudgetOp::Lte {
    return Err(crate::error::usage(format!(
      "budget metric '{key}' is a minimum score; use '{key}>={val}' or '{key}={val}'"
    )));
  }
  let score: u8 = val.parse().map_err(|_| {
    crate::error::usage(format!(
      "invalid score '{val}' for budget '{key}' (expected integer 0..=100)"
    ))
  })?;
  if score > 100 {
    return Err(crate::error::usage(format!(
      "score {score} for budget '{key}' exceeds 100 (expected 0..=100)"
    )));
  }
  Ok(score)
}

fn parse_max_ms(key: &str, op: BudgetOp, val: &str) -> anyhow::Result<f64> {
  let trimmed = val.strip_suffix("ms").or_else(|| val.strip_suffix("MS")).unwrap_or(val);
  parse_max_f64(key, op, trimmed.trim())
}

fn parse_max_f64(key: &str, op: BudgetOp, val: &str) -> anyhow::Result<f64> {
  if op == BudgetOp::Gte {
    return Err(crate::error::usage(format!(
      "budget metric '{key}' is a maximum threshold; use '{key}<={val}' or '{key}={val}'"
    )));
  }
  let num: f64 = val
    .parse()
    .map_err(|_| crate::error::usage(format!("invalid number '{val}' for budget '{key}'")))?;
  if !num.is_finite() || num < 0.0 {
    return Err(crate::error::usage(format!(
      "budget value '{val}' for '{key}' must be a non-negative finite number"
    )));
  }
  Ok(num)
}

fn parse_max_usize(key: &str, op: BudgetOp, val: &str) -> anyhow::Result<usize> {
  if op == BudgetOp::Gte {
    return Err(crate::error::usage(format!(
      "budget metric '{key}' is a maximum threshold; use '{key}<={val}' or '{key}={val}'"
    )));
  }
  val.parse::<usize>().map_err(|_| {
    crate::error::usage(format!(
      "invalid count '{val}' for budget '{key}' (expected non-negative integer)"
    ))
  })
}

/// Parse `--categories` values (comma-separated or repeated) into
/// [`AuditCategorySelection`] entries, deduplicated in order.
pub(crate) fn parse_categories(raw: &[String]) -> anyhow::Result<Vec<AuditCategorySelection>> {
  let mut selected = Vec::new();
  for group in raw {
    for part in group.split(',') {
      let token = part.trim();
      if token.is_empty() {
        continue;
      }
      let cat = match token.to_ascii_lowercase().as_str() {
        "performance" | "perf" => AuditCategorySelection::Performance,
        "accessibility" | "a11y" => AuditCategorySelection::Accessibility,
        "best-practices" | "best_practices" => AuditCategorySelection::BestPractices,
        "seo" => AuditCategorySelection::Seo,
        _ => {
          return Err(crate::error::usage(format!(
            "unknown audit category '{token}'; expected one of: performance, accessibility, best-practices, seo"
          )));
        },
      };
      if !selected.contains(&cat) {
        selected.push(cat);
      }
    }
  }
  Ok(selected)
}

async fn write_parent_dirs(path: &Path) -> anyhow::Result<()> {
  if let Some(parent) = path.parent()
    && !parent.as_os_str().is_empty()
  {
    tokio::fs::create_dir_all(parent)
      .await
      .with_context(|| format!("creating directory {}", parent.display()))?;
  }
  Ok(())
}

async fn emit_output(rendered: &str, output_path: Option<&Path>, label: &str) -> anyhow::Result<()> {
  if let Some(path) = output_path {
    write_parent_dirs(path).await?;
    tokio::fs::write(path, rendered)
      .await
      .with_context(|| format!("writing {label} to {}", path.display()))?;
    ui::note(&format!("wrote {label} to {}", ui::path(&path.display().to_string())));
  } else if rendered.ends_with('\n') {
    ui::stdout!("{rendered}");
  } else {
    ui::stdoutln!("{rendered}");
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use std::path::PathBuf;

  use clap::{CommandFactory as _, Parser as _};

  use super::*;
  use crate::cli::{AuditPreset, AuditSubcommand, Cli, Command};

  #[test]
  fn cli_command_passes_clap_debug_assert() {
    Cli::command().debug_assert();
  }

  #[test]
  fn parse_budget_specs_accepts_all_keys_and_operators() -> anyhow::Result<()> {
    let specs: Vec<String> = vec![
      "performance>=90,accessibility=95,best-practices>=88,seo=92,security>=80".into(),
      "lcp<=2500".into(),
      "fcp=1800ms".into(),
      "tbt<=200".into(),
      "cls<=0.1".into(),
      "a11y-violations<=0".into(),
    ];
    let budget = parse_budget_specs(&specs)?;
    assert_eq!(budget.min_performance, Some(90));
    assert_eq!(budget.min_accessibility, Some(95));
    assert_eq!(budget.min_best_practices, Some(88));
    assert_eq!(budget.min_seo, Some(92));
    assert_eq!(budget.min_security, Some(80));
    assert_eq!(budget.max_lcp_ms, Some(2500.0));
    assert_eq!(budget.max_fcp_ms, Some(1800.0));
    assert_eq!(budget.max_tbt_ms, Some(200.0));
    assert_eq!(budget.max_cls, Some(0.1));
    assert_eq!(budget.max_a11y_violations, Some(0));
    Ok(())
  }

  #[test]
  fn parse_budget_specs_rejects_invalid_keys_operators_and_values() {
    let unknown = parse_budget_specs(&["unknown-key=50".into()]);
    assert!(unknown.is_err());
    if let Err(err) = unknown {
      assert!(err.to_string().contains("unknown budget metric"), "{err}");
    }

    let wrong_op_score = parse_budget_specs(&["performance<=90".into()]);
    assert!(wrong_op_score.is_err());

    let wrong_op_metric = parse_budget_specs(&["lcp>=2500".into()]);
    assert!(wrong_op_metric.is_err());

    let over_100 = parse_budget_specs(&["seo=105".into()]);
    assert!(over_100.is_err());

    let missing_op = parse_budget_specs(&["performance90".into()]);
    assert!(missing_op.is_err());
  }

  #[test]
  fn parse_categories_handles_lists_aliases_and_errors() -> anyhow::Result<()> {
    let cats = parse_categories(&["performance,best-practices,seo,performance".into(), "a11y".into()])?;
    assert_eq!(
      cats,
      vec![
        AuditCategorySelection::Performance,
        AuditCategorySelection::BestPractices,
        AuditCategorySelection::Seo,
        AuditCategorySelection::Accessibility,
      ]
    );

    let empty = parse_categories(&[])?;
    assert_eq!(empty, Vec::<AuditCategorySelection>::new());

    let bad = parse_categories(&["pwa".into()]);
    assert!(bad.is_err());
    if let Err(err) = bad {
      assert!(err.to_string().contains("unknown audit category"), "{err}");
    }
    Ok(())
  }

  #[test]
  fn clap_parses_live_audit_command() -> anyhow::Result<()> {
    let cli = Cli::try_parse_from([
      "ferridriver",
      "audit",
      "https://example.com",
      "--preset",
      "desktop",
      "--budget",
      "performance=90,lcp=2500",
      "--format",
      "html",
      "-o",
      "report.html",
      "--coverage",
      "--selector-stats",
      "--save-trace",
      "trace.json",
    ])?;

    let Command::Audit(args) = cli.command else {
      anyhow::bail!("expected Command::Audit");
    };
    assert!(args.subcommand.is_none());
    assert_eq!(args.url.as_deref(), Some("https://example.com"));
    assert_eq!(args.preset, AuditPreset::Desktop);
    assert_eq!(args.budget, vec!["performance=90", "lcp=2500"]);
    assert_eq!(args.resolved_format(false), AuditFormat::Html);
    assert_eq!(args.output, Some(PathBuf::from("report.html")));
    assert_eq!(args.save_trace, Some(PathBuf::from("trace.json")));
    assert!(args.coverage);
    assert!(args.selector_stats);

    let budget = parse_budget_specs(&args.budget)?;
    assert_eq!(budget.min_performance, Some(90));
    assert_eq!(budget.max_lcp_ms, Some(2500.0));
    Ok(())
  }

  #[test]
  fn clap_parses_audit_trace_subcommand() -> anyhow::Result<()> {
    let cli = Cli::try_parse_from([
      "ferridriver",
      "audit",
      "trace",
      "trace.json",
      "--insight",
      "RenderBlocking",
      "--preset",
      "desktop",
      "--format",
      "json",
    ])?;

    assert!(!cli.sweeps_stale_browsers());
    assert!(!cli.reads_config());
    let (_, format, _) = cli.presentation();
    assert_eq!(format, ui::Format::Json);

    let Command::Audit(args) = cli.command else {
      anyhow::bail!("expected Command::Audit");
    };
    let Some(AuditSubcommand::Trace(trace_args)) = args.subcommand else {
      anyhow::bail!("expected AuditSubcommand::Trace");
    };
    assert_eq!(trace_args.file, PathBuf::from("trace.json"));
    assert_eq!(trace_args.insight.as_deref(), Some("RenderBlocking"));
    assert_eq!(trace_args.preset, AuditPreset::Desktop);
    assert_eq!(
      OfflineAuditFormat::resolve(trace_args.format.as_deref(), false),
      OfflineAuditFormat::Json
    );
    Ok(())
  }

  #[test]
  fn clap_parses_audit_heap_subcommand() -> anyhow::Result<()> {
    let cli = Cli::try_parse_from([
      "ferridriver",
      "audit",
      "heap",
      "before.heapsnapshot",
      "--diff",
      "after.heapsnapshot",
      "--top",
      "20",
    ])?;

    assert!(!cli.sweeps_stale_browsers());
    assert!(!cli.reads_config());

    let Command::Audit(args) = cli.command else {
      anyhow::bail!("expected Command::Audit");
    };
    let Some(AuditSubcommand::Heap(heap_args)) = args.subcommand else {
      anyhow::bail!("expected AuditSubcommand::Heap");
    };
    assert_eq!(heap_args.snapshot, PathBuf::from("before.heapsnapshot"));
    assert_eq!(heap_args.diff, Some(PathBuf::from("after.heapsnapshot")));
    assert_eq!(heap_args.top, Some(20));
    assert_eq!(
      OfflineAuditFormat::resolve(heap_args.format.as_deref(), false),
      OfflineAuditFormat::Markdown
    );
    Ok(())
  }

  #[test]
  fn clap_respects_global_json_flag_with_audit() -> anyhow::Result<()> {
    let cli = Cli::try_parse_from(["ferridriver", "audit", "https://example.com", "--json"])?;
    let (_, format, _) = cli.presentation();
    assert_eq!(format, ui::Format::Json);
    let Command::Audit(args) = cli.command else {
      anyhow::bail!("expected Command::Audit");
    };
    assert_eq!(args.resolved_format(true), AuditFormat::Json);
    Ok(())
  }

  #[test]
  fn clap_rejects_audit_only_formats_on_other_commands() {
    assert!(Cli::try_parse_from(["ferridriver", "doctor", "--format", "html"]).is_err());
    assert!(Cli::try_parse_from(["ferridriver", "audit", "trace", "t.json", "--format", "html"]).is_err());
  }

  #[tokio::test]
  async fn offline_trace_and_heap_subcommands_run_without_browser() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let trace_path = dir.path().join("trace.json");
    let trace_out = dir.path().join("trace-out.md");
    tokio::fs::write(
      &trace_path,
      r#"[
        {"name":"thread_name","ph":"M","ts":0,"pid":1,"tid":1,"args":{"name":"CrRendererMain"}},
        {"name":"TracingStartedInBrowser","ph":"I","ts":1000,"pid":1,"tid":1,
         "args":{"data":{"frames":[{"frame":"F1","url":"about:blank","isInPrimaryMainFrame":true,"isOutermostMainFrame":true}]}}},
        {"name":"navigationStart","ph":"I","ts":2000,"pid":1,"tid":1,
         "args":{"frame":"F1","data":{"navigationId":"N1","documentLoaderURL":"https://site.example/","frame":"F1"}}},
        {"name":"firstContentfulPaint","ph":"I","ts":102000,"pid":1,"tid":1,"args":{"frame":"F1","data":{"frame":"F1"}}},
        {"name":"largestContentfulPaint::Candidate","ph":"I","ts":202000,"pid":1,"tid":1,
         "args":{"frame":"F1","data":{"frame":"F1","type":"text","size":5000}}}
      ]"#,
    )
    .await?;

    run_trace(cli::AuditTraceArgs {
      file: trace_path,
      preset: AuditPreset::Desktop,
      insight: None,
      format: Some("markdown".into()),
      output: Some(trace_out.clone()),
    })
    .await?;
    let trace_md = tokio::fs::read_to_string(&trace_out).await?;
    assert!(
      trace_md.contains("Performance Report: https://site.example/"),
      "{trace_md}"
    );

    let before_path = dir.path().join("before.heapsnapshot");
    let after_path = dir.path().join("after.heapsnapshot");
    let heap_out = dir.path().join("heap-diff.md");
    tokio::fs::write(
      &before_path,
      r#"{
        "snapshot": {
          "meta": {
            "node_fields": ["type", "name", "id", "self_size", "edge_count", "trace_node_id", "detachedness"],
            "node_types": [["hidden","array","string","object","code","closure","regexp","number","native","synthetic","concatenated string","sliced string","symbol","bigint"], "string", "number", "number", "number", "number", "number"],
            "edge_fields": ["type", "name_or_index", "to_node"],
            "edge_types": [["context","element","property","internal","hidden","shortcut","weak"], "string_or_number", "node"]
          },
          "node_count": 2,
          "edge_count": 1
        },
        "nodes": [9, 1, 1, 0, 1, 0, 0, 3, 2, 2, 64, 0, 0, 0],
        "edges": [2, 4, 7],
        "strings": ["", "(GC roots)", "Window", "LeakedItem", "win", "leak"]
      }"#,
    )
    .await?;
    tokio::fs::write(
      &after_path,
      r#"{
        "snapshot": {
          "meta": {
            "node_fields": ["type", "name", "id", "self_size", "edge_count", "trace_node_id", "detachedness"],
            "node_types": [["hidden","array","string","object","code","closure","regexp","number","native","synthetic","concatenated string","sliced string","symbol","bigint"], "string", "number", "number", "number", "number", "number"],
            "edge_fields": ["type", "name_or_index", "to_node"],
            "edge_types": [["context","element","property","internal","hidden","shortcut","weak"], "string_or_number", "node"]
          },
          "node_count": 3,
          "edge_count": 2
        },
        "nodes": [9, 1, 1, 0, 2, 0, 0, 3, 2, 2, 64, 0, 0, 0, 3, 3, 3, 20000, 0, 0, 0],
        "edges": [2, 4, 7, 2, 5, 14],
        "strings": ["", "(GC roots)", "Window", "LeakedItem", "win", "leak"]
      }"#,
    )
    .await?;

    run_heap(cli::AuditHeapArgs {
      snapshot: before_path,
      diff: Some(after_path),
      top: Some(5),
      format: Some("markdown".into()),
      output: Some(heap_out.clone()),
    })
    .await?;
    let heap_md = tokio::fs::read_to_string(&heap_out).await?;
    assert!(heap_md.contains("# Heap Leak Report"), "{heap_md}");
    assert!(heap_md.contains("LeakedItem"), "{heap_md}");
    Ok(())
  }

  #[test]
  fn lighthouse_context_options_matches_mobile_and_desktop_presets() {
    let mobile = lighthouse_context_options(ScoringPreset::Mobile, None);
    assert_eq!(
      mobile.viewport,
      ViewportOption::Size {
        width: 412,
        height: 823,
      }
    );
    assert_eq!(mobile.device_scale_factor, Some(1.75));
    assert_eq!(mobile.is_mobile, Some(true));
    assert_eq!(mobile.has_touch, Some(true));
    assert!(mobile.storage_state.is_none());

    let desktop = lighthouse_context_options(ScoringPreset::Desktop, Some(PathBuf::from("auth.json")));
    assert_eq!(
      desktop.viewport,
      ViewportOption::Size {
        width: 1350,
        height: 940,
      }
    );
    assert_eq!(desktop.device_scale_factor, Some(1.0));
    assert_eq!(desktop.is_mobile, Some(false));
    assert_eq!(desktop.has_touch, Some(false));
    assert!(matches!(
      desktop.storage_state,
      Some(StorageStateInput::Path(ref p)) if p == Path::new("auth.json")
    ));
  }
}
