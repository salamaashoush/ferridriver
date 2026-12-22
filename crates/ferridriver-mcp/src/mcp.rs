//! MCP server transport wiring.
//!
//! Provides ready-made functions to serve an `McpServer` over stdio or HTTP.

use crate::server::McpServer;
use ferridriver::backend::BackendKind;
use ferridriver::state::ConnectMode;
use rmcp::ServiceExt;
use std::sync::Arc;

/// How long a shutdown may spend killing browsers before the process
/// gives up and exits anyway. Teardown is a `killpg` per browser, so
/// this only bounds a pathological case (an unresponsive `WebKit` child
/// polled for its graceful exit).
const SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Resolve when the process is asked to terminate.
///
/// Without this the server dies on the signal with no teardown, and any
/// browser whose transport is not a pipe (`cdp-raw` Chrome, `bidi`
/// Firefox) is reparented to pid 1 and runs forever — headed, that is a
/// macOS dock tile with no window and no owner.
#[cfg(unix)]
async fn terminate_signal() {
  use tokio::signal::unix::{SignalKind, signal};
  let mut term = match signal(SignalKind::terminate()) {
    Ok(s) => s,
    Err(e) => {
      tracing::warn!(error = %e, "cannot install SIGTERM handler; browsers may outlive this process");
      return std::future::pending().await;
    },
  };
  let mut hup = match signal(SignalKind::hangup()) {
    Ok(s) => s,
    Err(e) => {
      tracing::warn!(error = %e, "cannot install SIGHUP handler");
      return std::future::pending().await;
    },
  };
  let signal_name = tokio::select! {
    _ = term.recv() => "SIGTERM",
    _ = hup.recv() => "SIGHUP",
    r = tokio::signal::ctrl_c() => {
      if let Err(e) = r {
        tracing::warn!(error = %e, "ctrl_c listener failed");
        return std::future::pending().await;
      }
      "SIGINT"
    },
  };
  tracing::info!(signal = signal_name, "shutting down; closing browsers");
}

#[cfg(not(unix))]
async fn terminate_signal() {
  if tokio::signal::ctrl_c().await.is_err() {
    std::future::pending::<()>().await;
  }
}

/// Reclaim browsers leaked by ferridriver processes that died without
/// teardown. Runs once per server start, off the async worker (it stats
/// the registry and may shell out to `ps`). The CLI sweeps on every
/// subcommand; this covers embedders that build an `McpServer` directly.
async fn reclaim_leaked_browsers() {
  let reclaimed = tokio::task::spawn_blocking(ferridriver::backend::process::sweep_stale_browsers)
    .await
    .unwrap_or(0);
  if reclaimed > 0 {
    tracing::info!(count = reclaimed, "reclaimed browsers leaked by earlier runs");
  }
}

/// How a serve call ended, and what it ended with.
#[derive(Debug)]
#[must_use = "a signalled server asks its caller to end the process"]
pub enum Served {
  /// The transport ended or the caller's stop future resolved.
  Finished(anyhow::Result<()>),
  /// A termination signal arrived and the browsers were closed. Installing
  /// a handler took over the signal's default "terminate now", and
  /// unwinding back through `main` does not get there: dropping the
  /// runtime waits on the blocking stdin read of the stdio transport,
  /// which only returns when the client closes the pipe. The caller
  /// should end the process instead of returning through the runtime.
  Signalled(anyhow::Result<()>),
}

impl Served {
  /// What the server ended with, whichever way it ended.
  ///
  /// # Errors
  ///
  /// The transport's failure, or the browser shutdown's when the
  /// transport ended cleanly.
  pub fn into_result(self) -> anyhow::Result<()> {
    match self {
      Self::Finished(result) | Self::Signalled(result) => result,
    }
  }
}

/// How long an HTTP server waits for active connections/SSE streams to drain
/// after its cancellation token fires before moving on to browser cleanup.
const HTTP_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Default `Host` header entries allowed on loopback HTTP servers.
const DEFAULT_ALLOWED_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

