//! Browser management -- mirrors Playwright's `Browser` interface.
//!
//! `Browser` instances are produced by the [`crate::BrowserType`]
//! factory ([`crate::chromium`] / [`crate::firefox`] /
//! [`crate::webkit`]) — there is no `Browser::launch` /
//! `Browser::connect` shortcut. This matches Playwright's
//! `chromium.launch()` / `firefox.launch()` / `webkit.launch()` entry
//! points.
//!
//! ```no_run
//! # use ferridriver::prelude::*;
//! # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
//! use ferridriver::chromium;
//!
//! let browser = chromium().launch().await?;
//! let page = browser.new_page_with_url("https://example.com").await?;
//! # Ok(())
//! # }
//! ```

use crate::context::BrowserContext;
use crate::error::Result;
use crate::page::Page;
use crate::state::BrowserState;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Immutable-after-launch handles shared across every [`Browser`] clone and
/// worker-scoped view. Keeping these behind a single `Arc` shrinks `Browser`
/// (and therefore `BrowserContext` and `ContextEvent`) to a handful of words and
/// turns `Browser::clone()` from a dozen atomic increments into three.
struct BrowserInner {
  state: Arc<RwLock<BrowserState>>,
  /// Product version captured once at launch from CDP
  /// `Browser.getVersion().product`. Cached here so `version()` stays
  /// synchronous and `Arc`-shared across cheap `Browser::clone`s.
  version: Arc<str>,
  user_agent: Option<Arc<str>>,
  /// Negotiated backend cached for synchronous feature checks.
  backend_kind: crate::backend::BackendKind,
  instance: Arc<str>,
  isolated_contexts: bool,
  /// Headless flag cached at construction so `is_headless()` stays sync
  /// without needing to grab the outer `RwLock`.
  headless: bool,
  /// Direct handle to [`BrowserState::context_options`] so the sync
  /// `new_context` setter can register the options bag without having
  /// to obtain the outer `RwLock` read guard. Cloned at launch from
  /// the state and again in [`Browser::from_shared_state`].
  context_options: Arc<std::sync::Mutex<rustc_hash::FxHashMap<String, crate::options::BrowserContextOptions>>>,
  /// Mirror of [`BrowserState::record_video`] for the same reason — so
  /// a caller that only sets `record_video` via the bag still gets the
  /// per-page recording runtime kicked off in
  /// [`crate::context::BrowserContext::new_page`]. Kept alongside
  /// `context_options` until the video-only registry is retired.
  record_video: Arc<std::sync::Mutex<rustc_hash::FxHashMap<String, crate::options::RecordVideoOptions>>>,
  /// Direct handle to [`BrowserState::context_defaults`]: a context
  /// `new_context` makes gets options of its own instead.
  context_defaults: Arc<std::sync::Mutex<Option<crate::options::BrowserContextOptions>>>,
  /// Direct handles to the per-context event/closed/page registries on
  /// [`BrowserState`] so [`Browser::new_context`], [`Browser::default_context`],
  /// and [`Browser::contexts`] never contend on `RwLock<BrowserState>` or
  /// degrade to detached transient emitters.
  context_registries: Option<crate::state::ContextRegistries>,
  /// Ordered registry of live context names (`"default"` plus every
  /// `new_context`), so `contexts()` stays sync like Playwright's
  /// `browser.contexts()` — no `RwLock<BrowserState>` read, no
  /// per-page round-trip.
  context_names: Arc<std::sync::Mutex<Vec<ContextEntry>>>,
  /// Shared handle to [`BrowserState::connected`] so `is_connected()`
  /// stays sync like Playwright's `browser.isConnected(): boolean`.
  connected: Arc<std::sync::atomic::AtomicBool>,
  /// What `browser.browserType()` answers.
  factory: crate::browser_type::BrowserType,
  /// Active Chromium `DevTools` trace recording (`browser.startTracing` / `stopTracing`).
  devtools_tracing: tokio::sync::Mutex<Option<crate::backend::cdp::DevToolsTracingHandle>>,
}

/// Options for [`Browser::start_tracing`].
///
/// Mirrors Playwright's `browser.startTracing(page?, options?)`
/// (`packages/playwright-core/src/client/browser.ts`):
///
/// ```text
/// startTracing(page?: Page, options?: {
///   path?: string;
///   screenshots?: boolean;
///   categories?: string[];
/// }): Promise<void>;
/// stopTracing(): Promise<Buffer>;
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserTracingOptions {
  /// Trace this page alone.
  pub page: Option<Page>,
  /// Optional output file path to write the recorded Chrome trace JSON to.
  pub path: Option<std::path::PathBuf>,
  /// Include screenshots (`disabled-by-default-devtools.screenshot`) in the trace.
  pub screenshots: bool,
  /// Custom Chrome trace categories; defaults to Playwright's Chromium tracing categories.
  pub categories: Option<Vec<String>>,
}

/// Playwright's default Chromium trace categories (`server/chromium/crBrowser.ts`).
const DEFAULT_BROWSER_TRACE_CATEGORIES: &[&str] = &[
  "-*",
  "devtools.timeline",
  "v8.execute",
  "disabled-by-default-devtools.timeline",
  "disabled-by-default-devtools.timeline.frame",
  "toplevel",
  "blink.console",
  "blink.user_timing",
  "latencyInfo",
  "disabled-by-default-devtools.timeline.stack",
  "disabled-by-default-v8.cpu_profiler",
  "disabled-by-default-v8.cpu_profiler.hires",
];

const SCREENSHOTS_TRACE_CATEGORY: &str = "disabled-by-default-devtools.screenshot";

fn resolve_browser_trace_categories(options: &BrowserTracingOptions) -> Vec<String> {
  let mut categories: Vec<String> = match &options.categories {
    Some(custom) => custom.clone(),
    None => DEFAULT_BROWSER_TRACE_CATEGORIES
      .iter()
      .map(|c| (*c).to_string())
      .collect(),
  };
  if options.screenshots && !categories.iter().any(|c| c == SCREENSHOTS_TRACE_CATEGORY) {
    categories.push(SCREENSHOTS_TRACE_CATEGORY.to_string());
  }
  categories
}

/// Browser instance. Manages contexts, pages, and browser lifecycle.
///
/// `Clone` is cheap — all clones share the same underlying browser process
/// and state via `Arc`. This enables exposing `browser` as a test fixture.
///
/// A browser that was launched closes once the last `Browser`,
/// `BrowserContext` and `Page` of it are dropped, in the background;
/// [`Self::close`] waits for it and says how it went. One that was only
/// connected to stays open. An event listener that captures one of these
/// handles keeps the browser running.
#[derive(Clone)]
pub struct Browser {
  inner: Arc<BrowserInner>,
  /// Browser-level event emitter (`'context'`, `'disconnected'`).
  /// Cheap to clone (Arc-shared) so every `Browser::clone` observes the
  /// same listeners.
  events: crate::events::BrowserEventEmitter,
  /// Set once the connection ended; `disconnected` fires on that edge.
  disconnected: Arc<crate::state::Closing>,
  /// Options every context this handle makes with [`Self::new_context`]
  /// starts from, under the ones the caller names. Per handle, not per
  /// browser: a test runner gives each test its own clone carrying that
  /// test's `use` options, so tests sharing one browser cannot see each
  /// other's.
  inherited_context_options: Option<Arc<crate::options::BrowserContextOptions>>,
  /// Optional worker scope id when multiple test workers share one browser
  /// process: filters [`Self::contexts`] and `browser.on('context')` to
  /// contexts opened through this scoped handle, and makes `close()` tear down
  /// only this worker's contexts rather than killing the shared browser.
  context_owner: Option<u64>,
}

