//! `BrowserContext` class -- NAPI binding for `ferridriver::BrowserContext`.

mod events;
mod options;

use events::build_context_event_callback;
pub(crate) use events::{BindingSourceJs, ContextEventArg};
pub(crate) use options::{
  NapiBrowserContextOptions, NapiHttpCredentialsInput, NapiNewPageOptions, NapiProxyConfig, NapiStorageState,
  NapiStorageStateOptions, NapiViewportSize, RecordVideoOptionsJs, cookie_urls, http_credentials_list,
  resolve_storage_state_input,
};

use crate::error::IntoNapi;
use crate::page::{JsUrl, PredReturn};
use crate::types::CookieData;
use napi::Result;
use napi_derive::napi;

/// Isolated browser context with its own cookies, storage, and permissions.
/// Mirrors Playwright's `BrowserContext`.
#[napi]
pub struct BrowserContext {
  inner: ferridriver::BrowserContext,
  /// `context.on` / `context.once` registrations, so `off(event,
  /// listener)` resolves the core `ListenerId` from JS function
  /// identity — the same registry `Page` keeps.
  listener_regs: crate::emitter::ListenerRegistry<ContextEventArg>,
  /// `context.route` predicate and handler-identity registrations.
  routes: crate::route_registry::RouteRegistry,
}

impl BrowserContext {
  pub(crate) fn wrap(inner: ferridriver::BrowserContext) -> Self {
    Self {
      inner,
      listener_regs: crate::emitter::ListenerRegistry::new(),
      routes: crate::route_registry::RouteRegistry::new(),
    }
  }

  /// Shared body of the registration methods: build the threadsafe
  /// dispatch, keep a `FunctionRef` for identity removal, and register
  /// on the core emitter.
  fn register_listener(
    &self,
    event: &str,
    listener: &napi::bindgen_prelude::Function<'_, ContextEventArg, ()>,
    once: bool,
    front: bool,
  ) -> Result<()> {
    let fn_ref = listener.create_ref()?;
    let callback = build_context_event_callback(listener)?;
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
  target: BrowserContext,
  arg: ContextEventArg,
  ts_on: "event: 'error' | 'page' | 'weberror' | 'download' | 'frameattached' | 'framedetached' | 'framenavigated' | 'pageclose' | 'pageload' | 'dialog' | 'dialogclosed' | 'console' | 'request' | 'response' | 'requestfinished' | 'requestfailed' | 'serviceworker' | 'close', listener: (arg: Error | WebError | Download | Frame | Page | Dialog | ConsoleMessage | Request | Response | Worker | BrowserContext) => void",
  ts_off: "event: 'error' | 'page' | 'weberror' | 'download' | 'frameattached' | 'framedetached' | 'framenavigated' | 'pageclose' | 'pageload' | 'dialog' | 'dialogclosed' | 'console' | 'request' | 'response' | 'requestfinished' | 'requestfailed' | 'serviceworker' | 'close', listener?: (arg: Error | WebError | Download | Frame | Page | Dialog | ConsoleMessage | Request | Response | Worker | BrowserContext) => void",
  full
);

#[napi]
#[expect(
  clippy::needless_pass_by_value,
  reason = "napi-derive takes JS strings, functions and option bags only by value"
)]
impl BrowserContext {
  /// Context name.
  #[napi(getter)]
  pub fn name(&self) -> String {
    self.inner.name().to_string()
  }

  /// Playwright: `browserContext.tracing` — the Tracing controller.
  #[napi(getter)]
  pub fn tracing(&self) -> crate::tracing::Tracing {
    crate::tracing::Tracing::wrap(&self.inner)
  }

  /// Playwright: `browserContext.clock` — the fake-time controller.
  #[napi(getter)]
  pub fn clock(&self) -> crate::clock::Clock {
    crate::clock::Clock::wrap(self.inner.clone())
  }

  /// Playwright: `browserContext.debugger` — programmatic stepping debugger (1.59).
  #[napi(getter)]
  pub fn debugger(&self) -> crate::debugger::ContextDebugger {
    crate::debugger::ContextDebugger::wrap(self.inner.debugger())
  }

