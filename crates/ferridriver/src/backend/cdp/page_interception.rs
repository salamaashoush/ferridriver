//! `CdpPage` init scripts, exposed bindings, recording, lifecycle, Fetch interception, and handle disposal.

use ferridriver_cdp_proto::fetch::{
  AuthChallengeResponse, AuthChallengeSource, AuthRequiredEvent, ContinueRequest, ContinueWithAuth, Disable, Enable,
  FailRequest, FulfillRequest, HeaderEntry, RequestPattern, RequestPausedEvent, RequestStage, Response as AuthAnswer,
};
use ferridriver_cdp_proto::network::{ErrorReason, SetCacheDisabled};
use ferridriver_cdp_proto::runtime::{AddBinding, BindingCalledEvent};
use ferridriver_cdp_proto::{CdpEvent, page, target};
use ferridriver_types::protocol::name_of;

use super::*;

fn abort_reason(reason: &str) -> ErrorReason {
  match reason.to_lowercase().as_str() {
    "aborted" => ErrorReason::Aborted,
    "accessdenied" => ErrorReason::AccessDenied,
    "addressunreachable" => ErrorReason::AddressUnreachable,
    "blockedbyclient" => ErrorReason::BlockedByClient,
    "connectionfailed" => ErrorReason::ConnectionFailed,
    "connectionrefused" => ErrorReason::ConnectionRefused,
    "connectionreset" => ErrorReason::ConnectionReset,
    "internetdisconnected" => ErrorReason::InternetDisconnected,
    "namenotresolved" => ErrorReason::NameNotResolved,
    "timedout" => ErrorReason::TimedOut,
    _ => ErrorReason::Failed,
  }
}

/// The binding every exposed function is called through.
pub(super) const BINDING: AddBinding<'static> = AddBinding {
  name: "__fd_binding__",
  execution_context_id: None,
  execution_context_name: None,
};

impl CdpPage {
  // ---- Init Scripts ----

  /// # Errors
  ///
  /// Returns an error if `Page.addScriptToEvaluateOnNewDocument` fails on any of the page's renderers.
  pub async fn add_init_script(&self, source: &str) -> Result<String> {
    self.install_init_script(source).await
  }

  /// # Errors
  ///
  /// Returns an error if `Page.removeScriptToEvaluateOnNewDocument` fails on any of the page's renderers.
  pub async fn remove_init_script(&self, identifier: &str) -> Result<()> {
    self.uninstall_init_script(identifier).await
  }

  // ---- Exposed Functions ----

  /// The JS source for the binding controller injected as an init script.
  pub const BINDING_CONTROLLER_JS: &'static str = crate::backend::common::BINDING_CONTROLLER_JS;

  /// Arm the page-side binding channel (`Runtime.addBinding` + the
  /// `__fd_bc` controller). The synchronous context observer associates
  /// each binding call with its frame before queuing the callback, so later
  /// context changes cannot reattribute an earlier call.
  async fn ensure_binding_channel(&self) -> Result<()> {
    // Hold the lock across the whole bootstrap so a concurrent caller
    // blocks here until `__fd_bc` is actually defined, instead of racing
    // ahead to `__fd_bc.add(...)` against an undefined controller.
    let mut initialized = self.binding_initialized.lock().await;
    if *initialized {
      return Ok(());
    }
    self.send_typed(&BINDING).await?;
    for renderer in &self.renderer_pages() {
      renderer.send_typed(&BINDING).await?;
    }
    self.add_init_script(Self::BINDING_CONTROLLER_JS).await?;
    self.evaluate_in_renderer_frames(Self::BINDING_CONTROLLER_JS).await?;
    *initialized = true;
    Ok(())
  }

  /// Parse one `Runtime.bindingCalled` into a dispatchable call. Frame
  /// resolution happens here, inline in the wire observer, so it reads a
  /// `frame_contexts` map that is exactly as up to date as the wire —
  /// an iframe's first binding call must not resolve against a map that
  /// has not seen its `executionContextCreated` yet.
  pub(super) fn parse_binding_called(
    called: &BindingCalledEvent,
    frame_contexts: &FxHashMap<String, i64>,
    main_frame_id: &Arc<str>,
  ) -> Option<BindingCall> {
    if called.name != BINDING.name {
      return None;
    }
    let payload: serde_json::Value = serde_json::from_str(&called.payload).unwrap_or_default();
    let fn_name = payload.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let seq = payload.get("seq").and_then(serde_json::Value::as_u64).unwrap_or(0);
    let args: Vec<serde_json::Value> = payload
      .get("args")
      .and_then(|v| v.as_array())
      .cloned()
      .unwrap_or_default();

    // Resolve the calling frame from the event's execution context:
    // iframe callers arrive on their own (default) context. Unmapped
    // contexts (isolated worlds, workers) fall back to the main frame.
    let ctx_id = called.execution_context_id;
    let source_frame = frame_contexts
      .iter()
      .find_map(|(frame, &context)| (context == ctx_id).then(|| frame.clone()))
      .unwrap_or_else(|| main_frame_id.to_string());
    Some(BindingCall {
      fn_name,
      seq,
      args,
      ctx_id,
      source: crate::events::BindingSource {
        context: String::new(),
        page: main_frame_id.to_string(),
        frame: source_frame,
        live: None,
      },
    })
  }

