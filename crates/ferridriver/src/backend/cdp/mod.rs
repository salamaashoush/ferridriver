//! Unified CDP backend -- Chrome `DevTools` Protocol over pipes or WebSocket.
//!
//! Uses a single concrete [`transport::CdpTransport`] backed by either the
//! fd 3/4 debugging pipe or a WebSocket connection. Both share identical page,
//! element, and event handling logic without monomorphising twice.
//!
//! Navigation follows Bun's ChromeBackend.cpp architecture: register a oneshot
//! waiter before sending Page.navigate, then await the waiter which resolves
//! when the reader task sees Page.loadEventFired for that session.

mod browser;
mod connections;
mod element;
pub(crate) mod lightpanda;
mod network_tracker;
mod page_capture;
mod page_emulation;
mod page_eval;
mod page_input;
mod page_interception;
mod page_listeners;
mod page_navigation;
mod paused;
pub mod pipe;
mod private_world;
pub(crate) mod recording;
mod recycle;
mod remote;
pub use recycle::RetireHints;
mod renderer;
mod screenshot;
mod settings;
pub mod transport;
pub mod ws;

#[cfg(test)]
mod key_event_tests;
#[cfg(test)]
mod listener_tests;
#[cfg(test)]
mod startup_tests;

use base64::Engine as _;

use super::{
  AnyElement, AnyPage, AxNodeData, AxProperty, BackgroundColor, CookieData, ImageFormat, MetricData, ScreenshotCapture,
  ScreenshotScale,
};
use crate::console_message::ConsoleMessage;
use crate::error::{FerriError, Result};
use crate::network::{
  self, BodyFn, HeaderEntry, Headers, RawHeadersFn, RemoteAddr, Request as NetworkRequest, RequestInit, RequestSizes,
  RequestTiming, Response, ResponseInit, SecurityDetails, WebSocket,
};
use ferridriver_cdp_proto::emulation::SetDeviceMetricsOverride;
use ferridriver_cdp_proto::input::{DispatchKeyEvent, DispatchKeyType, DragData, MouseButton};
use ferridriver_cdp_proto::network::EmulateNetworkConditions;
use ferridriver_cdp_proto::page::{
  AddScriptToEvaluateOnNewDocument, AddScriptToEvaluateOnNewDocumentResponse, GetFrameTree,
};
use ferridriver_cdp_proto::runtime::{CallFunctionOn, Evaluate, ReleaseObject};
use ferridriver_types::keyboard::KeyStroke;
use rustc_hash::FxHashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use transport::{CdpMessage, CdpTransport, Prepared};

pub(crate) const LC_COMMIT: u8 = 0b001;
pub(crate) const LC_DOMCONTENTLOADED: u8 = 0b010;
pub(crate) const LC_LOAD: u8 = 0b100;

/// The name of the isolated world ferridriver's own scripts run in where
/// the page's changes to the DOM objects must not reach them.
pub(crate) const UTILITY_WORLD: &str = "__ferridriver_utility";

/// A dedicated worker's own session, auto-attached under its page's.
pub struct CdpWorker {
  transport: Arc<CdpTransport>,
  session_id: Arc<str>,
  /// Cached `Runtime.RemoteObjectId` of `globalThis` (with `globalThis.__fd`
  /// bootstrapped) so subsequent evaluations run via `Runtime.callFunctionOn`
  /// without re-shipping the utility script.
  global_object_id: Arc<tokio::sync::OnceCell<String>>,
  /// Turns true once a service worker's script has run, before which its
  /// realm is empty. `None` for a dedicated worker.
  loaded: Option<tokio::sync::watch::Receiver<bool>>,
}

/// How long an evaluation waits for a service worker's script. Chromium
/// before 143 never says that it has run.
const SCRIPT_LOAD_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

impl Clone for CdpWorker {
  fn clone(&self) -> Self {
    Self {
      transport: Arc::clone(&self.transport),
      session_id: Arc::clone(&self.session_id),
      global_object_id: Arc::clone(&self.global_object_id),
      loaded: self.loaded.clone(),
    }
  }
}

impl crate::worker::WorkerSession for CdpWorker {
  fn call_utility_evaluate<'a>(
    &'a self,
    fn_source: &'a str,
    args: &'a [crate::protocol::SerializedValue],
    handles: &'a [crate::protocol::HandleId],
    is_function: Option<bool>,
    return_by_value: bool,
  ) -> futures::future::BoxFuture<'a, Result<crate::js_handle::EvaluateResult>> {
    Box::pin(self.call_utility_evaluate_impl(fn_source, args, handles, is_function, return_by_value))
  }

  fn release_handle<'a>(
    &'a self,
    remote: &'a crate::js_handle::HandleRemote,
  ) -> futures::future::BoxFuture<'a, Result<()>> {
    Box::pin(self.release_handle_impl(remote))
  }
}

impl CdpWorker {
  pub(super) fn new(transport: Arc<CdpTransport>, session_id: Arc<str>) -> Self {
    Self {
      transport,
      session_id,
      global_object_id: Arc::new(tokio::sync::OnceCell::new()),
      loaded: None,
    }
  }

  /// Evaluate only after `loaded` turns true.
  pub(super) fn once_loaded(mut self, loaded: tokio::sync::watch::Receiver<bool>) -> Self {
    self.loaded = Some(loaded);
    self
  }

  async fn ensure_global_object(&self) -> Result<&str> {
    if let Some(mut loaded) = self.loaded.clone() {
      let _ = tokio::time::timeout(SCRIPT_LOAD_WAIT, loaded.wait_for(|loaded| *loaded)).await;
    }
    let id = self
      .global_object_id
      .get_or_try_init(|| async {
        let expression = crate::worker::worker_bootstrap_expression();
        let evaluate = Evaluate {
          expression: &expression,
          return_by_value: Some(false),
          ..Evaluate::default()
        };
        let answer = self.transport.send(Some(&self.session_id), &evaluate).await?;
        remote::outcome(answer.result, answer.exception_details.as_deref())?
          .object_id
          .ok_or_else(|| FerriError::protocol("Runtime.evaluate", "worker global has no objectId"))
      })
      .await?;
    Ok(id.as_str())
  }

  async fn call_utility_evaluate_impl(
    &self,
    fn_source: &str,
    args: &[crate::protocol::SerializedValue],
    handles: &[crate::protocol::HandleId],
    is_function: Option<bool>,
    return_by_value: bool,
  ) -> Result<crate::js_handle::EvaluateResult> {
    let global_id = self.ensure_global_object().await?;
    let normalized = crate::js_handle::normalize_evaluation_expression(fn_source, is_function);
    let mut arguments = remote::utility_arguments(is_function, return_by_value, &normalized, args)?;
    for handle in handles {
      match handle {
        crate::protocol::HandleId::Cdp { object_id, session_id }
          if session_id.as_deref() == Some(&*self.session_id) =>
        {
          arguments.push(remote::by_id(object_id));
        },
        _ => {
          return Err(FerriError::invalid_argument(
            "arg",
            "a handle belongs to its own realm and cannot be passed to a worker",
          ));
        },
      }
    }

    let call = CallFunctionOn {
      object_id: Some(global_id),
      function_declaration: crate::worker::WORKER_UTILITY_EVAL_WRAPPER,
      arguments: Some(&arguments),
      await_promise: Some(true),
      return_by_value: Some(return_by_value),
      ..CallFunctionOn::default()
    };
    let answer = self.transport.send(Some(&self.session_id), &call).await?;
    let result = remote::outcome(answer.result, answer.exception_details.as_deref())?;
    remote::evaluated(result, return_by_value, Some(&self.session_id))
  }

