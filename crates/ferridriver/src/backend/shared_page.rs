//! Backend-agnostic per-page state shared by every backend page handle.
//!
//! Every backend page (`CdpPage`, `BidiPage`, `WebKitPage`, `WebDriverPage`)
//! embeds a [`SharedPageState`] inside its `Arc`-wrapped inner struct, giving
//! [`super::AnyPage`] direct O(1) access to events, dialog/file-chooser/download
//! managers, frame cache, media emulation, observed buffers, keyboard state,
//! and closed flag without duplicating fields or match arms per backend.

use std::any::Any;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use tokio::sync::RwLock;

use crate::backend::keyboard::KeyboardState;
use crate::backend::navigation::Navigations;
use crate::backend::requests::Requests;
use crate::backend::{AnyElement, PageBackref, SharedMediaEmulation};
use crate::console_message::{ConsoleMessage, ConsoleMessageLocation};
use crate::dialog::{Dialog, DialogManager, DialogResponder, DialogType};
use crate::download::{Download, DownloadCanceler, DownloadManager};
use crate::element_handle::ElementHandle;
use crate::error::{FerriError, Result};
use crate::events::{EventEmitter, PageEvent};
use crate::file_chooser::{FileChooser, FileChooserManager};
use crate::frame_cache::FrameCache;
use crate::observed::ObservedBuffers;
use crate::web_error::{ErrorDetails, WebError};
use ferridriver_driver::event_sink::{FrameSignal, PageEventSink, PageLifecycleSignal};

/// Type-erased `crate::page::WeakPage` that breaks the recursive
/// `AnyPage -> SharedPageState -> {Dialog, Download, PageBackref, ...} -> Page -> AnyPage`
/// auto-trait proof cycle so `rustc` proves `Send + Sync` in O(1) depth.
#[derive(Clone, Default)]
pub(crate) struct ErasedWeakPage(Option<Weak<dyn Any + Send + Sync>>);

impl ErasedWeakPage {
  pub(crate) fn from_weak(weak: crate::page::WeakPage) -> Self {
    let weak = weak.into_shared();
    if weak.strong_count() == 0 {
      Self(None)
    } else {
      Self(Some(weak as Weak<dyn Any + Send + Sync>))
    }
  }

  pub(crate) fn from_page(page: &crate::page::Page) -> Self {
    Self(Some(Arc::downgrade(page.shared()) as Weak<dyn Any + Send + Sync>))
  }

  pub(crate) fn upgrade(&self) -> Option<crate::page::Page> {
    let shared = self.0.as_ref()?.upgrade()?.downcast::<crate::page::PageShared>().ok()?;
    Some(crate::page::Page::from_shared(shared))
  }

  pub(crate) fn strong_count(&self) -> usize {
    self.0.as_ref().map_or(0, Weak::strong_count)
  }

  pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
    match (&self.0, &other.0) {
      (Some(a), Some(b)) => a.ptr_eq(b),
      (None, None) => true,
      _ => false,
    }
  }
}

/// Where the mouse of a page is. One place for every way to move it: a locator
/// leaves it where it acted, and `page.mouse` goes on from there.
#[derive(Default)]
pub(crate) struct Pointer(std::sync::Mutex<Option<(f64, f64)>>);

