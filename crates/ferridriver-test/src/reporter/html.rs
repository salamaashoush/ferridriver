//! HTML reporter: one self-contained report file for a whole run.
//!
//! Collects every attempt of every test, serializes to JSON, and embeds it in
//! a template with inline CSS/JS. No external dependencies, no build step, and
//! nothing to serve — the file opens from disk.
//!
//! Artifacts travel with the report when they are small enough (images and
//! anything else under `INLINE_LIMIT` become `data:` URLs); larger ones —
//! videos, trace zips — are referenced by path, with the command that opens
//! them.

use std::path::PathBuf;

use rustc_hash::FxHashSet;

use crate::model::{Attachment, AttachmentBody, TestAnnotation, TestOutcome, TestStep};
use crate::reporter::base::{ResultCollector, TestRecord};
use crate::reporter::{Reporter, ReporterEvent};

/// Biggest artifact that still travels inside the report. Past this a
/// self-contained file stops being openable, so the report links instead.
const INLINE_LIMIT: u64 = 2 * 1024 * 1024;

#[expect(
  clippy::trivially_copy_pass_by_ref,
  reason = "serde skip_serializing_if requires a shared reference"
)]
fn is_zero(value: &u32) -> bool {
  *value == 0
}

#[derive(serde::Serialize)]
struct HtmlAttachment {
  name: String,
  content_type: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  path: Option<String>,
  /// `data:` URL for an artifact small enough to travel with the report.
  #[serde(skip_serializing_if = "Option::is_none")]
  data_url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  size: Option<u64>,
}

#[derive(serde::Serialize)]
struct HtmlAnnotation {
  #[serde(rename = "type")]
  kind: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  description: Option<String>,
}

/// One run of a test. A retried test has several, oldest first.
#[derive(serde::Serialize)]
struct HtmlAttempt {
  attempt: u32,
  /// 0-based retry index, the number every other report calls `retry`.
  retry: u32,
  status: String,
  duration_ms: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  error: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  stack: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  diff: Option<String>,
  /// Every error of the attempt, soft assertions included. `error` is
  /// the first of them, kept for readers that only show one.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  errors: Vec<HtmlError>,
  #[serde(skip_serializing_if = "str::is_empty")]
  stdout: String,
  #[serde(skip_serializing_if = "str::is_empty")]
  stderr: String,
  worker: u32,
  #[serde(skip_serializing_if = "Option::is_none")]
  started_at_ms: Option<i64>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  steps: Vec<HtmlStep>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  attachments: Vec<HtmlAttachment>,
  /// The attempt's snapshot comparisons; their images are looked up among
  /// `attachments` by name.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  snapshots: Vec<crate::snapshot_record::SnapshotComparison>,
}

#[derive(serde::Serialize)]
struct HtmlError {
  message: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  stack: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  diff: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  location: Option<String>,
  /// Page accessibility snapshot captured at the point of failure.
  #[serde(skip_serializing_if = "Option::is_none")]
  error_context: Option<String>,
}

#[derive(serde::Serialize)]
struct HtmlTest {
  #[serde(skip_serializing_if = "Option::is_none")]
  project: Option<String>,
  file: String,
  /// What the report lists this test under: its file, or with
  /// `mergeFiles` its outermost `describe`.
  group: String,
  /// The describes around the test, less the one it is grouped by.
  #[serde(skip_serializing_if = "Option::is_none")]
  suite: Option<String>,
  name: String,
  /// Stable identity — the name a trace file carries on disk, and what
  /// a UI asks to re-run by.
  id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  location: Option<String>,
  /// Outcome of the last attempt, or `flaky` when an earlier one failed.
  status: String,
  duration_ms: u64,
  /// Non-zero repetition index when run under `--repeat-each`.
  #[serde(skip_serializing_if = "is_zero")]
  repeat_each_index: u32,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  tags: Vec<String>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  annotations: Vec<HtmlAnnotation>,
  attempts: Vec<HtmlAttempt>,
}

#[derive(serde::Serialize)]
struct HtmlStep {
  title: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  subtitle: Option<String>,
  status: String,
  duration_ms: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  error: Option<String>,
  /// The step's own file — a `.feature` line for BDD, the `test.step`
  /// call site (or its `{ location }`) otherwise.
  #[serde(skip_serializing_if = "Option::is_none")]
  location: Option<String>,
  /// True when this step or any nested descendant step owns an attachment.
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  has_attachments: bool,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  steps: Vec<HtmlStep>,
}