  async fn release_handle_impl(&self, remote: &crate::js_handle::HandleRemote) -> Result<()> {
    let crate::js_handle::HandleRemote::Cdp { object_id, .. } = remote else {
      return Ok(());
    };
    match self
      .transport
      .send(Some(&self.session_id), &ReleaseObject { object_id })
      .await
    {
      Ok(_) => Ok(()),
      Err(err) if err.is_target_closed_error() => Ok(()),
      Err(err) => Err(err),
    }
  }
}

/// Which CDP server implementation sits on the other side of the wire.
///
/// Most CDP logic is shared verbatim between Chromium and Lightpanda; this
/// tag isolates the narrow places where Lightpanda's server differs (headless
/// only with no OS window chrome, PNG-only screenshots, omitted `frame.name`
/// on `Page.frameNavigated`, and unsupported Chrome-only domains).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CdpFlavor {
  #[default]
  Chromium,
  Lightpanda,
}

impl CdpFlavor {
  pub(crate) const fn is_lightpanda(self) -> bool {
    matches!(self, Self::Lightpanda)
  }
}

/// Whether default-context pages receive intrusive defaults (media emulation,
/// download behavior) on `connectOverCDP`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DefaultOverrides {
  #[default]
  Apply,
  Skip,
}

impl DefaultOverrides {
  pub(crate) const fn from_no_defaults(no_defaults: bool) -> Self {
    if no_defaults { Self::Skip } else { Self::Apply }
  }

  pub(crate) const fn is_skipped(self) -> bool {
    matches!(self, Self::Skip)
  }
}

// ---- CdpBrowser --------------------------------------------------------

pub struct CdpBrowser {
  transport: Arc<CdpTransport>,
  child: Arc<tokio::sync::Mutex<Option<super::process::ChildGroup>>>,
  /// Track targetId -> sessionId for already-attached targets. Shared
  /// across clones: it is a cache of what the browser told us, and the
  /// attach listener (which has no `self`) prunes it on detach — a
  /// per-clone copy would keep growing one dead entry per page opened.
  attached_targets: AttachedTargets,
  /// Contexts emptied for reuse (see [`recycle`]). Shared across clones:
  /// a context retired through one handle is taken through another.
  spares: Arc<recycle::Spares>,
  /// Product version string captured from CDP `Browser.getVersion().product`
  /// at handshake time. Matches what Playwright surfaces via `browser.version()`
  /// (its initializer stores the same value and returns it synchronously).
  /// Example: `"HeadlessChrome/120.0.6099.109"`.
  version: Arc<str>,
  user_agent: Arc<str>,
  pub(crate) isolated_contexts: bool,
  flavor: CdpFlavor,
  /// Whether this browser draws real window chrome, so a viewport has
  /// to account for the title bar and borders when it sizes the window
  /// (Playwright's `browser.options.headful`).
  ///
  /// Read off the product string rather than a launch flag: the connect
  /// and discover paths never saw one, and the browser on the other end
  /// of a discover command is the only thing that knows how it started.
  pub(crate) headful: bool,
  /// Skip intrusive default overrides (media emulation, download behavior) on
  /// the existing default context while keeping focus emulation enabled.
  default_overrides: DefaultOverrides,
  /// Held by whichever page is being captured in a browser that draws
  /// only the tab in front. See [`Self::front_tab_turn`].
  front_tab: Arc<tokio::sync::Mutex<()>>,
  /// Popup announcement subscriptions (see
  /// [`crate::backend::PopupInfo`]). Arc-shared across browser clones
  /// so a pump subscribed through any clone observes popups claimed by
  /// the connect-time listener.
  popup_taps: crate::backend::PopupTaps,
  /// Ownership ledger between `new_page` and the attach listener (see
  /// [`CreateLedger`]). Arc-shared across clones — `PageOpenPlan`
  /// clones the browser, and its `new_page` must coordinate with the
  /// original's listener.
  create_ledger: Arc<CreateLedger>,
  /// Popups the attach listener has seen open and the pump has not yet
  /// registered.
  popups: crate::backend::PopupWatch,
  /// Owned `--user-data-dir` for launched browsers. Held as `Arc<TempDir>` so
  /// cheap `Clone`s share ownership, and the directory is removed from disk
  /// when the last handle drops (after the `Child` is killed via
  /// `kill_on_drop(true)`). `None` for `connect()` — we don't own the dir
  /// of a browser someone else launched.
  user_data_dir: Option<Arc<super::async_tempdir::AsyncTempDir>>,
  /// Whether `close` lets the launched browser exit by itself so a profile
  /// it keeps is written out. A throwaway profile, or a browser that keeps
  /// none, is killed instead.
  flushes_on_close: bool,
  /// For a server that holds one browser context per connection, the
  /// connections its contexts live on. `None`: every context is on this
  /// browser's own connection.
  connections: Option<Arc<connections::ContextConnections>>,
  /// Per-context offline/network emulation state and active dedicated worker
  /// sessions, shared with pages and the attach listener (Playwright #44516).
  network_registry: Arc<ContextNetworkRegistry>,
  /// One downloads directory per browser, shared by every page it
  /// opens. Chrome names downloads uniquely (`allowAndName`), so a
  /// per-page directory bought nothing and cost a mkdir on every page
  /// open plus a leaked directory whenever teardown was skipped.
  downloads_dir: Arc<DownloadsDir>,
  /// Abort handles for the two attach-listener tasks.
  ///
  /// Both hold an `Arc` clone of the transport while parked on one of its
  /// taps, so neither can end on its own: the transport keeps the tasks
  /// alive and the tasks keep the transport alive. Closing the browser has
  /// to cut that cycle, or the transport, its reader/writer tasks and its
  /// connection fd survive every closed browser.
  attach_tasks: Arc<AttachTasks>,
  webdriver: Option<Arc<dyn super::common::OwnedResource>>,
  pub(crate) android: Option<Arc<crate::android::AndroidOwner>>,
}

struct AttachTasks(Vec<tokio::task::AbortHandle>);

impl AttachTasks {
  fn abort(&self) {
    for handle in &self.0 {
      handle.abort();
    }
  }
}

impl Drop for AttachTasks {
  fn drop(&mut self) {
    self.abort();
  }
}

pub(crate) use browser::DevToolsTracingHandle;
use browser::{
  AttachedTargets, CreateLedger, FRONT_TAB_ATTEMPTS, FRONT_TAB_DRAWN, glob_to_cdp_url_pattern, window_insets,
};
use network_tracker::{NetworkTracker, PendingWebMcpInvocation, cookie_from_cdp, cookie_to_cdp};

