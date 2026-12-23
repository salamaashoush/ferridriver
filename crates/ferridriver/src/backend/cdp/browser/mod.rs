//! `CdpBrowser` launch, connect, context, target, and popup management.

use super::*;

impl CdpBrowser {
  /// Every cookie of a browser context, without a page: Playwright's
  /// `CRBrowserContext.doGetCookies` (`Storage.getCookies` on the
  /// browser session). `None` is the default context.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Storage.getCookies`, the target has closed, or the command outlives
  /// its time budget.
  pub async fn context_cookies(&self, browser_context_id: Option<&str>) -> Result<Vec<CookieData>> {
    if let Some(fut) = browser_context_id
      .zip(self.connections.as_ref())
      .and_then(|(context, connections)| connections.context_cookies(context))
    {
      return fut.await;
    }
    let result = self
      .transport
      .send(None, &ferridriver_cdp_proto::storage::GetCookies { browser_context_id })
      .await?;
    Ok(result.cookies.iter().map(cookie_from_cdp).collect())
  }

  /// Playwright's `CRBrowserContext.addCookies`: `Storage.setCookies`.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Storage.setCookies`, the target has closed, or the command outlives
  /// its time budget.
  pub async fn add_context_cookies(&self, browser_context_id: Option<&str>, cookies: &[CookieData]) -> Result<()> {
    if let Some(fut) = browser_context_id
      .zip(self.connections.as_ref())
      .and_then(|(context, connections)| connections.add_context_cookies(context, cookies))
    {
      return fut.await;
    }
    let cdp_cookies: Vec<serde_json::Value> = cookies.iter().map(cookie_to_cdp).collect();
    self
      .transport
      .send(
        None,
        &ferridriver_cdp_proto::storage::SetCookies {
          cookies: &cdp_cookies,
          browser_context_id,
        },
      )
      .await?;
    Ok(())
  }

  /// Playwright's `CRBrowserContext.doClearCookies`: `Storage.clearCookies`.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Storage.clearCookies`, the target has closed, or the command
  /// outlives its time budget.
  pub async fn clear_context_cookies(&self, browser_context_id: Option<&str>) -> Result<()> {
    if let Some(fut) = browser_context_id
      .zip(self.connections.as_ref())
      .and_then(|(context, connections)| connections.clear_context_cookies(context))
    {
      return fut.await;
    }
    self
      .transport
      .send(
        None,
        &ferridriver_cdp_proto::storage::ClearCookies { browser_context_id },
      )
      .await?;
    Ok(())
  }

  /// Whether this browser's connection is still up.
  ///
  /// False once the transport hits EOF, which is what a crash or an
  /// OOM-kill looks like from here.
  #[must_use]
  pub fn is_alive(&self) -> bool {
    !self.transport.is_disconnected()
  }

  /// Resolves once the connection to the browser has ended.
  pub fn closed(&self) -> futures::future::BoxFuture<'static, ()> {
    self.transport.closed()
  }

  /// Product version string captured at handshake.
  #[must_use]
  pub fn version(&self) -> &str {
    &self.version
  }

  /// The browser's own user agent, captured at handshake.
  #[must_use]
  pub fn user_agent(&self) -> &str {
    &self.user_agent
  }

  /// The lock a page holds while it is captured, for a browser that
  /// draws only the tab in front: Chrome on an Android device, the one
  /// browser with a single context. A tab behind another there never
  /// produces the frame a capture waits for, so the page is brought to
  /// the front first and nothing else may take its place until the
  /// capture is done. `None` for a browser that draws every tab.
  pub(crate) fn front_tab_turn(&self) -> Option<Arc<tokio::sync::Mutex<()>>> {
    (!self.isolated_contexts).then(|| Arc::clone(&self.front_tab))
  }

  /// Have this browser's downloads written on its own machine and
  /// fetched from there. For the first caller only, and before a page
  /// asks for downloads: the directory is told to the browser once.
  pub(crate) fn set_remote_downloads(&self, remote: crate::download::RemoteDownloads) {
    let _ = self.downloads_dir.remote.set(remote);
  }

  /// Shared transport handle for attaching a public raw
  /// [`crate::cdp_session::CdpSession`] to the browser target.
  pub(crate) fn transport_arc(&self) -> Arc<CdpTransport> {
    Arc::clone(&self.transport)
  }

  /// Transport flavour (`CdpPipe` or `CdpWs`) behind this browser.
  #[must_use]
  pub(crate) fn backend_kind(&self) -> super::super::BackendKind {
    self.transport.kind()
  }
}

impl Clone for CdpBrowser {
  fn clone(&self) -> Self {
    Self {
      transport: Arc::clone(&self.transport),
      child: Arc::clone(&self.child),
      attached_targets: Arc::clone(&self.attached_targets),
      spares: Arc::clone(&self.spares),
      version: Arc::clone(&self.version),
      user_agent: Arc::clone(&self.user_agent),
      isolated_contexts: self.isolated_contexts,
      flavor: self.flavor,
      headful: self.headful,
      default_overrides: self.default_overrides,
      front_tab: Arc::clone(&self.front_tab),
      popup_taps: Arc::clone(&self.popup_taps),
      create_ledger: Arc::clone(&self.create_ledger),
      popups: self.popups.clone(),
      user_data_dir: self.user_data_dir.as_ref().map(Arc::clone),
      flushes_on_close: self.flushes_on_close,
      connections: self.connections.clone(),
      network_registry: Arc::clone(&self.network_registry),
      downloads_dir: Arc::clone(&self.downloads_dir),
      attach_tasks: Arc::clone(&self.attach_tasks),
      webdriver: self.webdriver.clone(),
      android: self.android.clone(),
    }
  }
}

/// Build the `Emulation.setDeviceMetricsOverride` params object for
/// `config`. Shared between the per-page `enable_domains` parallel
/// batch (which seeds `last_metrics_params` with the value it just
/// shipped) and `emulate_viewport` (which compares against that
/// seed to skip redundant RTTs). Mirrors Playwright's
/// `_metricsOverride` shape in `crPage.ts:920`.
pub(super) fn metrics_params_for(
  config: &crate::options::ViewportConfig,
  screen: Option<crate::options::ScreenSize>,
) -> serde_json::Value {
  let is_landscape = config.is_landscape || config.width > config.height;
  let orientation = if config.is_mobile {
    if is_landscape {
      serde_json::json!({"angle": 90, "type": "landscapePrimary"})
    } else {
      serde_json::json!({"angle": 0, "type": "portraitPrimary"})
    }
  } else {
    serde_json::json!({"angle": 0, "type": "landscapePrimary"})
  };
  // `window.screen` reports the context's `screen` when it has one and
  // the viewport otherwise — Playwright ships both in ONE
  // `setDeviceMetricsOverride` (`chromium/crPage.ts::_updateViewport`),
  // which is why the screen cannot be a command of its own: a second
  // override would replace the width, height, scale factor and mobile
  // flag this one just set.
  let screen = screen.unwrap_or(crate::options::ScreenSize {
    width: config.width,
    height: config.height,
  });
  serde_json::json!({
    "width": config.width,
    "height": config.height,
    "deviceScaleFactor": config.device_scale_factor,
    "mobile": config.is_mobile,
    "screenWidth": screen.width,
    "screenHeight": screen.height,
    "screenOrientation": orientation,
  })
}

