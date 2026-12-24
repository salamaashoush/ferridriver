//! Capture, audit, snapshot, tracing, and developer-tool helpers for `PageJs`.

use ferridriver_audits::PageAudits as _;
use ferrijs_std::buffer::Buffer;
use rquickjs::class::Class;
use rquickjs::function::Opt;
use rquickjs::{Ctx, IntoJs, Object, Value};

use super::PageJs;
use super::options::{
  parse_accessibility_options, parse_audit_options, parse_page_quality_options, parse_pdf_options,
  parse_performance_options, parse_screenshot_options,
};
use crate::bindings::convert::{FerriResultCtxExt, i64_to_f64, json_to_js, serde_from_js, serde_to_js};

/// CamelCase wire projection of [`ferridriver::accessibility::AccessibilityReport`]
/// including the computed Lighthouse weighted accessibility score.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JsAccessibilityReport<'a> {
  pub violations: &'a [ferridriver::accessibility::AccessibilityRule],
  pub passes: &'a [ferridriver::accessibility::AccessibilityRule],
  pub incomplete: &'a [ferridriver::accessibility::AccessibilityRule],
  pub inapplicable: &'a [ferridriver::accessibility::AccessibilityRule],
  pub engine: &'a str,
  pub lighthouse_score: Option<u8>,
}

impl<'a> From<&'a ferridriver::accessibility::AccessibilityReport> for JsAccessibilityReport<'a> {
  fn from(report: &'a ferridriver::accessibility::AccessibilityReport) -> Self {
    Self {
      violations: &report.violations,
      passes: &report.passes,
      incomplete: &report.incomplete,
      inapplicable: &report.inapplicable,
      engine: &report.engine,
      lighthouse_score: report.lighthouse_score(),
    }
  }
}

/// CamelCase wire projection of [`ferridriver_perf::Report`] so JS/TS
/// callers always observe `durationMs`, `eventCount`, `longTasks`,
/// `mainThreadBreakdown`, and `bootupTime`.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JsPerformanceReport<'a> {
  pub url: &'a str,
  pub duration_ms: f64,
  pub event_count: usize,
  pub metrics: &'a ferridriver_perf::Metrics,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub score: Option<&'a ferridriver_perf::PerformanceScore>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub observed_score: Option<&'a ferridriver_perf::PerformanceScore>,
  pub score_is_simulated: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub simulated: Option<&'a ferridriver_perf::SimulatedMetrics>,
  pub long_tasks: &'a [ferridriver_perf::LongTask],
  pub main_thread_breakdown: &'a [ferridriver_perf::MainThreadCategory],
  pub bootup_time: &'a [ferridriver_perf::ScriptBootup],
  pub insights: &'a [ferridriver_perf::insights::Insight],
  pub requests: &'a [ferridriver_perf::RequestSummary],
}

impl<'a> From<&'a ferridriver_perf::Report> for JsPerformanceReport<'a> {
  fn from(report: &'a ferridriver_perf::Report) -> Self {
    Self {
      url: &report.url,
      duration_ms: report.duration_ms,
      event_count: report.event_count,
      metrics: &report.metrics,
      score: report.score.as_ref(),
      observed_score: report.observed_score.as_ref(),
      score_is_simulated: report.score_is_simulated,
      simulated: report.simulated.as_ref(),
      long_tasks: &report.long_tasks,
      main_thread_breakdown: &report.main_thread_breakdown,
      bootup_time: &report.bootup_time,
      insights: &report.insights,
      requests: &report.requests,
    }
  }
}

/// CamelCase wire projection of [`ferridriver_audits::audit::UnifiedAuditReport`]
/// including the computed `passedBudget` boolean and camelCase nested reports.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct JsUnifiedAuditReport<'a> {
  url: &'a str,
  preset: ferridriver_perf::ScoringPreset,
  scores: ferridriver_audits::AuditScores,
  #[serde(skip_serializing_if = "Option::is_none")]
  metrics: Option<&'a ferridriver_audits::AuditMetrics>,
  #[serde(skip_serializing_if = "Option::is_none")]
  performance: Option<JsPerformanceReport<'a>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  accessibility: Option<JsAccessibilityReport<'a>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  accessibility_error: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  page_quality: Option<&'a ferridriver_audits::PageQualityReport>,
  budget_violations: &'a [ferridriver_audits::BudgetViolation],
  passed_budget: bool,
}

