//! What runs around a test, and how the run ends, for each way a test can
//! end. `tests/integration/lifecycle.test.mjs` asks the same of TypeScript
//! specs and Gherkin, and `ferridriver-bdd/tests/lifecycle.rs` of Rust steps.

use std::sync::{Arc, Mutex};

use std::time::Duration;

use ferridriver_test::fixture::Fixture;
use ferridriver_test::model::{ExpectedStatus, TestStatus};
use ferridriver_test::prelude::fixture;
use ferridriver_test::reporter::{Reporter, ReporterEvent, RunStatus};
use ferridriver_test::{
  CliOverrides, HookDef, HookKind, SuiteDef, SuiteMode, TestCase, TestConfig, TestFailure, TestId, TestPlan,
  TestPlanBuilder, TestRunner,
};

type Log = Arc<Mutex<Vec<String>>>;

fn held<T>(shared: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
  shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn note(log: &Log, event: &str) {
  held(log).push(event.to_string());
}

fn noted(log: &Log) -> Vec<String> {
  held(log).clone()
}

#[derive(Default)]
struct Seen {
  statuses: Vec<(String, TestStatus)>,
  /// Whether each finished attempt read as one that is retried.
  retried: Vec<bool>,
  errors: Vec<String>,
  run: Option<RunStatus>,
}

struct Watching(Arc<Mutex<Seen>>);

#[async_trait::async_trait]
impl Reporter for Watching {
  async fn on_event(&mut self, event: &ReporterEvent) {
    let mut seen = held(&self.0);
    match event {
      ReporterEvent::TestFinished { outcome } => {
        seen.statuses.push((outcome.test_id.name.clone(), outcome.status));
        seen.retried.push(outcome.attempt < outcome.max_attempts);
      },
      ReporterEvent::RunError { error, .. } => seen.errors.push(error.message.clone()),
      ReporterEvent::RunFinished { status, .. } => seen.run = Some(*status),
      _ => {},
    }
  }
}

fn case(name: &str, test_fn: ferridriver_test::TestFn) -> TestCase {
  TestCase {
    prepare: None,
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
    mode: Some(mode),
    ..SuiteDef::default()
  });
  builder
}

struct Ran {
  code: i32,
  seen: Seen,
}

type RunEnd = Result<Ran, Box<dyn std::error::Error>>;

async fn run_in_time(plan: TestPlan, config: TestConfig) -> RunEnd {
  let out = tempfile::tempdir()?;
  let seen = Arc::new(Mutex::new(Seen::default()));
  let mut runner = TestRunner::new(
    TestConfig {
      reporter: Vec::new(),
      output_dir: out.path().to_path_buf(),
      ..config
    },
    CliOverrides::default(),
  );
  runner.add_reporter(Box::new(Watching(Arc::clone(&seen))));
  let code = tokio::time::timeout(Duration::from_secs(20), runner.run(plan)).await?;
  let seen = std::mem::take(&mut *held(&seen));
  Ok(Ran { code, seen })
}

fn run_with(plan: TestPlan, config: TestConfig) -> std::pin::Pin<Box<dyn Future<Output = RunEnd>>> {
  Box::pin(run_in_time(plan, config))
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

  let ran = run_with(builder.build(), one_worker()).await.expect("the run ends");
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

  let ran = run_with(builder.build(), one_worker()).await.expect("the run ends");
  assert_eq!(ran.seen.statuses, [("skips".to_string(), TestStatus::Failed)]);
  assert_ne!(ran.code, 0);
}

fn suite_hook(log: &Log, event: &'static str) -> ferridriver_test::model::SuiteHookFn {
  let log = Arc::clone(log);
  Arc::new(move |_| {
    note(&log, event);
    Box::pin(async { Ok(()) })
  })
}

fn each_hook(log: &Log, event: &'static str) -> ferridriver_test::model::HookFn {
  let log = Arc::clone(log);
  Arc::new(move |_, info| {
    let status = info.progress.status().map_or("", TestStatus::as_str);
    note(&log, format!("{event} {status}").trim_end());
    Box::pin(async { Ok(()) })
  })
}

fn hook(suite: &str, kind: HookKind) -> HookDef {
  HookDef {
    suite_id: suite.into(),
    kind,
  }
}

struct Resource;

static FIXTURE_LOG: Mutex<Option<Log>> = Mutex::new(None);

fn fixture_note(event: &str) {
  if let Some(log) = &*held(&FIXTURE_LOG) {
    note(log, event);
  }
}

#[fixture]
fn lifecycle_resource() -> Fixture<Resource> {
  fixture_note("fixture up");
  Fixture::new(Resource).on_teardown(|_| async { fixture_note("fixture down") })
}

