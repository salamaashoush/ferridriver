//! `ferridriver annotate [url]` — launch or attach to a headed Chromium browser
//! with the live visual UI annotation HUD (Mode B) enabled and optional
//! loopback discovery + co-hosted Streamable HTTP MCP server.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use ferridriver::annotate::{
  AnnotateDiscoveryDescriptor, AnnotateOptions, AnnotationBatch, AnnotationStore, BatchNotifyFn,
  is_loopback_ws_endpoint, remove_discovery_descriptor, write_discovery_descriptor,
};
use ferridriver::backend::BackendKind;
use ferridriver::options::{BrowserKind, ConnectOverCdpOptions, LaunchPlan};
use ferridriver::state::{BrowserState, ConnectMode};
use ferridriver::{Browser, BrowserType};
use ferridriver_config::FerridriverConfig;
use ferridriver_mcp::McpServer;
use ferridriver_mcp::mcp::{HttpClient, HttpOptions, Served, serve_http_on_listener};
use ferridriver_session::{Registry, SessionClient};

use crate::cli;
use crate::commands::script_setup;
use crate::ui;

const DEFAULT_ARTIFACT_DIR: &str = ".ferridriver/artifacts";

/// RAII guard that removes our PID-owned runtime discovery descriptor on exit,
/// error, or drop.
struct DiscoveryGuard {
  pid: u32,
  active: bool,
}

impl DiscoveryGuard {
  fn register(desc: &AnnotateDiscoveryDescriptor) -> anyhow::Result<Option<Self>> {
    if !is_loopback_ws_endpoint(&desc.ws_endpoint) {
      return Ok(None);
    }
    write_discovery_descriptor(desc).context("writing annotate runtime discovery descriptor")?;
    Ok(Some(Self {
      pid: desc.pid,
      active: true,
    }))
  }

  fn cleanup(&mut self) {
    if self.active {
      remove_discovery_descriptor(self.pid);
      self.active = false;
    }
  }
}

impl Drop for DiscoveryGuard {
  fn drop(&mut self) {
    self.cleanup();
  }
}

struct AcquiredBrowser {
  browser: Browser,
  ws_endpoint: String,
  closed: futures::future::BoxFuture<'static, ()>,
  owns_browser: bool,
}

struct CoHostedMcp {
  addr: SocketAddr,
  shutdown: tokio::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
  task: tokio::task::JoinHandle<anyhow::Result<Served>>,
}

impl CoHostedMcp {
  async fn stop(self) -> anyhow::Result<()> {
    let cancel = self.shutdown.lock().await.take();
    if let Some(cancel) = cancel {
      cancel();
    }
    match self.task.await {
      Ok(Ok(served)) => served.into_result(),
      Ok(Err(err)) => Err(err),
      Err(join_err) => Err(anyhow::anyhow!("co-hosted MCP task failed: {join_err}")),
    }
  }
}

