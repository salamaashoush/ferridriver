//! `BidiPage` cookies, emulation, tracing, and ref resolution.

use ferridriver_bidi_proto::EmptyResponse;
use ferridriver_bidi_proto::browser::{ClientWindowState, GetClientWindows, SetClientWindowState};
use ferridriver_bidi_proto::browsing_context::{GetTree, SetViewport, Viewport};
use ferridriver_bidi_proto::emulation::{
  GeolocationCoordinates, NetworkConditionsOffline, ScreenArea, ScreenOrientation, ScreenOrientationNatural,
  ScreenOrientationType, SetGeolocationOverride, SetLocaleOverride, SetMediaFeaturesOverride, SetNetworkConditions,
  SetScreenOrientationOverride, SetScreenSettingsOverride, SetScriptingEnabled, SetTimezoneOverride,
  SetUserAgentOverride,
};
use ferridriver_bidi_proto::network::{self, BytesValue, Header};
use ferridriver_bidi_proto::permissions::{PermissionDescriptor, PermissionState, SetPermission};
use ferridriver_bidi_proto::storage::{
  CookieFilter, DeleteCookies, GetCookies, PartialCookie, PartitionDescriptor, SetCookie, StorageKeyPartitionDescriptor,
};
use ferridriver_types::protocol::Prepared;
use serde_json::json;

use super::{
  AnyElement, BidiPage, CookieData, DEFAULT_USER_CONTEXT, FerriError, FxHashMap, MetricData, Result,
  color_scheme_feature, context_option_errors, cookie_data, download_behavior, f64_to_u64_saturating,
  permissions_origin,
};

impl BidiPage {
  // ── Cookies ─────────────────────────────────────────────────────────────

  /// Cookie partition descriptor: the owning user context's storage key
  /// (see the `user_context` field for why not `{type: "context"}`).
  fn cookie_partition(&self) -> PartitionDescriptor {
    PartitionDescriptor::StorageKey(StorageKeyPartitionDescriptor {
      user_context: Some(self.user_context.to_string()),
      source_origin: None,
    })
  }

  /// # Errors
  ///
  /// Returns an error when `storage.getCookies` fails.
  pub async fn get_cookies(&self) -> Result<Vec<CookieData>> {
    let command = GetCookies {
      partition: Some(self.cookie_partition()),
      ..Default::default()
    };
    match self.session.try_send(&command).await? {
      Some(kept) => Ok(kept.cookies.into_iter().map(cookie_data).collect()),
      None => self.session.classic_page(&self.context_id)?.get_cookies().await,
    }
  }

  /// # Errors
  ///
  /// Returns an error when the `storage.setCookie` command fails.
  pub async fn set_cookie(&self, cookie: CookieData) -> Result<()> {
    // BiDi `storage.setCookie` has no `url` field (unlike CDP), and
    // `domain` is mandatory. Match Playwright by deriving domain/path
    // from `url` when domain/path are not given explicitly.
    let (mut domain, mut path) = (cookie.domain.clone(), cookie.path.clone());
    if let Some(u) = &cookie.url
      && let Ok(parsed) = reqwest::Url::parse(u)
    {
      if domain.is_empty() {
        domain = parsed.host_str().unwrap_or("").to_string();
      }
      if path.is_empty() {
        path = parsed.path().to_string();
      }
    }
    let command = SetCookie {
      cookie: PartialCookie {
        name: cookie.name.clone(),
        value: BytesValue::text(&*cookie.value),
        domain,
        path: Some(path),
        http_only: cookie.http_only.then_some(true),
        secure: cookie.secure.then_some(true),
        same_site: cookie.same_site.map(|same_site| match same_site {
          crate::backend::SameSite::Strict => network::SameSite::Strict,
          crate::backend::SameSite::Lax => network::SameSite::Lax,
          crate::backend::SameSite::None => network::SameSite::None,
        }),
        expiry: cookie
          .expires
          .filter(|expires| expires.is_finite() && *expires >= 0.0)
          .map(|expires| f64_to_u64_saturating(expires.round())),
      },
      partition: Some(PartitionDescriptor::StorageKey(StorageKeyPartitionDescriptor {
        user_context: Some(self.user_context.to_string()),
        source_origin: cookie.partition_key.clone(),
      })),
    };
    if self.session.try_send(&command).await?.is_none() {
      return self.session.classic_page(&self.context_id)?.set_cookie(cookie).await;
    }
    Ok(())
  }

