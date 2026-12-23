//! `CdpBrowser` pipe, WebSocket, Lightpanda launch, and attach/connect helpers.

use super::super::*;
use super::{created_browser_contexts, is_default_context_page};

// ── Pipe-specific launch ───────────────���─────────────────────────────────────

impl CdpBrowser {
  /// Launch Chrome with `--remote-debugging-pipe` and communicate over fd 3/4.
  ///
  /// # Errors
  ///
  /// Returns an error if the throwaway profile directory cannot be created, Chrome fails to launch, or the
  /// first protocol handshake fails.
  pub async fn launch_pipe(chromium_path: &str) -> Result<Self> {
    Self::launch_pipe_with_flags(
      chromium_path,
      &crate::state::chrome_flags(true, &[]),
      &rustc_hash::FxHashMap::default(),
    )
    .await
  }

  /// Launch Chrome with custom flags and communicate over fd 3/4.
  ///
  /// # Errors
  ///
  /// Returns an error if the throwaway profile directory cannot be created, Chrome fails to launch, or the
  /// first protocol handshake fails.
  pub async fn launch_pipe_with_flags(
    chromium_path: &str,
    flags: &[String],
    env: &rustc_hash::FxHashMap<String, String>,
  ) -> Result<Self> {
    // Hold the user-data-dir as a `TempDir` so it's removed from disk when the
    // browser handle drops. The Child owned by the CDP browser has
    // `kill_on_drop(true)` set in `pipe::PipeTransport::spawn`, so the Chrome
    // process dies first, releasing any locks on the dir.
    let user_data_dir = tempfile::Builder::new()
      .prefix("ferridriver-pipe-")
      .tempdir()
      .map_err(|e| FerriError::Backend(format!("create user-data-dir: {e}")))?;

    let (transport, child) = pipe::PipeTransport::spawn(chromium_path, user_data_dir.path(), flags, true, env)?;
    let group = crate::backend::process::ChildGroup::recorded(child, Some(user_data_dir.path()), true);
    Self::init(Arc::new(transport), Some(group), Some(user_data_dir)).await
  }

  /// Launch Chrome with a caller-supplied `--user-data-dir`. The
  /// directory is NOT owned by the browser handle — the caller is
  /// responsible for its lifetime. Used by
  /// [`crate::BrowserType::launch_persistent_context`] to ensure
  /// cookies / `localStorage` / `IndexedDB` persist across re-launches
  /// against the same directory.
  ///
  /// # Errors
  ///
  /// Returns an error if `user_data_dir` cannot be prepared, Chrome fails to launch, or the first protocol
  /// handshake fails.
  pub async fn launch_pipe_with_flags_in_dir(
    chromium_path: &str,
    flags: &[String],
    user_data_dir: &std::path::Path,
    env: &rustc_hash::FxHashMap<String, String>,
  ) -> Result<Self> {
    crate::backend::ensure_user_data_dir(Some(&user_data_dir.to_string_lossy()))?;
    let (transport, child) = pipe::PipeTransport::spawn(chromium_path, user_data_dir, flags, false, env)?;
    let group = crate::backend::process::ChildGroup::recorded(child, Some(user_data_dir), false);
    Self::init(Arc::new(transport), Some(group), None).await
  }
}

// ── WS-specific launch + connect ─────────────────────────────────────────────

impl CdpBrowser {
  /// The browser's own `DevTools` WebSocket endpoint, the one a second CDP
  /// client can dial. `None` on a pipe-launched browser.
  #[must_use]
  pub fn ws_endpoint(&self) -> Option<&str> {
    self.transport.endpoint()
  }

  /// Launch Chrome with `--remote-debugging-port` and communicate over WebSocket.
  ///
  /// # Errors
  ///
  /// Returns an error if the throwaway profile directory cannot be created, Chrome fails to launch or expose
  /// its WebSocket, or the first protocol handshake fails.
  pub async fn launch_ws(chromium_path: &str) -> Result<Self> {
    Box::pin(Self::launch_ws_with_flags(
      chromium_path,
      &crate::state::chrome_flags(true, &[]),
      &rustc_hash::FxHashMap::default(),
    ))
    .await
  }

  /// Launch Chrome with custom flags and communicate over WebSocket.
  ///
  /// # Errors
  ///
  /// Returns an error if the throwaway profile directory cannot be created, Chrome fails to launch or expose
  /// its WebSocket, or the first protocol handshake fails.
  pub async fn launch_ws_with_flags(
    chromium_path: &str,
    flags: &[String],
    env: &rustc_hash::FxHashMap<String, String>,
  ) -> Result<Self> {
    // Held as a `TempDir` so the dir is removed from disk when the browser
    // handle drops. `WsTransport::spawn` hands Chrome over as a process
    // group that is killed first, so Chrome dies before the directory vanishes.
    let user_data_dir = tempfile::Builder::new()
      .prefix("ferridriver-raw-")
      .tempdir()
      .map_err(|e| FerriError::Backend(format!("create user-data-dir: {e}")))?;

    let (transport, group) = Box::pin(ws::WsTransport::spawn(
      chromium_path,
      user_data_dir.path(),
      flags,
      true,
      env,
    ))
    .await?;
    Self::init(Arc::new(transport), Some(group), Some(user_data_dir)).await
  }