impl Pointer {
  /// `None` until something has moved it.
  pub(crate) fn known(&self) -> Option<(f64, f64)> {
    *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  /// The corner until something has moved it, as in Playwright.
  pub(crate) fn at(&self) -> (f64, f64) {
    self.known().unwrap_or_default()
  }

  pub(crate) fn moved(&self, x: f64, y: f64) {
    *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((x, y));
  }
}

/// State common to every backend page implementation.
#[derive(Clone)]
pub struct SharedPageState {
  /// Event emitter for page events (console, dialog, network, frame lifecycle).
  pub events: EventEmitter,
  /// Per-page dialog handler registry.
  pub dialog_manager: DialogManager,
  /// Per-page file-chooser handler registry.
  pub file_chooser_manager: FileChooserManager,
  /// Per-page download handler registry.
  pub download_manager: DownloadManager,
  /// Weak back-reference to the outer [`crate::page::Page`] wrapper.
  pub page_backref: PageBackref,
  /// Shared frame cache; lives on the backend page so short-lived `Page` wrappers share it.
  pub(crate) frame_cache: Arc<std::sync::Mutex<FrameCache>>,
  /// Media emulation shared by every clone of the page.
  pub(crate) media_emulation: SharedMediaEmulation,
  /// Console / page-error retention for `page.consoleMessages()` / `page.pageErrors()`.
  pub(crate) observed: Arc<std::sync::Mutex<ObservedBuffers>>,
  /// Idempotent latch for spawning the frame-event listener once per backend page.
  pub(crate) frame_listener_started: Arc<AtomicBool>,
  /// Keyboard modifier/key state for this page.
  pub(crate) keyboard: Arc<KeyboardState>,
  /// Where the mouse is.
  pub(crate) pointer: Arc<Pointer>,
  /// The default timeouts, one set for every wrapper of the page.
  pub(crate) timeouts: Arc<crate::timeout_settings::TimeoutSettings>,
  /// The init script that gives each document an exposed function, by the
  /// function's name.
  exposed_scripts: Arc<std::sync::Mutex<rustc_hash::FxHashMap<String, String>>>,
  /// Whether this page has been closed.
  pub(crate) closed: Arc<AtomicBool>,
  /// Whether its renderer crashed. The page is still open then, and answers
  /// nothing again.
  crashed: Arc<AtomicBool>,
  /// Wakes what waits on an open page.
  closing: Arc<tokio::sync::Notify>,
  /// Why the page was closed, where its closer said.
  close_reason: Arc<std::sync::Mutex<Option<String>>>,
  /// What [`Self::announce_close`] stops.
  tasks: Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>>,
  /// Active [`crate::secret_fill::ScopedSecretStore`] attached to this page's
  /// context, consulted lock-free by backend network trackers to scrub bound
  /// credential headers and secret values before recording requests.
  pub(crate) scoped_secrets: Arc<arc_swap::ArcSwapOption<crate::secret_fill::ScopedSecretStore>>,
  /// Tracks whether context-boundary internal routes have already been
  /// installed on this backend page so `apply_context_options` and
  /// `install_context_internal_routes` do not install duplicate handlers.
  pub(crate) internal_routes_installed: Arc<AtomicBool>,
  /// What crates built on this one attached to the page.
  pub(crate) extensions: crate::extension::PageExtensions,
}

impl SharedPageState {
  /// Create fresh per-page state seeded with `main_frame_id`.
  #[must_use]
  pub fn new(main_frame_id: &str) -> Self {
    Self::with_frame_cache(Arc::new(std::sync::Mutex::new(FrameCache::new(main_frame_id))))
  }

  /// The requests of this page, whose stable identity is `page`.
  pub(crate) fn requests(&self, page: Arc<str>, navigations: &Arc<Navigations>) -> Arc<Requests> {
    Arc::new(Requests::new(
      page,
      Arc::clone(navigations),
      self.events.clone(),
      Arc::clone(&self.scoped_secrets),
    ))
  }

  /// Create fresh per-page state using an already-constructed `FrameCache`.
  #[must_use]
  pub(crate) fn with_frame_cache(frame_cache: Arc<std::sync::Mutex<FrameCache>>) -> Self {
    Self {
      events: EventEmitter::new(),
      dialog_manager: DialogManager::new(),
      file_chooser_manager: FileChooserManager::new(),
      download_manager: DownloadManager::new(),
      page_backref: PageBackref::new(),
      frame_cache,
      media_emulation: SharedMediaEmulation::default(),
      observed: Arc::default(),
      frame_listener_started: Arc::new(AtomicBool::new(false)),
      keyboard: Arc::default(),
      pointer: Arc::default(),
      timeouts: Arc::default(),
      exposed_scripts: Arc::default(),
      closed: Arc::new(AtomicBool::new(false)),
      crashed: Arc::default(),
      closing: Arc::default(),
      close_reason: Arc::default(),
      tasks: Arc::default(),
      scoped_secrets: Arc::new(arc_swap::ArcSwapOption::empty()),
      internal_routes_installed: Arc::new(AtomicBool::new(false)),
      extensions: crate::extension::PageExtensions::default(),
    }
  }