/// Translate a Playwright glob into a CDP `Fetch.RequestPattern.urlPattern`
/// that is guaranteed to be a strict superset of the glob (so Chrome never
/// skips a request that `UrlMatcher::Glob` would accept, while avoiding pausing
/// non-matching assets). Returns `None` when the pattern is effectively `"*"`
/// or cannot be safely narrowed.
pub(super) fn glob_to_cdp_url_pattern(pattern: &str) -> Option<String> {
  if pattern.is_empty() {
    return None;
  }
  let mut out = String::with_capacity(pattern.len() + 2);
  let bytes = pattern.as_bytes();
  let mut i = 0;
  let push_star = |s: &mut String| {
    if !s.ends_with('*') {
      s.push('*');
    }
  };
  while i < bytes.len() {
    match bytes[i] {
      b'\\' if i + 1 < bytes.len() => {
        let next = bytes[i + 1];
        if matches!(next, b'*' | b'?' | b'\\') {
          out.push('\\');
        }
        out.push(next as char);
        i += 2;
      },
      b'*' => {
        if i + 2 < bytes.len() && bytes[i + 1] == b'*' && bytes[i + 2] == b'/' {
          // `**/` matches zero or more path segments in Playwright; `*` is a
          // strict superset in CDP.
          push_star(&mut out);
          i += 3;
        } else {
          push_star(&mut out);
          i += 1;
        }
      },
      b'{' | b'[' => {
        let close = if bytes[i] == b'{' { b'}' } else { b']' };
        let mut depth = 1usize;
        i += 1;
        while i < bytes.len() && depth > 0 {
          if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
          }
          if bytes[i] == b'{' && close == b'}' {
            depth += 1;
          } else if bytes[i] == close {
            depth -= 1;
          }
          i += 1;
        }
        if depth != 0 {
          return None;
        }
        push_star(&mut out);
      },
      _ => {
        let ch = pattern.get(i..)?.chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
      },
    }
  }
  if !out.starts_with('*') && !out.contains("://") {
    out.insert(0, '*');
  }
  if out == "*" {
    return None;
  }
  Some(out)
}

pub(super) const EMPTY_PARAMS_RAW: &str = "{}";
pub(super) const ENABLED_TRUE_RAW: &str = r#"{"enabled":true}"#;
pub(super) const AUTOATTACH_PARAMS_RAW: &str = r#"{"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true}"#;

/// Default `Emulation.setEmulatedMedia` params matching [`crate::backend::MediaEmulation::effective`]
/// when neither context nor page specifies custom media overrides. Shipped in the
/// initial `enable_domains` / recycle batch so `apply_context_options` skips the
/// sequential `Emulation.setEmulatedMedia` RTT on every default page.
pub(super) fn default_emulated_media_params() -> serde_json::Value {
  serde_json::json!({
    "features": [
      { "name": "prefers-color-scheme", "value": crate::backend::DEFAULT_COLOR_SCHEME },
      { "name": "prefers-reduced-motion", "value": "no-preference" },
      { "name": "forced-colors", "value": "none" },
      { "name": "prefers-contrast", "value": "no-preference" },
    ],
    "media": "",
  })
}

/// Pre-serialized wire JSON for [`default_emulated_media_params`], computed once
/// per process for zero-allocation dispatch in page bootstrap and recycling.
pub(super) fn default_emulated_media_raw() -> &'static str {
  static RAW: std::sync::OnceLock<String> = std::sync::OnceLock::new();
  RAW.get_or_init(|| serde_json::to_string(&default_emulated_media_params()).unwrap_or_else(|_| "{}".to_string()))
}

/// How much bigger than its viewport a browser window has to be for the
/// page to actually get that viewport.
///
/// Window chrome (title bar, tab strip, borders) eats into the content
/// area, so a window sized to the viewport renders a smaller one.
/// Numbers are Playwright's, per platform
/// (`chromium/crPage.ts::_updateViewport`); a browser with no UI window
/// has no chrome to account for.
///
/// Only for a Chrome without `Browser.setContentsSize`, which measures instead.
pub(super) const fn window_insets(headful: bool) -> (i64, i64) {
  if !headful {
    return (0, 0);
  }
  if cfg!(target_os = "windows") {
    (16, 88)
  } else if cfg!(target_os = "linux") {
    (8, 85)
  } else if cfg!(target_os = "macos") {
    (2, 80)
  } else {
    (24, 88)
  }
}

/// How long a tab brought to the front has to answer a capture before
/// it is brought to the front again, and how many times that is tried.
pub(super) const FRONT_TAB_DRAWN: Duration = Duration::from_millis(750);
pub(super) const FRONT_TAB_ATTEMPTS: usize = 12;

/// Shared targetId -> sessionId cache. See [`CdpBrowser::attached_targets`].
pub(super) type AttachedTargets = Arc<std::sync::Mutex<FxHashMap<String, Option<String>>>>;

/// The handles the attach listener needs to turn an announced target
/// into a claimed popup.
pub(super) struct AttachCtx {
  transport: Arc<CdpTransport>,
  taps: crate::backend::PopupTaps,
  downloads_dir: Arc<DownloadsDir>,
  network_registry: Arc<ContextNetworkRegistry>,
  ledger: Arc<CreateLedger>,
  attached: AttachedTargets,
  spares: Arc<recycle::Spares>,
  headful: Arc<std::sync::atomic::AtomicBool>,
  flavor: CdpFlavor,
  in_flight: crate::backend::PopupsInFlight,
}

/// A paused page target the attach listener could not attribute yet:
/// no `openerId`, and at least one `Target.createTarget` in flight that
/// may own it.
#[derive(Clone)]
pub(super) struct ParkedTarget {
  target: String,
  session: String,
  browser_context: Option<String>,
  opener: Option<String>,
  /// Counts the target as a popup in flight until a create of ours takes
  /// it or the pump is done with it.
  claim: Arc<crate::backend::PopupClaim>,
}

pub(super) type CreateLedger = crate::backend::CreateLedger<ParkedTarget>;

/// The browser contexts some client created, by id. The browser's own
/// default context is never among them.
pub(super) async fn created_browser_contexts(transport: &CdpTransport) -> Result<rustc_hash::FxHashSet<String>> {
  let contexts = transport
    .send(None, &ferridriver_cdp_proto::target::GetBrowserContexts {})
    .await?;
  Ok(contexts.browser_context_ids.into_iter().collect())
}

/// Whether a `Target.getTargets` entry is a page of the default context:
/// a page target in none of the `created` contexts.
pub(super) fn is_default_context_page(
  target: &ferridriver_cdp_proto::target::TargetInfo,
  created: &rustc_hash::FxHashSet<String>,
) -> bool {
  target.target_type == "page"
    && !target
      .browser_context_id
      .as_deref()
      .is_some_and(|id| created.contains(id))
}

