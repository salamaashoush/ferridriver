//! Worker: owns a browser instance, executes hooks, creates fresh context+page per test.
//!
//! The one place that decides what runs around a test (matching Playwright's
//! `worker/workerMain.ts`), whoever wrote it: Rust, a TypeScript spec or a
//! Gherkin scenario. A front end says how to call a hook, a body and a
//! teardown; when, for how long, and what a failure means is settled here.
//! - beforeAll: once per scope, before the worker's first test of it
//! - afterAll: once the worker's next test is outside the scope
//! - beforeEach: before every test, outer scopes first
//! - afterEach: after every test, however it ended, inner scopes first
//! - fixtures: torn down after the hooks, on a budget of their own when a
//!   hook used up the one they share
//!
//! A test that times out ends its worker, so nothing it left running can
//! reach the next one.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use rustc_hash::FxHashMap;
use tokio::sync::mpsc;

use crate::config::TestConfig;
use crate::dispatcher::{TestAssignment, TestGroup};
use crate::fixture::{FixtureDef, FixturePool, FixtureScope};
use crate::model::{
  Attachment, AttachmentBody, EachHook, ExpectedStatus, StepCategory, SuiteScope, TestAnnotation, TestFailure,
  TestInfo, TestOutcome, TestOutcomeKind, TestStatus, outcome_kind,
};
use crate::reporter::{EventBus, ReporterEvent};
use crate::runner::RunStop;

mod artifacts;
mod context_config;
mod resources;
mod scopes;
#[cfg(test)]
mod tests;

pub use artifacts::unknown_condition;
use artifacts::{
  RawResult, SKIP_SENTINEL, absolutize, after_hooks_step, capture_screenshot, describe_pending_calls,
  evaluate_condition, failure_attachments, judge, raw_result, record_failure_in_trace, redact_trace, sanitize_filename,
  snapshot_dir, stop_video, take_page_snapshot, video_file, wants_page_snapshot, with_teardown_failure,
  write_error_context,
};
pub(crate) use artifacts::{panic_message, run_caught, test_artifact_dir_name, with_panic_capture};
use context_config::build_effective_context_config;
#[cfg(test)]
use context_config::{EffectiveContextConfig, build_context_options, config_viewport};
use resources::{
  TestBrowserResources, TraceSpec, WORKER_BROWSER_LAUNCH, build_test_fixture_defs, build_worker_browser_def,
};
pub(crate) use resources::{create_ready_page, is_retryable_bidi_page_error};
use scopes::{ActiveScopes, ScopeFailure};

/// Whether the test that just ended leaves the worker unfit for the next
/// one. A test cut short may still be acting on the browser or the host's
/// runtime, as Playwright assumes when it replaces the worker. A failure in
/// a browser with one context leaves that context, the only one the next
/// test can have, in whatever state the failure left it.
fn must_retire(status: TestStatus, browser: &crate::runner::BrowserHandle) -> bool {
  match status {
    TestStatus::TimedOut | TestStatus::Interrupted => true,
    TestStatus::Failed => browser
      .try_get()
      .is_some_and(|browser| !browser.supports_isolated_contexts()),
    _ => false,
  }
}

/// How a worker came to stop.
#[derive(Default)]
pub struct WorkerExit {
  /// Tests taken from the queue and not run, for the next worker.
  pub pending: Option<TestGroup>,
  /// The worker cannot be trusted with another test. The next one starts
  /// with fixtures of its own, and a browser of its own unless the run
  /// shares them.
  pub restart: bool,
  /// What failed while the worker cleaned up.
  pub errors: Vec<String>,
}

/// Result of a single test execution within a worker.
pub struct WorkerTestResult {
  /// Shared with the reporter event that carried it: an outcome holds
  /// the attempt's screenshots and step tree, and copying it per
  /// consumer is the single largest allocation a finished test makes.
  pub outcome: Arc<TestOutcome>,
  pub should_retry: bool,
  /// The test as it was scheduled, so a retry runs with every setting it
  /// was declared with.
  pub assignment: TestAssignment,
  /// The tests of this test's serial scope that never started because it
  /// failed and will be retried; they run after the retry, in order, on
  /// the same worker.
  pub serial_tail: Vec<TestAssignment>,
  /// The worker is not to run another test.
  retire: bool,
}

/// What a group's run left.
#[derive(Default)]
struct GroupEnd {
  /// Its tests still to run, when the worker had to stop.
  rest: Option<TestGroup>,
  retire: bool,
  /// Nobody is listening for results any more.
  closed: bool,
}

/// Why a phase of an attempt did not come to its own end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cut {
  /// The test's budget ran out.
  TimedOut,
  /// The run is over.
  Interrupted,
}

/// Outcome of a single-test hot dispatch against a warm [`Worker`] or
/// [`WarmWorker`] without tearing down the worker process.
pub struct SingleTestRun {
  /// Full test execution result (outcome, retry hint, case metadata).
  pub result: WorkerTestResult,
  /// `true` when this test left the worker unfit for reuse (e.g. the test
  /// timed out, or failed on a single-context backend). Standby runners
  /// should recycle the browser handle before dispatching further work.
  pub needs_fresh_browser: bool,
  /// Optional joined error string from `afterAll` hooks or suite/worker fixture
  /// teardown that ran at the end of this single-test dispatch (or during
  /// bounded suite eviction in [`WarmWorker`]).
  pub teardown_error: Option<String>,
}

/// A worker that owns a browser and processes tests sequentially.
pub struct Worker {
  /// Unique across the whole run, including projects executing at the
  /// same time: it names this worker's scratch directory and is what a
  /// UI is told, so two workers sharing a number would share artifacts.
  pub id: u32,
  /// Which of this runner's worker slots this is (`0..workers`). The
  /// number a test sees as `parallelIndex`.
  pub slot: u32,
  config: Arc<TestConfig>,
  event_bus: Option<EventBus>,
  /// Flush trace events as they happen, because something is watching
  /// this run (a UI following the live trace). Off for a plain run: the
  /// trace is only read once it has been zipped, so buffering wins.
  live_traces: bool,
  /// Run tests annotated with `skip`/`fixme` instead of skipping them
  /// (libtest `--ignored` / `--include-ignored`).
  run_ignored: bool,
  /// The spec options `config` already carries; an item that asks for
  /// others is left to another worker.
  options: Option<serde_json::Value>,
  /// Contexts pre-created for this worker's upcoming tests. Shared by
  /// every test the worker runs; drained when the worker exits.
  pool: Arc<crate::context_pool::ContextPool>,
  /// Optional runtime self-healing hook propagated onto test browser contexts.
  heal_hook: Option<Arc<dyn ferridriver::heal::HealHook>>,
  /// The run's stop signal, which cuts the running test short.
  stop: RunStop,
}

impl Worker {
  #[must_use]
  pub fn new(id: u32, slot: u32, config: Arc<TestConfig>, event_bus: Option<EventBus>, live_traces: bool) -> Self {
    let pool = crate::context_pool::ContextPool::new(config.context_prewarm as usize);
    Self {
      id,
      slot,
      config,
      event_bus,
      live_traces,
      run_ignored: false,
      options: None,
      pool,
      heal_hook: None,
      stop: RunStop::default(),
    }
  }

  /// End when `stop` says so.
  #[must_use]
  pub fn with_stop(mut self, stop: RunStop) -> Self {
    self.stop = stop;
    self
  }

  /// Attach an optional runtime [`ferridriver::heal::HealHook`] to contexts
  /// opened by this worker.
  #[must_use]
  pub fn with_heal_hook(mut self, hook: Option<Arc<dyn ferridriver::heal::HealHook>>) -> Self {
    self.heal_hook = hook;
    self
  }

  /// Run the tests whose [`crate::model::TestCase::worker_options`] are
  /// `options`, which the worker's config was made with.
  #[must_use]
  pub fn with_options(mut self, options: Option<serde_json::Value>) -> Self {
    self.options = options;
    self
  }

  /// Run tests marked `skip` / `fixme` rather than skipping them
  /// (`--ignored` / `--include-ignored`).
  #[must_use]
  pub fn with_run_ignored(mut self, run_ignored: bool) -> Self {
    self.run_ignored = run_ignored;
    self
  }

  /// The run facts every outcome this worker produces carries: which
  /// worker and slot ran it, under which project, when it started, and
  /// what it was declared to do. Sites fill the rest.
  fn outcome_base(&self, test: &crate::model::TestCase, started_at: SystemTime) -> TestOutcome {
    TestOutcome {
      project_name: self.config.name.clone().unwrap_or_default(),
      worker_index: self.id,
      parallel_index: self.slot,
      start_time: started_at,
      expected_status: test.expected_status,
      timeout: test
        .timeout
        .unwrap_or_else(|| Duration::from_millis(self.config.timeout)),
      metadata: self.config.metadata.clone(),
      case_metadata: test.metadata.clone(),
      ..Default::default()
    }
  }

  /// The `expect` block this worker's project resolved to. Every
  /// assertion a test makes — in a hook, in the body, in a fixture —
  /// defaults from it, which is why the whole test runs inside the
  /// scope rather than just the body.
  fn expect_config(&self) -> Arc<crate::config::ExpectConfig> {
    Arc::new(self.config.resolved_expect(None))
  }

  /// The worker's own fixtures, registered on the custom pool so child
  /// suite and test pools resolve them through the parent chain.
  fn worker_fixture_defs(browser_handle: &Arc<crate::runner::BrowserHandle>) -> FxHashMap<String, FixtureDef> {
    // The backing `BrowserHandle` makes the browser launch lazy.
    let mut worker_defs: FxHashMap<String, FixtureDef> = FxHashMap::default();
    worker_defs.insert("browser".into(), build_worker_browser_def(Arc::clone(browser_handle)));
    worker_defs.insert(
      WORKER_BROWSER_LAUNCH.into(),
      build_worker_browser_def(Arc::clone(browser_handle)),
    );
    worker_defs
  }

