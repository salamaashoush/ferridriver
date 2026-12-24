//! `CdpPage` CDP event listener tasks (console, dialog, file chooser, download, network, frames).

use ferridriver_cdp_proto::CdpEvent;
use ferridriver_cdp_proto::browser::{
  CancelDownload, DownloadProgressEvent, DownloadProgressState, DownloadWillBeginEvent,
};
use ferridriver_cdp_proto::dom::{DescribeNode, GetFrameOwner};
use ferridriver_cdp_proto::page::{FileChooserOpenedEvent, FileChooserOpenedMode, HandleJavaScriptDialog};
use ferridriver_cdp_proto::runtime::{ConsoleAPICalledEvent, ConsoleAPICalledType, Enable, ExceptionDetails};
use ferridriver_types::protocol::name_of;

use super::transport::{CdpMessage, context_frame};
use super::{
  Arc, BindingCall, CdpPage, CdpTransport, CdpWorker, ConsoleMessage, ContextNetworkRegistry, DownloadsDir, FxHashMap,
  NetworkRequest, NetworkTracker, RwLock, UTILITY_WORLD, WebSocket, apply_worker_network_conditions,
  f64_to_u64_saturating, remote, transport,
};

/// The next event of `session` alone. A tap also hands on the browser's own.
async fn next_of(
  events: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<CdpMessage>>,
  session: Option<&str>,
) -> Option<Arc<CdpMessage>> {
  loop {
    let message = events.recv().await?;
    if session.is_none() || message.session() == session {
      return Some(message);
    }
  }
}

impl CdpPage {
  // ---- Event listeners ----

  pub fn attach_listeners(
    &self,
    console_log: Arc<RwLock<Vec<ConsoleMessage>>>,
    network_log: Arc<RwLock<Vec<NetworkRequest>>>,
    dialog_log: Arc<RwLock<Vec<crate::state::DialogEvent>>>,
  ) {
    let mut tasks: Vec<tokio::task::AbortHandle> = Vec::with_capacity(8);

    // Register the emitter bridges once for dialog, file-chooser, and download
    // broadcast listeners before spawning tasks that feed them.
    self.shared.register_emitter_bridges();

    tasks.push(self.spawn_session_event_listener(Arc::clone(&console_log), false));
    let _ = self.console_log.set(console_log);
    tasks.push(Self::spawn_network_listener(
      Arc::clone(&self.network),
      self.session_id.clone(),
      network_log,
      Arc::clone(&self.navigations),
      self.events.clone(),
    ));
    tasks.push(Self::spawn_dialog_listener(
      Arc::clone(&self.transport),
      self.session_id.clone(),
      dialog_log,
      self.events.clone(),
      self.dialog_manager.clone(),
      self.page_backref.clone(),
    ));
    tasks.push(Self::spawn_download_listener(
      Arc::clone(&self.transport),
      self.session_id.clone(),
      self.browser_context_id.clone(),
      self.download_manager.clone(),
      Arc::clone(&self.downloads_dir),
      self.page_backref.clone(),
    ));
    tasks.extend(self.spawn_renderer_tracker());
    self.hear_renderers();
    tasks.push(self.spawn_target_gone_listener());

    if let Ok(mut guard) = self.listener_tasks.lock() {
      guard.extend(tasks);
    }
  }

