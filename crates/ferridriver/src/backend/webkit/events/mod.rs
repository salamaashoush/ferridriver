//! PW `WebKit` event translation: protocol events → ferridriver
//! `ConsoleMessage` / `DialogEvent` / accessibility / cookie types.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::RwLock;

use ferridriver_webkit_proto::playwright::{self, CookieSameSitePolicy};
use ferridriver_webkit_proto::runtime::BindingCalledEvent;
use ferridriver_webkit_proto::target::{TargetInfo, TargetInfoType};
use ferridriver_webkit_proto::{WebKitEvent, console, network as proto_network, page, runtime, worker};

use super::connection::Prepared;
use super::page::WebKitPage;
use crate::backend::{AxNodeData, AxProperty, CookieData, SameSite};
use crate::console_message::ConsoleMessage;
use crate::network::Request as NetworkRequest;

/// Parse the JSON array produced by `window.__fd.accessibilityTree(depth)`
/// into [`AxNodeData`]. Shared shape with the `BiDi` backend.
#[must_use]
pub fn parse_ax_nodes(arr: &[Value]) -> Vec<AxNodeData> {
  let mut nodes = Vec::with_capacity(arr.len());
  for item in arr {
    let mut properties = Vec::new();
    let mut push_str = |name: &str, key: &str| {
      if let Some(v) = item.get(key).and_then(Value::as_str)
        && !v.is_empty()
      {
        properties.push(AxProperty {
          name: name.to_string(),
          value: Some(Value::String(v.to_string())),
        });
      }
    };
    push_str("checked", "checked");
    push_str("expanded", "expanded");
    push_str("url", "url");
    for (name, key) in [
      ("disabled", "disabled"),
      ("readonly", "readonly"),
      ("required", "required"),
    ] {
      if item.get(key).and_then(Value::as_bool).unwrap_or(false) {
        properties.push(AxProperty {
          name: name.to_string(),
          value: Some(Value::Bool(true)),
        });
      }
    }
    if let Some(level) = item.get("level").and_then(Value::as_i64).filter(|l| *l > 0) {
      properties.push(AxProperty {
        name: "level".to_string(),
        value: Some(json!(level)),
      });
    }
    nodes.push(AxNodeData {
      node_id: item.get("nodeId").and_then(Value::as_str).unwrap_or("").to_string(),
      parent_id: item.get("parentId").and_then(Value::as_str).map(String::from),
      backend_dom_node_id: item.get("backendId").and_then(Value::as_i64),
      ignored: item.get("ignored").and_then(Value::as_bool).unwrap_or(false),
      role: item.get("role").and_then(Value::as_str).map(String::from),
      name: item.get("name").and_then(Value::as_str).map(String::from),
      description: item.get("description").and_then(Value::as_str).map(String::from),
      properties,
    });
  }
  nodes
}

/// `-1` is the "session cookie" sentinel on the wire — an exact literal,
/// never a computed float, so the comparison is by fixed margin only to
/// satisfy `float_cmp`.
fn is_session_sentinel(expires: f64) -> bool {
  (expires + 1.0).abs() < f64::EPSILON
}

/// `expires` is in milliseconds here and in seconds for the user:
/// `expires === -1 ? -1 : expires / 1000` (`wkBrowser.ts::cookies`).
#[must_use]
pub fn cookie(cookie: playwright::Cookie) -> CookieData {
  CookieData {
    name: cookie.name,
    value: cookie.value,
    domain: cookie.domain,
    path: cookie.path,
    secure: cookie.secure,
    http_only: cookie.http_only,
    expires: Some(if is_session_sentinel(cookie.expires) {
      cookie.expires
    } else {
      cookie.expires / 1000.0
    }),
    same_site: match cookie.same_site {
      CookieSameSitePolicy::Strict => Some(SameSite::Strict),
      CookieSameSitePolicy::Lax => Some(SameSite::Lax),
      CookieSameSitePolicy::None => Some(SameSite::None),
      CookieSameSitePolicy::Unknown => None,
    },
    url: None,
    partition_key: cookie.partition_key,
  }
}