  /// Playwright: `browserContext.credentials` — the virtual WebAuthn
  /// authenticator.
  #[napi(getter)]
  pub fn credentials(&self) -> crate::credentials::Credentials {
    crate::credentials::Credentials::wrap(self.inner.credentials())
  }

  /// Playwright: `browserContext.request` — the context-bound API
  /// request client sharing this context's cookies both ways
  /// (`page.request` returns the same context-bound client).
  #[napi(getter)]
  pub fn request(&self) -> crate::http_client::HttpClient {
    crate::http_client::HttpClient::wrap(self.inner.request())
  }

  /// Playwright: `browserContext.newCDPSession(page)`. Attaches a raw
  /// CDP session to the page's target. Chromium-only. Playwright also
  /// accepts an OOPIF `Frame`; ferridriver currently supports the
  /// `Page` form.
  #[napi(
    js_name = "newCDPSession",
    ts_args_type = "page: Page",
    ts_return_type = "Promise<CDPSession>"
  )]
  pub fn new_cdp_session(
    &self,
    env: napi::Env,
    page: napi::bindgen_prelude::Reference<crate::page::Page>,
  ) -> Result<napi::bindgen_prelude::AsyncBlock<crate::cdp_session::CDPSession>> {
    let core_page = page.inner.clone();
    let inner = self.inner.clone();
    napi::bindgen_prelude::AsyncBlockBuilder::new(async move {
      let session = inner.new_cdp_session(&core_page).await.into_napi()?;
      Ok(crate::cdp_session::CDPSession::wrap(session))
    })
    .build(&env)
  }

  /// Create a new page in this context.
  /// Playwright: `browserContext.newPage(options?: { background?: boolean }): Promise<Page>`.
  #[napi(
    ts_args_type = "options?: { background?: boolean }",
    ts_return_type = "Promise<Page>"
  )]
  pub async fn new_page(&self, options: Option<NapiNewPageOptions>) -> Result<crate::identity::PageObject> {
    let opts = ferridriver::options::NewPageOptions {
      background: options.and_then(|o| o.background).unwrap_or(false),
      ..Default::default()
    };
    let page = self.inner.new_page().options(opts).await.into_napi()?;
    Ok(crate::identity::PageObject(page))
  }

  /// Playwright: `browserContext.pages(): Page[]`. The pages open in
  /// this context, in the order they were opened.
  #[napi(ts_return_type = "Page[]")]
  pub fn pages(&self) -> Vec<crate::identity::PageObject> {
    // A page this handle has not wrapped before starts its frame
    // listener, which needs the runtime a synchronous call is outside of.
    let pages = napi::bindgen_prelude::within_runtime_if_available(|| self.inner.pages());
    pages.into_iter().map(crate::identity::PageObject).collect()
  }

  /// [`Self::pages`] after asking the browser which windows it has. A
  /// classic `WebDriver` session is not told of a window opened behind
  /// its back, or of one that closed; every other backend is, and this
  /// only waits for it. Not in Playwright, which drives no such browser.
  #[napi(ts_return_type = "Promise<Page[]>")]
  pub async fn discover_pages(&self) -> Result<Vec<crate::identity::PageObject>> {
    let pages = self.inner.discover_pages().await.into_napi()?;
    Ok(pages.into_iter().map(crate::identity::PageObject).collect())
  }

  // ── Cookies ──

  /// Playwright: `context.cookies(urls?: string | string[])`. With
  /// URLs, only the cookies a request to one of them would carry.
  #[napi(ts_args_type = "urls?: string | string[]")]
  pub async fn cookies(&self, urls: Option<napi::Either<String, Vec<String>>>) -> Result<Vec<CookieData>> {
    let cookies = self.inner.cookies().urls(cookie_urls(urls)).await.into_napi()?;
    Ok(cookies.iter().map(CookieData::from).collect())
  }

  #[napi]
  pub async fn add_cookies(&self, cookies: Vec<CookieData>) -> Result<()> {
    let native: Vec<ferridriver::backend::CookieData> =
      cookies.iter().map(ferridriver::backend::CookieData::from).collect();
    self.inner.add_cookies(native).await.into_napi()
  }

  /// Playwright: `context.clearCookies(options?)`. Without options
  /// clears every cookie; with `{ name?, domain?, path? }` only
  /// cookies matching ALL specified filters are cleared. Each filter
  /// is `string | RegExp` — exact match for strings, `.test()` for
  /// regexes (Playwright's `server/browserContext.ts::clearCookies`).
  #[napi]
  pub async fn clear_cookies(&self, options: Option<crate::types::ClearCookieOptions>) -> Result<()> {
    self
      .inner
      .clear_cookies()
      .maybe_options(options.map(Into::into))
      .await
      .into_napi()
  }

  #[napi]
  pub async fn delete_cookie(&self, name: String, domain: Option<String>) -> Result<()> {
    let options = ferridriver::options::DeleteCookieOptions { domain };
    self.inner.delete_cookie(&name).options(options).await.into_napi()
  }

  // ── Storage state ──

  /// Playwright: `context.storageState(options?: { path?, indexedDB?,
  ///   opfs?, credentials? }): Promise<StorageState>`
  /// (`packages/playwright-core/src/client/browserContext.ts`). Exports
  /// cookies and per-origin `localStorage`, plus `IndexedDB` and the
  /// origin private file system when asked for. `path` writes the JSON
  /// to disk.
  #[napi]
  pub async fn storage_state(&self, options: Option<NapiStorageStateOptions>) -> Result<NapiStorageState> {
    let core_opts = options.map(|o| ferridriver::options::StorageStateOptions {
      path: o.path.map(std::path::PathBuf::from),
      indexed_db: o.indexed_db,
      opfs: o.opfs,
      credentials: o.credentials,
    });
    let state = self.inner.storage_state().maybe_options(core_opts).await.into_napi()?;
    NapiStorageState::try_from(state)
  }

  /// Playwright: `context.setStorageState(storageState: string |
  /// SetStorageState): Promise<void>` (Playwright 1.59). Clears existing
  /// cookies + localStorage, then applies `storageState`. A string is read as
  /// a path to a JSON file written by `storageState({ path })`; an object is
  /// the inline `{ cookies, origins }` shape.
  #[napi(ts_args_type = "storageState: string | { cookies?: any[]; origins?: any[] }")]
  pub async fn set_storage_state(&self, storage_state: serde_json::Value) -> Result<()> {
    let state = resolve_storage_state_input(storage_state).map_err(napi::Error::from_reason)?;
    self.inner.set_storage_state(state).await.into_napi()
  }

  // ── Timeouts ──

  #[napi]
  pub fn set_default_timeout(&self, ms: f64) {
    self.inner.set_default_timeout(crate::types::f64_to_u64(ms));
  }

  #[napi]
  pub fn set_default_navigation_timeout(&self, ms: f64) {
    self.inner.set_default_navigation_timeout(crate::types::f64_to_u64(ms));
  }

  // ── Permissions ──

  /// Playwright: `browserContext.grantPermissions(permissions, options?: { origin? })`.
  #[napi]
  pub async fn grant_permissions(
    &self,
    permissions: Vec<String>,
    options: Option<crate::types::GrantPermissionsOptions>,
  ) -> Result<()> {
    self
      .inner
      .grant_permissions(permissions)
      .options(ferridriver::options::GrantPermissionsOptions {
        origin: options.and_then(|options| options.origin),
      })
      .await
      .into_napi()
  }

  #[napi]
  pub async fn clear_permissions(&self) -> Result<()> {
    self.inner.clear_permissions().await.into_napi()
  }

  // ── Context-level emulation ──

  /// Playwright: `browserContext.setGeolocation(geolocation | null)` —
  /// `null` clears the override.
  #[napi(ts_args_type = "geolocation: { latitude: number; longitude: number; accuracy?: number } | null")]
  pub async fn set_geolocation(&self, geolocation: Option<crate::types::GeolocationOptions>) -> Result<()> {
    let geo = geolocation.map(|g| ferridriver::options::Geolocation {
      latitude: g.latitude,
      longitude: g.longitude,
      accuracy: g.accuracy.unwrap_or(1.0),
    });
    match geo {
      Some(geolocation) => self.inner.set_geolocation(geolocation).await,
      None => self.inner.clear_geolocation().await,
    }
    .into_napi()
  }

  #[napi(js_name = "setExtraHTTPHeaders")]
  pub async fn set_extra_http_headers(&self, headers: crate::types::HashMap<String, String>) -> Result<()> {
    self.inner.set_extra_http_headers(headers).await.into_napi()
  }

  /// Playwright: `browserContext.serviceWorkers(): Worker[]`. Chromium
  /// only; empty elsewhere.
  #[napi(ts_return_type = "Worker[]")]
  pub fn service_workers(&self) -> Vec<crate::identity::WorkerObject> {
    let workers = self.inner.service_workers();
    workers.into_iter().map(crate::identity::WorkerObject).collect()
  }

  /// Playwright: `browserContext.setUserAgent(userAgent: string)`.
  #[napi]
  pub async fn set_user_agent(&self, user_agent: String) -> Result<()> {
    self.inner.set_user_agent(&user_agent).await.into_napi()
  }

  #[napi]
  pub async fn set_offline(&self, offline: bool) -> Result<()> {
    self.inner.set_offline(offline).await.into_napi()
  }

  /// ferridriver extension, Chromium only: throttle every page; `null`
  /// lifts it.
  #[napi(
    ts_args_type = "conditions: 'slow-3g' | 'slow-4g' | 'fast-4g' | { latency?: number; downloadThroughput?: number; uploadThroughput?: number } | null"
  )]
  pub async fn set_network_conditions(&self, conditions: Option<serde_json::Value>) -> Result<()> {
    let conditions = conditions
      .filter(|v| !v.is_null())
      .map(serde_json::from_value::<ferridriver::options::NetworkConditions>)
      .transpose()
      .map_err(|e| napi::Error::from_reason(format!("networkConditions: {e}")))?;
    match conditions {
      Some(conditions) => self.inner.set_network_conditions(conditions).await,
      None => self.inner.clear_network_conditions().await,
    }
    .into_napi()
  }

  /// ferridriver extension, Chromium only: CPU slowdown factor; `null`
  /// lifts it.
  #[napi(js_name = "setCPUThrottling")]
  pub async fn set_cpu_throttling(&self, rate: Option<f64>) -> Result<()> {
    match rate {
      Some(rate) => self.inner.set_cpu_throttling(rate).await,
      None => self.inner.clear_cpu_throttling().await,
    }
    .into_napi()
  }

  /// Playwright: `browserContext.setHTTPCredentials(httpCredentials:
  /// HttpCredentials | HttpCredentials[] | null)`
  /// (`packages/playwright-core/src/client/browserContext.ts`). `null`,
  /// `undefined` and an empty list clear the stored credentials.
  #[napi(
    js_name = "setHTTPCredentials",
    ts_args_type = "httpCredentials: { username: string; password: string; origin?: string; send?: 'always' | 'unauthorized' } | Array<{ username: string; password: string; origin?: string; send?: 'always' | 'unauthorized' }> | null"
  )]
  pub async fn set_http_credentials(&self, http_credentials: Option<NapiHttpCredentialsInput>) -> Result<()> {
    match http_credentials.and_then(http_credentials_list) {
      Some(credentials) => self.inner.set_http_credentials(credentials).await,
      None => self.inner.clear_http_credentials().await,
    }
    .into_napi()
  }

  /// Playwright: `browserContext.routeFromHAR(har, options?)`. Replays a
  /// `.har` file or `.zip` archive across every page in the context
  /// (current and future). With `update: true`, records the context's
  /// network into the HAR instead — written when the context closes.
  #[napi(
    js_name = "routeFromHAR",
    ts_args_type = "har: string, options?: { url?: string | RegExp, notFound?: 'abort' | 'fallback', update?: boolean, updateContent?: 'attach' | 'embed', updateMode?: 'minimal' | 'full' }"
  )]
  pub async fn route_from_har(&self, har: String, options: Option<crate::page::RouteFromHarOptionsJs>) -> Result<()> {
    let opts = crate::page::parse_har_options(options)?;
    self
      .inner
      .route_from_har(std::path::Path::new(&har))
      .options(opts)
      .await
      .map(drop)
      .map_err(crate::error::to_napi)
  }

  /// Mount an in-process `ferrimock`-backed mock router across every page
  /// (current and future) in this context.
  ///
  /// Reuses the exact same declarative mock files and directories as
  /// `ferrimock serve` and `ferrimock proxy` (YAML, JSON, HAR, GraphQL
  /// schemas, worlds, state machines, AI/MCP/SSE/WebSocket mocks) with zero
  /// per-request FFI overhead.
  #[napi(ts_return_type = "Promise<MockRouteHandle>")]
  pub fn route_mock(
    &self,
    env: napi::Env,
    options: Option<crate::mock::RouteMockOptions>,
  ) -> Result<napi::bindgen_prelude::AsyncBlock<crate::mock::MockRouteHandle>> {
    let parsed = crate::mock::parse_route_mock_options(options)?;
    let inner = self.inner.clone();
    napi::bindgen_prelude::AsyncBlockBuilder::new(async move {
      let router = crate::mock::build_mock_router(parsed).await?;
      let disposable = inner.route_mock(std::sync::Arc::clone(&router)).await.into_napi()?;
      Ok(crate::mock::MockRouteHandle::new(router, disposable))
    })
    .build(&env)
  }

  // ── Context-level routing ──

  /// Playwright: `browserContext.route(url, handler)`. Routes every page
  /// in this context (current and future) — the core `BrowserContext::route`
  /// fans the handler out to each page.
  /// `packages/playwright-core/src/client/browserContext.ts`.
  #[napi(
    ts_args_type = "urlOrPredicate: string | RegExp | ((url: URL) => boolean), handler: (route: Route, request: Request) => void | Promise<void>, options?: { times?: number }",
    ts_return_type = "Promise<void>"
  )]
  pub fn route(
    &self,
    env: napi::Env,
    url: napi::bindgen_prelude::Either3<
      String,
      crate::types::JsRegExpLike,
      napi::bindgen_prelude::Function<'_, JsUrl, PredReturn>,
    >,
    handler: crate::route_registry::RouteHandlerFn<'_>,
    options: Option<crate::types::RouteOptions>,
  ) -> Result<napi::bindgen_prelude::AsyncBlock<()>> {
    let on = ferridriver::route::RoutedOn::Context(self.inner.clone());
    let prepared = self.routes.prepare_route(env, on, url, handler, options)?;
    let inner = self.inner.clone();
    napi::bindgen_prelude::AsyncBlockBuilder::new(async move {
      let matcher = prepared.matcher?;
      inner
        .add_route(matcher, prepared.handler, prepared.times)
        .await
        .map_err(crate::error::to_napi)?;
      Ok(())
    })
    .build(&env)
  }

  /// Playwright: `browserContext.routeWebSocket(url, handler)`. Intercepts
  /// WebSocket connections matching `url` (glob string or `RegExp`) on every
  /// page in this context; the handler receives a live `WebSocketRoute`.
  #[napi(
    ts_args_type = "url: string | RegExp, handler: (ws: WebSocketRoute) => void",
    ts_return_type = "Promise<void>"
  )]
  pub fn route_web_socket(
    &self,
    env: napi::Env,
    url: napi::bindgen_prelude::Either<String, crate::types::JsRegExpLike>,
    handler: napi::bindgen_prelude::Function<'_, crate::web_socket_route::WebSocketRouteArg, ()>,
  ) -> Result<napi::bindgen_prelude::AsyncBlock<()>> {
    let (matcher, rust_handler) = crate::route_registry::RouteRegistry::prepare_ws_route(url, &handler)?;
    let inner = self.inner.clone();
    napi::bindgen_prelude::AsyncBlockBuilder::new(async move {
      inner
        .add_web_socket_route(matcher, rust_handler)
        .await
        .map(drop)
        .map_err(crate::error::to_napi)
    })
    .build(&env)
  }

  /// Playwright: `browserContext.unroute(url, handler?)`.
  /// `packages/playwright-core/src/client/browserContext.ts`.
  #[napi(
    ts_args_type = "urlOrPredicate: string | RegExp | ((url: URL) => boolean), handler?: (route: Route, request: Request) => void | Promise<void>",
    ts_return_type = "Promise<void>"
  )]
  pub fn unroute(
    &self,
    env: napi::Env,
    url: napi::bindgen_prelude::Either3<
      String,
      crate::types::JsRegExpLike,
      napi::bindgen_prelude::Function<'_, JsUrl, PredReturn>,
    >,
    handler: Option<crate::route_registry::RouteHandlerFn<'_>>,
  ) -> Result<napi::bindgen_prelude::AsyncBlock<()>> {
    let routes = self.routes.prepare_unroute(env, url, handler.as_ref())?;
    let inner = self.inner.clone();
    napi::bindgen_prelude::AsyncBlockBuilder::new(async move {
      for (matcher, handler_id) in routes {
        inner
          .remove_route(&matcher, handler_id)
          .await
          .map_err(crate::error::to_napi)?;
      }
      Ok(())
    })
    .build(&env)
  }

  /// Playwright:
  /// `browserContext.unrouteAll(options?: { behavior?: 'wait' | 'ignoreErrors' | 'default' })`.
  /// Removes all context-scoped routes; page-scoped routes stay active.
  #[napi]
  pub async fn unroute_all(&self, options: Option<crate::page::UnrouteAllOptions>) -> Result<()> {
    let behavior = options
      .and_then(|o| o.behavior)
      .map(|b| crate::page::parse_unroute_behavior(&b))
      .transpose()?;
    let options = ferridriver::options::UnrouteAllOptions { behavior };
    self.inner.unroute_all().options(options).await.into_napi()?;
    self.routes.clear();
    Ok(())
  }

  // ── Context-level init scripts ──

  /// Register a JS snippet to run on every new document on every page in
  /// this context. Mirrors Playwright's
  /// `browserContext.addInitScript(script, arg)` — see
  /// `packages/playwright-core/src/client/browserContext.ts`.
  /// See [`crate::page::Page::add_init_script`] for argument semantics.
  #[napi(
    ts_args_type = "script: Function | string | { path?: string, content?: string }, arg?: any, options?: ExposeFunctionsOptions",
    ts_return_type = "Promise<Disposable>"
  )]
  pub async fn add_init_script(
    &self,
    script: crate::types::NapiInitScript,
    arg: crate::types::NapiInitScriptArg,
    options: Option<crate::types::ExposeFunctionsOptions>,
  ) -> Result<crate::disposable::Disposable> {
    let disposable = if options.and_then(|o| o.expose_functions).unwrap_or(false) {
      self
        .inner
        .add_init_script_exposing_functions(script.into(), arg.into_exposed()?)
        .await
    } else {
      let options = ferridriver::options::AddInitScriptOptions { arg: arg.into_json() };
      self
        .inner
        .add_init_script(ferridriver::options::InitScriptSource::from(script))
        .options(options)
        .await
    }
    .into_napi()?;
    Ok(crate::disposable::Disposable::wrap(disposable))
  }

  // ── Video recording ──

  /// Enable `recordVideo` for every page opened in this context.
  /// Playwright:
  /// `browser.newContext({ recordVideo: { dir, size? } })` —
  /// `packages/playwright-core/types/types.d.ts`.
  ///
  /// Call it after `browser.newContext()` and BEFORE `context.newPage()`:
  /// pages already open do not retroactively record.
  #[napi(ts_args_type = "options: { dir: string, size?: { width: number, height: number }, fps?: number }")]
  pub async fn set_record_video(&self, options: RecordVideoOptionsJs) -> Result<()> {
    let opts = ferridriver::options::RecordVideoOptions {
      dir: std::path::PathBuf::from(options.dir),
      size: options.size.map(|s| ferridriver::options::VideoSize {
        width: crate::types::f64_to_u32(s.width),
        height: crate::types::f64_to_u32(s.height),
      }),
      fps: options.fps,
    };
    self.inner.set_record_video(opts).await.into_napi()
  }

  // ── Context-level events ──

  /// Wait for a context-level event. Playwright:
  /// `browserContext.waitForEvent(event, options?)`; resolves with the
  /// matching live class instance.
  #[napi(
    ts_args_type = "event: 'page' | 'weberror' | 'download' | 'frameattached' | 'framedetached' | 'framenavigated' | 'pageclose' | 'pageload' | 'dialog' | 'dialogclosed' | 'console' | 'request' | 'response' | 'requestfinished' | 'requestfailed' | 'serviceworker' | 'close', optionsOrPredicate?: number | ((arg: WebError | Download | Frame | Page | Dialog | ConsoleMessage | Request | Response | Worker | BrowserContext) => boolean | Promise<boolean>) | { predicate?: (arg: WebError | Download | Frame | Page | Dialog | ConsoleMessage | Request | Response | Worker | BrowserContext) => boolean | Promise<boolean>; timeout?: number; signal?: AbortSignal }",
    ts_return_type = "Promise<WebError | Download | Frame | Page | Dialog | ConsoleMessage | Request | Response | Worker | BrowserContext>"
  )]
  pub fn wait_for_event(
    &self,
    env: napi::Env,
    event: String,
    options_or_predicate: crate::page::WaitOptionsArg<'_, ContextEventArg>,
  ) -> Result<napi::bindgen_prelude::AsyncBlock<ContextEventArg>> {
    // Listening from the call, before the promise is returned.
    let wait = self.inner.wait_for_event(event);
    let options = crate::page::WaitOptions::parse(options_or_predicate)?;
    napi::bindgen_prelude::AsyncBlockBuilder::new(async move { options.first(wait, ContextEventArg::from_event).await })
      .build(&env)
  }

  // ── Exposed bindings / functions ──

  /// Playwright: `browserContext.exposeBinding(name, callback)` —
  /// `packages/playwright-core/src/client/browserContext.ts`.
  ///
  /// Binds `window[name]` on every page in this context (current +
  /// future). A page-side call runs `callback(source, ...args)`, where
  /// `source` is `{ context, page, frame }` (identity strings), and
  /// settles with what it returns or throws. Returns a `Disposable`
  /// whose `dispose()` removes the binding from every page.
  #[napi(
    ts_args_type = "name: string, callback: (source: { context: BrowserContext, page: Page, frame: Frame }, ...args: any[]) => any",
    ts_return_type = "Promise<Disposable>"
  )]
  pub fn expose_binding(
    &self,
    env: napi::Env,
    name: String,
    callback: napi::bindgen_prelude::Unknown<'_>,
  ) -> Result<napi::bindgen_prelude::AsyncBlock<crate::disposable::Disposable>> {
    let binding = crate::exposed::binding(env, callback, true)?;
    let inner = self.inner.clone();
    napi::bindgen_prelude::AsyncBlockBuilder::new(async move {
      let d = inner.add_binding(&name, binding).await.into_napi()?;
      Ok(crate::disposable::Disposable::wrap(d))
    })
    .build(&env)
  }

  /// Playwright: `browserContext.exposeFunction(name, callback)` —
  /// `packages/playwright-core/src/client/browserContext.ts`.
  ///
  /// `exposeBinding` minus the `source` argument.
  #[napi(
    ts_args_type = "name: string, callback: Function",
    ts_return_type = "Promise<Disposable>"
  )]
  pub fn expose_function(
    &self,
    env: napi::Env,
    name: String,
    callback: napi::bindgen_prelude::Unknown<'_>,
  ) -> Result<napi::bindgen_prelude::AsyncBlock<crate::disposable::Disposable>> {
    let binding = crate::exposed::binding(env, callback, false)?;
    let inner = self.inner.clone();
    napi::bindgen_prelude::AsyncBlockBuilder::new(async move {
      let d = inner.add_binding(&name, binding).await.into_napi()?;
      Ok(crate::disposable::Disposable::wrap(d))
    })
    .build(&env)
  }

  // ── Lifecycle ──

  /// Playwright: `browserContext.browser(): Browser | null` —
  /// `packages/playwright-core/src/client/browserContext.ts`.
  /// Returns the parent browser, or `null` for a context not created
  /// from a `Browser`.
  #[napi(ts_return_type = "Browser | null")]
  pub fn browser(&self) -> Option<crate::identity::BrowserObject> {
    self.inner.browser().cloned().map(crate::identity::BrowserObject)
  }

  /// Playwright: `browserContext.isClosed(): boolean` —
  /// `packages/playwright-core/src/client/browserContext.ts`.
  #[napi]
  pub fn is_closed(&self) -> bool {
    self.inner.is_closed()
  }

  #[napi]
  pub async fn close(&self) -> Result<()> {
    self.inner.close().await.into_napi()
  }
}
