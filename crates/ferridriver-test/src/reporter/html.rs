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

const HTML_TEMPLATE: &str = r###"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>ferridriver test report</title>
<link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16'%3E%3Ccircle cx='8' cy='8' r='6' fill='none' stroke='%237aa2f7' stroke-width='1.8'/%3E%3Ccircle cx='8' cy='8' r='2.4' fill='%237aa2f7'/%3E%3C/svg%3E">
<script>
/* Apply the stored explicit theme before first paint so a dark-pref user
   on a light OS (or vice versa) gets no flash. "auto" stays attribute-free
   and follows prefers-color-scheme via CSS. Shares key with Web UI Mode. */
(() => {
  try {
    const pref = localStorage.getItem("fd-ui-theme");
    if (pref === "light" || pref === "dark") document.documentElement.dataset.theme = pref;
  } catch (_) { /* private mode */ }
})();
</script>
<style>
  :root {
    color-scheme: light;
    --bg: #ffffff;
    --bg-panel: #f6f7f8;
    --bg-inset: #eef0f3;
    --bg-hover: #e9ebee;
    --bg-active: #dde3ed;
    --border: #d8dbe0;
    --border-strong: #bfc5cd;
    --fg: #21252b;
    --fg-mid: #4b5460;
    --fg-dim: #767f8a;
    --accent: #2e6bd6;
    --accent-dim: #2558b8;
    --accent-soft: rgba(46, 107, 214, 0.08);
    --green: #1a7f37;
    --green-soft: rgba(26, 127, 55, 0.11);
    --red: #d1242f;
    --red-soft: rgba(209, 36, 47, 0.1);
    --amber: #9a6700;
    --amber-soft: rgba(154, 103, 0, 0.11);
    --orange: #bc4c00;
    --orange-soft: rgba(188, 76, 0, 0.11);
    --gray: #8c959f;
    --gray-soft: rgba(140, 149, 159, 0.14);
    --danger-bg: #fdeef0;
    --error-border: rgba(209, 36, 47, 0.4);
    --btn-hover-fg: #10131a;
    --checker-a: #e8eaed;
    --checker-b: #f7f8fa;
    --overlay-bg: rgba(16, 19, 26, 0.72);
    --shadow-lg: 0 18px 48px rgba(16, 19, 26, 0.24);
    --mono: ui-monospace, "SF Mono", SFMono-Regular, Menlo, Consolas, monospace;
    font-size: 14px;
  }
  :root[data-theme="dark"] {
    color-scheme: dark;
    --bg: #16161e;
    --bg-panel: #1a1b26;
    --bg-inset: #13131a;
    --bg-hover: #222330;
    --bg-active: #2a2c3d;
    --border: #2c2e3f;
    --border-strong: #3b3d52;
    --fg: #c0caf5;
    --fg-mid: #9aa5ce;
    --fg-dim: #676e95;
    --accent: #7aa2f7;
    --accent-dim: #3d59a1;
    --accent-soft: rgba(122, 162, 247, 0.1);
    --green: #9ece6a;
    --green-soft: rgba(158, 206, 106, 0.14);
    --red: #f7768e;
    --red-soft: rgba(247, 118, 142, 0.14);
    --amber: #e0af68;
    --amber-soft: rgba(224, 175, 104, 0.14);
    --orange: #ff9e64;
    --orange-soft: rgba(255, 158, 100, 0.14);
    --gray: #565f89;
    --gray-soft: rgba(86, 95, 137, 0.2);
    --danger-bg: #3b2735;
    --error-border: rgba(247, 118, 142, 0.5);
    --btn-hover-fg: #ffffff;
    --checker-a: #1e202e;
    --checker-b: #16161e;
    --overlay-bg: rgba(9, 10, 15, 0.84);
    --shadow-lg: 0 22px 60px rgba(0, 0, 0, 0.55);
  }
  @media (prefers-color-scheme: dark) {
    :root:not([data-theme="light"]) {
      color-scheme: dark;
      --bg: #16161e;
      --bg-panel: #1a1b26;
      --bg-inset: #13131a;
      --bg-hover: #222330;
      --bg-active: #2a2c3d;
      --border: #2c2e3f;
      --border-strong: #3b3d52;
      --fg: #c0caf5;
      --fg-mid: #9aa5ce;
      --fg-dim: #676e95;
      --accent: #7aa2f7;
      --accent-dim: #3d59a1;
      --accent-soft: rgba(122, 162, 247, 0.1);
      --green: #9ece6a;
      --green-soft: rgba(158, 206, 106, 0.14);
      --red: #f7768e;
      --red-soft: rgba(247, 118, 142, 0.14);
      --amber: #e0af68;
      --amber-soft: rgba(224, 175, 104, 0.14);
      --orange: #ff9e64;
      --orange-soft: rgba(255, 158, 100, 0.14);
      --gray: #565f89;
      --gray-soft: rgba(86, 95, 137, 0.2);
      --danger-bg: #3b2735;
      --error-border: rgba(247, 118, 142, 0.5);
      --btn-hover-fg: #ffffff;
      --checker-a: #1e202e;
      --checker-b: #16161e;
      --overlay-bg: rgba(9, 10, 15, 0.84);
      --shadow-lg: 0 22px 60px rgba(0, 0, 0, 0.55);
    }
  }

  * { box-sizing: border-box; margin: 0; padding: 0; }
  html { min-height: 100%; }
  body {
    background: var(--bg);
    color: var(--fg);
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Helvetica, Arial, sans-serif;
    min-height: 100vh;
    display: flex;
    flex-direction: column;
    -webkit-font-smoothing: antialiased;
  }
  a { color: var(--accent); text-decoration: none; }
  a:hover { text-decoration: underline; }

  button {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    background: var(--bg-active);
    color: var(--fg);
    border: 1px solid var(--border-strong);
    border-radius: 5px;
    padding: 5px 10px;
    font-size: 12px;
    font-family: inherit;
    cursor: pointer;
    white-space: nowrap;
    transition: border-color 0.12s, color 0.12s, background 0.12s;
  }
  button svg { width: 13px; height: 13px; flex: none; }
  button:hover:not(:disabled) { border-color: var(--accent); color: var(--btn-hover-fg); }
  button:disabled { opacity: 0.4; cursor: default; }
  button.primary { background: var(--accent-dim); border-color: var(--accent-dim); color: #fff; }
  button.primary:hover:not(:disabled) { background: var(--accent); border-color: var(--accent); color: #fff; }
  button.subtle { background: transparent; border-color: transparent; color: var(--fg-dim); padding: 4px 8px; }
  button.subtle:hover:not(:disabled) { color: var(--fg); border-color: var(--border-strong); background: var(--bg-hover); }
  button.sm { padding: 2px 8px; font-size: 11px; border-radius: 4px; }
  button.sm svg { width: 12px; height: 12px; }
  button.copied { border-color: var(--green) !important; color: var(--green) !important; background: var(--green-soft) !important; }

  kbd {
    font-family: var(--mono);
    font-size: 10px;
    color: var(--fg-dim);
    background: var(--bg-inset);
    border: 1px solid var(--border-strong);
    border-bottom-width: 2px;
    border-radius: 4px;
    padding: 0 4px;
    line-height: 1.5;
  }

  /* ── Status icons ── */
  .sicon { width: 16px; height: 16px; flex: none; display: inline-flex; align-items: center; justify-content: center; }
  .sicon svg { width: 14px; height: 14px; display: block; }
  .sicon.s-passed { color: var(--green); }
  .sicon.s-failed { color: var(--red); }
  .sicon.s-skipped { color: var(--gray); }
  .sicon.s-flaky { color: var(--orange); }
  .sicon.s-idle { color: var(--fg-dim); }

  /* ── Header ── */
  header {
    position: sticky;
    top: 0;
    z-index: 20;
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 0 18px;
    min-height: 46px;
    background: var(--bg-panel);
    border-bottom: 1px solid var(--border);
    flex-wrap: wrap;
  }
  .brand { display: flex; align-items: center; gap: 8px; flex: none; }
  .brand svg { width: 16px; height: 16px; }
  .brand h1 { font-size: 14px; font-weight: 650; letter-spacing: 0.01em; color: var(--fg); }
  .brand .mode {
    font-size: 10px;
    font-weight: 600;
    color: var(--fg-dim);
    text-transform: uppercase;
    letter-spacing: 0.08em;
    border: 1px solid var(--border-strong);
    border-radius: 4px;
    padding: 1px 6px;
  }

  /* ── Top view switcher ── */
  .views {
    display: inline-flex;
    align-items: center;
    background: var(--bg-inset);
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 2px;
    gap: 2px;
  }
  .view-btn {
    background: transparent;
    border: 1px solid transparent;
    color: var(--fg-mid);
    padding: 4px 10px;
    border-radius: 4px;
    font-size: 12px;
    font-weight: 500;
    gap: 6px;
  }
  .view-btn:hover { background: var(--bg-hover); border-color: transparent; color: var(--fg); }
  .view-btn.active {
    background: var(--bg-panel);
    border-color: var(--border-strong);
    color: var(--accent);
    font-weight: 600;
  }
  .view-btn kbd { opacity: 0.65; }

  .header-right {
    margin-left: auto;
    display: flex;
    align-items: center;
    gap: 12px;
    font-size: 12px;
    color: var(--fg-dim);
  }
  .run-meta {
    display: flex;
    align-items: center;
    gap: 10px;
    font-variant-numeric: tabular-nums;
  }
  .run-meta b { color: var(--fg); font-weight: 600; }
  .run-meta .pass-pct { font-weight: 600; }
  .run-meta .pass-pct.ok { color: var(--green); }
  .run-meta .pass-pct.warn { color: var(--orange); }
  .run-meta .pass-pct.bad { color: var(--red); }

  /* ── Segmented pass-rate summary bar ── */
  .summary-bar {
    height: 4px;
    width: 100%;
    display: flex;
    background: var(--bg-inset);
    overflow: hidden;
    flex: none;
  }
  .summary-bar .seg { height: 100%; transition: width 0.25s ease; }
  .summary-bar .seg-passed { background: var(--green); }
  .summary-bar .seg-flaky { background: var(--orange); }
  .summary-bar .seg-failed { background: var(--red); }
  .summary-bar .seg-skipped { background: var(--gray); }

  /* ── Controls bar ── */
  .controls {
    background: var(--bg-panel);
    border-bottom: 1px solid var(--border);
    padding: 10px 18px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .controls-row {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .chips { display: flex; gap: 5px; flex-wrap: wrap; align-items: center; }
  .chip-btn {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 12px;
    padding: 4px 10px;
    border-radius: 999px;
    border: 1px solid var(--border);
    color: var(--fg-mid);
    background: var(--bg);
    cursor: pointer;
    font-weight: 500;
  }
  .chip-btn:hover { border-color: var(--border-strong); color: var(--fg); }
  .chip-btn.on { border-color: var(--accent); color: var(--accent); background: var(--accent-soft); font-weight: 600; }
  .chip-btn.on[data-status="passed"] { border-color: var(--green); color: var(--green); background: var(--green-soft); }
  .chip-btn.on[data-status="failed"] { border-color: var(--red); color: var(--red); background: var(--red-soft); }
  .chip-btn.on[data-status="flaky"] { border-color: var(--orange); color: var(--orange); background: var(--orange-soft); }
  .chip-btn.on[data-status="skipped"] { border-color: var(--gray); color: var(--fg-mid); background: var(--gray-soft); }
  .chip-btn .n { font-variant-numeric: tabular-nums; opacity: 0.85; font-size: 11px; }

  .toolbar-right {
    margin-left: auto;
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .search-wrap { position: relative; min-width: 220px; flex: 1; max-width: 320px; }
  .search-wrap input {
    width: 100%;
    background: var(--bg-inset);
    border: 1px solid var(--border);
    border-radius: 5px;
    color: var(--fg);
    padding: 5px 28px 5px 28px;
    font-size: 12px;
    font-family: inherit;
    outline: none;
  }
  .search-wrap input:focus { border-color: var(--accent); background: var(--bg); }
  .search-wrap .search-ico {
    position: absolute;
    left: 8px;
    top: 50%;
    transform: translateY(-50%);
    color: var(--fg-dim);
    width: 13px;
    height: 13px;
    pointer-events: none;
  }
  .search-wrap .hint {
    position: absolute;
    right: 7px;
    top: 50%;
    transform: translateY(-50%);
    pointer-events: none;
  }
  select {
    background: var(--bg-inset);
    border: 1px solid var(--border);
    color: var(--fg);
    border-radius: 5px;
    padding: 5px 9px;
    font-size: 12px;
    font-family: inherit;
    outline: none;
    cursor: pointer;
  }
  select:focus { border-color: var(--accent); }

  .subfilters {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    font-size: 11px;
  }
  .subfilters:empty { display: none; }
  .subfilters .sub-label { color: var(--fg-dim); font-weight: 600; text-transform: uppercase; letter-spacing: 0.05em; font-size: 10px; margin-right: 2px; }
  .pill {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 1px 8px;
    border-radius: 999px;
    font-size: 11px;
    background: var(--bg-inset);
    border: 1px solid var(--border);
    color: var(--fg-mid);
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }
  .pill.clickable { cursor: pointer; }
  .pill.clickable:hover { border-color: var(--accent); color: var(--accent); }
  .pill.active { border-color: var(--accent); color: var(--accent); background: var(--accent-soft); font-weight: 600; }
  .pill.project { font-family: var(--mono); font-size: 10.5px; }
  .pill.repeat { border-color: var(--amber); color: var(--amber); background: var(--amber-soft); font-weight: 600; }
  .pill.worker-active { border-color: var(--accent); color: var(--accent); background: var(--accent-soft); font-weight: 600; }
  .pill.attach-ind { color: var(--accent); border-color: var(--accent-soft); background: var(--accent-soft); padding: 0 5px; }
  .pill.attach-ind svg { width: 11px; height: 11px; }

  /* ── Main content ── */
  main {
    flex: 1;
    width: 100%;
    max-width: 1360px;
    margin: 0 auto;
    padding: 16px 18px 48px;
  }
  .empty {
    text-align: center;
    padding: 56px 24px;
    color: var(--fg-dim);
    background: var(--bg-panel);
    border: 1px dashed var(--border-strong);
    border-radius: 8px;
    font-size: 13px;
  }

  /* ── Run errors card ── */
  .run-errors {
    margin-bottom: 16px;
    border: 1px solid var(--error-border);
    background: var(--danger-bg);
    border-radius: 8px;
    overflow: hidden;
  }
  .run-errors-head {
    padding: 9px 14px;
    font-size: 12px;
    font-weight: 600;
    color: var(--red);
    border-bottom: 1px solid var(--error-border);
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .run-errors-body { padding: 10px 14px; display: flex; flex-direction: column; gap: 10px; }

  /* ── File / Describe groups ── */
  .group {
    margin-bottom: 14px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg-panel);
    overflow: hidden;
    content-visibility: auto;
    contain-intrinsic-size: auto 180px;
  }
  .group-head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    cursor: pointer;
    user-select: none;
    background: var(--bg-panel);
    border-bottom: 1px solid var(--border);
    transition: background 0.12s;
  }
  .group.collapsed .group-head { border-bottom-color: transparent; }
  .group-head:hover { background: var(--bg-hover); }
  .group-head .chev {
    width: 14px;
    height: 14px;
    color: var(--fg-dim);
    flex: none;
    transition: transform 0.14s ease;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }
  .group.collapsed .group-head .chev { transform: rotate(-90deg); }
  .group-name {
    font-size: 12.5px;
    font-weight: 600;
    color: var(--fg);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .group-name.mono { font-family: var(--mono); font-size: 12px; }
  .group-counts {
    margin-left: auto;
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 11px;
    font-variant-numeric: tabular-nums;
    color: var(--fg-dim);
  }
  .gc-pass { color: var(--green); font-weight: 600; }
  .gc-fail { color: var(--red); font-weight: 600; }
  .gc-flaky { color: var(--orange); font-weight: 600; }
  .gc-skip { color: var(--gray); font-weight: 600; }
  .group-body { background: var(--bg); }
  .group.collapsed .group-body { display: none; }

  /* ── Test rows ── */
  .flat-list {
    border: 1px solid var(--border);
    border-radius: 8px;
    overflow: hidden;
    background: var(--bg);
  }
  .test {
    border-bottom: 1px solid var(--border);
    background: var(--bg);
    content-visibility: auto;
    contain-intrinsic-size: auto 42px;
  }
  .test:last-child { border-bottom: none; }
  .test-header {
    padding: 9px 14px;
    display: flex;
    align-items: center;
    gap: 9px;
    cursor: pointer;
    border-left: 3px solid transparent;
    transition: background 0.1s;
    flex-wrap: wrap;
  }
  .test-header:hover { background: var(--bg-hover); }
  .test.focused > .test-header { background: var(--bg-active); border-left-color: var(--accent); }
  .test.open > .test-header { background: var(--bg-panel); }
  .test.open.focused > .test-header { background: var(--bg-active); }
  .test-title-col {
    flex: 1;
    min-width: 180px;
    display: flex;
    align-items: baseline;
    gap: 8px;
    flex-wrap: wrap;
  }
  .test-name { font-size: 13px; font-weight: 500; color: var(--fg); overflow-wrap: anywhere; }
  .test-suite { color: var(--fg-dim); font-size: 11.5px; }
  .test-file-hint { color: var(--fg-dim); font-family: var(--mono); font-size: 11px; }
  .test-chips { display: flex; align-items: center; gap: 5px; flex-wrap: wrap; }
  .test-dur {
    color: var(--fg-dim);
    font-size: 12px;
    font-variant-numeric: tabular-nums;
    min-width: 50px;
    text-align: right;
  }
  .test-details {
    display: none;
    padding: 14px 16px 16px;
    background: var(--bg);
    border-top: 1px solid var(--border);
  }
  .test.open > .test-details { display: block; }

  /* ── Detail header & attempt tabs ── */
  .detail-top {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
    margin-bottom: 12px;
  }
  .detail-loc {
    font-family: var(--mono);
    font-size: 11.5px;
    color: var(--fg-dim);
    overflow-wrap: anywhere;
  }
  .detail-actions { margin-left: auto; display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }

  .attempt-tabs {
    display: flex;
    align-items: center;
    gap: 2px;
    border-bottom: 1px solid var(--border);
    margin-bottom: 12px;
    flex-wrap: wrap;
  }
  .attempt-tab {
    background: transparent;
    border: none;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    padding: 6px 12px;
    color: var(--fg-dim);
    font-size: 12px;
    gap: 6px;
  }
  .attempt-tab:hover { color: var(--fg); border-bottom-color: var(--border-strong); background: transparent; }
  .attempt-tab.active { color: var(--accent); border-bottom-color: var(--accent); font-weight: 600; }

  .attempt-block { margin-bottom: 14px; }
  .attempt-block:last-child { margin-bottom: 0; }
  .attempt-block + .attempt-block {
    border-top: 1px dashed var(--border-strong);
    padding-top: 14px;
  }
  .attempt-meta {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    font-size: 12px;
    color: var(--fg-dim);
    margin-bottom: 10px;
    font-variant-numeric: tabular-nums;
  }
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 11px;
    font-weight: 600;
    padding: 1px 8px;
    border-radius: 999px;
    border: 1px solid var(--border-strong);
    color: var(--fg-mid);
    white-space: nowrap;
  }
  .badge.passed { color: var(--green); border-color: var(--green); background: var(--green-soft); }
  .badge.failed, .badge.timedout, .badge.interrupted { color: var(--red); border-color: var(--red); background: var(--red-soft); }
  .badge.flaky { color: var(--orange); border-color: var(--orange); background: var(--orange-soft); }
  .badge.skipped { color: var(--gray); border-color: var(--gray); background: var(--gray-soft); }

  /* ── Section labels & blocks ── */
  .section-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    margin: 14px 0 6px;
  }
  .section-head:first-child { margin-top: 0; }
  .label {
    font-size: 11px;
    font-weight: 650;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    color: var(--fg-dim);
  }
  .error-card {
    background: var(--danger-bg);
    border: 1px solid var(--error-border);
    border-radius: 6px;
    padding: 10px 12px;
    margin-bottom: 8px;
  }
  .error-msg {
    font-family: var(--mono);
    font-size: 12px;
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    color: var(--red);
  }
  .error-loc {
    font-family: var(--mono);
    font-size: 11px;
    color: var(--fg-mid);
    margin-top: 5px;
  }
  .stack-box {
    margin-top: 8px;
    padding-top: 8px;
    border-top: 1px solid var(--error-border);
    color: var(--fg-mid);
    font-family: var(--mono);
    font-size: 11px;
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 240px;
    overflow: auto;
  }
  .diff-box, .io-box, .aria-box {
    background: var(--bg-inset);
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 10px 12px;
    margin-top: 6px;
    font-family: var(--mono);
    font-size: 12px;
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 320px;
    overflow: auto;
    color: var(--fg-mid);
  }
  .diff-box .del { color: var(--red); }
  .diff-box .ins { color: var(--green); }
  .aria-wrap {
    margin-top: 8px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg-panel);
    overflow: hidden;
  }
  .aria-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 6px 10px;
    font-size: 11.5px;
    font-weight: 600;
    color: var(--fg-mid);
    cursor: pointer;
    user-select: none;
  }
  .aria-head:hover { background: var(--bg-hover); }
  .aria-wrap .aria-box { margin-top: 0; border: none; border-top: 1px solid var(--border); border-radius: 0; }
  .aria-wrap.collapsed .aria-box { display: none; }

  /* ── Steps waterfall ── */
  .step-filter {
    background: var(--bg-inset);
    border: 1px solid var(--border);
    border-radius: 4px;
    color: var(--fg);
    padding: 3px 8px;
    font-size: 11.5px;
    font-family: inherit;
    width: 210px;
    outline: none;
  }
  .step-filter:focus { border-color: var(--accent); background: var(--bg); }
  .steps-list {
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg-panel);
    overflow: hidden;
  }
  .step-node { border-bottom: 1px solid var(--border); }
  .step-node:last-child { border-bottom: none; }
  .step-row {
    display: flex;
    align-items: center;
    gap: 7px;
    padding: 5px 10px;
    font-size: 12px;
    line-height: 1.4;
    transition: background 0.08s;
  }
  .step-row:hover { background: var(--bg-hover); }
  .step-toggle {
    width: 14px;
    height: 14px;
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--fg-dim);
    cursor: pointer;
    transition: transform 0.12s;
  }
  .step-node.collapsed > .step-row .step-toggle { transform: rotate(-90deg); }
  .step-toggle.leaf { visibility: hidden; pointer-events: none; }
  .step-main {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: baseline;
    gap: 6px;
    flex-wrap: wrap;
    font-family: var(--mono);
    font-size: 11.5px;
  }
  .step-title { color: var(--fg); overflow-wrap: anywhere; }
  .step-subtitle { color: var(--fg-dim); }
  .step-loc { color: var(--fg-dim); font-size: 10.5px; }
  .step-right {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: none;
  }
  .step-dur {
    font-family: var(--mono);
    font-size: 11px;
    color: var(--fg-dim);
    font-variant-numeric: tabular-nums;
    min-width: 44px;
    text-align: right;
  }
  .step-bar-track {
    width: 72px;
    height: 5px;
    border-radius: 3px;
    background: var(--bg-inset);
    overflow: hidden;
    flex: none;
  }
  .step-bar-fill {
    height: 100%;
    border-radius: 3px;
    background: var(--accent);
  }
  .step-bar-fill.failed { background: var(--red); }
  .step-bar-fill.slow { background: var(--amber); }
  .step-bar-fill.skipped { background: var(--gray); }
  .step-err {
    margin: 2px 10px 6px 34px;
    padding: 5px 8px;
    border-radius: 4px;
    background: var(--danger-bg);
    border: 1px solid var(--error-border);
    color: var(--red);
    font-family: var(--mono);
    font-size: 11px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .step-children {
    border-top: 1px solid var(--border);
    background: var(--bg);
  }
  .step-node.collapsed > .step-children { display: none; }

  /* ── Visual comparisons ── */
  .visual {
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 10px 12px;
    margin-top: 8px;
    background: var(--bg-panel);
    font-size: 12px;
  }
  .visual-head {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  .visual-head strong { font-family: var(--mono); font-size: 12px; }
  .visual-modes { margin-left: auto; display: flex; gap: 4px; flex-wrap: wrap; align-items: center; }
  .visual-modes button { background: var(--bg); border: 1px solid var(--border); color: var(--fg-mid); }
  .visual-modes button.active { background: var(--accent-soft); border-color: var(--accent); color: var(--accent); font-weight: 600; }
  .visual-panes { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 10px; margin-top: 10px; }
  .visual-pane {
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 5px;
    padding: 8px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .visual-pane-lbl { font-size: 11px; color: var(--fg-dim); font-weight: 600; display: flex; justify-content: space-between; align-items: center; }
  .visual-pane img, .visual-single img {
    max-width: 100%;
    max-height: 320px;
    width: auto;
    height: auto;
    object-fit: contain;
    border-radius: 4px;
    display: block;
    cursor: zoom-in;
    background: repeating-conic-gradient(var(--checker-a) 0% 25%, var(--checker-b) 0% 50%) 50% / 14px 14px;
    border: 1px solid var(--border);
  }
  .visual-stage-wrap { margin-top: 10px; display: flex; flex-direction: column; align-items: flex-start; gap: 8px; }
  .visual-slider-box, .visual-onion-box {
    position: relative;
    display: inline-block;
    max-width: 100%;
    border: 1px solid var(--border);
    border-radius: 5px;
    overflow: hidden;
    background: repeating-conic-gradient(var(--checker-a) 0% 25%, var(--checker-b) 0% 50%) 50% / 14px 14px;
    cursor: zoom-in;
  }
  .visual-slider-box > img, .visual-onion-box > img {
    display: block;
    max-width: 100%;
    max-height: 420px;
    width: auto;
    height: auto;
  }
  .visual-slider-box .slider-over {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
    pointer-events: none;
  }
  .visual-slider-box .divider {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 2px;
    background: var(--accent);
    box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.35);
    pointer-events: none;
  }
  .visual-onion-box .onion-over {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
    pointer-events: none;
  }
  .visual-range-row {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    max-width: 420px;
    font-size: 11.5px;
    color: var(--fg-dim);
    font-variant-numeric: tabular-nums;
  }
  .visual-range-row input[type="range"] { flex: 1; accent-color: var(--accent); cursor: pointer; }

  /* ── Attachments ── */
  .attachments { display: flex; flex-direction: column; gap: 8px; margin-top: 6px; }
  .attachment {
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 9px 11px;
    font-size: 12px;
    background: var(--bg-panel);
  }
  .attachment-head {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .attachment-head .meta { color: var(--fg-dim); font-family: var(--mono); font-size: 11px; }
  .attachment-head .att-actions { margin-left: auto; display: flex; gap: 6px; align-items: center; }
  .attachment img.thumb {
    max-width: 100%;
    max-height: 280px;
    width: auto;
    border-radius: 5px;
    margin-top: 8px;
    display: block;
    cursor: zoom-in;
    border: 1px solid var(--border);
    background: repeating-conic-gradient(var(--checker-a) 0% 25%, var(--checker-b) 0% 50%) 50% / 14px 14px;
  }
  .attachment video { max-width: 100%; max-height: 320px; border-radius: 5px; margin-top: 8px; display: block; }
  .trace-cmd {
    margin-top: 8px;
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    background: var(--bg-inset);
    border: 1px solid var(--border);
    border-radius: 5px;
    padding: 6px 9px;
  }
  .trace-cmd code {
    font-family: var(--mono);
    font-size: 11.5px;
    color: var(--fg);
    overflow-wrap: anywhere;
    flex: 1;
  }

  /* ── Speedboard view ── */
  .metrics-strip {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(170px, 1fr));
    gap: 10px;
    margin-bottom: 16px;
  }
  .metric-card {
    background: var(--bg-panel);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 12px 14px;
  }
  .metric-card .m-lbl {
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    color: var(--fg-dim);
    margin-bottom: 4px;
  }
  .metric-card .m-val {
    font-size: 20px;
    font-weight: 650;
    color: var(--fg);
    font-variant-numeric: tabular-nums;
  }
  .metric-card .m-sub {
    font-size: 11px;
    color: var(--fg-dim);
    margin-top: 2px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .speed-table {
    border: 1px solid var(--border);
    border-radius: 8px;
    overflow: hidden;
    background: var(--bg);
  }
  .speed-row {
    display: grid;
    grid-template-columns: 38px 20px minmax(200px, 1.4fr) minmax(140px, 1fr) 74px;
    align-items: center;
    gap: 10px;
    padding: 9px 14px;
    border-bottom: 1px solid var(--border);
    cursor: pointer;
    transition: background 0.1s;
    content-visibility: auto;
    contain-intrinsic-size: auto 42px;
  }
  .speed-row:last-child { border-bottom: none; }
  .speed-row:hover { background: var(--bg-hover); }
  .speed-rank { font-family: var(--mono); font-size: 11px; color: var(--fg-dim); font-variant-numeric: tabular-nums; }
  .speed-info { min-width: 0; }
  .speed-name { font-size: 13px; font-weight: 500; color: var(--fg); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .speed-meta { font-size: 11px; color: var(--fg-dim); font-family: var(--mono); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .speed-bar-wrap { height: 8px; background: var(--bg-inset); border-radius: 4px; overflow: hidden; }
  .speed-bar { height: 100%; border-radius: 4px; background: var(--accent); min-width: 3px; }
  .speed-bar.passed { background: var(--green); }
  .speed-bar.failed { background: var(--red); }
  .speed-bar.flaky { background: var(--orange); }
  .speed-bar.skipped { background: var(--gray); }
  .speed-dur { text-align: right; font-family: var(--mono); font-size: 12px; font-weight: 600; font-variant-numeric: tabular-nums; color: var(--fg); }

  /* ── Timeline Gantt view ── */
  .timeline-note {
    font-size: 12px;
    color: var(--fg-dim);
    margin-bottom: 10px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 8px;
  }
  .timeline-legend { display: flex; align-items: center; gap: 12px; font-size: 11.5px; }
  .legend-item { display: inline-flex; align-items: center; gap: 5px; }
  .legend-dot { width: 9px; height: 9px; border-radius: 2px; }
  .timeline-box {
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg-panel);
    overflow-x: auto;
  }
  .timeline-inner { min-width: 640px; }
  .timeline-axis {
    display: grid;
    grid-template-columns: 110px 1fr;
    border-bottom: 1px solid var(--border);
    background: var(--bg-inset);
    font-size: 10.5px;
    font-family: var(--mono);
    color: var(--fg-dim);
  }
  .timeline-axis-corner { padding: 7px 10px; font-weight: 600; border-right: 1px solid var(--border); }
  .timeline-axis-track { position: relative; height: 28px; }
  .timeline-tick {
    position: absolute;
    top: 0;
    bottom: 0;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    white-space: nowrap;
    padding: 0 4px;
  }
  .timeline-tick.first { transform: none; left: 0 !important; }
  .timeline-tick.last { transform: translateX(-100%); }
  .timeline-lane {
    display: grid;
    grid-template-columns: 110px 1fr;
    border-bottom: 1px solid var(--border);
    min-height: 40px;
  }
  .timeline-lane:last-child { border-bottom: none; }
  .timeline-worker {
    padding: 8px 10px;
    border-right: 1px solid var(--border);
    font-size: 12px;
    font-weight: 600;
    color: var(--fg-mid);
    display: flex;
    align-items: center;
    cursor: pointer;
    background: var(--bg-panel);
  }
  .timeline-worker:hover { color: var(--accent); background: var(--bg-hover); }
  .timeline-track {
    position: relative;
    background: var(--bg);
    min-height: 40px;
  }
  .timeline-gridline {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 1px;
    background: var(--border);
    opacity: 0.45;
    pointer-events: none;
  }
  .timeline-bar {
    position: absolute;
    top: 7px;
    height: 26px;
    border-radius: 4px;
    cursor: pointer;
    overflow: hidden;
    padding: 0 5px;
    display: flex;
    align-items: center;
    font-size: 11px;
    font-weight: 500;
    color: #fff;
    white-space: nowrap;
    text-overflow: ellipsis;
    min-width: 4px;
    border: 1px solid rgba(0, 0, 0, 0.14);
    transition: filter 0.1s, transform 0.1s;
  }
  .timeline-bar:hover { filter: brightness(1.12); z-index: 4; transform: translateY(-1px); }
  .timeline-bar.passed { background: var(--green); }
  .timeline-bar.failed { background: var(--red); }
  .timeline-bar.flaky { background: var(--orange); }
  .timeline-bar.skipped { background: var(--gray); }
  :root[data-theme="dark"] .timeline-bar.passed,
  :root[data-theme="dark"] .timeline-bar.flaky { color: #11131a; }
  @media (prefers-color-scheme: dark) {
    :root:not([data-theme="light"]) .timeline-bar.passed,
    :root:not([data-theme="light"]) .timeline-bar.flaky { color: #11131a; }
  }

  .timeline-tooltip {
    position: fixed;
    z-index: 80;
    pointer-events: none;
    background: var(--bg-panel);
    border: 1px solid var(--border-strong);
    border-radius: 6px;
    padding: 8px 10px;
    box-shadow: var(--shadow-lg);
    font-size: 11.5px;
    max-width: 340px;
    display: none;
  }
  .timeline-tooltip.visible { display: block; }
  .timeline-tooltip .tt-title { font-weight: 600; color: var(--fg); margin-bottom: 3px; overflow-wrap: anywhere; }
  .timeline-tooltip .tt-meta { color: var(--fg-dim); font-family: var(--mono); font-size: 11px; line-height: 1.5; }

  /* ── 1:1 Pixel Zoom & Pan Lightbox ── */
  .modal-backdrop {
    position: fixed;
    inset: 0;
    z-index: 100;
    background: var(--overlay-bg);
    display: none;
    flex-direction: column;
    backdrop-filter: blur(3px);
  }
  .modal-backdrop.open { display: flex; }

  .lb-bar {
    flex: none;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 16px;
    background: var(--bg-panel);
    border-bottom: 1px solid var(--border);
    flex-wrap: wrap;
  }
  .lb-title-group { display: flex; align-items: baseline; gap: 8px; min-width: 0; }
  .lb-title { font-family: var(--mono); font-size: 12.5px; font-weight: 600; color: var(--fg); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 34vw; }
  .lb-dims { font-family: var(--mono); font-size: 11px; color: var(--fg-dim); font-variant-numeric: tabular-nums; white-space: nowrap; }
  .lb-modes { display: flex; align-items: center; gap: 4px; flex-wrap: wrap; }
  .lb-modes button.active { background: var(--accent-soft); border-color: var(--accent); color: var(--accent); font-weight: 600; }
  .lb-blend { display: inline-flex; align-items: center; gap: 6px; font-size: 11.5px; color: var(--fg-dim); font-variant-numeric: tabular-nums; }
  .lb-blend input[type="range"] { width: 110px; accent-color: var(--accent); cursor: pointer; }
  .lb-controls {
    margin-left: auto;
    display: flex;
    align-items: center;
    gap: 5px;
    flex-wrap: wrap;
  }
  .lb-zoom-readout {
    min-width: 48px;
    text-align: center;
    font-family: var(--mono);
    font-size: 12px;
    font-weight: 600;
    color: var(--fg);
    font-variant-numeric: tabular-nums;
  }
  .lb-pixel {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--bg-inset);
    border: 1px solid var(--border);
    font-family: var(--mono);
    font-size: 11px;
    color: var(--fg-mid);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .lb-swatch {
    width: 10px;
    height: 10px;
    border-radius: 2px;
    border: 1px solid var(--border-strong);
    flex: none;
    background: transparent;
  }
  .lb-controls button.active { background: var(--accent-soft); border-color: var(--accent); color: var(--accent); font-weight: 600; }

  .lb-stage {
    flex: 1;
    position: relative;
    overflow: hidden;
    user-select: none;
    touch-action: none;
    cursor: grab;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .lb-stage.dragging { cursor: grabbing; }
  .lb-canvas {
    position: absolute;
    left: 0;
    top: 0;
    transform-origin: 0 0;
    background: repeating-conic-gradient(var(--checker-a) 0% 25%, var(--checker-b) 0% 50%) 0 0 / 16px 16px;
    box-shadow: var(--shadow-lg);
    outline: 1px solid var(--border-strong);
  }
  .lb-canvas img {
    display: block;
    user-select: none;
    -webkit-user-drag: none;
  }
  .lb-canvas.pixelated img {
    image-rendering: crisp-edges;
    image-rendering: pixelated;
  }
  .lb-canvas .lb-overlay-img {
    position: absolute;
    left: 0;
    top: 0;
    width: 100%;
    height: 100%;
    pointer-events: none;
  }
  .lb-canvas .lb-divider {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 2px;
    background: var(--accent);
    box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.4);
    pointer-events: none;
  }
  .lb-pixel-grid {
    position: absolute;
    pointer-events: none;
    background-image:
      linear-gradient(to right, rgba(128, 128, 128, 0.38) 1px, transparent 1px),
      linear-gradient(to bottom, rgba(128, 128, 128, 0.38) 1px, transparent 1px);
    z-index: 2;
  }
  .lb-foot {
    flex: none;
    padding: 6px 16px;
    background: var(--bg-panel);
    border-top: 1px solid var(--border);
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 11px;
    color: var(--fg-dim);
    flex-wrap: wrap;
    gap: 8px;
  }

  /* ── Shortcuts help modal ── */
  .help-dialog {
    margin: auto;
    width: min(560px, 92vw);
    max-height: 86vh;
    overflow: auto;
    background: var(--bg-panel);
    border: 1px solid var(--border-strong);
    border-radius: 10px;
    box-shadow: var(--shadow-lg);
    padding: 18px 20px;
  }
  .help-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 14px;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--border);
  }
  .help-head h2 { font-size: 15px; font-weight: 650; }
  .help-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: 14px;
  }
  .help-group h3 {
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    color: var(--fg-dim);
    margin-bottom: 8px;
  }
  .help-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 4px 0;
    font-size: 12.5px;
    color: var(--fg-mid);
  }
  .help-keys { display: inline-flex; gap: 4px; align-items: center; }

  @media (max-width: 720px) {
    header { padding: 8px 12px; }
    .controls { padding: 10px 12px; }
    main { padding: 12px 12px 36px; }
    .speed-row { grid-template-columns: 30px 18px 1fr 62px; }
    .speed-bar-wrap { display: none; }
    .run-meta .when { display: none; }
  }

  ::-webkit-scrollbar { width: 10px; height: 10px; }
  ::-webkit-scrollbar-thumb { background: var(--border-strong); border-radius: 5px; border: 2px solid var(--bg); }
  ::-webkit-scrollbar-track { background: transparent; }

  [hidden] { display: none !important; }
</style>
</head>
<body>
<header>
  <div class="brand">
    <svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="6" fill="none" stroke="var(--accent)" stroke-width="1.8"/><circle cx="8" cy="8" r="2.4" fill="var(--accent)"/></svg>
    <h1>ferridriver</h1>
    <span class="mode">Test report</span>
  </div>
  <nav class="views" aria-label="Report views">
    <button type="button" class="view-btn active" data-view="tests">Tests <kbd>1</kbd></button>
    <button type="button" class="view-btn" data-view="speedboard">Speedboard <kbd>2</kbd></button>
    <button type="button" class="view-btn" data-view="timeline">Timeline <kbd>3</kbd></button>
  </nav>
  <div class="header-right">
    <div class="run-meta" id="run-meta"></div>
    <button type="button" id="help-btn" class="subtle" title="Keyboard shortcuts (?)" aria-label="Keyboard shortcuts">
      <svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M6.4 6.2a1.7 1.7 0 0 1 3.3.6c0 1.1-1.7 1.3-1.7 2.4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><circle cx="8" cy="11.6" r="0.9" fill="currentColor"/></svg>
      <span>?</span>
    </button>
    <button type="button" id="theme-toggle" class="subtle" title="Theme"><span id="theme-icon"></span><span id="theme-label">Auto</span></button>
  </div>
</header>
<div class="summary-bar" id="summary-bar" role="img" aria-label="Test outcome breakdown"></div>
<div class="controls" id="controls">
  <div class="controls-row">
    <div class="chips" id="status-chips"></div>
    <div class="toolbar-right">
      <div class="search-wrap">
        <svg class="search-ico" viewBox="0 0 16 16" aria-hidden="true"><circle cx="7" cy="7" r="4.6" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M10.5 10.5L14 14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/></svg>
        <input id="search" type="search" placeholder="Filter tests, files, @tags..." autocomplete="off" spellcheck="false" aria-label="Filter tests">
        <kbd class="hint">/</kbd>
      </div>
      <select id="project" aria-label="Filter by project"></select>
      <select id="sort" aria-label="Sort tests">
        <option value="order">Run order</option>
        <option value="slowest">Slowest first</option>
        <option value="failed">Failed first</option>
        <option value="name">Name</option>
      </select>
      <button type="button" id="toggle-all-btn" class="subtle" title="Expand or collapse all groups">Collapse all</button>
    </div>
  </div>
  <div class="subfilters" id="subfilters"></div>
</div>
<main id="content"></main>

<div class="timeline-tooltip" id="timeline-tooltip"></div>

<!-- 1:1 Pixel Zoom & Pan Lightbox -->
<div class="modal-backdrop" id="lightbox" role="dialog" aria-modal="true" aria-label="Image inspection lightbox">
  <div class="lb-bar">
    <div class="lb-title-group">
      <span class="lb-title" id="lb-title"></span>
      <span class="lb-dims" id="lb-dims"></span>
    </div>
    <div class="lb-modes" id="lb-modes"></div>
    <div class="lb-blend" id="lb-blend" hidden>
      <span id="lb-blend-label">Split</span>
      <input type="range" id="lb-blend-range" min="0" max="100" value="50" aria-label="Comparison blend or split">
      <span id="lb-blend-val">50%</span>
    </div>
    <div class="lb-controls">
      <span class="lb-pixel" id="lb-pixel" hidden><span class="lb-swatch" id="lb-swatch"></span><span id="lb-pixel-text"></span></span>
      <button type="button" id="lb-fit" class="sm" title="Fit to viewport (0)" aria-label="Fit to viewport">Fit</button>
      <button type="button" id="lb-1to1" class="sm" title="True 1:1 native pixels (1)" aria-label="Zoom 1:1 native pixels">1:1</button>
      <button type="button" id="lb-grid-toggle" class="sm" title="Toggle pixel grid (g)" aria-label="Toggle pixel grid" aria-pressed="false">Grid</button>
      <button type="button" id="lb-out" class="sm" title="Zoom out (-)" aria-label="Zoom out">-</button>
      <span class="lb-zoom-readout" id="lb-zoom-pct">100%</span>
      <button type="button" id="lb-in" class="sm" title="Zoom in (+)" aria-label="Zoom in">+</button>
      <button type="button" id="lb-close" class="sm subtle" title="Close (Esc)" aria-label="Close lightbox">
        <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4.2 4.2l7.6 7.6m0-7.6l-7.6 7.6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>
      </button>
    </div>
  </div>
  <div class="lb-stage" id="lb-stage">
    <div class="lb-canvas" id="lb-canvas"></div>
    <div class="lb-pixel-grid" id="lb-pixel-grid" hidden></div>
  </div>
  <div class="lb-foot">
    <span>Wheel to zoom · Drag to pan · Double-click toggles Fit / 1:1 · Pixelated at &ge; 200% · Pixel grid auto at &ge; 400%</span>
    <span><kbd>+</kbd> <kbd>-</kbd> zoom · <kbd>0</kbd> fit · <kbd>1</kbd> 1:1 · <kbd>g</kbd> grid · <kbd>Esc</kbd> close</span>
  </div>
</div>

<!-- Keyboard Shortcuts Modal -->
<div class="modal-backdrop" id="help-modal" role="dialog" aria-modal="true" aria-label="Keyboard shortcuts">
  <div class="help-dialog">
    <div class="help-head">
      <h2>Keyboard shortcuts</h2>
      <button type="button" id="help-close" class="sm subtle" aria-label="Close shortcuts">
        <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4.2 4.2l7.6 7.6m0-7.6l-7.6 7.6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>
      </button>
    </div>
    <div class="help-grid">
      <div class="help-group">
        <h3>Navigation</h3>
        <div class="help-row"><span>Focus search</span><span class="help-keys"><kbd>/</kbd></span></div>
        <div class="help-row"><span>Next / previous test</span><span class="help-keys"><kbd>j</kbd><kbd>k</kbd> / <kbd>&darr;</kbd><kbd>&uarr;</kbd></span></div>
        <div class="help-row"><span>Toggle test details</span><span class="help-keys"><kbd>Enter</kbd></span></div>
        <div class="help-row"><span>Next / previous failure</span><span class="help-keys"><kbd>n</kbd><kbd>N</kbd></span></div>
        <div class="help-row"><span>Close modal / clear</span><span class="help-keys"><kbd>Esc</kbd></span></div>
      </div>
      <div class="help-group">
        <h3>Views &amp; Lightbox</h3>
        <div class="help-row"><span>Tests / Speedboard / Timeline</span><span class="help-keys"><kbd>1</kbd><kbd>2</kbd><kbd>3</kbd></span></div>
        <div class="help-row"><span>Lightbox: Fit / 1:1</span><span class="help-keys"><kbd>0</kbd><kbd>1</kbd></span></div>
        <div class="help-row"><span>Lightbox: Zoom in / out</span><span class="help-keys"><kbd>+</kbd><kbd>-</kbd></span></div>
        <div class="help-row"><span>Lightbox: Toggle pixel grid</span><span class="help-keys"><kbd>g</kbd></span></div>
        <div class="help-row"><span>Lightbox: Close</span><span class="help-keys"><kbd>Esc</kbd></span></div>
        <div class="help-row"><span>Toggle this help</span><span class="help-keys"><kbd>?</kbd></span></div>
      </div>
    </div>
  </div>
</div>

<script id="report-data" type="application/json">/*REPORT_DATA*/</script>
<script>
"use strict";

const R = JSON.parse(document.getElementById("report-data").textContent);
(R.tests || []).forEach((t, i) => {
  t._idx = i;
  const attempts = t.attempts || [];
  const parts = [
    t.name,
    t.file,
    t.group,
    t.suite || "",
    t.location || "",
  ];
  if (t.tags && t.tags.length) parts.push(...t.tags);
  if (t.annotations && t.annotations.length) {
    for (const a of t.annotations) {
      if (a.type) parts.push(a.type);
      if (a.description) parts.push(a.description);
    }
  }
  const workers = new Set();
  if (attempts.length) {
    for (const a of attempts) {
      workers.add(a.worker ?? 0);
      if (a.error) parts.push(a.error);
    }
  } else {
    workers.add(0);
  }
  t._search = parts.filter(Boolean).join(" ").toLowerCase();
  t._workerSet = workers;
});

const $ = (id) => document.getElementById(id);
const esc = (s) => String(s == null ? "" : s)
  .replace(/&/g, "&amp;")
  .replace(/</g, "&lt;")
  .replace(/>/g, "&gt;")
  .replace(/"/g, "&quot;");

function dur(ms) {
  if (ms == null) return "";
  if (ms < 1000) return ms + "ms";
  if (ms < 60000) return (ms / 1000).toFixed(ms < 10000 ? 2 : 1) + "s";
  const m = Math.floor(ms / 60000);
  const s = ((ms % 60000) / 1000).toFixed(0);
  return m + "m " + s + "s";
}

function fmtSize(n) {
  if (n == null) return "";
  if (n < 1024) return n + " B";
  if (n < 1048576) return (n / 1024).toFixed(0) + " KB";
  return (n / 1048576).toFixed(1) + " MB";
}

function isFailedStatus(status) {
  return status === "failed" || status === "timed out" || status === "timedout" || status === "interrupted";
}

function statusKey(status) {
  if (isFailedStatus(status)) return "failed";
  if (status === "passed" || status === "flaky" || status === "skipped") return status;
  return "idle";
}

/* ── Inline SVG icons (shared with Web UI Mode) ── */
const ICON_SVG = {
  passed: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3.4 8.6l3.1 3.1 6.1-6.6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  failed: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4.6 4.6l6.8 6.8m0-6.8l-6.8 6.8" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>',
  skipped: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4.5 8h7" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>',
  flaky: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 3.1v5.7" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/><circle cx="8" cy="12" r="1.15" fill="currentColor"/></svg>',
  idle: '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="5" fill="none" stroke="currentColor" stroke-width="1.6"/></svg>',
  chev: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4.5 6l3.5 4 3.5-4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  clip: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M10.8 4.4L6 9.2a1.7 1.7 0 0 0 2.4 2.4l5-5a3.2 3.2 0 0 0-4.5-4.5l-5.3 5.3a4.6 4.6 0 0 0 6.5 6.5l4.4-4.4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  copy: '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="5" y="5" width="8.5" height="9" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M11 5V3.5A1.5 1.5 0 0 0 9.5 2h-6A1.5 1.5 0 0 0 2 3.5v6A1.5 1.5 0 0 0 3.5 11H5" fill="none" stroke="currentColor" stroke-width="1.5"/></svg>',
  spark: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 1.8l1.4 4.1L13.5 7.3l-4.1 1.4L8 12.8l-1.4-4.1-4.1-1.4 4.1-1.4z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/></svg>',
  zoom: '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="7" cy="7" r="4.5" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M10.4 10.4L14 14M7 5v4M5 7h4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>',
};

function statusIconHtml(status) {
  const key = statusKey(status);
  return `<span class="sicon s-${key}" title="${esc(status)}">${ICON_SVG[key]}</span>`;
}

/* ── Theme toggle (shares fd-ui-theme with Web UI Mode) ── */
const THEME_KEY = "fd-ui-theme";
const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");
let themePref = (() => {
  try {
    const stored = localStorage.getItem(THEME_KEY);
    return stored === "light" || stored === "dark" ? stored : "auto";
  } catch (_) { return "auto"; }
})();

const THEME_ICONS = {
  auto: '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="5.4" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M8 2.6a5.4 5.4 0 0 1 0 10.8z" fill="currentColor"/></svg>',
  light: '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="3.2" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M8 1.2v2M8 12.8v2M1.2 8h2M12.8 8h2M3.2 3.2l1.4 1.4M11.4 11.4l1.4 1.4M12.8 3.2l-1.4 1.4M4.6 11.4l-1.4 1.4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>',
  dark: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M13.4 9.6A5.8 5.8 0 0 1 6.4 2.6a5.8 5.8 0 1 0 7 7z" fill="currentColor"/></svg>',
};

function applyTheme() {
  if (themePref === "auto") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = themePref;
  const label = themePref === "auto" ? "Auto" : themePref === "light" ? "Light" : "Dark";
  $("theme-label").textContent = label;
  $("theme-icon").innerHTML = THEME_ICONS[themePref];
  $("theme-toggle").title = "Theme: " + label.toLowerCase() + " (click to change)";
}

$("theme-toggle").onclick = () => {
  themePref = themePref === "auto" ? "light" : themePref === "light" ? "dark" : "auto";
  try { localStorage.setItem(THEME_KEY, themePref); } catch (_) { /* private mode */ }
  applyTheme();
};
darkQuery.addEventListener("change", () => { if (themePref === "auto") applyTheme(); });
applyTheme();

/* ── State ── */
const allTags = Array.from(new Set((R.tests || []).flatMap((t) => t.tags || []))).sort();
const state = {
  view: "tests",
  status: "all",
  project: "all",
  tag: null,
  worker: null,
  search: "",
  sort: "order",
  collapsedGroups: new Set(),
  openTests: new Set(),
  selectedAttempt: new Map(), // testIdx -> attempt index (0..N-1) or "all"
  stepFilters: new Map(),     // `${testIdx}:${attemptIdx}` -> query string
  focusedIdx: null,
};

// Registry of lightbox payloads rendered in the DOM (avoids large data URLs in attributes)
const lbPayloads = new Map();
let lbPayloadSeq = 0;
function registerLbPayload(payload) {
  const key = "lb-" + (++lbPayloadSeq);
  lbPayloads.set(key, payload);
  return key;
}

function copyText(text, btn) {
  const done = () => {
    if (!btn) return;
    const prev = btn.dataset.origHtml || btn.innerHTML;
    btn.dataset.origHtml = prev;
    btn.classList.add("copied");
    btn.innerHTML = ICON_SVG.passed + "<span>Copied!</span>";
    clearTimeout(btn._copyTimer);
    btn._copyTimer = setTimeout(() => {
      btn.classList.remove("copied");
      btn.innerHTML = btn.dataset.origHtml;
    }, 1800);
  };
  if (navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(text).then(done).catch(() => fallbackCopy(text, done));
  } else {
    fallbackCopy(text, done);
  }
}

function fallbackCopy(text, done) {
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    document.execCommand("copy");
    ta.remove();
    done();
  } catch (_) { /* clipboard blocked */ }
}

/* ── Header summary & segmented bar ── */
function renderHeaderSummary() {
  const purePassed = Math.max(0, (R.passed || 0) - (R.flaky || 0));
  const flaky = R.flaky || 0;
  const failed = R.failed || 0;
  const skipped = R.skipped || 0;
  const total = Math.max(R.total || 0, purePassed + flaky + failed + skipped);
  const pct = total > 0 ? Math.round(((purePassed + flaky) / total) * 100) : 100;
  const pctCls = failed > 0 ? "bad" : flaky > 0 ? "warn" : "ok";
  const when = R.generated_at_ms ? new Date(R.generated_at_ms).toLocaleString() : "";

  $("run-meta").innerHTML =
    `<span class="pass-pct ${pctCls}">${pct}% passed</span>` +
    `<span><b>${dur(R.duration_ms || 0)}</b></span>` +
    (when ? `<span class="when">${esc(when)}</span>` : "");

  const bar = $("summary-bar");
  if (total === 0) {
    bar.innerHTML = "";
    return;
  }
  const seg = (cls, count, label) => count > 0
    ? `<div class="seg seg-${cls}" style="width:${(count / total) * 100}%" title="${count} ${label} (${((count / total) * 100).toFixed(1)}%)"></div>`
    : "";
  bar.innerHTML =
    seg("passed", purePassed, "passed") +
    seg("flaky", flaky, "flaky") +
    seg("failed", failed, "failed") +
    seg("skipped", skipped, "skipped");
}

function testMatchesBaseFilters(t, needle) {
  if (state.project !== "all" && (t.project || "") !== state.project) return false;
  if (state.tag && !(t.tags || []).includes(state.tag)) return false;
  if (state.worker !== null && !t._workerSet.has(state.worker)) return false;
  if (needle && !t._search.includes(needle)) return false;
  return true;
}

function testMatchesStatus(t, status) {
  if (status === "all") return true;
  if (status === "failed") return isFailedStatus(t.status);
  return t.status === status;
}

function sortTests(list) {
  if (state.sort === "slowest") {
    return list.slice().sort((a, b) => b.duration_ms - a.duration_ms);
  }
  if (state.sort === "failed") {
    const rank = (s) => isFailedStatus(s) ? 0 : s === "flaky" ? 1 : s === "passed" ? 2 : 3;
    return list.slice().sort((a, b) => rank(a.status) - rank(b.status) || b.duration_ms - a.duration_ms);
  }
  if (state.sort === "name") {
    return list.slice().sort((a, b) => a.name.localeCompare(b.name));
  }
  return list;
}

function computeFiltered(tests) {
  const src = tests || R.tests || [];
  const needle = state.search ? state.search.toLowerCase() : "";
  const status = state.status;
  const base = [];
  const visibleRaw = [];
  const counts = { all: 0, passed: 0, failed: 0, flaky: 0, skipped: 0 };

  for (let i = 0; i < src.length; i++) {
    const t = src[i];
    if (!testMatchesBaseFilters(t, needle)) continue;
    base.push(t);
    counts.all += 1;
    if (t.status === "passed") counts.passed += 1;
    else if (isFailedStatus(t.status)) counts.failed += 1;
    else if (t.status === "flaky") counts.flaky += 1;
    else if (t.status === "skipped") counts.skipped += 1;

    if (testMatchesStatus(t, status)) visibleRaw.push(t);
  }

  return { base, counts, visible: sortTests(visibleRaw) };
}

function visibleTests() {
  return computeFiltered(R.tests).visible;
}

let lastVisible = [];
let searchRaf = 0;
function cancelPendingSearchRender() {
  if (searchRaf) {
    cancelAnimationFrame(searchRaf);
    searchRaf = 0;
  }
}
function scheduleSearchRender() {
  if ((R.tests || []).length <= 200) {
    render();
    return;
  }
  if (searchRaf) return;
  searchRaf = requestAnimationFrame(() => {
    searchRaf = 0;
    render();
  });
}

/* ── URL hash state sync ── */
let lastSyncedHash = (() => {
  try { return location.hash || ""; } catch (_) { return ""; }
})();

function restoreHash() {
  try {
    const raw = (location.hash || "").replace(/^#/, "");
    if (!raw) return;
    const params = new URLSearchParams(raw);
    const v = params.get("view");
    if (v === "tests" || v === "speedboard" || v === "timeline") state.view = v;
    const st = params.get("status");
    if (st === "all" || st === "passed" || st === "failed" || st === "flaky" || st === "skipped") {
      state.status = st;
    }
    const pr = params.get("project");
    if (pr && Array.isArray(R.projects) && R.projects.includes(pr)) state.project = pr;
    const tg = params.get("tag");
    if (tg && allTags.includes(tg)) state.tag = tg;
    const q = params.get("search");
    if (q) {
      state.search = q;
      $("search").value = q;
    }
  } catch (_) { /* invalid hash or restricted origin */ }
}

function syncHash() {
  try {
    const params = new URLSearchParams();
    if (state.view !== "tests") params.set("view", state.view);
    if (state.status !== "all") params.set("status", state.status);
    if (state.project !== "all") params.set("project", state.project);
    if (state.tag) params.set("tag", state.tag);
    if (state.search) params.set("search", state.search);
    const qs = params.toString();
    const nextHash = qs ? "#" + qs : "";
    if (nextHash === lastSyncedHash) return;
    lastSyncedHash = nextHash;
    const baseUrl = location.href.split("#")[0];
    history.replaceState(null, "", nextHash ? baseUrl + nextHash : baseUrl);
  } catch (_) { /* file:// or opaque origin */ }
}

function renderStatusChips(counts) {
  const c = counts || computeFiltered(R.tests).counts;
  const defs = [
    ["all", "All", null, c.all],
    ["passed", "Passed", "passed", c.passed],
    ["failed", "Failed", "failed", c.failed],
    ["flaky", "Flaky", "flaky", c.flaky],
    ["skipped", "Skipped", "skipped", c.skipped],
  ];
  const el = $("status-chips");
  el.innerHTML = defs.map(([key, label, icon, count]) => {
    const on = state.status === key ? " on" : "";
    const ic = icon ? statusIconHtml(icon) : "";
    return `<button type="button" class="chip-btn${on}" data-status="${key}">${ic}<span>${label}</span><span class="n">${count}</span></button>`;
  }).join("");
  for (const btn of el.querySelectorAll(".chip-btn")) {
    btn.onclick = () => {
      state.status = btn.dataset.status;
      render();
    };
  }
}

function renderProjects() {
  const select = $("project");
  if (!R.projects || !R.projects.length) {
    select.style.display = "none";
    return;
  }
  select.innerHTML = ["all", ...R.projects]
    .map((p) => `<option value="${esc(p)}">${p === "all" ? "All projects" : esc(p)}</option>`)
    .join("");
  select.value = state.project;
  select.onchange = () => { state.project = select.value; render(); };
}

function renderSubfilters() {
  const el = $("subfilters");
  const parts = [];
  if (state.worker !== null) {
    parts.push(`<span class="sub-label">Worker</span><button type="button" class="pill clickable worker-active" id="clear-worker" title="Clear worker filter">Worker ${state.worker} &times;</button>`);
  }
  if (allTags.length) {
    parts.push('<span class="sub-label">Tags</span>');
    for (const tag of allTags) {
      const cls = state.tag === tag ? "pill clickable active" : "pill clickable";
      parts.push(`<button type="button" class="${cls}" data-tag="${esc(tag)}">${esc(tag)}</button>`);
    }
  }
  const hasAny = state.status !== "all" || state.project !== "all" || state.tag !== null || state.worker !== null || state.search !== "";
  if (hasAny && (state.worker !== null || state.tag !== null)) {
    parts.push('<button type="button" class="subtle sm" id="clear-all-filters">Reset filters</button>');
  }
  el.innerHTML = parts.join("");
  const cw = $("clear-worker");
  if (cw) cw.onclick = () => { state.worker = null; render(); };
  const ca = $("clear-all-filters");
  if (ca) ca.onclick = () => resetFilters();
  for (const btn of el.querySelectorAll("[data-tag]")) {
    btn.onclick = () => {
      state.tag = state.tag === btn.dataset.tag ? null : btn.dataset.tag;
      render();
    };
  }
}

function resetFilters() {
  state.status = "all";
  state.project = "all";
  state.tag = null;
  state.worker = null;
  state.search = "";
  $("search").value = "";
  if ($("project").options.length) $("project").value = "all";
  render();
}

function updateViewControls(visible, groups) {
  for (const btn of document.querySelectorAll(".view-btn")) {
    btn.classList.toggle("active", btn.dataset.view === state.view);
  }
  $("sort").style.display = state.view === "tests" ? "" : "none";
  $("toggle-all-btn").style.display = state.view === "tests" ? "" : "none";
  if (state.view === "tests") {
    const tests = visible || lastVisible;
    if (state.sort === "order") {
      const gs = groups || groupTests(tests);
      const allCollapsed = gs.length > 0 && gs.every((g) => state.collapsedGroups.has(g.key));
      $("toggle-all-btn").textContent = allCollapsed ? "Expand all" : "Collapse all";
    } else {
      const allOpen = tests.length > 0 && tests.every((t) => state.openTests.has(t._idx));
      $("toggle-all-btn").textContent = allOpen ? "Collapse all" : "Expand all";
    }
  }
}

function groupTests(tests) {
  const groups = [];
  const map = new Map();
  for (const t of tests) {
    let g = map.get(t.group);
    if (!g) {
      g = { key: t.group, tests: [] };
      map.set(t.group, g);
      groups.push(g);
    }
    g.tests.push(t);
  }
  if (R.merge_files) groups.sort((a, b) => a.key.localeCompare(b.key));
  return groups;
}

/* ── Main Render Dispatcher ── */
function render() {
  cancelPendingSearchRender();
  lbPayloads.clear();
  lbPayloadSeq = 0;
  const { counts, visible } = computeFiltered(R.tests);
  lastVisible = visible;
  const groups = state.view === "tests" && state.sort === "order" ? groupTests(visible) : null;
  renderStatusChips(counts);
  renderSubfilters();
  updateViewControls(visible, groups);
  syncHash();
  hideTimelineTooltip();

  if (state.view === "tests") renderTestsView(visible, groups);
  else if (state.view === "speedboard") renderSpeedboardView(visible);
  else renderTimelineView(visible);
}

/* ── Run-level errors ── */
function runErrorsHtml() {
  if (!R.errors || !R.errors.length) return "";
  const items = R.errors.map((err) => renderErrorCard(err)).join("");
  return `<div class="run-errors"><div class="run-errors-head">${statusIconHtml("failed")}<span>Errors outside any test (${R.errors.length})</span></div><div class="run-errors-body">${items}</div></div>`;
}

/* ── View 1: Tests ── */
function renderTestsView(visible, precomputedGroups) {
  const content = $("content");
  const tests = visible || visibleTests();
  const errors = runErrorsHtml();
  if (!tests.length) {
    content.innerHTML = errors + '<div class="empty">No tests match the current filters.</div>';
    wireErrorCards(content);
    return;
  }

  let html = errors;
  if (state.sort === "order") {
    const groups = precomputedGroups || groupTests(tests);
    for (const g of groups) {
      const collapsed = state.collapsedGroups.has(g.key) ? " collapsed" : "";
      let gp = 0, gf = 0, gfl = 0, gs = 0, gdur = 0;
      for (const t of g.tests) {
        gdur += t.duration_ms || 0;
        if (t.status === "passed") gp += 1;
        else if (isFailedStatus(t.status)) gf += 1;
        else if (t.status === "flaky") gfl += 1;
        else if (t.status === "skipped") gs += 1;
      }
      const rollup = gf > 0 ? "failed" : gfl > 0 ? "flaky" : gp > 0 ? "passed" : "skipped";
      const countBits = [];
      if (gp) countBits.push(`<span class="gc-pass">${gp} passed</span>`);
      if (gf) countBits.push(`<span class="gc-fail">${gf} failed</span>`);
      if (gfl) countBits.push(`<span class="gc-flaky">${gfl} flaky</span>`);
      if (gs) countBits.push(`<span class="gc-skip">${gs} skipped</span>`);
      countBits.push(`<span>${dur(gdur)}</span>`);
      const monoCls = R.merge_files ? "" : " mono";
      html += `<section class="group file${collapsed}" data-group="${esc(g.key)}">
        <div class="group-head">
          <span class="chev">${ICON_SVG.chev}</span>
          ${statusIconHtml(rollup)}
          <span class="group-name file-name${monoCls}">${esc(g.key)}</span>
          <span class="group-counts">${countBits.join("")}</span>
        </div>
        <div class="group-body">${g.tests.map((t) => renderTestCard(t, false)).join("")}</div>
      </section>`;
    }
  } else {
    html += `<div class="flat-list">${tests.map((t) => renderTestCard(t, true)).join("")}</div>`;
  }

  content.innerHTML = html;
  wireTestsView(content);
}

function renderTestCard(test, showFileHint) {
  const isOpen = state.openTests.has(test._idx);
  const isFocused = state.focusedIdx === test._idx;
  const cls = "test" + (isOpen ? " open" : "") + (isFocused ? " focused" : "");
  const chips = [];
  if (test.repeat_each_index > 0) {
    chips.push(`<span class="pill repeat" title="repeatEach index">repeat #${test.repeat_each_index}</span>`);
  }
  if (test.project) {
    chips.push(`<span class="pill project clickable" data-pick-project="${esc(test.project)}" title="Filter by project">${esc(test.project)}</span>`);
  }
  for (const tag of test.tags || []) {
    const act = state.tag === tag ? " active" : "";
    chips.push(`<span class="pill clickable${act}" data-pick-tag="${esc(tag)}" title="Filter by tag">${esc(tag)}</span>`);
  }
  if ((test.attempts || []).length > 1) {
    chips.push(`<span class="pill">${test.attempts.length} attempts</span>`);
  }
  for (const a of test.annotations || []) {
    chips.push(`<span class="pill">${esc(a.type)}${a.description ? ": " + esc(a.description) : ""}</span>`);
  }
  const suite = test.suite && test.suite !== test.file ? `<span class="test-suite">${esc(test.suite)}</span>` : "";
  const fileHint = showFileHint ? `<span class="test-file-hint">${esc(test.file)}</span>` : "";

  return `<div class="${cls}" data-test-idx="${test._idx}">
    <div class="test-header">
      ${statusIconHtml(test.status)}
      <div class="test-title-col">
        <span class="test-name">${esc(test.name)}</span>
        ${suite}${fileHint}
      </div>
      <div class="test-chips">${chips.join("")}</div>
      <span class="test-dur">${dur(test.duration_ms)}</span>
    </div>
    <div class="test-details">${isOpen ? renderTestDetails(test) : ""}</div>
  </div>`;
}

function defaultAttemptSelection(test) {
  const attempts = test.attempts || [];
  if (attempts.length <= 1) return 0;
  if (state.selectedAttempt.has(test._idx)) return state.selectedAttempt.get(test._idx);
  // Default to the last attempt (or last failing if flaky? Last attempt shows final outcome, and tabs give instant access).
  return attempts.length - 1;
}

function renderTestDetails(test) {
  const attempts = test.attempts || [];
  if (!attempts.length) return '<div class="empty">No attempt details recorded.</div>';

  const sel = defaultAttemptSelection(test);
  const canCopyPrompt = !R.no_copy_prompt && (isFailedStatus(test.status) || test.status === "flaky");

  let html = `<div class="detail-top">
    <span class="detail-loc">${esc(test.location || test.file)}${test.repeat_each_index > 0 ? " · repeat #" + test.repeat_each_index : ""}</span>
    <div class="detail-actions">
      ${canCopyPrompt ? `<button type="button" class="sm" data-copy-prompt="${test._idx}" title="Copy structured Markdown debugging prompt for an AI assistant">${ICON_SVG.spark}<span>Copy AI prompt</span></button>` : ""}
    </div>
  </div>`;

  if (attempts.length > 1) {
    html += '<div class="attempt-tabs" role="tablist">';
    attempts.forEach((a, idx) => {
      const act = sel === idx ? " active" : "";
      html += `<button type="button" role="tab" class="attempt-tab${act}" data-attempt-tab="${idx}" data-test-idx="${test._idx}">${statusIconHtml(a.status)}<span>Attempt ${a.attempt}</span><span style="opacity:.75">${dur(a.duration_ms)}</span></button>`;
    });
    const allAct = sel === "all" ? " active" : "";
    html += `<button type="button" role="tab" class="attempt-tab${allAct}" data-attempt-tab="all" data-test-idx="${test._idx}">All attempts</button>`;
    html += "</div>";
  }

  if (sel === "all") {
    html += attempts.map((a, idx) => renderAttempt(test, a, idx, true)).join("");
  } else {
    const idx = Math.min(Math.max(0, Number(sel) || 0), attempts.length - 1);
    html += renderAttempt(test, attempts[idx], idx, attempts.length > 1);
  }
  return html;
}

function renderAttempt(test, attempt, attemptIdx, showAttemptLabel) {
  const badgeCls = attempt.status.replace(/\s+/g, "");
  const when = attempt.started_at_ms ? new Date(attempt.started_at_ms).toLocaleTimeString() : "";
  const workerId = attempt.worker ?? 0;

  let html = `<div class="attempt-block" data-attempt-idx="${attemptIdx}">`;
  html += `<div class="attempt-meta">
    ${showAttemptLabel ? `<strong>Attempt ${attempt.attempt}</strong>` : ""}
    <span class="badge ${esc(badgeCls)}">${esc(attempt.status)}</span>
    <span>${dur(attempt.duration_ms)}</span>
    <button type="button" class="pill clickable" data-filter-worker="${workerId}" title="Filter all tests run on worker ${workerId}">worker ${workerId}</button>
    ${when ? `<span>started ${esc(when)}</span>` : ""}
  </div>`;

  const errors = attempt.errors && attempt.errors.length
    ? attempt.errors
    : (attempt.error ? [{ message: attempt.error, stack: attempt.stack, diff: attempt.diff }] : []);
  if (errors.length) {
    html += '<div class="section-head"><span class="label">Errors</span></div>';
    for (const err of errors) html += renderErrorCard(err);
  }

  if (attempt.steps && attempt.steps.length) {
    const totalSteps = countSteps(attempt.steps);
    const filterKey = test._idx + "-" + attemptIdx;
    const query = state.stepFilters.get(filterKey) || "";
    const filtered = query ? filterStepTree(attempt.steps, query.toLowerCase()) : attempt.steps;
    const maxDur = Math.max(attempt.duration_ms || 0, maxStepDuration(attempt.steps), 1);
    html += `<div class="section-head">
      <span class="label">Steps (${totalSteps})</span>
      ${totalSteps > 8 ? `<input type="search" class="step-filter" data-step-filter="${esc(filterKey)}" value="${esc(query)}" placeholder="Filter steps..." aria-label="Filter steps">` : ""}
    </div>`;
    html += `<div class="steps-list" data-steps-container="${esc(filterKey)}">${
      filtered.length ? renderStepsHtml(filtered, maxDur, 0) : '<div class="empty" style="padding:18px">No steps match filter</div>'
    }</div>`;
  }

  if (attempt.snapshots && attempt.snapshots.length) {
    html += '<div class="section-head"><span class="label">Visual comparisons</span></div>';
    html += attempt.snapshots.map((s) => renderSnapshot(s, attempt.attachments || [])).join("");
  }

  if (attempt.attachments && attempt.attachments.length) {
    html += `<div class="section-head"><span class="label">Attachments (${attempt.attachments.length})</span></div>`;
    html += `<div class="attachments">${attempt.attachments.map(renderAttachment).join("")}</div>`;
  }

  if (attempt.stdout) {
    const copyId = registerLbPayload({ text: attempt.stdout });
    html += `<div class="section-head"><span class="label">stdout</span><button type="button" class="sm subtle" data-copy-payload="${copyId}">${ICON_SVG.copy}<span>Copy</span></button></div><div class="io-box">${esc(attempt.stdout)}</div>`;
  }
  if (attempt.stderr) {
    const copyId = registerLbPayload({ text: attempt.stderr });
    html += `<div class="section-head"><span class="label">stderr</span><button type="button" class="sm subtle" data-copy-payload="${copyId}">${ICON_SVG.copy}<span>Copy</span></button></div><div class="io-box">${esc(attempt.stderr)}</div>`;
  }

  return html + "</div>";
}

function renderErrorCard(err) {
  let html = '<div class="error-card">';
  html += `<div class="error-msg">${esc(err.message)}</div>`;
  if (err.location) html += `<div class="error-loc">${esc(err.location)}</div>`;
  if (err.diff) html += `<div class="diff-box">${diffHtml(err.diff)}</div>`;
  if (err.stack) html += `<div class="stack-box">${esc(err.stack)}</div>`;
  if (err.error_context) {
    const copyId = registerLbPayload({ text: err.error_context });
    html += `<div class="aria-wrap collapsed">
      <div class="aria-head">
        <span>Page snapshot (ARIA context)</span>
        <button type="button" class="sm subtle" data-copy-payload="${copyId}">${ICON_SVG.copy}<span>Copy</span></button>
      </div>
      <div class="aria-box">${esc(err.error_context)}</div>
    </div>`;
  }
  return html + "</div>";
}

function diffHtml(diff) {
  return diff.split("\n").map((line) => {
    if (line.startsWith("-") && !line.startsWith("  -")) return `<span class="del">${esc(line)}</span>`;
    if (line.startsWith("+")) return `<span class="ins">${esc(line)}</span>`;
    return esc(line);
  }).join("\n");
}

function countSteps(steps) {
  let n = 0;
  for (const s of steps) n += 1 + (s.steps ? countSteps(s.steps) : 0);
  return n;
}

function maxStepDuration(steps) {
  let m = 0;
  for (const s of steps) {
    if (s.duration_ms > m) m = s.duration_ms;
    if (s.steps && s.steps.length) {
      const cm = maxStepDuration(s.steps);
      if (cm > m) m = cm;
    }
  }
  return m;
}

function filterStepTree(steps, needle) {
  const out = [];
  for (const s of steps) {
    const children = s.steps ? filterStepTree(s.steps, needle) : [];
    const text = (s.title + " " + (s.subtitle || "") + " " + (s.location || "") + " " + (s.error || "")).toLowerCase();
    if (text.includes(needle) || children.length > 0) {
      out.push(Object.assign({}, s, { steps: children }));
    }
  }
  return out;
}

function renderStepsHtml(steps, maxDur, depth) {
  return steps.map((step) => {
    const hasKids = step.steps && step.steps.length > 0;
    const pad = 10 + depth * 18;
    const pct = Math.max(2, Math.min(100, Math.round(((step.duration_ms || 0) / maxDur) * 100)));
    const barCls = isFailedStatus(step.status) ? " failed"
      : step.status === "skipped" ? " skipped"
      : pct >= 55 ? " slow" : "";
    const attachPill = step.has_attachments
      ? `<span class="pill attach-ind" title="Step contains attachment">${ICON_SVG.clip}</span>`
      : "";
    const sub = step.subtitle ? `<span class="step-subtitle">${esc(step.subtitle)}</span>` : "";
    const loc = step.location ? `<span class="step-loc">${esc(step.location)}</span>` : "";
    const err = step.error ? `<div class="step-err">${esc(step.error)}</div>` : "";
    const kids = hasKids ? `<div class="step-children">${renderStepsHtml(step.steps, maxDur, depth + 1)}</div>` : "";
    return `<div class="step-node">
      <div class="step-row" style="padding-left:${pad}px">
        <span class="step-toggle${hasKids ? "" : " leaf"}">${ICON_SVG.chev}</span>
        ${statusIconHtml(step.status)}
        <div class="step-main">
          <span class="step-title">${esc(step.title)}</span>
          ${sub}${loc}${attachPill}
        </div>
        <div class="step-right">
          <span class="step-dur">${dur(step.duration_ms)}</span>
          <div class="step-bar-track" title="${dur(step.duration_ms)} (${pct}% of attempt)"><div class="step-bar-fill${barCls}" style="width:${pct}%"></div></div>
        </div>
      </div>
      ${err}${kids}
    </div>`;
  }).join("");
}

/* ── Visual comparisons & attachments ── */
const SNAPSHOT_BADGE = { passed: "passed", changed: "failed", missing: "failed", written: "skipped", updated: "flaky" };

function renderSnapshot(snapshot, attachments) {
  const findImg = (name) => {
    const found = name && attachments.find((a) => a.name === name);
    return found && found.data_url ? found.data_url : null;
  };
  const expected = findImg(snapshot.expected);
  const actual = findImg(snapshot.actual);
  const diff = findImg(snapshot.diff);
  const ratio = snapshot.diff_ratio != null ? `${(snapshot.diff_ratio * 100).toFixed(2)}% of pixels differ` : "";

  const snapPayload = { kind: "snapshot", name: snapshot.name, expected, actual, diff };
  const lbKey = (expected || actual || diff) ? registerLbPayload(snapPayload) : null;

  const modes = [];
  if (expected || actual || diff) modes.push(["side", "Side by side"]);
  if (expected && actual) modes.push(["slider", "Slider"]);
  if (diff) modes.push(["diff", "Diff"]);
  if (expected && actual) modes.push(["onion", "Onion skin"]);

  const modeBtns = modes.map(([mode, label], i) =>
    `<button type="button" class="sm${i === 0 ? " active" : ""}" data-mode="${mode}">${label}</button>`
  ).join("");
  const zoomBtn = lbKey
    ? `<button type="button" class="sm" data-open-lb="${lbKey}" data-lb-mode="auto" title="Inspect at 1:1 native pixel zoom">${ICON_SVG.zoom}<span>Zoom / 1:1</span></button>`
    : "";

  const pane = (label, src, lbMode) => src
    ? `<div class="visual-pane"><div class="visual-pane-lbl"><span>${label}</span><span>Click to zoom</span></div><img src="${src}" alt="${esc(label + " " + snapshot.name)}" data-open-lb="${lbKey}" data-lb-mode="${lbMode}"></div>`
    : "";

  const side = `<div class="visual-panes" data-view="side">${pane("Expected", expected, "expected")}${pane("Actual", actual, "actual")}${pane("Diff", diff, "diff")}</div>`;

  const slider = expected && actual
    ? `<div class="visual-stage-wrap" data-view="slider" hidden>
        <div class="visual-slider-box" data-open-lb="${lbKey}" data-lb-mode="slider" title="Click to inspect slider at 1:1 zoom">
          <img src="${expected}" alt="${esc("Expected " + snapshot.name)}">
          <img class="slider-over" src="${actual}" alt="${esc("Actual " + snapshot.name)}" style="clip-path:inset(0 50% 0 0)">
          <div class="divider" style="left:50%"></div>
        </div>
        <div class="visual-range-row">
          <span>Expected</span>
          <input type="range" class="slider-range" min="0" max="100" value="50" aria-label="${esc("Reveal actual " + snapshot.name)}">
          <span>Actual</span>
        </div>
      </div>`
    : "";

  const diffView = diff
    ? `<div class="visual-stage-wrap" data-view="diff" hidden><div class="visual-single">${pane("Diff", diff, "diff")}</div></div>`
    : "";

  const onion = expected && actual
    ? `<div class="visual-stage-wrap" data-view="onion" hidden>
        <div class="visual-onion-box" data-open-lb="${lbKey}" data-lb-mode="onion" title="Click to inspect onion skin at 1:1 zoom">
          <img src="${expected}" alt="${esc("Expected " + snapshot.name)}">
          <img class="onion-over" src="${actual}" alt="${esc("Actual " + snapshot.name)}" style="opacity:0.5">
        </div>
        <div class="visual-range-row">
          <span>Expected</span>
          <input type="range" class="onion-range" min="0" max="100" value="50" aria-label="${esc("Onion skin opacity " + snapshot.name)}">
          <span class="onion-pct">50%</span>
        </div>
      </div>`
    : "";

  const badgeCls = SNAPSHOT_BADGE[snapshot.status] || "";
  return `<div class="visual" data-snapshot>
    <div class="visual-head">
      <strong>${esc(snapshot.name)}</strong>
      <span class="badge ${badgeCls}">${esc(snapshot.status)}</span>
      ${ratio ? `<span class="test-suite">${esc(ratio)}</span>` : ""}
      <div class="visual-modes">${modeBtns}${zoomBtn}</div>
    </div>
    ${snapshot.message ? `<div class="test-suite" style="margin-top:5px">${esc(snapshot.message)}</div>` : ""}
    ${side}${slider}${diffView}${onion}
  </div>`;
}

function renderAttachment(attachment) {
  const meta = [attachment.content_type, fmtSize(attachment.size)].filter(Boolean).join(" · ");
  let actions = "";
  let body = "";

  if (attachment.data_url && attachment.content_type.startsWith("image/")) {
    const lbKey = registerLbPayload({
      kind: "image",
      name: attachment.name,
      src: attachment.data_url,
      meta,
    });
    actions = `<button type="button" class="sm" data-open-lb="${lbKey}" title="Inspect image at 1:1 native pixel zoom">${ICON_SVG.zoom}<span>Zoom / 1:1</span></button>`;
    body = `<img class="thumb" src="${attachment.data_url}" alt="${esc(attachment.name)}" data-open-lb="${lbKey}" title="Click to inspect at 1:1 zoom">`;
  } else if (attachment.data_url && attachment.content_type.startsWith("video/")) {
    body = `<video controls src="${attachment.data_url}"></video>`;
  } else if (attachment.path) {
    body = `<div class="test-file-hint" style="margin-top:4px">${esc(attachment.path)}</div>`;
    if (attachment.name === "trace" || attachment.content_type === "application/zip" || attachment.path.endsWith(".zip")) {
      const cmd = "ferridriver trace view " + attachment.path;
      const copyId = registerLbPayload({ text: cmd });
      body += `<div class="trace-cmd"><code>${esc(cmd)}</code><button type="button" class="sm" data-copy-payload="${copyId}" title="Copy trace viewer command">${ICON_SVG.copy}<span>Copy</span></button></div>`;
    } else {
      body += `<div style="margin-top:6px"><a href="file://${esc(attachment.path)}" target="_blank" rel="noreferrer">Open file</a></div>`;
    }
  }
  return `<div class="attachment">
    <div class="attachment-head">
      <strong>${esc(attachment.name)}</strong>
      <span class="meta">${esc(meta)}</span>
      <div class="att-actions">${actions}</div>
    </div>
    ${body}
  </div>`;
}

/* ── AI Prompt Builder (Playwright 1.56) ── */
function buildAiPrompt(test) {
  const attempts = test.attempts || [];
  const sel = defaultAttemptSelection(test);
  let target = typeof sel === "number" ? attempts[sel] : null;
  if (!target || (!isFailedStatus(target.status) && attempts.some((a) => isFailedStatus(a.status)))) {
    target = attempts.slice().reverse().find((a) => isFailedStatus(a.status)) || attempts[attempts.length - 1];
  }
  const lines = [];
  lines.push("# Instructions");
  lines.push("");
  lines.push("- Fix the failing ferridriver test below.");
  lines.push("- Inspect the error details, failing steps, and page ARIA snapshot (if present) before editing.");
  lines.push("");
  lines.push("# Test Details");
  lines.push("");
  lines.push(`- **Name:** ${test.name}`);
  lines.push(`- **File:** ${test.location || test.file}`);
  if (test.project) lines.push(`- **Project:** ${test.project}`);
  if (test.repeat_each_index > 0) lines.push(`- **Repeat:** #${test.repeat_each_index}`);
  lines.push(`- **Status:** ${test.status} (${dur(test.duration_ms)})`);
  if (target) {
    lines.push(`- **Attempt:** ${target.attempt} (worker ${target.worker ?? 0}, ${dur(target.duration_ms)})`);
  }

  if (target) {
    const errors = target.errors && target.errors.length
      ? target.errors
      : (target.error ? [{ message: target.error, stack: target.stack, diff: target.diff }] : []);
    if (errors.length) {
      lines.push("");
      lines.push("# Errors");
      errors.forEach((err, i) => {
        lines.push("");
        if (errors.length > 1) lines.push(`## Error ${i + 1}`);
        if (err.location) lines.push(`Location: \`${err.location}\``);
        lines.push("```");
        lines.push(err.message);
        lines.push("```");
        if (err.diff) {
          lines.push("```diff");
          lines.push(err.diff);
          lines.push("```");
        }
        if (err.stack) {
          lines.push("```");
          lines.push(err.stack);
          lines.push("```");
        }
        if (err.error_context) {
          lines.push("");
          lines.push("## Page Snapshot (ARIA)");
          lines.push("```yaml");
          lines.push(err.error_context);
          lines.push("```");
        }
      });
    }

    const failedSteps = collectFailedSteps(target.steps || [], []);
    if (failedSteps.length) {
      lines.push("");
      lines.push("# Failing Steps");
      lines.push("");
      for (const s of failedSteps) {
        lines.push(`- ${s.path} (${dur(s.duration_ms)})${s.location ? " — " + s.location : ""}`);
        if (s.error) lines.push(`  - Error: ${s.error}`);
      }
    }

    if (target.stderr) {
      lines.push("");
      lines.push("# Stderr");
      lines.push("```");
      lines.push(target.stderr.trim().slice(0, 4000));
      lines.push("```");
    }
  }
  return lines.join("\n");
}

function collectFailedSteps(steps, prefix) {
  const out = [];
  for (const s of steps) {
    const path = prefix.concat([s.title]);
    const kids = s.steps ? collectFailedSteps(s.steps, path) : [];
    if (isFailedStatus(s.status) || s.error) {
      out.push({ path: path.join(" > "), duration_ms: s.duration_ms, location: s.location, error: s.error });
    }
    for (const k of kids) out.push(k);
  }
  return out;
}

/* ── Wiring interactive controls inside Tests view ── */
function wireTestsView(root) {
  wireErrorCards(root);

  for (const gHead of root.querySelectorAll(".group-head")) {
    gHead.onclick = () => {
      const sec = gHead.parentElement;
      const key = sec.dataset.group;
      if (state.collapsedGroups.has(key)) state.collapsedGroups.delete(key);
      else state.collapsedGroups.add(key);
      sec.classList.toggle("collapsed");
      updateViewControls();
    };
  }

  for (const row of root.querySelectorAll(".test-header")) {
    row.onclick = (e) => {
      if (e.target.closest("[data-pick-project],[data-pick-tag]")) return;
      const card = row.parentElement;
      const idx = Number(card.dataset.testIdx);
      toggleTestCard(idx);
    };
  }

  for (const p of root.querySelectorAll("[data-pick-project]")) {
    p.onclick = (e) => {
      e.stopPropagation();
      const proj = p.dataset.pickProject;
      state.project = state.project === proj ? "all" : proj;
      if ($("project").options.length) $("project").value = state.project;
      render();
    };
  }

  for (const t of root.querySelectorAll("[data-pick-tag]")) {
    t.onclick = (e) => {
      e.stopPropagation();
      const tag = t.dataset.pickTag;
      state.tag = state.tag === tag ? null : tag;
      render();
    };
  }

  wireDetails(root);
}

function wireErrorCards(root) {
  for (const head of root.querySelectorAll(".aria-head")) {
    head.onclick = (e) => {
      if (e.target.closest("button")) return;
      head.parentElement.classList.toggle("collapsed");
    };
  }
  wireCopyPayloadButtons(root);
}

function wireCopyPayloadButtons(root) {
  for (const btn of root.querySelectorAll("[data-copy-payload]")) {
    btn.onclick = (e) => {
      e.stopPropagation();
      const payload = lbPayloads.get(btn.dataset.copyPayload);
      if (payload && payload.text != null) copyText(payload.text, btn);
    };
  }
}

function wireDetails(root) {
  wireCopyPayloadButtons(root);
  for (const btn of root.querySelectorAll("[data-copy-prompt]")) {
    btn.onclick = (e) => {
      e.stopPropagation();
      const idx = Number(btn.dataset.copyPrompt);
      const test = R.tests[idx];
      if (test) copyText(buildAiPrompt(test), btn);
    };
  }
  for (const tab of root.querySelectorAll("[data-attempt-tab]")) {
    tab.onclick = () => {
      const idx = Number(tab.dataset.testIdx);
      const val = tab.dataset.attemptTab === "all" ? "all" : Number(tab.dataset.attemptTab);
      state.selectedAttempt.set(idx, val);
      refreshTestDetails(idx);
    };
  }
  for (const wBtn of root.querySelectorAll("[data-filter-worker]")) {
    wBtn.onclick = (e) => {
      e.stopPropagation();
      const w = Number(wBtn.dataset.filterWorker);
      state.worker = state.worker === w ? null : w;
      render();
    };
  }
  for (const toggle of root.querySelectorAll(".step-toggle:not(.leaf)")) {
    toggle.onclick = () => {
      const node = toggle.closest(".step-node");
      if (node) node.classList.toggle("collapsed");
    };
  }
  for (const input of root.querySelectorAll("[data-step-filter]")) {
    input.oninput = () => {
      const key = input.dataset.stepFilter;
      state.stepFilters.set(key, input.value);
      const [tIdxStr, aIdxStr] = key.split("-");
      const test = R.tests[Number(tIdxStr)];
      const attempt = test && test.attempts[Number(aIdxStr)];
      const box = root.querySelector(`[data-steps-container="${key}"]`);
      if (!attempt || !box) return;
      const q = input.value.trim().toLowerCase();
      const filtered = q ? filterStepTree(attempt.steps, q) : attempt.steps;
      const maxDur = Math.max(attempt.duration_ms || 0, maxStepDuration(attempt.steps), 1);
      box.innerHTML = filtered.length
        ? renderStepsHtml(filtered, maxDur, 0)
        : '<div class="empty" style="padding:18px">No steps match filter</div>';
      for (const toggle of box.querySelectorAll(".step-toggle:not(.leaf)")) {
        toggle.onclick = () => {
          const node = toggle.closest(".step-node");
          if (node) node.classList.toggle("collapsed");
        };
      }
    };
  }
  wireSnapshots(root);
  wireLightboxTriggers(root);
}

function toggleTestCard(idx) {
  state.focusedIdx = idx;
  if (state.openTests.has(idx)) {
    state.openTests.delete(idx);
  } else {
    state.openTests.add(idx);
  }
  refreshTestDetails(idx);
  updateFocusHighlight();
}

function refreshTestDetails(idx) {
  const card = $("content").querySelector(`.test[data-test-idx="${idx}"]`);
  if (!card) return;
  const isOpen = state.openTests.has(idx);
  card.classList.toggle("open", isOpen);
  const details = card.querySelector(".test-details");
  if (isOpen) {
    details.innerHTML = renderTestDetails(R.tests[idx]);
    wireErrorCards(details);
    wireDetails(details);
  } else {
    details.innerHTML = "";
  }
}

function updateFocusHighlight() {
  for (const card of $("content").querySelectorAll(".test[data-test-idx]")) {
    card.classList.toggle("focused", Number(card.dataset.testIdx) === state.focusedIdx);
  }
}

function wireSnapshots(root) {
  for (const block of root.querySelectorAll("[data-snapshot]")) {
    for (const btn of block.querySelectorAll("[data-mode]")) {
      btn.onclick = () => {
        for (const other of block.querySelectorAll("[data-mode]")) other.classList.toggle("active", other === btn);
        for (const view of block.querySelectorAll("[data-view]")) view.hidden = view.dataset.view !== btn.dataset.mode;
        const slider = block.querySelector(".slider-range");
        if (slider && slider.oninput) slider.oninput();
      };
    }
    const slider = block.querySelector(".slider-range");
    if (slider) {
      const box = block.querySelector(".visual-slider-box");
      const over = box.querySelector(".slider-over");
      const divider = box.querySelector(".divider");
      const sync = () => {
        const val = Number(slider.value);
        over.style.clipPath = `inset(0 ${100 - val}% 0 0)`;
        divider.style.left = val + "%";
      };
      slider.oninput = sync;
      sync();
    }
    const onion = block.querySelector(".onion-range");
    if (onion) {
      const overImg = block.querySelector(".onion-over");
      const pctEl = block.querySelector(".onion-pct");
      onion.oninput = () => {
        overImg.style.opacity = String(Number(onion.value) / 100);
        if (pctEl) pctEl.textContent = onion.value + "%";
      };
    }
  }
}

function wireLightboxTriggers(root) {
  for (const el of root.querySelectorAll("[data-open-lb]")) {
    el.onclick = (e) => {
      e.stopPropagation();
      const payload = lbPayloads.get(el.dataset.openLb);
      if (!payload) return;
      let mode = el.dataset.lbMode || null;
      if (mode === "auto" && payload.kind === "snapshot") {
        const snap = el.closest("[data-snapshot]");
        const activeBtn = snap && snap.querySelector("[data-mode].active");
        const m = activeBtn ? activeBtn.dataset.mode : "side";
        if (m === "slider" || m === "onion" || m === "diff") mode = m;
        else mode = payload.diff ? "diff" : payload.actual ? "actual" : "expected";
      }
      openLightbox(payload, mode);
    };
  }
}

/* ── View 2: Speedboard (Playwright 1.57) ── */
function percentile(sorted, p) {
  if (!sorted.length) return 0;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[idx];
}

function renderSpeedboardView(visible) {
  const content = $("content");
  const tests = (visible || visibleTests()).slice().sort((a, b) => b.duration_ms - a.duration_ms);
  if (!tests.length) {
    content.innerHTML = '<div class="empty">No tests match the current filters.</div>';
    return;
  }

  const dursAsc = tests.map((t) => t.duration_ms || 0).sort((a, b) => a - b);
  const sumDur = dursAsc.reduce((acc, v) => acc + v, 0);
  const p50 = percentile(dursAsc, 50);
  const p95 = percentile(dursAsc, 95);
  const slowest = tests[0];
  const maxDur = Math.max(slowest.duration_ms || 0, 1);

  const metrics = `<div class="metrics-strip">
    <div class="metric-card"><div class="m-lbl">Run duration</div><div class="m-val">${dur(R.duration_ms || sumDur)}</div><div class="m-sub">Cumulative test time: ${dur(sumDur)}</div></div>
    <div class="metric-card"><div class="m-lbl">Tests</div><div class="m-val">${tests.length}</div><div class="m-sub">Filtered from ${(R.tests || []).length} total</div></div>
    <div class="metric-card"><div class="m-lbl">P50 median</div><div class="m-val">${dur(p50)}</div><div class="m-sub">Half of tests finish faster</div></div>
    <div class="metric-card"><div class="m-lbl">P95</div><div class="m-val">${dur(p95)}</div><div class="m-sub">95th percentile duration</div></div>
    <div class="metric-card"><div class="m-lbl">Slowest test</div><div class="m-val">${dur(slowest.duration_ms)}</div><div class="m-sub" title="${esc(slowest.name)}">${esc(slowest.name)}</div></div>
  </div>`;

  const rows = tests.map((t, rank) => {
    const pct = Math.max(1, Math.round(((t.duration_ms || 0) / maxDur) * 100));
    const key = statusKey(t.status);
    const meta = [t.project, t.file, t.repeat_each_index > 0 ? "repeat #" + t.repeat_each_index : ""].filter(Boolean).join(" · ");
    return `<div class="speed-row" data-jump-test="${t._idx}" title="Click to open test details">
      <span class="speed-rank">#${rank + 1}</span>
      ${statusIconHtml(t.status)}
      <div class="speed-info">
        <div class="speed-name">${esc(t.name)}</div>
        <div class="speed-meta">${esc(meta)}</div>
      </div>
      <div class="speed-bar-wrap"><div class="speed-bar ${key}" style="width:${pct}%"></div></div>
      <span class="speed-dur">${dur(t.duration_ms)}</span>
    </div>`;
  }).join("");

  content.innerHTML = metrics + `<div class="speed-table">${rows}</div>`;
  for (const row of content.querySelectorAll("[data-jump-test]")) {
    row.onclick = () => jumpToTest(Number(row.dataset.jumpTest));
  }
}

/* ── View 3: Timeline Gantt (Playwright 1.58) ── */
function renderTimelineView(visible) {
  const content = $("content");
  const tests = visible || visibleTests();
  const entries = [];
  let hasRealTimestamps = false;

  for (const t of tests) {
    (t.attempts || []).forEach((a, aIdx) => {
      if (a.started_at_ms != null) hasRealTimestamps = true;
      entries.push({
        test: t,
        attempt: a,
        attemptIdx: aIdx,
        worker: a.worker ?? 0,
        start: a.started_at_ms,
        duration: Math.max(a.duration_ms || 0, 1),
      });
    });
  }

  if (!entries.length) {
    content.innerHTML = '<div class="empty">No test attempts match the current filters.</div>';
    return;
  }

  // Group by worker sorted ascending
  const byWorker = new Map();
  for (const e of entries) {
    if (!byWorker.has(e.worker)) byWorker.set(e.worker, []);
    byWorker.get(e.worker).push(e);
  }
  const workers = Array.from(byWorker.keys()).sort((a, b) => a - b);

  let minStart = Infinity;
  let maxEnd = -Infinity;
  if (hasRealTimestamps) {
    for (const e of entries) {
      if (e.start != null) {
        if (e.start < minStart) minStart = e.start;
        if (e.start + e.duration > maxEnd) maxEnd = e.start + e.duration;
      }
    }
    // Fill any missing timestamps at minStart
    for (const e of entries) {
      if (e.start == null) {
        e.start = minStart;
        if (e.start + e.duration > maxEnd) maxEnd = e.start + e.duration;
      }
    }
  } else {
    minStart = 0;
    for (const w of workers) {
      let cursor = 0;
      for (const e of byWorker.get(w)) {
        e.start = cursor;
        cursor += e.duration;
        if (cursor > maxEnd) maxEnd = cursor;
      }
    }
  }

  const span = Math.max(maxEnd - minStart, 1);
  const tickCount = 6;
  const ticks = [];
  for (let i = 0; i <= tickCount; i++) {
    const pct = (i / tickCount) * 100;
    const ms = Math.round((span * i) / tickCount);
    const cls = i === 0 ? " first" : i === tickCount ? " last" : "";
    ticks.push({ pct, label: dur(ms), cls });
  }

  const gridlines = ticks.map((tk) => `<div class="timeline-gridline" style="left:${tk.pct}%"></div>`).join("");

  const note = `<div class="timeline-note">
    <span>${workers.length} worker${workers.length === 1 ? "" : "s"} · ${entries.length} attempt${entries.length === 1 ? "" : "s"} · Total span ${dur(span)}${hasRealTimestamps ? "" : " (estimated sequence — no start timestamps recorded)"}</span>
    <div class="timeline-legend">
      <span class="legend-item"><span class="legend-dot" style="background:var(--green)"></span>Passed</span>
      <span class="legend-item"><span class="legend-dot" style="background:var(--red)"></span>Failed</span>
      <span class="legend-item"><span class="legend-dot" style="background:var(--orange)"></span>Flaky</span>
      <span class="legend-item"><span class="legend-dot" style="background:var(--gray)"></span>Skipped</span>
    </div>
  </div>`;

  const axisHtml = `<div class="timeline-axis">
    <div class="timeline-axis-corner">Workers</div>
    <div class="timeline-axis-track">${ticks.map((tk) => `<span class="timeline-tick${tk.cls}" style="left:${tk.pct}%">${esc(tk.label)}</span>`).join("")}</div>
  </div>`;

  const lanesHtml = workers.map((w) => {
    const bars = byWorker.get(w).map((e) => {
      const leftPct = ((e.start - minStart) / span) * 100;
      const widthPct = Math.max(0.35, (e.duration / span) * 100);
      const barCls = e.test.status === "flaky" && e.attempt.status === "passed"
        ? "flaky"
        : statusKey(e.attempt.status);
      const offsetMs = Math.max(0, e.start - minStart);
      return `<div class="timeline-bar ${barCls}" style="left:${leftPct.toFixed(3)}%;width:${widthPct.toFixed(3)}%"
        data-tl-test="${e.test._idx}"
        data-tl-attempt="${e.attemptIdx}"
        data-tl-offset="${offsetMs}">
        ${widthPct > 4 ? esc(e.test.name) : ""}
      </div>`;
    }).join("");
    return `<div class="timeline-lane">
      <div class="timeline-worker" data-tl-worker="${w}" title="Filter Tests view by Worker ${w}">Worker ${w}</div>
      <div class="timeline-track">${gridlines}${bars}</div>
    </div>`;
  }).join("");

  content.innerHTML = note + `<div class="timeline-box"><div class="timeline-inner">${axisHtml}${lanesHtml}</div></div>`;

  for (const wEl of content.querySelectorAll("[data-tl-worker]")) {
    wEl.onclick = () => {
      state.worker = Number(wEl.dataset.tlWorker);
      state.view = "tests";
      render();
    };
  }
  for (const bar of content.querySelectorAll("[data-tl-test]")) {
    const tIdx = Number(bar.dataset.tlTest);
    const aIdx = Number(bar.dataset.tlAttempt);
    const offset = Number(bar.dataset.tlOffset);
    bar.onclick = () => jumpToTest(tIdx, aIdx);
    bar.onmouseenter = (ev) => showTimelineTooltip(ev, R.tests[tIdx], aIdx, offset);
    bar.onmousemove = (ev) => moveTimelineTooltip(ev);
    bar.onmouseleave = hideTimelineTooltip;
  }
}

function showTimelineTooltip(ev, test, attemptIdx, offsetMs) {
  const attempt = test && test.attempts[attemptIdx];
  if (!attempt) return;
  const tt = $("timeline-tooltip");
  const lines = [
    `Status: ${attempt.status} · Duration: ${dur(attempt.duration_ms)}`,
    `Worker ${attempt.worker ?? 0} · Attempt ${attempt.attempt} · +${dur(offsetMs)}`,
  ];
  if (test.project) lines.push(`Project: ${test.project}`);
  lines.push(test.file);
  tt.innerHTML = `<div class="tt-title">${esc(test.name)}</div><div class="tt-meta">${lines.map(esc).join("<br>")}</div>`;
  tt.classList.add("visible");
  moveTimelineTooltip(ev);
}

function moveTimelineTooltip(ev) {
  const tt = $("timeline-tooltip");
  const pad = 14;
  const x = Math.min(window.innerWidth - tt.offsetWidth - pad, ev.clientX + pad);
  const y = Math.min(window.innerHeight - tt.offsetHeight - pad, ev.clientY + pad);
  tt.style.left = Math.max(pad, x) + "px";
  tt.style.top = Math.max(pad, y) + "px";
}

function hideTimelineTooltip() {
  $("timeline-tooltip").classList.remove("visible");
}

function jumpToTest(idx, attemptIdx) {
  const test = R.tests[idx];
  if (!test) return;
  state.view = "tests";
  state.collapsedGroups.delete(test.group);
  state.openTests.add(idx);
  if (attemptIdx != null) state.selectedAttempt.set(idx, attemptIdx);
  state.focusedIdx = idx;
  render();
  const card = $("content").querySelector(`.test[data-test-idx="${idx}"]`);
  if (card) card.scrollIntoView({ behavior: "smooth", block: "center" });
}

/* ── Interactive 1:1 Pixel Zoom & Pan Lightbox ── */
const lb = {
  open: false,
  payload: null,
  mode: "image",
  zoom: 1,
  fitZoom: 1,
  panX: 0,
  panY: 0,
  natW: 0,
  natH: 0,
  blend: 50,
  gridPref: "auto",
  baseSampler: null,
  overSampler: null,
  dragging: false,
  dragStartX: 0,
  dragStartY: 0,
  panStartX: 0,
  panStartY: 0,
};

function hex2(v) {
  return v.toString(16).padStart(2, "0");
}

function createPixelSampler(img) {
  try {
    const w = img.naturalWidth || img.width;
    const h = img.naturalHeight || img.height;
    if (!w || !h) return null;
    const c = document.createElement("canvas");
    c.width = w;
    c.height = h;
    const ctx = c.getContext("2d", { willReadFrequently: true });
    if (!ctx) return null;
    ctx.drawImage(img, 0, 0, w, h);
    ctx.getImageData(0, 0, 1, 1);
    return { ctx, w, h };
  } catch (_) {
    return null;
  }
}

function sampleSamplerPixel(sampler, px, py) {
  if (!sampler || lb.natW <= 0 || lb.natH <= 0) return null;
  try {
    const sx = sampler.w === lb.natW ? px : Math.min(sampler.w - 1, Math.floor((px / lb.natW) * sampler.w));
    const sy = sampler.h === lb.natH ? py : Math.min(sampler.h - 1, Math.floor((py / lb.natH) * sampler.h));
    if (sx < 0 || sy < 0 || sx >= sampler.w || sy >= sampler.h) return null;
    const d = sampler.ctx.getImageData(sx, sy, 1, 1).data;
    return [d[0], d[1], d[2], d[3]];
  } catch (_) {
    return null;
  }
}

function hideLbPixel() {
  const pill = $("lb-pixel");
  if (pill) pill.hidden = true;
}

function updateLbPixel(clientX, clientY) {
  const pill = $("lb-pixel");
  if (!pill || !lb.open || lb.natW <= 0 || lb.natH <= 0) {
    hideLbPixel();
    return;
  }
  const rect = lbStage.getBoundingClientRect();
  const px = Math.floor((clientX - rect.left - lb.panX) / lb.zoom);
  const py = Math.floor((clientY - rect.top - lb.panY) / lb.zoom);
  if (px < 0 || py < 0 || px >= lb.natW || py >= lb.natH) {
    pill.hidden = true;
    return;
  }
  let sampler = lb.baseSampler;
  if (lb.mode === "slider" && lb.overSampler && (px / lb.natW) * 100 <= lb.blend) {
    sampler = lb.overSampler;
  }
  const rgba = sampleSamplerPixel(sampler, px, py);
  const swatch = $("lb-swatch");
  const textEl = $("lb-pixel-text");
  if (rgba) {
    const [r, g, b, a] = rgba;
    const hex = "#" + hex2(r) + hex2(g) + hex2(b) + (a < 255 ? hex2(a) : "");
    swatch.style.background = `rgba(${r}, ${g}, ${b}, ${(a / 255).toFixed(3)})`;
    swatch.hidden = false;
    textEl.textContent = `${px}, ${py} · ${hex}`;
  } else {
    swatch.hidden = true;
    textEl.textContent = `${px}, ${py}`;
  }
  pill.hidden = false;
}

function isLbGridVisible() {
  return lb.natW > 0 && lb.natH > 0 && (
    (lb.gridPref === "auto" && lb.zoom >= 4) ||
    (lb.gridPref === "on" && lb.zoom >= 3)
  );
}

function toggleLbGrid() {
  if (isLbGridVisible() || lb.gridPref === "on") {
    lb.gridPref = "off";
  } else {
    lb.gridPref = "on";
  }
  applyLightboxTransform();
}

function openLightbox(payload, requestedMode) {
  lb.open = true;
  lb.payload = payload;
  lb.blend = 50;
  lb.gridPref = "auto";
  lb.natW = 0;
  lb.natH = 0;
  lb.baseSampler = null;
  lb.overSampler = null;
  hideLbPixel();

  if (payload.kind === "snapshot") {
    const valid = availableSnapshotModes(payload);
    lb.mode = valid.includes(requestedMode) ? requestedMode : valid[0];
  } else {
    lb.mode = "image";
  }

  $("lb-title").textContent = payload.name || "Image";
  $("lb-dims").textContent = "";
  $("lightbox").classList.add("open");
  document.body.style.overflow = "hidden";
  renderLightboxModeBar();
  renderLightboxCanvas(true);
}

function closeLightbox() {
  if (!lb.open) return;
  lb.open = false;
  lb.dragging = false;
  lb.baseSampler = null;
  lb.overSampler = null;
  hideLbPixel();
  const gridEl = $("lb-pixel-grid");
  if (gridEl) gridEl.hidden = true;
  $("lightbox").classList.remove("open");
  $("lb-canvas").innerHTML = "";
  document.body.style.overflow = "";
}

function availableSnapshotModes(p) {
  const out = [];
  if (p.expected) out.push("expected");
  if (p.actual) out.push("actual");
  if (p.diff) out.push("diff");
  if (p.expected && p.actual) { out.push("slider"); out.push("onion"); }
  return out;
}

const LB_MODE_LABELS = { expected: "Expected", actual: "Actual", diff: "Diff", slider: "Slider", onion: "Onion" };

function renderLightboxModeBar() {
  const modesEl = $("lb-modes");
  const blendEl = $("lb-blend");
  if (!lb.payload || lb.payload.kind !== "snapshot") {
    modesEl.innerHTML = "";
    blendEl.hidden = true;
    return;
  }
  const modes = availableSnapshotModes(lb.payload);
  modesEl.innerHTML = modes.map((m) =>
    `<button type="button" class="sm${lb.mode === m ? " active" : ""}" data-lb-switch="${m}">${LB_MODE_LABELS[m]}</button>`
  ).join("");
  for (const btn of modesEl.querySelectorAll("[data-lb-switch]")) {
    btn.onclick = () => {
      lb.mode = btn.dataset.lbSwitch;
      renderLightboxModeBar();
      renderLightboxCanvas(false);
    };
  }
  if (lb.mode === "slider" || lb.mode === "onion") {
    blendEl.hidden = false;
    $("lb-blend-label").textContent = lb.mode === "slider" ? "Split" : "Opacity";
    $("lb-blend-range").value = String(lb.blend);
    $("lb-blend-val").textContent = lb.blend + "%";
  } else {
    blendEl.hidden = true;
  }
}

function renderLightboxCanvas(resetView) {
  const canvas = $("lb-canvas");
  const p = lb.payload;
  if (!p) return;

  let html = "";
  if (p.kind === "image") {
    html = `<img id="lb-base-img" src="${p.src}" alt="${esc(p.name)}">`;
  } else if (lb.mode === "expected") {
    html = `<img id="lb-base-img" src="${p.expected}" alt="${esc("Expected " + p.name)}">`;
  } else if (lb.mode === "actual") {
    html = `<img id="lb-base-img" src="${p.actual}" alt="${esc("Actual " + p.name)}">`;
  } else if (lb.mode === "diff") {
    html = `<img id="lb-base-img" src="${p.diff}" alt="${esc("Diff " + p.name)}">`;
  } else if (lb.mode === "slider") {
    html = `<img id="lb-base-img" src="${p.expected}" alt="${esc("Expected " + p.name)}">` +
      `<img id="lb-over-img" class="lb-overlay-img" src="${p.actual}" alt="${esc("Actual " + p.name)}" style="clip-path:inset(0 ${100 - lb.blend}% 0 0)">` +
      `<div id="lb-divider" class="lb-divider" style="left:${lb.blend}%"></div>`;
  } else if (lb.mode === "onion") {
    html = `<img id="lb-base-img" src="${p.expected}" alt="${esc("Expected " + p.name)}">` +
      `<img id="lb-over-img" class="lb-overlay-img" src="${p.actual}" alt="${esc("Actual " + p.name)}" style="opacity:${lb.blend / 100}">`;
  }

  lb.baseSampler = null;
  lb.overSampler = null;
  hideLbPixel();
  canvas.innerHTML = html;
  const img = $("lb-base-img");
  if (!img) return;
  const onReady = () => {
    lb.natW = img.naturalWidth || img.width || 1;
    lb.natH = img.naturalHeight || img.height || 1;
    lb.baseSampler = createPixelSampler(img);
    canvas.style.width = lb.natW + "px";
    canvas.style.height = lb.natH + "px";
    img.style.width = lb.natW + "px";
    img.style.height = lb.natH + "px";
    $("lb-dims").textContent = `${lb.natW} × ${lb.natH} px`;
    computeFitZoom();
    if (resetView) {
      lbSetFit();
    } else {
      applyLightboxTransform();
    }
  };
  if (img.complete && img.naturalWidth > 0) onReady();
  else img.onload = onReady;

  const overImg = $("lb-over-img");
  if (overImg) {
    const onOverReady = () => { lb.overSampler = createPixelSampler(overImg); };
    if (overImg.complete && overImg.naturalWidth > 0) onOverReady();
    else overImg.onload = onOverReady;
  }
}

function computeFitZoom() {
  const stage = $("lb-stage");
  const pad = 40;
  const sw = Math.max(stage.clientWidth - pad, 100);
  const sh = Math.max(stage.clientHeight - pad, 100);
  lb.fitZoom = Math.min(1, sw / Math.max(lb.natW, 1), sh / Math.max(lb.natH, 1));
}

function lbCenter(zoom) {
  const stage = $("lb-stage");
  lb.zoom = zoom;
  lb.panX = (stage.clientWidth - lb.natW * zoom) / 2;
  lb.panY = (stage.clientHeight - lb.natH * zoom) / 2;
  applyLightboxTransform();
}

function lbSetFit() {
  computeFitZoom();
  lbCenter(lb.fitZoom);
}

function lbSet1to1(anchorClientX, anchorClientY) {
  if (anchorClientX != null && anchorClientY != null) {
    lbZoomTo(1, anchorClientX, anchorClientY);
  } else {
    lbCenter(1);
  }
}

function lbZoomTo(nextZoom, clientX, clientY) {
  const stage = $("lb-stage");
  const rect = stage.getBoundingClientRect();
  const minZoom = Math.min(0.1, lb.fitZoom * 0.5);
  const clamped = Math.max(minZoom, Math.min(8, nextZoom));
  const cx = clientX != null ? clientX - rect.left : rect.width / 2;
  const cy = clientY != null ? clientY - rect.top : rect.height / 2;
  const imgX = (cx - lb.panX) / lb.zoom;
  const imgY = (cy - lb.panY) / lb.zoom;
  lb.zoom = clamped;
  lb.panX = cx - imgX * clamped;
  lb.panY = cy - imgY * clamped;
  applyLightboxTransform();
}

function applyLightboxTransform() {
  const canvas = $("lb-canvas");
  canvas.style.transform = `translate(${lb.panX}px, ${lb.panY}px) scale(${lb.zoom})`;
  canvas.classList.toggle("pixelated", lb.zoom >= 2);
  const pct = Math.round(lb.zoom * 100);
  $("lb-zoom-pct").textContent = pct + "%";
  $("lb-1to1").classList.toggle("active", Math.abs(lb.zoom - 1) < 0.015);
  $("lb-fit").classList.toggle("active", Math.abs(lb.zoom - lb.fitZoom) < 0.015 && Math.abs(lb.zoom - 1) >= 0.015);

  const showGrid = isLbGridVisible();
  const gridEl = $("lb-pixel-grid");
  if (gridEl) {
    if (showGrid) {
      const stage = $("lb-stage");
      const x0 = Math.max(0, lb.panX);
      const y0 = Math.max(0, lb.panY);
      const x1 = Math.min(stage.clientWidth, lb.panX + lb.natW * lb.zoom);
      const y1 = Math.min(stage.clientHeight, lb.panY + lb.natH * lb.zoom);
      if (x1 > x0 && y1 > y0) {
        gridEl.hidden = false;
        gridEl.style.left = x0 + "px";
        gridEl.style.top = y0 + "px";
        gridEl.style.width = (x1 - x0) + "px";
        gridEl.style.height = (y1 - y0) + "px";
        gridEl.style.backgroundSize = `${lb.zoom}px ${lb.zoom}px`;
        gridEl.style.backgroundPosition = `${lb.panX - x0}px ${lb.panY - y0}px`;
      } else {
        gridEl.hidden = true;
      }
    } else {
      gridEl.hidden = true;
    }
  }
  const gridBtn = $("lb-grid-toggle");
  if (gridBtn) {
    const active = showGrid || lb.gridPref === "on";
    gridBtn.classList.toggle("active", active);
    gridBtn.setAttribute("aria-pressed", active ? "true" : "false");
    gridBtn.title = lb.gridPref === "auto"
      ? "Toggle pixel grid (g) · auto at ≥ 400%"
      : lb.gridPref === "on"
        ? "Pixel grid: on (visible at ≥ 300%) (g)"
        : "Pixel grid: off (g)";
  }
}

$("lb-blend-range").oninput = (e) => {
  lb.blend = Number(e.target.value);
  $("lb-blend-val").textContent = lb.blend + "%";
  const over = $("lb-over-img");
  if (!over) return;
  if (lb.mode === "slider") {
    over.style.clipPath = `inset(0 ${100 - lb.blend}% 0 0)`;
    const div = $("lb-divider");
    if (div) div.style.left = lb.blend + "%";
  } else if (lb.mode === "onion") {
    over.style.opacity = String(lb.blend / 100);
  }
};

const LB_ZOOM_STOPS = [0.25, 0.5, 0.75, 1, 1.5, 2, 3, 4, 6, 8];
function lbStepZoom(dir) {
  if (dir > 0) return LB_ZOOM_STOPS.find((s) => s > lb.zoom + 0.01) || 8;
  for (let i = LB_ZOOM_STOPS.length - 1; i >= 0; i--) {
    if (LB_ZOOM_STOPS[i] < lb.zoom - 0.01) return LB_ZOOM_STOPS[i];
  }
  return 0.1;
}
$("lb-fit").onclick = () => lbSetFit();
$("lb-1to1").onclick = () => lbSet1to1();
$("lb-grid-toggle").onclick = () => toggleLbGrid();
$("lb-in").onclick = () => lbZoomTo(lbStepZoom(1));
$("lb-out").onclick = () => lbZoomTo(lbStepZoom(-1));
$("lb-close").onclick = () => closeLightbox();

const lbStage = $("lb-stage");
lbStage.addEventListener("wheel", (e) => {
  if (!lb.open) return;
  e.preventDefault();
  const factor = e.deltaY < 0 ? 1.18 : 1 / 1.18;
  lbZoomTo(lb.zoom * factor, e.clientX, e.clientY);
  updateLbPixel(e.clientX, e.clientY);
}, { passive: false });

lbStage.addEventListener("pointerdown", (e) => {
  if (!lb.open || e.button !== 0) return;
  if (e.target === lbStage) {
    closeLightbox();
    return;
  }
  lb.dragging = true;
  lb.dragStartX = e.clientX;
  lb.dragStartY = e.clientY;
  lb.panStartX = lb.panX;
  lb.panStartY = lb.panY;
  lbStage.classList.add("dragging");
  lbStage.setPointerCapture(e.pointerId);
});

lbStage.addEventListener("pointermove", (e) => {
  if (!lb.open) return;
  if (lb.dragging) {
    lb.panX = lb.panStartX + (e.clientX - lb.dragStartX);
    lb.panY = lb.panStartY + (e.clientY - lb.dragStartY);
    applyLightboxTransform();
  }
  updateLbPixel(e.clientX, e.clientY);
});
lbStage.addEventListener("pointerleave", hideLbPixel);

const stopDrag = () => {
  if (!lb.dragging) return;
  lb.dragging = false;
  lbStage.classList.remove("dragging");
};
lbStage.addEventListener("pointerup", stopDrag);
lbStage.addEventListener("pointercancel", stopDrag);

lbStage.addEventListener("dblclick", (e) => {
  if (!lb.open || e.target === lbStage) return;
  if (Math.abs(lb.zoom - 1) < 0.02) lbSetFit();
  else lbSet1to1(e.clientX, e.clientY);
});

window.addEventListener("resize", () => {
  if (lb.open && lb.natW > 0) {
    computeFitZoom();
    applyLightboxTransform();
  }
});

/* ── Shortcuts Modal ── */
function toggleHelp(force) {
  const modal = $("help-modal");
  const next = force != null ? force : !modal.classList.contains("open");
  modal.classList.toggle("open", next);
}
$("help-btn").onclick = () => toggleHelp(true);
$("help-close").onclick = () => toggleHelp(false);
$("help-modal").onclick = (e) => { if (e.target === $("help-modal")) toggleHelp(false); };

/* ── Top controls wiring ── */
for (const btn of document.querySelectorAll(".view-btn")) {
  btn.onclick = () => {
    state.view = btn.dataset.view;
    render();
  };
}
$("search").oninput = (e) => { state.search = e.target.value; scheduleSearchRender(); };
$("sort").onchange = (e) => { state.sort = e.target.value; render(); };
$("toggle-all-btn").onclick = () => {
  const tests = lastVisible;
  if (state.sort === "order") {
    const groups = groupTests(tests);
    const allCollapsed = groups.length > 0 && groups.every((g) => state.collapsedGroups.has(g.key));
    if (allCollapsed) {
      for (const g of groups) state.collapsedGroups.delete(g.key);
    } else {
      for (const g of groups) state.collapsedGroups.add(g.key);
    }
  } else {
    const allOpen = tests.length > 0 && tests.every((t) => state.openTests.has(t._idx));
    if (allOpen) {
      for (const t of tests) state.openTests.delete(t._idx);
    } else {
      for (const t of tests) state.openTests.add(t._idx);
    }
  }
  render();
};

/* ── Keyboard Navigation ── */
function visibleRowIndices() {
  return Array.from($("content").querySelectorAll(".test[data-test-idx]"))
    .filter((el) => !el.closest(".group.collapsed"))
    .map((el) => Number(el.dataset.testIdx));
}

function jumpFailure(dir) {
  const tests = visibleTests().filter((t) => isFailedStatus(t.status) || t.status === "flaky");
  if (!tests.length) return;
  const curPos = tests.findIndex((t) => t._idx === state.focusedIdx);
  const nextPos = curPos === -1
    ? (dir > 0 ? 0 : tests.length - 1)
    : (curPos + dir + tests.length) % tests.length;
  jumpToTest(tests[nextPos]._idx);
}

document.addEventListener("keydown", (e) => {
  if (lb.open) {
    if (e.key === "Escape") { e.preventDefault(); closeLightbox(); }
    else if (e.key === "+" || e.key === "=") { e.preventDefault(); lbZoomTo(lbStepZoom(1)); }
    else if (e.key === "-" || e.key === "_") { e.preventDefault(); lbZoomTo(lbStepZoom(-1)); }
    else if (e.key === "0") { e.preventDefault(); lbSetFit(); }
    else if (e.key === "1") { e.preventDefault(); lbSet1to1(); }
    else if (e.key === "g" || e.key === "G") { e.preventDefault(); toggleLbGrid(); }
    return;
  }

  const helpOpen = $("help-modal").classList.contains("open");
  if (helpOpen) {
    if (e.key === "Escape" || e.key === "?") { e.preventDefault(); toggleHelp(false); }
    return;
  }

  const tag = document.activeElement && document.activeElement.tagName;
  const typing = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
  if (typing) {
    if (e.key === "Escape") {
      if (document.activeElement === $("search") && state.search) {
        state.search = "";
        $("search").value = "";
        render();
      }
      document.activeElement.blur();
    }
    return;
  }

  if (e.metaKey || e.ctrlKey || e.altKey) return;

  if (e.key === "/") {
    e.preventDefault();
    $("search").focus();
    $("search").select();
  } else if (e.key === "?") {
    e.preventDefault();
    toggleHelp(true);
  } else if (e.key === "1") {
    state.view = "tests"; render();
  } else if (e.key === "2") {
    state.view = "speedboard"; render();
  } else if (e.key === "3") {
    state.view = "timeline"; render();
  } else if (e.key === "n") {
    e.preventDefault(); jumpFailure(1);
  } else if (e.key === "N") {
    e.preventDefault(); jumpFailure(-1);
  } else if (e.key === "Escape") {
    if (state.search || state.worker !== null || state.tag !== null || state.status !== "all") {
      resetFilters();
    }
  } else if (state.view === "tests" && (e.key === "j" || e.key === "ArrowDown" || e.key === "k" || e.key === "ArrowUp")) {
    e.preventDefault();
    const ids = visibleRowIndices();
    if (!ids.length) return;
    const dir = (e.key === "j" || e.key === "ArrowDown") ? 1 : -1;
    const cur = ids.indexOf(state.focusedIdx);
    const next = cur === -1 ? (dir > 0 ? 0 : ids.length - 1) : Math.max(0, Math.min(ids.length - 1, cur + dir));
    state.focusedIdx = ids[next];
    updateFocusHighlight();
    const card = $("content").querySelector(`.test[data-test-idx="${state.focusedIdx}"]`);
    if (card) card.scrollIntoView({ block: "nearest" });
  } else if (state.view === "tests" && e.key === "Enter" && state.focusedIdx !== null) {
    e.preventDefault();
    toggleTestCard(state.focusedIdx);
  }
});

/* ── Boot ── */
restoreHash();
renderHeaderSummary();
renderProjects();
render();
</script>
</body>
</html>
"###;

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