#[derive(serde::Serialize)]
struct HtmlReport {
  tests: Vec<HtmlTest>,
  /// Every project that produced a test, in first-seen order — the report
  /// of a multi-project run has to say which one a result came from.
  projects: Vec<String>,
  /// Failures that belonged to no test (config, global setup, a worker
  /// that died). Without them a report can show zero failures for a run
  /// that never got off the ground.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  errors: Vec<HtmlError>,
  total: usize,
  passed: usize,
  failed: usize,
  skipped: usize,
  flaky: usize,
  duration_ms: u64,
  started_at_ms: i64,
  generated_at_ms: u64,
  #[serde(skip_serializing_if = "serde_json::Value::is_null")]
  metadata: serde_json::Value,
  /// Groups are describes, listed by name, rather than files in run
  /// order (Playwright's `mergeFiles`).
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  merge_files: bool,
  /// Suppress the "Copy AI prompt" button on failing tests (Playwright's `noCopyPrompt`).
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  no_copy_prompt: bool,
}

/// When `finalize` opens the finished report in a browser. Mirrors
/// Playwright's `open` option on the HTML reporter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpenMode {
  Always,
  #[default]
  Never,
  OnFailure,
}

impl OpenMode {
  #[must_use]
  pub fn parse(value: &str) -> Self {
    match value {
      "always" => Self::Always,
      "on-failure" | "on_failure" => Self::OnFailure,
      _ => Self::Never,
    }
  }
}

pub struct HtmlReporter {
  output_path: PathBuf,
  collector: ResultCollector,
  open: OpenMode,
  merge_files: bool,
  only_failures: bool,
  no_copy_prompt: bool,
}

impl HtmlReporter {
  #[must_use]
  pub fn new(output_path: PathBuf) -> Self {
    Self {
      output_path,
      collector: ResultCollector::new(),
      open: OpenMode::Never,
      merge_files: false,
      only_failures: false,
      no_copy_prompt: false,
    }
  }

  /// Include only unexpected, flaky, and interrupted tests in the report
  /// (Playwright's `onlyFailures`).
  #[must_use]
  pub fn with_only_failures(mut self, only_failures: bool) -> Self {
    self.only_failures = only_failures;
    self
  }

  /// Playwright's `mergeFiles`: group tests by their outermost
  /// `describe` instead of the file they are in, so one suite split
  /// over several files reads as one.
  #[must_use]
  pub fn with_merge_files(mut self, merge_files: bool) -> Self {
    self.merge_files = merge_files;
    self
  }

  /// Omit the "Copy AI prompt" action on failing and flaky tests
  /// (Playwright's `noCopyPrompt`).
  #[must_use]
  pub fn with_no_copy_prompt(mut self, no_copy_prompt: bool) -> Self {
    self.no_copy_prompt = no_copy_prompt;
    self
  }

  /// Whether the finished report opens in a browser. `never` by
  /// default: a CI job must not try to launch one.
  #[must_use]
  pub fn with_open_mode(mut self, open: OpenMode) -> Self {
    self.open = open;
    self
  }

  fn report(&self) -> HtmlReport {
    let counts = self.collector.counts();
    let tests: Vec<HtmlTest> = self
      .collector
      .records()
      .iter()
      .filter(|record| !self.only_failures || record.is_failure_or_flaky())
      .map(|record| html_test(record, self.merge_files))
      .collect();
    HtmlReport {
      projects: self
        .collector
        .projects()
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect(),
      errors: self
        .collector
        .errors
        .iter()
        .map(|e| html_error(e, &crate::model::TestId::default()))
        .collect(),
      total: self.collector.run.total_tests.max(tests.len()),
      passed: counts.expected + counts.flaky,
      failed: counts.unexpected,
      skipped: counts.skipped,
      flaky: counts.flaky,
      tests,
      duration_ms: u64::try_from(self.collector.run.duration.as_millis()).unwrap_or(u64::MAX),
      started_at_ms: self
        .collector
        .run
        .start_time
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or_default(),
      generated_at_ms: u64::try_from(
        std::time::SystemTime::now()
          .duration_since(std::time::UNIX_EPOCH)
          .unwrap_or_default()
          .as_millis(),
      )
      .unwrap_or(u64::MAX),
      metadata: self.collector.run.metadata.clone(),
      merge_files: self.merge_files,
      no_copy_prompt: self.no_copy_prompt,
    }
  }

