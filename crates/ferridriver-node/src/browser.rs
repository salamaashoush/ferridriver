//! `Browser` -- NAPI binding for `ferridriver::Browser`.
//!
//! `Browser` instances are produced exclusively by the
//! [`crate::browser_type::BrowserType`] factory (`chromium()` /
//! `firefox()` / `webkit()` top-level functions). There is no
//! `Browser.launch` / `Browser.connect` static — that mirrors
//! Playwright's `chromium.launch()` / `firefox.launch()` /
//! `webkit.launch()` entry points.

use crate::error::IntoNapi;
use napi::Result;
use napi_derive::napi;

/// Browser instance. Manages contexts, pages, and browser lifecycle.
#[napi]
pub struct Browser {
  inner: ferridriver::Browser,
  /// `browser.on` / `browser.once` registrations, so `off(event,
  /// listener)` resolves the core `ListenerId` from JS function
  /// identity — the registry `Page` and `BrowserContext` also keep.
  listener_regs: crate::emitter::ListenerRegistry<BrowserEventArg>,
}

impl Browser {
  /// Wrap a core Browser into a NAPI Browser.
  pub(crate) fn wrap(inner: ferridriver::Browser) -> Self {
    Self {
      inner,
      listener_regs: crate::emitter::ListenerRegistry::new(),
    }
  }

  /// Shared body of the registration methods: keep a `FunctionRef` for
  /// identity removal, then register on the core emitter.
  fn register_listener(
    &self,
    event: &str,
    listener: &napi::bindgen_prelude::Function<'_, BrowserEventArg, ()>,
    once: bool,
    front: bool,
  ) -> Result<()> {
    let fn_ref = listener.create_ref()?;
    let callback = build_browser_event_callback(listener)?;
    let id = match (once, front) {
      (false, false) => self.inner.on(event, callback),
      (true, false) => self.inner.once(event, callback),
      (false, true) => self.inner.prepend_listener(event, callback),
      (true, true) => self.inner.prepend_once_listener(event, callback),
    };
    self.listener_regs.record(event, id.0, fn_ref);
    Ok(())
  }
}

crate::macros::napi_event_emitter!(
  target: Browser,
  arg: BrowserEventArg,
  ts_on: "event: 'context' | 'disconnected', listener: (arg: BrowserContext | Browser) => void",
  ts_off: "event: 'context' | 'disconnected', listener?: (arg: BrowserContext | Browser) => void",
  full
);

/// Cross-thread dispatch arg for `browser.on(...)` — carries the core
/// value across the tokio→napi boundary; the `ToNapiValue` conversion
/// (run on the JS thread) wraps it into its class instance.
pub enum BrowserEventArg {
  Context(ferridriver::BrowserContext),
  Browser(ferridriver::Browser),
}

impl BrowserEventArg {
  fn from_event(event: ferridriver::events::BrowserEvent) -> Self {
    match event {
      ferridriver::events::BrowserEvent::Context(context) => Self::Context(context),
      ferridriver::events::BrowserEvent::Disconnected(browser) => Self::Browser(browser),
    }
  }
}

#[expect(unsafe_code, reason = "napi-rs declares ToNapiValue::to_napi_value unsafe")]
impl napi::bindgen_prelude::ToNapiValue for BrowserEventArg {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> napi::Result<napi::sys::napi_value> {
    match val {
      // SAFETY: `env` is the live environment napi-rs handed this conversion.
      BrowserEventArg::Context(context) => unsafe {
        crate::identity::ContextObject::to_napi_value(env, crate::identity::ContextObject(context))
      },
      // SAFETY: `env` is the live environment napi-rs handed this conversion.
      BrowserEventArg::Browser(browser) => unsafe {
        crate::identity::BrowserObject::to_napi_value(env, crate::identity::BrowserObject(browser))
      },
    }
  }
}

