use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use ferridriver::audit::{BLINK_SELECTOR_STATS_CATEGORY, PerformanceOptions};
use ferridriver::options::LoadState;
use ferridriver_perf::{AnalyzeOptions, Report, RequestSummary};
use ferridriver_trace::heal::{HealCandidate, is_assertion_action, rank_heal_candidates};
use ferridriver_trace::model::{Action, DomFingerprint, TraceModel, TraceSource};
use rmcp::{
  ErrorData,
  model::{CallToolResult, ContentBlock, Resource},
};
use serde::Serialize;

use super::{
  OutputFormat, artifact_rel_path, format_bytes_u64, json_pretty, ok_with_artifact, parse_preset, sanitize_cell,
};
use crate::params::DiagnosticsParams;
use crate::server::McpServer;

const INSIGHT_HINT: &str = "\nCall `diagnostics(type=\"trace_insight\", insight=\"<Key>\")` to inspect full items (or `insight=\"waterfall\"` for the network waterfall).";
const TRACE_INSPECT_DEFAULT_LIMIT: usize = 30;
const TRACE_INSPECT_MAX_ITEMS_PER_SECTION: usize = 15;
const TRACE_INSPECT_MAX_BYTES: usize = 8192;
const TRUNCATION_FOOTER: &str =
  "\n\n_Output truncated to 8 KiB budget. Pass `errors_only: true`, a narrower `filter`, or a smaller `limit`._\n";

fn resolve_manual_trace_categories(custom: Option<Vec<String>>, include_selector_stats: bool) -> Option<Vec<String>> {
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

fn normalize_insight_key(key: &str) -> String {
  key
    .chars()
    .filter(char::is_ascii_alphanumeric)
    .map(|c| c.to_ascii_lowercase())
    .collect()
}

fn find_insight<'a>(report: &'a Report, query: &str) -> Option<&'a ferridriver_perf::insights::Insight> {
  if let Some(exact) = report.insight(query) {
    return Some(exact);
  }
  let target = normalize_insight_key(query);
  report.insights.iter().find(|i| normalize_insight_key(&i.key) == target)
}

fn format_available_insights(report: &Report) -> String {
  let mut out = String::from(
    "Available insight keys (`waterfall` + trace insights):\n- `waterfall` — Network request waterfall with timing phases\n",
  );
  for insight in &report.insights {
    let badge = match insight.severity {
      ferridriver_perf::insights::Severity::Fail => "FAIL",
      ferridriver_perf::insights::Severity::Informative => "INFO",
      ferridriver_perf::insights::Severity::Pass => "PASS",
    };
    let _ = writeln!(out, "- `{}` [{badge}] — {}", insight.key, insight.title);
  }
  out
}

fn render_waterfall_markdown(requests: &[&RequestSummary], total_matching: usize, offset: usize) -> String {
  let mut out = String::new();
  let _ = writeln!(
    out,
    "# Network Waterfall (showing {} of {} requests, offset {offset})\n",
    requests.len(),
    total_matching
  );
  if requests.is_empty() {
    out.push_str("_No requests matched._\n");
    return out;
  }
  out.push_str(
    "| Start | Duration | Status | Method | Proto | Size | Blocking | Phases (q/dns/conn/ssl/ttfb/dl ms) | URL |\n",
  );
  out.push_str("| ---: | ---: | ---: | --- | --- | ---: | --- | --- | --- |\n");
  for req in requests {
    let size = format_bytes_u64(u64::try_from(req.transfer_bytes.max(0)).unwrap_or(0));
    let blocking = if req.render_blocking { "yes" } else { "" };
    let phases = format!(
      "{:.0}/{:.0}/{:.0}/{:.0}/{:.0}/{:.0}",
      req.phases.queueing, req.phases.dns, req.phases.connect, req.phases.ssl, req.phases.waiting, req.phases.download
    );
    let _ = writeln!(
      out,
      "| {:.0} ms | {:.1} ms | {} | {} | {} | {} | {} | {} | `{}` |",
      req.start_ms,
      req.duration_ms,
      req.status,
      req.method,
      sanitize_cell(&req.protocol, 12),
      size,
      blocking,
      phases,
      sanitize_cell(&req.url, 96)
    );
  }
  out
}

impl McpServer {
  /// `diagnostics(type: "trace_start")`: start manual tracing, or run a single-call
  /// `page.analyze_performance()` capture when `auto_stop: true`.
  pub(crate) async fn diag_trace_start(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;
    let preset = parse_preset(p.preset.as_deref())?;
    let auto_stop = p.auto_stop.unwrap_or(false);
    let max_items = p.limit.unwrap_or(5);

    if auto_stop {
      return self
        .on_page(p.session.as_opt(), async |page, s| {
          let save_rel = if p.save.unwrap_or(false) {
            Some(artifact_rel_path("traces", &s, "json"))
          } else {
            None
          };
          let save_trace_path = save_rel
            .as_deref()
            .and_then(|rel| self.artifacts_dir.as_ref().and_then(|dir| dir.resolve_write(rel).ok()));

          let opts = PerformanceOptions {
            url: None,
            reload: p.reload.unwrap_or(true),
            preset,
            include_coverage: p.include_coverage.unwrap_or(false),
            include_selector_stats: p.include_selector_stats.unwrap_or(false),
            save_trace_path: save_trace_path.clone(),
            categories: p.categories,
            ..PerformanceOptions::default()
          };

          let report = Arc::new(page.analyze_performance().options(opts).await.map_err(Self::err)?);
          self.state.set_last_trace(&s, Arc::clone(&report));

          let artifact = match (save_rel.as_deref(), save_trace_path.as_deref()) {
            (Some(rel), Some(path)) => match tokio::fs::metadata(path).await {
              Ok(meta) => {
                let link = Resource::new(format!("artifact://{rel}"), rel)
                  .with_mime_type("application/json".to_string())
                  .with_size(meta.len());
                Some(ContentBlock::ResourceLink(link))
              },
              Err(_) => None,
            },
            _ => None,
          };

          let body = match format {
            OutputFormat::Json => json_pretty(report.as_ref())?,
            OutputFormat::Markdown => {
              let mut md = report.to_markdown(max_items);
              if let Some(ref rel) = save_rel
                && artifact.is_some()
              {
                let _ = writeln!(md, "\nRaw trace saved: `artifact://{rel}`");
              }
              md.push_str(INSIGHT_HINT);
              md
            },
          };
          Ok(ok_with_artifact(self, body, artifact))
        })
        .await;
    }

    let categories = resolve_manual_trace_categories(p.categories, p.include_selector_stats.unwrap_or(false));
    let should_reload = p.reload.unwrap_or(false);

    self
      .on_page(p.session.as_opt(), async |page, _s| {
        page.start_tracing(categories.as_deref()).await.map_err(Self::err)?;
        if should_reload {
          page.reload().wait_until(LoadState::Load).await.map_err(Self::err)?;
          Ok(
            self.ok_text(
              "Trace started and page reloaded. Interact if needed, then call diagnostics(type='trace_stop').",
            ),
          )
        } else {
          Ok(self.ok_text("Trace started. Navigate or interact, then call diagnostics(type='trace_stop')."))
        }
      })
      .await
  }