  /// # Errors
  ///
  /// Returns an error when the `storage.deleteCookies` command fails.
  pub async fn delete_cookie(&self, name: &str, domain: Option<&str>) -> Result<()> {
    let command = DeleteCookies {
      filter: Some(CookieFilter {
        name: Some(name.to_owned()),
        domain: domain.map(str::to_owned),
        ..Default::default()
      }),
      partition: Some(self.cookie_partition()),
    };
    if self.session.try_send(&command).await?.is_none() {
      return self
        .session
        .classic_page(&self.context_id)?
        .delete_cookie(name, domain)
        .await;
    }
    Ok(())
  }

  /// # Errors
  ///
  /// Returns an error when the `storage.deleteCookies` command fails.
  pub async fn clear_cookies(&self) -> Result<()> {
    let command = DeleteCookies {
      partition: Some(self.cookie_partition()),
      ..Default::default()
    };
    if self.session.try_send(&command).await?.is_none() {
      return self.session.classic_page(&self.context_id)?.clear_cookies().await;
    }
    Ok(())
  }

  // ── Emulation ───────────────────────────────────────────────────────────

  /// Send this page's download behaviour, allowed or denied.
  ///
  /// Browser-scoped and best-effort in Firefox, the same way Playwright
  /// treats it; the tempdir drop cleans up if the command never landed.
  ///
  /// # Errors
  ///
  /// Returns an error when the `browser.setDownloadBehavior` command fails.
  pub async fn send_download_behavior(&self) -> Result<()> {
    let user_context = self.session.user_contexts.then_some(&*self.user_context);
    self
      .session
      .send_prepared::<EmptyResponse>(&download_behavior(
        &self.accept_downloads,
        &self.downloads_subdir,
        user_context,
      ))
      .await
      .map(|_| ())
  }

  /// Apply an emulation override to this page. In a user context of its
  /// own the override goes onto the context as well, where a page the
  /// browser opens there has it for its first request; the default user
  /// context is shared by pages configured apart, so it gets none.
  /// `write` writes the command for the contexts and user contexts given.
  async fn emulate(&self, write: impl Fn(Option<&[&str]>, Option<&[&str]>) -> Prepared + Send) -> Result<()> {
    let for_page = write(Some(&[&self.context_id]), None);
    let for_context = (&*self.user_context != DEFAULT_USER_CONTEXT).then(|| write(None, Some(&[&self.user_context])));
    let on_page = self.session.send_prepared::<EmptyResponse>(&for_page);
    let Some(for_context) = for_context else {
      return on_page.await.map(|_| ());
    };
    let on_context = self.session.send_prepared::<EmptyResponse>(&for_context);
    let (on_context, on_page) = futures::future::join(on_context, on_page).await;
    if let Err(error) = on_context {
      tracing::debug!(
        "{} for user context {}: {error}",
        for_context.method(),
        self.user_context
      );
    }
    on_page.map(|_| ())
  }

