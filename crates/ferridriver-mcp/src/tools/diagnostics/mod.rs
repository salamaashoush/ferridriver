//! Diagnostic implementations backing the `inspect` and `audit` MCP tools.

mod annotations;
mod audit;
mod coverage;
mod heap;
mod logs;
mod trace;

pub(crate) use annotations::{format_annotation_batch_for_mcp, format_annotation_reply, strip_host_paths_from_batch};

use crate::server::McpServer;
use rmcp::{
  ErrorData,
  model::{CallToolResult, ContentBlock},
};

/// Build a safe, unique relative path under `artifacts_root`.
pub(crate) fn artifact_rel_path(subdir: &str, session: &str, ext: &str) -> String {
  let stamp = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map_or(0, |d| d.as_millis());
  let safe = session.replace([':', '/', '\\'], "_");
  format!("{subdir}/{safe}-{stamp}.{ext}")
}

/// Serialize a value to pretty JSON, converting errors into MCP tool errors.
pub(crate) fn json_pretty<T: serde::Serialize + ?Sized>(value: &T) -> Result<String, ErrorData> {
  serde_json::to_string_pretty(value).map_err(McpServer::err)
}

/// Return a text result, attaching an optional persisted artifact link block.
pub(crate) fn ok_with_artifact(server: &McpServer, body: String, artifact: Option<ContentBlock>) -> CallToolResult {
  let mut blocks = vec![server.text(body)];
  if let Some(link) = artifact {
    blocks.push(link);
  }
  CallToolResult::success(blocks)
}

/// Slice a collection with optional 0-based `offset` and `limit`.
///
/// When `offset` is omitted, returns the newest `limit` items from the end
/// (preserving chronological order), reporting the computed `actual_offset`.
pub(crate) fn paginate<T>(items: Vec<T>, offset: Option<usize>, limit: usize) -> (usize, usize, Vec<T>) {
  let total = items.len();
  let actual_offset = match offset {
    Some(off) => off.min(total),
    None => total.saturating_sub(limit),
  };
  let page = items.into_iter().skip(actual_offset).take(limit).collect();
  (total, actual_offset, page)
}

/// Human-readable byte size formatting.
pub(crate) fn format_bytes_u64(bytes: u64) -> String {
  const KIB: u64 = 1024;
  const MIB: u64 = 1024 * 1024;
  const GIB: u64 = 1024 * 1024 * 1024;
  if bytes >= GIB {
    format!("{}.{} GiB", bytes / GIB, (bytes % GIB) * 10 / GIB)
  } else if bytes >= MIB {
    format!("{}.{} MiB", bytes / MIB, (bytes % MIB) * 10 / MIB)
  } else if bytes >= KIB {
    format!("{}.{} KiB", bytes / KIB, (bytes % KIB) * 10 / KIB)
  } else {
    format!("{bytes} B")
  }
}

/// Sanitize a string for safe inline display in a Markdown table cell.
pub(crate) fn sanitize_cell(text: &str, max_chars: usize) -> String {
  let mut out = String::new();
  for (count, ch) in text.chars().enumerate() {
    if count >= max_chars {
      out.push('…');
      break;
    }
    match ch {
      '\n' | '\r' | '\t' => out.push(' '),
      '|' => out.push_str("\\|"),
      '`' => out.push('\''),
      _ => out.push(ch),
    }
  }
  out
}

