//! `CdpPage` cookies, viewport/media/context emulation, heap snapshots, and tracing.

use ferridriver_cdp_proto::browser::{
  Bounds, GetWindowForTarget, GrantPermissions, ResetPermissions, SetContentsSize, SetWindowBounds, WindowState,
};
use ferridriver_cdp_proto::dom::ResolveNode;
use ferridriver_cdp_proto::emulation::{
  ClearDeviceMetricsOverride, SetCPUThrottlingRate, SetGeolocationOverride, SetLocaleOverride,
  SetScriptExecutionDisabled, SetTimezoneOverride,
};
use ferridriver_cdp_proto::network::{DeleteCookies, SetCookie, SetExtraHTTPHeaders, SetUserAgentOverride};
use ferridriver_cdp_proto::page::SetBypassCSP;
use ferridriver_cdp_proto::security::SetIgnoreCertificateErrors;
use ferridriver_cdp_proto::storage::{ClearCookies, GetCookies};
use ferridriver_cdp_proto::tracing::{Start, StartTransferMode, TraceConfig};
use ferridriver_cdp_proto::{CdpEvent, heap_profiler, performance, profiler, tracing as proto_tracing};

use super::*;

/// Lightpanda answers `Emulation.setEmulatedMedia` and changes nothing, so only the values its pages
/// always show can be asked of it.
fn lightpanda_media(opts: &crate::options::EmulateMediaOptions) -> Result<()> {
  use crate::options::MediaOverride;
  for (name, asked, shown) in [
    ("media", &opts.media, "screen"),
    ("colorScheme", &opts.color_scheme, "light"),
    ("reducedMotion", &opts.reduced_motion, "no-preference"),
    ("forcedColors", &opts.forced_colors, "none"),
    ("contrast", &opts.contrast, "no-preference"),
  ] {
    if let MediaOverride::Set(value) = asked
      && value != shown
    {
      return Err(FerriError::unsupported(format!(
        "Lightpanda cannot emulate {name}: {value:?}; its pages always see {shown:?}"
      )));
    }
  }
  Ok(())
}

fn extra_headers<'a>(headers: impl IntoIterator<Item = (&'a String, &'a String)>) -> SetExtraHTTPHeaders {
  SetExtraHTTPHeaders {
    headers: headers
      .into_iter()
      .map(|(name, value)| (name.clone(), value.clone()))
      .collect(),
  }
}

