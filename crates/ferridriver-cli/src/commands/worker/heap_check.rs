//! `worker.heap_check`: what a repeated action leaves on the heap.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ferridriver::response::Secrets;
use ferridriver_audits::PageAudits as _;
use ferridriver_audits::heap::LeakOptions;
use ferridriver_script::Outcome;
use serde::Deserialize;
use tokio::sync::mpsc;

use super::observe::WorkerConsoleSink;
use super::warm::WorkerState;
use super::wire::{JobLaunch, WorkerErrorCode, WorkerFrame, WorkerResponse};

const DEFAULT_HEAP_TOP_CLASSES: usize = 15;

const fn default_iterations() -> usize {
  1
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct HeapCheckJobArgs {
  url: String,
  #[serde(default, alias = "setupScript")]
  setup_script: Option<String>,
  #[serde(alias = "actionScript")]
  action_script: String,
  #[serde(default = "default_iterations")]
  iterations: usize,
  #[serde(default, alias = "topClasses")]
  top_classes: Option<usize>,
  #[serde(default, alias = "minDeltaBytes")]
  min_delta_bytes: Option<i64>,
  #[serde(default, alias = "maxRetainingPaths")]
  max_retaining_paths: Option<usize>,
  #[serde(default, alias = "maxPathDepth")]
  max_path_depth: Option<usize>,
  #[serde(flatten)]
  pub(super) launch: JobLaunch,
  #[serde(default)]
  secrets: BTreeMap<String, String>,
  #[serde(default)]
  env: BTreeMap<String, String>,
  #[serde(default, alias = "timeoutMs")]
  timeout_ms: Option<u64>,
}

pub(super) async fn handle_heap_check(
  state: Arc<WorkerState>,
  job_id: u64,
  raw_args: serde_json::Value,
  tx: mpsc::Sender<WorkerFrame>,
) -> WorkerResponse {
  let job: HeapCheckJobArgs = match serde_json::from_value(raw_args) {
    Ok(args) => args,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  let (fingerprint, ctx_opts) = match job.launch.resolve(&state.config) {
    Ok(pair) => pair,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  let lease = match state.pool.acquire_context(fingerprint, ctx_opts).await {
    Ok(lease) => lease,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::BrowserUnavailable, err.to_string()),
  };

  let secrets = Secrets::new(job.secrets);
  let context = lease.context().clone();
  let iterations = job.iterations.max(1);
  let top_classes = job.top_classes.unwrap_or(DEFAULT_HEAP_TOP_CLASSES);
  let mut leak_opts = LeakOptions {
    top_classes,
    ..LeakOptions::default()
  };
  if let Some(min_delta) = job.min_delta_bytes {
    leak_opts.min_delta_bytes = min_delta;
  }
  if let Some(max_paths) = job.max_retaining_paths {
    leak_opts.max_retaining_paths = max_paths;
  }
  if let Some(max_depth) = job.max_path_depth {
    leak_opts.max_path_depth = max_depth;
  }

  let run_fut = Box::pin(execute_heap_check_in_context(
    &context,
    job_id,
    &job.url,
    job.setup_script.as_deref(),
    &job.action_script,
    iterations,
    top_classes,
    &leak_opts,
    job.env,
    job.timeout_ms,
    &secrets,
    tx,
  ));

  let outcome = match job.timeout_ms {
    Some(ms) => match Box::pin(tokio::time::timeout(Duration::from_millis(ms), run_fut)).await {
      Ok(res) => res,
      Err(_) => Err((
        WorkerErrorCode::ExecutionError,
        format!("worker.heap_check timed out after {ms}ms"),
      )),
    },
    None => run_fut.await,
  };

  if let Err(close_err) = lease.release().await {
    tracing::warn!(
      target: "ferridriver::worker",
      job_id,
      error = %close_err,
      "error releasing pooled browser context after heap_check"
    );
  }

  match outcome {
    Ok(payload) => WorkerResponse::ok(job_id, payload),
    Err((code, msg)) => WorkerResponse::err(job_id, code, secrets.redact(&msg).into_owned()),
  }
}

#[expect(
  clippy::too_many_arguments,
  reason = "keeps heap check execution parameters explicit without introducing an extra wrapper struct"
)]
async fn execute_heap_check_in_context(
  context: &ferridriver::context::BrowserContext,
  job_id: u64,
  url: &str,
  setup_script: Option<&str>,
  action_script: &str,
  iterations: usize,
  top_classes: usize,
  leak_opts: &LeakOptions,
  env: BTreeMap<String, String>,
  timeout_ms: Option<u64>,
  secrets: &Secrets,
  tx: mpsc::Sender<WorkerFrame>,
) -> Result<serde_json::Value, (WorkerErrorCode, String)> {
  let page = context
    .new_page()
    .await
    .map_err(|e| (WorkerErrorCode::BrowserUnavailable, format!("opening page: {e}")))?;
  page
    .goto(url)
    .await
    .map_err(|e| (WorkerErrorCode::ExecutionError, format!("navigating to {url}: {e}")))?;

  let script_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
  let caps = ferridriver_script::ScriptCaps {
    allow_env: env.keys().cloned().collect(),
    env: env.clone(),
    ..ferridriver_script::ScriptCaps::default()
  };

  let run_ctx = ferridriver_script::RunContext {
    vars: Arc::new(ferridriver_script::InMemoryVars::new()),
    script_root,
    artifacts: None,
    page: Some(page.clone()),
    browser_context: Some(Arc::new(context.clone())),
    request: None,
    browser: None,
    extensions: Vec::new(),
    host: ferridriver_script::ExtensionHost::Script,
    caps,
    session: Some(context.composite()),
  };

  let console_sink = Arc::new(WorkerConsoleSink {
    job_id,
    tx,
    secrets: secrets.clone(),
  });
  let engine_config = ferridriver_script::ScriptEngineConfig {
    console_sink: Some(console_sink),
    secrets: secrets.clone(),
    env: env.into_iter().collect(),
    ..ferridriver_script::ScriptEngineConfig::default()
  };

  let resources = Arc::new(ferridriver_script::SessionResources::default());
  let session = resources
    .create(engine_config, &run_ctx)
    .await
    .map_err(|e| (WorkerErrorCode::Internal, format!("creating script VM: {}", e.message)))?;

  let run_opts = ferridriver_script::RunOptions {
    timeout: timeout_ms.map(Duration::from_millis),
    ..ferridriver_script::RunOptions::default()
  };

  if let Some(setup_src) = setup_script {
    let res = session.execute(setup_src, &[], run_opts.clone(), &run_ctx).await.result;
    if let Outcome::Error { error } = res.outcome {
      let _ = resources.close().await;
      return Err((
        WorkerErrorCode::ExecutionError,
        format!("setup script failed: {}", error.message),
      ));
    }
  }

  let baseline = page
    .take_heap_snapshot()
    .await
    .map_err(|e| (WorkerErrorCode::ExecutionError, format!("baseline heap snapshot: {e}")))?
    .into_compact();

  for iter in 0..iterations {
    let res = session
      .execute(action_script, &[serde_json::json!(iter)], run_opts.clone(), &run_ctx)
      .await
      .result;
    if let Outcome::Error { error } = res.outcome {
      let _ = resources.close().await;
      return Err((
        WorkerErrorCode::ExecutionError,
        format!("action script failed on iteration {iter}: {}", error.message),
      ));
    }
  }

  let post = page
    .take_heap_snapshot()
    .await
    .map_err(|e| (WorkerErrorCode::ExecutionError, format!("post heap snapshot: {e}")))?
    .into_compact();

  let _ = resources.close().await;

  let leak_report = post.detect_leaks(&baseline, leak_opts);
  let summary = post.summary_report(top_classes);

  let mut payload = serde_json::json!({
    "iterations": iterations,
    "baselineNodeCount": baseline.node_count(),
    "postNodeCount": post.node_count(),
    "baselineTotalBytes": baseline.total_size(),
    "postTotalBytes": post.total_size(),
    "leakReport": leak_report,
    "summary": summary,
  });
  secrets.redact_json(&mut payload);
  Ok(payload)
}
