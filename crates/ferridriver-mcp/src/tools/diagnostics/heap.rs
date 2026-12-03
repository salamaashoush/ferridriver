use std::fmt::Write as _;
use std::sync::Arc;

use ferridriver::heap::{
  DetachedDomSummary, DominatorStep, DuplicateStringGroup, EdgeSummary, HeapSnapshot, LeakOptions, NodeSummary,
  ObjectInfo, ObjectQuery, QuerySort, RetainingEdge, RetainingPaths,
};
use rmcp::{ErrorData, model::CallToolResult};

use super::{OutputFormat, format_bytes_u64, json_pretty, sanitize_cell};
use crate::params::DiagnosticsParams;
use crate::server::McpServer;

fn collect_retaining_lines(roots: &[RetainingEdge], target_label: &str, max_paths: usize) -> Vec<String> {
  if max_paths == 0 || roots.is_empty() {
    return Vec::new();
  }
  let mut out = Vec::with_capacity(max_paths);
  let mut stack: Vec<(&[RetainingEdge], usize)> = vec![(roots, 0)];
  let mut trail: Vec<&RetainingEdge> = Vec::new();

  while let Some((slice, idx)) = stack.last_mut() {
    if *idx >= slice.len() {
      stack.pop();
      trail.pop();
      continue;
    }
    let edge = &slice[*idx];
    *idx += 1;

    if edge.children.is_empty() {
      let mut line = format!(
        "{} @{} --[{}]--> ",
        sanitize_cell(&edge.node_name, 40),
        edge.node_id,
        sanitize_cell(&edge.edge_name, 32)
      );
      for prev in trail.iter().rev() {
        let _ = write!(
          line,
          "{} @{} --[{}]--> ",
          sanitize_cell(&prev.node_name, 40),
          prev.node_id,
          sanitize_cell(&prev.edge_name, 32)
        );
      }
      line.push_str(target_label);
      out.push(line);
      if out.len() >= max_paths {
        break;
      }
    } else {
      trail.push(edge);
      stack.push((&edge.children, 0));
    }
  }
  out
}

fn render_retaining_paths_markdown(node_id: u64, paths: &RetainingPaths, max_paths: usize) -> String {
  let mut out = format!("# Retaining Paths for @{node_id}\n\n");
  let lines = collect_retaining_lines(&paths.paths, &format!("@{node_id}"), max_paths);
  if lines.is_empty() {
    out.push_str("_No retaining paths found._\n");
  } else {
    for line in &lines {
      let _ = writeln!(out, "- `{line}`");
    }
  }
  let l = paths.limits_reached;
  if l.depth || l.nodes || l.siblings {
    let _ = writeln!(
      out,
      "\n_Limits reached: depth={}, nodes={}, siblings={}_",
      l.depth, l.nodes, l.siblings
    );
  }
  out
}

fn render_dominators_markdown(node_id: u64, chain: &[DominatorStep]) -> String {
  let mut out = format!("# Dominator Chain for @{node_id}\n\n");
  if chain.is_empty() {
    out.push_str("_No dominator chain found._\n");
    return out;
  }
  out.push_str("| Step | ID | Node | Self Size | Retained Size |\n");
  out.push_str("| ---: | ---: | --- | ---: | ---: |\n");
  for (i, step) in chain.iter().enumerate() {
    let _ = writeln!(
      out,
      "| {i} | @{} | {} | {} | {} |",
      step.node_id,
      sanitize_cell(&step.node_name, 48),
      format_bytes_u64(step.self_size),
      format_bytes_u64(step.retained_size)
    );
  }
  out
}

fn render_edges_markdown(title: &str, edges: &[EdgeSummary], total: usize) -> String {
  let mut out = format!("# {title} (showing {} of {total})\n\n", edges.len());
  if edges.is_empty() {
    out.push_str("_None._\n");
    return out;
  }
  out.push_str("| Edge | Type | Node ID | Node | Retained Size | Distance |\n");
  out.push_str("| --- | --- | ---: | --- | ---: | ---: |\n");
  for edge in edges {
    let _ = writeln!(
      out,
      "| `{}` | {} | @{} | {} | {} | {} |",
      sanitize_cell(&edge.name, 36),
      edge.kind,
      edge.node.id,
      sanitize_cell(&edge.node.name, 40),
      format_bytes_u64(edge.node.retained_size),
      edge.node.distance
    );
  }
  out
}