/// Run `servers` until the transport ends or the process is signalled,
/// then close every browser each of them launched.
async fn serve_until_shutdown<S, T>(servers: &[McpServer], serve: S, stop: T) -> Served
where
  S: std::future::Future<Output = anyhow::Result<()>>,
  T: std::future::Future<Output = ()>,
{
  let (outcome, signalled) = {
    let serve = std::pin::pin!(serve);
    let signal = std::pin::pin!(terminate_signal());
    let stop = std::pin::pin!(stop);
    tokio::select! {
      r = serve => (r, false),
      () = signal => (Ok(()), true),
      () = stop => (Ok(()), false),
    }
  };
  finalize_shutdown(servers, outcome, signalled).await
}

/// Close every browser owned by `servers`, merge any cleanup failure into
/// `outcome`, and wrap the result in [`Served`].
async fn finalize_shutdown(servers: &[McpServer], outcome: anyhow::Result<()>, signalled: bool) -> Served {
  let shutdowns = futures_shutdown(servers);
  let cleanup = match tokio::time::timeout(SHUTDOWN_TIMEOUT, shutdowns).await {
    Ok(Ok(())) => Ok(()),
    Ok(Err(error)) => Err(anyhow::anyhow!("browser shutdown failed: {error}")),
    Err(_) => Err(anyhow::anyhow!("browser shutdown timed out")),
  };
  if let Err(error) = &cleanup {
    tracing::warn!(%error, "shutdown did not finish cleanup");
  }
  let outcome = match (outcome, cleanup) {
    (Ok(()), cleanup) => cleanup,
    (Err(error), Ok(())) => Err(error),
    (Err(error), Err(cleanup)) => Err(error.context(format!("{cleanup:#}"))),
  };
  if signalled {
    Served::Signalled(outcome)
  } else {
    Served::Finished(outcome)
  }
}

/// Shut every server down, all of them even when one fails, reporting the
/// failures together.
async fn futures_shutdown(servers: &[McpServer]) -> Result<(), String> {
  let mut failures = Vec::new();
  for server in servers {
    if let Err(error) = Box::pin(server.shutdown()).await {
      failures.push(error);
    }
  }
  if failures.is_empty() {
    Ok(())
  } else {
    Err(failures.join("; "))
  }
}

/// Serve a default `McpServer` over stdio (for Claude Code, CLI clients).
///
/// # Errors
///
/// Returns an error if the MCP transport fails to initialize. A fatal
/// communication error once serving ends the serve and comes back inside
/// the [`Served`].
pub async fn serve_stdio(mode: ConnectMode, backend: BackendKind, headless: bool) -> anyhow::Result<Served> {
  Box::pin(serve_stdio_with(McpServer::new_headless(mode, backend, headless))).await
}

/// Serve a default `McpServer` over HTTP (for remote clients, web UIs).
///
/// # Errors
///
/// Returns an error if the TCP listener cannot bind to the requested port.
/// A fatal error of the HTTP server once serving comes back inside the
/// [`Served`].
pub async fn serve_http(
  mode: ConnectMode,
  backend: BackendKind,
  options: HttpOptions,
  headless: bool,
) -> anyhow::Result<Served> {
  // One server shared by every HTTP session, like `serve_http_with`.
  // Minting a fresh `McpServer` per session gave each one its own
  // browser state that nothing ever shut down, so a client that
  // reconnected left a browser behind on every session.
  Box::pin(serve_http_with(
    McpServer::new_headless(mode, backend, headless),
    options,
  ))
  .await
}

/// Serve a custom `McpServer` (with config/extensions) over stdio.
///
/// # Errors
///
/// Returns an error if the MCP transport fails to initialize. A fatal
/// communication error once serving ends the serve and comes back inside
/// the [`Served`].
pub async fn serve_stdio_with(server: McpServer) -> anyhow::Result<Served> {
  reclaim_leaked_browsers().await;
  let handle = server.clone();
  let svc = Box::pin(server.serve(rmcp::transport::io::stdio())).await?;
  let outcome = serve_until_shutdown(
    std::slice::from_ref(&handle),
    async move {
      svc.waiting().await?;
      Ok(())
    },
    std::future::pending(),
  )
  .await;
  Ok(outcome)
}

