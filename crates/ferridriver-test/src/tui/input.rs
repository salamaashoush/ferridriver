//! What a key does.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::draw::WIDE_BREAKPOINT;
use super::model::{ActivePane, EntryStatus, InspectorTab, KeyAction, StatusFilter};
use super::state::{FollowMode, TabSelectionMode, TuiState};
use crate::interactive::WatchCommand;

impl TuiState {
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
}
