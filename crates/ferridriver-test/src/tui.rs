//! Watch mode TUI: fullscreen Ratatui interactive Test Workbench.
//!
//! Renders a responsive master-detail split-pane dashboard with Tokyo Night-aligned
//! semantic colors, animated spinners, segmented multi-color progress bar,
//! live status filtering & sorting, a tabbed test inspector (Steps, Error & Diff,
//! Output, Attachments), and a keyboard shortcuts overlay.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::io::{self, Stdout};
use std::time::{Duration, Instant};

use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use futures::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
  Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
};
use ratatui::{Frame, Terminal};
use rustc_hash::FxHashMap;
use tokio::sync::mpsc;

use crate::interactive::WatchCommand;

// ── Messages & Data Model ──────────────────────────────────────────────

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum FollowMode {
  #[default]
  Auto,
  Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum TabSelectionMode {
  #[default]
  Auto,
  Manual(InspectorTab),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct ViewCacheKey {
  entries_len: usize,
  total_tests: usize,
  status_filter: StatusFilter,
  sort_order: SortOrder,
  status_done_counts: Option<(usize, usize, usize, usize)>,
}

// ── Design Tokens (Tokyo Night-aligned, dark & light terminal safe) ────

const WIDE_BREAKPOINT: u16 = 100;
const MAX_DRAIN_BATCH: usize = 256;

const CLR_ACCENT: Color = Color::Rgb(122, 162, 247); // #7aa2f7
const CLR_BRAND_BG: Color = Color::Rgb(122, 162, 247);
const CLR_BRAND_FG: Color = Color::Rgb(21, 22, 30);
const CLR_CYAN: Color = Color::Cyan;
const CLR_PASS: Color = Color::Green;
const CLR_FAIL: Color = Color::Red;
const CLR_FLAKY: Color = Color::Yellow;
const CLR_RUN: Color = Color::Rgb(224, 175, 104); // Amber #e0af68
const CLR_DIM: Color = Color::DarkGray;
const CLR_BORDER: Color = Color::DarkGray;
const CLR_BORDER_ACTIVE: Color = CLR_ACCENT;
const CLR_SELECT_BG: Color = Color::Rgb(41, 46, 66);
const CLR_CHIP_BG: Color = Color::Rgb(59, 66, 97);
const CLR_BADGE_FG: Color = Color::Black;

const SPINNER_FRAMES: &[&str] = &[
  "\u{280b}", "\u{2819}", "\u{2839}", "\u{2838}", "\u{283c}", "\u{2834}", "\u{2826}", "\u{2827}", "\u{2807}",
  "\u{280f}",
];
const ICON_PASS: &str = "\u{2713}"; // ✓
const ICON_FAIL: &str = "\u{2717}"; // ✗
const ICON_FLAKY: &str = "\u{25ce}"; // ◎
const ICON_SKIP: &str = "\u{2212}"; // −
const ICON_PEND: &str = "\u{25cb}"; // ○
const ICON_SELECT: &str = "\u{25b8}"; // ▸

// ── TuiState (Pure, Testable Workbench State) ──────────────────────────

/// Pure TUI workbench state that can be driven by messages, key events, and
/// rendered onto any Ratatui `Frame` (including `TestBackend`).
pub struct TuiState {
  pub status: WatchStatus,
  pub entries: Vec<TestEntry>,
  pub total_tests: usize,
  pub num_workers: u32,
  pub completed: usize,
  pub run_start: Instant,
  pub is_running: bool,
  pub filter_input: Option<String>,
  pub active_filter: Option<String>,
  pub status_filter: StatusFilter,
  pub sort_order: SortOrder,
  pub active_pane: ActivePane,
  pub show_inspector: bool,
  pub show_help: bool,
  pub selected_index: usize,
  selected_id: Option<String>,
  pub list_scroll: usize,
  pub inspector_scroll: usize,
  inspector_max_scroll: usize,
  pub spinner_tick: usize,
  last_width: u16,
  last_list_height: usize,
  last_inspector_height: usize,
  follow_mode: FollowMode,
  tab_mode: TabSelectionMode,
  entry_by_key: FxHashMap<(String, Option<String>), usize>,
  entry_by_id: FxHashMap<String, usize>,
  indexed_entries_len: usize,
  cache_dirty: Cell<bool>,
  cache_key: Cell<ViewCacheKey>,
  visible_cache: RefCell<Vec<usize>>,
  counts_cache: Cell<StatusCounts>,
  pending_follow_id: Option<String>,
}

impl Default for TuiState {
  fn default() -> Self {
    Self::new()
  }
}

impl TuiState {
  #[must_use]
  pub fn new() -> Self {
    Self {
      status: WatchStatus::Idle,
      entries: Vec::new(),
      total_tests: 0,
      num_workers: 0,
      completed: 0,
      run_start: Instant::now(),
      is_running: false,
      filter_input: None,
      active_filter: None,
      status_filter: StatusFilter::All,
      sort_order: SortOrder::RunOrder,
      active_pane: ActivePane::Tests,
      show_inspector: true,
      show_help: false,
      selected_index: 0,
      selected_id: None,
      list_scroll: 0,
      inspector_scroll: 0,
      inspector_max_scroll: 0,
      spinner_tick: 0,
      last_width: 120,
      last_list_height: 20,
      last_inspector_height: 20,
      follow_mode: FollowMode::Auto,
      tab_mode: TabSelectionMode::Auto,
      entry_by_key: FxHashMap::default(),
      entry_by_id: FxHashMap::default(),
      indexed_entries_len: 0,
      cache_dirty: Cell::new(true),
      cache_key: Cell::new(ViewCacheKey::default()),
      visible_cache: RefCell::new(Vec::new()),
      counts_cache: Cell::new(StatusCounts::default()),
      pending_follow_id: None,
    }
  }

  /// Advance the 100ms animation tick for spinners and live elapsed display.
  pub fn tick(&mut self) {
    self.spinner_tick = self.spinner_tick.wrapping_add(1);
  }

  /// Update the watch status. Preserves a completed run summary (`Done`) when
  /// transitioning back to `Idle` after a run finishes so final badges remain visible.
  pub fn set_status(&mut self, status: WatchStatus) {
    self.is_running = matches!(status, WatchStatus::Running { .. });
    if matches!(status, WatchStatus::Idle) && matches!(self.status, WatchStatus::Done { .. }) {
      return;
    }
    self.status = status;
    self.invalidate_cache();
  }

  /// Update the active grep filter displayed in the header pill.
  pub fn set_active_filter(&mut self, filter: Option<String>) {
    self.active_filter = filter;
  }

  /// Current animated spinner frame glyph.
  #[must_use]
  pub fn spinner_glyph(&self) -> &'static str {
    SPINNER_FRAMES[self.spinner_tick % SPINNER_FRAMES.len()]
  }

  fn current_cache_key(&self) -> ViewCacheKey {
    let status_done_counts = match self.status {
      WatchStatus::Done {
        passed,
        failed,
        skipped,
        flaky,
        ..
      } => Some((passed, failed, skipped, flaky)),
      WatchStatus::Idle | WatchStatus::Running { .. } => None,
    };
    ViewCacheKey {
      entries_len: self.entries.len(),
      total_tests: self.total_tests,
      status_filter: self.status_filter,
      sort_order: self.sort_order,
      status_done_counts,
    }
  }

  fn invalidate_cache(&self) {
    self.cache_dirty.set(true);
  }

  fn ensure_cache(&self) {
    let key = self.current_cache_key();
    if !self.cache_dirty.get() && self.cache_key.get() == key {
      return;
    }

    let mut counts = StatusCounts {
      total: self.total_tests.max(self.entries.len()),
      ..StatusCounts::default()
    };

    let mut visible = self.visible_cache.borrow_mut();
    visible.clear();

    for (idx, entry) in self.entries.iter().enumerate() {
      adjust_status_count(&mut counts, entry.status, true);
      if self.status_filter.matches(entry.status) {
        visible.push(idx);
      }
    }

    if let WatchStatus::Done {
      passed,
      failed,
      skipped,
      flaky,
      ..
    } = self.status
      && self.entries.is_empty()
    {
      counts.passed = passed;
      counts.failed = failed;
      counts.skipped = skipped;
      counts.flaky = flaky;
      counts.total = counts.total.max(passed + failed + skipped + flaky);
    }

    match self.sort_order {
      SortOrder::RunOrder => {},
      SortOrder::Slowest => {
        visible.sort_by(|&a, &b| {
          let da = self.entries[a].duration.unwrap_or(Duration::ZERO);
          let db = self.entries[b].duration.unwrap_or(Duration::ZERO);
          db.cmp(&da).then_with(|| a.cmp(&b))
        });
      },
      SortOrder::FailedFirst => {
        visible.sort_by(|&a, &b| {
          status_rank(self.entries[a].status)
            .cmp(&status_rank(self.entries[b].status))
            .then_with(|| a.cmp(&b))
        });
      },
      SortOrder::Name => {
        visible.sort_by(|&a, &b| cmp_ascii_ci(&self.entries[a].name, &self.entries[b].name).then_with(|| a.cmp(&b)));
      },
    }

    self.counts_cache.set(counts);
    self.cache_key.set(key);
    self.cache_dirty.set(false);
  }

  fn try_incremental_status_change(
    &mut self,
    prev_len: usize,
    old_status: Option<EntryStatus>,
    new_status: EntryStatus,
    pushed_idx: Option<usize>,
  ) {
    if self.cache_dirty.get() {
      return;
    }
    let cached_key = self.cache_key.get();
    let can_update = self.status_filter == StatusFilter::All
      && self.sort_order == SortOrder::RunOrder
      && cached_key.status_filter == StatusFilter::All
      && cached_key.sort_order == SortOrder::RunOrder
      && cached_key.entries_len == prev_len
      && cached_key.status_done_counts.is_none()
      && self.visible_cache.get_mut().len() == prev_len;

    if !can_update {
      self.invalidate_cache();
      return;
    }

    let mut counts = self.counts_cache.get();
    if let Some(old) = old_status {
      adjust_status_count(&mut counts, old, false);
    }
    adjust_status_count(&mut counts, new_status, true);
    counts.total = self.total_tests.max(self.entries.len());
    self.counts_cache.set(counts);

    if let Some(idx) = pushed_idx {
      self.visible_cache.get_mut().push(idx);
    }
    self.cache_key.set(self.current_cache_key());
  }

  /// Compute live status counts across all entries.
  #[must_use]
  pub fn counts(&self) -> StatusCounts {
    self.ensure_cache();
    self.counts_cache.get()
  }

  /// Indices into `self.entries` matching the active status filter and sort order.
  #[must_use]
  pub fn visible_indices(&self) -> Vec<usize> {
    self.ensure_cache();
    self.visible_cache.borrow().clone()
  }

  fn selected_entry_idx(&self) -> Option<usize> {
    self.ensure_cache();
    self.visible_cache.borrow().get(self.selected_index).copied()
  }

  /// Currently selected test entry (in the filtered & sorted view), if any.
  #[must_use]
  pub fn selected_entry(&self) -> Option<&TestEntry> {
    let idx = self.selected_entry_idx()?;
    self.entries.get(idx)
  }

  /// Effective inspector tab for the currently selected test.
  /// Auto-selects `ErrorDiff` for failed tests unless the user manually picked a tab.
  #[must_use]
  pub fn effective_inspector_tab(&self) -> InspectorTab {
    match self.tab_mode {
      TabSelectionMode::Manual(tab) => tab,
      TabSelectionMode::Auto => {
        if let Some(entry) = self.selected_entry()
          && (entry.status == EntryStatus::Failed || entry.error.is_some())
        {
          InspectorTab::ErrorDiff
        } else {
          InspectorTab::Steps
        }
      },
    }
  }

  /// Apply an incoming `TuiMessage` from the reporter.
  pub fn handle_message(&mut self, msg: TuiMessage) {
    self.handle_message_inner(msg, true);
  }

  /// Apply an incoming `TuiMessage` as part of a drained batch, deferring
  /// selection synchronization until `finish_message_batch()`.
  fn handle_message_deferred(&mut self, msg: TuiMessage) {
    self.handle_message_inner(msg, false);
  }

  fn finish_message_batch(&mut self) {
    if let Some(id) = self.pending_follow_id.take() {
      self.select_by_id(&id);
    } else {
      self.sync_selection();
    }
  }

  fn handle_message_inner(&mut self, msg: TuiMessage, sync_now: bool) {
    match msg {
      TuiMessage::RunStarted { total, workers, names } => {
        self.handle_run_started(total, workers, names);
      },
      TuiMessage::TestOutput {
        id,
        project,
        stderr,
        text,
      } => {
        if let Some(entry) = self.find_entry_mut(&id, project.as_deref()) {
          if stderr {
            entry.stderr.push_str(&text);
          } else {
            entry.stdout.push_str(&text);
          }
        }
      },
      TuiMessage::RunFinished {
        passed,
        failed,
        skipped,
        flaky,
        duration,
      } => {
        self.is_running = false;
        self.status = WatchStatus::Done {
          passed,
          failed,
          skipped,
          flaky,
          duration,
        };
        self.invalidate_cache();
        if sync_now {
          self.sync_selection();
        }
      },
      TuiMessage::TestStarted {
        id,
        name,
        file,
        line,
        suite,
        project,
        attempt,
      } => {
        self.handle_test_started(
          StartedPayload {
            id,
            name,
            file,
            line,
            suite,
            project,
            attempt,
          },
          sync_now,
        );
      },
      TuiMessage::StepUpdate {
        test_id,
        project,
        step_id,
        parent_step_id,
        step_title,
        subtitle,
        status,
        duration_ms,
        error,
      } => {
        self.handle_step_update(StepUpdatePayload {
          test_id,
          project,
          step_id,
          parent_step_id,
          step_title,
          subtitle,
          status,
          duration_ms,
          error,
        });
      },
      msg @ TuiMessage::TestFinished { .. } => {
        self.handle_finished_message(msg, sync_now);
      },
    }
  }

  fn handle_finished_message(&mut self, msg: TuiMessage, sync_now: bool) {
    if let TuiMessage::TestFinished {
      id,
      name,
      file,
      line,
      suite,
      project,
      tags,
      attempt,
      status,
      duration,
      steps,
      error,
      stack,
      diff,
      stdout,
      stderr,
      attachments,
    } = msg
    {
      self.handle_test_finished(
        FinishedPayload {
          id,
          name,
          file,
          line,
          suite,
          project,
          tags,
          attempt,
          status,
          duration,
          steps,
          error,
          stack,
          diff,
          stdout,
          stderr,
          attachments,
        },
        sync_now,
      );
    }
  }

  fn handle_run_started(&mut self, total: usize, workers: u32, names: Vec<TestEntry>) {
    self.total_tests = total;
    self.num_workers = workers;
    self.completed = 0;
    self.run_start = Instant::now();
    self.entries = names;
    self.rebuild_entry_indices();
    self.is_running = true;
    self.selected_index = 0;
    self.selected_id = self.entries.first().map(|e| e.id.clone());
    self.pending_follow_id = None;
    self.list_scroll = 0;
    self.inspector_scroll = 0;
    self.follow_mode = FollowMode::Auto;
    self.status = WatchStatus::Running {
      completed: 0,
      total,
      start: self.run_start,
    };
    self.invalidate_cache();
  }

  fn handle_test_started(&mut self, payload: StartedPayload, sync_now: bool) {
    let StartedPayload {
      id,
      name,
      file,
      line,
      suite,
      project,
      attempt,
    } = payload;
    let id_for_select = id.clone();
    let prev_len = self.entries.len();

    if let Some(idx) = self.find_entry_idx(&id, project.as_deref()) {
      let old_status = self.entries[idx].status;
      let project_changed = self.entries[idx].project != project;
      let name_changed = self.entries[idx].name != name;
      let old_project = if project_changed {
        self.entries[idx].project.clone()
      } else {
        None
      };
      let old_name = if name_changed {
        Some(self.entries[idx].name.clone())
      } else {
        None
      };

      let entry = &mut self.entries[idx];
      entry.name = name;
      entry.file = file;
      entry.line = line;
      entry.suite = suite;
      entry.project = project;
      entry.attempt = attempt.max(1);
      entry.status = EntryStatus::Running;
      entry.duration = None;
      entry.steps.clear();
      entry.error = None;
      entry.stack = None;
      entry.diff = None;
      entry.stdout.clear();
      entry.stderr.clear();
      entry.attachments.clear();

      if project_changed || name_changed {
        self.update_entry_index_on_change(idx, old_project, project_changed, old_name.as_deref());
      }
      self.try_incremental_status_change(prev_len, Some(old_status), EntryStatus::Running, None);
    } else {
      let idx = self.entries.len();
      self.index_entry(idx, &id, &name, project.as_deref());
      self.entries.push(TestEntry {
        id,
        name,
        file,
        line,
        suite,
        project,
        tags: Vec::new(),
        attempt: attempt.max(1),
        status: EntryStatus::Running,
        duration: None,
        steps: Vec::new(),
        error: None,
        stack: None,
        diff: None,
        stdout: String::new(),
        stderr: String::new(),
        attachments: Vec::new(),
      });
      self.indexed_entries_len = self.entries.len();
      self.try_incremental_status_change(prev_len, None, EntryStatus::Running, Some(idx));
    }

    if self.follow_mode == FollowMode::Auto {
      if sync_now {
        self.select_by_id(&id_for_select);
      } else {
        self.pending_follow_id = Some(id_for_select);
      }
    } else if sync_now {
      self.sync_selection();
    }
  }

  fn handle_step_update(&mut self, payload: StepUpdatePayload) {
    let StepUpdatePayload {
      test_id,
      project,
      step_id,
      parent_step_id,
      step_title,
      subtitle,
      status,
      duration_ms,
      error,
    } = payload;

    let Some(entry) = self.find_entry_mut(&test_id, project.as_deref()) else {
      return;
    };

    let existing_idx = step_id
      .as_deref()
      .and_then(|sid| entry.steps.iter().position(|s| s.step_id.as_deref() == Some(sid)))
      .or_else(|| entry.steps.iter().rposition(|s| s.title == step_title));

    if let Some(idx) = existing_idx {
      let step = &mut entry.steps[idx];
      step.status = status;
      if duration_ms.is_some() {
        step.duration_ms = duration_ms;
      }
      if subtitle.is_some() {
        step.subtitle = subtitle;
      }
      if error.is_some() {
        step.error = error;
      }
    } else {
      let depth = parent_step_id
        .as_deref()
        .and_then(|pid| entry.steps.iter().find(|s| s.step_id.as_deref() == Some(pid)))
        .map_or(0, |parent| parent.depth.saturating_add(1));
      entry.steps.push(StepEntry {
        step_id,
        parent_step_id,
        title: step_title,
        subtitle,
        status,
        duration_ms,
        error,
        depth,
      });
    }
  }

  fn handle_test_finished(&mut self, payload: FinishedPayload, sync_now: bool) {
    let prev_len = self.entries.len();
    let existing_idx = self.find_entry_idx(&payload.id, payload.project.as_deref());
    let old_status = existing_idx.map(|idx| self.entries[idx].status);
    let was_terminal = old_status.is_some_and(|st| {
      matches!(
        st,
        EntryStatus::Passed | EntryStatus::Failed | EntryStatus::Skipped | EntryStatus::Flaky
      )
    });
    if !was_terminal {
      self.completed += 1;
    }

    let status = payload.status;
    let pushed_idx = if let Some(idx) = existing_idx {
      self.update_existing_finished_entry(idx, payload);
      None
    } else {
      Some(self.push_finished_entry(payload))
    };

    self.status = WatchStatus::Running {
      completed: self.completed,
      total: self.total_tests.max(self.entries.len()),
      start: self.run_start,
    };
    self.try_incremental_status_change(prev_len, old_status, status, pushed_idx);
    if sync_now {
      self.sync_selection();
    }
  }

  fn update_existing_finished_entry(&mut self, idx: usize, payload: FinishedPayload) {
    let project_changed = self.entries[idx].project != payload.project;
    let name_changed = self.entries[idx].name != payload.name;
    let old_project = if project_changed {
      self.entries[idx].project.clone()
    } else {
      None
    };
    let old_name = if name_changed {
      Some(self.entries[idx].name.clone())
    } else {
      None
    };

    let entry = &mut self.entries[idx];
    entry.name = payload.name;
    entry.file = payload.file;
    entry.line = payload.line;
    entry.suite = payload.suite;
    entry.project = payload.project;
    entry.tags = payload.tags;
    entry.attempt = payload.attempt.max(1);
    entry.status = payload.status;
    entry.duration = Some(payload.duration);
    if !payload.steps.is_empty() {
      entry.steps = payload.steps;
    }
    entry.error = payload.error;
    entry.stack = payload.stack;
    entry.diff = payload.diff;
    if !payload.stdout.is_empty() {
      entry.stdout = payload.stdout;
    }
    if !payload.stderr.is_empty() {
      entry.stderr = payload.stderr;
    }
    entry.attachments = payload.attachments;

    if project_changed || name_changed {
      self.update_entry_index_on_change(idx, old_project, project_changed, old_name.as_deref());
    }
  }

  fn push_finished_entry(&mut self, payload: FinishedPayload) -> usize {
    let idx = self.entries.len();
    self.index_entry(idx, &payload.id, &payload.name, payload.project.as_deref());
    self.entries.push(TestEntry {
      id: payload.id,
      name: payload.name,
      file: payload.file,
      line: payload.line,
      suite: payload.suite,
      project: payload.project,
      tags: payload.tags,
      attempt: payload.attempt.max(1),
      status: payload.status,
      duration: Some(payload.duration),
      steps: payload.steps,
      error: payload.error,
      stack: payload.stack,
      diff: payload.diff,
      stdout: payload.stdout,
      stderr: payload.stderr,
      attachments: payload.attachments,
    });
    self.indexed_entries_len = self.entries.len();
    idx
  }

  fn rebuild_entry_indices(&mut self) {
    self.entry_by_key.clear();
    self.entry_by_id.clear();
    self.entry_by_key.reserve(self.entries.len());
    self.entry_by_id.reserve(self.entries.len());
    for (idx, entry) in self.entries.iter().enumerate() {
      self
        .entry_by_key
        .entry((entry.id.clone(), entry.project.clone()))
        .or_insert(idx);
      self.entry_by_id.entry(entry.id.clone()).or_insert(idx);
      if entry.name != entry.id {
        self.entry_by_id.entry(entry.name.clone()).or_insert(idx);
      }
    }
    self.indexed_entries_len = self.entries.len();
  }

  fn index_entry(&mut self, idx: usize, id: &str, name: &str, project: Option<&str>) {
    self
      .entry_by_key
      .entry((id.to_owned(), project.map(str::to_owned)))
      .or_insert(idx);
    self.entry_by_id.entry(id.to_owned()).or_insert(idx);
    if name != id {
      self.entry_by_id.entry(name.to_owned()).or_insert(idx);
    }
  }

  fn update_entry_index_on_change(
    &mut self,
    idx: usize,
    old_project: Option<String>,
    project_changed: bool,
    old_name: Option<&str>,
  ) {
    let entry_id = self.entries[idx].id.clone();
    if project_changed {
      let old_key = (entry_id.clone(), old_project);
      if self.entry_by_key.get(&old_key).copied() == Some(idx) {
        self.entry_by_key.remove(&old_key);
      }
      let new_project = self.entries[idx].project.clone();
      self.entry_by_key.entry((entry_id.clone(), new_project)).or_insert(idx);
    }
    if let Some(prev_name) = old_name {
      if prev_name != entry_id && self.entry_by_id.get(prev_name).copied() == Some(idx) {
        self.entry_by_id.remove(prev_name);
      }
      let new_name = &self.entries[idx].name;
      if *new_name != entry_id {
        self.entry_by_id.entry(new_name.clone()).or_insert(idx);
      }
    }
  }

  fn ensure_entry_indices(&mut self) {
    if self.indexed_entries_len != self.entries.len() {
      self.rebuild_entry_indices();
    }
  }

  fn find_entry_idx(&mut self, id: &str, project: Option<&str>) -> Option<usize> {
    self.ensure_entry_indices();
    let id_match = self.entry_by_id.get(id).copied();
    if let Some(proj) = project {
      if let Some(idx) = id_match
        && let Some(entry) = self.entries.get(idx)
        && entry.id == id
        && entry.project.as_deref() == Some(proj)
      {
        return Some(idx);
      }
      if let Some(&idx) = self.entry_by_key.get(&(id.to_owned(), Some(proj.to_owned())))
        && let Some(entry) = self.entries.get(idx)
        && entry.id == id
        && entry.project.as_deref() == Some(proj)
      {
        return Some(idx);
      }
    }
    id_match.filter(|&idx| {
      self
        .entries
        .get(idx)
        .is_some_and(|entry| entry.id == id || entry.name == id)
    })
  }

  fn find_entry_mut(&mut self, id: &str, project: Option<&str>) -> Option<&mut TestEntry> {
    let idx = self.find_entry_idx(id, project)?;
    self.entries.get_mut(idx)
  }

  fn find_visible_pos_by_id(&mut self, id: &str) -> Option<usize> {
    self.ensure_cache();
    if self.status_filter == StatusFilter::All
      && self.sort_order == SortOrder::RunOrder
      && let Some(idx) = self.find_entry_idx(id, None)
      && self.entries.get(idx).is_some_and(|entry| entry.id == id)
      && self.visible_cache.get_mut().get(idx) == Some(&idx)
    {
      return Some(idx);
    }
    let visible = self.visible_cache.get_mut();
    visible.iter().position(|&idx| self.entries[idx].id == id)
  }

  fn select_by_id(&mut self, id: &str) {
    if let Some(pos) = self.find_visible_pos_by_id(id) {
      self.selected_index = pos;
      self.selected_id = Some(id.to_string());
      self.ensure_selected_visible();
    } else {
      self.sync_selection();
    }
  }

  fn sync_selection(&mut self) {
    self.ensure_cache();
    let visible_len = self.visible_cache.get_mut().len();
    if visible_len == 0 {
      self.selected_index = 0;
      self.selected_id = None;
      self.list_scroll = 0;
      return;
    }
    let matched_pos = self
      .selected_id
      .clone()
      .and_then(|wanted_id| self.find_visible_pos_by_id(&wanted_id));
    if let Some(pos) = matched_pos {
      self.selected_index = pos;
    } else if self.selected_index >= visible_len {
      self.selected_index = visible_len.saturating_sub(1);
    }
    if let Some(&entry_idx) = self.visible_cache.get_mut().get(self.selected_index) {
      self.selected_id = Some(self.entries[entry_idx].id.clone());
    }
    self.ensure_selected_visible();
  }

  fn ensure_selected_visible(&mut self) {
    let height = self.last_list_height.max(1);
    if self.selected_index < self.list_scroll {
      self.list_scroll = self.selected_index;
    } else if self.selected_index >= self.list_scroll + height {
      self.list_scroll = self.selected_index.saturating_sub(height.saturating_sub(1));
    }
  }

  fn move_selection(&mut self, delta: isize) {
    self.ensure_cache();
    let visible_len = self.visible_cache.get_mut().len();
    if visible_len == 0 {
      return;
    }
    self.follow_mode = FollowMode::Manual;
    self.active_pane = ActivePane::Tests;
    let next = if delta < 0 {
      self.selected_index.saturating_sub(delta.unsigned_abs())
    } else {
      (self.selected_index + delta.unsigned_abs()).min(visible_len.saturating_sub(1))
    };
    if next != self.selected_index {
      self.selected_index = next;
      self.inspector_scroll = 0;
    }
    if let Some(&entry_idx) = self.visible_cache.get_mut().get(self.selected_index) {
      self.selected_id = Some(self.entries[entry_idx].id.clone());
    }
    self.ensure_selected_visible();
  }

  fn jump_failed(&mut self, forward: bool) {
    if self.counts().failed == 0 {
      return;
    }
    if !self.status_filter.matches(EntryStatus::Failed) {
      self.status_filter = StatusFilter::All;
      self.invalidate_cache();
      self.sync_selection();
    }
    self.ensure_cache();
    let visible = self.visible_cache.get_mut();
    let target = if forward {
      visible
        .iter()
        .enumerate()
        .skip(self.selected_index.saturating_add(1))
        .find(|(_, idx)| self.entries[**idx].status == EntryStatus::Failed)
        .or_else(|| {
          visible
            .iter()
            .enumerate()
            .take(self.selected_index.saturating_add(1))
            .find(|(_, idx)| self.entries[**idx].status == EntryStatus::Failed)
        })
        .map(|(pos, _)| pos)
    } else {
      visible
        .iter()
        .enumerate()
        .take(self.selected_index)
        .rev()
        .find(|(_, idx)| self.entries[**idx].status == EntryStatus::Failed)
        .or_else(|| {
          visible
            .iter()
            .enumerate()
            .skip(self.selected_index)
            .rev()
            .find(|(_, idx)| self.entries[**idx].status == EntryStatus::Failed)
        })
        .map(|(pos, _)| pos)
    };

    let Some(target) = target else {
      return;
    };

    self.follow_mode = FollowMode::Manual;
    self.active_pane = ActivePane::Tests;
    self.selected_index = target;
    self.inspector_scroll = 0;
    if let Some(&entry_idx) = visible.get(target) {
      self.selected_id = Some(self.entries[entry_idx].id.clone());
    }
    self.ensure_selected_visible();
  }

  fn scroll_inspector(&mut self, delta: isize) {
    self.active_pane = ActivePane::Inspector;
    if delta < 0 {
      self.inspector_scroll = self.inspector_scroll.saturating_sub(delta.unsigned_abs());
    } else {
      self.inspector_scroll = (self.inspector_scroll + delta.unsigned_abs()).min(self.inspector_max_scroll);
    }
  }

  fn select_inspector_tab(&mut self, tab: InspectorTab) {
    self.tab_mode = TabSelectionMode::Manual(tab);
    self.inspector_scroll = 0;
    self.show_inspector = true;
    self.active_pane = ActivePane::Inspector;
  }

  fn toggle_inspector_pane(&mut self) {
    if self.last_width < WIDE_BREAKPOINT {
      self.show_inspector = true;
      self.active_pane = match self.active_pane {
        ActivePane::Tests => ActivePane::Inspector,
        ActivePane::Inspector => ActivePane::Tests,
      };
    } else {
      self.show_inspector = !self.show_inspector;
      if !self.show_inspector {
        self.active_pane = ActivePane::Tests;
      }
    }
  }

  /// Process a keyboard event and return the resulting action.
  pub fn handle_key(&mut self, key: KeyEvent) -> KeyAction {
    // Ctrl+C always cancels a running suite or quits when idle.
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
      return if self.is_running {
        KeyAction::CancelRun
      } else {
        KeyAction::Command(WatchCommand::Quit)
      };
    }

    // Inline filter input mode (idle only).
    if self.filter_input.is_some() {
      return self.handle_filter_key(key);
    }

    // Keyboard shortcuts modal captures keys until dismissed.
    if self.show_help {
      return match key.code {
        KeyCode::Char('?' | 'q') | KeyCode::Esc | KeyCode::Enter => {
          self.show_help = false;
          KeyAction::Redraw
        },
        _ => KeyAction::None,
      };
    }

    // Shared navigation & inspection keys (work both while running AND idle).
    if let Some(action) = self.handle_shared_key(key) {
      return action;
    }

    // Mode-specific commands.
    if self.is_running {
      return match key.code {
        KeyCode::Char('q') => KeyAction::CancelRun,
        KeyCode::Char('c') => {
          self.status_filter = StatusFilter::All;
          self.sync_selection();
          KeyAction::Redraw
        },
        _ => KeyAction::None,
      };
    }

    self.handle_idle_command_key(key)
  }

  fn handle_filter_key(&mut self, key: KeyEvent) -> KeyAction {
    match key.code {
      KeyCode::Enter => {
        let pattern = self.filter_input.take().unwrap_or_default();
        if pattern.is_empty() {
          KeyAction::Redraw
        } else {
          self.active_filter = Some(pattern.clone());
          KeyAction::Command(WatchCommand::FilterByName(pattern))
        }
      },
      KeyCode::Esc => {
        self.filter_input = None;
        KeyAction::Redraw
      },
      KeyCode::Backspace => {
        if let Some(ref mut input) = self.filter_input {
          input.pop();
        }
        KeyAction::Redraw
      },
      KeyCode::Char(c) => {
        if let Some(ref mut input) = self.filter_input {
          input.push(c);
        }
        KeyAction::Redraw
      },
      _ => KeyAction::None,
    }
  }

  fn handle_shared_key(&mut self, key: KeyEvent) -> Option<KeyAction> {
    let page = isize::try_from(self.last_inspector_height.max(1)).unwrap_or(isize::MAX);
    match key.code {
      KeyCode::Up | KeyCode::Char('k') => {
        self.move_selection(-1);
        Some(KeyAction::Redraw)
      },
      KeyCode::Down | KeyCode::Char('j') => {
        self.move_selection(1);
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('K') => {
        self.scroll_inspector(-3);
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('J') => {
        self.scroll_inspector(3);
        Some(KeyAction::Redraw)
      },
      KeyCode::PageUp => {
        self.scroll_inspector(-page);
        Some(KeyAction::Redraw)
      },
      KeyCode::PageDown => {
        self.scroll_inspector(page);
        Some(KeyAction::Redraw)
      },
      KeyCode::Tab => {
        if self.last_width < WIDE_BREAKPOINT {
          self.toggle_inspector_pane();
        } else {
          let next = self.effective_inspector_tab().next();
          self.select_inspector_tab(next);
        }
        Some(KeyAction::Redraw)
      },
      KeyCode::BackTab => {
        if self.last_width < WIDE_BREAKPOINT {
          self.toggle_inspector_pane();
        } else {
          let prev = self.effective_inspector_tab().prev();
          self.select_inspector_tab(prev);
        }
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('1') => {
        self.select_inspector_tab(InspectorTab::Steps);
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('2') => {
        self.select_inspector_tab(InspectorTab::ErrorDiff);
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('3') => {
        self.select_inspector_tab(InspectorTab::Output);
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('4') => {
        self.select_inspector_tab(InspectorTab::Attachments);
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('v') => {
        self.status_filter = self.status_filter.next();
        self.inspector_scroll = 0;
        self.sync_selection();
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('s') => {
        self.sort_order = self.sort_order.next();
        self.sync_selection();
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('n') => {
        self.jump_failed(true);
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('N') => {
        self.jump_failed(false);
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('w') => {
        self.toggle_inspector_pane();
        Some(KeyAction::Redraw)
      },
      KeyCode::Char('?') => {
        self.show_help = !self.show_help;
        Some(KeyAction::Redraw)
      },
      _ => None,
    }
  }

  fn handle_idle_command_key(&mut self, key: KeyEvent) -> KeyAction {
    match key.code {
      KeyCode::Char('/' | 'p') => {
        self.filter_input = Some(String::new());
        KeyAction::Redraw
      },
      KeyCode::Char('c') => {
        self.status_filter = StatusFilter::All;
        self.sync_selection();
        if self.active_filter.take().is_some() {
          KeyAction::Command(WatchCommand::RunAll)
        } else {
          KeyAction::Redraw
        }
      },
      KeyCode::Enter => {
        if let Some(entry) = self.selected_entry() {
          KeyAction::Command(WatchCommand::RunTest(entry.id.clone()))
        } else {
          KeyAction::Command(WatchCommand::Rerun)
        }
      },
      KeyCode::Char('a') => {
        self.active_filter = None;
        self.status_filter = StatusFilter::All;
        self.sync_selection();
        KeyAction::Command(WatchCommand::RunAll)
      },
      KeyCode::Char('f') => KeyAction::Command(WatchCommand::RunFailed),
      KeyCode::Char('r') => KeyAction::Command(WatchCommand::Rerun),
      KeyCode::Char('q') => KeyAction::Command(WatchCommand::Quit),
      _ => KeyAction::None,
    }
  }

  // ── Drawing ──────────────────────────────────────────────────────────

  /// Render the entire workbench into `frame`.
  pub fn draw(&mut self, frame: &mut Frame<'_>) {
    let area = frame.area();
    self.last_width = area.width;

    if area.width < 10 || area.height < 6 {
      let msg = Paragraph::new("Terminal too small for ferridriver Watch TUI");
      frame.render_widget(msg, area);
      return;
    }

    let [header_area, body_area, footer_area] =
      Layout::vertical([Constraint::Length(2), Constraint::Min(3), Constraint::Length(2)]).areas(area);

    self.draw_header(frame, header_area);
    self.draw_body(frame, body_area);
    self.draw_footer(frame, footer_area);

    if self.show_help {
      draw_help_modal(frame, area);
    }
  }

  fn draw_header(&self, frame: &mut Frame<'_>, area: Rect) {
    let [top_row, bar_row] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    let width = area.width as usize;
    let counts = self.counts();

    let header_line = build_header_line(
      &self.status,
      counts,
      self.num_workers,
      self.active_filter.as_deref(),
      self.spinner_glyph(),
      width,
    );
    frame.render_widget(Paragraph::new(header_line), top_row);

    let progress_line = build_progress_line(&self.status, counts, width);
    frame.render_widget(Paragraph::new(progress_line), bar_row);
  }

  fn draw_body(&mut self, frame: &mut Frame<'_>, area: Rect) {
    let is_wide = area.width >= WIDE_BREAKPOINT;

    if is_wide && self.show_inspector {
      let [left_area, right_area] =
        Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(area);
      self.draw_tests_pane(frame, left_area, self.active_pane == ActivePane::Tests);
      self.draw_inspector_pane(frame, right_area, self.active_pane == ActivePane::Inspector);
    } else if !is_wide && self.show_inspector && self.active_pane == ActivePane::Inspector {
      self.draw_inspector_pane(frame, area, true);
    } else {
      self.draw_tests_pane(frame, area, true);
    }
  }

  fn draw_tests_pane(&mut self, frame: &mut Frame<'_>, area: Rect, focused: bool) {
    self.ensure_cache();
    let visible_len = self.visible_cache.get_mut().len();
    let border_color = if focused { CLR_BORDER_ACTIVE } else { CLR_BORDER };
    let title = format!(
      " Tests ({}/{}) \u{00b7} Sort: {} ",
      visible_len,
      self.entries.len(),
      self.sort_order.label()
    );
    let block = Block::default()
      .borders(Borders::ALL)
      .border_type(BorderType::Rounded)
      .title(title)
      .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
      return;
    }

    let (chips_area, sep_area, list_area) = if inner.height >= 4 {
      let [chips, sep, list] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1)]).areas(inner);
      (chips, Some(sep), list)
    } else if inner.height >= 2 {
      let [chips, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
      (chips, None, list)
    } else {
      (inner, None, Rect::default())
    };

    let chips_line = build_filter_chips(self.status_filter, self.counts(), inner.width as usize);
    frame.render_widget(Paragraph::new(chips_line), chips_area);

    if let Some(sep) = sep_area {
      frame.render_widget(
        Paragraph::new(Line::styled(
          "\u{2500}".repeat(sep.width as usize),
          Style::default().fg(CLR_DIM),
        )),
        sep,
      );
    }

    if list_area.height == 0 {
      return;
    }

    self.last_list_height = list_area.height as usize;
    self.sync_selection();
    self.ensure_cache();

    let spinner = self.spinner_glyph();
    let visible = self.visible_cache.get_mut().as_slice();
    if visible.is_empty() {
      let empty_msg = if self.entries.is_empty() {
        " Watching for changes... Press 'a' to run all tests."
      } else {
        " No tests match current filter. Press 'v' or 'c' to reset."
      };
      frame.render_widget(
        Paragraph::new(Line::styled(empty_msg, Style::default().fg(CLR_DIM))).wrap(Wrap { trim: false }),
        list_area,
      );
      return;
    }

    let needs_scrollbar = visible.len() > list_area.height as usize;
    let row_width = if needs_scrollbar {
      (list_area.width as usize).saturating_sub(1)
    } else {
      list_area.width as usize
    };

    let lines: Vec<Line<'static>> = visible
      .iter()
      .enumerate()
      .skip(self.list_scroll)
      .take(list_area.height as usize)
      .map(|(row_pos, &entry_idx)| {
        render_test_row(
          &self.entries[entry_idx],
          row_pos == self.selected_index,
          spinner,
          row_width,
        )
      })
      .collect();

    frame.render_widget(Paragraph::new(lines), list_area);

    if needs_scrollbar {
      let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight);
      let max_scroll = visible.len().saturating_sub(list_area.height as usize);
      let mut sb_state = ScrollbarState::new(max_scroll).position(self.list_scroll);
      frame.render_stateful_widget(scrollbar, list_area, &mut sb_state);
    }
  }

  fn draw_inspector_pane(&mut self, frame: &mut Frame<'_>, area: Rect, focused: bool) {
    let border_color = if focused { CLR_BORDER_ACTIVE } else { CLR_BORDER };
    let block = Block::default()
      .borders(Borders::ALL)
      .border_type(BorderType::Rounded)
      .title(" Inspector ")
      .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
      return;
    }

    let Some(entry_idx) = self.selected_entry_idx().filter(|&idx| idx < self.entries.len()) else {
      frame.render_widget(
        Paragraph::new(Line::styled(
          " Select a test to inspect steps, errors, output, and attachments.",
          Style::default().fg(CLR_DIM),
        ))
        .wrap(Wrap { trim: false }),
        inner,
      );
      self.inspector_max_scroll = 0;
      return;
    };

    let active_tab = self.effective_inspector_tab();
    let spinner = self.spinner_glyph();

    if inner.height < 5 {
      let header = build_inspector_title_line(&self.entries[entry_idx], inner.width as usize, spinner);
      frame.render_widget(Paragraph::new(header), inner);
      self.inspector_max_scroll = 0;
      return;
    }

    let [meta_area, tab_area, sep_area, content_area] = Layout::vertical([
      Constraint::Length(2),
      Constraint::Length(1),
      Constraint::Length(1),
      Constraint::Min(1),
    ])
    .areas(inner);

    let (title_line, meta_line, tab_line, content_lines) = {
      let entry = &self.entries[entry_idx];
      let title_line = build_inspector_title_line(entry, meta_area.width as usize, spinner);
      let meta_line = build_inspector_meta_line(entry, meta_area.width as usize);
      let tab_line = build_inspector_tabs(entry, active_tab, tab_area.width as usize);
      let content_width = (content_area.width as usize).saturating_sub(1).max(1);
      let content_lines = match active_tab {
        InspectorTab::Steps => build_steps_lines(entry, spinner, content_width),
        InspectorTab::ErrorDiff => build_error_diff_lines(entry),
        InspectorTab::Output => build_output_lines(entry),
        InspectorTab::Attachments => build_attachments_lines(entry),
      };
      (title_line, meta_line, tab_line, content_lines)
    };

    frame.render_widget(Paragraph::new(vec![title_line, meta_line]), meta_area);
    frame.render_widget(Paragraph::new(tab_line), tab_area);

    frame.render_widget(
      Paragraph::new(Line::styled(
        "\u{2500}".repeat(sep_area.width as usize),
        Style::default().fg(CLR_DIM),
      )),
      sep_area,
    );

    let viewport_h = content_area.height as usize;
    self.last_inspector_height = viewport_h;
    let total_lines = content_lines.len();
    self.inspector_max_scroll = total_lines.saturating_sub(viewport_h);
    if self.inspector_scroll > self.inspector_max_scroll {
      self.inspector_scroll = self.inspector_max_scroll;
    }

    let scroll_y = u16::try_from(self.inspector_scroll).unwrap_or(u16::MAX);
    let paragraph = Paragraph::new(content_lines)
      .wrap(Wrap { trim: false })
      .scroll((scroll_y, 0));
    frame.render_widget(paragraph, content_area);

    if total_lines > viewport_h {
      let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight);
      let mut sb_state = ScrollbarState::new(self.inspector_max_scroll).position(self.inspector_scroll);
      frame.render_stateful_widget(scrollbar, content_area, &mut sb_state);
    }
  }

  fn draw_footer(&self, frame: &mut Frame<'_>, area: Rect) {
    let [top_row, hints_row] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    let width = area.width as usize;

    let top_line = if let Some(ref input) = self.filter_input {
      Line::from(vec![
        Span::styled(
          " / Filter: ",
          Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::raw(input.clone()),
        Span::styled("\u{2588}", Style::default().fg(CLR_ACCENT)),
        Span::styled("  (Enter to run, Esc to cancel)", Style::default().fg(CLR_DIM)),
      ])
    } else {
      build_footer_status_line(self, width)
    };
    frame.render_widget(Paragraph::new(top_line), top_row);

    let hints_line = build_hints_line(
      self.is_running,
      self.active_filter.is_some() || self.status_filter != StatusFilter::All,
      self.last_width < WIDE_BREAKPOINT,
      width,
    );
    frame.render_widget(Paragraph::new(hints_line), hints_row);
  }
}

struct StartedPayload {
  id: String,
  name: String,
  file: String,
  line: Option<u32>,
  suite: Option<String>,
  project: Option<String>,
  attempt: u32,
}

struct StepUpdatePayload {
  test_id: String,
  project: Option<String>,
  step_id: Option<String>,
  parent_step_id: Option<String>,
  step_title: String,
  subtitle: Option<String>,
  status: EntryStatus,
  duration_ms: Option<u64>,
  error: Option<String>,
}

struct FinishedPayload {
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
}

// ── WatchTui (Terminal Driver) ─────────────────────────────────────────

pub struct WatchTui {
  terminal: Terminal<CrosstermBackend<Stdout>>,
  event_stream: EventStream,
  msg_rx: mpsc::UnboundedReceiver<TuiMessage>,
  state: Box<TuiState>,
}

impl WatchTui {
  /// Take over the terminal and return the TUI with the sender its messages arrive on.
  ///
  /// # Errors
  ///
  /// Returns the reason when raw mode, the alternate screen, or the terminal backend
  /// cannot be set up.
  pub fn new() -> Result<(Self, mpsc::UnboundedSender<TuiMessage>), String> {
    crossterm::terminal::enable_raw_mode().map_err(|e| format!("enable raw mode: {e}"))?;
    execute!(io::stdout(), EnterAlternateScreen).map_err(|e| format!("enter alternate screen: {e}"))?;

    let backend = CrosstermBackend::new(io::stdout());
    let terminal = Terminal::new(backend).map_err(|e| format!("create terminal: {e}"))?;
    let (msg_tx, msg_rx) = mpsc::unbounded_channel();

    let tui = Self {
      terminal,
      event_stream: EventStream::new(),
      msg_rx,
      state: Box::new(TuiState::new()),
    };
    Ok((tui, msg_tx))
  }

  fn render(&mut self) {
    let state = self.state.as_mut();
    let _ = self.terminal.draw(|frame| state.draw(frame));
  }

  pub fn set_status(&mut self, status: WatchStatus) {
    self.state.set_status(status);
    self.render();
  }

  pub fn set_active_filter(&mut self, filter: Option<String>) {
    self.state.set_active_filter(filter);
    self.render();
  }

  pub fn flush(&mut self) {
    let mut changed = false;
    while let Ok(msg) = self.msg_rx.try_recv() {
      self.state.handle_message_deferred(msg);
      changed = true;
    }
    if changed {
      self.state.finish_message_batch();
      self.render();
    }
  }

  /// Drain reporter messages and keyboard events while a run is executing,
  /// ticking every 100ms for smooth spinner animation and live elapsed time.
  pub async fn drain_while_running(&mut self) -> DrainResult {
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
      tokio::select! {
        _ = tick.tick() => {
          self.state.tick();
          self.render();
        }
        msg = self.msg_rx.recv() => {
          match msg {
            Some(msg) => {
              let mut is_done = matches!(&msg, TuiMessage::RunFinished { .. });
              self.state.handle_message_deferred(msg);
              if !is_done {
                for _ in 0..MAX_DRAIN_BATCH {
                  match self.msg_rx.try_recv() {
                    Ok(next) => {
                      let next_done = matches!(&next, TuiMessage::RunFinished { .. });
                      self.state.handle_message_deferred(next);
                      if next_done {
                        is_done = true;
                        break;
                      }
                    },
                    Err(_) => break,
                  }
                }
              }
              self.state.finish_message_batch();
              self.render();
              if is_done {
                return DrainResult::Completed;
              }
            }
            None => return DrainResult::ChannelClosed,
          }
        }
        event = self.event_stream.next() => {
          let Some(Ok(event)) = event else { continue };
          match event {
            Event::Key(key) => match self.state.handle_key(key) {
              KeyAction::CancelRun => return DrainResult::Cancelled,
              KeyAction::Redraw => self.render(),
              KeyAction::None | KeyAction::Command(_) => {},
            },
            Event::Resize(_, _) => self.render(),
            _ => {},
          }
        }
      }
    }
  }

  /// Wait for the next watch command while idle (continuing to handle messages and UI keys).
  pub async fn next_command(&mut self) -> Option<WatchCommand> {
    loop {
      tokio::select! {
        msg = self.msg_rx.recv() => {
          let msg = msg?;
          self.state.handle_message_deferred(msg);
          for _ in 0..MAX_DRAIN_BATCH {
            match self.msg_rx.try_recv() {
              Ok(next) => self.state.handle_message_deferred(next),
              Err(_) => break,
            }
          }
          self.state.finish_message_batch();
          self.render();
        }
        event = self.event_stream.next() => {
          let Some(Ok(event)) = event else { return None };
          match event {
            Event::Key(key) => match self.state.handle_key(key) {
              KeyAction::Command(cmd) => {
                self.render();
                return Some(cmd);
              }
              KeyAction::Redraw => self.render(),
              KeyAction::CancelRun => return Some(WatchCommand::Quit),
              KeyAction::None => {},
            },
            Event::Resize(_, _) => self.render(),
            _ => {},
          }
        }
      }
    }
  }

  pub fn shutdown(&mut self) {
    let _ = self.terminal.clear();
    let _ = crossterm::terminal::disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen);
  }
}

impl Drop for WatchTui {
  fn drop(&mut self) {
    self.shutdown();
  }
}

// ── Rendering Helpers ──────────────────────────────────────────────────

fn adjust_status_count(counts: &mut StatusCounts, status: EntryStatus, inc: bool) {
  let slot = match status {
    EntryStatus::Passed => &mut counts.passed,
    EntryStatus::Failed => &mut counts.failed,
    EntryStatus::Flaky => &mut counts.flaky,
    EntryStatus::Skipped => &mut counts.skipped,
    EntryStatus::Running => &mut counts.running,
    EntryStatus::Pending => &mut counts.pending,
  };
  if inc {
    *slot += 1;
  } else {
    *slot = slot.saturating_sub(1);
  }
}

fn cmp_ascii_ci(a: &str, b: &str) -> Ordering {
  a.bytes()
    .map(|byte| byte.to_ascii_lowercase())
    .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()))
}

fn pass_rate_percent(counts: StatusCounts) -> Option<u8> {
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

const fn status_rank(status: EntryStatus) -> u8 {
  match status {
    EntryStatus::Failed => 0,
    EntryStatus::Running => 1,
    EntryStatus::Flaky => 2,
    EntryStatus::Pending => 3,
    EntryStatus::Passed => 4,
    EntryStatus::Skipped => 5,
  }
}

fn status_icon(status: EntryStatus, spinner: &'static str) -> (&'static str, Color) {
  match status {
    EntryStatus::Pending => (ICON_PEND, CLR_DIM),
    EntryStatus::Running => (spinner, CLR_RUN),
    EntryStatus::Passed => (ICON_PASS, CLR_PASS),
    EntryStatus::Failed => (ICON_FAIL, CLR_FAIL),
    EntryStatus::Skipped => (ICON_SKIP, CLR_DIM),
    EntryStatus::Flaky => (ICON_FLAKY, CLR_FLAKY),
  }
}

fn status_badge_parts(status: EntryStatus) -> (&'static str, Color, Color) {
  match status {
    EntryStatus::Passed => (" PASS ", CLR_BADGE_FG, CLR_PASS),
    EntryStatus::Failed => (" FAIL ", Color::White, CLR_FAIL),
    EntryStatus::Flaky => (" FLAKY ", CLR_BADGE_FG, CLR_FLAKY),
    EntryStatus::Running => (" RUN ", CLR_BADGE_FG, CLR_RUN),
    EntryStatus::Skipped => (" SKIP ", Color::White, CLR_DIM),
    EntryStatus::Pending => (" PEND ", Color::White, CLR_DIM),
  }
}

fn header_status_badge(status: &WatchStatus, counts: StatusCounts, spinner: &'static str) -> Span<'static> {
  match status {
    WatchStatus::Idle => Span::styled(
      " WATCH ",
      Style::default()
        .fg(CLR_BADGE_FG)
        .bg(CLR_CYAN)
        .add_modifier(Modifier::BOLD),
    ),
    WatchStatus::Running { .. } => Span::styled(
      format!(" {spinner} RUNNING "),
      Style::default()
        .fg(CLR_BADGE_FG)
        .bg(CLR_RUN)
        .add_modifier(Modifier::BOLD),
    ),
    WatchStatus::Done { failed, .. } => {
      if *failed > 0 || counts.failed > 0 {
        Span::styled(
          " FAIL ",
          Style::default()
            .fg(Color::White)
            .bg(CLR_FAIL)
            .add_modifier(Modifier::BOLD),
        )
      } else {
        Span::styled(
          " PASS ",
          Style::default()
            .fg(CLR_BADGE_FG)
            .bg(CLR_PASS)
            .add_modifier(Modifier::BOLD),
        )
      }
    },
  }
}

fn build_header_line(
  status: &WatchStatus,
  counts: StatusCounts,
  workers: u32,
  active_filter: Option<&str>,
  spinner: &'static str,
  width: usize,
) -> Line<'static> {
  let mut left: Vec<Span<'static>> = vec![Span::styled(
    " ferridriver ",
    Style::default()
      .fg(CLR_BRAND_FG)
      .bg(CLR_BRAND_BG)
      .add_modifier(Modifier::BOLD),
  )];

  if width >= 76 {
    left.push(Span::styled(
      " WATCH TUI ",
      Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
    ));
  } else {
    left.push(Span::raw(" "));
  }

  left.push(header_status_badge(status, counts, spinner));
  left.push(Span::raw(" "));

  // Live counts.
  left.push(Span::styled(
    format!("{ICON_PASS}{}", counts.passed),
    Style::default().fg(CLR_PASS).add_modifier(Modifier::BOLD),
  ));
  left.push(Span::raw(" "));
  left.push(Span::styled(
    format!("{ICON_FAIL}{}", counts.failed),
    Style::default().fg(if counts.failed > 0 { CLR_FAIL } else { CLR_DIM }),
  ));
  if width >= 66 {
    left.push(Span::raw(" "));
    left.push(Span::styled(
      format!("{ICON_FLAKY}{}", counts.flaky),
      Style::default().fg(if counts.flaky > 0 { CLR_FLAKY } else { CLR_DIM }),
    ));
    left.push(Span::raw(" "));
    left.push(Span::styled(
      format!("{ICON_SKIP}{}", counts.skipped),
      Style::default().fg(CLR_DIM),
    ));
  }
  left.push(Span::styled(
    format!(" ({})", counts.total),
    Style::default().fg(CLR_DIM),
  ));

  if width >= 56
    && let Some(rate) = pass_rate_percent(counts)
  {
    let (fg, bg) = if counts.failed == 0 && counts.flaky == 0 {
      (CLR_BADGE_FG, CLR_PASS)
    } else if counts.failed == 0 || rate >= 80 {
      (CLR_BADGE_FG, CLR_FLAKY)
    } else {
      (Color::White, CLR_FAIL)
    };
    left.push(Span::raw(" "));
    left.push(Span::styled(
      format!(" {rate}% "),
      Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
    ));
  }

  if workers > 0 && width >= 88 {
    left.push(Span::styled(format!("  {workers}w"), Style::default().fg(CLR_DIM)));
  }

  if let Some(pattern) = active_filter {
    left.push(Span::raw(" "));
    let pill_text = format!(" /{} ", truncate_str(pattern, 16));
    left.push(Span::styled(
      pill_text,
      Style::default()
        .fg(Color::White)
        .bg(CLR_CHIP_BG)
        .add_modifier(Modifier::BOLD),
    ));
  }

  let timer_text = match status {
    WatchStatus::Idle => "idle".to_string(),
    WatchStatus::Running { start, .. } => format!("{:.1}s", start.elapsed().as_secs_f64()),
    WatchStatus::Done { duration, .. } => format!("{:.2}s", duration.as_secs_f64()),
  };
  let timer_span = Span::styled(
    format!(" {timer_text} "),
    Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
  );

  let left_len: usize = left.iter().map(|s| s.content.chars().count()).sum();
  let right_len = timer_span.content.chars().count();
  let pad = width.saturating_sub(left_len + right_len);
  if pad > 0 {
    left.push(Span::raw(" ".repeat(pad)));
    left.push(timer_span);
  }
  Line::from(left)
}

fn build_progress_line(status: &WatchStatus, counts: StatusCounts, width: usize) -> Line<'static> {
  if matches!(status, WatchStatus::Idle) && counts.total == 0 {
    return Line::styled("\u{2500}".repeat(width), Style::default().fg(CLR_DIM));
  }

  let total = counts.total.max(1);
  let finished = (counts.passed + counts.failed + counts.flaky + counts.skipped).min(total);
  let pct = f64::from(u32::try_from(finished).unwrap_or(u32::MAX))
    / f64::from(u32::try_from(total).unwrap_or(u32::MAX))
    * 100.0;

  let suffix = format!(" {pct:3.0}% ({finished}/{total})");
  let suffix_len = suffix.chars().count();
  let bar_w = width.saturating_sub(suffix_len + 2).max(4);

  let (pass_w, fail_w, flaky_w, skip_w, rem_w) =
    allocate_progress_segments(bar_w, counts.passed, counts.failed, counts.flaky, counts.skipped, total);

  let mut spans = vec![Span::raw(" ")];
  if pass_w > 0 {
    spans.push(Span::styled("\u{2588}".repeat(pass_w), Style::default().fg(CLR_PASS)));
  }
  if fail_w > 0 {
    spans.push(Span::styled("\u{2588}".repeat(fail_w), Style::default().fg(CLR_FAIL)));
  }
  if flaky_w > 0 {
    spans.push(Span::styled("\u{2588}".repeat(flaky_w), Style::default().fg(CLR_FLAKY)));
  }
  if skip_w > 0 {
    spans.push(Span::styled("\u{2593}".repeat(skip_w), Style::default().fg(CLR_DIM)));
  }
  if rem_w > 0 {
    spans.push(Span::styled("\u{2591}".repeat(rem_w), Style::default().fg(CLR_DIM)));
  }
  spans.push(Span::styled(suffix, Style::default().fg(CLR_DIM)));
  Line::from(spans)
}

