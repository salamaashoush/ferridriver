//! `blob` reporter — emits a `report.zip` containing every
//! `ReporterEvent` as a JSON-lines stream. Mirrors Playwright's
//! `packages/playwright/src/reporters/blob.ts`.
//!
//! The blob is the input to `ferridriver merge-reports <dir>`, which
//! replays the merged event stream through whatever reporters the merge
//! is configured with. That only works if the blob is *lossless*: a
//! merged HTML or `JUnit` report is built from these events and nothing
//! else, so an event shape that drops steps, attachments or stacks
//! silently degrades every merged report. Everything an outcome carries
//! round-trips.
//!
//! Inline attachment bytes (a failure screenshot) are written straight
//! into the zip as `resources/<sha1>` entries as they arrive, rather
//! than base64'd into the JSONL — that keeps them out of the reporter's
//! memory for the length of the run and out of the text stream.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use super::{Reporter, ReporterEvent, RunHookOutcome, RunStatus, StepFinishedEvent, StepStartedEvent, TestOutputEvent};
use crate::model::{
  Attachment, AttachmentBody, ExpectedStatus, StepCategory, StepLocation, StepStatus, TestAnnotation, TestFailure,
  TestId, TestOutcome, TestStatus, TestStep,
};

/// Bumped when the wire shape changes in a way an older reader cannot
/// handle. Readers accept anything up to their own version.
///
/// 3 turned a step's `location` from a `"file:line"` string into
/// `{file, line, column}` and added it to `step-started`, plus step
/// annotations and an attachment's owning step. The reader still takes
/// the string form, so a merge across the boundary keeps every shard's
/// step locations.
///
/// 4 names the project on every per-test event and carries the run's
/// `FullConfig` + `Suite` tree on `run-started`. Both are `#[serde
/// (default)]`, so a schema-3 blob still replays — with an empty
/// preamble, which is what a reporter that needs the tree would see
/// for a shard written by an older build.
///
/// Later additions that an older reader skips as unknown fields leave
/// the version alone: a test id's config-root-relative `root_path` (what
/// a merge matches attempts by), a live step's `subtitle` and `params`,
/// and a failure screenshot by `screenshot_path` (the `stream`
/// reporter's, which has no zip to hold the bytes).
pub const SCHEMA_VERSION: u32 = 4;

/// Wire-format mirror of `ReporterEvent`. Distinct from the runtime
/// enum so adding a new event variant doesn't break stored blobs and
/// vice-versa — the Wire shape is the contract.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WireEvent {
  Header {
    schema: u32,
    shard_index: Option<u32>,
    shard_total: Option<u32>,
  },
  RunStarted {
    total_tests: usize,
    num_workers: u32,
    metadata: serde_json::Value,
    #[serde(default)]
    start_time_ms: u64,
    /// The run's `FullConfig` + `Suite` tree. Absent in a blob written
    /// before schema 4, which replays as an empty preamble.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preamble: Option<crate::reporter::api::RunPreamble>,
  },
  WorkerStarted {
    worker_id: u32,
  },
  TestStarted {
    test_id: WireTestId,
    #[serde(default)]
    project: String,
    attempt: u32,
    #[serde(default)]
    worker_id: u32,
  },
  StepStarted {
    test_id: WireTestId,
    #[serde(default)]
    project: String,
    step_id: String,
    parent_step_id: Option<String>,
    title: String,
    category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    location: Option<WireStepLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    params: Option<serde_json::Value>,
  },
  StepFinished {
    test_id: WireTestId,
    #[serde(default)]
    project: String,
    step_id: String,
    title: String,
    category: String,
    duration_ms: u64,
    error: Option<String>,
    metadata: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    annotations: Vec<TestAnnotation>,
  },
  TestOutput {
    test_id: WireTestId,
    #[serde(default)]
    project: String,
    stderr: bool,
    text: String,
  },
  TestFinished {
    outcome: Box<WireOutcome>,
  },
  RunError {
    error: WireFailure,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worker_info: Option<Box<crate::reporter::api::WorkerInfo>>,
  },
  RunHookFinished {
    hook_id: String,
    #[serde(default)]
    project: String,
    worker_id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    start_us: u64,
    duration_us: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<WireAttachment>,
  },
  WorkerFinished {
    worker_id: u32,
  },
  RunFinished {
    total: usize,
    passed: usize,
    failed: usize,
    skipped: usize,
    flaky: usize,
    duration_ms: u64,
    #[serde(default)]
    status: String,
  },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireTestId {
  #[serde(default)]
  pub repeat_each_index: u32,
  pub file: String,
  pub suite: Option<String>,
  pub name: String,
  pub line: Option<usize>,
  #[serde(default)]
  pub column: Option<usize>,
  /// The file relative to the config root, which identity is computed
  /// from. Absent in a blob written by an older build.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub root_path: Option<String>,
}

/// Every field of a [`TestOutcome`]. A merged report is rebuilt from
/// this and nothing else.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireOutcome {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub case_metadata: Option<serde_json::Value>,
  pub test_id: WireTestId,
  pub status: String,
  pub duration_ms: u64,
  pub attempt: u32,
  #[serde(default = "one")]
  pub max_attempts: u32,
  #[serde(default)]
  pub error: Option<WireFailure>,
  #[serde(default)]
  pub errors: Vec<WireFailure>,
  #[serde(default)]
  pub attachments: Vec<WireAttachment>,
  /// The snapshot comparisons of the attempt, naming attachments above.
  /// Absent from lines written before they were recorded.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub snapshots: Vec<crate::snapshot_record::SnapshotComparison>,
  #[serde(default)]
  pub steps: Vec<WireStep>,
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub stdout: String,
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub stderr: String,
  #[serde(default)]
  pub annotations: Vec<TestAnnotation>,
  #[serde(default)]
  pub metadata: serde_json::Value,
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub project_name: String,
  #[serde(default)]
  pub worker_index: u32,
  #[serde(default)]
  pub parallel_index: u32,
  #[serde(default)]
  pub start_time_ms: u64,
  #[serde(default)]
  pub expected_failure: bool,
  #[serde(default)]
  pub timeout_ms: u64,
}

