//! `BiDi` page -- implements the full ferridriver page API over the `BiDi` protocol.
//!
//! Each method maps to one or more `BiDi` commands. Navigation uses `BiDi`'s built-in
//! `wait` parameter for lifecycle synchronization (no register-before-navigate race).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine;
use ferridriver_bidi_proto::browsing_context::{BaseInfo, ReadinessState};
use ferridriver_bidi_proto::script::{Evaluate, GetRealms, ResultOwnership, Target};
use ferridriver_bidi_proto::{BidiEvent, Command};
use rustc_hash::FxHashMap;
use tokio::sync::RwLock;

use super::browser::DEFAULT_USER_CONTEXT;
use super::element::BidiElement;
use super::session::BidiSession;
use super::{input, remote};
use crate::backend::{
  AnyElement, BackgroundColor, CookieData, FrameInfo, ImageFormat, MetricData, NavLifecycle, ScreenshotCapture,
  ScreenshotScale,
};
use crate::console_message::ConsoleMessage;
use crate::error::{FerriError, Result};
use crate::events::{EventEmitter, PageEvent};
use crate::network::{self, BodyFn, Request as NetworkRequest, RequestInit, Response, ResponseInit};
use crate::state::DialogEvent;
use ferridriver_types::keyboard::KeyStroke;

mod actions;
mod capture;
mod emulation;
mod eval;
mod interception;
mod listeners;
mod navigation;
mod private_world;
mod system;

pub(crate) use listeners::NetworkSettings;
use listeners::{color_scheme_feature, cookie_data, download_behavior, execute_bidi_route_action, permissions_origin};

/// `BiDi` channel name the exposed-binding shim sends its payloads
/// through (`script.addPreloadScript` channel argument →
/// `script.message` events). Playwright's analogue is
/// `kPlaywrightBindingChannel` in `bidiPage.ts`.
const BINDING_CHANNEL: &str = "ferridriverBindingChannel";

/// Prefix of the identifier of an init script installed for a whole
/// user context rather than one page.
const CONTEXT_SCRIPT: &str = "context-init-";

use crate::backend::common::{f64_to_u64_saturating, split_error_message as split_error_text};

/// Resample a device-pixel capture of `rect` to its CSS size.
fn to_css_pixels(bytes: Vec<u8>, rect: &crate::options::ClipRect, capture: &ScreenshotCapture) -> Result<Vec<u8>> {
  let size = |value: f64| {
    u32::try_from(f64_to_u64_saturating(value.round()))
      .unwrap_or(u32::MAX)
      .max(1)
  };
  let size = (size(rect.width), size(rect.height));
  if crate::imaging::dimensions(&bytes) == Some(size) {
    return Ok(bytes);
  }
  crate::imaging::convert(&bytes, None, Some(size), capture.format, capture.quality)
}