/// Map a CDP protocol error indicating an unimplemented command (`wasn't found`)
/// or an explicit `"not supported"` refusal to [`FerriError::Unsupported`],
/// leaving transport, timeout, and other errors untouched.
pub(super) fn map_cdp_unsupported(error: FerriError, reason: &str) -> FerriError {
  if let FerriError::Protocol { ref message, .. } = error {
    let lower = message.to_ascii_lowercase();
    if lower.contains("wasn't found") || lower.contains("not supported") || lower.contains("not implemented") {
      return FerriError::unsupported(reason);
    }
  }
  error
}

// ---- CdpPage ------------------------------------------------------------

use super::common::{UTILITY_EVAL_WRAPPER, f64_to_u64_saturating};

/// One context option's label and the command that applies it.
type ContextOptionCommand<'a> = (&'static str, futures::future::BoxFuture<'a, Result<()>>);

fn collect_frames(tree: &ferridriver_cdp_proto::page::FrameTree, out: &mut Vec<super::FrameInfo>) {
  out.push(transport::navigated_frame(&tree.frame));
  for child in tree.child_frames.iter().flatten() {
    collect_frames(child, out);
  }
}

/// Lifecycle state for a page's current document.
/// Tracks which lifecycle events have fired and which document they belong to.
/// Updated synchronously by the transport reader. Checked synchronously by `goto()`.
pub struct LifecycleState {
  /// loaderId of the current committed document (from Page.frameNavigated).
  pub current_loader_id: String,
  /// Generation counter bumped on every `Page.frameStartedNavigating`. A
  /// post-input "settle" snapshots this before an action and waits for a
  /// commit only if it advanced — Playwright's `waitForSignalsCreatedBy`
  /// barrier, with zero cost when the action started no navigation.
  pub nav_started_seq: u64,
  /// Generation counter bumped on every `Page.frameNavigated` (commit). The
  /// settle waits for THIS to advance (not a loaderId change) so a reload —
  /// which re-commits the same loaderId — also satisfies the barrier.
  pub nav_committed_seq: u64,
  /// Generation counter bumped on every `Page.navigatedWithinDocument`
  /// (any frame), with the frame it named. A history step onto an entry
  /// of the same document commits no loader, so this is the only signal
  /// that it landed.
  pub same_document_seq: u64,
  pub same_document_frame: String,
  /// Lifecycle events fired for the current document.
  pub fired: u8,
  /// Set by the transport dispatcher when `Inspector.targetCrashed`
  /// fires for the page's session. Goto/reload/wait-for-navigation
  /// observe this and bail out with a typed error instead of stalling
  /// until the lifecycle timeout. Mirrors Playwright's
  /// `Page.openScope` cancellation in `raceNavigationAction`.
  pub crashed: bool,
}

/// Per-page temp directory Chrome writes downloads into. Shared by the
/// two `CdpPage` construction sites (attach-to-existing and `new_page`).
fn new_downloads_dir() -> Result<Arc<DownloadsDir>> {
  Ok(Arc::new(DownloadsDir {
    local: LocalDownloadsDir::Temp(
      tempfile::Builder::new()
        .prefix("ferridriver-downloads-")
        .tempdir()
        .map_err(|e| FerriError::Backend(format!("downloads tempdir: {e}")))?,
    ),
    remote: std::sync::OnceLock::new(),
  }))
}

fn downloads_dir_for(path: Option<&std::path::Path>) -> Result<Arc<DownloadsDir>> {
  match path {
    Some(dir) => {
      std::fs::create_dir_all(dir).map_err(|e| FerriError::Backend(format!("create artifacts/downloads dir: {e}")))?;
      Ok(Arc::new(DownloadsDir {
        local: LocalDownloadsDir::Fixed(dir.to_path_buf()),
        remote: std::sync::OnceLock::new(),
      }))
    },
    None => new_downloads_dir(),
  }
}

enum LocalDownloadsDir {
  Temp(tempfile::TempDir),
  Fixed(std::path::PathBuf),
}

impl LocalDownloadsDir {
  fn path(&self) -> &std::path::Path {
    match self {
      Self::Temp(dir) => dir.path(),
      Self::Fixed(path) => path.as_path(),
    }
  }
}

/// Where a browser's downloads are kept on this machine, and where the
/// browser writes them when that is somewhere else.
pub(crate) struct DownloadsDir {
  local: LocalDownloadsDir,
  remote: std::sync::OnceLock<crate::download::RemoteDownloads>,
}

impl DownloadsDir {
  /// The directory on this machine a finished download is read from.
  pub(crate) fn path(&self) -> &std::path::Path {
    self.local.path()
  }

  /// The directory the browser is told to download into.
  fn browser_path(&self) -> std::borrow::Cow<'_, str> {
    match self.remote.get() {
      Some(remote) => std::borrow::Cow::Borrowed(&remote.directory),
      None => self.local.path().to_string_lossy(),
    }
  }
}

impl LifecycleState {
  fn new() -> Self {
    Self {
      current_loader_id: String::new(),
      nav_started_seq: 0,
      nav_committed_seq: 0,
      same_document_seq: 0,
      same_document_frame: String::new(),
      fired: 0,
      crashed: false,
    }
  }
}

/// The command that has `conditions` hold on a session.
pub(crate) fn network_conditions(
  offline: bool,
  conditions: crate::options::NetworkConditions,
) -> EmulateNetworkConditions {
  EmulateNetworkConditions {
    offline,
    latency: conditions.latency,
    download_throughput: conditions.download_throughput.unwrap_or(-1.0),
    upload_throughput: conditions.upload_throughput.unwrap_or(-1.0),
    ..EmulateNetworkConditions::default()
  }
}

/// Apply `Network.emulateNetworkConditions` to an attached dedicated worker
/// session (Playwright #44516). Pipelines `Network.enable` and
/// `Network.emulateNetworkConditions` in FIFO order; errors are ignored because
/// a worker may detach concurrently or attach through multiple scopes.
pub(crate) async fn apply_worker_network_conditions(
  transport: &CdpTransport,
  worker_session_id: &str,
  offline: bool,
  conditions: crate::options::NetworkConditions,
) {
  let (enable, emulate) = (
    ferridriver_cdp_proto::network::Enable::default(),
    network_conditions(offline, conditions),
  );
  let _ = tokio::join!(
    transport.send(Some(worker_session_id), &enable),
    transport.send(Some(worker_session_id), &emulate),
  );
}

/// Shared per-context offline/network state and active dedicated worker
/// sessions for a [`CdpBrowser`].
///
/// Tracks:
/// - current `(offline, NetworkConditions)` per `browserContextId` (`""` for default context)
/// - active page `sessionId` -> context key (so page-scoped worker attach events
///   missing `targetInfo.browserContextId` still resolve their context)
/// - active dedicated worker `sessionId` -> context key (so `setOffline()` toggles
///   fan out `Network.emulateNetworkConditions` to every running dedicated worker)
#[derive(Default)]
pub(crate) struct ContextNetworkRegistry {
  inner: std::sync::Mutex<ContextNetworkRegistryInner>,
}

#[derive(Default)]
struct ContextNetworkRegistryInner {
  by_context: FxHashMap<String, (bool, crate::options::NetworkConditions)>,
  page_sessions: FxHashMap<String, String>,
  worker_sessions: FxHashMap<String, String>,
}