  /// Invoke one exposed binding and hand its result back to the page.
  ///
  /// Called from the serial dispatch task, and it drives the callback up
  /// to its FIRST SUSPENSION there before handing the rest off. That is
  /// the whole trick: whatever a callback does synchronously (the common
  /// case — `page.exposeFunction('log', msg => log.push(msg))` enqueues
  /// its VM job on first poll) happens in wire order, while a callback
  /// that awaits does not block the calls behind it. Awaiting each
  /// callback to completion instead deadlocks the WebSocket router,
  /// whose handler evaluates into the page and thereby provokes the NEXT
  /// binding call before it returns.
  pub(super) async fn run_binding_call(
    call: BindingCall,
    fns: &Arc<tokio::sync::RwLock<FxHashMap<String, crate::backend::PageBinding>>>,
    transport: &Arc<CdpTransport>,
    session_id: Option<&Arc<str>>,
  ) {
    let BindingCall {
      fn_name,
      seq,
      args,
      ctx_id,
      source,
    } = call;
    // Resolve in the CALLING context — each frame has its own
    // `__fd_bc` controller; delivering to the main frame's default
    // context would leave an iframe caller's promise pending forever.
    let deliver = {
      let transport = Arc::clone(transport);
      let sid = session_id.cloned();
      move |deliver_js: String| {
        tokio::spawn(async move {
          let evaluate = Evaluate {
            expression: &deliver_js,
            context_id: Some(ctx_id),
            ..Evaluate::default()
          };
          let _ = transport.send(sid.as_deref(), &evaluate).await;
        });
      }
    };
    let Some(callback) = fns.read().await.get(&fn_name).cloned() else {
      deliver(crate::backend::binding_settle_js(
        seq,
        &Err(format!("Function not found: {fn_name}")),
      ));
      return;
    };
    let resolve_js = move |result: &std::result::Result<String, String>| crate::backend::binding_settle_js(seq, result);
    let mut fut = Box::pin(callback(source, args));
    match futures::poll!(fut.as_mut()) {
      std::task::Poll::Ready(result) => deliver(resolve_js(&result)),
      std::task::Poll::Pending => {
        tokio::spawn(async move {
          let result = fut.await;
          deliver(resolve_js(&result));
        });
      },
    }
  }

  /// # Errors
  ///
  /// Returns an error if the binding channel cannot be set up, or registering the binding as an init script
  /// or in the current frames fails.
  pub async fn expose_binding(&self, name: &str, binding: crate::backend::PageBinding) -> Result<()> {
    self.ensure_binding_channel().await?;
    self.exposed_fns.write().await.insert(name.to_string(), binding);
    let register_js = format!("globalThis.__fd_bc.add('{}')", crate::backend::js_escape(name));
    let script = self.add_init_script(&register_js).await?;
    if let Some(earlier) = self.exposed_by_script(name, script) {
      self.remove_init_script(&earlier).await?;
    }
    self.evaluate_in_renderer_frames(&register_js).await?;
    Ok(())
  }

  /// [`Self::expose_binding`] for a page whose FIRST document has not
  /// run yet (a popup parked on `waitForDebuggerOnStart`). Only the
  /// paused-safe half is sent — `Runtime.addBinding` plus the
  /// controller/registration init scripts, which the first document
  /// executes at document-start. The live-document `Runtime.evaluate`
  /// installs are skipped: they would block until resume and deadlock
  /// the popup pump. Mirrors Playwright's `CRPage` binding install,
  /// which is init-script-only for exactly this reason.
  pub(crate) async fn expose_binding_pre_doc(&self, name: &str, binding: crate::backend::PageBinding) -> Result<()> {
    {
      let mut initialized = self.binding_initialized.lock().await;
      if !*initialized {
        self.configure(BINDING).await?;
        self.add_init_script(Self::BINDING_CONTROLLER_JS).await?;
        // The first document runs the controller init script, so
        // later `expose_binding` calls (post-resume) can evaluate
        // `__fd_bc.add` into it directly.
        *initialized = true;
      }
    }
    self.exposed_fns.write().await.insert(name.to_string(), binding);
    let register_js = format!("globalThis.__fd_bc.add('{}')", crate::backend::js_escape(name));
    let script = self.add_init_script(&register_js).await?;
    if let Some(earlier) = self.exposed_by_script(name, script) {
      self.remove_init_script(&earlier).await?;
    }
    // Best-effort live-document install, spawned so a still-paused
    // target cannot stall the pump: on the pause-held path the eval
    // completes right after resume; on the watchdog-resumed path it
    // covers the already-running document (the controller init script
    // guards double-install).
    let this = self.clone();
    let controller_and_register = format!("{};{register_js}", Self::BINDING_CONTROLLER_JS);
    tokio::spawn(async move {
      let _ = this.evaluate(&controller_and_register).await;
    });
    Ok(())
  }

