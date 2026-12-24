//! `WebKit` frame, execution-context, console, and dialog event dispatch.

use std::sync::Arc;

use ferridriver_webkit_proto::dialog::JavascriptDialogOpeningEvent;
use ferridriver_webkit_proto::page::{Frame, FrameAttachedEvent};
use ferridriver_webkit_proto::runtime::{ExecutionContextDescription, ExecutionContextType};
use ferridriver_webkit_proto::target::TargetInfoType;
use ferridriver_webkit_proto::{WebKitEvent, console as proto};
use tokio::sync::RwLock;

use super::TargetListenerCtx;
use crate::backend::FrameInfo;
use crate::backend::webkit::connection::Session;
use crate::backend::webkit::protocol::Envelope;
use crate::backend::webkit::remote;
use ferridriver_types::protocol::name_of;

use crate::console_message::{ConsoleMessage, ConsoleMessageLocation};
use crate::context::DialogEvent;

/// Build a [`ConsoleMessage`] from a `Console.messageAdded` payload
/// and dispatch it through both the per-context log and the page's
/// event emitter. Drops the event when no outer `Page` is
/// reachable through `page_backref` — matches Playwright's
/// `createHandle(context, arg)` guard.
pub(super) type Routes = Arc<tokio::sync::RwLock<Vec<crate::route::RegisteredRoute>>>;
pub(super) type FrameContexts = Arc<tokio::sync::RwLock<rustc_hash::FxHashMap<String, i64>>>;
pub(super) type FrameCache = Arc<std::sync::Mutex<crate::frame_cache::FrameCache>>;

pub(super) async fn handle_exec_context_created(
  context: &ExecutionContextDescription,
  frame_contexts: &FrameContexts,
  utility_contexts: &FrameContexts,
) {
  // Only the frame's own world counts as its context, as the CDP tracker's
  // `isDefault` has it. The utility world is announced right after it for
  // the same frame; in its place, frame-scoped evaluates would not see what
  // the page put on its global object.
  let contexts = match context.r#type {
    ExecutionContextType::Normal => frame_contexts,
    ExecutionContextType::User if context.name == crate::backend::webkit::page::UTILITY_WORLD_NAME => utility_contexts,
    _ => return,
  };
  contexts.write().await.insert(context.frame_id.clone(), context.id);
}

/// Keeps a page's frame cache in wire order, from the connection's
/// reader (see [`crate::backend::webkit::connection::RouteObserver`]), as the CDP
/// transport does. A reply that follows a frame event on the wire must
/// find the cache already moved: `page.url()` read the moment an evaluate
/// that ran `history.pushState` returns has to be the pushed URL, and the
/// listener that emits the page's events can lag that reply by however
/// many events it still has queued. A provisional target's frame events
/// wait for its commit, which first empties the cache for the new process.
#[derive(Clone)]
pub(crate) struct FrameTracker {
  cache: FrameCache,
  navigations: Arc<crate::backend::navigation::Navigations>,
  provisional: Arc<std::sync::Mutex<rustc_hash::FxHashMap<String, Vec<WebKitEvent>>>>,
}

impl FrameTracker {
  pub(crate) fn new(cache: FrameCache, navigations: Arc<crate::backend::navigation::Navigations>) -> Self {
    Self {
      cache,
      navigations,
      provisional: Arc::default(),
    }
  }

  /// Track the frames of the committed target `target`.
  pub(crate) fn track_target(&self, target: &Session) {
    let tracker = self.clone();
    target.observe(Arc::new(move |env| {
      if let Some(event) = frame_event(env) {
        tracker.navigation_checked(&event);
        apply_frame_event(&mut lock_cache(&tracker.cache), &event);
      }
    }));
  }

  /// Tell of a navigation once `WebKit` considers it, which it does before it
  /// answers the input that led to it. One that goes on in another process is
  /// reported as cancelled in this one, which then has no more say in it.
  fn navigation_checked(&self, event: &WebKitEvent) {
    let frame = match event {
      WebKitEvent::PageWillCheckNavigationPolicy(check) => &check.frame_id,
      WebKitEvent::PageDidCheckNavigationPolicy(check) if check.cancel == Some(true) => &check.frame_id,
      _ => return,
    };
    if !lock_provisional(&self.provisional).is_empty() || *lock_cache(&self.cache).main_frame_id() != **frame {
      return;
    }
    match event {
      WebKitEvent::PageWillCheckNavigationPolicy(_) => self.navigations.started("", ""),
      _ => self.navigations.given_up(),
    }
  }

