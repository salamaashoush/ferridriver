//! `worker.run_script`: one script in a fresh context of a warm browser.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ferridriver::response::Secrets;
use ferridriver_script::{Outcome, ScriptCacheKey, is_typescript_path, source_is_es_module};
use serde::Deserialize;
use tokio::sync::mpsc;

use super::default_true;
use super::observe::{WorkerActionObserver, WorkerConsoleSink};
use super::warm::WorkerState;
use super::wire::{JobLaunch, WorkerError, WorkerErrorCode, WorkerFrame, WorkerResponse};

#[derive(Debug, Clone, Deserialize)]
pub(super) struct RunScriptJobArgs {
  #[serde(default)]
  code: Option<String>,
  #[serde(default, alias = "scriptPath")]
  script_path: Option<PathBuf>,
  #[serde(default, alias = "isTypeScript")]
  is_typescript: bool,
  #[serde(default)]
  args: Vec<serde_json::Value>,
  #[serde(flatten)]
  pub(super) launch: JobLaunch,
  #[serde(default)]
  secrets: BTreeMap<String, String>,
  #[serde(default)]
  env: BTreeMap<String, String>,
  #[serde(default, alias = "timeoutMs")]
  timeout_ms: Option<u64>,
  #[serde(default, alias = "workDir")]
  work_dir: Option<PathBuf>,
  #[serde(default = "default_true", alias = "openPage")]
  open_page: bool,
}