/// Every field `apply_context_options` failed to apply, then every one
/// this backend cannot honour, as one error. It stays an
/// `FerriError::Unsupported` where nothing else went wrong.
fn context_option_errors(
  applied: Vec<(&'static str, Result<()>)>,
  opts: &crate::options::BrowserContextOptions,
) -> Result<()> {
  let mut unsupported: Vec<String> = Vec::new();
  let mut failed: Vec<String> = Vec::new();
  for (label, result) in applied {
    match result {
      Ok(()) => {},
      Err(FerriError::Unsupported(reason)) => unsupported.push(format!("{label}: {reason}")),
      Err(error) => failed.push(format!("{label}: {error}")),
    }
  }
  unsupported.extend(unsupported_context_options(opts));
  if !failed.is_empty() {
    failed.extend(unsupported);
    return Err(FerriError::Backend(failed.join("; ")));
  }
  if unsupported.is_empty() {
    Ok(())
  } else {
    Err(FerriError::Unsupported(unsupported.join("; ")))
  }
}

/// Explicit unsupported fields — Firefox `BiDi` lacks these primitives.
/// Surfacing the gap to the caller (vs. silently dropping) matches
/// Playwright's Rule-4 "typed Unsupported for real protocol gaps".
///
/// Each is refused only when it asks for the behaviour the backend
/// cannot produce.
fn unsupported_context_options(opts: &crate::options::BrowserContextOptions) -> impl Iterator<Item = String> {
  (opts.bypass_csp == Some(true))
    .then(|| "bypassCSP: BiDi/Firefox backend does not yet support this context option".to_owned())
    .into_iter()
}

/// Insert text where the document's focus is, or answer the window of the
/// frame element the focus is in. The editing command inserts it as
/// typing does: at the caret or over the selection, a line break in a
/// contenteditable as `<br>`, with a trusted `input` event, as an edit the
/// page did not make itself (a framework tracking the value it set sees
/// the change) and one `change` reports when the field is left. Where the
/// command takes no text in a field that can be typed into, the value is
/// set and an `input` event sent.
const INSERT_TEXT: &str = r"(text) => {
  let element = document.activeElement;
  while (element && element.shadowRoot)
    element = element.shadowRoot.activeElement;
  if (!element)
    return undefined;
  const name = element.nodeName.toLowerCase();
  if (name === 'iframe' || name === 'frame')
    return element.contentWindow;
  const control = name === 'input' || name === 'textarea';
  const editable = !control && element instanceof HTMLElement && element.isContentEditable;
  if (!control && !editable)
    return undefined;
  let range = null;
  if (editable) {
    const selection = window.getSelection();
    range = selection.rangeCount ? selection.getRangeAt(0) : null;
    if (!range || !element.contains(range.commonAncestorContainer)) {
      range = document.createRange();
      range.selectNodeContents(element);
      range.collapse(true);
      selection.removeAllRanges();
      selection.addRange(range);
    }
  }
  if (document.execCommand('insertText', false, text))
    return undefined;
  // A field no one can type into takes no text.
  if (control && (element.readOnly || element.disabled))
    return undefined;
  if (control) {
    const start = element.selectionStart;
    if (start === null) {
      element.value += text;
    } else {
      const end = element.selectionEnd;
      element.value = element.value.slice(0, start) + text + element.value.slice(end);
      element.setSelectionRange(start + text.length, start + text.length);
    }
  } else {
    range.deleteContents();
    const lines = text.split('\n');
    for (let i = lines.length - 1; i >= 0; i--) {
      range.insertNode(document.createTextNode(lines[i]));
      if (i > 0)
        range.insertNode(document.createElement('br'));
    }
    range.collapse(false);
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
  }
  element.dispatchEvent(new InputEvent('input', { data: text, bubbles: true, composed: true }));
  return undefined;
}";

/// Page handle for the `BiDi` backend. Cheaply cloneable (single `Arc` pointer).
#[derive(Clone)]
pub struct BidiPage(Arc<BidiPageInner>);

impl std::ops::Deref for BidiPage {
  type Target = BidiPageInner;

  fn deref(&self) -> &Self::Target {
    &self.0
  }
}