fn one() -> u32 {
  1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireFailure {
  pub message: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub stack: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub diff: Option<String>,
  /// Resource name of the failure screenshot inside the zip.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub screenshot: Option<String>,
  /// The failure screenshot as a file on disk, where there is no zip.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub screenshot_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireAttachment {
  pub name: String,
  pub content_type: String,
  /// Exactly one of these is set: a path the artifact already lives at,
  /// or the zip entry its bytes were stored under.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub path: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub resource: Option<String>,
  /// The step it was attached from (`stepInfo.attach`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub step_id: Option<String>,
}

/// A step's location on the wire.
///
/// Schema 2 and older wrote `"file:line"`; schema 3 writes the object
/// Playwright's `Location` has. Both are read, so `merge-reports` over
/// shards written by different builds keeps every location it is given.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WireStepLocation {
  Structured(StepLocation),
  Legacy(String),
}

impl From<StepLocation> for WireStepLocation {
  fn from(location: StepLocation) -> Self {
    Self::Structured(location)
  }
}

impl WireStepLocation {
  #[must_use]
  pub fn into_runtime(self) -> Option<StepLocation> {
    match self {
      Self::Structured(location) => Some(location),
      Self::Legacy(text) => StepLocation::parse(&text),
    }
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireStep {
  pub step_id: String,
  pub title: String,
  pub category: String,
  pub duration_ms: u64,
  /// Microseconds since the Unix epoch; zero in a blob written before
  /// steps carried a start.
  #[serde(default)]
  pub start_us: u64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub subtitle: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub params: Option<serde_json::Value>,
  pub status: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub location: Option<WireStepLocation>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub annotations: Vec<TestAnnotation>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub parent_step_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub metadata: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub steps: Vec<WireStep>,
}

impl From<&TestId> for WireTestId {
  fn from(id: &TestId) -> Self {
    Self {
      file: id.file.clone(),
      suite: id.suite.clone(),
      name: id.name.clone(),
      line: id.line,
      column: id.column,
      repeat_each_index: id.repeat_each_index,
      root_path: id.root_path.clone(),
    }
  }
}

impl From<WireTestId> for TestId {
  fn from(w: WireTestId) -> Self {
    Self {
      file: w.file,
      suite: w.suite,
      name: w.name,
      line: w.line,
      column: w.column,
      repeat_each_index: w.repeat_each_index,
      root_path: w.root_path,
    }
  }
}

fn step_category_str(c: &StepCategory) -> &'static str {
  match c {
    StepCategory::TestStep => "test-step",
    StepCategory::Expect => "expect",
    StepCategory::Fixture => "fixture",
    StepCategory::Hook => "hook",
    StepCategory::PwApi => "pw-api",
  }
}

fn parse_step_category(s: &str) -> StepCategory {
  match s {
    "expect" => StepCategory::Expect,
    "fixture" => StepCategory::Fixture,
    "hook" => StepCategory::Hook,
    "pw-api" => StepCategory::PwApi,
    _ => StepCategory::TestStep,
  }
}

fn step_status_str(s: StepStatus) -> &'static str {
  match s {
    StepStatus::Passed => "passed",
    StepStatus::Failed => "failed",
    StepStatus::Skipped => "skipped",
    StepStatus::Pending => "pending",
  }
}

fn parse_step_status(s: &str) -> StepStatus {
  match s {
    "failed" => StepStatus::Failed,
    "skipped" => StepStatus::Skipped,
    "pending" => StepStatus::Pending,
    _ => StepStatus::Passed,
  }
}

fn epoch_ms(time: SystemTime) -> u64 {
  time
    .duration_since(SystemTime::UNIX_EPOCH)
    .ok()
    .and_then(|d| u64::try_from(d.as_millis()).ok())
    .unwrap_or_default()
}

fn epoch_us(time: SystemTime) -> u64 {
  let since = time.duration_since(SystemTime::UNIX_EPOCH).ok();
  since
    .and_then(|since| u64::try_from(since.as_micros()).ok())
    .unwrap_or_default()
}

fn from_epoch_us(us: u64) -> SystemTime {
  SystemTime::UNIX_EPOCH + Duration::from_micros(us)
}

fn from_epoch_ms(ms: u64) -> SystemTime {
  SystemTime::UNIX_EPOCH + Duration::from_millis(ms)
}

fn wire_steps(steps: &[TestStep]) -> Vec<WireStep> {
  steps
    .iter()
    .map(|s| WireStep {
      step_id: s.step_id.clone(),
      title: s.title.clone(),
      category: step_category_str(&s.category).to_string(),
      duration_ms: u64::try_from(s.duration.as_millis()).unwrap_or(u64::MAX),
      start_us: epoch_us(s.start_time),
      subtitle: s.subtitle.clone(),
      params: s.params.clone(),
      status: step_status_str(s.status).to_string(),
      error: s.error.clone(),
      location: s.location.clone().map(WireStepLocation::from),
      annotations: s.annotations.clone(),
      parent_step_id: s.parent_step_id.clone(),
      metadata: s.metadata.clone(),
      steps: wire_steps(&s.steps),
    })
    .collect()
}

fn runtime_steps(steps: Vec<WireStep>) -> Vec<TestStep> {
  steps
    .into_iter()
    .map(|s| TestStep {
      step_id: s.step_id,
      title: s.title,
      category: parse_step_category(&s.category),
      duration: Duration::from_millis(s.duration_ms),
      subtitle: s.subtitle,
      params: s.params,
      start_time: from_epoch_us(s.start_us),
      status: parse_step_status(&s.status),
      error: s.error,
      location: s.location.and_then(WireStepLocation::into_runtime),
      annotations: s.annotations,
      parent_step_id: s.parent_step_id,
      metadata: s.metadata,
      steps: runtime_steps(s.steps),
    })
    .collect()
}

