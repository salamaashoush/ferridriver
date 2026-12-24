//! What the workbench shows now: the tests, the filter, the order and the selection.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::time::{Duration, Instant};

use rustc_hash::FxHashMap;

use super::model::{
  ActivePane, EntryStatus, InspectorTab, SortOrder, StatusCounts, StatusFilter, TestEntry, WatchStatus, status_rank,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum FollowMode {
  #[default]
  Auto,
  Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum TabSelectionMode {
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

const SPINNER_FRAMES: &[&str] = &[
  "\u{280b}", "\u{2819}", "\u{2839}", "\u{2838}", "\u{283c}", "\u{2834}", "\u{2826}", "\u{2827}", "\u{2807}",
  "\u{280f}",
];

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
  pub(super) selected_id: Option<String>,
  pub list_scroll: usize,
  pub inspector_scroll: usize,
  pub(super) inspector_max_scroll: usize,
  pub spinner_tick: usize,
  pub(super) last_width: u16,
  pub(super) last_list_height: usize,
  pub(super) last_inspector_height: usize,
  pub(super) follow_mode: FollowMode,
  pub(super) tab_mode: TabSelectionMode,
  entry_by_key: FxHashMap<(String, Option<String>), usize>,
  entry_by_id: FxHashMap<String, usize>,
  pub(super) indexed_entries_len: usize,
  cache_dirty: Cell<bool>,
  cache_key: Cell<ViewCacheKey>,
  pub(super) visible_cache: RefCell<Vec<usize>>,
  counts_cache: Cell<StatusCounts>,
  pub(super) pending_follow_id: Option<String>,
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

  pub(super) fn invalidate_cache(&self) {
    self.cache_dirty.set(true);
  }

  pub(super) fn ensure_cache(&self) {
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

  pub(super) fn try_incremental_status_change(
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

  pub(super) fn selected_entry_idx(&self) -> Option<usize> {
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

  pub(super) fn rebuild_entry_indices(&mut self) {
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

  pub(super) fn index_entry(&mut self, idx: usize, id: &str, name: &str, project: Option<&str>) {
    self
      .entry_by_key
      .entry((id.to_owned(), project.map(str::to_owned)))
      .or_insert(idx);
    self.entry_by_id.entry(id.to_owned()).or_insert(idx);
    if name != id {
      self.entry_by_id.entry(name.to_owned()).or_insert(idx);
    }
  }

  pub(super) fn update_entry_index_on_change(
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

  pub(super) fn find_entry_idx(&mut self, id: &str, project: Option<&str>) -> Option<usize> {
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

  pub(super) fn find_entry_mut(&mut self, id: &str, project: Option<&str>) -> Option<&mut TestEntry> {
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

  pub(super) fn select_by_id(&mut self, id: &str) {
    if let Some(pos) = self.find_visible_pos_by_id(id) {
      self.selected_index = pos;
      self.selected_id = Some(id.to_string());
      self.ensure_selected_visible();
    } else {
      self.sync_selection();
    }
  }

  pub(super) fn sync_selection(&mut self) {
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

  pub(super) fn ensure_selected_visible(&mut self) {
    let height = self.last_list_height.max(1);
    if self.selected_index < self.list_scroll {
      self.list_scroll = self.selected_index;
    } else if self.selected_index >= self.list_scroll + height {
      self.list_scroll = self.selected_index.saturating_sub(height.saturating_sub(1));
    }
  }

  pub(super) fn move_selection(&mut self, delta: isize) {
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
}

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

pub(super) fn cmp_ascii_ci(a: &str, b: &str) -> Ordering {
  a.bytes()
    .map(|byte| byte.to_ascii_lowercase())
    .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()))
}