  /// Attach or replace the active [`crate::secret_fill::ScopedSecretStore`] on
  /// this page so backend network trackers scrub bound secret headers.
  pub(crate) fn set_scoped_secrets(&self, store: Option<Arc<crate::secret_fill::ScopedSecretStore>>) {
    self.scoped_secrets.store(store);
  }

  /// What crates built on this one attached to the page.
  #[must_use]
  pub fn extensions(&self) -> &crate::extension::PageExtensions {
    &self.extensions
  }

  /// Remember that init script `id` exposes `name`, and answer with the one
  /// that did before.
  pub(crate) fn exposed_by_script(&self, name: &str, id: String) -> Option<String> {
    let mut scripts = self
      .exposed_scripts
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    scripts.insert(name.to_owned(), id)
  }

  /// Forget the init script that exposes `name`, handing it back to remove.
  pub(crate) fn take_exposed_script(&self, name: &str) -> Option<String> {
    let mut scripts = self
      .exposed_scripts
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    scripts.remove(name)
  }

  /// Turns `true` when the page closes.
  #[must_use]
  pub fn closed_flag(&self) -> Arc<AtomicBool> {
    Arc::clone(&self.closed)
  }

  /// Whether this page has been marked closed.
  #[must_use]
  pub fn is_closed(&self) -> bool {
    self.closed.load(Ordering::Acquire)
  }

  /// Say why the page is about to be closed; the first reason stays.
  pub(crate) fn set_close_reason(&self, reason: &str) {
    self
      .close_reason
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .get_or_insert_with(|| reason.to_owned());
  }

  /// The reason the page was closed with.
  pub(crate) fn close_reason(&self) -> Option<String> {
    self
      .close_reason
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone()
  }

  /// What an operation on this page fails with once it is closed or has
  /// crashed.
  pub(crate) fn closed_error(&self) -> FerriError {
    if !self.is_closed() && self.has_crashed() {
      return FerriError::target_closed(Some("Page crashed".into()));
    }
    FerriError::target_closed(self.close_reason())
  }

  fn has_crashed(&self) -> bool {
    self.crashed.load(Ordering::Acquire)
  }

  /// Say that the page's renderer is gone, which ends what runs on the page
  /// and leaves it to be closed.
  pub(crate) fn announce_crash(&self) {
    self.crashed.store(true, Ordering::Release);
    self.events.emit(PageEvent::Crash);
    self.closing.notify_waiters();
  }

  /// Run `work`, which needs the page open. Once the page closes or crashes it fails
  /// with `TargetClosed`, whether `work` would have gone on waiting or the
  /// browser refused a command in words of its own.
  ///
  /// # Errors
  ///
  /// `TargetClosed`, or what `work` fails with while the page is open.
  pub(crate) fn while_open<'a, T: Send + 'a>(
    &'a self,
    work: impl Future<Output = Result<T>> + Send + 'a,
  ) -> crate::action::ActionFuture<'a, T> {
    // Operations nest, and each would hold the whole of the next in its own
    // state, which a thread's stack has no room for.
    let work: crate::action::ActionFuture<'a, T> = Box::pin(work);
    Box::pin(async move {
      let closing = self.closing.notified();
      tokio::pin!(closing);
      closing.as_mut().enable();
      if self.is_closed() || self.has_crashed() {
        return Err(self.closed_error());
      }
      let outcome = tokio::select! {
        biased;
        outcome = work => outcome,
        () = closing => return Err(self.closed_error()),
      };
      match outcome {
        Err(
          FerriError::Backend(_)
          | FerriError::Protocol { .. }
          | FerriError::Closed(_)
          | FerriError::Detached(_)
          | FerriError::NotConnected
          | FerriError::ElementNotFound { .. }
          | FerriError::TargetClosed { .. }
          | FerriError::Timeout { .. },
        ) if self.is_closed() || self.has_crashed() => Err(self.closed_error()),
        outcome => outcome,
      }
    })
  }

  /// Stop `task` when this page closes.
  pub(crate) fn abort_task_on_close(&self, task: tokio::task::AbortHandle) {
    let mut tasks = self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if self.is_closed() {
      task.abort();
    } else {
      tasks.retain(|task| !task.is_finished());
      tasks.push(task);
    }
  }