pub(crate) async fn run(config: FerridriverConfig, args: cli::AnnotateArgs) -> anyhow::Result<()> {
  let acquired = Box::pin(acquire_browser(&config, &args)).await?;
  let output_dir = args
    .output_dir
    .clone()
    .unwrap_or_else(|| PathBuf::from(DEFAULT_ARTIFACT_DIR));

  let page = Box::pin(acquired.browser.page())
    .await
    .context("acquiring active page in annotation browser")?;

  if let Some(ref url) = args.url {
    page.goto(url).await.with_context(|| format!("navigating to {url}"))?;
  }

  let effective_url = match page.url() {
    url if !url.is_empty() => url,
    _ => args.url.clone().unwrap_or_else(|| "about:blank".to_string()),
  };

  let store = Arc::new(AnnotationStore::new());
  let on_batch: BatchNotifyFn = Arc::new(|batch| {
    ui::note(&format_batch_queued_line(batch));
  });
  let annotate_options = AnnotateOptions {
    prompt: args.prompt.clone(),
    workspace_root: std::env::current_dir().ok(),
    artifact_dir: Some(output_dir.clone()),
    ..AnnotateOptions::default()
  };

  Box::pin(page.enable_annotations(annotate_options, Some(store), Some(on_batch)))
    .await
    .context("enabling live visual annotation HUD")?;

  let descriptor = AnnotateDiscoveryDescriptor {
    ws_endpoint: acquired.ws_endpoint.clone(),
    pid: std::process::id(),
    url: effective_url.clone(),
    started_at_ms: now_ms(),
  };

  let mut discovery_guard = match DiscoveryGuard::register(&descriptor) {
    Ok(guard) => guard,
    Err(err) => {
      page.disable_annotations().await;
      if acquired.owns_browser {
        let _ = acquired.browser.close().await;
      }
      return Err(err);
    },
  };

  let mut co_hosted_mcp = if let Some(port) = args.mcp_port {
    match Box::pin(start_co_hosted_mcp(config, acquired.ws_endpoint.clone(), port)).await {
      Ok(mcp) => Some(mcp),
      Err(err) => {
        page.disable_annotations().await;
        if let Some(ref mut guard) = discovery_guard {
          guard.cleanup();
        }
        if acquired.owns_browser {
          let _ = acquired.browser.close().await;
        }
        return Err(err);
      },
    }
  } else {
    None
  };

  print_startup_banner(
    &effective_url,
    &output_dir,
    discovery_guard.is_some(),
    co_hosted_mcp.as_ref().map(|m| m.addr),
  );

  let (reason, mcp_result) = wait_for_exit(acquired.closed, &mut co_hosted_mcp).await;
  ui::note(&format!("{reason}; cleaning up annotation session"));

  let mut final_err: Option<anyhow::Error> = mcp_result.err();
  if let Some(mcp) = co_hosted_mcp
    && let Err(err) = mcp.stop().await
    && final_err.is_none()
  {
    final_err = Some(err);
  }

  page.disable_annotations().await;
  if let Some(ref mut guard) = discovery_guard {
    guard.cleanup();
  }
  if acquired.owns_browser
    && let Err(err) = acquired.browser.close().await
  {
    tracing::debug!(%err, "closing launched annotation browser");
  }

  match final_err {
    Some(err) => Err(err),
    None => Ok(()),
  }
}