impl ContextNetworkRegistry {
  fn lock(&self) -> std::sync::MutexGuard<'_, ContextNetworkRegistryInner> {
    self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  pub(crate) fn context_key(browser_context_id: Option<&str>) -> &str {
    browser_context_id.unwrap_or("")
  }

  pub(crate) fn register_page_session(&self, page_session_id: &str, browser_context_id: Option<&str>) {
    self.lock().page_sessions.insert(
      page_session_id.to_string(),
      Self::context_key(browser_context_id).to_string(),
    );
  }

  pub(crate) fn resolve_context_key(
    &self,
    browser_context_id: Option<&str>,
    parent_session_id: Option<&str>,
  ) -> String {
    if let Some(ctx) = browser_context_id {
      return ctx.to_string();
    }
    if let Some(parent) = parent_session_id
      && let Some(ctx) = self.lock().page_sessions.get(parent)
    {
      return ctx.clone();
    }
    String::new()
  }

  pub(crate) fn register_worker(&self, worker_session_id: &str, context_key: &str) {
    self
      .lock()
      .worker_sessions
      .insert(worker_session_id.to_string(), context_key.to_string());
  }

  pub(crate) fn remove_session(&self, session_id: &str) {
    let mut inner = self.lock();
    inner.worker_sessions.remove(session_id);
    inner.page_sessions.remove(session_id);
  }

  pub(crate) fn set_context_conditions(
    &self,
    browser_context_id: Option<&str>,
    offline: bool,
    conditions: crate::options::NetworkConditions,
  ) -> Vec<String> {
    let key = Self::context_key(browser_context_id);
    let mut inner = self.lock();
    if offline || conditions.is_throttled() {
      inner.by_context.insert(key.to_string(), (offline, conditions));
    } else {
      inner.by_context.remove(key);
    }
    inner
      .worker_sessions
      .iter()
      .filter(|(_, ctx)| ctx.as_str() == key)
      .map(|(sid, _)| sid.clone())
      .collect()
  }

  pub(crate) fn conditions_for(&self, context_key: &str) -> Option<(bool, crate::options::NetworkConditions)> {
    self.lock().by_context.get(context_key).copied()
  }

  pub(crate) fn clear_context(&self, browser_context_id: &str) {
    let mut inner = self.lock();
    inner.by_context.remove(browser_context_id);
    inner.page_sessions.retain(|_, ctx| ctx != browser_context_id);
    inner.worker_sessions.retain(|_, ctx| ctx != browser_context_id);
  }
}

/// What the Fetch listener answers authentication challenges with: the
/// site's credentials for a server's challenge, the proxy's for the
/// proxy's.
#[derive(Clone)]
struct Credentials {
  server: Arc<tokio::sync::RwLock<Option<Vec<crate::options::HttpCredentials>>>>,
  proxy: Arc<tokio::sync::RwLock<Option<crate::options::HttpCredentials>>>,
}

/// Page handle for the CDP backend. Cheaply cloneable (single `Arc` pointer).
#[derive(Clone)]
pub struct CdpPage(Arc<CdpPageInner>);

impl std::ops::Deref for CdpPage {
  type Target = CdpPageInner;

  fn deref(&self) -> &Self::Target {
    &self.0
  }
}

