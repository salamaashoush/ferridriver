//! `worker.run_test` and `worker.finish_suite`: single tests on workers that stay warm.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ferridriver::options::BrowserKind;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use super::warm::{CachedSpecPlan, WarmWorkerKey, WorkerState};
use super::wire::{WorkerErrorCode, WorkerResponse};

const fn default_attempt() -> u32 {
  1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunTestJobArgs {
  /// Path to the TypeScript/JavaScript test spec file.
  #[serde(alias = "spec_path", alias = "file")]
  pub spec_path: PathBuf,
  /// Optional test title (exact or substring match against test name / full title).
  #[serde(default, alias = "testTitle", alias = "test_title", alias = "name")]
  pub title: Option<String>,
  /// Optional stable test ID (`TestId::stable_id`).
  #[serde(default, alias = "test_id")]
  pub test_id: Option<String>,
  /// Optional explicit suite key override for `beforeAll` / `worker.finish_suite` tracking.
  #[serde(default, alias = "suite_key")]
  pub suite_key: Option<String>,
  /// Attempt number (1-indexed; defaults to 1).
  #[serde(default = "default_attempt")]
  pub attempt: u32,
  /// Persistent warm worker slot index (defaults to 0).
  #[serde(default)]
  pub slot: usize,
  /// Optional working directory for resolving spec imports.
  #[serde(default, alias = "work_dir")]
  pub work_dir: Option<PathBuf>,
  /// Optional project name used when matching `testId`.
  #[serde(default)]
  pub project: Option<String>,
  /// Optional browser kind override.
  #[serde(default)]
  pub browser: Option<BrowserKind>,
  /// Optional headless override.
  #[serde(default)]
  pub headless: Option<bool>,
  /// Optional per-test timeout override in milliseconds.
  #[serde(default, alias = "timeout_ms")]
  pub timeout_ms: Option<u64>,
  /// Optional extra environment variables applied for this test run.
  #[serde(default)]
  pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FinishSuiteArgs {
  /// Suite key whose `beforeAll` state and suite fixtures should be evicted.
  #[serde(alias = "suite_key")]
  pub suite_key: String,
  /// Optional worker slot index; when omitted, finishes `suite_key` across all warm workers.
  #[serde(default)]
  pub slot: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunTestResultPayload {
  pub test_id: String,
  pub title: String,
  pub file: String,
  pub suite_key: String,
  pub status: String,
  pub passed: bool,
  pub duration_ms: u64,
  pub attempt: u32,
  pub should_retry: bool,
  pub needs_fresh_browser: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub teardown_error: Option<String>,
  pub dispatched_count: u64,
  pub active_suites: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FinishSuiteResultPayload {
  pub suite_key: String,
  pub workers_checked: usize,
  pub active_suites: usize,
}

fn default_suite_key(test: &ferridriver_test::model::TestCase) -> String {
  test
    .id
    .suite
    .as_ref()
    .map_or_else(|| test.id.file.clone(), |s| format!("{}::{s}", test.id.file))
}

fn test_status_label(status: ferridriver_test::model::TestStatus) -> &'static str {
  match status {
    ferridriver_test::model::TestStatus::Passed => "passed",
    ferridriver_test::model::TestStatus::Failed => "failed",
    ferridriver_test::model::TestStatus::TimedOut => "timedOut",
    ferridriver_test::model::TestStatus::Skipped => "skipped",
    ferridriver_test::model::TestStatus::Interrupted => "interrupted",
    ferridriver_test::model::TestStatus::Flaky => "flaky",
  }
}

pub(super) fn select_test_assignment(
  plan: &ferridriver_test::model::TestPlan,
  job: &RunTestJobArgs,
) -> Result<ferridriver_test::dispatcher::TestAssignment, (WorkerErrorCode, String)> {
  let project = job.project.as_deref().unwrap_or_default();
  let mut candidates: Vec<(&ferridriver_test::model::TestSuite, &ferridriver_test::model::TestCase)> = Vec::new();
  for suite in &plan.suites {
    for test in &suite.tests {
      candidates.push((suite, test));
    }
  }

  if candidates.is_empty() {
    return Err((
      WorkerErrorCode::InvalidArgs,
      format!("spec '{}' registered no tests", job.spec_path.display()),
    ));
  }

  let selected = if let Some(target_id) = job.test_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    candidates
      .into_iter()
      .find(|(_, tc)| tc.id.stable_id(project) == target_id || tc.id.full_name() == target_id)
      .ok_or_else(|| {
        (
          WorkerErrorCode::InvalidArgs,
          format!("testId '{target_id}' not found in spec '{}'", job.spec_path.display()),
        )
      })?
  } else if let Some(target_title) = job.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    candidates
      .iter()
      .copied()
      .find(|(_, tc)| tc.id.name == target_title || tc.id.full_name() == target_title)
      .or_else(|| {
        let needle = target_title.to_ascii_lowercase();
        candidates
          .into_iter()
          .find(|(_, tc)| tc.id.full_name().to_ascii_lowercase().contains(&needle))
      })
      .ok_or_else(|| {
        (
          WorkerErrorCode::InvalidArgs,
          format!(
            "test title '{target_title}' not found in spec '{}'",
            job.spec_path.display()
          ),
        )
      })?
  } else if candidates.len() == 1 {
    candidates[0]
  } else {
    return Err((
      WorkerErrorCode::InvalidArgs,
      format!(
        "spec '{}' contains {} tests; pass `title` or `testId` to select one",
        job.spec_path.display(),
        candidates.len()
      ),
    ));
  };

  let (suite, raw_test) = selected;
  let mut test = raw_test.clone();
  if let Some(timeout_ms) = job.timeout_ms {
    test.timeout = Some(Duration::from_millis(timeout_ms));
  }
  let suite_key = job
    .suite_key
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map_or_else(|| default_suite_key(&test), str::to_owned);

  Ok(ferridriver_test::dispatcher::TestAssignment {
    test,
    attempt: job.attempt.max(1),
    suite_key,
    hooks: Arc::new(suite.hooks.clone()),
    suite_mode: suite.mode,
  })
}

fn build_worker_test_config(
  state: &WorkerState,
  spec_path: &Path,
  browser_kind: BrowserKind,
  headless: bool,
  timeout_ms: Option<u64>,
) -> Result<ferridriver_test::config::TestConfig, (WorkerErrorCode, String)> {
  let overrides = ferridriver_test::config::CliOverrides {
    browser: Some(browser_kind.name().to_owned()),
    headless_override: Some(headless),
    timeout: timeout_ms,
    ..ferridriver_test::config::CliOverrides::default()
  };
  let mut test_config = ferridriver_test::config::resolve_config_from(*state.config.test.clone(), &overrides)
    .map_err(|e| (WorkerErrorCode::InvalidArgs, format!("test config error: {e}")))?;
  test_config.test_match = vec![spec_path.to_string_lossy().into_owned().into()];
  test_config.script_match.clear();
  test_config.projects.clear();
  test_config.browser.headless = headless;
  test_config.browser.headless_override = Some(headless);
  if let Some(ms) = timeout_ms {
    test_config.timeout = ms;
  }
  Ok(test_config)
}

async fn load_or_get_spec_plan(
  state: &WorkerState,
  canonical_spec: &Path,
  work_dir: &Path,
  test_config: &ferridriver_test::config::TestConfig,
) -> Result<ferridriver_test::model::TestPlan, (WorkerErrorCode, String)> {
  let modified = tokio::fs::metadata(canonical_spec)
    .await
    .ok()
    .and_then(|m| m.modified().ok());

  {
    let cache = state.spec_plans.lock().await;
    if let Some(entry) = cache.get(canonical_spec)
      && entry.modified == modified
    {
      return Ok(entry.plan.clone());
    }
  }

  let built = ferridriver_testjs::build_ts_plan(test_config, work_dir)
    .await
    .map_err(|e| (WorkerErrorCode::CompileError, format!("compiling spec: {e}")))?;
  let Some((plan, session_pool)) = built else {
    return Err((
      WorkerErrorCode::InvalidArgs,
      format!("no tests discovered in '{}'", canonical_spec.display()),
    ));
  };

  let evicted_pool = {
    let mut cache = state.spec_plans.lock().await;
    cache
      .insert(
        canonical_spec.to_path_buf(),
        CachedSpecPlan {
          modified,
          plan: plan.clone(),
          session_pool,
        },
      )
      .map(|old| old.session_pool)
  };
  if let Some(old_pool) = evicted_pool
    && let Err(error) = old_pool.teardown().await
  {
    tracing::warn!(target: "ferridriver::worker", "{error}");
  }
  Ok(plan)
}

pub(super) async fn get_or_spawn_warm_worker(
  state: &WorkerState,
  key: WarmWorkerKey,
  test_config: ferridriver_test::config::TestConfig,
) -> Result<Arc<tokio::sync::Mutex<ferridriver_test::worker::WarmWorker>>, (WorkerErrorCode, String)> {
  let mut guard = state.warm_workers.lock().await;
  if let Some(existing) = guard.get(&key) {
    return Ok(Arc::clone(existing));
  }
  let runner =
    ferridriver_test::runner::TestRunner::new(test_config, ferridriver_test::config::CliOverrides::default());
  let warm = runner
    .spawn_warm_worker(key.slot, FxHashMap::default(), None)
    .map_err(|e| (WorkerErrorCode::BrowserUnavailable, format!("spawn warm worker: {e}")))?;
  let wrapped = Arc::new(tokio::sync::Mutex::new(warm));
  guard.insert(key, Arc::clone(&wrapped));
  Ok(wrapped)
}

pub(super) async fn handle_run_test(
  state: Arc<WorkerState>,
  job_id: u64,
  raw_args: serde_json::Value,
) -> WorkerResponse {
  let job: RunTestJobArgs = match serde_json::from_value(raw_args) {
    Ok(args) => args,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  let canonical_spec = match tokio::fs::canonicalize(&job.spec_path).await {
    Ok(path) => path,
    Err(err) => {
      return WorkerResponse::err(
        job_id,
        WorkerErrorCode::InvalidArgs,
        format!("spec file '{}' not found: {err}", job.spec_path.display()),
      );
    },
  };

  let (configured_browser, _) = state.config.mcp.browser_choices();
  let browser_kind = job.browser.or(configured_browser).unwrap_or(BrowserKind::Chromium);
  let is_headless = job.headless.unwrap_or_else(|| state.config.mcp.headless());
  let work_dir = job
    .work_dir
    .clone()
    .or_else(|| canonical_spec.parent().map(Path::to_path_buf))
    .or_else(|| std::env::current_dir().ok())
    .unwrap_or_else(|| PathBuf::from("."));

  let mut test_config =
    match build_worker_test_config(&state, &canonical_spec, browser_kind, is_headless, job.timeout_ms) {
      Ok(cfg) => cfg,
      Err((code, msg)) => return WorkerResponse::err(job_id, code, msg),
    };
  if let Some(base_url) = job
    .env
    .get("FERRIDRIVER_BASE_URL")
    .or_else(|| job.env.get("BASE_URL"))
    .filter(|u| !u.is_empty())
  {
    test_config.base_url = Some(base_url.clone());
  }

  let plan = match load_or_get_spec_plan(&state, &canonical_spec, &work_dir, &test_config).await {
    Ok(plan) => plan,
    Err((code, msg)) => return WorkerResponse::err(job_id, code, msg),
  };

  let assignment = match select_test_assignment(&plan, &job) {
    Ok(a) => a,
    Err((code, msg)) => return WorkerResponse::err(job_id, code, msg),
  };

  let key = WarmWorkerKey {
    slot: job.slot,
    browser: browser_kind.name(),
    headless: is_headless,
  };
  let warm_lock = match Box::pin(get_or_spawn_warm_worker(&state, key, test_config)).await {
    Ok(worker) => worker,
    Err((code, msg)) => return WorkerResponse::err(job_id, code, msg),
  };

  let project = job.project.as_deref().unwrap_or_default().to_owned();
  let suite_key = assignment.suite_key.clone();
  let mut warm = warm_lock.lock().await;
  let single = warm.run_test(assignment).await;

  let mut teardown_error = single.teardown_error;
  if single.needs_fresh_browser
    && let Err(recycle_err) = warm.recycle_browser().await
  {
    let msg = format!("browser recycle failed: {recycle_err}");
    teardown_error = Some(match teardown_error {
      Some(prev) => format!("{prev}; {msg}"),
      None => msg,
    });
  }

  let dispatched_count = warm.dispatched_count();
  let active_suites = warm.active_suite_count();
  drop(warm);

  let outcome = &single.result.outcome;
  let status = test_status_label(outcome.status).to_owned();
  let passed = matches!(
    outcome.status,
    ferridriver_test::model::TestStatus::Passed
      | ferridriver_test::model::TestStatus::Skipped
      | ferridriver_test::model::TestStatus::Flaky
  );
  let payload = RunTestResultPayload {
    test_id: outcome.test_id.stable_id(&project),
    title: outcome.test_id.full_name(),
    file: outcome.test_id.file.clone(),
    suite_key,
    status,
    passed,
    duration_ms: u64::try_from(outcome.duration.as_millis()).unwrap_or(u64::MAX),
    attempt: outcome.attempt,
    should_retry: single.result.should_retry,
    needs_fresh_browser: single.needs_fresh_browser,
    error: outcome.error.as_ref().map(|e| e.message.clone()),
    teardown_error,
    dispatched_count,
    active_suites,
  };

  match serde_json::to_value(payload) {
    Ok(val) => WorkerResponse::ok(job_id, val),
    Err(err) => WorkerResponse::err(job_id, WorkerErrorCode::Internal, err.to_string()),
  }
}

pub(super) async fn handle_finish_suite(
  state: Arc<WorkerState>,
  job_id: u64,
  raw_args: serde_json::Value,
) -> WorkerResponse {
  let args: FinishSuiteArgs = match serde_json::from_value(raw_args) {
    Ok(parsed) => parsed,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };
  let suite_key = args.suite_key.trim();
  if suite_key.is_empty() {
    return WorkerResponse::err(
      job_id,
      WorkerErrorCode::InvalidArgs,
      "worker.finish_suite requires a non-empty `suiteKey`",
    );
  }

  let matching_workers: Vec<Arc<tokio::sync::Mutex<ferridriver_test::worker::WarmWorker>>> = {
    let guard = state.warm_workers.lock().await;
    guard
      .iter()
      .filter(|(key, _)| args.slot.is_none_or(|s| key.slot == s))
      .map(|(_, worker)| Arc::clone(worker))
      .collect()
  };

  let mut errors = Vec::new();
  let mut active_suites = 0usize;
  for worker_lock in &matching_workers {
    let mut warm = worker_lock.lock().await;
    if let Err(err) = warm.finish_suite(suite_key).await {
      errors.push(err.to_string());
    }
    active_suites += warm.active_suite_count();
  }

  if !errors.is_empty() {
    return WorkerResponse::err(job_id, WorkerErrorCode::ExecutionError, errors.join("; "));
  }

  let payload = FinishSuiteResultPayload {
    suite_key: suite_key.to_owned(),
    workers_checked: matching_workers.len(),
    active_suites,
  };
  match serde_json::to_value(payload) {
    Ok(val) => WorkerResponse::ok(job_id, val),
    Err(err) => WorkerResponse::err(job_id, WorkerErrorCode::Internal, err.to_string()),
  }
}