  /// Say that the page has closed, and stop what lasts as long as it does. For whoever turned
  /// `closed`, which makes it happen once.
  pub(crate) fn announce_close(&self) {
    self.events.emit(PageEvent::Close);
    self.closing.notify_waiters();
    let mut tasks = self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for task in tasks.drain(..) {
      task.abort();
    }
  }

  /// Register the broadcast emitter bridges for dialog, file chooser, and
  /// download managers once per page.
  pub(crate) fn register_emitter_bridges(&self) {
    let _ = self.dialog_manager.register_emitter_bridge(self.events.clone());
    let _ = self.file_chooser_manager.register_emitter_bridge(self.events.clone());
    let _ = self.download_manager.register_emitter_bridge(self.events.clone());
  }
}

impl PageEventSink for SharedPageState {
  fn on_lifecycle(&self, signal: PageLifecycleSignal) {
    let ev = match signal {
      PageLifecycleSignal::DomContentLoaded => PageEvent::DomContentLoaded,
      PageLifecycleSignal::Load => PageEvent::Load,
      PageLifecycleSignal::Close => PageEvent::Close,
      PageLifecycleSignal::Crash => PageEvent::Crash,
    };
    self.events.emit(ev);
  }

  fn on_frame(&self, signal: FrameSignal) {
    let ev = match signal {
      FrameSignal::Attached(info) => PageEvent::FrameAttached(info),
      FrameSignal::Navigated(info) => PageEvent::FrameNavigated(info),
      FrameSignal::NavigatedWithinDocument(info) => PageEvent::FrameNavigatedWithinDocument(info),
      FrameSignal::Detached { frame_id } => PageEvent::FrameDetached { frame_id },
    };
    self.events.emit(ev);
  }
}

/// Unified console-message dispatch shared by CDP, `BiDi`, and `WebKit` listeners:
/// appends to the capped console log, and tells the worker that logged it,
/// then the page.
pub(crate) async fn dispatch_console_event(
  page_backref: &PageBackref,
  console_log: &Arc<RwLock<Vec<ConsoleMessage>>>,
  emitter: &EventEmitter,
  worker: Option<crate::worker::Worker>,
  call: crate::console_message::ConsoleCall,
) {
  let Some(page) = page_backref.upgrade() else {
    return;
  };
  let msg = ConsoleMessage::on_page(&page, worker.clone(), call);
  crate::state::push_capped(
    &mut *console_log.write().await,
    msg.clone(),
    crate::state::CONSOLE_LOG_CAP,
  );
  if let Some(worker) = worker {
    worker.events().emit(crate::worker::WorkerEvent::Console(msg.clone()));
  }
  emitter.emit(PageEvent::Console(msg));
}

/// Unified uncaught page-error dispatch shared by CDP, `BiDi`, and `WebKit` listeners.
pub(crate) fn dispatch_page_error_event(
  page_backref: &PageBackref,
  emitter: &EventEmitter,
  details: ErrorDetails,
  location: ConsoleMessageLocation,
) {
  let web_err = match page_backref.upgrade() {
    Some(page) => WebError::new(&page, details, location),
    None => WebError::new_detached(details, location),
  };
  emitter.emit(PageEvent::PageError(web_err));
}

/// Unified JavaScript dialog dispatch shared by CDP, `BiDi`, and `WebKit` listeners:
/// constructs the live `Dialog`, invokes `DialogManager::did_open` synchronously
/// (auto-closing if unclaimed), and appends to the capped dialog log.
pub(crate) async fn dispatch_dialog_event(
  page_backref: &PageBackref,
  dialog_manager: &DialogManager,
  dialog_log: &Arc<RwLock<Vec<crate::state::DialogEvent>>>,
  dialog_type_str: String,
  message: String,
  default_value: String,
  responder: DialogResponder,
) {
  let dialog_type = DialogType::parse(&dialog_type_str);
  let dialog = Dialog::new_with_manager(
    dialog_type,
    message.clone(),
    default_value,
    responder,
    Some(dialog_manager.clone()),
    page_backref.weak(),
  );
  dialog_manager.did_open(dialog);
  crate::state::push_capped(
    &mut *dialog_log.write().await,
    crate::state::DialogEvent {
      dialog_type: dialog_type_str,
      message,
      action: "dispatched".to_string(),
    },
    crate::state::DIALOG_LOG_CAP,
  );
}