  /// `diagnostics(type: "trace_stop")`: wait 2 rAFs, stop tracing directly into raw UTF-8
  /// bytes, analyze with `ferridriver-perf`, cache the report, and render Markdown/JSON.
  pub(crate) async fn diag_trace_stop(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;
    let preset = parse_preset(p.preset.as_deref())?;
    let max_items = p.limit.unwrap_or(5);
    let save = p.save.unwrap_or(false);

    self
      .on_page(p.session.as_opt(), async |page, s| {
        // Two animation frames so Chrome commits pending FCP/LCP paint markers
        // before Tracing.end.
        let _ = page
          .evaluate(
            "new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r(1))))",
            ferridriver::protocol::serializers::SerializedArgument::default(),
            None,
          )
          .await;

        let raw_bytes = page.stop_tracing_raw().await.map_err(Self::err)?;

        let (save_rel, artifact) = if save {
          let rel = artifact_rel_path("traces", &s, "json");
          let link = self.persist_artifact(&rel, &raw_bytes, "application/json").await;
          (Some(rel), link)
        } else {
          (None, None)
        };

        let opts = AnalyzeOptions {
          preset,
          coverage: None,
          ..Default::default()
        };
        let report = Arc::new(
          ferridriver_perf::analyze_json_with_options(&raw_bytes, &opts)
            .map_err(|e| Self::err(format!("Failed to analyze performance trace: {e}")))?,
        );
        self.state.set_last_trace(&s, Arc::clone(&report));

        let body = match format {
          OutputFormat::Json => json_pretty(report.as_ref())?,
          OutputFormat::Markdown => {
            let mut md = report.to_markdown(max_items);
            if let Some(ref rel) = save_rel
              && artifact.is_some()
            {
              let _ = writeln!(md, "\nRaw trace saved: `artifact://{rel}`");
            }
            md.push_str(INSIGHT_HINT);
            md
          },
        };
        Ok(ok_with_artifact(self, body, artifact))
      })
      .await
  }