/// Where a sink put inline artifact bytes.
pub(crate) enum Stored {
  /// An entry of the blob zip.
  Resource(String),
  /// A file on disk.
  Path(String),
}

/// Storage for inline artifact bytes: the blob writer stores them in its
/// zip, the stream reporter in files beside the output.
pub(crate) trait ResourceSink {
  fn store(&mut self, name_hint: &str, content_type: &str, bytes: &[u8]) -> Option<Stored>;
}

fn wire_attachment(attachment: &Attachment, sink: &mut dyn ResourceSink) -> WireAttachment {
  let (path, resource) = match &attachment.body {
    AttachmentBody::Path(path) => (Some(path.display().to_string()), None),
    AttachmentBody::Bytes(bytes) => match sink.store(&attachment.name, &attachment.content_type, bytes) {
      Some(Stored::Path(path)) => (Some(path), None),
      Some(Stored::Resource(name)) => (None, Some(name)),
      None => (None, None),
    },
  };
  WireAttachment {
    name: attachment.name.clone(),
    content_type: attachment.content_type.clone(),
    path,
    resource,
    step_id: attachment.step_id.clone(),
  }
}

fn runtime_attachment(wire: WireAttachment, resources: &FxHashMap<String, Vec<u8>>) -> Option<Attachment> {
  let body = match (wire.path, wire.resource) {
    (Some(path), _) => AttachmentBody::Path(PathBuf::from(path)),
    (None, Some(resource)) => AttachmentBody::Bytes(resources.get(&resource).cloned()?),
    (None, None) => return None,
  };
  Some(Attachment {
    name: wire.name,
    content_type: wire.content_type,
    body,
    step_id: wire.step_id,
  })
}

impl WireOutcome {
  fn from_runtime(outcome: &TestOutcome, sink: &mut dyn ResourceSink) -> Self {
    Self {
      case_metadata: outcome.case_metadata.clone(),
      test_id: (&outcome.test_id).into(),
      status: outcome.status.as_str().to_string(),
      duration_ms: u64::try_from(outcome.duration.as_millis()).unwrap_or(u64::MAX),
      attempt: outcome.attempt,
      max_attempts: outcome.max_attempts,
      error: outcome.error.as_ref().map(|e| wire_failure(e, sink)),
      errors: outcome.errors.iter().map(|e| wire_failure(e, sink)).collect(),
      attachments: outcome
        .attachments
        .iter()
        .map(|attachment| wire_attachment(attachment, sink))
        .collect(),
      snapshots: outcome.snapshots.clone(),
      steps: wire_steps(&outcome.steps),
      stdout: outcome.stdout.clone(),
      stderr: outcome.stderr.clone(),
      annotations: outcome.annotations.clone(),
      metadata: outcome.metadata.clone(),
      project_name: outcome.project_name.clone(),
      worker_index: outcome.worker_index,
      parallel_index: outcome.parallel_index,
      start_time_ms: epoch_ms(outcome.start_time),
      expected_failure: outcome.expected_status == ExpectedStatus::Fail,
      timeout_ms: u64::try_from(outcome.timeout.as_millis()).unwrap_or(u64::MAX),
    }
  }

  fn into_runtime(self, resources: &FxHashMap<String, Vec<u8>>) -> TestOutcome {
    let id: TestId = self.test_id.into();
    TestOutcome {
      case_metadata: self.case_metadata,
      test_id: id,
      status: TestStatus::parse(&self.status),
      duration: Duration::from_millis(self.duration_ms),
      attempt: self.attempt,
      max_attempts: self.max_attempts,
      error: self.error.map(|e| runtime_failure(e, resources)),
      errors: self.errors.into_iter().map(|e| runtime_failure(e, resources)).collect(),
      attachments: self
        .attachments
        .into_iter()
        .filter_map(|attachment| runtime_attachment(attachment, resources))
        .collect(),
      snapshots: self.snapshots,
      steps: runtime_steps(self.steps),
      stdout: self.stdout,
      stderr: self.stderr,
      annotations: self.annotations,
      metadata: self.metadata,
      project_name: self.project_name,
      worker_index: self.worker_index,
      parallel_index: self.parallel_index,
      start_time: from_epoch_ms(self.start_time_ms),
      expected_status: if self.expected_failure {
        ExpectedStatus::Fail
      } else {
        ExpectedStatus::Pass
      },
      timeout: Duration::from_millis(self.timeout_ms),
    }
  }
}

fn wire_failure(failure: &TestFailure, sink: &mut dyn ResourceSink) -> WireFailure {
  let (screenshot, screenshot_path) = match failure
    .screenshot
    .as_ref()
    .and_then(|bytes| sink.store("failure", "image/png", bytes))
  {
    Some(Stored::Resource(name)) => (Some(name), None),
    Some(Stored::Path(path)) => (None, Some(path)),
    None => (None, None),
  };
  WireFailure {
    message: failure.message.clone(),
    stack: failure.stack.clone(),
    diff: failure.diff.clone(),
    screenshot,
    screenshot_path,
  }
}

fn runtime_failure(failure: WireFailure, resources: &FxHashMap<String, Vec<u8>>) -> TestFailure {
  TestFailure {
    message: failure.message,
    stack: failure.stack,
    diff: failure.diff,
    screenshot: failure
      .screenshot
      .and_then(|name| resources.get(&name).cloned())
      .or_else(|| failure.screenshot_path.and_then(|path| std::fs::read(path).ok())),
    error_context: None,
  }
}