  /// Apply a [`crate::options::BrowserContextOptions`] bag to this
  /// page. Every `BiDi` command is inlined — no per-field helpers
  /// remain. Mirrors Playwright's
  /// `packages/playwright-core/src/server/bidi/bidiBrowser.ts::initialize`
  /// sequence. Unsupported fields return a typed error per field
  /// which is aggregated and surfaced to the caller.
  ///
  /// # Errors
  ///
  /// Returns `FerriError::Backend` listing, per field, each override whose `BiDi` command failed
  /// and each option this backend cannot honour (`bypassCSP` set to true). The
  /// remaining fields are still applied.
  pub async fn apply_context_options(&self, opts: &crate::options::BrowserContextOptions) -> Result<()> {
    use futures::future::BoxFuture;

    self.store_network_options(opts);

    let mut tasks: Vec<(&'static str, BoxFuture<'_, Result<()>>)> = Vec::with_capacity(13);
    if opts.viewport.is_maximized() {
      tasks.push(("viewport", Box::pin(async move { self.fill_window(None).await })));
    } else if let Some(vp) = opts.resolved_viewport() {
      tasks.push(("viewport", Box::pin(async move { self.emulate_viewport(&vp).await })));
    }
    // Playwright drives the same pair from `doUpdateDefaultViewport`
    // (`bidi/bidiBrowser.ts:457-483`): the screen area is whichever of
    // `screen` / `viewport` is set, and `isMobile` only decides the
    // orientation it reports.
    if let Some(screen) = opts.screen.or_else(|| {
      opts.resolved_viewport().map(|vp| crate::options::ViewportSize {
        width: vp.width,
        height: vp.height,
      })
    }) {
      let is_mobile = opts.is_mobile.unwrap_or(false);
      tasks.push(("screen", Box::pin(self.emulate_screen(screen, is_mobile))));
    }
    if let Some(ua) = opts.user_agent.as_deref() {
      tasks.push((
        "userAgent",
        Box::pin(self.emulate(move |contexts, user_contexts| {
          Prepared::new(&SetUserAgentOverride {
            user_agent: Some(ua),
            contexts,
            user_contexts,
          })
        })),
      ));
    }
    if let Some(l) = opts.locale.as_deref() {
      tasks.push((
        "locale",
        Box::pin(self.emulate(move |contexts, user_contexts| {
          Prepared::new(&SetLocaleOverride {
            locale: Some(l),
            contexts,
            user_contexts,
          })
        })),
      ));
    }
    if let Some(tz) = opts.timezone_id.as_deref() {
      tasks.push((
        "timezoneId",
        Box::pin(self.emulate(move |contexts, user_contexts| {
          Prepared::new(&SetTimezoneOverride {
            timezone: Some(tz),
            contexts,
            user_contexts,
          })
        })),
      ));
    }
    if let Some(v) = opts.java_script_enabled {
      tasks.push((
        "javaScriptEnabled",
        Box::pin(self.emulate(move |contexts, user_contexts| {
          Prepared::new(&SetScriptingEnabled {
            // It can be turned off, or left to the page.
            enabled: (!v).then_some(false),
            contexts,
            user_contexts,
          })
        })),
      ));
    }
    if opts.has_touch == Some(true) {
      tasks.push(("hasTouch", Box::pin(self.emulate_touch())));
    }
    if let Some(accept) = opts.accept_downloads {
      tasks.push(("acceptDownloads", Box::pin(self.apply_accept_downloads(accept))));
    }
    if let Some(h) = opts.extra_http_headers.as_ref() {
      tasks.push(("extraHTTPHeaders", Box::pin(self.set_extra_http_headers(h))));
    }
    tasks.push((
      "colorScheme",
      Box::pin(async move {
        self.emulate_user_context_color_scheme(&opts.color_scheme).await;
        Ok(())
      }),
    ));
    if let Some(position) = opts.geolocation {
      tasks.push(("geolocation", Box::pin(self.set_geolocation(Some(position)))));
    }
    if let Some(o) = opts.offline {
      tasks.push(("offline", Box::pin(self.emulate_offline(o))));
    }
    if let Some(policy) = opts.service_workers {
      tasks.push(("serviceWorkers", Box::pin(self.apply_service_workers(policy))));
    }
    if opts.permissions.is_some() || !opts.origin_permissions.is_empty() {
      tasks.push(("permissions", Box::pin(self.apply_context_permissions(opts))));
    }

    let applied =
      futures::future::join_all(tasks.into_iter().map(|(label, fut)| async move { (label, fut.await) })).await;
    context_option_errors(applied, opts)
  }