async fn acquire_browser(config: &FerridriverConfig, args: &cli::AnnotateArgs) -> anyhow::Result<AcquiredBrowser> {
  let (browser, owns_browser, fallback_ws) = if let Some(ref ws_url) = args.ws_endpoint {
    let browser = Box::pin(
      BrowserType::with_backend(BrowserKind::Chromium, BackendKind::CdpWs)
        .connect_over_cdp(ws_url, ConnectOverCdpOptions::default()),
    )
    .await
    .with_context(|| format!("connecting to CDP endpoint {ws_url}"))?;
    (browser, false, Some(ws_url.clone()))
  } else if let Some(ref session_id) = args.attach {
    let ws_url = resolve_session_cdp_ws(session_id).await?;
    let browser = Box::pin(
      BrowserType::with_backend(BrowserKind::Chromium, BackendKind::CdpWs)
        .connect_over_cdp(&ws_url, ConnectOverCdpOptions::default()),
    )
    .await
    .with_context(|| format!("connecting to session '{session_id}' at {ws_url}"))?;
    (browser, false, Some(ws_url))
  } else if args.auto_connect {
    let channel = args.browser_channel.clone().unwrap_or_else(|| "chrome".to_string());
    let user_data_dir = args
      .user_data_dir
      .clone()
      .or_else(|| config.mcp.browser.user_data_dir.clone());
    let plan = LaunchPlan {
      backend: BackendKind::CdpWs,
      kind: BrowserKind::Chromium,
      headless: false,
      default_viewport: None,
      ..LaunchPlan::default()
    };
    let mut state = BrowserState::with_plan(
      ConnectMode::AutoConnect {
        channel: channel.clone(),
        user_data_dir,
      },
      plan,
    );
    Box::pin(state.ensure_browser())
      .await
      .with_context(|| format!("auto-connecting to running {channel} via DevToolsActivePort"))?;
    (Browser::from_state(state), false, None)
  } else {
    let executable_path = args
      .executable_path
      .clone()
      .or_else(|| config.mcp.browser.executable_path.clone());
    let user_data_dir = args
      .user_data_dir
      .clone()
      .or_else(|| config.mcp.browser.user_data_dir.clone());
    let plan = LaunchPlan {
      backend: BackendKind::CdpWs,
      kind: BrowserKind::Chromium,
      headless: false,
      executable_path,
      args: config.mcp.chrome_args(),
      channel: args.browser_channel.clone(),
      user_data_dir,
      default_viewport: None,
      ..LaunchPlan::default()
    };
    let mut state = BrowserState::with_plan(ConnectMode::Launch, plan);
    Box::pin(state.ensure_browser())
      .await
      .context("launching headed Chromium over CDP WebSocket")?;
    (Browser::from_state(state), true, None)
  };

  let (ws_endpoint, closed) = {
    let default_ctx = browser.default_context();
    let state = browser.state().read().await;
    let key = state.session_key(default_ctx.name());
    let plan = state
      .page_open_plan(&key)
      .context("inspecting launched Chromium browser plan")?;
    let ws = plan
      .browser
      .cdp_ws_endpoint()
      .map(str::to_owned)
      .or(fallback_ws)
      .ok_or_else(|| anyhow::anyhow!("Chromium browser did not expose a CDP WebSocket endpoint"))?;
    let closed = plan.browser.closed();
    (ws, closed)
  };

  Ok(AcquiredBrowser {
    browser,
    ws_endpoint,
    closed,
    owns_browser,
  })
}

async fn resolve_session_cdp_ws(session_id: &str) -> anyhow::Result<String> {
  let registry = Registry::open().context("opening ferridriver session registry")?;
  let descriptor = registry
    .get(session_id)
    .with_context(|| format!("looking up session '{session_id}'"))?
    .ok_or_else(|| {
      anyhow::anyhow!("session '{session_id}' not found (run `ferridriver session list` to inspect active sessions)")
    })?;

  // Probe liveness before trusting the registry entry.
  let _client = SessionClient::attach(&registry, session_id)
    .await
    .with_context(|| format!("attaching to session '{session_id}'"))?;

  descriptor
    .metadata
    .as_ref()
    .and_then(|meta| meta.get("cdpWsEndpoint"))
    .and_then(serde_json::Value::as_str)
    .map(str::to_owned)
    .ok_or_else(|| {
      anyhow::anyhow!(
        "session '{session_id}' does not expose a Chromium CDP WebSocket endpoint \
         (it may be running over cdp-pipe or a non-Chromium backend). \
         Reopen it with `ferridriver session open {session_id} --headed --backend cdp-ws` \
         or run `ferridriver annotate` directly."
      )
    })
}

