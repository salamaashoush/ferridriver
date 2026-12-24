//! Context-level events, cookies, routes, emulation, and storage APIs.

use std::sync::Arc;

use crate::error::Result;
use crate::page::Page;

use super::{BrowserContext, bind_source};

crate::events::expect_events!(BrowserContext, ContextEvent {
  /// [`Self::expect_event`] for the page `action` opens in the context.
  expect_page: Page => Page;
  /// [`Self::expect_event`] for the download `action` starts.
  expect_download: Download => crate::download::Download;
  /// [`Self::expect_event`] for the dialog `action` opens, which stays open
  /// until it is accepted or dismissed.
  expect_dialog: Dialog => crate::dialog::Dialog;
  /// [`Self::expect_event`] for what `action` has a page log.
  expect_console: Console => crate::console_message::ConsoleMessage;
  /// [`Self::expect_event`] for the request `action` makes.
  expect_request: Request => crate::network::Request;
  /// [`Self::expect_event`] for the response to what `action` requests.
  expect_response: Response => crate::network::Response;
  /// [`Self::expect_event`] for the service worker `action` registers.
  expect_service_worker: ServiceWorker => crate::worker::Worker;
  /// [`Self::expect_event`] for the error `action` has a page throw.
  expect_web_error: WebError => crate::web_error::WebError;
});

impl BrowserContext {
  // ── Context-level events ────────────────────────────────────────────────

  /// Have the browser report the downloads of the pages open now, which it
  /// does only once told. A page opened later is told as it is opened.
  fn lazy_enable_for_event(&self, event_name: &str) {
    if event_name != "download" {
      return;
    }
    let pages = self
      .page_registry()
      .map_or_default(|pages| pages.open(&self.key.to_composite()));
    self.events.spawn(async move {
      for page in pages {
        let _ = page.enable_download_behavior().await;
      }
    });
  }