  /// Run groups from `queue` until it is empty or `stop_flag` is set, then
  /// tear down every fixture pool and close the browser. Every piece of the
  /// cleanup is tried, and what failed is part of the answer: a worker that
  /// cannot clean up still hands on the tests it did not run.
  #[tracing::instrument(skip_all, fields(worker_id = self.id))]
  pub async fn run(
    &self,
    browser_handle: Arc<crate::runner::BrowserHandle>,
    custom_fixture_pool: FixturePool,
    queue: crate::dispatcher::WorkQueue,
    place: &crate::dispatcher::RosterPlace,
    result_tx: mpsc::Sender<WorkerTestResult>,
    stop_flag: Arc<std::sync::atomic::AtomicBool>,
    mut pending: Option<TestGroup>,
  ) -> WorkerExit {
    if let Some(event_bus) = &self.event_bus {
      event_bus.emit(ReporterEvent::WorkerStarted { worker_id: self.id });
    }

    let worker_defs = Self::worker_fixture_defs(&browser_handle);
    let root_fixture_pool = custom_fixture_pool;
    let mut run = GroupRun {
      browser: &browser_handle,
      worker_pool: root_fixture_pool.child_with_defs(worker_defs, FixtureScope::Worker),
      active: ActiveScopes::default(),
      queue: &queue,
      result_tx: &result_tx,
      stop_flag: &stop_flag,
      errors: Vec::new(),
    };

    let mut repetition = None;
    let mut restart = false;
    while let Some(group) = match pending.take() {
      Some(group) => Some(group),
      None => place.next_or_leave(&queue),
    } {
      // `--max-failures` / `-x` flips this flag; drop any items that were
      // already buffered in the channel rather than processing them.
      if stop_flag.load(std::sync::atomic::Ordering::SeqCst) {
        break;
      }
      let index = group.repeat_each_index();
      if repetition.is_some_and(|previous| previous != index) || group.worker_options() != self.options {
        pending = Some(group);
        break;
      }
      repetition = Some(index);
      let end = Box::pin(self.run_group(&mut run, group)).await;
      pending = end.rest;
      restart = end.retire;
      if restart || end.closed {
        break;
      }
    }

    let GroupRun {
      worker_pool,
      mut active,
      mut errors,
      ..
    } = run;
    errors.extend(Box::pin(self.leave_scopes(&mut active, |_| false)).await);
    errors.extend(worker_pool.teardown_within(self.hook_timeout()).await.err());
    // Global fixture pools are owned and torn down once by the runner after
    // all workers finish; a worker only tears down a caller-supplied Worker
    // root pool.
    if root_fixture_pool.scope() != FixtureScope::Global {
      errors.extend(root_fixture_pool.teardown_within(self.hook_timeout()).await.err());
    }
    errors.extend(self.close_browser(&browser_handle).await);

    if let Some(event_bus) = &self.event_bus {
      event_bus.emit(ReporterEvent::WorkerFinished { worker_id: self.id });
    }
    WorkerExit {
      pending,
      restart,
      errors,
    }
  }

  /// Close the contexts made ahead for tests that never came, then the
  /// browser, if the worker launched one.
  async fn close_browser(&self, browser: &crate::runner::BrowserHandle) -> Vec<String> {
    let drain = async {
      self.pool.drain().await;
      Ok(())
    };
    let drained = self.bounded("contexts made ahead", drain).await;
    let closed = self.bounded("browser", browser.close()).await;
    drained.err().into_iter().chain(closed.err()).collect()
  }

  /// Run a group's tests in order, reporting each as it ends.
  async fn run_group(&self, run: &mut GroupRun<'_>, group: TestGroup) -> GroupEnd {
    let locks = group.lock_names();
    let root = crate::identity::root(&self.config);
    let _held = tokio::select! {
      held = crate::locks::acquire(&locks, &root) => held,
      () = self.stop.interrupted() => return GroupEnd::default(),
    };

    let mut rest: std::collections::VecDeque<TestAssignment> = group.assignments.into();
    // The serial scope a failure ended, whose later tests do not run.
    let mut fallen: Option<String> = None;
    while let Some(assignment) = rest.pop_front() {
      if run.stop_flag.load(std::sync::atomic::Ordering::SeqCst) || self.stop.is_requested() {
        break;
      }
      self.pool.set_remaining_work(run.queue.len() + rest.len());
      let serial = assignment.scope.serial().map(|scope| scope.key.clone());
      let mut result = if serial.is_some() && serial == fallen {
        self.skip_after_failure(assignment)
      } else {
        ferridriver_expect::with_expect_config(
          self.expect_config(),
          Box::pin(self.run_single(run.browser, &run.worker_pool, &mut run.active, assignment)),
        )
        .await
      };

      if let Some(serial) = serial {
        if result.should_retry {
          // The scope resumes at the retry: what never started rides with
          // it instead of being reported skipped and then run anyway.
          let (tail, others): (Vec<_>, Vec<_>) = rest.drain(..).partition(|next| next.scope.is_within(&serial));
          result.serial_tail = tail;
          rest = others.into();
        } else if outcome_kind(&[result.outcome.status], result.outcome.expected_status) == TestOutcomeKind::Unexpected
        {
          fallen = Some(serial);
        }
      }
      let retire = result.retire;
      let closed = run.result_tx.send(result).await.is_err();
      let next = if retire || closed { None } else { rest.front() };
      let errors = Box::pin(self.leave_scopes_before(&mut run.active, next)).await;
      run.errors.extend(errors);
      if retire || closed {
        let rest: Vec<TestAssignment> = rest.into();
        return GroupEnd {
          rest: (!rest.is_empty()).then_some(TestGroup { assignments: rest }),
          retire,
          closed,
        };
      }
      // Yield so the runner can observe the just-sent result and trip the
      // stop flag (for `--max-failures` / `-x`) before the next test starts.
      tokio::task::yield_now().await;
    }
    GroupEnd::default()
  }

  /// Report every test of `group` failed with `failure`, for a group no
  /// worker can be made for.
  pub(crate) async fn fail_group(
    &self,
    group: TestGroup,
    failure: &TestFailure,
    result_tx: &mpsc::Sender<WorkerTestResult>,
  ) {
    for assignment in group.assignments {
      let result = self.fail_unstarted(assignment, failure.clone(), false);
      if result_tx.send(result).await.is_err() {
        return;
      }
    }
  }

  /// Execute a single [`TestAssignment`] against a warm
  /// [`crate::runner::BrowserHandle`] without closing the browser or tearing
  /// down this worker.
  ///
  /// Designed for standby worker pools that keep a browser process warm and dispatch individual tests on demand with
  /// minimal overhead. Per-test fixtures, `beforeEach`/`afterEach` hooks, and
  /// the test's isolated browser context are created and torn down cleanly for
  /// this assignment while the browser handle and `custom_fixture_pool` stay
  /// alive for subsequent dispatches.
  ///
  /// To preserve worker-scoped suite state (`beforeAll` / worker fixtures)
  /// across multiple sequential single-test dispatches, wrap this worker in a
  /// [`WarmWorker`] and call [`WarmWorker::run_test`].
  #[tracing::instrument(skip_all, fields(worker_id = self.id, test = %assignment.test.id.full_name()))]
  pub async fn run_single_test(
    &self,
    browser_handle: &Arc<crate::runner::BrowserHandle>,
    custom_fixture_pool: &FixturePool,
    assignment: TestAssignment,
  ) -> SingleTestRun {
    let locks: Vec<String> = crate::locks::names(&assignment.test.annotations)
      .map(str::to_string)
      .collect();
    let _held = crate::locks::acquire(&locks, &crate::identity::root(&self.config)).await;

    let worker_defs = Self::worker_fixture_defs(browser_handle);
    let worker_pool = custom_fixture_pool.child_with_defs(worker_defs, FixtureScope::Worker);
    let mut active = ActiveScopes::default();

    // One-shot dispatch: do not prewarm extra contexts for follow-up tests,
    // and drain any pooled context before returning so nothing leaks.
    self.pool.set_remaining_work(0);

    let result = ferridriver_expect::with_expect_config(
      self.expect_config(),
      Box::pin(self.run_single(browser_handle, &worker_pool, &mut active, assignment)),
    )
    .await;
    let needs_fresh_browser = result.retire;

    let mut teardown_errors = Box::pin(self.leave_scopes(&mut active, |_| false)).await;
    teardown_errors.extend(worker_pool.teardown_within(self.hook_timeout()).await.err());
    for err in &teardown_errors {
      tracing::warn!(target: "ferridriver::worker", "single-test teardown error: {err}");
    }
    self.pool.drain().await;

    let teardown_error = (!teardown_errors.is_empty()).then(|| teardown_errors.join("; "));
    SingleTestRun {
      result,
      needs_fresh_browser,
      teardown_error,
    }
  }

  /// A test whose serial scope failed before it.
  fn skip_after_failure(&self, assignment: TestAssignment) -> WorkerTestResult {
    let test = &assignment.test;
    let outcome = TestOutcome {
      test_id: test.id.clone(),
      status: TestStatus::Skipped,
      duration: Duration::ZERO,
      attempt: assignment.attempt,
      max_attempts: assignment.attempt,
      error: Some(TestFailure {
        message: "skipped due to previous failure in serial suite".into(),
        stack: None,
        diff: None,
        screenshot: None,
        error_context: None,
      }),
      annotations: test.annotations.clone(),
      ..self.outcome_base(test, SystemTime::now())
    };
    self.finish(outcome, false, assignment)
  }

  /// Describe the live test for the debug hook.
  ///
  /// The context name is what makes a stop useful: a client that attaches
  /// to the bound browser without it lands on a fresh context and sees none
  /// of the state the test built. `None` when there is nothing to look at
  /// (no context yet, no browser launched) — stopping then would block the
  /// run for an empty page.
  async fn debug_test(
    browser: &Arc<crate::runner::BrowserHandle>,
    resources: &Arc<TestBrowserResources>,
    test_id: &crate::model::TestId,
    error: Option<String>,
  ) -> Option<crate::debug::DebugTest> {
    let context = resources.current_context().await?;
    Some(crate::debug::DebugTest {
      test: test_id.full_name(),
      location: test_id.line.map(|line| format!("{}:{line}", test_id.file)),
      error,
      browser: browser.peek()?,
      context: context.name().to_string(),
    })
  }

