//! What runs around a scenario written with Rust steps, and how its run
//! ends. The same table as `ferridriver-test/tests/lifecycle.rs`.

use std::sync::Mutex;

use ferridriver_bdd::prelude::*;
use ferridriver_test::config::{CliOverrides, TestConfig};

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The steps and hooks below write to one log, so one run at a time.
static ONE_RUN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn log() -> std::sync::MutexGuard<'static, Vec<String>> {
  LOG.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn note(event: impl Into<String>) {
  log().push(event.into());
}

#[given("{word} runs")]
async fn runs(_world: &mut BrowserWorld, name: String) {
  note(name);
}

#[before(feature, tags = "@feature-hooks")]
async fn before_feature() {
  note("before feature");
}

#[after(feature, tags = "@feature-hooks")]
async fn after_feature() {
  note("after feature");
}

#[given("I navigate to {string}")]
async fn own_navigation(_world: &mut BrowserWorld, url: String) {
  note(format!("own {url}"));
}

#[given("{word} ends by {string}")]
async fn ends_by(_world: &mut BrowserWorld, name: String, how: String) {
  note(name);
  match how.as_str() {
    "failing" => return Err(step_err!("no")),
    "hanging" => std::future::pending::<()>().await,
    "skipping" => return Err(StepError::skipped("not here")),
    _ => {},
  }
}

#[before(all)]
async fn before_all() {
  note("before all");
}

#[after(all)]
async fn after_all() {
  note("after all");
}

#[before(scenario, tags = "@around")]
async fn before_scenario() {
  note("before");
}

#[after(scenario, tags = "@around")]
async fn after_scenario(world: &mut BrowserWorld) {
  let status = world.test_info().progress.status();
  note(format!("after {}", status.map_or("running", |status| status.as_str())));
}

#[after(scenario, tags = "@stuck")]
async fn stuck_after_scenario() {
  std::future::pending::<()>().await;
}

struct Ran {
  code: i32,
  log: Vec<String>,
}

async fn run_features(feature: &str, config: TestConfig) -> std::io::Result<Ran> {
  let _one = ONE_RUN.lock().await;
  log().clear();
  let dir = tempfile::tempdir()?;
  for (i, feature) in feature.split("---\n").enumerate() {
    std::fs::write(dir.path().join(format!("{i}.feature")), feature)?;
  }
  let mut config = TestConfig {
    features: vec![dir.path().join("*.feature").display().to_string()],
    workers: Some(1),
    reporter: Vec::new(),
    output_dir: dir.path().join("out"),
    ..config
  };
  config.browser.headless = true;
  let code = Box::pin(ferridriver_bdd::run_bdd_with(config, CliOverrides::default())).await;
  let log = log().clone();
  Ok(Ran { code, log })
}

fn run(feature: &str, config: TestConfig) -> std::pin::Pin<Box<dyn Future<Output = std::io::Result<Ran>> + '_>> {
  Box::pin(run_features(feature, config))
}

#[tokio::test(flavor = "multi_thread")]
async fn feature_hooks_run_once_around_their_feature() {
  let ran = run(
    "@feature-hooks\nFeature: f\n  Scenario: one\n    Given first runs\n  Scenario: two\n    Given second runs\n",
    TestConfig::default(),
  )
  .await
  .expect("a run");
  assert_eq!(ran.code, 0);
  assert_eq!(
    ran.log,
    [
      "before all",
      "before feature",
      "first",
      "second",
      "after feature",
      "after all"
    ]
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_selection_without_scenarios_fails_unless_it_may_be_empty() {
  let feature = "Feature: f\n  Scenario: one\n    Given first runs\n";
  let nothing = || TestConfig {
    tags: Some("@nobody".into()),
    ..TestConfig::default()
  };
  assert_eq!(run(feature, nothing()).await.expect("a run").code, 1);
  let allowed = TestConfig {
    pass_with_no_tests: true,
    ..nothing()
  };
  assert_eq!(run(feature, allowed).await.expect("a run").code, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_run_however_a_scenario_ends() {
  for (how, tag, status, code) in [
    ("passing", "", "passed", 0),
    ("failing", "", "failed", 1),
    ("failing", "@fail", "failed", 0),
    ("hanging", "@timeout:2000", "timedOut", 1),
    ("skipping", "", "skipped", 0),
  ] {
    let feature = format!("Feature: f\n  @around {tag}\n  Scenario: one\n    Given it ends by \"{how}\"\n");
    let ran = run(&feature, TestConfig::default()).await.expect("a run");
    let after = format!("after {status}");
    assert_eq!(ran.log, ["before all", "before", "it", &after, "after all"], "{how}");
    assert_eq!(ran.code, code, "{how} {tag}");
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hook_that_never_ends_costs_its_own_scenario() {
  let feature = "Feature: f\n  @stuck\n  Scenario: one\n    Given first runs\n  Scenario: two\n    Given second runs\n";
  let config = TestConfig {
    timeout: 3000,
    ..TestConfig::default()
  };
  let ran = run(feature, config).await.expect("a run");
  assert_eq!(ran.code, 1);
  assert!(ran.log.contains(&"second".to_string()), "{:?}", ran.log);
}

#[tokio::test(flavor = "multi_thread")]
async fn run_hooks_surround_every_feature_of_a_worker() {
  let feature = |name: &str| format!("@feature-hooks\nFeature: {name}\n  Scenario: one\n    Given {name} runs\n");
  let features = [feature("a"), feature("b")].join("---\n");
  let ran = run(&features, TestConfig::default()).await.expect("a run");
  assert_eq!(ran.code, 0);
  assert_eq!(
    ran.log,
    [
      "before all",
      "before feature",
      "a",
      "after feature",
      "before feature",
      "b",
      "after feature",
      "after all"
    ]
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_suite_may_leave_the_built_in_steps_out() {
  let feature = "Feature: f\n  Scenario: one\n    Given I navigate to \"/home\"\n";
  let ambiguous = run(feature, TestConfig::default()).await.expect("a run");
  assert_eq!(ambiguous.code, 1);
  let config = TestConfig {
    builtin_steps: false,
    ..TestConfig::default()
  };
  let own = run(feature, config).await.expect("a run");
  assert_eq!(own.code, 0);
  assert_eq!(own.log, ["before all", "own /home", "after all"]);
}
