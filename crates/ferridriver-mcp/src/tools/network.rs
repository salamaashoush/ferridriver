use crate::params::{AuditKind, AuditParams, DiagFormat, InspectKind, InspectParams};
use crate::server::McpServer;
use ferridriver::capture_api::{CaptureApiOptions, capture_from_requests};
use rmcp::{ErrorData, handler::server::wrapper::Parameters, model::CallToolResult, tool, tool_router};

#[tool_router(router = network_router, vis = "pub")]
impl McpServer {
  #[tool(
    name = "inspect",
    title = "Inspect Logs, Network & Traces",
    description = "Read-only session inspection: console/pageerror logs (`console`, `console_detail`), \
    HTTP traffic (`network`, `network_detail`), Tier-0 API manifest & replay script synthesis (`capture_api`), \
    cached trace drill-down (`trace_insight` by insight key or `'waterfall'`), offline `.zip` trace \
    archive inspection (`trace_inspect` via `trace_path`, no browser launched), and queued visual \
    annotations (`annotations`, no browser launched).",
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn inspect(&self, Parameters(p): Parameters<InspectParams>) -> Result<CallToolResult, ErrorData> {
    match p.kind {
      InspectKind::Console => Box::pin(self.diag_console(p)).await,
      InspectKind::ConsoleDetail => Box::pin(self.diag_console_detail(p)).await,
      InspectKind::Network => Box::pin(self.diag_network(p)).await,
      InspectKind::NetworkDetail => Box::pin(self.diag_network_detail(p)).await,
      InspectKind::CaptureApi => Box::pin(self.diag_capture_api(p)).await,
      InspectKind::TraceInsight => Box::pin(self.diag_trace_insight(p)).await,
      InspectKind::TraceInspect => Box::pin(self.diag_trace_inspect(p)).await,
      InspectKind::Annotations => self.diag_annotations(&p),
    }
  }

  #[tool(
    name = "audit",
    title = "Audit, Profile & Heap Analysis",
    description = "Active page diagnostics that may reload, trace, or snapshot the page: Lighthouse \
    audit (`audit`), axe-core (`accessibility`), SEO/Best-Practices/Security (`page_quality`), \
    performance tracing (`trace_start` with optional `auto_stop: true`, `trace_stop`), V8 heap leak \
    analysis (`heap_summary`, `heap_baseline`, `heap_diff`, `heap_query`), and JS/CSS code coverage \
    (`coverage_start`, `coverage_stop`). Defaults to Markdown (`format: 'json'` for raw JSON).",
    annotations(read_only_hint = false, open_world_hint = false)
  )]
  async fn audit(
    &self,
    Parameters(p): Parameters<AuditParams>,
    meta: rmcp::model::RequestMetaObject,
    peer: rmcp::service::Peer<rmcp::RoleServer>,
  ) -> Result<CallToolResult, ErrorData> {
    let token = meta.get_progress_token();
    let slow_label = match p.kind {
      AuditKind::Audit => Some("audit"),
      AuditKind::TraceStart => Some("trace_start"),
      AuditKind::HeapDiff => Some("heap_diff"),
      _ => None,
    };
    if let Some(label) = slow_label {
      McpServer::emit_progress(&peer, token.as_ref(), 0.0, Some(1.0), &format!("running {label}")).await;
    }

    let result = match p.kind {
      AuditKind::Audit => Box::pin(self.diag_audit(p)).await,
      AuditKind::Accessibility => Box::pin(self.diag_accessibility(p)).await,
      AuditKind::PageQuality => Box::pin(self.diag_page_quality(p)).await,
      AuditKind::TraceStart => Box::pin(self.diag_trace_start(p)).await,
      AuditKind::TraceStop => Box::pin(self.diag_trace_stop(p)).await,
      AuditKind::HeapSummary => Box::pin(self.diag_heap_summary(p)).await,
      AuditKind::HeapBaseline => Box::pin(self.diag_heap_baseline(p)).await,
      AuditKind::HeapDiff => Box::pin(self.diag_heap_diff(p)).await,
      AuditKind::HeapQuery => Box::pin(self.diag_heap_query(p)).await,
      AuditKind::CoverageStart => Box::pin(self.diag_coverage_start(p)).await,
      AuditKind::CoverageStop => Box::pin(self.diag_coverage_stop(p)).await,
    };

    if let Some(label) = slow_label {
      McpServer::emit_progress(&peer, token.as_ref(), 1.0, Some(1.0), &format!("{label} complete")).await;
    }
    result
  }
}