  /// Launch Chrome over WebSocket with a caller-supplied
  /// `--user-data-dir`. See `launch_with_flags_in_dir` on the pipe
  /// flavour for the persistence rationale.
  ///
  /// # Errors
  ///
  /// Returns an error if `user_data_dir` cannot be prepared, Chrome fails to launch or expose its WebSocket,
  /// or the first protocol handshake fails.
  pub async fn launch_ws_with_flags_in_dir(
    chromium_path: &str,
    flags: &[String],
    user_data_dir: &std::path::Path,
    env: &rustc_hash::FxHashMap<String, String>,
  ) -> Result<Self> {
    crate::backend::ensure_user_data_dir(Some(&user_data_dir.to_string_lossy()))?;
    let (transport, group) = Box::pin(ws::WsTransport::spawn(chromium_path, user_data_dir, flags, false, env)).await?;
    Self::init(Arc::new(transport), Some(group), None).await
  }

  /// Launch Lightpanda's CDP server and drive it over WebSocket.
  ///
  /// # Errors
  ///
  /// Returns an error if Lightpanda fails to start or listen, or the first protocol handshake fails.
  pub(crate) async fn launch_lightpanda(
    binary: &std::path::Path,
    options: lightpanda::ServeOptions<'_>,
  ) -> Result<Self> {
    let (ws_url, group) = lightpanda::serve(binary, options).await?;
    let transport = Box::pin(ws::WsTransport::connect_with_headers(&ws_url, &FxHashMap::default())).await?;
    let mut browser = Self::init_with_flavor(Arc::new(transport), Some(group), None, CdpFlavor::Lightpanda).await?;
    // `lightpanda serve` outlives a closed connection, and writes its cookie
    // jar as each context closes, not on exit.
    browser.flushes_on_close = false;
    // Lightpanda holds one browser context per connection.
    browser.connections = Some(Arc::new(connections::ContextConnections::new(
      ws_url,
      Arc::clone(&browser.version),
      Arc::clone(&browser.user_agent),
      Arc::clone(&browser.downloads_dir),
      browser.flavor,
    )));
    Ok(browser)
  }

  /// Fast-path connection for a per-context WebSocket on a single-context-per-connection
  /// server (Lightpanda). Reuses the parent browser's `version` and `downloads_dir`
  /// (avoiding a `Browser.getVersion` RTT and a throwaway `TempDir` per context) and
  /// pipelines `Target.setAutoAttach` with `Target.createBrowserContext` in a single
  /// round trip instead of six serial discovery RTTs.
  pub(crate) async fn connect_context_connection(
    ws_url: &str,
    version: Arc<str>,
    user_agent: Arc<str>,
    downloads_dir: Arc<DownloadsDir>,
    flavor: CdpFlavor,
    proxy: Option<&crate::options::ProxyConfig>,
  ) -> Result<(Self, String)> {
    let transport = Arc::new(Box::pin(ws::WsTransport::connect_with_headers(ws_url, &FxHashMap::default())).await?);
    let attached_targets: AttachedTargets = Arc::new(std::sync::Mutex::new(FxHashMap::default()));
    let spares = Arc::new(recycle::Spares::default());
    let network_registry = Arc::new(ContextNetworkRegistry::default());
    let headful = false;
    let headful_flag = Arc::new(std::sync::atomic::AtomicBool::new(headful));
    let (popup_taps, create_ledger, attach_tasks, popups) = Self::spawn_attach_listener(
      &transport,
      &downloads_dir,
      &network_registry,
      &attached_targets,
      &spares,
      headful_flag,
      flavor,
    );

    let auto_attach = ferridriver_cdp_proto::target::SetAutoAttach {
      auto_attach: true,
      wait_for_debugger_on_start: true,
      flatten: Some(true),
    };
    let proxy_server = proxy.map(crate::options::ProxyConfig::chromium_server);
    let proxy_bypass = proxy.and_then(crate::options::ProxyConfig::chromium_bypass_list);
    let create_ctx = ferridriver_cdp_proto::target::CreateBrowserContext {
      dispose_on_detach: Some(true),
      proxy_server: proxy_server.as_deref(),
      proxy_bypass_list: proxy_bypass.as_deref(),
    };
    let res = tokio::try_join!(transport.send(None, &auto_attach), transport.send(None, &create_ctx));
    let (_, ctx) = match res {
      Ok(pair) => pair,
      Err(error) => {
        attach_tasks.abort();
        let _ = transport.close().await;
        return Err(error);
      },
    };
    let raw = ctx.browser_context_id;
    if proxy.is_some() {
      spares.mark_proxied(&raw);
    }

    Ok((
      Self {
        transport,
        network_registry,
        downloads_dir,
        child: Arc::new(tokio::sync::Mutex::new(None)),
        attached_targets,
        version,
        user_agent,
        isolated_contexts: true,
        flavor,
        headful,
        default_overrides: DefaultOverrides::Apply,
        front_tab: Arc::default(),
        spares,
        attach_tasks: Arc::new(attach_tasks),
        popup_taps,
        create_ledger,
        popups,
        user_data_dir: None,
        flushes_on_close: false,
        connections: None,
        webdriver: None,
        android: None,
      },
      raw,
    ))
  }