#[doc(hidden)]
pub struct BidiPageInner {
  pub shared: crate::backend::SharedPageState,
  pub(crate) session: Arc<BidiSession>,
  pub(crate) context_id: Arc<str>,
  /// Owning user context (`"default"` for the default context). Cookie
  /// commands partition on `{type: "storageKey", userContext}` — the
  /// browsing-context partition (`{type: "context"}`) makes Firefox
  /// return each cookie once per matching storage key, duplicating
  /// every entry in `storage.getCookies` (and Playwright's own `BiDi`
  /// backend partitions on the user context for the same reason).
  pub(crate) user_context: Arc<str>,
  routes: Arc<RwLock<Vec<crate::route::RegisteredRoute>>>,
  intercept_ids: Arc<RwLock<Vec<String>>>,
  preload_scripts: Arc<RwLock<FxHashMap<String, String>>>,
  exposed_fns: Arc<RwLock<FxHashMap<String, crate::backend::PageBinding>>>,
  /// Whether `__playwright__binding__controller__` is installed, the way
  /// functions passed as arguments call back.
  binding_controller: Arc<tokio::sync::Mutex<bool>>,
  /// Manager for lazy engine injection.
  injected_script: Arc<InjectedScriptManager>,
  /// Most recent main-document `Request` observed by the `BiDi` network
  /// listener. Populated when `BidiNetworkTracker` sees a request with
  /// `navigation` set. Consumed by `goto` / `reload` / history
  /// traversals to resolve the final main-document `Response`.
  nav_request_slot: crate::network::NavRequestSlot,
  event_barrier: Arc<std::sync::Mutex<Option<super::transport::EventBarrier>>>,
  pub(crate) screencast_hub: crate::backend::screencast::ScreencastHub,
  /// Per-page temp directory Firefox is configured to write downloads
  /// into (via `browser.setDownloadBehavior({ downloadBehavior: { type:
  /// 'allowed', destinationFolder }, userContexts })`). Held as
  /// `Arc<TempDir>` so the directory lives as long as any `Download`
  /// referencing a file under it.
  pub downloads_dir: Arc<tempfile::TempDir>,
  /// This page's own folder inside `downloads_dir`. See `create`.
  pub downloads_subdir: Arc<std::path::Path>,
  /// Whether this context accepts downloads at all
  /// (`BrowserContextOptions::accept_downloads`, default `true`).
  ///
  /// Recorded rather than sent from `apply_context_options`: there is
  /// one `browser.setDownloadBehavior` answer per browser, and
  /// `attach_listeners` used to send an unconditional `allowed` from a
  /// detached task, so an explicit `denied` was overwritten by whichever
  /// finished last.
  pub accept_downloads: Arc<std::sync::atomic::AtomicBool>,
  /// A popup's first navigation, set when the popup listener adopts it.
  first_navigation: Arc<std::sync::OnceLock<Arc<super::frames::FirstNavigation>>>,
  /// Last viewport applied via `browsingContext.setViewport`, so a repeat call
  /// with identical dimensions/scale (e.g. `apply_context_options` right after
  /// `BidiBrowser::new_page`) skips the redundant round trip.
  emulated_viewport: Arc<std::sync::Mutex<Option<crate::options::ViewportConfig>>>,
  /// Whether the page belongs to a context made with `isMobile`.
  mobile: Arc<AtomicBool>,
  pub(crate) network_idle: Arc<crate::network_idle::NetworkIdle>,
  system_input: tokio::sync::Mutex<system::SystemInput>,
  /// Idempotent latch for the route (`network.beforeRequestSent`) listener.
  /// Spawned once per page: it reads the shared `routes` map live, so a
  /// `route`/`unroute` cycle (which drains `intercept_ids`) must NOT
  /// re-spawn it — a second listener would double-dispatch `continueRequest`
  /// for every blocked request.
  pub(crate) route_listener_started: Arc<AtomicBool>,
  /// The blocked requests of a page the browser opened by itself, handed
  /// on in wire order by the listener that saw it created. A tap of the
  /// page's own would start after its first request had gone by.
  forwarded_requests:
    Arc<std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Arc<super::transport::BidiMessage>>>>>,
  /// Abort handles for this page's long-lived listener tasks (the
  /// main event listener, the route listener, the screencast
  /// navigation tap). They subscribe to the SESSION-wide event
  /// channel, which stays open for the browser's whole life — without
  /// an abort in [`BidiPage::close_page`] every closed page keeps waking
  /// on all future `BiDi` events and pins its managers/emitter until
  /// the browser exits.
  listener_tasks: Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>>,
  /// Credentials answering `network.authRequired` challenges (context
  /// option `httpCredentials` + `browserContext.setHTTPCredentials`).
  /// Shared with [`BidiNetworkTracker`], which sends
  /// `network.continueWithAuth` — the session registers a permanent
  /// `authRequired`-phase intercept at connect, so unanswered
  /// challenges are cancelled (surfacing the native 401) rather than
  /// left paused.
  pub(crate) http_credentials: Arc<std::sync::Mutex<Option<Vec<crate::options::HttpCredentials>>>>,
  /// The context's proxy and TLS posture: the proxy's credentials answer
  /// its `407`s, and a route's `continue({ url })`, which this backend
  /// re-issues itself, leaves through the same proxy the page does.
  network: Arc<std::sync::Mutex<NetworkSettings>>,
  /// Context-level permission grants. `BiDi`'s
  /// `permissions.setPermission` requires a concrete origin, but our
  /// context-level grant is origin-global — mirror Playwright's `BiDi`
  /// backend (`bidiBrowser.ts::doGrantGlobalPermissionsForURL`) by
  /// re-granting for each newly navigated origin from the event
  /// listener.
  pub(crate) permissions: Arc<std::sync::Mutex<BidiPermissions>>,
  /// Maps a retained `BiDi` reference (a `handle` UUID or a node
  /// `sharedId`) to the browsing context whose realm it was created in.
  ///
  /// Unlike CDP `RemoteObjectId`s (resolvable from any call against the
  /// same target) `BiDi` `handle`s are realm-scoped and a `sharedId`
  /// resolves only in realms of the same browsing context. A handle
  /// produced by `frame.evaluateHandle` in a child frame must therefore
  /// be re-targeted at that child's context when later passed as a
  /// `script.callFunction` argument (e.g. `JSHandle::evaluate`, which
  /// the shared core dispatches with `frame_id = None`). The shared
  /// `HandleRemote::Bidi` wire shape carries no context, so we recover
  /// it here, inside the backend, keyed on the reference string.
  pub(crate) handle_realms: Arc<std::sync::Mutex<FxHashMap<String, Arc<str>>>>,
}