  /// Register a binding the page reaches only through
  /// `__playwright__binding__controller__.callBinding`, never as a global:
  /// the callback behind a function passed as an argument.
  ///
  /// # Errors
  ///
  /// Returns an error if the binding channel cannot be set up.
  pub async fn expose_callback(&self, name: &str, binding: crate::backend::PageBinding) -> Result<()> {
    self.ensure_binding_channel().await?;
    self.exposed_fns.write().await.insert(name.to_string(), binding);
    Ok(())
  }

  /// [`Self::expose_callback`] for a page whose first document has not run
  /// yet: the controller arrives with that document's init scripts.
  pub(crate) async fn expose_callback_pre_doc(&self, name: &str, binding: crate::backend::PageBinding) -> Result<()> {
    {
      let mut initialized = self.binding_initialized.lock().await;
      if !*initialized {
        self.configure(BINDING).await?;
        self.add_init_script(Self::BINDING_CONTROLLER_JS).await?;
        *initialized = true;
      }
    }
    self.exposed_fns.write().await.insert(name.to_string(), binding);
    Ok(())
  }

  pub async fn remove_callback(&self, name: &str) {
    self.exposed_fns.write().await.remove(name);
  }

  /// # Errors
  ///
  /// Returns an error if removing the binding from the current frames, or from the documents to come, fails.
  pub async fn remove_exposed_function(&self, name: &str) -> Result<()> {
    self.exposed_fns.write().await.remove(name);
    if let Some(script) = self.take_exposed_script(name) {
      self.remove_init_script(&script).await?;
    }
    let js = format!(
      "if(globalThis.__fd_bc)globalThis.__fd_bc.del('{}')",
      crate::backend::js_escape(name)
    );
    self.evaluate_in_renderer_frames(&js).await?;
    Ok(())
  }

  // ---- Native recording ----

