//! Network/WebSocket routing, exposed functions, and script/style/init-script injection on [`Page`].

use std::sync::Arc;

use crate::error::Result;

use super::Page;

impl Page {
  // ── Network Interception ────────────────────────────────────────────────

  /// Answer the requests to URLs `matcher` takes (a glob, a `Regex` or a
  /// predicate) with `handler`, which must not block: [`Self::route_async`]
  /// is for one that waits.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// page.route("**/api/user", |route| {
  ///   let _ = route.fulfill_json(&serde_json::json!({ "name": "Ada" }));
  /// })
  /// .times(1)
  /// .await?;
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// As [`Self::add_route`].
  #[track_caller]
  pub fn route(
    &self,
    matcher: impl Into<crate::url_matcher::UrlMatcher>,
    handler: impl Fn(crate::route::Route) + Send + Sync + 'static,
  ) -> crate::action::Action<'_, crate::options::RouteOptions, crate::disposable::Disposable> {
    let matcher = matcher.into();
    crate::action::Action::new(move |options: crate::options::RouteOptions| {
      Box::pin(self.add_route(matcher, Arc::new(handler), options.times))
    })
  }

  /// [`Self::route`] with an async `handler`, each request a task of its own.
  ///
  /// # Errors
  ///
  /// As [`Self::add_route`].
  #[track_caller]
  pub fn route_async<Fut: std::future::Future<Output = ()> + Send + 'static>(
    &self,
    matcher: impl Into<crate::url_matcher::UrlMatcher>,
    handler: impl Fn(crate::route::Route) -> Fut + Send + Sync + 'static,
  ) -> crate::action::Action<'_, crate::options::RouteOptions, crate::disposable::Disposable> {
    self.route(matcher, move |route| {
      tokio::spawn(handler(route));
    })
  }

  /// [`Self::route`] for a handler already shared, as a binding layer holds
  /// one. It must call exactly one of `fulfill()`, `continue_route()` or
  /// `abort()` on the [`crate::route::Route`] it is given.
  ///
  /// Returns a [`crate::disposable::Disposable`] whose `dispose()` reverses
  /// the registration (equivalent to calling [`Page::unroute`] with the same
  /// matcher). Mirrors Playwright `page.route(...)` which returns a
  /// `DisposableStub` (`client/page.ts:535`).
  ///
  /// # Errors
  ///
  /// Returns an error if the route interception cannot be set up.
  pub async fn add_route(
    &self,
    matcher: impl Into<crate::url_matcher::UrlMatcher>,
    handler: crate::route::RouteHandler,
    times: Option<u32>,
  ) -> Result<crate::disposable::Disposable> {
    let matcher = matcher.into();
    let block_private = self.navigation_policy().await.is_some_and(|p| p.block_private_networks);
    let net_guard = crate::http_client::NetGuard {
      policy: None,
      block_metadata: true,
      block_private,
    };
    let registration = crate::route::RegisteredRoute::new(matcher.clone(), handler, times)
      .with_client(self.http_client())
      .with_net_guard(Some(net_guard));
    let handler_id = registration.handler_id();
    self.shared.inner.route(registration).await?;
    let inner = self.shared.inner.clone();
    Ok(crate::disposable::Disposable::new(move || async move {
      inner
        .unroute(&matcher, crate::route::RouteScope::Page, Some(handler_id))
        .await
    }))
  }

  /// Mount an in-process `ferrimock`-backed [`crate::mock::MockRouter`] on this
  /// page (supporting fast sync matching, browser-level `url_filter`,
  /// `PatchUpstream` via `route.fetch()`, declarative WebSocket mocks when
  /// present, and optional [`crate::canaries::CanaryOverlay`]).
  ///
  /// Returns a [`crate::disposable::Disposable`] that unregisters the mock
  /// route, that for sockets included, when disposed.
  ///
  /// # Errors
  ///
  /// Returns an error if route interception cannot be installed on this page.
  #[cfg(feature = "mock")]
  pub async fn route_mock(&self, router: Arc<crate::mock::MockRouter>) -> Result<crate::disposable::Disposable> {
    let matcher = router
      .url_filter()
      .cloned()
      .unwrap_or_else(crate::url_matcher::UrlMatcher::any);
    let handler = Arc::clone(&router).into_route_handler();
    let http = self.add_route(matcher.clone(), handler, None).await?;
    if !router.has_ws_mocks() {
      return Ok(http);
    }
    match self.add_web_socket_route(matcher, router.into_ws_handler()).await {
      Ok(sockets) => Ok(crate::disposable::Disposable::new(move || async move {
        sockets.dispose().await?;
        http.dispose().await
      })),
      Err(error) => {
        let _ = http.dispose().await;
        Err(error)
      },
    }
  }

  /// Playwright: `page.routeFromHAR(har, options?)`. Answers the page's
  /// requests from a HAR file, plain or in a `.zip`, until the returned
  /// [`crate::disposable::Disposable`] is disposed of. With `update(true)` it
  /// records them into the file instead, which is written then or when the
  /// context closes.
  ///
  /// # Errors
  ///
  /// Returns an error if the HAR file cannot be read, the route cannot be
  /// installed, or a page to be recorded has no context.
  #[track_caller]
  pub fn route_from_har(
    &self,
    path: impl AsRef<std::path::Path>,
  ) -> crate::action::Action<'_, crate::har::RouteFromHarOptions, crate::disposable::Disposable> {
    let path = path.as_ref().to_path_buf();
    crate::action::Action::new(move |options: crate::har::RouteFromHarOptions| {
      Box::pin(async move {
        if options.update {
          // The context's registry and flush, narrowed to this page's
          // traffic by the guid every logged request is stamped with.
          let Some(context) = self.context() else {
            return Err(crate::error::FerriError::unsupported(
              "page.routeFromHAR({ update: true }) requires a page opened through a context",
            ));
          };
          let page = Some(self.shared.inner.page_guid());
          return Ok(context.register_har_update_recorder(&path, &options, page).await);
        }
        let handler = crate::har::route_handler_from_file(&path, options.not_found)?;
        let matcher = options.url.unwrap_or_else(crate::url_matcher::UrlMatcher::any);
        let registration = crate::route::RegisteredRoute::new(matcher.clone(), handler, None);
        let handler_id = registration.handler_id();
        self.shared.inner.route(registration).await?;
        let page = self.clone();
        Ok(crate::disposable::Disposable::new(move || async move {
          page.remove_route(&matcher, Some(handler_id)).await
        }))
      })
    })
  }

  /// Remove every route set for `matcher`. To remove one of several,
  /// dispose of what [`Self::route`] returned.
  ///
  /// # Errors
  ///
  /// As [`Self::remove_route`].
  pub async fn unroute(&self, matcher: impl Into<crate::url_matcher::UrlMatcher>) -> Result<()> {
    self.remove_route(&matcher.into(), None).await
  }

  /// Remove page-scoped routes registered for `matcher`. With a
  /// `handler_id` — [`crate::route::RegisteredRoute::handler_id`] of the
  /// registration to drop — only that one goes, which is what
  /// Playwright's `page.unroute(url, handler)` means; without one, every
  /// route sharing the matcher is removed.
  ///
  /// # Errors
  ///
  /// Returns an error if the route handlers cannot be removed.
  pub async fn remove_route(&self, matcher: &crate::url_matcher::UrlMatcher, handler_id: Option<usize>) -> Result<()> {
    self
      .shared
      .inner
      .unroute(matcher, crate::route::RouteScope::Page, handler_id)
      .await
  }

  /// Remove all route handlers registered via [`Page::route`].
  ///
  /// Mirrors Playwright's
  /// `page.unrouteAll({ behavior?: 'wait' | 'ignoreErrors' | 'default' })`.
  /// The `behavior` selects how to treat handlers still running when the
  /// call is made; ferridriver route handlers run synchronously inside the
  /// interception loop, so once the routes are cleared no detached handler
  /// task can still be in flight — every variant performs the same teardown
  /// (clear routes, disable interception).
  ///
  /// Context-scoped routes installed via `context.route` stay active,
  /// matching Playwright where `page.unrouteAll` only clears
  /// `page._routes`.
  ///
  /// # Errors
  ///
  /// Returns an error if the underlying interception teardown fails.
  #[track_caller]
  pub fn unroute_all(&self) -> crate::action::Action<'static, crate::options::UnrouteAllOptions, ()> {
    let page = self.clone();
    crate::action::Action::new(move |options: crate::options::UnrouteAllOptions| {
      Box::pin(async move {
        let behavior = options.behavior.unwrap_or_default();
        page
          .shared
          .inner
          .unroute_all(behavior, Some(crate::route::RouteScope::Page))
          .await
      })
    })
  }

  /// Playwright: `page.routeWebSocket(url, handler)`. A `WebSocket` of the page opens
  /// to a URL `matcher` takes goes to `handler`, which answers for the server
  /// or connects to it. The page waits for the handler before the socket opens.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// page
  ///   .route_web_socket("**/chat", |socket| async move {
  ///     let answers = socket.clone();
  ///     socket.on_message(move |_| {
  ///       let answers = answers.clone();
  ///       async move { answers.send("hello").await }
  ///     });
  ///   })
  ///   .await?;
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// As [`Self::add_web_socket_route`].
  pub async fn route_web_socket<Fut: std::future::Future<Output = ()> + Send + 'static>(
    &self,
    matcher: impl Into<crate::url_matcher::UrlMatcher>,
    handler: impl Fn(crate::web_socket_route::WebSocketRoute) -> Fut + Send + Sync + 'static,
  ) -> Result<crate::disposable::Disposable> {
    let handler = crate::web_socket_route::ws_handler(handler);
    self.add_web_socket_route(matcher, handler).await
  }

  /// [`Self::route_web_socket`] for a handler already shared, as a binding
  /// layer holds one.
  ///
  /// # Errors
  ///
  /// Returns an error if installing the page mock / binding fails.
  pub async fn add_web_socket_route(
    &self,
    matcher: impl Into<crate::url_matcher::UrlMatcher>,
    handler: crate::web_socket_route::WsHandler,
  ) -> Result<crate::disposable::Disposable> {
    use crate::web_socket_route::{WsRouteScope, remove_page_route};
    let page = self.backend_page_id();
    self
      .route_web_socket_scoped(matcher.into(), Arc::clone(&handler), WsRouteScope::Page)
      .await?;
    Ok(crate::disposable::Disposable::new(move || async move {
      remove_page_route(page, &handler, WsRouteScope::Page);
      Ok(())
    }))
  }

  /// `safeNonStallingEvaluateInAllFrames`: run `expression` in every
  /// frame's main world; a frame that cannot run it (it is navigating,
  /// or gone) is skipped.
  pub async fn evaluate_in_all_frames(&self, expression: &str) {
    let main = self.with_frame_cache(crate::frame_cache::FrameCache::main_frame_id);
    let ids: Vec<Arc<str>> = self.with_frame_cache(|c| c.live_ids().collect());
    let inner = &self.shared.inner;
    let runs = ids.iter().map(|id| {
      let is_main = main == *id;
      async move {
        let _ = if is_main {
          inner.evaluate(expression).await
        } else {
          inner.evaluate_in_frame(expression, id).await
        };
      }
    });
    if ids.is_empty() {
      let _ = inner.evaluate(expression).await;
    } else {
      futures::future::join_all(runs).await;
    }
  }

  /// Install a WebSocket route at the given scope. `Page` scope routes
  /// are matched before `Context` scope routes at socket creation
  /// (Playwright's page-dispatcher-before-context-dispatcher order);
  /// the context layer uses `Context` scope both for its immediate
  /// fan-out and when re-applying registered routes to a fresh page.
  pub(crate) async fn route_web_socket_scoped(
    &self,
    matcher: crate::url_matcher::UrlMatcher,
    handler: crate::web_socket_route::WsHandler,
    scope: crate::web_socket_route::WsRouteScope,
  ) -> Result<()> {
    use crate::web_socket_route as wsr;
    let router = wsr::router_for_page(self.backend_page_id(), self.shared.inner.clone());
    let first = router.add_route(matcher, handler, scope);
    if first {
      self
        .shared
        .inner
        .expose_binding(wsr::WS_BINDING_NAME, wsr::binding_callback(router))
        .await?;
      let source = crate::options::evaluation_script(wsr::mock_init_script(), None)?;
      self.shared.inner.add_init_script(&source).await?;
      // The documents already loaded get the mock too, as Playwright's
      // `WebSocketRouteDispatcher.install` does.
      self.evaluate_in_all_frames(&source).await;
    }
    Ok(())
  }

  /// Install an internal [`crate::navigation_policy::NavigationPolicy`] guard
  /// onto this page's WebSocket router so `ws://`/`wss://` connections obey the
  /// context's navigation policy before any user route or passthrough runs.
  ///
  /// When `pre_doc_only` is `true` (used for paused popups before resume), the
  /// binding is exposed via `expose_binding_pre_doc` and live-document
  /// evaluation is skipped to avoid deadlocking the paused target.
  pub(crate) async fn install_ws_navigation_policy(
    &self,
    policy: crate::navigation_policy::NavigationPolicy,
    pre_doc_only: bool,
  ) -> Result<()> {
    use crate::web_socket_route as wsr;
    let router = wsr::router_for_page(self.backend_page_id(), self.shared.inner.clone());
    let first = router.add_internal_policy(policy);
    if first {
      if pre_doc_only {
        self
          .shared
          .inner
          .expose_binding_pre_doc(wsr::WS_BINDING_NAME, wsr::binding_callback(router))
          .await?;
      } else {
        self
          .shared
          .inner
          .expose_binding(wsr::WS_BINDING_NAME, wsr::binding_callback(router))
          .await?;
      }
      let source = crate::options::evaluation_script(wsr::mock_init_script(), None)?;
      self.shared.inner.add_init_script(&source).await?;
      if !pre_doc_only {
        self.evaluate_in_all_frames(&source).await;
      }
    }
    Ok(())
  }

  /// Install internal context-boundary routes (`navigation_policy` HTTP + WS,
  /// `action_gate`, `web_bot_auth` using the context-cached signer, and
  /// `scoped_secrets` header bindings + tracker scrubbing) on this page.
  ///
  /// Idempotent via `shared().internal_routes_installed` so calling both
  /// [`Self::apply_context_options`] and `install_context_internal_routes`
  /// never registers duplicate handlers.
  pub(crate) async fn install_internal_routes_from_options(
    &self,
    opts: &crate::options::BrowserContextOptions,
    pre_doc_only: bool,
  ) -> Result<()> {
    use std::sync::atomic::Ordering;

    if opts.scoped_secrets.is_some() {
      self
        .shared
        .inner
        .shared()
        .set_scoped_secrets(opts.scoped_secrets.clone());
    }

    let has_secret_headers = opts
      .scoped_secrets
      .as_ref()
      .is_some_and(|s| !s.header_bindings().is_empty());
    let has_any_route = opts.navigation_policy.is_some()
      || opts.action_gate.is_some()
      || opts.web_bot_auth.is_some()
      || has_secret_headers;
    if !has_any_route {
      return Ok(());
    }

    if self
      .shared
      .inner
      .shared()
      .internal_routes_installed
      .swap(true, Ordering::AcqRel)
    {
      return Ok(());
    }

    let install_res: Result<()> = async {
      if let Some(policy) = opts.navigation_policy.as_ref() {
        let [guard, egress] = crate::navigation_policy::build_navigation_policy_routes(policy.clone());
        self.shared.inner.route(guard).await?;
        self.shared.inner.route(egress).await?;
        self.install_ws_navigation_policy(policy.clone(), pre_doc_only).await?;
      }
      if let Some(gate) = opts.action_gate.as_ref() {
        let route = crate::action_gate::build_action_gate_route(Arc::clone(gate));
        self.shared.inner.route(route).await?;
      }
      if let Some(wba_cfg) = opts.web_bot_auth.as_deref() {
        let signer = if let Some(ctx) = self.shared.context_ref.as_ref() {
          let composite = ctx.key.to_composite();
          let state = ctx.state.read().await;
          state.get_or_build_web_bot_auth_signer(&composite, wba_cfg)?
        } else {
          Arc::new(crate::web_bot_auth::WebBotAuthSigner::from_config(wba_cfg)?)
        };
        let route = crate::web_bot_auth::build_web_bot_auth_route(signer);
        self.shared.inner.route(route).await?;
      }
      if let Some(store) = opts.scoped_secrets.as_ref()
        && let Some(route) = crate::secret_fill::build_secret_headers_route(Arc::clone(store))
      {
        self.shared.inner.route(route).await?;
      }
      Ok(())
    }
    .await;

    if install_res.is_err() {
      self
        .shared
        .inner
        .shared()
        .internal_routes_installed
        .store(false, Ordering::Release);
    }
    install_res
  }

  // ── Exposed Functions ───────────────────────────────────────────────────

  /// Playwright: `page.exposeFunction(name, callback)`. The page calls
  /// `window[name]` with the arguments `function` takes, as a tuple, and
  /// gets a promise of what it answers, until the returned
  /// [`crate::disposable::Disposable`] is disposed of.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// page
  ///   .expose_function("add", |(a, b): (f64, f64)| async move { Ok::<_, std::convert::Infallible>(a + b) })
  ///   .await?;
  /// // in the page: await window.add(20, 22)
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// Returns an error if the function cannot be exposed to the page.
  pub async fn expose_function<A, R, E, Fut>(
    &self,
    name: impl AsRef<str>,
    function: impl Fn(A) -> Fut + Send + Sync + 'static,
  ) -> Result<crate::disposable::Disposable>
  where
    A: serde::de::DeserializeOwned,
    R: serde::Serialize,
    E: std::fmt::Display,
    Fut: std::future::Future<Output = std::result::Result<R, E>> + Send + 'static,
  {
    let name = name.as_ref();
    self.expose_callback(name, crate::events::exposed(function)).await
  }

  /// [`Self::expose_function`] for a callback that takes its arguments as
  /// JSON, as a binding layer has them.
  ///
  /// # Errors
  ///
  /// Returns an error if the function cannot be exposed to the page.
  pub async fn expose_callback(
    &self,
    name: &str,
    func: crate::events::ExposedFn,
  ) -> Result<crate::disposable::Disposable> {
    self.shared.inner.expose_function(name, func).await?;
    Ok(self.exposed(name))
  }

  /// Playwright: `page.exposeBinding(name, callback)`.
  /// [`Self::expose_function`] with a callback that is also told where the
  /// call came from.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// page
  ///   .expose_binding("save", |source, (name,): (String,)| async move {
  ///     let from = source.live_frame().map(|frame| frame.url());
  ///     Ok::<_, std::convert::Infallible>(format!("{name} from {from:?}"))
  ///   })
  ///   .await?;
  /// // in the page: await window.save("Ada")
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// As [`Self::add_binding`].
  pub async fn expose_binding<A, R, E, Fut>(
    &self,
    name: impl AsRef<str>,
    binding: impl Fn(crate::events::BindingSource, A) -> Fut + Send + Sync + 'static,
  ) -> Result<crate::disposable::Disposable>
  where
    A: serde::de::DeserializeOwned,
    R: serde::Serialize,
    E: std::fmt::Display,
    Fut: std::future::Future<Output = std::result::Result<R, E>> + Send + 'static,
  {
    let name = name.as_ref();
    let binding = crate::events::exposed_binding(binding);
    self.add_binding(name, binding).await
  }

  /// [`Self::expose_binding`] for a callback already shared that takes its
  /// arguments as JSON, as a binding layer holds one.
  ///
  /// # Errors
  ///
  /// Returns an error if the binding cannot be installed on the page.
  pub async fn add_binding(
    &self,
    name: &str,
    binding: crate::events::ExposedBinding,
  ) -> Result<crate::disposable::Disposable> {
    self.shared.inner.expose_binding(name, binding).await?;
    Ok(self.exposed(name))
  }

  fn exposed(&self, name: &str) -> crate::disposable::Disposable {
    let (page, name) = (self.clone(), name.to_owned());
    crate::disposable::Disposable::new(move || async move { page.remove_exposed_function(&name).await })
  }

  /// Remove a previously exposed function.
  ///
  /// # Errors
  ///
  /// Returns an error if the function cannot be removed.
  pub async fn remove_exposed_function(&self, name: impl AsRef<str>) -> Result<()> {
    let name = name.as_ref();
    self.shared.inner.remove_exposed_function(name).await
  }

  // ── Script / Style injection ────────────────────────────────────────────

  /// Playwright: `page.addScriptTag(options?: { content?, path?, type?,
  /// url? }): Promise<ElementHandle>`. See
  /// [`crate::frame::Frame::add_script_tag`], which this is for the main
  /// frame.
  ///
  /// # Errors
  ///
  /// Returns an error if none of `url`, `path` and `content` is given,
  /// `path` cannot be read, or the script fails to load.
  #[track_caller]
  pub fn add_script_tag(
    &self,
  ) -> crate::action::Action<'static, crate::options::AddScriptTagOptions, crate::element_handle::ElementHandle> {
    self.main_frame().add_script_tag()
  }

  /// Playwright: `page.addStyleTag(options?: { content?, path?, url? }):
  /// Promise<ElementHandle>`. See [`crate::frame::Frame::add_style_tag`],
  /// which this is for the main frame.
  ///
  /// # Errors
  ///
  /// Returns an error if none of `url`, `path` and `content` is given,
  /// `path` cannot be read, or the stylesheet fails to load.
  #[track_caller]
  pub fn add_style_tag(
    &self,
  ) -> crate::action::Action<'static, crate::options::AddStyleTagOptions, crate::element_handle::ElementHandle> {
    self.main_frame().add_style_tag()
  }

  // ── Init Scripts ────────────────────────────────────────────────────────

  /// Register a script to run before any page JS on every navigation.
  /// Mirrors Playwright's `page.addInitScript(script, arg)` from
  /// `/tmp/playwright/packages/playwright-core/src/client/page.ts:520`.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// page.add_init_script("window.beta = true").await?;
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// Accepts the full Playwright argument shape: a JS function body
  /// (pre-serialised via `fn.toString()` at the binding layer), a verbatim
  /// source string, a `{ path }`, or a `{ content }`. The optional `arg`
  /// is JSON-stringified and composed into a `(body)(arg)` wrapper for
  /// the `Function` variant; passing `arg` alongside any non-function
  /// variant is a Playwright-parity error (see [`crate::options::evaluation_script`]).
  ///
  /// Returns a [`crate::disposable::Disposable`] whose `dispose()` removes the
  /// injected script (equivalent to [`Page::remove_init_script`] with the
  /// generated identifier). Mirrors Playwright `page.addInitScript(...)` which
  /// returns a `Disposable` (`client/page.ts:532`).
  ///
  /// # Errors
  ///
  /// Returns an error if `evaluation_script` lowering fails (bad path, bad
  /// arg combination, JSON serialisation) or the backend injection fails.
  #[track_caller]
  pub fn add_init_script(
    &self,
    script: impl Into<crate::options::InitScriptSource>,
  ) -> crate::action::Action<'static, crate::options::AddInitScriptOptions, crate::disposable::Disposable> {
    let (page, script) = (self.clone(), script.into());
    crate::action::Action::new(move |options: crate::options::AddInitScriptOptions| {
      Box::pin(async move {
        let source = crate::options::evaluation_script(script, options.arg.as_ref())?;
        let identifier = page.shared.inner.add_init_script(&source).await?;
        Ok(crate::disposable::Disposable::new(move || async move {
          page.remove_init_script(&identifier).await
        }))
      })
    })
  }

  /// Playwright: `page.addInitScript(script, arg, { exposeFunctions: true })`.
  /// Each function in `arg` stays callable from every document the
  /// script runs in, until the returned disposable removes the script.
  ///
  /// # Errors
  ///
  /// Returns an error unless `script` is a function, if `arg` holds a
  /// handle, or if the backend injection fails.
  pub async fn add_init_script_exposing_functions(
    &self,
    script: crate::options::InitScriptSource,
    arg: crate::protocol::SerializedArgument,
  ) -> Result<crate::disposable::Disposable> {
    let source = crate::options::evaluation_script_exposing(script, &arg.value)?;
    for function in &arg.functions {
      self
        .shared
        .inner
        .expose_callback(&function.name, Arc::clone(&function.binding))
        .await?;
    }
    let identifier = self.shared.inner.add_init_script(&source).await?;
    let inner = self.shared.inner.clone();
    let names: Vec<String> = arg.functions.into_iter().map(|f| f.name).collect();
    Ok(crate::disposable::Disposable::new(move || async move {
      for name in &names {
        inner.remove_callback(name);
      }
      inner.remove_init_script(&identifier).await
    }))
  }

  /// Remove a previously injected init script by identifier.
  ///
  /// # Errors
  ///
  /// Returns an error if the init script cannot be removed.
  pub async fn remove_init_script(&self, identifier: &str) -> Result<()> {
    self.shared.inner.remove_init_script(identifier).await
  }
}
