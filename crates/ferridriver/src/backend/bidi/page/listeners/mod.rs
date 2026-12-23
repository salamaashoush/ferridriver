//! `BidiPage` event listener loop, network tracker, and route execution.

use ferridriver_bidi_proto::BidiEvent;
use ferridriver_bidi_proto::browsing_context::{
  ContextCreatedParameters, DownloadEndParams, DownloadWillBeginParams, HandleUserPrompt, UserPromptOpenedParameters,
};
use ferridriver_bidi_proto::input::FileDialogInfo;
use ferridriver_bidi_proto::log::{ConsoleLogEntry, Entry, JavascriptLogEntry, Level};
use ferridriver_bidi_proto::script::{CallFunction, Evaluate, MessageParameters, ResultOwnership, Target};
use ferridriver_types::protocol::{EmptyResponse, name_of};

use super::super::transport::BidiMessage;
use super::{
  Arc, BINDING_CHANNEL, BidiPage, BidiSession, ConsoleMessage, DialogEvent, FxHashMap, NetworkRequest, Ordering,
  PageEvent, RwLock, remote, split_error_text,
};

impl BidiPage {
  // ── Event listeners ─────────────────────────────────────────────────────

  // The BiDi listener branches on every protocol event we subscribe
  // to (network, console, dialog, navigation) and has grown past
  // clippy's default 100-line cap. Splitting it into per-domain
  // sub-functions would require threading eight captured `Arc`s
  // through each call — the inline match is clearer as-is.
  pub fn attach_listeners(
    &self,
    console_log: Arc<RwLock<Vec<ConsoleMessage>>>,
    network_log: Arc<RwLock<Vec<NetworkRequest>>>,
    dialog_log: Arc<RwLock<Vec<DialogEvent>>>,
  ) {
    self.shared.register_emitter_bridges();

    // Configure Firefox to land downloads in our per-page tempdir.
    // `browser.setDownloadBehavior` is a best-effort browser-scoped
    // command (Playwright swallows errors too); the tempdir drop
    // cleans up any files if the command fails. Firing the setup on a
    // detached task because `attach_listeners` is synchronous.
    {
      let session = Arc::clone(&self.session);
      let downloads_subdir = Arc::clone(&self.downloads_subdir);
      let accept_downloads = Arc::clone(&self.accept_downloads);
      let user_context = session.user_contexts.then(|| Arc::clone(&self.user_context));
      tokio::spawn(async move {
        let _ = session
          .send_prepared::<EmptyResponse>(&download_behavior(
            &accept_downloads,
            &downloads_subdir,
            user_context.as_deref(),
          ))
          .await;
      });
    }

    self.spawn_worker_listener();
    self
      .session
      .transport
      .observe_events(super::super::frames::frame_observer(
        Arc::clone(&self.context_id),
        Arc::clone(&self.frame_cache),
        Arc::clone(&self.closed),
      ));
    let rx = self.session.transport.tap_events();
    *self
      .event_barrier
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(rx.barrier());
    let tracker = Arc::new(BidiNetworkTracker::new(
      Arc::clone(&self.session),
      Arc::clone(&self.context_id),
      self.nav_request_slot.clone(),
      Arc::clone(&self.http_credentials),
      Arc::clone(&self.network),
      Arc::clone(&self.shared.scoped_secrets),
    ));
    let (binding_tx, mut binding_rx) =
      tokio::sync::mpsc::unbounded_channel::<futures::future::BoxFuture<'static, ()>>();
    let binding_worker = tokio::spawn(async move {
      while let Some(call) = binding_rx.recv().await {
        call.await;
      }
    });
    self.track_listener(binding_worker.abort_handle());

    let event_loop = PageEventLoop {
      page: self.clone(),
      console_log,
      network_log,
      dialog_log,
      tracker,
      binding_tx,
      child_frames: FxHashMap::default(),
    };
    let main_listener = tokio::spawn(event_loop.run(rx));
    self.track_listener(main_listener.abort_handle());
  }
}