#[doc(hidden)]
#[derive(Clone)]
pub struct CdpPageInner {
  pub shared: super::SharedPageState,
  transport: Arc<CdpTransport>,
  session_id: Option<Arc<str>>,
  /// The setup of a popup that attached paused; idle on every other page.
  setup: Arc<paused::PausedSetup>,
  pub(crate) target_id: Arc<str>,
  /// Browser context ID for isolated contexts (used for `Target.disposeBrowserContext` on close).
  browser_context_id: Option<Arc<str>>,
  /// Frame ID -> execution context ID mapping for frame-scoped evaluation.
  frame_contexts: Arc<std::sync::RwLock<FxHashMap<String, i64>>>,
  /// Frame ID -> the execution context of its utility world, once the
  /// browser has announced one. The engine is registered there as a
  /// new-document script, so the world exists for every document without
  /// being asked for; `fill` reads it here instead of asking.
  utility_contexts: Arc<std::sync::RwLock<FxHashMap<String, i64>>>,
  renderers: Arc<renderer::Renderers>,
  /// Notified by the wire observer after each map insert so
  /// [`CdpPage::resolve_frame_context`] wakes on the exact event instead
  /// of polling on a 10ms tick.
  frame_contexts_notify: Arc<tokio::sync::Notify>,
  /// Registered exposed binding callbacks (source-aware; plain exposed
  /// functions are wrapped by `AnyPage::expose_function`).
  pub exposed_fns: Arc<tokio::sync::RwLock<FxHashMap<String, crate::backend::PageBinding>>>,
  /// Guards one-time bootstrap of the `__fd_bc` binding channel. A
  /// `Mutex<bool>` (not an `AtomicBool`): concurrent
  /// `exposeFunction`/`exposeBinding`/`routeWebSocket` callers must SERIALIZE
  /// on the bootstrap — a second caller that merely observed "already
  /// initialized" via an atomic swap would race ahead and evaluate
  /// `__fd_bc.add(...)` before the first caller's controller script has
  /// defined `__fd_bc`, throwing "Uncaught". Holding the lock across the
  /// whole bootstrap makes late callers wait for it to finish.
  binding_initialized: Arc<tokio::sync::Mutex<bool>>,
  /// Registered route handlers for network interception.
  routes: Arc<tokio::sync::RwLock<Vec<crate::route::RegisteredRoute>>>,
  fetch: Arc<renderer::FetchState>,
  /// HTTP credentials for Fetch.authRequired handling (digest/NTLM/basic).
  http_credentials: Arc<tokio::sync::RwLock<Option<Vec<crate::options::HttpCredentials>>>>,
  /// The context proxy's credentials, which answer only challenges whose
  /// `authChallenge.source` is `Proxy`.
  proxy_credentials: Arc<tokio::sync::RwLock<Option<crate::options::HttpCredentials>>>,
  /// Cached main frame ID to avoid repeated `Page.getFrameTree` calls.
  main_frame_id: Arc<tokio::sync::OnceCell<String>>,
  /// Most recently applied `Emulation.setDeviceMetricsOverride`
  /// params. Used by `emulate_viewport` to skip the redundant
  /// `setDeviceMetricsOverride` RTT that `apply_context_options`
  /// would otherwise pay re-applying the same size+orientation
  /// `enable_domains` already sent at page-init time, as Playwright's
  /// `_metricsOverride` does (`crPage.ts`).
  /// Touch emulation lives in a separate command and runs through its
  /// own idempotent path so changing `has_touch` doesn't get masked
  /// by a metrics-only cache hit.
  last_metrics: Arc<std::sync::Mutex<Option<SetDeviceMetricsOverride>>>,
  /// The media last emulated on this session; short-circuits redundant
  /// calls when context options match defaults.
  last_media: Arc<std::sync::Mutex<Option<settings::Media>>>,
  /// Whether the browser draws real window chrome (see
  /// [`CdpBrowser::headful`]).
  pub(crate) headful: bool,
  no_defaults: bool,
  flavor: CdpFlavor,
  /// The browser window this page's target lives in, resolved on first
  /// use by `Browser.getWindowForTarget`.
  ///
  /// Fetched lazily rather than at page init (where Playwright fetches
  /// it) so a page that never emulates a viewport pays no RTT for it.
  /// Chrome answers with an error for targets that have no real window
  /// — Edge's internal UI pages, and every target in a browser with no
  /// UI at all — so the cell simply stays empty and nothing is resized.
  window_id: Arc<tokio::sync::OnceCell<i64>>,
  /// The context's `screen`, if it was given one. Held because
  /// `window.screen` is reported by the SAME override that carries the
  /// viewport, so every later `setViewportSize` has to re-send it or
  /// the screen silently collapses back onto the viewport.
  context_screen: Arc<std::sync::Mutex<Option<crate::options::ScreenSize>>>,
  /// Frame tree captured during the per-page `enable_domains` parallel
  /// batch — `Page::with_context::seed_frame_cache` consumes this
  /// instead of paying a sequential `Page.getFrameTree` RTT once
  /// per new page. `None` for backends/paths that didn't pre-seed
  /// (e.g. attach-to-existing); callers fall back to a fresh fetch.
  seeded_frame_tree: Arc<std::sync::Mutex<Option<Vec<super::FrameInfo>>>>,
  /// Last known cursor position. Updated by every `mousePressed` /
  /// `mouseMoved` we ship; consulted by `click_at_with` to skip the
  /// pre-press `mouseMoved` when the cursor is already at the
  /// target (Playwright tracks this as `_lastPosition`). Saves one
  /// CDP RTT per click on tight loops where the cursor stays put
  /// between clicks (the common bench shape: click → assert → click
  /// the same button again).
  last_cursor_pos: Arc<std::sync::Mutex<Option<(f64, f64)>>>,
  /// Lifecycle state for current document — tracks loaderId + fired events.
  /// Updated synchronously by the transport reader task. Checked synchronously by `goto()`.
  lifecycle: Arc<std::sync::Mutex<LifecycleState>>,
  /// Notification sent when lifecycle state is updated.
  lifecycle_notify: Arc<tokio::sync::Notify>,
  /// Manager for lazy engine injection.
  injected_script: Arc<InjectedScriptManager>,
  /// Most recent main-document `Request` observed by the network
  /// listener. Cleared by `goto`/`reload`/`go_back`/`go_forward` before
  /// issuing the navigation so same-document navigations (no new
  /// request) resolve as "no response" — mirrors Playwright's
  /// `Response | null` contract on `page.goto`.
  nav_request_slot: crate::network::NavRequestSlot,
  /// Idempotency latch for `Page.setInterceptFileChooserDialog`.
  /// Mirrors Playwright's `_updateFileChooserInterception` lazy
  /// enabling: the CDP command fires once, the first time a user
  /// shows interest (`page.on('filechooser', ...)`,
  /// `wait_for_file_chooser`, etc.). With no listener registered the
  /// command is never sent — saves one RTT per page in workloads
  /// that don't use file pickers.
  pub file_chooser_intercept_enabled: Arc<std::sync::atomic::AtomicBool>,
  pub(crate) screencast_hub: crate::backend::screencast::ScreencastHub,
  /// The page's native recording; see [`recording`].
  pub(crate) screen_recorder: recording::ScreenRecorder,
  /// Idempotency latch for `Browser.setDownloadBehavior`. Lazy
  /// enabling: the CDP command fires once, the first time a user
  /// shows interest in downloads (`page.on('download', ...)`,
  /// `wait_for_download`, etc.). Saves one RTT per page on workloads
  /// that don't trigger downloads. Note: `apply_context_options`
  /// still fires the command when `accept_downloads` is explicitly
  /// set in the bag, so opt-in callers keep working without needing
  /// to register a listener first.
  pub download_behavior_enabled: Arc<std::sync::atomic::AtomicBool>,
  /// Whether this context accepts downloads at all
  /// (`BrowserContextOptions::accept_downloads`, default `true`).
  ///
  /// Read by [`CdpPage::enable_download_behavior`] rather than sent from
  /// `apply_context_options`, because there is only room for one
  /// `Browser.setDownloadBehavior` answer per context and two senders
  /// would race: the lazy latch used to overwrite an explicit `deny`
  /// with `allowAndName` the moment anything registered a download
  /// listener, which is why `acceptDownloads: false` did nothing.
  pub accept_downloads: Arc<std::sync::atomic::AtomicBool>,
  /// Per-page temp directory that Chrome is configured to write
  /// downloads into (via `Browser.setDownloadBehavior({ behavior:
  /// 'allowAndName', downloadPath, eventsEnabled: true })`). Held in
  /// an `Arc` so the directory lives as long as any [`crate::download::Download`]
  /// referencing a file under it — drop cleans up orphaned files
  /// (matches Playwright's per-context `_downloadsPath` cleanup on
  /// close).
  pub(crate) downloads_dir: Arc<DownloadsDir>,
  pub(crate) network_idle: Arc<crate::network_idle::NetworkIdle>,
  /// Abort handles for every per-page listener task
  /// (`attach_listeners`, the Fetch interceptor). The listeners
  /// subscribe to TRANSPORT event channels, which stay open for the
  /// browser's whole life — without an explicit abort in
  /// [`CdpPage::close_page`] each closed page leaves ~10 live tasks that
  /// wake on every subsequent CDP event and pin the page's state
  /// (emitter, managers, logs) until the browser exits.
  listener_tasks: Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>>,
  /// Native drag-and-drop interception state. See [`DragManagerState`].
  drag_manager: Arc<DragManagerState>,
  /// Cached latch for `Emulation.setTouchEmulationEnabled` so repeated `tap()`
  /// calls on the same page skip the redundant enable RTT.
  touch_emulation_enabled: Arc<std::sync::atomic::AtomicBool>,
  /// Shared per-context offline/network state and dedicated worker registry.
  network_registry: Arc<ContextNetworkRegistry>,
}

impl std::ops::Deref for CdpPageInner {
  type Target = super::SharedPageState;

  fn deref(&self) -> &Self::Target {
    &self.shared
  }
}

/// Port of Playwright's `crDragDrop.ts::DragManager` plus the
/// pressed-button bookkeeping its `RawMouseImpl` receives from the
/// client-side `Mouse` class.
///
/// Chromium cannot drive a native drag through plain
/// `Input.dispatchMouseEvent`: a `mousePressed` + `mouseMoved` over a
/// `draggable` element starts a browser-side drag session that swallows
/// every subsequent synthetic mouse event, wedging pointer input for the
/// rest of the page's life. Playwright's answer — mirrored here — is to
/// intercept the drag (`Input.setInterceptDrags`), receive its payload
/// via the `Input.dragIntercepted` event, and re-dispatch the drag
/// itself with `Input.dispatchDragEvent` (`dragEnter` / `dragOver` /
/// `drop` / `dragCancel`).
/// One page-side call of an exposed binding, parsed in the tracker loop
/// and handed to the serial dispatch task in wire order.
struct BindingCall {
  fn_name: String,
  seq: u64,
  args: Vec<serde_json::Value>,
  /// Execution context the call came from; the result is delivered back
  /// into it, not the main frame's.
  ctx_id: i64,
  source: crate::events::BindingSource,
}

