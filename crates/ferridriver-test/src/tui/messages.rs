//! What a message from the run does to the state.

use std::time::Instant;

use super::model::{
  EntryStatus, FinishedPayload, StartedPayload, StepEntry, StepUpdatePayload, TestEntry, TuiMessage, WatchStatus,
};
use super::state::{FollowMode, TuiState};

impl TuiState {
  /// Apply an incoming `TuiMessage` from the reporter.
  pub fn handle_message(&mut self, msg: TuiMessage) {
    self.handle_message_inner(msg, true);
  }

  /// Apply an incoming `TuiMessage` as part of a drained batch, deferring
  /// selection synchronization until `finish_message_batch()`.
  pub(super) fn handle_message_deferred(&mut self, msg: TuiMessage) {
    self.handle_message_inner(msg, false);
  }

  pub(super) fn finish_message_batch(&mut self) {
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
}