  /// Starts Chromium's own recorder on this page; `None` sends the caller
  /// to the screencast instead.
  pub(crate) async fn start_screen_recording(
    &self,
    params: recording::RecordingParams,
  ) -> Option<tokio::sync::watch::Receiver<Option<recording::Recorded>>> {
    if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
      return None;
    }
    self
      .screen_recorder
      .start(&self.transport, &self.target_id, params)
      .await
  }

  /// Stops this page's native recording and hands over its MP4. Called
  /// before anything closes the page's target, which takes the recording
  /// with it.
  pub(crate) async fn finish_screen_recording(&self) {
    self.screen_recorder.finish(&self.transport).await;
  }

  // ---- Lifecycle ----

  /// # Errors
  ///
  /// Never fails: a rejected `Page.close` or `Target.closeTarget` is ignored, since the page is being torn
  /// down either way, and the `Result` keeps the signature every backend shares.
  pub async fn close_page(&self, opts: crate::options::PageCloseOptions) -> Result<()> {
    if opts.run_before_unload == Some(true) {
      // Whether it closes is for the page's user to say; the target's end
      // is what tells.
      self.finish_screen_recording().await;
      let ask = page::Close {};
      if let Err(error) = self.transport.send(self.session_id.as_deref(), &ask).await {
        tracing::debug!(%error, "the page was closed already");
      }
      return Ok(());
    }
    if self.closed.swap(true, std::sync::atomic::Ordering::SeqCst) {
      self.dispose_local();
      return Ok(());
    }
    self.finish_screen_recording().await;
    // `Target.closeTarget` closes without asking, as Playwright's crPage.ts
    // does when `runBeforeUnload` is off.
    //
    // Context disposal is still handled by context.close() →
    // BrowserState::remove_context() → Target.disposeBrowserContext (one CDP
    // call kills the context + all its pages, matching Playwright's doClose).
    let _ = self
      .transport
      .send(
        None,
        &target::CloseTarget {
          target_id: &self.target_id,
        },
      )
      .await;
    self.announce_close();
    // The per-page listeners subscribe to transport-wide event
    // channels that outlive this page — abort them so a closed page
    // stops waking on every future CDP event and releases the state
    // its tasks pin (emitter senders, managers, logs). The `Close`
    // emitted above already sits in the broadcast ring, so page-event
    // subscribers (frame cache, page→context bridge) still observe it.
    self.dispose_local();
    Ok(())
  }

  /// Release everything this page holds on OUR side, without telling the
  /// browser anything.
  ///
  /// Used when the browser is already tearing the page down for us —
  /// `Target.disposeBrowserContext` kills every page in the context in one
  /// call, so sending `Target.closeTarget` per page would just add a
  /// round-trip per page to every context close. What that CDP call does
  /// NOT do is stop our own listeners: each page parks ~10 tasks on
  /// transport-wide taps, and every one holds an `Arc` clone of the
  /// transport. Left running they wake on every future CDP event for the
  /// life of the process, pin the page's emitter/logs/managers, and keep
  /// the transport (and its connection fd) alive after the browser is
  /// gone.
  pub fn dispose_local(&self) {
    if !self.closed.swap(true, std::sync::atomic::Ordering::SeqCst) {
      self.announce_close();
    }
    if let Ok(mut guard) = self.listener_tasks.lock() {
      for handle in guard.drain(..) {
        handle.abort();
      }
    }
    self.dispose_renderers();
    {
      let mut cache = self
        .frame_cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      let main = cache.main_frame_id();
      cache.detach_descendants(&main);
      cache.detach(&main);
    }
    if let Some(sid) = self.session_id.as_deref() {
      self.transport.unregister_session(sid);
    }
  }

  #[must_use]
  pub fn is_closed(&self) -> bool {
    self.closed.load(std::sync::atomic::Ordering::SeqCst)
  }

  // ---- Network Interception ----

  pub(super) async fn ensure_fetch_enabled(&self) -> Result<()> {
    self.ensure_fetch_enabled_current().await?;
    for renderer in &self.renderer_pages() {
      renderer.ensure_fetch_enabled_current().await?;
    }
    Ok(())
  }

  /// Build native CDP `Fetch.RequestPattern`s from the active routes. When
  /// every route is a glob and no auth credentials require intercepting all
  /// challenges, Chrome filters at the network stack and never pauses
  /// non-matching assets (images/fonts/CSS/scripts). Falls back to `"*"`
  /// whenever any route is `Any`, `Regex`, or `Predicate`, or auth handling
  /// is enabled.
  fn fetch_enable(routes: &[crate::route::RegisteredRoute], has_creds: bool, flavor: CdpFlavor) -> FetchEnable {
    let pattern = |url: String| RequestPattern {
      url_pattern: Some(url),
      request_stage: Some(RequestStage::Request),
      ..RequestPattern::default()
    };
    let everything = || FetchEnable {
      patterns: vec![pattern("*".to_string())],
      auth: has_creds,
    };
    if has_creds || routes.is_empty() {
      return everything();
    }
    let mut urls: Vec<String> = Vec::with_capacity(routes.len());
    for route in routes {
      let crate::url_matcher::UrlMatcher::Glob { pattern, .. } = &route.matcher else {
        return everything();
      };
      let Some(mut url) = glob_to_cdp_url_pattern(pattern) else {
        return everything();
      };
      // Lightpanda matches `Fetch.enable` urlPatterns against URLs that still
      // carry their `#fragment`, so a pattern not ending in `*` (e.g.
      // `*/fx/landed`) would skip `http://.../fx/landed#part`.
      if flavor.is_lightpanda() && !url.ends_with('*') {
        url.push('*');
      }
      if !urls.contains(&url) {
        urls.push(url);
      }
    }
    FetchEnable {
      patterns: urls.into_iter().map(pattern).collect(),
      auth: false,
    }
  }

  pub(super) async fn ensure_fetch_enabled_current(&self) -> Result<()> {
    let _transition = self.fetch.transition.lock().await;
    let has_creds = self.http_credentials.read().await.is_some() || self.proxy_credentials.read().await.is_some();
    let enable = {
      let routes = self.routes.read().await;
      Self::fetch_enable(&routes, has_creds, self.flavor)
    };
    if self.fetch.enabled.load(std::sync::atomic::Ordering::SeqCst) {
      let unchanged = self
        .fetch
        .last_enable
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        == Some(&enable);
      if unchanged {
        return Ok(());
      }
      // Patterns or auth handling changed: re-enable with the updated pattern set.
      self.send_typed(&enable.command()).await?;
      *self
        .fetch
        .last_enable
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(enable);
      return Ok(());
    }

    let handle = Self::spawn_fetch_listener(
      Arc::clone(&self.transport),
      self.session_id.clone(),
      Arc::clone(&self.routes),
      Credentials {
        server: Arc::clone(&self.http_credentials),
        proxy: Arc::clone(&self.proxy_credentials),
      },
    );
    // Dedicated slot so the disable path can abort exactly this loop;
    // also on `listener_tasks` for page-close cleanup (abort is
    // idempotent). A stale handle in the slot is already-aborted.
    if let Ok(mut slot) = self.fetch.interceptor.lock() {
      *slot = Some(handle.clone());
    }
    if let Ok(mut guard) = self.listener_tasks.lock() {
      guard.push(handle.clone());
    }
    // A request the renderer answers from its memory cache never reaches
    // the network, so no route would see it.
    let _ = self.configure(SetCacheDisabled { cache_disabled: true }).await;
    if self.setup.is_paused() {
      // A popup in a browsing instance of its own (`noopener`) answers
      // nothing until it runs. Waiting here for the answer resumed it, and
      // its first request left before interception was on.
      self.fetch.enabled.store(true, std::sync::atomic::Ordering::SeqCst);
      *self
        .fetch
        .last_enable
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(enable.clone());
      let fetch = Arc::clone(&self.fetch);
      let transport = Arc::clone(&self.transport);
      let session = self.session_id.clone();
      return self
        .setup
        .write(Box::pin(async move {
          let answer = transport.send(session.as_deref(), &enable.command()).await;
          if answer.is_err() {
            fetch.enabled.store(false, std::sync::atomic::Ordering::SeqCst);
            *fetch
              .last_enable
              .lock()
              .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            handle.abort();
          }
          answer.map(|_| ())
        }))
        .await;
    }
    if let Err(error) = self.send_typed(&enable.command()).await {
      self.fetch.enabled.store(false, std::sync::atomic::Ordering::SeqCst);
      handle.abort();
      return Err(error);
    }

    *self
      .fetch
      .last_enable
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(enable);
    self.fetch.enabled.store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(())
  }

  pub(super) fn spawn_fetch_listener(
    transport: Arc<CdpTransport>,
    session_id: Option<Arc<str>>,
    routes: Arc<tokio::sync::RwLock<Vec<crate::route::RegisteredRoute>>>,
    credentials: Credentials,
  ) -> tokio::task::AbortHandle {
    // Subscribe before enabling Fetch: Chrome can pause a request before its enable reply.
    let rx = transport.tap_event_domains(&["Fetch"], session_id.as_deref());
    tokio::spawn(async move {
      Self::handle_fetch_events(transport, session_id, routes, credentials, rx).await;
    })
    .abort_handle()
  }

  /// `Fetch.disable` + tear down the interceptor loop. Both `unroute`
  /// paths call this when the last route goes away; leaving the loop
  /// alive would double-process `Fetch.requestPaused` after the next
  /// `route` call re-enables interception (see `fetch_interceptor`).
  async fn disable_fetch_interception(&self) {
    self.disable_fetch_interception_current().await;
    for renderer in &self.renderer_pages() {
      renderer.disable_fetch_interception_current().await;
    }
  }

  async fn disable_fetch_interception_current(&self) {
    let _transition = self.fetch.transition.lock().await;
    self.fetch.enabled.store(false, std::sync::atomic::Ordering::SeqCst);
    *self
      .fetch
      .last_enable
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    let _ = self.send_typed(&Disable {}).await;
    let _ = self.send_typed(&SetCacheDisabled { cache_disabled: false }).await;
    if let Ok(mut slot) = self.fetch.interceptor.lock()
      && let Some(handle) = slot.take()
    {
      handle.abort();
    }
  }

  async fn handle_fetch_events(
    transport: Arc<CdpTransport>,
    session_id: Option<Arc<str>>,
    routes: Arc<tokio::sync::RwLock<Vec<crate::route::RegisteredRoute>>>,
    credentials: Credentials,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<Arc<CdpMessage>>,
  ) {
    let mut attempted_auth = rustc_hash::FxHashSet::<String>::default();
    while let Some(message) = rx.recv().await {
      if session_id.is_some() && message.session() != session_id.as_deref() {
        continue;
      }
      match message.event() {
        Some(CdpEvent::FetchAuthRequired(event)) => {
          let answer = Self::auth_challenge_response(event, &credentials, &mut attempted_auth).await;
          // Spawned so the auth round-trip never stalls the loop —
          // while this listener is blocked the broadcast buffer fills,
          // and a lapped `Fetch.requestPaused` is a request Chrome
          // holds paused forever.
          let transport = Arc::clone(&transport);
          let session = session_id.clone();
          let request_id = event.request_id.clone();
          tokio::spawn(async move {
            let answer = ContinueWithAuth {
              request_id: &request_id,
              auth_challenge_response: answer,
            };
            let _ = transport.send(session.as_deref(), &answer).await;
          });
        },
        Some(CdpEvent::FetchRequestPaused(event)) => {
          Self::on_request_paused(event, &transport, session_id.as_ref(), &routes).await;
        },
        _ => {},
      }
    }
  }

  /// The `authChallengeResponse` for a `Fetch.authRequired`.
  ///
  /// Playwright answers with the first entry bound to no origin or to
  /// the request's (`crNetworkManager.ts::_onAuthRequired`). When none
  /// matches, the browser's default stands and the 401 surfaces, rather
  /// than credentials going to a host they were not meant for. A
  /// challenge from the proxy is answered only with the proxy's own
  /// credentials, never the website's, and each source gets one attempt
  /// per request.
  async fn auth_challenge_response(
    event: &AuthRequiredEvent,
    credentials: &Credentials,
    attempted_auth: &mut rustc_hash::FxHashSet<String>,
  ) -> AuthChallengeResponse {
    let answer = |response| AuthChallengeResponse {
      response,
      username: None,
      password: None,
    };
    let provide = |entry: &crate::options::HttpCredentials| AuthChallengeResponse {
      response: AuthAnswer::ProvideCredentials,
      username: Some(entry.username.clone()),
      password: Some(entry.password.clone()),
    };
    let from_proxy = event.auth_challenge.source == Some(AuthChallengeSource::Proxy);
    let attempt = format!("{}:{}", event.request_id, if from_proxy { "proxy" } else { "server" });
    if from_proxy {
      let proxy = credentials.proxy.read().await.clone();
      return match proxy {
        Some(_) if !attempted_auth.insert(attempt) => answer(AuthAnswer::CancelAuth),
        Some(entry) => provide(&entry),
        None => answer(AuthAnswer::Default),
      };
    }
    let creds = credentials.server.read().await;
    let Some(list) = creds.as_deref() else {
      return answer(AuthAnswer::CancelAuth);
    };
    match crate::options::matching_http_credentials(list, &event.request.url) {
      // A second challenge for one request means the credentials
      // were refused; answering again would never end.
      Some(_) if !attempted_auth.insert(attempt) => answer(AuthAnswer::CancelAuth),
      Some(entry) => provide(entry),
      None => answer(AuthAnswer::Default),
    }
  }

  async fn on_request_paused(
    event: &RequestPausedEvent,
    transport: &Arc<CdpTransport>,
    session_id: Option<&Arc<str>>,
    routes: &Arc<tokio::sync::RwLock<Vec<crate::route::RegisteredRoute>>>,
  ) {
    let request = &event.request;
    // Lightpanda includes the `#fragment`.
    let url = request.url.split('#').next().unwrap_or_default();

    // Cheap pre-check under a read lock — the request is only copied when
    // at least one live route matches.
    let has_match = {
      let guard = routes.read().await;
      crate::route::any_matching_route(&guard, url)
    };

    let transport2 = Arc::clone(transport);
    let sid2 = session_id.cloned();
    let request_id = event.request_id.clone();
    if has_match {
      let intercepted = crate::route::InterceptedRequest {
        request_id: request_id.clone(),
        url: url.to_string(),
        method: request.method.clone(),
        headers: request.headers.clone().into_iter().collect(),
        post_data: request.post_data.clone(),
        resource_type: name_of(event.resource_type),
      };

      // Each paused request is resolved on its own task. Running the
      // user handler + resolution round-trip inline serialized every
      // intercepted request behind the slowest handler AND stalled
      // this listener — once the broadcast buffer lapped, a dropped
      // `Fetch.requestPaused` was a request that never continued
      // (permanent page hang). `run_route_chain` consumes each
      // handler's `times` budget under the routes write lock, so the
      // budget stays correct across concurrent requests. WebKit's
      // interception listener spawns the same way
      // (`webkit/events.rs::handle_request_intercepted`).
      let routes2 = Arc::clone(routes);
      tokio::spawn(async move {
        let action = crate::route::run_route_chain(&routes2, intercepted).await;
        Self::execute_route_action(&transport2, sid2.as_deref(), &request_id, Some(action)).await;
      });
    } else {
      // No matching route — continue on a spawned task so even the
      // plain-continue round-trip can't back the listener up under
      // a request burst.
      tokio::spawn(async move {
        let _ = transport2
          .send(
            sid2.as_deref(),
            &ContinueRequest {
              request_id: &request_id,
              ..ContinueRequest::default()
            },
          )
          .await;
      });
    }
  }

  async fn execute_route_action(
    transport: &CdpTransport,
    session_id: Option<&str>,
    request_id: &str,
    action: Option<crate::route::RouteAction>,
  ) {
    match action {
      Some(crate::route::RouteAction::Fulfill(resp)) => {
        let body_b64 = base64::engine::general_purpose::STANDARD.encode(&resp.body);
        let hdrs: Vec<HeaderEntry> = resp
          .effective_headers()
          .into_iter()
          .map(|(name, value)| HeaderEntry { name, value })
          .collect();
        let _ = transport
          .send(
            session_id,
            &FulfillRequest {
              request_id,
              response_code: resp.status.into(),
              response_phrase: Some(crate::route::status_text(resp.status)),
              response_headers: Some(&hdrs),
              body: Some(&body_b64),
              ..FulfillRequest::default()
            },
          )
          .await;
      },
      // `Fallback` is consumed inside `run_route_chain`; if one leaks
      // here (chain bypassed), treat it as a continue with its overrides.
      Some(crate::route::RouteAction::Continue(overrides) | crate::route::RouteAction::Fallback(overrides)) => {
        let hdrs: Option<Vec<HeaderEntry>> = overrides.headers.as_ref().map(|headers| {
          headers
            .iter()
            .map(|(k, v)| HeaderEntry {
              name: k.clone(),
              value: v.clone(),
            })
            .collect()
        });
        let post_data_b64 = overrides
          .post_data
          .as_ref()
          .map(|post_data| base64::engine::general_purpose::STANDARD.encode(post_data));
        let _ = transport
          .send(
            session_id,
            &ContinueRequest {
              request_id,
              url: overrides.url.as_deref(),
              method: overrides.method.as_deref(),
              headers: hdrs.as_deref(),
              post_data: post_data_b64.as_deref(),
              ..ContinueRequest::default()
            },
          )
          .await;
      },
      Some(crate::route::RouteAction::Abort(reason)) => {
        let error_reason = abort_reason(&reason);
        let _ = transport
          .send(
            session_id,
            &FailRequest {
              request_id,
              error_reason,
            },
          )
          .await;
      },
      // `PredicateRejected` is chain-internal — `run_route_chain`
      // refunds the budget and keeps walking, so it can never surface
      // here; if it ever leaks, fail open like an unhandled route.
      Some(crate::route::RouteAction::PredicateRejected) | None => {
        let _ = transport
          .send(
            session_id,
            &ContinueRequest {
              request_id,
              ..ContinueRequest::default()
            },
          )
          .await;
      },
    }
  }

  /// Shared transport handle + target id for attaching a public raw
  /// [`crate::cdp_session::CdpSession`] to this page's target.
  #[must_use]
  pub fn session_parts(&self) -> (Arc<CdpTransport>, &str) {
    (Arc::clone(&self.transport), &self.target_id)
  }

  /// Transport flavour (`CdpPipe` or `CdpWs`) behind this page.
  #[must_use]
  pub(crate) fn backend_kind(&self) -> super::super::BackendKind {
    self.transport.kind()
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Fetch.enable` on this page or one of its renderers, the target has
  /// closed, or the command outlives its time budget.
  pub async fn route(&self, route: crate::route::RegisteredRoute) -> Result<()> {
    self.routes.write().await.push(route);
    self.ensure_fetch_enabled().await
  }

  /// # Errors
  ///
  /// Never fails; the `Result` keeps the signature every backend shares.
  pub async fn unroute(
    &self,
    matcher: &crate::url_matcher::UrlMatcher,
    scope: crate::route::RouteScope,
    handler_id: Option<usize>,
  ) -> Result<()> {
    if scope.is_internal() {
      return Ok(());
    }
    let now_empty = {
      let mut routes = self.routes.write().await;
      crate::route::remove_routes(&mut routes, matcher, scope, handler_id);
      routes.is_empty()
    };
    if now_empty && self.fetch.enabled.load(std::sync::atomic::Ordering::SeqCst) {
      self.disable_fetch_interception().await;
    } else if !now_empty && self.fetch.enabled.load(std::sync::atomic::Ordering::SeqCst) {
      let _ = self.ensure_fetch_enabled().await;
    }
    Ok(())
  }

  /// # Errors
  ///
  /// Never fails; the `Result` keeps the signature every backend shares.
  pub async fn unroute_all(
    &self,
    _behavior: crate::options::UnrouteBehavior,
    scope: Option<crate::route::RouteScope>,
  ) -> Result<()> {
    if scope.is_some_and(crate::route::RouteScope::is_internal) {
      return Ok(());
    }
    let now_empty = {
      let mut routes = self.routes.write().await;
      crate::route::remove_all_routes(&mut routes, scope);
      routes.is_empty()
    };
    if now_empty && self.fetch.enabled.load(std::sync::atomic::Ordering::SeqCst) {
      self.disable_fetch_interception().await;
    } else if !now_empty && self.fetch.enabled.load(std::sync::atomic::Ordering::SeqCst) {
      let _ = self.ensure_fetch_enabled().await;
    }
    Ok(())
  }

  // ── Handle lifecycle ──

  /// Release the CDP `RemoteObject` identified by `object_id` via
  /// `Runtime.releaseObject`. Used by `AnyPage::release_handle` when
  /// disposing a `JSHandle` / `ElementHandle` on a CDP backend.
  ///
  /// # Errors
  ///
  /// Returns the CDP transport error if the call fails. Already-released
  /// objects surface a protocol error containing `No object with id`
  /// which callers (typically `JSHandle::dispose`) may choose to treat
  /// as success — the dispose path here forwards the error as-is so
  /// idempotence is handled client-side by the `disposed` flag, not by
  /// swallowing protocol failures.
  pub(crate) async fn release_object_in_session(&self, object_id: &str, session_id: Option<&str>) -> Result<()> {
    self
      .transport
      .send(session_id, &ReleaseObject { object_id })
      .await
      .map(|_| ())
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Runtime.releaseObject`, the target has closed, or the command
  /// outlives its time budget.
  pub async fn release_object(&self, object_id: &str) -> Result<()> {
    self.send_typed(&ReleaseObject { object_id }).await.map(|_| ())
  }
}