  /// Hand the finished file to the platform's opener. Best effort: a
  /// headless CI box has no opener and must not fail the run for it.
  fn open_in_browser(&self) {
    let opener = if cfg!(target_os = "macos") {
      "open"
    } else if cfg!(target_os = "windows") {
      "explorer"
    } else {
      "xdg-open"
    };
    match std::process::Command::new(opener).arg(&self.output_path).spawn() {
      Ok(_) => {},
      Err(e) => tracing::warn!("could not open the HTML report: {e}"),
    }
  }
}

#[async_trait::async_trait]
impl Reporter for HtmlReporter {
  async fn on_event(&mut self, event: &ReporterEvent) {
    self.collector.observe(event);
  }

  async fn finalize(&mut self) -> ferridriver::error::Result<()> {
    let report = self.report();
    let failed = report.failed > 0 || !report.errors.is_empty();

    let json = serde_json::to_string(&report)?;
    // The payload rides in a `application/json` block, so the only thing
    // that could end it early is a literal `</script>` inside a test name
    // or a captured console line.
    let json = json.replace("</", "<\\/");
    let html = HTML_TEMPLATE.replace("/*REPORT_DATA*/", &json);

    if let Some(parent) = self.output_path.parent() {
      std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&self.output_path, html)?;

    tracing::info!("HTML report: {}", self.output_path.display());
    if self.open == OpenMode::Always || (self.open == OpenMode::OnFailure && failed) {
      self.open_in_browser();
    }
    Ok(())
  }
}

/// Playwright's name for the group of a test outside every `describe`
/// (`html-reporter/src/reportView.tsx::createMergedFilesModel`).
const ANONYMOUS_GROUP: &str = "<anonymous>";

fn html_test(record: &TestRecord, merge_files: bool) -> HtmlTest {
  let last = record.last();
  let id = record.id();
  let (group, suite) = if merge_files {
    // The file leads the title path and the test's own title ends it.
    let titles = id.title_path();
    let describes = titles.get(1..titles.len().saturating_sub(1)).unwrap_or_default();
    match describes.split_first() {
      Some((outermost, inner)) => (outermost.clone(), (!inner.is_empty()).then(|| inner.join(" \u{203a} "))),
      None => (ANONYMOUS_GROUP.to_string(), None),
    }
  } else {
    (id.file.clone(), id.suite.clone())
  };
  HtmlTest {
    project: (!record.key.project.is_empty()).then(|| record.key.project.clone()),
    file: id.file.clone(),
    group,
    suite,
    name: id.name.clone(),
    id: record.stable_id(),
    location: id.line.map(|line| format!("{}:{line}", id.file)),
    status: match record.outcome_kind() {
      crate::model::TestOutcomeKind::Expected | crate::model::TestOutcomeKind::Unexpected => {
        last.status.as_str().to_string()
      },
      crate::model::TestOutcomeKind::Flaky => "flaky".to_string(),
      crate::model::TestOutcomeKind::Skipped => "skipped".to_string(),
    },
    duration_ms: u64::try_from(record.total_duration().as_millis()).unwrap_or(u64::MAX),
    repeat_each_index: id.repeat_each_index,
    tags: tags_of(&last.annotations),
    annotations: annotations_of(&last.annotations),
    attempts: record.attempts.iter().map(|a| attempt_of(a)).collect(),
  }
}

fn html_error(failure: &crate::model::TestFailure, test_id: &crate::model::TestId) -> HtmlError {
  let location = failure
    .stack
    .as_deref()
    .and_then(crate::reporter::base::parse_error_location);
  HtmlError {
    message: failure.message.clone(),
    stack: failure.stack.clone(),
    diff: failure.diff.clone(),
    location: location
      .map(|l| format!("{}:{}:{}", l.file, l.line, l.column))
      .or_else(|| test_id.line.map(|line| format!("{}:{line}", test_id.file))),
    error_context: failure.error_context.clone(),
  }
}

