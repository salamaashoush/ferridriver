//! Benchmark runner overhead for tests that never request browser fixtures.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferridriver_test::config::{CliOverrides, ReporterConfig, TestConfig};
use ferridriver_test::model::*;
use ferridriver_test::runner::TestRunner;

fn make_test(i: usize) -> TestCase {
  TestCase {
    prepare: None,
    option_fixtures: None,
    metadata: None,
    id: TestId {
      root_path: None,
      repeat_each_index: 0,
      file: "bench_lazy_browser.rs".into(),
      suite: Some("no_browser".into()),
      name: format!("case_{i:03}"),
      line: None,
      column: None,
    },
    test_fn: Arc::new(move |_| Box::pin(async move { Ok(()) })),
    fixture_requests: Vec::new(),
    annotations: Vec::new(),
    timeout: Some(Duration::from_secs(5)),
    retries: None,
    expected_status: ExpectedStatus::Pass,
    use_options: None,
  }
}

/// Run `num_tests` no-browser tests on `num_workers` workers. Returns the
/// line that reports the run.
async fn run_bench(label: &str, num_tests: usize, num_workers: u32) -> String {
  let plan = TestPlan {
    documents: std::sync::Arc::default(),
    repetitions_expanded: false,
    suites: vec![TestSuite {
      name: "no_browser".into(),
      file: "bench_lazy_browser.rs".into(),
      tests: (0..num_tests).map(make_test).collect(),
      annotations: Vec::new(),
      scope: std::sync::Arc::new(ferridriver_test::model::SuiteScope {
        mode: Some(SuiteMode::Parallel),
        ..Default::default()
      }),
    }],
    total_tests: num_tests,
    shard: None,
    fully_parallel: true,
  };

  let config = TestConfig {
    workers: Some(num_workers),
    timeout: 5_000,
    reporter: vec![ReporterConfig {
      name: "none".into(),
      options: std::collections::BTreeMap::new(),
    }],
    ..Default::default()
  };

  let mut runner = TestRunner::new(config, CliOverrides::default());
  let started = Instant::now();
  let exit_code = runner.run(plan).await;
  let elapsed = started.elapsed();
  assert_eq!(exit_code, 0);
  let per_test_us = elapsed.as_secs_f64() * 1_000_000.0 / f64::from(u32::try_from(num_tests).unwrap_or(u32::MAX));
  format!("  {label:<28} {num_tests:>4} tests, {num_workers} workers => {elapsed:>6.0?}, {per_test_us:>6.1} us/test")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "benchmark, not for CI"]
async fn bench_no_browser_lazy_launch() {
  println!("\n=== no-browser runner benchmark ===\n");
  println!("{}", Box::pin(run_bench("100 no-browser", 100, 4)).await);
  println!("{}", Box::pin(run_bench("500 no-browser", 500, 8)).await);
  println!("\n=== end ===\n");
}
