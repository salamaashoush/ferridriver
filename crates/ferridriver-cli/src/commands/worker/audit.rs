//! `worker.audit`: a page audit in a fresh context of a warm browser.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ferridriver::options::ViewportOption;
use ferridriver_audits::audit::{AuditCategorySelection, AuditOptions, preset_device_scale_factor, preset_viewport};
use ferridriver_audits::{AuditBudget, PageAudits as _};
use ferridriver_perf::ScoringPreset;
use serde::Deserialize;

use super::default_true;
use super::warm::WorkerState;
use super::wire::{JobLaunch, WorkerErrorCode, WorkerResponse};

#[derive(Debug, Clone, Deserialize)]
pub(super) struct AuditJobArgs {
  url: String,
  #[serde(default)]
  preset: ScoringPreset,
  #[serde(default)]
  categories: Vec<AuditCategorySelection>,
  #[serde(default, alias = "includeCoverage")]
  include_coverage: bool,
  #[serde(default, alias = "includeSelectorStats")]
  include_selector_stats: bool,
  #[serde(default)]
  budget: Option<AuditBudget>,
  #[serde(default, alias = "saveTracePath")]
  save_trace_path: Option<PathBuf>,
  #[serde(default = "default_true", alias = "emulateViewport")]
  emulate_viewport: bool,
  #[serde(flatten)]
  pub(super) launch: JobLaunch,
  #[serde(default, alias = "timeoutMs")]
  timeout_ms: Option<u64>,
}

pub(super) async fn handle_audit(state: Arc<WorkerState>, job_id: u64, raw_args: serde_json::Value) -> WorkerResponse {
  let job: AuditJobArgs = match serde_json::from_value(raw_args) {
    Ok(args) => args,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  let (fingerprint, mut ctx_opts) = match job.launch.resolve(&state.config) {
    Ok(pair) => pair,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  if job.emulate_viewport && matches!(ctx_opts.viewport, ViewportOption::Default) {
    let (width, height) = preset_viewport(job.preset);
    let is_mobile = matches!(job.preset, ScoringPreset::Mobile);
    ctx_opts.viewport = ViewportOption::Size {
      width: i64::from(width),
      height: i64::from(height),
    };
    ctx_opts
      .device_scale_factor
      .get_or_insert_with(|| preset_device_scale_factor(job.preset));
    ctx_opts.is_mobile.get_or_insert(is_mobile);
    ctx_opts.has_touch.get_or_insert(is_mobile);
  }

  let lease = match state.pool.acquire_context(fingerprint, ctx_opts).await {
    Ok(lease) => lease,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::BrowserUnavailable, err.to_string()),
  };

  let audit_opts = AuditOptions {
    url: Some(job.url),
    preset: job.preset,
    categories: job.categories,
    include_coverage: job.include_coverage,
    include_selector_stats: job.include_selector_stats,
    save_trace_path: job.save_trace_path,
    budget: job.budget,
    emulate_viewport: job.emulate_viewport,
    ..AuditOptions::default()
  };

  let run_fut = async {
    let page = lease.context().new_page().await?;
    page.audit().options(audit_opts).await
  };

  let outcome = match job.timeout_ms {
    Some(ms) => match tokio::time::timeout(Duration::from_millis(ms), run_fut).await {
      Ok(res) => res,
      Err(_) => Err(ferridriver::FerriError::call_timeout("worker.audit", ms)),
    },
    None => run_fut.await,
  };

  if let Err(close_err) = lease.release().await {
    tracing::warn!(
      target: "ferridriver::worker",
      job_id,
      error = %close_err,
      "error releasing pooled browser context after audit"
    );
  }

  match outcome {
    Ok(report) => match serde_json::to_value(&report) {
      Ok(val) => WorkerResponse::ok(job_id, val),
      Err(err) => WorkerResponse::err(job_id, WorkerErrorCode::Internal, err.to_string()),
    },
    Err(err) => WorkerResponse::err(job_id, WorkerErrorCode::ExecutionError, err.to_string()),
  }
}
