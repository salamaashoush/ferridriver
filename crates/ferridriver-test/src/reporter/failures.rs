//! `failures` reporter — prints failures and successful retries as they
//! occur, followed by the final summary, with no progress output for
//! passing or skipped tests. Mirrors Playwright 1.65's `failures`
//! reporter.

use async_trait::async_trait;

use super::base::{self, Out, ResultCollector, Screen};
use super::{Reporter, ReporterEvent};
use crate::config::ReportSlowTestsConfig;
use crate::model::{ExpectedStatus, TestStatus};

/// Terminal reporter that stays silent on passing and skipped tests,
/// printing each failure and successful retry as it occurs, followed by
/// the final summary.
pub struct FailuresReporter {
  /// Where this reporter writes. Redirectable so a test can read back
  /// exactly what a run would have printed.
  out: Out,
  screen: Screen,
  collector: ResultCollector,
  slow_tests_config: Option<ReportSlowTestsConfig>,
  failures: usize,
}

impl FailuresReporter {
  #[must_use]
  pub fn new() -> Self {
    Self {
      out: Out::default(),
      screen: Screen::detect(),
      collector: ResultCollector::new(),
      slow_tests_config: Some(ReportSlowTestsConfig::default()),
      failures: 0,
    }
  }

  #[must_use]
  pub fn with_slow_tests_config(mut self, config: Option<ReportSlowTestsConfig>) -> Self {
    self.slow_tests_config = config;
    self
  }

  /// Render without ANSI escapes and at a fixed width.
  #[must_use]
  pub fn with_plain_screen(mut self) -> Self {
    self.screen = Screen::plain();
    self
  }

  /// Send this reporter's output to `out` instead of stdout.
  #[must_use]
  pub fn with_output(mut self, out: Out) -> Self {
    self.out = out;
    self
  }
}

impl Default for FailuresReporter {
  fn default() -> Self {
    Self::new()
  }
}

#[async_trait]
impl Reporter for FailuresReporter {
  fn prints_to_stdio(&self) -> bool {
    true
  }