  /// Stored synchronously — the network tracker answers
  /// `network.authRequired` from this shared slot. A bag without the
  /// field leaves previously-set credentials alone (clearing rides the
  /// dedicated `set_http_credentials(None)` path, same as the other
  /// backends).
  fn store_network_options(&self, opts: &crate::options::BrowserContextOptions) {
    if let Some(c) = opts.http_credentials.clone()
      && let Ok(mut slot) = self.http_credentials.lock()
    {
      *slot = Some(c);
    }
    if let Some(ignore) = opts.ignore_https_errors
      && let Ok(mut network) = self.network.lock()
    {
      network.ignore_https_errors = ignore;
    }
  }

  pub(crate) async fn set_geolocation(&self, position: Option<crate::options::Geolocation>) -> Result<()> {
    let command = SetGeolocationOverride {
      coordinates: Some(position.map(|at| GeolocationCoordinates {
        latitude: at.latitude,
        longitude: at.longitude,
        accuracy: Some(at.accuracy),
        ..Default::default()
      })),
      contexts: Some(&[&self.context_id]),
      ..Default::default()
    };
    self.retry_context(|| self.send(&command)).await.map(|_| ())
  }

  async fn emulate_offline(&self, offline: bool) -> Result<()> {
    let command = SetNetworkConditions {
      network_conditions: offline.then_some(NetworkConditionsOffline {}),
      contexts: Some(&[&self.context_id]),
      ..Default::default()
    };
    self.retry_context(|| self.send(&command)).await.map(|_| ())
  }

  /// Record and re-assert: `attach_listeners` sends the same command
  /// with this page's real destination folder, and the two must not
  /// disagree. The re-send here is what makes a `denied` reach the
  /// browser before anything registers interest in downloads, since
  /// Firefox's own default is to allow.
  async fn apply_accept_downloads(&self, accept: bool) -> Result<()> {
    self
      .accept_downloads
      .store(accept, std::sync::atomic::Ordering::Relaxed);
    self.download_manager.set_accept_downloads(accept);
    self.send_download_behavior().await
  }

  async fn apply_service_workers(&self, policy: crate::options::ServiceWorkerPolicy) -> Result<()> {
    if matches!(policy, crate::options::ServiceWorkerPolicy::Block) {
      self
        .add_init_script(
          "if(navigator.serviceWorker){navigator.serviceWorker.register=()=>Promise.reject(new Error('Service workers blocked'))}",
        )
        .await
        .map(|_| ())
    } else {
      Ok(())
    }
  }

  async fn apply_context_permissions(&self, opts: &crate::options::BrowserContextOptions) -> Result<()> {
    if let Some(p) = &opts.permissions {
      if let Ok(mut state) = self.permissions.lock() {
        state.global = crate::permissions::bidi(p);
      }
      // Grant for the current document's origin right away —
      // `grant_permissions` can arrive after the page already
      // navigated. Future navigations re-grant from the event
      // listener (`browsingContext.navigationStarted`).
      let url = self.url().await.ok().flatten().unwrap_or_default();
      self.grant_global_permissions_for_url(&url).await?;
    }
    for (origin, permissions) in &opts.origin_permissions {
      self
        .grant_permissions_for_origin(origin, crate::permissions::bidi(permissions))
        .await?;
    }
    Ok(())
  }

  async fn emulate_screen(&self, screen: crate::options::ViewportSize, is_mobile: bool) -> Result<()> {
    let portrait = is_mobile || screen.height >= screen.width;
    let orientation = if portrait {
      ScreenOrientation {
        natural: ScreenOrientationNatural::Portrait,
        r#type: ScreenOrientationType::PortraitPrimary,
      }
    } else {
      ScreenOrientation {
        natural: ScreenOrientationNatural::Landscape,
        r#type: ScreenOrientationType::LandscapePrimary,
      }
    };
    let contexts: &[&str] = &[&self.context_id];
    let orientation = SetScreenOrientationOverride {
      screen_orientation: Some(orientation),
      contexts: Some(contexts),
      ..Default::default()
    };
    let settings = SetScreenSettingsOverride {
      screen_area: Some(ScreenArea {
        width: pixels(screen.width),
        height: pixels(screen.height),
      }),
      contexts: Some(contexts),
      ..Default::default()
    };
    futures::future::try_join(self.send(&orientation), self.send(&settings))
      .await
      .map(|_| ())
  }