/// The session-wide event loop `BidiPage::attach_listeners` runs for one
/// page: what it scopes to the page's frame tree and the logs it feeds.
pub(super) struct PageEventLoop {
  page: BidiPage,
  console_log: Arc<RwLock<Vec<ConsoleMessage>>>,
  network_log: Arc<RwLock<Vec<NetworkRequest>>>,
  dialog_log: Arc<RwLock<Vec<DialogEvent>>>,
  tracker: Arc<BidiNetworkTracker>,
  binding_tx: tokio::sync::mpsc::UnboundedSender<futures::future::BoxFuture<'static, ()>>,
  /// Child browsing contexts (iframes) of this page, tracked from
  /// `contextCreated` / `contextDestroyed`. Used to scope events that
  /// only carry a `source.context` (exposed-binding dispatch via
  /// `log.entryAdded`) to this page's frame tree.
  /// Each child frame, at any depth, and the frame it is in.
  child_frames: FxHashMap<String, String>,
}

impl PageEventLoop {
  async fn run(mut self, mut rx: super::super::transport::EventTap) {
    while let Some(event) = rx.recv().await {
      if self.handle(&event).await.is_break() {
        break;
      }
    }
  }

  /// Whether `context` is this page's own or that of a frame in it.
  fn has(&self, context: &str) -> bool {
    context == &*self.page.context_id || self.child_frames.contains_key(context)
  }

  /// [`Self::has`], or `context` is not told: the event is then for every
  /// page to look at.
  fn may_have(&self, context: Option<&String>) -> bool {
    context.is_none_or(|context| self.has(context))
  }

  async fn handle(&mut self, event: &BidiMessage) -> std::ops::ControlFlow<()> {
    use std::ops::ControlFlow;
    let Some(event) = event.event() else {
      return ControlFlow::Continue(());
    };
    match event {
      BidiEvent::BrowsingContextContextCreated(created) => self.on_context_created(created),
      BidiEvent::BrowsingContextContextDestroyed(gone) if *gone.context == *self.page.context_id => {
        // `swap` dedupes against `close_page`, which also emits
        // `Close` (it can't rely on this event still being
        // routed once the listener is aborted).
        if !self.page.closed.swap(true, Ordering::SeqCst) {
          self.page.events.emit(PageEvent::Close);
        }
        // This page is gone — stop consuming session-wide events.
        return ControlFlow::Break(());
      },
      // A child iframe was removed — that's a frame detach, not
      // a page close (treating it as Close bricked the page and
      // tore down every page-scoped consumer).
      BidiEvent::BrowsingContextContextDestroyed(gone) => {
        if self.child_frames.remove(&gone.context).is_some() {
          self.page.events.emit(PageEvent::FrameDetached {
            frame_id: gone.context.clone(),
          });
        }
      },
      // Same-document navigations: `historyUpdated` covers
      // `history.pushState` / `replaceState`, `fragmentNavigated`
      // covers hash changes. The document (and `window.__fd`)
      // persists, so no engine reset — just keep the tracked URL
      // fresh. Mirrors Playwright's `bidiPage.ts::_onHistoryUpdated`
      // / `_onFragmentNavigated`.
      BidiEvent::BrowsingContextHistoryUpdated(moved) => self.on_navigated_within(&moved.context, &moved.url),
      BidiEvent::BrowsingContextFragmentNavigated(moved) => self.on_navigated_within(&moved.context, &moved.url),
      BidiEvent::BrowsingContextNavigationStarted(started) if self.has(&started.context) => {
        self.on_navigation_started(&started.context, &started.url).await;
      },
      BidiEvent::BrowsingContextNavigationCommitted(committed) if self.has(&committed.context) => {
        self.on_navigation_committed(&committed.context, &committed.url);
      },
      BidiEvent::BrowsingContextDomContentLoaded(loaded) if self.has(&loaded.context) => {
        self.on_lifecycle(&loaded.context, PageEvent::DomContentLoaded);
      },
      BidiEvent::BrowsingContextLoad(loaded) if self.has(&loaded.context) => {
        self.on_lifecycle(&loaded.context, PageEvent::Load);
      },
      BidiEvent::ScriptMessage(said) => self.on_script_message(said).await,
      BidiEvent::LogEntryAdded(entry) => self.on_log_entry(entry).await,
      BidiEvent::NetworkBeforeRequestSent(sent) if self.may_have(sent.context.as_ref()) => {
        self
          .tracker
          .on_before_request_sent(sent, &self.page.events, &self.network_log)
          .await;
      },
      BidiEvent::NetworkResponseStarted(started) if self.may_have(started.context.as_ref()) => {
        self.tracker.on_response_started(started, &self.page.events).await;
      },
      BidiEvent::NetworkResponseCompleted(completed) if self.may_have(completed.context.as_ref()) => {
        self.tracker.on_response_completed(completed, &self.page.events).await;
      },
      BidiEvent::NetworkFetchError(failed) if self.may_have(failed.context.as_ref()) => {
        self.tracker.on_fetch_error(failed, &self.page.events).await;
      },
      BidiEvent::NetworkAuthRequired(challenge) if self.may_have(challenge.context.as_ref()) => {
        self.tracker.on_auth_required(challenge);
      },
      BidiEvent::BrowsingContextUserPromptOpened(opened) if self.has(&opened.context) => {
        self.on_user_prompt_opened(opened).await;
      },
      // Playwright's `_onUserPromptClosed`: a prompt the browser
      // closed without us still closes the dialog it opened.
      BidiEvent::BrowsingContextUserPromptClosed(closed) if self.has(&closed.context) => {
        self.page.dialog_manager.closed_in_browser();
      },
      BidiEvent::InputFileDialogOpened(opened) if self.has(&opened.context) => self.on_file_dialog_opened(opened),
      BidiEvent::BrowsingContextDownloadWillBegin(begins) if self.has(&begins.context) => {
        self.on_download_will_begin(begins);
      },
      BidiEvent::BrowsingContextDownloadEnd(ended) => self.on_download_end(ended),
      _ => {},
    }
    ControlFlow::Continue(())
  }

