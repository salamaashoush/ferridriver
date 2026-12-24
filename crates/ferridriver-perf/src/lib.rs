//! Chrome performance trace analysis in Rust.
//!
//! Takes the events `Page::stop_tracing` returns and produces Core Web
//! Vitals, Lighthouse v12 Performance scoring, a resolved network waterfall,
//! main-thread diagnostics, Lantern simulated projections, and the insights
//! `DevTools` shows in its Performance panel. Nothing here drives a browser
//! or evaluates JavaScript: input is a trace, output is a report, so an
//! analysis is reproducible from a saved trace file and testable without a
//! browser.
//!
//! Ported from `devtools-frontend`'s `models/trace` (`handlers/` and
//! `insights/`). Where a number is a threshold or a magic multiplier, it
//! is carried over verbatim and its origin named, so our output stays
//! comparable with what `DevTools` reports for the same page.
//!
//! ```no_run
//! # fn main() -> Result<(), ferridriver_perf::Error> {
//! let bytes = std::fs::read("trace.json").unwrap();
//! let report = ferridriver_perf::analyze_json(&bytes)?;
//! println!("LCP {:?} ms", report.metrics.largest_contentful_paint);
//! # Ok(())
//! # }
//! ```

pub mod event;
pub mod handlers;
pub mod insights;
pub mod lantern;
pub mod scoring;
pub mod units;

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

pub use handlers::main_thread::{LongTask, MainThreadCategory, ScriptBootup};
pub use insights::unused_code::{CoverageData, CoverageEntrySummary};
pub use scoring::{PerformanceScore, ScoreInputs, ScoringPreset, ScoringThrottling};

use handlers::meta::Meta;
use handlers::network::NetworkRequest;
use handlers::page_load::PageLoadMetrics;
use insights::{Insight, Severity};

#[derive(Debug, thiserror::Error)]
pub enum Error {
  #[error("trace is not valid JSON: {0}")]
  Json(#[from] serde_json::Error),
  #[error("input is neither a trace-event array nor an object with `traceEvents`")]
  NotATrace,
}

/// Alias for [`Error`], returned by JSON trace parsing entrypoints.
pub type ParseError = Error;

/// Options controlling Lighthouse scoring preset, throttling mode, and optional coverage insights.
#[derive(Debug, Clone, Default)]
pub struct AnalyzeOptions<'a> {
  pub preset: ScoringPreset,
  pub throttling: ScoringThrottling,
  pub coverage: Option<&'a CoverageData>,
}

/// Lantern simulated metric projections under a standard throttling preset.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimulatedMetrics {
  pub preset: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub fcp_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub lcp_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tbt_ms: Option<f64>,
}

/// Everything derived from one trace. Reads back both from its own JSON and from the camelCase
/// one that scripts see.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
  pub url: String,
  /// Wall time the trace covers, in milliseconds.
  #[serde(alias = "durationMs")]
  pub duration_ms: f64,
  #[serde(alias = "eventCount")]
  pub event_count: usize,
  pub metrics: Metrics,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub score: Option<PerformanceScore>,
  #[serde(default, alias = "observedScore", skip_serializing_if = "Option::is_none")]
  pub observed_score: Option<PerformanceScore>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub simulated: Option<SimulatedMetrics>,
  #[serde(default, alias = "longTasks", skip_serializing_if = "Vec::is_empty")]
  pub long_tasks: Vec<LongTask>,
  #[serde(default, alias = "mainThreadBreakdown", skip_serializing_if = "Vec::is_empty")]
  pub main_thread_breakdown: Vec<MainThreadCategory>,
  #[serde(default, alias = "bootupTime", skip_serializing_if = "Vec::is_empty")]
  pub bootup_time: Vec<ScriptBootup>,
  pub insights: Vec<Insight>,
  /// The resolved waterfall, slowest first.
  pub requests: Vec<RequestSummary>,
  /// Whether `score` rates the simulated metrics rather than the observed ones.
  #[serde(default, alias = "scoreIsSimulated")]
  pub score_is_simulated: bool,
}