impl std::ops::Deref for BidiPageInner {
  type Target = crate::backend::SharedPageState;

  fn deref(&self) -> &Self::Target {
    &self.shared
  }
}

/// Permission-grant bookkeeping for one page's context. `global` is
/// the context-wide grant list (from the `permissions` context option /
/// `browserContext.grantPermissions`); `granted` records which
/// permissions were actually sent to Firefox per origin, so navigations
/// only re-grant what's missing and `clear_permissions` can reset
/// exactly what was granted.
#[derive(Default)]
pub(crate) struct BidiPermissions {
  global: Vec<String>,
  granted: FxHashMap<String, Vec<String>>,
}

pub struct InjectedScriptManager {
  /// Browsing-context ids that already have `window.__fd`. `BiDi` has no
  /// single "page" realm — every frame (including freshly-attached /
  /// `srcdoc` / `data:` child contexts) is its own browsing context and
  /// needs the engine injected separately before a frame-scoped query
  /// can run there. Tracked per-context so the first use of a child
  /// context injects on demand.
  injected: std::sync::Mutex<rustc_hash::FxHashSet<String>>,
}

impl InjectedScriptManager {
  fn new() -> Self {
    Self {
      injected: std::sync::Mutex::new(rustc_hash::FxHashSet::default()),
    }
  }

  /// Drop all injection state — a top-level navigation (goto/reload)
  /// tears down every context, children included.
  fn reset(&self) {
    if let Ok(mut s) = self.injected.lock() {
      s.clear();
    }
  }

  /// Drop one context's injection state — that specific context
  /// navigated, so its `window.__fd` is gone and must be re-injected on
  /// next use. A child iframe reloading must not invalidate the main
  /// context's engine (and vice-versa).
  fn reset_context(&self, ctx: &str) {
    if ctx.is_empty() {
      return;
    }
    if let Ok(mut s) = self.injected.lock() {
      s.remove(ctx);
    }
  }

  /// Engine into the page's main context. Back-compat entry point used
  /// by `ensure_engine_injected` / `injected_script`.
  async fn ensure(&self, page: &BidiPage) -> Result<()> {
    let ctx = Arc::clone(&page.context_id);
    self.ensure_in(page, &ctx).await
  }