pub(super) async fn handle_run_script(
  state: Arc<WorkerState>,
  job_id: u64,
  raw_args: serde_json::Value,
  tx: mpsc::Sender<WorkerFrame>,
) -> WorkerResponse {
  let job: RunScriptJobArgs = match serde_json::from_value(raw_args) {
    Ok(args) => args,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  let (source, script_path) = match (job.code, job.script_path) {
    (Some(code), path) => (code, path),
    (None, Some(path)) => match tokio::fs::read_to_string(&path).await {
      Ok(code) => (code, Some(path)),
      Err(err) => {
        return WorkerResponse::err(
          job_id,
          WorkerErrorCode::InvalidArgs,
          format!("failed to read script {}: {err}", path.display()),
        );
      },
    },
    (None, None) => {
      return WorkerResponse::err(
        job_id,
        WorkerErrorCode::InvalidArgs,
        "worker.run_script requires either `code` or `scriptPath`",
      );
    },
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
  let composite = context.composite();
  let observer = Arc::new(WorkerActionObserver {
    job_id,
    tx: tx.clone(),
    secrets: secrets.clone(),
  });
  let _observer_guard = ferridriver::trace::observe_session_actions(&composite, observer);

  let run_result = Box::pin(execute_script_in_context(
    &state,
    &context,
    job_id,
    &source,
    script_path.as_deref(),
    job.is_typescript,
    &job.args,
    job.env,
    job.timeout_ms,
    job.work_dir.as_deref(),
    job.open_page,
    &secrets,
    tx,
  ))
  .await;

  if let Err(close_err) = lease.release().await {
    tracing::warn!(
      target: "ferridriver::worker",
      job_id,
      error = %close_err,
      "error releasing pooled browser context"
    );
  }

  match run_result {
    Ok(script_result) => {
      let mut value = match serde_json::to_value(&script_result) {
        Ok(val) => val,
        Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::Internal, err.to_string()),
      };
      secrets.redact_json(&mut value);
      match &script_result.outcome {
        Outcome::Ok { .. } => WorkerResponse::ok(job_id, value),
        Outcome::Error { error } => WorkerResponse {
          id: job_id,
          ok: false,
          result: Some(value),
          error: Some(WorkerError {
            code: WorkerErrorCode::ExecutionError,
            message: secrets.redact(&error.message).into_owned(),
          }),
        },
      }
    },
    Err((code, msg)) => WorkerResponse::err(job_id, code, secrets.redact(&msg).into_owned()),
  }
}

#[expect(
  clippy::too_many_arguments,
  reason = "keeps isolated job execution parameters explicit without introducing an extra wrapper struct"
)]
async fn execute_script_in_context(
  state: &WorkerState,
  context: &ferridriver::context::BrowserContext,
  job_id: u64,
  source: &str,
  script_path: Option<&Path>,
  is_typescript: bool,
  args: &[serde_json::Value],
  env: BTreeMap<String, String>,
  timeout_ms: Option<u64>,
  work_dir: Option<&Path>,
  open_page: bool,
  secrets: &Secrets,
  tx: mpsc::Sender<WorkerFrame>,
) -> Result<ferridriver_script::ScriptResult, (WorkerErrorCode, String)> {
  let page = if open_page {
    Some(
      context
        .new_page()
        .await
        .map_err(|e| (WorkerErrorCode::BrowserUnavailable, format!("opening page: {e}")))?,
    )
  } else {
    None
  };

  let script_root = work_dir
    .map(Path::to_path_buf)
    .or_else(|| script_path.and_then(|p| p.parent().map(Path::to_path_buf)))
    .or_else(|| std::env::current_dir().ok())
    .unwrap_or_else(|| PathBuf::from("."));

  let caps = ferridriver_script::ScriptCaps {
    allow_env: env.keys().cloned().collect(),
    env: env.clone(),
    ..ferridriver_script::ScriptCaps::default()
  };

  let run_ctx = ferridriver_script::RunContext {
    vars: Arc::new(ferridriver_script::InMemoryVars::new()),
    script_root: script_root.clone(),
    artifacts: None,
    page,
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

  let is_module = is_typescript || script_path.is_some_and(is_typescript_path) || source_is_es_module(source);

  let result = if is_module {
    let salt = format!(
      "module:ts={is_typescript}:path={}",
      script_path.map_or("", |p| p.to_str().unwrap_or(""))
    );
    let cache_key = ScriptCacheKey::compute_with_salt(source.as_bytes(), &state.runtime_tag, salt.as_bytes());
    let bundle = state
      .bytecode_cache
      .get_or_compile_module(cache_key, || async {
        compile_worker_module(source, script_path, is_typescript, &script_root).await
      })
      .await
      .map_err(|e| (WorkerErrorCode::CompileError, e.message))?;
    session.execute_module(&bundle, args, run_opts, &run_ctx).await.result
  } else {
    let cache_key = ScriptCacheKey::compute_with_salt(source.as_bytes(), &state.runtime_tag, b"script");
    let prepared = state
      .bytecode_cache
      .get_or_insert_script(cache_key, || source.to_string());
    session.execute(&prepared, args, run_opts, &run_ctx).await.result
  };

  let _ = resources.close().await;
  Ok(result)
}

async fn compile_worker_module(
  source: &str,
  script_path: Option<&Path>,
  is_typescript: bool,
  script_root: &Path,
) -> Result<ferridriver_script::CompiledBundle, ferridriver_script::ScriptError> {
  if let Some(path) = script_path {
    let cwd = path.parent().unwrap_or(script_root);
    return ferridriver_script::bundle_and_compile(std::slice::from_ref(&path.to_path_buf()), cwd).await;
  }
  let ext = if is_typescript { "ts" } else { "mjs" };
  let dir = tempfile::tempdir_in(script_root)
    .or_else(|_| tempfile::tempdir())
    .map_err(|e| ferridriver_script::ScriptError::internal(format!("tempdir for script bundle: {e}")))?;
  let entry = dir.path().join(format!("worker-script.{ext}"));
  tokio::fs::write(&entry, source)
    .await
    .map_err(|e| ferridriver_script::ScriptError::internal(format!("write temp script: {e}")))?;
  ferridriver_script::bundle_and_compile(std::slice::from_ref(&entry), script_root).await
}