fn allocate_progress_segments(
  bar_w: usize,
  passed: usize,
  failed: usize,
  flaky: usize,
  skipped: usize,
  total: usize,
) -> (usize, usize, usize, usize, usize) {
  let denom = total.max(1);
  let mut pass_w = (passed * bar_w) / denom;
  let mut fail_w = (failed * bar_w) / denom;
  let mut flaky_w = (flaky * bar_w) / denom;
  let mut skip_w = (skipped * bar_w) / denom;

  if passed > 0 && pass_w == 0 {
    pass_w = 1;
  }
  if failed > 0 && fail_w == 0 {
    fail_w = 1;
  }
  if flaky > 0 && flaky_w == 0 {
    flaky_w = 1;
  }
  if skipped > 0 && skip_w == 0 {
    skip_w = 1;
  }

  let mut used = pass_w + fail_w + flaky_w + skip_w;
  while used > bar_w {
    if pass_w > 1 {
      pass_w -= 1;
    } else if fail_w > 1 {
      fail_w -= 1;
    } else if flaky_w > 1 {
      flaky_w -= 1;
    } else if skip_w > 0 {
      skip_w -= 1;
    } else if flaky_w > 0 {
      flaky_w -= 1;
    } else if fail_w > 0 {
      fail_w -= 1;
    } else {
      pass_w = pass_w.saturating_sub(1);
    }
    used = pass_w + fail_w + flaky_w + skip_w;
  }

  let finished = passed + failed + flaky + skipped;
  if finished >= denom && used < bar_w {
    let extra = bar_w - used;
    if passed > 0 {
      pass_w += extra;
    } else if failed > 0 {
      fail_w += extra;
    } else if flaky > 0 {
      flaky_w += extra;
    } else if skipped > 0 {
      skip_w += extra;
    }
    used = pass_w + fail_w + flaky_w + skip_w;
  }

  (pass_w, fail_w, flaky_w, skip_w, bar_w.saturating_sub(used))
}