/// After `wkBrowser.ts::addCookies`. Cookies are set through the root
/// browser session, so they fill the store of the whole context and not
/// only what the current page's origin reaches.
#[must_use]
pub fn set_cookie_param(cookie: &CookieData) -> playwright::SetCookieParam {
  let expires = cookie.expires;
  playwright::SetCookieParam {
    name: cookie.name.clone(),
    value: cookie.value.clone(),
    domain: cookie.domain.clone(),
    path: if cookie.path.is_empty() {
      "/".to_string()
    } else {
      cookie.path.clone()
    },
    expires: expires.map(|at| if is_session_sentinel(at) { at } else { at * 1000.0 }),
    http_only: Some(cookie.http_only),
    secure: Some(cookie.secure),
    session: Some(expires.is_none_or(is_session_sentinel)),
    // Left out when unset. Forcing "None" broke cookie writes on Linux:
    // libsoup rejects `SameSite=None` without `Secure`, while macOS
    // CFNetwork accepts it.
    same_site: cookie.same_site.map(|policy| match policy {
      SameSite::Strict => CookieSameSitePolicy::Strict,
      SameSite::Lax => CookieSameSitePolicy::Lax,
      SameSite::None => CookieSameSitePolicy::None,
    }),
    partition_key: cookie.partition_key.clone(),
  }
}

/// Spawn the always-on per-page listener loop. Translates `Console.*` /
/// `Network.*` / `Dialog.*` / frame / route / websocket events into
/// page-level state (and writes to the page's `ArcSwap`-held console /
/// network / dialog logs), feeds `super::page::LifecycleSignals` for
/// `wait_for_lifecycle`, and handles `Target.*` cross-process swaps
/// via the provisional-target slot.
///
/// Called from [`super::page::WebKitPage::attach`] — no separate
/// "wire it up later" step. [`super::page::WebKitPage::attach_listeners`]
/// only swaps in the caller's log sinks via the `ArcSwap` fields.
/// Drive one page's target + page-proxy event loops.
///
/// The receivers are passed IN rather than subscribed here: `attach`
/// spends half a dozen awaited protocol calls before it can build the
/// page, and a popup's own navigation creates its provisional target
/// inside that window. Subscribing at the end lost that
/// `Target.targetCreated`, so the paused provisional was never resumed
/// and the popup sat on `about:blank` forever. The channels are
/// unbounded, so subscribing first and draining later replays
/// everything in wire order.
pub fn attach_listeners(
  page: &WebKitPage,
  mut target_rx: tokio::sync::mpsc::UnboundedReceiver<super::protocol::Envelope>,
  mut proxy_rx: tokio::sync::mpsc::UnboundedReceiver<super::protocol::Envelope>,
) {
  let proxy = page.proxy_session().clone();
  let dialog_manager = page.dialog_manager.clone();
  let file_chooser_manager = page.file_chooser_manager.clone();
  let page_backref = page.page_backref.clone();
  let emitter = page.events.clone();
  let requests = Arc::clone(&page.requests);
  let nav_slot = page.nav_request_slot.clone();
  let routes = Arc::clone(&page.routes);
  let frame_contexts = Arc::clone(&page.frame_contexts);
  let utility_contexts = Arc::clone(&page.utility_contexts);
  let private_world = Arc::clone(&page.private_world);
  let websockets = Arc::clone(&page.websockets);
  let emitter_frame = emitter.clone();
  let _ = dialog_manager.register_emitter_bridge(emitter.clone());

  let (binding_tx, mut binding_rx) = tokio::sync::mpsc::unbounded_channel::<futures::future::BoxFuture<'static, ()>>();
  let mut binding_worker = tokio::task::JoinSet::new();
  binding_worker.spawn(async move {
    while let Some(call) = binding_rx.recv().await {
      call.await;
    }
  });
  let ctx = TargetListenerCtx {
    last_logged: dispatch::LastLogged::default(),
    binding_tx,
    target_swap: page.target_swap(),
    emitter,
    emitter_frame,
    page_backref,
    file_chooser_manager,
    requests,
    nav_slot,
    routes,
    frame_contexts,
    utility_contexts,
    private_world,
    websockets,
    workers: Arc::clone(&page.workers),
    console_log: Arc::clone(&page.console_log),
    network_log: Arc::clone(&page.network_log),
    lifecycle: Arc::clone(&page.lifecycle),
    main_frame_id_cache: Arc::clone(&page.main_frame_id_cache),
    engine_injected: page.engine_injected_flag(),
    global_object_id: page.global_object_id_slot(),
    exposed_fns: Arc::clone(&page.exposed_fns),
    page_proxy_id: Arc::from(page.page_proxy_id()),
    scoped_secrets: Arc::clone(&page.shared.scoped_secrets),
  };
  let dialog_log = Arc::clone(&page.dialog_log);
  // Provisional-target slot. Populated on `Target.targetCreated` with
  // `isProvisional: true`; consumed on `Target.didCommitProvisionalTarget`
  // to swap the page's live target session.
  let provisional: ProvisionalSlot = Arc::new(tokio::sync::Mutex::new(None));
  let page = page.clone();
  tokio::spawn(async move {
    let _binding_worker = binding_worker;
    loop {
      tokio::select! {
        ev = target_rx.recv() => match ev {
          Some(env) => dispatch_target_event(&ctx, env).await,
          None => break,
        },
        ev = proxy_rx.recv() => match ev {
          Some(env) => match env.event() {
            Some(WebKitEvent::DialogJavascriptDialogOpening(opening)) => {
              let log = arc_swap::Guard::into_inner(dialog_log.load());
              dispatch_dialog(&proxy, opening, &dialog_manager, &log, page.page_backref.weak()).await;
            },
            Some(WebKitEvent::TargetTargetCreated(created)) => {
              handle_provisional_target_created(created.target_info, &page, Arc::clone(&provisional)).await;
            },
            // A destroyed target answers nothing ever again. Without
            // this, a call already on the wire when the target went away
            // waits for a response that cannot arrive — and a caller
            // whose own deadline is only checked between polls (
            // `wait_for_function`, the locator retry loop) never gets
            // back to check it. A cross-process navigation destroys the
            // old target the moment its provisional replacement commits,
            // so this is the ordinary path, not a crash path.
            Some(WebKitEvent::TargetTargetDestroyed(gone)) => {
              page.proxy_session().connection_handle().close_route(None, Some(&gone.target_id));
              // A provisional or replaced target going away is ordinary
              // navigation (`wkPage._onTargetDestroyed`).
              if gone.crashed && *gone.target_id == *page.target_id() {
                page.events.emit(crate::events::PageEvent::Crash);
              }
            },
            Some(WebKitEvent::TargetDidCommitProvisionalTarget(committed)) => {
              if let Some(new_rx) =
                handle_committed_provisional_target(&committed.new_target_id, &page, Arc::clone(&provisional)).await
              {
                target_rx = new_rx;
              }
            },
            _ => {},
          },
          None => break,
        },
      }
    }
  });
}