#[fixture]
fn lifecycle_stuck(_lifecycle_resource: &Resource) -> Fixture<Resource> {
  Fixture::new(Resource).on_teardown(|_| std::future::pending())
}

#[fixture(scope = "worker")]
fn lifecycle_worker_stuck() -> Fixture<Resource> {
  Fixture::new(Resource).on_teardown(|_| std::future::pending())
}

fn needing(fixtures: &[&'static str], then: ferridriver_test::TestFn) -> ferridriver_test::TestFn {
  let fixtures = fixtures.to_vec();
  Arc::new(move |pool| {
    let (fixtures, then) = (fixtures.clone(), Arc::clone(&then));
    Box::pin(async move {
      for name in fixtures {
        pool.get::<Resource>(name).await?;
      }
      then(pool).await
    })
  })
}

fn hangs(log: &Log, name: &'static str) -> ferridriver_test::TestFn {
  let log = Arc::clone(log);
  Arc::new(move |_| {
    note(&log, name);
    Box::pin(std::future::pending())
  })
}

fn short(timeout: u64) -> TestConfig {
  TestConfig {
    timeout,
    ..one_worker()
  }
}

/// One at a time: the fixtures write to one log.
static ONE_RUN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

type End = fn() -> Result<(), TestFailure>;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hooks_and_fixtures_are_left_however_a_test_ends() {
  let _one = ONE_RUN.lock().await;
  let ends: [(&str, Option<End>, ExpectedStatus, TestStatus, i32); 5] = [
    ("passes", Some(|| Ok(())), ExpectedStatus::Pass, TestStatus::Passed, 0),
    (
      "fails",
      Some(|| Err(TestFailure::msg("no"))),
      ExpectedStatus::Pass,
      TestStatus::Failed,
      1,
    ),
    (
      "fails as expected",
      Some(|| Err(TestFailure::msg("no"))),
      ExpectedStatus::Fail,
      TestStatus::Failed,
      0,
    ),
    ("times out", None, ExpectedStatus::Pass, TestStatus::TimedOut, 1),
    (
      "skips itself",
      Some(|| Err(TestFailure::msg("__FERRIDRIVER_SKIP__:"))),
      ExpectedStatus::Pass,
      TestStatus::Skipped,
      0,
    ),
  ];
  for (name, end, expected, status, code) in ends {
    let log = Log::default();
    *held(&FIXTURE_LOG) = Some(Arc::clone(&log));
    let mut builder = suite(SuiteMode::Parallel);
    builder.add_hook(hook("suite", HookKind::BeforeEach(each_hook(&log, "beforeEach"))));
    builder.add_hook(hook("suite", HookKind::AfterEach(each_hook(&log, "afterEach"))));
    let run = end.map_or_else(|| hangs(&log, "body"), |end| body(&log, "body", end));
    let mut test = case(name, needing(&["lifecycle_resource"], run));
    test.expected_status = expected;
    builder.add_test(test);

    let ran = run_with(builder.build(), short(300)).await.expect("the run ends");
    let after_each = format!("afterEach {}", status.as_str());
    assert_eq!(
      noted(&log),
      ["beforeEach", "fixture up", "body", &after_each, "fixture down"],
      "{name}"
    );
    assert_eq!(ran.seen.statuses, [(name.to_string(), status)]);
    assert_eq!(ran.code, code, "{name}");
  }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_or_fixture_that_never_ends_does_not_keep_the_rest_up() {
  let _one = ONE_RUN.lock().await;
  for stuck in ["afterEach", "fixture"] {
    let log = Log::default();
    *held(&FIXTURE_LOG) = Some(Arc::clone(&log));
    let mut builder = suite(SuiteMode::Parallel);
    let fixtures: &[&str] = if stuck == "fixture" {
      &["lifecycle_stuck"]
    } else {
      builder.add_hook(hook(
        "suite",
        HookKind::AfterEach(Arc::new(|_, _| Box::pin(std::future::pending()))),
      ));
      &["lifecycle_resource"]
    };
    builder.add_test(case("leaves", needing(fixtures, body(&log, "body", || Ok(())))));

    let ran = run_with(builder.build(), short(200)).await.expect("the run ends");
    assert_eq!(noted(&log), ["fixture up", "body", "fixture down"], "{stuck}");
    assert_eq!(ran.seen.statuses, [("leaves".to_string(), TestStatus::TimedOut)]);
  }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_fixture_that_never_tears_down_does_not_hold_the_run() {
  let log = Log::default();
  let mut builder = suite(SuiteMode::Parallel);
  builder.add_test(case(
    "uses it",
    needing(&["lifecycle_worker_stuck"], body(&log, "body", || Ok(()))),
  ));
  let ran = run_with(builder.build(), short(200)).await.expect("the run ends");
  assert_ne!(ran.code, 0);
  assert!(
    ran.seen.errors[0].contains("exceeded the timeout of 200ms"),
    "{:?}",
    ran.seen.errors
  );
}

/// `suite` with a `describe` in it.
fn nested(mode: SuiteMode) -> TestPlanBuilder {
  let mut builder = suite(mode);
  builder.add_suite(SuiteDef {
    id: "inner".into(),
    parent: Some("suite".into()),
    name: "inner".into(),
    file: "lifecycle.rs".into(),
    ..SuiteDef::default()
  });
  builder
}

fn at(line: usize, suite: &str, mut test: TestCase) -> TestCase {
  test.id.line = Some(line);
  test.id.suite = Some(suite.into());
  test
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scopes_hooks_reach_the_tests_of_every_scope_in_it() {
  let log = Log::default();
  let mut builder = nested(SuiteMode::Ordered);
  for (suite, names) in [
    ("suite", ["beforeAll", "afterAll", "beforeEach", "afterEach"]),
    (
      "inner",
      [
        "inner beforeAll",
        "inner afterAll",
        "inner beforeEach",
        "inner afterEach",
      ],
    ),
  ] {
    builder.add_hook(hook(suite, HookKind::BeforeAll(suite_hook(&log, names[0]))));
    builder.add_hook(hook(suite, HookKind::AfterAll(suite_hook(&log, names[1]))));
    builder.add_hook(hook(suite, HookKind::BeforeEach(each_hook(&log, names[2]))));
    builder.add_hook(hook(suite, HookKind::AfterEach(each_hook(&log, names[3]))));
  }
  builder.add_test(at(1, "inner", case("nested", body(&log, "nested", || Ok(())))));
  builder.add_test(at(2, "suite", case("after it", body(&log, "after it", || Ok(())))));

  let ran = run_with(builder.build(), one_worker()).await.expect("the run ends");
  assert_eq!(ran.code, 0);
  assert_eq!(
    noted(&log),
    [
      "beforeAll",
      "inner beforeAll",
      "beforeEach",
      "inner beforeEach",
      "nested",
      "inner afterEach passed",
      "afterEach passed",
      "inner afterAll",
      "beforeEach",
      "after it",
      "afterEach passed",
      "afterAll",
    ]
  );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_lets_go_before_the_next_one_starts() {
  let log = Log::default();
  let mut builder = TestPlanBuilder::new();
  for (file, up, down, test) in [("a.rs", "a up", "a down", "a"), ("b.rs", "b up", "b down", "b")] {
    builder.add_suite(SuiteDef {
      id: file.into(),
      name: file.into(),
      file: file.into(),
      ..SuiteDef::default()
    });
    builder.add_hook(hook(file, HookKind::BeforeAll(suite_hook(&log, up))));
    builder.add_hook(hook(file, HookKind::AfterAll(suite_hook(&log, down))));
    builder.add_test(at(1, file, case(test, body(&log, test, || Ok(())))));
  }
  let ran = run_with(builder.build(), one_worker()).await.expect("the run ends");
  assert_eq!(ran.code, 0);
  assert_eq!(noted(&log), ["a up", "a", "a down", "b up", "b", "b down"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timeout_sets_the_scope_up_again_for_the_tests_after_it() {
  let log = Log::default();
  let mut builder = suite(SuiteMode::Ordered);
  builder.add_hook(hook("suite", HookKind::BeforeAll(suite_hook(&log, "beforeAll"))));
  builder.add_test(at(1, "suite", case("hangs", hangs(&log, "hangs"))));
  builder.add_test(at(2, "suite", case("follows", body(&log, "follows", || Ok(())))));
  let ran = run_with(builder.build(), short(200)).await.expect("the run ends");
  assert_eq!(noted(&log), ["beforeAll", "hangs", "beforeAll", "follows"]);
  assert_eq!(ran.code, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_that_cannot_clean_up_hands_on_what_it_did_not_run() {
  let log = Log::default();
  let mut builder = suite(SuiteMode::Ordered);
  builder.add_hook(hook(
    "suite",
    HookKind::AfterAll(Arc::new(|_| Box::pin(async { Err(TestFailure::msg("still open")) }))),
  ));
  builder.add_test(at(1, "suite", case("hangs", hangs(&log, "hangs"))));
  builder.add_test(at(2, "suite", case("follows", body(&log, "follows", || Ok(())))));
  let mut bad_options = at(3, "suite", case("asks for nonsense", body(&log, "nonsense", || Ok(()))));
  bad_options.use_options = Some(serde_json::json!({ "headless": "perhaps" }));
  builder.add_test(bad_options);

  let ran = run_with(builder.build(), short(200)).await.expect("the run ends");
  assert_eq!(noted(&log), ["hangs", "follows"]);
  let mut statuses = ran.seen.statuses;
  statuses.sort_by(|a, b| a.0.cmp(&b.0));
  assert_eq!(
    statuses,
    [
      ("asks for nonsense".to_string(), TestStatus::Failed),
      ("follows".to_string(), TestStatus::Passed),
      ("hangs".to_string(), TestStatus::TimedOut),
    ]
  );
  assert!(
    ran.seen.errors.iter().all(|e| e.contains("still open")),
    "{:?}",
    ran.seen.errors
  );
  assert_ne!(ran.code, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_before_all_that_fails_is_tried_again_with_its_test() {
  let log = Log::default();
  let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
  let mut builder = suite(SuiteMode::Ordered);
  let hook_calls = Arc::clone(&calls);
  builder.add_hook(hook(
    "suite",
    HookKind::BeforeAll(Arc::new(move |_| {
      let first = hook_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
      Box::pin(async move {
        if first {
          Err(TestFailure::msg("not yet"))
        } else {
          Ok(())
        }
      })
    })),
  ));
  let mut test = at(1, "suite", case("needs it", body(&log, "needs it", || Ok(()))));
  test.retries = Some(1.into());
  builder.add_test(test);
  let ran = run_with(builder.build(), one_worker()).await.expect("the run ends");
  assert_eq!(noted(&log), ["needs it"]);
  assert_eq!(ran.seen.retried, [true, false]);
  assert_eq!(ran.code, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failure_no_retry_can_fix_does_not_read_as_a_retry() {
  let mut builder = suite(SuiteMode::Ordered);
  let mut test = case(
    "has no baseline",
    Arc::new(|pool| {
      Box::pin(async move {
        let info = pool.get::<ferridriver_test::TestInfo>("test_info").await?;
        info.forbid_retry();
        Err(TestFailure::msg("no baseline"))
      })
    }),
  );
  test.retries = Some(2.into());
  builder.add_test(test);
  let ran = run_with(builder.build(), one_worker()).await.expect("the run ends");
  assert_eq!(ran.seen.retried, [false]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_times_out_ends_its_tests_and_reports_them() {
  let log = Log::default();
  let mut builder = suite(SuiteMode::Ordered);
  builder.add_hook(hook("suite", HookKind::AfterEach(each_hook(&log, "afterEach"))));
  builder.add_hook(hook("suite", HookKind::AfterAll(suite_hook(&log, "afterAll"))));
  builder.add_test(at(1, "suite", case("hangs", hangs(&log, "hangs"))));
  builder.add_test(at(
    2,
    "suite",
    case("never starts", body(&log, "never starts", || Ok(()))),
  ));
  let config = TestConfig {
    global_timeout: 300,
    ..one_worker()
  };
  let ran = run_with(builder.build(), config).await.expect("the run ends");
  assert_eq!(noted(&log), ["hangs", "afterEach interrupted", "afterAll"]);
  assert_eq!(ran.seen.statuses, [("hangs".to_string(), TestStatus::Interrupted)]);
  assert_eq!(ran.seen.run, Some(RunStatus::TimedOut));
  assert_eq!(ran.code, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_files_tests_run_in_order_unless_it_may_run_them_at_once() {
  for (fully_parallel, together) in [(false, false), (true, true)] {
    let meeting = Arc::new(tokio::sync::Barrier::new(2));
    let mut builder = TestPlanBuilder::new();
    builder.add_suite(SuiteDef {
      id: "suite".into(),
      name: "suite".into(),
      file: "lifecycle.rs".into(),
      ..SuiteDef::default()
    });
    for (line, name) in [(1, "one"), (2, "two")] {
      let meeting = Arc::clone(&meeting);
      let meets: ferridriver_test::TestFn = Arc::new(move |_| {
        let meeting = Arc::clone(&meeting);
        Box::pin(async move {
          let met = tokio::time::timeout(Duration::from_millis(500), meeting.wait()).await;
          met.map(|_| ()).map_err(|_| TestFailure::msg("ran alone"))
        })
      });
      builder.add_test(at(line, "suite", case(name, meets)));
    }
    let config = TestConfig {
      workers: Some(2),
      fully_parallel,
      ..TestConfig::default()
    };
    let ran = run_with(builder.build(), config).await.expect("the run ends");
    assert_eq!(ran.code == 0, together, "fullyParallel = {fully_parallel}");
  }
}