fn attempt_of(outcome: &TestOutcome) -> HtmlAttempt {
  let attached_step_ids: FxHashSet<&str> = outcome
    .attachments
    .iter()
    .filter_map(|attachment| attachment.step_id.as_deref())
    .collect();
  let (steps, _) = serialize_html_steps(&outcome.steps, &attached_step_ids);
  HtmlAttempt {
    attempt: outcome.attempt,
    retry: outcome.attempt.saturating_sub(1),
    status: outcome.status.as_str().to_string(),
    duration_ms: u64::try_from(outcome.duration.as_millis()).unwrap_or(u64::MAX),
    error: outcome.error.as_ref().map(|failure| failure.message.clone()),
    stack: outcome.error.as_ref().and_then(|failure| failure.stack.clone()),
    diff: outcome.error.as_ref().and_then(|failure| failure.diff.clone()),
    errors: crate::reporter::base::attempt_errors(outcome)
      .into_iter()
      .map(|e| html_error(e, &outcome.test_id))
      .collect(),
    stdout: outcome.stdout.clone(),
    stderr: outcome.stderr.clone(),
    worker: outcome.worker_index,
    started_at_ms: {
      let ms = outcome.start_epoch_ms();
      (ms > 0).then_some(ms)
    },
    steps,
    attachments: attachments_of(outcome),
    snapshots: outcome.snapshots.clone(),
  }
}

fn tags_of(annotations: &[TestAnnotation]) -> Vec<String> {
  annotations
    .iter()
    .filter_map(|annotation| match annotation {
      TestAnnotation::Tag(tag) => Some(if tag.starts_with('@') {
        tag.clone()
      } else {
        format!("@{tag}")
      }),
      _ => None,
    })
    .collect()
}

fn annotations_of(annotations: &[TestAnnotation]) -> Vec<HtmlAnnotation> {
  annotations
    .iter()
    .filter_map(|annotation| {
      let (kind, description) = match annotation {
        TestAnnotation::Skip { reason, .. } => ("skip", reason.clone()),
        TestAnnotation::Fixme { reason, .. } => ("fixme", reason.clone()),
        TestAnnotation::Fail { reason, .. } => ("fail", reason.clone()),
        TestAnnotation::Slow { reason, .. } => ("slow", reason.clone()),
        TestAnnotation::Info { type_name, description } => {
          return Some(HtmlAnnotation {
            kind: type_name.clone(),
            description: Some(description.clone()),
          });
        },
        TestAnnotation::Tag(_) | TestAnnotation::Only | TestAnnotation::Lock(_) => return None,
      };
      Some(HtmlAnnotation {
        kind: kind.to_string(),
        description,
      })
    })
    .collect()
}

/// The attempt's artifacts, plus the failure screenshot the runner captures
/// outside the attachment list.
fn attachments_of(outcome: &TestOutcome) -> Vec<HtmlAttachment> {
  let mut out: Vec<HtmlAttachment> = outcome.attachments.iter().map(html_attachment).collect();
  // The runner attaches its own failure screenshot; only synthesize one
  // when it did not, or the report shows the same picture twice.
  if let Some(screenshot) = outcome.error.as_ref().and_then(|failure| failure.screenshot.as_ref())
    && !out
      .iter()
      .any(|attachment| attachment.content_type.starts_with("image/"))
  {
    out.push(HtmlAttachment {
      name: "screenshot".to_string(),
      content_type: "image/png".to_string(),
      path: None,
      data_url: data_url("image/png", screenshot),
      size: Some(screenshot.len() as u64),
    });
  }
  out
}

fn html_attachment(attachment: &Attachment) -> HtmlAttachment {
  match &attachment.body {
    AttachmentBody::Bytes(bytes) => HtmlAttachment {
      name: attachment.name.clone(),
      content_type: attachment.content_type.clone(),
      path: None,
      data_url: data_url(&attachment.content_type, bytes),
      size: Some(bytes.len() as u64),
    },
    AttachmentBody::Path(path) => {
      let size = std::fs::metadata(path).ok().map(|meta| meta.len());
      // Only images are worth carrying: a video or a trace zip would
      // bloat the file past what a browser opens comfortably.
      let data_url = (attachment.content_type.starts_with("image/") && size.is_some_and(|size| size <= INLINE_LIMIT))
        .then(|| {
          std::fs::read(path)
            .ok()
            .and_then(|bytes| data_url(&attachment.content_type, &bytes))
        })
        .flatten();
      HtmlAttachment {
        name: attachment.name.clone(),
        content_type: attachment.content_type.clone(),
        path: Some(path.display().to_string()),
        data_url,
        size,
      }
    },
  }
}

