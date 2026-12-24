//! What runs around a scenario written with Rust steps, and how its run
//! ends. The same table as `ferridriver-test/tests/lifecycle.rs`.

use std::sync::Mutex;

use ferridriver_bdd::prelude::*;
use ferridriver_test::config::{CliOverrides, TestConfig};

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The steps and hooks below write to one log, so one run at a time.
static ONE_RUN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn note(event: impl Into<String>) {
  LOG.lock().expect("log").push(event.into());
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

struct Ran {
  code: i32,
  log: Vec<String>,
}

async fn run(feature: &str, config: TestConfig, overrides: CliOverrides) -> Ran {
  let _one = ONE_RUN.lock().await;
  LOG.lock().expect("log").clear();
  let dir = tempfile::tempdir().expect("tempdir");
  let path = dir.path().join("case.feature");
  std::fs::write(&path, feature).expect("feature");
  let mut config = TestConfig {
    features: vec![path.display().to_string()],
    workers: Some(1),
    reporter: Vec::new(),
    output_dir: dir.path().join("out"),
    ..config
  };
  config.browser.headless = true;
  let code = Box::pin(ferridriver_bdd::run_bdd_with(config, overrides)).await;
  let log = LOG.lock().expect("log").clone();
  Ran { code, log }
}

#[tokio::test(flavor = "multi_thread")]
async fn feature_hooks_run_once_around_their_feature() {
  let ran = run(
    "@feature-hooks\nFeature: f\n  Scenario: one\n    Given first runs\n  Scenario: two\n    Given second runs\n",
    TestConfig::default(),
    CliOverrides::default(),
  )
  .await;
  assert_eq!(ran.code, 0);
  assert_eq!(ran.log, ["before feature", "first", "second", "after feature"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_selection_without_scenarios_fails_unless_it_may_be_empty() {
  let feature = "Feature: f\n  Scenario: one\n    Given first runs\n";
  let nothing = || TestConfig {
    tags: Some("@nobody".into()),
    ..TestConfig::default()
  };
  assert_eq!(run(feature, nothing(), CliOverrides::default()).await.code, 1);
  let allowed = TestConfig {
    pass_with_no_tests: true,
    ..nothing()
  };
  assert_eq!(run(feature, allowed, CliOverrides::default()).await.code, 0);
}