  /// The main frame or a tracked child frame `frame_id` at `url`, or
  /// `None` for a context outside this page.
  fn frame_info(&self, frame_id: &str, url: &str) -> Option<crate::backend::FrameInfo> {
    let parent_frame_id = if frame_id == &*self.page.context_id {
      None
    } else {
      Some(self.child_frames.get(frame_id)?.clone())
    };
    Some(crate::backend::FrameInfo {
      frame_id: frame_id.to_string(),
      parent_frame_id,
      name: String::new(),
      url: url.to_string(),
    })
  }

  /// `browsingContext.contextCreated` events for child iframes
  /// surface here with their own (child) `context` id and the
  /// top-level `parent` set to our context. Emit a `FrameAttached`
  /// so the page-level frame cache (used by `page.frame(name)`,
  /// `page.frames()`) sees the iframe. Without this `BiDi` pages
  /// expose no child-frame metadata at all.
  fn on_context_created(&mut self, created: &ContextCreatedParameters) {
    let Some(parent_id) = created.parent.as_ref().filter(|parent| self.has(parent)) else {
      return;
    };
    let frame_id = &created.context;
    self.child_frames.insert(frame_id.clone(), parent_id.clone());
    self
      .page
      .events
      .emit(PageEvent::FrameAttached(crate::backend::FrameInfo {
        frame_id: frame_id.clone(),
        parent_frame_id: Some(parent_id.clone()),
        name: String::new(),
        url: created.url.clone(),
      }));
    tokio::spawn(name_child_frame(
      Arc::clone(&self.page.session),
      Arc::clone(&self.page.frame_cache),
      parent_id.clone(),
      frame_id.clone(),
    ));
  }

  fn on_navigated_within(&self, context: &str, url: &str) {
    if let Some(frame) = self.frame_info(context, url) {
      self.page.events.emit(PageEvent::FrameNavigatedWithinDocument(frame));
    }
  }

  /// Materialise context-wide permission grants for the newly navigated
  /// origin (mirrors Playwright's `doGrantGlobalPermissionsForURL` on
  /// navigation commit). Awaited inline so the grant lands before this same
  /// loop emits `load` — `goto` resolves on that event, so page code
  /// observing the document never races the grant. The helper sends nothing
  /// when the origin is already granted.
  async fn on_navigation_started(&self, context: &str, url: &str) {
    if let Err(e) = self.page.grant_global_permissions_for_url(url).await {
      tracing::debug!("permissions grant for {url} failed: {e}");
    }
    self.page.injected_script.reset_context(context);
  }