async fn start_co_hosted_mcp(
  mut config: FerridriverConfig,
  ws_endpoint: String,
  port: u16,
) -> anyhow::Result<CoHostedMcp> {
  let sidecars = script_setup::sidecar_specs(&config);
  let extensions = config.extension_specs();
  let extension_policy = config.extensions.policy();
  let extension_settings = config.extensions.settings();
  let test_config = config.test.clone();
  let scripting = std::mem::take(&mut config.scripting);

  config.mcp.annotate = Some(true);
  config.mcp.browser.browser = Some(BrowserKind::Chromium);
  config.mcp.browser.backend = Some(BackendKind::CdpWs);
  config.mcp.browser.headless = Some(false);

  let caps = ferridriver_script::ScriptCaps::from_scripting(&scripting)
    .with_extension_policy(extension_policy)
    .with_extension_settings(extension_settings);
  let mcp_config: Arc<dyn ferridriver_mcp::McpServerConfig> = Arc::new(config);

  let mut server = McpServer::with_options(
    ConnectMode::ConnectUrl(ws_endpoint),
    BackendKind::CdpWs,
    false,
    Arc::clone(&mcp_config),
  )
  .with_script_caps(caps)
  .with_sidecars(sidecars)
  .with_test_config(test_config);
  server.load_extensions(&extensions).await;

  let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
    .await
    .with_context(|| format!("binding co-hosted MCP HTTP server on 127.0.0.1:{port}"))?;
  let addr = listener
    .local_addr()
    .context("reading bound co-hosted MCP HTTP address")?;

  let options = HttpOptions {
    host: IpAddr::V4(Ipv4Addr::LOCALHOST),
    port: addr.port(),
    ..Default::default()
  };
  let shutdown_token = options.shutdown.clone();
  let cancel: Box<dyn FnOnce() + Send> = Box::new(move || shutdown_token.cancel());

  let task = tokio::spawn(async move {
    Box::pin(serve_http_on_listener(
      listener,
      vec![HttpClient { token: None, server }],
      options,
    ))
    .await
  });

  Ok(CoHostedMcp {
    addr,
    shutdown: tokio::sync::Mutex::new(Some(cancel)),
    task,
  })
}

async fn wait_for_exit(
  browser_closed: futures::future::BoxFuture<'static, ()>,
  co_hosted_mcp: &mut Option<CoHostedMcp>,
) -> (&'static str, anyhow::Result<()>) {
  let signal = shutdown_signal();
  tokio::pin!(signal);
  tokio::pin!(browser_closed);

  if let Some(mcp) = co_hosted_mcp.as_mut() {
    tokio::select! {
      reason = &mut signal => (reason, Ok(())),
      () = &mut browser_closed => ("browser closed", Ok(())),
      join_res = &mut mcp.task => {
        // Take ownership so cleanup does not double-await the already completed JoinHandle.
        let _ = co_hosted_mcp.take();
        let outcome = match join_res {
          Ok(Ok(served)) => served.into_result(),
          Ok(Err(err)) => Err(err),
          Err(join_err) => Err(anyhow::anyhow!("co-hosted MCP task failed: {join_err}")),
        };
        ("co-hosted MCP server stopped", outcome)
      },
    }
  } else {
    tokio::select! {
      reason = &mut signal => (reason, Ok(())),
      () = &mut browser_closed => ("browser closed", Ok(())),
    }
  }
}

async fn shutdown_signal() -> &'static str {
  #[cfg(unix)]
  {
    use tokio::signal::unix::{SignalKind, signal};
    let Ok(mut term) = signal(SignalKind::terminate()) else {
      let _ = tokio::signal::ctrl_c().await;
      return "received Ctrl-C";
    };
    tokio::select! {
      _ = term.recv() => "received SIGTERM",
      _ = tokio::signal::ctrl_c() => "received Ctrl-C",
    }
  }
  #[cfg(not(unix))]
  {
    let _ = tokio::signal::ctrl_c().await;
    "received Ctrl-C"
  }
}

fn format_batch_queued_line(batch: &AnnotationBatch) -> String {
  let pin_count = batch.pins.len();
  let pin_word = if pin_count == 1 { "pin" } else { "pins" };
  let artifact_ref = batch
    .annotated_image_uri
    .as_deref()
    .or(batch.before_clean_uri.as_deref())
    .map(str::to_string)
    .or_else(|| {
      batch
        .annotated_image_path
        .as_deref()
        .or(batch.before_clean_path.as_deref())
        .map(|p| p.display().to_string())
    });
  match artifact_ref {
    Some(artifact) => format!(
      "Queued {} ({pin_count} {pin_word}) -> {artifact} — ready for your agent via 'ferridriver mcp'",
      batch.id
    ),
    None => format!(
      "Queued {} ({pin_count} {pin_word}) — ready for your agent via 'ferridriver mcp'",
      batch.id
    ),
  }
}