/// Handle `Target.targetCreated` with `isProvisional: true` — open a
/// fresh target session for the new (post-process-swap) page, run the
/// standard `*.enable` initialisation, apply per-page context
/// overrides, then `Target.resume` the paused new process. Stashes the
/// new session in `provisional` so the matching
/// `Target.didCommitProvisionalTarget` event can complete the swap.
///
/// Mirrors `wkPage.ts::_onTargetCreated` for the `isProvisional: true`
/// branch, which constructs a `WKProvisionalPage`, opens a session,
/// and resumes the paused target.
async fn handle_provisional_target_created(target: TargetInfo, page: &WebKitPage, provisional: ProvisionalSlot) {
  if target.r#type != TargetInfoType::Page || target.is_provisional != Some(true) {
    return;
  }
  let target_id = target.target_id;
  let proxy = page.proxy_session().clone();
  let proxy_id = page.page_proxy_id().to_string();
  let conn = proxy.connection_handle();
  let new_target = conn.target_session(proxy_id, target_id.clone());
  // The workers belonged to the document the old target held.
  crate::backend::webkit::worker::terminated(None, &page.workers);
  // Pipeline every domain enable and state replay command in exact FIFO
  // wire order before resuming the provisional target.
  let mut setup: Vec<Prepared> = vec![
    Prepared::new(&page::Enable {}),
    Prepared::new(&runtime::Enable {}),
    Prepared::new(&proto_network::Enable {}),
    Prepared::new(&console::Enable {}),
    Prepared::new(&worker::Enable {}),
  ];
  let extra_headers = page
    .extra_http_headers
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone();
  if let Some(headers) = extra_headers {
    setup.push(Prepared::new(&proto_network::SetExtraHTTPHeaders {
      headers: Value::Object(headers),
    }));
  }
  setup.extend(page.process_settings());
  let emulated = page
    .emulated_media
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone();
  if let Some(opts) = emulated {
    setup.extend(super::page::WebKitPage::emulate_media_commands(&opts));
  }
  if page.interception_enabled() {
    setup.push(Prepared::new(&proto_network::SetInterceptionEnabled { enabled: true }));
    setup.push(Prepared::new(&proto_network::SetResourceCachingDisabled {
      disabled: true,
    }));
    setup.push(Prepared::new(&super::page::INTERCEPT_EVERYTHING));
  }
  setup.push(Prepared::new(&page::CreateUserWorld {
    name: super::page::UTILITY_WORLD_NAME,
  }));
  if let Some(world) = page.private_world.get() {
    setup.push(Prepared::new(&page::CreateUserWorld { name: &world.name }));
  }
  let bootstrap = page.bootstrap_source().await;
  setup.push(Prepared::new(&page::SetBootstrapScript {
    source: Some(&bootstrap),
  }));
  if page.binding_channel_active() {
    setup.push(Prepared::new(&runtime::AddBinding { name: "__fd_binding__" }));
  }
  super::page::tell(&new_target, setup).await;
  // Drain the provisional session's events NOW instead of waiting for
  // commit. The provisional target carries the navigation request; when
  // that request is intercepted, `Network.requestIntercepted` arrives on
  // this session BEFORE the commit — and the commit cannot happen until
  // the paused request is resolved. Subscribing only at commit therefore
  // deadlocks every routed cross-document navigation. The drain handles
  // interception events inline (for this target's whole life — the main
  // listener never sees them, so there is no double resolution) and
  // forwards everything else into the channel the commit handler swaps
  // in as the new `target_rx`. Mirrors `WKProvisionalPage`, which
  // installs session listeners the moment the provisional page exists.
  let (fwd_tx, fwd_rx) = tokio::sync::mpsc::unbounded_channel();
  let mut raw_rx = new_target.events();
  let drain_session = new_target.clone();
  let drain_routes = Arc::clone(&page.routes);
  tokio::spawn(async move {
    while let Some(env) = raw_rx.recv().await {
      if env.method.as_deref() == Some("Network.requestIntercepted") {
        if let Some(WebKitEvent::NetworkRequestIntercepted(event)) = env.event() {
          handle_request_intercepted(event, &drain_session, &drain_routes);
        }
        continue;
      }
      // Receiver dropped = this provisional was superseded or its
      // committed target got swapped out again — stop draining.
      if fwd_tx.send(env).is_err() {
        break;
      }
    }
  });
  // Stash before resuming — a fast commit could fire before `await`
  // releases here, and the swap reader needs to find the session.
  {
    let mut slot = provisional.lock().await;
    *slot = Some((new_target, Arc::<str>::from(target_id.clone()), fwd_rx));
  }
  if target.is_paused == Some(true) {
    let _ = proxy
      .send(&ferridriver_webkit_proto::target::Resume { target_id: &target_id })
      .await;
  }
}

