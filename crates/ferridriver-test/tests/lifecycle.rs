//! What runs around a test, and how the run ends, for each way a test can
//! end. `tests/integration/lifecycle.test.mjs` asks the same of TypeScript
//! specs and Gherkin, and `ferridriver-bdd/tests/lifecycle.rs` of Rust steps.

use std::sync::{Arc, Mutex};

use ferridriver_test::model::{ExpectedStatus, TestStatus};
use ferridriver_test::reporter::{Reporter, ReporterEvent};
use ferridriver_test::{
  CliOverrides, HookDef, HookKind, SuiteDef, SuiteMode, TestCase, TestConfig, TestFailure, TestId, TestPlan,
  TestPlanBuilder, TestRunner,
};

type Log = Arc<Mutex<Vec<String>>>;

fn note(log: &Log, event: &str) {
  log.lock().expect("log").push(event.to_string());
}

fn noted(log: &Log) -> Vec<String> {
  log.lock().expect("log").clone()
}

struct Statuses(Arc<Mutex<Vec<(String, TestStatus)>>>);

#[async_trait::async_trait]
impl Reporter for Statuses {
  async fn on_event(&mut self, event: &ReporterEvent) {
    if let ReporterEvent::TestFinished { outcome } = event {
      self
        .0
        .lock()
        .expect("statuses")
        .push((outcome.test_id.name.clone(), outcome.status));
    }
  }
}

fn case(name: &str, test_fn: ferridriver_test::TestFn) -> TestCase {
  TestCase {
    option_fixtures: None,
    id: TestId {
      file: "lifecycle.rs".into(),
      suite: Some("suite".into()),
      name: name.into(),
      ..TestId::default()
    },
    test_fn,
    fixture_requests: Vec::new(),
    annotations: Vec::new(),
    timeout: None,
    retries: Some(0.into()),
    expected_status: ExpectedStatus::Pass,
    use_options: None,
    metadata: None,
  }
}

/// A body that notes `name` and ends as `end` says.
fn body(log: &Log, name: &'static str, end: fn() -> Result<(), TestFailure>) -> ferridriver_test::TestFn {
  let log = Arc::clone(log);
  Arc::new(move |_| {
    note(&log, name);
    Box::pin(async move { end() })
  })
}

fn suite(mode: SuiteMode) -> TestPlanBuilder {
  let mut builder = TestPlanBuilder::new();
  builder.add_suite(SuiteDef {
    id: "suite".into(),
    name: "suite".into(),
    file: "lifecycle.rs".into(),
    mode,
    serial_scope: None,
  });
  builder
}

struct Ran {
  code: i32,
  statuses: Vec<(String, TestStatus)>,
}

async fn run_with(plan: TestPlan, config: TestConfig) -> Ran {
  let out = tempfile::tempdir().expect("tempdir");
  let statuses = Arc::new(Mutex::new(Vec::new()));
  let mut runner = TestRunner::new(
    TestConfig {
      reporter: Vec::new(),
      output_dir: out.path().to_path_buf(),
      ..config
    },
    CliOverrides::default(),
  );
  runner.add_reporter(Box::new(Statuses(Arc::clone(&statuses))));
  let code = runner.run(plan).await;
  let statuses = statuses.lock().expect("statuses").clone();
  Ran { code, statuses }
}

fn one_worker() -> TestConfig {
  TestConfig {
    workers: Some(1),
    ..TestConfig::default()
  }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expected_failure_does_not_stop_its_serial_group() {
  let log = Log::default();
  let mut builder = suite(SuiteMode::Serial);
  let mut fails = case("fails", body(&log, "fails", || Err(TestFailure::msg("known"))));
  fails.expected_status = ExpectedStatus::Fail;
  builder.add_test(fails);
  builder.add_test(case("follows", body(&log, "follows", || Ok(()))));

  let ran = run_with(builder.build(), one_worker()).await;
  assert_eq!(noted(&log), ["fails", "follows"]);
  assert_eq!(ran.code, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_after_each_fails_a_test_that_skipped_itself() {
  let log = Log::default();
  let mut builder = suite(SuiteMode::Parallel);
  builder.add_hook(HookDef {
    suite_id: "suite".into(),
    kind: HookKind::AfterEach(Arc::new(|_, _| {
      Box::pin(async { Err(TestFailure::msg("cleanup broke")) })
    })),
  });
  builder.add_test(case(
    "skips",
    body(&log, "skips", || {
      Err(TestFailure::msg("__FERRIDRIVER_SKIP__:not today"))
    }),
  ));

  let ran = run_with(builder.build(), one_worker()).await;
  assert_eq!(ran.statuses, [("skips".to_string(), TestStatus::Failed)]);
  assert_ne!(ran.code, 0);
}
