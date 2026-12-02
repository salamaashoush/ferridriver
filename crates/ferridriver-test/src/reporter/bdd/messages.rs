//! Cucumber Messages reporter: NDJSON event stream per the Cucumber Messages protocol.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;

use crate::reporter::{Reporter, ReporterEvent};

pub struct CucumberMessagesReporter {
  output_path: PathBuf,
  writer: Option<BufWriter<File>>,
  write_error: Option<std::io::Error>,
}

// ── Wire envelopes ──

#[derive(serde::Serialize)]
struct Timestamp {
  seconds: u64,
  nanos: u32,
}

#[derive(serde::Serialize)]
enum Envelope<'a> {
  #[serde(rename = "testRunStarted")]
  RunStarted(TestRunStarted),
  #[serde(rename = "testCaseStarted")]
  CaseStarted(TestCaseStarted<'a>),
  #[serde(rename = "testStepFinished")]
  StepFinished(TestStepFinished<'a>),
  #[serde(rename = "testCaseFinished")]
  CaseFinished(TestCaseFinished<'a>),
  #[serde(rename = "testRunFinished")]
  RunFinished(TestRunFinished),
}

#[derive(serde::Serialize)]
struct TestRunStarted {
  timestamp: Timestamp,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TestCaseStarted<'a> {
  id: &'a str,
  test_case_id: &'a str,
  attempt: u32,
  timestamp: Timestamp,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TestStepFinished<'a> {
  test_step_id: &'a str,
  test_case_started_id: &'a str,
  test_step_result: TestStepResult<'a>,
  timestamp: Timestamp,
}

#[derive(serde::Serialize)]
struct TestStepResult<'a> {
  status: &'static str,
  duration: Timestamp,
  message: Option<&'a str>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TestCaseFinished<'a> {
  test_case_started_id: &'a str,
  timestamp: Timestamp,
  will_be_retried: bool,
}

#[derive(serde::Serialize)]
struct TestRunFinished {
  timestamp: Timestamp,
  success: bool,
}

impl CucumberMessagesReporter {
  #[must_use]
  pub fn new(output_path: PathBuf) -> Self {
    Self {
      output_path,
      writer: None,
      write_error: None,
    }
  }

  fn ensure_writer(&mut self) -> Option<&mut BufWriter<File>> {
    if self.write_error.is_some() {
      return None;
    }
    if self.writer.is_none() {
      if let Some(parent) = self.output_path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = std::fs::create_dir_all(parent)
      {
        self.write_error = Some(err);
        return None;
      }
      match File::create(&self.output_path) {
        Ok(file) => self.writer = Some(BufWriter::new(file)),
        Err(err) => {
          self.write_error = Some(err);
          return None;
        },
      }
    }
    self.writer.as_mut()
  }

  fn write_envelope(&mut self, envelope: &Envelope<'_>) {
    let Some(writer) = self.ensure_writer() else {
      return;
    };
    let result = serde_json::to_writer(&mut *writer, envelope)
      .map_err(std::io::Error::from)
      .and_then(|()| writer.write_all(b"\n"));
    if let Err(err) = result {
      self.write_error = Some(err);
    }
  }
}

#[async_trait::async_trait]
impl Reporter for CucumberMessagesReporter {
  async fn on_event(&mut self, event: &ReporterEvent) {
    match event {
      ReporterEvent::TestStarted { test_id, attempt, .. } => {
        let key = test_id.execution_key();
        self.write_envelope(&Envelope::CaseStarted(TestCaseStarted {
          id: &key,
          test_case_id: &key,
          attempt: *attempt,
          timestamp: timestamp_now(),
        }));
      },
      ReporterEvent::StepFinished(event) => {
        if !event.category.is_visible() {
          return;
        }
        let status = if event.error.is_some() { "FAILED" } else { "PASSED" };
        let key = event.test_id.execution_key();
        self.write_envelope(&Envelope::StepFinished(TestStepFinished {
          test_step_id: &event.step_id,
          test_case_started_id: &key,
          test_step_result: TestStepResult {
            status,
            duration: Timestamp {
              seconds: event.duration.as_secs(),
              nanos: event.duration.subsec_nanos(),
            },
            message: event.error.as_deref(),
          },
          timestamp: timestamp_now(),
        }));
      },
      ReporterEvent::TestFinished { outcome } => {
        let key = outcome.test_id.execution_key();
        // `willBeRetried` is about *this* attempt: only a failure with
        // attempts left is retried. Reporting it for a passing test made
        // every scenario look flaky to a Cucumber consumer.
        let will_be_retried = outcome.status.is_failure() && outcome.attempt < outcome.max_attempts;
        self.write_envelope(&Envelope::CaseFinished(TestCaseFinished {
          test_case_started_id: &key,
          timestamp: timestamp_now(),
          will_be_retried,
        }));
      },
      ReporterEvent::RunStarted { .. } => {
        self.write_envelope(&Envelope::RunStarted(TestRunStarted {
          timestamp: timestamp_now(),
        }));
      },
      ReporterEvent::RunFinished { failed, status, .. } => {
        self.write_envelope(&Envelope::RunFinished(TestRunFinished {
          timestamp: timestamp_now(),
          success: *failed == 0 && *status == crate::reporter::RunStatus::Passed,
        }));
      },
      _ => {},
    }
  }

  async fn finalize(&mut self) -> ferridriver::error::Result<()> {
    if let Some(err) = self.write_error.take() {
      return Err(err.into());
    }
    // Empty runs (0 events) still produce the output file cleanly.
    if self.writer.is_none() {
      if let Some(parent) = self.output_path.parent()
        && !parent.as_os_str().is_empty()
      {
        std::fs::create_dir_all(parent)?;
      }
      self.writer = Some(BufWriter::new(File::create(&self.output_path)?));
    }
    if let Some(writer) = self.writer.as_mut() {
      writer.flush()?;
    }
    tracing::info!("Cucumber Messages written to {}", self.output_path.display());
    Ok(())
  }
}

fn timestamp_now() -> Timestamp {
  let d = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .unwrap_or_default();
  Timestamp {
    seconds: d.as_secs(),
    nanos: d.subsec_nanos(),
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::time::Duration;

  use super::*;
  use crate::model::{StepCategory, TestId, TestOutcome, TestStatus, TestStep};
  use crate::reporter::RunStatus;

  struct ScopedDir(std::path::PathBuf);
  impl Drop for ScopedDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  fn scoped(name: &str) -> ScopedDir {
    let path = std::env::temp_dir().join(format!("ferri-bdd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("temp dir");
    ScopedDir(path)
  }

  fn scenario(name: &str, status: TestStatus, steps: Vec<TestStep>) -> Arc<TestOutcome> {
    Arc::new(TestOutcome {
      test_id: TestId {
        root_path: None,
        repeat_each_index: 0,
        file: "features/login.feature".into(),
        suite: Some("Login".into()),
        name: name.into(),
        line: Some(4),
        column: None,
      },
      status,
      duration: Duration::from_millis(60),
      max_attempts: 1,
      steps,
      ..Default::default()
    })
  }

  fn run_finished(failed: usize, status: RunStatus) -> ReporterEvent {
    ReporterEvent::RunFinished {
      total: 1,
      passed: usize::from(failed == 0),
      failed,
      skipped: 0,
      flaky: 0,
      duration: Duration::from_millis(90),
      status,
    }
  }

  fn messages_of(path: &std::path::Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
      .expect("read ndjson")
      .lines()
      .filter(|line| !line.trim().is_empty())
      .map(|line| serde_json::from_str(line).expect("parse ndjson line"))
      .collect()
  }

  #[tokio::test]
  async fn a_passing_scenario_is_not_marked_for_retry() {
    // The bug this guards: `willBeRetried` was `attempt < max_attempts`,
    // so every passing scenario in a suite with retries claimed it would
    // be retried.
    let dir = scoped("messages-retry");
    let path = dir.0.join("m.ndjson");
    let mut reporter = CucumberMessagesReporter::new(path.clone());
    let mut passed = (*scenario("signs in", TestStatus::Passed, Vec::new())).clone();
    passed.attempt = 1;
    passed.max_attempts = 3;

    reporter
      .on_event(&ReporterEvent::TestFinished {
        outcome: Arc::new(passed),
      })
      .await;
    reporter.finalize().await.expect("finalize");

    let finished = messages_of(&path)
      .into_iter()
      .find(|m| m.get("testCaseFinished").is_some())
      .expect("testCaseFinished");
    assert_eq!(finished["testCaseFinished"]["willBeRetried"], false);
  }

  #[tokio::test]
  async fn a_failing_attempt_with_retries_left_is_marked() {
    let dir = scoped("messages-willretry");
    let path = dir.0.join("m.ndjson");
    let mut reporter = CucumberMessagesReporter::new(path.clone());
    let mut failed = (*scenario("signs in", TestStatus::Failed, Vec::new())).clone();
    failed.attempt = 1;
    failed.max_attempts = 2;

    reporter
      .on_event(&ReporterEvent::TestFinished {
        outcome: Arc::new(failed),
      })
      .await;
    reporter.finalize().await.expect("finalize");

    let finished = messages_of(&path)
      .into_iter()
      .find(|m| m.get("testCaseFinished").is_some())
      .expect("testCaseFinished");
    assert_eq!(finished["testCaseFinished"]["willBeRetried"], true);
  }

  #[tokio::test]
  async fn the_run_reports_whether_it_actually_succeeded() {
    // `success` used to be hardcoded true, so a failing run told every
    // Cucumber consumer it had passed.
    for (failed, status, expected) in [(0_usize, RunStatus::Passed, true), (1, RunStatus::Failed, false)] {
      let dir = scoped(&format!("messages-success-{failed}"));
      let path = dir.0.join("m.ndjson");
      let mut reporter = CucumberMessagesReporter::new(path.clone());
      reporter.on_event(&run_finished(failed, status)).await;
      reporter.finalize().await.expect("finalize");

      let run = messages_of(&path)
        .into_iter()
        .find(|m| m.get("testRunFinished").is_some())
        .expect("testRunFinished");
      assert_eq!(run["testRunFinished"]["success"], expected, "failed={failed}");
    }
  }

  #[tokio::test]
  async fn a_step_result_records_its_status_and_duration() {
    let dir = scoped("messages-steps");
    let path = dir.0.join("m.ndjson");
    let mut reporter = CucumberMessagesReporter::new(path.clone());
    reporter
      .on_event(&ReporterEvent::StepFinished(Arc::new(
        crate::reporter::StepFinishedEvent {
          project: String::new(),
          test_id: TestId {
            root_path: None,
            repeat_each_index: 0,
            file: "features/login.feature".into(),
            suite: Some("Login".into()),
            name: "signs in".into(),
            line: Some(4),
            column: None,
          },
          step_id: "s1".into(),
          title: "Given a user".into(),
          category: StepCategory::TestStep,
          duration: Duration::from_millis(1_500),
          error: None,
          metadata: None,
          annotations: Vec::new(),
        },
      )))
      .await;
    reporter.finalize().await.expect("finalize");

    let step = messages_of(&path)
      .into_iter()
      .find(|m| m.get("testStepFinished").is_some())
      .expect("testStepFinished");
    let result = &step["testStepFinished"]["testStepResult"];
    assert_eq!(result["status"], "PASSED");
    assert_eq!(result["duration"]["seconds"], 1);
    assert_eq!(result["duration"]["nanos"], 500_000_000_u64);
  }

  #[tokio::test]
  async fn empty_run_creates_an_empty_ndjson_file() {
    let dir = scoped("messages-empty");
    let path = dir.0.join("nested").join("empty.ndjson");
    let mut reporter = CucumberMessagesReporter::new(path.clone());
    reporter.finalize().await.expect("finalize");

    assert!(path.exists(), "empty run still creates output file");
    assert_eq!(messages_of(&path), Vec::<serde_json::Value>::new());
  }

  #[tokio::test]
  async fn full_lifecycle_streams_expected_ndjson_schema() {
    let dir = scoped("messages-lifecycle");
    let path = dir.0.join("nested").join("stream.ndjson");
    let mut reporter = CucumberMessagesReporter::new(path.clone());
    let outcome = scenario("signs in", TestStatus::Failed, Vec::new());
    let test_id = outcome.test_id.clone();
    let expected_key = test_id.execution_key();

    reporter
      .on_event(&ReporterEvent::RunStarted {
        total_tests: 1,
        num_workers: 1,
        metadata: serde_json::Value::Null,
        start_time: std::time::SystemTime::UNIX_EPOCH,
        preamble: Arc::new(crate::reporter::api::RunPreamble::empty()),
      })
      .await;
    reporter
      .on_event(&ReporterEvent::TestStarted {
        test_id: test_id.clone(),
        project: String::new(),
        attempt: 0,
        worker_id: 0,
      })
      .await;
    // Invisible step should not produce an envelope.
    reporter
      .on_event(&ReporterEvent::StepFinished(Arc::new(
        crate::reporter::StepFinishedEvent {
          project: String::new(),
          test_id: test_id.clone(),
          step_id: "hidden".into(),
          title: "internal".into(),
          category: StepCategory::PwApi,
          duration: Duration::from_millis(5),
          error: None,
          metadata: None,
          annotations: Vec::new(),
        },
      )))
      .await;
    reporter
      .on_event(&ReporterEvent::StepFinished(Arc::new(
        crate::reporter::StepFinishedEvent {
          project: String::new(),
          test_id: test_id.clone(),
          step_id: "s-fail".into(),
          title: "Then it works".into(),
          category: StepCategory::TestStep,
          duration: Duration::from_millis(250),
          error: Some("boom".into()),
          metadata: None,
          annotations: Vec::new(),
        },
      )))
      .await;
    reporter.on_event(&ReporterEvent::TestFinished { outcome }).await;
    reporter.on_event(&run_finished(1, RunStatus::Failed)).await;
    reporter.finalize().await.expect("finalize");

    let msgs = messages_of(&path);
    assert_eq!(msgs.len(), 5);
    assert!(msgs[0]["testRunStarted"]["timestamp"]["seconds"].is_u64());
    assert_eq!(msgs[1]["testCaseStarted"]["id"], expected_key);
    assert_eq!(msgs[1]["testCaseStarted"]["testCaseId"], expected_key);
    assert_eq!(msgs[1]["testCaseStarted"]["attempt"], 0);
    assert_eq!(msgs[2]["testStepFinished"]["testStepId"], "s-fail");
    assert_eq!(msgs[2]["testStepFinished"]["testCaseStartedId"], expected_key);
    assert_eq!(msgs[2]["testStepFinished"]["testStepResult"]["status"], "FAILED");
    assert_eq!(msgs[2]["testStepFinished"]["testStepResult"]["message"], "boom");
    assert_eq!(msgs[3]["testCaseFinished"]["testCaseStartedId"], expected_key);
    assert_eq!(msgs[3]["testCaseFinished"]["willBeRetried"], false);
    assert_eq!(msgs[4]["testRunFinished"]["success"], false);
  }
}