  /// Track the provisional targets `proxy` announces and their commits.
  pub(crate) fn track_proxy(&self, proxy: &Session) {
    let tracker = self.clone();
    let session = proxy.clone();
    proxy.observe(Arc::new(move |env| match env.event() {
      Some(WebKitEvent::TargetTargetCreated(created)) => {
        let target = &created.target_info;
        if target.is_provisional == Some(true) && target.r#type == TargetInfoType::Page {
          tracker.provisional_target(&session, &target.target_id);
        }
      },
      Some(WebKitEvent::TargetDidCommitProvisionalTarget(committed)) => tracker.commit(&committed.new_target_id),
      Some(WebKitEvent::TargetTargetDestroyed(gone)) => {
        let abandoned = lock_provisional(&tracker.provisional).remove(&gone.target_id);
        if abandoned.is_some() {
          tracker.navigations.given_up();
        }
      },
      _ => {},
    }));
  }

  fn provisional_target(&self, proxy: &Session, target_id: &str) {
    lock_provisional(&self.provisional).insert(target_id.to_string(), Vec::new());
    let target = proxy
      .connection_handle()
      .target_session(proxy.page_proxy_id().unwrap_or_default(), target_id);
    let tracker = self.clone();
    let target_id = target_id.to_string();
    target.observe(Arc::new(move |env| {
      let Some(event) = frame_event(env) else {
        return;
      };
      if let Some(held) = lock_provisional(&tracker.provisional).get_mut(&target_id) {
        held.push(event);
        return;
      }
      tracker.navigation_checked(&event);
      apply_frame_event(&mut lock_cache(&tracker.cache), &event);
    }));
  }

  /// The committed target lives in a fresh process: the frames of the old
  /// one are gone, and what the new one reported so far applies now.
  fn commit(&self, target_id: &str) {
    let held = lock_provisional(&self.provisional)
      .remove(target_id)
      .unwrap_or_default();
    let mut cache = lock_cache(&self.cache);
    cache.new_process();
    for event in &held {
      apply_frame_event(&mut cache, event);
    }
  }
}

pub(super) fn lock_cache(cache: &FrameCache) -> std::sync::MutexGuard<'_, crate::frame_cache::FrameCache> {
  cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

type Held = rustc_hash::FxHashMap<String, Vec<WebKitEvent>>;

fn lock_provisional(provisional: &std::sync::Mutex<Held>) -> std::sync::MutexGuard<'_, Held> {
  provisional.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The event, when it is about frames. The others are left as they are: this
/// runs on the reader of the pipe.
fn frame_event(env: &Envelope) -> Option<WebKitEvent> {
  let method = env.method.as_deref()?;
  let frames = matches!(
    method,
    "Page.frameAttached"
      | "Page.frameNavigated"
      | "Page.navigatedWithinDocument"
      | "Page.frameDetached"
      | "Page.willCheckNavigationPolicy"
      | "Page.didCheckNavigationPolicy"
  );
  frames.then(|| env.event()).flatten()
}

pub(super) fn apply_frame_event(cache: &mut crate::frame_cache::FrameCache, event: &WebKitEvent) {
  match event {
    WebKitEvent::PageFrameAttached(attached) => cache.attach(attached_frame(attached)),
    WebKitEvent::PageFrameNavigated(navigated) => cache.navigated(frame_info(&navigated.frame)),
    WebKitEvent::PageNavigatedWithinDocument(moved) => cache.navigated_within(&moved.frame_id, &moved.url),
    WebKitEvent::PageFrameDetached(detached) => cache.detach(&detached.frame_id),
    _ => {},
  }
}

pub(super) fn attached_frame(attached: &FrameAttachedEvent) -> FrameInfo {
  FrameInfo {
    frame_id: attached.frame_id.clone(),
    parent_frame_id: attached.parent_frame_id.clone(),
    name: String::new(),
    url: String::new(),
  }
}

