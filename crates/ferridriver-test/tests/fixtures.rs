//! End-to-end test for the `#[fixture]` custom-fixture macro.
//!
//! Exercises the full path with no browser: macro expansion ->
//! `inventory` registration -> `collect_rust_fixtures` -> `FixturePool`
//! resolution, including one fixture depending on another via `ctx.get`,
//! and per-scope caching.

use std::sync::Arc;

use ferridriver_test::fixture::{FixturePool, FixtureScope};
use ferridriver_test::prelude::*;

ferridriver_test::inventory::submit!(ferridriver_test::app::WithoutHarness);

/// A plain data fixture — no browser needed.
#[expect(
  clippy::unnecessary_wraps,
  reason = "`#[fixture]` maps the function's error into the setup failure, so a fixture returns `ferridriver_test::Result` even when it cannot fail"
)]
#[fixture(scope = "test")]
fn seeded_users(_ctx: TestContext) -> ferridriver_test::Result<Vec<String>> {
  Ok(vec!["alice".to_string(), "bob".to_string()])
}

/// Depends on `seeded_users`, resolved lazily through `ctx.get`.
#[fixture(scope = "test")]
async fn first_user(ctx: TestContext) -> ferridriver_test::Result<String> {
  let users = ctx.get::<Vec<String>>("seeded_users").await?;
  Ok(users.first().cloned().unwrap_or_default())
}

/// A worker-scoped fixture, to prove the scope argument round-trips.
#[expect(
  clippy::unnecessary_wraps,
  reason = "`#[fixture]` maps the function's error into the setup failure, so a fixture returns `ferridriver_test::Result` even when it cannot fail"
)]
#[fixture(scope = "worker")]
fn worker_token(_ctx: TestContext) -> ferridriver_test::Result<String> {
  Ok("worker-secret".to_string())
}

/// Depends on `seeded_users` via a typed parameter (name = fixture name).
#[expect(
  clippy::unnecessary_wraps,
  clippy::needless_pass_by_value,
  clippy::rc_buffer,
  reason = "`#[fixture]` hands a dependency over as the `Arc<T>` the pool shares, by value, and maps the function's error into the setup failure, so the signature is the macro's, not a choice"
)]
#[fixture(scope = "test")]
fn user_count(seeded_users: Arc<Vec<String>>) -> ferridriver_test::Result<usize> {
  Ok(seeded_users.len())
}

/// A `#[ferritest]` with typed fixture parameters, exercised without a
/// browser by invoking its registered `test_fn` directly.
#[ferritest]
async fn typed_params_test(seeded_users: Arc<Vec<String>>, user_count: Arc<usize>, ctx: TestContext) {
  assert_eq!(seeded_users.first().map(String::as_str), Some("alice"));
  assert_eq!(*user_count, 2);
  let via_ctx = ctx.get::<Vec<String>>("seeded_users").await?;
  assert!(Arc::ptr_eq(&via_ctx, &seeded_users));
}

#[ferritest_each(data = [("alice", 0), ("bob", 1)], tag = "roster")]
async fn typed_each_test(seeded_users: Arc<Vec<String>>, expected: &str, index: usize) {
  assert_eq!(seeded_users[index], expected);
}

#[ferritest_each(data = [(1, 2), (2, 4)], names = ["one doubles", "two doubles"])]
async fn named_each_test(input: u32, output: u32) {
  assert_eq!(input * 2, output);
}

static TORN_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A fixture with cleanup: returns `Fixture<T>` with an `on_teardown`.
#[expect(
  clippy::unnecessary_wraps,
  reason = "`#[fixture]` maps the function's error into the setup failure, so a fixture returns `ferridriver_test::Result` even when it cannot fail"
)]
#[fixture(scope = "test")]
fn tracked_resource(_ctx: TestContext) -> ferridriver_test::Result<Fixture<String>> {
  // The test that reads the flag checks the teardown got setup's value.
  Ok(Fixture::new("resource".to_string()).on_teardown(|value| async move {
    TORN_DOWN.store(*value == "resource", std::sync::atomic::Ordering::SeqCst);
  }))
}