  /// The page's own media, layered over this, is applied by
  /// `AnyPage::apply_context_options`. The context's colour scheme also
  /// goes onto its user context, so a page the browser opens there has
  /// it before its first document rather than once it is registered.
  async fn emulate_user_context_color_scheme(&self, color_scheme: &crate::options::MediaOverride) {
    if &*self.user_context == DEFAULT_USER_CONTEXT {
      return;
    }
    let scheme = match color_scheme {
      crate::options::MediaOverride::Unchanged => {
        crate::options::MediaOverride::Set(crate::backend::DEFAULT_COLOR_SCHEME.to_owned())
      },
      other => other.clone(),
    };
    let Ok(Some(features)) = color_scheme_feature(&scheme) else {
      return;
    };
    let command = SetMediaFeaturesOverride {
      features: Some(features),
      user_contexts: Some(&[&self.user_context]),
      ..Default::default()
    };
    if let Err(error) = self.session.try_send(&command).await {
      tracing::debug!("colour scheme for user context {}: {error}", self.user_context);
    }
  }

  /// Backs [`crate::Page::set_http_credentials`]. The session-wide
  /// `authRequired`-phase intercept (registered at connect) pauses every
  /// auth challenge; the network tracker answers from this shared slot
  /// via `network.continueWithAuth`, mirroring Playwright's
  /// `bidiNetworkManager.ts::_onAuthRequired`. Passing `None` clears the
  /// stored credentials so future challenges are cancelled (the 401
  /// surfaces).
  pub fn set_http_credentials(
    &self,
    creds: Option<Vec<crate::options::HttpCredentials>>,
  ) -> impl std::future::Future<Output = Result<()>> {
    if let Ok(mut slot) = self.http_credentials.lock() {
      *slot = creds;
    }
    std::future::ready(Ok(()))
  }

  /// The proxy this page's context sends through. The user context was
  /// already created with it (`browser.createUserContext({ proxy })`);
  /// this is what answers the proxy's challenges and what a rewritten
  /// route is re-issued through.
  pub fn set_proxy(&self, proxy: Option<crate::options::ProxyConfig>) -> impl std::future::Future<Output = Result<()>> {
    if let Ok(mut network) = self.network.lock() {
      network.proxy = proxy;
    }
    std::future::ready(Ok(()))
  }

  pub(crate) async fn fill_window(&self, size: Option<(i64, i64)>) -> Result<()> {
    let unset = SetViewport {
      context: Some(&self.context_id),
      viewport: Some(None),
      ..Default::default()
    };
    if let Err(error) = self.send(&unset).await {
      tracing::debug!("the viewport stays as it was emulated: {error}");
    }
    if let Ok(mut slot) = self.emulated_viewport.lock() {
      *slot = None;
    }
    if let Some((width, height)) = size {
      self.fit_window(width, height).await;
      return Ok(());
    }
    let own = GetTree {
      root: Some(&self.context_id),
      max_depth: Some(0),
      ..Default::default()
    };
    let own = self
      .send(&own)
      .await
      .ok()
      .and_then(|tree| tree.contexts.into_iter().next());
    let client_window = match own.map(|page| page.client_window).filter(|id| !id.is_empty()) {
      Some(id) => Some(id),
      None => self
        .send(&GetClientWindows {})
        .await
        .ok()
        .and_then(|known| known.client_windows.into_iter().next())
        .map(|window| window.client_window),
    };
    if let Some(client_window) = client_window
      && let Err(e) = self
        .send(&SetClientWindowState {
          client_window: &client_window,
          state: ClientWindowState::Maximized,
          ..Default::default()
        })
        .await
    {
      tracing::debug!("could not maximize BiDi client window for viewport='maximized': {e}");
    }
    Ok(())
  }

  /// The viewport the page was last given.
  pub(crate) fn viewport_config(&self) -> Option<crate::options::ViewportConfig> {
    self
      .emulated_viewport
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone()
  }