fn build_filter_chips(active: StatusFilter, counts: StatusCounts, width: usize) -> Line<'static> {
  let chips = [
    (StatusFilter::All, counts.total, CLR_ACCENT),
    (StatusFilter::Failed, counts.failed, CLR_FAIL),
    (StatusFilter::Passed, counts.passed, CLR_PASS),
    (StatusFilter::Flaky, counts.flaky, CLR_FLAKY),
    (StatusFilter::Skipped, counts.skipped, CLR_DIM),
  ];

  let mut spans = vec![Span::raw(" ")];
  let mut used = 1usize;

  for (filter, count, color) in chips {
    let text = if width >= 48 {
      format!("[{} {}]", filter.label(), count)
    } else {
      format!("[{}]", filter.label())
    };
    let len = text.chars().count();
    if used + len + 1 > width && filter != StatusFilter::All {
      break;
    }
    let style = if active == filter {
      Style::default()
        .fg(Color::White)
        .bg(CLR_CHIP_BG)
        .add_modifier(Modifier::BOLD)
    } else {
      Style::default().fg(color)
    };
    spans.push(Span::styled(text, style));
    spans.push(Span::raw(" "));
    used += len + 1;
  }

  Line::from(spans)
}

fn render_test_row(entry: &TestEntry, selected: bool, spinner: &'static str, width: usize) -> Line<'static> {
  let (icon, icon_color) = status_icon(entry.status, spinner);
  let marker = if selected { ICON_SELECT } else { " " };

  let dur_text = match entry.duration {
    Some(d) => format_duration_short(d),
    None if entry.status == EntryStatus::Running => "...".to_string(),
    None => String::new(),
  };

  let pill_text = if width >= 48 {
    entry
      .project
      .as_ref()
      .map(|p| format!("[{}]", truncate_str(p, 10)))
      .or_else(|| entry.tags.first().map(|t| format!("@{}", truncate_str(t, 10))))
  } else {
    None
  };

  let prefix_len = 5usize; // "▸ ✓ " + leading space
  let dur_len = if dur_text.is_empty() {
    0
  } else {
    dur_text.chars().count() + 1
  };
  let pill_len = pill_text.as_ref().map_or(0, |p| p.chars().count() + 1);
  let max_name = width.saturating_sub(prefix_len + dur_len + pill_len + 1).max(4);
  let display_name = truncate_str(&entry.name, max_name);
  let name_len = display_name.chars().count();

  let row_bg = if selected { Some(CLR_SELECT_BG) } else { None };
  let with_bg = |mut style: Style| {
    if let Some(bg) = row_bg {
      style = style.bg(bg);
    }
    style
  };

  let name_style = match entry.status {
    EntryStatus::Failed => {
      with_bg(
        Style::default()
          .fg(CLR_FAIL)
          .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
      )
    },
    EntryStatus::Skipped | EntryStatus::Pending => {
      with_bg(Style::default().fg(if selected { Color::White } else { CLR_DIM }))
    },
    EntryStatus::Running => with_bg(Style::default().fg(CLR_RUN).add_modifier(Modifier::BOLD)),
    EntryStatus::Flaky => with_bg(Style::default().fg(CLR_FLAKY)),
    EntryStatus::Passed => {
      let base = if selected {
        Style::default().fg(Color::White).add_modifier(Modifier::BOLD)
      } else {
        Style::default()
      };
      with_bg(base)
    },
  };

  let mut spans = vec![
    Span::styled(
      format!("{marker} "),
      with_bg(Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD)),
    ),
    Span::styled(format!("{icon} "), with_bg(Style::default().fg(icon_color))),
    Span::styled(display_name, name_style),
  ];

  if let Some(pill) = pill_text {
    spans.push(Span::styled(" ", with_bg(Style::default())));
    spans.push(Span::styled(
      pill,
      with_bg(Style::default().fg(if selected { CLR_ACCENT } else { CLR_CYAN })),
    ));
  }

  let used = prefix_len - 1 + name_len + pill_len;
  let right_len = dur_text.chars().count();
  let pad = width.saturating_sub(used + right_len + 1);
  if pad > 0 {
    spans.push(Span::styled(" ".repeat(pad), with_bg(Style::default())));
  }
  if !dur_text.is_empty() {
    spans.push(Span::styled(
      format!(" {dur_text}"),
      with_bg(Style::default().fg(if selected { Color::Gray } else { CLR_DIM })),
    ));
  }

  Line::from(spans)
}