  async fn on_event(&mut self, event: &ReporterEvent) {
    self.collector.observe(event);
    let screen = self.screen;

    match event {
      ReporterEvent::RunStarted {
        total_tests,
        num_workers,
        metadata,
        ..
      } => {
        let msg = base::starting_message(screen, *total_tests, *num_workers, metadata);
        if !msg.is_empty() {
          self.out.write(&format!("{msg}\n"));
        }
      },
      ReporterEvent::RunError { error, .. } => {
        self
          .out
          .write(&format!("\n{}\n", screen.red(&base::format_error(screen, error))));
      },
      ReporterEvent::TestFinished { outcome } => {
        if outcome.status == TestStatus::Skipped {
          return;
        }
        let matched_expected = match outcome.expected_status {
          ExpectedStatus::Pass => outcome.status == TestStatus::Passed,
          ExpectedStatus::Fail => outcome.status == TestStatus::Failed,
        };
        if matched_expected {
          if outcome.attempt > 1 {
            let retry = outcome.attempt - 1;
            let title = base::format_test_title(outcome);
            let dur = base::ms_to_string(outcome.duration);
            self.out.write(&format!(
              "  {} {title} {} {}\n",
              screen.green("\u{2713}"),
              screen.yellow(&format!("(retry #{retry})")),
              screen.dim(&format!("({dur})")),
            ));
          }
          return;
        }
        self.failures += 1;
        let body = base::format_attempt_failure(screen, outcome, Some(self.failures));
        self.out.write(&body);
      },
      ReporterEvent::RunFinished { .. } => {
        self.out.write(&base::epilogue(
          screen,
          &self.collector,
          self.slow_tests_config.as_ref(),
          false,
        ));
      },
      _ => {},
    }
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::time::Duration;

  use super::*;
  use crate::model::{TestFailure, TestId, TestOutcome};
  use crate::reporter::{RunStatus, TestOutputEvent};

  fn id(name: &str) -> TestId {
    TestId {
      root_path: None,
      repeat_each_index: 0,
      file: "tests/auth.spec.ts".into(),
      suite: None,
      name: name.into(),
      line: Some(7),
      column: Some(3),
    }
  }

  fn passing(name: &str, attempt: u32, max_attempts: u32) -> Arc<TestOutcome> {
    Arc::new(TestOutcome {
      test_id: id(name),
      status: TestStatus::Passed,
      attempt,
      max_attempts,
      duration: Duration::from_millis(25),
      ..Default::default()
    })
  }

  fn failing(name: &str, attempt: u32, max_attempts: u32) -> Arc<TestOutcome> {
    let failure = TestFailure {
      message: format!("{name} failed on attempt {attempt}"),
      stack: None,
      diff: None,
      screenshot: None,
      error_context: None,
    };
    Arc::new(TestOutcome {
      test_id: id(name),
      status: TestStatus::Failed,
      attempt,
      max_attempts,
      errors: vec![failure.clone()],
      error: Some(failure),
      duration: Duration::from_millis(50),
      ..Default::default()
    })
  }

  fn skipped(name: &str) -> Arc<TestOutcome> {
    Arc::new(TestOutcome {
      test_id: id(name),
      status: TestStatus::Skipped,
      ..Default::default()
    })
  }

  async fn run(total: usize, events: Vec<ReporterEvent>) -> String {
    let (out, held) = Out::buffer();
    let mut reporter = FailuresReporter::new().with_plain_screen().with_output(out);
    reporter
      .on_event(&ReporterEvent::RunStarted {
        total_tests: total,
        num_workers: 2,
        metadata: serde_json::Value::Null,
        start_time: std::time::SystemTime::UNIX_EPOCH,
        preamble: Arc::new(crate::reporter::api::RunPreamble::empty()),
      })
      .await;
    for event in &events {
      reporter.on_event(event).await;
    }
    reporter
      .on_event(&ReporterEvent::RunFinished {
        total,
        passed: 0,
        failed: 0,
        skipped: 0,
        flaky: 0,
        duration: Duration::from_millis(400),
        status: RunStatus::Passed,
      })
      .await;
    held.lock().expect("buffer").clone()
  }

  #[tokio::test]
  async fn passing_and_skipped_tests_produce_no_progress_output() {
    let text = run(
      2,
      vec![
        ReporterEvent::TestStarted {
          project: String::new(),
          test_id: id("silent pass"),
          attempt: 1,
          worker_id: 0,
        },
        ReporterEvent::TestOutput(Arc::new(TestOutputEvent {
          project: String::new(),
          test_id: id("silent pass"),
          stderr: false,
          text: "noisy log\n".into(),
        })),
        ReporterEvent::TestFinished {
          outcome: passing("silent pass", 1, 1),
        },
        ReporterEvent::TestFinished {
          outcome: skipped("skipped test"),
        },
      ],
    )
    .await;
    assert!(!text.contains("silent pass"), "passing test must not print: {text}");
    assert!(!text.contains("skipped test"), "skipped test must not print: {text}");
    assert!(
      !text.contains("noisy log"),
      "passing test output must not print: {text}"
    );
    assert!(text.contains("1 passed"), "summary still prints: {text}");
    assert!(text.contains("1 skipped"), "summary still prints: {text}");
  }

  #[tokio::test]
  async fn prints_failures_and_successful_retries_as_they_occur() {
    let text = run(
      2,
      vec![
        ReporterEvent::TestFinished {
          outcome: failing("flaky login", 1, 2),
        },
        ReporterEvent::TestFinished {
          outcome: passing("flaky login", 2, 2),
        },
        ReporterEvent::TestFinished {
          outcome: failing("broken checkout", 1, 1),
        },
      ],
    )
    .await;
    let first_fail = text
      .find("1) tests/auth.spec.ts:7:3 › flaky login")
      .expect("first fail");
    let retry_pass = text
      .find("✓ tests/auth.spec.ts:7:3 › flaky login (retry #1) (25ms)")
      .expect("retry pass");
    let second_fail = text
      .find("2) tests/auth.spec.ts:7:3 › broken checkout")
      .expect("second fail");
    assert!(first_fail < retry_pass && retry_pass < second_fail, "order: {text}");
    assert!(text.contains("flaky login failed on attempt 1"), "{text}");
    assert!(text.contains("broken checkout failed on attempt 1"), "{text}");
    assert!(text.contains("1 failed"), "{text}");
    assert!(text.contains("1 flaky"), "{text}");
  }

  #[tokio::test]
  async fn expected_failure_is_not_printed_as_failure() {
    let mut expected_fail = (*failing("known bug", 1, 1)).clone();
    expected_fail.expected_status = ExpectedStatus::Fail;
    let text = run(
      1,
      vec![ReporterEvent::TestFinished {
        outcome: Arc::new(expected_fail),
      }],
    )
    .await;
    assert!(!text.contains("known bug"), "{text}");
    assert!(text.contains("1 passed"), "{text}");
  }
}