  /// # Errors
  ///
  /// Returns `FerriError::Unsupported` when a page that is showing a document is to become mobile,
  /// and an error when the `browsingContext.setViewport` command fails.
  pub async fn emulate_viewport(&self, config: &crate::options::ViewportConfig) -> Result<()> {
    if self
      .emulated_viewport
      .lock()
      .is_ok_and(|slot| slot.as_ref() == Some(config))
    {
      return Ok(());
    }
    if config.is_mobile && !self.mobile.load(std::sync::atomic::Ordering::Relaxed) {
      // Playwright's BiDi backend takes `isMobile` for a new context and gives it a portrait
      // screen; nothing in the protocol lays a page out as a phone does.
      let sized = self.emulated_viewport.lock().is_ok_and(|slot| slot.is_some());
      if sized && self.url().await?.is_some_and(|url| url != "about:blank") {
        return Err(FerriError::unsupported(
          "isMobile cannot be turned on for an open page: WebDriver BiDi has no mobile layout",
        ));
      }
      self.mobile.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if self.session.is_headful() {
      self.fit_window(config.width, config.height).await;
    }
    let command = SetViewport {
      context: Some(&self.context_id),
      viewport: Some(Some(Viewport {
        width: pixels(config.width),
        height: pixels(config.height),
      })),
      device_pixel_ratio: (config.device_scale_factor > 0.0).then_some(Some(config.device_scale_factor)),
      ..Default::default()
    };
    self.retry_context(|| self.send(&command)).await?;
    if let Ok(mut slot) = self.emulated_viewport.lock() {
      *slot = Some(config.clone());
    }
    Ok(())
  }

  /// # Errors
  ///
  /// Returns `FerriError::Unsupported` when `colorScheme` is neither light nor dark, or when another
  /// feature is specified and this Firefox was not launched by ferridriver; and an error when the
  /// browser refuses an override.
  pub async fn emulate_media(&self, opts: &crate::options::EmulateMediaOptions) -> Result<()> {
    tokio::task::yield_now().await;
    let scheme = color_scheme_feature(&opts.color_scheme)?;
    // BiDi overrides the colour scheme alone, and Firefox refuses it the rest.
    let overrides: serde_json::Map<String, serde_json::Value> = [
      ("mediumOverride", &opts.media, ""),
      ("prefersReducedMotionOverride", &opts.reduced_motion, "none"),
      ("forcedColorsOverride", &opts.forced_colors, "none"),
      ("prefersContrastOverride", &opts.contrast, "none"),
    ]
    .into_iter()
    .filter(|(_, value, _)| value.is_specified())
    .map(|(field, value, unset)| (field.to_owned(), json!(value.as_value().unwrap_or(unset))))
    .collect();
    if !overrides.is_empty() {
      self.set_overrides(overrides.into()).await?;
    }
    let Some(features) = scheme else {
      return Ok(());
    };
    self
      .send(&SetMediaFeaturesOverride {
        features: Some(features),
        contexts: Some(&[&self.context_id]),
        ..Default::default()
      })
      .await
      .map(|_| ())
  }

  /// Direct `BiDi` `network.setExtraHeaders` command. Backs
  /// [`crate::Page::set_extra_http_headers`] (Playwright's public
  /// `page.setExtraHTTPHeaders(headers)`).
  ///
  /// # Errors
  ///
  /// Returns an error when the `network.setExtraHeaders` command fails.
  pub async fn set_extra_http_headers(&self, headers: &FxHashMap<String, String>) -> Result<()> {
    let headers: Vec<Header> = headers
      .iter()
      .map(|(name, value)| Header::new(name.as_str(), value.as_str()))
      .collect();
    self.send_extra_headers(&headers).await?;
    *self.known_extra_headers() = headers;
    Ok(())
  }

  /// Called from [`crate::BrowserContext::clear_permissions`]. Resets every
  /// (origin, permission) pair this page granted back to `"prompt"` and
  /// drops the context-wide grant list — mirrors Playwright's
  /// `bidiBrowser.ts::doClearPermissions`.
  ///
  /// # Errors
  ///
  /// Returns an error when a `permissions.setPermission` call resetting a granted permission to
  /// `prompt` fails, and stops at that permission.
  pub async fn reset_permissions(&self) -> Result<()> {
    let granted: Vec<(String, Vec<String>)> = match self.permissions.lock() {
      Ok(mut state) => {
        state.global.clear();
        state.granted.drain().collect()
      },
      Err(_) => Vec::new(),
    };
    for (origin, perms) in granted {
      for perm in perms {
        self.set_permission(&perm, PermissionState::Prompt, &origin).await?;
      }
    }
    Ok(())
  }

  /// One W3C `permissions.setPermission` call (Firefox ships the
  /// permissions extension module — `bidiBrowser.ts::_setPermission`).
  async fn set_permission(&self, permission: &str, state: PermissionState, origin: &str) -> Result<()> {
    self
      .send(&SetPermission {
        descriptor: PermissionDescriptor {
          name: permission.to_owned(),
        },
        state,
        origin,
        user_context: Some(&self.user_context),
      })
      .await
      .map(|_| ())
  }

  /// Grant the context-wide permission list for `url`'s origin,
  /// skipping pairs already granted. `BiDi` requires a concrete origin
  /// per grant, so the origin-global context option is materialised
  /// per navigated origin (Playwright's
  /// `doGrantGlobalPermissionsForURL` model). Opaque origins (`data:`,
  /// `about:blank`) never receive grants.
  pub(super) async fn grant_global_permissions_for_url(&self, url: &str) -> Result<()> {
    let Some(origin) = permissions_origin(url) else {
      return Ok(());
    };
    let global = match self.permissions.lock() {
      Ok(state) => state.global.clone(),
      Err(_) => Vec::new(),
    };
    self.grant_permissions_for_origin(&origin, global).await
  }

  /// Grant `permissions` for `origin`, skipping what it already has
  /// (`bidiBrowser.ts::doGrantPermissions`).
  async fn grant_permissions_for_origin(&self, origin: &str, permissions: Vec<String>) -> Result<()> {
    if origin == "null" {
      return Ok(());
    }
    let origin = origin.to_string();
    let missing: Vec<String> = match self.permissions.lock() {
      Ok(state) => {
        let already = state.granted.get(&origin);
        permissions
          .into_iter()
          .filter(|p| !already.is_some_and(|g| g.contains(p)))
          .collect()
      },
      Err(_) => Vec::new(),
    };
    for perm in missing {
      self.set_permission(&perm, PermissionState::Granted, &origin).await?;
      if let Ok(mut state) = self.permissions.lock() {
        state.granted.entry(origin.clone()).or_default().push(perm);
      }
    }
    Ok(())
  }

  // ── Tracing ─────────────────────────────────────────────────────────────

  pub fn start_tracing(&self, _categories: Option<&[String]>) -> impl std::future::Future<Output = Result<()>> {
    let _ = &self.context_id;
    std::future::ready(Err(FerriError::unsupported("Tracing not supported on BiDi backend")))
  }

  pub fn stop_tracing(&self) -> impl std::future::Future<Output = Result<Vec<serde_json::Value>>> {
    let _ = &self.context_id;
    std::future::ready(Err(FerriError::unsupported("Tracing not supported on BiDi backend")))
  }

  pub fn metrics(&self) -> impl std::future::Future<Output = Result<Vec<MetricData>>> {
    let _ = &self.context_id;
    std::future::ready(Err(FerriError::unsupported(
      "Performance metrics not supported on BiDi backend",
    )))
  }

  // ── Ref resolution ──────────────────────────────────────────────────────

  /// # Errors
  ///
  /// Returns an error when the selector engine cannot be injected, and
  /// `FerriError::ElementNotFound` when no element carries the `data-fdref` value.
  pub async fn resolve_backend_node(&self, backend_node_id: i64, _ref_id: &str) -> Result<AnyElement> {
    // Resolve via data-fdref attribute (set during accessibility tree walk)
    self.find_element(&format!("[data-fdref='{backend_node_id}']")).await
  }
}

/// A size in pixels, which a page cannot have less than none of.
fn pixels(size: i64) -> u64 {
  u64::try_from(size).unwrap_or(0)
}