impl<'a> From<&'a ferridriver_audits::audit::UnifiedAuditReport> for JsUnifiedAuditReport<'a> {
  fn from(report: &'a ferridriver_audits::audit::UnifiedAuditReport) -> Self {
    Self {
      url: &report.url,
      preset: report.preset,
      scores: report.scores,
      metrics: report.metrics.as_ref(),
      performance: report.performance.as_ref().map(JsPerformanceReport::from),
      accessibility: report.accessibility.as_ref().map(JsAccessibilityReport::from),
      accessibility_error: report.accessibility_error.as_deref(),
      page_quality: report.page_quality.as_ref(),
      budget_violations: &report.budget_violations,
      passed_budget: report.passed_budget(),
    }
  }
}

impl PageJs {
  pub(super) async fn check_accessibility_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let opts = parse_accessibility_options(ctx, options)?;
    let report = self.inner.check_accessibility().options(opts).await.into_js_with(ctx)?;
    serde_to_js(ctx, &JsAccessibilityReport::from(&report))
  }

  pub(super) async fn analyze_performance_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let opts = parse_performance_options(ctx, options)?;
    let report = self.inner.analyze_performance().options(opts).await.into_js_with(ctx)?;
    serde_to_js(ctx, &JsPerformanceReport::from(&report))
  }

  pub(super) async fn audit_impl<'js>(&self, ctx: &Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<Value<'js>> {
    let opts = parse_audit_options(ctx, options)?;
    let report = self.inner.audit().options(opts).await.into_js_with(ctx)?;
    serde_to_js(ctx, &JsUnifiedAuditReport::from(&report))
  }

  pub(super) async fn developer_tools_impl<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let groups = self.inner.developer_tools().await.into_js_with(ctx)?;
    serde_to_js(ctx, &groups)
  }

  pub(super) async fn execute_developer_tool_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    name: &str,
    params: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let parsed: Option<serde_json::Value> = match params.into_inner() {
      Some(value) if !value.is_undefined() && !value.is_null() => Some(serde_from_js(ctx, value)?),
      _ => None,
    };
    let result = self
      .inner
      .execute_developer_tool(name, parsed)
      .await
      .into_js_with(ctx)?;
    json_to_js(ctx, &result)
  }

  pub(super) async fn take_heap_snapshot_impl<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let snapshot = self.inner.take_heap_snapshot().await.into_js_with(ctx)?;
    let instance = Class::instance(ctx.clone(), crate::bindings::heap::HeapSnapshotJs::new(snapshot))?;
    instance.into_js(ctx)
  }

  pub(super) async fn check_page_quality_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let opts = parse_page_quality_options(ctx, options)?;
    let report = self.inner.check_page_quality().options(opts).await.into_js_with(ctx)?;
    serde_to_js(ctx, &report)
  }

  pub(super) async fn screenshot_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Buffer> {
    let opts = parse_screenshot_options(ctx, options)?;
    self
      .inner
      .screenshot()
      .options(opts)
      .await
      .into_js_with(ctx)
      .map(Buffer)
  }

  pub(super) async fn pdf_impl<'js>(&self, ctx: &Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<Buffer> {
    let opts = parse_pdf_options(ctx, options)?;
    self.inner.pdf().options(opts).await.into_js_with(ctx).map(Buffer)
  }

  pub(super) async fn start_tracing_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    categories: Opt<Value<'js>>,
  ) -> rquickjs::Result<()> {
    let categories = match categories.into_inner() {
      Some(value) if !value.is_undefined() && !value.is_null() => Some(serde_from_js::<Vec<String>>(ctx, value)?),
      _ => None,
    };
    let options = ferridriver::options::PageTracingOptions { categories };
    self.inner.start_tracing().options(options).await.into_js_with(ctx)
  }

  pub(super) async fn stop_tracing_impl<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let events = self.inner.stop_tracing().await.into_js_with(ctx)?;
    serde_to_js(ctx, &events)
  }

  pub(super) async fn metrics_impl<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let metrics = self.inner.metrics().await.into_js_with(ctx)?;
    serde_to_js(ctx, &metrics)
  }

  pub(super) async fn snapshot_for_ai_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let core_opts = match options.0 {
      None => ferridriver::snapshot::SnapshotOptions::default(),
      Some(v) if v.is_undefined() || v.is_null() => ferridriver::snapshot::SnapshotOptions::default(),
      Some(v) => {
        #[derive(serde::Deserialize, Default)]
        #[serde(rename_all = "camelCase", default)]
        struct JsSnap {
          depth: Option<i32>,
          track: Option<String>,
          #[serde(alias = "strip_hidden_text")]
          strip_hidden_text: bool,
        }
        let parsed: JsSnap = serde_from_js(ctx, v)?;
        ferridriver::snapshot::SnapshotOptions {
          depth: parsed.depth,
          track: parsed.track,
          strip_hidden_text: parsed.strip_hidden_text,
        }
      },
    };
    let snap = self
      .inner
      .snapshot_for_ai()
      .options(core_opts)
      .await
      .into_js_with(ctx)?;
    let obj = Object::new(ctx.clone())?;
    obj.set("full", snap.full)?;
    if let Some(inc) = snap.incremental {
      obj.set("incremental", inc)?;
    }
    let ref_map = Object::new(ctx.clone())?;
    for (k, v) in snap.ref_map {
      ref_map.set(k, i64_to_f64(v))?;
    }
    obj.set("refMap", ref_map)?;
    obj.into_js(ctx)
  }

  pub(super) async fn extract_structured_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let core_opts = parse_extract_structured_options(ctx, options)?;
    let extracted = self.inner.extract_structured(core_opts).await.into_js_with(ctx)?;
    serde_to_js(ctx, &extracted)
  }

  pub(super) async fn aria_snapshot_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<String> {
    let core_opts = crate::bindings::locator::aria_snapshot_options(ctx, options)?;
    self.inner.aria_snapshot().options(core_opts).await.into_js_with(ctx)
  }

  pub(super) async fn aria_snapshot_json_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let core_opts = crate::bindings::locator::aria_snapshot_options(ctx, options)?;
    let json = self
      .inner
      .aria_snapshot_json()
      .options(core_opts)
      .await
      .into_js_with(ctx)?;
    json_to_js(ctx, &serde_json::Value::Array(json))
  }
}