/// Where the HTTP transport listens, its host/origin allow-lists, and what stops it.
#[derive(Debug, Clone)]
pub struct HttpOptions {
  /// `127.0.0.1` unless the caller means to serve the network, which needs
  /// every client to present a token.
  pub host: std::net::IpAddr,
  pub port: u16,
  /// Browser `Origin` headers allowed to call `/mcp` (e.g.
  /// `"http://localhost:3000"`, `"https://app.example.com"`). Empty by
  /// default: every request carrying an `Origin` header is rejected with
  /// `403 Forbidden`, while non-browser MCP clients omitting `Origin` pass.
  pub allowed_origins: Vec<String>,
  /// Extra `Host` header entries allowed alongside `localhost`, `127.0.0.1`,
  /// `::1`, and any non-unspecified bind IP.
  pub allowed_hosts: Vec<String>,
  /// Optional dedicated bearer token enabling the `/annotate/*` remote
  /// annotation control surface on the same HTTP listener. Strictly isolated
  /// from MCP client tokens (`FERRIDRIVER_MCP_TOKEN`).
  pub annotate_control_token: Option<String>,
  /// Cancelling it stops the server as a terminating signal would: every
  /// client's browsers are closed before the serve call returns.
  pub shutdown: tokio_util::sync::CancellationToken,
}

impl Default for HttpOptions {
  fn default() -> Self {
    Self {
      host: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
      port: 8080,
      allowed_origins: Vec::new(),
      allowed_hosts: Vec::new(),
      annotate_control_token: None,
      shutdown: tokio_util::sync::CancellationToken::new(),
    }
  }
}

/// A client of the HTTP transport: the bearer token it presents and the
/// server, with its own browsers, that answers it. Clients holding different
/// tokens never see each other's browsers; clients sharing one share them,
/// separated only by session key.
pub struct HttpClient {
  pub token: Option<String>,
  pub server: McpServer,
}

/// Serve a custom `McpServer` (with config/extensions) over HTTP to every
/// caller, with no token.
///
/// # Errors
///
/// Returns an error if the TCP listener cannot bind to the requested port,
/// if `options.host` is not a loopback address (an unauthenticated server
/// must not be reachable from the network). A fatal error of the HTTP
/// server once serving comes back inside the [`Served`].
pub async fn serve_http_with(server: McpServer, options: HttpOptions) -> anyhow::Result<Served> {
  Box::pin(serve_http_clients(vec![HttpClient { token: None, server }], options)).await
}

/// Build the effective `Host` header allow-list for the Streamable HTTP server:
/// loopback defaults (`localhost`, `127.0.0.1`, `::1`), any specific
/// non-unspecified bind IP (so `--host <lan-ip> --token ...` works out of the
/// box), and any caller-supplied `extra` hosts.
fn resolved_allowed_hosts(
  bound_host: std::net::IpAddr,
  configured_host: std::net::IpAddr,
  extra: &[String],
) -> Vec<String> {
  let mut hosts: Vec<String> = DEFAULT_ALLOWED_HOSTS.iter().map(|h| (*h).to_string()).collect();
  let mut push_unique = |candidate: &str| {
    let trimmed = candidate.trim();
    if !trimmed.is_empty() && !hosts.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
      hosts.push(trimmed.to_string());
    }
  };
  if !bound_host.is_unspecified() {
    push_unique(&bound_host.to_string());
  }
  if !configured_host.is_unspecified() {
    push_unique(&configured_host.to_string());
  }
  for host in extra {
    push_unique(host);
  }
  hosts
}

/// Build the per-tenant [`rmcp::transport::streamable_http_server::StreamableHttpServerConfig`].
fn build_http_service_config(
  options: &HttpOptions,
  bound_host: std::net::IpAddr,
  ct: tokio_util::sync::CancellationToken,
) -> rmcp::transport::streamable_http_server::StreamableHttpServerConfig {
  let allowed_hosts = resolved_allowed_hosts(bound_host, options.host, &options.allowed_hosts);
  // The 3.0 rename of `stateful_mode`, and it only governs peers older than
  // 2026-07-28 — SEP-2567 removed sessions, so a peer that negotiates
  // 2026-07-28 is served statelessly whatever this says. Those older peers
  // keep their session and standalone GET stream because the server pushes
  // messages at them: progress during navigate/run_script/run_bdd, and
  // `tools/list_changed` when an extension reloads.
  let mut config = rmcp::transport::streamable_http_server::StreamableHttpServerConfig::default()
    .with_cancellation_token(ct)
    .with_legacy_session_mode(true)
    .with_allowed_hosts(allowed_hosts)
    // Always enforce `Origin` validation so browser requests with a
    // disallowed `Origin` get `403 Forbidden`, while non-browser MCP clients
    // omitting `Origin` remain allowed.
    .enforce_origin_validation();
  if !options.allowed_origins.is_empty() {
    config = config.with_allowed_origins(options.allowed_origins.clone());
  }
  config
}