fn data_url(content_type: &str, bytes: &[u8]) -> Option<String> {
  use base64::Engine as _;
  if bytes.len() as u64 > INLINE_LIMIT {
    return None;
  }
  let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
  Some(format!("data:{content_type};base64,{encoded}"))
}

fn serialize_html_steps(steps: &[TestStep], attached_step_ids: &FxHashSet<&str>) -> (Vec<HtmlStep>, bool) {
  let mut out = Vec::new();
  let mut any_attached = false;
  for step in steps {
    let (children, children_attached) = serialize_html_steps(&step.steps, attached_step_ids);
    let self_attached = attached_step_ids.contains(step.step_id.as_str());
    let has_attachments = self_attached || children_attached;
    if has_attachments {
      any_attached = true;
    }
    if step.category.is_visible() {
      out.push(HtmlStep {
        title: step.title.clone(),
        subtitle: step.subtitle.clone(),
        status: format!("{:?}", step.status).to_ascii_lowercase(),
        duration_ms: u64::try_from(step.duration.as_millis()).unwrap_or(u64::MAX),
        error: step.error.clone(),
        location: step.location.as_ref().map(ToString::to_string),
        has_attachments,
        steps: children,
      });
    }
  }
  (out, any_attached)
}

const HTML_TEMPLATE: &str = include_str!("../ui_assets/report.html");

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::time::Duration;

  use super::*;
  use crate::model::{StepCategory, StepStatus, TestFailure, TestId, TestStatus};
  use crate::reporter::ReporterEvent;

  fn outcome(name: &str, status: TestStatus, attempt: u32) -> TestOutcome {
    TestOutcome {
      test_id: TestId {
        root_path: None,
        repeat_each_index: 0,
        file: "specs/a.spec.ts".into(),
        suite: None,
        name: name.into(),
        line: Some(1),
        column: None,
      },
      status,
      duration: Duration::from_millis(120),
      attempt,
      max_attempts: 2,
      project_name: "webkit".into(),
      ..Default::default()
    }
  }

  fn step(id: &str, title: &str, category: StepCategory, children: Vec<TestStep>) -> TestStep {
    TestStep {
      step_id: id.into(),
      title: title.into(),
      category,
      duration: Duration::from_millis(25),
      status: StepStatus::Passed,
      error: None,
      location: None,
      start_time: std::time::SystemTime::UNIX_EPOCH,
      metadata: None,
      annotations: Vec::new(),
      subtitle: None,
      params: None,
      parent_step_id: None,
      steps: children,
    }
  }

  async fn record(reporter: &mut HtmlReporter, outcome: TestOutcome) {
    reporter
      .on_event(&ReporterEvent::TestFinished {
        outcome: Arc::new(outcome),
      })
      .await;
  }

  #[tokio::test]
  async fn a_retried_test_keeps_every_attempt_and_reads_as_flaky() {
    let mut reporter = HtmlReporter::new(PathBuf::from("report.html"));
    let mut first = outcome("logs in", TestStatus::Failed, 1);
    first.error = Some(TestFailure {
      message: "boom".into(),
      stack: None,
      diff: None,
      screenshot: None,
      error_context: None,
    });
    record(&mut reporter, first).await;
    record(&mut reporter, outcome("logs in", TestStatus::Passed, 2)).await;

    let report = reporter.report();
    assert_eq!(report.tests.len(), 1, "attempts fold into one test");
    let test = &report.tests[0];
    assert_eq!(test.attempts.len(), 2);
    assert_eq!(test.status, "flaky", "failed then passed");
    assert_eq!(test.duration_ms, 240, "the test's time is all of its attempts");
    assert_eq!(test.project.as_deref(), Some("webkit"));
    assert_eq!(report.flaky, 1);
  }

  #[tokio::test]
  async fn snapshot_comparisons_reach_the_report_with_their_images() {
    use crate::snapshot_record::{SnapshotComparison, SnapshotComparisonKind, SnapshotStatus};
    let mut reporter = HtmlReporter::new(PathBuf::from("report.html"));
    let mut failed = outcome("hero", TestStatus::Failed, 1);
    let mut comparison = SnapshotComparison::new(
      "hero.png".into(),
      SnapshotComparisonKind::Screenshot,
      "/base/hero.png".into(),
      SnapshotStatus::Changed,
    );
    comparison.actual = Some("hero-actual.png".into());
    comparison.diff_ratio = Some(0.125);
    failed.snapshots = vec![comparison];
    failed.attachments = vec![Attachment {
      name: "hero-actual.png".into(),
      content_type: "image/png".into(),
      body: AttachmentBody::Bytes(vec![137, 80, 78, 71]),
      step_id: None,
    }];
    record(&mut reporter, failed).await;
    let report = reporter.report();
    let json = serde_json::to_value(&report).unwrap();
    let attempt = &json["tests"][0]["attempts"][0];
    assert_eq!(attempt["snapshots"][0]["status"], "changed");
    assert_eq!(attempt["snapshots"][0]["actual"], "hero-actual.png");
    assert!(
      attempt["attachments"][0]["data_url"]
        .as_str()
        .unwrap()
        .starts_with("data:image/png;base64,")
    );
    assert!(HTML_TEMPLATE.contains("Visual comparisons"));
  }

  #[tokio::test]
  async fn tests_of_different_projects_stay_apart() {
    let mut reporter = HtmlReporter::new(PathBuf::from("report.html"));
    record(&mut reporter, outcome("logs in", TestStatus::Passed, 1)).await;
    let mut other = outcome("logs in", TestStatus::Passed, 1);
    other.project_name = "cdp-pipe".into();
    record(&mut reporter, other).await;
    let report = reporter.report();
    assert_eq!(report.tests.len(), 2, "same test, two projects, two rows");
    assert_eq!(report.projects, vec!["webkit", "cdp-pipe"]);
  }

  #[tokio::test]
  async fn merge_files_groups_by_the_outermost_describe() {
    let in_suite = |file: &str, suite: &str, name: &str| {
      let mut test = outcome(name, TestStatus::Passed, 1);
      test.test_id.file = file.into();
      test.test_id.suite = Some(format!("{file}::{suite}"));
      test
    };
    let outcomes = || {
      vec![
        in_suite("specs/b.spec.ts", "Checkout::card", "pays"),
        outcome("loose", TestStatus::Passed, 1),
        in_suite("specs/c.spec.ts", "Checkout", "refunds"),
        in_suite("specs/b.spec.ts", "Account::profile::avatar", "uploads"),
      ]
    };

    let mut merged = HtmlReporter::new(PathBuf::from("report.html")).with_merge_files(true);
    for outcome in outcomes() {
      record(&mut merged, outcome).await;
    }
    let report = merged.report();
    assert!(report.merge_files);
    let listed: Vec<(&str, Option<&str>, &str)> = report
      .tests
      .iter()
      .map(|test| (test.group.as_str(), test.suite.as_deref(), test.name.as_str()))
      .collect();
    assert_eq!(
      listed,
      [
        ("Checkout", Some("card"), "pays"),
        ("<anonymous>", None, "loose"),
        ("Checkout", None, "refunds"),
        ("Account", Some("profile \u{203a} avatar"), "uploads"),
      ]
    );
    assert!(
      serde_json::to_string(&report)
        .expect("json")
        .contains("\"merge_files\":true")
    );

    let mut by_file = HtmlReporter::new(PathBuf::from("report.html"));
    for outcome in outcomes() {
      record(&mut by_file, outcome).await;
    }
    let report = by_file.report();
    let groups: Vec<&str> = report.tests.iter().map(|test| test.group.as_str()).collect();
    assert_eq!(
      groups,
      [
        "specs/b.spec.ts",
        "specs/a.spec.ts",
        "specs/c.spec.ts",
        "specs/b.spec.ts"
      ]
    );
    assert_eq!(
      report.tests[0].suite.as_deref(),
      Some("specs/b.spec.ts::Checkout::card")
    );
    assert!(!serde_json::to_string(&report).expect("json").contains("merge_files"));
  }

  #[test]
  fn a_failure_screenshot_travels_with_the_report() {
    let mut failed = outcome("logs in", TestStatus::Failed, 1);
    failed.error = Some(TestFailure {
      message: "boom".into(),
      stack: None,
      diff: None,
      screenshot: Some(vec![1, 2, 3]),
      error_context: None,
    });
    let attachments = attachments_of(&failed);
    assert_eq!(attachments.len(), 1);
    assert!(
      attachments[0]
        .data_url
        .as_deref()
        .is_some_and(|url| url.starts_with("data:image/png;base64,")),
      "{:?}",
      attachments[0].data_url
    );
  }

  #[test]
  fn a_big_artifact_is_linked_rather_than_embedded() {
    let big = vec![0u8; usize::try_from(INLINE_LIMIT + 1).expect("fits in usize")];
    assert!(data_url("video/webm", &big).is_none(), "too big to travel inline");
    assert!(data_url("image/png", &[1, 2, 3]).is_some());
  }

  #[tokio::test]
  async fn a_run_error_reaches_the_report() {
    let mut reporter = HtmlReporter::new(PathBuf::from("report.html"));
    reporter
      .on_event(&ReporterEvent::RunError {
        error: Box::new(TestFailure {
          message: "global setup failed".into(),
          stack: Some("at setup.ts:3:1".into()),
          diff: None,
          screenshot: None,
          error_context: None,
        }),
        worker_info: None,
      })
      .await;
    let report = reporter.report();
    assert_eq!(report.errors.len(), 1);
    assert_eq!(report.errors[0].location.as_deref(), Some("setup.ts:3:1"));
  }

  #[tokio::test]
  async fn only_failures_filters_passing_and_skipped_tests() {
    let mut reporter = HtmlReporter::new(PathBuf::from("report.html")).with_only_failures(true);
    for o in [
      outcome("passes", TestStatus::Passed, 1),
      outcome("skipped", TestStatus::Skipped, 1),
      outcome("fails", TestStatus::Failed, 1),
      outcome("times out", TestStatus::TimedOut, 1),
      outcome("flaky", TestStatus::Failed, 1),
      outcome("flaky", TestStatus::Passed, 2),
      outcome("interrupted", TestStatus::Interrupted, 1),
    ] {
      record(&mut reporter, o).await;
    }
    let report = reporter.report();
    let names: Vec<&str> = report.tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["fails", "times out", "flaky", "interrupted"]);
  }

  #[tokio::test]
  async fn repeat_each_error_context_step_attachments_and_no_copy_prompt_serialize_cleanly() {
    let mut reporter = HtmlReporter::new(PathBuf::from("report.html")).with_no_copy_prompt(true);

    let mut plain = outcome("first run", TestStatus::Passed, 1);
    plain.steps = vec![step("s-plain", "click button", StepCategory::TestStep, Vec::new())];
    record(&mut reporter, plain).await;

    let mut repeated = outcome("repeated failure", TestStatus::Failed, 1);
    repeated.test_id.repeat_each_index = 2;
    repeated.error = Some(TestFailure {
      message: "expected visible".into(),
      stack: Some("at specs/a.spec.ts:14:3".into()),
      diff: Some("- visible\n+ hidden".into()),
      screenshot: None,
      error_context: Some("- main:\n  - button \"Submit\"".into()),
    });
    repeated.steps = vec![step(
      "s-parent",
      "checkout flow",
      StepCategory::TestStep,
      vec![step("s-child", "capture receipt", StepCategory::TestStep, Vec::new())],
    )];
    repeated.attachments = vec![Attachment {
      name: "receipt.txt".into(),
      content_type: "text/plain".into(),
      body: AttachmentBody::Bytes(b"ok".to_vec()),
      step_id: Some("s-child".into()),
    }];
    record(&mut reporter, repeated).await;

    let report = reporter.report();
    assert!(report.no_copy_prompt);
    let json = serde_json::to_value(&report).expect("json");
    assert_eq!(json["no_copy_prompt"], true);

    // Zero repeat_each_index and false has_attachments are omitted.
    assert!(json["tests"][0].get("repeat_each_index").is_none());
    assert!(
      json["tests"][0]["attempts"][0]["steps"][0]
        .get("has_attachments")
        .is_none()
    );

    // Non-zero repeat_each_index, error_context, and propagated has_attachments serialize.
    let t1 = &json["tests"][1];
    assert_eq!(t1["repeat_each_index"], 2);
    assert_eq!(
      t1["attempts"][0]["errors"][0]["error_context"],
      "- main:\n  - button \"Submit\""
    );
    assert_eq!(t1["attempts"][0]["steps"][0]["has_attachments"], true);
    assert_eq!(t1["attempts"][0]["steps"][0]["steps"][0]["has_attachments"], true);

    // Default reporter omits no_copy_prompt.
    let default_json = serde_json::to_value(HtmlReporter::new(PathBuf::from("r.html")).report()).expect("json");
    assert!(default_json.get("no_copy_prompt").is_none());
  }

  #[test]
  fn html_template_contains_unified_design_system_and_features() {
    assert!(HTML_TEMPLATE.contains("fd-ui-theme"));
    assert!(HTML_TEMPLATE.contains("--bg: #16161e"));
    assert!(HTML_TEMPLATE.contains("--accent: #7aa2f7"));
    assert!(HTML_TEMPLATE.contains("Test report"));
    assert!(HTML_TEMPLATE.contains("Speedboard"));
    assert!(HTML_TEMPLATE.contains("Timeline"));
    assert!(HTML_TEMPLATE.contains("Visual comparisons"));
    assert!(HTML_TEMPLATE.contains("Onion skin"));
    assert!(HTML_TEMPLATE.contains("Copy AI prompt"));
    assert!(HTML_TEMPLATE.contains("Zoom / 1:1"));
    assert!(HTML_TEMPLATE.contains("image-rendering: pixelated"));
    assert!(HTML_TEMPLATE.contains("content-visibility: auto"));
    assert!(HTML_TEMPLATE.contains("contain-intrinsic-size: auto 42px"));
    assert!(HTML_TEMPLATE.contains("contain-intrinsic-size: auto 180px"));
    assert!(HTML_TEMPLATE.contains("computeFiltered"));
    assert!(HTML_TEMPLATE.contains("lb-pixel"));
    assert!(HTML_TEMPLATE.contains("lb-pixel-grid"));
    assert!(HTML_TEMPLATE.contains("lb-grid-toggle"));
    assert!(HTML_TEMPLATE.contains("restoreHash"));
    assert!(HTML_TEMPLATE.contains("syncHash"));
    // Keep [hidden] override at the end of the stylesheet and pixelated after crisp-edges.
    let style_end = HTML_TEMPLATE.find("</style>").expect("style end");
    let style = HTML_TEMPLATE.get(..style_end).expect("style slice");
    let hidden_pos = style
      .rfind("[hidden] { display: none !important; }")
      .expect("hidden rule");
    assert_eq!(
      style.get(hidden_pos..).expect("hidden slice").trim(),
      "[hidden] { display: none !important; }"
    );
    let crisp_pos = style.find("image-rendering: crisp-edges;").expect("crisp-edges");
    let pix_pos = style.find("image-rendering: pixelated;").expect("pixelated");
    assert!(pix_pos > crisp_pos);
  }

  #[tokio::test]
  async fn finalize_writes_valid_self_contained_html_and_propagates_hidden_step_attachments() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("report.html");
    let mut reporter = HtmlReporter::new(path.clone());

    let mut failed = outcome("handles </script> safely", TestStatus::Failed, 1);
    failed.worker_index = 2;
    failed.error = Some(TestFailure {
      message: "assertion failed".into(),
      stack: Some("at specs/a.spec.ts:10:5".into()),
      diff: Some("- expected\n+ actual".into()),
      screenshot: None,
      error_context: Some("- button \"Save\"".into()),
    });
    failed.steps = vec![step(
      "s-visible",
      "save form",
      StepCategory::TestStep,
      vec![step("s-fixture", "fixture capture", StepCategory::Fixture, Vec::new())],
    )];
    failed.attachments = vec![Attachment {
      name: "debug.txt".into(),
      content_type: "text/plain".into(),
      body: AttachmentBody::Bytes(b"payload".to_vec()),
      step_id: Some("s-fixture".into()),
    }];
    record(&mut reporter, failed).await;
    reporter.finalize().await.expect("finalize");

    let html = std::fs::read_to_string(&path).expect("read report");
    assert!(!html.contains("/*REPORT_DATA*/"));
    let marker = "<script id=\"report-data\" type=\"application/json\">";
    let start = html.find(marker).expect("data tag") + marker.len();
    let tail = html.get(start..).expect("tail");
    let end = tail.find("</script>").expect("closing tag");
    let parsed: serde_json::Value =
      serde_json::from_str(tail.get(..end).expect("json slice")).expect("valid embedded json");
    assert_eq!(parsed["tests"][0]["name"], "handles </script> safely");
    assert_eq!(parsed["tests"][0]["attempts"][0]["steps"][0]["has_attachments"], true);
    assert_eq!(parsed["tests"][0]["attempts"][0]["worker"], 2);
  }
}
