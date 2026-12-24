//! Watch mode TUI: fullscreen Ratatui interactive Test Workbench.
//!
//! Renders a responsive master-detail split-pane dashboard with Tokyo Night-aligned
//! semantic colors, animated spinners, segmented multi-color progress bar,
//! live status filtering & sorting, a tabbed test inspector (Steps, Error & Diff,
//! Output, Attachments), and a keyboard shortcuts overlay.

mod draw;
mod input;
mod inspector;
mod messages;
mod model;
mod state;
mod theme;

use std::io;
use std::io::Stdout;
use std::time::Duration;

use crossterm::event::{Event, EventStream};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use futures::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;

use crate::interactive::WatchCommand;

pub use model::{
  ActivePane, DrainResult, EntryStatus, InspectorTab, KeyAction, SortOrder, StatusCounts, StatusFilter, StepEntry,
  TestEntry, TuiAttachment, TuiMessage, WatchStatus,
};
pub use state::TuiState;

const MAX_DRAIN_BATCH: usize = 256;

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

#[cfg(test)]
mod tests;