fn build_browser_event_callback(
  listener: &napi::bindgen_prelude::Function<'_, BrowserEventArg, ()>,
) -> Result<impl Fn(ferridriver::events::BrowserEvent) + Send + Sync + use<>> {
  let tsfn = listener
    .build_threadsafe_function()
    .callee_handled::<false>()
    .weak::<true>()
    .max_queue_size::<0>()
    .build()?;
  Ok(move |ev: ferridriver::events::BrowserEvent| {
    tsfn.call(
      BrowserEventArg::from_event(ev),
      napi::threadsafe_function::ThreadsafeFunctionCallMode::NonBlocking,
    );
  })
}

#[napi]
#[expect(
  clippy::needless_pass_by_value,
  clippy::unused_async,
  clippy::unused_async_trait_impl,
  reason = "napi-derive takes JS strings, functions and option bags only by value, and turns only an async fn into the Promise the Playwright signature returns"
)]
impl Browser {
  /// Playwright: `browser.newPage(options?)`. A page in a context of its
  /// own, made from `options` as `newContext` makes one and closed with
  /// the page, so two such pages share no cookies or storage.
  #[napi(ts_return_type = "Promise<Page>")]
  pub async fn new_page(
    &self,
    options: Option<crate::context::NapiBrowserContextOptions>,
  ) -> Result<crate::identity::PageObject> {
    let options = options
      .map(crate::context::NapiBrowserContextOptions::into_core)
      .transpose()?
      .unwrap_or_default();
    let page = Box::pin(self.inner.new_page_in_own_context(options))
      .await
      .into_napi()?;
    Ok(crate::identity::PageObject(page))
  }

  /// Playwright: `browser.newBrowserCDPSession()`. Attaches a raw CDP
  /// session to the browser target. Chromium-only.
  #[napi(js_name = "newBrowserCDPSession")]
  pub async fn new_browser_cdp_session(&self) -> Result<crate::cdp_session::CDPSession> {
    let session = self.inner.new_browser_cdp_session().await.into_napi()?;
    Ok(crate::cdp_session::CDPSession::wrap(session))
  }

  /// Playwright: `browser.startTracing(page?, { path?, screenshots?, categories? }): Promise<void>`.
  /// Chromium-only.
  #[napi(ts_args_type = "page?: Page, options?: { path?: string; screenshots?: boolean; categories?: string[] }")]
  pub async fn start_tracing(
    &self,
    page: Option<&crate::page::Page>,
    options: Option<NapiBrowserTracingOptions>,
  ) -> Result<()> {
    let opts = options.unwrap_or_default();
    let core_opts = ferridriver::browser::BrowserTracingOptions {
      page: page.map(crate::page::Page::inner_arc),
      path: opts.path.map(std::path::PathBuf::from),
      screenshots: opts.screenshots.unwrap_or(false),
      categories: opts.categories,
    };
    self.inner.start_tracing().options(core_opts).await.into_napi()
  }

  /// Playwright: `browser.stopTracing(): Promise<Buffer>`. Chromium-only.
  #[napi]
  pub async fn stop_tracing(&self) -> Result<napi::bindgen_prelude::Buffer> {
    let bytes = self.inner.stop_tracing().await.into_napi()?;
    Ok(napi::bindgen_prelude::Buffer::from(bytes))
  }

  /// Create a new page and navigate to URL.
  #[napi(ts_return_type = "Promise<Page>")]
  pub async fn new_page_with_url(&self, url: String) -> Result<crate::identity::PageObject> {
    let page = Box::pin(self.inner.new_page_with_url(&url)).await.into_napi()?;
    Ok(crate::identity::PageObject(page))
  }

  /// Get the active page for the default context.
  #[napi(ts_return_type = "Promise<Page>")]
  pub async fn page(&self) -> Result<crate::identity::PageObject> {
    let page = Box::pin(self.inner.page()).await.into_napi()?;
    Ok(crate::identity::PageObject(page))
  }