  /// Run a single test with full hook lifecycle.
  #[tracing::instrument(skip_all, fields(worker_id = self.id, test, attempt = assignment.attempt))]
  async fn run_single(
    &self,
    browser: &Arc<crate::runner::BrowserHandle>,
    worker_pool: &FixturePool,
    active: &mut ActiveScopes,
    assignment: TestAssignment,
  ) -> WorkerTestResult {
    let test = &assignment.test;
    tracing::Span::current().record("test", test.id.full_name().as_str());
    let attempt = assignment.attempt;

    tracing::debug!(
      target: "ferridriver::worker",
      worker = self.id,
      test = test.id.full_name(),
      attempt,
      "dispatching test",
    );

    // Check static skip/fixme annotations BEFORE entering the test's scopes
    // so `beforeAll` and worker auto fixtures do not run when every test in
    // a suite is skipped.
    if !self.run_ignored && should_skip(test, &self.config.browser) {
      let outcome = TestOutcome {
        test_id: test.id.clone(),
        status: TestStatus::Skipped,
        duration: Duration::ZERO,
        attempt,
        max_attempts: attempt,
        annotations: test.annotations.clone(),
        ..self.outcome_base(test, SystemTime::now())
      };
      return self.finish(outcome, false, assignment);
    }

    if let Err(ScopeFailure { failure, fresh }) =
      Box::pin(self.enter_scopes(browser, worker_pool, active, &assignment)).await
    {
      return self.fail_unstarted(assignment, failure, fresh);
    }

    self.report_started(&assignment);
    let (outcome, should_retry, retire) = Box::pin(self.run_attempt(browser, worker_pool, &assignment)).await;
    let mut result = self.finish(outcome, should_retry, assignment);
    result.retire = retire || must_retire(result.outcome.status, browser);
    result
  }

  fn report_started(&self, assignment: &TestAssignment) {
    if let Some(event_bus) = &self.event_bus {
      event_bus.emit(ReporterEvent::TestStarted {
        test_id: assignment.test.id.clone(),
        project: self.config.name.clone().unwrap_or_default(),
        attempt: assignment.attempt,
        worker_id: self.id,
      });
    }
  }

  /// A test that failed before its own turn came. When it may be tried
  /// again the worker ends, as what failed is only set up once on it.
  fn fail_unstarted(&self, assignment: TestAssignment, failure: TestFailure, may_retry: bool) -> WorkerTestResult {
    self.report_started(&assignment);
    let test = &assignment.test;
    let attempt = assignment.attempt;
    let errors = vec![failure.clone()];
    let max_attempts = if may_retry {
      self.attempts_after(test, attempt, &errors)
    } else {
      attempt
    };
    let outcome = TestOutcome {
      test_id: test.id.clone(),
      status: TestStatus::Failed,
      duration: Duration::ZERO,
      attempt,
      max_attempts,
      errors,
      error: Some(failure),
      annotations: test.annotations.clone(),
      ..self.outcome_base(test, SystemTime::now())
    };
    let unexpected = outcome_kind(&[outcome.status], outcome.expected_status) == TestOutcomeKind::Unexpected;
    let should_retry = unexpected && attempt < max_attempts;
    let mut result = self.finish(outcome, should_retry, assignment);
    result.retire = should_retry;
    result
  }

  /// Report a finished attempt and hand it back to the runner.
  fn finish(&self, outcome: TestOutcome, should_retry: bool, assignment: TestAssignment) -> WorkerTestResult {
    let outcome = Arc::new(outcome);
    if let Some(event_bus) = &self.event_bus {
      event_bus.emit(ReporterEvent::TestFinished {
        outcome: Arc::clone(&outcome),
      });
    }
    WorkerTestResult {
      outcome,
      should_retry,
      assignment,
      serial_tail: Vec::new(),
      retire: false,
    }
  }

  /// A `TestInfo` for `test_id` under this worker's config.
  fn test_info(&self, test_id: crate::model::TestId, output_dir: std::path::PathBuf) -> TestInfo {
    TestInfo {
      title_path: test_id.title_path(),
      worker_index: self.id,
      parallel_index: self.slot,
      repeat_each_index: test_id.repeat_each_index,
      output_dir,
      snapshot_dir: snapshot_dir(&self.config),
      snapshot_path_template: self.config.snapshot_path_template.clone(),
      update_snapshots: self.config.update_snapshots,
      ignore_snapshots: self.config.ignore_snapshots,
      config_snapshot: Some(Arc::clone(&self.config)),
      expect: Arc::new(self.config.resolved_expect(None)),
      config_dir: self.config.config_dir.clone().unwrap_or_default(),
      test_dir: self
        .config
        .test_dir
        .as_ref()
        .map_or_else(std::path::PathBuf::new, std::path::PathBuf::from),
      timeout: Duration::from_millis(self.config.timeout),
      event_bus: self.event_bus.clone(),
      test_id,
      ..TestInfo::new_anonymous()
    }
  }

  /// Everything one attempt runs against: its `TestInfo`, its browser
  /// resources and the fixture pool built on them.
  fn prepare_attempt(
    &self,
    browser: &Arc<crate::runner::BrowserHandle>,
    custom_pool: &FixturePool,
    test: &crate::model::TestCase,
    attempt: u32,
    timeout: Duration,
    start: Instant,
  ) -> AttemptRun {
    let test_id = &test.id;
    let trace_composite: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
    let output_dir = absolutize(self.config.output_dir.join(test_artifact_dir_name(
      test_id,
      self.config.name.as_deref().unwrap_or_default(),
    )));
    let tags = test.annotations.iter().filter_map(|a| match a {
      TestAnnotation::Tag(t) => Some(t.clone()),
      _ => None,
    });
    let test_info = Arc::new(TestInfo {
      retry: attempt.saturating_sub(1),
      timeout,
      tags: tags.collect(),
      start_time: start,
      trace_composite: Arc::clone(&trace_composite),
      ..self.test_info(test_id.clone(), output_dir)
    });
    let trace_spec = self.config.trace.should_record(attempt, false).then(|| TraceSpec {
      key: test_id.execution_key(),
      title: test_id.full_name(),
      // The stream is named after the test, in this worker's artifacts
      // directory: that is the whole contract a viewer following a
      // running test relies on — it asks for `<testId>.json` there.
      name: test_id.stable_id(self.config.name.as_deref().unwrap_or_default()),
      traces_dir: crate::artifacts::traces_dir(&self.config.output_dir, self.id as usize),
      live: self.live_traces,
      capture: self.config.browser.use_options.trace.clone().unwrap_or_default(),
      composite: Arc::clone(&trace_composite),
    });
    let resources = Arc::new(TestBrowserResources::new(
      Arc::clone(browser),
      build_effective_context_config(&self.config, test.use_options.as_ref()),
      test_info.output_dir.clone(),
      trace_spec,
      Arc::clone(&self.pool),
      test.fixture_requests.iter().any(|f| f == "page"),
      self.heal_hook.clone(),
      self.config.resolved_mocks(),
    ));
    let test_pool = custom_pool.child_with_defs(build_test_fixture_defs(&resources), FixtureScope::Test);
    test_pool.inject("test_info", Arc::clone(&test_info));
    let modifiers = Arc::new(crate::TestModifiers::default());
    modifiers.timeout_updates.send_replace(timeout);
    test_pool.inject("__test_modifiers", Arc::clone(&modifiers));
    AttemptRun {
      call_owner: Arc::from(test_info.call_owner()),
      test_info,
      resources,
      test_pool,
      modifiers,
      trace_composite,
    }
  }

  /// One attempt of the test, from fixture setup to the outcome, whether it
  /// should be retried, and whether its host gave up on the worker.
  async fn run_attempt(
    &self,
    browser: &Arc<crate::runner::BrowserHandle>,
    worker_pool: &FixturePool,
    assignment: &TestAssignment,
  ) -> (TestOutcome, bool, bool) {
    let test = &assignment.test;
    let test_id = &test.id;
    let attempt = assignment.attempt;
    let start = Instant::now();
    let started_at = SystemTime::now();
    let timeout = self.timeout_for(test);
    let run = self.prepare_attempt(browser, worker_pool, test, attempt, timeout, start);

    let setup = match Box::pin(self.set_up_attempt(&run, test, attempt, &assignment.scope)).await {
      Ok(setup) => setup,
      Err(e) => {
        let (outcome, should_retry) = self
          .handle_setup_failure(&run, test, attempt, timeout, start, started_at, &e)
          .await;
        return (outcome, should_retry, run.test_info.progress.retires_worker());
      },
    };
    let AttemptSetup {
      budget,
      budget_started,
      before_body,
      hooks_due,
      page_for_artifacts,
      video_handle,
      api_steps: _api_steps,
    } = setup;

    let debug_hook = crate::debug::debug_hook();
    if let Some(hook) = &debug_hook {
      Self::debug_before_body(hook, browser, &run.resources, test_id).await;
    }

    let (ended, cut_while) = match before_body {
      BeforeBody::Ready => {
        // Soft assertions raised anywhere in the body land on this test's
        // own collector and fail it at the end, instead of stopping here.
        let body = run.in_test_scope(run_caught((test.test_fn)(run.test_pool.clone())));
        (self.within(&run, budget, body).await, None)
      },
      BeforeBody::Failed(err) => (Ok(Err(err)), None),
      BeforeBody::Cut(cut, phase) => (Err(cut), Some(phase)),
    };
    let timeout_dur = *run.modifiers.timeout_updates.borrow();
    // Read before teardown: closing the context fails the stuck call, which
    // then finishes and leaves the registry.
    let interrupted = if ended.is_err() {
      ferridriver::trace::pending_calls(&run.call_owner, budget_started + timeout_dur)
    } else {
      Vec::new()
    };
    ferridriver::trace::forget_pending_calls(&run.call_owner);
    run.record_ended(&ended);

    if let Some(hook) = &debug_hook {
      Self::debug_after_failure(hook, browser, &run.resources, test_id, &ended, timeout_dur).await;
    }

    let mut teardown = run
      .tear_down_hooks_and_fixtures(&self.config, hooks_due.then_some(&assignment.scope), timeout_dur)
      .await;

    // Release the debugger's hold before the artifacts are collected: the
    // session it published points at this test's context, and the next
    // test must not inherit either it or the gate it armed.
    if let Some(hook) = &debug_hook {
      hook.test_finished().await;
    }

    let page_for_artifacts = resolve_artifact_page(page_for_artifacts, &run).await;
    let test_failed = !matches!(ended, Ok(Ok(()))) || teardown.failed();
    let ended = AttemptEnd {
      attempt,
      test_failed,
      ended,
      timeout_dur,
      cut_while,
    };
    let mut stuck = None;
    let artifacts = Box::pin(self.collect_artifacts(
      &run,
      &teardown.budget,
      &mut stuck,
      page_for_artifacts.as_ref(),
      video_handle,
      &ended,
    ))
    .await;
    ferridriver::trace::forget_pending_calls(&run.call_owner);
    let exceeded = stuck.map(|phase| teardown.budget.exceeded_while(phase));
    teardown.timeouts.extend(exceeded);
    let settled = Settled {
      start,
      started_at,
      interrupted,
      artifacts,
      teardown,
    };
    let (outcome, should_retry) = Box::pin(self.settle_outcome(test, &run, ended, settled)).await;
    (outcome, should_retry, run.test_info.progress.retires_worker())
  }