/// Handle `Target.didCommitProvisionalTarget` — atomically swap the
/// page's live target session to the previously-stashed provisional
/// session and return a fresh `target_rx` for the new session so the
/// listener loop starts seeing events from the new process.
///
/// Mirrors `wkPage.ts::_onDidCommitProvisionalTarget` which calls
/// `_setSession(newSession)`.
async fn handle_committed_provisional_target(
  new_target_id: &str,
  page: &WebKitPage,
  provisional: ProvisionalSlot,
) -> Option<tokio::sync::mpsc::UnboundedReceiver<super::protocol::Envelope>> {
  let (new_session, stashed_id, fwd_rx) = provisional.lock().await.take()?;
  if *stashed_id != *new_target_id {
    // Defensive: if WebKit committed a target other than the one we
    // stashed, drop the stash and let the next attach cycle recover.
    return None;
  }
  // `fwd_rx` is the forwarding end of the provisional drain spawned at
  // target creation — it already holds every event the new session
  // emitted before this commit (minus interception events, which the
  // drain resolves itself).
  page.swap_target_session(new_session, stashed_id);
  Some(fwd_rx)
}

/// Bundle of per-page handles + state the target listener loop hands
/// to its event-dispatch helper. Extracted from `attach_listeners` to
/// keep the listener function inside clippy's 100-line cap; nothing
/// here is borrow-cheap enough to inline at every event site.
///
/// `target_swap` holds the live target session — read fresh on every
/// dispatch so handlers always send on the current session, even after
/// a provisional-target commit swap (cross-process navigation).
struct TargetListenerCtx {
  binding_tx: tokio::sync::mpsc::UnboundedSender<futures::future::BoxFuture<'static, ()>>,
  target_swap: Arc<arc_swap::ArcSwap<super::connection::Session>>,
  emitter: crate::events::EventEmitter,
  emitter_frame: crate::events::EventEmitter,
  page_backref: crate::backend::PageBackref,
  file_chooser_manager: crate::file_chooser::FileChooserManager,
  requests: Requests,
  nav_slot: crate::network::NavRequestSlot,
  routes: Routes,
  frame_contexts: FrameContexts,
  utility_contexts: FrameContexts,
  private_world: Arc<super::page::private_world::OpenWorld>,
  websockets: WebSockets,
  workers: crate::backend::webkit::worker::Workers,
  /// Sinks for captured events. Swapped in by
  /// [`super::page::WebKitPage::attach_listeners`]; the listener
  /// reads the current pointer on each event so post-attach calls land
  /// in the caller's logs.
  last_logged: dispatch::LastLogged,
  console_log: Arc<arc_swap::ArcSwap<RwLock<Vec<ConsoleMessage>>>>,
  network_log: Arc<arc_swap::ArcSwap<RwLock<Vec<NetworkRequest>>>>,
  lifecycle: Arc<super::page::LifecycleSignals>,
  main_frame_id_cache: Arc<std::sync::Mutex<Option<String>>>,
  /// Realm caches invalidated on main-frame cross-document commits.
  /// `goto`/`reload` reset them at call time, but browser-initiated
  /// navigations (a popup's first document, page-side `location =`)
  /// only surface here — without this reset the cached global anchor
  /// points into the dead document and every evaluate fails with
  /// "Missing injected script for given objectId".
  engine_injected: Arc<super::page::EngineLatch>,
  global_object_id: Arc<std::sync::Mutex<Option<String>>>,
  /// Exposed-binding registry, shared with the page. `Runtime.bindingCalled`
  /// is dispatched here (not from a separate task pinned to one target
  /// session) so exposed functions keep working after a cross-process
  /// navigation swaps the live target — the main listener follows the swap.
  exposed_fns: Arc<tokio::sync::RwLock<rustc_hash::FxHashMap<String, crate::backend::PageBinding>>>,
  /// Owning page's proxy id — stamped on every captured `Request` as
  /// its `page_guid` for context-level page attribution.
  page_proxy_id: Arc<str>,
  scoped_secrets: Arc<arc_swap::ArcSwapOption<crate::secret_fill::ScopedSecretStore>>,
}