/// Serve each of `clients` over HTTP at `/mcp` using an already-bound
/// [`tokio::net::TcpListener`].
///
/// Accepting a pre-bound listener lets embedders and integration tests bind
/// `127.0.0.1:0`, inspect `listener.local_addr()`, and drive the live endpoint
/// without port races. Cancelling `options.shutdown` (or receiving a
/// termination signal) cancels every `StreamableHttpService` token so active
/// SSE streams close gracefully before browsers are shut down.
///
/// # Errors
///
/// Returns an error when `clients` is empty, two clients share a token, a
/// client without a token is mixed with others or served on a non-loopback
/// listener address, or the listener address cannot be queried. A fatal HTTP
/// server failure once serving comes back inside [`Served`].
pub async fn serve_http_on_listener(
  listener: tokio::net::TcpListener,
  clients: Vec<HttpClient>,
  options: HttpOptions,
) -> anyhow::Result<Served> {
  use rmcp::transport::streamable_http_server::{StreamableHttpService, session::local::LocalSessionManager};

  let addr = listener.local_addr()?;
  let tokens: Vec<Option<&str>> = clients.iter().map(|client| client.token.as_deref()).collect();
  let routes = tenant_routes(&tokens, addr.ip())?;
  let annotate_digest = validate_annotate_control_token(options.annotate_control_token.as_deref(), &tokens)?;
  reclaim_leaked_browsers().await;

  let ct = options.shutdown.child_token();
  let mut services = Vec::with_capacity(clients.len());
  let mut owners = Vec::with_capacity(clients.len());
  for client in clients {
    let config = build_http_service_config(&options, addr.ip(), ct.child_token());
    owners.push(client.server.clone());
    let server = client.server;
    services.push(StreamableHttpService::new(
      move || Ok(server.clone()),
      Arc::new(LocalSessionManager::default()),
      config,
    ));
  }
  let services = Arc::new(services);
  let routes = Arc::new(routes);

  // The bound address, not the requested one: with port 0 this line is how
  // a supervisor learns where the server is.
  eprintln!("ferridriver listening on http://{addr}/mcp");

  let handler = move |request: axum::extract::Request| {
    let services = Arc::clone(&services);
    let routes = Arc::clone(&routes);
    async move { dispatch_mcp_http_request(request, &services, &routes).await }
  };

  let mut app = axum::Router::new().route("/mcp", axum::routing::any(handler));
  if let Some(digest) = annotate_digest
    && let Some(primary_server) = owners.first()
  {
    let allowed_hosts = resolved_allowed_hosts(addr.ip(), options.host, &options.allowed_hosts);
    app = app.merge(crate::server::remote_annotate::router(
      primary_server.clone(),
      digest,
      options.allowed_origins.clone(),
      allowed_hosts,
      ct.child_token(),
    ));
  }
  let serve_ct = ct.clone();
  let mut serve_fut = std::pin::pin!(async move {
    axum::serve(listener, app)
      .with_graceful_shutdown(serve_ct.cancelled_owned())
      .await?;
    Ok::<(), anyhow::Error>(())
  });

  let (outcome, signalled) = {
    let signal = std::pin::pin!(terminate_signal());
    let stop = std::pin::pin!(options.shutdown.cancelled());
    tokio::select! {
      r = &mut serve_fut => {
        ct.cancel();
        (r, false)
      },
      () = signal => {
        ct.cancel();
        let _ = tokio::time::timeout(HTTP_DRAIN_TIMEOUT, &mut serve_fut).await;
        (Ok(()), true)
      },
      () = stop => {
        ct.cancel();
        let _ = tokio::time::timeout(HTTP_DRAIN_TIMEOUT, &mut serve_fut).await;
        (Ok(()), false)
      },
    }
  };

  Ok(finalize_shutdown(&owners, outcome, signalled).await)
}