  /// `phase` on the test's budget, until the run is over.
  async fn within<F: Future>(
    &self,
    run: &AttemptRun,
    budget: ferridriver::pause::BudgetStart,
    phase: F,
  ) -> Result<F::Output, Cut> {
    tokio::select! {
      biased;
      ended = ferridriver::pause::run_within_updates_from(budget, run.modifiers.timeout_updates.subscribe(), phase) => {
        ended.map_err(|ferridriver::pause::Timedout| Cut::TimedOut)
      },
      () = self.stop.interrupted() => Err(Cut::Interrupted),
    }
  }

  /// Tear down any partially initialized test-scoped fixtures and browser
  /// context when attempt setup fails (e.g. video page creation fails).
  async fn handle_setup_failure(
    &self,
    run: &AttemptRun,
    test: &crate::model::TestCase,
    attempt: u32,
    timeout: Duration,
    start: Instant,
    started_at: SystemTime,
    err: &ferridriver::FerriError,
  ) -> (TestOutcome, bool) {
    let after = run.after_budget(&self.config, timeout);
    let mut teardown_stuck = None;
    let fixture_teardown_err = after_hooks_step(
      after.start,
      &after.updates,
      &mut teardown_stuck,
      "tearing down test fixtures",
      run.test_pool.teardown_all(),
    )
    .await
    .and_then(Result::err)
    .map(TestFailure::from);
    let _ = after_hooks_step(
      after.start,
      &after.updates,
      &mut teardown_stuck,
      "closing the browser context",
      run.resources.close(),
    )
    .await;
    let failure = TestFailure::wrap("failed to create page", err);
    let mut errors = vec![failure.clone()];
    let (status, error) = with_teardown_failure(
      TestStatus::Failed,
      Some(failure),
      &mut errors,
      fixture_teardown_err,
      false,
    );
    let (status, error) = with_teardown_failure(
      status,
      error,
      &mut errors,
      teardown_stuck.map(|phase| after.exceeded_while(phase)),
      true,
    );
    let max_attempts = self.attempts_after(test, attempt, &errors);
    let outcome = TestOutcome {
      test_id: test.id.clone(),
      status,
      duration: start.elapsed(),
      attempt,
      max_attempts,
      errors,
      error,
      annotations: test.annotations.clone(),
      ..self.outcome_base(test, started_at)
    };
    (outcome, attempt < max_attempts)
  }

  /// `--debug`: the body has not started and the context is live, which is
  /// the point Playwright publishes a test from
  /// (`runAfterCreateBrowserContext`). The hook arms rather than blocks —
  /// the first API call is where the run actually stops.
  ///
  /// The context is normally created by the `page` fixture, i.e. inside
  /// the body — too late for a client to attach before the first call.
  /// Debugging is the one mode that pays for creating it up front.
  async fn debug_before_body(
    hook: &Arc<dyn crate::debug::DebugHook>,
    browser: &Arc<crate::runner::BrowserHandle>,
    resources: &Arc<TestBrowserResources>,
    test_id: &crate::model::TestId,
  ) {
    if let Err(e) = resources.context().await {
      tracing::warn!(target: "ferridriver::worker", "--debug: no context to publish: {e}");
    }
    if let Some(live) = Self::debug_test(browser, resources, test_id, None).await {
      hook.test_starting(live).await;
    }
  }

  /// Hold here, before `afterEach` and before the context closes, so
  /// whoever attaches sees the page the failure left rather than its
  /// wreckage. Only on a failure: a passing test has nothing to look at.
  async fn debug_after_failure(
    hook: &Arc<dyn crate::debug::DebugHook>,
    browser: &Arc<crate::runner::BrowserHandle>,
    resources: &Arc<TestBrowserResources>,
    test_id: &crate::model::TestId,
    ended: &Result<Result<(), TestFailure>, Cut>,
    timeout_dur: Duration,
  ) {
    let failure = match ended {
      Ok(Err(e)) => Some(e.message.clone()),
      Err(Cut::TimedOut) => Some(format!("test timed out after {}ms", timeout_dur.as_millis())),
      Ok(Ok(())) | Err(Cut::Interrupted) => None,
    };
    if let Some(error) = failure
      && let Some(live) = Self::debug_test(browser, resources, test_id, Some(error)).await
    {
      hook.test_failed(live).await;
    }
  }

  /// Set up what the attempt's body runs with: the worker-scope fixtures
  /// outside the test's budget, then on the test's budget its `auto`
  /// fixtures, its page when the video is recorded, what its host needs and
  /// its `beforeEach` hooks, outer scopes first.
  ///
  /// # Errors
  ///
  /// Returns the failure to create the page the video records, which
  /// fails the attempt.
  async fn set_up_attempt(
    &self,
    run: &AttemptRun,
    test: &crate::model::TestCase,
    attempt: u32,
    scope: &SuiteScope,
  ) -> Result<AttemptSetup, ferridriver::FerriError> {
    const FIXTURES: &str = "setting up fixtures";

    // Worker-scoped and global-scoped fixtures are set up outside the test's
    // budget, as Playwright gives them a slot of their own.
    let ready = run_caught(async {
      run
        .test_pool
        .resolve_worker_dependencies(&test.fixture_requests)
        .await
        .map_err(TestFailure::from)
    });
    let mut before = BeforeBody::Ready;
    before.then(FIXTURES, async { Ok(ready.await) }).await;

    // Test-scoped fixture setup, beforeEach and the body then spend one
    // budget, as they do in Playwright (`workerMain.ts` runs them in the
    // test's default slot).
    let budget = ferridriver::pause::BudgetStart::now();
    let budget_started = Instant::now();
    run.test_info.progress.start_phase(run.test_info.timeout);
    // Calls are filed under the test that made them, so a timeout can name
    // the one it interrupted, on whichever browser it ran.
    ferridriver::trace::track_pending_calls();
    // The same identity reports each of those calls as a `pw:api` step.
    let api_steps = crate::api_steps::observe(&run.test_info);
    if let Some(options) = &test.option_fixtures {
      before
        .then(FIXTURES, Box::pin(self.set_up_options(run, test, options, budget)))
        .await;
    }
    before
      .then(FIXTURES, Box::pin(self.within(run, budget, run.set_up_auto_fixtures())))
      .await;

    let mut page_for_artifacts = None;
    let mut video_handle = None;
    if before.is_ready() && self.config.video.mode.should_record(attempt) {
      let wants_page = test.fixture_requests.iter().any(|f| f == "page")
        || run.test_pool.requests_browser_fixture(&test.fixture_requests)
        || run.resources.current_context().await.is_some();
      if wants_page {
        match Box::pin(self.start_video(run, budget, attempt)).await {
          VideoStart::Cut(cut) => before = BeforeBody::Cut(cut, FIXTURES),
          VideoStart::Started { page, handle } => {
            page_for_artifacts = Some(page);
            video_handle = handle;
          },
          VideoStart::PageFailed(e) => return Err(e),
        }
      }
    }

    if let Some(prepare) = &test.prepare {
      let prepare = run.in_test_scope(run_caught((prepare.before_hooks)(run.test_pool.clone())));
      before.then(FIXTURES, self.within(run, budget, prepare)).await;
    }
    // A test that never got to its `beforeEach` hooks has nothing for the
    // `afterEach` ones to undo.
    let hooks_due = before.is_ready();
    before
      .then(
        "running beforeEach hooks",
        Box::pin(self.run_before_each(run, scope, budget)),
      )
      .await;
    if let Some(before_body) = test.prepare.as_ref().and_then(|prepare| prepare.before_body.as_ref()) {
      let set_up = run.in_test_scope(run_caught(before_body(run.test_pool.clone())));
      before.then(FIXTURES, self.within(run, budget, set_up)).await;
    }
    Ok(AttemptSetup {
      budget,
      budget_started,
      before_body: before,
      hooks_due,
      page_for_artifacts,
      video_handle,
      api_steps,
    })
  }

  /// Run the `beforeEach` hooks, outer scopes first, and answer the first
  /// failure. One that fails keeps none of the others from running, one that
  /// skips the test or runs the budget out does.
  async fn run_before_each(
    &self,
    run: &AttemptRun,
    scope: &SuiteScope,
    budget: ferridriver::pause::BudgetStart,
  ) -> Result<Result<(), TestFailure>, Cut> {
    let hooks: Vec<&EachHook> = scope
      .chain()
      .iter()
      .flat_map(|scope| &scope.hooks.before_each)
      .collect();
    let mut failure = None;
    for (i, hook) in hooks.iter().enumerate() {
      let step = run.hook_step(hook, "beforeEach", i, hooks.len()).await;
      let ended = self.within(run, budget, run.call_hook(hook)).await;
      if let Some(step) = step {
        step.end(match &ended {
          Ok(Ok(())) => None,
          Ok(Err(e)) => Some(e.message.clone()),
          Err(Cut::TimedOut) => {
            let limit = *run.modifiers.timeout_updates.borrow();
            Some(format!("Test timeout of {}ms exceeded.", limit.as_millis()))
          },
          Err(Cut::Interrupted) => Some("Test was interrupted.".to_string()),
        });
      }
      let error = match ended {
        Ok(Ok(())) => continue,
        Ok(Err(error)) => error,
        Err(cut) => return Err(cut),
      };
      if error.message.contains(SKIP_SENTINEL) {
        failure.get_or_insert(error);
        break;
      }
      // Recorded where the hooks after it look (`testInfo.errors`).
      run.test_info.add_error(error.clone());
      failure.get_or_insert(error);
    }
    Ok(failure.map_or(Ok(()), Err))
  }