fn build_inspector_title_line(entry: &TestEntry, width: usize, spinner: &'static str) -> Line<'static> {
  let (label, fg, bg) = status_badge_parts(entry.status);
  let badge_text = if entry.status == EntryStatus::Running {
    format!(" {spinner} RUN ")
  } else {
    label.to_string()
  };
  let dur_text = entry.duration.map_or_default(format_duration_short);

  let badge_len = badge_text.chars().count();
  let dur_len = if dur_text.is_empty() {
    0
  } else {
    dur_text.chars().count() + 1
  };
  let max_title = width.saturating_sub(badge_len + dur_len + 3).max(4);
  let title = truncate_str(&entry.name, max_title);
  let title_len = title.chars().count();

  let mut spans = vec![
    Span::raw(" "),
    Span::styled(badge_text, Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD)),
    Span::raw(" "),
    Span::styled(title, Style::default().add_modifier(Modifier::BOLD)),
  ];

  if !dur_text.is_empty() {
    let pad = width.saturating_sub(2 + badge_len + title_len + dur_len);
    if pad > 0 {
      spans.push(Span::raw(" ".repeat(pad)));
    }
    spans.push(Span::styled(format!(" {dur_text}"), Style::default().fg(CLR_DIM)));
  }

  Line::from(spans)
}

