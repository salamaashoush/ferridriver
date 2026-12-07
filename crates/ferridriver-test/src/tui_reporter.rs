//! TUI reporter: translates `ReporterEvent`s into `TuiMessage`s for the watch workbench.
//!
//! Converts the raw reporter event stream into rich state-update messages carrying
//! test locations, tags, attempts, hierarchical steps, errors, diffs, stacks,
//! stdout/stderr, and attachments.

use rustc_hash::FxHashMap;
use tokio::sync::mpsc;

use crate::model::{AttachmentBody, StepCategory, StepStatus, TestOutcomeKind, TestStatus, TestStep, outcome_kind};
use crate::reporter::ReporterEvent;
use crate::reporter::base::strip_ansi;
use crate::tui::{EntryStatus, StepEntry, TuiAttachment, TuiMessage};

pub struct TuiReporter {
  tx: mpsc::UnboundedSender<TuiMessage>,
  has_bdd: bool,
  /// Attempt history per `(execution_key, project)` so retried passes classify as `Flaky`.
  attempts: FxHashMap<(String, String), Vec<TestStatus>>,
}

impl TuiReporter {
  #[must_use]
  pub fn new(tx: mpsc::UnboundedSender<TuiMessage>, has_bdd: bool) -> Self {
    Self {
      tx,
      has_bdd,
      attempts: FxHashMap::default(),
    }
  }

  fn send(&self, msg: TuiMessage) {
    let _ = self.tx.send(msg);
  }

  /// A BDD run also shows its fixture steps; browser calls and
  /// assertions stay out of the live view either way, as they do in
  /// Playwright's `list` and `line`.
  fn shows(&self, category: &StepCategory) -> bool {
    category.is_visible() || (self.has_bdd && !matches!(category, StepCategory::PwApi | StepCategory::Expect))
  }

  /// Format a test name for display. BDD tests (identified by suite ending
  /// with `.feature`) get a `"Scenario: "` prefix.
  fn display_name(&self, test_id: &crate::model::TestId) -> String {
    if self.has_bdd && test_id.suite.as_ref().is_some_and(|s| s.ends_with(".feature")) {
      format!("Scenario: {}", test_id.name)
    } else {
      test_id.full_name()
    }
  }

  fn collect_steps(&self, steps: &[TestStep], depth: usize, out: &mut Vec<StepEntry>) {
    for step in steps {
      if self.shows(&step.category) {
        let status = match step.status {
          StepStatus::Passed => EntryStatus::Passed,
          StepStatus::Failed => EntryStatus::Failed,
          StepStatus::Skipped => EntryStatus::Skipped,
          StepStatus::Pending => EntryStatus::Pending,
        };
        out.push(StepEntry {
          step_id: Some(step.step_id.clone()),
          parent_step_id: None,
          title: step.title.clone(),
          subtitle: step.subtitle.clone(),
          status,
          duration_ms: Some(u64::try_from(step.duration.as_millis()).unwrap_or(u64::MAX)),
          error: step.error.as_deref().map(|e| strip_ansi(e).into_owned()),
          depth,
        });
        self.collect_steps(&step.steps, depth + 1, out);
      } else {
        self.collect_steps(&step.steps, depth, out);
      }
    }
  }
  fn handle_test_finished(&mut self, outcome: &crate::model::TestOutcome) {
    let test_id = &outcome.test_id;
    let id = test_id.execution_key();
    let history = self
      .attempts
      .entry((id.clone(), outcome.project_name.clone()))
      .or_default();
    history.push(outcome.status);
    let kind = outcome_kind(history, outcome.expected_status);
    let status = match kind {
      TestOutcomeKind::Expected if outcome.attempt > 1 => EntryStatus::Flaky,
      TestOutcomeKind::Expected => EntryStatus::Passed,
      TestOutcomeKind::Unexpected => EntryStatus::Failed,
      TestOutcomeKind::Skipped => EntryStatus::Skipped,
      TestOutcomeKind::Flaky => EntryStatus::Flaky,
    };

    let mut steps = Vec::new();
    self.collect_steps(&outcome.steps, 0, &mut steps);

    let attachments = outcome
      .attachments
      .iter()
      .map(|att| TuiAttachment {
        name: att.name.clone(),
        content_type: att.content_type.clone(),
        path: match &att.body {
          AttachmentBody::Path(p) => Some(p.display().to_string()),
          AttachmentBody::Bytes(_) => None,
        },
      })
      .collect();

    let error = outcome.error.as_ref().map(|e| strip_ansi(&e.message).into_owned());
    let stack = outcome
      .error
      .as_ref()
      .and_then(|e| e.stack.as_deref())
      .map(|s| strip_ansi(s).into_owned());
    let diff = outcome
      .error
      .as_ref()
      .and_then(|e| e.diff.as_deref())
      .map(|d| strip_ansi(d).into_owned())
      .filter(|d| !d.trim().is_empty());

    self.send(TuiMessage::TestFinished {
      id,
      name: self.display_name(test_id),
      file: test_id.file.clone(),
      line: test_id.line.and_then(|l| u32::try_from(l).ok()),
      suite: test_id.suite.clone(),
      project: (!outcome.project_name.is_empty()).then(|| outcome.project_name.clone()),
      tags: outcome.tags(),
      attempt: outcome.attempt,
      status,
      duration: outcome.duration,
      steps,
      error,
      stack,
      diff,
      stdout: strip_ansi(&outcome.stdout).into_owned(),
      stderr: strip_ansi(&outcome.stderr).into_owned(),
      attachments,
    });
  }
}

