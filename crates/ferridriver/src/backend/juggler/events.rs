//! What a page tells of, made into the events of the public API.

use std::sync::Arc;

use tokio::sync::RwLock;
use tokio::sync::mpsc::UnboundedReceiver;

use super::element::JugglerElement;
use super::page::{JugglerPage, preview, remote, remote_or_value};
use super::protocol::page::{
  DialogOpenedEvent, DialogOpenedType, FileChooserOpenedEvent, FiredName, HandleDialog, UncaughtErrorEvent,
};
use super::protocol::runtime::{ConsoleEvent, ObjectSubtype, ScriptLocation};
use super::protocol::{JugglerEvent, page};
use crate::backend::{AnyElement, FrameInfo};
use crate::console_message::{ConsoleArg, ConsoleCall, ConsoleMessage, ConsoleMessageLocation};
use crate::dialog::{DialogResponder, DialogResponse};
use crate::events::PageEvent;
use crate::state::DialogEvent;
use crate::web_error::ErrorDetails;
use crate::worker::Worker;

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
    let (calls, answer_calls) = crate::backend::BindingCalls::new();
    tokio::spawn(answer_calls);
    let mut heard = self.heard.subscribe();
    tokio::spawn(async move {
      // Nothing holds back a page the browser opens, so what it tells is
      // held back until there is someone to tell it to.
      let mut held = std::collections::VecDeque::new();
      loop {
        tokio::select! {
          biased;
          _ = heard.wait_for(|heard| *heard) => break,
          event = events.recv() => match event {
            Some(event) => held.push_back(event),
            None => break,
          },
        }
      }
      while let Some(event) = match held.pop_front() {
        Some(event) => Some(event),
        None => events.recv().await,
      } {
        match event {
          JugglerEvent::PageBindingCalled(call) => {
            if !page.told_in_world(&call) {
              let page = page.clone();
              calls.push(async move { page.binding_called(call).await });
            }
          },
          event => page.handle(event).await,
        }
      }
      page.dispose_local();
    });
  }

  /// There is someone now to hear what the page tells.
  pub fn start_telling(&self) {
    self.heard.send_replace(true);
  }

  /// The popup has its listeners. One that closed at once still counts.
  pub async fn resume_popup(&self) {
    self.start_telling();
    if self.ready().await.is_err() {
      self.dispose_local();
    }
  }

  /// Mark the page closed and say so, once.
  pub fn dispose_local(&self) {
    if !self.shared.closed.swap(true, std::sync::atomic::Ordering::AcqRel) {
      self.workers_leave(None);
      self.announce_close();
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
      JugglerEvent::PageWorkerCreated(event) => self.worker_created(event),
      JugglerEvent::PageWorkerDestroyed(event) => self.worker_destroyed(&event.worker_id),
      JugglerEvent::PageFileChooserOpened(event) => self.file_chooser_opened(event),
      JugglerEvent::PageNavigationCommitted(document) => {
        if self.documents.is_main(&document.frame_id) {
          let navigation = document.navigation_id.as_deref().unwrap_or_default();
          self.documents.navigations.shown(navigation, &document.url);
        }
        self.workers_leave(Some(&document.frame_id));
        self.events.emit(PageEvent::FrameNavigated(FrameInfo {
          parent_frame_id: self.parent_of(&document.frame_id),
          frame_id: document.frame_id,
          name: document.name,
          url: document.url,
        }));
      },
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
    let context: Arc<str> = event.execution_context_id.as_str().into();
    self.log(&context, None, event).await;
  }

  /// A message of the page, or of `worker`.
  pub(super) async fn log(&self, context: &Arc<str>, worker: Option<Worker>, event: ConsoleEvent) {
    let args = event
      .args
      .iter()
      .map(|arg| ConsoleArg {
        backing: remote_or_value(context, arg),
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
      worker,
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

  fn file_chooser_opened(&self, event: FileChooserOpenedEvent) {
    let context: Arc<str> = event.execution_context_id.into();
    let (Some(shown_on), Some(input)) = (self.page_backref.upgrade(), remote(&context, &event.element)) else {
      return;
    };
    let page = self.clone();
    // Asked outside the listener, which has to read the answer.
    tokio::spawn(async move {
      let multiple = page.call_on(&input, "function() { return !!this.multiple; }").await;
      let element = AnyElement::Juggler(JugglerElement::new(page.clone(), input));
      let manager = &page.file_chooser_manager;
      let multiple = multiple.is_ok_and(|multiple| multiple == true);
      crate::backend::shared_page::dispatch_file_chooser_event(shown_on, manager, element, multiple).await;
    });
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