impl TargetListenerCtx {
  fn target(&self) -> super::connection::Session {
    super::connection::Session::clone(&self.target_swap.load())
  }
}

/// Dispatch a `Runtime.bindingCalled` for `__fd_binding__`: look up the
/// exposed function by name, invoke it, and resolve/reject the page-side
/// `__fd_bc` promise via a `Runtime.evaluate` on the live (swap-following)
/// target session. Mirrors the controller protocol set up in
/// `WebKitPage::ensure_binding_channel`.
async fn handle_binding_called(ctx: &TargetListenerCtx, event: BindingCalledEvent) {
  if event.name != "__fd_binding__" {
    return;
  }
  // Reverse the calling execution context through the frame-context map so
  // iframe callers surface their own frame in the `BindingSource`
  // (unmapped contexts fall back to the main frame).
  let context = event.context_id;
  let main_frame = ctx
    .main_frame_id_cache
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone()
    .unwrap_or_default();
  let source_frame = ctx
    .frame_contexts
    .read()
    .await
    .iter()
    .find_map(|(frame, known)| (*known == context).then(|| frame.clone()))
    .unwrap_or_else(|| main_frame.clone());
  let source = crate::events::BindingSource {
    context: String::new(),
    page: main_frame,
    frame: source_frame,
    live: None,
  };

  let exposed = Arc::clone(&ctx.exposed_fns);
  let target_swap = Arc::clone(&ctx.target_swap);
  let _ = ctx.binding_tx.send(Box::pin(async move {
    let Some(deliver_js) = crate::backend::answer_binding(&exposed, source, &event.argument).await else {
      return;
    };
    // Resolve in the calling context — each frame has its own `__fd_bc`
    // controller, so a default-context evaluate would strand an iframe
    // caller's promise.
    let settle = runtime::Evaluate {
      expression: &deliver_js,
      context_id: Some(context),
      ..Default::default()
    };
    if let Err(error) = target_swap.load().send(&settle).await {
      tracing::debug!(%error, "the caller of an exposed function is gone");
    }
  }));
}

