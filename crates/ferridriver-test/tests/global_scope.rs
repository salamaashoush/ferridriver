//! `Global` fixtures belong to a run, however many projects it has.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use ferridriver_test::config::{CliOverrides, ProjectConfig, TestConfig};
use ferridriver_test::fixture::Fixture;
use ferridriver_test::model::{ExpectedStatus, SuiteDef, TestCase, TestFailure, TestId, TestPlanBuilder};
use ferridriver_test::prelude::fixture;
use ferridriver_test::reporter::{Reporter, ReporterEvent};
use ferridriver_test::runner::TestRunner;

static SET_UP: AtomicUsize = AtomicUsize::new(0);
static TORN_DOWN: AtomicUsize = AtomicUsize::new(0);
static BROKEN: AtomicBool = AtomicBool::new(false);
static STUCK: AtomicBool = AtomicBool::new(false);

/// The fixtures below are the whole binary's, so one run at a time.
static ONE_RUN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[fixture(scope = "global", auto)]
fn run_wide() -> Result<Fixture<u8>, TestFailure> {
  if BROKEN.load(Ordering::SeqCst) {
    return Err(TestFailure::msg("no database"));
  }
  SET_UP.fetch_add(1, Ordering::SeqCst);
  Ok(Fixture::new(0).on_teardown(|_| async {
    TORN_DOWN.fetch_add(1, Ordering::SeqCst);
    if STUCK.load(Ordering::SeqCst) {
      std::future::pending::<()>().await;
    }
  }))
}

struct RunErrors(Arc<Mutex<Vec<String>>>);

#[async_trait::async_trait]
impl Reporter for RunErrors {
  async fn on_event(&mut self, event: &ReporterEvent) {
    if let ReporterEvent::RunError { error, .. } = event {
      self
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(error.message.clone());
    }
  }
}

struct Ran {
  code: i32,
  errors: Vec<String>,
  bodies: usize,
  set_up: usize,
  torn_down: usize,
}

async fn run(projects: &[&str], timeout: u64) -> std::io::Result<Ran> {
  SET_UP.store(0, Ordering::SeqCst);
  TORN_DOWN.store(0, Ordering::SeqCst);
  let bodies = Arc::new(AtomicUsize::new(0));
  let mut plan = TestPlanBuilder::new();
  plan.add_suite(SuiteDef {
    id: "global_scope.rs".into(),
    name: "global_scope.rs".into(),
    file: "global_scope.rs".into(),
    ..SuiteDef::default()
  });
  let counted = Arc::clone(&bodies);
  plan.add_test(TestCase {
    id: TestId {
      file: "global_scope.rs".into(),
      suite: Some("global_scope.rs".into()),
      name: "uses the run".into(),
      ..TestId::default()
    },
    test_fn: Arc::new(move |pool| {
      let bodies = Arc::clone(&counted);
      Box::pin(async move {
        pool.get::<u8>("run_wide").await?;
        bodies.fetch_add(1, Ordering::SeqCst);
        Ok(())
      })
    }),
    prepare: None,
    option_fixtures: None,
    fixture_requests: Vec::new(),
    annotations: Vec::new(),
    timeout: None,
    retries: None,
    expected_status: ExpectedStatus::Pass,
    use_options: None,
    metadata: None,
  });

  let out = tempfile::tempdir()?;
  let config = TestConfig {
    timeout,
    workers: Some(2),
    reporter: Vec::new(),
    output_dir: out.path().to_path_buf(),
    projects: projects
      .iter()
      .map(|name| ProjectConfig {
        name: (*name).into(),
        ..ProjectConfig::default()
      })
      .collect(),
    ..TestConfig::default()
  };
  let errors = Arc::new(Mutex::new(Vec::new()));
  let mut runner = TestRunner::new(config, CliOverrides::default());
  runner.add_reporter(Box::new(RunErrors(Arc::clone(&errors))));
  let code = Box::pin(runner.run(plan.build())).await;
  let errors = std::mem::take(&mut *errors.lock().unwrap_or_else(PoisonError::into_inner));
  Ok(Ran {
    code,
    errors,
    bodies: bodies.load(Ordering::SeqCst),
    set_up: SET_UP.load(Ordering::SeqCst),
    torn_down: TORN_DOWN.load(Ordering::SeqCst),
  })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_global_fixture_is_set_up_once_for_all_projects() {
  let _one = ONE_RUN.lock().await;
  for projects in [&[][..], &["a", "b", "c"]] {
    let ran = Box::pin(run(projects, 5000)).await.expect("a run");
    assert_eq!((ran.code, ran.bodies), (0, projects.len().max(1)));
    assert_eq!((ran.set_up, ran.torn_down), (1, 1), "{projects:?}");
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_global_fixture_that_fails_says_so_and_runs_nothing() {
  let _one = ONE_RUN.lock().await;
  BROKEN.store(true, Ordering::SeqCst);
  for projects in [&[][..], &["a", "b"]] {
    let ran = Box::pin(run(projects, 5000)).await.expect("a run");
    assert_eq!((ran.code, ran.bodies), (1, 0), "{projects:?}");
    assert_eq!(ran.errors.len(), 1, "{:?}", ran.errors);
    assert!(ran.errors[0].contains("no database"), "{:?}", ran.errors);
  }
  BROKEN.store(false, Ordering::SeqCst);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_global_fixture_that_never_tears_down_does_not_hold_the_run() {
  let _one = ONE_RUN.lock().await;
  STUCK.store(true, Ordering::SeqCst);
  for projects in [&[][..], &["a", "b"]] {
    let ended = tokio::time::timeout(std::time::Duration::from_secs(20), Box::pin(run(projects, 300)));
    let ran = ended.await.expect("the run ends").expect("a run");
    assert_eq!(ran.bodies, projects.len().max(1));
    assert_ne!(ran.code, 0);
    assert!(ran.errors[0].contains("'run_wide' exceeded"), "{:?}", ran.errors);
  }
  STUCK.store(false, Ordering::SeqCst);
}