fn render_object_markdown(info: &ObjectInfo, edges: &[EdgeSummary]) -> String {
  let mut out = format!("# Heap Object @{} (`{}`)\n\n", info.id, sanitize_cell(&info.name, 64));
  let _ = writeln!(out, "- **Type:** {}", info.kind);
  let _ = writeln!(out, "- **Self Size:** {}", format_bytes_u64(info.self_size));
  let _ = writeln!(out, "- **Retained Size:** {}", format_bytes_u64(info.retained_size));
  let _ = writeln!(out, "- **Distance from GC root:** {}", info.distance);
  let _ = writeln!(out, "- **Detachedness:** {}", info.detachedness);
  let _ = writeln!(
    out,
    "- **Edges:** {} outgoing, {} retainers",
    info.edge_count, info.retainer_count
  );
  if !edges.is_empty() {
    out.push('\n');
    out.push_str(&render_edges_markdown("Top Outgoing Edges", edges, info.edge_count));
  }
  out
}

fn render_nodes_markdown(title: &str, nodes: &[NodeSummary], total: usize) -> String {
  let mut out = format!("# {title} (showing {} of {total})\n\n", nodes.len());
  if nodes.is_empty() {
    out.push_str("_No matching objects found._\n");
    return out;
  }
  out.push_str("| ID | Type | Name | Self Size | Retained Size | Distance | Detached |\n");
  out.push_str("| ---: | --- | --- | ---: | ---: | ---: | --- |\n");
  for node in nodes {
    let _ = writeln!(
      out,
      "| @{} | {} | {} | {} | {} | {} | {} |",
      node.id,
      node.kind,
      sanitize_cell(&node.name, 48),
      format_bytes_u64(node.self_size),
      format_bytes_u64(node.retained_size),
      node.distance,
      if node.detached_dom_tree_node { "yes" } else { "no" }
    );
  }
  out
}

fn render_duplicate_strings_markdown(groups: &[DuplicateStringGroup], total: usize) -> String {
  let mut out = format!("# Duplicate Strings (showing {} of {total})\n\n", groups.len());
  if groups.is_empty() {
    out.push_str("_No duplicate strings found._\n");
    return out;
  }
  out.push_str("| String | Copies | Total Self Size | Total Retained Size |\n");
  out.push_str("| --- | ---: | ---: | ---: |\n");
  for g in groups {
    let _ = writeln!(
      out,
      "| `{}` | {} | {} | {} |",
      sanitize_cell(&g.value, 56),
      g.count,
      format_bytes_u64(g.total_self_size),
      format_bytes_u64(g.total_retained_size)
    );
  }
  out
}

fn render_detached_dom_markdown(summary: &DetachedDomSummary) -> String {
  let mut out = format!(
    "# Detached DOM Summary ({} nodes, {})\n\n",
    summary.count,
    format_bytes_u64(summary.retained_bytes)
  );
  if summary.top_nodes.is_empty() {
    out.push_str("_No detached DOM nodes found._\n");
    return out;
  }
  out.push_str("| ID | Node | Retained Size | Retaining Path |\n");
  out.push_str("| ---: | --- | ---: | --- |\n");
  for item in &summary.top_nodes {
    let path = item
      .retaining_path
      .as_deref()
      .map_or_else(|| "-".to_string(), |p| format!("`{}`", sanitize_cell(p, 120)));
    let _ = writeln!(
      out,
      "| @{} | {} | {} | {} |",
      item.id,
      sanitize_cell(&item.name, 44),
      format_bytes_u64(item.retained_size),
      path
    );
  }
  out
}

fn query_object_or_class(
  snap: &HeapSnapshot,
  p: &DiagnosticsParams,
  format: OutputFormat,
) -> Result<String, ErrorData> {
  if let Some(node_id) = p.node_id {
    let info = snap.object(node_id).map_err(McpServer::err)?;
    let mut edges = snap.edges(node_id).map_err(McpServer::err)?;
    edges.sort_by_key(|e| std::cmp::Reverse(e.node.retained_size));
    edges.truncate(p.limit.unwrap_or(20));
    match format {
      OutputFormat::Json => json_pretty(&serde_json::json!({
        "object": info,
        "edges": edges,
      })),
      OutputFormat::Markdown => Ok(render_object_markdown(&info, &edges)),
    }
  } else if let Some(ref class_name) = p.class_name {
    let query = ObjectQuery {
      class_name: Some(class_name.clone()),
      sort_by: Some(QuerySort::RetainedSize),
      ..Default::default()
    };
    let mut nodes = snap.query(&query).map_err(McpServer::err)?;
    let total = nodes.len();
    nodes.truncate(p.limit.unwrap_or(25));
    match format {
      OutputFormat::Json => json_pretty(&nodes),
      OutputFormat::Markdown => Ok(render_nodes_markdown(
        &format!("Objects matching `{class_name}`"),
        &nodes,
        total,
      )),
    }
  } else {
    Err(McpServer::err(
      "'node_id' (or 'class_name') is required for query_mode='object'.",
    ))
  }
}