/// `&[T]` and `&str` borrow from the `Vec<T>` and `String` a fixture returns,
/// in a fixture as in a test.
#[fixture(scope = "test")]
fn greeting(seeded_users: &[String], first_user: &str) -> String {
  format!("{first_user} of {}", seeded_users.len())
}

#[ferritest]
async fn borrowed_params_test(seeded_users: &[String], greeting: &str) {
  assert!(matches!(seeded_users, [first, _] if first == "alice"));
  assert_eq!(greeting, "alice of 2");
}

#[tokio::test]
async fn borrowed_parameters_resolve_the_owned_fixtures() {
  let registration = inventory::iter::<ferridriver_test::TestRegistration>
    .into_iter()
    .find(|reg| reg.name == "borrowed_params_test")
    .expect("registered");
  (registration.test_fn)(pool_with_custom_fixtures(FixtureScope::Test))
    .await
    .expect("the body's assertions hold");
}

#[tokio::test]
async fn a_type_mismatch_names_what_the_fixture_is_and_what_was_asked() {
  let pool = pool_with_custom_fixtures(FixtureScope::Test);
  let error = pool.get::<Vec<u8>>("seeded_users").await.unwrap_err().to_string();
  assert!(
    error.contains("fixture 'seeded_users' is a `alloc::vec::Vec<alloc::string::String>`"),
    "{error}"
  );
  assert!(error.contains("requested as a `alloc::vec::Vec<u8>`"), "{error}");

  pool.inject("port", Arc::new(80_u16));
  let error = pool.get::<u32>("port").await.unwrap_err().to_string();
  assert!(error.contains("is a `u16`") && error.contains("as a `u32`"), "{error}");
}