impl Report {
  /// Look up an insight by key (case-insensitive).
  #[must_use]
  pub fn insight(&self, key: &str) -> Option<&Insight> {
    self.insights.iter().find(|i| i.key.eq_ignore_ascii_case(key))
  }

  /// Render the report as crisp Markdown for CLI and MCP consumers, including
  /// Score, Core Web Vitals (FCP, LCP, TBT, CLS, INP, TTFB), Lantern simulated
  /// projections, main-thread diagnostics, and insights with Lantern savings.
  #[must_use]
  pub fn to_markdown(&self, max_items_per_insight: usize) -> String {
    let mut out = String::new();
    let page_url = if self.url.is_empty() {
      "(unknown URL)"
    } else {
      self.url.as_str()
    };
    let _ = writeln!(out, "# Performance Report: {page_url}");
    let _ = writeln!(
      out,
      "Trace: {:.1} ms ({} events, {} requests, {})\n",
      self.duration_ms,
      self.event_count,
      self.metrics.total_requests,
      insights::format_bytes(units::count_to_f64(self.metrics.total_transfer_bytes))
    );

    if let Some(score) = &self.score {
      write_score_section(
        &mut out,
        score,
        self.observed_score.as_ref(),
        self.simulated.as_ref(),
        self.score_is_simulated,
      );
    }
    write_metrics_section(&mut out, &self.metrics, self.simulated.as_ref());
    if let Some(sim) = &self.simulated {
      let _ = writeln!(out, "## Lantern Simulated Projection ({})", sim.preset);
      write_opt_ms(&mut out, "Simulated FCP", sim.fcp_ms);
      write_opt_ms(&mut out, "Simulated LCP", sim.lcp_ms);
      write_opt_ms(&mut out, "Simulated TBT", sim.tbt_ms);
      out.push('\n');
    }
    write_main_thread_section(&mut out, self);
    write_insights_section(&mut out, &self.insights, max_items_per_insight);
    out
  }
}

fn write_score_section(
  out: &mut String,
  score: &PerformanceScore,
  observed_score: Option<&PerformanceScore>,
  simulated: Option<&SimulatedMetrics>,
  score_is_simulated: bool,
) {
  let _ = writeln!(
    out,
    "## Performance Score ({}): {}/100",
    score.preset.as_str(),
    score.overall
  );
  if score_is_simulated && let Some(sim) = simulated {
    let _ = writeln!(out, "- Throttling: simulated ({})", sim.preset);
  } else {
    let _ = writeln!(out, "- Throttling: observed");
  }
  let mut parts = Vec::new();
  if let Some(v) = score.fcp {
    parts.push(format!("FCP {:.0}", v * 100.0));
  }
  if let Some(v) = score.lcp {
    parts.push(format!("LCP {:.0}", v * 100.0));
  }
  if let Some(v) = score.tbt {
    parts.push(format!("TBT {:.0}", v * 100.0));
  }
  if let Some(v) = score.cls {
    parts.push(format!("CLS {:.0}", v * 100.0));
  }
  if let Some(v) = score.si {
    parts.push(format!("SI {:.0}", v * 100.0));
  }
  if !parts.is_empty() {
    let _ = writeln!(out, "- Sub-scores: {}", parts.join(" | "));
  }
  if score_is_simulated && let Some(obs) = observed_score {
    let _ = writeln!(out, "- Observed score: {}/100", obs.overall);
  }
  out.push('\n');
}