#[async_trait::async_trait]
impl crate::reporter::Reporter for TuiReporter {
  async fn on_event(&mut self, event: &ReporterEvent) {
    match event {
      ReporterEvent::RunStarted {
        total_tests,
        num_workers,
        ..
      } => {
        self.attempts.clear();
        self.send(TuiMessage::RunStarted {
          total: *total_tests,
          workers: *num_workers,
          names: Vec::new(),
        });
      },

      ReporterEvent::TestStarted {
        test_id,
        project,
        attempt,
        ..
      } => {
        self.send(TuiMessage::TestStarted {
          id: test_id.execution_key(),
          name: self.display_name(test_id),
          file: test_id.file.clone(),
          line: test_id.line.and_then(|l| u32::try_from(l).ok()),
          suite: test_id.suite.clone(),
          project: (!project.is_empty()).then(|| project.clone()),
          attempt: *attempt,
        });
      },

      ReporterEvent::StepStarted(step) if self.shows(&step.category) => {
        self.send(TuiMessage::StepUpdate {
          test_id: step.test_id.execution_key(),
          project: (!step.project.is_empty()).then(|| step.project.clone()),
          step_id: Some(step.step_id.clone()),
          parent_step_id: step.parent_step_id.clone(),
          step_title: step.title.clone(),
          subtitle: step.subtitle.clone(),
          status: EntryStatus::Running,
          duration_ms: None,
          error: None,
        });
      },

      ReporterEvent::StepFinished(step) if self.shows(&step.category) => {
        let status = if step.error.is_some() {
          EntryStatus::Failed
        } else {
          EntryStatus::Passed
        };
        self.send(TuiMessage::StepUpdate {
          test_id: step.test_id.execution_key(),
          project: (!step.project.is_empty()).then(|| step.project.clone()),
          step_id: Some(step.step_id.clone()),
          parent_step_id: None,
          step_title: step.title.clone(),
          subtitle: None,
          status,
          duration_ms: Some(u64::try_from(step.duration.as_millis()).unwrap_or(u64::MAX)),
          error: step.error.as_deref().map(|e| strip_ansi(e).into_owned()),
        });
      },

      ReporterEvent::TestOutput(output) => {
        self.send(TuiMessage::TestOutput {
          id: output.test_id.execution_key(),
          project: (!output.project.is_empty()).then(|| output.project.clone()),
          stderr: output.stderr,
          text: strip_ansi(&output.text).into_owned(),
        });
      },

      ReporterEvent::TestFinished { outcome } => {
        self.handle_test_finished(outcome);
      },

      ReporterEvent::RunFinished {
        passed,
        failed,
        skipped,
        flaky,
        duration,
        ..
      } => {
        self.send(TuiMessage::RunFinished {
          passed: *passed,
          failed: *failed,
          skipped: *skipped,
          flaky: *flaky,
          duration: *duration,
        });
      },

      _ => {},
    }
  }

