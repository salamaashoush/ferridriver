//! `ferridriver annotate [url]` — launch or attach to a headed browser
//! with the live visual UI annotation HUD (Mode B) enabled and optional
//! loopback discovery + co-hosted Streamable HTTP MCP server.

use ferridriver_annotate::PageAnnotations as _;
use std::fmt::Write as _;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use ferridriver::backend::BackendKind;
use ferridriver::options::{BrowserKind, ConnectOverCdpOptions, LaunchPlan};
use ferridriver::state::{BrowserState, ConnectMode};
use ferridriver::{Browser, BrowserType};
use ferridriver_annotate::{
  AnnotateDiscoveryDescriptor, AnnotateEventDescriptor, AnnotateOptions, AnnotationBatch, AnnotationStore,
  BatchNotifyFn, Feedback, Inbox, format_batch_markdown, is_loopback_ws_endpoint, read_live_event_descriptor,
  remove_discovery_descriptor, write_discovery_descriptor,
};
use ferridriver_config::FerridriverConfig;
use ferridriver_mcp::McpServer;
use ferridriver_mcp::mcp::{HttpClient, HttpOptions, Served, serve_http_on_listener};
use ferridriver_mcp::server::EventBridgeHandle;
use ferridriver_session::{Registry, SessionClient};

use crate::cli;
use crate::commands::script_setup;
use crate::ui;