impl CdpBrowser {
  /// Enable required CDP domains on a session so events and queries work.
  /// If `viewport` is provided, sets viewport in the same parallel batch.
  /// If `unpause` is true, sends `Runtime.runIfWaitingForDebugger` in the same
  /// batch (for targets created with `waitForDebuggerOnStart`).
  ///
  /// Mirrors Playwright's `FrameSession._initialize()`
  /// (`/tmp/playwright/packages/playwright-core/src/server/chromium/crPage.ts:495-549`):
  /// every per-page setup CDP command rides one `Promise.all` /
  /// `tokio::join!` so Chrome amortises ordering over a single
  /// receive-loop pass instead of paying one full RTT per command.
  async fn enable_domains(
    transport: &CdpTransport,
    session_id: Option<&str>,
    viewport: Option<&crate::options::ViewportConfig>,
    unpause: bool,
    init_script: Option<&str>,
    flavor: CdpFlavor,
    no_defaults: bool,
  ) -> Result<Option<Vec<super::super::FrameInfo>>> {
    // Page bootstrap has no context options yet; a `screen` in the bag
    // is applied by `apply_context_options`, which re-sends this
    // override with it.
    let vp_params = viewport.map(|vp| metrics_params_for(vp, None));

    // Fire all CDP commands in parallel — matches Playwright's FrameSession._initialize().
    // Keep default page bootstrap minimal. Domains for logging and explicit focus
    // emulation are feature-specific and can be enabled later if needed.
    let vp_fut = async {
      if let Some(params) = vp_params {
        if viewport.is_some_and(|v| v.has_touch) && !flavor.is_lightpanda() {
          let (r_vp, _) = tokio::join!(
            transport.send_command(session_id, "Emulation.setDeviceMetricsOverride", &params),
            transport.send_command_raw(
              session_id,
              "Emulation.setTouchEmulationEnabled",
              r#"{"enabled":true,"maxTouchPoints":5}"#,
            ),
          );
          r_vp.map(|_| ())
        } else {
          transport
            .send_command(session_id, "Emulation.setDeviceMetricsOverride", &params)
            .await
            .map(|_| ())
        }
      } else {
        Ok(())
      }
    };

    // Unpause future — included in parallel batch so Chrome processes it after
    // all enables (CDP commands on a session are processed in order).
    let unpause_fut = async {
      if unpause {
        transport
          .send_command_raw(session_id, "Runtime.runIfWaitingForDebugger", EMPTY_PARAMS_RAW)
          .await
          .map(|_| ())
      } else {
        Ok(())
      }
    };

    // Pre-register the lazy-inject IIFE in the same batch when supplied.
    // `runImmediately:true` runs the script in the existing
    // about:blank context AND every future document, so the first
    // selector op finds `window.__fd` already injected and skips
    // the lazy `ensure_engine_injected` RTT.
    let inject_fut = async {
      if let Some(src) = init_script {
        let [main, utility] = engine_registrations_raw(src, true);
        tokio::try_join!(
          transport.send_command_raw(session_id, "Page.addScriptToEvaluateOnNewDocument", &main),
          transport.send_command_raw(session_id, "Page.addScriptToEvaluateOnNewDocument", &utility),
        )
        .map(|_| ())
      } else {
        Ok(())
      }
    };

    // PERF_AUDIT.md §L.3.4 + §M.4 — drop `Page.getFrameTree` from the
    // parallel bootstrap batch. Chrome processes commands on a single
    // CDP session strictly serially, so each command in the batch
    // adds its own processing time (~7-15ms) to the wall-clock floor.
    //
    // The frame cache starts from the target id, which is the main
    // frame's id, and frame events fill it in — no RTT for the
    // navigate-then-query flow that all bench / typical tests follow.
    // `DOM.enable` is NOT required, and Playwright does not send it —
    // the only one in its tree is `crCoverage.ts`, when coverage starts.
    // `DOM.getDocument` enables the agent implicitly, which is what
    // `find_element` (`page.$`) reaches it through; the element ACTION
    // path never needs it at all, because `scroll_into_view`,
    // `screenshot` and `set_input_files` address nodes by Runtime
    // `objectId` and bypass the DOM agent entirely. Nothing subscribes
    // to a `DOM.*` event either, so the agent has no standing work to do.
    //
    // It is kept only because dropping it buys nothing: measured at
    // 0.35ms of a ~42ms page, inside the run-to-run spread. The
    // bootstrap batch is dominated by a fixed ~67ms wait for the new
    // target's renderer, after which all eleven responses land inside
    // 15ms — so command count is not what this costs.
    //
    // Focus emulation keeps the page believing it is focused for its
    // whole life (Playwright's crPage._initialize sends the same).
    // Without it a failed main-frame navigation (aborted route, DNS
    // error) leaves the headless target unfocused, and Chromium then
    // suppresses `Page.screencastFrame` delivery entirely — a
    // screencast started afterwards records zero frames.
    //
    // `Inspector.enable` is what makes Chromium report a renderer crash
    // (`Inspector.targetCrashed`, `page.on('crash')`).
    // `DOM.enable` is omitted — `DOM.getDocument` enables it implicitly
    // when needed, and Playwright never sends it during page bootstrap.
    let default_media = default_emulated_media_raw();
    // Lightpanda has no renderer crash events (`Inspector.targetCrashed`),
    // no screencast focus gating, and no CSS media-feature emulation, so
    // skipping those three commands saves three wire messages on every page
    // bootstrap.
    let chromium_only = async {
      if flavor.is_lightpanda() {
        return Ok::<(), FerriError>(());
      }
      // Keep focus emulation enabled even under `connectOverCDP({ noDefaults: true })`
      // (Playwright #44101), while skipping intrusive default media emulation.
      if no_defaults {
        let (f1, f2) = tokio::join!(
          transport.send_command_raw(session_id, "Emulation.setFocusEmulationEnabled", ENABLED_TRUE_RAW),
          transport.send_command_raw(session_id, "Inspector.enable", EMPTY_PARAMS_RAW),
        );
        f1?;
        f2?;
        return Ok(());
      }
      let (f1, f2, f3) = tokio::join!(
        transport.send_command_raw(session_id, "Emulation.setFocusEmulationEnabled", ENABLED_TRUE_RAW),
        transport.send_command_raw(session_id, "Inspector.enable", EMPTY_PARAMS_RAW),
        transport.send_command_raw(session_id, "Emulation.setEmulatedMedia", default_media),
      );
      f1?;
      f2?;
      f3?;
      Ok(())
    };
    let (r1, r2, r3, r4, r5, r6, r7, r8, r9) = tokio::join!(
      transport.send_command_raw(session_id, "Page.enable", EMPTY_PARAMS_RAW),
      transport.send_command_raw(session_id, "Runtime.enable", EMPTY_PARAMS_RAW),
      transport.send_command_raw(session_id, "Network.enable", EMPTY_PARAMS_RAW),
      transport.send_command_raw(session_id, "Page.setLifecycleEventsEnabled", ENABLED_TRUE_RAW),
      transport.send_command_raw(session_id, "Target.setAutoAttach", AUTOATTACH_PARAMS_RAW),
      chromium_only,
      vp_fut,
      inject_fut,
      unpause_fut,
    );
    r1?;
    r2?;
    r3?;
    r4?;
    r5?;
    r6?;
    r7?;
    r8?;
    r9?;
    Ok(None)
  }