/// Two handles are equal when they are of one browser, whatever options each
/// gives the contexts made with it.
impl PartialEq for Browser {
  fn eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.inner.state, &other.inner.state)
  }
}

impl Eq for Browser {}

/// One entry in [`Browser::context_names`].
///
/// `listed` is false only between [`Browser::new_context_unlisted`] and
/// [`Browser::publish_context`]. A context in that window exists in the
/// browser but has no owner yet, so reporting it from `contexts()` — or
/// announcing it via `browser.on('context')` — would show a caller a
/// container it was never handed.
struct ContextEntry {
  name: String,
  listed: bool,
  owner: Option<u64>,
}

fn default_context_registry() -> Arc<std::sync::Mutex<Vec<ContextEntry>>> {
  Arc::new(std::sync::Mutex::new(vec![ContextEntry {
    name: "default".to_string(),
    listed: true,
    owner: None,
  }]))
}

fn agent_of(backend: Option<&crate::backend::AnyBrowser>) -> Option<Arc<str>> {
  backend.and_then(crate::backend::AnyBrowser::user_agent).map(Arc::from)
}

crate::events::expect_events!(Browser, BrowserEvent {
  /// [`Self::expect_event`] for the context `action` makes.
  expect_context: Context => BrowserContext;
});

impl std::fmt::Debug for Browser {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Browser")
      .field("version", &self.version())
      .field("connected", &self.is_connected())
      .finish_non_exhaustive()
  }
}

impl Browser {
  fn from_inner(inner: BrowserInner) -> Self {
    Self {
      inner: Arc::new(inner),
      events: crate::events::BrowserEventEmitter::new(),
      disconnected: Arc::default(),
      inherited_context_options: None,
      context_owner: None,
    }
  }

  /// Construct from already-prepared component handles. Used by
  /// [`crate::browser_type`] after `state.ensure_browser()` has run
  /// and by callers who need to supply pre-resolved version/registry
  /// handles (the test runner). The expected single-source-of-truth
  /// path to construct a `Browser` is the `BrowserType` factory.
  pub(crate) fn from_parts(
    state: Arc<RwLock<BrowserState>>,
    version: Arc<str>,
    user_agent: Option<Arc<str>>,
    backend_kind: crate::backend::BackendKind,
    headless: bool,
    context_options: Arc<std::sync::Mutex<rustc_hash::FxHashMap<String, crate::options::BrowserContextOptions>>>,
    record_video: Arc<std::sync::Mutex<rustc_hash::FxHashMap<String, crate::options::RecordVideoOptions>>>,
    connected: Arc<std::sync::atomic::AtomicBool>,
  ) -> Self {
    let (isolated_contexts, context_defaults, context_registries, factory) = state.try_read().ok().map_or_else(
      || {
        (
          true,
          Arc::default(),
          None,
          crate::browser_type::BrowserType::for_backend(backend_kind),
        )
      },
      |s| {
        (
          s.default_browser()
            .is_none_or(crate::backend::AnyBrowser::supports_isolated_contexts),
          Arc::clone(&s.context_defaults),
          Some(s.context_registries()),
          crate::browser_type::BrowserType::launched(s.browser_kind(), backend_kind),
        )
      },
    );
    Self::from_inner(BrowserInner {
      isolated_contexts,
      state,
      version,
      user_agent,
      backend_kind,
      instance: Arc::from("default"),
      headless,
      context_options,
      record_video,
      context_defaults,
      context_registries,
      connected,
      context_names: default_context_registry(),
      factory,
      devtools_tracing: tokio::sync::Mutex::new(None),
    })
  }

  /// Infra constructor: wrap a [`BrowserState`] whose
  /// `ensure_browser()` has already completed. `BrowserType::launch`
  /// is the user-facing path; this entry point exists for
  /// ferridriver-internal callers (the test runner / test fixtures /
  /// MCP server) that build a [`crate::options::LaunchPlan`] directly
  /// and need a matching `Browser` handle.
  ///
  /// # Safety contract
  ///
  /// The caller MUST have awaited `state.ensure_browser()` (or an
  /// equivalent `ensure_instance(...)` call) before handing the state
  /// in — otherwise `version()` will return `"Unknown"` until a
  /// subsequent ensure.
  #[must_use]
  pub fn from_state(state: BrowserState) -> Self {
    let closed = state.default_browser().map(crate::backend::AnyBrowser::closed);
    Self::from_state_unwatched(state).watch_connection(closed)
  }