const DEFAULT_ARTIFACT_DIR: &str = ".ferridriver/artifacts";
const WAIT_DESCRIPTOR_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
const WAIT_DESCRIPTOR_POLL_INTERVAL: Duration = Duration::from_millis(100);
const WAIT_MAX_CHUNK_MS: u64 = 60_000;
const REMOTE_WAIT_MAX_CHUNK_MS: u64 = 300_000;
const WAIT_REQUEST_TIMEOUT_GRACE: Duration = Duration::from_secs(10);
const REMOTE_INIT_TIMEOUT: Duration = Duration::from_secs(30);
const MCP_PROTOCOL_VERSION: &str = "2025-11-25";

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
  /// Where other processes can attach: Chromium only.
  ws_endpoint: Option<String>,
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
  if let Some(cli::AnnotateSubcommand::Wait(wait_args)) = args.subcommand {
    return run_wait(wait_args).await;
  }

  let kind = browser_to_annotate(&config, &args)?;
  let acquired = Box::pin(acquire_browser(&config, &args, kind)).await?;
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

  let bridge = Bridge::default();
  let (store, inbox, on_batch) = open_store(&output_dir, &bridge);
  match EventBridgeHandle::start("window".to_owned(), Some(Arc::clone(&store))).await {
    Ok(started) => {
      let _ = bridge.set(started);
    },
    Err(err) => ui::note(&ui::warning(&format!(
      "`annotate wait` cannot reach this window: {err}"
    ))),
  }
  let annotate_options = AnnotateOptions {
    prompt: args.prompt.clone(),
    workspace_root: std::env::current_dir().ok(),
    artifact_dir: Some(output_dir.clone()),
    ..AnnotateOptions::default()
  };

  Box::pin(page.enable_annotations(annotate_options, Some(store), Some(on_batch)))
    .await
    .context("enabling live visual annotation HUD")?;

  let registered = announce(&acquired, &effective_url, inbox.as_ref());
  let mut discovery_guard = match registered {
    Ok(guard) => guard,
    Err(err) => {
      page.disable_annotations().await;
      if acquired.owns_browser {
        let _ = acquired.browser.close().await;
      }
      return Err(err);
    },
  };

  let mut co_hosted_mcp = if let (Some(port), Some(ws_endpoint)) = (args.mcp_port, acquired.ws_endpoint.clone()) {
    match Box::pin(start_co_hosted_mcp(config, ws_endpoint, port)).await {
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

/// Which browser to open or attach to, refusing what cannot work before anything is launched.
fn browser_to_annotate(config: &FerridriverConfig, args: &cli::AnnotateArgs) -> anyhow::Result<BrowserKind> {
  let attaches = args.auto_connect || args.attach.is_some() || args.ws_endpoint.is_some();
  let kind = match args.browser {
    Some(kind) => kind,
    None if attaches => BrowserKind::Chromium,
    None => config.mcp.browser.browser.unwrap_or(BrowserKind::Chromium),
  };
  if kind == BrowserKind::Lightpanda {
    anyhow::bail!("Lightpanda draws nothing, so its pages cannot be annotated");
  }
  if kind != BrowserKind::Chromium && args.mcp_port.is_some() {
    anyhow::bail!(
      "--mcp-port shares the window over Chromium's protocol; for {name} run `ferridriver mcp --browser {name} --annotate` instead",
      name = kind.name()
    );
  }
  Ok(kind)
}

/// Let MCP servers on this machine find the window, where they can attach to it.
fn announce(acquired: &AcquiredBrowser, url: &str, inbox: Option<&Inbox>) -> anyhow::Result<Option<DiscoveryGuard>> {
  let Some(ref ws_endpoint) = acquired.ws_endpoint else {
    return Ok(None);
  };
  DiscoveryGuard::register(&AnnotateDiscoveryDescriptor {
    ws_endpoint: ws_endpoint.clone(),
    pid: std::process::id(),
    url: url.to_owned(),
    started_at_ms: now_ms(),
    inbox: inbox.map(|inbox| inbox.dir().to_path_buf()),
  })
}

/// The window's `annotate wait` endpoint, once it is up.
type Bridge = Arc<std::sync::OnceLock<EventBridgeHandle>>;

/// Where feedback is kept, and where it is left for an MCP server of this project, which
/// picks it up now or when it starts.
fn open_store(output_dir: &Path, bridge: &Bridge) -> (Arc<AnnotationStore>, Option<Inbox>, BatchNotifyFn) {
  let inbox = std::env::current_dir().ok().map(|dir| Inbox::of_workspace(&dir));
  let store = Arc::new(AnnotationStore::open(
    &output_dir.join("annotations").join("saved").join("window.json"),
    None,
  ));
  if let Some(ref inbox) = inbox {
    store.set_outbox(inbox.clone());
  }
  let left_in = inbox.clone();
  let bridge = Arc::clone(bridge);
  let known = Arc::clone(&store);
  let publish = move |batch: &AnnotationBatch, pin: Option<&str>, markdown: String| {
    if let Some(bridge) = bridge.get() {
      let json = serde_json::to_value(batch).unwrap_or(serde_json::Value::Null);
      let _ = bridge.publish(batch.id.clone(), pin.map(str::to_owned), markdown, json);
    }
  };
  let on_batch: BatchNotifyFn = Arc::new(move |feedback| match feedback {
    Feedback::Batch(batch) => {
      publish(batch, None, format_batch_markdown(batch));
      if let Some(Err(err)) = left_in.as_ref().map(|inbox| inbox.leave_batch(batch)) {
        ui::note(&ui::warning(&format!("cannot leave {} for an agent: {err}", batch.id)));
      }
      ui::note(&format_batch_queued_line(batch));
    },
    Feedback::Reply(reply) => {
      if let (Some(batch), Some(message)) = (known.get(&reply.batch_id), reply.pin.thread.last()) {
        let markdown = format!(
          "# Reply on `{}` #{}\n\n{}",
          reply.batch_id, reply.pin.number, message.text
        );
        publish(&batch, Some(&reply.pin.id), markdown);
      }
      ui::note(&format!("Reply on {} #{}", reply.batch_id, reply.pin.number));
    },
  });
  (store, inbox, on_batch)
}

async fn acquire_browser(
  config: &FerridriverConfig,
  args: &cli::AnnotateArgs,
  kind: BrowserKind,
) -> anyhow::Result<AcquiredBrowser> {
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
    let chromium = kind == BrowserKind::Chromium;
    let configured = config.mcp.browser.browser.unwrap_or(BrowserKind::Chromium) == kind;
    let executable_path = args.executable_path.clone().or_else(|| {
      let path = config.mcp.browser.executable_path.clone();
      path.filter(|_| configured)
    });
    let user_data_dir = args
      .user_data_dir
      .clone()
      .or_else(|| config.mcp.browser.user_data_dir.clone());
    let plan = LaunchPlan {
      // Over a socket, so that others can attach.
      backend: if chromium {
        BackendKind::CdpWs
      } else {
        kind.default_backend()
      },
      kind,
      headless: false,
      executable_path,
      args: if chromium { config.mcp.chrome_args() } else { Vec::new() },
      channel: args.browser_channel.clone(),
      user_data_dir,
      default_viewport: None,
      ..LaunchPlan::default()
    };
    let mut state = BrowserState::with_plan(ConnectMode::Launch, plan);
    Box::pin(state.ensure_browser())
      .await
      .with_context(|| format!("launching a {} window", kind.name()))?;
    (Browser::from_state(state), true, None)
  };

  let (ws_endpoint, closed) = {
    let default_ctx = browser.default_context();
    let state = browser.state().read().await;
    let key = state.session_key(default_ctx.name());
    let plan = state.page_open_plan(&key).context("inspecting the launched browser")?;
    let ws = plan.browser.cdp_ws_endpoint().map(str::to_owned).or(fallback_ws);
    anyhow::ensure!(
      ws.is_some() || kind != BrowserKind::Chromium,
      "Chromium browser did not expose a CDP WebSocket endpoint"
    );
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
      ui::kv("Discovery", "skipped (needs a Chromium window on this machine)")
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

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct NextEventPayload {
  seq: u64,
  session: String,
  batch_id: String,
  markdown: String,
  batch: serde_json::Value,
}

#[derive(Debug, Clone)]
struct FetchedEvent {
  raw_json: String,
  payload: NextEventPayload,
}

#[derive(Debug)]
enum FetchNextOutcome {
  Event(FetchedEvent),
  NoContent,
}

fn build_loopback_http_client() -> anyhow::Result<reqwest::Client> {
  reqwest::Client::builder()
    .no_proxy()
    .redirect(reqwest::redirect::Policy::none())
    .build()
    .context("building loopback HTTP client for annotation wait")
}

fn build_remote_http_client() -> anyhow::Result<reqwest::Client> {
  reqwest::Client::builder()
    .connect_timeout(Duration::from_secs(15))
    .redirect(reqwest::redirect::Policy::none())
    .build()
    .context("building HTTP client for remote MCP annotation wait")
}

fn resolve_wait_mcp_token(cli_token: Option<&str>) -> Option<String> {
  resolve_wait_mcp_token_with_env(cli_token, std::env::var("FERRIDRIVER_MCP_TOKEN").ok().as_deref())
}

fn resolve_wait_mcp_token_with_env(cli_token: Option<&str>, env_token: Option<&str>) -> Option<String> {
  if let Some(tok) = cli_token.map(str::trim).filter(|t| !t.is_empty()) {
    return Some(tok.to_string());
  }
  env_token
    .and_then(|raw| raw.split(',').map(str::trim).find(|t| !t.is_empty()))
    .map(str::to_string)
}

struct RemoteMcpClient {
  client: reqwest::Client,
  url: String,
  token: Option<String>,
  session_id: Option<String>,
  protocol_version: Option<String>,
  next_id: u64,
}

impl RemoteMcpClient {
  fn new(client: reqwest::Client, url: String, token: Option<String>) -> Self {
    Self {
      client,
      url,
      token,
      session_id: None,
      protocol_version: None,
      next_id: 1,
    }
  }

  fn next_rpc_id(&mut self) -> u64 {
    let id = self.next_id;
    self.next_id = self.next_id.saturating_add(1);
    id
  }

  fn build_post(&self, body: &serde_json::Value, timeout: Duration) -> reqwest::RequestBuilder {
    let mut req = self
      .client
      .post(&self.url)
      .header(reqwest::header::CONTENT_TYPE, "application/json")
      .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
      .timeout(timeout);
    if let Some(ref token) = self.token {
      req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(ref sid) = self.session_id {
      req = req.header("mcp-session-id", sid);
    }
    if let Some(ref proto) = self.protocol_version {
      req = req.header("mcp-protocol-version", proto);
    }
    req.body(body.to_string())
  }

  async fn initialize(&mut self) -> anyhow::Result<()> {
    let id = self.next_rpc_id();
    let init_req = serde_json::json!({
      "jsonrpc": "2.0",
      "id": id,
      "method": "initialize",
      "params": {
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {},
        "clientInfo": {
          "name": "ferridriver-cli",
          "version": env!("CARGO_PKG_VERSION"),
        }
      }
    });
    let resp = self
      .build_post(&init_req, REMOTE_INIT_TIMEOUT)
      .send()
      .await
      .with_context(|| format!("connecting to remote MCP endpoint {}", self.url))?;

    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
      return Err(anyhow::anyhow!(
        "Remote MCP endpoint rejected authorization token (401 Unauthorized)"
      ));
    }
    if !status.is_success() {
      let body = resp.text().await.unwrap_or_default();
      let detail = body.trim();
      return if detail.is_empty() {
        Err(anyhow::anyhow!("Remote MCP initialize failed with status {status}"))
      } else {
        Err(anyhow::anyhow!(
          "Remote MCP initialize failed with status {status}: {detail}"
        ))
      };
    }

    if let Some(sid) = resp
      .headers()
      .get("mcp-session-id")
      .and_then(|v| v.to_str().ok())
      .map(str::trim)
      .filter(|s| !s.is_empty())
    {
      self.session_id = Some(sid.to_string());
    }

    let rpc = read_mcp_rpc_response(resp, id)
      .await
      .context("reading remote MCP initialize response")?;
    if let Some(err) = rpc.get("error") {
      return Err(anyhow::anyhow!("Remote MCP initialize returned error: {err}"));
    }
    if let Some(ver) = rpc
      .get("result")
      .and_then(|r| r.get("protocolVersion"))
      .and_then(serde_json::Value::as_str)
      .filter(|v| !v.is_empty())
    {
      self.protocol_version = Some(ver.to_string());
    }

    let initialized_notif = serde_json::json!({
      "jsonrpc": "2.0",
      "method": "notifications/initialized",
      "params": {}
    });
    let notif_resp = self
      .build_post(&initialized_notif, REMOTE_INIT_TIMEOUT)
      .send()
      .await
      .context("sending MCP notifications/initialized")?;
    let notif_status = notif_resp.status();
    if !notif_status.is_success() {
      let body = notif_resp.text().await.unwrap_or_default();
      let detail = body.trim();
      return if detail.is_empty() {
        Err(anyhow::anyhow!(
          "Remote MCP notifications/initialized failed with status {notif_status}"
        ))
      } else {
        Err(anyhow::anyhow!(
          "Remote MCP notifications/initialized failed with status {notif_status}: {detail}"
        ))
      };
    }
    Ok(())
  }

  async fn call_annotate_collect(
    &mut self,
    session: Option<&str>,
    timeout_ms: u64,
  ) -> anyhow::Result<serde_json::Value> {
    let id = self.next_rpc_id();
    let mut arguments = serde_json::Map::new();
    arguments.insert("action".to_string(), serde_json::Value::String("collect".to_string()));
    arguments.insert("timeout_ms".to_string(), serde_json::Value::from(timeout_ms));
    if let Some(sess) = session.map(str::trim).filter(|s| !s.is_empty()) {
      arguments.insert("session".to_string(), serde_json::Value::String(sess.to_string()));
    }

    let call_req = serde_json::json!({
      "jsonrpc": "2.0",
      "id": id,
      "method": "tools/call",
      "params": {
        "name": "annotate",
        "arguments": serde_json::Value::Object(arguments),
        "_meta": {
          "progressToken": format!("annotate-wait-{id}"),
        }
      }
    });
    let request_timeout = Duration::from_millis(timeout_ms).saturating_add(WAIT_REQUEST_TIMEOUT_GRACE);
    let resp = self
      .build_post(&call_req, request_timeout)
      .send()
      .await
      .context("calling remote MCP annotate(action='collect')")?;

    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
      return Err(anyhow::anyhow!(
        "Remote MCP endpoint rejected authorization token (401 Unauthorized)"
      ));
    }
    if !status.is_success() {
      let body = resp.text().await.unwrap_or_default();
      let detail = body.trim();
      return if detail.is_empty() {
        Err(anyhow::anyhow!(
          "Remote MCP annotate(collect) failed with status {status}"
        ))
      } else {
        Err(anyhow::anyhow!(
          "Remote MCP annotate(collect) failed with status {status}: {detail}"
        ))
      };
    }

    let rpc = read_mcp_rpc_response(resp, id)
      .await
      .context("reading remote MCP annotate(collect) response")?;
    if let Some(err) = rpc.get("error") {
      return Err(anyhow::anyhow!(
        "Remote MCP annotate(collect) returned JSON-RPC error: {err}"
      ));
    }
    rpc
      .get("result")
      .cloned()
      .ok_or_else(|| anyhow::anyhow!("Remote MCP annotate(collect) response missing `result`: {rpc}"))
  }
}

fn rpc_matches_response(val: &serde_json::Value, expected_id: u64) -> bool {
  let has_outcome = val.get("result").is_some() || val.get("error").is_some();
  if !has_outcome {
    return false;
  }
  match val.get("id").and_then(serde_json::Value::as_u64) {
    Some(id) => id == expected_id,
    None => true,
  }
}

fn consume_sse_event(data_lines: &mut Vec<String>, expected_id: u64) -> Option<serde_json::Value> {
  if data_lines.is_empty() {
    return None;
  }
  let joined = data_lines.join("\n");
  data_lines.clear();
  let trimmed = joined.trim();
  if trimmed.is_empty() {
    return None;
  }
  let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
    tracing::debug!(event = %trimmed, "ignoring non-JSON SSE frame from remote MCP");
    return None;
  };
  if rpc_matches_response(&val, expected_id) {
    return Some(val);
  }
  if val.get("method").and_then(serde_json::Value::as_str) == Some("notifications/progress") {
    tracing::debug!(?val, "received remote MCP annotate progress heartbeat");
  }
  None
}

async fn read_mcp_rpc_response(mut resp: reqwest::Response, expected_id: u64) -> anyhow::Result<serde_json::Value> {
  let content_type = resp
    .headers()
    .get(reqwest::header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok())
    .unwrap_or("")
    .to_ascii_lowercase();

  if !content_type.contains("text/event-stream") {
    let body = resp.text().await.context("reading JSON response body")?;
    let trimmed = body.trim();
    if trimmed.is_empty() {
      return Err(anyhow::anyhow!("Remote MCP endpoint returned empty response body"));
    }
    return serde_json::from_str(trimmed).context("parsing JSON-RPC response from remote MCP");
  }

  let mut raw_buf: Vec<u8> = Vec::new();
  let mut data_lines: Vec<String> = Vec::new();

  while let Some(chunk) = resp.chunk().await.context("reading SSE stream chunk")? {
    raw_buf.extend_from_slice(&chunk);
    while let Some(newline_pos) = raw_buf.iter().position(|&b| b == b'\n') {
      let mut line_bytes: Vec<u8> = raw_buf.drain(..=newline_pos).collect();
      if line_bytes.last() == Some(&b'\n') {
        line_bytes.pop();
      }
      if line_bytes.last() == Some(&b'\r') {
        line_bytes.pop();
      }
      let line = String::from_utf8_lossy(&line_bytes);
      if line.is_empty() {
        if let Some(matched) = consume_sse_event(&mut data_lines, expected_id) {
          return Ok(matched);
        }
      } else if let Some(rest) = line.strip_prefix("data:") {
        data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
      }
    }
  }

  if !raw_buf.is_empty() {
    if raw_buf.last() == Some(&b'\r') {
      raw_buf.pop();
    }
    let trailing = String::from_utf8_lossy(&raw_buf);
    if let Some(rest) = trailing.strip_prefix("data:") {
      data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
    }
  }
  if let Some(matched) = consume_sse_event(&mut data_lines, expected_id) {
    return Ok(matched);
  }

  Err(anyhow::anyhow!(
    "Remote MCP SSE stream ended before returning a JSON-RPC response"
  ))
}

fn extract_tool_result_text(result: &serde_json::Value) -> String {
  let Some(items) = result.get("content").and_then(serde_json::Value::as_array) else {
    return String::new();
  };
  let mut parts: Vec<&str> = Vec::new();
  for item in items {
    if item.get("type").and_then(serde_json::Value::as_str) == Some("text")
      && let Some(text) = item.get("text").and_then(serde_json::Value::as_str)
    {
      parts.push(text);
    }
  }
  parts.join("\n\n")
}

fn format_remote_collect_output(result: &serde_json::Value, emit_json: bool) -> anyhow::Result<String> {
  if result.get("isError").and_then(serde_json::Value::as_bool) == Some(true) {
    let message = extract_tool_result_text(result);
    let trimmed = message.trim();
    return if trimmed.is_empty() {
      Err(anyhow::anyhow!("Remote MCP annotate(collect) failed: {result}"))
    } else {
      Err(anyhow::anyhow!("{trimmed}"))
    };
  }
  if emit_json {
    let raw = serde_json::to_string(result).context("serializing remote MCP annotate result")?;
    return Ok(format!("{raw}\n"));
  }
  let text = extract_tool_result_text(result);
  let trimmed = text.trim_end_matches(['\r', '\n']);
  if trimmed.is_empty() {
    let raw = serde_json::to_string(result).context("serializing remote MCP annotate result")?;
    return Ok(format!("{raw}\n"));
  }
  Ok(format!("{trimmed}\n"))
}

fn is_remote_collect_timeout_error(err: &anyhow::Error) -> bool {
  err.to_string().to_ascii_lowercase().contains("timed out")
}

async fn run_wait_remote(
  mcp_url: &str,
  args: &cli::AnnotateWaitArgs,
  signal: &mut std::pin::Pin<&mut impl std::future::Future<Output = &'static str>>,
) -> anyhow::Result<()> {
  let client = build_remote_http_client()?;
  let token = resolve_wait_mcp_token(args.token.as_deref());
  let mut mcp = RemoteMcpClient::new(client, mcp_url.to_string(), token);

  tokio::select! {
    reason = signal.as_mut() => {
      return Err(anyhow::anyhow!("Interrupted while connecting to remote MCP endpoint ({reason})"));
    }
    res = mcp.initialize() => res?,
  }

  let timeout_secs = args.timeout.max(1);
  let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
  let emit_json = args.json || ui::json();

  loop {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
      return Err(anyhow::anyhow!(
        "Timed out waiting for remote annotation batch after {timeout_secs}s"
      ));
    }
    let remaining_ms = u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX);
    let chunk_ms = remaining_ms.clamp(1, REMOTE_WAIT_MAX_CHUNK_MS);

    let call_outcome = tokio::select! {
      reason = signal.as_mut() => {
        return Err(anyhow::anyhow!("Interrupted while waiting for remote annotation batch ({reason})"));
      }
      res = mcp.call_annotate_collect(args.session.as_deref(), chunk_ms) => res,
    };

    let result = match call_outcome {
      Ok(val) => val,
      Err(err) => {
        if is_remote_collect_timeout_error(&err) && tokio::time::Instant::now() < deadline {
          continue;
        }
        return Err(err);
      },
    };

    match format_remote_collect_output(&result, emit_json) {
      Ok(output) => {
        let mut stdout = std::io::stdout().lock();
        stdout
          .write_all(output.as_bytes())
          .context("writing remote annotation batch to stdout")?;
        stdout.flush().context("flushing stdout")?;
        return Ok(());
      },
      Err(err) => {
        if is_remote_collect_timeout_error(&err) && tokio::time::Instant::now() < deadline {
          continue;
        }
        return Err(err);
      },
    }
  }
}