impl CdpPage {
  // ---- Cookies ----

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Storage.getCookies`, the target has closed, or the command outlives
  /// its time budget.
  pub async fn get_cookies(&self) -> Result<Vec<CookieData>> {
    // Playwright's `context.cookies()` returns EVERY cookie in the
    // browser context (`Storage.getCookies`), not just the current
    // page's (`Network.getCookies` is frame-URL scoped — a cookie set
    // for another domain would be invisible).
    //
    // `Storage.getCookies` is a browser-target command: on a page
    // session it errors with "browserContextId is only allowed for
    // Browser target", and without `browserContextId` on the root
    // session it returns the DEFAULT context's cookies (missing
    // everything set on a page in an isolated `Target.createBrowserContext`).
    // Send on the root session with explicit `browserContextId` so
    // test-fixture contexts see their own cookies.
    let browser_context_id = self.browser_context_id.as_deref();
    let session = self.session_id.as_deref().filter(|_| browser_context_id.is_none());
    let told = self.transport.send(session, &GetCookies { browser_context_id }).await?;
    Ok(told.cookies.into_iter().map(cookie_from_cdp).collect())
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Network.setCookie`, the target has closed, or the command outlives
  /// its time budget.
  pub async fn set_cookie(&self, cookie: CookieData) -> Result<()> {
    let cookie = cookie_to_cdp(&cookie);
    let set = SetCookie {
      name: &cookie.name,
      value: &cookie.value,
      url: cookie.url.as_deref(),
      domain: cookie.domain.as_deref(),
      path: cookie.path.as_deref(),
      secure: cookie.secure,
      http_only: cookie.http_only,
      same_site: cookie.same_site,
      expires: cookie.expires,
      partition_key: cookie.partition_key,
      ..SetCookie::default()
    };
    self.send_typed(&set).await.map(|_| ())
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Network.deleteCookies`, the target has closed, or the command
  /// outlives its time budget.
  pub async fn delete_cookie(&self, name: &str, domain: Option<&str>) -> Result<()> {
    let url = match domain {
      Some(_) => None,
      None => self.url().await.ok().flatten(),
    };
    let delete = DeleteCookies {
      name,
      url: url.as_deref(),
      domain,
      ..DeleteCookies::default()
    };
    self.send_typed(&delete).await.map(|_| ())
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Storage.getCookies` or `Network.deleteCookies`, the target has
  /// closed, or the command outlives its time budget.
  pub async fn clear_cookies(&self) -> Result<()> {
    // Use Storage.clearCookies scoped to browserContextId for isolated contexts
    // (1 RTT instead of 1 + N sequential Network.deleteCookies RTTs).
    if let Some(ref ctx_id) = self.browser_context_id {
      self
        .transport
        .send(
          None,
          &ClearCookies {
            browser_context_id: Some(ctx_id.as_ref()),
          },
        )
        .await?;
      return Ok(());
    }
    let cookies = self.get_cookies().await?;
    for c in &cookies {
      let delete = DeleteCookies {
        name: &c.name,
        domain: Some(&c.domain),
        path: Some(&c.path),
        ..DeleteCookies::default()
      };
      self.send_typed(&delete).await?;
    }
    Ok(())
  }

  // ---- Emulation ----

  /// Apply a [`crate::options::BrowserContextOptions`] bag to this
  /// page. Every protocol command is inlined here — there are no
  /// per-field helper methods. Mirrors Playwright's
  /// `crPage._updateXxx()` family in
  /// `/tmp/playwright/packages/playwright-core/src/server/chromium/crPage.ts:520`
  /// but folded into one call so `BrowserContext::new_page` dispatches
  /// once and every command ships in parallel via
  /// [`futures::future::join_all`].
  ///
  /// Any field whose `Option` is `None` is skipped; `MediaOverride`
  /// fields with `Unchanged` are skipped. Errors from individual
  /// commands fold into a single aggregated error listing every
  /// field that failed — matches Playwright's `Promise.all` failure
  /// mode.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::Backend`] naming every field whose command
  /// failed, after all of them have run.
  pub async fn apply_context_options(&self, opts: &crate::options::BrowserContextOptions) -> Result<()> {
    // Stash the context's screen BEFORE the viewport override goes out:
    // the two travel in one `setDeviceMetricsOverride`, and every later
    // `setViewportSize` reads it back from here.
    if let Some(screen) = opts.screen {
      match self.context_screen.lock() {
        Ok(mut g) => *g = Some(screen),
        Err(p) => *p.into_inner() = Some(screen),
      }
    }

    let mut pending = Vec::new();
    self.queue_emulation_options(opts, &mut pending);
    self.queue_session_options(opts, &mut pending);
    self.queue_throttling_options(opts, &mut pending);
    let results = futures::future::join_all(
      pending
        .into_iter()
        .map(|(label, fut)| async move { (label, fut.await) }),
    )
    .await;

    // Aggregate errors — preserve a single `Unsupported` error directly so
    // callers (e.g. `setCPUThrottling`, `setNetworkConditions`, `setOffline`)
    // observe the typed `FerriError::Unsupported` rather than a wrapped backend
    // string; fold multiple failures into one labelled summary.
    let mut errs: Vec<(&'static str, FerriError)> = results
      .into_iter()
      .filter_map(|(label, r)| r.err().map(|e| (label, e)))
      .collect();
    if errs.is_empty() {
      Ok(())
    } else if errs.len() == 1 && matches!(errs[0].1, FerriError::Unsupported { .. }) {
      Err(errs.remove(0).1)
    } else {
      let summary: Vec<String> = errs.into_iter().map(|(label, e)| format!("{label}: {e}")).collect();
      Err(FerriError::Backend(summary.join("; ")))
    }
  }

  /// Queue the commands for viewport, user agent, locale, timezone,
  /// JavaScript, CSP and TLS, in the order their failures are reported.
  fn queue_emulation_options<'a>(
    &'a self,
    opts: &'a crate::options::BrowserContextOptions,
    pending: &mut Vec<ContextOptionCommand<'a>>,
  ) {
    // `viewport` composes over the `ViewportConfig` helper that
    // `Page::set_viewport_size` also calls, so it keeps a dedicated
    // method. Media is layered with the page's own overrides by
    // `AnyPage::apply_context_options`.
    if opts.viewport.is_maximized() {
      pending.push(("viewport", Box::pin(async move { self.fill_window(None).await })));
    } else if let Some(vp) = opts.resolved_viewport() {
      pending.push(("viewport", Box::pin(async move { self.emulate_viewport(&vp).await })));
    }

    // Every remaining field is a direct CDP command — inlined below
    // so no `set_*` helper lives on the backend.
    // `Network.setUserAgentOverride` replaces the whole override, so with
    // a locale the agent rides in the locale's command below. Two
    // concurrent overrides leave whichever lands last, and one carrying
    // only `acceptLanguage` resets the agent to the browser's default.
    if let Some(ua) = opts.user_agent.as_deref().filter(|_| opts.locale.is_none()) {
      pending.push((
        "userAgent",
        Box::pin(self.configure(SetUserAgentOverride {
          user_agent: ua,
          ..SetUserAgentOverride::default()
        })),
      ));
    }
    if let Some(l) = opts.locale.as_deref() {
      pending.push((
        "locale",
        Box::pin(async move {
          let _ = self.configure(SetLocaleOverride { locale: Some(l) }).await;
          self
            .configure(SetUserAgentOverride {
              user_agent: opts.user_agent.as_deref().unwrap_or_default(),
              accept_language: Some(l),
              ..SetUserAgentOverride::default()
            })
            .await
        }),
      ));
    }
    if let Some(tz) = opts.timezone_id.as_deref() {
      pending.push((
        "timezoneId",
        Box::pin(async move {
          // Lightpanda has one time zone per process, so an override would move every other context too.
          if self.flavor.is_lightpanda() {
            return Err(FerriError::unsupported(
              "Lightpanda has one time zone for the whole browser; launch it with args [\"--timezone\", \"<zone>\"]",
            ));
          }
          self.configure(SetTimezoneOverride { timezone_id: tz }).await
        }),
      ));
    }
    if let Some(v) = opts.java_script_enabled {
      pending.push((
        "javaScriptEnabled",
        Box::pin(async move {
          self
            .configure(SetScriptExecutionDisabled { value: !v })
            .await
            .map_err(|e| map_cdp_unsupported(e, "disabling JavaScript is not supported by this browser"))
        }),
      ));
    }
    if let Some(v) = opts.bypass_csp {
      pending.push(("bypassCSP", Box::pin(self.configure(SetBypassCSP { enabled: v }))));
    }
    if let Some(v) = opts.ignore_https_errors {
      pending.push((
        "ignoreHTTPSErrors",
        Box::pin(self.configure(SetIgnoreCertificateErrors { ignore: v })),
      ));
    }
  }

  /// Queue the commands for credentials, service workers, downloads,
  /// headers, geolocation, permissions, network conditions and CPU
  /// throttling, in the order their failures are reported.
  fn queue_session_options<'a>(
    &'a self,
    opts: &'a crate::options::BrowserContextOptions,
    pending: &mut Vec<ContextOptionCommand<'a>>,
  ) {
    if let Some(c) = opts.http_credentials.clone() {
      pending.push((
        "httpCredentials",
        Box::pin(async move {
          *self.http_credentials.write().await = Some(c);
          self.ensure_fetch_enabled().await
        }),
      ));
    }
    if opts.service_workers == Some(crate::options::ServiceWorkerPolicy::Block) {
      pending.push((
        "serviceWorkers",
        Box::pin(self.configure(AddScriptToEvaluateOnNewDocument {
          source: "if(navigator.serviceWorker){navigator.serviceWorker.register=()=>Promise.reject(new Error('Service workers blocked'))}",
          ..AddScriptToEvaluateOnNewDocument::default()
        })),
      ));
    }
    // Record rather than send: `enable_download_behavior` owns the one
    // `Browser.setDownloadBehavior` this context gets, so the lazy latch
    // cannot overwrite an explicit `deny`. Denial is applied eagerly
    // because the browser's own default is to allow, so waiting for
    // something to show interest in downloads would let the first one
    // through; acceptance stays lazy and keeps saving that round trip.
    if let Some(accept) = opts.accept_downloads {
      pending.push((
        "acceptDownloads",
        Box::pin(async move {
          self
            .accept_downloads
            .store(accept, std::sync::atomic::Ordering::Relaxed);
          self.download_manager.set_accept_downloads(accept);
          if accept {
            Ok(())
          } else {
            self.enable_download_behavior().await
          }
        }),
      ));
    }
    if let Some(h) = opts.extra_http_headers.as_ref() {
      pending.push(("extraHTTPHeaders", Box::pin(self.configure(extra_headers(h)))));
    }
    if let Some(position) = opts.geolocation {
      pending.push(("geolocation", Box::pin(self.set_geolocation(Some(position)))));
    }
    if opts.permissions.is_some() || !opts.origin_permissions.is_empty() {
      pending.push((
        "permissions",
        Box::pin(async move {
          if let Some(permissions) = &opts.permissions {
            self.grant_permissions(None, permissions).await?;
          }
          for (origin, permissions) in &opts.origin_permissions {
            self.grant_permissions(Some(origin), permissions).await?;
          }
          Ok(())
        }),
      ));
    }
  }