fn print_startup_banner(url: &str, output_dir: &Path, discovery_registered: bool, mcp_addr: Option<SocketAddr>) {
  if ui::quiet() || ui::json() {
    return;
  }
  ui::stderrln!("{}", ui::header("ferridriver annotate"));
  ui::stderrln!("{}", ui::kv("URL", &ui::url(url)));
  ui::stderrln!("{}", ui::kv("Artifacts", &ui::path(&output_dir.display().to_string())));
  if discovery_registered {
    ui::stderrln!(
      "{}",
      ui::kv(
        "Discovery",
        "active (0600 loopback descriptor — separate 'ferridriver mcp --annotate' sessions auto-discover)"
      )
    );
  } else {
    ui::stderrln!(
      "{}",
      ui::kv("Discovery", "skipped (remote CDP endpoint; loopback-only discovery)")
    );
  }
  if let Some(addr) = mcp_addr {
    ui::stderrln!("{}", ui::kv("MCP HTTP", &ui::url(&format!("http://{addr}/mcp"))));
  }
  ui::stderrln!();
  ui::stderrln!("  {} Toggle annotation HUD", ui::bold("Alt+Shift+A"));
  ui::stderrln!(
    "  {} Interact with the page underneath (passthrough)",
    ui::bold("Hold Alt")
  );
  ui::stderrln!("  {} Stop and clean up", ui::bold("Ctrl-C"));
  ui::stderrln!();
}