impl McpServer {
  /// `inspect(type: "capture_api")`: crystallize captured first-party XHR/fetch/GraphQL
  /// traffic into a Tier-0 API manifest and/or deterministic TypeScript replay script.
  pub(crate) async fn diag_capture_api(&self, p: InspectParams) -> Result<CallToolResult, ErrorData> {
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

        let emit_script = p.emit_script.unwrap_or(false);
        let output = match (emit_script, p.format) {
          (true, Some(DiagFormat::Json)) => {
            let combined = serde_json::json!({
              "manifest": manifest,
              "typescript": manifest.emit_typescript_script(),
            });
            serde_json::to_string_pretty(&combined).map_err(Self::err)?
          },
          (true, _) => manifest.emit_typescript_script(),
          (false, _) => serde_json::to_string_pretty(&manifest).map_err(Self::err)?,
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
  fn inspect_and_audit_tools_registered_with_expected_annotations_and_schemas() {
    let router = McpServer::tool_router();
    assert!(router.get("diagnostics").is_none(), "legacy diagnostics tool removed");
    assert!(
      router.get("capture_api").is_none(),
      "standalone capture_api tool removed"
    );
    assert!(router.get("mock").is_none(), "standalone mock tool removed");

    let inspect = router.get("inspect").expect("inspect tool registered");
    assert_eq!(inspect.annotations.as_ref().and_then(|a| a.read_only_hint), Some(true));
    assert_eq!(
      inspect.annotations.as_ref().and_then(|a| a.open_world_hint),
      Some(false)
    );
    let inspect_props = inspect
      .input_schema
      .get("properties")
      .and_then(serde_json::Value::as_object)
      .expect("inspect schema properties");
    for field in [
      "type",
      "level",
      "filter",
      "resource_type",
      "summary",
      "limit",
      "offset",
      "id",
      "index",
      "insight",
      "trace_path",
      "errors_only",
      "origin",
      "emit_script",
      "format",
      "session",
    ] {
      assert!(inspect_props.contains_key(field), "missing inspect property '{field}'");
    }
    assert!(
      !inspect_props.contains_key("preset"),
      "inspect must not expose audit-only params"
    );

    let audit = router.get("audit").expect("audit tool registered");
    assert_eq!(audit.annotations.as_ref().and_then(|a| a.read_only_hint), Some(false));
    assert_eq!(audit.annotations.as_ref().and_then(|a| a.open_world_hint), Some(false));
    let audit_props = audit
      .input_schema
      .get("properties")
      .and_then(serde_json::Value::as_object)
      .expect("audit schema properties");
    for field in [
      "type",
      "preset",
      "reload",
      "auto_stop",
      "categories",
      "min_impact",
      "query_mode",
      "node_id",
      "format",
      "save",
      "session",
    ] {
      assert!(audit_props.contains_key(field), "missing audit property '{field}'");
    }
    assert!(
      !audit_props.contains_key("trace_path"),
      "audit must not expose inspect-only params"
    );
  }

  #[test]
  fn inspect_capture_api_params_deserialize_defaults_and_overrides() -> Result<(), serde_json::Error> {
    let minimal: InspectParams = serde_json::from_value(json!({ "type": "capture_api" }))?;
    assert_eq!(minimal.kind, InspectKind::CaptureApi);
    assert!(minimal.origin.is_none());
    assert!(minimal.emit_script.is_none());

    let custom: InspectParams = serde_json::from_value(json!({
      "type": "capture_api",
      "origin": "https://app.example.com",
      "include_subdomains": false,
      "allow_third_party": true,
      "emit_script": true,
      "format": "json",
      "session": "staging:api"
    }))?;
    assert_eq!(custom.origin.as_deref(), Some("https://app.example.com"));
    assert_eq!(custom.include_subdomains, Some(false));
    assert_eq!(custom.allow_third_party, Some(true));
    assert_eq!(custom.emit_script, Some(true));
    assert_eq!(custom.format, Some(DiagFormat::Json));
    assert_eq!(custom.session.session.as_deref(), Some("staging:api"));
    Ok(())
  }
}