  /// Run the test's own option fixtures and make its context from what they answer.
  async fn set_up_options(
    &self,
    run: &AttemptRun,
    test: &crate::model::TestCase,
    options: &crate::model::OptionsFn,
    budget: ferridriver::pause::BudgetStart,
  ) -> Result<Result<(), TestFailure>, Cut> {
    let set_up = async {
      let values = options(run.test_pool.clone()).await?;
      let used = crate::host::merge_use_options(test.use_options.as_ref(), Some(&values));
      run
        .resources
        .set_effective_config(build_effective_context_config(&self.config, Some(&used)));
      Ok(())
    };
    self.within(run, budget, run.in_test_scope(run_caught(set_up))).await
  }

  /// The test's timeout: its own or the config's, tripled when a `slow`
  /// annotation applies.
  fn timeout_for(&self, test: &crate::model::TestCase) -> Duration {
    let timeout = test
      .timeout
      .unwrap_or_else(|| Duration::from_millis(self.config.timeout));
    let is_slow = test.annotations.iter().any(|a| match a {
      TestAnnotation::Slow { condition: None, .. } => true,
      TestAnnotation::Slow {
        condition: Some(cond), ..
      } => evaluate_condition(cond, &self.config.browser),
      _ => false,
    });
    if is_slow { timeout * 3 } else { timeout }
  }

  /// Open the `page` for the video recording and start recording it, as
  /// the mode asks: eagerly when the recording is kept even on a pass,
  /// buffered when only a failure keeps it.
  async fn start_video(&self, run: &AttemptRun, budget: ferridriver::pause::BudgetStart, attempt: u32) -> VideoStart {
    let opened = run.test_pool.get::<ferridriver::Page>("page");
    let page = match self.within(run, budget, opened).await {
      Err(cut) => return VideoStart::Cut(cut),
      Ok(Err(e)) => return VideoStart::PageFailed(e),
      Ok(Ok(page)) => Arc::unwrap_or_clone(page),
    };
    let test_info = &run.test_info;
    let _ = std::fs::create_dir_all(&test_info.output_dir);
    let (video_width, video_height) = self
      .config
      .video
      .frame_size(page.viewport_size().map(|size| (size.width, size.height)));
    let started = if self.config.video.mode.records_eagerly(attempt) {
      ferridriver::video::start_recording(&page, video_file(test_info, attempt), video_width, video_height, 80)
        .await
        .map(VideoHandle::Eager)
    } else {
      ferridriver::video::start_buffered_recording(&page, video_width, video_height, 80)
        .await
        .map(VideoHandle::Buffered)
    };
    let handle = match started {
      Ok(handle) => Some(handle),
      Err(e) => {
        tracing::warn!(target: "ferridriver::worker", "video start failed: {e}");
        None
      },
    };
    VideoStart::Started { page, handle }
  }

  /// Capture what the attempt leaves behind on the after-hooks budget:
  /// the failure screenshot, the video, the trace (with the failure and
  /// the screenshot recorded into it) and the page snapshot, then close
  /// the context.
  async fn collect_artifacts(
    &self,
    run: &AttemptRun,
    after: &AfterBudget,
    teardown_stuck: &mut Option<&'static str>,
    page: Option<&ferridriver::Page>,
    video_handle: Option<VideoHandle>,
    ended: &AttemptEnd,
  ) -> Artifacts {
    let screenshot = match page {
      Some(page)
        if self
          .config
          .screenshot
          .mode
          .should_capture(ended.test_failed, ended.attempt) =>
      {
        after_hooks_step(
          after.start,
          &after.updates,
          teardown_stuck,
          if ended.test_failed {
            "capturing the failure screenshot"
          } else {
            "capturing screenshot"
          },
          capture_screenshot(page, &self.config.screenshot),
        )
        .await
        .flatten()
      },
      _ => None,
    };
    let video = Box::pin(stop_video(video_handle, &run.test_info, ended));
    let video_path = after_hooks_step(after.start, &after.updates, teardown_stuck, "saving the video", video)
      .await
      .flatten();
    record_failure_in_trace(run, ended, screenshot.as_deref());
    let trace_path = Box::pin(self.stop_trace(run, after, teardown_stuck, ended)).await;
    // Playwright's `_takePageSnapshot`: an `expect` failure brings the
    // tree it judged; any other failure gets the page as it was left.
    let page_snapshot = if wants_page_snapshot(&ended.ended, &run.test_info) && teardown_stuck.is_none() {
      Box::pin(after_hooks_step(
        after.start,
        &after.updates,
        teardown_stuck,
        "capturing the page snapshot",
        take_page_snapshot(run.resources.current_context().await),
      ))
      .await
      .flatten()
    } else {
      None
    };
    // Out of budget, the context is left to the browser's own shutdown:
    // closing it is the step most likely to wait on whatever wedged.
    Box::pin(after_hooks_step(
      after.start,
      &after.updates,
      teardown_stuck,
      "closing the browser context",
      run.resources.close(),
    ))
    .await;
    Artifacts {
      screenshot,
      video_path,
      trace_path,
      page_snapshot,
    }
  }

  /// Stop the per-test trace while the context is still alive: export
  /// to disk when the mode retains it, discard otherwise. Retention
  /// keys off the RAW body result (same signal as screenshot-on-failure
  /// and buffered video): an expected-failure test that fails as
  /// expected still retains its trace under retain-on-failure — the
  /// trace shows the deliberate failure.
  async fn stop_trace(
    &self,
    run: &AttemptRun,
    after: &AfterBudget,
    teardown_stuck: &mut Option<&'static str>,
    ended: &AttemptEnd,
  ) -> Option<std::path::PathBuf> {
    let test_info = &run.test_info;
    let started = run
      .trace_composite
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .take()
      .is_some();
    // Stop the UI live-trace poller from exporting a recorder that is
    // about to be torn down (the finished zip takes over at finish).
    if started {
      crate::ui_server::unregister_live_trace(&test_info.test_id.execution_key());
    }
    let ctx = match (started, run.resources.current_context().await) {
      (true, Some(ctx)) if teardown_stuck.is_none() => ctx,
      _ => return None,
    };
    let path = self
      .config
      .trace
      .should_write(ended.attempt, ended.test_failed)
      .then(|| {
        let _ = std::fs::create_dir_all(&test_info.output_dir);
        test_info.output_dir.join(format!(
          "{}-attempt{}.trace.zip",
          sanitize_filename(&test_info.test_id.name),
          ended.attempt
        ))
      });
    let tracing = ctx.tracing();
    let stop = std::future::IntoFuture::into_future(
      tracing
        .stop()
        .options(ferridriver::trace::TracingStopOptions { path: path.clone() }),
    );
    match Box::pin(after_hooks_step(
      after.start,
      &after.updates,
      teardown_stuck,
      "saving the trace",
      stop,
    ))
    .await
    {
      Some(Ok(())) => {
        if let Some(path) = &path {
          redact_trace(&self.config.secrets, path);
        }
        path
      },
      Some(Err(e)) => {
        tracing::warn!(target: "ferridriver::worker", "trace stop failed: {e}");
        None
      },
      None => None,
    }
  }

  /// The attempt's outcome from what it ended with and what it left, and
  /// whether to retry it.
  async fn settle_outcome(
    &self,
    test: &crate::model::TestCase,
    run: &AttemptRun,
    ended: AttemptEnd,
    settled: Settled,
  ) -> (TestOutcome, bool) {
    let test_info = &run.test_info;
    let test_id = &test.id;
    let AttemptEnd {
      attempt,
      test_failed,
      ended,
      timeout_dur,
      cut_while,
    } = ended;
    let Settled {
      start,
      started_at,
      interrupted,
      artifacts,
      teardown,
    } = settled;
    let Artifacts {
      screenshot,
      video_path,
      trace_path,
      page_snapshot,
    } = artifacts;
    let duration = start.elapsed();

    let attachments = failure_attachments(test_info, attempt, test_failed, screenshot.as_deref(), trace_path);

    let raw = raw_result(
      ended,
      screenshot,
      timeout_dur,
      cut_while,
      &describe_pending_calls(&interrupted, &test_info.config_dir),
    );
    let (raw_status, raw_error) = match raw {
      RawResult::Ended(status, error) => (status, error),
      RawResult::SkippedAtRuntime => {
        return self
          .settle_skipped(test, run, attempt, teardown, start, started_at)
          .await;
      },
    };

    let expected_status = self.effective_expected_status(test, run).await;

    // Soft assertions are part of WHAT HAPPENED, so they settle before
    // `test.fail()` is consulted: a test that only failed softly did
    // fail, and `test.fail()` must be able to expect that.
    let soft_errors = test_info.drain_soft_errors();
    let error_context = write_error_context(
      test_info,
      attempt,
      raw_error.iter().chain(&soft_errors).collect::<Vec<_>>().as_slice(),
      page_snapshot.as_deref(),
      &ferridriver_trace::redact::Redactor::new(self.config.secrets.iter().cloned()),
    );
    let (status, error) = judge(raw_status, raw_error, &soft_errors, expected_status);

    let mut recorded = self
      .take_recorded(test_info, attachments, video_path.as_deref(), test_failed, attempt)
      .await;
    recorded.attachments.extend(error_context);

    // Merge compile-time annotations with runtime annotations.
    let mut annotations = test.annotations.clone();
    annotations.extend(test_info.get_annotations().await);

    // What the test printed belongs to the test, not to the process:
    // reporters, the HTML report and the UI's terminal read it here.
    let output = test_info
      .output
      .lock()
      .map_or_default(|mut held| std::mem::take(&mut *held));

    // `errors` leads with the hard failure (and any additional flattened
    // errors recorded on `TestInfo`, e.g. from `AggregateError` or `afterEach`),
    // then the soft assertions the test collected: reporters that show every
    // error read it, and `error` stays the first for the ones that show one.
    let mut errors = collect_attempt_errors(error.as_ref(), test_info.drain_errors(), soft_errors);
    let (status, error) = teardown.settle(status, error, &mut errors);
    let (max_attempts, should_retry) = if outcome_kind(&[status], expected_status) != TestOutcomeKind::Unexpected {
      (self.attempts_after(test, attempt, &errors), false)
    } else if status == TestStatus::Interrupted {
      (attempt, false)
    } else {
      self.retry_after(test, run, attempt, &errors)
    };
    let outcome = TestOutcome {
      test_id: test_id.clone(),
      status,
      duration,
      attempt,
      max_attempts,
      error,
      errors,
      attachments: recorded.attachments,
      snapshots: recorded.snapshots,
      steps: recorded.steps,
      stdout: output.stdout,
      stderr: output.stderr,
      annotations,
      // The effective expectation, not the declared one: `test.fail()`
      // called inside the body arms after the base was built.
      expected_status,
      ..self.outcome_base(test, started_at)
    };
    (outcome, should_retry)
  }

