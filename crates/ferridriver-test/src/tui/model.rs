//! What the workbench is told and what it lists.

use std::time::{Duration, Instant};

use crate::interactive::WatchCommand;

/// Messages from the TUI reporter to the TUI workbench.
#[derive(Debug, Clone)]
pub enum TuiMessage {
  /// A test run is starting.
  RunStarted {
    total: usize,
    workers: u32,
    names: Vec<TestEntry>,
  },
  /// A test began executing.
  TestStarted {
    id: String,
    name: String,
    file: String,
    line: Option<u32>,
    suite: Option<String>,
    project: Option<String>,
    attempt: u32,
  },
  /// A step within a running test started or finished.
  StepUpdate {
    test_id: String,
    project: Option<String>,
    step_id: Option<String>,
    parent_step_id: Option<String>,
    step_title: String,
    subtitle: Option<String>,
    status: EntryStatus,
    duration_ms: Option<u64>,
    error: Option<String>,
  },
  /// Incremental stdout/stderr output from a running test.
  TestOutput {
    id: String,
    project: Option<String>,
    stderr: bool,
    text: String,
  },
  /// A test finished with a result.
  TestFinished {
    id: String,
    name: String,
    file: String,
    line: Option<u32>,
    suite: Option<String>,
    project: Option<String>,
    tags: Vec<String>,
    attempt: u32,
    status: EntryStatus,
    duration: Duration,
    steps: Vec<StepEntry>,
    error: Option<String>,
    stack: Option<String>,
    diff: Option<String>,
    stdout: String,
    stderr: String,
    attachments: Vec<TuiAttachment>,
  },
  /// The run is complete.
  RunFinished {
    passed: usize,
    failed: usize,
    skipped: usize,
    flaky: usize,
    duration: Duration,
  },
}

/// A test entry in the workbench.
#[derive(Debug, Clone)]
pub struct TestEntry {
  pub id: String,
  pub name: String,
  pub file: String,
  pub line: Option<u32>,
  pub suite: Option<String>,
  pub project: Option<String>,
  pub tags: Vec<String>,
  pub attempt: u32,
  pub status: EntryStatus,
  pub duration: Option<Duration>,
  pub steps: Vec<StepEntry>,
  pub error: Option<String>,
  pub stack: Option<String>,
  pub diff: Option<String>,
  pub stdout: String,
  pub stderr: String,
  pub attachments: Vec<TuiAttachment>,
}

/// A step within a test entry.
#[derive(Debug, Clone)]
pub struct StepEntry {
  pub step_id: Option<String>,
  pub parent_step_id: Option<String>,
  pub title: String,
  pub subtitle: Option<String>,
  pub status: EntryStatus,
  pub duration_ms: Option<u64>,
  pub error: Option<String>,
  pub depth: usize,
}

/// An attachment recorded by a test attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiAttachment {
  pub name: String,
  pub content_type: String,
  pub path: Option<String>,
}

/// Status of a test or step entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryStatus {
  Pending,
  Running,
  Passed,
  Failed,
  Skipped,
  Flaky,
}

/// Overall watch session status.
#[derive(Debug, Clone)]
pub enum WatchStatus {
  Idle,
  Running {
    completed: usize,
    total: usize,
    start: Instant,
  },
  Done {
    passed: usize,
    failed: usize,
    skipped: usize,
    flaky: usize,
    duration: Duration,
  },
}

/// Result of `drain_while_running()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrainResult {
  Completed,
  Cancelled,
  ChannelClosed,
}

/// Status chip filter for the Tests List pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusFilter {
  #[default]
  All,
  Failed,
  Passed,
  Flaky,
  Skipped,
}

impl StatusFilter {
  #[must_use]
  pub const fn next(self) -> Self {
    match self {
      Self::All => Self::Failed,
      Self::Failed => Self::Passed,
      Self::Passed => Self::Flaky,
      Self::Flaky => Self::Skipped,
      Self::Skipped => Self::All,
    }
  }

  #[must_use]
  pub const fn label(self) -> &'static str {
    match self {
      Self::All => "All",
      Self::Failed => "Fail",
      Self::Passed => "Pass",
      Self::Flaky => "Flaky",
      Self::Skipped => "Skip",
    }
  }

  #[must_use]
  pub const fn matches(self, status: EntryStatus) -> bool {
    match self {
      Self::All => true,
      Self::Failed => matches!(status, EntryStatus::Failed),
      Self::Passed => matches!(status, EntryStatus::Passed),
      Self::Flaky => matches!(status, EntryStatus::Flaky),
      Self::Skipped => matches!(status, EntryStatus::Skipped),
    }
  }
}

