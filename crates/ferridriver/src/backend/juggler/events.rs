//! What a page tells of, made into the events of the public API.

use std::sync::Arc;

use tokio::sync::RwLock;
use tokio::sync::mpsc::UnboundedReceiver;

use super::page::{JugglerPage, preview, remote_or_value};
use super::protocol::page::{DialogOpenedEvent, DialogOpenedType, FiredName, HandleDialog, UncaughtErrorEvent};
use super::protocol::runtime::{ConsoleEvent, ObjectSubtype, ScriptLocation};
use super::protocol::{JugglerEvent, page};
use crate::backend::FrameInfo;
use crate::console_message::{ConsoleArg, ConsoleCall, ConsoleMessage, ConsoleMessageLocation};
use crate::dialog::{DialogResponder, DialogResponse};
use crate::events::PageEvent;
use crate::state::DialogEvent;
use crate::web_error::ErrorDetails;

/// Where a page writes what it tells of.
#[derive(Default)]
pub struct Logs {
  pub console: Arc<RwLock<Vec<ConsoleMessage>>>,
  pub network: Arc<RwLock<Vec<crate::network::Request>>>,
  pub dialogs: Arc<RwLock<Vec<DialogEvent>>>,
}

fn location(at: &ScriptLocation) -> ConsoleMessageLocation {
  ConsoleMessageLocation {
    url: at.url.clone(),
    line_number: at.line_number,
    column_number: at.column_number,
  }
}

/// `TypeError: boom`, taken apart.
fn split_message(message: &str) -> (&str, &str) {
  match message.split_once(':') {
    Some((name, rest)) => (name, rest.strip_prefix(' ').unwrap_or(rest)),
    None => ("", message),
  }
}

/// The stack of an error as V8 writes it, from Firefox's
/// `function@address`.
fn stack(event: &UncaughtErrorEvent) -> String {
  let frames = event.stack.split('\n').filter(|line| !line.is_empty()).map(|line| {
    line.rsplit_once('@').map_or_else(
      || line.to_string(),
      |(function, address)| format!("    at {function} ({address})"),
    )
  });
  std::iter::once(event.message.clone())
    .chain(frames)
    .collect::<Vec<_>>()
    .join("\n")
}

impl JugglerPage {
  /// Follow the page's events until its session ends.
  pub(super) fn listen(&self, mut events: UnboundedReceiver<JugglerEvent>) {
    self.shared.register_emitter_bridges();
    let page = self.clone();
    // A callback may take its time, and may wait for what the page tells
    // next.
    let (calls, mut called) = tokio::sync::mpsc::unbounded_channel();
    let answering = self.clone();
    tokio::spawn(async move {
      while let Some(call) = called.recv().await {
        answering.binding_called(call).await;
      }
    });
    tokio::spawn(async move {
      while let Some(event) = events.recv().await {
        match event {
          JugglerEvent::PageBindingCalled(call) => {
            let _ = calls.send(call);
          },
          event => page.handle(event).await,
        }
      }
      page.dispose_local();
    });
  }

  /// Mark the page closed and say so, once.
  pub fn dispose_local(&self) {
    if !self.shared.closed.swap(true, std::sync::atomic::Ordering::AcqRel) {
      self.events.emit(PageEvent::Close);
    }
  }

  async fn handle(&self, event: JugglerEvent) {
    match event {
      JugglerEvent::PageFrameAttached(frame) => self.events.emit(PageEvent::FrameAttached(FrameInfo {
        frame_id: frame.frame_id,
        parent_frame_id: frame.parent_frame_id,
        name: String::new(),
        url: String::new(),
      })),
      JugglerEvent::PageFrameDetached(frame) => self.events.emit(PageEvent::FrameDetached {
        frame_id: frame.frame_id,
      }),
      JugglerEvent::PageNavigationCommitted(document) => self.events.emit(PageEvent::FrameNavigated(FrameInfo {
        parent_frame_id: self.parent_of(&document.frame_id),
        frame_id: document.frame_id,
        name: document.name,
        url: document.url,
      })),
      JugglerEvent::PageSameDocumentNavigation(moved) => {
        self.events.emit(PageEvent::FrameNavigatedWithinDocument(FrameInfo {
          parent_frame_id: self.parent_of(&moved.frame_id),
          frame_id: moved.frame_id,
          name: String::new(),
          url: moved.url,
        }));
      },
      JugglerEvent::PageEventFired(fired) if *fired.frame_id == *self.documents.main_frame() => {
        self.events.emit(match fired.name {
          FiredName::Load => PageEvent::Load,
          FiredName::DOMContentLoaded => PageEvent::DomContentLoaded,
        });
      },
      JugglerEvent::PageCrashed => self.events.emit(PageEvent::Crash),
      JugglerEvent::PageUncaughtError(error) => self.uncaught(&error),
      JugglerEvent::RuntimeConsole(message) => self.logged(message).await,
      JugglerEvent::PageDialogOpened(dialog) => self.dialog_opened(dialog).await,
      JugglerEvent::NetworkRequestWillBeSent(event) => self.request_will_be_sent(event).await,
      JugglerEvent::NetworkResponseReceived(event) => self.response_received(event).await,
      JugglerEvent::NetworkRequestFinished(event) => self.request_finished(event).await,
      JugglerEvent::NetworkRequestFailed(event) => self.request_failed(event).await,
      JugglerEvent::PageWebSocketCreated(event) => self.socket_created(event),
      JugglerEvent::PageWebSocketFrameSent(page::WebSocketFrameSentEvent {
        frame_id,
        wsid,
        opcode,
        data,
        ..
      }) => self.socket_frame(&frame_id, &wsid, opcode, data, true),
      JugglerEvent::PageWebSocketFrameReceived(page::WebSocketFrameReceivedEvent {
        frame_id,
        wsid,
        opcode,
        data,
        ..
      }) => self.socket_frame(&frame_id, &wsid, opcode, data, false),
      JugglerEvent::PageWebSocketClosed(event) => self.socket_closed(event),
      _ => {},
    }
  }