impl WireEvent {
  pub(crate) fn from_runtime(event: &ReporterEvent, sink: &mut dyn ResourceSink) -> Self {
    match event {
      ReporterEvent::RunStarted {
        total_tests,
        num_workers,
        metadata,
        start_time,
        preamble,
      } => Self::RunStarted {
        total_tests: *total_tests,
        num_workers: *num_workers,
        metadata: metadata.clone(),
        start_time_ms: epoch_ms(*start_time),
        preamble: Some((**preamble).clone()),
      },
      ReporterEvent::WorkerStarted { worker_id } => Self::WorkerStarted { worker_id: *worker_id },
      ReporterEvent::TestStarted {
        test_id,
        project,
        attempt,
        worker_id,
      } => Self::TestStarted {
        test_id: test_id.into(),
        project: project.clone(),
        attempt: *attempt,
        worker_id: *worker_id,
      },
      ReporterEvent::StepStarted(s) => Self::StepStarted {
        test_id: (&s.test_id).into(),
        project: s.project.clone(),
        step_id: s.step_id.clone(),
        parent_step_id: s.parent_step_id.clone(),
        title: s.title.clone(),
        category: step_category_str(&s.category).to_string(),
        location: s.location.clone().map(WireStepLocation::from),
        subtitle: s.subtitle.clone(),
        params: s.params.clone(),
      },
      ReporterEvent::StepFinished(s) => Self::StepFinished {
        test_id: (&s.test_id).into(),
        project: s.project.clone(),
        step_id: s.step_id.clone(),
        title: s.title.clone(),
        category: step_category_str(&s.category).to_string(),
        duration_ms: u64::try_from(s.duration.as_millis()).unwrap_or(u64::MAX),
        error: s.error.clone(),
        metadata: s.metadata.clone(),
        annotations: s.annotations.clone(),
      },
      ReporterEvent::TestOutput(o) => Self::TestOutput {
        test_id: (&o.test_id).into(),
        project: o.project.clone(),
        stderr: o.stderr,
        text: o.text.clone(),
      },
      ReporterEvent::TestFinished { outcome } => Self::TestFinished {
        outcome: Box::new(WireOutcome::from_runtime(outcome, sink)),
      },
      ReporterEvent::RunError { error, worker_info } => Self::RunError {
        error: wire_failure(error, sink),
        worker_info: worker_info.clone(),
      },
      ReporterEvent::RunHookFinished(hook) => Self::RunHookFinished {
        hook_id: hook.hook_id.clone(),
        project: hook.project.clone(),
        worker_id: hook.worker_id,
        error: hook.error.clone(),
        start_us: epoch_us(hook.start_time),
        duration_us: u64::try_from(hook.duration.as_micros()).unwrap_or(u64::MAX),
        attachments: hook.attachments.iter().map(|a| wire_attachment(a, sink)).collect(),
      },
      ReporterEvent::WorkerFinished { worker_id } => Self::WorkerFinished { worker_id: *worker_id },
      ReporterEvent::RunFinished {
        total,
        passed,
        failed,
        skipped,
        flaky,
        duration,
        status,
      } => Self::RunFinished {
        total: *total,
        passed: *passed,
        failed: *failed,
        skipped: *skipped,
        flaky: *flaky,
        duration_ms: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
        status: status.as_str().to_string(),
      },
    }
  }

  /// Lower a wire event back into the runtime variant. Header
  /// frames return `None` since they're metadata, not test events.
  #[must_use]
  pub fn into_runtime_with(self, resources: &FxHashMap<String, Vec<u8>>) -> Option<ReporterEvent> {
    Some(match self {
      Self::Header { .. } => return None,
      Self::RunStarted {
        total_tests,
        num_workers,
        metadata,
        start_time_ms,
        preamble,
      } => ReporterEvent::RunStarted {
        total_tests,
        num_workers,
        metadata,
        start_time: from_epoch_ms(start_time_ms),
        preamble: Arc::new(preamble.unwrap_or_else(crate::reporter::api::RunPreamble::empty)),
      },
      Self::WorkerStarted { worker_id } => ReporterEvent::WorkerStarted { worker_id },
      Self::TestStarted {
        test_id,
        project,
        attempt,
        worker_id,
      } => ReporterEvent::TestStarted {
        test_id: test_id.into(),
        project,
        attempt,
        worker_id,
      },
      step @ (Self::StepStarted { .. } | Self::StepFinished { .. }) => return step.step_into_runtime(),
      Self::TestOutput {
        test_id,
        project,
        stderr,
        text,
      } => ReporterEvent::TestOutput(Arc::new(TestOutputEvent {
        test_id: test_id.into(),
        project,
        stderr,
        text,
      })),
      Self::TestFinished { outcome } => ReporterEvent::TestFinished {
        outcome: Arc::new(outcome.into_runtime(resources)),
      },
      Self::RunError { error, worker_info } => ReporterEvent::RunError {
        error: Box::new(runtime_failure(error, resources)),
        worker_info,
      },
      Self::RunHookFinished {
        hook_id,
        project,
        worker_id,
        error,
        start_us,
        duration_us,
        attachments,
      } => ReporterEvent::RunHookFinished(Arc::new(RunHookOutcome {
        hook_id,
        project,
        worker_id,
        error,
        start_time: from_epoch_us(start_us),
        duration: Duration::from_micros(duration_us),
        attachments: attachments
          .into_iter()
          .filter_map(|attachment| runtime_attachment(attachment, resources))
          .collect(),
      })),
      Self::WorkerFinished { worker_id } => ReporterEvent::WorkerFinished { worker_id },
      Self::RunFinished {
        total,
        passed,
        failed,
        skipped,
        flaky,
        duration_ms,
        status,
      } => ReporterEvent::RunFinished {
        total,
        passed,
        failed,
        skipped,
        flaky,
        duration: Duration::from_millis(duration_ms),
        status: RunStatus::parse(&status),
      },
    })
  }