  /// Launch, or connect to, the browser of a plan the test runner made.
  ///
  /// Boxed as a trait object: whoever spawns or nests it is spared the proof
  /// that everything a launch holds is `Send`, which rustc otherwise repeats
  /// in each crate, to a depth past its limit.
  #[doc(hidden)]
  pub fn launch_with_plan(
    plan: crate::options::LaunchPlan,
    connection: crate::state::ConnectMode,
  ) -> futures::future::BoxFuture<'static, Result<Self>> {
    Box::pin(async move {
      let mut state = BrowserState::with_plan(connection, plan);
      Box::pin(state.ensure_browser()).await?;
      Ok(Self::from_state(state))
    })
  }

  fn from_state_unwatched(state: BrowserState) -> Self {
    let version: Arc<str> = state
      .default_browser()
      .map(crate::backend::AnyBrowser::version)
      .map_or_else(|| Arc::from("Unknown"), Arc::from);
    let user_agent = agent_of(state.default_browser());
    let backend_kind = state
      .default_browser()
      .map_or_else(|| state.backend_kind(), crate::backend::AnyBrowser::kind);
    let headless = state.headless;
    let context_options = Arc::clone(&state.context_options);
    let record_video = Arc::clone(&state.record_video);
    let connected = Arc::clone(&state.connected);
    Self::from_parts(
      state.into_shared(),
      version,
      user_agent,
      backend_kind,
      headless,
      context_options,
      record_video,
      connected,
    )
  }

  /// Keep context creation and protocol sessions on the selected instance.
  ///
  /// # Errors
  /// Returns an error if the instance has not completed its connection.
  pub fn from_instance_state(state: BrowserState, instance: &str) -> Result<Self> {
    let backend = state
      .instance_browser(instance)
      .ok_or_else(|| crate::FerriError::invalid_argument("instance", "browser has not been connected"))?;
    let version = Arc::from(backend.version());
    let user_agent = agent_of(Some(backend));
    let isolated_contexts = backend.supports_isolated_contexts();
    let backend_kind = backend.kind();
    let closed = backend.closed();
    let default_context = format!("{instance}:default");
    let default_is_live = state.context(&default_context).is_ok();
    let factory = crate::browser_type::BrowserType::launched(state.browser_kind(), backend_kind);
    let headless = state.headless;
    let context_options = Arc::clone(&state.context_options);
    let record_video = Arc::clone(&state.record_video);
    let context_defaults = Arc::clone(&state.context_defaults);
    let context_registries = Some(state.context_registries());
    let connected = Arc::clone(&state.connected);
    let browser = Self::from_inner(BrowserInner {
      state: state.into_shared(),
      version,
      user_agent,
      backend_kind,
      instance: Arc::from(instance),
      isolated_contexts,
      headless,
      context_options,
      record_video,
      context_defaults,
      context_registries,
      context_names: Arc::new(std::sync::Mutex::new(vec![ContextEntry {
        name: default_context,
        listed: default_is_live,
        owner: None,
      }])),
      connected,
      factory,
      devtools_tracing: tokio::sync::Mutex::new(None),
    });
    Ok(browser.watch_connection(Some(closed)))
  }

  pub(crate) async fn from_ready_state(
    state: Arc<RwLock<BrowserState>>,
    instance: &str,
    browser_type: crate::browser_type::BrowserType,
  ) -> Result<Self> {
    let guard = state.read().await;
    guard.ensure_not_disposed()?;
    let backend = guard
      .instance_browser(instance)
      .ok_or_else(|| crate::FerriError::target_closed(None))?;
    let closed = backend.closed();
    let browser = Self::from_inner(BrowserInner {
      state: Arc::clone(&state),
      version: Arc::from(backend.version()),
      user_agent: agent_of(Some(backend)),
      backend_kind: backend.kind(),
      instance: Arc::from(instance),
      isolated_contexts: backend.supports_isolated_contexts(),
      headless: guard.headless,
      context_options: Arc::clone(&guard.context_options),
      record_video: Arc::clone(&guard.record_video),
      context_defaults: Arc::clone(&guard.context_defaults),
      context_registries: Some(guard.context_registries()),
      context_names: default_context_registry(),
      connected: Arc::clone(&guard.connected),
      factory: browser_type,
      devtools_tracing: tokio::sync::Mutex::new(None),
    });
    drop(guard);
    Ok(browser.watch_connection(Some(closed)))
  }

  /// Follow the browser connection: when it ends, by `close()` or
  /// because the browser went away, report it once as `disconnected`.
  /// A handle kept here would keep the browser running for ever.
  fn watch_connection(self, closed: Option<futures::future::BoxFuture<'static, ()>>) -> Self {
    if let (Some(closed), Ok(runtime)) = (closed, tokio::runtime::Handle::try_current()) {
      let inner = Arc::downgrade(&self.inner);
      let events = self.events.clone();
      let disconnected = Arc::clone(&self.disconnected);
      let inherited_context_options = self.inherited_context_options.clone();
      let context_owner = self.context_owner;
      runtime.spawn(async move {
        closed.await;
        let Some(inner) = inner.upgrade() else { return };
        let browser = Self {
          inner,
          events,
          disconnected,
          inherited_context_options,
          context_owner,
        };
        browser.did_disconnect().await;
      });
    }
    self
  }

  /// The browser went away on its own: its contexts close, then
  /// `disconnected` fires, once (Playwright's `Browser._didClose`).
  async fn did_disconnect(&self) {
    if !self.disconnected.close() {
      return;
    }
    let contexts = self.live_contexts().await;
    self.announce_disconnect(contexts);
  }

  /// Build a [`BrowserContext`] attached to this browser using the lock-free
  /// registries when present, falling back to `BrowserContext::new` only if the
  /// browser itself was constructed via `from_shared_state` under a held write
  /// lock.
  fn context_ref_sync(&self, name: String) -> BrowserContext {
    match &self.inner.context_registries {
      Some(registries) => BrowserContext::from_registries(Arc::clone(&self.inner.state), name, registries),
      None => BrowserContext::new(Arc::clone(&self.inner.state), name),
    }
    .with_browser(self.clone())
  }

  /// Build a [`BrowserContext`] attached to this browser without ever degrading to
  /// a detached emitter.
  async fn context_ref_async(&self, name: String) -> BrowserContext {
    match &self.inner.context_registries {
      Some(registries) => BrowserContext::from_registries(Arc::clone(&self.inner.state), name, registries),
      None => BrowserContext::new_async(Arc::clone(&self.inner.state), name).await,
    }
    .with_browser(self.clone())
  }

  /// The contexts as their own emitters, which removing a context from
  /// the state forgets: resolve them before the browser shuts down.
  async fn live_contexts(&self) -> Vec<BrowserContext> {
    let names: Vec<String> = self
      .inner
      .context_names
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .iter()
      .filter(|entry| entry.listed)
      .map(|entry| entry.name.clone())
      .collect();
    let mut contexts = Vec::with_capacity(names.len());
    for name in names {
      contexts.push(self.context_ref_async(name).await);
    }
    contexts
  }

  fn announce_disconnect(&self, contexts: Vec<BrowserContext>) {
    for context in contexts {
      context.did_close();
    }
    self
      .events
      .emit(crate::events::BrowserEvent::Disconnected(self.clone()));
  }

  async fn announce_disconnect_and_flush(&self, contexts: Vec<BrowserContext>) {
    for context in &contexts {
      context.did_close();
    }
    self
      .events
      .emit(crate::events::BrowserEvent::Disconnected(self.clone()));
    for context in &contexts {
      context.events().flush().await;
    }
    self.events.flush().await;
  }

  /// Wrap an existing shared state as a Browser handle.
  /// Used by MCP server and other contexts that already manage browser state.
  ///
  /// The version string is read once from the state's default instance; if
  /// the instance has not been launched yet, `version()` returns
  /// `"Unknown"` until a subsequent `ensure_browser` fills it in.
  pub fn from_shared_state(state: Arc<RwLock<BrowserState>>) -> Self {
    let (
      version,
      user_agent,
      backend_kind,
      headless,
      context_options,
      record_video,
      connected,
      isolated_contexts,
      context_defaults,
      context_registries,
      factory,
    ) = state.try_read().ok().map_or_else(
      || {
        (
          Arc::from("Unknown"),
          None,
          crate::backend::BackendKind::CdpPipe,
          true,
          Arc::new(std::sync::Mutex::new(rustc_hash::FxHashMap::default())),
          Arc::new(std::sync::Mutex::new(rustc_hash::FxHashMap::default())),
          Arc::new(std::sync::atomic::AtomicBool::new(false)),
          true,
          Arc::default(),
          None,
          crate::browser_type::BrowserType::for_backend(crate::backend::BackendKind::CdpPipe),
        )
      },
      |s| {
        let kind = s
          .default_browser()
          .map_or_else(|| s.backend_kind(), crate::backend::AnyBrowser::kind);
        (
          s.default_browser()
            .map(crate::backend::AnyBrowser::version)
            .map_or_else(|| Arc::<str>::from("Unknown"), Arc::from),
          agent_of(s.default_browser()),
          kind,
          s.headless,
          Arc::clone(&s.context_options),
          Arc::clone(&s.record_video),
          Arc::clone(&s.connected),
          s.default_browser()
            .is_none_or(crate::backend::AnyBrowser::supports_isolated_contexts),
          Arc::clone(&s.context_defaults),
          Some(s.context_registries()),
          crate::browser_type::BrowserType::launched(s.browser_kind(), kind),
        )
      },
    );
    Self::from_inner(BrowserInner {
      isolated_contexts,
      state,
      version,
      user_agent,
      backend_kind,
      instance: Arc::from("default"),
      headless,
      context_options,
      record_video,
      context_defaults,
      context_registries,
      connected,
      context_names: default_context_registry(),
      factory,
      devtools_tracing: tokio::sync::Mutex::new(None),
    })
  }

  /// Create a new isolated browser context.
  /// Mirrors Playwright's `browser.newContext(options?)` —
  /// `packages/playwright-core/types/types.d.ts`.
  ///
  /// Options are stored on the shared
  /// [`crate::state::BrowserState::context_options`] registry keyed by
  /// composite session key and consumed by
  /// [`BrowserContext::new_page`] as each page is opened. The registry
  /// itself is a plain `std::sync::Mutex` clone-handle on `self` so
  /// the underlying setter stays sync regardless of whether an async
  /// writer holds the outer `RwLock<BrowserState>`.
  #[track_caller]
  pub fn new_context(&self) -> crate::action::Action<'static, crate::options::BrowserContextOptions, BrowserContext> {
    let this = self.clone();
    crate::action::Action::new(move |opts: crate::options::BrowserContextOptions| {
      Box::pin(async move {
        this.ensure_open()?;
        if !this.supports_isolated_contexts() {
          return Err(crate::FerriError::unsupported(
            "This browser does not support isolated contexts; use its default context",
          ));
        }
        let opts = match &this.inherited_context_options {
          Some(base) => opts.layered_over(base),
          None => opts,
        }
        .checked()?;
        let restore = opts.clone();
        let context = this.new_context_impl(Some(opts), true).await;
        context.restore_storage_state_credentials(&restore).await?;
        Ok(context)
      })
    })
  }

  /// This browser, as a handle whose [`Self::new_context`] fills every
  /// option the caller leaves out from `options`.
  ///
  /// It is how a test's `browser` fixture behaves in Playwright: a
  /// context a test makes itself gets the test's `use` options
  /// (`baseURL`, viewport, locale, ...) unless it names its own.
  #[must_use]
  pub fn inheriting_context_options(&self, options: crate::options::BrowserContextOptions) -> Self {
    Self {
      inherited_context_options: Some(Arc::new(options)),
      ..self.clone()
    }
  }

  /// This browser, as a worker-scoped view whose `contexts()` and
  /// `browser.on('context')` only observe contexts created through this view
  /// (plus the default context) and whose `close()` closes only those contexts
  /// rather than shutting down the shared browser process.
  #[must_use]
  pub fn scoped_for_worker(&self, owner: u64) -> Self {
    Self {
      events: crate::events::BrowserEventEmitter::new(),
      disconnected: Arc::default(),
      context_owner: Some(owner),
      ..self.clone()
    }
  }

  /// Create a context that [`Self::contexts`] does not report and that
  /// `browser.on('context')` does not announce until
  /// [`Self::publish_context`] hands it to an owner.
  ///
  /// Exists for pre-creation: opening a context and its first page costs
  /// a renderer-process spawn, so a caller that knows it will need one
  /// shortly can pay that cost early, off the critical path. Until the
  /// context is published it is the creator's private resource, and
  /// nothing observing the browser should see it. Publishing is
  /// idempotent; a context that is closed without ever being published
  /// is never announced at all.
  #[track_caller]
  pub fn new_context_unlisted(
    &self,
  ) -> crate::action::Action<'static, crate::options::BrowserContextOptions, BrowserContext> {
    let this = self.clone();
    crate::action::Action::new(move |opts: crate::options::BrowserContextOptions| {
      Box::pin(async move {
        this.ensure_open()?;
        if !this.supports_isolated_contexts() {
          return Err(crate::FerriError::unsupported(
            "This browser does not support isolated contexts; use its default context",
          ));
        }
        let opts = opts.checked()?;
        let restore = opts.clone();
        let context = this.new_context_impl(Some(opts), false).await;
        context.restore_storage_state_credentials(&restore).await?;
        Ok(context)
      })
    })
  }

  /// Drop a context from the [`Self::contexts`] listing.
  ///
  /// Called when the context closes. Without this the registry is
  /// append-only: a process that opens and closes a context per session —
  /// which is what a test runner and a synthetic-monitoring loop both do —
  /// reports every context it has ever created from `contexts()`, forever,
  /// and holds the name strings for the life of the process.
  pub(crate) fn unregister_context(&self, name: &str) {
    let mut names = match self.inner.context_names.lock() {
      Ok(g) => g,
      Err(poisoned) => poisoned.into_inner(),
    };
    names.retain(|entry| entry.name != name);
  }

  /// Make a context from [`Self::new_context_unlisted`] visible to
  /// [`Self::contexts`] and fire the deferred `'context'` event. No-op
  /// for a context that is already listed.
  pub fn publish_context(&self, ctx: &BrowserContext) {
    {
      let mut names = match self.inner.context_names.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
      };
      match names.iter_mut().find(|e| e.name == *ctx.name()) {
        Some(entry) if !entry.listed => entry.listed = true,
        _ => return,
      }
    }
    self.emit_context_created(ctx.clone());
  }

  pub(crate) async fn new_context_impl(
    &self,
    options: Option<crate::options::BrowserContextOptions>,
    listed: bool,
  ) -> BrowserContext {
    static CTX_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = CTX_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = if &*self.inner.instance == "default" {
      format!("context-{id}")
    } else {
      format!("{}:context-{id}", self.inner.instance)
    };
    {
      let mut names = match self.inner.context_names.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
      };
      names.push(ContextEntry {
        name: name.clone(),
        listed,
        owner: self.context_owner,
      });
    }
    let ctx = self.context_ref_async(name).await;
    let defaults_apply = self
      .inner
      .context_defaults
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .is_some();
    // A context someone asked for gets what they asked for, not the
    // defaults the server opens its own pages with.
    if let Some(opts) = options.or_else(|| defaults_apply.then(Default::default)) {
      self.seed_context_options(&ctx, opts);
    }
    if listed {
      self.emit_context_created(ctx.clone());
    }
    ctx
  }

  /// Record the options a context starts with, where its pages read
  /// them as they open.
  fn seed_context_options(&self, ctx: &BrowserContext, mut opts: crate::options::BrowserContextOptions) {
    // Inherit and enforce browser-level security/policy boundaries so an inner
    // `browser.newContext(...)` inside a policy-governed host (e.g. MCP
    // `run_script`) can never escape, replace, or weaken the operator's
    // navigation policy, action gate, scoped secrets store, auto-masking, or
    // Web Bot Auth configuration.
    if let Some(defaults) = self
      .inner
      .context_defaults
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .as_ref()
    {
      if let Some(parent_policy) = defaults.navigation_policy.as_ref() {
        opts.navigation_policy = Some(match opts.navigation_policy.as_ref() {
          Some(child_policy) => parent_policy.merge_stricter(child_policy),
          None => parent_policy.clone(),
        });
      }
      if let Some(parent_gate) = defaults.action_gate.as_ref() {
        opts.action_gate = Some(match opts.action_gate.take() {
          Some(child_gate) if !Arc::ptr_eq(parent_gate, &child_gate) => Arc::new(
            crate::action_gate::CompositeActionGate::new(Arc::clone(parent_gate), child_gate),
          ),
          _ => Arc::clone(parent_gate),
        });
      }
      if let Some(parent_secrets) = defaults.scoped_secrets.as_ref() {
        opts.scoped_secrets = Some(Arc::clone(parent_secrets));
      }
      if defaults.auto_mask_secrets == Some(true) {
        opts.auto_mask_secrets = Some(true);
      } else if opts.auto_mask_secrets.is_none() {
        opts.auto_mask_secrets = defaults.auto_mask_secrets;
      }
      if opts.web_bot_auth.is_none() {
        opts.web_bot_auth.clone_from(&defaults.web_bot_auth);
      }
      if opts.heal_hook.is_none() {
        opts.heal_hook.clone_from(&defaults.heal_hook);
      }
    }
    let composite = ctx.key.to_composite();
    if let Some(ref attr) = opts.test_id_attribute {
      ctx.set_test_id_attribute(attr.clone());
    }
    // Mirror `record_video` into the legacy per-video registry too,
    // so the recording runtime (which still reads via
    // `BrowserState::get_record_video`) continues to kick in on
    // every new_page without waiting for that registry to be
    // retired.
    if let Some(ref rv) = opts.record_video {
      let mut rv_map = match self.inner.record_video.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
      };
      rv_map.insert(composite.clone(), rv.clone());
    }
    // Pre-construct and cache the WebBotAuthSigner once on context setup when
    // state is immediately accessible so new_page / popups avoid per-page fs I/O.
    if let Some(ref wba_cfg) = opts.web_bot_auth
      && let Ok(state) = self.inner.state.try_read()
    {
      let _ = state.get_or_build_web_bot_auth_signer(&composite, wba_cfg);
    }
    let mut map = match self.inner.context_options.lock() {
      Ok(g) => g,
      Err(poisoned) => poisoned.into_inner(),
    };
    map.insert(composite, opts);
  }

  /// Hand the default context to its next user as if it had just been
  /// created, with `options` and one blank page.
  ///
  /// Playwright's `server/browser.ts::newContextForReuse` and the
  /// `resetForReuse` behind it, which its runner calls where tests share
  /// a context. Android Chrome is that case here: the device's context is
  /// the only one it has, so nothing else separates one test from the
  /// next.
  ///
  /// What the previous user left goes: its pages, its routes, bindings,
  /// init scripts, listeners and recordings, the cookies, the granted
  /// permissions, and the storage of every origin it visited. A
  /// [`BrowserContext`] obtained before the reset keeps the listeners it was
  /// given and hears nothing further.
  ///
  /// # Errors
  ///
  /// Returns an error if the browser is gone, or if clearing the old
  /// state or opening the page fails. The context is left with a page
  /// either way: a browser whose one context is the device's must never
  /// be without a tab.
  pub async fn reset_default_context(
    &self,
    options: crate::options::BrowserContextOptions,
  ) -> crate::error::Result<(BrowserContext, crate::Page)> {
    let previous = self.default_context();
    Box::pin(crate::state::BrowserState::ensure_instance_shared(
      &self.inner.state,
      &previous.key.instance,
    ))
    .await?;
    previous.flush_har_updates().await?;
    previous.release_registrations().await?;
    let (visited, old_pages) = {
      let mut state = self.inner.state.write().await;
      let visited = state.visited_origins.of(&previous.key.to_composite());
      (visited, state.reset_context(previous.name()).await)
    };

    // The registries are gone, so this handle gets the context's new
    // emitter, and the pages it opens carry nothing over.
    let context = self.default_context();
    let keeper = context.open_storage_page().await?;
    let cleared = async {
      for page in old_pages {
        if let Err(error) = page.close_page(crate::options::PageCloseOptions::default()).await {
          tracing::debug!(target: "ferridriver::browser", %error, "reset: closing a page of the previous user failed");
        }
        page.dispose_local();
      }
      keeper.inner().clear_cookies().await?;
      match keeper.inner().reset_permissions().await {
        // A backend with no permission overrides granted none to take back.
        Err(error) if error.is_unsupported() => {},
        other => other?,
      }
      // A Classic WebDriver session reads and deletes the cookies of the
      // document it is on and no others, so the one above took nothing
      // from a blank page: each origin's go while the keeper stands on it.
      let cookies_follow_the_document = keeper.inner().cookies_follow_the_document();
      for origin in &visited {
        keeper.restore_origin_storage(origin, None, true).await?;
        if cookies_follow_the_document {
          keeper.inner().clear_cookies().await?;
        }
      }
      Ok::<(), crate::FerriError>(())
    }
    .await;

    let restore = options.clone();
    self.seed_context_options(&context, options);
    let page = context.new_page().await;
    let _ = keeper.close_impl(None).await;
    cleared?;
    let page = page?;
    context.restore_storage_state_credentials(&restore).await?;
    Ok((context, page))
  }

  /// Fire `browser.on('context')` for an explicitly-created context (not
  /// the default one). `browserContext.ts` emits from
  /// `_browser._didCreateContext`; `new_context` is the equivalent choke
  /// point — `default_context()` deliberately does not emit.
  fn emit_context_created(&self, ctx: BrowserContext) {
    self.events.emit(crate::events::BrowserEvent::Context(ctx));
  }

  /// Browser-level event emitter (`browser.on('context', ...)`). Cheap
  /// to clone; shared across every `Browser::clone`.
  #[must_use]
  pub fn events(&self) -> &crate::events::BrowserEventEmitter {
    &self.events
  }

  /// Call `listener` with what each `event` of the browser brings. Returns
  /// an id for [`Self::off`].
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// browser.on(event::Disconnected, |_| println!("the browser went away"));
  /// # Ok(())
  /// # }
  /// ```
  pub fn on<K: crate::event::EventKey<crate::events::BrowserEvent>, R: crate::handler::Reply<M>, M>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> R + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.events.on(event, listener)
  }

  /// [`Self::on`], for the next `event` alone.
  pub fn once<K: crate::event::EventKey<crate::events::BrowserEvent>, R: crate::handler::Reply<M>, M>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> R + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.events.once(event, listener)
  }

  /// Remove a listener.
  pub fn off(&self, id: crate::events::ListenerId) {
    self.events.off(id);
  }

  /// Node's `prependListener`: [`Self::on`], ahead of every listener already
  /// attached to the same event.
  pub fn prepend_listener<K: crate::event::EventKey<crate::events::BrowserEvent>, R: crate::handler::Reply<M>, M>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> R + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.events.prepend(event, listener)
  }

  /// Node's `prependOnceListener`.
  pub fn prepend_once_listener<
    K: crate::event::EventKey<crate::events::BrowserEvent>,
    R: crate::handler::Reply<M>,
    M,
  >(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> R + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.events.prepend_once(event, listener)
  }

  /// Remove every browser-level listener.
  pub fn remove_all_listeners(&self) {
    self.events.remove_all_listeners();
  }

  /// Remove every browser-level listener for `event_name`.
  pub fn remove_listeners_named(&self, event_name: &str) {
    self.events.remove_listeners_named(event_name);
  }

  /// Node's `listenerCount(type)`.
  #[must_use]
  pub fn listener_count(&self, event_name: &str) -> usize {
    self.events.listener_count(event_name)
  }

  /// Node's `eventNames()`.
  #[must_use]
  pub fn event_names(&self) -> Vec<String> {
    self.events.event_names()
  }

  /// The listener ids registered for `event_name`, in dispatch order.
  #[must_use]
  pub fn listener_ids_named(&self, event_name: &str) -> Vec<crate::events::ListenerId> {
    self.events.listener_ids_named(event_name)
  }

  /// Node's `setMaxListeners(n)`; `0` disables the leak warning.
  pub fn set_max_listeners(&self, max: usize) {
    self.events.set_max_listeners(max);
  }

  /// Node's `getMaxListeners()`.
  #[must_use]
  pub fn max_listeners(&self) -> usize {
    self.events.max_listeners()
  }

  /// Wait for the next `event` of the browser, for 30 seconds unless told
  /// otherwise. Listens from this call, so what the caller triggers before
  /// awaiting is not missed.
  pub fn wait_for_event<K: crate::event::EventKey<crate::events::BrowserEvent>>(
    &self,
    event: K,
  ) -> crate::events::EventWait<crate::events::BrowserEvent, K::Payload> {
    self.events.wait_for_event(event, 30_000)
  }

  /// Get the default browser context.
  #[must_use]
  pub fn default_context(&self) -> BrowserContext {
    let name = if &*self.inner.instance == "default" {
      "default".to_owned()
    } else {
      format!("{}:default", self.inner.instance)
    };
    self.context_ref_sync(name)
  }

  /// Whether the connected browser supports isolated contexts.
  /// Android Chrome exposes only its device context through CDP.
  #[must_use]
  pub fn supports_isolated_contexts(&self) -> bool {
    self.inner.isolated_contexts
  }

  /// Have closed contexts kept for reuse instead of disposed.
  ///
  /// A context and its first page cost a renderer process on every
  /// backend. With this on, Chromium empties a context being closed
  /// (its document, history, cookies, permissions, cache, and the
  /// storage of every origin it visited) and gives it, with one blank
  /// page, to the next [`Self::new_context`] that asks for no proxy.
  /// A context made with a proxy or given HTTP credentials is disposed
  /// as before, since neither can be taken back; so is every context on
  /// the other backends.
  pub async fn set_context_recycling(&self, enabled: bool) {
    self.inner.state.write().await.closed_contexts = if enabled {
      crate::state::ClosedContexts::Recycled
    } else {
      crate::state::ClosedContexts::Disposed
    };
  }

  /// Backend kind negotiated by the connected instance.
  #[must_use]
  pub fn backend_kind(&self) -> crate::backend::BackendKind {
    self.inner.backend_kind
  }

  /// Whether the browser was launched in headless mode. Cached at
  /// construction; the launch plan never flips this after the fact.
  #[must_use]
  pub fn is_headless(&self) -> bool {
    self.inner.headless
  }

  /// Shorthand: create a new page in the default context.
  /// Equivalent to `browser.default_context().new_page()`.
  ///
  /// # Errors
  ///
  /// Returns an error if page creation fails.
  #[track_caller]
  pub fn new_page(&self) -> crate::action::Action<'static, crate::options::NewPageOptions, Page> {
    let context = self.default_context();
    crate::action::Action::new(move |options| Box::pin(async move { context.new_page().options(options).await }))
  }

  /// Playwright's `browser.newPage(options)`: a page in a context of its
  /// own, made from `options` as [`Self::new_context`] makes one (so a
  /// test's `use` options fill what `options` leaves out), and closed
  /// when the page closes. Two pages opened this way share no cookies or
  /// storage. [`Self::new_page`] is the default context's page instead.
  ///
  /// # Errors
  ///
  /// Returns an error if the context or its page cannot be created.
  pub async fn new_page_in_own_context(&self, options: crate::options::BrowserContextOptions) -> Result<Page> {
    let context = self.new_context().options(options).await?;
    let page = match context.new_page().await {
      Ok(page) => page,
      Err(error) => {
        if let Err(cleanup) = context.close().await {
          tracing::debug!("closing the context of a page that failed to open: {cleanup}");
        }
        return Err(error);
      },
    };
    let mut state = context.state.write().await;
    if let Ok(entry) = state.context_mut_checked(context.name()) {
      entry.owned_by_page = true;
    }
    Ok(page)
  }

  /// Shorthand: create a new page and navigate to URL.
  ///
  /// # Errors
  ///
  /// Returns an error if page creation or navigation fails.
  pub async fn new_page_with_url(&self, url: impl AsRef<str>) -> Result<Page> {
    self.new_page_with_url_named(url.as_ref()).await
  }

  async fn new_page_with_url_named(&self, url: &str) -> Result<Page> {
    let page = self.new_page().await?;
    if let Err(error) = page.goto_impl(url, crate::options::GotoOptions::default()).await {
      if let Err(cleanup) = page.close().await {
        return Err(crate::error::FerriError::backend(format!(
          "Opening page failed: {error}; closing its window failed: {cleanup}"
        )));
      }
      return Err(error);
    }
    Ok(page)
  }

  /// Shorthand: get the active page in the default context.
  /// Creates a page if none exists.
  ///
  /// # Errors
  ///
  /// Returns an error if page creation or retrieval fails.
  ///
  pub async fn page(&self) -> Result<Page> {
    let ctx = self.default_context();
    let mut pages = ctx.discover_pages().await.unwrap_or_default();
    if pages.is_empty() {
      ctx.new_page().await
    } else {
      Ok(pages.swap_remove(0))
    }
  }

  /// Close the browser.
  ///
  /// Mirrors Playwright's `browser.close({ reason })`; the option bag is
  /// [`crate::options::BrowserCloseOptions`]. The reason, if set, is
  /// surfaced on `TargetClosed` errors emitted to any in-flight
  /// operation on pages/contexts from this browser.
  ///
  /// # Errors
  ///
  /// Returns an error if the browser cannot be closed cleanly.
  #[track_caller]
  pub fn close(&self) -> crate::action::Action<'static, crate::options::BrowserCloseOptions, ()> {
    let this = self.clone();
    crate::action::Action::new(move |opts| Box::pin(async move { this.close_impl(Some(opts)).await }))
  }

  pub(crate) async fn close_impl(&self, opts: Option<crate::options::BrowserCloseOptions>) -> Result<()> {
    let reason = opts.and_then(|opts| opts.reason);
    if let Some(reason) = &reason {
      self.disconnected.give_reason(reason);
    }
    if let Some(owner) = self.context_owner {
      let owned_names: Vec<String> = {
        let names = match self.inner.context_names.lock() {
          Ok(g) => g,
          Err(poisoned) => poisoned.into_inner(),
        };
        names
          .iter()
          .filter(|entry| entry.owner == Some(owner))
          .map(|entry| entry.name.clone())
          .collect()
      };
      let mut owned = Vec::with_capacity(owned_names.len());
      for name in owned_names {
        owned.push(self.context_ref_async(name).await);
      }
      for ctx in &owned {
        let _ = ctx.close().await;
      }
      let first_close = self.disconnected.close();
      if first_close {
        self.announce_disconnect_and_flush(owned).await;
      }
      return Ok(());
    }
    let contexts = self.live_contexts().await;
    let first_close = self.disconnected.close();
    let mut state = self.inner.state.write().await;
    if let Some(reason) = &reason {
      state.give_close_reason(None, reason);
    }
    let result = state.shutdown().await;
    drop(state);
    if first_close {
      self.announce_disconnect_and_flush(contexts).await;
    }
    result
  }

  /// Access the internal state (for MCP server integration).
  #[must_use]
  pub fn state(&self) -> &Arc<RwLock<BrowserState>> {
    &self.inner.state
  }

  /// List all browser contexts. Sync — mirrors Playwright's
  /// `browser.contexts(): BrowserContext[]`. Reads the in-memory name
  /// registry (default + every `new_context`); no state lock, no
  /// per-page round-trip.
  #[must_use]
  pub fn contexts(&self) -> Vec<BrowserContext> {
    if self.disconnected.is_closed() {
      return Vec::new();
    }
    let names = match self.inner.context_names.lock() {
      Ok(g) => g,
      Err(poisoned) => poisoned.into_inner(),
    };
    names
      .iter()
      .filter(|entry| {
        entry.listed && (self.context_owner.is_none() || entry.owner == self.context_owner || entry.name == "default")
      })
      .map(|entry| self.context_ref_sync(entry.name.clone()))
      .collect()
  }

  pub(crate) fn owns_context(&self, name: &str) -> bool {
    self
      .inner
      .context_names
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .iter()
      .any(|entry| {
        entry.name == name
          && (self.context_owner.is_none() || entry.owner == self.context_owner || entry.name == "default")
      })
  }

  /// Real product version string for the running browser — mirrors
  /// Playwright's synchronous `browser.version()`.
  ///
  /// Captured once at handshake. For CDP it's `Browser.getVersion().product`
  /// (e.g. `"HeadlessChrome/120.0.6099.109"` or `"Chrome/120.0.6099.109"`);
  /// for Playwright `WebKit` it's `"webkit-playwright/{revision}"` from the
  /// launcher; for `BiDi` it's `"{browserName}/{browserVersion}"` from the
  /// session capabilities. Returns `"Unknown"` if the handshake did not
  /// complete before the `Browser` handle was constructed.
  #[must_use]
  pub fn version(&self) -> &str {
    &self.inner.version
  }

  /// Playwright: `browser.userAgent(): string`
  /// (`packages/playwright-core/src/client/browser.ts`): the browser's own,
  /// whatever its contexts override.
  ///
  /// # Errors
  ///
  /// [`FerriError::Unsupported`](crate::FerriError::Unsupported) for a
  /// browser whose protocol does not report it.
  pub fn user_agent(&self) -> Result<&str> {
    self
      .inner
      .user_agent
      .as_deref()
      .ok_or_else(|| crate::FerriError::unsupported("this browser does not report its user agent"))
  }

  /// Playwright: `browser.browserType(): BrowserType`.
  #[must_use]
  pub fn browser_type(&self) -> crate::browser_type::BrowserType {
    self.inner.factory
  }

  /// Whether the browser is connected. Sync — mirrors Playwright's
  /// `browser.isConnected(): boolean`.
  #[must_use]
  pub fn is_connected(&self) -> bool {
    self.inner.connected.load(std::sync::atomic::Ordering::Relaxed) && !self.disconnected.is_closed()
  }

  /// Refuse what a closed browser cannot do any more. A handle to one still
  /// to be launched is open.
  ///
  /// # Errors
  ///
  /// `TargetClosed` once the browser was closed or went away.
  pub(crate) fn ensure_open(&self) -> Result<()> {
    self.disconnected.ensure_open()
  }

  /// Attach a raw CDP session to the browser target. Playwright:
  /// `browser.newBrowserCDPSession()` —
  /// `packages/playwright-core/src/client/browser.ts`.
  /// Chromium-only.
  ///
  /// # Errors
  ///
  /// Returns [`crate::error::FerriError::Unsupported`] on WebKit/BiDi,
  /// an error if the browser is not launched, or the protocol error if
  /// the attach fails.
  pub async fn new_browser_cdp_session(&self) -> crate::error::Result<crate::cdp_session::CdpSession> {
    let state = self.inner.state.read().await;
    let browser = state
      .instance_browser(&self.inner.instance)
      .ok_or_else(|| crate::error::FerriError::closed("browser is not launched"))?;
    browser.new_browser_cdp_session().await
  }

  /// Start recording a Chromium `DevTools` performance trace.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// browser.start_tracing().page(page.clone()).path("trace.json").await?;
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// Mirrors Playwright's `browser.startTracing(page?, { path?, screenshots?, categories? })`
  /// (`packages/playwright-core/src/client/browser.ts`). Chromium-only.
  ///
  /// # Errors
  ///
  /// Returns [`crate::error::FerriError::Unsupported`] on non-Chromium backends,
  /// [`crate::error::FerriError::InvalidArgument`] if a trace is already active
  /// or `page` is not a Chromium page, or a protocol error if `Tracing.start` fails.
  #[track_caller]
  pub fn start_tracing(&self) -> crate::action::Action<'static, BrowserTracingOptions, ()> {
    let browser = self.clone();
    crate::action::Action::new(move |options| Box::pin(async move { browser.start_tracing_impl(options).await }))
  }

  async fn start_tracing_impl(&self, options: BrowserTracingOptions) -> Result<()> {
    if !matches!(
      self.inner.backend_kind,
      crate::backend::BackendKind::CdpPipe | crate::backend::BackendKind::CdpWs
    ) {
      return Err(crate::error::FerriError::unsupported(
        "browser.startTracing() is only supported on Chromium (CDP backends)",
      ));
    }
    let mut slot = self.inner.devtools_tracing.lock().await;
    if slot.is_some() {
      return Err(crate::error::FerriError::invalid_argument(
        "tracing",
        "Cannot start recording trace while already recording trace",
      ));
    }
    let any_browser = {
      let state = self.inner.state.read().await;
      state
        .instance_browser(&self.inner.instance)
        .cloned()
        .ok_or_else(|| crate::error::FerriError::closed("browser is not launched"))?
    };
    let crate::backend::AnyBrowser::Cdp(cdp_browser) = any_browser else {
      return Err(crate::error::FerriError::unsupported(
        "browser.startTracing() is only supported on Chromium (CDP backends)",
      ));
    };
    let session_id = match &options.page {
      Some(p) => match p.inner() {
        crate::backend::AnyPage::Cdp(cdp_page) => cdp_page.primary_session_id().map(str::to_string),
        _ => {
          return Err(crate::error::FerriError::invalid_argument(
            "page",
            "page does not belong to a Chromium (CDP) browser",
          ));
        },
      },
      None => None,
    };
    let categories = resolve_browser_trace_categories(&options);
    let handle = cdp_browser
      .start_devtools_tracing(session_id, &categories, options.path)
      .await?;
    *slot = Some(handle);
    Ok(())
  }

  /// Stop the active Chromium `DevTools` performance trace started by
  /// [`Self::start_tracing`], optionally writing it to `path`, and return the
  /// raw UTF-8 Chrome trace JSON bytes.
  ///
  /// Mirrors Playwright's `browser.stopTracing(): Promise<Buffer>`
  /// (`packages/playwright-core/src/client/browser.ts`). Chromium-only.
  ///
  /// # Errors
  ///
  /// Returns [`crate::error::FerriError::Unsupported`] on non-Chromium backends,
  /// [`crate::error::FerriError::InvalidArgument`] if no trace is running, or a
  /// protocol/I/O error while reading or writing the trace.
  pub async fn stop_tracing(&self) -> Result<Vec<u8>> {
    if !matches!(
      self.inner.backend_kind,
      crate::backend::BackendKind::CdpPipe | crate::backend::BackendKind::CdpWs
    ) {
      return Err(crate::error::FerriError::unsupported(
        "browser.stopTracing() is only supported on Chromium (CDP backends)",
      ));
    }
    let handle = self
      .inner
      .devtools_tracing
      .lock()
      .await
      .take()
      .ok_or_else(|| crate::error::FerriError::invalid_argument("tracing", "Must start tracing before stopping"))?;
    handle.stop().await
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn context_handles_share_registries_while_state_write_lock_is_held() {
    let browser = Browser::from_state(BrowserState::with_plan(
      crate::state::ConnectMode::Launch,
      crate::options::LaunchPlan::default(),
    ));
    // Hold the BrowserState write lock the entire time: every context handle
    // constructed through `Browser` must still resolve to the shared emitter
    // without blocking on `RwLock<BrowserState>` or falling back to a detached
    // transient emitter.
    let guard = browser.state().write().await;

    let default_ctx = browser.default_context();
    let mut default_sub = default_ctx.events().subscribe();
    let shared_default = guard.get_or_create_context_events("default:default");
    shared_default.emit(crate::events::ContextEvent::Close(default_ctx.clone()));
    assert!(matches!(
      tokio::time::timeout(std::time::Duration::from_secs(1), default_sub.recv()).await,
      Ok(Some(crate::events::ContextEvent::Close(_)))
    ));

    let created = browser.new_context().await.unwrap();
    let composite = created.key.to_composite();
    let mut created_sub = created.events().subscribe();
    let listed = browser
      .contexts()
      .into_iter()
      .find(|ctx| ctx.name() == created.name())
      .expect("new_context must appear in browser.contexts()");
    let mut listed_sub = listed.events().subscribe();

    let shared_created = guard.get_or_create_context_events(&composite);
    shared_created.emit(crate::events::ContextEvent::Close(created.clone()));
    assert!(matches!(
      tokio::time::timeout(std::time::Duration::from_secs(1), created_sub.recv()).await,
      Ok(Some(crate::events::ContextEvent::Close(_)))
    ));
    assert!(matches!(
      tokio::time::timeout(std::time::Duration::from_secs(1), listed_sub.recv()).await,
      Ok(Some(crate::events::ContextEvent::Close(_)))
    ));
    drop(guard);
  }

  #[test]
  fn browser_trace_categories_apply_defaults_custom_and_screenshots() {
    let defaults = resolve_browser_trace_categories(&BrowserTracingOptions::default());
    assert!(defaults.iter().any(|c| c == "devtools.timeline"));
    assert!(!defaults.iter().any(|c| c == SCREENSHOTS_TRACE_CATEGORY));

    let with_shots = resolve_browser_trace_categories(&BrowserTracingOptions {
      screenshots: true,
      ..Default::default()
    });
    assert!(with_shots.iter().any(|c| c == SCREENSHOTS_TRACE_CATEGORY));

    let custom = resolve_browser_trace_categories(&BrowserTracingOptions {
      categories: Some(vec!["toplevel".into(), SCREENSHOTS_TRACE_CATEGORY.into()]),
      screenshots: true,
      ..Default::default()
    });
    assert_eq!(custom.len(), 2);
    assert_eq!(
      custom
        .iter()
        .filter(|c| c.as_str() == SCREENSHOTS_TRACE_CATEGORY)
        .count(),
      1
    );
  }

  #[tokio::test]
  async fn browser_tracing_rejects_stop_without_start_and_non_chromium_backends() {
    let browser = Browser::from_state(BrowserState::with_plan(
      crate::state::ConnectMode::Launch,
      crate::options::LaunchPlan::default(),
    ));
    let err = browser.stop_tracing().await.unwrap_err();
    assert!(err.to_string().contains("Must start tracing before stopping"));

    let bidi_browser = Browser::from_parts(
      BrowserState::with_plan(crate::state::ConnectMode::Launch, crate::options::LaunchPlan::default()).into_shared(),
      Arc::from("firefox/135.0"),
      None,
      crate::backend::BackendKind::Bidi,
      true,
      Arc::default(),
      Arc::default(),
      Arc::new(std::sync::atomic::AtomicBool::new(true)),
    );
    assert!(bidi_browser.start_tracing().await.unwrap_err().is_unsupported());
    assert!(bidi_browser.stop_tracing().await.unwrap_err().is_unsupported());
  }
}