  /// Engine into `ctx` (idempotent per context). The lazy-inject JS
  /// itself guards against double-install (`if (window.__fd) return`),
  /// so a racing concurrent call is harmless — the membership check is
  /// a fast-path, not a correctness lock.
  async fn ensure_in(&self, page: &BidiPage, ctx: &str) -> Result<()> {
    if let Ok(s) = self.injected.lock()
      && s.contains(ctx)
    {
      return Ok(());
    }
    let full_check_js = crate::selectors::build_lazy_inject_js();
    page.evaluate_in(&full_check_js, ctx).await?;
    if let Ok(mut s) = self.injected.lock() {
      s.insert(ctx.to_string());
    }
    Ok(())
  }
}
impl BidiPage {
  /// Create a new `BidiPage` and enable required domains (inject engine, etc.).
  /// This is the `BiDi` equivalent of CDP's `enable_domains()`.
  pub(crate) fn create(
    session: Arc<BidiSession>,
    context_id: String,
    user_context: Option<&str>,
    downloads_dir: Arc<tempfile::TempDir>,
  ) -> Self {
    // BiDi handles navigation-aware injection via script.addPreloadScript.
    // Domain enables are deferred (lazy injection), unlike CDP's upfront enable_domains().
    //
    // Each page downloads into its own subdirectory of the browser's
    // temp dir. Firefox derives `suggestedFilename` by scanning the
    // destination folder for a free name, so two pages sharing one
    // folder turn a second `greeting.txt` into `greeting(1).txt`.
    let downloads_subdir = downloads_dir.path().join(&context_id);
    let _ = std::fs::create_dir_all(&downloads_subdir);
    let shared = crate::backend::SharedPageState::new(&context_id);
    Self(Arc::new(BidiPageInner {
      shared,
      system_input: tokio::sync::Mutex::default(),
      downloads_subdir: Arc::from(downloads_subdir),
      accept_downloads: Arc::new(std::sync::atomic::AtomicBool::new(true)),
      session,
      context_id: Arc::from(context_id),
      user_context: Arc::from(user_context.unwrap_or(DEFAULT_USER_CONTEXT)),
      routes: Arc::new(RwLock::new(Vec::new())),
      intercept_ids: Arc::new(RwLock::new(Vec::new())),
      preload_scripts: Arc::new(RwLock::new(FxHashMap::default())),
      exposed_fns: Arc::new(RwLock::new(FxHashMap::default())),
      binding_controller: Arc::new(tokio::sync::Mutex::new(false)),
      injected_script: Arc::new(InjectedScriptManager::new()),
      nav_request_slot: crate::network::NavRequestSlot::new(),
      event_barrier: Arc::new(std::sync::Mutex::new(None)),
      screencast_hub: crate::backend::screencast::ScreencastHub::default(),
      downloads_dir,
      first_navigation: Arc::default(),
      emulated_viewport: Arc::default(),
      mobile: Arc::default(),
      network_idle: Arc::default(),
      route_listener_started: Arc::new(AtomicBool::new(false)),
      forwarded_requests: Arc::new(std::sync::Mutex::new(None)),
      listener_tasks: Arc::new(std::sync::Mutex::new(Vec::new())),
      http_credentials: Arc::new(std::sync::Mutex::new(None)),
      network: Arc::default(),
      permissions: Arc::new(std::sync::Mutex::new(BidiPermissions::default())),
      handle_realms: Arc::new(std::sync::Mutex::new(FxHashMap::default())),
    }))
  }

  /// Take up a page the browser opened by itself: it starts with its
  /// context's routes, and resolves the blocked requests `requests`
  /// brings, the first of which its own tap would be too late for.
  /// A popup starts on an empty document that is not the one it was
  /// opened for, unless it was opened for no URL or `about:blank`. It is
  /// handed on once the navigation it started has committed (or failed, or
  /// the popup closed), so the page its context lists is the page opened.
  /// The reply to the round trip comes after any `navigationStarted` the
  /// browser sent first, so a popup with none by then starts no navigation.
  pub(crate) async fn first_document_committed(&self) -> Result<()> {
    let Some(navigation) = self.first_navigation.get().cloned() else {
      return Ok(());
    };
    if navigation.is_settled() {
      return Ok(());
    }
    self.session.send(&ferridriver_bidi_proto::session::Status {}).await?;
    navigation.settled_if_started().await;
    Ok(())
  }

  pub(super) fn adopt_popup(
    &self,
    requests: tokio::sync::mpsc::UnboundedReceiver<Arc<super::transport::BidiMessage>>,
    first_navigation: Option<Arc<super::frames::FirstNavigation>>,
  ) {
    if let Some(navigation) = first_navigation
      && self.first_navigation.set(navigation).is_err()
    {
      tracing::debug!("popup adopted twice");
    }
    if let Ok(mut routes) = self.routes.try_write() {
      *routes = self.session.scopes.routes(&self.user_context);
    }
    *self
      .forwarded_requests
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(requests);
    self.start_route_listener();
  }

  /// Announce the dedicated workers this page's realms start, and close
  /// them with their realms or the page.
  fn spawn_worker_listener(&self) {
    let mut tap = self.session.transport.tap_events();
    let session = Arc::clone(&self.session);
    let context = Arc::clone(&self.context_id);
    let emitter = self.events.clone();
    let task = tokio::spawn(async move {
      let mut realms = super::worker::WorkerRealms::new(Arc::clone(&session), &context);
      let known = GetRealms {
        context: Some(&context),
        ..Default::default()
      };
      if let Ok(known) = session.send(&known).await {
        realms.seed(known);
      }
      while let Some(event) = tap.recv().await {
        let Some(event) = event.event() else { continue };
        if let Some(worker) = realms.observe(event) {
          emitter.emit(PageEvent::Worker(worker));
        }
        if matches!(event, BidiEvent::BrowsingContextContextDestroyed(gone) if *gone.context == *context) {
          break;
        }
      }
      realms.close_all();
    });
    self.track_listener(task.abort_handle());
  }