  /// Create a new isolated browser context.
  /// Mirrors Playwright's `browser.newContext(options?)` —
  /// `packages/playwright-core/types/types.d.ts`.
  /// Every option field is optional; pass `undefined` or `{}` for
  /// no-options.
  ///
  /// The `ts_args_type` below forces the generated `.d.ts` to carry
  /// Playwright's exact string-literal unions (e.g. `colorScheme:
  /// 'light' | 'dark' | 'no-preference' | null`) — napi-rs's default
  /// inference would widen them to `string`.
  #[napi(
    ts_args_type = "options?: {
    acceptDownloads?: boolean;
    baseURL?: string;
    bypassCSP?: boolean;
    colorScheme?: 'light' | 'dark' | 'no-preference' | null;
    contrast?: 'no-preference' | 'more' | null;
    deviceScaleFactor?: number;
    extraHTTPHeaders?: Record<string, string>;
    forcedColors?: 'active' | 'none' | null;
    geolocation?: { latitude: number; longitude: number; accuracy?: number };
    hasTouch?: boolean;
    httpCredentials?: { username: string; password: string; origin?: string; send?: 'always' | 'unauthorized' } | Array<{ username: string; password: string; origin?: string; send?: 'always' | 'unauthorized' }>;
    ignoreHTTPSErrors?: boolean;
    isMobile?: boolean;
    javaScriptEnabled?: boolean;
    locale?: string;
    offline?: boolean;
    networkConditions?: 'slow-3g' | 'slow-4g' | 'fast-4g' | { latency?: number; downloadThroughput?: number; uploadThroughput?: number };
    cpuThrottling?: number;
    permissions?: string[];
    proxy?: { server: string; bypass?: string; username?: string; password?: string };
    recordVideo?: { dir: string; size?: { width: number; height: number }; fps?: number };
    reducedMotion?: 'reduce' | 'no-preference' | null;
    screen?: { width: number; height: number };
    serviceWorkers?: 'allow' | 'block';
    strictSelectors?: boolean;
    locateOnlyVisible?: boolean;
    timezoneId?: string;
    userAgent?: string;
    viewport?: { width: number; height: number } | 'maximized';
    /**
     * Set to `true` to opt out of viewport emulation entirely —
     * equivalent to Playwright's `viewport: null`. napi-rs cannot
     * distinguish JS `null` from `undefined`, so the opt-out is
     * exposed as this explicit boolean. Defaults to `false`.
     */
    disableViewport?: boolean;
  }",
    ts_return_type = "BrowserContext"
  )]
  pub fn new_context(
    &self,
    options: Option<crate::context::NapiBrowserContextOptions>,
  ) -> Result<crate::identity::ContextObject> {
    let core = options
      .map(crate::context::NapiBrowserContextOptions::into_core)
      .transpose()?;
    // The core builder resolves synchronously (context registration is pure
    // bookkeeping); block_on keeps this method's sync JS shape.
    let ctx = napi::bindgen_prelude::block_on(std::future::IntoFuture::into_future(
      self.inner.new_context().maybe_options(core),
    ))
    .into_napi()?;
    Ok(crate::identity::ContextObject(ctx))
  }

  /// Get the default browser context.
  #[napi(ts_return_type = "BrowserContext")]
  pub fn default_context(&self) -> crate::identity::ContextObject {
    crate::identity::ContextObject(self.inner.default_context())
  }

  /// Wait for a browser-level event. Playwright:
  /// `browser.waitForEvent(event, options?)`.
  #[napi(
    ts_args_type = "event: 'context' | 'disconnected', optionsOrPredicate?: number | ((arg: BrowserContext | Browser) => boolean | Promise<boolean>) | { predicate?: (arg: BrowserContext | Browser) => boolean | Promise<boolean>; timeout?: number; signal?: AbortSignal }",
    ts_return_type = "Promise<BrowserContext | Browser>"
  )]
  pub fn wait_for_event(
    &self,
    env: napi::Env,
    event: String,
    options_or_predicate: crate::page::WaitOptionsArg<'_, BrowserEventArg>,
  ) -> Result<napi::bindgen_prelude::AsyncBlock<BrowserEventArg>> {
    // Listening from the call, before the promise is returned.
    let wait = self.inner.wait_for_event(event);
    let options = crate::page::WaitOptions::parse(options_or_predicate)?;
    napi::bindgen_prelude::AsyncBlockBuilder::new(async move { options.first(wait, BrowserEventArg::from_event).await })
      .build(&env)
  }

  /// Close the browser. Accepts Playwright's `{ reason? }` options shape;
  /// the reason is surfaced on `TargetClosed` errors emitted to
  /// in-flight operations on this browser's pages/contexts.
  #[napi]
  pub async fn close(&self, options: Option<crate::types::BrowserCloseOptions>) -> Result<()> {
    let opts: Option<ferridriver::options::BrowserCloseOptions> = options.map(Into::into);
    self.inner.close().maybe_options(opts).await.into_napi()
  }

  /// List all browser contexts. Sync — mirrors Playwright's
  /// `browser.contexts(): BrowserContext[]`.
  #[napi(ts_return_type = "Array<BrowserContext>")]
  pub fn contexts(&self) -> Vec<crate::identity::ContextObject> {
    self
      .inner
      .contexts()
      .into_iter()
      .map(crate::identity::ContextObject)
      .collect()
  }

  /// Real product version string (e.g. `"HeadlessChrome/120.0.6099.109"`).
  #[napi]
  pub fn version(&self) -> String {
    self.inner.version().to_string()
  }

  /// Playwright: `browser.userAgent(): string`.
  #[napi]
  pub fn user_agent(&self) -> Result<String> {
    self.inner.user_agent().map(str::to_string).into_napi()
  }

  /// Playwright: `browser.browserType(): BrowserType`.
  #[napi]
  pub fn browser_type(&self) -> crate::browser_type::BrowserType {
    crate::browser_type::BrowserType::wrap(self.inner.browser_type())
  }

  /// Whether the browser is connected. Sync — mirrors Playwright's
  /// `browser.isConnected(): boolean`.
  #[napi]
  pub fn is_connected(&self) -> bool {
    self.inner.is_connected()
  }

  /// Publish this browser under a named session. Mirrors Playwright's
  /// `browser.bind(title, options): Promise<{ endpoint }>`
  /// (`packages/playwright-core/src/client/browser.ts`).
  ///
  /// Not available from this binding. A session's whole protocol is "run this
  /// script", so a host has to carry a script engine — and this addon is the
  /// core browser surface, deliberately without one. Rather than publish a
  /// registry entry no client can drive, this rejects and points at the two
  /// hosts that can: the CLI (`ferridriver session open`) and a ferridriver
  /// script (`browser.bind()` inside `ferridriver run`).
  #[napi(
    ts_args_type = "title: string, options?: {
    workspaceDir?: string;
    metadata?: Record<string, any>;
    host?: string;
    port?: number;
    token?: string;
  }",
    ts_return_type = "Promise<{ endpoint: string }>"
  )]
  pub async fn bind(&self, title: String, options: Option<NapiBindOptions>) -> Result<BindResult> {
    let _ = (title, options);
    Err(napi::Error::from_reason(
      "browser.bind() is not available from the Node binding: a bound session runs scripts, and this addon \
       carries no script engine. Open the session with `ferridriver session open <id>`, or call browser.bind() \
       from a script run by `ferridriver run`.",
    ))
  }

  /// Stop accepting new connections for the bound session and remove its
  /// registry entry. Mirrors Playwright's `browser.unbind(): Promise<void>`.
  /// A no-op — [`Self::bind`] never binds from this addon — kept so code
  /// written against the Playwright shape still runs.
  #[napi]
  pub async fn unbind(&self) -> Result<()> {
    ferridriver_session::unbind_browser(&self.inner).map_err(|e| napi::Error::from_reason(e.to_string()))
  }
}

/// Options for [`Browser::start_tracing`].
#[napi(object)]
#[derive(Default)]
pub struct NapiBrowserTracingOptions {
  pub path: Option<String>,
  pub screenshots: Option<bool>,
  pub categories: Option<Vec<String>>,
}

/// Options for [`Browser::bind`]. Field names mirror Playwright's option bag,
/// so code written against it still type-checks even though this addon's
/// `bind` refuses.
#[napi(object)]
#[derive(Default)]
pub struct NapiBindOptions {
  pub workspace_dir: Option<String>,
  pub metadata: Option<serde_json::Value>,
  pub host: Option<String>,
  pub port: Option<u32>,
  pub token: Option<String>,
}

/// The `{ endpoint }` object returned by [`Browser::bind`].
#[napi(object)]
pub struct BindResult {
  pub endpoint: String,
}