  /// Unified session-scoped event listener for non-blocking page events:
  /// console messages, uncaught exceptions (`Runtime.exceptionThrown`),
  /// page lifecycle (`load` / `domcontentloaded`), crashes
  /// (`Inspector.targetCrashed`), dedicated workers, child-frame owner name
  /// lookups, and file-chooser dialogs.
  ///
  /// Combining these onto one lossless tap and one Tokio task preserves wire
  /// ordering across them and avoids spawning six extra tasks and mpsc
  /// channels per CDP page. Async follow-ups (frame owner `DOM.getFrameOwner`
  /// and file-chooser `DOM.resolveNode`) are spawned per event so they never
  /// stall the receive loop.
  pub(super) fn spawn_session_event_listener(
    &self,
    console_log: Arc<RwLock<Vec<ConsoleMessage>>>,
    of_renderer: bool,
  ) -> tokio::task::AbortHandle {
    const OF_THE_PAGE: &[&str] = &[
      "Runtime.consoleAPICalled",
      "Runtime.exceptionThrown",
      "Page.loadEventFired",
      "Page.domContentEventFired",
      "Inspector.targetCrashed",
      "Target.attachedToTarget",
      "Target.detachedFromTarget",
      "Page.frameAttached",
      "Page.frameNavigated",
      "Page.fileChooserOpened",
    ];
    // Its loads are those of a child frame, and with it goes no page.
    const OF_A_RENDERER: &[&str] = &[
      "Runtime.consoleAPICalled",
      "Runtime.exceptionThrown",
      "Target.attachedToTarget",
      "Target.detachedFromTarget",
      "Page.frameAttached",
      "Page.frameNavigated",
      "Page.fileChooserOpened",
    ];
    // Tapped here, not in the task: the tap delivers only what arrives
    // after it exists, and a task is not polled the moment it is
    // spawned. An event in between would never be seen.
    let methods = if of_renderer { OF_A_RENDERER } else { OF_THE_PAGE };
    let mut rx = self.transport.tap_event_methods(methods, self.session_id.as_deref());
    let transport = Arc::clone(&self.transport);
    let session_id = self.session_id.clone();
    let shared = self.shared.clone();
    let emitter = self.events.clone();
    let page_backref = self.page_backref.clone();
    let frame_cache = Arc::clone(&self.frame_cache);
    let file_chooser_manager = self.file_chooser_manager.clone();
    let network_registry = Arc::clone(&self.network_registry);
    let browser_context_id = self.browser_context_id.clone();

    tokio::spawn(async move {
      let mut workers: FxHashMap<String, crate::worker::Worker> = FxHashMap::default();
      while let Some(message) = next_of(&mut rx, session_id.as_deref()).await {
        let Some(event) = message.event() else { continue };
        match event {
          CdpEvent::RuntimeConsoleAPICalled(call) => {
            let call = console_call(call, session_id.as_ref());
            crate::backend::shared_page::dispatch_console_event(&page_backref, &console_log, &emitter, None, call)
              .await;
          },
          CdpEvent::RuntimeExceptionThrown(thrown) => {
            Self::handle_exception_event(&thrown.exception_details, &emitter, &page_backref);
          },
          CdpEvent::PageLoadEventFired(_) => emitter.emit(crate::events::PageEvent::Load),
          CdpEvent::PageDomContentEventFired(_) => emitter.emit(crate::events::PageEvent::DomContentLoaded),
          CdpEvent::InspectorTargetCrashed => shared.announce_crash(),
          CdpEvent::TargetAttachedToTarget(_) | CdpEvent::TargetDetachedFromTarget(_) => {
            let started = Self::handle_worker_event(
              event,
              &transport,
              &emitter,
              &network_registry,
              browser_context_id.as_deref(),
              &mut workers,
            );
            if let Some(worker) = started {
              let (page, log, emitter) = (page_backref.clone(), Arc::clone(&console_log), emitter.clone());
              follow_worker(&transport, &worker, move |worker, event| {
                let (page, log, emitter) = (page.clone(), Arc::clone(&log), emitter.clone());
                async move {
                  match event {
                    WorkerOutput::Console(call) => {
                      crate::backend::shared_page::dispatch_console_event(&page, &log, &emitter, Some(worker), call)
                        .await;
                    },
                    WorkerOutput::Exception(details) => Self::handle_exception_event(&details, &emitter, &page),
                  }
                }
              });
            }
          },
          // Asked when the frame attaches, so the name is known before its
          // first document finishes loading; asked again when a navigation
          // arrives without it, since the owner's attribute may have changed.
          CdpEvent::PageFrameAttached(event) => {
            Self::look_up_frame_name(&event.frame_id, &transport, session_id.as_ref(), &frame_cache);
          },
          CdpEvent::PageFrameNavigated(event) if event.frame.parent_id.is_some() && event.frame.name.is_none() => {
            Self::look_up_frame_name(&event.frame.id, &transport, session_id.as_ref(), &frame_cache);
          },
          CdpEvent::PageFileChooserOpened(event) => {
            Self::handle_file_chooser_event(event, &file_chooser_manager, &page_backref);
          },
          _ => {},
        }
      }
      for worker in workers.into_values() {
        worker.did_close();
      }
    })
    .abort_handle()
  }