fn build_inspector_meta_line(entry: &TestEntry, width: usize) -> Line<'static> {
  let mut spans = vec![Span::raw(" ")];
  let location = match (entry.file.is_empty(), entry.line) {
    (true, _) => String::new(),
    (false, Some(line)) => format!("{}:{line}", entry.file),
    (false, None) => entry.file.clone(),
  };

  if !location.is_empty() {
    let max_loc = width.saturating_sub(24).max(12);
    spans.push(Span::styled(
      truncate_str(&location, max_loc),
      Style::default().fg(CLR_CYAN),
    ));
  }

  if let Some(ref project) = entry.project {
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
      format!("[{project}]"),
      Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
    ));
  }

  if entry.attempt > 1 {
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
      format!("attempt #{}", entry.attempt),
      Style::default().fg(CLR_FLAKY).add_modifier(Modifier::BOLD),
    ));
  }

  for tag in entry.tags.iter().take(3) {
    spans.push(Span::raw(" "));
    spans.push(Span::styled(format!("@{tag}"), Style::default().fg(CLR_DIM)));
  }

  Line::from(spans)
}

fn build_inspector_tabs(entry: &TestEntry, active: InspectorTab, width: usize) -> Line<'static> {
  let err_mark = if entry.error.is_some() || entry.diff.is_some() {
    " !"
  } else {
    ""
  };
  let out_mark = if !entry.stdout.is_empty() || !entry.stderr.is_empty() {
    " *"
  } else {
    ""
  };

  let tabs = [
    (InspectorTab::Steps, format!("[1] Steps ({})", entry.steps.len())),
    (InspectorTab::ErrorDiff, format!("[2] Error & Diff{err_mark}")),
    (InspectorTab::Output, format!("[3] Output{out_mark}")),
    (
      InspectorTab::Attachments,
      format!("[4] Attachments ({})", entry.attachments.len()),
    ),
  ];

  let mut spans = vec![Span::raw(" ")];
  let mut used = 1usize;

  for (tab, label) in tabs {
    let compact = if width < 56 {
      match tab {
        InspectorTab::Steps => format!("[1]Steps({})", entry.steps.len()),
        InspectorTab::ErrorDiff => format!("[2]Err{err_mark}"),
        InspectorTab::Output => format!("[3]Out{out_mark}"),
        InspectorTab::Attachments => format!("[4]Att({})", entry.attachments.len()),
      }
    } else {
      label
    };
    let len = compact.chars().count();
    if used + len > width && tab != InspectorTab::Steps {
      break;
    }
    let style = if tab == active {
      Style::default()
        .fg(Color::White)
        .bg(CLR_CHIP_BG)
        .add_modifier(Modifier::BOLD)
    } else if tab == InspectorTab::ErrorDiff && !err_mark.is_empty() {
      Style::default().fg(CLR_FAIL)
    } else {
      Style::default().fg(CLR_DIM)
    };
    spans.push(Span::styled(compact, style));
    spans.push(Span::raw("  "));
    used += len + 2;
  }

  Line::from(spans)
}