struct DragManagerState {
  /// `Input.DragData` captured from `Input.dragIntercepted` while a
  /// native drag is in flight; `None` when no drag is active. While
  /// `Some`, mouse moves become `dragOver`, mouse up becomes `drop`,
  /// and Escape becomes `dragCancel`.
  drag_data: tokio::sync::Mutex<Option<DragData>>,
  /// Currently-pressed buttons as a CDP `buttons` bitmask
  /// (left=1, right=2, middle=4). Updated by mouse down/up; moves
  /// consult it to decide drag interception and to stamp
  /// `button`/`buttons` on drag mousemoves so page handlers gating on
  /// `event.buttons` see the held state.
  buttons: std::sync::Mutex<u32>,
  /// Latest `Input.dragIntercepted` payload (`params.data`), written
  /// by the lossless tap task; consumed by the intercept flow.
  intercepted_slot: std::sync::Mutex<Option<DragData>>,
  /// Wakes the intercept flow when `intercepted_slot` fills.
  intercepted_notify: tokio::sync::Notify,
  /// One-time latch for the `Input.dragIntercepted` tap task.
  tap_started: std::sync::atomic::AtomicBool,
}

impl DragManagerState {
  fn new() -> Arc<Self> {
    Arc::new(Self {
      drag_data: tokio::sync::Mutex::new(None),
      buttons: std::sync::Mutex::new(0),
      intercepted_slot: std::sync::Mutex::new(None),
      intercepted_notify: tokio::sync::Notify::new(),
      tap_started: std::sync::atomic::AtomicBool::new(false),
    })
  }

  fn pressed_buttons(&self) -> u32 {
    self.buttons.lock().map_or(0, |g| *g)
  }

  fn update_buttons(&self, f: impl FnOnce(&mut u32)) -> u32 {
    let mut guard = match self.buttons.lock() {
      Ok(g) => g,
      Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard);
    *guard
  }

  /// CDP `button` field for a mousemove: the primary held button, or
  /// `"none"` when nothing is pressed (mirrors Playwright's
  /// `_lastButton` threading into `RawMouse.move`).
  fn move_button(&self) -> MouseButton {
    let mask = self.pressed_buttons();
    if mask & 1 != 0 {
      MouseButton::Left
    } else if mask & 2 != 0 {
      MouseButton::Right
    } else if mask & 4 != 0 {
      MouseButton::Middle
    } else {
      MouseButton::None
    }
  }
}

/// The commands macOS binds to a key, which Chromium runs only when told:
/// headless it has no `NSApplication` to look them up.
fn editing_commands(stroke: &KeyStroke, mac: bool) -> Vec<String> {
  if !mac {
    return Vec::new();
  }
  ferridriver_types::keyboard::mac_editing_commands(stroke.description.code, stroke.modifiers)
    .into_iter()
    .map(str::to_string)
    .collect()
}

fn key_event(stroke: &KeyStroke, r#type: DispatchKeyType) -> DispatchKeyEvent<'_> {
  let description = &stroke.description;
  DispatchKeyEvent {
    r#type,
    modifiers: Some(stroke.modifiers.into()),
    code: Some(description.code),
    key: Some(description.key),
    windows_virtual_key_code: Some(description.key_code_without_location.into()),
    location: Some(description.location.into()),
    is_keypad: Some(description.is_keypad()),
    timestamp: None,
    text: None,
    unmodified_text: None,
    key_identifier: None,
    native_virtual_key_code: None,
    auto_repeat: None,
    is_system_key: None,
    commands: None,
  }
}

/// A keydown. A key that types nothing is a `rawKeyDown`, which gives the
/// page no `keypress`.
fn key_down<'a>(stroke: &'a KeyStroke, commands: &'a [String]) -> DispatchKeyEvent<'a> {
  let text = stroke.description.text;
  let r#type = if text.is_empty() {
    DispatchKeyType::RawKeyDown
  } else {
    DispatchKeyType::KeyDown
  };
  DispatchKeyEvent {
    text: Some(text),
    unmodified_text: Some(text),
    auto_repeat: Some(stroke.auto_repeat),
    commands: Some(commands),
    ..key_event(stroke, r#type)
  }
}

fn key_up(stroke: &KeyStroke) -> DispatchKeyEvent<'_> {
  key_event(stroke, DispatchKeyType::KeyUp)
}

fn cdp_button_bit(button: &str) -> u32 {
  match button {
    "left" => 1,
    "right" => 2,
    "middle" => 4,
    _ => 0,
  }
}

/// Page-side listener rig from `crDragDrop.ts::setupDragListeners`,
/// installed in every known execution context immediately before a
/// left-button-held mousemove is dispatched. After that move, awaiting
/// `window.__cleanupDrag()` answers "did this move start a native drag
/// that nobody `preventDefault()`ed?" — which decides whether an
/// `Input.dragIntercepted` payload is expected. Idempotent (`__fd`-style
/// main-world global; re-install while armed is a no-op) because the
/// same rig may be pushed to a frame twice when the main frame's
/// context id is also tracked in `frame_contexts`.
const DRAG_SETUP_JS: &str = "(function() {\
  if (window.__cleanupDrag) return;\
  let didStartDrag = Promise.resolve(false);\
  let dragEvent = null;\
  const dragListener = (event) => dragEvent = event;\
  const mouseListener = () => {\
    didStartDrag = new Promise((callback) => {\
      window.addEventListener('dragstart', dragListener, { once: true, capture: true });\
      setTimeout(() => callback(dragEvent ? !dragEvent.defaultPrevented : false), 0);\
    });\
  };\
  window.addEventListener('mousemove', mouseListener, { once: true, capture: true });\
  window.__cleanupDrag = async () => {\
    const val = await didStartDrag;\
    window.removeEventListener('mousemove', mouseListener, { capture: true });\
    window.removeEventListener('dragstart', dragListener, { capture: true });\
    delete window.__cleanupDrag;\
    return val;\
  };\
})()";

const DRAG_CLEANUP_JS: &str = "window.__cleanupDrag ? window.__cleanupDrag() : false";

/// The two `Page.addScriptToEvaluateOnNewDocument` registrations that put
/// the engine in a page: the main world, and the utility world `fill`
/// runs in.
///
/// Both carry the same source text, so V8 answers the utility world's
/// compile from the main world's: about 0.5ms per document, against the
/// 4.6ms a first `fill` paid to compile the engine again over
/// `Runtime.callFunctionOn`, which shares no cache. Only the main world
/// runs immediately. A document already loaded gets its utility engine
/// from `fill`'s own lazy injection, since running the script immediately
/// compiles it through the inspector at full cost whether or not the
/// document is ever filled.
///
/// `run_immediately` is for a page whose current document is to be used
/// as it is. A caller about to navigate leaves it off and lets the new
/// document take the engine through the cached path.
fn engine_registrations(source: &str, run_immediately: bool) -> [Prepared; 2] {
  let main = AddScriptToEvaluateOnNewDocument {
    source,
    run_immediately: Some(run_immediately),
    ..AddScriptToEvaluateOnNewDocument::default()
  };
  let utility = AddScriptToEvaluateOnNewDocument {
    source,
    world_name: Some(UTILITY_WORLD),
    ..AddScriptToEvaluateOnNewDocument::default()
  };
  [Prepared::new(&main), Prepared::new(&utility)]
}