/// Convert a `usize` to `f64` safely without triggering lossy-cast clippy lints.
pub(crate) fn usize_to_f64(value: usize) -> f64 {
  f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use ferridriver::backend::BackendKind;
  use ferridriver::state::ConnectMode;
  use ferridriver_audits::heap::HeapSnapshot;
  use rmcp::model::GetPromptRequestParams;
  use serde_json::json;

  use super::*;
  use crate::params::{
    AuditKind, AuditParams, AuditPreset, ConsoleLevel, DiagFormat, HeapQueryMode, InspectKind, InspectParams,
    MinImpact, WebMcpCallParams, WebMcpSource,
  };
  use crate::server::DEFAULT_INSTRUCTIONS;

  #[test]
  fn tool_count_defaults_to_fifteen_in_standard_mode_and_fourteen_in_strict_or_no_annotate() {
    let base_tools = crate::list_browser_tools();
    let names: Vec<&str> = base_tools.iter().map(|t| t.name.as_ref()).collect();
    assert_eq!(
      base_tools.len(),
      14,
      "Expected 14 static router tools, got {}: {names:?}",
      base_tools.len()
    );
    for expected in [
      "connect",
      "navigate",
      "page",
      "snapshot",
      "screenshot",
      "search_page",
      "evaluate",
      "inspect",
      "audit",
      "run_script",
      "run_bdd",
      "ferridriver_extensions",
      "webmcp_tools",
      "webmcp_call",
    ] {
      assert!(
        names.contains(&expected),
        "missing expected tool '{expected}' in {names:?}"
      );
    }
    for removed in ["diagnostics", "capture_api", "extract_structured", "mock"] {
      assert!(!names.contains(&removed), "removed tool '{removed}' still registered");
    }

    // Standard mode enables `annotate` by default -> 15 tools.
    let standard = McpServer::new_headless(ConnectMode::Launch, BackendKind::CdpPipe, true);
    assert!(standard.annotate_enabled());

    // Explicit `--no-annotate` / `with_annotate(false)` -> 14 tools.
    let opted_out = McpServer::new_headless(ConnectMode::Launch, BackendKind::CdpPipe, true).with_annotate(false);
    assert!(!opted_out.annotate_enabled());

    // `McpConfig` & `FerridriverConfig` default `annotate` to `!strict_sandbox()`,
    // while honouring explicit `annotate = Some(false)` / `Some(true)` and `annotate_mode`.
    let mut mcp_cfg = crate::config::McpConfig::default();
    assert!(crate::server::McpServerConfig::annotate(&mcp_cfg));
    assert_eq!(
      crate::server::McpServerConfig::annotation_mode(&mcp_cfg),
      crate::server::AnnotationMode::Local
    );
    mcp_cfg.sandbox = Some(crate::config::SandboxProfile::Strict);
    assert!(!crate::server::McpServerConfig::annotate(&mcp_cfg));
    assert_eq!(
      crate::server::McpServerConfig::annotation_mode(&mcp_cfg),
      crate::server::AnnotationMode::Disabled
    );
    mcp_cfg.annotate = Some(true);
    assert_eq!(
      crate::server::McpServerConfig::annotation_mode(&mcp_cfg),
      crate::server::AnnotationMode::Remote
    );
    mcp_cfg.annotate_mode = Some(crate::server::AnnotationMode::Hybrid);
    assert_eq!(
      crate::server::McpServerConfig::annotation_mode(&mcp_cfg),
      crate::server::AnnotationMode::Hybrid
    );
    mcp_cfg.annotate_mode = None;
    mcp_cfg.sandbox = Some(crate::config::SandboxProfile::Standard);
    mcp_cfg.annotate = Some(false);
    assert!(!crate::server::McpServerConfig::annotate(&mcp_cfg));
    assert_eq!(
      crate::server::McpServerConfig::annotation_mode(&mcp_cfg),
      crate::server::AnnotationMode::Disabled
    );

    let mut full_cfg = ferridriver_config::FerridriverConfig::default();
    assert!(crate::server::McpServerConfig::annotate(&full_cfg));
    full_cfg.mcp.sandbox = Some(crate::config::SandboxProfile::Strict);
    assert!(!crate::server::McpServerConfig::annotate(&full_cfg));
    full_cfg.mcp.annotate_mode = Some(crate::server::AnnotationMode::Remote);
    assert!(crate::server::McpServerConfig::annotate(&full_cfg));
    assert_eq!(
      crate::server::McpServerConfig::annotation_mode(&full_cfg),
      crate::server::AnnotationMode::Remote
    );
    full_cfg.mcp.annotate_mode = None;
    full_cfg.mcp.sandbox = Some(crate::config::SandboxProfile::Standard);
    full_cfg.mcp.annotate = Some(false);
    assert!(!crate::server::McpServerConfig::annotate(&full_cfg));
  }

  #[test]
  fn inspect_and_audit_params_deserialize_all_kinds_and_typed_enums() -> Result<(), serde_json::Error> {
    let inspect_kinds = [
      ("console", InspectKind::Console),
      ("console_detail", InspectKind::ConsoleDetail),
      ("network", InspectKind::Network),
      ("network_detail", InspectKind::NetworkDetail),
      ("capture_api", InspectKind::CaptureApi),
      ("trace_insight", InspectKind::TraceInsight),
      ("trace_inspect", InspectKind::TraceInspect),
      ("annotations", InspectKind::Annotations),
    ];
    for (wire, expected) in inspect_kinds {
      let parsed: InspectParams = serde_json::from_value(json!({ "type": wire }))?;
      assert_eq!(parsed.kind, expected);
    }

    let audit_kinds = [
      ("audit", AuditKind::Audit),
      ("accessibility", AuditKind::Accessibility),
      ("page_quality", AuditKind::PageQuality),
      ("trace_start", AuditKind::TraceStart),
      ("trace_stop", AuditKind::TraceStop),
      ("heap_summary", AuditKind::HeapSummary),
      ("heap_baseline", AuditKind::HeapBaseline),
      ("heap_diff", AuditKind::HeapDiff),
      ("heap_query", AuditKind::HeapQuery),
      ("coverage_start", AuditKind::CoverageStart),
      ("coverage_stop", AuditKind::CoverageStop),
    ];
    for (wire, expected) in audit_kinds {
      let parsed: AuditParams = serde_json::from_value(json!({ "type": wire }))?;
      assert_eq!(parsed.kind, expected);
    }

    // Numeric id, string id, and index alias all work.
    let num_id: InspectParams = serde_json::from_value(json!({ "type": "console_detail", "id": 7 }))?;
    assert_eq!(num_id.id.as_deref(), Some("7"));

    let str_id: InspectParams = serde_json::from_value(json!({ "type": "network_detail", "id": "1234.5" }))?;
    assert_eq!(str_id.id.as_deref(), Some("1234.5"));

    let idx_only: InspectParams = serde_json::from_value(json!({ "type": "console_detail", "index": 3 }))?;
    assert_eq!(idx_only.index, Some(3));

    let trace_inspect: InspectParams = serde_json::from_value(json!({
      "type": "trace_inspect",
      "trace_path": "test-results/trace.zip",
      "errors_only": true,
      "limit": 10,
      "format": "json"
    }))?;
    assert_eq!(trace_inspect.kind, InspectKind::TraceInspect);
    assert_eq!(trace_inspect.trace_path.as_deref(), Some("test-results/trace.zip"));
    assert_eq!(trace_inspect.errors_only, Some(true));
    assert_eq!(trace_inspect.limit, Some(10));
    assert_eq!(trace_inspect.format, Some(DiagFormat::Json));

    // Typed audit enums preserve lowercase/snake_case wire values and aliases.
    let audit_full: AuditParams = serde_json::from_value(json!({
      "type": "audit",
      "preset": "desktop",
      "min_impact": "serious",
      "query_mode": "retaining_paths",
      "format": "md"
    }))?;
    assert_eq!(audit_full.preset, Some(AuditPreset::Desktop));
    assert_eq!(audit_full.min_impact, Some(MinImpact::Serious));
    assert_eq!(audit_full.query_mode, Some(HeapQueryMode::RetainingPaths));
    assert_eq!(audit_full.format, Some(DiagFormat::Markdown));

    // ConsoleLevel accepts pageerror under Error and All.
    assert!(ConsoleLevel::Error.accepts("pageerror"));
    assert!(ConsoleLevel::Error.accepts("error"));
    assert!(ConsoleLevel::All.accepts("pageerror"));
    assert!(!ConsoleLevel::Warn.accepts("pageerror"));

    // WebMcpCallParams remains backwards compatible without `source`, and accepts typed `source`.
    let legacy_call: WebMcpCallParams = serde_json::from_value(json!({ "name": "search" }))?;
    assert!(legacy_call.source.is_none());
    let sourced_call: WebMcpCallParams =
      serde_json::from_value(json!({ "name": "add_to_cart", "source": "devtools_3p" }))?;
    assert_eq!(sourced_call.source, Some(WebMcpSource::DevTools3p));
    let webmcp_call: WebMcpCallParams = serde_json::from_value(json!({ "name": "search", "source": "webmcp" }))?;
    assert_eq!(webmcp_call.source, Some(WebMcpSource::WebMcp));

    // Schema generation succeeds cleanly and does not leak internal maintainer comments.
    let inspect_schema = serde_json::to_value(schemars::schema_for!(InspectParams))?;
    assert!(inspect_schema.get("properties").is_some());
    let audit_schema = serde_json::to_value(schemars::schema_for!(AuditParams))?;
    assert!(audit_schema.get("properties").is_some());

    let tools_json = serde_json::to_string(&crate::list_browser_tools())?;
    assert!(
      !tools_json.contains("Closed set rather than a free"),
      "internal maintainer doc comment leaked into tools/list schema"
    );
    Ok(())
  }

  #[test]
  fn paginate_slices_tail_by_default_and_honors_explicit_offset() {
    let items: Vec<usize> = (0..10).collect();
    let (total, offset, tail) = paginate(items.clone(), None, 3);
    assert_eq!(total, 10);
    assert_eq!(offset, 7);
    assert_eq!(tail, vec![7, 8, 9]);

    let (total, offset, head) = paginate(items.clone(), Some(2), 4);
    assert_eq!(total, 10);
    assert_eq!(offset, 2);
    assert_eq!(head, vec![2, 3, 4, 5]);

    let (total, offset, past_end) = paginate(items, Some(99), 5);
    assert_eq!(total, 10);
    assert_eq!(offset, 10);
    assert_eq!(past_end, [] as [usize; 0]);
  }

  #[tokio::test]
  async fn session_diagnostics_cache_stores_and_clears_on_close() -> Result<(), Box<dyn std::error::Error>> {
    let server = McpServer::new(ConnectMode::Launch, BackendKind::CdpPipe);
    let report = Arc::new(ferridriver_perf::analyze_values(&[]));
    server.state.set_last_trace("default", Arc::clone(&report));
    assert!(server.state.last_trace("default").is_some());

    let snap_json = r#"{
      "snapshot": {
        "meta": {
          "node_fields": ["type", "name", "id", "self_size", "edge_count", "trace_node_id", "detachedness"],
          "node_types": [["hidden", "array", "string", "object", "code", "closure", "regexp", "number", "native", "synthetic", "concatenated string", "sliced string", "symbol", "bigint"], "string", "number", "number", "number", "number", "number"],
          "edge_fields": ["type", "name_or_index", "to_node"],
          "edge_types": [["context", "element", "property", "internal", "hidden", "shortcut", "weak"], "string_or_number", "node"]
        },
        "node_count": 3,
        "edge_count": 2
      },
      "nodes": [
        9, 1, 1, 0, 2, 0, 0,
        3, 2, 2, 64, 0, 0, 0,
        3, 3, 3, 2048, 0, 0, 0
      ],
      "edges": [
        2, 4, 7,
        2, 5, 14
      ],
      "strings": ["", "(GC roots)", "Window", "LeakedItem", "win", "leak"]
    }"#;
    let snap = Arc::new(HeapSnapshot::parse(snap_json)?.into_compact());
    assert!(!snap.has_raw_json());
    server.state.set_heap_baseline("default", Arc::clone(&snap));
    assert!(server.state.heap_baseline("default").is_some());
    assert!(server.state.heap_latest("default").is_some());

    // Query cached heap via heap_query action.
    let q_params: AuditParams = serde_json::from_value(json!({
      "type": "heap_query",
      "query_mode": "object",
      "node_id": 3
    }))?;
    let res = server.diag_heap_query(q_params).await?;
    assert_eq!(res.is_error, Some(false));

    // Releasing the context clears cached diagnostics.
    server.release_context("default").await?;
    assert!(server.state.last_trace("default").is_none());
    assert!(server.state.heap_baseline("default").is_none());
    assert!(server.state.heap_latest("default").is_none());
    Ok(())
  }

  #[test]
  fn default_instructions_and_a11y_prompt_reference_diagnostics() -> Result<(), Box<dyn std::error::Error>> {
    assert!(DEFAULT_INSTRUCTIONS.contains("`inspect`"));
    assert!(DEFAULT_INSTRUCTIONS.contains("`audit`"));
    assert!(DEFAULT_INSTRUCTIONS.contains("accessibility"));

    let mut args = serde_json::Map::new();
    args.insert("url".into(), json!("https://example.com"));
    let req = GetPromptRequestParams::new("audit-accessibility").with_arguments(args);
    let result = McpServer::prompt_messages(&req)?;
    let rendered = format!("{result:?}");
    assert!(rendered.contains("accessibility"), "{rendered}");
    assert!(rendered.contains("page_quality"), "{rendered}");
    Ok(())
  }
}