fn now_ms() -> u64 {
  let millis = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .ok()
    .map_or(0, |d| d.as_millis());
  u64::try_from(millis).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
  use super::*;
  use clap::Parser as _;
  use ferridriver::annotate::{
    Annotation, AnnotationBatchState, AnnotationIntent, AnnotationKind, PinTarget, ViewportRect,
  };

  #[test]
  fn cli_parses_annotate_with_url() {
    let parsed =
      cli::Cli::try_parse_from(["ferridriver", "annotate", "http://localhost:3000"]).expect("parse annotate with url");
    let cli::Command::Annotate(args) = parsed.command else {
      panic!("expected Command::Annotate");
    };
    assert_eq!(args.url.as_deref(), Some("http://localhost:3000"));
    assert!(!args.auto_connect);
    assert!(args.attach.is_none());
    assert!(args.ws_endpoint.is_none());
    assert!(args.mcp_port.is_none());
    assert!(args.output_dir.is_none());
    assert!(args.prompt.is_none());
  }

  #[test]
  fn cli_parses_annotate_auto_connect_and_channel() {
    let bare =
      cli::Cli::try_parse_from(["ferridriver", "annotate", "--auto-connect"]).expect("parse annotate --auto-connect");
    let cli::Command::Annotate(args) = bare.command else {
      panic!("expected Command::Annotate");
    };
    assert!(args.auto_connect);
    assert!(args.url.is_none());
    assert!(args.browser_channel.is_none());

    let with_url = cli::Cli::try_parse_from([
      "ferridriver",
      "annotate",
      "--auto-connect",
      "--browser-channel",
      "canary",
      "http://localhost:3000",
    ])
    .expect("parse annotate --auto-connect with url and channel");
    let cli::Command::Annotate(args) = with_url.command else {
      panic!("expected Command::Annotate");
    };
    assert!(args.auto_connect);
    assert_eq!(args.browser_channel.as_deref(), Some("canary"));
    assert_eq!(args.url.as_deref(), Some("http://localhost:3000"));
  }

  #[test]
  fn cli_parses_annotate_attach_ws_endpoint_and_options() {
    let attach = cli::Cli::try_parse_from([
      "ferridriver",
      "annotate",
      "--attach",
      "dev",
      "--mcp-port",
      "8080",
      "--output-dir",
      "./out/ann",
      "--prompt",
      "Review spacing",
    ])
    .expect("parse annotate --attach");
    let cli::Command::Annotate(args) = attach.command else {
      panic!("expected Command::Annotate");
    };
    assert_eq!(args.attach.as_deref(), Some("dev"));
    assert_eq!(args.mcp_port, Some(8080));
    assert_eq!(args.output_dir.as_deref(), Some(Path::new("./out/ann")));
    assert_eq!(args.prompt.as_deref(), Some("Review spacing"));

    let ws = cli::Cli::try_parse_from([
      "ferridriver",
      "annotate",
      "--ws-endpoint",
      "ws://127.0.0.1:9222/devtools/browser/abc",
      "--executable-path",
      "/usr/bin/chromium",
    ])
    .expect("parse annotate --ws-endpoint");
    let cli::Command::Annotate(args) = ws.command else {
      panic!("expected Command::Annotate");
    };
    assert_eq!(
      args.ws_endpoint.as_deref(),
      Some("ws://127.0.0.1:9222/devtools/browser/abc")
    );
    assert_eq!(args.executable_path.as_deref(), Some("/usr/bin/chromium"));
  }

  #[test]
  fn cli_rejects_conflicting_annotate_connection_flags() {
    assert!(cli::Cli::try_parse_from(["ferridriver", "annotate", "--auto-connect", "--attach", "dev"]).is_err());
    assert!(
      cli::Cli::try_parse_from([
        "ferridriver",
        "annotate",
        "--auto-connect",
        "--ws-endpoint",
        "ws://127.0.0.1:9222/devtools/browser/abc",
      ])
      .is_err()
    );
    assert!(
      cli::Cli::try_parse_from([
        "ferridriver",
        "annotate",
        "--attach",
        "dev",
        "--ws-endpoint",
        "ws://127.0.0.1:9222/devtools/browser/abc",
      ])
      .is_err()
    );
  }

  #[test]
  fn format_batch_queued_line_formats_pins_and_artifact_uri() {
    let make_pin = |number: u32| Annotation {
      id: format!("pin_{number}"),
      number,
      kind: AnnotationKind::Element,
      intent: AnnotationIntent::Fix,
      note: "Fix alignment".to_string(),
      trusted_human_input: true,
      target: PinTarget {
        tag: "button".to_string(),
        rect: ViewportRect {
          x: 10.0,
          y: 20.0,
          width: 100.0,
          height: 40.0,
        },
        ..PinTarget::default()
      },
      source: None,
      css: None,
      causal: None,
      setup_steps: Vec::new(),
      drop_crop_artifact: None,
      created_at_ms: 1_700_000_000_000,
    };

    let batch = AnnotationBatch {
      id: "ann_01".to_string(),
      state: AnnotationBatchState::Pending,
      url: "http://localhost:3000/".to_string(),
      title: "App".to_string(),
      viewport_width: 1280.0,
      viewport_height: 720.0,
      device_pixel_ratio: 1.0,
      prompt: None,
      pins: vec![make_pin(1), make_pin(2)],
      before_clean_path: None,
      annotated_image_path: None,
      before_clean_uri: None,
      annotated_image_uri: Some("artifact://annotations/ann_01/annotated.png".to_string()),
      tampered: false,
      created_at_ms: 1_700_000_000_000,
      console_error_baseline: 0,
      page_error_baseline: 0,
      last_verification: None,
    };

    assert_eq!(
      format_batch_queued_line(&batch),
      "Queued ann_01 (2 pins) -> artifact://annotations/ann_01/annotated.png — ready for your agent via 'ferridriver mcp'"
    );

    let single_pin = AnnotationBatch {
      pins: vec![make_pin(1)],
      annotated_image_uri: None,
      ..batch
    };
    assert_eq!(
      format_batch_queued_line(&single_pin),
      "Queued ann_01 (1 pin) — ready for your agent via 'ferridriver mcp'"
    );
  }
}