  /// The runtime variant of a step event; `None` for any other event.
  fn step_into_runtime(self) -> Option<ReporterEvent> {
    Some(match self {
      Self::StepStarted {
        test_id,
        project,
        step_id,
        parent_step_id,
        title,
        category,
        location,
        subtitle,
        params,
      } => ReporterEvent::StepStarted(Arc::new(StepStartedEvent {
        test_id: test_id.into(),
        project,
        step_id,
        parent_step_id,
        title,
        category: parse_step_category(&category),
        location: location.and_then(WireStepLocation::into_runtime),
        subtitle,
        params,
      })),
      Self::StepFinished {
        test_id,
        project,
        step_id,
        title,
        category,
        duration_ms,
        error,
        metadata,
        annotations,
      } => ReporterEvent::StepFinished(Arc::new(StepFinishedEvent {
        test_id: test_id.into(),
        project,
        step_id,
        title,
        category: parse_step_category(&category),
        duration: Duration::from_millis(duration_ms),
        error,
        metadata,
        annotations,
      })),
      _ => return None,
    })
  }
}

/// `--reporter blob` writes one `report-<shard>.zip` per run; each
/// zip contains an `events.jsonl` member plus a `resources/` entry per
/// inline artifact. The merge subcommand reads every zip in a
/// directory, concats the streams, and replays them through the
/// configured reporter.
pub struct BlobReporter {
  out_path: PathBuf,
  buffer: Vec<u8>,
  shard_index: Option<u32>,
  shard_total: Option<u32>,
  clean_output_dir: bool,
  /// Opened on the first event so an unused reporter leaves no file.
  writer: Option<ResourceWriter>,
}

/// The zip under construction, plus the resource names already in it.
struct ResourceWriter {
  zip: zip::ZipWriter<std::fs::File>,
  seen: rustc_hash::FxHashSet<String>,
  failed: bool,
}

impl ResourceSink for ResourceWriter {
  fn store(&mut self, name_hint: &str, content_type: &str, bytes: &[u8]) -> Option<Stored> {
    if self.failed {
      return None;
    }
    // Content-addressed, so a screenshot attached twice (once as the
    // failure image, once as a named attachment) is stored once.
    let digest = ferridriver::tracing::sha1_hex(bytes);
    let name = format!(
      "resources/{}-{}{}",
      sanitize(name_hint),
      crate::model::hex_prefix(&digest, 16),
      extension_for(content_type)
    );
    if self.seen.contains(&name) {
      return Some(Stored::Resource(name));
    }
    let options: zip::write::SimpleFileOptions =
      zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    if let Err(e) = self.zip.start_file(&name, options) {
      tracing::warn!("blob: could not store resource {name}: {e}");
      self.failed = true;
      return None;
    }
    if let Err(e) = self.zip.write_all(bytes) {
      tracing::warn!("blob: could not write resource {name}: {e}");
      self.failed = true;
      return None;
    }
    self.seen.insert(name.clone());
    Some(Stored::Resource(name))
  }
}

/// A sink for callers that have nowhere to put bytes — inline artifacts
/// are dropped rather than inlined into the text stream.
struct NoResources;

impl ResourceSink for NoResources {
  fn store(&mut self, _name_hint: &str, _content_type: &str, _bytes: &[u8]) -> Option<Stored> {
    None
  }
}

pub(crate) fn sanitize(name: &str) -> String {
  name
    .chars()
    .map(|c| {
      if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
        c
      } else {
        '-'
      }
    })
    .collect()
}

pub(crate) fn extension_for(content_type: &str) -> &'static str {
  match content_type {
    "image/png" => ".png",
    "image/jpeg" => ".jpg",
    "video/webm" => ".webm",
    "video/mp4" => ".mp4",
    "application/zip" => ".zip",
    "text/plain" => ".txt",
    "application/json" => ".json",
    _ => "",
  }
}

impl BlobReporter {
  /// Construct a blob reporter that writes to `out_path` on
  /// `finalize()`. Shard metadata (if known) is recorded in the
  /// header frame so the merger can preserve the run boundary.
  #[must_use]
  pub fn new(out_path: PathBuf) -> Self {
    Self {
      out_path,
      buffer: Vec::new(),
      shard_index: None,
      shard_total: None,
      clean_output_dir: true,
      writer: None,
    }
  }

  /// Control whether existing entries in the output directory are removed
  /// before creating the blob archive. Disabled for sharded runs and
  /// explicit output file paths so sibling shard archives are preserved.
  #[must_use]
  pub fn with_clean_output_dir(mut self, clean: bool) -> Self {
    self.clean_output_dir = clean;
    self
  }

  #[must_use]
  pub fn with_shard(mut self, current: u32, total: u32) -> Self {
    self.shard_index = Some(current);
    self.shard_total = Some(total);
    self.clean_output_dir = false;
    self
  }

  fn header(&self) -> WireEvent {
    WireEvent::header(self.shard_index, self.shard_total)
  }

  /// The zip, opened on demand. `None` when it could not be created —
  /// the run keeps going and `finalize` reports the failure.
  fn writer(&mut self) -> Option<&mut ResourceWriter> {
    if self.writer.is_none() {
      if let Some(parent) = self.out_path.parent()
        && !parent.as_os_str().is_empty()
      {
        if self.clean_output_dir {
          clean_blob_output_dir(parent);
        }
        if let Err(e) = std::fs::create_dir_all(parent) {
          tracing::warn!("blob: could not create {}: {e}", parent.display());
          return None;
        }
      }
      let file = match std::fs::File::create(&self.out_path) {
        Ok(file) => file,
        Err(e) => {
          tracing::warn!("blob: could not create {}: {e}", self.out_path.display());
          return None;
        },
      };
      self.writer = Some(ResourceWriter {
        zip: zip::ZipWriter::new(file),
        seen: rustc_hash::FxHashSet::default(),
        failed: false,
      });
      let header = self.header();
      write_event(&mut self.buffer, &header);
    }
    self.writer.as_mut()
  }
}