fn build_steps_lines(entry: &TestEntry, spinner: &'static str, width: usize) -> Vec<Line<'static>> {
  if entry.steps.is_empty() {
    return vec![Line::styled(
      " No steps recorded for this test.",
      Style::default().fg(CLR_DIM),
    )];
  }

  let max_ms = entry
    .steps
    .iter()
    .filter_map(|s| s.duration_ms)
    .max()
    .unwrap_or(1)
    .max(1);
  let bar_w: usize = if width >= 54 { 10 } else { 6 };

  let mut lines = Vec::new();
  for step in &entry.steps {
    let (icon, icon_color) = status_icon(step.status, spinner);
    let indent = "  ".repeat(step.depth.min(6));
    let title_style = match step.status {
      EntryStatus::Failed => Style::default().fg(CLR_FAIL).add_modifier(Modifier::BOLD),
      EntryStatus::Running => Style::default().fg(CLR_RUN),
      EntryStatus::Skipped | EntryStatus::Pending => Style::default().fg(CLR_DIM),
      EntryStatus::Passed | EntryStatus::Flaky => Style::default(),
    };

    let dur_ms = step.duration_ms;
    let dur_label = dur_ms.map_or_else(|| "   ...".to_string(), format_ms_tabular);
    let right_width = bar_w + 3 + dur_label.chars().count();
    let prefix_width = 1 + indent.chars().count() + 2;
    let avail_title = width.saturating_sub(prefix_width + right_width + 1).max(6);

    let combined_title = match &step.subtitle {
      Some(sub) if !sub.is_empty() => format!("{} \u{00b7} {sub}", step.title),
      _ => step.title.clone(),
    };
    let display = truncate_str(&combined_title, avail_title);
    let used = prefix_width + display.chars().count();
    let pad = width.saturating_sub(used + right_width);

    let mut spans = vec![
      Span::raw(format!(" {indent}")),
      Span::styled(format!("{icon} "), Style::default().fg(icon_color)),
    ];

    if let Some(sub) = &step.subtitle
      && !sub.is_empty()
      && display.contains(" \u{00b7} ")
      && let Some((head, tail)) = display.split_once(" \u{00b7} ")
    {
      spans.push(Span::styled(head.to_string(), title_style));
      spans.push(Span::styled(format!(" \u{00b7} {tail}"), Style::default().fg(CLR_DIM)));
    } else {
      spans.push(Span::styled(display, title_style));
    }

    if pad > 0 {
      spans.push(Span::raw(" ".repeat(pad)));
    }

    // Proportional mini horizontal duration bar.
    let (filled, bar_color) = match dur_ms {
      Some(ms) => {
        let ratio = (u128::from(ms) * (bar_w as u128)) / u128::from(max_ms);
        let cells = usize::try_from(ratio).unwrap_or(bar_w);
        let filled = if ms > 0 { cells.max(1) } else { 0 }.min(bar_w);
        let color = match step.status {
          EntryStatus::Failed => CLR_FAIL,
          EntryStatus::Running => CLR_RUN,
          _ => CLR_ACCENT,
        };
        (filled, color)
      },
      None => (0, CLR_RUN),
    };

    spans.push(Span::raw(" "));
    spans.push(Span::styled("\u{2588}".repeat(filled), Style::default().fg(bar_color)));
    spans.push(Span::styled(
      "\u{2591}".repeat(bar_w.saturating_sub(filled)),
      Style::default().fg(CLR_DIM),
    ));
    spans.push(Span::styled(format!(" {dur_label}"), Style::default().fg(CLR_DIM)));
    lines.push(Line::from(spans));

    if let Some(ref err) = step.error {
      for err_line in err.lines() {
        lines.push(Line::from(vec![
          Span::raw(format!(" {indent}  ")),
          Span::styled(err_line.to_string(), Style::default().fg(CLR_FAIL)),
        ]));
      }
    }
  }

  lines
}

fn build_error_diff_lines(entry: &TestEntry) -> Vec<Line<'static>> {
  if entry.error.is_none() && entry.diff.is_none() && entry.stack.is_none() {
    let msg = if entry.status == EntryStatus::Passed {
      Line::from(vec![
        Span::raw(" "),
        Span::styled(format!("{ICON_PASS} "), Style::default().fg(CLR_PASS)),
        Span::styled("No errors for this test.", Style::default().fg(CLR_DIM)),
      ])
    } else {
      Line::styled(" No error details recorded.", Style::default().fg(CLR_DIM))
    };
    return vec![msg];
  }

  let mut lines = Vec::new();

  if let Some(ref err) = entry.error {
    lines.push(Line::from(vec![Span::styled(
      " Error",
      Style::default().fg(CLR_FAIL).add_modifier(Modifier::BOLD),
    )]));
    for l in err.lines() {
      lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(l.to_string(), Style::default().fg(CLR_FAIL)),
      ]));
    }
    lines.push(Line::raw(""));
  }

  if let Some(ref diff) = entry.diff {
    lines.push(Line::from(vec![Span::styled(
      " Diff",
      Style::default().fg(CLR_CYAN).add_modifier(Modifier::BOLD),
    )]));
    for l in diff.lines() {
      let style = if l.starts_with("@@") {
        Style::default().fg(CLR_CYAN).add_modifier(Modifier::BOLD)
      } else if l.starts_with("+++") || l.starts_with("---") {
        Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD)
      } else if l.starts_with('+') {
        Style::default().fg(CLR_PASS)
      } else if l.starts_with('-') {
        Style::default().fg(CLR_FAIL)
      } else {
        Style::default().fg(CLR_DIM)
      };
      lines.push(Line::from(vec![Span::raw("  "), Span::styled(l.to_string(), style)]));
    }
    lines.push(Line::raw(""));
  }

  if let Some(ref stack) = entry.stack {
    lines.push(Line::from(vec![Span::styled(
      " Stack Trace",
      Style::default().fg(CLR_FLAKY).add_modifier(Modifier::BOLD),
    )]));
    for l in stack.lines() {
      lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(l.to_string(), Style::default().fg(CLR_DIM)),
      ]));
    }
  }

  lines
}

fn build_output_lines(entry: &TestEntry) -> Vec<Line<'static>> {
  if entry.stdout.is_empty() && entry.stderr.is_empty() {
    return vec![Line::styled(
      " No stdout or stderr captured for this test.",
      Style::default().fg(CLR_DIM),
    )];
  }

  let mut lines = Vec::new();
  if !entry.stdout.is_empty() {
    lines.push(Line::styled(
      " stdout",
      Style::default().fg(CLR_CYAN).add_modifier(Modifier::BOLD),
    ));
    for l in entry.stdout.lines() {
      lines.push(Line::from(vec![Span::raw("  "), Span::raw(l.to_string())]));
    }
    lines.push(Line::raw(""));
  }

  if !entry.stderr.is_empty() {
    lines.push(Line::styled(
      " stderr",
      Style::default().fg(CLR_FAIL).add_modifier(Modifier::BOLD),
    ));
    for l in entry.stderr.lines() {
      lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(l.to_string(), Style::default().fg(CLR_FLAKY)),
      ]));
    }
  }

  lines
}

fn build_attachments_lines(entry: &TestEntry) -> Vec<Line<'static>> {
  if entry.attachments.is_empty() {
    return vec![Line::styled(
      " No attachments recorded for this test.",
      Style::default().fg(CLR_DIM),
    )];
  }

  let mut lines = Vec::new();
  for (idx, att) in entry.attachments.iter().enumerate() {
    lines.push(Line::from(vec![
      Span::styled(format!(" {}. ", idx + 1), Style::default().fg(CLR_ACCENT)),
      Span::styled(att.name.clone(), Style::default().add_modifier(Modifier::BOLD)),
      Span::styled(format!("  [{}]", att.content_type), Style::default().fg(CLR_DIM)),
    ]));

    if let Some(ref path) = att.path {
      lines.push(Line::from(vec![
        Span::raw("    "),
        Span::styled(path.clone(), Style::default().fg(CLR_CYAN)),
      ]));
      let is_trace = att.name.to_lowercase().contains("trace")
        || att.content_type == "application/zip"
        || std::path::Path::new(path)
          .extension()
          .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
      if is_trace {
        lines.push(Line::from(vec![
          Span::raw("    "),
          Span::styled("View: ", Style::default().fg(CLR_DIM)),
          Span::styled(
            format!("ferridriver trace view {path}"),
            Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
          ),
        ]));
      }
    } else {
      lines.push(Line::from(vec![
        Span::raw("    "),
        Span::styled("(inline attachment bytes)", Style::default().fg(CLR_DIM)),
      ]));
    }
    lines.push(Line::raw(""));
  }

  lines
}

fn build_footer_status_line(state: &TuiState, width: usize) -> Line<'static> {
  if let Some(entry) = state.selected_entry() {
    let loc = match (entry.file.is_empty(), entry.line) {
      (true, _) => entry.id.clone(),
      (false, Some(line)) => format!("{}:{line}", entry.file),
      (false, None) => entry.file.clone(),
    };
    let label = format!(" Selected: {}", truncate_str(&loc, width.saturating_sub(14)));
    Line::from(vec![Span::styled(label, Style::default().fg(CLR_DIM))])
  } else {
    Line::from(vec![Span::styled(
      " Watching for changes...",
      Style::default().fg(CLR_DIM),
    )])
  }
}

fn build_hints_line(is_running: bool, has_filter: bool, narrow: bool, width: usize) -> Line<'static> {
  let pairs: Vec<(&'static str, &'static str)> = if is_running {
    vec![
      ("\u{2191}\u{2193}/jk", "select"),
      ("J/K", "scroll"),
      ("1-4", "tabs"),
      ("w", "inspector"),
      ("?", "help"),
      ("q", "cancel"),
    ]
  } else {
    let mut items = vec![
      ("Enter", "run"),
      ("a", "all"),
      ("f", "failed"),
      ("r", "rerun"),
      ("/", "filter"),
      ("v", "status"),
      ("s", "sort"),
      ("n/N", "fail"),
    ];
    if has_filter {
      items.push(("c", "clear"));
    }
    if narrow {
      items.push(("Tab/w", "inspector"));
    } else {
      items.push(("Tab/1-4", "tabs"));
      items.push(("w", "pane"));
    }
    items.push(("?", "help"));
    items.push(("q", "quit"));
    items
  };

  let mut spans = vec![Span::raw(" ")];
  let mut used = 1usize;
  for (key, desc) in pairs {
    let seg_len = key.chars().count() + 1 + desc.chars().count() + 2;
    if used + seg_len > width {
      break;
    }
    spans.push(Span::styled(
      key,
      Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
    ));
    spans.push(Span::styled(format!(" {desc}  "), Style::default().fg(CLR_DIM)));
    used += seg_len;
  }
  Line::from(spans)
}