  fn uncaught(&self, event: &UncaughtErrorEvent) {
    let (name, message) = split_message(&event.message);
    crate::backend::shared_page::dispatch_page_error_event(
      &self.page_backref,
      &self.events,
      ErrorDetails::new(name, message, stack(event)),
      location(&event.location),
    );
  }

  async fn logged(&self, event: ConsoleEvent) {
    // A context that is gone took its page's handles with it.
    if !self.documents.is_current(&event.execution_context_id) {
      return;
    }
    let context: Arc<str> = event.execution_context_id.into();
    let args = event
      .args
      .iter()
      .map(|arg| ConsoleArg {
        backing: remote_or_value(&context, arg),
        is_node: arg.subtype == Some(ObjectSubtype::Node),
        preview: preview(arg),
      })
      .collect();
    let now = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap_or_default();
    let console = Arc::clone(&self.logs.load().console);
    crate::backend::shared_page::dispatch_console_event(
      &self.page_backref,
      &console,
      &self.events,
      None,
      ConsoleCall {
        // Firefox says `warn` for some messages of its own.
        kind: if event.r#type == "warn" {
          "warning".into()
        } else {
          event.r#type
        },
        explicit_text: None,
        args,
        location: location(&event.location),
        stack_trace: Vec::new(),
        timestamp: u64::try_from(now.as_millis()).unwrap_or(u64::MAX),
      },
    )
    .await;
  }

  async fn dialog_opened(&self, event: DialogOpenedEvent) {
    let kind = match event.r#type {
      DialogOpenedType::Alert => "alert",
      DialogOpenedType::Confirm => "confirm",
      DialogOpenedType::Prompt => "prompt",
      DialogOpenedType::Beforeunload => "beforeunload",
    };
    let (session, dialog): (_, Arc<str>) = (self.session.clone(), event.dialog_id.into());
    let responder: DialogResponder = Arc::new(move |response| {
      let (session, dialog) = (session.clone(), Arc::clone(&dialog));
      Box::pin(async move {
        let (accept, prompt_text) = match response {
          DialogResponse::Accept { prompt_text } => (true, prompt_text),
          DialogResponse::Dismiss => (false, None),
        };
        session
          .send(&HandleDialog {
            dialog_id: &dialog,
            accept,
            prompt_text: prompt_text.as_deref(),
          })
          .await?;
        Ok(())
      })
    });
    let dialogs = Arc::clone(&self.logs.load().dialogs);
    crate::backend::shared_page::dispatch_dialog_event(
      &self.page_backref,
      &self.dialog_manager,
      &dialogs,
      kind.to_string(),
      event.message,
      event.default_value.unwrap_or_default(),
      responder,
    )
    .await;
  }

  fn parent_of(&self, frame: &str) -> Option<String> {
    let frames = self
      .frame_cache
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    frames.parent_id(frame).map(|id| id.to_string())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_error_is_told_as_the_other_browsers_tell_it() {
    let event = UncaughtErrorEvent {
      frame_id: "f".into(),
      message: "TypeError: a: b".into(),
      stack: "run@https://example.com/a.js:1:2\n@https://example.com/a.js:9:1\n".into(),
      location: serde_json::from_str(r#"{"lineNumber":1,"columnNumber":2,"url":"u"}"#).expect("location"),
    };
    assert_eq!(split_message(&event.message), ("TypeError", "a: b"));
    assert_eq!(split_message("just text"), ("", "just text"));
    assert_eq!(
      stack(&event),
      "TypeError: a: b\n    at run (https://example.com/a.js:1:2)\n    at  (https://example.com/a.js:9:1)"
    );
  }
}