pub(super) fn frame_info(frame: &Frame) -> FrameInfo {
  FrameInfo {
    frame_id: frame.id.clone(),
    parent_frame_id: frame.parent_id.clone(),
    name: frame.name.clone().unwrap_or_default(),
    url: frame.url.clone(),
  }
}

pub(super) async fn handle_frame_detached(frame_id: String, ctx: &TargetListenerCtx) {
  ctx.frame_contexts.write().await.remove(&frame_id);
  ctx.utility_contexts.write().await.remove(&frame_id);
  ctx.private_world.frame_detached(&frame_id);
  ctx
    .emitter_frame
    .emit(crate::events::PageEvent::FrameDetached { frame_id });
}

/// What was last logged in a page and in each of its workers. `WebKit`
/// sends a message that repeats the one before as a count alone.
#[derive(Default)]
pub(super) struct LastLogged(std::sync::Mutex<rustc_hash::FxHashMap<Option<String>, (Said, i64)>>);

type Said = Arc<proto::ConsoleMessage>;

impl LastLogged {
  /// A message of the page, or of `worker`.
  pub(super) fn added(&self, worker: Option<&str>, message: proto::ConsoleMessage) -> Said {
    let message = Arc::new(message);
    let mut last = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    last.insert(worker.map(str::to_string), (Arc::clone(&message), 1));
    message
  }

  /// The messages a new count of the last one stands for.
  pub(super) fn repeated(&self, worker: Option<&str>, update: &proto::MessageRepeatCountUpdatedEvent) -> Vec<Said> {
    let mut last = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((message, seen)) = last.get_mut(&worker.map(str::to_string)) else {
      return Vec::new();
    };
    let missed = update.count.saturating_sub(std::mem::replace(seen, update.count));
    let mut again = proto::ConsoleMessage::clone(message);
    again.timestamp = update.timestamp.or(again.timestamp);
    let again = Arc::new(again);
    (0..missed).map(|_| Arc::clone(&again)).collect()
  }
}

/// A message's `type`, where `log` leaves it to the level.
fn console_type(message: &proto::ConsoleMessage) -> String {
  match message.r#type {
    None | Some(proto::ConsoleMessageType::Log) => name_of(message.level),
    Some(proto::ConsoleMessageType::Timing) => "timeEnd".to_string(),
    Some(other) => name_of(other),
  }
}

/// Where a message was logged. `WebKit` counts from one.
fn console_location(message: &proto::ConsoleMessage) -> ConsoleMessageLocation {
  let position = |from_one: Option<i64>| u32::try_from(from_one.unwrap_or(1).max(1) - 1).unwrap_or(u32::MAX);
  ConsoleMessageLocation {
    url: message.url.clone().unwrap_or_default(),
    line_number: position(message.line),
    column_number: position(message.column),
  }
}

pub(super) async fn dispatch_console(
  message: &proto::ConsoleMessage,
  console_log: &Arc<RwLock<Vec<ConsoleMessage>>>,
  emitter: &crate::events::EventEmitter,
  page_backref: &crate::backend::PageBackref,
  worker: Option<crate::worker::Worker>,
) {
  // Per `wkPage.ts::_onConsoleMessage`: a JS-source error fires
  // `addPageError` instead of a console message. Map to
  // [`PageEvent::PageError`].
  if message.level == proto::ConsoleMessageLevel::Error
    && message.source == proto::ChannelSource::Javascript
    && worker.is_none()
  {
    let raw = message.text.as_str();
    let (name, body) = raw.split_once(": ").unwrap_or(("", raw));
    let stack = build_stack(raw, message.stack_trace.as_ref());
    let err = crate::web_error::ErrorDetails::new(name, body, stack);
    // The message's own position, not the stack's.
    crate::backend::shared_page::dispatch_page_error_event(page_backref, emitter, err, console_location(message));
    return;
  }
  let args: Vec<_> = message
    .parameters
    .iter()
    .flatten()
    .map(|arg| crate::console_message::ConsoleArg {
      backing: remote::backing(arg),
      is_node: remote::is_node(arg),
      preview: remote::preview(arg),
    })
    .collect();
  // PW `WebKit`'s `message.text` only carries the first formatted
  // token — defer to [`ConsoleMessage`]'s arg-join fallback by passing
  // `None`, so `text()` reconstructs the full message from args.
  let explicit_text = args.is_empty().then(|| message.text.clone());
  crate::backend::shared_page::dispatch_console_event(
    page_backref,
    console_log,
    emitter,
    worker,
    crate::console_message::ConsoleCall {
      kind: console_type(message),
      explicit_text,
      args,
      location: console_location(message),
      stack_trace: Vec::new(),
      timestamp: logged_at(message),
    },
  )
  .await;
}