fn pool_with_custom_fixtures(scope: FixtureScope) -> FixturePool {
  FixturePool::new(ferridriver_test::collect_rust_fixtures(), scope)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fixture_guard_registers_teardown() {
  let pool = pool_with_custom_fixtures(FixtureScope::Test);
  let value = pool
    .get::<String>("tracked_resource")
    .await
    .expect("resolve guard fixture");
  assert_eq!(&*value, "resource");
  assert!(
    !TORN_DOWN.load(std::sync::atomic::Ordering::SeqCst),
    "teardown must not run while the scope is alive"
  );
  drop(value);
  pool.teardown_all().await.expect("fixture cleanup");
  assert!(
    TORN_DOWN.load(std::sync::atomic::Ordering::SeqCst),
    "teardown_all must invoke the fixture's on_teardown"
  );
}

#[tokio::test]
async fn cancelled_fixture_teardown_resumes_the_original_continuation() {
  let pool = pool_with_custom_fixtures(FixtureScope::Worker);
  let started = Arc::new(tokio::sync::Notify::new());
  let finished = Arc::new(std::sync::atomic::AtomicUsize::new(0));
  let (release, released) = tokio::sync::oneshot::channel();
  let began = Arc::clone(&started);
  let ended = Arc::clone(&finished);
  let (value, teardown) = Fixture::new("sashoush".to_string())
    .on_teardown(move |_| async move {
      began.notify_one();
      released.await.expect("release cleanup");
      ended.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    })
    .into_parts();
  let value = Arc::new(value);
  pool.inject("held", Arc::clone(&value));
  pool.register_teardown("held", value, teardown.expect("teardown"));
  let closing = pool.clone();
  let task = tokio::spawn(async move { closing.teardown_all().await });
  started.notified().await;
  task.abort();
  assert!(task.await.expect_err("cancel caller").is_cancelled());
  pool.inject("held", Arc::new("replacement".to_string()));
  assert!(
    release.send(()).is_ok(),
    "caller cancellation dropped the fixture continuation"
  );
  pool.teardown_all().await.expect("fixture cleanup");
  assert_eq!(
    pool.try_get_cached::<String>("held").as_deref().map(String::as_str),
    Some("replacement")
  );
  assert_eq!(finished.load(std::sync::atomic::Ordering::SeqCst), 1);
  pool.teardown_all().await.expect("fixture cleanup");
  assert_eq!(finished.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn failed_fixture_cleanup_drains_remaining_dependencies_in_lifo_order() {
  use std::sync::atomic::{AtomicUsize, Ordering};
  let pool = pool_with_custom_fixtures(FixtureScope::Worker);
  let order = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
  let dependencies_closed = Arc::new(AtomicUsize::new(0));
  let provider = Arc::new(());
  pool.inject("provider", Arc::clone(&provider));
  let closed = Arc::clone(&dependencies_closed);
  let order_p = Arc::clone(&order);
  pool.register_teardown(
    "provider",
    provider,
    Arc::new(move |_| {
      let closed = Arc::clone(&closed);
      let order_p = Arc::clone(&order_p);
      Box::pin(async move {
        order_p.lock().expect("order").push("provider");
        closed.fetch_add(1, Ordering::SeqCst);
        Ok(())
      })
    }),
  );
  let consumer = Arc::new(());
  pool.inject("consumer", Arc::clone(&consumer));
  let order_c = Arc::clone(&order);
  pool.register_teardown(
    "consumer",
    consumer,
    Arc::new(move |_| {
      let order_c = Arc::clone(&order_c);
      Box::pin(async move {
        order_c.lock().expect("order").push("consumer");
        Err(ferridriver::FerriError::backend("sashoush cleanup unavailable"))
      })
    }),
  );
  let error = pool.teardown_all().await.expect_err("failed consumer");
  assert!(error.to_string().contains("sashoush cleanup unavailable"));
  assert_eq!(
    dependencies_closed.load(Ordering::SeqCst),
    1,
    "deeper provider teardown must still run when consumer teardown fails"
  );
  assert_eq!(*order.lock().expect("order"), ["consumer", "provider"]);
  assert!(pool.try_get_cached::<()>("provider").is_none());
  assert!(pool.try_get_cached::<()>("consumer").is_none());
  // Stack is drained after teardown_all.
  pool.teardown_all().await.expect("subsequent teardown is a no-op");
}

#[tokio::test]
async fn panicked_fixture_cleanup_is_caught_and_drains_remaining_fixtures() {
  let pool = pool_with_custom_fixtures(FixtureScope::Worker);
  let deeper_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
  let flag = Arc::clone(&deeper_ran);
  let (base_val, base_td) = Fixture::new("base".to_string())
    .on_teardown(move |_| async move {
      flag.store(true, std::sync::atomic::Ordering::SeqCst);
    })
    .into_parts();
  let base_val = Arc::new(base_val);
  pool.inject("base", Arc::clone(&base_val));
  pool.register_teardown("base", base_val, base_td.expect("teardown"));

  let (value, teardown) = Fixture::new("sashoush".to_string())
    .on_teardown(|_| async move { panic!("sashoush cleanup panic") })
    .into_parts();
  let value = Arc::new(value);
  pool.inject("panicked", Arc::clone(&value));
  pool.register_teardown("panicked", value, teardown.expect("teardown"));

  let error = pool.teardown_all().await.expect_err("panic reported");
  assert!(error.to_string().contains("sashoush cleanup panic"));
  assert!(
    deeper_ran.load(std::sync::atomic::Ordering::SeqCst),
    "base teardown must still run after outer teardown panics"
  );
  assert!(pool.try_get_cached::<String>("panicked").is_none());
  assert!(pool.try_get_cached::<String>("base").is_none());
  pool.teardown_all().await.expect("drained stack succeeds");
}

#[tokio::test]
async fn replaced_fixture_values_each_receive_their_own_teardown() {
  let pool = pool_with_custom_fixtures(FixtureScope::Worker);
  let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
  for name in ["sashoush first", "sashoush second"] {
    let value = Arc::new(name.to_string());
    pool.inject("replaced", Arc::clone(&value));
    let observed = Arc::clone(&observed);
    pool.register_teardown(
      "replaced",
      value,
      Arc::new(move |value| {
        let observed = Arc::clone(&observed);
        Box::pin(async move {
          let value = value.downcast::<String>().expect("registered string");
          observed.lock().expect("observed").push(value.to_string());
          Ok(())
        })
      }),
    );
  }
  pool.teardown_all().await.expect("both generations close");
  assert_eq!(
    *observed.lock().expect("observed"),
    ["sashoush second", "sashoush first"]
  );
  assert!(pool.try_get_cached::<String>("replaced").is_none());
}

#[tokio::test]
async fn worker_completion_propagates_fixture_cleanup_failure() {
  use ferridriver_test::{runner::BrowserHandle, worker::Worker};
  let pool = pool_with_custom_fixtures(FixtureScope::Worker);
  let value = Arc::new(());
  pool.inject("sashoush", Arc::clone(&value));
  pool.register_teardown(
    "sashoush",
    value,
    Arc::new(|_| Box::pin(async { Err(ferridriver::FerriError::backend("sashoush worker cleanup failed")) })),
  );
  let worker = Worker::new(
    0,
    0,
    Arc::new(ferridriver_test::config::TestConfig::default()),
    None,
    false,
  );
  let browser = Arc::new(BrowserHandle::new(ferridriver::options::LaunchPlan::default()));
  let (results, _) = tokio::sync::mpsc::channel(1);
  let exit = worker
    .run(
      browser,
      pool.clone(),
      ferridriver_test::dispatcher::WorkQueue::default(),
      &ferridriver_test::dispatcher::WorkerRoster::new(1, 1).join(),
      results,
      Arc::new(std::sync::atomic::AtomicBool::new(false)),
      None,
    )
    .await;
  assert!(exit.errors.join("; ").contains("sashoush worker cleanup failed"));
  assert!(pool.try_get_cached::<()>("sashoush").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collects_registered_fixtures() {
  let defs = ferridriver_test::collect_rust_fixtures();
  assert!(defs.contains_key("seeded_users"), "seeded_users should be registered");
  assert!(defs.contains_key("first_user"), "first_user should be registered");
  assert!(defs.contains_key("worker_token"), "worker_token should be registered");
  assert_eq!(defs["worker_token"].scope, FixtureScope::Worker);
  assert_eq!(defs["seeded_users"].scope, FixtureScope::Test);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolves_value_fixture() {
  let pool = pool_with_custom_fixtures(FixtureScope::Test);
  let users = pool
    .get::<Vec<String>>("seeded_users")
    .await
    .expect("resolve seeded_users");
  assert_eq!(&*users, &["alice".to_string(), "bob".to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolves_dependent_fixture() {
  let pool = pool_with_custom_fixtures(FixtureScope::Test);
  // `first_user` internally `ctx.get`s `seeded_users`.
  let first = pool.get::<String>("first_user").await.expect("resolve first_user");
  assert_eq!(&*first, "alice");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caches_within_scope() {
  let pool = pool_with_custom_fixtures(FixtureScope::Test);
  let a = pool.get::<Vec<String>>("seeded_users").await.expect("first resolve");
  let b = pool.get::<Vec<String>>("seeded_users").await.expect("second resolve");
  assert!(Arc::ptr_eq(&a, &b), "same scope should return the cached Arc");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_fixture_params_declare_dependencies() {
  let defs = ferridriver_test::collect_rust_fixtures();
  assert_eq!(defs["user_count"].dependencies, vec!["seeded_users".to_string()]);
  assert_eq!(defs["seeded_users"].dependencies, [] as [String; 0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_test_params_resolve_and_register() {
  let reg = ferridriver_test::inventory::iter::<ferridriver_test::TestRegistration>()
    .find(|r| r.name == "typed_params_test")
    .expect("typed_params_test registered");
  assert_eq!(reg.fixture_requests, &["seeded_users", "user_count"]);

  let pool = pool_with_custom_fixtures(FixtureScope::Test);
  (reg.test_fn)(pool).await.expect("typed params test body passes");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ferritest_each_names_label_rows() {
  let names: Vec<_> = ferridriver_test::inventory::iter::<ferridriver_test::TestRegistration>()
    .filter(|r| r.name.starts_with("named_each_test"))
    .map(|r| r.name)
    .collect();
  assert_eq!(names.len(), 2);
  assert!(names.contains(&"named_each_test (one doubles)"));
  assert!(names.contains(&"named_each_test (two doubles)"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ferritest_each_rows_with_fixtures_and_args() {
  let regs: Vec<_> = ferridriver_test::inventory::iter::<ferridriver_test::TestRegistration>()
    .filter(|r| r.name.starts_with("typed_each_test"))
    .collect();
  assert_eq!(regs.len(), 2, "one registration per data row");
  for reg in &regs {
    assert_eq!(reg.fixture_requests, &["seeded_users"]);
    assert!(
      (reg.annotations)()
        .iter()
        .any(|a| matches!(a, ferridriver_test::TestAnnotation::Tag(t) if t == "roster")),
      "shared tag applies to every row"
    );
    let pool = pool_with_custom_fixtures(FixtureScope::Test);
    (reg.test_fn)(pool).await.expect("each-row body passes");
  }
}

static RUNNER_TEARDOWN_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[expect(clippy::unnecessary_wraps, reason = "`#[fixture]` maps errors into setup failures")]
#[fixture(scope = "test")]
fn runner_tracked(_ctx: TestContext) -> ferridriver_test::Result<Fixture<String>> {
  Ok(Fixture::new("live".to_string()).on_teardown(|_| async move {
    RUNNER_TEARDOWN_COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
  }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_runner_runs_test_scoped_on_teardown_on_pass_fail_and_panic() {
  use ferridriver_test::{
    CliOverrides, SuiteDef, SuiteMode, TestCase, TestConfig, TestId, TestPlanBuilder, TestRunner,
  };
  use std::sync::atomic::Ordering;

  RUNNER_TEARDOWN_COUNT.store(0, Ordering::SeqCst);

  let make_case = |name: &str, body: ferridriver_test::TestFn| TestCase {
    prepare: None,
    option_fixtures: None,
    id: TestId {
      file: "fixtures.rs".into(),
      suite: Some("teardown_suite".into()),
      name: name.into(),
      ..TestId::default()
    },
    test_fn: body,
    fixture_requests: vec!["runner_tracked".into()],
    annotations: Vec::new(),
    timeout: None,
    retries: Some(0.into()),
    expected_status: ferridriver_test::model::ExpectedStatus::Pass,
    use_options: None,
    metadata: None,
  };

  let mut builder = TestPlanBuilder::new();
  builder.add_suite(SuiteDef {
    id: "teardown_suite".into(),
    name: "teardown_suite".into(),
    file: "fixtures.rs".into(),
    mode: Some(SuiteMode::Parallel),
    ..SuiteDef::default()
  });
  builder.add_test(make_case(
    "passing_test",
    Arc::new(|pool| {
      Box::pin(async move {
        let v = pool.get::<String>("runner_tracked").await?;
        assert_eq!(&*v, "live");
        Ok(())
      })
    }),
  ));
  builder.add_test(make_case(
    "failing_test",
    Arc::new(|pool| {
      Box::pin(async move {
        let _v = pool.get::<String>("runner_tracked").await?;
        Err(TestFailure::msg("deliberate failure"))
      })
    }),
  ));
  builder.add_test(make_case(
    "panicking_test",
    Arc::new(|pool| {
      Box::pin(async move {
        let _v = pool.get::<String>("runner_tracked").await?;
        panic!("deliberate panic");
      })
    }),
  ));

  let tmp = tempfile::tempdir().expect("tempdir");
  let config = TestConfig {
    workers: Some(1),
    reporter: Vec::new(),
    output_dir: tmp.path().to_path_buf(),
    ..TestConfig::default()
  };
  let mut runner = TestRunner::new(config, CliOverrides::default());
  let code = runner.run(builder.build()).await;
  assert_ne!(code, 0, "failing/panicking tests must exit non-zero");
  assert_eq!(
    RUNNER_TEARDOWN_COUNT.load(Ordering::SeqCst),
    3,
    "test-scoped on_teardown must execute for passing, failing, and panicking tests"
  );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn before_all_failure_fails_the_run() {
  use ferridriver_test::{
    CliOverrides, HookDef, HookKind, SuiteDef, SuiteMode, TestCase, TestConfig, TestId, TestPlanBuilder, TestRunner,
  };

  let mut builder = TestPlanBuilder::new();
  builder.add_suite(SuiteDef {
    id: "bad_before_all".into(),
    name: "bad_before_all".into(),
    file: "fixtures.rs".into(),
    mode: Some(SuiteMode::Parallel),
    ..SuiteDef::default()
  });
  builder.add_hook(HookDef {
    suite_id: "bad_before_all".into(),
    kind: HookKind::BeforeAll(Arc::new(|_| {
      Box::pin(async { Err(TestFailure::msg("beforeAll boom")) })
    })),
  });
  builder.add_test(TestCase {
    prepare: None,
    option_fixtures: None,
    id: TestId {
      file: "fixtures.rs".into(),
      suite: Some("bad_before_all".into()),
      name: "never_runs".into(),
      ..TestId::default()
    },
    test_fn: Arc::new(|_| Box::pin(async { Ok(()) })),
    fixture_requests: Vec::new(),
    annotations: Vec::new(),
    timeout: None,
    retries: Some(0.into()),
    expected_status: ferridriver_test::model::ExpectedStatus::Pass,
    use_options: None,
    metadata: None,
  });
  let tmp = tempfile::tempdir().expect("tempdir");
  let mut runner = TestRunner::new(
    TestConfig {
      workers: Some(1),
      reporter: Vec::new(),
      output_dir: tmp.path().to_path_buf(),
      ..TestConfig::default()
    },
    CliOverrides::default(),
  );
  assert_ne!(
    runner.run(builder.build()).await,
    0,
    "beforeAll error must produce non-zero exit code"
  );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_each_failure_fails_passing_test_and_runs_remaining_hooks() {
  use ferridriver_test::{
    CliOverrides, HookDef, HookKind, SuiteDef, SuiteMode, TestCase, TestConfig, TestId, TestPlanBuilder, TestRunner,
  };
  use std::sync::atomic::{AtomicUsize, Ordering};

  let second_after_each = Arc::new(AtomicUsize::new(0));
  let counter = Arc::clone(&second_after_each);
  let mut builder = TestPlanBuilder::new();
  builder.add_suite(SuiteDef {
    id: "bad_after_each".into(),
    name: "bad_after_each".into(),
    file: "fixtures.rs".into(),
    mode: Some(SuiteMode::Parallel),
    ..SuiteDef::default()
  });
  builder.add_hook(HookDef {
    suite_id: "bad_after_each".into(),
    kind: HookKind::AfterEach(Arc::new(|_, _| {
      Box::pin(async { Err(TestFailure::msg("afterEach boom")) })
    })),
  });
  builder.add_hook(HookDef {
    suite_id: "bad_after_each".into(),
    kind: HookKind::AfterEach(Arc::new(move |_, _| {
      let counter = Arc::clone(&counter);
      Box::pin(async move {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
      })
    })),
  });
  builder.add_test(TestCase {
    prepare: None,
    option_fixtures: None,
    id: TestId {
      file: "fixtures.rs".into(),
      suite: Some("bad_after_each".into()),
      name: "passing_body".into(),
      ..TestId::default()
    },
    test_fn: Arc::new(|_| Box::pin(async { Ok(()) })),
    fixture_requests: Vec::new(),
    annotations: Vec::new(),
    timeout: None,
    retries: Some(0.into()),
    expected_status: ferridriver_test::model::ExpectedStatus::Pass,
    use_options: None,
    metadata: None,
  });
  let tmp = tempfile::tempdir().expect("tempdir");
  let mut runner = TestRunner::new(
    TestConfig {
      workers: Some(1),
      reporter: Vec::new(),
      output_dir: tmp.path().to_path_buf(),
      ..TestConfig::default()
    },
    CliOverrides::default(),
  );
  assert_ne!(
    runner.run(builder.build()).await,
    0,
    "afterEach error must fail a passing test"
  );
  assert_eq!(
    second_after_each.load(Ordering::SeqCst),
    1,
    "remaining afterEach hooks must still run after an earlier afterEach fails"
  );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_all_failure_fails_the_run() {
  use ferridriver_test::{
    CliOverrides, HookDef, HookKind, SuiteDef, SuiteMode, TestCase, TestConfig, TestId, TestPlanBuilder, TestRunner,
  };

  let mut builder = TestPlanBuilder::new();
  builder.add_suite(SuiteDef {
    id: "bad_after_all".into(),
    name: "bad_after_all".into(),
    file: "fixtures.rs".into(),
    mode: Some(SuiteMode::Parallel),
    ..SuiteDef::default()
  });
  builder.add_hook(HookDef {
    suite_id: "bad_after_all".into(),
    kind: HookKind::BeforeAll(Arc::new(|_| Box::pin(async { Ok(()) }))),
  });
  builder.add_hook(HookDef {
    suite_id: "bad_after_all".into(),
    kind: HookKind::AfterAll(Arc::new(|_| Box::pin(async { Err(TestFailure::msg("afterAll boom")) }))),
  });
  builder.add_test(TestCase {
    prepare: None,
    option_fixtures: None,
    id: TestId {
      file: "fixtures.rs".into(),
      suite: Some("bad_after_all".into()),
      name: "passes".into(),
      ..TestId::default()
    },
    test_fn: Arc::new(|_| Box::pin(async { Ok(()) })),
    fixture_requests: Vec::new(),
    annotations: Vec::new(),
    timeout: None,
    retries: Some(0.into()),
    expected_status: ferridriver_test::model::ExpectedStatus::Pass,
    use_options: None,
    metadata: None,
  });
  let tmp = tempfile::tempdir().expect("tempdir");
  let mut runner = TestRunner::new(
    TestConfig {
      workers: Some(1),
      reporter: Vec::new(),
      output_dir: tmp.path().to_path_buf(),
      ..TestConfig::default()
    },
    CliOverrides::default(),
  );
  assert_ne!(runner.run(builder.build()).await, 0, "afterAll error must fail the run");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runner_seeds_global_fixtures_and_overridable_base_url_for_request() {
  use ferridriver_test::{
    AppServer, CliOverrides, SuiteDef, SuiteMode, TestCase, TestConfig, TestId, TestPlanBuilder, TestRunner,
  };
  use std::any::Any;

  // Bind an ephemeral HTTP server and provide its URL via a seeded `base_url`
  // global fixture — `request.get("/hello")` must automatically resolve against it!
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
  let addr = listener.local_addr().expect("addr");
  let server_task = tokio::spawn(async move {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if let Ok((mut stream, _)) = listener.accept().await {
      let mut buf = [0u8; 512];
      let _ = stream.read(&mut buf).await;
      let _ = stream
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")
        .await;
    }
  });
  let server = AppServer::from_addr(addr, move || {
    Box::pin(async move {
      server_task.abort();
    })
  });

  let mut seeded: rustc_hash::FxHashMap<String, Arc<dyn Any + Send + Sync>> = rustc_hash::FxHashMap::default();
  seeded.insert("base_url".into(), Arc::new(server.base_url().to_string()));
  seeded.insert("shared_secret".into(), Arc::new("top-secret".to_string()));

  let mut builder = TestPlanBuilder::new();
  builder.add_suite(SuiteDef {
    id: "global_suite".into(),
    name: "global_suite".into(),
    file: "fixtures.rs".into(),
    mode: Some(SuiteMode::Parallel),
    ..SuiteDef::default()
  });
  builder.add_test(TestCase {
    prepare: None,
    option_fixtures: None,
    id: TestId {
      file: "fixtures.rs".into(),
      suite: Some("global_suite".into()),
      name: "uses_seeded_global_and_base_url".into(),
      ..TestId::default()
    },
    test_fn: Arc::new(|pool| {
      Box::pin(async move {
        let secret = pool.get::<String>("shared_secret").await?;
        assert_eq!(&*secret, "top-secret");
        let request = pool.get::<ferridriver::http_client::HttpClient>("request").await?;
        let resp = request.get("/hello").await?;
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.text()?, "hello");
        Ok(())
      })
    }),
    fixture_requests: vec!["shared_secret".into(), "request".into()],
    annotations: Vec::new(),
    timeout: None,
    retries: Some(0.into()),
    expected_status: ferridriver_test::model::ExpectedStatus::Pass,
    use_options: None,
    metadata: None,
  });

  let tmp = tempfile::tempdir().expect("tempdir");
  let mut runner = TestRunner::new(
    TestConfig {
      workers: Some(1),
      reporter: Vec::new(),
      output_dir: tmp.path().to_path_buf(),
      ..TestConfig::default()
    },
    CliOverrides::default(),
  )
  .with_global_fixtures(seeded);
  let code = runner.run(builder.build()).await;
  server.shutdown().await;
  assert_eq!(code, 0, "seeded global fixtures and base_url fixture must pass");
}