  /// Call `listener` with what each `event` of the context brings. Returns
  /// an id for [`Self::off`].
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// context.on(event::Page, |page| println!("opened {}", page.url()));
  /// # Ok(())
  /// # }
  /// ```
  pub fn on<K: crate::event::EventKey<crate::events::ContextEvent>>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.lazy_enable_for_event(event.name());
    self.events.on(event, listener)
  }

  /// [`Self::on`] with an async `listener`, each call a task of its own.
  pub fn on_async<
    K: crate::event::EventKey<crate::events::ContextEvent>,
    Fut: std::future::Future<Output = ()> + Send + 'static,
  >(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> Fut + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.lazy_enable_for_event(event.name());
    self.events.on_async(event, listener)
  }

  /// [`Self::on`], for the next `event` alone.
  pub fn once<K: crate::event::EventKey<crate::events::ContextEvent>>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.lazy_enable_for_event(event.name());
    self.events.once(event, listener)
  }

  /// Remove a listener.
  pub fn off(&self, id: crate::events::ListenerId) {
    self.events.off(id);
  }

  /// Node's `prependListener`: [`Self::on`], ahead of every listener already
  /// attached to the same event.
  pub fn prepend_listener<K: crate::event::EventKey<crate::events::ContextEvent>>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.lazy_enable_for_event(event.name());
    self.events.prepend(event, listener)
  }

  /// Node's `prependOnceListener`.
  pub fn prepend_once_listener<K: crate::event::EventKey<crate::events::ContextEvent>>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.lazy_enable_for_event(event.name());
    self.events.prepend_once(event, listener)
  }

  /// Remove every context-level listener.
  pub fn remove_all_listeners(&self) {
    self.events.remove_all_listeners();
  }

  /// Remove every context-level listener for `event_name`.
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

  /// Wait for the next `event` of the context, for its default timeout unless
  /// told otherwise. Listens from this call, so what the caller triggers before
  /// awaiting is not missed.
  pub fn wait_for_event<K: crate::event::EventKey<crate::events::ContextEvent>>(
    &self,
    event: K,
  ) -> crate::events::EventWait<crate::events::ContextEvent, K::Payload> {
    self.lazy_enable_for_event(event.name());
    self.events.wait_for_event(event, self.default_timeout())
  }

  // ── Context-level APIs (apply to all pages) ────────────────────────────

  /// Add an init script to all pages in this context (current + future).
  /// Mirrors Playwright's `browserContext.addInitScript(script, arg)` from
  /// `/tmp/playwright/packages/playwright-core/src/client/browserContext.ts:356`.
  /// See [`crate::page::Page::add_init_script`] for argument semantics.
  ///
  /// Returns a [`crate::disposable::Disposable`] whose `dispose()` removes the
  /// injected script from every page it was added to. Mirrors Playwright
  /// `browserContext.addInitScript(...)` which returns a `DisposableObject`
  /// (`client/browserContext.ts:361`).
  ///
  /// # Errors
  ///
  /// Returns an error if `evaluation_script` lowering fails, the context
  /// does not exist, or script injection fails on any page.
  #[track_caller]
  pub fn add_init_script(
    &self,
    script: impl Into<crate::options::InitScriptSource>,
  ) -> crate::action::Action<'static, crate::options::AddInitScriptOptions, crate::disposable::Disposable> {
    let (context, script) = (self.clone(), script.into());
    crate::action::Action::new(move |options: crate::options::AddInitScriptOptions| {
      Box::pin(async move {
        let source = crate::options::evaluation_script(script, options.arg.as_ref())?;
        let added = context.add_init_script_source(source);
        context.traced("addInitScript", serde_json::json!({}), added).await
      })
    })
  }

  /// Playwright: `browserContext.addInitScript(script, arg, {
  /// exposeFunctions: true })`. Each function in `arg` stays callable
  /// from every page of the context, popups included, until the returned
  /// disposable removes the script.
  ///
  /// # Errors
  ///
  /// Returns an error unless `script` is a function, if `arg` holds a
  /// handle, or if injection fails on any page.
  pub async fn add_init_script_exposing_functions(
    &self,
    script: crate::options::InitScriptSource,
    arg: crate::protocol::SerializedArgument,
  ) -> Result<crate::disposable::Disposable> {
    let source = crate::options::evaluation_script_exposing(script, &arg.value)?;
    let composite = self.key.to_composite();
    {
      let callbacks = Arc::clone(&self.state.read().await.context_callbacks);
      let mut guard = callbacks.write().await;
      let entry = guard.entry(composite.clone()).or_default();
      for function in &arg.functions {
        entry.insert(function.name.clone(), Arc::clone(&function.binding));
      }
    }
    let pages = {
      let state = self.state.read().await;
      state.context(&self.name).map_or_default(|c| c.pages.clone())
    };
    for page in &pages {
      for function in &arg.functions {
        page
          .expose_context_callback(
            &function.name,
            bind_source(Arc::clone(&function.binding), composite.clone()),
          )
          .await?;
      }
    }
    let script = self
      .traced(
        "addInitScript",
        serde_json::json!({}),
        self.add_init_script_source(source),
      )
      .await?;
    let this = self.clone();
    let names: Vec<String> = arg.functions.into_iter().map(|f| f.name).collect();
    Ok(crate::disposable::Disposable::new(move || async move {
      {
        let callbacks = Arc::clone(&this.state.read().await.context_callbacks);
        let mut guard = callbacks.write().await;
        if let Some(map) = guard.get_mut(&this.key.to_composite()) {
          for name in &names {
            map.remove(name);
          }
        }
      }
      let pages = {
        let state = this.state.read().await;
        state.context(&this.name).map_or_default(|c| c.pages.clone())
      };
      for page in &pages {
        for name in &names {
          page.remove_callback(name);
        }
      }
      script.dispose().await
    }))
  }

  /// Register a lowered init-script source on this context: applied to
  /// every open page now, recorded in the per-context registry so
  /// [`Self::new_page`] applies it to future pages too (Playwright
  /// context init scripts are current + future).
  pub(crate) async fn add_init_script_source(&self, source: String) -> Result<crate::disposable::Disposable> {
    let composite = self.key.to_composite();
    let (registry, registry_id) = {
      let state = self.state.read().await;
      let id = state
        .context_init_script_counter
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
      (Arc::clone(&state.context_init_scripts), id)
    };
    let installed = Arc::new(std::sync::Mutex::new(Vec::new()));
    registry
      .write()
      .await
      .entry(composite.clone())
      .or_default()
      .push(crate::state::ContextInitScript {
        id: registry_id,
        source: source.clone(),
        installed: Arc::clone(&installed),
      });

    let inner_pages = {
      let state = self.state.read().await;
      state.context(&self.name).map_or_default(|c| c.pages.clone())
    };
    for page in inner_pages {
      let id = page.add_context_init_script(registry_id, &source).await?;
      installed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((page, id));
    }
    Ok(crate::disposable::Disposable::new(move || async move {
      {
        let mut guard = registry.write().await;
        if let Some(entries) = guard.get_mut(&composite) {
          entries.retain(|entry| entry.id != registry_id);
        }
      }
      let undo = std::mem::take(&mut *installed.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
      for (page, id) in undo {
        if !page.is_closed() {
          page.remove_init_script(&id).await?;
        }
      }
      Ok(())
    }))
  }

  /// Undo what callers registered on the context through each
  /// registration's own removal path, while its pages are still open to
  /// be told. Dropping the registries and closing the pages is not
  /// enough where the browser holds a registration for the context
  /// rather than the page: a Firefox preload script outlives every page
  /// it ran in.
  ///
  /// Options a context can only be created with (locale, user agent and
  /// the like) have no removal path and are not undone here; a backend
  /// that scopes one to its context keeps it until the next options set
  /// that field.
  pub(crate) async fn release_registrations(&self) -> Result<()> {
    let composite = self.key.to_composite();
    // Only what was registered is undone: a backend that cannot route at
    // all refuses to unroute too, and has no route to remove.
    let routed = {
      let registry = self.state.read().await.context_routes_handle();
      let guard = registry.read().await;
      guard.contains_key(&composite)
    };
    if routed {
      self.unroute_all().await?;
    }

    let bindings: Vec<String> = {
      let registry = self.state.read().await.context_bindings_handle();
      let guard = registry.read().await;
      guard
        .get(&composite)
        .map_or_default(|names| names.keys().cloned().collect())
    };
    for name in bindings {
      self.remove_exposed_binding(&name).await?;
    }

    let scripts = {
      let registry = Arc::clone(&self.state.read().await.context_init_scripts);
      registry.write().await.remove(&composite).unwrap_or_default()
    };
    for script in scripts {
      let installed = std::mem::take(
        &mut *script
          .installed
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner),
      );
      for (page, id) in installed {
        if !page.is_closed() {
          page.remove_init_script(&id).await?;
        }
      }
    }

    let options = self.state.read().await.get_context_options(&composite);
    if let Some(options) = options {
      if options.geolocation.is_some() {
        self.clear_geolocation().await?;
      }
      if options.offline == Some(true) {
        self.set_offline(false).await?;
      }
      if options.network_conditions.is_some_and(|c| c.is_throttled()) {
        self.clear_network_conditions().await?;
      }
      if options.cpu_throttling_rate.is_some_and(|r| r > 1.0) {
        self.clear_cpu_throttling().await?;
      }
      if options.extra_http_headers.is_some_and(|headers| !headers.is_empty()) {
        self
          .set_extra_http_headers(std::iter::empty::<(String, String)>())
          .await?;
      }
      if options.http_credentials.is_some() {
        self.clear_http_credentials().await?;
      }
    }
    Ok(())
  }

  /// Install every registered context-level init script onto a fresh
  /// page.
  pub(super) async fn apply_context_init_scripts(&self, page: &Page) -> Result<()> {
    let scripts: Vec<_> = {
      let registry = Arc::clone(&self.state.read().await.context_init_scripts);
      let guard = registry.read().await;
      guard.get(&self.key.to_composite()).map_or_default(|entries| {
        entries
          .iter()
          .map(|e| (e.id, e.source.clone(), Arc::clone(&e.installed)))
          .collect()
      })
    };
    for (key, source, installed) in scripts {
      let id = page.inner().add_context_init_script(key, &source).await?;
      installed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((page.inner().clone(), id));
    }
    Ok(())
  }

  /// Playwright: `browserContext.setGeolocation(geolocation)`: where the pages
  /// open now and the ones opened later are. `(latitude, longitude)` does.
  ///
  /// # Errors
  ///
  /// Returns an error if the browser refuses the change for any page.
  pub async fn set_geolocation(&self, geolocation: impl Into<crate::options::Geolocation>) -> Result<()> {
    self.change_geolocation(Some(geolocation.into())).await
  }

  /// Playwright: `browserContext.setGeolocation(null)`, the end of
  /// [`Self::set_geolocation`].
  ///
  /// # Errors
  ///
  /// As [`Self::set_geolocation`].
  pub async fn clear_geolocation(&self) -> Result<()> {
    self.change_geolocation(None).await
  }

  async fn change_geolocation(&self, geolocation: Option<crate::options::Geolocation>) -> Result<()> {
    self
      .traced(
        "setGeolocation",
        serde_json::json!({ "geolocation": geolocation.is_some() }),
        self.set_geolocation_untraced(geolocation),
      )
      .await
  }

  async fn set_geolocation_untraced(&self, geolocation: Option<crate::options::Geolocation>) -> Result<()> {
    let composite = self.key.to_composite();
    {
      let state = self.state.read().await;
      let mut opts = state.get_context_options(&composite).unwrap_or_default();
      opts.geolocation = geolocation;
      state.set_context_options(&composite, opts);
    }
    for page in self.discover_pages().await? {
      page.inner().set_geolocation(geolocation).await?;
    }
    Ok(())
  }

  /// Playwright: `browserContext.setExtraHTTPHeaders(headers)`.
  ///
  /// # Errors
  ///
  /// Returns an error if re-application fails on any page.
  pub async fn set_extra_http_headers(
    &self,
    headers: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
  ) -> Result<()> {
    let headers = headers.into_iter().map(|(name, value)| (name.into(), value.into()));
    let headers: rustc_hash::FxHashMap<String, String> = headers.collect();
    let names: Vec<&String> = headers.keys().collect();
    let params = serde_json::json!({ "headers": names });
    self
      .traced(
        "setExtraHTTPHeaders",
        params,
        self.mutate_options(|o| o.extra_http_headers = Some(headers)),
      )
      .await
  }

  /// Playwright: `browserContext.setUserAgent(userAgent: string)`
  /// (`packages/playwright-core/src/client/browserContext.ts`), for the
  /// pages open now and the ones opened later.
  ///
  /// # Errors
  ///
  /// Returns an error if re-application fails on any page.
  pub async fn set_user_agent(&self, user_agent: impl AsRef<str>) -> Result<()> {
    self.set_user_agent_named(user_agent.as_ref()).await
  }

  async fn set_user_agent_named(&self, user_agent: &str) -> Result<()> {
    let agent = user_agent.to_string();
    self
      .traced(
        "setUserAgent",
        serde_json::json!({ "userAgent": user_agent }),
        self.mutate_options(|o| o.user_agent = Some(agent)),
      )
      .await
  }

  /// Playwright: `browserContext.setOffline(offline)`.
  ///
  /// # Errors
  ///
  /// Returns an error if re-application fails on any page.
  pub async fn set_offline(&self, offline: bool) -> Result<()> {
    self
      .traced(
        "setOffline",
        serde_json::json!({ "offline": offline }),
        self.mutate_options(|o| o.offline = Some(offline)),
      )
      .await
  }

  /// Throttles the network of every page in the context, open and
  /// future: `NetworkConditions::SLOW_4G`. Not in Playwright. Chromium only.
  ///
  /// # Errors
  ///
  /// Invalid numbers, a backend that cannot throttle, or a failure
  /// applying the conditions to an open page.
  pub async fn set_network_conditions(&self, conditions: crate::options::NetworkConditions) -> Result<()> {
    conditions.validate()?;
    let params = serde_json::json!({
      "latency": conditions.latency,
      "downloadThroughput": conditions.download_throughput,
      "uploadThroughput": conditions.upload_throughput,
    });
    self
      .traced(
        "setNetworkConditions",
        params,
        self.mutate_options(|o| o.network_conditions = Some(conditions)),
      )
      .await
  }

  /// Lifts [`Self::set_network_conditions`].
  ///
  /// # Errors
  ///
  /// As [`Self::set_network_conditions`].
  pub async fn clear_network_conditions(&self) -> Result<()> {
    self
      .set_network_conditions(crate::options::NetworkConditions::NONE)
      .await
  }

  /// Slows every page's CPU by `rate`: `4.0` is four times slower. Not in
  /// Playwright. Chromium only.
  ///
  /// # Errors
  ///
  /// A rate below 1, a backend that cannot throttle, or a failure
  /// applying it to an open page.
  pub async fn set_cpu_throttling(&self, rate: f64) -> Result<()> {
    if !(rate.is_finite() && rate >= 1.0) {
      return Err(crate::error::FerriError::invalid_argument(
        "rate",
        format!("must be a number of at least 1 (1 is no slowdown), got {rate}"),
      ));
    }
    self
      .traced(
        "setCPUThrottling",
        serde_json::json!({ "rate": rate }),
        self.mutate_options(|o| o.cpu_throttling_rate = Some(rate)),
      )
      .await
  }

  /// Lifts [`Self::set_cpu_throttling`].
  ///
  /// # Errors
  ///
  /// As [`Self::set_cpu_throttling`].
  pub async fn clear_cpu_throttling(&self) -> Result<()> {
    self.set_cpu_throttling(1.0).await
  }

  /// Playwright: `browserContext.setHTTPCredentials(httpCredentials:
  /// HttpCredentials | HttpCredentials[])`
  /// (`packages/playwright-core/src/client/browserContext.ts`), for the pages
  /// open now and the ones opened later. A challenge is answered with the
  /// first entry bound to no origin or to the request's.
  ///
  /// # Errors
  ///
  /// Returns an error if any open page's backend rejects the change
  /// (e.g. a backend that does not support auth-challenge interception).
  pub async fn set_http_credentials(&self, credentials: impl Into<Vec<crate::options::HttpCredentials>>) -> Result<()> {
    self.change_http_credentials(Some(credentials.into())).await
  }

  /// Playwright: `browserContext.setHTTPCredentials(null)`. The browser asks
  /// its user about a challenge from then on.
  ///
  /// # Errors
  ///
  /// As [`Self::set_http_credentials`].
  pub async fn clear_http_credentials(&self) -> Result<()> {
    self.change_http_credentials(None).await
  }

  async fn change_http_credentials(&self, credentials: Option<Vec<crate::options::HttpCredentials>>) -> Result<()> {
    self
      .traced(
        "setHTTPCredentials",
        serde_json::json!({ "httpCredentials": credentials.is_some() }),
        self.set_http_credentials_untraced(credentials),
      )
      .await
  }

  // The bag alone cannot say that there are none any more: a page applies
  // the fields that are set. Each open page is told itself.
  async fn set_http_credentials_untraced(
    &self,
    credentials: Option<Vec<crate::options::HttpCredentials>>,
  ) -> Result<()> {
    // An empty list is no credentials, as in Playwright's
    // `toHttpCredentialsProtocol`.
    let credentials = credentials.filter(|list| !list.is_empty());
    let composite = self.key.to_composite();
    {
      let state = self.state.read().await;
      if credentials.is_some() {
        state
          .http_authenticated
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .insert(composite.clone());
      }
      let mut opts = state.get_context_options(&composite).unwrap_or_default();
      opts.http_credentials.clone_from(&credentials);
      state.set_context_options(&composite, opts);
    }
    let pages = self.discover_pages().await?;
    for page in pages {
      page.set_http_credentials(credentials.clone()).await?;
    }
    Ok(())
  }

  /// Answer the requests to URLs `matcher` takes (a glob, a `Regex` or a
  /// predicate) with `handler`, which must not block: [`Self::route_async`]
  /// is for one that waits.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// context.route("**/api/user", |route| {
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

  /// Register a route handler for all pages in this context — current
  /// AND future (the registration lives in the per-context registry and
  /// is re-applied by [`Self::new_page`], matching Playwright's
  /// context-scoped `_routes` list). The `times` budget is shared
  /// context-wide: requests from any page of the context consume the
  /// same counter.
  ///
  /// Returns a [`crate::disposable::Disposable`] whose `dispose()` removes the
  /// handler from the registry and every page (equivalent to
  /// [`Self::unroute`]). Mirrors Playwright `browserContext.route(...)`
  /// which returns a `DisposableStub` (`client/browserContext.ts:377`).
  ///
  /// # Errors
  ///
  /// Returns an error if the context does not exist or route registration fails.
  pub async fn add_route(
    &self,
    matcher: impl Into<crate::url_matcher::UrlMatcher>,
    handler: crate::route::RouteHandler,
    times: Option<u32>,
  ) -> Result<crate::disposable::Disposable> {
    let matcher = matcher.into();
    let params = serde_json::json!({ "url": matcher.describe() });
    self
      .traced("route", params, async {
        let block_private = self.navigation_policy().await.is_some_and(|p| p.block_private_networks);
        let net_guard = crate::http_client::NetGuard {
          policy: None,
          block_metadata: true,
          block_private,
        };
        let registration = crate::route::RegisteredRoute::context_scoped(matcher.clone(), handler, times)
          .with_client(Some(self.http_client()))
          .with_net_guard(Some(net_guard));
        let handler_id = registration.handler_id();
        Box::pin(self.install_context_route(registration)).await?;
        let ctx = self.clone();
        Ok(crate::disposable::Disposable::new(move || async move {
          ctx.remove_route(&matcher, Some(handler_id)).await
        }))
      })
      .await
  }

  /// Mount an in-process `ferrimock`-backed [`crate::mock::MockRouter`] across
  /// every page (current and future) in this context (supporting fast sync
  /// matching, browser-level `url_filter`, `PatchUpstream` via `route.fetch()`,
  /// declarative WebSocket mocks when present, and optional
  /// [`crate::canaries::CanaryOverlay`]).
  ///
  /// Returns a [`crate::disposable::Disposable`] that unregisters the mock
  /// route, that for sockets included, when disposed.
  ///
  /// # Errors
  ///
  /// Returns an error if route interception cannot be installed on the context.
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

  /// Register a context-scoped route: push into the per-context registry
  /// and fan a clone (sharing the `times` budget) onto every open page.
  async fn install_context_route(&self, registration: crate::route::RegisteredRoute) -> Result<()> {
    {
      let registry = self.state.read().await.context_routes_handle();
      let mut guard = registry.write().await;
      guard
        .entry(self.key.to_composite())
        .or_default()
        .push(registration.clone());
    }
    // A context with no pages yet isn't registered in state (it
    // materialises on first `new_page`) — the registry entry above is
    // all that's needed; `new_page` re-applies it. Same tolerance as
    // `expose_binding` / `route_web_socket`.
    let inner_pages = {
      let state = self.state.read().await;
      state.context(&self.name).map_or_default(|c| c.pages.clone())
    };
    for page in inner_pages {
      page.route(registration.clone()).await?;
    }
    Ok(())
  }

  /// Install every registered context-level route onto a fresh page.
  /// Clones share the registry entry's `times` budget; entries whose
  /// budget is already exhausted are pruned instead of copied.
  pub(super) async fn apply_context_routes(&self, page: &Page) -> Result<()> {
    let routes = {
      let registry = self.state.read().await.context_routes_handle();
      let mut guard = registry.write().await;
      match guard.get_mut(&self.key.to_composite()) {
        Some(entries) => {
          entries.retain(crate::route::RegisteredRoute::live);
          entries.clone()
        },
        None => return Ok(()),
      }
    };
    for registration in routes {
      page.inner().route(registration).await?;
    }
    Ok(())
  }

  /// Playwright: `browserContext.routeWebSocket(url, handler)`. A `WebSocket` any page of the context opens
  /// to a URL `matcher` takes goes to `handler`, which answers for the server
  /// or connects to it. The page waits for the handler before the socket opens.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// context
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
  /// It holds for the pages open now and the ones opened later. A route of
  /// the page itself comes first.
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
  /// Returns an error if the context does not exist or installing the page
  /// mock / binding fails on any page.
  pub async fn add_web_socket_route(
    &self,
    matcher: impl Into<crate::url_matcher::UrlMatcher>,
    handler: crate::web_socket_route::WsHandler,
  ) -> Result<crate::disposable::Disposable> {
    let matcher = matcher.into();
    {
      let registry = self.state.read().await.context_ws_routes_handle();
      let mut guard = registry.write().await;
      guard
        .entry(self.key.to_composite())
        .or_default()
        .push((matcher.clone(), Arc::clone(&handler)));
    }
    // A context with no pages yet isn't registered in state (it
    // materialises on first `new_page`) — the registry entry above is
    // all that's needed; `new_page` re-applies it. Same tolerance as
    // `expose_binding`.
    let inner_pages = {
      let state = self.state.read().await;
      state.context(&self.name).map_or_default(|c| c.pages.clone())
    };
    for inner in inner_pages {
      let page = Page::with_context(inner, self.clone());
      page
        .route_web_socket_scoped(
          matcher.clone(),
          Arc::clone(&handler),
          crate::web_socket_route::WsRouteScope::Context,
        )
        .await?;
    }
    let context = self.clone();
    Ok(crate::disposable::Disposable::new(move || async move {
      let routes = context.state.read().await.context_ws_routes_handle();
      let key = context.key.to_composite();
      if let Some(routes) = routes.write().await.get_mut(&key) {
        routes.retain(|(_, routed)| !Arc::ptr_eq(routed, &handler));
      }
      for page in context.page_registry().map_or_default(|pages| pages.open(&key)) {
        crate::web_socket_route::remove_page_route(
          page.identity(),
          &handler,
          crate::web_socket_route::WsRouteScope::Context,
        );
      }
      Ok(())
    }))
  }

  /// Playwright: `browserContext.routeFromHAR(har, options?)`. Answers the
  /// requests of the context's pages, open now or later, from a HAR file until
  /// the returned [`crate::disposable::Disposable`] is disposed of. With
  /// `update(true)` it records them into the file instead, which is written
  /// then or when the context closes.
  ///
  /// # Errors
  ///
  /// Returns an error if the HAR file cannot be read or routes fail to
  /// install.
  #[track_caller]
  pub fn route_from_har(
    &self,
    path: impl AsRef<std::path::Path>,
  ) -> crate::action::Action<'static, crate::har::RouteFromHarOptions, crate::disposable::Disposable> {
    let context = self.clone();
    let path = path.as_ref().to_path_buf();
    crate::action::Action::new(move |options: crate::har::RouteFromHarOptions| {
      Box::pin(async move {
        if options.update {
          return Ok(context.register_har_update_recorder(&path, &options, None).await);
        }
        let handler = crate::har::route_handler_from_file(&path, options.not_found)?;
        let matcher = options.url.unwrap_or_else(crate::url_matcher::UrlMatcher::any);
        let registration = crate::route::RegisteredRoute::context_scoped(matcher.clone(), handler, None);
        let handler_id = registration.handler_id();
        context.install_context_route(registration).await?;
        Ok(crate::disposable::Disposable::new(move || async move {
          context.remove_route(&matcher, Some(handler_id)).await
        }))
      })
    })
  }

  /// Register a `routeFromHAR({ update: true })` recorder, flushed when
  /// this context closes or it is disposed of. Playwright defaults
  /// (`client/tracing.ts:131-135`): content `attach`, mode `minimal`.
  /// `page_filter` narrows the recording to one page's traffic (the
  /// page-scoped `page.routeFromHAR` form).
  pub(crate) async fn register_har_update_recorder(
    &self,
    path: &std::path::Path,
    options: &crate::har::RouteFromHarOptions,
    page_filter: Option<String>,
  ) -> crate::disposable::Disposable {
    let start_len = match self.network_log_handle().await {
      Some(log) => log.read().await.len(),
      None => 0,
    };
    let recorder = Arc::new(crate::tracing::HarRecorder {
      path: path.to_path_buf(),
      content: options
        .update_content
        .unwrap_or(crate::tracing::HarContentPolicy::Attach),
      mode: options.update_mode.unwrap_or(crate::tracing::HarMode::Minimal),
      url_filter: options.url.clone().unwrap_or_else(crate::url_matcher::UrlMatcher::any),
      resources_dir: None,
      start_len,
      page_filter,
    });
    let registry = Arc::clone(&self.state.read().await.context_har_updates);
    registry
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .entry(self.key.to_composite())
      .or_default()
      .push(Arc::clone(&recorder));
    let context = self.clone();
    crate::disposable::Disposable::new(move || async move {
      let recording = {
        let mut registry = registry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let recorders = registry.get_mut(&context.key.to_composite());
        recorders.is_some_and(|recorders| {
          let before = recorders.len();
          recorders.retain(|other| !Arc::ptr_eq(other, &recorder));
          recorders.len() < before
        })
      };
      if recording {
        context.write_recordings(&[recorder]).await?;
      }
      Ok(())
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

  /// Remove context-scoped route handlers matching the given matcher
  /// from the registry and from all pages. Page-scoped routes with the
  /// same matcher stay active, matching Playwright where
  /// `context.unroute` only touches `context._routes`.
  ///
  /// # Errors
  ///
  /// Returns an error if the context does not exist or route removal fails.
  /// With a `handler_id` — [`crate::route::RegisteredRoute::handler_id`]
  /// of the registration to drop — only that one goes, which is what
  /// Playwright's `browserContext.unroute(url, handler)` means.
  pub async fn remove_route(&self, matcher: &crate::url_matcher::UrlMatcher, handler_id: Option<usize>) -> Result<()> {
    self
      .traced(
        "unroute",
        serde_json::json!({ "url": matcher.describe() }),
        self.unroute_untraced(matcher, handler_id),
      )
      .await
  }

  async fn unroute_untraced(&self, matcher: &crate::url_matcher::UrlMatcher, handler_id: Option<usize>) -> Result<()> {
    {
      let registry = self.state.read().await.context_routes_handle();
      let mut guard = registry.write().await;
      if let Some(entries) = guard.get_mut(&self.key.to_composite()) {
        entries.retain(|r| !r.matcher.equivalent(matcher) || handler_id.is_some_and(|id| r.handler_id() != id));
      }
    }
    let inner_pages = {
      let state = self.state.read().await;
      state.context(&self.name).map_or_default(|c| c.pages.clone())
    };
    for page in inner_pages {
      page
        .unroute(matcher, crate::route::RouteScope::Context, handler_id)
        .await?;
    }
    Ok(())
  }

  /// Remove all context-scoped route handlers from the registry and
  /// from every page. Page-scoped routes stay active. Mirrors
  /// Playwright's
  /// `browserContext.unrouteAll({ behavior?: 'wait' | 'ignoreErrors' | 'default' })`;
  /// ferridriver route handlers resolve synchronously inside the
  /// interception chain, so every `behavior` variant performs the same
  /// teardown.
  ///
  /// # Errors
  ///
  /// Returns an error if the underlying interception teardown fails.
  #[track_caller]
  pub fn unroute_all(&self) -> crate::action::Action<'static, crate::options::UnrouteAllOptions, ()> {
    let context = self.clone();
    crate::action::Action::new(move |options: crate::options::UnrouteAllOptions| {
      Box::pin(async move { context.unroute_all_impl(options.behavior.unwrap_or_default()).await })
    })
  }

  async fn unroute_all_impl(&self, behavior: crate::options::UnrouteBehavior) -> Result<()> {
    {
      let registry = self.state.read().await.context_routes_handle();
      let mut guard = registry.write().await;
      guard.remove(&self.key.to_composite());
    }
    let inner_pages = {
      let state = self.state.read().await;
      state.context(&self.name).map_or_default(|c| c.pages.clone())
    };
    for page in inner_pages {
      page
        .unroute_all(behavior, Some(crate::route::RouteScope::Context))
        .await?;
    }
    Ok(())
  }
}