  fn track_listener(&self, handle: tokio::task::AbortHandle) {
    if let Ok(mut guard) = self.listener_tasks.lock() {
      guard.push(handle);
    }
  }

  /// Record that the `BiDi` reference `key` (a `handle` UUID or node
  /// `sharedId`) lives in browsing context `ctx`. No-op for empty keys
  /// or when `ctx` is the page's main context (the default target).
  fn remember_handle_realm(&self, key: &str, ctx: &str) {
    if key.is_empty() || ctx == &*self.context_id {
      return;
    }
    if let Ok(mut map) = self.handle_realms.lock() {
      map.insert(key.to_string(), Arc::from(ctx));
    }
  }

  /// Look up the browsing context a previously-retained handle/sharedId
  /// belongs to, if it was created in a non-main realm.
  fn handle_realm(&self, key: &str) -> Option<Arc<str>> {
    if key.is_empty() {
      return None;
    }
    self.handle_realms.lock().ok().and_then(|map| map.get(key).cloned())
  }

  /// Drop a single reference's realm mapping once the remote is released.
  fn forget_handle_realm(&self, key: &str) {
    if key.is_empty() {
      return;
    }
    if let Ok(mut map) = self.handle_realms.lock() {
      map.remove(key);
    }
  }

  /// Drop every realm mapping — a top-level navigation discards all
  /// realms, so every retained reference becomes invalid.
  fn clear_handle_realms(&self) {
    if let Ok(mut map) = self.handle_realms.lock() {
      map.clear();
    }
  }

  async fn send<C: Command>(&self, command: &C) -> Result<C::Response> {
    self.session.send(command).await
  }

  pub(crate) fn is_retryable_context_error(err: &str) -> bool {
    err.contains("DiscardedBrowsingContextError")
      || err.contains("BrowsingContext does no longer exist")
      || err.contains("BiDi error 'no such frame'")
      || err.contains("BiDi error 'no such window'")
  }

  /// Do `attempt`, and again for up to 5 seconds while the page is open and
  /// its browsing context is being swapped for another
  /// (`DiscardedBrowsingContextError` / `no such frame`).
  async fn retry_context<T, Attempt: Future<Output = Result<T>>>(&self, attempt: impl Fn() -> Attempt) -> Result<T> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
      match attempt().await {
        Err(err)
          if !self.is_closed()
            && Self::is_retryable_context_error(&err.to_string())
            && tokio::time::Instant::now() < deadline =>
        {
          tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        },
        result => return result,
      }
    }
  }

  /// # Errors
  ///
  /// Returns the error of the `script.evaluate` probe of `document.readyState`. A discarded or
  /// missing browsing context is retried for up to 5 seconds before its error is returned.
  pub async fn wait_until_ready(&self) -> Result<()> {
    self
      .retry_context(|| self.evaluate_in("document.readyState", &self.context_id))
      .await
      .map(|_| ())
  }

  /// Map `NavLifecycle` to `BiDi` readiness state.
  fn lifecycle_to_wait(lifecycle: NavLifecycle) -> ReadinessState {
    match lifecycle {
      NavLifecycle::Commit => ReadinessState::None,
      NavLifecycle::DomContentLoaded => ReadinessState::Interactive,
      NavLifecycle::Load => ReadinessState::Complete,
    }
  }

  /// What `expression` comes to in `context`, as plain JSON.
  async fn evaluate_in(&self, expression: &str, context: &str) -> Result<Option<serde_json::Value>> {
    let value = self
      .session
      .run(Evaluate {
        expression,
        target: Target::context(context),
        await_promise: true,
        result_ownership: Some(ResultOwnership::None),
        ..Default::default()
      })
      .await?;
    Ok(remote::json(&value))
  }
}

// ── Helpers ────────────────────────────────────────────────────────────────

/// The frames of `context`, itself first.
fn collect_frames(context: BaseInfo, parent: Option<&str>, frames: &mut Vec<FrameInfo>) {
  frames.push(FrameInfo {
    frame_id: context.context.clone(),
    parent_frame_id: parent.map(str::to_owned),
    name: String::new(),
    url: context.url,
  });
  for child in context.children.into_iter().flatten() {
    collect_frames(child, Some(&context.context), frames);
  }
}