  /// Internal constructor for after transport + child process setup.
  ///
  /// Matches Playwright's `CRBrowser.connect()` exactly:
  /// 1. `Browser.getVersion` — handshake, ensures pipe is ready
  /// 2. `Target.setAutoAttach` — auto-attach new targets with `waitForDebuggerOnStart`
  ///
  /// No page creation here — pages are created on demand via `new_page()`.
  async fn init(
    transport: Arc<CdpTransport>,
    child: Option<super::super::process::ChildGroup>,
    user_data_dir: Option<tempfile::TempDir>,
  ) -> Result<Self> {
    Self::init_with_flavor(transport, child, user_data_dir, CdpFlavor::Chromium).await
  }

  async fn init_with_flavor(
    transport: Arc<CdpTransport>,
    child: Option<super::super::process::ChildGroup>,
    user_data_dir: Option<tempfile::TempDir>,
    flavor: CdpFlavor,
  ) -> Result<Self> {
    let downloads_dir = new_downloads_dir()?;
    let mut child = child;
    if let Some(ref mut group) = child {
      group.own_dir(downloads_dir.path());
    }
    let attached_targets: AttachedTargets = Arc::new(std::sync::Mutex::new(FxHashMap::default()));
    let spares = Arc::new(recycle::Spares::default());
    let network_registry = Arc::new(ContextNetworkRegistry::default());
    let headful_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (popup_taps, create_ledger, attach_tasks, popups) = Self::spawn_attach_listener(
      &transport,
      &downloads_dir,
      &network_registry,
      &attached_targets,
      &spares,
      Arc::clone(&headful_flag),
      flavor,
    );

    let auto_attach = ferridriver_cdp_proto::target::SetAutoAttach {
      auto_attach: true,
      wait_for_debugger_on_start: true,
      flatten: Some(true),
    };
    // Pipeline Browser.getVersion and Target.setAutoAttach in one RTT:
    // attach_listener already owns its tap so no startup attach event can be missed.
    let (version_resp, _) = tokio::try_join!(
      transport.send(None, &ferridriver_cdp_proto::browser::GetVersion {}),
      transport.send(None, &auto_attach),
    )?;
    // `product` is a string like "HeadlessChrome/120.0.6099.109" — mirrors
    // what Playwright surfaces via `browser.version()`.
    let user_agent: Arc<str> = Arc::from(version_resp.user_agent.as_str());
    let version: Arc<str> = if version_resp.product.is_empty() {
      Arc::from("Unknown")
    } else {
      Arc::from(version_resp.product.as_str())
    };
    // Chrome reports "HeadlessChrome/<v>" only when it has no UI window;
    // Lightpanda is headless-only even though its `product` reports Chrome.
    let headful = !flavor.is_lightpanda() && !version.starts_with("HeadlessChrome");
    headful_flag.store(headful, std::sync::atomic::Ordering::Release);
    let isolated_contexts = !version_resp.user_agent.contains("Android");

    Ok(Self {
      transport,
      child: Arc::new(tokio::sync::Mutex::new(child)),
      attached_targets,
      version,
      user_agent,
      isolated_contexts,
      flavor,
      headful,
      default_overrides: DefaultOverrides::Apply,
      front_tab: Arc::default(),
      spares,
      flushes_on_close: user_data_dir.is_none(),
      connections: None,
      user_data_dir: user_data_dir.map(|td| Arc::new(super::super::async_tempdir::AsyncTempDir::new(td))),
      network_registry,
      downloads_dir,
      popup_taps,
      create_ledger,
      popups,
      attach_tasks: Arc::new(attach_tasks),
      webdriver: None,
      android: None,
    })
  }

  /// The open pages of the browser's default context, attaching to any
  /// not yet tracked. A page of a context some other client created is
  /// that client's, and is neither listed nor attached to.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Target.getTargets` or `Target.attachToTarget`, the target has
  /// closed, or the command outlives its time budget. Also fails when enabling a newly attached page's
  /// domains fails, or a lock is poisoned.
  pub async fn pages(&self) -> Result<Vec<AnyPage>> {
    let created = created_browser_contexts(&self.transport).await?;
    let result = self
      .transport
      .send(None, &ferridriver_cdp_proto::target::GetTargets {})
      .await?;

    let mut pages = renderer::AdoptedPages::new();
    for target in result.target_infos {
      if !is_default_context_page(&target, &created) {
        continue;
      }
      let target_id = target.target_id;

      // Check if we already have a session for this target
      let existing_sid = {
        self
          .attached_targets
          .lock()
          .map_err(|e| FerriError::Backend(format!("Lock poisoned: {e}")))?
          .get(&target_id)
          .cloned()
      };

      let sid = if let Some(sid) = existing_sid {
        sid
      } else {
        // Target not yet tracked — manually attach. This handles pre-existing targets
        // (connect flow) and targets created before setAutoAttach was enabled.
        let attach = self
          .transport
          .send(
            None,
            &ferridriver_cdp_proto::target::AttachToTarget {
              target_id: &target_id,
              flatten: Some(true),
            },
          )
          .await?;

        let sid = Some(attach.session_id);

        self
          .attached_targets
          .lock()
          .map_err(|e| FerriError::Backend(format!("Lock poisoned: {e}")))?
          .insert(target_id.clone(), sid.clone());

        Box::pin(Self::enable_domains(
          &self.transport,
          sid.as_deref(),
          None,
          false,
          None,
          self.flavor,
          self.default_overrides.is_skipped(),
        ))
        .await?;

        sid
      };

      let page = self.adopted_page(target_id, sid);
      pages.track(page.clone());
      page.initialize_adopted_frame().await?;
    }
    Ok(pages.finish())
  }