/// Returns true when `dir` is a dedicated output directory safe to clear
/// before writing a fresh blob zip (never filesystem root, `$HOME`, the
/// system temp root, the current working directory or an ancestor of it,
/// or a git repository root).
fn is_safe_blob_output_dir(dir: &std::path::Path) -> bool {
  if dir.as_os_str().is_empty() || !dir.is_dir() {
    return false;
  }
  if dir.join(".git").exists() {
    return false;
  }
  let Ok(canon) = std::fs::canonicalize(dir) else {
    return false;
  };
  if canon.parent().is_none() {
    return false;
  }
  if let Ok(cwd) = std::env::current_dir().and_then(std::fs::canonicalize)
    && (canon == cwd || cwd.starts_with(&canon))
  {
    return false;
  }
  if let Ok(tmp) = std::fs::canonicalize(std::env::temp_dir())
    && canon == tmp
  {
    return false;
  }
  if let Some(home) = std::env::var_os("HOME")
    && let Ok(home) = std::fs::canonicalize(home)
    && (canon == home || home.starts_with(&canon))
  {
    return false;
  }
  true
}

/// Remove existing entries inside the blob output directory so stale
/// reports from earlier runs are not picked up by `merge-reports`.
fn clean_blob_output_dir(dir: &std::path::Path) {
  if !is_safe_blob_output_dir(dir) {
    return;
  }
  let Ok(entries) = std::fs::read_dir(dir) else {
    return;
  };
  for entry in entries.flatten() {
    let path = entry.path();
    let res = if path.is_dir() && !path.is_symlink() {
      std::fs::remove_dir_all(&path)
    } else {
      std::fs::remove_file(&path)
    };
    if let Err(e) = res {
      tracing::warn!("blob: could not clean {}: {e}", path.display());
    }
  }
}

#[async_trait]
impl Reporter for BlobReporter {
  async fn on_event(&mut self, event: &ReporterEvent) {
    // Inline artifact bytes go into the zip as they arrive; only the
    // (small) text line is held until finalize.
    let wire = match self.writer() {
      Some(writer) => WireEvent::from_runtime(event, writer),
      None => WireEvent::from_runtime(event, &mut NoResources),
    };
    write_event(&mut self.buffer, &wire);
  }

  async fn finalize(&mut self) -> ferridriver::error::Result<()> {
    use ferridriver::FerriError;
    // No event ever arrived; still produce a valid, empty blob so a merge
    // over a shard that ran nothing does not error. Opening the writer is
    // what emits the header.
    self.writer();
    let Some(writer) = self.writer.take() else {
      return Err(FerriError::backend(format!(
        "blob: could not open {}",
        self.out_path.display()
      )));
    };
    let mut zip = writer.zip;
    let opts: zip::write::SimpleFileOptions =
      zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip
      .start_file("events.jsonl", opts)
      .map_err(|e| FerriError::backend(format!("zip start_file: {e}")))?;
    zip
      .write_all(&self.buffer)
      .map_err(|e| FerriError::backend(format!("zip write: {e}")))?;
    zip
      .finish()
      .map_err(|e| FerriError::backend(format!("zip finish: {e}")))?;
    Ok(())
  }
}

impl WireEvent {
  /// The first line of every event stream.
  #[must_use]
  pub fn header(shard_index: Option<u32>, shard_total: Option<u32>) -> Self {
    Self::Header {
      schema: SCHEMA_VERSION,
      shard_index,
      shard_total,
    }
  }
}

pub(crate) fn write_event(buffer: &mut Vec<u8>, event: &WireEvent) {
  match serde_json::to_string(event) {
    Ok(line) => {
      buffer.extend_from_slice(line.as_bytes());
      buffer.push(b'\n');
    },
    // Silence here would make a blob quietly incomplete, and the merge
    // that reads it would report fewer tests than ran.
    Err(e) => tracing::error!("blob: could not serialize event: {e}"),
  }
}

/// Read every `report-*.zip` (or any `*.zip`) under `dir` and return
/// the concatenated runtime event stream.
///
/// # Errors
///
/// Returns an error if a zip is unreadable or contains malformed JSON.
pub fn read_blob_dir(dir: &std::path::Path) -> Result<Vec<ReporterEvent>, String> {
  let mut events = Vec::new();
  let entries = std::fs::read_dir(dir).map_err(|e| format!("read_dir {}: {e}", dir.display()))?;
  let mut zips: Vec<PathBuf> = Vec::new();
  for entry in entries {
    let entry = entry.map_err(|e| format!("dir entry: {e}"))?;
    let path = entry.path();
    if path.extension().and_then(|s| s.to_str()) == Some("zip") {
      zips.push(path);
    }
  }
  zips.sort();
  for path in zips {
    events.extend(read_blob(&path)?);
  }
  Ok(events)
}