  /// The outcome of a test that skipped itself, unless what it left behind
  /// failed to go.
  async fn settle_skipped(
    &self,
    test: &crate::model::TestCase,
    run: &AttemptRun,
    attempt: u32,
    teardown: Teardown,
    start: Instant,
    started_at: SystemTime,
  ) -> (TestOutcome, bool) {
    let mut annotations = test.annotations.clone();
    annotations.extend(run.test_info.get_annotations().await);
    let mut errors = run.test_info.drain_errors();
    let (status, error) = teardown.settle(TestStatus::Skipped, None, &mut errors);
    let (max_attempts, should_retry) = if status == TestStatus::Skipped {
      (attempt, false)
    } else {
      self.retry_after(test, run, attempt, &errors)
    };
    let failed = status != TestStatus::Skipped;
    let recorded = self
      .take_recorded(&run.test_info, Vec::new(), None, failed, attempt)
      .await;
    let outcome = TestOutcome {
      test_id: test.id.clone(),
      status,
      duration: start.elapsed(),
      attempt,
      max_attempts,
      error,
      errors,
      attachments: recorded.attachments,
      snapshots: recorded.snapshots,
      steps: recorded.steps,
      annotations,
      ..self.outcome_base(test, started_at)
    };
    (outcome, should_retry)
  }

  /// The attempts a test that failed gets, and whether another one follows.
  /// A failure no retry can fix has had its last, which is what a reporter
  /// goes by to tell a failure from a retry.
  fn retry_after(
    &self,
    test: &crate::model::TestCase,
    run: &AttemptRun,
    attempt: u32,
    errors: &[TestFailure],
  ) -> (u32, bool) {
    if run.test_info.non_retriable.load(std::sync::atomic::Ordering::Relaxed) {
      return (attempt, false);
    }
    let max_attempts = self.attempts_after(test, attempt, errors);
    (max_attempts, attempt < max_attempts)
  }

  fn retries_of<'a>(&'a self, test: &'a crate::model::TestCase) -> &'a crate::config::Retries {
    test.retries.as_ref().unwrap_or(&self.config.retries)
  }

  /// How many attempts `test` gets now that `attempt` ended with `errors`.
  fn attempts_after(&self, test: &crate::model::TestCase, attempt: u32, errors: &[TestFailure]) -> u32 {
    let messages: Vec<&str> = errors.iter().map(|error| error.message.as_str()).collect();
    (crate::retries::granted(self.retries_of(test), &messages) + 1).max(attempt)
  }

  /// The expectation the attempt is judged against: the declared one, a
  /// `fail` annotation that applies, or `test.fail()` called at runtime.
  async fn effective_expected_status(&self, test: &crate::model::TestCase, run: &AttemptRun) -> ExpectedStatus {
    let mut expected_status = expected_status_for(test, &self.config.browser);
    // Read runtime modifiers set by test body (via NAPI TestInfo.skip/fail/slow/setTimeout).
    // These are injected into the fixture pool by the NAPI test_fn closure.
    if let Ok(modifiers) = run.test_pool.get::<crate::TestModifiers>("__test_modifiers").await {
      if modifiers.expected_failure.load(std::sync::atomic::Ordering::Relaxed) {
        expected_status = ExpectedStatus::Fail;
      }
      // timeout_override: already elapsed for this attempt, but log for debugging.
      if let Ok(guard) = modifiers.timeout_override.lock()
        && let Some(ms) = *guard
      {
        tracing::debug!(target: "ferridriver::worker", "test.setTimeout({ms}ms) called at runtime");
      }
    }
    expected_status
  }

  /// Take what the test recorded on its `TestInfo`: its steps, its
  /// attachments after `attachments`, its snapshots, and the video when
  /// the mode keeps it.
  async fn take_recorded(
    &self,
    test_info: &TestInfo,
    mut attachments: Vec<Attachment>,
    video_path: Option<&std::path::Path>,
    test_failed: bool,
    attempt: u32,
  ) -> Recorded {
    // A browser call a timeout cut short never reports its own end.
    test_info.close_open_steps("step never completed (test aborted)");
    // Collect tracked test steps and attachments.
    let steps = crate::model::nest_steps(
      test_info
        .steps
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone(),
    );
    let info_attachments = test_info.attachments.lock().await.clone();
    attachments.extend(info_attachments);
    attachments.extend(
      test_info
        .snapshot_attachments
        .lock()
        .map_or_default(|mut held| std::mem::take(&mut *held)),
    );
    let snapshots = test_info
      .snapshots
      .lock()
      .map_or_default(|mut held| std::mem::take(&mut *held));

    // Attach or clean up video recording.
    // For buffered mode, video_path is only Some when the test failed (already filtered).
    // For eager mode, we keep or delete based on the mode.
    if let Some(path) = video_path {
      // The buffered path only produced a file when the mode's retain
      // rule already said yes, so asking again is the same answer.
      let keep = self.config.video.mode.should_retain(test_failed, attempt);
      if keep && path.exists() {
        attachments.push(Attachment {
          name: "video".into(),
          content_type: ferridriver::video::video_content_type_of(path).into(),
          body: AttachmentBody::Path(path.to_path_buf()),
          step_id: None,
        });
      } else {
        let _ = std::fs::remove_file(path);
      }
    }
    Recorded {
      steps,
      attachments,
      snapshots,
    }
  }
}

/// Everything one attempt of a test runs against.
struct AttemptRun {
  test_info: Arc<TestInfo>,
  resources: Arc<TestBrowserResources>,
  test_pool: FixturePool,
  modifiers: Arc<crate::TestModifiers>,
  /// The identity the attempt's browser calls are filed under.
  call_owner: Arc<str>,
  trace_composite: Arc<std::sync::Mutex<Option<String>>>,
}

impl AttemptRun {
  /// `fut` as the test's own code runs: its calls filed under the test,
  /// its soft assertions collected on it, and its [`TestInfo`] bound to
  /// the task-local step context.
  fn in_test_scope<F: std::future::Future>(&self, fut: F) -> impl std::future::Future<Output = F::Output> {
    crate::with_current_test_info(
      Arc::clone(&self.test_info),
      ferridriver::trace::with_call_owner(
        Arc::clone(&self.call_owner),
        ferridriver_expect::with_sink(
          Arc::clone(&self.test_info) as Arc<dyn ferridriver_expect::SoftSink>,
          fut,
        ),
      ),
    )
  }

  /// Playwright `auto: true` fixtures resolve regardless of whether the
  /// test body destructured them. Walk the full def graph for `Test` scope
  /// and pre-resolve, catching panics cleanly.
  fn set_up_auto_fixtures(&self) -> impl Future<Output = Result<(), TestFailure>> {
    self.in_test_scope(run_caught(async {
      for name in self.test_pool.auto_fixture_names_for(FixtureScope::Test) {
        self.test_pool.resolve(&name).await.map_err(TestFailure::from)?;
      }
      Ok(())
    }))
  }

  fn call_hook(&self, hook: &EachHook) -> impl Future<Output = Result<(), TestFailure>> {
    self.in_test_scope(run_caught((hook.call)(
      self.test_pool.clone(),
      Arc::clone(&self.test_info),
    )))
  }

  /// The step a hook is reported as, unless it reports itself.
  async fn hook_step(
    &self,
    hook: &EachHook,
    kind: &str,
    index: usize,
    count: usize,
  ) -> Option<crate::model::StepHandle> {
    if !hook.reported {
      return None;
    }
    let title = hook_title(kind, index, count);
    Some(self.test_info.begin_step(&title, StepCategory::Hook).await)
  }

  /// Tell the hooks that run from here on how the test ended.
  fn record_ended(&self, ended: &Result<Result<(), TestFailure>, Cut>) {
    let status = match ended {
      Err(Cut::TimedOut) => TestStatus::TimedOut,
      Err(Cut::Interrupted) => TestStatus::Interrupted,
      Ok(Err(e)) if e.message.contains(SKIP_SENTINEL) => TestStatus::Skipped,
      Ok(Err(_)) => TestStatus::Failed,
      Ok(Ok(())) if self.test_info.has_soft_errors() => TestStatus::Failed,
      Ok(Ok(())) => TestStatus::Passed,
    };
    self.test_info.progress.set_status(status);
  }