  /// Surface a frame's cross-document navigation as `FrameNavigated` (CDP
  /// gets this from `Page.frameNavigated`; `BiDi` has no direct analogue).
  /// Keeps the frame cache's URL fresh and starts a new `since-navigation`
  /// window for `consoleMessages()` / `pageErrors()`. Only the commit does —
  /// marking again at `domContentLoaded` / `load` would wrongly evict
  /// console output from inline scripts that ran during parse.
  fn on_navigation_committed(&self, context: &str, url: &str) {
    if let Some(frame) = self.frame_info(context, url) {
      self.page.events.emit(PageEvent::FrameNavigated(frame));
    }
    self.page.injected_script.reset_context(context);
  }

  /// The main frame's lifecycle is the page's. The engine is forgotten only
  /// in the context that got a new document: a child iframe reloading leaves
  /// the main one's `window.__fd` be.
  fn on_lifecycle(&self, context: &str, reached: PageEvent) {
    if context == &*self.page.context_id {
      self.page.events.emit(reached);
    }
    self.page.injected_script.reset_context(context);
  }

  /// Exposed-binding dispatch. The shim installed by
  /// `expose_binding` sends `JSON.stringify({name, id, args})`
  /// through the `BINDING_CHANNEL` channel; the payload
  /// arrives as a string `RemoteValue` in `data` and
  /// `source.context` names the calling frame (an iframe
  /// caller surfaces its own frame, and the promise resolve
  /// below must target that same context). Mirrors
  /// Playwright's `bidiPage.ts::_onScriptMessage`.
  async fn on_script_message(&self, said: &MessageParameters) {
    #[derive(serde::Deserialize)]
    struct BindingCall {
      name: String,
      id: String,
      #[serde(default)]
      args: Vec<serde_json::Value>,
    }
    if said.channel != BINDING_CHANNEL {
      return;
    }
    let Some(BindingCall {
      name: fn_name,
      id,
      args,
    }) = said.data.as_str().and_then(|text| serde_json::from_str(text).ok())
    else {
      return;
    };
    let page_ctx = &*self.page.context_id;
    let call_ctx = said.source.context.clone().unwrap_or_else(|| page_ctx.to_string());
    // Every page's listener on this session sees every envelope. Only
    // dispatch calls originating in THIS page's frame tree; otherwise a
    // same-named binding on another page would double-fire.
    if !self.has(&call_ctx) {
      return;
    }
    let source = crate::events::BindingSource {
      context: String::new(),
      page: page_ctx.to_string(),
      frame: call_ctx.clone(),
      live: None,
    };
    let maybe_fn = self.page.exposed_fns.read().await.get(&fn_name).cloned();
    let exposed_session = Arc::clone(&self.page.session);
    let _ = self.binding_tx.send(Box::pin(async move {
      let outcome = match maybe_fn {
        Some(callback) => callback(source, args).await,
        None => Err(format!("Function not found: {fn_name}")),
      };
      // The value is an expression evaluated in the calling
      // context, only once its parked promise is found there.
      let (settled, expression, message) = match outcome {
        Ok(expression) => (true, expression, String::new()),
        Err(message) => (false, String::from("undefined"), message),
      };
      let settle = format!(
        "(id, ok, message) => {{ const c = window.__ferri_exposed && window.__ferri_exposed[id]; if (c) {{ delete window.__ferri_exposed[id]; ok ? c.resolve({expression}) : c.reject(new Error(message)); }} }}"
      );
      let _ = exposed_session
        .run(CallFunction {
          function_declaration: &settle,
          arguments: Some(&[id.into(), settled.into(), message.into()]),
          target: Target::context(call_ctx),
          result_ownership: Some(ResultOwnership::None),
          ..Default::default()
        })
        .await;
    }));
  }

  /// Mirrors Playwright's `bidiPage.ts::_onLogEntryAdded`.
  /// Routes `type: 'javascript'` + `level: 'error'` entries to
  /// `PageEvent::PageError(WebError)`; `type: 'console'`
  /// entries to `PageEvent::Console(ConsoleMessage)`; other
  /// entry types (`'deprecation'`, etc.) are ignored.
  async fn on_log_entry(&self, entry: &Entry) {
    match entry {
      Entry::Console(entry) if self.may_have(entry.source.context.as_ref()) => self.on_console(entry).await,
      Entry::Javascript(entry) if self.may_have(entry.source.context.as_ref()) && entry.level == Level::Error => {
        self.on_page_error(entry);
      },
      _ => {},
    }
  }