fn draw_help_modal(frame: &mut Frame<'_>, area: Rect) {
  let modal_w = area.width.saturating_sub(4).clamp(10, 68).min(area.width);
  let modal_h = area.height.saturating_sub(2).clamp(6, 22).min(area.height);
  let x = area.x + (area.width.saturating_sub(modal_w)) / 2;
  let y = area.y + (area.height.saturating_sub(modal_h)) / 2;
  let rect = Rect::new(x, y, modal_w, modal_h);

  frame.render_widget(Clear, rect);

  let block = Block::default()
    .borders(Borders::ALL)
    .border_type(BorderType::Rounded)
    .title(" Keyboard Shortcuts ")
    .border_style(Style::default().fg(CLR_ACCENT));

  let rows = [
    ("Navigation", ""),
    ("  Up / Down, j / k", "Move test selection"),
    ("  J / K, PgUp / PgDn", "Scroll inspector pane"),
    ("  n / N", "Jump to next / previous failed test"),
    ("Inspector", ""),
    ("  1 / 2 / 3 / 4", "Steps / Error & Diff / Output / Attachments"),
    ("  Tab", "Next inspector tab (narrow: toggle pane)"),
    ("  w", "Toggle inspector pane visibility"),
    ("Filter & Sort", ""),
    ("  v", "Cycle status filter (All/Fail/Pass/Flaky/Skip)"),
    ("  s", "Cycle sort (Order/Slowest/Failed/Name)"),
    ("  / or p", "Inline name/regex filter"),
    ("  c", "Clear active filter and status chip"),
    ("Execution", ""),
    ("  Enter", "Run selected test (or rerun filter)"),
    ("  a / f / r", "Run all / failed / rerun current filter"),
    ("  ? / q / Ctrl+C", "Toggle help / cancel run or quit"),
  ];

  let lines: Vec<Line<'static>> = rows
    .iter()
    .map(|(k, desc)| {
      if desc.is_empty() {
        Line::styled(
          format!(" {k}"),
          Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
        )
      } else {
        Line::from(vec![
          Span::styled(
            format!("{k:<22}"),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
          ),
          Span::raw((*desc).to_string()),
        ])
      }
    })
    .collect();

  let paragraph = Paragraph::new(lines).block(block).wrap(Wrap { trim: false });
  frame.render_widget(paragraph, rect);
}

fn format_duration_short(duration: Duration) -> String {
  let ms = duration.as_millis();
  if ms < 1_000 {
    format!("{ms}ms")
  } else {
    format!("{:.2}s", duration.as_secs_f64())
  }
}

fn format_ms_tabular(ms: u64) -> String {
  if ms < 1_000 {
    format!("{ms:>4}ms")
  } else {
    let secs = f64::from(u32::try_from(ms).unwrap_or(u32::MAX)) / 1_000.0;
    format!("{secs:>5.2}s")
  }
}