  pub(super) fn adopted_page(&self, target_id: String, sid: Option<String>) -> CdpPage {
    let lc_state = Arc::new(std::sync::Mutex::new(LifecycleState::new()));
    let lc_notify = Arc::new(tokio::sync::Notify::new());
    let shared = super::super::SharedPageState::new(&target_id);
    if let Some(ref session_id) = sid {
      self.network_registry.register_page_session(session_id, None);
    }
    CdpPage(Arc::new(CdpPageInner {
      shared,
      transport: Arc::clone(&self.transport),
      session_id: sid.map(Arc::from),
      setup: Arc::default(),
      target_id: Arc::from(target_id),
      browser_context_id: None,
      frame_contexts: Arc::new(std::sync::RwLock::new(FxHashMap::default())),
      utility_contexts: Arc::default(),
      frame_contexts_notify: Arc::new(tokio::sync::Notify::new()),
      renderers: Arc::default(),
      exposed_fns: Arc::new(tokio::sync::RwLock::new(FxHashMap::default())),
      binding_initialized: Arc::new(tokio::sync::Mutex::new(false)),
      routes: Arc::new(tokio::sync::RwLock::new(Vec::new())),
      fetch: Arc::default(),
      http_credentials: Arc::new(tokio::sync::RwLock::new(None)),
      proxy_credentials: Arc::new(tokio::sync::RwLock::new(None)),
      main_frame_id: Arc::new(tokio::sync::OnceCell::new()),
      last_metrics_params: Arc::new(std::sync::Mutex::new(None)),
      last_media_params: Arc::new(std::sync::Mutex::new(None)),
      headful: self.headful,
      no_defaults: self.default_overrides.is_skipped(),
      flavor: self.flavor,
      window_id: Arc::new(tokio::sync::OnceCell::new()),
      context_screen: Arc::new(std::sync::Mutex::new(None)),
      seeded_frame_tree: Arc::new(std::sync::Mutex::new(None)),
      last_cursor_pos: Arc::new(std::sync::Mutex::new(None)),
      lifecycle: lc_state,
      lifecycle_notify: lc_notify,
      injected_script: Arc::new(InjectedScriptManager::new()),
      nav_request_slot: crate::network::NavRequestSlot::new(),
      file_chooser_intercept_enabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
      screencast_hub: crate::backend::screencast::ScreencastHub::default(),
      screen_recorder: recording::ScreenRecorder::default(),
      download_behavior_enabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
      accept_downloads: Arc::new(std::sync::atomic::AtomicBool::new(true)),
      downloads_dir: Arc::clone(&self.downloads_dir),
      network_idle: Arc::default(),
      listener_tasks: Arc::new(std::sync::Mutex::new(Vec::new())),
      drag_manager: DragManagerState::new(),
      touch_emulation_enabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
      network_registry: Arc::clone(&self.network_registry),
    }))
  }

  /// Create a new browser context (isolated cookies, storage, cache).
  /// Matches Playwright's `browser.newContext()` → `Target.createBrowserContext`.
  /// Per-context `proxy` wires through `proxyServer` + `proxyBypassList`
  /// mirroring `crBrowser.ts::doCreateNewContext` at
  /// `/tmp/playwright/packages/playwright-core/src/server/chromium/crBrowser.ts:121`.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::Unsupported`] on a browser without isolated contexts (Android Chrome), and an
  /// error if `Target.createBrowserContext` fails or its answer carries no `browserContextId`.
  pub async fn new_context(&self, proxy: Option<&crate::options::ProxyConfig>) -> Result<String> {
    if !self.isolated_contexts {
      return Err(FerriError::unsupported(
        "Android Chrome does not support isolated browser contexts",
      ));
    }
    if let Some(connections) = &self.connections {
      return connections.new_context(proxy, &self.popup_taps).await;
    }
    // A proxy is fixed when the context is created, so only a context
    // without one can stand in for another.
    if proxy.is_none()
      && let Some(spare) = self.spares.take_context_or_wait().await
    {
      return Ok(spare);
    }
    let proxy_server = proxy.map(crate::options::ProxyConfig::chromium_server);
    let proxy_bypass = proxy.and_then(crate::options::ProxyConfig::chromium_bypass_list);
    let ctx = self
      .transport
      .send(
        None,
        &ferridriver_cdp_proto::target::CreateBrowserContext {
          dispose_on_detach: Some(true),
          proxy_server: proxy_server.as_deref(),
          proxy_bypass_list: proxy_bypass.as_deref(),
        },
      )
      .await?;

    let id = ctx.browser_context_id;
    if proxy.is_some() {
      self.spares.mark_proxied(&id);
    }
    Ok(id)
  }

  /// Dispose a browser context. Matches Playwright's `context.close()`.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Target.disposeBrowserContext`, the target has closed, or the command
  /// outlives its time budget.
  pub async fn dispose_context(&self, browser_context_id: &str) -> Result<()> {
    if let Some(connections) = &self.connections
      && connections.dispose(browser_context_id).await?
    {
      return Ok(());
    }
    self.forget_spare(browser_context_id);
    self.network_registry.clear_context(browser_context_id);
    self
      .transport
      .send(
        None,
        &ferridriver_cdp_proto::target::DisposeBrowserContext { browser_context_id },
      )
      .await?;
    Ok(())
  }

  /// Create a new page, optionally in a specific browser context.
  ///
  /// Follows Playwright's sequence: `Target.createTarget` → wait for auto-attach
  /// event (target is paused) → enable domains → `Runtime.runIfWaitingForDebugger`.
  /// `Target.createTarget` wrapped in the [`CreateLedger`] bracket:
  /// while the create is in flight the attach listener parks no-opener
  /// page targets instead of claiming them as `noopener` popups — the
  /// attach event can beat this response.
  async fn create_owned_target(
    &self,
    browser_context_id: Option<&str>,
    options: crate::options::NewPageOptions,
  ) -> Result<String> {
    self.create_ledger.begin_create();
    let result = self
      .transport
      .send(
        None,
        &ferridriver_cdp_proto::target::CreateTarget {
          url: "about:blank",
          browser_context_id,
          width: None,
          height: None,
          background: options.background.then_some(true),
          new_window: options.window.then_some(true),
        },
      )
      .await;
    let target_id = result
      .map(|r| r.target_id)
      .inspect_err(|_| self.create_ledger.end_create(None))?;
    self.create_ledger.end_create(Some(&target_id));
    Ok(target_id)
  }