/// The [`engine_registrations`] of `source`. Those of the engine as it is
/// bundled are written once for the process: it is 113 KB, and every page
/// takes it.
pub(super) fn prepared_engine(source: &str, run_immediately: bool) -> Arc<[Prepared; 2]> {
  static IMMEDIATE: std::sync::OnceLock<Arc<[Prepared; 2]>> = std::sync::OnceLock::new();
  static DEFERRED: std::sync::OnceLock<Arc<[Prepared; 2]>> = std::sync::OnceLock::new();

  if let std::borrow::Cow::Borrowed(bundled) = crate::selectors::lazy_inject_js()
    && std::ptr::eq(source, bundled)
  {
    let kept = if run_immediately { &IMMEDIATE } else { &DEFERRED };
    return Arc::clone(kept.get_or_init(|| Arc::new(engine_registrations(bundled, run_immediately))));
  }
  Arc::new(engine_registrations(source, run_immediately))
}

pub struct InjectedScriptManager {
  injected: std::sync::atomic::AtomicBool,
}

impl InjectedScriptManager {
  fn new() -> Self {
    Self {
      injected: std::sync::atomic::AtomicBool::new(false),
    }
  }

  // `reset()` was removed — init scripts registered via
  // `Page.addScriptToEvaluateOnNewDocument` persist for the page's
  // lifetime, so we never need to re-register on navigation /
  // context-cleared events.

  async fn ensure(&self, page: &CdpPage) -> Result<()> {
    if self.injected.load(std::sync::atomic::Ordering::Relaxed) {
      return Ok(());
    }
    // Register the selector engine via `Page.addScriptToEvaluateOnNewDocument`
    // with `runImmediately: true` so CDP injects `window.__fd` into:
    //   1. every future document (page navigations, new iframes), and
    //   2. all currently-loaded documents (main frame + already-attached
    //      same-origin iframes).
    // Without this, `Locator`s bound to an iframe `Frame` would
    // `evaluate_to_element(js, Some(iframe_id))` against an execution
    // context where `window.__fd` is undefined, and every action would
    // fail to resolve. Mirrors Playwright's
    // `/tmp/playwright/packages/playwright-core/src/server/chromium/crPage.ts`
    // injection pattern.
    let src = crate::selectors::lazy_inject_js();
    let engine = prepared_engine(&src, true);
    let [main, utility] = &*engine;
    tokio::try_join!(
      page.send_prepared::<AddScriptToEvaluateOnNewDocumentResponse>(main),
      page.send_prepared::<AddScriptToEvaluateOnNewDocumentResponse>(utility),
    )?;
    self.injected.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
  }
}

impl CdpPage {
  async fn initialize_adopted_frame(&self) -> Result<()> {
    self.transport.register_lifecycle_tracker(
      self.session_id.as_deref().unwrap_or(""),
      Arc::clone(&self.lifecycle),
      Arc::clone(&self.lifecycle_notify),
      self.frame_observer(),
    );
    let tree = self.send_typed(&GetFrameTree {}).await?.frame_tree;
    let mut frames = Vec::new();
    collect_frames(&tree, &mut frames);
    {
      let mut cache = self
        .frame_cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      for frame in &frames {
        cache.attach(frame.clone());
      }
    }
    *self
      .seeded_frame_tree
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(frames);
    let _ = self.main_frame_id.set(tree.frame.id);
    {
      let mut lifecycle = self.lifecycle.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
      if lifecycle.current_loader_id.is_empty() {
        lifecycle.current_loader_id = tree.frame.loader_id;
      }
    }
    self.initialize_existing_renderers().await
  }

  /// Send a CDP command to this page's session.
  pub(super) async fn send_typed<C: ferridriver_cdp_proto::Command>(&self, command: &C) -> Result<C::Response> {
    if self.setup.is_paused() {
      return Box::pin(self.send_while_paused(self.transport.send(self.session_id.as_deref(), command), C::METHOD))
        .await;
    }
    self.transport.send(self.session_id.as_deref(), command).await
  }

  /// [`Self::send_typed`] for a command already in words.
  async fn send_prepared<R: serde::de::DeserializeOwned>(&self, command: &Prepared) -> Result<R> {
    let answer = self.transport.send_prepared(self.session_id.as_deref(), command);
    if self.setup.is_paused() {
      return Box::pin(self.send_while_paused(answer, command.method())).await;
    }
    answer.await
  }

  /// A command whose answer the caller needs, on a popup still paused.
  /// No answer inside the grace means the popup answers nothing until
  /// resumed, so it is resumed here rather than left to stall its setup:
  /// what was written already still reaches its first document, what
  /// follows may not.
  async fn send_while_paused<R>(&self, answer: impl Future<Output = Result<R>>, method: &str) -> Result<R> {
    tokio::pin!(answer);
    if let Ok(result) = tokio::time::timeout(paused::ANSWER_GRACE, &mut answer).await {
      return result;
    }
    tracing::debug!("paused popup did not answer {method}; resuming it early");
    self.release_popup().await?;
    answer.await
  }

  /// Send a setup command nothing reads the answer of. A popup still
  /// paused gets it written and is not waited on.
  async fn configure<C: ferridriver_cdp_proto::Command>(&self, command: C) -> Result<()>
  where
    C::Response: Send,
  {
    self.write_paused(command, |_| Ok(())).await
  }

  /// Send a command, `then` taking its answer: at once, or once a popup
  /// still paused is resumed, which is not waited for.
  async fn write_paused<C: ferridriver_cdp_proto::Command>(
    &self,
    command: C,
    then: impl FnOnce(C::Response) -> Result<()> + Send + 'static,
  ) -> Result<()>
  where
    C::Response: Send,
  {
    if !self.setup.is_paused() {
      return then(self.send_typed(&command).await?);
    }
    let transport = Arc::clone(&self.transport);
    let session = self.session_id.clone();
    let command = Prepared::new(&command);
    self
      .setup
      .write(Box::pin(async move {
        then(transport.send_prepared(session.as_deref(), &command).await?)
      }))
      .await
  }

  /// Whether this page is driven by Lightpanda's CDP server.
  #[must_use]
  pub fn is_lightpanda(&self) -> bool {
    self.flavor.is_lightpanda()
  }

  /// Primary CDP session id attached to this page target, if flattened.
  #[must_use]
  pub fn primary_session_id(&self) -> Option<&str> {
    self.session_id.as_deref()
  }

  /// Underlying CDP transport shared by this page and its child renderers.
  #[must_use]
  pub fn transport(&self) -> &Arc<CdpTransport> {
    &self.transport
  }

  /// Top-level frame id if cached, otherwise the target id (identical for page targets).
  #[must_use]
  pub fn main_frame_id_or_target(&self) -> &str {
    self.main_frame_id.get().map_or(&*self.target_id, String::as_str)
  }

  /// Active OOPIF child renderer pages attached under this page.
  #[must_use]
  pub fn active_renderer_pages(&self) -> Vec<Self> {
    self.renderer_pages()
  }

  /// Resolve the OOPIF renderer owning `frame_id`, if different from this page's session.
  ///
  /// # Errors
  ///
  /// Returns an error when the renderer cannot be attached to.
  pub async fn renderer_for_frame(&self, frame_id: &str) -> Result<Option<Box<Self>>> {
    self.page_for_frame(frame_id).await
  }