  async fn finalize(&mut self) -> ferridriver::error::Result<()> {
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use std::path::PathBuf;
  use std::sync::Arc;
  use std::time::{Duration, SystemTime};

  use super::*;
  use crate::model::{Attachment, ExpectedStatus, TestAnnotation, TestFailure, TestId, TestOutcome};
  use crate::reporter::{Reporter, RunStatus, StepFinishedEvent, StepStartedEvent, TestOutputEvent, api};

  fn sample_test_id() -> TestId {
    TestId {
      root_path: None,
      repeat_each_index: 0,
      file: "tests/cart.spec.ts".into(),
      suite: Some("cart".into()),
      name: "updates item count".into(),
      line: Some(27),
      column: Some(3),
    }
  }

  #[tokio::test]
  async fn forwards_run_and_test_lifecycle_events() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut reporter = TuiReporter::new(tx, false);
    let test_id = sample_test_id();

    reporter
      .on_event(&ReporterEvent::RunStarted {
        total_tests: 2,
        num_workers: 4,
        metadata: serde_json::Value::Null,
        start_time: SystemTime::UNIX_EPOCH,
        preamble: Arc::new(api::RunPreamble::empty()),
      })
      .await;
    reporter
      .on_event(&ReporterEvent::TestStarted {
        test_id: test_id.clone(),
        project: "chromium".into(),
        attempt: 1,
        worker_id: 0,
      })
      .await;
    reporter
      .on_event(&ReporterEvent::RunFinished {
        total: 1,
        passed: 0,
        failed: 0,
        skipped: 0,
        flaky: 1,
        duration: Duration::from_millis(500),
        status: RunStatus::Passed,
      })
      .await;

    assert!(matches!(
      rx.recv().await,
      Some(TuiMessage::RunStarted {
        total: 2,
        workers: 4,
        ..
      })
    ));
    assert!(matches!(
      rx.recv().await,
      Some(TuiMessage::TestStarted {
        ref id,
        ref file,
        line: Some(27),
        attempt: 1,
        ..
      }) if *id == test_id.execution_key() && file == "tests/cart.spec.ts"
    ));
    assert!(matches!(
      rx.recv().await,
      Some(TuiMessage::RunFinished { flaky: 1, .. })
    ));
  }

  #[tokio::test]
  async fn forwards_step_and_output_events() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut reporter = TuiReporter::new(tx, false);
    let test_id = sample_test_id();

    reporter
      .on_event(&ReporterEvent::StepStarted(Arc::new(StepStartedEvent {
        test_id: test_id.clone(),
        project: "chromium".into(),
        step_id: "s1".into(),
        parent_step_id: None,
        title: "Add item to cart".into(),
        category: StepCategory::TestStep,
        location: None,
        subtitle: Some("SKU-99".into()),
        params: None,
      })))
      .await;
    reporter
      .on_event(&ReporterEvent::StepFinished(Arc::new(StepFinishedEvent {
        test_id: test_id.clone(),
        project: "chromium".into(),
        step_id: "s1".into(),
        title: "Add item to cart".into(),
        category: StepCategory::TestStep,
        duration: Duration::from_millis(85),
        error: Some("\x1b[31mbutton disabled\x1b[0m".into()),
        metadata: None,
        annotations: vec![],
      })))
      .await;
    reporter
      .on_event(&ReporterEvent::TestOutput(Arc::new(TestOutputEvent {
        test_id,
        project: "chromium".into(),
        stderr: false,
        text: "cart ready\n".into(),
      })))
      .await;