async fn dispatch_mcp_http_request(
  request: axum::extract::Request,
  services: &[rmcp::transport::streamable_http_server::StreamableHttpService<
    McpServer,
    rmcp::transport::streamable_http_server::session::local::LocalSessionManager,
  >],
  routes: &TenantRoutes,
) -> axum::response::Response {
  use axum::response::IntoResponse as _;
  use tower_service::Service as _;

  let presented = request
    .headers()
    .get(axum::http::header::AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "));
  let Some(index) = routes.client_for(presented) else {
    return (
      axum::http::StatusCode::UNAUTHORIZED,
      [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
      "a valid bearer token is required",
    )
      .into_response();
  };
  let mut service = services[index].clone();
  let is_json_post = request.method() == axum::http::Method::POST
    && request
      .headers()
      .get(axum::http::header::CONTENT_TYPE)
      .and_then(|v| v.to_str().ok())
      .is_some_and(|v| {
        v.split_once(';')
          .map_or(v, |(essence, _)| essence)
          .trim()
          .eq_ignore_ascii_case("application/json")
      });
  if !is_json_post {
    return match service.call(request).await {
      Ok(response) => response.into_response(),
      Err(never) => match never {},
    };
  }

  let (parts, body) = request.into_parts();
  let Ok(bytes) = axum::body::to_bytes(body, 4 * 1024 * 1024).await else {
    return (
      axum::http::StatusCode::PAYLOAD_TOO_LARGE,
      "Payload Too Large: request body exceeds 4194304 bytes",
    )
      .into_response();
  };
  let forwarded = axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes.clone()));
  let response = match service.call(forwarded).await {
    Ok(response) => response.into_response(),
    Err(never) => match never {},
  };
  // `rmcp` returns HTTP 415 when JSON-RPC body deserialization fails even on
  // valid `Content-Type: application/json`; normalize to HTTP 400 + JSON-RPC
  // `-32700` (Parse Error) or `-32600` (Invalid Request) per MCP 2025-11-25.
  if response.status() == axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE {
    return jsonrpc_deser_error_response(&bytes);
  }
  response
}

fn jsonrpc_deser_error_response(body: &[u8]) -> axum::response::Response {
  use axum::response::IntoResponse as _;

  let (code, message, id) = match serde_json::from_slice::<serde_json::Value>(body) {
    Err(_) => (-32700_i64, "Parse error: malformed JSON", serde_json::Value::Null),
    Ok(val) => {
      let id = val.get("id").cloned().unwrap_or(serde_json::Value::Null);
      (-32600_i64, "Invalid Request: malformed JSON-RPC payload", id)
    },
  };
  let payload = serde_json::json!({
    "jsonrpc": "2.0",
    "id": id,
    "error": {
      "code": code,
      "message": message,
    }
  });
  (
    axum::http::StatusCode::BAD_REQUEST,
    [(axum::http::header::CONTENT_TYPE, "application/json")],
    payload.to_string(),
  )
    .into_response()
}

/// Serve each of `clients` over HTTP at `/mcp`: a request is answered by the
/// client whose token its `Authorization: Bearer` header carries, and refused
/// with `401` when it carries none of them.
///
/// # Errors
///
/// Returns an error when `clients` is empty, two clients share a token, a
/// client without a token is mixed with others or served on a non-loopback
/// address, or the listener cannot bind. A failure of the HTTP server once
/// serving comes back inside the [`Served`].
pub async fn serve_http_clients(clients: Vec<HttpClient>, options: HttpOptions) -> anyhow::Result<Served> {
  // Validate tenant/loopback policy before binding the socket so invalid
  // configurations fail immediately without taking a port.
  let tokens: Vec<Option<&str>> = clients.iter().map(|client| client.token.as_deref()).collect();
  let _ = tenant_routes(&tokens, options.host)?;
  let _ = validate_annotate_control_token(options.annotate_control_token.as_deref(), &tokens)?;
  let listener = tokio::net::TcpListener::bind((options.host, options.port)).await?;
  Box::pin(serve_http_on_listener(listener, clients, options)).await
}