/// Unified file-chooser dispatch shared by CDP, `BiDi`, and `WebKit` listeners.
pub(crate) async fn dispatch_file_chooser_event(
  page: crate::page::Page,
  file_chooser_manager: &FileChooserManager,
  element: AnyElement,
  is_multiple: bool,
) {
  let Ok(handle) = ElementHandle::from_any_element(page, element).await else {
    return;
  };
  let chooser = FileChooser::new(handle, is_multiple);
  file_chooser_manager.did_open(&chooser);
}

/// Unified download-start dispatch shared by CDP and `BiDi` listeners.
pub(crate) fn dispatch_download_started(
  page_backref: &PageBackref,
  download_manager: &DownloadManager,
  guid: String,
  url: String,
  suggested_filename: String,
  downloads_dir: PathBuf,
  canceler: DownloadCanceler,
) {
  let Some(page) = page_backref.upgrade() else {
    return;
  };
  let download = Download::new(&page, guid, url, suggested_filename, downloads_dir, canceler);
  download_manager.did_open(&download);
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicBool, Ordering};

  use super::*;

  #[test]
  fn any_page_stays_pointer_sized() {
    assert!(
      std::mem::size_of::<super::super::AnyPage>() <= 24,
      "AnyPage grew to {} bytes; backend pages must stay Arc-wrapped",
      std::mem::size_of::<super::super::AnyPage>(),
    );
  }

  #[tokio::test]
  async fn a_task_ends_with_the_page_or_at_once_if_that_is_closed() {
    let state = SharedPageState::new("main-1");
    let task = || tokio::spawn(std::future::pending::<()>());
    let [early, late] = [task(), task()];
    state.abort_task_on_close(early.abort_handle());
    tokio::task::yield_now().await;
    assert!(!early.is_finished());
    state.closed.store(true, Ordering::SeqCst);
    state.announce_close();
    state.abort_task_on_close(late.abort_handle());
    assert!(early.await.unwrap_err().is_cancelled());
    assert!(late.await.unwrap_err().is_cancelled());
  }

  #[tokio::test]
  async fn page_event_sink_dispatches_all_lifecycle_and_frame_signals() {
    let state = SharedPageState::new("main-1");
    let sink: &dyn PageEventSink = &state;
    let mut rx = state.events.subscribe();

    sink.on_lifecycle(PageLifecycleSignal::DomContentLoaded);
    sink.on_lifecycle(PageLifecycleSignal::Load);
    sink.on_lifecycle(PageLifecycleSignal::Crash);
    sink.on_lifecycle(PageLifecycleSignal::Close);

    let frame = ferridriver_driver::FrameInfo {
      frame_id: "sub-1".into(),
      parent_frame_id: Some("main-1".into()),
      name: "child".into(),
      url: "https://example.test/sub".into(),
    };
    sink.on_frame(FrameSignal::Attached(frame.clone()));
    sink.on_frame(FrameSignal::Navigated(frame.clone()));
    sink.on_frame(FrameSignal::NavigatedWithinDocument(frame));
    sink.on_frame(FrameSignal::Detached {
      frame_id: "sub-1".into(),
    });

    assert!(matches!(rx.recv().await.unwrap(), PageEvent::DomContentLoaded));
    assert!(matches!(rx.recv().await.unwrap(), PageEvent::Load));
    assert!(matches!(rx.recv().await.unwrap(), PageEvent::Crash));
    assert!(matches!(rx.recv().await.unwrap(), PageEvent::Close));
    assert!(matches!(
      rx.recv().await.unwrap(),
      PageEvent::FrameAttached(info) if info.frame_id == "sub-1"
    ));
    assert!(matches!(
      rx.recv().await.unwrap(),
      PageEvent::FrameNavigated(info) if info.frame_id == "sub-1"
    ));
    assert!(matches!(
      rx.recv().await.unwrap(),
      PageEvent::FrameNavigatedWithinDocument(info) if info.frame_id == "sub-1"
    ));
    assert!(matches!(
      rx.recv().await.unwrap(),
      PageEvent::FrameDetached { frame_id } if frame_id == "sub-1"
    ));
  }

  #[tokio::test]
  async fn dispatch_dialog_auto_dismisses_unclaimed_and_delivers_when_claimed() {
    use crate::dialog::DialogResponse;

    let state = SharedPageState::new("main-1");
    let dialog_log = Arc::new(RwLock::new(Vec::new()));

    // Unclaimed dialog must auto-dismiss synchronously through the responder.
    let (tx, rx) = tokio::sync::oneshot::channel();
    let tx = Arc::new(std::sync::Mutex::new(Some(tx)));
    let responder: DialogResponder = Arc::new(move |response| {
      let tx = Arc::clone(&tx);
      Box::pin(async move {
        let sender = tx.lock().unwrap().take();
        if let Some(sender) = sender {
          let _ = sender.send(response);
        }
        Ok(())
      })
    });
    dispatch_dialog_event(
      &state.page_backref,
      &state.dialog_manager,
      &dialog_log,
      "confirm".into(),
      "Are you sure?".into(),
      String::new(),
      responder,
    )
    .await;
    let response = tokio::time::timeout(std::time::Duration::from_secs(2), rx)
      .await
      .expect("unclaimed dialog must respond")
      .expect("channel open");
    assert!(
      matches!(response, DialogResponse::Dismiss),
      "unclaimed confirm must be dismissed"
    );
    assert_eq!(dialog_log.read().await.len(), 1);

    // Claimed dialog via emitter bridge delivers to the page event listener.
    state.register_emitter_bridges();
    let seen = Arc::new(AtomicBool::new(false));
    let seen_cb = Arc::clone(&seen);
    let _id = state.events.on("dialog", move |ev| {
      if let PageEvent::Dialog(dialog) = ev {
        seen_cb.store(true, Ordering::SeqCst);
        tokio::spawn(async move {
          let _ = dialog.accept_with("alice").await;
        });
      }
    });

    let (tx2, rx2) = tokio::sync::oneshot::channel();
    let tx2 = Arc::new(std::sync::Mutex::new(Some(tx2)));
    let responder2: DialogResponder = Arc::new(move |response| {
      let tx2 = Arc::clone(&tx2);
      Box::pin(async move {
        let sender = tx2.lock().unwrap().take();
        if let Some(sender) = sender {
          let _ = sender.send(response);
        }
        Ok(())
      })
    });
    dispatch_dialog_event(
      &state.page_backref,
      &state.dialog_manager,
      &dialog_log,
      "prompt".into(),
      "Name?".into(),
      "default".into(),
      responder2,
    )
    .await;
    let response2 = tokio::time::timeout(std::time::Duration::from_secs(2), rx2)
      .await
      .expect("claimed dialog must respond")
      .expect("channel open");
    assert!(seen.load(Ordering::SeqCst));
    assert!(matches!(
      response2,
      DialogResponse::Accept { prompt_text } if prompt_text.as_deref() == Some("alice")
    ));
    assert_eq!(dialog_log.read().await.len(), 2);
  }

  #[tokio::test]
  async fn dispatch_page_error_emits_detached_error_without_live_page() {
    let state = SharedPageState::new("main-1");
    let mut rx = state.events.subscribe();
    let details = ErrorDetails::new("TypeError", "boom", "TypeError: boom\n  at app.js:12:4");
    let location = ConsoleMessageLocation {
      url: "https://example.test/app.js".into(),
      line_number: 12,
      column_number: 4,
    };
    dispatch_page_error_event(&state.page_backref, &state.events, details, location);

    match rx.recv().await.unwrap() {
      PageEvent::PageError(err) => {
        assert_eq!(err.error().name, "TypeError");
        assert_eq!(err.error().message, "boom");
        assert_eq!(err.location().url, "https://example.test/app.js");
        assert_eq!(err.location().line_number, 12);
      },
      other => panic!("expected PageEvent::PageError, got {other:?}"),
    }
  }
}
