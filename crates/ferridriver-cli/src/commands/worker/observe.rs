//! Streams a job's console output and browser actions to the client.

use std::time::Duration;

use ferridriver::response::Secrets;
use ferridriver::trace::{ActionInfo, ActionObserver};
use ferridriver_script::{ConsoleEntry, ConsoleSink};
use tokio::sync::mpsc;

use super::wire::{WorkerEvent, WorkerEventPayload, WorkerFrame};

#[derive(Debug)]
pub(super) struct WorkerConsoleSink {
  pub(super) job_id: u64,
  pub(super) tx: mpsc::Sender<WorkerFrame>,
  pub(super) secrets: Secrets,
}

impl ConsoleSink for WorkerConsoleSink {
  fn emit(&self, entry: &ConsoleEntry) {
    let level = serde_json::to_value(entry.level)
      .ok()
      .and_then(|v| v.as_str().map(str::to_string))
      .unwrap_or_else(|| "log".to_string());
    let message = self.secrets.redact(&entry.message).into_owned();
    let _ = self.tx.try_send(WorkerFrame::Event(WorkerEvent {
      id: self.job_id,
      payload: WorkerEventPayload::Console {
        level,
        message,
        ts_ms: entry.ts_ms,
      },
    }));
  }
}

#[derive(Debug)]
pub(super) struct WorkerActionObserver {
  pub(super) job_id: u64,
  pub(super) tx: mpsc::Sender<WorkerFrame>,
  pub(super) secrets: Secrets,
}

impl ActionObserver for WorkerActionObserver {
  fn action_begin(&self, action: &ActionInfo) {
    let title = self.secrets.redact(&action.title).into_owned();
    let _ = self.tx.try_send(WorkerFrame::Event(WorkerEvent {
      id: self.job_id,
      payload: WorkerEventPayload::Action {
        phase: "begin".to_string(),
        title,
        duration_ms: None,
        error: None,
      },
    }));
  }

  fn action_end(&self, action: &ActionInfo, elapsed: Duration, error: Option<&str>) {
    let title = self.secrets.redact(&action.title).into_owned();
    let duration_ms = Some(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
    let error = error.map(|e| self.secrets.redact(e).into_owned());
    let _ = self.tx.try_send(WorkerFrame::Event(WorkerEvent {
      id: self.job_id,
      payload: WorkerEventPayload::Action {
        phase: "end".to_string(),
        title,
        duration_ms,
        error,
      },
    }));
  }

  fn action_log(&self, action: &ActionInfo, message: &str) {
    let title = self
      .secrets
      .redact(&format!("{}: {message}", action.title))
      .into_owned();
    let _ = self.tx.try_send(WorkerFrame::Event(WorkerEvent {
      id: self.job_id,
      payload: WorkerEventPayload::Action {
        phase: "log".to_string(),
        title,
        duration_ms: None,
        error: None,
      },
    }));
  }
}