/// Which client answers a request, by the SHA-256 of the token it presents.
struct TenantRoutes {
  /// `Some` for one client served without a token.
  open: Option<usize>,
  by_token: Vec<([u8; 32], usize)>,
}

impl TenantRoutes {
  fn client_for(&self, presented: Option<&str>) -> Option<usize> {
    if let Some(open) = self.open {
      return Some(open);
    }
    let presented = token_digest(presented?);
    // Compare against every tenant digest in constant time without
    // short-circuiting so response timing cannot reveal tenant count or match
    // position.
    let mut matched = None;
    for (digest, index) in &self.by_token {
      #[expect(
        deprecated,
        reason = "ring 0.17 deprecated constant_time::verify_slices_are_equal without a direct slice-comparison replacement"
      )]
      let eq = ring::constant_time::verify_slices_are_equal(digest, &presented).is_ok();
      if eq {
        matched = Some(*index);
      }
    }
    matched
  }
}

fn token_digest(token: &str) -> [u8; 32] {
  use sha2::Digest as _;
  sha2::Sha256::digest(token.as_bytes()).into()
}

fn validate_annotate_control_token(
  annotate_token: Option<&str>,
  mcp_tokens: &[Option<&str>],
) -> anyhow::Result<Option<[u8; 32]>> {
  let Some(token) = annotate_token.filter(|t| !t.is_empty()) else {
    return Ok(None);
  };
  let digest = token_digest(token);
  if mcp_tokens
    .iter()
    .flatten()
    .any(|mcp_tok| !mcp_tok.is_empty() && token_digest(mcp_tok) == digest)
  {
    anyhow::bail!(
      "annotate_control_token must be distinct from every MCP client bearer token so /annotate/* stays strictly isolated"
    );
  }
  Ok(Some(digest))
}

fn tenant_routes(tokens: &[Option<&str>], host: std::net::IpAddr) -> anyhow::Result<TenantRoutes> {
  if tokens.is_empty() {
    anyhow::bail!("no MCP server to serve");
  }
  if tokens.iter().any(Option::is_none) {
    if tokens.len() > 1 {
      anyhow::bail!("every client needs its own token when more than one is served");
    }
    if !host.is_loopback() {
      anyhow::bail!(
        "refusing to serve MCP on {host} without a token: anyone who can reach it would drive the browser. \
         Pass --token (or FERRIDRIVER_MCP_TOKEN), or listen on a loopback address"
      );
    }
    return Ok(TenantRoutes {
      open: Some(0),
      by_token: Vec::new(),
    });
  }
  let mut by_token: Vec<([u8; 32], usize)> = Vec::with_capacity(tokens.len());
  for (index, token) in tokens.iter().enumerate() {
    let token = token.unwrap_or_default();
    if token.is_empty() {
      anyhow::bail!("an MCP token cannot be empty");
    }
    let digest = token_digest(token);
    if by_token.iter().any(|(seen, _)| *seen == digest) {
      anyhow::bail!("two MCP clients were given the same token");
    }
    by_token.push((digest, index));
  }
  Ok(TenantRoutes { open: None, by_token })
}

#[cfg(test)]
mod tenant_tests {
  use super::tenant_routes;

