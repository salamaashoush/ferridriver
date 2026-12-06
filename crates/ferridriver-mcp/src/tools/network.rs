use crate::params::{DiagnosticsKind, DiagnosticsParams};
use crate::server::McpServer;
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
}