pub(crate) fn parse_extract_structured_options<'js>(
  ctx: &Ctx<'js>,
  options: Opt<Value<'js>>,
) -> rquickjs::Result<ferridriver::page::ExtractStructuredOptions> {
  match options.into_inner() {
    None => Ok(ferridriver::page::ExtractStructuredOptions::default()),
    Some(v) if v.is_undefined() || v.is_null() => Ok(ferridriver::page::ExtractStructuredOptions::default()),
    Some(v) => serde_from_js::<ferridriver::page::ExtractStructuredOptions>(ctx, v),
  }
}

#[cfg(test)]
mod extract_structured_binding_tests {
  use super::parse_extract_structured_options;
  use rquickjs::function::Opt;

  #[test]
  fn parse_extract_structured_options_accepts_js_object_with_schema() {
    let runtime = rquickjs::Runtime::new().expect("rquickjs runtime");
    let context = rquickjs::Context::full(&runtime).expect("rquickjs context");
    context.with(|ctx| {
      let empty = parse_extract_structured_options(&ctx, Opt(None)).expect("default opts");
      assert!(empty.selector.is_none());
      assert!(empty.schema.is_none());

      let val: rquickjs::Value<'_> = ctx
        .eval(
          r#"({
            selector: "main#content",
            includeJsonLd: true,
            includeMeta: false,
            includeTables: true,
            includeMarkdown: false,
            includeAria: false,
            maxTextChars: 2048,
            schema: {
              type: "object",
              required: ["title", "tables"],
              properties: { title: { type: "string" }, tables: { type: "array" } }
            }
          })"#,
        )
        .expect("eval options");
      let parsed = parse_extract_structured_options(&ctx, Opt(Some(val))).expect("parsed opts");
      assert_eq!(parsed.selector.as_deref(), Some("main#content"));
      assert_eq!(parsed.include_json_ld, Some(true));
      assert_eq!(parsed.include_meta, Some(false));
      assert_eq!(parsed.include_tables, Some(true));
      assert_eq!(parsed.include_markdown, Some(false));
      assert_eq!(parsed.include_aria, Some(false));
      assert_eq!(parsed.max_text_chars, Some(2048));
      let schema = parsed.schema.expect("schema parsed");
      assert_eq!(schema["type"], "object");
      assert_eq!(schema["required"][0], "title");
    });
  }
}