  /// Run the `afterEach` hooks, inner scopes first, then tear down the
  /// test's fixtures in the reverse of the order they were set up. A hook
  /// or fixture that fails does not keep the rest from running. One that
  /// never ends uses up the budget it shares, and what is left runs on
  /// another, as Playwright's worker cleanup does.
  async fn tear_down_hooks_and_fixtures(
    &self,
    config: &TestConfig,
    hooks_of: Option<&Arc<SuiteScope>>,
    test_timeout: Duration,
  ) -> Teardown {
    let mut teardown = Teardown {
      budget: self.after_budget(config, test_timeout),
      hook_failed: false,
      errors: Vec::new(),
      timeouts: Vec::new(),
    };
    let mut chain = hooks_of.map_or_default(|scope| scope.chain());
    chain.reverse();
    let hooks: Vec<&EachHook> = chain.iter().flat_map(|scope| &scope.hooks.after_each).collect();
    for (i, hook) in hooks.iter().enumerate() {
      let step = self.hook_step(hook, "afterEach", i, hooks.len()).await;
      let budget = &teardown.budget;
      let ended =
        ferridriver::pause::run_within_updates_from(budget.start, budget.updates.clone(), self.call_hook(hook)).await;
      let Ok(result) = ended else {
        let message = format!("afterEach timeout of {}ms exceeded.", budget.limit.as_millis());
        tracing::warn!(target: "ferridriver::worker", "{message}");
        if let Some(step) = step {
          step.end(Some(message));
        }
        teardown.timeouts.push(budget.exceeded_while("running afterEach hooks"));
        teardown.budget = self.after_budget(config, test_timeout);
        break;
      };
      if let Some(step) = step {
        step.end(result.as_ref().err().map(|e| e.message.clone()));
      }
      if let Err(e) = result {
        tracing::warn!(target: "ferridriver::worker", "afterEach error: {e}");
        // Recorded where the hooks after it look (`testInfo.errors`).
        self.test_info.add_error(e);
        teardown.hook_failed = true;
        if self.test_info.progress.status() != Some(TestStatus::TimedOut) {
          self.test_info.progress.set_status(TestStatus::Failed);
        }
      }
    }

    let budgets = if teardown.timeouts.is_empty() { 2 } else { 1 };
    for _ in 0..budgets {
      let mut stuck = None;
      let torn_down = after_hooks_step(
        teardown.budget.start,
        &teardown.budget.updates,
        &mut stuck,
        "tearing down test fixtures",
        self.test_pool.teardown_all(),
      )
      .await;
      if let Some(ended) = torn_down {
        teardown.errors.extend(ended.err().map(TestFailure::from));
        break;
      }
      teardown
        .timeouts
        .extend(stuck.map(|phase| teardown.budget.exceeded_while(phase)));
      self.test_pool.abandon_teardown();
      teardown.budget = self.after_budget(config, test_timeout);
    }
    teardown
  }

  fn after_budget(&self, config: &TestConfig, test_timeout: Duration) -> AfterBudget {
    let budget = AfterBudget::new(config, test_timeout);
    self.test_info.progress.start_phase(budget.limit);
    budget
  }
}

/// How the attempt's cleanup went.
struct Teardown {
  /// What the rest of the cleanup runs on.
  budget: AfterBudget,
  /// An `afterEach` hook failed; its error is among the test's own.
  hook_failed: bool,
  /// What the test's fixtures failed to tear down with.
  errors: Vec<TestFailure>,
  /// The budgets that ran out.
  timeouts: Vec<TestFailure>,
}

impl Teardown {
  fn failed(&self) -> bool {
    self.hook_failed || !self.errors.is_empty() || !self.timeouts.is_empty()
  }

  /// Put what went wrong here onto the attempt's status and errors.
  fn settle(
    self,
    mut status: TestStatus,
    mut error: Option<TestFailure>,
    errors: &mut Vec<TestFailure>,
  ) -> (TestStatus, Option<TestFailure>) {
    if self.hook_failed && matches!(status, TestStatus::Passed | TestStatus::Skipped) {
      status = TestStatus::Failed;
      error = errors.first().cloned();
    }
    for failure in self.errors {
      (status, error) = with_teardown_failure(status, error, errors, Some(failure), false);
    }
    for failure in self.timeouts {
      (status, error) = with_teardown_failure(status, error, errors, Some(failure), true);
    }
    (status, error)
  }
}

/// Find the page to capture failure artifacts from: the video page if opened,
/// else the cached `page` fixture, else the first page discovered on the
/// active context.
async fn resolve_artifact_page(existing: Option<ferridriver::Page>, run: &AttemptRun) -> Option<ferridriver::Page> {
  if existing.is_some() {
    return existing;
  }
  if let Some(page) = run.test_pool.try_get_cached::<ferridriver::Page>("page") {
    return Some(Arc::unwrap_or_clone(page));
  }
  run
    .resources
    .current_context()
    .await?
    .discover_pages()
    .await
    .ok()
    .and_then(|pages| pages.into_iter().next())
}

/// After hooks get a budget of their own, the larger of the configured
/// and the test's timeout (Playwright's `calculateMaxTimeout`), so a test
/// that timed out still cleans up and a hung hook still ends. Artifact
/// capture and context teardown spend the same budget, as Playwright's
/// fixture teardown shares the after-hooks slot, so a page that wedged
/// the test cannot wedge the run.
struct AfterBudget {
  limit: Duration,
  start: ferridriver::pause::BudgetStart,
  updates: tokio::sync::watch::Receiver<Duration>,
  /// Held so `updates` stays open: a closed channel would end the budget.
  _limit: tokio::sync::watch::Sender<Duration>,
}

impl AfterBudget {
  fn new(config: &TestConfig, test_timeout: Duration) -> Self {
    let configured = Duration::from_millis(config.timeout);
    let limit = if configured.is_zero() || test_timeout.is_zero() {
      Duration::ZERO
    } else {
      configured.max(test_timeout)
    };
    let (sender, updates) = tokio::sync::watch::channel(limit);
    Self {
      limit,
      start: ferridriver::pause::BudgetStart::now(),
      updates,
      _limit: sender,
    }
  }

  /// The failure of a teardown that ran this budget out in `phase`.
  fn exceeded_while(&self, phase: &str) -> TestFailure {
    TestFailure {
      message: format!(
        "Tearing down the test exceeded the after-hooks timeout of {}ms while {phase}.",
        self.limit.as_millis()
      ),
      stack: None,
      diff: None,
      screenshot: None,
      error_context: None,
    }
  }
}

/// How far an attempt got before its body.
enum BeforeBody {
  Ready,
  Failed(TestFailure),
  /// Cut short in this phase.
  Cut(Cut, &'static str),
}

impl BeforeBody {
  fn is_ready(&self) -> bool {
    matches!(self, Self::Ready)
  }

  /// Go through `phase` unless an earlier one already ended the attempt.
  async fn then(&mut self, name: &'static str, phase: impl Future<Output = Result<Result<(), TestFailure>, Cut>>) {
    if !self.is_ready() {
      return;
    }
    match phase.await {
      Ok(Ok(())) => {},
      Ok(Err(failure)) => *self = Self::Failed(failure),
      Err(cut) => *self = Self::Cut(cut, name),
    }
  }
}

/// What [`Worker::set_up_attempt`] leaves for the body.
struct AttemptSetup {
  budget: ferridriver::pause::BudgetStart,
  budget_started: Instant,
  before_body: BeforeBody,
  /// Whether the `afterEach` hooks run.
  hooks_due: bool,
  page_for_artifacts: Option<ferridriver::Page>,
  video_handle: Option<VideoHandle>,
  /// Reports the attempt's browser calls as `pw:api` steps until dropped.
  api_steps: ferridriver::trace::OwnerObserverGuard,
}

/// How the attempt's hooks and body ended.
struct AttemptEnd {
  attempt: u32,
  /// The raw body result failed, whatever `test.fail()` expects.
  test_failed: bool,
  ended: Result<Result<(), TestFailure>, Cut>,
  /// The test's timeout as it stood at the end, `test.setTimeout` included.
  timeout_dur: Duration,
  /// The phase the attempt was cut short in, when that was before the body.
  cut_while: Option<&'static str>,
}

/// What the attempt left once torn down.
struct Settled {
  start: Instant,
  started_at: SystemTime,
  /// The browser calls a timeout interrupted.
  interrupted: Vec<ferridriver::trace::PendingCall>,
  artifacts: Artifacts,
  teardown: Teardown,
}

/// What a worker's groups share.
struct GroupRun<'a> {
  browser: &'a Arc<crate::runner::BrowserHandle>,
  worker_pool: FixturePool,
  active: ActiveScopes,
  queue: &'a crate::dispatcher::WorkQueue,
  result_tx: &'a mpsc::Sender<WorkerTestResult>,
  stop_flag: &'a std::sync::atomic::AtomicBool,
  /// What failed to tear down so far.
  errors: Vec<String>,
}

/// What a test recorded on its `TestInfo` while it ran.
struct Recorded {
  steps: Vec<crate::model::TestStep>,
  attachments: Vec<Attachment>,
  snapshots: Vec<crate::snapshot_record::SnapshotComparison>,
}

/// What [`Worker::collect_artifacts`] captured.
struct Artifacts {
  screenshot: Option<Vec<u8>>,
  video_path: Option<std::path::PathBuf>,
  trace_path: Option<std::path::PathBuf>,
  page_snapshot: Option<String>,
}

enum VideoHandle {
  Eager(ferridriver::video::VideoRecordingHandle),
  Buffered(ferridriver::video::BufferedRecordingHandle),
}

enum VideoStart {
  /// Opening the page did not come to its end.
  Cut(Cut),
  /// The page could not be created, which fails the attempt.
  PageFailed(ferridriver::FerriError),
  /// The page is open; the recording when it could be started.
  Started {
    page: ferridriver::Page,
    handle: Option<VideoHandle>,
  },
}

/// Combine the primary attempt error, any additional hard errors recorded on
/// `TestInfo` (such as flattened `AggregateError` sub-errors or `afterEach`
/// failures, deduplicating at most the single primary message), and soft
/// assertion errors into `TestOutcome.errors`.
fn collect_attempt_errors(
  primary: Option<&TestFailure>,
  recorded_errors: Vec<TestFailure>,
  soft_errors: Vec<TestFailure>,
) -> Vec<TestFailure> {
  let mut errors: Vec<TestFailure> = Vec::new();
  if let Some(first) = primary {
    errors.push(first.clone());
    let mut skipped_primary = false;
    for extra in recorded_errors {
      if !skipped_primary && extra.message == first.message {
        skipped_primary = true;
        continue;
      }
      errors.push(extra);
    }
  } else {
    errors.extend(recorded_errors);
  }
  errors.extend(soft_errors);
  errors
}

/// `beforeEach`, or `beforeEach [1]` when the suite has several.
fn hook_title(kind: &str, index: usize, count: usize) -> String {
  if count == 1 {
    kind.to_string()
  } else {
    format!("{kind} [{index}]")
  }
}