/// What `Fetch.enable` was last asked for.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FetchEnable {
  patterns: Vec<RequestPattern>,
  auth: bool,
}

impl FetchEnable {
  fn command(&self) -> Enable<'_> {
    Enable {
      patterns: Some(&self.patterns),
      handle_auth_requests: Some(self.auth),
    }
  }
}

#[cfg(test)]
mod interception_guard_tests {
  use super::*;
  use crate::backend::cdp::transport::{CdpDispatcher, CdpTransport};
  use crate::route::{RegisteredRoute, RouteScope};
  use crate::url_matcher::UrlMatcher;

  fn dummy_cdp_page() -> CdpPage {
    let dispatcher = Arc::new(CdpDispatcher::new());
    let transport = Arc::new(CdpTransport::from_test_dispatcher(dispatcher));
    let shared = crate::backend::SharedPageState::new("target-1");
    CdpPage(Arc::new(CdpPageInner {
      shared,
      transport,
      session_id: Some(Arc::from("sid-1")),
      setup: Arc::default(),
      target_id: Arc::from("target-1"),
      browser_context_id: None,
      frame_contexts: Arc::new(std::sync::RwLock::new(FxHashMap::default())),
      utility_contexts: Arc::default(),
      frame_contexts_notify: Arc::new(tokio::sync::Notify::new()),
      renderers: Arc::default(),
      exposed_fns: Arc::new(tokio::sync::RwLock::new(FxHashMap::default())),
      binding_initialized: Arc::new(tokio::sync::Mutex::new(false)),
      routes: Arc::new(tokio::sync::RwLock::new(Vec::new())),
      fetch: Arc::default(),
      http_credentials: Arc::new(tokio::sync::RwLock::new(None)),
      proxy_credentials: Arc::new(tokio::sync::RwLock::new(None)),
      main_frame_id: Arc::new(tokio::sync::OnceCell::new()),
      last_metrics: Arc::new(std::sync::Mutex::new(None)),
      last_media: Arc::new(std::sync::Mutex::new(None)),
      headful: false,
      no_defaults: false,
      flavor: CdpFlavor::Chromium,
      window_id: Arc::new(tokio::sync::OnceCell::new()),
      context_screen: Arc::new(std::sync::Mutex::new(None)),
      seeded_frame_tree: Arc::new(std::sync::Mutex::new(None)),
      lifecycle: Arc::new(std::sync::Mutex::new(LifecycleState::new())),
      lifecycle_notify: Arc::new(tokio::sync::Notify::new()),
      injected_script: Arc::new(InjectedScriptManager::new()),
      nav_request_slot: crate::network::NavRequestSlot::new(),
      file_chooser_intercept_enabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
      screencast_hub: crate::backend::screencast::ScreencastHub::default(),
      screen_recorder: recording::ScreenRecorder::default(),
      download_behavior_enabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
      accept_downloads: Arc::new(std::sync::atomic::AtomicBool::new(true)),
      downloads_dir: new_downloads_dir().expect("temp downloads dir"),
      network_idle: Arc::default(),
      listener_tasks: Arc::new(std::sync::Mutex::new(Vec::new())),
      drag_manager: DragManagerState::new(),
      touch_emulation_enabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
      network_registry: Arc::new(ContextNetworkRegistry::default()),
    }))
  }