/// Read one blob zip back into the runtime event stream, restoring the
/// inline artifacts stored alongside it.
///
/// # Errors
///
/// Returns an error if the zip is unreadable, is missing its event
/// stream, or contains a malformed line.
pub fn read_blob(path: &std::path::Path) -> Result<Vec<ReporterEvent>, String> {
  use std::io::Read;

  let file = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
  let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("zip read {}: {e}", path.display()))?;

  let mut resources: FxHashMap<String, Vec<u8>> = FxHashMap::default();
  let names: Vec<String> = zip
    .file_names()
    .map(|name| name.map(std::borrow::Cow::into_owned))
    .collect::<Result<_, _>>()
    .map_err(|e| format!("zip read {}: {e}", path.display()))?;
  for name in names {
    if !name.starts_with("resources/") {
      continue;
    }
    let mut entry = zip
      .by_name(&name)
      .map_err(|e| format!("read {name} in {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).map_err(|e| format!("read {name}: {e}"))?;
    resources.insert(name, bytes);
  }

  let mut buf = String::new();
  zip
    .by_name("events.jsonl")
    .map_err(|e| format!("missing events.jsonl in {}: {e}", path.display()))?
    .read_to_string(&mut buf)
    .map_err(|e| format!("read jsonl: {e}"))?;

  parse_event_lines(&buf, &resources, path)
}

/// Read an event stream written by the `stream` reporter (or the
/// `events.jsonl` of a blob, extracted): one wire event per line, inline
/// artifacts referenced by path.
///
/// # Errors
///
/// Returns an error if the file is unreadable or a line is malformed.
pub fn read_event_stream(path: &std::path::Path) -> Result<Vec<ReporterEvent>, String> {
  let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
  parse_event_lines(&text, &FxHashMap::default(), path)
}

fn parse_event_lines(
  text: &str,
  resources: &FxHashMap<String, Vec<u8>>,
  path: &std::path::Path,
) -> Result<Vec<ReporterEvent>, String> {
  let mut events = Vec::new();
  for (i, line) in text.lines().enumerate() {
    if line.trim().is_empty() {
      continue;
    }
    let wire: WireEvent =
      serde_json::from_str(line).map_err(|e| format!("parse line {} in {}: {e}", i + 1, path.display()))?;
    if let WireEvent::Header { schema, .. } = &wire
      && *schema > SCHEMA_VERSION
    {
      return Err(format!(
        "{}: blob schema {schema} is newer than this build understands ({SCHEMA_VERSION})",
        path.display()
      ));
    }
    if let Some(event) = wire.into_runtime_with(resources) {
      events.push(event);
    }
  }
  Ok(events)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn snapshot_comparisons_ride_the_wire_and_older_lines_still_read() {
    use crate::snapshot_record::{SnapshotComparison, SnapshotComparisonKind, SnapshotStatus};
    struct NoSink;
    impl ResourceSink for NoSink {
      fn store(&mut self, _: &str, _: &str, _: &[u8]) -> Option<Stored> {
        None
      }
    }
    let old = serde_json::json!({
      "test_id": { "file": "a.spec.ts", "suite": null, "name": "works", "line": 3 },
      "status": "passed", "duration_ms": 5, "attempt": 1,
    });
    let parsed: WireOutcome = serde_json::from_value(old).unwrap();
    assert_eq!(parsed.snapshots, Vec::new());
    assert!(
      serde_json::to_value(&parsed).unwrap().get("snapshots").is_none(),
      "nothing written when empty"
    );

    let mut comparison = SnapshotComparison::new(
      "hero.png".into(),
      SnapshotComparisonKind::Screenshot,
      "/base/hero.png".into(),
      SnapshotStatus::Changed,
    );
    comparison.failed = true;
    comparison.diff = Some("hero-diff.png".into());
    comparison.diff_pixels = Some(12);
    let outcome = TestOutcome {
      snapshots: vec![comparison.clone()],
      ..Default::default()
    };
    let wire = WireOutcome::from_runtime(&outcome, &mut NoSink);
    let line = serde_json::to_string(&wire).unwrap();
    assert!(line.contains("\"snapshots\":[{\"name\":\"hero.png\""), "{line}");
    let back: WireOutcome = serde_json::from_str(&line).unwrap();
    let runtime = back.into_runtime(&FxHashMap::default());
    assert_eq!(runtime.snapshots, vec![comparison]);
  }

  /// An outcome with every field the wire carries set.
  fn round_trip_outcome() -> TestOutcome {
    TestOutcome {
      test_id: TestId {
        root_path: None,
        repeat_each_index: 0,
        file: "a.spec.ts".into(),
        suite: Some("a.spec.ts::group".into()),
        name: "works".into(),
        line: Some(9),
        column: Some(2),
      },
      status: TestStatus::TimedOut,
      duration: Duration::from_millis(1234),
      attempt: 2,
      max_attempts: 3,
      error: Some(TestFailure {
        message: "boom".into(),
        stack: Some("at a.spec.ts:9:2".into()),
        diff: Some("- a\n+ b".into()),
        screenshot: Some(vec![1, 2, 3, 4]),
        error_context: None,
      }),
      errors: vec![TestFailure {
        message: "boom".into(),
        stack: None,
        diff: None,
        screenshot: None,
        error_context: None,
      }],
      attachments: vec![Attachment {
        name: "shot".into(),
        content_type: "image/png".into(),
        body: AttachmentBody::Bytes(vec![9, 9, 9]),
        step_id: None,
      }],
      steps: vec![TestStep {
        step_id: "s1".into(),
        title: "outer".into(),
        category: StepCategory::TestStep,
        duration: Duration::from_millis(5),
        subtitle: Some("SKU 42".into()),
        params: Some(serde_json::json!({ "orderId": 42 })),
        start_time: std::time::SystemTime::UNIX_EPOCH + Duration::from_micros(1_700_000_000_000_250),
        status: StepStatus::Failed,
        error: Some("nope".into()),
        location: Some(StepLocation::new("a.spec.ts", 10)),
        annotations: Vec::new(),
        parent_step_id: None,
        metadata: None,
        steps: vec![TestStep {
          step_id: "s2".into(),
          title: "inner".into(),
          category: StepCategory::TestStep,
          duration: Duration::from_millis(2),
          subtitle: None,
          params: None,
          start_time: std::time::SystemTime::UNIX_EPOCH + Duration::from_micros(1_700_000_000_001_500),
          status: StepStatus::Passed,
          error: None,
          location: None,
          annotations: Vec::new(),
          parent_step_id: Some("s1".into()),
          metadata: None,
          steps: Vec::new(),
        }],
      }],
      stdout: "hello\n".into(),
      annotations: vec![TestAnnotation::Tag("@smoke".into())],
      project_name: "chromium".into(),
      worker_index: 3,
      parallel_index: 3,
      start_time: from_epoch_ms(1_700_000_000_000),
      expected_status: ExpectedStatus::Fail,
      timeout: Duration::from_secs(30),
      ..Default::default()
    }
  }

  #[tokio::test]
  async fn an_outcome_round_trips_with_its_steps_and_artifacts() {
    let dir = std::env::temp_dir().join(format!("ferri-blob-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("report.zip");

    let outcome = round_trip_outcome();

    let mut reporter = BlobReporter::new(path.clone());
    reporter
      .on_event(&ReporterEvent::TestFinished {
        outcome: Arc::new(outcome.clone()),
      })
      .await;
    reporter.finalize().await.expect("finalize");

    let events = read_blob(&path).expect("read blob");
    let ReporterEvent::TestFinished { outcome: back } = &events[0] else {
      panic!("expected TestFinished, got {:?}", events[0]);
    };

    assert_eq!(back.status, TestStatus::TimedOut);
    assert_eq!(back.test_id.column, Some(2));
    assert_eq!(back.attempt, 2);
    assert_eq!(back.max_attempts, 3);
    assert_eq!(back.project_name, "chromium");
    assert_eq!(back.worker_index, 3);
    assert_eq!(back.expected_status, ExpectedStatus::Fail);
    assert_eq!(back.timeout, Duration::from_secs(30));
    assert_eq!(back.start_time, from_epoch_ms(1_700_000_000_000));
    assert_eq!(back.stdout, "hello\n");
    assert_eq!(back.errors.len(), 1);
    assert_eq!(
      back.error.as_ref().and_then(|e| e.diff.clone()).as_deref(),
      Some("- a\n+ b")
    );
    assert_eq!(
      back.error.as_ref().and_then(|e| e.screenshot.clone()),
      Some(vec![1, 2, 3, 4])
    );
    assert_eq!(back.steps.len(), 1);
    assert_eq!(back.steps[0].steps.len(), 1);
    assert_eq!(back.steps[0].steps[0].title, "inner");
    assert_eq!(back.steps[0].subtitle.as_deref(), Some("SKU 42"));
    assert_eq!(back.steps[0].params, Some(serde_json::json!({ "orderId": 42 })));
    assert_eq!(back.steps[0].steps[0].subtitle, None);
    assert_eq!(back.steps[0].steps[0].params, None);
    assert_eq!(
      back.steps[0].start_time,
      std::time::SystemTime::UNIX_EPOCH + Duration::from_micros(1_700_000_000_000_250)
    );
    assert_eq!(
      back.steps[0].steps[0].start_time,
      std::time::SystemTime::UNIX_EPOCH + Duration::from_micros(1_700_000_000_001_500)
    );
    assert_eq!(back.steps[0].status, StepStatus::Failed);
    assert_eq!(back.attachments.len(), 1);
    assert!(matches!(&back.attachments[0].body, AttachmentBody::Bytes(b) if b == &[9, 9, 9]));
    assert_eq!(back.annotations.len(), 1);

    std::fs::remove_dir_all(&dir).expect("remove the test directory");
  }

  #[test]
  fn a_live_step_keeps_its_subtitle_params_and_the_id_root_path() {
    let started = ReporterEvent::StepStarted(Arc::new(StepStartedEvent {
      project: "chromium".into(),
      test_id: TestId {
        file: "../repo/a.spec.ts".into(),
        name: "works".into(),
        root_path: Some("a.spec.ts".into()),
        ..TestId::default()
      },
      step_id: "s1".into(),
      parent_step_id: None,
      title: "add to cart".into(),
      category: StepCategory::TestStep,
      location: None,
      subtitle: Some("SKU 42".into()),
      params: Some(serde_json::json!({ "sku": 42 })),
    }));
    let wire = WireEvent::from_runtime(&started, &mut NoResources);
    let line = serde_json::to_string(&wire).expect("serialize");
    let back: WireEvent = serde_json::from_str(&line).expect("parse");
    let Some(ReporterEvent::StepStarted(step)) = back.into_runtime_with(&FxHashMap::default()) else {
      panic!("expected StepStarted");
    };
    assert_eq!(step.subtitle.as_deref(), Some("SKU 42"));
    assert_eq!(step.params, Some(serde_json::json!({ "sku": 42 })));
    assert_eq!(step.test_id.root_path.as_deref(), Some("a.spec.ts"));
    assert_eq!(step.test_id.stable_id("chromium"), {
      let mut elsewhere = step.test_id.clone();
      elsewhere.file = "/other/checkout/a.spec.ts".into();
      elsewhere.stable_id("chromium")
    });
  }

  #[tokio::test]
  async fn blob_reporter_cleans_stale_entries_in_output_dir() {
    let dir = tempfile::tempdir().expect("tempdir");
    let blob_dir = dir.path().join("blob-report");
    std::fs::create_dir_all(blob_dir.join("stale-sub")).expect("mkdir");
    let stale_zip = blob_dir.join("report-old.zip");
    std::fs::write(&stale_zip, b"stale").expect("write stale");
    std::fs::write(blob_dir.join("stale-sub/nested.txt"), b"nested").expect("write nested");

    let fresh_zip = blob_dir.join("report.zip");
    let mut reporter = BlobReporter::new(fresh_zip.clone());
    reporter.finalize().await.expect("finalize");

    assert!(fresh_zip.exists(), "fresh report should be written");
    assert!(!stale_zip.exists(), "stale zip should be cleaned");
    assert!(!blob_dir.join("stale-sub").exists(), "stale subdir should be cleaned");
  }

  #[tokio::test]
  async fn blob_reporter_refuses_to_clean_repo_root_or_temp_root() {
    assert!(!is_safe_blob_output_dir(&std::env::temp_dir()));
    assert!(!is_safe_blob_output_dir(std::path::Path::new("")));
    assert!(!is_safe_blob_output_dir(std::path::Path::new(".")));

    let fake_repo = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(fake_repo.path().join(".git")).expect("mkdir .git");
    let keep = fake_repo.path().join("keep.txt");
    std::fs::write(&keep, b"important").expect("write keep");

    let mut reporter = BlobReporter::new(fake_repo.path().join("report.zip"));
    reporter.finalize().await.expect("finalize");
    assert!(keep.exists(), "repo root contents must never be deleted");
  }
}