  /// Send a strongly typed CDP command to this page's session.
  ///
  /// # Errors
  ///
  /// Returns the protocol error the browser answered with, or that the target closed.
  pub async fn send_cdp<C: ferridriver_cdp_proto::Command>(&self, command: &C) -> Result<C::Response> {
    self.send_typed(command).await
  }

  /// Stop `task` when this page closes, like the page's own listeners.
  pub fn abort_task_on_close(&self, task: tokio::task::AbortHandle) {
    let mut tasks = self
      .listener_tasks
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    if self.is_closed() {
      task.abort();
    } else {
      tasks.push(task);
    }
  }

  /// Unpause a popup target parked by `Target.setAutoAttach`'s
  /// `waitForDebuggerOnStart`. Called by the popup pump once context
  /// configuration (init scripts, bindings, routes) has been applied,
  /// so the popup's first document already sees them — the same
  /// pause-configure-resume window Playwright's `CRPage` uses. The
  /// answers the setup left owed are collected here, behind the resume
  /// on the wire.
  pub(crate) async fn resume_popup(&self) -> Result<()> {
    let mut events = self.setup.is_paused().then(|| self.events.subscribe());
    self.release_popup().await?;
    if let Some(events) = events.as_mut() {
      self.first_document_committed(events).await;
    }
    Ok(())
  }

  /// End this page's session, and with it everything the session asked
  /// of the target: its auto-attach, its waits on the frames it attached.
  pub(crate) async fn detach_session(&self) -> Result<()> {
    if let Some(session) = self.session_id.as_deref() {
      self
        .transport
        .send(
          None,
          &ferridriver_cdp_proto::target::DetachFromTarget {
            session_id: Some(session),
            ..Default::default()
          },
        )
        .await?;
    }
    self.dispose_local();
    Ok(())
  }

  /// Let a paused popup run, and collect the answers its setup left owed.
  async fn release_popup(&self) -> Result<()> {
    let owed = self.setup.resume();
    let resume = self.transport.send(
      self.session_id.as_deref(),
      &ferridriver_cdp_proto::runtime::RunIfWaitingForDebugger {},
    );
    let (answers, resumed) = tokio::join!(futures::future::join_all(owed), resume);
    for error in answers.into_iter().filter_map(Result::err) {
      tracing::debug!("popup setup: {error}");
    }
    resumed.map(|_| ())
  }

  /// A popup starts on an empty document that is not the one it was
  /// opened for. It is handed on once the first real one has committed,
  /// or it has closed, so that what is done to it next lands in that
  /// document (`crPage.ts` holds its initialization on the same commit).
  /// One whose frame tree already named a URL is past the empty document
  /// and has nothing left to commit.
  async fn first_document_committed(&self, events: &mut crate::events::EventSubscription<crate::events::PageEvent>) {
    loop {
      let committed = self.lifecycle_notify.notified();
      let (commits, crashed) = {
        let lifecycle = self.lifecycle.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        (lifecycle.nav_committed_seq, lifecycle.crashed)
      };
      if commits > 0 || crashed || self.is_closed() || !self.setup.on_initial_document() {
        return;
      }
      tokio::select! {
        () = committed => {},
        event = events.recv() => {
          if matches!(event, None | Some(crate::events::PageEvent::Close)) {
            return;
          }
        },
      }
    }
  }
}

// ---- CdpElement ---------------------------------------------------------

pub struct CdpElement {
  transport: Arc<CdpTransport>,
  session_id: Option<Arc<str>>,
  handles: Arc<tokio::sync::Mutex<CdpElementHandles>>,
}

struct CdpElementHandles {
  node_id: Option<i64>,
  object_id: Option<Arc<str>>,
}

impl Clone for CdpElement {
  fn clone(&self) -> Self {
    Self {
      transport: Arc::clone(&self.transport),
      session_id: self.session_id.clone(),
      handles: Arc::clone(&self.handles),
    }
  }
}

#[cfg(test)]
mod worker_offline_and_downloads_tests {
  use super::*;
  use crate::options::NetworkConditions;

  #[test]
  fn network_registry_tracks_offline_workers_per_context_and_parent_session() {
    let reg = ContextNetworkRegistry::default();
    reg.register_page_session("page-sess-1", Some("ctx-1"));
    reg.register_page_session("page-sess-default", None);

    // Resolve context from parent page session when browserContextId is omitted.
    assert_eq!(reg.resolve_context_key(None, Some("page-sess-1")), "ctx-1");
    assert_eq!(reg.resolve_context_key(Some("ctx-2"), Some("page-sess-1")), "ctx-2");
    assert_eq!(reg.resolve_context_key(None, Some("page-sess-default")), "");

    // Register workers in isolated and default contexts.
    reg.register_worker("worker-1", "ctx-1");
    reg.register_worker("worker-default", "");

    // Toggling offline on ctx-1 targets only ctx-1's workers and stores state for future workers.
    let affected = reg.set_context_conditions(Some("ctx-1"), true, NetworkConditions::NONE);
    assert_eq!(affected, vec!["worker-1".to_string()]);
    assert_eq!(reg.conditions_for("ctx-1"), Some((true, NetworkConditions::NONE)));
    assert_eq!(reg.conditions_for(""), None);

    // Toggling back online clears stored state and still returns attached workers to reset them.
    let reset = reg.set_context_conditions(Some("ctx-1"), false, NetworkConditions::NONE);
    assert_eq!(reset, vec!["worker-1".to_string()]);
    assert_eq!(reg.conditions_for("ctx-1"), None);

    // Detaching a worker removes it from future updates.
    reg.remove_session("worker-1");
    assert_eq!(
      reg.set_context_conditions(Some("ctx-1"), true, NetworkConditions::NONE),
      [] as [String; 0]
    );

    // Clearing a context drops state, page sessions, and workers for that context only.
    reg.register_worker("worker-2", "ctx-1");
    reg.clear_context("ctx-1");
    assert_eq!(reg.conditions_for("ctx-1"), None);
    assert_eq!(reg.resolve_context_key(None, Some("page-sess-1")), "");
    let default_affected = reg.set_context_conditions(None, true, NetworkConditions::NONE);
    assert_eq!(default_affected, vec!["worker-default".to_string()]);
  }

  #[test]
  fn what_is_not_throttled_is_told_as_minus_one() {
    let command = network_conditions(true, NetworkConditions::NONE);
    assert_eq!(
      serde_json::to_value(command).unwrap(),
      serde_json::json!({
        "offline": true,
        "latency": 0.0,
        "downloadThroughput": -1.0,
        "uploadThroughput": -1.0,
      })
    );
  }

  #[test]
  fn downloads_dir_for_uses_caller_artifacts_dir_without_removing_it() {
    let tmp = tempfile::tempdir().unwrap();
    let artifacts = tmp.path().join("custom-artifacts");
    {
      let dir = downloads_dir_for(Some(&artifacts)).unwrap();
      assert_eq!(dir.path(), artifacts.as_path());
      assert!(artifacts.is_dir());
    }
    // Dropping a Fixed DownloadsDir must NOT delete the caller's artifactsDir.
    assert!(artifacts.is_dir());
  }
}