  /// Translate `Runtime.exceptionThrown` into [`crate::events::PageEvent::PageError`]
  /// carrying a live [`crate::web_error::WebError`], as Playwright's
  /// `crPage.ts` does.
  fn handle_exception_event(
    details: &ExceptionDetails,
    emitter: &crate::events::EventEmitter,
    page_backref: &crate::backend::PageBackref,
  ) {
    let location = remote::location(details.stack_trace.as_ref());
    crate::backend::shared_page::dispatch_page_error_event(
      page_backref,
      emitter,
      remote::error_details(details),
      location,
    );
  }

  /// Dedicated workers auto-attach under the page's session. The
  /// browser-wide attach listener resumes them; this announces each
  /// as a [`crate::worker::Worker`], registers it with the context's offline
  /// registry so `setOffline()` toggles reach it (Playwright #44516), and
  /// closes it when its session goes.
  fn handle_worker_event(
    event: &CdpEvent,
    transport: &Arc<CdpTransport>,
    emitter: &crate::events::EventEmitter,
    network_registry: &Arc<ContextNetworkRegistry>,
    browser_context_id: Option<&str>,
    workers: &mut FxHashMap<String, crate::worker::Worker>,
  ) -> Option<crate::worker::Worker> {
    match event {
      CdpEvent::TargetDetachedFromTarget(ev) => {
        network_registry.remove_session(&ev.session_id);
        if let Some(worker) = workers.remove(&ev.session_id) {
          worker.did_close();
        }
        None
      },
      CdpEvent::TargetAttachedToTarget(ev) if ev.target_info.r#type == "worker" => {
        let ctx_key = ev
          .target_info
          .browser_context_id
          .as_deref()
          .or(browser_context_id)
          .unwrap_or("");
        network_registry.register_worker(&ev.session_id, ctx_key);
        if let Some((offline, conditions)) = network_registry.conditions_for(ctx_key) {
          let transport = Arc::clone(transport);
          let sid = ev.session_id.clone();
          tokio::spawn(async move {
            apply_worker_network_conditions(&transport, &sid, offline, conditions).await;
          });
        }
        let worker = crate::worker::Worker::new(
          ev.session_id.clone(),
          ev.target_info.url.clone(),
          Arc::new(CdpWorker::new(Arc::clone(transport), Arc::from(ev.session_id.as_str()))),
        );
        workers.insert(ev.session_id.clone(), worker.clone());
        emitter.emit(crate::events::PageEvent::Worker(worker.clone()));
        Some(worker)
      },
      _ => None,
    }
  }

  /// `Page.frameNavigated`'s `frame.name` is optional, and a browser that
  /// leaves it out still names a child frame in the `name` attribute of
  /// the element that owns it, which is where this reads it from.
  fn look_up_frame_name(
    frame_id: &str,
    transport: &Arc<CdpTransport>,
    session_id: Option<&Arc<str>>,
    cache: &Arc<std::sync::Mutex<crate::frame_cache::FrameCache>>,
  ) {
    let frame_id = frame_id.to_owned();
    let (transport, session_id, cache) = (Arc::clone(transport), session_id.cloned(), Arc::clone(cache));
    tokio::spawn(async move {
      if let Some(name) = Self::resolve_frame_owner_name(&transport, session_id.as_deref(), &frame_id).await {
        cache
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .rename(&frame_id, &name);
      }
    });
  }

  /// Dispatch `Page.fileChooserOpened` as a live
  /// [`crate::file_chooser::FileChooser`] through the page's
  /// [`crate::file_chooser::FileChooserManager`].
  ///
  /// Interception (`Page.setInterceptFileChooserDialog`) is enabled lazily
  /// when a `filechooser` listener registers (mirroring Playwright's
  /// `crPage._updateFileChooserInterception`), saving one RTT per page when
  /// no test uses file pickers.
  fn handle_file_chooser_event(
    event: &FileChooserOpenedEvent,
    file_chooser_manager: &crate::file_chooser::FileChooserManager,
    page_backref: &crate::backend::PageBackref,
  ) {
    let Some(backend_node_id) = event.backend_node_id else {
      return;
    };
    let is_multiple = event.mode == FileChooserOpenedMode::Multiple;

    // Upgrade the Weak back-reference; the outer Page may not exist yet
    // (listener spawned before `Page::new` populated the backref) or may
    // have been dropped. Either way, no valid target — skip.
    let Some(page) = page_backref.upgrade() else {
      return;
    };

    // Resolve backendNodeId -> AnyElement -> ElementHandle asynchronously so
    // rapid file-picker triggers never stall the session event loop.
    let manager_clone = file_chooser_manager.clone();
    let frame = event.frame_id.clone();
    tokio::spawn(async move {
      let crate::backend::AnyPage::Cdp(cdp) = page.inner() else {
        return;
      };
      let renderer = match &frame {
        Some(frame) => cdp.page_for_frame(frame).await.ok().flatten(),
        None => None,
      };
      let owner = renderer.as_deref().unwrap_or(cdp);
      let Ok(element) = owner.resolve_backend_node(backend_node_id, "filechooser").await else {
        // Frame/context may have gone away mid-resolve; Playwright
        // has the same guard and silently returns.
        return;
      };
      crate::backend::shared_page::dispatch_file_chooser_event(page, &manager_clone, element, is_multiple).await;
    });
  }

  /// Mark the page closed when the browser destroys its target.
  ///
  /// `closed` was only ever set by our own `close_page` / `dispose_local`, so a
  /// target that went away on its own -- tab closed in the browser UI,
  /// `window.close()`, target detached or crashed -- left `is_closed()` false.
  /// The stale page then stayed the context's active page and every later
  /// command went to a dead CDP session, surfacing as
  /// `Session with given id not found` on some unrelated later call instead of
  /// as a lost page. Marking it here lets the context skip it and reopen.
  ///
  /// These are browser-level events (no `sessionId` filter), so the tap is
  /// unfiltered and matched on `targetId` instead.
  fn spawn_target_gone_listener(&self) -> tokio::task::AbortHandle {
    let page = self.clone();
    let mut rx = self
      .transport
      .tap_event_methods(&["Target.targetDestroyed", "Target.detachedFromTarget"], None);
    tokio::spawn(async move {
      while let Some(message) = rx.recv().await {
        let gone = match message.event() {
          Some(CdpEvent::TargetTargetDestroyed(ev)) => ev.target_id == *page.target_id,
          Some(CdpEvent::TargetDetachedFromTarget(ev)) => page.session_id.as_deref() == Some(ev.session_id.as_str()),
          _ => false,
        };
        if gone {
          page.dispose_local();
          return;
        }
      }
    })
    .abort_handle()
  }

  /// Read a child frame's HTML `name` attribute from its owning `<iframe>`
  /// element via `DOM.getFrameOwner` + `DOM.describeNode`.
  pub(super) async fn resolve_frame_owner_name(
    transport: &CdpTransport,
    session: Option<&str>,
    frame_id: &str,
  ) -> Option<String> {
    let owner = transport.send(session, &GetFrameOwner { frame_id }).await.ok()?;
    let described = transport
      .send(
        session,
        &DescribeNode {
          backend_node_id: Some(owner.backend_node_id),
          ..Default::default()
        },
      )
      .await
      .ok()?;
    described
      .node
      .attributes
      .as_deref()
      .and_then(|attributes| {
        attributes
          .chunks(2)
          .find(|pair| pair.first().map(String::as_str) == Some("name"))
          .and_then(|pair| pair.get(1).map(String::as_str))
      })
      .filter(|name| !name.is_empty())
      .map(str::to_owned)
  }

  pub(super) fn spawn_network_listener(
    tracker: Arc<NetworkTracker>,
    session_id: Option<Arc<str>>,
    network_log: Arc<RwLock<Vec<NetworkRequest>>>,
    navigations: Arc<crate::backend::navigation::Navigations>,
    emitter: crate::events::EventEmitter,
  ) -> tokio::task::AbortHandle {
    // One tap for the page, its frames and its workers: the request for the
    // document of a frame starts in the session of its parent and ends in its
    // own. The page's documents ride along, so that each commit is seen after
    // its request.
    let mut rx = tracker.transport().tap_requests(session_id.as_deref());
    navigations.follow_requests();
    tokio::spawn(async move {
      // The frame each other session belongs to.
      let mut frames: FxHashMap<String, String> = FxHashMap::default();
      while let Some(message) = rx.recv().await {
        let session = message.session();
        let frame = session.and_then(|session| frames.get(session)).cloned();
        if frame.is_none() && session != session_id.as_deref() {
          continue;
        }
        let Some(event) = message.event() else { continue };
        match event {
          CdpEvent::TargetAttachedToTarget(event) => {
            let target = &event.target_info;
            let frame = match target.r#type.as_str() {
              "iframe" => target.target_id.clone(),
              _ => frame.unwrap_or_else(|| tracker.main_frame().to_string()),
            };
            frames.insert(event.session_id.clone(), frame);
          },
          CdpEvent::TargetDetachedFromTarget(event) => {
            frames.remove(&event.session_id);
          },
          CdpEvent::PageFrameNavigated(event) if event.frame.parent_id.is_none() => {
            navigations.shown(&event.frame.loader_id, &event.frame.url);
          },
          CdpEvent::NetworkRequestWillBeSent(event) => {
            tracker
              .on_request_will_be_sent(session, frame.as_deref(), event, &network_log)
              .await;
          },
          CdpEvent::NetworkRequestWillBeSentExtraInfo(event) => tracker.on_request_extra_info(event).await,
          CdpEvent::NetworkRequestServedFromCache(event) => tracker.on_served_from_cache(event),
          CdpEvent::NetworkResponseReceived(event) => tracker.on_response_received(session, event).await,
          CdpEvent::NetworkResponseReceivedExtraInfo(event) => tracker.on_response_extra_info(event).await,
          CdpEvent::NetworkLoadingFinished(event) => tracker.on_loading_finished(event).await,
          CdpEvent::NetworkLoadingFailed(event) => tracker.on_loading_failed(event).await,
          CdpEvent::NetworkWebSocketCreated(event) => tracker.on_websocket_created(event, &emitter),
          CdpEvent::NetworkWebSocketFrameSent(event) => {
            tracker.on_websocket_frame(&event.request_id, &event.response, WebSocket::emit_frame_sent);
          },
          CdpEvent::NetworkWebSocketFrameReceived(event) => {
            tracker.on_websocket_frame(&event.request_id, &event.response, WebSocket::emit_frame_received);
          },
          CdpEvent::NetworkWebSocketFrameError(event) => tracker.on_websocket_error(event),
          CdpEvent::NetworkWebSocketClosed(event) => tracker.on_websocket_closed(&event.request_id),
          _ => {},
        }
      }
    })
    .abort_handle()
  }

  pub(super) fn spawn_dialog_listener(
    transport: Arc<CdpTransport>,
    session_id: Option<Arc<str>>,
    dialog_log: Arc<RwLock<Vec<crate::state::DialogEvent>>>,
    _emitter: crate::events::EventEmitter,
    dialog_manager: crate::dialog::DialogManager,
    page_backref: crate::backend::PageBackref,
  ) -> tokio::task::AbortHandle {
    // Tapped here, not in the task: the tap delivers only what arrives
    // after it exists, and a task is not polled the moment it is
    // spawned. A dialog that opened in between was never answered, and
    // the page stayed blocked behind it.
    let mut rx = transport.tap_event_methods(
      &["Page.javascriptDialogOpening", "Page.javascriptDialogClosed"],
      session_id.as_deref(),
    );
    tokio::spawn(async move {
      while let Some(message) = next_of(&mut rx, session_id.as_deref()).await {
        let opened = match message.event() {
          // Playwright's `crPage._onDialogClosed`: a dialog the browser
          // closed without us still closes.
          Some(CdpEvent::PageJavascriptDialogClosed(_)) => {
            dialog_manager.closed_in_browser();
            continue;
          },
          Some(CdpEvent::PageJavascriptDialogOpening(opened)) => opened,
          _ => continue,
        };

        // Build the responder: a closure that translates the user's
        // accept/dismiss into CDP `Page.handleJavaScriptDialog`. The
        // closure captures an `Arc` of the transport + session id so
        // it stays valid across the dialog's lifetime.
        let responder_transport = Arc::clone(&transport);
        let responder_session = session_id.clone();
        let responder: crate::dialog::DialogResponder = Arc::new(move |response| {
          let transport = Arc::clone(&responder_transport);
          let session = responder_session.clone();
          Box::pin(async move {
            let (accept, prompt_text) = match response {
              crate::dialog::DialogResponse::Accept { prompt_text } => (true, prompt_text),
              crate::dialog::DialogResponse::Dismiss => (false, None),
            };
            transport
              .send(
                session.as_deref(),
                &HandleJavaScriptDialog {
                  accept,
                  prompt_text: prompt_text.as_deref(),
                },
              )
              .await
              .map(|_| ())
          })
        });

        crate::backend::shared_page::dispatch_dialog_event(
          &page_backref,
          &dialog_manager,
          &dialog_log,
          name_of(opened.r#type),
          opened.message.clone(),
          opened.default_prompt.clone().unwrap_or_default(),
          responder,
        )
        .await;
      }
    })
    .abort_handle()
  }

  /// Listen for `Browser.downloadWillBegin` / `Browser.downloadProgress`
  /// CDP events on this page and dispatch them through the page's
  /// [`crate::download::DownloadManager`].
  ///
  /// Sequence matters: subscribe to the event stream **before**
  /// sending `Browser.setDownloadBehavior`. A fast `<a download>` click
  /// can trigger `Browser.downloadWillBegin` before the configuration
  /// reply lands; subscribing after would race the event. Same
  /// rationale as the file-chooser listener's
  /// `setInterceptFileChooserDialog` ordering.
  ///
  /// Behaviour: `allowAndName` so Chrome writes each download to
  /// `<downloadPath>/<guid>` instead of the server's suggested name
  /// (protects tests against filename collisions on parallel downloads
  /// sharing a tempdir and matches Playwright's own behaviour at
  /// `server/chromium/crBrowser.ts:354`). `eventsEnabled: true` so
  /// `downloadProgress` fires terminal-state events — without it we'd
  /// never resolve `path()`.
  ///
  /// Filtering: `Browser.downloadWillBegin` carries `frameId`. We
  /// claim events whose `frameId` matches our page's main frame id
  /// (populated by the navigation path) so a multi-page browser doesn't
  /// cross-wire downloads. When a download fires before we've cached a
  /// main-frame id, we accept it optimistically — matches Playwright's
  /// `_findOwningPage` behaviour, which also falls through when it
  /// cannot resolve the frame.
  fn spawn_download_listener(
    transport: Arc<CdpTransport>,
    session_id: Option<Arc<str>>,
    browser_context_id: Option<Arc<str>>,
    download_manager: crate::download::DownloadManager,
    downloads_dir: Arc<DownloadsDir>,
    page_backref: crate::backend::PageBackref,
  ) -> tokio::task::AbortHandle {
    // Subscribe FIRST, and before the task exists, to avoid racing any
    // future enable reply: a task is not polled the moment it is spawned.
    let mut rx = transport.tap_event_domains(&["Browser"], session_id.as_deref());
    tokio::spawn(async move {
      // We do NOT fire `Browser.setDownloadBehavior` here. Mirrors
      // Playwright's lazy pattern: download behaviour is configured
      // when a `download` listener registers (`page.on('download', ...)`,
      // `wait_for_event`) — see `enable_download_behavior` below.
      // Saves one RTT per page when no test uses downloads. Note:
      // `apply_context_options` still fires `setDownloadBehavior` when
      // the `BrowserContextOptions.accept_downloads` field is
      // explicitly set, so opt-in callers keep working.
      while let Some(message) = rx.recv().await {
        // `Browser.downloadWillBegin` / `Browser.downloadProgress` fire
        // on the root browser session (no `sessionId`) when
        // `eventsEnabled: true`. Accept events whose `sessionId` is absent
        // OR matches ours — CDP's flatten-mode behaviour varies by Chrome
        // version and we want to cover both.
        if let (Some(expected), Some(got)) = (session_id.as_deref(), message.session())
          && got != expected
        {
          continue;
        }
        match message.event() {
          Some(CdpEvent::BrowserDownloadWillBegin(event)) => Self::on_download_will_begin(
            event,
            &transport,
            session_id.as_ref(),
            browser_context_id.as_ref(),
            &download_manager,
            &downloads_dir,
            &page_backref,
          ),
          Some(CdpEvent::BrowserDownloadProgress(event)) => {
            Self::on_download_progress(event, &download_manager, &downloads_dir);
          },
          _ => {},
        }
      }
    })
    .abort_handle()
  }

  fn on_download_will_begin(
    event: &DownloadWillBeginEvent,
    transport: &Arc<CdpTransport>,
    session_id: Option<&Arc<str>>,
    browser_context_id: Option<&Arc<str>>,
    download_manager: &crate::download::DownloadManager,
    downloads_dir: &DownloadsDir,
    page_backref: &crate::backend::PageBackref,
  ) {
    let guid = event.guid.clone();

    // Build the canceler that issues `Browser.cancelDownload`.
    let transport_c = Arc::clone(transport);
    let session_c = session_id.cloned();
    let ctx_c = browser_context_id.cloned();
    let guid_for_cancel = guid.clone();
    let canceler: crate::download::DownloadCanceler = Arc::new(move || {
      let transport = Arc::clone(&transport_c);
      let session = session_c.clone();
      let ctx = ctx_c.clone();
      let guid = guid_for_cancel.clone();
      Box::pin(async move {
        transport
          .send(
            session.as_deref(),
            &CancelDownload {
              guid: &guid,
              browser_context_id: ctx.as_deref(),
            },
          )
          .await
          .map(|_| ())
          .map_err(|e| crate::error::FerriError::protocol("Browser.cancelDownload", e.to_string()))
      })
    });

    crate::backend::shared_page::dispatch_download_started(
      page_backref,
      download_manager,
      guid,
      event.url.clone(),
      event.suggested_filename.clone(),
      downloads_dir.path().to_path_buf(),
      canceler,
    );
  }

  fn on_download_progress(
    event: &DownloadProgressEvent,
    download_manager: &crate::download::DownloadManager,
    downloads_dir: &DownloadsDir,
  ) {
    let guid = event.guid.clone();
    match event.state {
      DownloadProgressState::Completed => {
        if let Some(d) = download_manager.take_for_guid(&guid) {
          match downloads_dir.remote.get() {
            None => d.report_finished(None, None),
            // The file is on the browser's machine. It is brought
            // here before the download counts as finished, off
            // this task so later events are not held up.
            Some(remote) => {
              let fetched = (remote.fetch)(guid.clone(), downloads_dir.path().join(&guid));
              tokio::spawn(async move {
                let error = fetched.await.err().map(|error| error.to_string());
                d.report_finished(None, error);
              });
            },
          }
        }
      },
      DownloadProgressState::Canceled => {
        if let Some(d) = download_manager.take_for_guid(&guid) {
          download_manager.report_canceled(&d, "canceled");
        }
      },
      DownloadProgressState::InProgress | DownloadProgressState::Unknown => {},
    }
  }

  pub(super) fn context_observer(&self) -> transport::FrameStateObserver {
    let (calls, answer_calls) = crate::backend::BindingCalls::new();
    let transport = Arc::downgrade(&self.transport);
    let exposed = Arc::clone(&self.exposed_fns);
    let session_id = self.session_id.clone();
    let worker = tokio::spawn(answer_calls);
    let called = move |call| {
      let Some(transport) = transport.upgrade() else { return };
      let (exposed, session_id) = (Arc::clone(&exposed), session_id.clone());
      calls.push(async move { Self::answer_call(call, &exposed, &transport, session_id.as_deref()).await });
    };
    self
      .listener_tasks
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .push(worker.abort_handle());
    let contexts = Arc::clone(&self.frame_contexts);
    let utility = Arc::clone(&self.utility_contexts);
    let notify = Arc::clone(&self.frame_contexts_notify);
    let target = Arc::clone(&self.target_id);
    Arc::new(move |message| {
      if let Some(event) = message.event() {
        Self::handle_tracker_event(event, &contexts, &utility, &notify, &target, &called);
      }
    })
  }

  pub(super) fn handle_tracker_event(
    event: &CdpEvent,
    frame_contexts: &Arc<std::sync::RwLock<FxHashMap<String, i64>>>,
    utility_contexts: &Arc<std::sync::RwLock<FxHashMap<String, i64>>>,
    contexts_notify: &Arc<tokio::sync::Notify>,
    target_id: &Arc<str>,
    called: &impl Fn(BindingCall),
  ) {
    match event {
      CdpEvent::RuntimeExecutionContextCreated(ev) => {
        let Some((frame_id, is_default)) = context_frame(&ev.context) else {
          return;
        };
        let contexts = match (is_default, ev.context.name == UTILITY_WORLD) {
          (true, _) => frame_contexts,
          (false, true) => utility_contexts,
          (false, false) => return,
        };
        contexts
          .write()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .insert(frame_id.to_string(), ev.context.id);
        if is_default {
          contexts_notify.notify_waiters();
        }
      },
      CdpEvent::RuntimeExecutionContextDestroyed(ev) => {
        let ctx_id = ev.execution_context_id;
        let mut contexts = frame_contexts
          .write()
          .unwrap_or_else(std::sync::PoisonError::into_inner);
        contexts.retain(|_, &mut v| v != ctx_id);
        drop(contexts);
        utility_contexts
          .write()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .retain(|_, &mut v| v != ctx_id);
      },
      CdpEvent::RuntimeExecutionContextsCleared => {
        frame_contexts
          .write()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .clear();
        utility_contexts
          .write()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .clear();
      },
      CdpEvent::RuntimeBindingCalled(event) => {
        let contexts = frame_contexts.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(call) = Self::parse_binding_called(event, &contexts, target_id) {
          drop(contexts);
          called(call);
        }
      },
      CdpEvent::PageFrameDetached(ev) => {
        frame_contexts
          .write()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .remove(&ev.frame_id);
        utility_contexts
          .write()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .remove(&ev.frame_id);
      },
      _ => {},
    }
  }
}