  /// Attach to the first existing page target of a browser we just
  /// connected to, recording its session in `attached`. Returns whether
  /// one was found.
  async fn attach_first_existing_page(
    transport: &Arc<CdpTransport>,
    targets: &[ferridriver_cdp_proto::target::TargetInfo],
    attached: &mut FxHashMap<String, Option<String>>,
    no_defaults: bool,
  ) -> Result<bool> {
    let created = created_browser_contexts(transport).await?;
    for target in targets {
      if !is_default_context_page(target, &created) {
        continue;
      }
      let target_id = target.target_id.clone();
      let attach = transport
        .send(
          None,
          &ferridriver_cdp_proto::target::AttachToTarget {
            target_id: &target_id,
            flatten: Some(true),
          },
        )
        .await?;
      let sid = Some(attach.session_id);
      Box::pin(Self::enable_domains(
        transport,
        sid.as_deref(),
        None,
        false,
        None,
        CdpFlavor::Chromium,
        no_defaults,
      ))
      .await?;
      attached.insert(target_id, sid);
      return Ok(true);
    }
    Ok(false)
  }

  /// Connect to a running Chrome instance via WebSocket URL.
  ///
  /// # Errors
  ///
  /// Returns an error if the WebSocket connection fails or the first protocol handshake fails.
  pub async fn connect(ws_url: &str) -> Result<Self> {
    Self::connect_with_headers(ws_url, &FxHashMap::default()).await
  }

  pub(crate) async fn connect_owned_webdriver(
    ws_url: &str,
    headers: &FxHashMap<String, String>,
    session: Arc<dyn crate::backend::common::OwnedResource>,
  ) -> Result<Self> {
    let mut browser = Self::connect_with_headers(ws_url, headers).await?;
    browser.webdriver = Some(session);
    Ok(browser)
  }

  /// Give a connected browser that has no page a blank one in its default
  /// context, set up and resumed on the session auto-attach gave it.
  async fn open_blank_page(
    transport: &Arc<CdpTransport>,
    create_ledger: &Arc<CreateLedger>,
    attached: &mut FxHashMap<String, Option<String>>,
    no_defaults: bool,
  ) -> Result<()> {
    // Same ledger bracket as `new_page` — auto-attach is armed, so
    // this created target must not be mistaken for a noopener popup.
    // Tapped before the create: the attach event can beat its response.
    let mut attach_events = transport.tap_event_methods(&["Target.attachedToTarget"], None);
    create_ledger.begin_create();
    let create_result = transport
      .send(
        None,
        &ferridriver_cdp_proto::target::CreateTarget {
          url: "about:blank",
          browser_context_id: None,
          width: None,
          height: None,
          background: None,
          new_window: None,
        },
      )
      .await;
    let target_id = match &create_result {
      Ok(r) => r.target_id.clone(),
      Err(_) => String::new(),
    };
    create_ledger.end_create(if target_id.is_empty() { None } else { Some(&target_id) });
    create_result?;
    // Auto-attach parked the new target on waitForDebuggerOnStart, on a
    // session of its own. That is the session to set up and resume: a
    // second session attached by hand can run commands, but resuming
    // there leaves the page frozen, never painting and never answering
    // a navigation.
    let tid = target_id.clone();
    let sid = tokio::time::timeout(Duration::from_secs(30), async move {
      while let Some(event) = attach_events.recv().await {
        if let Some(params) = event.get("params")
          && params
            .get("targetInfo")
            .and_then(|info| info.get("targetId"))
            .and_then(|v| v.as_str())
            == Some(tid.as_str())
        {
          return Ok(params.get("sessionId").and_then(|v| v.as_str()).map(String::from));
        }
      }
      Err(FerriError::target_closed(Some(
        "CDP event channel closed while waiting for Target.attachedToTarget".into(),
      )))
    })
    .await
    .map_err(|_| FerriError::timeout(format!("auto-attach of target {target_id}"), 30_000))??;
    Box::pin(Self::enable_domains(
      transport,
      sid.as_deref(),
      None,
      false,
      None,
      CdpFlavor::Chromium,
      no_defaults,
    ))
    .await?;
    let _ = transport
      .send(
        sid.as_deref(),
        &ferridriver_cdp_proto::runtime::RunIfWaitingForDebugger {},
      )
      .await;
    attached.insert(target_id, sid);
    Ok(())
  }

