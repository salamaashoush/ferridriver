//! Cucumber Messages reporter: NDJSON event stream per the Cucumber Messages protocol.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;

use super::envelopes::Envelopes;
use crate::reporter::{Reporter, ReporterEvent};

pub struct CucumberMessagesReporter {
  output_path: PathBuf,
  envelopes: Envelopes,
  writer: Option<BufWriter<File>>,
  write_error: Option<std::io::Error>,
}

impl CucumberMessagesReporter {
  #[must_use]
  pub fn new(output_path: PathBuf) -> Self {
    Self {
      output_path,
      envelopes: Envelopes::default(),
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

  fn write_envelope(&mut self, envelope: &serde_json::Value) {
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
    for envelope in self.envelopes.of(event) {
      self.write_envelope(&envelope);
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

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::time::{Duration, SystemTime};

  use serde_json::{Value, json};

  use super::*;
  use crate::model::{
    Attachment, AttachmentBody, StepCategory, StepStatus, TestFailure, TestOutcome, TestStatus, TestStep,
  };
  use crate::reporter::api::{PlanDocuments, RunPreamble};
  use crate::reporter::{RunHookOutcome, RunStatus};

  fn started() -> ReporterEvent {
    let messages = vec![
      json!({ "pickle": { "id": "p", "steps": [{ "id": "given" }, { "id": "then" }] } }),
      json!({ "suggestion": { "id": "s", "pickleStepId": "then", "snippets": [] } }),
      json!({ "testCase": { "id": "case", "pickleId": "p", "testSteps": [
        { "id": "1", "hookId": "before" },
        { "id": "2", "pickleStepId": "given" },
        { "id": "3", "pickleStepId": "then" },
      ] } }),
    ];
    ReporterEvent::RunStarted {
      total_tests: 1,
      num_workers: 1,
      metadata: Value::Null,
      start_time: SystemTime::UNIX_EPOCH,
      preamble: Arc::new(RunPreamble {
        documents: vec![PlanDocuments {
          projects: vec!["chromium".into(), "firefox".into()],
          messages,
        }],
        ..RunPreamble::empty()
      }),
    }
  }

  fn step(metadata: Value, status: StepStatus, error: Option<&str>) -> TestStep {
    TestStep {
      step_id: format!("step of {metadata}"),
      title: "a step".into(),
      category: StepCategory::TestStep,
      duration: Duration::from_millis(1_500),
      subtitle: None,
      params: None,
      start_time: SystemTime::UNIX_EPOCH,
      status,
      error: error.map(str::to_string),
      location: None,
      annotations: Vec::new(),
      parent_step_id: None,
      metadata: Some(metadata),
      steps: Vec::new(),
    }
  }

  fn before() -> TestStep {
    step(json!({ "bdd_hook": "before" }), StepStatus::Passed, None)
  }

  fn given(status: StepStatus, error: Option<&str>) -> TestStep {
    step(json!({ "bdd_step": "given" }), status, error)
  }

  fn outcome(status: TestStatus, steps: Vec<TestStep>) -> TestOutcome {
    TestOutcome {
      status,
      steps,
      project_name: "chromium".into(),
      case_metadata: Some(json!({ "pickleId": "p" })),
      max_attempts: 1,
      ..TestOutcome::default()
    }
  }

  fn finished(outcome: TestOutcome) -> ReporterEvent {
    ReporterEvent::TestFinished {
      outcome: Arc::new(outcome),
    }
  }

  /// What the report of `events` holds, by envelope.
  async fn report(events: Vec<ReporterEvent>) -> Vec<(String, Value)> {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("nested").join("m.ndjson");
    let mut reporter = CucumberMessagesReporter::new(path.clone());
    for event in events {
      reporter.on_event(&event).await;
    }
    reporter.finalize().await.expect("finalize");
    let text = std::fs::read_to_string(&path).expect("the report");
    let envelopes = text.lines().map(|line| {
      let envelope: serde_json::Map<String, Value> = serde_json::from_str(line).expect("an envelope");
      envelope.into_iter().next().expect("one message")
    });
    envelopes.collect()
  }

  fn all<'a>(report: &'a [(String, Value)], kind: &str) -> Vec<&'a Value> {
    report
      .iter()
      .filter(|(name, _)| name == kind)
      .map(|(_, message)| message)
      .collect()
  }

  fn statuses(report: &[(String, Value)]) -> Vec<&str> {
    let finished = all(report, "testStepFinished").into_iter();
    finished
      .filter_map(|step| step["testStepResult"]["status"].as_str())
      .collect()
  }

  #[tokio::test]
  async fn a_step_the_run_never_reached_is_skipped() {
    let failed = given(StepStatus::Failed, Some("TypeError: x is not a function"));
    let report = report(vec![
      started(),
      finished(outcome(TestStatus::Failed, vec![before(), failed])),
    ])
    .await;
    assert_eq!(statuses(&report), ["PASSED", "FAILED", "SKIPPED"]);
    let result = &all(&report, "testStepFinished")[1]["testStepResult"];
    assert_eq!(result["duration"], json!({ "seconds": 1, "nanos": 500_000_000 }));
    assert_eq!(result["exception"]["type"], "TypeError");
    assert_eq!(result["exception"]["message"], "x is not a function");
  }

  #[tokio::test]
  async fn an_undefined_step_comes_with_its_suggestion() {
    let metadata = json!({ "bdd_step": "then", "bdd_status": "UNDEFINED" });
    let undefined = step(metadata, StepStatus::Pending, Some("undefined step"));
    let steps = vec![before(), given(StepStatus::Passed, None), undefined];
    let report = report(vec![started(), finished(outcome(TestStatus::Failed, steps))]).await;
    assert_eq!(statuses(&report), ["PASSED", "PASSED", "UNDEFINED"]);
    assert_eq!(all(&report, "suggestion").len(), 1);
  }

  #[tokio::test]
  async fn a_failure_around_the_steps_is_told_by_the_last_one_that_ran() {
    let mut torn = outcome(TestStatus::Failed, vec![before(), given(StepStatus::Passed, None)]);
    torn.error = Some(TestFailure::msg("the fixture did not close"));
    let report = report(vec![started(), finished(torn)]).await;
    assert_eq!(statuses(&report), ["PASSED", "FAILED", "SKIPPED"]);
    let result = &all(&report, "testStepFinished")[1]["testStepResult"];
    assert_eq!(result["message"], "the fixture did not close");
  }

  #[tokio::test]
  async fn attempts_share_a_case_and_projects_do_not() {
    let attempt = |project: &str, attempt, status| {
      let mut outcome = outcome(status, vec![before()]);
      outcome.project_name = project.into();
      outcome.attempt = attempt;
      outcome.max_attempts = 2;
      finished(outcome)
    };
    let report = report(vec![
      started(),
      attempt("chromium", 1, TestStatus::Failed),
      attempt("chromium", 2, TestStatus::Passed),
      attempt("firefox", 1, TestStatus::Passed),
    ])
    .await;
    assert_eq!(all(&report, "testCase").len(), 2);
    let started = all(&report, "testCaseStarted");
    let attempts: Vec<&Value> = started.iter().map(|case| &case["attempt"]).collect();
    assert_eq!(attempts, [0, 1, 0]);
    let retried = all(&report, "testCaseFinished").into_iter();
    let retried: Vec<&Value> = retried.map(|case| &case["willBeRetried"]).collect();
    assert_eq!(retried, [true, false, false]);
  }

  #[tokio::test]
  async fn attachments_belong_to_the_step_that_made_them() {
    let step = given(StepStatus::Passed, None);
    let attachment = |name: &str, content_type: &str, body: &[u8], step_id: Option<&str>| Attachment {
      name: name.into(),
      content_type: content_type.into(),
      body: AttachmentBody::Bytes(body.to_vec()),
      step_id: step_id.map(str::to_string),
    };
    let mut passed = outcome(TestStatus::Passed, vec![before(), step.clone()]);
    passed.attachments = vec![
      attachment("log", "text/x.cucumber.log+plain", b"hello", Some(&step.step_id)),
      attachment("dot.png", "image/png", &[0x89, 0x50], None),
    ];
    let report = report(vec![started(), finished(passed)]).await;
    let attachments = all(&report, "attachment");
    assert_eq!(attachments[0]["testStepId"], "2 chromium");
    assert_eq!(attachments[0]["body"], "hello");
    assert_eq!(attachments[0]["contentEncoding"], "IDENTITY");
    assert_eq!(attachments[0].get("fileName"), None);
    assert_eq!(attachments[1]["body"], "iVA=");
    assert_eq!(attachments[1]["contentEncoding"], "BASE64");
    assert_eq!(attachments[1]["fileName"], "dot.png");
  }

  #[tokio::test]
  async fn a_scenario_a_failed_run_hook_kept_from_running_is_left_out() {
    let hook = ReporterEvent::RunHookFinished(Arc::new(RunHookOutcome {
      hook_id: "all".into(),
      project: "chromium".into(),
      worker_id: 0,
      error: Some("no database".into()),
      start_time: SystemTime::UNIX_EPOCH,
      duration: Duration::ZERO,
      attachments: Vec::new(),
    }));
    let report = report(vec![started(), hook, finished(outcome(TestStatus::Failed, Vec::new()))]).await;
    assert_eq!(all(&report, "testCaseStarted").len(), 0);
    let result = &all(&report, "testRunHookFinished")[0]["result"];
    assert_eq!(result["status"], "FAILED");
    assert_eq!(result["message"], "no database");
  }

  #[tokio::test]
  async fn the_run_reports_whether_it_succeeded() {
    for (status, expected) in [(RunStatus::Passed, true), (RunStatus::Failed, false)] {
      let run = ReporterEvent::RunFinished {
        total: 1,
        passed: 1,
        failed: 0,
        skipped: 0,
        flaky: 0,
        duration: Duration::ZERO,
        status,
      };
      let report = report(vec![started(), run]).await;
      assert_eq!(all(&report, "testRunFinished")[0]["success"], expected);
    }
  }

  #[tokio::test]
  async fn an_empty_run_still_writes_its_file() {
    assert_eq!(report(Vec::new()).await, []);
  }
}