async fn wait_for_event_descriptor(
  session: Option<&str>,
  signal: &mut std::pin::Pin<&mut impl std::future::Future<Output = &'static str>>,
) -> anyhow::Result<AnnotateEventDescriptor> {
  let lookup_deadline = tokio::time::Instant::now() + WAIT_DESCRIPTOR_LOOKUP_TIMEOUT;
  loop {
    if let Some(desc) = read_live_event_descriptor(session) {
      return Ok(desc);
    }
    let remaining = lookup_deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
      return Err(anyhow::anyhow!(
        "No annotation window found: open one with `ferridriver annotate <url>`, or have an agent enable annotations."
      ));
    }
    let sleep_for = remaining.min(WAIT_DESCRIPTOR_POLL_INTERVAL);
    tokio::select! {
      reason = signal.as_mut() => {
        return Err(anyhow::anyhow!("Interrupted while waiting for annotation event bridge ({reason})"));
      }
      () = tokio::time::sleep(sleep_for) => {},
    }
  }
}

async fn fetch_next_event(
  client: &reqwest::Client,
  port: u16,
  token: &str,
  after: Option<u64>,
  timeout_ms: u64,
) -> anyhow::Result<FetchNextOutcome> {
  let mut url = format!("http://127.0.0.1:{port}/next?timeout_ms={timeout_ms}");
  if let Some(after) = after {
    let _ = write!(url, "&after={after}");
  }
  let request_timeout = Duration::from_millis(timeout_ms).saturating_add(WAIT_REQUEST_TIMEOUT_GRACE);
  let response = client
    .get(&url)
    .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
    .timeout(request_timeout)
    .send()
    .await
    .map_err(|err| {
      if err.is_connect() {
        anyhow::anyhow!("Annotation event bridge on 127.0.0.1:{port} is unreachable (connection refused): {err}")
      } else {
        anyhow::anyhow!("Failed to query annotation event bridge on 127.0.0.1:{port}: {err}")
      }
    })?;

  match response.status() {
    reqwest::StatusCode::OK => {
      let raw_json = response
        .text()
        .await
        .context("reading annotation event response body")?;
      let payload: NextEventPayload =
        serde_json::from_str(&raw_json).context("parsing annotation event JSON payload")?;
      Ok(FetchNextOutcome::Event(FetchedEvent { raw_json, payload }))
    },
    reqwest::StatusCode::NO_CONTENT => Ok(FetchNextOutcome::NoContent),
    reqwest::StatusCode::UNAUTHORIZED => Err(anyhow::anyhow!(
      "Annotation event bridge rejected authorization token (401 Unauthorized)"
    )),
    status => {
      let body = response.text().await.unwrap_or_default();
      let detail = body.trim();
      if detail.is_empty() {
        Err(anyhow::anyhow!(
          "Annotation event bridge returned unexpected status {status}"
        ))
      } else {
        Err(anyhow::anyhow!(
          "Annotation event bridge returned unexpected status {status}: {detail}"
        ))
      }
    },
  }
}