/// When a message was logged, in milliseconds since the epoch. `WebKit`
/// counts in seconds.
fn logged_at(message: &proto::ConsoleMessage) -> u64 {
  let seconds = message.timestamp.filter(|at| *at > 0.0);
  let at = seconds
    .map(std::time::Duration::from_secs_f64)
    .or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok());
  at.map_or(0, |at| u64::try_from(at.as_millis()).unwrap_or(u64::MAX))
}

/// Build a JS-error stack string from PW `WebKit`'s `stackTrace` payload.
/// Mirrors `wkPage.ts`: first line is the raw text, then one
/// `    at <fn> (<url>:<line>:<col>)` line per `stackTrace.callFrames`.
fn build_stack(text: &str, stack: Option<&proto::StackTrace>) -> String {
  use std::fmt::Write as _;
  let Some(stack) = stack else {
    return String::new();
  };
  let mut out = text.to_string();
  for frame in &stack.call_frames {
    let name = if frame.function_name.is_empty() {
      "unknown"
    } else {
      &frame.function_name
    };
    out.push('\n');
    let _ = write!(
      out,
      "    at {name} ({}:{}:{})",
      frame.url, frame.line_number, frame.column_number
    );
  }
  out
}

/// Build a live [`crate::dialog::Dialog`] handle from a
/// `Dialog.javascriptDialogOpening` payload and route it through
/// [`crate::dialog::DialogManager::did_open`]. The responder closure
/// invokes `Dialog.handleJavaScriptDialog` on the page-proxy session —
/// `accept` + `promptText`. When no handler claims the dialog, the
/// manager auto-closes (`accept` for `beforeunload`, dismiss otherwise),
/// matching the CDP backend's behaviour.
pub(super) async fn dispatch_dialog(
  proxy: &Session,
  opening: JavascriptDialogOpeningEvent,
  dialog_manager: &crate::dialog::DialogManager,
  dialog_log: &Arc<RwLock<Vec<DialogEvent>>>,
  page: crate::page::WeakPage,
) {
  let dialog_type_str = opening.r#type;
  let message = opening.message;
  let default_value = opening.default_prompt.unwrap_or_default();
  let dialog_type = crate::dialog::DialogType::parse(&dialog_type_str);

  let proxy_for_responder = proxy.clone();
  let responder: crate::dialog::DialogResponder = Arc::new(move |response| {
    let proxy = proxy_for_responder.clone();
    Box::pin(async move {
      let (accept, prompt_text) = match response {
        crate::dialog::DialogResponse::Accept { prompt_text } => (true, prompt_text),
        crate::dialog::DialogResponse::Dismiss => (false, None),
      };
      proxy
        .send(&ferridriver_webkit_proto::dialog::HandleJavaScriptDialog {
          accept,
          prompt_text: prompt_text.as_deref(),
        })
        .await
        .map(|_| ())
        .map_err(|e| crate::error::FerriError::backend(format!("webkit dialog: {e}")))
    })
  });
  let dialog = crate::dialog::Dialog::new_with_manager(
    dialog_type,
    message.clone(),
    default_value,
    responder,
    Some(dialog_manager.clone()),
    page,
  );
  dialog_manager.did_open(dialog);
  crate::state::push_capped(
    &mut *dialog_log.write().await,
    DialogEvent {
      dialog_type: dialog_type_str,
      message,
      action: "dispatched".to_string(),
    },
    crate::state::DIALOG_LOG_CAP,
  );
}