  /// Parity with `bidiPage.ts:267-286`: split `text` at the first `': '`
  /// for `name` / `message`, and write `stack` from the entry's frames.
  fn on_page_error(&self, entry: &JavascriptLogEntry) {
    let text = entry.text.as_deref().unwrap_or_default();
    let (name, message) = split_error_text(text);
    let stack = remote::error_stack(text, entry.stack_trace.as_ref());
    crate::backend::shared_page::dispatch_page_error_event(
      &self.page.page_backref,
      &self.page.events,
      crate::web_error::ErrorDetails { name, message, stack },
      remote::location(entry.stack_trace.as_ref()),
    );
  }

  async fn on_console(&self, entry: &ConsoleLogEntry) {
    // Playwright remaps `'warn'` to `'warning'` for parity with CDP's
    // `Runtime.consoleAPICalled.type`.
    let type_str = match entry.method.as_str() {
      "" => "log",
      "warn" => "warning",
      method => method,
    };
    // `text` is explicit only for `timeLog` / `timeEnd`. For
    // other variants Playwright leaves it undefined so the
    // lazy `text()` falls back to args preview.
    let text = entry
      .text
      .clone()
      .filter(|_| matches!(entry.method.as_str(), "timeLog" | "timeEnd"));
    let args = entry
      .args
      .iter()
      .map(|arg| crate::console_message::ConsoleArg {
        backing: remote::backing(arg),
        is_node: arg.shared_id().is_some(),
        preview: Some(remote::preview(arg)),
      })
      .collect();
    let location = remote::location(entry.stack_trace.as_ref());
    crate::backend::shared_page::dispatch_console_event(
      &self.page.page_backref,
      &self.console_log,
      &self.page.events,
      self.worker_running(&location.url),
      crate::console_message::ConsoleCall {
        kind: type_str.to_string(),
        explicit_text: text,
        args,
        location,
        stack_trace: Vec::new(),
        timestamp: entry.timestamp,
      },
    )
    .await;
  }

  /// The page's worker running the script at `url`. Firefox reports what a
  /// worker logs as logged by its document, and only the stack tells.
  fn worker_running(&self, url: &str) -> Option<crate::worker::Worker> {
    let page = self.page.page_backref.upgrade()?;
    page.workers().into_iter().find(|worker| worker.url() == url)
  }