    assert!(matches!(
      rx.recv().await,
      Some(TuiMessage::StepUpdate {
        status: EntryStatus::Running,
        ref subtitle,
        ..
      }) if subtitle.as_deref() == Some("SKU-99")
    ));
    assert!(matches!(
      rx.recv().await,
      Some(TuiMessage::StepUpdate {
        status: EntryStatus::Failed,
        duration_ms: Some(85),
        ref error,
        ..
      }) if error.as_deref() == Some("button disabled")
    ));
    assert!(matches!(
      rx.recv().await,
      Some(TuiMessage::TestOutput {
        stderr: false,
        ref text,
        ..
      }) if text == "cart ready\n"
    ));
  }

  fn sample_failed_outcome(test_id: TestId) -> TestOutcome {
    TestOutcome {
      test_id,
      status: TestStatus::Failed,
      duration: Duration::from_millis(320),
      attempt: 1,
      max_attempts: 2,
      error: Some(TestFailure {
        message: "\x1b[31mExpected 2 items\x1b[0m".into(),
        stack: Some("at tests/cart.spec.ts:27:3".into()),
        diff: Some("-2\n+1".into()),
        screenshot: None,
        error_context: None,
      }),
      attachments: vec![
        Attachment {
          name: "trace".into(),
          content_type: "application/zip".into(),
          body: AttachmentBody::Path(PathBuf::from("test-results/cart/trace.zip")),
          step_id: None,
        },
        Attachment {
          name: "note".into(),
          content_type: "text/plain".into(),
          body: AttachmentBody::Bytes(b"inline".to_vec()),
          step_id: None,
        },
      ],
      steps: vec![TestStep {
        step_id: "s1".into(),
        parent_step_id: None,
        title: "Add item to cart".into(),
        category: StepCategory::TestStep,
        status: StepStatus::Failed,
        duration: Duration::from_millis(85),
        start_time: SystemTime::UNIX_EPOCH,
        error: Some("button disabled".into()),
        location: None,
        subtitle: Some("SKU-99".into()),
        params: None,
        metadata: None,
        annotations: vec![],
        steps: vec![TestStep {
          step_id: "s2".into(),
          parent_step_id: Some("s1".into()),
          title: "Click add".into(),
          category: StepCategory::TestStep,
          status: StepStatus::Passed,
          duration: Duration::from_millis(20),
          start_time: SystemTime::UNIX_EPOCH,
          error: None,
          location: None,
          subtitle: None,
          params: None,
          metadata: None,
          annotations: vec![],
          steps: vec![],
        }],
      }],
      stdout: "cart ready\n".into(),
      stderr: "\x1b[33mwarn\x1b[0m\n".into(),
      annotations: vec![TestAnnotation::Tag("@smoke".into())],
      project_name: "chromium".into(),
      expected_status: ExpectedStatus::Pass,
      ..TestOutcome::default()
    }
  }

  #[tokio::test]
  async fn forwards_rich_test_finished_and_classifies_flaky_retries() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut reporter = TuiReporter::new(tx, false);
    let test_id = sample_test_id();

    reporter
      .on_event(&ReporterEvent::TestFinished {
        outcome: Arc::new(sample_failed_outcome(test_id.clone())),
      })
      .await;
    reporter
      .on_event(&ReporterEvent::TestFinished {
        outcome: Arc::new(TestOutcome {
          test_id: test_id.clone(),
          status: TestStatus::Passed,
          duration: Duration::from_millis(140),
          attempt: 2,
          max_attempts: 2,
          project_name: "chromium".into(),
          expected_status: ExpectedStatus::Pass,
          ..TestOutcome::default()
        }),
      })
      .await;

    match rx.recv().await {
      Some(TuiMessage::TestFinished {
        id,
        file,
        line,
        project,
        tags,
        attempt,
        status,
        steps,
        error,
        stack,
        diff,
        stdout,
        stderr,
        attachments,
        ..
      }) => {
        assert_eq!(id, test_id.execution_key());
        assert_eq!(file, "tests/cart.spec.ts");
        assert_eq!(line, Some(27));
        assert_eq!(project.as_deref(), Some("chromium"));
        assert_eq!(tags, vec!["smoke"]);
        assert_eq!(attempt, 1);
        assert_eq!(status, EntryStatus::Failed);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].depth, 0);
        assert_eq!(steps[0].subtitle.as_deref(), Some("SKU-99"));
        assert_eq!(steps[1].depth, 1);
        assert_eq!(error.as_deref(), Some("Expected 2 items"));
        assert_eq!(stack.as_deref(), Some("at tests/cart.spec.ts:27:3"));
        assert_eq!(diff.as_deref(), Some("-2\n+1"));
        assert_eq!(stdout, "cart ready\n");
        assert_eq!(stderr, "warn\n");
        assert_eq!(attachments.len(), 2);
        assert_eq!(attachments[0].path.as_deref(), Some("test-results/cart/trace.zip"));
        assert_eq!(attachments[1].path, None);
      },
      other => panic!("expected TestFinished, got {other:?}"),
    }

    assert!(matches!(
      rx.recv().await,
      Some(TuiMessage::TestFinished {
        status: EntryStatus::Flaky,
        attempt: 2,
        ..
      })
    ));
  }

  #[tokio::test]
  async fn formats_bdd_feature_scenarios_with_prefix() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut reporter = TuiReporter::new(tx, true);
    let test_id = TestId {
      root_path: None,
      repeat_each_index: 0,
      file: "features/login.feature".into(),
      suite: Some("features/login.feature".into()),
      name: "User signs in".into(),
      line: Some(5),
      column: Some(1),
    };

    reporter
      .on_event(&ReporterEvent::TestStarted {
        test_id,
        project: String::new(),
        attempt: 1,
        worker_id: 0,
      })
      .await;

    assert!(matches!(
      rx.recv().await,
      Some(TuiMessage::TestStarted {
        ref name,
        project: None,
        ..
      }) if name == "Scenario: User signs in"
    ));
  }
}