/// Main-document commit bookkeeping for `Page.frameNavigated`. Only
/// main-frame commits feed the lifecycle latch — child frame commits
/// would falsely mark navigation as complete on the page level. Also
/// re-seeds the main-frame-id cache (a cross-process target swap
/// cleared it) and drops the realm caches: `goto`/`reload` reset those
/// at call time, but browser-initiated navigations (a popup's first
/// document, page-side `location =`) only surface here — without the
/// reset the cached global anchor points into the dead document and
/// every evaluate fails with "Missing injected script for given
/// objectId".
fn handle_main_frame_commit(ctx: &TargetListenerCtx, frame: &page::Frame) {
  if frame.parent_id.is_some() {
    return;
  }
  ctx.lifecycle.commit_document(Some(frame.loader_id.clone()));
  ctx.nav_slot.commit_loader(frame.loader_id.clone());
  ctx.engine_injected.document_replaced();
  *ctx
    .global_object_id
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
  *ctx
    .main_frame_id_cache
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(frame.id.clone());
}

/// Whether `frame` is the main one. Which that is, is unknown until the
/// first commit and again after a cross-process swap, when every frame is.
fn is_main_frame(ctx: &TargetListenerCtx, frame: &str) -> bool {
  ctx
    .main_frame_id_cache
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .as_deref()
    .is_none_or(|main| main == frame)
}

/// A message of the page's console, or of a worker's.
async fn log_console(ctx: &TargetListenerCtx, event: WebKitEvent, worker: Option<crate::worker::Worker>) {
  let from = worker.as_ref().map(crate::worker::Worker::id);
  let messages = match event {
    WebKitEvent::ConsoleMessageAdded(added) => vec![ctx.last_logged.added(from, added.message)],
    WebKitEvent::ConsoleMessageRepeatCountUpdated(update) => ctx.last_logged.repeated(from, &update),
    _ => return,
  };
  let log = arc_swap::Guard::into_inner(ctx.console_log.load());
  for message in messages {
    dispatch_console(&message, &log, &ctx.emitter, &ctx.page_backref, worker.clone()).await;
  }
}

async fn dispatch_target_event(ctx: &TargetListenerCtx, env: super::protocol::Envelope) {
  let Some(event) = env.event() else { return };
  match event {
    WebKitEvent::RuntimeBindingCalled(event) => handle_binding_called(ctx, event).await,
    WebKitEvent::ConsoleMessageAdded(_) | WebKitEvent::ConsoleMessageRepeatCountUpdated(_) => {
      log_console(ctx, event, None).await;
    },
    WebKitEvent::NetworkRequestWillBeSent(event) => {
      // The pending navigation is carried by the main frame's document
      // request, and fails with it.
      if event.r#type == Some(page::ResourceType::Document) && is_main_frame(ctx, &event.frame_id) {
        ctx.lifecycle.bind_pending_request(event.request_id.clone());
      }
      handle_request_will_be_sent(ctx, *event).await;
    },
    WebKitEvent::NetworkResponseReceived(event) => handle_response_received(ctx, *event).await,
    WebKitEvent::NetworkLoadingFinished(event) => handle_loading_finished(ctx, event).await,
    WebKitEvent::NetworkLoadingFailed(event) => {
      ctx.lifecycle.request_failed(&event.request_id, &event.error_text);
      handle_loading_failed(ctx, event).await;
    },
    WebKitEvent::NetworkRequestIntercepted(event) => {
      handle_request_intercepted(event, &ctx.target(), &ctx.routes);
    },
    WebKitEvent::RuntimeExecutionContextCreated(event) => {
      ctx.engine_injected.context_created(event.context.id);
      handle_exec_context_created(&event.context, &ctx.frame_contexts, &ctx.utility_contexts).await;
      ctx.private_world.context_created(event.context, &ctx.target());
    },
    WebKitEvent::NetworkWebSocketCreated(event) => handle_websocket_created(ctx, event),
    WebKitEvent::NetworkWebSocketFrameSent(event) => {
      handle_websocket_frame(&ctx.websockets, &event.request_id, event.response, true);
    },
    WebKitEvent::NetworkWebSocketFrameReceived(event) => {
      handle_websocket_frame(&ctx.websockets, &event.request_id, event.response, false);
    },
    WebKitEvent::NetworkWebSocketFrameError(event) => handle_websocket_error(&ctx.websockets, event),
    WebKitEvent::NetworkWebSocketClosed(event) => handle_websocket_closed(&ctx.websockets, &event.request_id),
    WebKitEvent::WorkerWorkerCreated(event) => {
      crate::backend::webkit::worker::created(event, &ctx.target(), &ctx.workers, &ctx.emitter);
    },
    WebKitEvent::WorkerDispatchMessageFromWorker(event) => {
      if let Some((worker, said)) = crate::backend::webkit::worker::dispatched(&event, &ctx.workers) {
        log_console(ctx, said, Some(worker)).await;
      }
    },
    WebKitEvent::WorkerWorkerTerminated(event) => {
      crate::backend::webkit::worker::terminated(Some(&event.worker_id), &ctx.workers);
    },
    event => dispatch_page_event(ctx, event).await,
  }
}