  async fn on_user_prompt_opened(&self, opened: &UserPromptOpenedParameters) {
    // Build the responder: translates the user's accept/dismiss
    // into `browsingContext.handleUserPrompt`. Captures an Arc
    // of the session + context id.
    let responder_session = Arc::clone(&self.page.session);
    let responder_ctx = Arc::clone(&self.page.context_id);
    let responder: crate::dialog::DialogResponder = Arc::new(move |response| {
      let session = Arc::clone(&responder_session);
      let ctx = Arc::clone(&responder_ctx);
      Box::pin(async move {
        let (accept, user_text) = match response {
          crate::dialog::DialogResponse::Accept { prompt_text } => (true, prompt_text),
          crate::dialog::DialogResponse::Dismiss => (false, None),
        };
        session
          .send(&HandleUserPrompt {
            context: &ctx,
            accept: Some(accept),
            user_text: user_text.as_deref(),
          })
          .await
          .map(|_| ())
      })
    });

    crate::backend::shared_page::dispatch_dialog_event(
      &self.page.page_backref,
      &self.page.dialog_manager,
      &self.dialog_log,
      name_of(opened.r#type),
      opened.message.clone(),
      opened.default_value.clone().unwrap_or_default(),
      responder,
    )
    .await;
  }

  /// Per `/tmp/playwright/packages/playwright-core/src/server/bidi/bidiPage.ts::_onFileDialogOpened`.
  fn on_file_dialog_opened(&self, opened: &FileDialogInfo) {
    let Some(shared_id) = opened.element.as_ref().map(|element| element.shared_id.clone()) else {
      return;
    };
    let is_multiple = opened.multiple;
    // Resolve the element -> ElementHandle off the hot
    // subscription loop. Same rationale as the CDP listener:
    // we don't want rapid file-picker triggers queued
    // behind a slow DOM round-trip.
    let manager = self.page.file_chooser_manager.clone();
    let backref = self.page.page_backref.clone();
    let ctx = Arc::clone(&self.page.context_id);
    let session = Arc::clone(&self.page.session);
    tokio::spawn(async move {
      let Some(page) = backref.upgrade() else {
        return;
      };
      let element = crate::backend::AnyElement::Bidi(super::super::BidiElement::new(session, ctx, shared_id));
      crate::backend::shared_page::dispatch_file_chooser_event(page, &manager, element, is_multiple).await;
    });
  }

  /// `BiDi` correlates a download with its triggering navigation
  /// via the `navigation` id on the event. If the browser
  /// doesn't attribute it to a navigation, Playwright skips
  /// (see `bidiPage.ts::_onDownloadWillBegin`) — so do we.
  fn on_download_will_begin(&self, begins: &DownloadWillBeginParams) {
    let Some(id) = download_id(&begins.download, begins.navigation.as_ref()) else {
      return;
    };
    // BiDi has no native cancel — Playwright's own
    // `bidiBrowser.ts::cancelDownload` is a no-op. Surface
    // typed `Unsupported` so callers know.
    let canceler: crate::download::DownloadCanceler = Arc::new(|| {
      Box::pin(async {
        Err(crate::error::FerriError::Unsupported(
          "Download.cancel is not supported on the BiDi backend: Firefox's BiDi implementation has no browser.cancelDownload command and Playwright's own BiDi backend leaves cancelDownload as a no-op (see bidiBrowser.ts::cancelDownload)".into(),
        ))
      })
    });

    crate::backend::shared_page::dispatch_download_started(
      &self.page.page_backref,
      &self.page.download_manager,
      id,
      begins.url.clone(),
      begins.suggested_filename.clone(),
      self.page.downloads_subdir.to_path_buf(),
      canceler,
    );
  }

  fn on_download_end(&self, ended: &DownloadEndParams) {
    let (id, filepath) = match ended {
      DownloadEndParams::Canceled(ended) => (download_id(&ended.download, ended.navigation.as_ref()), None),
      DownloadEndParams::Complete(ended) => (
        download_id(&ended.download, ended.navigation.as_ref()),
        Some(ended.filepath.as_ref().map(std::path::PathBuf::from)),
      ),
      DownloadEndParams::Unknown => return,
    };
    let download_manager = &self.page.download_manager;
    let Some(download) = id.and_then(|id| download_manager.take_for_guid(&id)) else {
      return;
    };
    match filepath {
      // Firefox says where it wrote the file, which is not the default
      // `<downloads_dir>/<guid>`.
      Some(filepath) => download.report_finished(filepath, None),
      None => download_manager.report_canceled(&download, "canceled"),
    }
  }
}

/// What a download goes by: its own id, or from a browser that gives none
/// that of the navigation it came of. A blob is saved without a navigation.
fn download_id(download: &str, navigation: Option<&String>) -> Option<String> {
  if download.is_empty() {
    return navigation.cloned();
  }
  Some(download.to_owned())
}

/// Ask frame `child_id` of `parent_id` for its name, which `BiDi` does not
/// tell of.
async fn name_child_frame(
  session: Arc<BidiSession>,
  frame_cache: Arc<std::sync::Mutex<crate::frame_cache::FrameCache>>,
  parent_id: String,
  child_id: String,
) {
  let name = session
    .run(Evaluate {
      expression: "window.name",
      target: Target::context(child_id.as_str()),
      result_ownership: Some(ResultOwnership::None),
      ..Default::default()
    })
    .await;
  let Ok(name) = name else { return };
  let Some(name) = name.as_str().filter(|name| !name.is_empty()) else {
    return;
  };
  // Only the name: the reader keeps the frame's URL in wire order.
  let mut cache = frame_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
  if cache.record(&child_id).is_some_and(|record| !record.detached) {
    cache.attach(crate::backend::FrameInfo {
      frame_id: child_id,
      parent_frame_id: Some(parent_id),
      name: name.to_owned(),
      url: String::new(),
    });
  }
}

mod route_actions;
mod tracker;

pub(crate) use route_actions::NetworkSettings;
pub(super) use route_actions::{color_scheme_feature, cookie_data, download_behavior, execute_bidi_route_action};
use tracker::BidiNetworkTracker;
pub(super) use tracker::{header_entries, permissions_origin, resource_type};