/// What a worker's session reports besides its replies.
pub(super) enum WorkerOutput {
  Console(crate::console_message::ConsoleCall),
  Exception(Box<ExceptionDetails>),
}

/// Hand what `worker` logs and throws to `deliver`, in order, until it
/// closes. Chromium replays what it logged before `Runtime.enable`, so
/// nothing is lost however late this starts.
pub(super) fn follow_worker<F, D>(transport: &Arc<CdpTransport>, worker: &crate::worker::Worker, deliver: D)
where
  D: Fn(crate::worker::Worker, WorkerOutput) -> F + Send + 'static,
  F: std::future::Future<Output = ()> + Send,
{
  let session: Arc<str> = Arc::from(worker.id());
  let mut output =
    transport.tap_event_methods(&["Runtime.consoleAPICalled", "Runtime.exceptionThrown"], Some(&session));
  let (transport, worker) = (Arc::clone(transport), worker.clone());
  tokio::spawn(async move {
    let enabled = transport.send(Some(&session), &Enable {}).await;
    if let Err(error) = enabled {
      tracing::debug!("worker console: {error}");
      return;
    }
    loop {
      let event = tokio::select! {
        biased;
        event = output.recv() => event,
        () = worker.closed() => None,
      };
      let Some(message) = event else { break };
      if message.session() != Some(&*session) {
        continue;
      }
      match message.event() {
        Some(CdpEvent::RuntimeExceptionThrown(thrown)) => {
          deliver(
            worker.clone(),
            WorkerOutput::Exception(Box::new(thrown.exception_details.clone())),
          )
          .await;
        },
        Some(CdpEvent::RuntimeConsoleAPICalled(call)) => {
          deliver(
            worker.clone(),
            WorkerOutput::Console(console_call(call, Some(&session))),
          )
          .await;
        },
        _ => {},
      }
    }
  });
}

/// Read a `Runtime.consoleAPICalled` made in `session`.
fn console_call(event: &ConsoleAPICalledEvent, session: Option<&Arc<str>>) -> crate::console_message::ConsoleCall {
  let args = event
    .args
    .iter()
    .map(|arg| crate::console_message::ConsoleArg {
      backing: remote::backing(arg, session),
      is_node: remote::is_node(arg),
      preview: remote::preview(arg),
    })
    .collect();
  crate::console_message::ConsoleCall {
    kind: match event.r#type {
      ConsoleAPICalledType::Unknown => "log".to_string(),
      kind => name_of(kind),
    },
    explicit_text: None,
    args,
    location: remote::location(event.stack_trace.as_ref()),
    stack_trace: remote::stack_frames(event.stack_trace.as_ref()),
    timestamp: f64_to_u64_saturating(event.timestamp),
  }
}