async fn dispatch_page_event(ctx: &TargetListenerCtx, event: WebKitEvent) {
  use crate::events::PageEvent;
  match event {
    WebKitEvent::PageWillCheckNavigationPolicy(event) => {
      if is_main_frame(ctx, &event.frame_id) {
        ctx.lifecycle.unbind_pending_request();
      }
    },
    WebKitEvent::PageLoadEventFired(_) => {
      ctx.lifecycle.mark(crate::backend::NavLifecycle::Load);
      ctx.emitter.emit(PageEvent::Load);
    },
    WebKitEvent::PageDomContentEventFired(_) => {
      ctx.lifecycle.mark(crate::backend::NavLifecycle::DomContentLoaded);
      ctx.emitter.emit(PageEvent::DomContentLoaded);
    },
    WebKitEvent::PageFileChooserOpened(event) => {
      dispatch_file_chooser(
        event.element,
        &ctx.target(),
        &ctx.page_backref,
        &ctx.file_chooser_manager,
      );
    },
    WebKitEvent::PageFrameAttached(event) => {
      ctx
        .emitter_frame
        .emit(PageEvent::FrameAttached(dispatch::attached_frame(&event)));
    },
    WebKitEvent::PageFrameNavigated(event) => {
      handle_main_frame_commit(ctx, &event.frame);
      ctx
        .emitter_frame
        .emit(PageEvent::FrameNavigated(dispatch::frame_info(&event.frame)));
    },
    WebKitEvent::PageFrameDetached(event) => handle_frame_detached(event.frame_id, ctx).await,
    WebKitEvent::PageNavigatedWithinDocument(event) => {
      let main = is_main_frame(ctx, &event.frame_id);
      // The document persists, and any child frames with it: only the
      // address is new (`wkPage.ts::_onFrameNavigatedWithinDocument`).
      ctx
        .emitter_frame
        .emit(PageEvent::FrameNavigatedWithinDocument(crate::backend::FrameInfo {
          frame_id: event.frame_id,
          parent_frame_id: None,
          name: String::new(),
          url: event.url,
        }));
      if main {
        ctx.lifecycle.mark_same_document();
      }
    },
    _ => {},
  }
}

type Requests = Arc<std::sync::Mutex<rustc_hash::FxHashMap<String, NetworkRequest>>>;
/// Stash for an in-flight provisional target: the opened session, its
/// target id, and the forwarding receiver of the drain task spawned at
/// creation (becomes the listener's `target_rx` on commit).
type ProvisionalSlot = Arc<
  tokio::sync::Mutex<
    Option<(
      super::connection::Session,
      Arc<str>,
      tokio::sync::mpsc::UnboundedReceiver<super::protocol::Envelope>,
    )>,
  >,
>;

mod dispatch;
mod interception;
mod network;
#[cfg(test)]
mod tests;

pub(crate) use dispatch::FrameTracker;
use dispatch::{
  FrameContexts, Routes, dispatch_console, dispatch_dialog, handle_exec_context_created, handle_frame_detached,
};
use interception::{dispatch_file_chooser, handle_request_intercepted};
use network::{
  WebSockets, handle_loading_failed, handle_loading_finished, handle_request_will_be_sent, handle_response_received,
  handle_websocket_closed, handle_websocket_created, handle_websocket_error, handle_websocket_frame,
};