  #[tokio::test]
  async fn unroute_and_unroute_all_cannot_remove_internal_routes() {
    let page = dummy_cdp_page();
    let noop: crate::route::RouteHandler = Arc::new(crate::route::Route::continue_default);
    {
      let mut routes = page.routes.write().await;
      routes.push(RegisteredRoute::internal_guard(UrlMatcher::any(), Arc::clone(&noop)));
      routes.push(RegisteredRoute::internal_egress(UrlMatcher::any(), Arc::clone(&noop)));
      routes.push(RegisteredRoute::new(UrlMatcher::any(), Arc::clone(&noop), None));
    }

    // Attempt to unroute InternalGuard and InternalEgress explicitly — must be no-op.
    page
      .unroute(&UrlMatcher::any(), RouteScope::InternalGuard, None)
      .await
      .expect("unroute guard");
    page
      .unroute(&UrlMatcher::any(), RouteScope::InternalEgress, None)
      .await
      .expect("unroute egress");
    page
      .unroute_all(
        crate::options::UnrouteBehavior::Default,
        Some(RouteScope::InternalGuard),
      )
      .await
      .expect("unroute_all guard");
    page
      .unroute_all(
        crate::options::UnrouteBehavior::Default,
        Some(RouteScope::InternalEgress),
      )
      .await
      .expect("unroute_all egress");
    assert_eq!(page.routes.read().await.len(), 3);

    // Unrouting all user routes removes only the Page route and keeps both internal routes.
    page
      .unroute_all(crate::options::UnrouteBehavior::Default, None)
      .await
      .expect("unroute_all user");
    let remaining = page.routes.read().await;
    assert_eq!(remaining.len(), 2);
    assert!(remaining.iter().all(|r| r.scope.is_internal()));
  }

  #[tokio::test]
  async fn effective_secret_mask_selectors_includes_data_pii() {
    let cdp = dummy_cdp_page();
    let page = crate::Page::new(crate::backend::AnyPage::Cdp(cdp));
    let selectors = page.effective_secret_mask_selectors(Some(true));
    assert!(selectors.iter().any(|s| s == r#"input[type="password"]"#));
    assert!(selectors.iter().any(|s| s == "[data-pii]"));
  }
}