/// Whether a `skip` or `fixme` annotation applies to this run.
pub(crate) fn should_skip(test: &crate::model::TestCase, browser_config: &crate::config::BrowserConfig) -> bool {
  test.annotations.iter().any(|a| match a {
    TestAnnotation::Skip { condition: None, .. } | TestAnnotation::Fixme { condition: None, .. } => true,
    TestAnnotation::Skip {
      condition: Some(cond), ..
    }
    | TestAnnotation::Fixme {
      condition: Some(cond), ..
    } => evaluate_condition(cond, browser_config),
    _ => false,
  })
}

/// The declared expectation, turned to failure by a `fail` annotation
/// whose condition holds.
fn expected_status_for(test: &crate::model::TestCase, browser_config: &crate::config::BrowserConfig) -> ExpectedStatus {
  let fails = test.annotations.iter().any(|a| match a {
    TestAnnotation::Fail { condition: None, .. } => true,
    TestAnnotation::Fail {
      condition: Some(cond), ..
    } => evaluate_condition(cond, browser_config),
    _ => false,
  });
  if fails {
    ExpectedStatus::Fail
  } else {
    test.expected_status
  }
}

/// Default maximum number of concurrently retained active suites on a
/// [`WarmWorker`] before evicting and tearing down the oldest suite.
pub const MAX_WARM_ACTIVE_SUITES: usize = 64;

/// Long-lived standby worker holding a warm [`crate::runner::BrowserHandle`],
/// worker-scoped [`FixturePool`], and persistent suite state (`beforeAll`)
/// across individual hot-dispatched tests.
///
/// Designed for orchestrators that pre-boot a
/// pool of browser workers and dispatch individual test specifications via
/// [`Self::run_test`] with sub-100ms context-creation overhead, tearing down
/// the worker and browser only when [`Self::shutdown`] is called.
pub struct WarmWorker {
  worker: Worker,
  browser_handle: Arc<crate::runner::BrowserHandle>,
  root_fixture_pool: FixturePool,
  worker_fixture_pool: FixturePool,
  active: ActiveScopes,
  /// The suites dispatched to it and not finished, oldest first.
  suites: std::collections::VecDeque<Arc<SuiteScope>>,
  max_active_suites: usize,
  owns_global_pool: bool,
  dispatched: u64,
}

impl WarmWorker {
  /// Construct a new standby [`WarmWorker`] backed by `worker`,
  /// `browser_handle`, and `root_fixture_pool`.
  ///
  /// The browser is launched lazily on first test access unless
  /// [`Self::warm_browser`] is awaited ahead of time.
  #[must_use]
  pub fn new(
    worker: Worker,
    browser_handle: Arc<crate::runner::BrowserHandle>,
    root_fixture_pool: FixturePool,
  ) -> Self {
    if let Some(event_bus) = &worker.event_bus {
      event_bus.emit(ReporterEvent::WorkerStarted { worker_id: worker.id });
    }
    let worker_defs = Worker::worker_fixture_defs(&browser_handle);
    let worker_fixture_pool = root_fixture_pool.child_with_defs(worker_defs, FixtureScope::Worker);
    Self {
      worker,
      browser_handle,
      root_fixture_pool,
      worker_fixture_pool,
      active: ActiveScopes::default(),
      suites: std::collections::VecDeque::new(),
      max_active_suites: MAX_WARM_ACTIVE_SUITES,
      owns_global_pool: false,
      dispatched: 0,
    }
  }

  /// Run the tests from here on under `config`. The browser stays as it was
  /// launched.
  pub fn set_config(&mut self, config: Arc<TestConfig>) {
    self.worker.config = config;
  }

  /// Mark whether this [`WarmWorker`] owns its `root_fixture_pool` (including
  /// `FixtureScope::Global` fixtures) and should tear it down on
  /// [`Self::shutdown`].
  #[must_use]
  pub const fn with_owned_global_pool(mut self, owns_global_pool: bool) -> Self {
    self.owns_global_pool = owns_global_pool;
    self
  }

  /// Override the maximum number of active suites retained before evicting and
  /// tearing down the oldest suite (minimum 1; default [`MAX_WARM_ACTIVE_SUITES`]).
  #[must_use]
  pub fn with_max_active_suites(mut self, max_active_suites: usize) -> Self {
    self.max_active_suites = max_active_suites.max(1);
    self
  }

  /// Number of currently active (not yet finished/evicted) suites retained on
  /// this warm worker.
  #[must_use]
  pub fn active_suite_count(&self) -> usize {
    self.suites.len()
  }

  /// Borrow the underlying [`Worker`].
  #[must_use]
  pub fn worker(&self) -> &Worker {
    &self.worker
  }

  /// Borrow the underlying warm [`crate::runner::BrowserHandle`].
  #[must_use]
  pub fn browser_handle(&self) -> &Arc<crate::runner::BrowserHandle> {
    &self.browser_handle
  }

  /// Number of individual tests dispatched through this warm worker so far.
  #[must_use]
  pub const fn dispatched_count(&self) -> u64 {
    self.dispatched
  }

  /// Eagerly launch (or return the already-running) browser process so the
  /// first [`Self::run_test`] call pays zero launch latency.
  ///
  /// # Errors
  ///
  /// Returns an error if the browser cannot be launched or connected.
  pub async fn warm_browser(&self) -> ferridriver::Result<Arc<ferridriver::Browser>> {
    self.browser_handle.get().await
  }

  /// Finish a single suite immediately: run its `afterAll` hooks (when
  /// `beforeAll` ran), tear down its suite fixture pool, and remove it from
  /// `active_suites`. No-op (`Ok(())`) if `suite_key` is not active.
  ///
  /// # Errors
  ///
  /// Returns any `afterAll` or suite fixture teardown errors joined.
  pub async fn finish_suite(&mut self, suite_key: &str) -> ferridriver::Result<()> {
    self.suites.retain(|suite| !suite.is_within(suite_key));
    let suites = &self.suites;
    let errors = Box::pin(self.worker.leave_scopes(&mut self.active, |scope| {
      suites.iter().any(|suite| suite.is_within(&scope.key))
    }))
    .await;
    joined(&errors)
  }

  /// Leave every scope and tear down the worker's fixtures.
  async fn let_go(&mut self) -> Vec<String> {
    self.suites.clear();
    let mut errors = Box::pin(self.worker.leave_scopes(&mut self.active, |_| false)).await;
    self.active = ActiveScopes::default();
    let fixtures = self.worker_fixture_pool.teardown_within(self.worker.hook_timeout());
    errors.extend(fixtures.await.err());
    errors
  }

  /// Recycle the underlying browser process in place: run `afterAll` for all
  /// active suites, tear down suite and worker fixtures, drain pre-warmed
  /// browser contexts, close the old browser handle, and install a fresh lazy
  /// [`crate::runner::BrowserHandle`] with a fresh worker fixture pool.
  ///
  /// # Errors
  ///
  /// Returns any hook, fixture teardown, or browser close errors joined.
  pub async fn recycle_browser(&mut self) -> ferridriver::Result<()> {
    let mut errors = self.let_go().await;
    errors.extend(self.worker.close_browser(&self.browser_handle).await);

    let fresh_handle = Arc::new(self.browser_handle.fresh());
    let worker_defs = Worker::worker_fixture_defs(&fresh_handle);
    self.worker_fixture_pool = self
      .root_fixture_pool
      .child_with_defs(worker_defs, FixtureScope::Worker);
    self.browser_handle = fresh_handle;
    joined(&errors)
  }

  /// Hot-dispatch one [`TestAssignment`] on this warm worker without closing
  /// the browser or tearing down worker/suite fixtures afterward.
  #[tracing::instrument(skip_all, fields(worker_id = self.worker.id, test = %assignment.test.id.full_name()))]
  pub async fn run_test(&mut self, assignment: TestAssignment) -> SingleTestRun {
    let locks: Vec<String> = crate::locks::names(&assignment.test.annotations)
      .map(str::to_string)
      .collect();
    let _held = crate::locks::acquire(&locks, &crate::identity::root(&self.worker.config)).await;

    let suite = Arc::clone(&assignment.scope);

    // Keep context prewarming eligible for the next hot dispatch.
    self
      .worker
      .pool
      .set_remaining_work(usize::from(self.worker.config.context_prewarm > 0));

    let result = ferridriver_expect::with_expect_config(
      self.worker.expect_config(),
      Box::pin(self.worker.run_single(
        &self.browser_handle,
        &self.worker_fixture_pool,
        &mut self.active,
        assignment,
      )),
    )
    .await;
    self.dispatched = self.dispatched.saturating_add(1);
    let needs_fresh_browser = result.retire;

    if !self.suites.iter().any(|known| known.key == suite.key) {
      self.suites.push_back(suite);
    }
    let mut teardown_errors = Vec::new();
    while self.suites.len() > self.max_active_suites {
      let Some(oldest) = self.suites.front().map(|suite| suite.key.clone()) else {
        break;
      };
      if let Err(err) = self.finish_suite(&oldest).await {
        teardown_errors.push(err.to_string());
      }
    }

    let teardown_error = (!teardown_errors.is_empty()).then(|| teardown_errors.join("; "));
    SingleTestRun {
      result,
      needs_fresh_browser,
      teardown_error,
    }
  }

  /// Run `afterAll` for every activated suite, tear down fixture pools
  /// (including owned `FixtureScope::Global` fixtures), drain pre-warmed
  /// browser contexts, and close the browser handle cleanly.
  ///
  /// # Errors
  ///
  /// Returns every hook, fixture teardown, and browser close failure, joined.
  pub async fn shutdown(mut self) -> ferridriver::Result<()> {
    let mut errors = self.let_go().await;
    if self.owns_global_pool || self.root_fixture_pool.scope() != FixtureScope::Global {
      let fixtures = self.root_fixture_pool.teardown_within(self.worker.hook_timeout());
      errors.extend(fixtures.await.err());
    }
    errors.extend(self.worker.close_browser(&self.browser_handle).await);

    if let Some(event_bus) = &self.worker.event_bus {
      event_bus.emit(ReporterEvent::WorkerFinished {
        worker_id: self.worker.id,
      });
    }
    joined(&errors)
  }
}

/// Every message in `errors` as one, if there is any.
fn joined(errors: &[String]) -> ferridriver::Result<()> {
  if errors.is_empty() {
    Ok(())
  } else {
    Err(ferridriver::FerriError::backend(errors.join("; ")))
  }
}