fn query_detached_dom(snap: &HeapSnapshot, p: &DiagnosticsParams, format: OutputFormat) -> Result<String, ErrorData> {
  if p.class_name.is_none() && p.limit.is_none() {
    let summary = snap.summary_report(0).detached_dom;
    return match format {
      OutputFormat::Json => json_pretty(&summary),
      OutputFormat::Markdown => Ok(render_detached_dom_markdown(&summary)),
    };
  }
  let query = ObjectQuery {
    class_name: p.class_name.clone(),
    is_detached: Some(true),
    sort_by: Some(QuerySort::RetainedSize),
    ..Default::default()
  };
  let mut nodes = snap.query(&query).map_err(McpServer::err)?;
  let total = nodes.len();
  nodes.truncate(p.limit.unwrap_or(25));
  match format {
    OutputFormat::Json => json_pretty(&nodes),
    OutputFormat::Markdown => Ok(render_nodes_markdown("Detached DOM Nodes", &nodes, total)),
  }
}

fn run_heap_query(snap: &HeapSnapshot, p: &DiagnosticsParams, format: OutputFormat) -> Result<String, ErrorData> {
  let mode = p
    .query_mode
    .as_deref()
    .map(|s| s.trim().to_ascii_lowercase().replace('-', "_"))
    .filter(|s| !s.is_empty());

  let effective_mode = match mode.as_deref() {
    Some(m) => m,
    None if p.class_name.is_some() => "object",
    None => {
      return Err(McpServer::err(
        "Missing 'query_mode' for heap_query. Expected one of: retaining_paths, dominators, retainers, \
         object, duplicate_strings, detached_dom.",
      ));
    },
  };

  match effective_mode {
    "retaining_paths" => {
      let node_id = p
        .node_id
        .ok_or_else(|| McpServer::err("'node_id' is required for query_mode='retaining_paths'."))?;
      let paths = snap.retaining_paths(node_id, None).map_err(McpServer::err)?;
      match format {
        OutputFormat::Json => json_pretty(&paths),
        OutputFormat::Markdown => Ok(render_retaining_paths_markdown(node_id, &paths, p.limit.unwrap_or(10))),
      }
    },
    "dominators" => {
      let node_id = p
        .node_id
        .ok_or_else(|| McpServer::err("'node_id' is required for query_mode='dominators'."))?;
      let chain = snap.dominators(node_id).map_err(McpServer::err)?;
      match format {
        OutputFormat::Json => json_pretty(&chain),
        OutputFormat::Markdown => Ok(render_dominators_markdown(node_id, &chain)),
      }
    },
    "retainers" => {
      let node_id = p
        .node_id
        .ok_or_else(|| McpServer::err("'node_id' is required for query_mode='retainers'."))?;
      let mut retainers = snap.retainers(node_id).map_err(McpServer::err)?;
      let total = retainers.len();
      retainers.sort_by_key(|e| std::cmp::Reverse(e.node.retained_size));
      retainers.truncate(p.limit.unwrap_or(30));
      match format {
        OutputFormat::Json => json_pretty(&retainers),
        OutputFormat::Markdown => Ok(render_edges_markdown(
          &format!("Retainers of @{node_id}"),
          &retainers,
          total,
        )),
      }
    },
    "object" => query_object_or_class(snap, p, format),
    "duplicate_strings" => {
      let mut groups = snap.duplicate_strings();
      let total = groups.len();
      groups.truncate(p.limit.unwrap_or(20));
      match format {
        OutputFormat::Json => json_pretty(&groups),
        OutputFormat::Markdown => Ok(render_duplicate_strings_markdown(&groups, total)),
      }
    },
    "detached_dom" => query_detached_dom(snap, p, format),
    other => Err(McpServer::err(format!(
      "Unknown heap query_mode '{other}'. Expected: retaining_paths, dominators, retainers, \
       object, duplicate_strings, detached_dom."
    ))),
  }
}