  /// `diagnostics(type: "trace_insight")`: drill down into a single insight key
  /// (full items list) or `"waterfall"` from the session's last cached trace.
  pub(crate) async fn diag_trace_insight(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;

    self
      .on_session(p.session.as_opt(), async |s| {
        let report = self.state.last_trace(&s).ok_or_else(|| {
          Self::err(
            "No cached performance trace for this session. Run diagnostics(type='trace_start', auto_stop=true), \
             diagnostics(type='trace_stop'), or diagnostics(type='audit') first.",
          )
        })?;

        let Some(name) = p.insight.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
          return Ok(self.ok_text(format_available_insights(&report)));
        };

        if name.eq_ignore_ascii_case("waterfall") {
          let limit = p.limit.unwrap_or(30);
          let offset = p.offset.unwrap_or(0);
          let needle = p.filter.as_deref().map(str::to_lowercase);
          let matching: Vec<&RequestSummary> = report
            .requests
            .iter()
            .filter(|req| needle.as_deref().is_none_or(|n| req.url.to_lowercase().contains(n)))
            .collect();
          let total_matching = matching.len();
          let actual_offset = offset.min(total_matching);
          let slice: Vec<&RequestSummary> = matching.into_iter().skip(actual_offset).take(limit).collect();

          let body = match format {
            OutputFormat::Json => json_pretty(&serde_json::json!({
              "total": total_matching,
              "offset": actual_offset,
              "limit": limit,
              "items": slice,
            }))?,
            OutputFormat::Markdown => render_waterfall_markdown(&slice, total_matching, actual_offset),
          };
          return Ok(self.ok_text(body));
        }

        let Some(insight) = find_insight(&report, name) else {
          let available = format_available_insights(&report);
          return Err(Self::err(format!("Unknown trace insight '{name}'.\n\n{available}")));
        };

        let body = match format {
          OutputFormat::Json => json_pretty(insight)?,
          OutputFormat::Markdown => insight.to_markdown(None),
        };
        Ok(self.ok_text(body))
      })
      .await
  }

  /// `diagnostics(type: "trace_inspect")`: inspect a recorded Playwright /
  /// ferridriver `.zip` trace archive (or loose trace directory) completely
  /// offline without launching a browser.
  pub(crate) async fn diag_trace_inspect(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;
    let raw_path = p
      .trace_path
      .as_deref()
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .ok_or_else(|| Self::err("trace_inspect requires `trace_path` pointing to a trace.zip archive or directory."))?;

    let roots = self.trace_inspect_roots();
    let resolved = resolve_trace_path(raw_path, &roots, self.config.strict_sandbox())?;
    let resolved_for_load = resolved.clone();

    let model = tokio::task::spawn_blocking(move || {
      let source = TraceSource::open(&resolved_for_load)?;
      TraceModel::load(&source)
    })
    .await
    .map_err(|e| Self::err(format!("trace_inspect task failed: {e}")))?
    .map_err(|e| Self::err(format!("Failed to load trace '{}': {e}", resolved.display())))?;

    let errors_only = p.errors_only.unwrap_or(false);
    let limit = p.limit.unwrap_or(TRACE_INSPECT_DEFAULT_LIMIT).min(200);
    let filter = p
      .filter
      .as_deref()
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .map(str::to_ascii_lowercase);

    let report = build_trace_inspect_report(&model, errors_only, limit, filter.as_deref());
    let body = match format {
      OutputFormat::Markdown => render_trace_inspect_markdown(&report),
      OutputFormat::Json => render_trace_inspect_json(report)?,
    };
    Ok(self.ok_text(body))
  }

  fn trace_inspect_roots(&self) -> Vec<PathBuf> {
    let mut roots = Vec::with_capacity(2);
    if let Some(dir) = self.artifacts_dir.as_ref() {
      roots.push(dir.root().to_path_buf());
    } else {
      roots.push(self.config.artifacts_root());
    }
    if let Some(root) = self.script_root.as_ref() {
      roots.push(root.clone());
    } else {
      roots.push(self.config.script_root());
    }
    roots
  }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TraceInspectSummary {
  contexts: usize,
  #[serde(skip_serializing_if = "Option::is_none")]
  title: Option<String>,
  browser: String,
  platform: String,
  has_sources: bool,
  total_actions: usize,
  failed_actions: usize,
  trace_errors: usize,
  console_errors: usize,
  failed_network: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TraceActionItem {
  call_id: String,
  api_name: String,
  title: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  locator: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  duration_ms: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  error: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  location: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TraceErrorItem {
  message: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  location: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TraceNetworkErrorItem {
  method: String,
  status: u32,
  url: String,
  duration_ms: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  failure: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TraceConsoleErrorItem {
  message_type: String,
  text: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  location: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ActionHealReport {
  call_id: String,
  api_name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  selector: Option<String>,
  candidates: Vec<HealCandidate>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TraceInspectReport {
  summary: TraceInspectSummary,
  errors_only: bool,
  actions_matching: usize,
  actions_omitted: usize,
  actions: Vec<TraceActionItem>,
  errors: Vec<TraceErrorItem>,
  failed_network: Vec<TraceNetworkErrorItem>,
  console_errors: Vec<TraceConsoleErrorItem>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  heal_candidates: Vec<ActionHealReport>,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  truncated: bool,
}

fn resolve_trace_path(raw: &str, allowed_roots: &[PathBuf], strict: bool) -> Result<PathBuf, ErrorData> {
  let raw_path = Path::new(raw);
  if strict {
    if raw_path.components().any(|c| matches!(c, Component::ParentDir)) {
      return Err(McpServer::err(format!(
        "trace_inspect path '{raw}' rejected in strict sandbox: parent directory ('..') traversal is not allowed"
      )));
    }
    let canonical_roots: Vec<(PathBuf, PathBuf)> = allowed_roots
      .iter()
      .filter_map(|root| std::fs::canonicalize(root).ok().map(|canon| (root.clone(), canon)))
      .collect();
    if canonical_roots.is_empty() {
      return Err(McpServer::err(
        "trace_inspect rejected in strict sandbox: no readable artifacts_root or script_root is available",
      ));
    }

    let candidate = if raw_path.is_absolute() {
      let within_declared = canonical_roots
        .iter()
        .any(|(orig, canon)| raw_path.starts_with(orig) || raw_path.starts_with(canon));
      if !within_declared {
        return Err(McpServer::err(format!(
          "trace_inspect path '{raw}' rejected in strict sandbox: absolute paths outside artifacts_root/script_root are not allowed"
        )));
      }
      raw_path.to_path_buf()
    } else {
      canonical_roots
        .iter()
        .map(|(_, canon)| canon.join(raw_path))
        .find(|p| p.exists())
        .ok_or_else(|| {
          McpServer::err(format!(
            "trace_inspect path '{raw}' not found inside artifacts_root or script_root"
          ))
        })?
    };

    let resolved =
      std::fs::canonicalize(&candidate).map_err(|e| McpServer::err(format!("trace_inspect path '{raw}': {e}")))?;
    if !canonical_roots.iter().any(|(_, canon)| resolved.starts_with(canon)) {
      return Err(McpServer::err(format!(
        "trace_inspect path '{raw}' rejected in strict sandbox: resolved path escapes artifacts_root/script_root"
      )));
    }
    return Ok(resolved);
  }

  let candidate = if raw_path.is_absolute() || raw_path.exists() {
    raw_path.to_path_buf()
  } else {
    allowed_roots
      .iter()
      .map(|root| root.join(raw_path))
      .find(|p| p.exists())
      .unwrap_or_else(|| raw_path.to_path_buf())
  };
  std::fs::canonicalize(&candidate).map_err(|e| McpServer::err(format!("trace_inspect path '{raw}': {e}")))
}

fn build_trace_inspect_report(
  model: &TraceModel,
  errors_only: bool,
  limit: usize,
  filter: Option<&str>,
) -> TraceInspectReport {
  let all_actions = model.all_actions();
  let failed_actions_count = all_actions.iter().filter(|a| a.error.is_some()).count();

  let filtered_actions: Vec<&Action> = all_actions
    .iter()
    .copied()
    .filter(|a| !errors_only || a.error.is_some())
    .filter(|a| action_matches_filter(a, filter))
    .collect();
  let actions_matching = filtered_actions.len();
  let actions: Vec<TraceActionItem> = filtered_actions.into_iter().take(limit).map(action_to_item).collect();
  let actions_omitted = actions_matching.saturating_sub(actions.len());

  let (trace_errors_total, errors) = collect_trace_errors(model, filter);
  let (failed_network_total, failed_network) = collect_failed_network(model, filter);
  let (console_errors_total, console_errors) = collect_console_errors(model, filter);

  let heal_candidates = collect_heal_candidates(model);
  let primary = model.contexts.first();
  let summary = TraceInspectSummary {
    contexts: model.contexts.len(),
    title: primary.and_then(|c| c.title.clone()),
    browser: primary.map_or_else(String::new, |c| c.browser_name.clone()),
    platform: primary.map_or_else(String::new, |c| c.platform.clone()),
    has_sources: model.has_sources,
    total_actions: all_actions.len(),
    failed_actions: failed_actions_count,
    trace_errors: trace_errors_total,
    console_errors: console_errors_total,
    failed_network: failed_network_total,
  };

  TraceInspectReport {
    summary,
    errors_only,
    actions_matching,
    actions_omitted,
    actions,
    errors,
    failed_network,
    console_errors,
    heal_candidates,
    truncated: false,
  }
}

fn collect_trace_errors(model: &TraceModel, filter: Option<&str>) -> (usize, Vec<TraceErrorItem>) {
  let all: Vec<TraceErrorItem> = model
    .contexts
    .iter()
    .flat_map(|c| c.errors.iter())
    .filter(|err| filter.is_none_or(|f| err.message.to_ascii_lowercase().contains(f)))
    .map(|err| TraceErrorItem {
      message: clip_chars(&err.message, 320),
      location: err.stack.first().map(ToString::to_string),
    })
    .collect();
  let total = all.len();
  (
    total,
    all.into_iter().take(TRACE_INSPECT_MAX_ITEMS_PER_SECTION).collect(),
  )
}

fn collect_failed_network(model: &TraceModel, filter: Option<&str>) -> (usize, Vec<TraceNetworkErrorItem>) {
  let all: Vec<TraceNetworkErrorItem> = model
    .contexts
    .iter()
    .flat_map(|c| c.network.iter())
    .filter(|req| req.failed())
    .filter(|req| {
      filter.is_none_or(|f| {
        req.url.to_ascii_lowercase().contains(f)
          || req
            .failure
            .as_deref()
            .is_some_and(|msg| msg.to_ascii_lowercase().contains(f))
      })
    })
    .map(|req| TraceNetworkErrorItem {
      method: req.method.clone(),
      status: req.status,
      url: clip_chars(&req.url, 160),
      duration_ms: (req.duration_ms * 10.0).round() / 10.0,
      failure: req.failure.as_deref().map(|f| clip_chars(f, 120)),
    })
    .collect();
  let total = all.len();
  (
    total,
    all.into_iter().take(TRACE_INSPECT_MAX_ITEMS_PER_SECTION).collect(),
  )
}

fn collect_console_errors(model: &TraceModel, filter: Option<&str>) -> (usize, Vec<TraceConsoleErrorItem>) {
  let all: Vec<TraceConsoleErrorItem> = model
    .contexts
    .iter()
    .flat_map(|c| c.console.iter())
    .filter(|msg| matches!(msg.message_type.as_str(), "error" | "pageerror"))
    .filter(|msg| filter.is_none_or(|f| msg.text.to_ascii_lowercase().contains(f)))
    .map(|msg| TraceConsoleErrorItem {
      message_type: msg.message_type.clone(),
      text: clip_chars(&msg.text, 240),
      location: (!msg.url.is_empty()).then(|| format!("{}:{}", msg.url, msg.line_number)),
    })
    .collect();
  let total = all.len();
  (
    total,
    all.into_iter().take(TRACE_INSPECT_MAX_ITEMS_PER_SECTION).collect(),
  )
}

fn action_matches_filter(action: &Action, filter: Option<&str>) -> bool {
  let Some(needle) = filter else {
    return true;
  };
  action.display_title().to_ascii_lowercase().contains(needle)
    || action.api_name().to_ascii_lowercase().contains(needle)
    || action
      .locator()
      .is_some_and(|loc| loc.to_ascii_lowercase().contains(needle))
    || action
      .error
      .as_ref()
      .is_some_and(|err| err.message.to_ascii_lowercase().contains(needle))
}

fn action_to_item(action: &Action) -> TraceActionItem {
  TraceActionItem {
    call_id: action.call_id.clone(),
    api_name: action.api_name(),
    title: action.display_title().to_string(),
    locator: action.locator().map(|l| clip_chars(&l, 120)),
    duration_ms: action.duration_ms().map(|d| (d * 10.0).round() / 10.0),
    error: action
      .error
      .as_ref()
      .map(|e| clip_chars(&format!("{}: {}", e.name, e.message), 220)),
    location: action.stack.first().map(ToString::to_string),
  }
}

fn collect_heal_candidates(model: &TraceModel) -> Vec<ActionHealReport> {
  let mut reports = Vec::new();
  for ctx in &model.contexts {
    let mut elements: Vec<DomFingerprint> = ctx.page_elements.clone();
    for action in &ctx.actions {
      if action.error.is_none()
        && let Some(fp) = action.dom_fingerprint.as_ref()
      {
        elements.push(fp.clone());
      }
    }
    if elements.is_empty() {
      continue;
    }
    for action in &ctx.actions {
      if action.error.is_none() || action.locator_bundle.is_none() {
        continue;
      }
      if is_assertion_action(&action.api_name()) || is_assertion_action(&action.title) {
        continue;
      }
      let candidates = rank_heal_candidates(action, &elements);
      if !candidates.is_empty() {
        reports.push(ActionHealReport {
          call_id: action.call_id.clone(),
          api_name: action.api_name(),
          selector: action
            .params
            .get("selector")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string),
          candidates,
        });
      }
    }
  }
  reports
}

fn render_trace_inspect_markdown(report: &TraceInspectReport) -> String {
  let mut out = String::new();
  render_summary_md(&mut out, &report.summary);
  render_heal_candidates_md(&mut out, &report.heal_candidates);
  render_actions_md(&mut out, report);
  render_errors_and_signals_md(&mut out, report);
  truncate_utf8_budget(out, TRACE_INSPECT_MAX_BYTES, TRUNCATION_FOOTER)
}

fn render_summary_md(out: &mut String, s: &TraceInspectSummary) {
  out.push_str("# Trace Inspection\n\n");
  if let Some(title) = s.title.as_deref() {
    let _ = writeln!(out, "- **Title:** {}", sanitize_cell(title, 120));
  }
  let _ = writeln!(
    out,
    "- **Environment:** {} ({}) | contexts: {} | sources: {}",
    if s.browser.is_empty() { "unknown" } else { &s.browser },
    if s.platform.is_empty() { "unknown" } else { &s.platform },
    s.contexts,
    s.has_sources
  );
  let _ = writeln!(
    out,
    "- **Counts:** {} actions ({} failed), {} trace errors, {} console errors, {} failed network requests",
    s.total_actions, s.failed_actions, s.trace_errors, s.console_errors, s.failed_network
  );
}

fn render_heal_candidates_md(out: &mut String, items: &[ActionHealReport]) {
  if items.is_empty() {
    return;
  }
  out.push_str("\n## Heal Candidates\n\n");
  for item in items {
    let selector = item.selector.as_deref().unwrap_or("-");
    let _ = writeln!(
      out,
      "### `{}` ({}, selector `{}`)",
      item.call_id,
      sanitize_cell(&item.api_name, 48),
      sanitize_cell(selector, 80)
    );
    for cand in &item.candidates {
      let _ = writeln!(
        out,
        "- `{}` — confidence **{:.2}** ({})",
        sanitize_cell(&cand.locator, 120),
        cand.confidence,
        sanitize_cell(&cand.reason, 120)
      );
    }
  }
}

fn render_actions_md(out: &mut String, report: &TraceInspectReport) {
  let heading = if report.errors_only {
    "Failed Actions"
  } else {
    "Actions"
  };
  let _ = writeln!(
    out,
    "\n## {heading} (showing {} of {})\n",
    report.actions.len(),
    report.actions_matching
  );
  if report.actions.is_empty() {
    out.push_str("_No actions matched._\n");
    return;
  }
  out.push_str("| Call | Action | Locator | Duration | Status |\n");
  out.push_str("| --- | --- | --- | ---: | --- |\n");
  for act in &report.actions {
    let dur = act
      .duration_ms
      .map_or_else(|| "running".to_string(), |d| format!("{d:.1} ms"));
    let status = act
      .error
      .as_deref()
      .map_or_else(|| "ok".to_string(), |e| format!("ERR: {}", sanitize_cell(e, 96)));
    let loc = act
      .locator
      .as_deref()
      .map_or_else(|| "-".to_string(), |l| sanitize_cell(l, 64));
    let _ = writeln!(
      out,
      "| `{}` | {} | `{}` | {} | {} |",
      sanitize_cell(&act.call_id, 24),
      sanitize_cell(&act.title, 48),
      loc,
      dur,
      status
    );
  }
  if report.actions_omitted > 0 {
    let _ = writeln!(out, "\n_{} additional action(s) omitted._", report.actions_omitted);
  }
}

fn render_errors_and_signals_md(out: &mut String, report: &TraceInspectReport) {
  if !report.errors.is_empty() {
    out.push_str("\n## Trace Errors\n\n");
    for err in &report.errors {
      let loc = err
        .location
        .as_deref()
        .map_or_else(String::new, |l| format!(" ({})", sanitize_cell(l, 80)));
      let _ = writeln!(out, "- {}{loc}", sanitize_cell(&err.message, 200));
    }
  }

  if !report.failed_network.is_empty() {
    out.push_str("\n## Failed Network Requests\n\n");
    out.push_str("| Status | Method | Duration | URL | Failure |\n");
    out.push_str("| ---: | --- | ---: | --- | --- |\n");
    for req in &report.failed_network {
      let fail = req
        .failure
        .as_deref()
        .map_or_else(|| "-".to_string(), |f| sanitize_cell(f, 64));
      let _ = writeln!(
        out,
        "| {} | {} | {:.1} ms | `{}` | {} |",
        req.status,
        sanitize_cell(&req.method, 12),
        req.duration_ms,
        sanitize_cell(&req.url, 96),
        fail
      );
    }
  }

  if !report.console_errors.is_empty() {
    out.push_str("\n## Console Errors\n\n");
    for msg in &report.console_errors {
      let loc = msg
        .location
        .as_deref()
        .map_or_else(String::new, |l| format!(" [{}]", sanitize_cell(l, 64)));
      let _ = writeln!(
        out,
        "- `[{}]` {}{loc}",
        sanitize_cell(&msg.message_type, 16),
        sanitize_cell(&msg.text, 180)
      );
    }
  }
}

fn render_trace_inspect_json(mut report: TraceInspectReport) -> Result<String, ErrorData> {
  let pretty = json_pretty(&report)?;
  if pretty.len() <= TRACE_INSPECT_MAX_BYTES {
    return Ok(pretty);
  }
  let compact = serde_json::to_string(&report).map_err(McpServer::err)?;
  if compact.len() <= TRACE_INSPECT_MAX_BYTES {
    return Ok(compact);
  }

  // Progressively trim list sections while keeping valid JSON within budget.
  report.truncated = true;
  while serde_json::to_string(&report).map_err(McpServer::err)?.len() > TRACE_INSPECT_MAX_BYTES {
    if report.actions.len() > 1 {
      let keep = report.actions.len() / 2;
      let removed = report.actions.len() - keep;
      report.actions.truncate(keep);
      report.actions_omitted += removed;
    } else if report.failed_network.len() > 1 {
      report.failed_network.truncate(report.failed_network.len() / 2);
    } else if report.console_errors.len() > 1 {
      report.console_errors.truncate(report.console_errors.len() / 2);
    } else if report.errors.len() > 1 {
      report.errors.truncate(report.errors.len() / 2);
    } else if !report.actions.is_empty() {
      report.actions.clear();
      report.actions_omitted = report.actions_matching;
    } else if !report.failed_network.is_empty() {
      report.failed_network.clear();
    } else if !report.console_errors.is_empty() {
      report.console_errors.clear();
    } else if !report.errors.is_empty() {
      report.errors.clear();
    } else {
      report.heal_candidates.clear();
      break;
    }
  }
  serde_json::to_string(&report).map_err(McpServer::err)
}

fn clip_chars(text: &str, max_chars: usize) -> String {
  let mut out = String::new();
  for (idx, ch) in text.chars().enumerate() {
    if idx >= max_chars {
      out.push('…');
      break;
    }
    if matches!(ch, '\n' | '\r' | '\t') {
      out.push(' ');
    } else {
      out.push(ch);
    }
  }
  out
}

fn truncate_utf8_budget(text: String, max_bytes: usize, footer: &str) -> String {
  if text.len() <= max_bytes {
    return text;
  }
  let target = max_bytes.saturating_sub(footer.len());
  let mut out = String::with_capacity(max_bytes);
  for ch in text.chars() {
    if out.len() + ch.len_utf8() > target {
      break;
    }
    out.push(ch);
  }
  out.push_str(footer);
  out
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use ferridriver::backend::BackendKind;
  use ferridriver::state::ConnectMode;
  use serde_json::json;

  use super::*;
  use crate::params::DiagnosticsParams;

  #[tokio::test]
  async fn trace_insight_handles_waterfall_case_insensitive_lookup_and_unknown_key()
  -> Result<(), Box<dyn std::error::Error>> {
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
      {"name":"firstContentfulPaint","ph":"I","ts":102000,"pid":1,"tid":1,"args":{"frame":"F1","data":{"frame":"F1"}}}
    ]"#;
    let report = Arc::new(ferridriver_perf::analyze_json(raw)?);
    let server = McpServer::new(ConnectMode::Launch, BackendKind::CdpPipe);
    server.state.set_last_trace("default", report);

    // Waterfall returns network table.
    let wf: DiagnosticsParams = serde_json::from_value(json!({
      "type": "trace_insight",
      "insight": "waterfall"
    }))?;
    let wf_res = server.diag_trace_insight(wf).await?;
    let wf_text = format!("{wf_res:?}");
    assert!(wf_text.contains("Network Waterfall"), "{wf_text}");
    assert!(wf_text.contains("https://site.example/"), "{wf_text}");

    // Normalized snake_case lookup finds DocumentLatency.
    let ins: DiagnosticsParams = serde_json::from_value(json!({
      "type": "trace_insight",
      "insight": "document_latency"
    }))?;
    let ins_res = server.diag_trace_insight(ins).await?;
    assert_eq!(ins_res.is_error, Some(false));

    // Unknown insight returns error listing available keys.
    let bad: DiagnosticsParams = serde_json::from_value(json!({
      "type": "trace_insight",
      "insight": "NonExistentInsight"
    }))?;
    let Err(err) = server.diag_trace_insight(bad).await else {
      return Err("expected error for unknown insight".into());
    };
    assert!(err.message.contains("Available insight keys"), "{}", err.message);
    assert!(err.message.contains("waterfall"), "{}", err.message);
    Ok(())
  }

  fn unique_temp_dir(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
      "ferridriver-trace-inspect-{label}-{}-{stamp}",
      std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
  }

  /// Minimal stored-ZIP writer (compression method 0, standard IEEE CRC-32) so
  /// tests exercise real `.zip` archive inspection via `ferridriver_trace`.
  fn write_stored_zip(path: &Path, entries: &[(&str, &[u8])]) {
    fn crc32(data: &[u8]) -> u32 {
      let mut crc = 0xFFFF_FFFF_u32;
      for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
          crc = if (crc & 1) != 0 {
            (crc >> 1) ^ 0xEDB8_8320
          } else {
            crc >> 1
          };
        }
      }
      !crc
    }

    let mut buf = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
      let name_bytes = name.as_bytes();
      let offset = u32::try_from(buf.len()).expect("zip offset fits u32");
      let crc = crc32(data);
      let size = u32::try_from(data.len()).expect("entry size fits u32");
      let name_len = u16::try_from(name_bytes.len()).expect("name len fits u16");

      // Local file header.
      buf.extend_from_slice(&0x0403_4B50_u32.to_le_bytes());
      buf.extend_from_slice(&20_u16.to_le_bytes());
      buf.extend_from_slice(&0_u16.to_le_bytes());
      buf.extend_from_slice(&0_u16.to_le_bytes());
      buf.extend_from_slice(&0_u16.to_le_bytes());
      buf.extend_from_slice(&0_u16.to_le_bytes());
      buf.extend_from_slice(&crc.to_le_bytes());
      buf.extend_from_slice(&size.to_le_bytes());
      buf.extend_from_slice(&size.to_le_bytes());
      buf.extend_from_slice(&name_len.to_le_bytes());
      buf.extend_from_slice(&0_u16.to_le_bytes());
      buf.extend_from_slice(name_bytes);
      buf.extend_from_slice(data);

      // Central directory header.
      central.extend_from_slice(&0x0201_4B50_u32.to_le_bytes());
      central.extend_from_slice(&20_u16.to_le_bytes());
      central.extend_from_slice(&20_u16.to_le_bytes());
      central.extend_from_slice(&0_u16.to_le_bytes());
      central.extend_from_slice(&0_u16.to_le_bytes());
      central.extend_from_slice(&0_u16.to_le_bytes());
      central.extend_from_slice(&0_u16.to_le_bytes());
      central.extend_from_slice(&crc.to_le_bytes());
      central.extend_from_slice(&size.to_le_bytes());
      central.extend_from_slice(&size.to_le_bytes());
      central.extend_from_slice(&name_len.to_le_bytes());
      central.extend_from_slice(&0_u16.to_le_bytes());
      central.extend_from_slice(&0_u16.to_le_bytes());
      central.extend_from_slice(&0_u16.to_le_bytes());
      central.extend_from_slice(&0_u16.to_le_bytes());
      central.extend_from_slice(&0_u32.to_le_bytes());
      central.extend_from_slice(&offset.to_le_bytes());
      central.extend_from_slice(name_bytes);
    }

    let central_offset = u32::try_from(buf.len()).expect("central offset fits u32");
    let central_size = u32::try_from(central.len()).expect("central size fits u32");
    let count = u16::try_from(entries.len()).expect("entry count fits u16");
    buf.extend_from_slice(&central);

    // End of central directory record.
    buf.extend_from_slice(&0x0605_4B50_u32.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.extend_from_slice(&count.to_le_bytes());
    buf.extend_from_slice(&count.to_le_bytes());
    buf.extend_from_slice(&central_size.to_le_bytes());
    buf.extend_from_slice(&central_offset.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());

    std::fs::write(path, buf).expect("write zip");
  }

  struct TestSandboxConfig {
    artifacts: PathBuf,
    scripts: PathBuf,
    strict: bool,
  }

  impl crate::server::McpServerConfig for TestSandboxConfig {
    fn artifacts_root(&self) -> PathBuf {
      self.artifacts.clone()
    }
    fn script_root(&self) -> PathBuf {
      self.scripts.clone()
    }
    fn strict_sandbox(&self) -> bool {
      self.strict
    }
  }

  fn extract_text(res: &CallToolResult) -> String {
    res
      .content
      .iter()
      .filter_map(|c| match c {
        ContentBlock::Text(t) => Some(t.text.as_str()),
        _ => None,
      })
      .collect::<Vec<_>>()
      .join("\n")
  }

  #[tokio::test]
  async fn trace_inspect_reads_zip_offline_with_heal_candidates_and_filters() -> Result<(), Box<dyn std::error::Error>>
  {
    let dir = unique_temp_dir("offline");
    let zip_path = dir.join("trace.zip");

    let trace_stream = concat!(
      r#"{"version":8,"type":"context-options","origin":"library","browserName":"chromium","platform":"darwin","wallTime":1000,"monotonicTime":0,"title":"checkout","options":{}}"#,
      "\n",
      r#"{"type":"before","callId":"call@1","startTime":10,"class":"Page","method":"goto","title":"page.goto","params":{"url":"https://shop.example/checkout"}}"#,
      "\n",
      r#"{"type":"after","callId":"call@1","endTime":60}"#,
      "\n",
      r##"{"type":"before","callId":"call@2","startTime":70,"class":"Locator","method":"click","title":"locator.click","params":{"selector":"#old-pay-btn"},"locatorBundle":{"role":"button","name":"Pay Now","testId":"pay-submit","css":"#old-pay-btn","landmark":"main"}}"##,
      "\n",
      r#"{"type":"after","callId":"call@2","endTime":5070,"error":{"name":"TimeoutError","message":"Timeout 5000ms exceeded"},"pageElements":[{"ariaRole":"button","accessibleName":"Pay Now","tag":"button","attributes":{"data-testid":"pay-submit"},"ancestorRoles":["main"],"siblingIndex":1}]}"#,
      "\n",
      r#"{"type":"before","callId":"call@3","startTime":5080,"class":"Expect","method":"toHaveText","title":"Expect \"toHaveText\"","params":{"selector":".total"},"locatorBundle":{"role":"button","name":"Pay Now","testId":"pay-submit"}}"#,
      "\n",
      r#"{"type":"after","callId":"call@3","endTime":5100,"error":{"name":"AssertionError","message":"expected $20, got $25"}}"#,
      "\n",
      r#"{"type":"console","time":80,"messageType":"error","text":"Unhandled rejection in checkout.js","location":{"url":"https://shop.example/checkout.js","lineNumber":42,"columnNumber":1}}"#,
      "\n",
      r#"{"type":"error","message":"Checkout flow failed","stack":[{"file":"tests/checkout.spec.ts","line":18,"column":5}]}"#,
      "\n",
    );
    let network_stream = concat!(
      r#"{"type":"resource-snapshot","snapshot":{"time":12,"request":{"method":"GET","url":"https://shop.example/app.js"},"response":{"status":200,"content":{"mimeType":"text/javascript"}}}}"#,
      "\n",
      r#"{"type":"resource-snapshot","snapshot":{"time":55,"request":{"method":"POST","url":"https://shop.example/api/pay"},"response":{"status":502,"content":{"mimeType":"application/json"}}}}"#,
      "\n",
    );
    write_stored_zip(
      &zip_path,
      &[
        ("trace.trace", trace_stream.as_bytes()),
        ("trace.network", network_stream.as_bytes()),
      ],
    );

    let server = McpServer::new(ConnectMode::Launch, BackendKind::CdpPipe);

    // Markdown output with errors_only=true skips passing `page.goto`.
    let md_params: DiagnosticsParams = serde_json::from_value(json!({
      "type": "trace_inspect",
      "trace_path": zip_path.to_string_lossy(),
      "errors_only": true
    }))?;
    let md_res = server.diag_trace_inspect(md_params).await?;
    assert_eq!(md_res.is_error, Some(false));
    let md = extract_text(&md_res);
    assert!(md.len() <= TRACE_INSPECT_MAX_BYTES, "len={}", md.len());
    assert!(md.contains("# Trace Inspection"), "{md}");
    assert!(md.contains("getByTestId('pay-submit')"), "{md}");
    assert!(md.contains("https://shop.example/api/pay"), "{md}");
    assert!(md.contains("Unhandled rejection in checkout.js"), "{md}");
    assert!(!md.contains("page.goto"), "errors_only should omit passing goto:\n{md}");

    // JSON output includes structured healCandidates for call@2 ONLY (never call@3 assertion).
    let json_params: DiagnosticsParams = serde_json::from_value(json!({
      "type": "trace_inspect",
      "trace_path": zip_path.to_string_lossy(),
      "format": "json"
    }))?;
    let json_res = server.diag_trace_inspect(json_params).await?;
    let raw_json = extract_text(&json_res);
    assert!(raw_json.len() <= TRACE_INSPECT_MAX_BYTES, "len={}", raw_json.len());
    let parsed: serde_json::Value = serde_json::from_str(&raw_json)?;
    assert_eq!(parsed["summary"]["totalActions"], 3);
    assert_eq!(parsed["summary"]["failedActions"], 2);
    assert_eq!(parsed["summary"]["failedNetwork"], 1);
    assert_eq!(parsed["summary"]["consoleErrors"], 1);
    let heals = parsed["healCandidates"].as_array().expect("healCandidates array");
    assert_eq!(
      heals.len(),
      1,
      "only interaction call@2 may be healed, never assertion call@3"
    );
    assert_eq!(heals[0]["callId"], "call@2");
    assert_eq!(heals[0]["candidates"][0]["locator"], "getByTestId('pay-submit')");

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
  }

  #[tokio::test]
  async fn trace_inspect_enforces_strict_sandbox_containment() -> Result<(), Box<dyn std::error::Error>> {
    let base = unique_temp_dir("sandbox");
    let artifacts = base.join("artifacts");
    let scripts = base.join("scripts");
    std::fs::create_dir_all(&artifacts)?;
    std::fs::create_dir_all(&scripts)?;

    let minimal_trace = r#"{"version":8,"type":"context-options","origin":"library","browserName":"chromium","platform":"darwin","wallTime":1,"monotonicTime":0,"options":{}}"#;
    let inside_zip = artifacts.join("ok.zip");
    let outside_zip = base.join("secret.zip");
    write_stored_zip(&inside_zip, &[("trace.trace", minimal_trace.as_bytes())]);
    write_stored_zip(&outside_zip, &[("trace.trace", minimal_trace.as_bytes())]);

    let cfg = Arc::new(TestSandboxConfig {
      artifacts: artifacts.clone(),
      scripts: scripts.clone(),
      strict: true,
    });
    let server = McpServer::with_config(ConnectMode::Launch, BackendKind::CdpPipe, cfg);

    // Contained relative path inside artifacts_root succeeds.
    let ok_params: DiagnosticsParams = serde_json::from_value(json!({
      "type": "trace_inspect",
      "trace_path": "ok.zip"
    }))?;
    let ok_res = server.diag_trace_inspect(ok_params).await?;
    assert_eq!(ok_res.is_error, Some(false));

    // Parent traversal `..` is rejected in strict sandbox.
    let dotdot: DiagnosticsParams = serde_json::from_value(json!({
      "type": "trace_inspect",
      "trace_path": "../secret.zip"
    }))?;
    let Err(err) = server.diag_trace_inspect(dotdot).await else {
      return Err("expected strict sandbox error for ..".into());
    };
    assert!(err.message.contains("strict sandbox"), "{}", err.message);

    // Absolute path outside allowed roots is rejected in strict sandbox.
    let abs_outside: DiagnosticsParams = serde_json::from_value(json!({
      "type": "trace_inspect",
      "trace_path": outside_zip.to_string_lossy()
    }))?;
    let Err(err) = server.diag_trace_inspect(abs_outside).await else {
      return Err("expected strict sandbox error for outside absolute path".into());
    };
    assert!(err.message.contains("strict sandbox"), "{}", err.message);

    // Symlink escaping artifacts_root is rejected in strict sandbox.
    #[cfg(unix)]
    {
      let link = artifacts.join("escape.zip");
      std::os::unix::fs::symlink(&outside_zip, &link)?;
      let sym_params: DiagnosticsParams = serde_json::from_value(json!({
        "type": "trace_inspect",
        "trace_path": "escape.zip"
      }))?;
      let Err(err) = server.diag_trace_inspect(sym_params).await else {
        return Err("expected strict sandbox error for symlink escape".into());
      };
      assert!(err.message.contains("escapes"), "{}", err.message);
    }

    let _ = std::fs::remove_dir_all(&base);
    Ok(())
  }

  #[tokio::test]
  async fn trace_inspect_respects_eight_kib_budget_in_markdown_and_json() -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("budget");
    let zip_path = dir.join("huge.zip");

    let mut trace = String::from(
      r#"{"version":8,"type":"context-options","origin":"library","browserName":"chromium","platform":"linux","wallTime":1,"monotonicTime":0,"title":"huge-run","options":{}}"#,
    );
    trace.push('\n');
    for i in 0..150 {
      let _ = writeln!(
        trace,
        r#"{{"type":"before","callId":"call@{i}","startTime":{i},"class":"Locator","method":"click","title":"locator.click","params":{{"selector":"button[data-item='item-{i}-long-selector-padding-abcdefghij']"}}}}"#
      );
      let _ = writeln!(
        trace,
        r#"{{"type":"after","callId":"call@{i}","endTime":{},"error":{{"name":"TimeoutError","message":"Timeout waiting for element {i} with long diagnostic details repeated repeated repeated"}}}}"#,
        i + 100
      );
    }
    write_stored_zip(&zip_path, &[("trace.trace", trace.as_bytes())]);

    let server = McpServer::new(ConnectMode::Launch, BackendKind::CdpPipe);

    let md_params: DiagnosticsParams = serde_json::from_value(json!({
      "type": "trace_inspect",
      "trace_path": zip_path.to_string_lossy(),
      "limit": 150
    }))?;
    let md = extract_text(&server.diag_trace_inspect(md_params).await?);
    assert!(md.len() <= TRACE_INSPECT_MAX_BYTES, "md len={}", md.len());
    assert!(md.contains("Output truncated to 8 KiB budget"), "{md}");

    let json_params: DiagnosticsParams = serde_json::from_value(json!({
      "type": "trace_inspect",
      "trace_path": zip_path.to_string_lossy(),
      "limit": 150,
      "format": "json"
    }))?;
    let js = extract_text(&server.diag_trace_inspect(json_params).await?);
    assert!(js.len() <= TRACE_INSPECT_MAX_BYTES, "json len={}", js.len());
    let parsed: serde_json::Value = serde_json::from_str(&js)?;
    assert_eq!(parsed["truncated"], true);

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
  }
}