fn write_metrics_section(out: &mut String, metrics: &Metrics, simulated: Option<&SimulatedMetrics>) {
  let _ = writeln!(out, "## Core Web Vitals & Metrics");
  write_opt_ms(out, "TTFB", metrics.time_to_first_byte);
  write_opt_ms(out, "FP", metrics.first_paint);
  write_opt_ms_with_sim(
    out,
    "FCP",
    metrics.first_contentful_paint,
    simulated.and_then(|s| s.fcp_ms),
  );
  write_opt_ms_with_sim(
    out,
    "LCP",
    metrics.largest_contentful_paint,
    simulated.and_then(|s| s.lcp_ms),
  );
  write_opt_ms_with_sim(
    out,
    "TBT",
    metrics.total_blocking_time,
    simulated.and_then(|s| s.tbt_ms),
  );
  let _ = writeln!(out, "- CLS: {:.4}", metrics.cumulative_layout_shift);
  write_opt_ms(out, "INP", metrics.interaction_to_next_paint);
  write_opt_ms(out, "TTI", metrics.time_to_interactive);
  write_opt_ms(out, "Max Potential FID", metrics.max_potential_fid);
  write_opt_ms(out, "DOMContentLoaded", metrics.dom_content_loaded);
  write_opt_ms(out, "Load", metrics.load);
  out.push('\n');
}

fn write_opt_ms_with_sim(out: &mut String, name: &str, observed: Option<f64>, simulated: Option<f64>) {
  match (observed, simulated) {
    (Some(obs), Some(sim)) => {
      let _ = writeln!(out, "- {name}: {obs:.1} ms (simulated: {sim:.1} ms)");
    },
    (Some(obs), None) => {
      let _ = writeln!(out, "- {name}: {obs:.1} ms");
    },
    (None, Some(sim)) => {
      let _ = writeln!(out, "- {name}: (simulated: {sim:.1} ms)");
    },
    (None, None) => {},
  }
}

fn write_main_thread_section(out: &mut String, report: &Report) {
  if report.main_thread_breakdown.is_empty() && report.long_tasks.is_empty() && report.bootup_time.is_empty() {
    return;
  }
  let _ = writeln!(out, "## Main Thread Diagnostics");
  if !report.main_thread_breakdown.is_empty() {
    let cats: Vec<String> = report
      .main_thread_breakdown
      .iter()
      .map(|c| format!("{}={:.1} ms", c.category, c.duration_ms))
      .collect();
    let _ = writeln!(out, "- Work breakdown: {}", cats.join(", "));
  }
  if !report.long_tasks.is_empty() {
    let _ = writeln!(out, "- Long tasks (>50 ms): {}", report.long_tasks.len());
    for task in report.long_tasks.iter().take(5) {
      let attr = task.url.as_deref().unwrap_or("(unattributed)");
      let _ = writeln!(
        out,
        "  - @{:.0} ms: {:.1} ms ({:.1} ms blocking) — {attr}",
        task.start_ms, task.duration_ms, task.blocking_ms
      );
    }
  }
  if !report.bootup_time.is_empty() {
    let _ = writeln!(out, "- Top script bootup:");
    for script in report.bootup_time.iter().take(5) {
      let _ = writeln!(
        out,
        "  - {}: {:.1} ms total ({:.1} ms eval, {:.1} ms compile)",
        script.url, script.total_ms, script.scripting_ms, script.script_parse_compile_ms
      );
    }
  }
  out.push('\n');
}

fn write_insights_section(out: &mut String, insights: &[Insight], max_items_per_insight: usize) {
  let failing: Vec<&Insight> = insights.iter().filter(|i| i.severity == Severity::Fail).collect();
  let informative: Vec<&Insight> = insights
    .iter()
    .filter(|i| i.severity == Severity::Informative)
    .collect();
  let passing: Vec<&Insight> = insights.iter().filter(|i| i.severity == Severity::Pass).collect();

  if !failing.is_empty() {
    let _ = writeln!(out, "## Failing Insights ({})\n", failing.len());
    for insight in failing {
      out.push_str(&insight.to_markdown(Some(max_items_per_insight)));
      out.push('\n');
    }
  }

  if !informative.is_empty() {
    let _ = writeln!(out, "## Informative Insights ({})\n", informative.len());
    for insight in informative {
      out.push_str(&insight.to_markdown(Some(max_items_per_insight)));
      out.push('\n');
    }
  }

  if !passing.is_empty() {
    let names: Vec<String> = passing.iter().map(|i| format!("{} (`{}`)", i.title, i.key)).collect();
    let _ = writeln!(out, "## Passing Insights ({})", passing.len());
    let _ = writeln!(out, "- {}", names.join(", "));
  }
}