impl McpServer {
  /// `diagnostics(type: "heap_summary")`: capture a compact V8 heap snapshot,
  /// cache it as `heap_latest`, and return the structured summary report.
  pub(crate) async fn diag_heap_summary(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;
    let top_classes = p.limit.unwrap_or(10);

    self
      .on_page(p.session.as_opt(), async |page, s| {
        let snap = Arc::new(page.take_heap_snapshot().await.map_err(Self::err)?.into_compact());
        self.state.set_heap_latest(&s, Arc::clone(&snap));
        let report = snap.summary_report(top_classes);
        let body = match format {
          OutputFormat::Json => json_pretty(&report)?,
          OutputFormat::Markdown => report.to_markdown(),
        };
        Ok(self.ok_text(body))
      })
      .await
  }

  /// `diagnostics(type: "heap_baseline")`: capture and cache a compact V8 heap baseline.
  pub(crate) async fn diag_heap_baseline(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;

    self
      .on_page(p.session.as_opt(), async |page, s| {
        let snap = Arc::new(page.take_heap_snapshot().await.map_err(Self::err)?.into_compact());
        self.state.set_heap_baseline(&s, Arc::clone(&snap));
        let stats = snap.statistics();
        let node_count = snap.node_count();
        let detached = snap.summary_report(0).detached_dom;

        let body = match format {
          OutputFormat::Json => json_pretty(&serde_json::json!({
            "v8_heap_size": stats.v8heap.total,
            "native_size": stats.native.total,
            "total_size": stats.total,
            "node_count": node_count,
            "detached_dom_count": detached.count,
            "detached_dom_bytes": detached.retained_bytes,
          }))?,
          OutputFormat::Markdown => format!(
            "# Heap Baseline Captured\n\n\
             - **V8 Heap:** {}\n\
             - **Native:** {}\n\
             - **Total:** {}\n\
             - **Nodes:** {node_count}\n\
             - **Detached DOM:** {} node(s) ({})\n\n\
             Perform the suspected leaking action, then call `diagnostics(type=\"heap_diff\")`.",
            format_bytes_u64(stats.v8heap.total),
            format_bytes_u64(stats.native.total),
            format_bytes_u64(stats.total),
            detached.count,
            format_bytes_u64(detached.retained_bytes),
          ),
        };
        Ok(self.ok_text(body))
      })
      .await
  }

  /// `diagnostics(type: "heap_diff")`: capture a new compact snapshot, diff against
  /// `heap_baseline` (or previous `heap_latest`), update `heap_latest`, and return leak report.
  pub(crate) async fn diag_heap_diff(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;
    let top_classes = p.limit;

    self
      .on_page(p.session.as_opt(), async |page, s| {
        let base = self
          .state
          .heap_baseline(&s)
          .or_else(|| self.state.heap_latest(&s))
          .ok_or_else(|| {
            Self::err(
              "No baseline heap snapshot cached for this session. Call diagnostics(type='heap_baseline') \
               or diagnostics(type='heap_summary') first.",
            )
          })?;

        let snap = Arc::new(page.take_heap_snapshot().await.map_err(Self::err)?.into_compact());
        self.state.set_heap_latest(&s, Arc::clone(&snap));

        let mut opts = LeakOptions::default();
        if let Some(top) = top_classes {
          opts.top_classes = top;
        }
        let report = snap.detect_leaks(&base, &opts);
        let body = match format {
          OutputFormat::Json => json_pretty(&report)?,
          OutputFormat::Markdown => report.to_markdown(),
        };
        Ok(self.ok_text(body))
      })
      .await
  }

  /// `diagnostics(type: "heap_query")`: inspect the cached `heap_latest` snapshot.
  pub(crate) async fn diag_heap_query(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;

    self
      .on_session(p.session.as_opt(), async |s| {
        let snap = self
          .state
          .heap_latest(&s)
          .or_else(|| self.state.heap_baseline(&s))
          .ok_or_else(|| {
            Self::err(
              "No heap snapshot cached for this session. Call diagnostics(type='heap_summary'), \
               'heap_baseline', or 'heap_diff' first.",
            )
          })?;
        let body = run_heap_query(&snap, &p, format)?;
        Ok(self.ok_text(body))
      })
      .await
  }
}