  /// Playwright's `crPage._updateGeolocation`: an override that names no
  /// position emulates one being unavailable.
  pub(crate) async fn set_geolocation(&self, position: Option<crate::options::Geolocation>) -> Result<()> {
    self
      .configure(SetGeolocationOverride {
        latitude: position.map(|at| at.latitude),
        longitude: position.map(|at| at.longitude),
        accuracy: position.map(|at| at.accuracy),
        ..SetGeolocationOverride::default()
      })
      .await
  }

  /// Queue offline, network-conditions, and CPU-throttling emulation commands.
  fn queue_throttling_options<'a>(
    &'a self,
    opts: &'a crate::options::BrowserContextOptions,
    pending: &mut Vec<ContextOptionCommand<'a>>,
  ) {
    // One command carries both, so each must be sent with the other's
    // current value or setting one would undo the other.
    if opts.offline.is_some() || opts.network_conditions.is_some() {
      let conditions = opts
        .network_conditions
        .unwrap_or(crate::options::NetworkConditions::NONE);
      if self.flavor.is_lightpanda() && opts.network_conditions.is_some() {
        pending.push((
          "offline/networkConditions",
          Box::pin(async { Err(FerriError::unsupported("network conditions emulation needs Chromium")) }),
        ));
      } else {
        let offline = opts.offline.unwrap_or(false);
        pending.push((
          "offline/networkConditions",
          Box::pin(async move {
            let worker_sessions =
              self
                .network_registry
                .set_context_conditions(self.browser_context_id.as_deref(), offline, conditions);
            let page_res = self
              .configure(network_conditions(offline, conditions))
              .await
              .map_err(|e| map_cdp_unsupported(e, "offline emulation is not supported by this browser"));
            // Propagate offline / throttling changes to all attached dedicated
            // workers in this context (Playwright #44516).
            if !worker_sessions.is_empty() {
              futures::future::join_all(
                worker_sessions
                  .iter()
                  .map(|sid| apply_worker_network_conditions(&self.transport, sid, offline, conditions)),
              )
              .await;
            }
            page_res
          }),
        ));
      }
    }
    if let Some(rate) = opts.cpu_throttling_rate {
      pending.push((
        "cpuThrottling",
        Box::pin(async move {
          self
            .configure(SetCPUThrottlingRate { rate })
            .await
            .map_err(|e| map_cdp_unsupported(e, "CPU throttling needs Chromium"))
        }),
      ));
    }
  }

  /// Resolve, once, the browser window this page's target lives in.
  ///
  /// `Browser.getWindowForTarget` fails for targets that have no real
  /// window; that is not an error worth surfacing, it just means there
  /// is nothing to resize.
  async fn window_id(&self) -> Option<i64> {
    if let Some(id) = self.window_id.get() {
      return Some(*id);
    }
    let window = self.send_typed(&GetWindowForTarget::default()).await.ok()?;
    let id = window.window_id;
    let _ = self.window_id.set(id);
    Some(id)
  }

  pub(crate) async fn fill_window(&self, size: Option<(i64, i64)>) -> Result<()> {
    self.configure(ClearDeviceMetricsOverride {}).await?;
    *self
      .last_metrics
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    match size {
      Some((width, height)) => {
        let config = crate::options::ViewportConfig {
          width,
          height,
          ..Default::default()
        };
        self.fit_window(&config).await;
      },
      None => self.maximize_window().await,
    }
    Ok(())
  }

  /// Maximize the browser window containing this page's target
  /// (`viewport: "maximized"`, Playwright #43363).
  async fn maximize_window(&self) {
    if self.flavor.is_lightpanda() {
      return;
    }
    let Some(window_id) = self.window_id().await else {
      return;
    };
    if let Err(e) = self.set_window_state(window_id, WindowState::Maximized).await {
      tracing::debug!("could not maximize the window for viewport='maximized': {e}");
    }
  }

  /// Size the browser window so the page area in it is exactly `config`.
  ///
  /// The size is best-effort: emulation gives the page its viewport whatever the window does, and
  /// Chrome keeps a window at least 500px wide and within the display.
  pub(super) async fn fit_window(&self, config: &crate::options::ViewportConfig) {
    if self.flavor.is_lightpanda() {
      return;
    }
    let Some(window_id) = self.window_id().await else {
      return;
    };
    let Err(error) = self.resize_window(window_id, config).await else {
      return;
    };
    // Chrome sizes only a window in its normal state, and a persistent profile restores the
    // state it was left in.
    let retried = match self.set_window_state(window_id, WindowState::Normal).await {
      Ok(()) => self.resize_window(window_id, config).await,
      Err(error) => Err(error),
    };
    if let Err(retry_error) = retried {
      tracing::debug!("could not size the window to the viewport: {error}; {retry_error}");
    }
  }

  async fn set_window_state(&self, window_id: i64, state: WindowState) -> Result<()> {
    let bounds = Bounds {
      window_state: Some(state),
      ..Bounds::default()
    };
    self
      .send_typed(&SetWindowBounds { window_id, bounds })
      .await
      .map(|_| ())
  }

  async fn resize_window(&self, window_id: i64, config: &crate::options::ViewportConfig) -> Result<()> {
    if self.headful {
      let contents = SetContentsSize {
        window_id,
        width: Some(config.width),
        height: Some(config.height),
      };
      match self.send_typed(&contents).await {
        Err(error)
          if crate::backend::refusal::Refusal::of(&error) == Some(crate::backend::refusal::Refusal::Unknown) => {},
        result => return result.map(|_| ()),
      }
    }
    let (inset_w, inset_h) = window_insets(self.headful);
    let bounds = Bounds {
      width: Some(config.width + inset_w),
      height: Some(config.height + inset_h),
      ..Bounds::default()
    };
    self
      .send_typed(&SetWindowBounds { window_id, bounds })
      .await
      .map(|_| ())
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Emulation.setDeviceMetricsOverride` or
  /// `Emulation.setTouchEmulationEnabled`, the target has closed, or the command outlives its time budget.
  /// Also fails when resizing the window for a headful page fails.
  pub async fn emulate_viewport(&self, config: &crate::options::ViewportConfig) -> Result<()> {
    let screen = match self.context_screen.lock() {
      Ok(g) => *g,
      Err(p) => *p.into_inner(),
    };
    let metrics = settings::metrics(config, screen);

    // Skip the `setDeviceMetricsOverride` RTT when params match the
    // last shipped value (Playwright `_metricsOverride` JSON-equality
    // pattern, `crPage.ts:932`). Touch emulation is a separate
    // command and runs through its own idempotent path below — a
    // metrics cache hit must not mask a `has_touch` change.
    let metrics_unchanged = {
      let last = match self.last_metrics.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
      };
      last.as_ref() == Some(&metrics)
    };
    if !metrics_unchanged {
      // Window first, override second — Playwright's ordering
      // (`crPage.ts::_updateViewport`): the embedder resize can clobber
      // the emulated size if it lands after it. Both hang off the same
      // unchanged-metrics guard, so a re-applied viewport costs nothing.
      self.fit_window(config).await;
      self.configure(metrics.clone()).await?;
      let mut last = match self.last_metrics.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
      };
      *last = Some(metrics);
    }

    if config.has_touch
      && !self
        .touch_emulation_enabled
        .swap(true, std::sync::atomic::Ordering::Relaxed)
    {
      let _ = self.configure(settings::TOUCH).await;
    }
    Ok(())
  }

  pub(crate) async fn visual_viewport_offset(&self) -> Result<(f64, f64)> {
    let mobile = self
      .last_metrics
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .as_ref()
      .is_some_and(|metrics| metrics.mobile);
    if !mobile {
      return Ok((0.0, 0.0));
    }
    let offset = self
      .evaluate("[visualViewport.offsetLeft, visualViewport.offsetTop]")
      .await?
      .unwrap_or_default();
    let of = |axis: usize| offset[axis].as_f64().unwrap_or(0.0);
    Ok((of(0), of(1)))
  }

  /// Show the page at `width` x `height` CSS pixels, keeping its scale factor, until
  /// [`Self::restore_viewport_override`]. The page's own emulation stays on record throughout.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Emulation.setDeviceMetricsOverride`.
  pub(crate) async fn override_viewport_briefly(&self, width: i64, height: i64) -> Result<()> {
    let own = self
      .last_metrics
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone();
    self
      .configure(SetDeviceMetricsOverride {
        width,
        height,
        ..own.unwrap_or_default()
      })
      .await
  }

  /// Undo [`Self::override_viewport_briefly`].
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects the command restoring the page's emulation.
  pub(crate) async fn restore_viewport_override(&self) -> Result<()> {
    let own = self
      .last_metrics
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone();
    match own {
      Some(metrics) => self.configure(metrics).await,
      None => self.configure(ClearDeviceMetricsOverride {}).await,
    }
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Emulation.setEmulatedMedia`, the target has closed, or the command
  /// outlives its time budget.
  pub async fn emulate_media(&self, opts: &crate::options::EmulateMediaOptions) -> Result<()> {
    if self.flavor.is_lightpanda() {
      return lightpanda_media(opts);
    }
    let media = settings::Media::of(opts);
    let unchanged = {
      let last = self
        .last_media
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      last.as_ref() == Some(&media)
    };
    if unchanged {
      return Ok(());
    }
    self.configure(media.command()).await?;
    *self
      .last_media
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(media);
    Ok(())
  }

  /// `Browser.grantPermissions` for `origin` (every origin when `None`),
  /// at the browser level and scoped to this page's context — matches
  /// `crBrowser.ts::doGrantPermissions`, including its retry with the
  /// older local-network names.
  async fn grant_permissions(&self, origin: Option<&str>, permissions: &[String]) -> Result<()> {
    let send = |legacy: bool| async move {
      let names = settings::permissions(permissions, legacy)?;
      self
        .transport
        .send(
          None,
          &GrantPermissions {
            permissions: &names,
            origin,
            browser_context_id: self.browser_context_id.as_deref(),
          },
        )
        .await
        .map(|_| ())
    };
    match send(false).await {
      Err(error) if !error.to_string().contains("Unknown permission") => send(true).await.map_err(|_| error),
      result => result,
    }
  }

  /// Reset permissions granted via the options-bag / context-level
  /// `grantPermissions` — called from
  /// [`crate::BrowserContext::clear_permissions`] (`Playwright
  /// browserContext.clearPermissions`).
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Browser.resetPermissions`, the target has closed, or the command
  /// outlives its time budget.
  pub async fn reset_permissions(&self) -> Result<()> {
    self
      .transport
      .send(
        None,
        &ResetPermissions {
          browser_context_id: self.browser_context_id.as_deref(),
        },
      )
      .await?;
    Ok(())
  }

  /// Direct `Network.setExtraHTTPHeaders` command. Backs
  /// [`crate::Page::set_extra_http_headers`] (Playwright's public
  /// `page.setExtraHTTPHeaders(headers)`). The `apply_context_options`
  /// path inlines the same command separately so both entry points
  /// land independently.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Network.setExtraHTTPHeaders`, the target has closed, or the command
  /// outlives its time budget.
  pub async fn set_extra_http_headers(&self, headers: &FxHashMap<String, String>) -> Result<()> {
    self.send_typed(&extra_headers(headers)).await.map(|_| ())
  }

  /// Set (or clear) the HTTP credentials used to answer
  /// `Fetch.authRequired` challenges. Backs
  /// [`crate::Page::set_http_credentials`] (Playwright's public
  /// `browserContext.setHTTPCredentials(creds | null)`). Passing `None`
  /// clears stored credentials so future 401 challenges surface as the
  /// browser's native auth dialog (`CancelAuth`).
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Fetch.enable` on this page or one of its renderers, the target has
  /// closed, or the command outlives its time budget.
  pub async fn set_http_credentials(&self, creds: Option<Vec<crate::options::HttpCredentials>>) -> Result<()> {
    *self.http_credentials.write().await = creds;
    // Re-arm Fetch so `handleAuthRequests` tracks the new state.
    self.ensure_fetch_enabled().await
  }

  /// The proxy this page's context sends through, whose credentials
  /// answer its challenges. The context was already created with it
  /// (`Target.createBrowserContext({ proxyServer })`); Playwright passes
  /// `proxyCredentials()` beside the site credentials to
  /// `crNetworkManager.authenticate`, and either arms `handleAuthRequests`.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Fetch.enable` when the proxy carries credentials, the target has
  /// closed, or the command outlives its time budget.
  pub async fn set_proxy(&self, proxy: Option<crate::options::ProxyConfig>) -> Result<()> {
    let creds = proxy.as_ref().and_then(crate::options::ProxyConfig::credentials);
    let arm = creds.is_some();
    *self.proxy_credentials.write().await = creds;
    if arm { self.ensure_fetch_enabled().await } else { Ok(()) }
  }

  // ---- Heap profiling ----

  /// Take a V8 heap snapshot, as `HeapProfiler.takeHeapSnapshot` writes
  /// it: the same JSON a `.heapsnapshot` file holds.
  ///
  /// Garbage is collected first, so what comes back is what the page is
  /// actually still holding rather than what it has merely not dropped
  /// yet. That is Puppeteer's `captureHeapSnapshot` and, through it,
  /// `chrome-devtools-mcp`'s `take_heapsnapshot`.
  ///
  /// Chrome does not answer with the snapshot; it streams it as
  /// `HeapProfiler.addHeapSnapshotChunk` events and then resolves the
  /// command. The tap is therefore installed BEFORE the command, and it
  /// is a wire-ordered tap rather than a broadcast subscription because
  /// one dropped chunk leaves JSON that either fails to parse or, worse,
  /// parses into a graph missing whatever was in it.
  ///
  /// # Why the domain is left enabled
  ///
  /// Puppeteer's `captureHeapSnapshot` disables `HeapProfiler` when it
  /// is done, and that throws away V8's object-id map. Ids are the only
  /// thing that identifies the same object in two snapshots, so a page
  /// captured twice through that path reports objects it never freed as
  /// collected and re-allocated: measured here, 78 of 200 surviving
  /// objects came back with new ids. `DevTools` keeps the domain
  /// enabled for as long as the Memory panel is open, and so does this.
  /// The cost is the id map staying alive, which is what a diff is.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects a `HeapProfiler` command, the target has closed, or the command
  /// outlives its time budget. Also fails when the snapshot arrives empty.
  pub async fn take_heap_snapshot(&self) -> Result<String> {
    let mut rx = self
      .transport
      .tap_event_methods(&["HeapProfiler.addHeapSnapshotChunk"], self.session_id.as_deref());

    // Drain chunks concurrently as they arrive on the wire so large snapshots
    // (200+ MB) are appended directly into a single String instead of queuing
    // hundreds of megabytes in the unbounded mpsc.
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<()>();
    let drainer = tokio::spawn(async move {
      let mut snapshot = String::new();
      let mut take = |message: &CdpMessage| {
        if let Some(CdpEvent::HeapProfilerAddHeapSnapshotChunk(event)) = message.event() {
          snapshot.push_str(&event.chunk);
        }
      };
      loop {
        tokio::select! {
          biased;
          message = rx.recv() => match message {
            Some(message) => take(&message),
            None => break,
          },
          _ = &mut done_rx => {
            // Every chunk preceded the `takeHeapSnapshot` reply on the single
            // connection, so any chunks not yet polled are already queued.
            while let Ok(message) = rx.try_recv() {
              take(&message);
            }
            break;
          },
        }
      }
      snapshot
    });

    let cmd_result: Result<()> = async {
      self
        .send_typed(&heap_profiler::Enable {})
        .await
        .map_err(|e| map_cdp_unsupported(e, "heap snapshots need Chromium"))?;
      self.send_typed(&heap_profiler::CollectGarbage {}).await?;
      self.send_typed(&heap_profiler::TakeHeapSnapshot::default()).await?;
      Ok(())
    }
    .await;

    if let Err(err) = cmd_result {
      drainer.abort();
      return Err(err);
    }

    let _ = done_tx.send(());
    let snapshot = drainer
      .await
      .map_err(|e| crate::error::FerriError::backend(format!("heap snapshot drainer failed: {e}")))?;
    if snapshot.is_empty() {
      return Err(crate::error::FerriError::backend(
        "HeapProfiler.takeHeapSnapshot sent no data",
      ));
    }
    Ok(snapshot)
  }

  // ---- CPU profiling ----

  /// Start V8 CPU profiling (`Profiler.enable` + `Profiler.start`).
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Profiler.enable` or `Profiler.start`,
  /// the target has closed, or the command outlives its time budget.
  pub async fn start_cpu_profile(&self) -> Result<()> {
    self
      .send_typed(&profiler::Enable {})
      .await
      .map_err(|e| map_cdp_unsupported(e, "CPU profiling needs Chromium"))?;
    self
      .send_typed(&profiler::Start {})
      .await
      .map_err(|e| map_cdp_unsupported(e, "CPU profiling needs Chromium"))?;
    Ok(())
  }

  /// Stop V8 CPU profiling (`Profiler.stop` + `Profiler.disable`) and return
  /// the V8 `Profiler.Profile` JSON payload.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Profiler.stop`, returns no `profile`
  /// object, the target has closed, or the command outlives its time budget.
  pub async fn stop_cpu_profile(&self) -> Result<serde_json::Value> {
    let stopped = self.send_typed(&profiler::Stop {}).await;
    let _ = self.send_typed(&profiler::Disable {}).await;
    Ok(serde_json::to_value(stopped?.profile)?)
  }

  // ---- Tracing ----

  fn parse_trace_events(bytes: &[u8]) -> Result<Vec<serde_json::Value>> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
      .map_err(|error| FerriError::protocol("Tracing", format!("invalid trace stream: {error}")))?;
    match value {
      serde_json::Value::Object(mut map) => {
        if let Some(serde_json::Value::Array(events)) = map.remove("traceEvents") {
          return Ok(events);
        }
        Err(FerriError::protocol("Tracing", "trace stream has no traceEvents array"))
      },
      serde_json::Value::Array(events) => Ok(events),
      _ => Err(FerriError::protocol("Tracing", "trace stream has no traceEvents array")),
    }
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Tracing.start`, the target has closed, or the command outlives its
  /// time budget.
  pub async fn start_tracing(&self, categories: Option<&[String]>) -> Result<()> {
    let included = match categories {
      Some(categories) if !categories.is_empty() => categories.to_vec(),
      _ => crate::trace_categories::DEFAULT
        .iter()
        .map(ToString::to_string)
        .collect(),
    };
    let start = Start {
      // Keep the trace lossless. Chrome writes the complete trace to
      // an IO stream and announces its handle after Tracing.end.
      transfer_mode: Some(StartTransferMode::ReturnAsStream),
      trace_config: Some(TraceConfig {
        included_categories: Some(included),
        ..TraceConfig::default()
      }),
      ..Start::default()
    };
    self
      .send_typed(&start)
      .await
      .map_err(|e| map_cdp_unsupported(e, "CDP tracing needs Chromium"))?;
    Ok(())
  }

  /// End the trace and return the raw UTF-8 Chrome trace JSON bytes directly
  /// from the CDP IO stream without parsing into `serde_json::Value`.
  ///
  /// The tap is installed BEFORE `Tracing.end` because Chrome announces the
  /// stream handle on the event channel while the command response is in
  /// flight. The stream is then consumed with `IO.read`, matching the
  /// `ReturnAsStream` path used by Playwright.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Tracing.end`, the target has closed, or the command outlives its
  /// time budget. Also fails when `Tracing.tracingComplete` does not arrive within 30 seconds or names no
  /// stream, or the stream cannot be read.
  pub async fn stop_tracing_raw(&self) -> Result<Vec<u8>> {
    let mut rx = self
      .transport
      .tap_event_methods(&["Tracing.tracingComplete"], self.session_id.as_deref());

    self.send_typed(&proto_tracing::End {}).await?;

    let message = tokio::time::timeout(Duration::from_secs(30), rx.recv())
      .await
      .map_err(|_| FerriError::timeout("Tracing.tracingComplete", 30_000))?
      .ok_or_else(|| FerriError::closed("CDP event stream closed before Tracing.tracingComplete"))?;
    let stream = match message.event() {
      Some(CdpEvent::TracingTracingComplete(event)) => event.stream.as_deref(),
      _ => None,
    };
    let stream = stream.ok_or_else(|| FerriError::protocol("Tracing.tracingComplete", "missing stream handle"))?;

    recording::read_stream(&self.transport, self.session_id.as_deref(), stream).await
  }

  /// End the trace and return every event Chrome recorded.
  ///
  /// # Errors
  ///
  /// Same as [`Self::stop_tracing_raw`], plus [`FerriError::Protocol`] when the
  /// stream does not contain a valid `traceEvents` array.
  pub async fn stop_tracing(&self) -> Result<Vec<serde_json::Value>> {
    let trace = self.stop_tracing_raw().await?;
    Self::parse_trace_events(&trace)
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Performance.enable` or `Performance.getMetrics`, the target has
  /// closed, or the command outlives its time budget.
  pub async fn metrics(&self) -> Result<Vec<MetricData>> {
    // Chrome only populates Performance.getMetrics after the domain is
    // enabled. The command is idempotent, so keeping this at the read
    // boundary also makes a first metrics call useful on a fresh page.
    self.send_typed(&performance::Enable::default()).await?;
    let told = self.send_typed(&performance::GetMetrics {}).await?;
    Ok(
      told
        .metrics
        .into_iter()
        .map(|metric| MetricData {
          name: metric.name,
          value: metric.value,
        })
        .collect(),
    )
  }

  // ---- Ref resolution ----

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `DOM.resolveNode`, the target has closed, or the command outlives its
  /// time budget. Also fails when the node is gone and `ref_id` no longer resolves.
  pub async fn resolve_backend_node(&self, backend_node_id: i64, ref_id: &str) -> Result<AnyElement> {
    let resolve = ResolveNode {
      backend_node_id: Some(backend_node_id),
      ..ResolveNode::default()
    };
    let object_id = self
      .send_typed(&resolve)
      .await?
      .object
      .object_id
      .ok_or_else(|| FerriError::protocol("DOM.resolveNode", format!("Ref '{ref_id}' no longer valid.")))?;

    // We intentionally do NOT call `DOM.requestNode` here. Without an
    // explicit `DOM.getDocument` first (skipped by the lazy bootstrap),
    // Chrome reports `nodeId: 0` for nodes not in the DOM-agent's
    // current document. Element paths that genuinely need a nodeId
    // (e.g. `DOM.setFileInputFiles`) lazily request one via
    // `CdpElement::node_id()`; everywhere else, the cached
    // `Runtime` objectId is sufficient and bypasses the DOM agent.
    Ok(AnyElement::Cdp(CdpElement {
      transport: Arc::clone(&self.transport),
      session_id: self.session_id.clone(),
      handles: Arc::new(tokio::sync::Mutex::new(CdpElementHandles {
        node_id: None,
        object_id: Some(Arc::from(object_id)),
      })),
    }))
  }
}

#[cfg(test)]
mod trace_parse_tests {
  use super::CdpPage;

  #[test]
  fn parse_trace_events_moves_trace_events_from_object_envelope() {
    let raw = br#"{"metadata":{"cpu":8},"traceEvents":[{"name":"RunTask","ph":"X","ts":100},{"name":"Paint","ph":"X","ts":200}]}"#;
    let events = CdpPage::parse_trace_events(raw).expect("object trace stream");
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["name"], "RunTask");
    assert_eq!(events[1]["name"], "Paint");
  }

  #[test]
  fn parse_trace_events_moves_bare_array() {
    let raw = br#"[{"name":"Layout","ph":"X","ts":42}]"#;
    let events = CdpPage::parse_trace_events(raw).expect("array trace stream");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["name"], "Layout");
  }

  #[test]
  fn parse_trace_events_rejects_missing_or_invalid_payloads() {
    assert!(CdpPage::parse_trace_events(br#"{"metadata":{}}"#).is_err());
    assert!(CdpPage::parse_trace_events(br#"{"traceEvents":"not-an-array"}"#).is_err());
    assert!(CdpPage::parse_trace_events(b"not json").is_err());
  }
}

#[cfg(test)]
mod tests {
  use super::lightpanda_media;
  use crate::options::{EmulateMediaOptions, MediaOverride};

  #[test]
  fn lightpanda_takes_only_the_media_its_pages_show() {
    let scheme = |value: MediaOverride| EmulateMediaOptions {
      color_scheme: value,
      ..EmulateMediaOptions::default()
    };
    assert!(lightpanda_media(&scheme(MediaOverride::Unchanged)).is_ok());
    assert!(lightpanda_media(&scheme(MediaOverride::Disabled)).is_ok());
    assert!(lightpanda_media(&scheme(MediaOverride::Set("light".into()))).is_ok());
    let refused = lightpanda_media(&scheme(MediaOverride::Set("dark".into())));
    assert!(matches!(refused, Err(crate::FerriError::Unsupported(reason)) if reason.contains("colorScheme")));
  }
}
