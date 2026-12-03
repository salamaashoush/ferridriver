use std::fmt::Write as _;
use std::sync::Arc;

use ferridriver::audit::{BLINK_SELECTOR_STATS_CATEGORY, PerformanceOptions};
use ferridriver::options::LoadState;
use ferridriver_perf::{AnalyzeOptions, Report, RequestSummary};
use rmcp::{
  ErrorData,
  model::{CallToolResult, ContentBlock, Resource},
};

use super::{
  OutputFormat, artifact_rel_path, format_bytes_u64, json_pretty, ok_with_artifact, parse_preset, sanitize_cell,
};
use crate::params::DiagnosticsParams;
use crate::server::McpServer;

const INSIGHT_HINT: &str = "\nCall `diagnostics(type=\"trace_insight\", insight=\"<Key>\")` to inspect full items (or `insight=\"waterfall\"` for the network waterfall).";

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
}
