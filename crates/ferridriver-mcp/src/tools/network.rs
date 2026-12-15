use crate::params::{CaptureApiFormat, CaptureApiParams, DiagnosticsKind, DiagnosticsParams};
use crate::server::McpServer;
use ferridriver::capture_api::{CaptureApiOptions, capture_from_requests};
use rmcp::{ErrorData, handler::server::wrapper::Parameters, model::CallToolResult, tool, tool_router};

#[tool_router(router = network_router, vis = "pub")]
impl McpServer {
  #[tool(
    name = "diagnostics",
    title = "Page Diagnostics",
    description = "All-in-one page diagnostics, Lighthouse auditing, performance tracing, accessibility, \
    page quality, V8 heap leak analysis, coverage, and console/network inspection. REQUIRED param `type`: \
    `audit` (unified Lighthouse Performance/Accessibility/Best Practices/SEO/Security report), \
    `accessibility` (axe-core + 0-100 Lighthouse Accessibility score), \
    `page_quality` (SEO, Best Practices, Security header scores), \
    `trace_start` (begin trace; pass `auto_stop: true` for a 1-call trace + Core Web Vitals + Lantern analysis), \
    `trace_stop` (stop trace and analyze), \
    `trace_insight` (full item drill-down for an `insight` key or `waterfall` from the last trace), \
    `trace_inspect` (offline inspection of a recorded `.zip` trace archive via `trace_path`, with `errors_only`, `limit`, `filter`, and deterministic `heal_candidates` — no browser launched), \
    `console` / `console_detail` (paginated console + uncaught pageerrors; detail by `id` includes CDP stack frames), \
    `network` / `network_detail` (paginated HTTP log with `resource_type`, `filter`, `summary`; detail by `id` includes headers, timing, security, and bounded body), \
    `heap_summary` / `heap_baseline` / `heap_diff` / `heap_query` (compact V8 heap stats, 1-call leak detection, and retaining-path/dominator/detached-DOM queries), \
    `coverage_start` / `coverage_stop` (JS & CSS unused byte coverage). \
    Defaults to compact LLM-friendly Markdown for reports (`format: 'json'` for raw JSON).",
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn diagnostics(&self, Parameters(p): Parameters<DiagnosticsParams>) -> Result<CallToolResult, ErrorData> {
    match p.r#type {
      DiagnosticsKind::Console => Box::pin(self.diag_console(p)).await,
      DiagnosticsKind::ConsoleDetail => Box::pin(self.diag_console_detail(p)).await,
      DiagnosticsKind::Network => Box::pin(self.diag_network(p)).await,
      DiagnosticsKind::NetworkDetail => Box::pin(self.diag_network_detail(p)).await,
      DiagnosticsKind::TraceStart => Box::pin(self.diag_trace_start(p)).await,
      DiagnosticsKind::TraceStop => Box::pin(self.diag_trace_stop(p)).await,
      DiagnosticsKind::TraceInsight => Box::pin(self.diag_trace_insight(p)).await,
      DiagnosticsKind::TraceInspect => Box::pin(self.diag_trace_inspect(p)).await,
      DiagnosticsKind::Audit => Box::pin(self.diag_audit(p)).await,
      DiagnosticsKind::Accessibility => Box::pin(self.diag_accessibility(p)).await,
      DiagnosticsKind::PageQuality => Box::pin(self.diag_page_quality(p)).await,
      DiagnosticsKind::HeapSummary => Box::pin(self.diag_heap_summary(p)).await,
      DiagnosticsKind::HeapBaseline => Box::pin(self.diag_heap_baseline(p)).await,
      DiagnosticsKind::HeapDiff => Box::pin(self.diag_heap_diff(p)).await,
      DiagnosticsKind::HeapQuery => Box::pin(self.diag_heap_query(p)).await,
      DiagnosticsKind::CoverageStart => Box::pin(self.diag_coverage_start(p)).await,
      DiagnosticsKind::CoverageStop => Box::pin(self.diag_coverage_stop(p)).await,
    }
  }

  #[tool(
    name = "capture_api",
    title = "Capture Tier-0 API Manifest",
    description = "Crystallize the active page's captured first-party XHR/fetch/GraphQL network exchanges \
    into a clean Tier-0 API manifest (and optional deterministic TypeScript `request` replay script). \
    Filters out static assets (.js, .css, .png, .woff2) and analytics noise, strips volatile headers, \
    parameterizes Cookie/Authorization/CSRF credentials into {{COOKIE}}/{{AUTH_TOKEN}}/{{CSRF_TOKEN}}, \
    detects GraphQL operations, and deduplicates REST endpoints with `:id` path templates.",
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn capture_api(&self, Parameters(p): Parameters<CaptureApiParams>) -> Result<CallToolResult, ErrorData> {
    self
      .on_session(p.session.as_opt(), async |s| {
        let handles = self
          .state
          .log_handles_for(&s)
          .await
          .ok_or_else(|| Self::err(format!("Context '{s}' not found")))?;

        let requests = {
          let log = handles.network.read().await;
          log.clone()
        };

        let inferred_origin = match p.origin.as_deref().map(str::trim).filter(|o| !o.is_empty()) {
          Some(explicit) => Some(explicit.to_owned()),
          None => self
            .existing_page(&s)
            .await
            .map(|page| page.url())
            .filter(|url| url.starts_with("http://") || url.starts_with("https://")),
        };

        let opts = CaptureApiOptions {
          origin: inferred_origin,
          include_subdomains: p.include_subdomains,
          allow_third_party: p.allow_third_party.unwrap_or(false),
        };
        let manifest = capture_from_requests(&requests, &opts).await;

        let output = match p.format.unwrap_or_default() {
          CaptureApiFormat::Json => serde_json::to_string_pretty(&manifest).map_err(Self::err)?,
          CaptureApiFormat::Ts => manifest.emit_typescript_script(),
          CaptureApiFormat::Both => {
            let combined = serde_json::json!({
              "manifest": manifest,
              "typescript": manifest.emit_typescript_script(),
            });
            serde_json::to_string_pretty(&combined).map_err(Self::err)?
          },
        };
        Ok(self.ok_text(output))
      })
      .await
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn capture_api_tool_is_registered_with_expected_schema() {
    let router = McpServer::tool_router();
    let tool = router.get("capture_api").expect("capture_api tool registered");
    assert_eq!(tool.name.as_ref(), "capture_api");
    assert_eq!(tool.annotations.as_ref().and_then(|a| a.read_only_hint), Some(true));
    let props = tool
      .input_schema
      .get("properties")
      .and_then(serde_json::Value::as_object)
      .expect("capture_api schema properties");
    for field in ["origin", "include_subdomains", "allow_third_party", "format", "session"] {
      assert!(props.contains_key(field), "missing schema property '{field}'");
    }
  }

  #[test]
  fn capture_api_params_deserialize_defaults_and_overrides() -> Result<(), serde_json::Error> {
    let empty: CaptureApiParams = serde_json::from_value(json!({}))?;
    assert!(empty.origin.is_none());
    assert!(empty.format.is_none());

    let custom: CaptureApiParams = serde_json::from_value(json!({
      "origin": "https://app.example.com",
      "include_subdomains": false,
      "allow_third_party": true,
      "format": "ts",
      "session": "staging:api"
    }))?;
    assert_eq!(custom.origin.as_deref(), Some("https://app.example.com"));
    assert_eq!(custom.include_subdomains, Some(false));
    assert_eq!(custom.allow_third_party, Some(true));
    assert_eq!(custom.format, Some(CaptureApiFormat::Ts));
    assert_eq!(custom.session.session.as_deref(), Some("staging:api"));
    Ok(())
  }
}