fn format_wait_output(event: &FetchedEvent, emit_json: bool) -> String {
  let body = if emit_json {
    event.raw_json.trim_end_matches(['\r', '\n'])
  } else {
    event.payload.markdown.trim_end_matches(['\r', '\n'])
  };
  format!("{body}\n")
}

async fn run_wait(args: cli::AnnotateWaitArgs) -> anyhow::Result<()> {
  let signal = shutdown_signal();
  tokio::pin!(signal);

  if let Some(mcp_url) = args.mcp_url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
    return run_wait_remote(mcp_url, &args, &mut signal).await;
  }

  let desc = wait_for_event_descriptor(args.session.as_deref(), &mut signal).await?;
  let client = build_loopback_http_client()?;
  let timeout_secs = args.timeout.max(1);
  let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
  let emit_json = args.json || ui::json();

  loop {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
      return Err(anyhow::anyhow!(
        "Timed out waiting for annotation batch after {timeout_secs}s"
      ));
    }
    let remaining_ms = u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX);
    let chunk_ms = remaining_ms.clamp(1, WAIT_MAX_CHUNK_MS);

    let outcome = tokio::select! {
      reason = signal.as_mut() => {
        return Err(anyhow::anyhow!("Interrupted while waiting for annotation batch ({reason})"));
      }
      res = fetch_next_event(&client, desc.port, &desc.token, args.after, chunk_ms) => res?,
    };

    if let FetchNextOutcome::Event(event) = outcome {
      let pin_count = event
        .payload
        .batch
        .get("pins")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
      tracing::debug!(
        seq = event.payload.seq,
        session = %event.payload.session,
        batch_id = %event.payload.batch_id,
        pin_count,
        "received visual annotation event"
      );
      let output = format_wait_output(&event, emit_json);
      let mut stdout = std::io::stdout().lock();
      stdout
        .write_all(output.as_bytes())
        .context("writing annotation event to stdout")?;
      stdout.flush().context("flushing stdout")?;
      return Ok(());
    }
  }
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
  use ferridriver_annotate::{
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
      author: None,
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
      page_url: None,
      drop_crop_artifact: None,
      before_clean_path: None,
      baseline: None,
      related: Vec::new(),
      edits: Vec::new(),
      proposed_image_uri: None,
      strokes: Vec::new(),
      status: ferridriver_annotate::PinStatus::default(),
      thread: Vec::new(),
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

  #[test]
  fn cli_parses_annotate_wait_args() {
    let parsed = cli::Cli::try_parse_from([
      "ferridriver",
      "annotate",
      "wait",
      "--session",
      "default",
      "--after",
      "2",
      "--timeout",
      "30",
      "--json",
    ])
    .expect("parse annotate wait");
    assert!(!parsed.reads_config());
    assert!(!parsed.sweeps_stale_browsers());
    let cli::Command::Annotate(args) = parsed.command else {
      panic!("expected Command::Annotate");
    };
    assert!(args.url.is_none());
    let Some(cli::AnnotateSubcommand::Wait(wait_args)) = args.subcommand else {
      panic!("expected AnnotateSubcommand::Wait");
    };
    assert_eq!(wait_args.session.as_deref(), Some("default"));
    assert_eq!(wait_args.after, Some(2));
    assert_eq!(wait_args.timeout, 30);
    assert!(wait_args.json);
  }

  #[test]
  fn cli_parses_annotate_wait_defaults_and_url_without_conflict() {
    let bare_wait = cli::Cli::try_parse_from(["ferridriver", "annotate", "wait"]).expect("parse bare annotate wait");
    let cli::Command::Annotate(wait_parent) = bare_wait.command else {
      panic!("expected Command::Annotate");
    };
    let Some(cli::AnnotateSubcommand::Wait(wait_args)) = wait_parent.subcommand else {
      panic!("expected AnnotateSubcommand::Wait");
    };
    assert!(wait_args.session.is_none());
    assert_eq!(wait_args.after, None);
    assert_eq!(wait_args.timeout, 600);
    assert!(!wait_args.json);

    let url_cmd =
      cli::Cli::try_parse_from(["ferridriver", "annotate", "http://localhost:3000"]).expect("parse annotate with url");
    let cli::Command::Annotate(url_args) = url_cmd.command else {
      panic!("expected Command::Annotate");
    };
    assert!(url_args.subcommand.is_none());
    assert_eq!(url_args.url.as_deref(), Some("http://localhost:3000"));
  }

  async fn spawn_mock_event_server(expected_token: String, mode: &'static str) -> (u16, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::extract::Query;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;

    #[derive(serde::Deserialize)]
    struct NextQuery {
      after: u64,
      timeout_ms: u64,
    }

    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
      .await
      .expect("bind loopback mock event server");
    let port = listener.local_addr().expect("mock server local_addr").port();
    let expected_header = format!("Bearer {expected_token}");

    let app = Router::new().route(
      "/next",
      get(move |headers: HeaderMap, Query(query): Query<NextQuery>| {
        let expected_header = expected_header.clone();
        async move {
          let auth = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
          if auth != Some(expected_header.as_str()) {
            return (StatusCode::UNAUTHORIZED, String::new());
          }
          match mode {
            "ok" => {
              let body = serde_json::json!({
                "seq": query.after + 1,
                "session": "default",
                "batchId": "ann_42",
                "markdown": format!("# Visual Feedback\n\nafter={} timeout={}", query.after, query.timeout_ms),
                "batch": {
                  "id": "ann_42",
                  "pins": [{ "number": 1 }]
                }
              })
              .to_string();
              (StatusCode::OK, body)
            },
            "no_content" => (StatusCode::NO_CONTENT, String::new()),
            _ => (StatusCode::INTERNAL_SERVER_ERROR, "unexpected mode".to_string()),
          }
        }
      }),
    );

    let handle = tokio::spawn(async move {
      let _ = axum::serve(listener, app).await;
    });
    (port, handle)
  }

  #[tokio::test]
  async fn fetch_next_event_handles_ok_no_content_and_unauthorized() {
    let client = build_loopback_http_client().expect("build loopback http client");

    // 200 OK — verifies Authorization: Bearer <token>, JSON & Markdown formatting.
    let (ok_port, ok_handle) = spawn_mock_event_server("secret-tok".to_string(), "ok").await;
    let outcome = fetch_next_event(&client, ok_port, "secret-tok", Some(2), 5_000)
      .await
      .expect("200 OK fetch");
    let FetchNextOutcome::Event(event) = outcome else {
      panic!("expected FetchNextOutcome::Event");
    };
    assert_eq!(event.payload.seq, 3);
    assert_eq!(event.payload.session, "default");
    assert_eq!(event.payload.batch_id, "ann_42");
    assert_eq!(
      format_wait_output(&event, false),
      "# Visual Feedback\n\nafter=2 timeout=5000\n"
    );
    let json_out = format_wait_output(&event, true);
    assert!(json_out.ends_with('\n'));
    let parsed_json: serde_json::Value = serde_json::from_str(&json_out).expect("valid raw json");
    assert_eq!(parsed_json["seq"], 3);
    assert_eq!(parsed_json["batchId"], "ann_42");

    // 401 Unauthorized — wrong token rejected cleanly.
    let err = fetch_next_event(&client, ok_port, "wrong-tok", Some(0), 5_000)
      .await
      .expect_err("wrong token must fail with 401");
    assert!(err.to_string().contains("401 Unauthorized"), "unexpected error: {err}");
    ok_handle.abort();

    // 204 No Content — returns FetchNextOutcome::NoContent.
    let (nc_port, nc_handle) = spawn_mock_event_server("secret-tok".to_string(), "no_content").await;
    let nc_outcome = fetch_next_event(&client, nc_port, "secret-tok", Some(0), 1_000)
      .await
      .expect("204 No Content fetch");
    assert!(matches!(nc_outcome, FetchNextOutcome::NoContent));
    nc_handle.abort();
  }

  #[test]
  fn cli_parses_annotate_wait_remote_mcp_url_and_token() {
    let parsed = cli::Cli::try_parse_from([
      "ferridriver",
      "annotate",
      "wait",
      "--mcp-url",
      "https://mcp.example.com/sessions/abc/mcp",
      "--token",
      "tok-secret-123",
      "--session",
      "staging",
      "--timeout",
      "120",
      "--json",
    ])
    .expect("parse annotate wait --mcp-url");
    assert!(!parsed.reads_config());
    assert!(!parsed.sweeps_stale_browsers());
    let cli::Command::Annotate(args) = parsed.command else {
      panic!("expected Command::Annotate");
    };
    let Some(cli::AnnotateSubcommand::Wait(wait_args)) = args.subcommand else {
      panic!("expected AnnotateSubcommand::Wait");
    };
    assert_eq!(
      wait_args.mcp_url.as_deref(),
      Some("https://mcp.example.com/sessions/abc/mcp")
    );
    assert_eq!(wait_args.token.as_deref(), Some("tok-secret-123"));
    assert_eq!(wait_args.session.as_deref(), Some("staging"));
    assert_eq!(wait_args.timeout, 120);
    assert!(wait_args.json);
  }

  #[test]
  fn resolve_wait_mcp_token_prefers_cli_and_reads_env_fallback() {
    assert_eq!(
      resolve_wait_mcp_token_with_env(Some("cli-tok"), Some("env-tok")).as_deref(),
      Some("cli-tok")
    );
    assert_eq!(
      resolve_wait_mcp_token_with_env(None, Some("env-tok-1, env-tok-2")).as_deref(),
      Some("env-tok-1")
    );
    assert_eq!(resolve_wait_mcp_token_with_env(Some("  "), Some("   ")), None);
    assert_eq!(resolve_wait_mcp_token_with_env(None, None), None);
  }

  fn mock_remote_mcp_response(headers: &axum::http::HeaderMap, body: &str, use_sse: bool) -> axum::response::Response {
    use axum::http::{HeaderValue, StatusCode, header};
    use axum::response::{IntoResponse as _, Response};

    let req: serde_json::Value = serde_json::from_str(body).expect("valid JSON-RPC request");
    let method = req.get("method").and_then(serde_json::Value::as_str).unwrap_or("");
    let id = req.get("id").and_then(serde_json::Value::as_u64).unwrap_or(0);
    match method {
      "initialize" => {
        let resp_json = serde_json::json!({
          "jsonrpc": "2.0",
          "id": id,
          "result": {
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "serverInfo": { "name": "mock-mcp", "version": "0.1.0" }
          }
        });
        let mut resp = Response::new(axum::body::Body::from(resp_json.to_string()));
        *resp.status_mut() = StatusCode::OK;
        resp
          .headers_mut()
          .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        resp.headers_mut().insert(
          header::HeaderName::from_static("mcp-session-id"),
          HeaderValue::from_static("sess-remote-1"),
        );
        resp
      },
      "notifications/initialized" => {
        let sid = headers.get("mcp-session-id").and_then(|v| v.to_str().ok());
        assert_eq!(sid, Some("sess-remote-1"));
        StatusCode::ACCEPTED.into_response()
      },
      "tools/call" => {
        let sid = headers.get("mcp-session-id").and_then(|v| v.to_str().ok());
        assert_eq!(sid, Some("sess-remote-1"));
        let params = &req["params"];
        assert_eq!(params["name"], "annotate");
        assert_eq!(params["arguments"]["action"], "collect");
        let sess = params["arguments"]
          .get("session")
          .and_then(serde_json::Value::as_str)
          .unwrap_or("default");
        let timeout_ms = params["arguments"]["timeout_ms"].as_u64().unwrap_or(0);
        let result_rpc = serde_json::json!({
          "jsonrpc": "2.0",
          "id": id,
          "result": {
            "content": [
              {
                "type": "text",
                "text": format!("# Remote Visual Annotations\n\nsession={sess} timeout_ms={timeout_ms}")
              }
            ],
            "isError": false
          }
        });
        let (content_type, payload) = if use_sse {
          let progress = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": { "progressToken": "annotate-wait-2", "progress": 1, "message": "waiting..." }
          });
          (
            "text/event-stream",
            format!("event: message\ndata: {progress}\n\nevent: message\ndata: {result_rpc}\n\n"),
          )
        } else {
          ("application/json", result_rpc.to_string())
        };
        let mut resp = Response::new(axum::body::Body::from(payload));
        *resp.status_mut() = StatusCode::OK;
        resp
          .headers_mut()
          .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        resp
      },
      other => (StatusCode::BAD_REQUEST, format!("unexpected method {other}")).into_response(),
    }
  }

  async fn spawn_mock_remote_mcp_server(
    expected_token: Option<String>,
    use_sse: bool,
  ) -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::response::IntoResponse as _;
    use axum::routing::post;

    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
      .await
      .expect("bind mock remote MCP server");
    let addr = listener.local_addr().expect("mock remote MCP addr");
    let expected_auth = expected_token.map(|t| format!("Bearer {t}"));

    let app = Router::new().route(
      "/mcp",
      post(move |headers: HeaderMap, body: String| {
        let expected_auth = expected_auth.clone();
        async move {
          if let Some(ref required) = expected_auth {
            let auth = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
            if auth != Some(required.as_str()) {
              return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
            }
          }
          mock_remote_mcp_response(&headers, &body, use_sse)
        }
      }),
    );

    let handle = tokio::spawn(async move {
      let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/mcp"), handle)
  }

  #[tokio::test]
  async fn remote_mcp_wait_handles_sse_json_and_unauthorized() {
    // 1. Streaming SSE response with progress heartbeat + Bearer auth.
    let (sse_url, sse_handle) = spawn_mock_remote_mcp_server(Some("remote-secret".to_string()), true).await;
    let client = build_remote_http_client().expect("build remote http client");
    let mut mcp = RemoteMcpClient::new(client.clone(), sse_url.clone(), Some("remote-secret".to_string()));
    mcp.initialize().await.expect("SSE initialize");
    assert_eq!(mcp.session_id.as_deref(), Some("sess-remote-1"));
    assert_eq!(mcp.protocol_version.as_deref(), Some(MCP_PROTOCOL_VERSION));

    let res = mcp
      .call_annotate_collect(Some("staging"), 15_000)
      .await
      .expect("SSE annotate collect");
    let md = format_remote_collect_output(&res, false).expect("format markdown");
    assert_eq!(md, "# Remote Visual Annotations\n\nsession=staging timeout_ms=15000\n");
    let json_str = format_remote_collect_output(&res, true).expect("format json");
    let parsed: serde_json::Value = serde_json::from_str(&json_str).expect("valid json output");
    assert_eq!(parsed["isError"], false);

    // Wrong token -> 401 Unauthorized.
    let mut bad_mcp = RemoteMcpClient::new(client.clone(), sse_url, Some("wrong".to_string()));
    let err = bad_mcp.initialize().await.expect_err("wrong token must fail");
    assert!(err.to_string().contains("401 Unauthorized"), "unexpected error: {err}");
    sse_handle.abort();

    // 2. Plain application/json response without token.
    let (json_url, json_handle) = spawn_mock_remote_mcp_server(None, false).await;
    let mut plain_mcp = RemoteMcpClient::new(client, json_url, None);
    plain_mcp.initialize().await.expect("JSON initialize");
    let plain_res = plain_mcp
      .call_annotate_collect(None, 5_000)
      .await
      .expect("JSON annotate collect");
    let plain_md = format_remote_collect_output(&plain_res, false).expect("format markdown");
    assert_eq!(
      plain_md,
      "# Remote Visual Annotations\n\nsession=default timeout_ms=5000\n"
    );
    json_handle.abort();
  }
}