fn truncate_str(s: &str, max_len: usize) -> String {
  if max_len == 0 {
    return String::new();
  }
  if s.chars().nth(max_len).is_none() {
    s.to_string()
  } else if max_len == 1 {
    "\u{2026}".to_string()
  } else {
    let mut out: String = s.chars().take(max_len.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use ratatui::backend::TestBackend;

  fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
  }

  fn ctrl_c() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
  }

  fn render_to_string(state: &mut TuiState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("create test terminal");
    terminal.draw(|frame| state.draw(frame)).expect("draw frame");
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..height {
      for x in 0..width {
        out.push_str(buf[(x, y)].symbol());
      }
      out.push('\n');
    }
    out
  }

  fn sample_passed_entry() -> TestEntry {
    TestEntry {
      id: "tests/auth.spec.ts > auth > logs in successfully".into(),
      name: "auth > logs in successfully".into(),
      file: "tests/auth.spec.ts".into(),
      line: Some(14),
      suite: Some("auth".into()),
      project: Some("chromium".into()),
      tags: vec!["smoke".into(), "auth".into()],
      attempt: 1,
      status: EntryStatus::Passed,
      duration: Some(Duration::from_millis(240)),
      steps: vec![
        StepEntry {
          step_id: Some("s1".into()),
          parent_step_id: None,
          title: "Open login page".into(),
          subtitle: Some("/login".into()),
          status: EntryStatus::Passed,
          duration_ms: Some(120),
          error: None,
          depth: 0,
        },
        StepEntry {
          step_id: Some("s2".into()),
          parent_step_id: Some("s1".into()),
          title: "Submit credentials".into(),
          subtitle: None,
          status: EntryStatus::Passed,
          duration_ms: Some(80),
          error: None,
          depth: 1,
        },
      ],
      error: None,
      stack: None,
      diff: None,
      stdout: "logged in user=alice\n".into(),
      stderr: String::new(),
      attachments: vec![TuiAttachment {
        name: "trace".into(),
        content_type: "application/zip".into(),
        path: Some("test-results/auth-login/trace.zip".into()),
      }],
    }
  }

  fn sample_failed_entry() -> TestEntry {
    TestEntry {
      id: "tests/checkout.spec.ts > checkout > charges card".into(),
      name: "checkout > charges card".into(),
      file: "tests/checkout.spec.ts".into(),
      line: Some(42),
      suite: Some("checkout".into()),
      project: Some("firefox".into()),
      tags: vec!["payments".into()],
      attempt: 2,
      status: EntryStatus::Failed,
      duration: Some(Duration::from_millis(1_450)),
      steps: vec![StepEntry {
        step_id: Some("f1".into()),
        parent_step_id: None,
        title: "Verify receipt total".into(),
        subtitle: Some("expect(locator).toHaveText".into()),
        status: EntryStatus::Failed,
        duration_ms: Some(1_100),
        error: Some("Timed out waiting for '$42.00'".into()),
        depth: 0,
      }],
      error: Some("Expected receipt total to equal $42.00".into()),
      stack: Some("    at tests/checkout.spec.ts:42:5\n    at runner.rs:120".into()),
      diff: Some("@@ -1,2 +1,2 @@\n-Expected: $42.00\n+Received: $40.00".into()),
      stdout: "starting checkout\n".into(),
      stderr: "payment gateway warning\n".into(),
      attachments: vec![
        TuiAttachment {
          name: "screenshot".into(),
          content_type: "image/png".into(),
          path: Some("test-results/checkout/failure.png".into()),
        },
        TuiAttachment {
          name: "trace".into(),
          content_type: "application/zip".into(),
          path: Some("test-results/checkout/trace.zip".into()),
        },
      ],
    }
  }

  fn sample_state_with_results() -> TuiState {
    let mut state = TuiState::new();
    let mut flaky = sample_passed_entry();
    flaky.id = "tests/search.spec.ts > search > debounce".into();
    flaky.name = "search > debounce".into();
    flaky.status = EntryStatus::Flaky;
    flaky.attempt = 2;
    flaky.duration = Some(Duration::from_millis(620));

    let mut skipped = sample_passed_entry();
    skipped.id = "tests/legacy.spec.ts > legacy > old flow".into();
    skipped.name = "legacy > old flow".into();
    skipped.status = EntryStatus::Skipped;
    skipped.duration = Some(Duration::from_millis(0));

    state.entries = vec![sample_passed_entry(), sample_failed_entry(), flaky, skipped];
    state.total_tests = 4;
    state.num_workers = 4;
    state.status = WatchStatus::Done {
      passed: 1,
      failed: 1,
      skipped: 1,
      flaky: 1,
      duration: Duration::from_millis(2_310),
    };
    state
  }

  #[test]
  fn empty_idle_render_shows_brand_and_watch_badge() {
    let mut state = TuiState::new();
    let rendered = render_to_string(&mut state, 140, 40);
    assert!(rendered.contains("ferridriver"));
    assert!(rendered.contains("WATCH TUI"));
    assert!(rendered.contains("WATCH"));
    assert!(rendered.contains("Watching for changes"));
    assert!(rendered.contains("Tests (0/0)"));
    assert!(rendered.contains("Inspector"));
  }

  #[test]
  fn running_render_animates_spinner_and_shows_progress_bar() {
    let mut state = TuiState::new();
    state.handle_message(TuiMessage::RunStarted {
      total: 3,
      workers: 2,
      names: Vec::new(),
    });
    state.handle_message(TuiMessage::TestStarted {
      id: "a.spec.ts > first".into(),
      name: "first".into(),
      file: "a.spec.ts".into(),
      line: Some(10),
      suite: None,
      project: Some("chromium".into()),
      attempt: 1,
    });
    state.handle_message(TuiMessage::TestFinished {
      id: "a.spec.ts > first".into(),
      name: "first".into(),
      file: "a.spec.ts".into(),
      line: Some(10),
      suite: None,
      project: Some("chromium".into()),
      tags: vec![],
      attempt: 1,
      status: EntryStatus::Passed,
      duration: Duration::from_millis(50),
      steps: vec![],
      error: None,
      stack: None,
      diff: None,
      stdout: String::new(),
      stderr: String::new(),
      attachments: vec![],
    });
    state.handle_message(TuiMessage::TestStarted {
      id: "a.spec.ts > second".into(),
      name: "second".into(),
      file: "a.spec.ts".into(),
      line: Some(20),
      suite: None,
      project: Some("chromium".into()),
      attempt: 1,
    });

    let first_spinner = state.spinner_glyph();
    let frame1 = render_to_string(&mut state, 140, 40);
    assert!(frame1.contains("RUNNING"));
    assert!(frame1.contains(first_spinner));
    assert!(frame1.contains("(1/3)"));

    state.tick();
    let second_spinner = state.spinner_glyph();
    assert_ne!(first_spinner, second_spinner);
    let frame2 = render_to_string(&mut state, 140, 40);
    assert!(frame2.contains(second_spinner));

    // Pressing q while running cancels rather than quitting.
    assert_eq!(state.handle_key(key(KeyCode::Char('q'))), KeyAction::CancelRun);
    assert_eq!(state.handle_key(ctrl_c()), KeyAction::CancelRun);
  }

  #[test]
  fn inspector_renders_all_tabs_and_auto_selects_error_for_failed_test() {
    let mut state = sample_state_with_results();

    // First entry is passed -> auto-selects Steps tab.
    assert_eq!(state.effective_inspector_tab(), InspectorTab::Steps);
    let steps_screen = render_to_string(&mut state, 140, 40);
    assert!(steps_screen.contains("Open login page"));
    assert!(steps_screen.contains("/login"));
    assert!(steps_screen.contains("Submit credentials"));

    // Move to second entry (failed) -> auto-selects Error & Diff tab.
    assert_eq!(state.handle_key(key(KeyCode::Char('j'))), KeyAction::Redraw);
    assert_eq!(state.effective_inspector_tab(), InspectorTab::ErrorDiff);
    let err_screen = render_to_string(&mut state, 140, 40);
    assert!(err_screen.contains("Expected receipt total to equal $42.00"));
    assert!(err_screen.contains("@@ -1,2 +1,2 @@"));
    assert!(err_screen.contains("-Expected: $42.00"));
    assert!(err_screen.contains("+Received: $40.00"));
    assert!(err_screen.contains("Stack Trace"));
    assert!(err_screen.contains("attempt #2"));

    // Manually pick Output tab ('3') -> stays on Output even when moving selection.
    assert_eq!(state.handle_key(key(KeyCode::Char('3'))), KeyAction::Redraw);
    assert_eq!(state.effective_inspector_tab(), InspectorTab::Output);
    let out_screen = render_to_string(&mut state, 140, 40);
    assert!(out_screen.contains("stdout"));
    assert!(out_screen.contains("starting checkout"));
    assert!(out_screen.contains("stderr"));
    assert!(out_screen.contains("payment gateway warning"));

    // Attachments tab ('4') shows paths and trace viewer hint.
    assert_eq!(state.handle_key(key(KeyCode::Char('4'))), KeyAction::Redraw);
    let att_screen = render_to_string(&mut state, 140, 40);
    assert!(att_screen.contains("screenshot"));
    assert!(att_screen.contains("image/png"));
    assert!(att_screen.contains("ferridriver trace view test-results/checkout/trace.zip"));

    // Manual tab preference is preserved when navigating back to passed test.
    assert_eq!(state.handle_key(key(KeyCode::Char('k'))), KeyAction::Redraw);
    assert_eq!(state.effective_inspector_tab(), InspectorTab::Attachments);
  }

  #[test]
  fn status_filtering_sorting_and_failure_navigation_work() {
    let mut state = sample_state_with_results();

    // Filter cycling with 'v': All -> Failed -> Passed -> Flaky -> Skipped -> All.
    assert_eq!(state.visible_indices().len(), 4);
    state.handle_key(key(KeyCode::Char('v')));
    assert_eq!(state.status_filter, StatusFilter::Failed);
    assert_eq!(state.visible_indices().len(), 1);
    assert_eq!(state.selected_entry().map(|e| e.status), Some(EntryStatus::Failed));

    state.handle_key(key(KeyCode::Char('v')));
    assert_eq!(state.status_filter, StatusFilter::Passed);
    assert_eq!(state.visible_indices().len(), 1);

    // Clear status chip with 'c'.
    assert_eq!(state.handle_key(key(KeyCode::Char('c'))), KeyAction::Redraw);
    assert_eq!(state.status_filter, StatusFilter::All);
    assert_eq!(state.visible_indices().len(), 4);

    // Sort cycling with 's': RunOrder -> Slowest -> FailedFirst -> Name.
    state.handle_key(key(KeyCode::Char('s')));
    assert_eq!(state.sort_order, SortOrder::Slowest);
    let slowest = state.visible_indices();
    assert_eq!(state.entries[slowest[0]].name, "checkout > charges card");

    state.handle_key(key(KeyCode::Char('s')));
    assert_eq!(state.sort_order, SortOrder::FailedFirst);
    let failed_first = state.visible_indices();
    assert_eq!(state.entries[failed_first[0]].status, EntryStatus::Failed);

    state.handle_key(key(KeyCode::Char('s')));
    assert_eq!(state.sort_order, SortOrder::Name);
    let by_name = state.visible_indices();
    assert_eq!(state.entries[by_name[0]].name, "auth > logs in successfully");

    // Reset to RunOrder and test n/N failure jumping.
    state.handle_key(key(KeyCode::Char('s')));
    assert_eq!(state.sort_order, SortOrder::RunOrder);
    let mut second_fail = sample_failed_entry();
    second_fail.id = "tests/z.spec.ts > z > fails last".into();
    second_fail.name = "z > fails last".into();
    state.entries.push(second_fail);
    state.selected_index = 0;

    state.handle_key(key(KeyCode::Char('n')));
    assert_eq!(
      state.selected_entry().map(|e| e.name.as_str()),
      Some("checkout > charges card")
    );
    state.handle_key(key(KeyCode::Char('n')));
    assert_eq!(state.selected_entry().map(|e| e.name.as_str()), Some("z > fails last"));
    // Wraps back to first failure.
    state.handle_key(key(KeyCode::Char('n')));
    assert_eq!(
      state.selected_entry().map(|e| e.name.as_str()),
      Some("checkout > charges card")
    );
    // Previous failure wraps backwards.
    state.handle_key(key(KeyCode::Char('N')));
    assert_eq!(state.selected_entry().map(|e| e.name.as_str()), Some("z > fails last"));
  }

  #[test]
  fn single_test_run_filter_input_and_help_modal_work() {
    let mut state = sample_state_with_results();

    // Enter runs the currently selected test by its execution key.
    assert_eq!(
      state.handle_key(key(KeyCode::Enter)),
      KeyAction::Command(WatchCommand::RunTest(
        "tests/auth.spec.ts > auth > logs in successfully".into()
      ))
    );

    // Inline filter input with '/'.
    assert_eq!(state.handle_key(key(KeyCode::Char('/'))), KeyAction::Redraw);
    state.handle_key(key(KeyCode::Char('c')));
    state.handle_key(key(KeyCode::Char('h')));
    state.handle_key(key(KeyCode::Char('e')));
    let typing_screen = render_to_string(&mut state, 140, 40);
    assert!(typing_screen.contains("/ Filter: che"));
    assert_eq!(
      state.handle_key(key(KeyCode::Enter)),
      KeyAction::Command(WatchCommand::FilterByName("che".into()))
    );
    assert_eq!(state.active_filter.as_deref(), Some("che"));

    // Clearing active filter emits RunAll.
    assert_eq!(
      state.handle_key(key(KeyCode::Char('c'))),
      KeyAction::Command(WatchCommand::RunAll)
    );
    assert!(state.active_filter.is_none());

    // Help modal '?' renders centered overlay and closes with Esc or q without quitting.
    assert_eq!(state.handle_key(key(KeyCode::Char('?'))), KeyAction::Redraw);
    assert!(state.show_help);
    let help_screen = render_to_string(&mut state, 140, 40);
    assert!(help_screen.contains("Keyboard Shortcuts"));
    assert!(help_screen.contains("Move test selection"));
    assert_eq!(state.handle_key(key(KeyCode::Char('q'))), KeyAction::Redraw);
    assert!(!state.show_help);

    // Now 'q' quits cleanly when idle.
    assert_eq!(
      state.handle_key(key(KeyCode::Char('q'))),
      KeyAction::Command(WatchCommand::Quit)
    );
  }

  #[test]
  fn narrow_terminal_60x18_renders_and_toggles_inspector_without_panic() {
    let mut state = sample_state_with_results();

    // Narrow render defaults to full-width Tests List.
    let list_screen = render_to_string(&mut state, 60, 18);
    assert!(list_screen.contains("ferridriver"));
    assert!(list_screen.contains("Tests (4/4)"));
    assert!(!list_screen.contains("Inspector"));

    // Pressing Tab or 'w' in narrow mode toggles full-width Inspector.
    assert_eq!(state.handle_key(key(KeyCode::Tab)), KeyAction::Redraw);
    assert_eq!(state.active_pane, ActivePane::Inspector);
    let inspector_screen = render_to_string(&mut state, 60, 18);
    assert!(inspector_screen.contains("Inspector"));
    assert!(inspector_screen.contains("Open login page"));

    // Help modal also fits safely at 60x18.
    state.handle_key(key(KeyCode::Char('?')));
    let modal_screen = render_to_string(&mut state, 60, 18);
    assert!(modal_screen.contains("Keyboard Shortcuts"));
    state.handle_key(key(KeyCode::Esc));

    // Toggle back to Tests List with 'w'.
    state.handle_key(key(KeyCode::Char('w')));
    assert_eq!(state.active_pane, ActivePane::Tests);
    let back_to_list = render_to_string(&mut state, 60, 18);
    assert!(back_to_list.contains("Tests (4/4)"));

    // Even ultra-tiny terminal sizes never panic.
    let _ = render_to_string(&mut state, 20, 8);
    let _ = render_to_string(&mut state, 8, 4);
  }

  #[test]
  fn pass_rate_and_ascii_ci_helpers_handle_edge_cases() {
    assert_eq!(pass_rate_percent(StatusCounts::default()), None);
    assert_eq!(
      pass_rate_percent(StatusCounts {
        total: 5,
        skipped: 5,
        ..StatusCounts::default()
      }),
      None
    );
    assert_eq!(
      pass_rate_percent(StatusCounts {
        total: 1000,
        passed: 850,
        failed: 150,
        ..StatusCounts::default()
      }),
      Some(85)
    );
    assert_eq!(
      pass_rate_percent(StatusCounts {
        total: 1000,
        passed: 999,
        failed: 1,
        ..StatusCounts::default()
      }),
      Some(99)
    );
    assert_eq!(
      pass_rate_percent(StatusCounts {
        total: 10,
        passed: 10,
        ..StatusCounts::default()
      }),
      Some(100)
    );

    assert_eq!(cmp_ascii_ci("Alpha", "alpha"), Ordering::Equal);
    assert_eq!(cmp_ascii_ci("alpha", "Beta"), Ordering::Less);
    assert_eq!(cmp_ascii_ci("Zebra", "beta"), Ordering::Greater);

    // Multi-project O(1) lookup disambiguates identical ids by project.
    let mut state = TuiState::new();
    let mut chromium_entry = sample_passed_entry();
    chromium_entry.status = EntryStatus::Pending;
    chromium_entry.stdout.clear();
    let mut firefox_entry = chromium_entry.clone();
    firefox_entry.project = Some("firefox".into());
    state.handle_message(TuiMessage::RunStarted {
      total: 2,
      workers: 2,
      names: vec![chromium_entry, firefox_entry],
    });
    state.handle_message(TuiMessage::TestOutput {
      id: "tests/auth.spec.ts > auth > logs in successfully".into(),
      project: Some("firefox".into()),
      stderr: false,
      text: "firefox-only output\n".into(),
    });
    assert_eq!(state.entries[0].stdout, "");
    assert_eq!(state.entries[1].stdout, "firefox-only output\n");
  }

  fn feed_scale_test_lifecycle(state: &mut TuiState, i: usize, failed: bool) {
    let id = format!("spec_{:04}.ts > test_{:04}", i / 10, i);
    let project = Some(if i.is_multiple_of(2) { "chromium" } else { "firefox" }.to_string());
    let prefix = if i.is_multiple_of(3) { "SuiteA" } else { "suiteb" };
    let name = format!("{prefix} > test_{i:04}");
    let file = format!("spec_{:04}.ts", i / 10);
    let line = Some(u32::try_from(i + 1).expect("line fits u32"));
    let status = if failed {
      EntryStatus::Failed
    } else {
      EntryStatus::Passed
    };
    let dur_ms = u64::try_from(i + 1).expect("duration fits u64");

    state.handle_message_deferred(TuiMessage::TestStarted {
      id: id.clone(),
      name: name.clone(),
      file: file.clone(),
      line,
      suite: Some(prefix.into()),
      project: project.clone(),
      attempt: 1,
    });
    state.handle_message_deferred(TuiMessage::StepUpdate {
      test_id: id.clone(),
      project: project.clone(),
      step_id: Some("root".into()),
      parent_step_id: None,
      step_title: "Navigate".into(),
      subtitle: Some("/home".into()),
      status: EntryStatus::Running,
      duration_ms: None,
      error: None,
    });
    state.handle_message_deferred(TuiMessage::StepUpdate {
      test_id: id.clone(),
      project: project.clone(),
      step_id: Some("root".into()),
      parent_step_id: None,
      step_title: "Navigate".into(),
      subtitle: Some("/home".into()),
      status,
      duration_ms: Some(dur_ms),
      error: failed.then(|| format!("boom #{i}")),
    });
    // Exercise id-only fallback lookup (project: None) on TestOutput.
    state.handle_message_deferred(TuiMessage::TestOutput {
      id: id.clone(),
      project: None,
      stderr: failed,
      text: format!("log line {i}\n"),
    });
    state.handle_message_deferred(TuiMessage::TestFinished {
      id,
      name,
      file,
      line,
      suite: Some(prefix.into()),
      project,
      tags: vec!["scale".into()],
      attempt: 1,
      status,
      duration: Duration::from_millis(dur_ms),
      steps: Vec::new(),
      error: failed.then(|| format!("assertion failed #{i}")),
      stack: None,
      diff: None,
      stdout: String::new(),
      stderr: String::new(),
      attachments: Vec::new(),
    });
  }

  fn build_scale_state(total: usize, failed_count: usize) -> TuiState {
    let mut state = TuiState::new();
    let initial_entries: Vec<TestEntry> = (0..total)
      .map(|i| {
        let project = if i.is_multiple_of(2) { "chromium" } else { "firefox" };
        // Mix case so SortOrder::Name exercises zero-allocation ASCII case-insensitive comparison.
        let prefix = if i.is_multiple_of(3) { "SuiteA" } else { "suiteb" };
        TestEntry {
          id: format!("spec_{:04}.ts > test_{:04}", i / 10, i),
          name: format!("{prefix} > test_{i:04}"),
          file: format!("spec_{:04}.ts", i / 10),
          line: Some(u32::try_from(i + 1).expect("line fits u32")),
          suite: Some(prefix.into()),
          project: Some(project.into()),
          tags: vec!["scale".into()],
          attempt: 1,
          status: EntryStatus::Pending,
          duration: None,
          steps: Vec::new(),
          error: None,
          stack: None,
          diff: None,
          stdout: String::new(),
          stderr: String::new(),
          attachments: Vec::new(),
        }
      })
      .collect();

    state.handle_message(TuiMessage::RunStarted {
      total,
      workers: 8,
      names: initial_entries,
    });
    for i in 0..total {
      feed_scale_test_lifecycle(&mut state, i, i < failed_count);
    }
    state.handle_message_deferred(TuiMessage::RunFinished {
      passed: total - failed_count,
      failed: failed_count,
      skipped: 0,
      flaky: 0,
      duration: Duration::from_millis(4_200),
    });
    state.finish_message_batch();
    state
  }

  #[test]
  fn scale_1000_tests_updates_sorting_and_rendering_work() {
    const TOTAL: usize = 1_000;
    const FAILED_COUNT: usize = 150;

    let mut state = build_scale_state(TOTAL, FAILED_COUNT);

    let counts = state.counts();
    assert_eq!(counts.total, TOTAL);
    assert_eq!(counts.passed, TOTAL - FAILED_COUNT);
    assert_eq!(counts.failed, FAILED_COUNT);
    assert_eq!(state.entries[0].steps.len(), 1);
    assert_eq!(state.entries[0].stderr, "log line 0\n");
    assert_eq!(state.entries[TOTAL - 1].stdout, format!("log line {}\n", TOTAL - 1));

    // Default render shows 85% pass-rate badge and full 1000/1000 completion.
    let screen = render_to_string(&mut state, 140, 40);
    assert!(screen.contains("85%"));
    assert!(screen.contains("Tests (1000/1000)"));
    assert!(screen.contains("100% (1000/1000)"));

    // SortOrder::Slowest puts highest duration (test_0999 = 1000ms) first.
    state.handle_key(key(KeyCode::Char('s')));
    assert_eq!(state.sort_order, SortOrder::Slowest);
    let slowest = state.visible_indices();
    assert_eq!(slowest.len(), TOTAL);
    assert_eq!(slowest[0], TOTAL - 1);
    assert_eq!(slowest[TOTAL - 1], 0);
    let _ = render_to_string(&mut state, 140, 40);

    // SortOrder::FailedFirst puts all 150 failed entries first.
    state.handle_key(key(KeyCode::Char('s')));
    assert_eq!(state.sort_order, SortOrder::FailedFirst);
    let failed_first = state.visible_indices();
    assert_eq!(failed_first.len(), TOTAL);
    assert!(
      failed_first[..FAILED_COUNT]
        .iter()
        .all(|&idx| state.entries[idx].status == EntryStatus::Failed)
    );
    assert!(
      failed_first[FAILED_COUNT..]
        .iter()
        .all(|&idx| state.entries[idx].status == EntryStatus::Passed)
    );
    let _ = render_to_string(&mut state, 140, 40);

    // SortOrder::Name uses ASCII case-insensitive order ("SuiteA > test_0000" before "suiteb > test_0001").
    state.handle_key(key(KeyCode::Char('s')));
    assert_eq!(state.sort_order, SortOrder::Name);
    let by_name = state.visible_indices();
    assert_eq!(by_name.len(), TOTAL);
    assert_eq!(state.entries[by_name[0]].name, "SuiteA > test_0000");
    assert_eq!(state.entries[by_name[TOTAL - 1]].name, "suiteb > test_0998");
    let _ = render_to_string(&mut state, 140, 40);

    // StatusFilter::Failed shows only the 150 failed tests.
    state.handle_key(key(KeyCode::Char('v')));
    assert_eq!(state.status_filter, StatusFilter::Failed);
    assert_eq!(state.visible_indices().len(), FAILED_COUNT);
    let filtered_screen = render_to_string(&mut state, 140, 40);
    assert!(filtered_screen.contains("Tests (150/1000)"));
  }
}
