//! Page diagnostics implementations backing the `diagnostics` MCP tool.

mod audit;
mod coverage;
mod heap;
mod logs;
mod trace;

use crate::server::McpServer;
use ferridriver_perf::ScoringPreset;
use rmcp::{
  ErrorData,
  model::{CallToolResult, ContentBlock},
};

/// Output format for rich diagnostic reports (`markdown` default, or `json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputFormat {
  Markdown,
  Json,
}

impl OutputFormat {
  pub(crate) fn parse(raw: Option<&str>) -> Result<Self, ErrorData> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
      None => Ok(Self::Markdown),
      Some(s) if s.eq_ignore_ascii_case("markdown") || s.eq_ignore_ascii_case("md") => Ok(Self::Markdown),
      Some(s) if s.eq_ignore_ascii_case("json") => Ok(Self::Json),
      Some(other) => Err(McpServer::err(format!(
        "Invalid format '{other}'. Expected 'markdown' or 'json'."
      ))),
    }
  }
}

/// Parse Lighthouse scoring preset (`"mobile"` default, or `"desktop"`).
pub(crate) fn parse_preset(raw: Option<&str>) -> Result<ScoringPreset, ErrorData> {
  match raw.map(str::trim).filter(|s| !s.is_empty()) {
    None => Ok(ScoringPreset::Mobile),
    Some(s) if s.eq_ignore_ascii_case("mobile") => Ok(ScoringPreset::Mobile),
    Some(s) if s.eq_ignore_ascii_case("desktop") => Ok(ScoringPreset::Desktop),
    Some(other) => Err(McpServer::err(format!(
      "Invalid preset '{other}'. Expected 'mobile' or 'desktop'."
    ))),
  }
}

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
  use ferridriver::heap::HeapSnapshot;
  use ferridriver::state::ConnectMode;
  use rmcp::model::GetPromptRequestParams;
  use serde_json::json;

  use super::*;
  use crate::params::{ConsoleLevel, DiagnosticsKind, DiagnosticsParams, WebMcpCallParams};
  use crate::server::DEFAULT_INSTRUCTIONS;

  #[test]
  fn tool_count_remains_exactly_sixteen() {
    let tools = crate::list_browser_tools();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    assert_eq!(
      tools.len(),
      16,
      "Expected exact 16-tool footprint, got {}: {names:?}",
      tools.len()
    );
    assert!(names.contains(&"diagnostics"));
    assert!(names.contains(&"capture_api"));
    assert!(names.contains(&"extract_structured"));
    assert!(names.contains(&"mock"));
    assert!(names.contains(&"webmcp_tools"));
    assert!(names.contains(&"webmcp_call"));
  }

  #[test]
  fn diagnostics_params_deserialize_all_kinds_and_flexible_ids() -> Result<(), serde_json::Error> {
    let kinds = [
      ("console", DiagnosticsKind::Console),
      ("console_detail", DiagnosticsKind::ConsoleDetail),
      ("network", DiagnosticsKind::Network),
      ("network_detail", DiagnosticsKind::NetworkDetail),
      ("trace_start", DiagnosticsKind::TraceStart),
      ("trace_stop", DiagnosticsKind::TraceStop),
      ("trace_insight", DiagnosticsKind::TraceInsight),
      ("trace_inspect", DiagnosticsKind::TraceInspect),
      ("audit", DiagnosticsKind::Audit),
      ("accessibility", DiagnosticsKind::Accessibility),
      ("page_quality", DiagnosticsKind::PageQuality),
      ("heap_summary", DiagnosticsKind::HeapSummary),
      ("heap_baseline", DiagnosticsKind::HeapBaseline),
      ("heap_diff", DiagnosticsKind::HeapDiff),
      ("heap_query", DiagnosticsKind::HeapQuery),
      ("coverage_start", DiagnosticsKind::CoverageStart),
      ("coverage_stop", DiagnosticsKind::CoverageStop),
    ];
    for (wire, expected) in kinds {
      let parsed: DiagnosticsParams = serde_json::from_value(json!({ "type": wire }))?;
      assert_eq!(parsed.r#type, expected);
    }

    // Numeric id, string id, and index alias all work.
    let num_id: DiagnosticsParams = serde_json::from_value(json!({ "type": "console_detail", "id": 7 }))?;
    assert_eq!(num_id.id.as_deref(), Some("7"));

    let str_id: DiagnosticsParams = serde_json::from_value(json!({ "type": "network_detail", "id": "1234.5" }))?;
    assert_eq!(str_id.id.as_deref(), Some("1234.5"));

    let idx_only: DiagnosticsParams = serde_json::from_value(json!({ "type": "console_detail", "index": 3 }))?;
    assert_eq!(idx_only.index, Some(3));

    let trace_inspect: DiagnosticsParams = serde_json::from_value(json!({
      "type": "trace_inspect",
      "trace_path": "test-results/trace.zip",
      "errors_only": true,
      "limit": 10
    }))?;
    assert_eq!(trace_inspect.r#type, DiagnosticsKind::TraceInspect);
    assert_eq!(trace_inspect.trace_path.as_deref(), Some("test-results/trace.zip"));
    assert_eq!(trace_inspect.errors_only, Some(true));
    assert_eq!(trace_inspect.limit, Some(10));

    // ConsoleLevel accepts pageerror under Error and All.
    assert!(ConsoleLevel::Error.accepts("pageerror"));
    assert!(ConsoleLevel::Error.accepts("error"));
    assert!(ConsoleLevel::All.accepts("pageerror"));
    assert!(!ConsoleLevel::Warn.accepts("pageerror"));

    // WebMcpCallParams remains backwards compatible without `source`, and accepts `source`.
    let legacy_call: WebMcpCallParams = serde_json::from_value(json!({ "name": "search" }))?;
    assert!(legacy_call.source.is_none());
    let sourced_call: WebMcpCallParams =
      serde_json::from_value(json!({ "name": "add_to_cart", "source": "devtools_3p" }))?;
    assert_eq!(sourced_call.source.as_deref(), Some("devtools_3p"));

    // Schema generation succeeds cleanly.
    let schema = serde_json::to_value(schemars::schema_for!(DiagnosticsParams))?;
    assert!(schema.get("properties").is_some());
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
    let q_params: DiagnosticsParams = serde_json::from_value(json!({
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
  fn default_instructions_and_a11y_prompt_reference_new_diagnostics() -> Result<(), Box<dyn std::error::Error>> {
    assert!(DEFAULT_INSTRUCTIONS.contains("diagnostics(type='audit')"));
    assert!(DEFAULT_INSTRUCTIONS.contains("diagnostics(type='accessibility')"));
    assert!(DEFAULT_INSTRUCTIONS.contains("diagnostics(type='page_quality')"));
    assert!(DEFAULT_INSTRUCTIONS.contains("heap_diff"));
    assert!(DEFAULT_INSTRUCTIONS.contains("trace_insight"));

    let mut args = serde_json::Map::new();
    args.insert("url".into(), json!("https://example.com"));
    let req = GetPromptRequestParams::new("audit-accessibility").with_arguments(args);
    let result = McpServer::prompt_messages(&req)?;
    let rendered = format!("{result:?}");
    assert!(rendered.contains("diagnostics(type='accessibility')"), "{rendered}");
    assert!(rendered.contains("diagnostics(type='page_quality')"), "{rendered}");
    Ok(())
  }
}