  pub(crate) async fn connect_with_headers(ws_url: &str, headers: &FxHashMap<String, String>) -> Result<Self> {
    Self::connect_with_options(ws_url, headers, None, false).await
  }

  pub(crate) async fn connect_with_options(
    ws_url: &str,
    headers: &FxHashMap<String, String>,
    downloads_path: Option<&std::path::Path>,
    no_defaults: bool,
  ) -> Result<Self> {
    Self::connect_opening(ws_url, headers, true, downloads_path, no_defaults).await
  }

  /// Connect, and with `open_default_page` give a browser with no page a
  /// blank one in its default context. A connection that only exists to
  /// hold a context of its own opens none: on a server with one context
  /// per connection, that page would take the context's place.
  pub(crate) async fn connect_opening(
    ws_url: &str,
    headers: &FxHashMap<String, String>,
    open_default_page: bool,
    downloads_path: Option<&std::path::Path>,
    no_defaults: bool,
  ) -> Result<Self> {
    let transport = Arc::new(Box::pin(ws::WsTransport::connect_with_headers(ws_url, headers)).await?);

    // Capture product version for `browser.version()` and enable target discovery
    // in one pipelined RTT (CDP executes root commands in FIFO order).
    let (version_resp, _) = tokio::try_join!(
      transport.send(None, &ferridriver_cdp_proto::browser::GetVersion {}),
      transport.send(
        None,
        &ferridriver_cdp_proto::target::SetDiscoverTargets { discover: true },
      ),
    )?;
    let user_agent: Arc<str> = Arc::from(version_resp.user_agent.as_str());
    let version: Arc<str> = if version_resp.product.is_empty() {
      Arc::from("Unknown")
    } else {
      Arc::from(version_resp.product.as_str())
    };
    let headful = !version.starts_with("HeadlessChrome");
    let isolated_contexts = !version_resp.user_agent.contains("Android");

    let downloads_dir = downloads_dir_for(downloads_path)?;
    let attached_targets: AttachedTargets = Arc::new(std::sync::Mutex::new(FxHashMap::default()));
    let spares = Arc::new(recycle::Spares::default());
    let network_registry = Arc::new(ContextNetworkRegistry::default());
    let headful_flag = Arc::new(std::sync::atomic::AtomicBool::new(headful));
    let (popup_taps, create_ledger, attach_tasks, popups) = Self::spawn_attach_listener(
      &transport,
      &downloads_dir,
      &network_registry,
      &attached_targets,
      &spares,
      headful_flag,
      CdpFlavor::Chromium,
    );

    // CDP can emit attachedToTarget before setAutoAttach replies. The
    // listener already owns its tap; pipeline setAutoAttach and getTargets in
    // one RTT so attach-time discovery pays one round trip instead of two.
    let (_, result) = tokio::try_join!(
      transport.send(
        None,
        &ferridriver_cdp_proto::target::SetAutoAttach {
          auto_attach: true,
          wait_for_debugger_on_start: true,
          flatten: Some(true),
        },
      ),
      transport.send(None, &ferridriver_cdp_proto::target::GetTargets {}),
    )?;

    let mut attached = FxHashMap::default();
    let found_page =
      Self::attach_first_existing_page(&transport, &result.target_infos, &mut attached, no_defaults).await?;

    // If no existing page, create one
    if !found_page && open_default_page {
      Self::open_blank_page(&transport, &create_ledger, &mut attached, no_defaults).await?;
    }

    // Hand the targets discovered above to the shared cache the attach
    // listener prunes.
    *attached_targets
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = attached;

    Ok(Self {
      transport,
      network_registry,
      downloads_dir,
      child: Arc::new(tokio::sync::Mutex::new(None)),
      attached_targets,
      version,
      user_agent,
      isolated_contexts,
      flavor: CdpFlavor::Chromium,
      headful,
      default_overrides: DefaultOverrides::from_no_defaults(no_defaults),
      front_tab: Arc::default(),
      spares,
      attach_tasks: Arc::new(attach_tasks),
      popup_taps,
      create_ledger,
      popups,
      user_data_dir: None,
      flushes_on_close: false,
      connections: None,
      webdriver: None,
      android: None,
    })
  }
}