fn write_opt_ms(out: &mut String, name: &str, value: Option<f64>) {
  if let Some(ms) = value {
    let _ = writeln!(out, "- {name}: {ms:.1} ms");
  }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metrics {
  pub first_paint: Option<f64>,
  pub first_contentful_paint: Option<f64>,
  pub largest_contentful_paint: Option<f64>,
  pub dom_content_loaded: Option<f64>,
  pub load: Option<f64>,
  pub cumulative_layout_shift: f64,
  /// Longest interaction, which is what INP reports.
  pub interaction_to_next_paint: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub time_to_first_byte: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub total_blocking_time: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub time_to_interactive: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_potential_fid: Option<f64>,
  pub total_requests: usize,
  pub total_transfer_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestSummary {
  pub url: String,
  pub method: String,
  pub status: i64,
  pub mime_type: String,
  pub protocol: String,
  pub transfer_bytes: i64,
  pub duration_ms: f64,
  pub server_response_ms: f64,
  pub render_blocking: bool,
  /// When the request started, from the first request of the load.
  pub start_ms: f64,
  pub phases: RequestPhases,
}

/// Where a request's time went, in milliseconds, as `DevTools` splits it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPhases {
  #[serde(rename = "queueingMs")]
  pub queueing: f64,
  #[serde(rename = "dnsMs")]
  pub dns: f64,
  /// TCP and TLS together, as `DevTools`' "Initial connection".
  #[serde(rename = "connectMs")]
  pub connect: f64,
  #[serde(rename = "sslMs")]
  pub ssl: f64,
  #[serde(rename = "waitingMs")]
  pub waiting: f64,
  #[serde(rename = "downloadMs")]
  pub download: f64,
}

/// Analyse a trace read from disk, or as Chrome's `DevTools` saves it.
///
/// # Errors
///
/// [`Error::Json`] or [`Error::NotATrace`] when the input is not a trace.
pub fn analyze_json(bytes: &[u8]) -> Result<Report, Error> {
  analyze_json_with_options(bytes, &AnalyzeOptions::default())
}

/// Analyse a JSON trace with explicit scoring preset and optional coverage data.
///
/// # Errors
///
/// [`ParseError::Json`] or [`ParseError::NotATrace`] when the input is not a trace.
pub fn analyze_json_with_options(json: &[u8], opts: &AnalyzeOptions<'_>) -> Result<Report, ParseError> {
  Ok(analyze_with_options(&event::parse(json)?, opts))
}

/// Analyse the events `Page::stop_tracing` returned.
///
/// An unrecognisable trace yields an empty report rather than an error:
/// a caller that traced a page which did nothing should see zero
/// insights, not a failure.
#[must_use]
pub fn analyze_values(values: &[serde_json::Value]) -> Report {
  analyze_values_with_options(values, &AnalyzeOptions::default())
}

/// Analyse already-parsed trace event values with explicit options.
#[must_use]
pub fn analyze_values_with_options(values: &[serde_json::Value], opts: &AnalyzeOptions<'_>) -> Report {
  analyze_with_options(&event::from_values(values), opts)
}

/// The analysis proper, over already-typed events, using default options.
#[must_use]
pub fn analyze(events: &[event::TraceEvent<'_>]) -> Report {
  analyze_with_options(events, &AnalyzeOptions::default())
}

/// The analysis proper, over already-typed events with explicit options.
#[must_use]
pub fn analyze_with_options(events: &[event::TraceEvent<'_>], opts: &AnalyzeOptions<'_>) -> Report {
  let meta = Meta::from_events(events);
  let requests = handlers::network::from_events(events);
  let metrics = PageLoadMetrics::from_events(events, &meta);

  // The main document is the first request on the main frame that the
  // navigation actually loaded; falling back to the first request at all
  // keeps insights working for a trace with no navigation in it.
  let document = requests
    .iter()
    .find(|r| !meta.main_frame_url.is_empty() && r.url == meta.main_frame_url)
    .or_else(|| requests.first());

  let first_paint_ts = metrics
    .first_contentful_paint
    .map(|ms| meta.time_origin() + units::ms_to_micros(ms));
  let lcp_ts = metrics
    .largest_contentful_paint
    .map(|ms| meta.time_origin() + units::ms_to_micros(ms));

  let interactions = handlers::interactions::from_events(events);
  let main_thread = handlers::main_thread::MainThreadSummary::from_events(events, &meta, first_paint_ts);

  // One graph for the whole report. Every predicted saving below is
  // measured against it, and building it per insight would collect the
  // main thread's tasks eight times over.
  let lantern = lantern::Context::build(&requests, &meta.main_frame_url, events, first_paint_ts, lcp_ts);
  let lantern = lantern.as_ref();

  let insights = build_insights(
    events,
    &meta,
    &requests,
    document,
    &metrics,
    &interactions,
    &main_thread,
    first_paint_ts,
    lcp_ts,
    lantern,
    opts.coverage,
  );

  let time_to_first_byte = document
    .and_then(|doc| doc.timing.first_byte_ts)
    .map(|first_byte_ts| units::micros_to_ms(first_byte_ts - meta.time_origin()))
    .filter(|ms| *ms >= 0.0);

  let simulated = build_simulated_metrics(lantern, opts.preset);
  let (score, observed_score, score_is_simulated) = compute_scores(opts, &metrics, &main_thread, simulated.as_ref());

  let origin = requests.iter().map(|r| r.start_time).min().unwrap_or_default();
  let mut summaries: Vec<RequestSummary> = requests.iter().map(|r| summarize(r, origin)).collect();
  summaries.sort_by(|a, b| b.duration_ms.total_cmp(&a.duration_ms));

  Report {
    url: meta.main_frame_url.clone(),
    duration_ms: units::micros_to_ms(meta.trace_end - meta.trace_start),
    event_count: events.len(),
    metrics: Metrics {
      first_paint: metrics.first_paint,
      first_contentful_paint: metrics.first_contentful_paint,
      largest_contentful_paint: metrics.largest_contentful_paint,
      dom_content_loaded: metrics.dom_content_loaded,
      load: metrics.load,
      cumulative_layout_shift: metrics.cumulative_layout_shift,
      interaction_to_next_paint: interactions
        .first()
        .map(handlers::interactions::Interaction::duration_ms),
      time_to_first_byte,
      total_blocking_time: main_thread.total_blocking_time_ms,
      time_to_interactive: main_thread.time_to_interactive_ms,
      max_potential_fid: main_thread.max_potential_fid_ms,
      total_requests: requests.len(),
      total_transfer_bytes: requests.iter().map(|r| r.encoded_data_length).sum(),
    },
    score,
    observed_score,
    simulated,
    long_tasks: main_thread.long_tasks,
    main_thread_breakdown: main_thread.main_thread_breakdown,
    bootup_time: main_thread.bootup_time,
    insights,
    requests: summaries,
    score_is_simulated,
  }
}

#[expect(
  clippy::too_many_arguments,
  reason = "assembles the insight list from the pre-parsed handler outputs without duplicating passes"
)]
fn build_insights(
  events: &[event::TraceEvent<'_>],
  meta: &Meta,
  requests: &[NetworkRequest],
  document: Option<&NetworkRequest>,
  metrics: &PageLoadMetrics,
  interactions: &[handlers::interactions::Interaction],
  main_thread: &handlers::main_thread::MainThreadSummary,
  first_paint_ts: Option<event::Micro>,
  lcp_ts: Option<event::Micro>,
  lantern: Option<&lantern::Context>,
  coverage: Option<&CoverageData>,
) -> Vec<Insight> {
  let paint = handlers::paint::LargestPaint::from_events(events, meta, requests, meta.time_origin());
  let signals = handlers::page_signals::PageSignals::from_events(events, meta);
  let renderer = handlers::renderer::Renderer::from_events(events);
  let painted_images = handlers::paint::painted_images(events);
  let culprits = handlers::page_signals::layout_shift_culprits(events);
  let scripts = handlers::scripts::from_events(events);

  let mut insights = Vec::new();
  if let Some(insight) = insights::document_latency::run(document) {
    insights.push(insight);
  }
  insights.push(insights::lcp_breakdown::run(
    document,
    requests,
    &paint,
    lcp_ts,
    meta.time_origin(),
  ));
  insights.push(insights::lcp_discovery::run(document, requests, &paint));
  if let Some(insight) = insights::render_blocking::run(requests, first_paint_ts, lantern, paint.request.is_some()) {
    insights.push(insight);
  }
  insights.push(insights::inp_breakdown::run(interactions));
  insights.push(insights::dom_size::run(&renderer));
  insights.push(insights::forced_reflow::run(&renderer));
  insights.push(insights::cls_culprits::run(
    &metrics.layout_shifts,
    &culprits,
    metrics.cumulative_layout_shift,
  ));
  insights.push(insights::image_delivery::run(requests, &painted_images, lantern));
  insights.push(insights::network_dependency_tree::run(
    requests,
    &meta.main_frame_url,
    lantern,
  ));
  if let Some(insight) = insights::character_set::run(document, signals.meta_charset) {
    insights.push(insight);
  }
  insights.push(insights::duplicated_javascript::run(&scripts, lantern));
  insights.push(insights::legacy_javascript::run(&scripts, lantern));
  insights.push(insights::slow_css_selector::run(&signals.selector_timings));
  insights.push(insights::cache::run(requests, lantern));
  insights.push(insights::font_display::run(&signals.fonts, requests));
  insights.push(insights::viewport::run(&signals.viewport));
  insights.push(insights::modern_http::run(requests, lantern));
  insights.push(insights::third_parties::run_with_cpu(
    requests,
    &meta.main_frame_url,
    &main_thread.cpu_by_host,
  ));

  if let Some(coverage) = coverage {
    insights.push(insights::unused_code::run_unused_js(&coverage.js, requests, lantern));
    insights.push(insights::unused_code::run_unused_css(&coverage.css, requests, lantern));
  }
  insights
}

fn compute_scores(
  opts: &AnalyzeOptions<'_>,
  metrics: &PageLoadMetrics,
  main_thread: &handlers::main_thread::MainThreadSummary,
  simulated: Option<&SimulatedMetrics>,
) -> (Option<PerformanceScore>, Option<PerformanceScore>, bool) {
  let has_paint_metric = metrics.first_contentful_paint.is_some() || metrics.largest_contentful_paint.is_some();
  let observed_score = has_paint_metric
    .then(|| {
      PerformanceScore::compute(
        opts.preset,
        ScoreInputs {
          fcp_ms: metrics.first_contentful_paint,
          lcp_ms: metrics.largest_contentful_paint,
          tbt_ms: main_thread.total_blocking_time_ms,
          cls: Some(metrics.cumulative_layout_shift),
          si_ms: None,
        },
      )
    })
    .flatten();

  if opts.throttling == ScoringThrottling::Simulated
    && let Some(sim) = simulated
  {
    let sim_score = PerformanceScore::compute(
      opts.preset,
      ScoreInputs {
        fcp_ms: sim.fcp_ms.or(metrics.first_contentful_paint),
        lcp_ms: sim.lcp_ms.or(metrics.largest_contentful_paint),
        tbt_ms: sim.tbt_ms.or(main_thread.total_blocking_time_ms),
        cls: Some(metrics.cumulative_layout_shift),
        si_ms: None,
      },
    );
    (sim_score, observed_score, true)
  } else {
    (observed_score.clone(), observed_score, false)
  }
}

fn build_simulated_metrics(lantern: Option<&lantern::Context>, preset: ScoringPreset) -> Option<SimulatedMetrics> {
  let ctx = lantern?;
  let (throttling, preset_name) = match preset {
    ScoringPreset::Mobile => (lantern::constants::MOBILE_SLOW_4G, "mobile-slow-4g"),
    ScoringPreset::Desktop => (lantern::constants::DESKTOP_DENSE_4G, "desktop-dense-4g"),
  };
  let paints = ctx.paint_estimate(throttling)?;
  let tbt_ms = ctx.simulated_tbt(throttling, paints.first_contentful_paint_ms);
  Some(SimulatedMetrics {
    preset: preset_name.into(),
    fcp_ms: Some(paints.first_contentful_paint_ms.round()),
    lcp_ms: Some(paints.largest_contentful_paint_ms.round()),
    tbt_ms,
  })
}

fn summarize(r: &NetworkRequest, origin: event::Micro) -> RequestSummary {
  let ms = crate::units::micros_to_ms;
  RequestSummary {
    url: r.url.clone(),
    method: r.method.clone(),
    status: r.status_code,
    mime_type: r.mime_type.clone(),
    protocol: r.protocol.clone(),
    transfer_bytes: r.encoded_data_length,
    duration_ms: crate::units::micros_to_ms(r.end_time - r.start_time),
    server_response_ms: crate::units::micros_to_ms(r.timing.server_response_time),
    render_blocking: matches!(r.render_blocking.as_str(), "blocking" | "in_body_parser_blocking"),
    start_ms: ms(r.start_time - origin),
    phases: RequestPhases {
      queueing: ms(r.timing.queueing),
      dns: ms(r.timing.dns_lookup),
      connect: ms(r.timing.initial_connection),
      ssl: ms(r.timing.ssl),
      waiting: ms(r.timing.server_response_time),
      download: ms(r.timing.download),
    },
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn analyze_json_with_options_produces_score_simulated_coverage_and_markdown() {
    let raw = br#"[
      {"name":"thread_name","ph":"M","ts":0,"pid":1,"tid":1,"args":{"name":"CrRendererMain"}},
      {"name":"TracingStartedInBrowser","ph":"I","ts":1000,"pid":1,"tid":1,
       "args":{"data":{"frames":[{"frame":"F1","url":"about:blank","isInPrimaryMainFrame":true,"isOutermostMainFrame":true}]}}},
      {"name":"navigationStart","ph":"I","ts":2000,"pid":1,"tid":1,
       "args":{"frame":"F1","data":{"navigationId":"N1","documentLoaderURL":"https://site.example/","frame":"F1"}}},
      {"name":"ResourceSendRequest","ph":"I","ts":3000,"pid":1,"tid":1,
       "args":{"data":{"requestId":"1","url":"https://site.example/","requestMethod":"GET","priority":"VeryHigh",
                       "frame":"F1","renderBlocking":"blocking","resourceType":"Document"}}},
      {"name":"ResourceReceiveResponse","ph":"I","ts":13000,"pid":1,"tid":1,
       "args":{"data":{"requestId":"1","statusCode":200,"mimeType":"text/html","protocol":"h2","encodedDataLength":2000,
                       "timing":{"requestTime":0.003,"sendStart":0.0,"sendEnd":1.0,"receiveHeadersStart":41.0,"receiveHeadersEnd":45.0}}}},
      {"name":"ResourceFinish","ph":"I","ts":60000,"pid":1,"tid":1,
       "args":{"data":{"requestId":"1","finishTime":0.060,"encodedDataLength":2000,"decodedBodyLength":2000,"didFail":false}}},
      {"name":"ResourceSendRequest","ph":"I","ts":20000,"pid":1,"tid":1,
       "args":{"data":{"requestId":"2","url":"https://site.example/app.js","requestMethod":"GET","priority":"High",
                       "frame":"F1","renderBlocking":"blocking","resourceType":"Script",
                       "initiator":{"type":"parser","url":"https://site.example/"}}}},
      {"name":"ResourceReceiveResponse","ph":"I","ts":40000,"pid":1,"tid":1,
       "args":{"data":{"requestId":"2","statusCode":200,"mimeType":"text/javascript","protocol":"h2","encodedDataLength":120000,
                       "timing":{"requestTime":0.020,"sendStart":0.0,"sendEnd":1.0,"receiveHeadersStart":20.0,"receiveHeadersEnd":25.0}}}},
      {"name":"ResourceFinish","ph":"I","ts":90000,"pid":1,"tid":1,
       "args":{"data":{"requestId":"2","finishTime":0.090,"encodedDataLength":120000,"decodedBodyLength":120000,"didFail":false}}},
      {"name":"firstContentfulPaint","ph":"I","ts":102000,"pid":1,"tid":1,"args":{"frame":"F1","data":{"frame":"F1"}}},
      {"name":"largestContentfulPaint::Candidate","ph":"I","ts":202000,"pid":1,"tid":1,
       "args":{"frame":"F1","data":{"frame":"F1","type":"text","size":5000}}},
      {"name":"RunTask","ph":"X","ts":110000,"dur":120000,"pid":1,"tid":1,"args":{}},
      {"name":"EvaluateScript","ph":"X","ts":112000,"dur":110000,"pid":1,"tid":1,
       "args":{"data":{"url":"https://site.example/app.js"}}},
      {"name":"MarkLoad","ph":"I","ts":252000,"pid":1,"tid":1,"args":{"data":{"frame":"F1"}}}
    ]"#;

    let coverage = CoverageData {
      js: vec![CoverageEntrySummary::new(
        "https://site.example/app.js",
        120_000,
        20_000,
      )],
      css: vec![CoverageEntrySummary::new(
        "https://site.example/main.css",
        30_000,
        5_000,
      )],
    };
    let opts = AnalyzeOptions {
      preset: ScoringPreset::Desktop,
      throttling: ScoringThrottling::Simulated,
      coverage: Some(&coverage),
    };
    let report = analyze_json_with_options(raw, &opts);
    assert!(report.is_ok());
    let Ok(report) = report else { return };

    assert_eq!(report.metrics.first_contentful_paint, Some(100.0));
    assert_eq!(report.metrics.largest_contentful_paint, Some(200.0));
    assert!(report.metrics.time_to_first_byte.is_some_and(|ms| ms > 0.0));
    assert_eq!(report.metrics.total_blocking_time, Some(70.0));
    assert_eq!(report.metrics.max_potential_fid, Some(120.0));
    assert_eq!(report.long_tasks.len(), 1);
    assert!(
      report
        .score
        .as_ref()
        .is_some_and(|s| s.preset == ScoringPreset::Desktop && s.overall >= 90)
    );
    assert!(
      report
        .simulated
        .as_ref()
        .is_some_and(|s| s.preset == "desktop-dense-4g" && s.fcp_ms.is_some() && s.lcp_ms.is_some())
    );

    // Case-insensitive insight lookup & coverage insights wired to Lantern savings.
    let unused_js = report.insight("unusedjavascript");
    assert!(
      unused_js
        .is_some_and(|i| i.severity == Severity::Fail && i.metrics.iter().any(|(k, _)| k == "estimatedSavingsFcpMs"))
    );
    let unused_css = report.insight("UnusedCSS");
    assert!(unused_css.is_some_and(|i| i.severity == Severity::Fail));

    // Markdown output includes Score, metrics, Lantern simulated projection, and insights.
    let md = report.to_markdown(5);
    assert!(md.contains("Performance Score (desktop):"), "{md}");
    assert!(md.contains("FCP:"), "{md}");
    assert!(md.contains("LCP:"), "{md}");
    assert!(md.contains("TBT:"), "{md}");
    assert!(md.contains("TTFB:"), "{md}");
    assert!(md.contains("Lantern Simulated Projection (desktop-dense-4g)"), "{md}");
    assert!(md.contains("UnusedJavaScript"), "{md}");
  }
}