  /// Create a page target and wait for its auto-attached session. The
  /// target comes back paused (`waitForDebuggerOnStart`).
  async fn create_attached_target(
    &self,
    browser_context_id: Option<&str>,
    options: crate::options::NewPageOptions,
  ) -> Result<(String, Option<String>)> {
    // Tap BEFORE createTarget so we can't miss the auto-attach; a
    // broadcast drop here was a 30s new_page hang.
    let mut event_rx = self.transport.tap_event_methods(&["Target.attachedToTarget"], None);

    let target_id = self.create_owned_target(browser_context_id, options).await?;

    // Wait for Target.attachedToTarget event (from setAutoAttach in init).
    // The target is paused (waitForDebuggerOnStart) so we can set up everything.
    let tid = target_id.clone();
    let sid = tokio::time::timeout(Duration::from_secs(30), async move {
      while let Some(event) = event_rx.recv().await {
        if event.get("method").and_then(|m| m.as_str()) == Some("Target.attachedToTarget")
          && let Some(params) = event.get("params")
        {
          let event_tid = params
            .get("targetInfo")
            .and_then(|i| i.get("targetId"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
          if event_tid == tid {
            return Ok(params.get("sessionId").and_then(|v| v.as_str()).map(String::from));
          }
        }
      }
      Err(FerriError::target_closed(Some(
        "CDP event channel closed while waiting for Target.attachedToTarget".into(),
      )))
    })
    .await
    .map_err(|_| FerriError::timeout(format!("auto-attach of target {target_id}"), 30_000))??;
    Ok((target_id, sid))
  }

  /// Either adopt a recycled kept page (adjusting viewport only when it
  /// differs from what recycle pre-applied) or create and bootstrap a fresh
  /// target.
  async fn acquire_page_target(
    &self,
    browser_context_id: Option<&str>,
    viewport: Option<&crate::options::ViewportConfig>,
    desired_metrics: Option<&serde_json::Value>,
    options: crate::options::NewPageOptions,
  ) -> Result<(
    String,
    Option<String>,
    Option<Vec<super::super::FrameInfo>>,
    Option<serde_json::Value>,
  )> {
    use futures::FutureExt;
    let kept = (!options.background)
      .then(|| browser_context_id.and_then(|context| Some((context, self.spares.take_page(context)?))))
      .flatten();
    let inject_src = crate::selectors::lazy_inject_js();
    if let Some((context, page)) = kept {
      let adopted = self.adopt_kept_page(context, page, &inject_src).boxed().await?;
      let sid = Some(adopted.session.clone());
      if desired_metrics != adopted.applied_metrics.as_ref() {
        match desired_metrics {
          Some(metrics) => {
            self
              .transport
              .send_command(sid.as_deref(), "Emulation.setDeviceMetricsOverride", metrics)
              .await?;
          },
          None => {
            self
              .transport
              .send(
                sid.as_deref(),
                &ferridriver_cdp_proto::emulation::ClearDeviceMetricsOverride {},
              )
              .await?;
          },
        }
      }
      self.spares.record_active_page(
        context,
        &adopted.target,
        &adopted.session,
        adopted.applied_metrics,
        adopted.applied_media.clone(),
        adopted.engine_on_session,
        adopted.engine_source,
      );
      self
        .attached_targets
        .lock()
        .map_err(|e| FerriError::Backend(format!("Lock poisoned: {e}")))?
        .insert(adopted.target.clone(), sid.clone());
      Ok((adopted.target, sid, None, Some(adopted.applied_media)))
    } else {
      let (target_id, sid) = self.create_attached_target(browser_context_id, options).await?;
      self
        .attached_targets
        .lock()
        .map_err(|e| FerriError::Backend(format!("Lock poisoned: {e}")))?
        .insert(target_id.clone(), sid.clone());
      let skip_default_media = self.default_overrides.is_skipped() && browser_context_id.is_none();
      let frame_tree_seed = Self::enable_domains(
        &self.transport,
        sid.as_deref(),
        viewport,
        true,
        Some(inject_src.as_ref()),
        self.flavor,
        skip_default_media,
      )
      .boxed()
      .await?;
      let applied_media = (!skip_default_media).then(default_emulated_media_params);
      if let Some(session) = sid.as_deref() {
        // Clear bootstrap commands from dirty tracking so a clean test on this
        // fresh page can use the keep-session fast path on retirement.
        self.transport.reset_session_dirty(session);
        if let Some(ctx) = browser_context_id {
          self.spares.record_active_page(
            ctx,
            &target_id,
            session,
            desired_metrics.cloned(),
            applied_media.clone().unwrap_or_else(default_emulated_media_params),
            true,
            inject_src.into_owned(),
          );
        }
      }
      Ok((target_id, sid, frame_tree_seed, applied_media))
    }
  }

  /// # Errors
  ///
  /// Returns an error if creating or adopting the page's target fails, enabling its protocol domains fails, a
  /// lock is poisoned, or the initial navigation to `url` fails.
  pub async fn new_page(
    &self,
    url: &str,
    browser_context_id: Option<&str>,
    viewport: Option<&crate::options::ViewportConfig>,
  ) -> Result<AnyPage> {
    self
      .new_page_with_options(
        url,
        browser_context_id,
        viewport,
        crate::options::NewPageOptions::default(),
      )
      .await
  }

  /// # Errors
  ///
  /// Returns an error if creating or adopting the page's target fails, enabling its protocol domains fails, a
  /// lock is poisoned, or the initial navigation to `url` fails.
  pub async fn new_page_with_options(
    &self,
    url: &str,
    browser_context_id: Option<&str>,
    viewport: Option<&crate::options::ViewportConfig>,
    options: crate::options::NewPageOptions,
  ) -> Result<AnyPage> {
    if let Some(page) = browser_context_id
      .zip(self.connections.as_ref())
      .and_then(|(context, connections)| connections.new_page_with_options(context, url, viewport, options))
    {
      return page.await;
    }
    let desired_metrics = viewport.map(|vp| metrics_params_for(vp, None));
    self.spares.record_default_metrics(desired_metrics.as_ref());

    let (target_id, sid, frame_tree_seed, applied_media) = self
      .acquire_page_target(browser_context_id, viewport, desired_metrics.as_ref(), options)
      .await?;

    let lc_state = Arc::new(std::sync::Mutex::new(LifecycleState::new()));
    let lc_notify = Arc::new(tokio::sync::Notify::new());
    let injected_script = Arc::new(InjectedScriptManager::new());
    // The init script rode the parallel batch above — flag the
    // manager as already-injected so subsequent
    // `ensure_engine_injected` calls become no-ops.
    injected_script
      .injected
      .store(true, std::sync::atomic::Ordering::Relaxed);
    let shared = super::super::SharedPageState::new(&target_id);
    if let Some(ref session_id) = sid {
      self
        .network_registry
        .register_page_session(session_id, browser_context_id);
    }
    let page = CdpPage(Arc::new(CdpPageInner {
      shared,
      transport: Arc::clone(&self.transport),
      session_id: sid.map(Arc::from),
      setup: Arc::default(),
      target_id: Arc::from(target_id),
      browser_context_id: browser_context_id.map(Arc::from),
      frame_contexts: Arc::new(std::sync::RwLock::new(FxHashMap::default())),
      utility_contexts: Arc::default(),
      frame_contexts_notify: Arc::new(tokio::sync::Notify::new()),
      renderers: Arc::default(),
      exposed_fns: Arc::new(tokio::sync::RwLock::new(FxHashMap::default())),
      binding_initialized: Arc::new(tokio::sync::Mutex::new(false)),
      routes: Arc::new(tokio::sync::RwLock::new(Vec::new())),
      fetch: Arc::default(),
      http_credentials: Arc::new(tokio::sync::RwLock::new(None)),
      proxy_credentials: Arc::new(tokio::sync::RwLock::new(None)),
      main_frame_id: Arc::new(tokio::sync::OnceCell::new()),
      // Seed the metrics and media caches with the exact params just shipped,
      // so `apply_context_options` skips redundant RTTs when defaults match.
      last_metrics_params: Arc::new(std::sync::Mutex::new(desired_metrics)),
      last_media_params: Arc::new(std::sync::Mutex::new(applied_media)),
      headful: self.headful,
      no_defaults: self.default_overrides.is_skipped() && browser_context_id.is_none(),
      flavor: self.flavor,
      window_id: Arc::new(tokio::sync::OnceCell::new()),
      context_screen: Arc::new(std::sync::Mutex::new(None)),
      seeded_frame_tree: Arc::new(std::sync::Mutex::new(frame_tree_seed)),
      last_cursor_pos: Arc::new(std::sync::Mutex::new(None)),
      lifecycle: Arc::clone(&lc_state),
      lifecycle_notify: Arc::clone(&lc_notify),
      injected_script,
      nav_request_slot: crate::network::NavRequestSlot::new(),
      file_chooser_intercept_enabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
      screencast_hub: crate::backend::screencast::ScreencastHub::default(),
      screen_recorder: recording::ScreenRecorder::default(),
      download_behavior_enabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
      accept_downloads: Arc::new(std::sync::atomic::AtomicBool::new(true)),
      downloads_dir: Arc::clone(&self.downloads_dir),
      network_idle: Arc::default(),
      listener_tasks: Arc::new(std::sync::Mutex::new(Vec::new())),
      drag_manager: DragManagerState::new(),
      touch_emulation_enabled: Arc::new(std::sync::atomic::AtomicBool::new(
        viewport.is_some_and(|v| v.has_touch) && !self.flavor.is_lightpanda(),
      )),
      network_registry: Arc::clone(&self.network_registry),
    }));

    // Register lifecycle tracker in the transport reader (synchronous update, zero overhead)
    page.transport.register_lifecycle_tracker(
      page.session_id.as_deref().unwrap_or(""),
      Arc::clone(&page.lifecycle),
      Arc::clone(&page.lifecycle_notify),
      page.frame_observer(),
    );

    // Seed `main_frame_id` from `target_id`. For regular page targets
    // (everything we create here), Chrome's top-level frameId equals
    // the targetId — Playwright relies on the same identity
    // (`crPage.ts` reads `targetInfo.targetId` and treats it as the
    // main frame). Without this, a page that is never `goto`'d (e.g.
    // the default about:blank opened by the MCP server before the
    // user issues any navigation) leaves `main_frame_id` empty, and
    // `Page::main_frame()` panics.
    let _ = page.main_frame_id.set(page.target_id.to_string());

    // The default context of a browser this process only attached to has the user's own window.
    if let Some(viewport) = viewport.filter(|_| self.headful)
      && (browser_context_id.is_some() || self.child.lock().await.is_some())
    {
      page.fit_window(viewport).await;
    }

    if url != "about:blank" && !url.is_empty() {
      page.goto(url, crate::backend::NavLifecycle::Load, 30_000, None).await?;
    }

    Ok(AnyPage::Cdp(page))
  }

  /// Close the browser process and release resources.
  ///
  /// Caller-owned profiles must flush before exit. Throwaway profiles
  /// can be killed directly because their contents are being discarded.
  ///
  /// # Errors
  ///
  /// Returns an error if the profile did not flush before the browser exited, closing the attached
  /// `WebDriver` or Android session fails, or closing the transport fails.
  pub async fn close(&self) -> Result<()> {
    if let Some(connections) = &self.connections {
      let _ = connections.close().await;
    }
    self.attach_tasks.abort();
    let mut child = self.child.lock().await;
    if let Some(group) = child.as_mut() {
      let mut flushed = Ok(());
      if self.flushes_on_close {
        let timeout = crate::backend::process::PROFILE_FLUSH_TIMEOUT;
        let _ = tokio::time::timeout(
          timeout,
          self.transport.send(None, &ferridriver_cdp_proto::browser::Close {}),
        )
        .await;
        flushed = group.wait_for_exit(timeout).await;
      }
      // Group kill first (helpers die with the parent), then reap so
      // the enclosing runtime doesn't carry a zombie.
      group.shutdown_for_close().await;
      child.take();
      if let Err(reason) = flushed {
        return Err(FerriError::Backend(format!(
          "Chromium did not close cleanly while flushing its persistent profile: {reason}"
        )));
      }
    }
    drop(child);
    // Reclaim the profile directory here rather than leaving it to the
    // last `Arc` drop: at process teardown the runtime may never run
    // the deferred removal, which leaked one multi-megabyte Chromium
    // profile per session. A file something still holds after the retries
    // (Windows) is logged and left to the drop, as Playwright's
    // `processLauncher` logs and carries on, rather than failing the close.
    if let Some(dir) = self.user_data_dir.as_ref() {
      let _ = dir.remove_now().await;
    }
    if let Some(session) = &self.webdriver {
      session.close().await?;
    }
    if let Some(android) = &self.android {
      android.close().await?;
    }
    self.transport.close().await
  }

  /// Whether the launched browser process is still running. `None` when
  /// this handle did not launch the process (`connect`) or the child
  /// lock is momentarily held, in which case the caller falls back to
  /// the transport's own liveness signal.
  pub(crate) fn child_is_running(&self) -> Option<bool> {
    let mut guard = self.child.try_lock().ok()?;
    guard.as_mut().map(super::super::process::ChildGroup::is_running)
  }

  /// Start a Chromium `DevTools` trace recording (`browser.startTracing`).
  ///
  /// Uses `transferMode: "ReturnAsStream"` for chunked `IO.read` streaming,
  /// and also taps `Tracing.dataCollected` so a CDP server that falls back to
  /// `ReportEvents` is handled cleanly.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Tracing.start` or the transport is gone.
  pub(crate) async fn start_devtools_tracing(
    &self,
    session_id: Option<String>,
    categories: &[String],
    path: Option<std::path::PathBuf>,
  ) -> Result<DevToolsTracingHandle> {
    start_devtools_tracing_on_transport(Arc::clone(&self.transport), session_id, categories, path).await
  }
}

/// Active browser-level Chromium `DevTools` trace recording returned by
/// [`CdpBrowser::start_devtools_tracing`].
pub(crate) struct DevToolsTracingHandle {
  transport: Arc<CdpTransport>,
  session_id: Option<String>,
  path: Option<std::path::PathBuf>,
  events_rx: tokio::sync::mpsc::UnboundedReceiver<Arc<serde_json::Value>>,
}

async fn start_devtools_tracing_on_transport(
  transport: Arc<CdpTransport>,
  session_id: Option<String>,
  categories: &[String],
  path: Option<std::path::PathBuf>,
) -> Result<DevToolsTracingHandle> {
  // Tap both `Tracing.tracingComplete` and `Tracing.dataCollected` BEFORE
  // `Tracing.start` so no events are missed in the gap before stop.
  let events_rx = transport.tap_event_methods(
    &["Tracing.tracingComplete", "Tracing.dataCollected"],
    session_id.as_deref(),
  );
  let categories_csv = categories.join(",");
  transport
    .send(
      session_id.as_deref(),
      &ferridriver_cdp_proto::tracing::Start {
        categories: Some(&categories_csv),
        transfer_mode: Some("ReturnAsStream"),
      },
    )
    .await
    .map_err(|e| map_cdp_unsupported(e, "browser.startTracing() is only supported on Chromium (CDP backends)"))?;

  Ok(DevToolsTracingHandle {
    transport,
    session_id,
    path,
    events_rx,
  })
}

impl DevToolsTracingHandle {
  /// Stop the active `DevTools` trace, stream the JSON trace bytes (or assemble
  /// them from `Tracing.dataCollected` events if the server did not return a
  /// stream handle), optionally persist to `path`, and return the raw bytes.
  ///
  /// # Errors
  ///
  /// Returns an error if `Tracing.end` fails, `Tracing.tracingComplete` times
  /// out, reading the IO stream fails, or writing `path` fails.
  pub(crate) async fn stop(mut self) -> Result<Vec<u8>> {
    self
      .transport
      .send(self.session_id.as_deref(), &ferridriver_cdp_proto::tracing::End {})
      .await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut collected_events: Vec<serde_json::Value> = Vec::new();
    let stream_handle: Option<String> = loop {
      let remaining = deadline
        .checked_duration_since(tokio::time::Instant::now())
        .ok_or_else(|| FerriError::timeout("Tracing.tracingComplete", 30_000))?;
      let event = tokio::time::timeout(remaining, self.events_rx.recv())
        .await
        .map_err(|_| FerriError::timeout("Tracing.tracingComplete", 30_000))?
        .ok_or_else(|| FerriError::backend("CDP event stream closed before Tracing.tracingComplete"))?;

      match event.get("method").and_then(serde_json::Value::as_str) {
        Some("Tracing.dataCollected") => {
          if let Some(items) = event.pointer("/params/value").and_then(serde_json::Value::as_array) {
            collected_events.extend(items.iter().cloned());
          }
        },
        Some("Tracing.tracingComplete") => {
          break event
            .pointer("/params/stream")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        },
        _ => {},
      }
    };

    let bytes = if let Some(handle) = stream_handle {
      recording::read_stream(&self.transport, self.session_id.as_deref(), &handle).await?
    } else {
      serde_json::to_vec(&serde_json::json!({ "traceEvents": collected_events }))
        .map_err(|e| FerriError::protocol("Tracing", format!("serialize collected trace events: {e}")))?
    };

    if let Some(path) = self.path {
      if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
      {
        tokio::fs::create_dir_all(parent)
          .await
          .map_err(|e| FerriError::backend(format!("create trace parent dir {}: {e}", parent.display())))?;
      }
      tokio::fs::write(&path, &bytes)
        .await
        .map_err(|e| FerriError::backend(format!("write trace file {}: {e}", path.display())))?;
    }

    Ok(bytes)
  }
}

#[cfg(test)]
mod tracing_tests {
  use super::*;
  use crate::backend::cdp::transport::CdpDispatcher;

  fn test_transport() -> (
    Arc<CdpTransport>,
    Arc<CdpDispatcher>,
    tokio::sync::mpsc::Receiver<Vec<u8>>,
  ) {
    let dispatcher = Arc::new(CdpDispatcher::new());
    let (write_tx, out_rx) = tokio::sync::mpsc::channel(16);
    let transport = Arc::new(CdpTransport::from_pipe(
      write_tx,
      Arc::clone(&dispatcher),
      crate::backend::transport_tasks::TransportTasks::new(tokio::sync::watch::channel(false).0, Vec::new()),
    ));
    (transport, dispatcher, out_rx)
  }

  fn send_json(dispatcher: &CdpDispatcher, value: &serde_json::Value) {
    dispatcher.dispatch_message(value.to_string().as_bytes());
  }

  #[tokio::test]
  async fn devtools_tracing_reads_return_as_stream_and_writes_path() {
    let (transport, dispatcher, mut out_rx) = test_transport();

    let temp_dir = std::env::temp_dir().join(format!("fd-browser-trace-test-{}", std::process::id()));
    let trace_path = temp_dir.join("trace.json");

    let dispatcher_srv = Arc::clone(&dispatcher);
    let server = tokio::spawn(async move {
      let mut read_count = 0u32;
      while let Some(raw) = out_rx.recv().await {
        let trimmed = raw.strip_suffix(b"\0").unwrap_or(&raw);
        let msg: serde_json::Value = serde_json::from_slice(trimmed).unwrap();
        let id = msg["id"].as_u64().unwrap();
        let method = msg["method"].as_str().unwrap();
        match method {
          "Tracing.start" => {
            assert_eq!(msg["params"]["transferMode"], "ReturnAsStream");
            assert_eq!(msg["params"]["categories"], "devtools.timeline,toplevel");
            send_json(&dispatcher_srv, &serde_json::json!({ "id": id, "result": {} }));
          },
          "Tracing.end" => {
            send_json(&dispatcher_srv, &serde_json::json!({ "id": id, "result": {} }));
            send_json(
              &dispatcher_srv,
              &serde_json::json!({
                "method": "Tracing.tracingComplete",
                "params": { "stream": "stream-42" }
              }),
            );
          },
          "IO.read" => {
            read_count += 1;
            if read_count == 1 {
              send_json(
                &dispatcher_srv,
                &serde_json::json!({
                  "id": id,
                  "result": {
                    "data": "{\"traceEvents\":[{\"name\":\"start\"}",
                    "base64Encoded": false,
                    "eof": false
                  }
                }),
              );
            } else {
              use base64::Engine as _;
              let tail = base64::engine::general_purpose::STANDARD.encode("]}");
              send_json(
                &dispatcher_srv,
                &serde_json::json!({
                  "id": id,
                  "result": {
                    "data": tail,
                    "base64Encoded": true,
                    "eof": true
                  }
                }),
              );
            }
          },
          "IO.close" => {
            send_json(&dispatcher_srv, &serde_json::json!({ "id": id, "result": {} }));
            break;
          },
          other => panic!("unexpected CDP method: {other}"),
        }
      }
    });

    let cats = vec!["devtools.timeline".to_string(), "toplevel".to_string()];
    let handle = start_devtools_tracing_on_transport(transport, None, &cats, Some(trace_path.clone()))
      .await
      .unwrap();
    let bytes = handle.stop().await.unwrap();
    server.await.unwrap();

    let expected = br#"{"traceEvents":[{"name":"start"}]}"#;
    assert_eq!(bytes, expected);
    let on_disk = tokio::fs::read(&trace_path).await.unwrap();
    assert_eq!(on_disk, expected);
    let _ = tokio::fs::remove_dir_all(&temp_dir).await;
  }

  #[tokio::test]
  async fn devtools_tracing_falls_back_to_data_collected_when_no_stream() {
    let (transport, dispatcher, mut out_rx) = test_transport();

    let dispatcher_srv = Arc::clone(&dispatcher);
    let server = tokio::spawn(async move {
      while let Some(raw) = out_rx.recv().await {
        let trimmed = raw.strip_suffix(b"\0").unwrap_or(&raw);
        let msg: serde_json::Value = serde_json::from_slice(trimmed).unwrap();
        let id = msg["id"].as_u64().unwrap();
        match msg["method"].as_str().unwrap() {
          "Tracing.start" => {
            send_json(&dispatcher_srv, &serde_json::json!({ "id": id, "result": {} }));
          },
          "Tracing.end" => {
            send_json(&dispatcher_srv, &serde_json::json!({ "id": id, "result": {} }));
            send_json(
              &dispatcher_srv,
              &serde_json::json!({
                "method": "Tracing.dataCollected",
                "params": { "value": [{ "name": "evt1" }, { "name": "evt2" }] }
              }),
            );
            send_json(
              &dispatcher_srv,
              &serde_json::json!({
                "method": "Tracing.tracingComplete",
                "params": {}
              }),
            );
            break;
          },
          other => panic!("unexpected CDP method: {other}"),
        }
      }
    });

    let cats = vec!["devtools.timeline".to_string()];
    let handle = start_devtools_tracing_on_transport(transport, None, &cats, None)
      .await
      .unwrap();
    let bytes = handle.stop().await.unwrap();
    server.await.unwrap();

    let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(parsed["traceEvents"].as_array().unwrap().len(), 2);
    assert_eq!(parsed["traceEvents"][0]["name"], "evt1");
    assert_eq!(parsed["traceEvents"][1]["name"], "evt2");
  }
}

mod launch;

mod popups;