  const LOOPBACK: std::net::IpAddr = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
  const ANY: std::net::IpAddr = std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED);

  #[test]
  fn each_token_reaches_its_own_server_and_nothing_else_gets_in() {
    let routes = tenant_routes(&[Some("token-a"), Some("token-b")], ANY).unwrap();
    assert_eq!(routes.client_for(Some("token-a")), Some(0));
    assert_eq!(routes.client_for(Some("token-b")), Some(1));
    assert_eq!(routes.client_for(Some("token-c")), None);
    assert_eq!(routes.client_for(None), None);
  }

  #[test]
  fn an_open_server_stays_on_loopback() {
    let routes = tenant_routes(&[None], LOOPBACK).unwrap();
    assert_eq!(routes.client_for(None), Some(0));
    assert!(tenant_routes(&[None], ANY).is_err());
  }

  #[test]
  fn tokens_must_be_present_distinct_and_non_empty() {
    assert!(tenant_routes(&[], LOOPBACK).is_err());
    assert!(tenant_routes(&[None, Some("token-a")], LOOPBACK).is_err());
    assert!(tenant_routes(&[Some("same"), Some("same")], LOOPBACK).is_err());
    assert!(tenant_routes(&[Some("")], LOOPBACK).is_err());
    assert!(super::validate_annotate_control_token(Some("same"), &[Some("same")]).is_err());
    assert!(
      super::validate_annotate_control_token(Some("ctrl-tok"), &[Some("mcp-tok")])
        .unwrap()
        .is_some()
    );
    assert!(
      super::validate_annotate_control_token(Some(""), &[Some("mcp-tok")])
        .unwrap()
        .is_none()
    );
  }

  #[test]
  fn allowed_hosts_includes_defaults_specific_bind_ip_and_extras() {
    use super::resolved_allowed_hosts;
    let lan = std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 42));
    let hosts = resolved_allowed_hosts(lan, lan, &["mcp.example.com".into(), "localhost".into()]);
    assert_eq!(
      hosts,
      vec!["localhost", "127.0.0.1", "::1", "192.168.1.42", "mcp.example.com"]
    );

    // Unspecified bind addresses (0.0.0.0 / ::) are never auto-added.
    let unspecified = resolved_allowed_hosts(ANY, ANY, &[]);
    assert_eq!(unspecified, vec!["localhost", "127.0.0.1", "::1"]);
  }

  #[tokio::test]
  async fn serve_http_on_listener_enforces_origin_and_drops_wildcard_route() {
    use super::{HttpClient, HttpOptions, Served, serve_http_on_listener};
    use crate::server::McpServer;
    use ferridriver::backend::BackendKind;
    use ferridriver::state::ConnectMode;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    async fn raw_http(addr: std::net::SocketAddr, request: &str) -> String {
      let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
      stream.write_all(request.as_bytes()).await.unwrap();
      stream.shutdown().await.unwrap();
      let mut buf = Vec::new();
      stream.read_to_end(&mut buf).await.unwrap();
      String::from_utf8_lossy(&buf).into_owned()
    }

    let listener = tokio::net::TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let options = HttpOptions::default();
    let shutdown = options.shutdown.clone();
    let server = McpServer::new_headless(ConnectMode::Launch, BackendKind::CdpPipe, true);

    let handle =
      tokio::spawn(
        async move { serve_http_on_listener(listener, vec![HttpClient { token: None, server }], options).await },
      );

    // Disallowed Origin header -> 403 Forbidden.
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"0.1.0"}}}"#;
    let evil_req = format!(
      "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}",
      port = addr.port(),
      len = body.len()
    );
    let evil_resp = raw_http(addr, &evil_req).await;
    assert!(
      evil_resp.starts_with("HTTP/1.1 403"),
      "expected 403 for disallowed Origin, got: {evil_resp}"
    );

    // Wildcard subpath `/mcp/extra` must not exist -> 404 Not Found.
    let wildcard_req = format!(
      "POST /mcp/extra HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
      port = addr.port()
    );
    let wildcard_resp = raw_http(addr, &wildcard_req).await;
    assert!(
      wildcard_resp.starts_with("HTTP/1.1 404"),
      "expected 404 for removed /mcp/{{*rest}} route, got: {wildcard_resp}"
    );

    // Non-browser client omitting Origin header -> allowed (200 OK).
    let ok_req = format!(
      "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}",
      port = addr.port(),
      len = body.len()
    );
    let ok_resp = raw_http(addr, &ok_req).await;
    assert!(
      ok_resp.starts_with("HTTP/1.1 200"),
      "expected 200 for non-browser MCP initialize without Origin, got: {ok_resp}"
    );

    // Graceful shutdown via cancellation token.
    shutdown.cancel();
    let outcome = handle.await.unwrap().unwrap();
    assert!(matches!(outcome, Served::Finished(Ok(()))));
  }
}