/// Sort order for the Tests List pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
  #[default]
  RunOrder,
  Slowest,
  FailedFirst,
  Name,
}

impl SortOrder {
  #[must_use]
  pub const fn next(self) -> Self {
    match self {
      Self::RunOrder => Self::Slowest,
      Self::Slowest => Self::FailedFirst,
      Self::FailedFirst => Self::Name,
      Self::Name => Self::RunOrder,
    }
  }

  #[must_use]
  pub const fn label(self) -> &'static str {
    match self {
      Self::RunOrder => "Order",
      Self::Slowest => "Slowest",
      Self::FailedFirst => "Failed",
      Self::Name => "Name",
    }
  }
}

/// Sub-tabs inside the Test Inspector pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InspectorTab {
  #[default]
  Steps,
  ErrorDiff,
  Output,
  Attachments,
}

impl InspectorTab {
  #[must_use]
  pub const fn next(self) -> Self {
    match self {
      Self::Steps => Self::ErrorDiff,
      Self::ErrorDiff => Self::Output,
      Self::Output => Self::Attachments,
      Self::Attachments => Self::Steps,
    }
  }

  #[must_use]
  pub const fn prev(self) -> Self {
    match self {
      Self::Steps => Self::Attachments,
      Self::ErrorDiff => Self::Steps,
      Self::Output => Self::ErrorDiff,
      Self::Attachments => Self::Output,
    }
  }
}

/// Which pane currently has focus (controls border highlight and narrow-screen view).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivePane {
  #[default]
  Tests,
  Inspector,
}

/// Action returned by `TuiState::handle_key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAction {
  None,
  Redraw,
  Command(WatchCommand),
  CancelRun,
}

/// Live counts across entries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusCounts {
  pub total: usize,
  pub passed: usize,
  pub failed: usize,
  pub flaky: usize,
  pub skipped: usize,
  pub running: usize,
  pub pending: usize,
}

pub(super) struct StartedPayload {
  pub(super) id: String,
  pub(super) name: String,
  pub(super) file: String,
  pub(super) line: Option<u32>,
  pub(super) suite: Option<String>,
  pub(super) project: Option<String>,
  pub(super) attempt: u32,
}

pub(super) struct StepUpdatePayload {
  pub(super) test_id: String,
  pub(super) project: Option<String>,
  pub(super) step_id: Option<String>,
  pub(super) parent_step_id: Option<String>,
  pub(super) step_title: String,
  pub(super) subtitle: Option<String>,
  pub(super) status: EntryStatus,
  pub(super) duration_ms: Option<u64>,
  pub(super) error: Option<String>,
}

pub(super) struct FinishedPayload {
  pub(super) id: String,
  pub(super) name: String,
  pub(super) file: String,
  pub(super) line: Option<u32>,
  pub(super) suite: Option<String>,
  pub(super) project: Option<String>,
  pub(super) tags: Vec<String>,
  pub(super) attempt: u32,
  pub(super) status: EntryStatus,
  pub(super) duration: Duration,
  pub(super) steps: Vec<StepEntry>,
  pub(super) error: Option<String>,
  pub(super) stack: Option<String>,
  pub(super) diff: Option<String>,
  pub(super) stdout: String,
  pub(super) stderr: String,
  pub(super) attachments: Vec<TuiAttachment>,
}

pub(super) fn pass_rate_percent(counts: StatusCounts) -> Option<u8> {
  let executed = counts.passed + counts.failed + counts.flaky;
  if executed == 0 {
    return None;
  }
  let passing = counts.passed + counts.flaky;
  let mut rounded = (passing * 100 + executed / 2) / executed;
  if counts.failed > 0 && rounded == 100 {
    rounded = 99;
  }
  u8::try_from(rounded.min(100)).ok()
}

pub(super) const fn status_rank(status: EntryStatus) -> u8 {
  match status {
    EntryStatus::Failed => 0,
    EntryStatus::Running => 1,
    EntryStatus::Flaky => 2,
    EntryStatus::Pending => 3,
    EntryStatus::Passed => 4,
    EntryStatus::Skipped => 5,
  }
}
