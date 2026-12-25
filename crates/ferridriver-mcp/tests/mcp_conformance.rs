//! End-to-end MCP 2025-11-25 conformance, security, and Code-Mode integration tests.
//!
//! All tests in this file run completely browserless against live Streamable HTTP
//! endpoints bound on ephemeral `127.0.0.1:0` listeners.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, bail, ensure};
use ferridriver::backend::BackendKind;
use ferridriver::response::Secrets;
use ferridriver::state::ConnectMode;
use ferridriver_mcp::mcp::{HttpClient, HttpOptions, Served, serve_http_on_listener};
use ferridriver_mcp::server::{AnnotationMode, McpServer, McpServerConfig};
use ferrimock::mcp::manifest::McpManifest;
use ferrimock_verify::{
  DiagnosticSeverity, FindingVerdict, McpCheckConfig, check_mcp_server, lint_mcp_manifest_security,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

struct ConformanceConfig {
  root: PathBuf,
  strict_sandbox: bool,
  remote_artifacts: bool,
  annotate: Option<bool>,
  annotation_mode: Option<AnnotationMode>,
  secrets: Secrets,
}

impl ConformanceConfig {
  fn new(root: PathBuf) -> Self {
    Self {
      root,
      strict_sandbox: false,
      remote_artifacts: false,
      annotate: None,
      annotation_mode: None,
      secrets: Secrets::default(),
    }
  }

  fn with_strict_sandbox(mut self, strict: bool) -> Self {
    self.strict_sandbox = strict;
    self
  }

  fn with_remote_artifacts(mut self, remote: bool) -> Self {
    self.remote_artifacts = remote;
    self
  }

  fn with_annotate(mut self, annotate: Option<bool>) -> Self {
    self.annotate = annotate;
    self
  }

  fn with_annotation_mode(mut self, mode: Option<AnnotationMode>) -> Self {
    self.annotation_mode = mode;
    self
  }

  fn with_secrets(mut self, secrets: Secrets) -> Self {
    self.secrets = secrets;
    self
  }
}

impl McpServerConfig for ConformanceConfig {
  fn script_root(&self) -> PathBuf {
    self.root.join("scripts")
  }

  fn artifacts_root(&self) -> PathBuf {
    self.root.join("artifacts")
  }

  fn secrets(&self) -> Secrets {
    self.secrets.clone()
  }

  fn strict_sandbox(&self) -> bool {
    self.strict_sandbox
  }

  fn remote_artifacts(&self) -> bool {
    self.remote_artifacts
  }

  fn annotate(&self) -> bool {
    self.annotation_mode().is_enabled()
  }

  fn annotation_mode(&self) -> AnnotationMode {
    self.annotation_mode.unwrap_or(match self.annotate {
      Some(true) => {
        if self.strict_sandbox {
          AnnotationMode::Remote
        } else {
          AnnotationMode::Local
        }
      },
      Some(false) => AnnotationMode::Disabled,
      None => {
        if self.strict_sandbox {
          AnnotationMode::Disabled
        } else {
          AnnotationMode::Local
        }
      },
    })
  }

  fn instance_health(&self, _instance: &str) -> Result<(), String> {
    Err("browser disabled in conformance test".to_string())
  }
}

struct LiveHttpServer {
  addr: SocketAddr,
  url: String,
  server: McpServer,
  shutdown: CancellationToken,
  handle: JoinHandle<anyhow::Result<Served>>,
  _tmp: tempfile::TempDir,
}

impl LiveHttpServer {
  async fn spawn(token: Option<String>, strict_sandbox: bool, secrets: Secrets) -> anyhow::Result<Self> {
    Self::spawn_with_annotate(token, strict_sandbox, None, secrets).await
  }

  async fn spawn_with_annotate(
    token: Option<String>,
    strict_sandbox: bool,
    annotate: Option<bool>,
    secrets: Secrets,
  ) -> anyhow::Result<Self> {
    Self::spawn_full(token, None, strict_sandbox, false, annotate, None, secrets).await
  }

  async fn spawn_full(
    token: Option<String>,
    annotate_control_token: Option<String>,
    strict_sandbox: bool,
    remote_artifacts: bool,
    annotate: Option<bool>,
    annotation_mode: Option<AnnotationMode>,
    secrets: Secrets,
  ) -> anyhow::Result<Self> {
    let tmp = tempfile::tempdir().context("create temp dir")?;
    let cfg = ConformanceConfig::new(tmp.path().to_path_buf())
      .with_strict_sandbox(strict_sandbox)
      .with_remote_artifacts(remote_artifacts)
      .with_annotate(annotate)
      .with_annotation_mode(annotation_mode)
      .with_secrets(secrets);
    let server = McpServer::with_options(ConnectMode::Launch, BackendKind::CdpPipe, true, Arc::new(cfg));
    let server_handle = server.clone();
    let listener = TcpListener::bind((LOOPBACK, 0)).await.context("bind ephemeral port")?;
    let addr = listener.local_addr().context("listener local_addr")?;
    let options = HttpOptions {
      annotate_control_token,
      ..HttpOptions::default()
    };
    let shutdown = options.shutdown.clone();
    let handle =
      tokio::spawn(async move { serve_http_on_listener(listener, vec![HttpClient { token, server }], options).await });
    let url = format!("http://{addr}/mcp");
    Ok(Self {
      addr,
      url,
      server: server_handle,
      shutdown,
      handle,
      _tmp: tmp,
    })
  }

  async fn stop(self) -> anyhow::Result<()> {
    self.shutdown.cancel();
    let served = self.handle.await.context("join server task")??;
    served.into_result()?;
    Ok(())
  }
}

/// Minimal Streamable HTTP JSON-RPC helper that handles both `application/json`
/// and `text/event-stream` responses.
struct TestMcpClient {
  http: reqwest::Client,
  url: String,
  bearer: Option<String>,
  session_id: Option<String>,
  protocol_version: Option<String>,
  next_id: u64,
}

impl TestMcpClient {
  fn new(url: String, bearer: Option<String>) -> anyhow::Result<Self> {
    let http = reqwest::Client::builder()
      .timeout(std::time::Duration::from_secs(15))
      .build()
      .context("build reqwest client")?;
    Ok(Self {
      http,
      url,
      bearer,
      session_id: None,
      protocol_version: None,
      next_id: 1,
    })
  }

  fn next_rpc_id(&mut self) -> u64 {
    let id = self.next_id;
    self.next_id = self.next_id.saturating_add(1);
    id
  }

  async fn post_rpc(&self, payload: &Value) -> anyhow::Result<(u16, reqwest::header::HeaderMap, Option<Value>)> {
    let mut req = self
      .http
      .post(&self.url)
      .header(reqwest::header::CONTENT_TYPE, "application/json")
      .header(reqwest::header::ACCEPT, "application/json, text/event-stream");
    if let Some(ref token) = self.bearer {
      req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(ref sid) = self.session_id {
      req = req.header("mcp-session-id", sid);
    }
    if let Some(ref proto) = self.protocol_version {
      req = req.header("mcp-protocol-version", proto);
    }

    let resp = req.body(payload.to_string()).send().await.context("send MCP POST")?;
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let content_type = headers
      .get(reqwest::header::CONTENT_TYPE)
      .and_then(|v| v.to_str().ok())
      .unwrap_or("")
      .to_ascii_lowercase();
    let body = resp.text().await.context("read MCP POST body")?;

    let rpc_json = if content_type.contains("text/event-stream") {
      extract_last_rpc_from_sse(&body)
    } else if body.trim().is_empty() {
      None
    } else {
      serde_json::from_str::<Value>(body.trim()).ok()
    };

    Ok((status, headers, rpc_json))
  }

  async fn initialize(&mut self) -> anyhow::Result<Value> {
    let id = self.next_rpc_id();
    let req = json!({
      "jsonrpc": "2.0",
      "id": id,
      "method": "initialize",
      "params": {
        "protocolVersion": "2025-11-25",
        "capabilities": {},
        "clientInfo": { "name": "ferridriver-conformance-test", "version": "0.1.0" }
      }
    });
    let (status, headers, payload) = self.post_rpc(&req).await?;
    ensure!(status == 200, "initialize expected HTTP 200, got {status}");
    let rpc = payload.context("initialize returned empty/non-JSON response")?;
    ensure!(rpc.get("error").is_none(), "initialize returned error: {rpc}");

    if let Some(sid) = headers
      .get("mcp-session-id")
      .and_then(|v| v.to_str().ok())
      .filter(|s| !s.is_empty())
    {
      self.session_id = Some(sid.to_string());
    }
    if let Some(ver) = rpc
      .get("result")
      .and_then(|r| r.get("protocolVersion"))
      .and_then(Value::as_str)
    {
      self.protocol_version = Some(ver.to_string());
    }

    let notif = json!({
      "jsonrpc": "2.0",
      "method": "notifications/initialized",
      "params": {}
    });
    let (notif_status, _, _) = self.post_rpc(&notif).await?;
    ensure!(
      notif_status == 202,
      "notifications/initialized expected HTTP 202, got {notif_status}"
    );
    Ok(rpc)
  }

  async fn call_raw(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
    let id = self.next_rpc_id();
    let req = json!({
      "jsonrpc": "2.0",
      "id": id,
      "method": method,
      "params": params,
    });
    let (status, _, payload) = self.post_rpc(&req).await?;
    ensure!(status == 200, "{method} expected HTTP 200, got {status}");
    payload.with_context(|| format!("{method} returned empty/non-JSON response"))
  }

  async fn call_result(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
    let rpc = self.call_raw(method, params).await?;
    if let Some(err) = rpc.get("error") {
      bail!("{method} returned JSON-RPC error: {err}");
    }
    rpc
      .get("result")
      .cloned()
      .with_context(|| format!("{method} missing `result` field: {rpc}"))
  }
}

fn extract_last_rpc_from_sse(body: &str) -> Option<Value> {
  let mut last = None;
  let mut data_lines: Vec<&str> = Vec::new();
  for line in body.lines().chain(std::iter::once("")) {
    let line = line.trim_end_matches('\r');
    if line.is_empty() {
      if !data_lines.is_empty() {
        let joined = data_lines.join("\n");
        if let Ok(val) = serde_json::from_str::<Value>(joined.trim())
          && (val.get("result").is_some() || val.get("error").is_some())
        {
          last = Some(val);
        }
        data_lines.clear();
      }
    } else if let Some(rest) = line.strip_prefix("data:") {
      data_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
    }
  }
  last
}

/// `request` has to ask for `Connection: close`: a server may drop a client
/// that closes its own half before it is answered.
async fn raw_http(addr: SocketAddr, request: &str) -> anyhow::Result<String> {
  let mut stream = tokio::net::TcpStream::connect(addr).await.context("connect raw TCP")?;
  stream.write_all(request.as_bytes()).await.context("write raw HTTP")?;
  let mut buf = Vec::new();
  stream.read_to_end(&mut buf).await.context("read raw HTTP response")?;
  Ok(String::from_utf8_lossy(&buf).into_owned())
}

// ============================================================================
// Test 1: Full MCP 2025-11-25 conformance via ferrimock-verify (MCP-01..09)
// ============================================================================

#[tokio::test]
async fn mcp_2025_11_25_conformance_passes_ferrimock_verify_mcp_01_through_09() -> anyhow::Result<()> {
  let live = LiveHttpServer::spawn(None, false, Secrets::default()).await?;

  let mut cfg = McpCheckConfig::http(&live.url);
  cfg.strict = true;
  cfg.safe = true;
  cfg.timeout_ms = 5_000;

  let report = check_mcp_server(&cfg).await;
  eprintln!("\n=== ferrimock-verify MCP-01..09 report ===\n{}", report.render_text());

  live.stop().await?;

  let violated: Vec<_> = report
    .findings
    .iter()
    .filter(|f| f.verdict == FindingVerdict::Violated)
    .collect();
  let errors: Vec<_> = violated
    .iter()
    .filter(|f| f.severity == DiagnosticSeverity::Error)
    .collect();
  ensure!(
    errors.is_empty() && violated.is_empty(),
    "ferrimock-verify MCP-01..09 reported {} violated ({} error) finding(s):\n{}",
    violated.len(),
    errors.len(),
    report.render_text()
  );
  ensure!(
    report.sampled_ok_count >= 15,
    "expected substantial passing checks from MCP-01..09, got only {}",
    report.sampled_ok_count
  );
  Ok(())
}

// ============================================================================
// Test 2: Tool catalog size, token budget, and MCP-08 static security lint
// ============================================================================

#[tokio::test]
async fn mcp_tool_catalog_passes_mcp_08_security_lint_and_token_budget() -> anyhow::Result<()> {
  // Standard mode defaults to 15 tools (`annotate` enabled).
  // Strict sandbox and `--no-annotate` default to 14 tools (`annotate` disabled).
  for (label, strict_sandbox, annotate_override, expected_count) in [
    ("standard", false, None, 15_usize),
    ("strict", true, None, 14_usize),
    ("no-annotate", false, Some(false), 14_usize),
  ] {
    let live = LiveHttpServer::spawn_with_annotate(None, strict_sandbox, annotate_override, Secrets::default()).await?;
    let mut client = TestMcpClient::new(live.url.clone(), None)?;
    let init_rpc = client.initialize().await?;

    let tools_result = client.call_result("tools/list", json!({})).await?;
    let resources_result = client.call_result("resources/list", json!({})).await?;
    let templates_result = client.call_result("resources/templates/list", json!({})).await?;
    let prompts_result = client.call_result("prompts/list", json!({})).await?;

    let tools = tools_result
      .get("tools")
      .and_then(Value::as_array)
      .context("tools/list result missing `tools` array")?;
    let tool_names: Vec<&str> = tools
      .iter()
      .filter_map(|t| t.get("name").and_then(Value::as_str))
      .collect();

    let wire_bytes = serde_json::to_vec(&tools_result)
      .context("serialize tools/list result")?
      .len();
    eprintln!(
      "[{label}] tools/list count={} wire_bytes={} tools={tool_names:?}",
      tools.len(),
      wire_bytes
    );

    ensure!(
      tools.len() == expected_count,
      "[{label}] expected exactly {expected_count} tools, got {}: {tool_names:?}",
      tools.len()
    );
    ensure!(
      wire_bytes < 36_000,
      "[{label}] tools/list wire bytes {wire_bytes} exceeded 36,000 B token budget"
    );

    // Build full McpManifest from live server metadata and run MCP-08 static security lint.
    let manifest_json = json!({
      "serverInfo": init_rpc.get("result").and_then(|r| r.get("serverInfo")).cloned().unwrap_or_else(|| json!({})),
      "protocolVersion": init_rpc.get("result").and_then(|r| r.get("protocolVersion")).cloned().unwrap_or_else(|| json!("2025-11-25")),
      "instructions": init_rpc.get("result").and_then(|r| r.get("instructions")).cloned(),
      "tools": tools_result.get("tools").cloned().unwrap_or_else(|| json!([])),
      "resources": resources_result.get("resources").cloned().unwrap_or_else(|| json!([])),
      "resourceTemplates": templates_result.get("resourceTemplates").cloned().unwrap_or_else(|| json!([])),
      "prompts": prompts_result.get("prompts").cloned().unwrap_or_else(|| json!([])),
    });
    let manifest =
      McpManifest::from_value(&manifest_json).map_err(|e| anyhow::anyhow!("parse live McpManifest failed: {e}"))?;
    let sec_findings = lint_mcp_manifest_security(&manifest);
    ensure!(
      sec_findings.is_empty(),
      "[{label}] MCP-08 manifest security lint found {} issue(s): {sec_findings:#?}",
      sec_findings.len()
    );

    // Verify `capabilities.experimental["claude/channel"]` is advertised ONLY
    // in standard mode with annotate enabled, and omitted in strict sandbox or `--no-annotate`.
    let claude_channel_cap = init_rpc
      .get("result")
      .and_then(|r| r.get("capabilities"))
      .and_then(|c| c.get("experimental"))
      .and_then(|e| e.get("claude/channel"));
    if label == "standard" {
      ensure!(
        claude_channel_cap.is_some_and(Value::is_object),
        "[{label}] expected capabilities.experimental[\"claude/channel\"] object, got: {init_rpc}"
      );
    } else {
      ensure!(
        claude_channel_cap.is_none(),
        "[{label}] expected capabilities.experimental[\"claude/channel\"] to be omitted, got: {init_rpc}"
      );
    }

    live.stop().await?;
  }
  Ok(())
}

// ============================================================================
// Test 3: Streamable HTTP auth, Origin, Host, resources, templates & completions
// ============================================================================

#[tokio::test]
#[expect(
  clippy::too_many_lines,
  reason = "end-to-end Streamable HTTP auth, Origin/Host, resources, templates, and completion verification"
)]
async fn streamable_http_security_auth_origin_host_and_resources_end_to_end() -> anyhow::Result<()> {
  let token = "ferridriver-test-bearer-token-9f8e7d";
  let live = LiveHttpServer::spawn(Some(token.to_string()), false, Secrets::default()).await?;

  let init_body = json!({
    "jsonrpc": "2.0",
    "id": 1,
    "method": "initialize",
    "params": {
      "protocolVersion": "2025-11-25",
      "capabilities": {},
      "clientInfo": { "name": "auth-test", "version": "0.1.0" }
    }
  })
  .to_string();

  let http = reqwest::Client::new();

  // 1. Missing Bearer token -> 401
  let no_auth = http
    .post(&live.url)
    .header(reqwest::header::CONTENT_TYPE, "application/json")
    .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
    .body(init_body.clone())
    .send()
    .await?;
  ensure!(
    no_auth.status().as_u16() == 401,
    "missing bearer token expected 401, got {}",
    no_auth.status()
  );

  // 2. Wrong Bearer token -> 401
  let wrong_auth = http
    .post(&live.url)
    .header(reqwest::header::AUTHORIZATION, "Bearer wrong-token")
    .header(reqwest::header::CONTENT_TYPE, "application/json")
    .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
    .body(init_body.clone())
    .send()
    .await?;
  ensure!(
    wrong_auth.status().as_u16() == 401,
    "wrong bearer token expected 401, got {}",
    wrong_auth.status()
  );

  // 3. Disallowed Origin -> 403
  let bad_origin = http
    .post(&live.url)
    .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
    .header(reqwest::header::ORIGIN, "https://evil.example")
    .header(reqwest::header::CONTENT_TYPE, "application/json")
    .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
    .body(init_body.clone())
    .send()
    .await?;
  ensure!(
    bad_origin.status().as_u16() == 403,
    "disallowed Origin expected 403, got {}",
    bad_origin.status()
  );

  // 4. Disallowed Host -> 403 (via raw TCP so reqwest does not rewrite Host)
  let evil_host_req = format!(
    "POST /mcp HTTP/1.1\r\n\
     Host: evil.example\r\n\
     Authorization: Bearer {token}\r\n\
     Content-Type: application/json\r\n\
     Accept: application/json, text/event-stream\r\n\
     Content-Length: {}\r\n\
     Connection: close\r\n\r\n\
     {init_body}",
    init_body.len()
  );
  let evil_host_resp = raw_http(live.addr, &evil_host_req).await?;
  ensure!(
    evil_host_resp.starts_with("HTTP/1.1 403"),
    "disallowed Host expected 403, got: {evil_host_resp}"
  );

  // 5. Valid Bearer token -> 200 on initialize + tools/list
  let mut client = TestMcpClient::new(live.url.clone(), Some(token.to_string()))?;
  let _ = client.initialize().await?;
  let tools_res = client.call_result("tools/list", json!({})).await?;
  let tools = tools_res
    .get("tools")
    .and_then(Value::as_array)
    .context("tools/list missing tools")?;
  ensure!(
    tools.len() == 15,
    "expected 15 tools in standard mode, got {}",
    tools.len()
  );

  // 6. resources/templates/list returns all 3 templates
  let tmpl_res = client.call_result("resources/templates/list", json!({})).await?;
  let templates = tmpl_res
    .get("resourceTemplates")
    .and_then(Value::as_array)
    .context("resources/templates/list missing resourceTemplates")?;
  let template_uris: Vec<&str> = templates
    .iter()
    .filter_map(|t| t.get("uriTemplate").and_then(Value::as_str))
    .collect();
  ensure!(
    template_uris.len() == 3
      && template_uris.iter().any(|u| u.starts_with("browser://"))
      && template_uris.iter().any(|u| u.starts_with("artifact://"))
      && template_uris.contains(&"ferridriver://docs/{topic}"),
    "expected 3 resource templates (browser://, artifact://, ferridriver://docs/{{topic}}), got {template_uris:?}"
  );

  // 7. resources/read on all 4 ferridriver://docs/* topics succeeds without Chrome
  for (topic, expected_snippet) in [
    ("ferrimock", "routeMock"),
    ("scripting", "run_script"),
    ("bdd-steps", "run_bdd"),
    ("annotate", "browser://session/"),
  ] {
    let uri = format!("ferridriver://docs/{topic}");
    let read_res = client.call_result("resources/read", json!({ "uri": uri })).await?;
    let contents = read_res
      .get("contents")
      .and_then(Value::as_array)
      .context("resources/read missing contents")?;
    ensure!(contents.len() == 1, "expected 1 content item for {uri}");
    let item = &contents[0];
    ensure!(
      item.get("mimeType").and_then(Value::as_str) == Some("text/markdown"),
      "expected text/markdown for {uri}, got {item}"
    );
    let text = item.get("text").and_then(Value::as_str).unwrap_or("");
    ensure!(
      text.contains(expected_snippet),
      "expected {uri} to contain `{expected_snippet}`"
    );
  }

  // 8. resources/read on unknown URI returns JSON-RPC -32002 (never -32603)
  for unknown_uri in [
    "ferridriver://docs/nonexistent",
    "browser://session/default/nonexistent",
    "unknown://resource/404",
  ] {
    let rpc = client.call_raw("resources/read", json!({ "uri": unknown_uri })).await?;
    let code = rpc.get("error").and_then(|e| e.get("code")).and_then(Value::as_i64);
    ensure!(
      code == Some(-32002),
      "resources/read({unknown_uri}) expected JSON-RPC -32002, got: {rpc}"
    );
  }

  // 9. completion/complete returns completions for `topic` and `kind`
  let topic_comp = client
    .call_result(
      "completion/complete",
      json!({
        "ref": { "type": "ref/resource", "uri": "ferridriver://docs/{topic}" },
        "argument": { "name": "topic", "value": "ferri" }
      }),
    )
    .await?;
  let topic_vals: Vec<&str> = topic_comp
    .get("completion")
    .and_then(|c| c.get("values"))
    .and_then(Value::as_array)
    .context("topic completion missing values")?
    .iter()
    .filter_map(Value::as_str)
    .collect();
  ensure!(
    topic_vals == vec!["ferrimock"],
    "expected topic completion ['ferrimock'], got {topic_vals:?}"
  );

  let kind_comp = client
    .call_result(
      "completion/complete",
      json!({
        "ref": { "type": "ref/resource", "uri": "browser://session/{session}/{kind}" },
        "argument": { "name": "kind", "value": "s" }
      }),
    )
    .await?;
  let kind_vals: Vec<&str> = kind_comp
    .get("completion")
    .and_then(|c| c.get("values"))
    .and_then(Value::as_array)
    .context("kind completion missing values")?
    .iter()
    .filter_map(Value::as_str)
    .collect();
  ensure!(
    kind_vals.contains(&"snapshot") && kind_vals.contains(&"screenshot"),
    "expected kind completions containing snapshot & screenshot, got {kind_vals:?}"
  );

  live.stop().await?;
  Ok(())
}

// ============================================================================
// Test 4: run_script inline ESM + ferrimock, inline TS, artifacts, redaction,
//         and strict sandbox enforcement end-to-end
// ============================================================================

#[tokio::test]
#[expect(
  clippy::too_many_lines,
  reason = "end-to-end run_script inline ESM/ferrimock, inline TS, artifact ResourceLinks, redaction, and strict sandbox"
)]
async fn run_script_inline_esm_ferrimock_inline_ts_artifacts_and_redaction_end_to_end() -> anyhow::Result<()> {
  let secret_val = "s3cr3t-t0k3n-ferridriver-xyz";
  let secrets = Secrets::new([("TOP_SECRET".to_string(), secret_val.to_string())]);
  let live = LiveHttpServer::spawn(None, true, secrets).await?;
  let mut client = TestMcpClient::new(live.url.clone(), None)?;
  let _ = client.initialize().await?;

  // 1. Inline ESM importing `ferrimock` runs WITHOUT launching Chrome,
  //    returns structuredContent.value.sum == 42 + non-empty email, and does NOT
  //    duplicate the full pretty JSON envelope into content[].
  let esm_res = client
    .call_result(
      "tools/call",
      json!({
        "name": "run_script",
        "arguments": {
          "source": "import { fake } from 'ferrimock'; export default { email: fake.email(), sum: 40 + 2 };"
        }
      }),
    )
    .await?;
  ensure!(
    esm_res.get("isError").and_then(Value::as_bool) != Some(true),
    "inline ESM ferrimock script failed: {esm_res}"
  );
  let structured = esm_res
    .get("structuredContent")
    .context("run_script missing structuredContent")?;
  let sum = structured
    .get("value")
    .and_then(|v| v.get("sum"))
    .and_then(Value::as_i64);
  let email = structured
    .get("value")
    .and_then(|v| v.get("email"))
    .and_then(Value::as_str)
    .unwrap_or("");
  ensure!(
    sum == Some(42),
    "expected structuredContent.value.sum == 42, got {structured}"
  );
  ensure!(
    !email.is_empty() && email.contains('@'),
    "expected non-empty email from fake.email(), got `{email}`"
  );
  let content_arr = esm_res
    .get("content")
    .and_then(Value::as_array)
    .context("run_script missing content[]")?;
  ensure!(
    content_arr.len() == 1,
    "run_script content[] must not duplicate full RunScriptOutput JSON in a second block: {content_arr:?}"
  );
  let text0 = content_arr[0].get("text").and_then(Value::as_str).unwrap_or("");
  ensure!(
    !text0.contains("\"durationMs\"") && !text0.contains("\"ok\": true"),
    "content[0] must be compact summary, not full pretty-printed RunScriptOutput JSON: {text0}"
  );

  // 2. Inline TypeScript (`lang: "ts"`, `const x: number = 21 * 2; return x;`)
  //    succeeds WITHOUT launching Chrome!
  let ts_res = client
    .call_result(
      "tools/call",
      json!({
        "name": "run_script",
        "arguments": {
          "lang": "ts",
          "source": "const x: number = 21 * 2; return x;"
        }
      }),
    )
    .await?;
  ensure!(
    ts_res.get("isError").and_then(Value::as_bool) != Some(true),
    "inline TypeScript script failed: {ts_res}"
  );
  let ts_val = ts_res
    .get("structuredContent")
    .and_then(|s| s.get("value"))
    .and_then(Value::as_i64);
  ensure!(ts_val == Some(42), "expected TS script value 42, got {ts_res}");

  // 3. Writing an artifact via `artifacts.write('note.txt', ...)` returns a
  //    ResourceLink (`artifact://note.txt`) and reading it via `resources/read`
  //    redacts configured secrets!
  let art_res = client
    .call_result(
      "tools/call",
      json!({
        "name": "run_script",
        "arguments": {
          "source": "await artifacts.write('note.txt', 'secret=' + args[0]); return 'written';",
          "args": [secret_val]
        }
      }),
    )
    .await?;
  ensure!(
    art_res.get("isError").and_then(Value::as_bool) != Some(true),
    "artifact write script failed: {art_res}"
  );
  let art_content = art_res
    .get("content")
    .and_then(Value::as_array)
    .context("artifact run_script missing content")?;
  let has_link = art_content.iter().any(|block| {
    block.get("type").and_then(Value::as_str) == Some("resource_link")
      && block.get("uri").and_then(Value::as_str) == Some("artifact://note.txt")
  });
  ensure!(
    has_link,
    "expected ContentBlock::ResourceLink for artifact://note.txt, got: {art_content:?}"
  );

  let read_art = client
    .call_result("resources/read", json!({ "uri": "artifact://note.txt" }))
    .await?;
  let read_text = read_art
    .get("contents")
    .and_then(Value::as_array)
    .and_then(|arr| arr.first())
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
    .context("artifact://note.txt missing text content")?;
  ensure!(
    !read_text.contains(secret_val),
    "secret leaked in artifact://note.txt resource read: {read_text}"
  );
  ensure!(
    read_text.contains("<secret>TOP_SECRET</secret>"),
    "expected redacted placeholder <secret>TOP_SECRET</secret>, got: {read_text}"
  );

  // 4. Strict sandbox blocks disallowed `connect(...)` options cleanly
  for (label, args) in [
    ("url", json!({ "url": "http://127.0.0.1:9222" })),
    ("auto_discover", json!({ "auto_discover": true })),
    ("headless=false", json!({ "headless": false })),
    ("annotate=true", json!({ "annotate": true })),
  ] {
    let connect_res = client
      .call_result("tools/call", json!({ "name": "connect", "arguments": args }))
      .await?;
    ensure!(
      connect_res.get("isError").and_then(Value::as_bool) == Some(true),
      "strict sandbox must reject connect({label}) with isError=true, got: {connect_res}"
    );
    let connect_text = connect_res
      .get("content")
      .and_then(Value::as_array)
      .and_then(|a| a.first())
      .and_then(|b| b.get("text"))
      .and_then(Value::as_str)
      .unwrap_or("");
    ensure!(
      connect_text.contains("strict sandbox"),
      "expected strict sandbox rejection message for connect({label}), got: {connect_text}"
    );
  }

  // 5. Strict sandbox blocks `run_bdd` path traversal cleanly
  let bdd_res = client
    .call_result(
      "tools/call",
      json!({
        "name": "run_bdd",
        "arguments": { "features": ["../escape/*.feature"] }
      }),
    )
    .await?;
  ensure!(
    bdd_res.get("isError").and_then(Value::as_bool) == Some(true),
    "strict sandbox must reject run_bdd path traversal with isError=true, got: {bdd_res}"
  );
  let bdd_text = bdd_res
    .get("content")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .and_then(|b| b.get("text"))
    .and_then(Value::as_str)
    .unwrap_or("");
  ensure!(
    bdd_text.contains("strict sandbox"),
    "expected strict sandbox rejection message for run_bdd traversal, got: {bdd_text}"
  );

  live.stop().await?;
  Ok(())
}

// ============================================================================
// Test 5: Live visual annotation MCP loop — browserless resource reads,
//         MCP-06 inspect idempotency, subscriptions, and opt-in annotate tool
// ============================================================================

#[tokio::test]
#[expect(
  clippy::too_many_lines,
  reason = "end-to-end verification of annotation resources, MCP-06 idempotency, subscriptions, and opt-in annotate tool"
)]
async fn visual_annotations_resources_idempotency_subscriptions_and_opt_in_tool() -> anyhow::Result<()> {
  use ferridriver_annotate::{
    Annotation, AnnotationBatch, AnnotationBatchState, AnnotationIntent, AnnotationKind, PinTarget, ViewportRect,
  };

  let secret_val = "ann-secret-token-778899";
  let secrets = Secrets::new([("ANN_SECRET".to_string(), secret_val.to_string())]);
  let live = LiveHttpServer::spawn_with_annotate(None, false, Some(false), secrets).await?;
  let mut client = TestMcpClient::new(live.url.clone(), None)?;
  let init_rpc = client.initialize().await?;

  // 1. Server advertises resources.subscribe = true while keeping default tools strictly at 14.
  let sub_cap = init_rpc
    .get("result")
    .and_then(|r| r.get("capabilities"))
    .and_then(|c| c.get("resources"))
    .and_then(|r| r.get("subscribe"))
    .and_then(Value::as_bool);
  ensure!(
    sub_cap == Some(true),
    "expected capabilities.resources.subscribe == true, got {init_rpc}"
  );

  // 2. browser://session/default/annotations reads empty JSON with ZERO Chrome launch (MCP-07).
  let empty_read = client
    .call_result(
      "resources/read",
      json!({ "uri": "browser://session/default/annotations" }),
    )
    .await?;
  let empty_text = empty_read
    .get("contents")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
    .context("annotations resource missing text")?;
  let empty_json: Value = serde_json::from_str(empty_text).context("parse annotations resource JSON")?;
  ensure!(empty_json.get("session").and_then(Value::as_str) == Some("default"));
  ensure!(empty_json.get("pendingCount").and_then(Value::as_u64) == Some(0));
  ensure!(
    empty_json
      .get("batches")
      .and_then(Value::as_array)
      .is_some_and(Vec::is_empty)
  );

  // 3. ferridriver://docs/annotate reads cleanly with ZERO Chrome launch.
  let doc_read = client
    .call_result("resources/read", json!({ "uri": "ferridriver://docs/annotate" }))
    .await?;
  let doc_text = doc_read
    .get("contents")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
    .context("ferridriver://docs/annotate missing text")?;
  ensure!(
    doc_text.contains("annotate") && doc_text.contains("inspect(type='annotations'"),
    "unexpected annotate docs text: {doc_text}"
  );

  // 4. Push a synthetic Pending batch into the server's AnnotationStore and verify
  //    inspect(type: "annotations") is 100% pure & idempotent (MCP-06), redacts secrets,
  //    and separates <human-annotation-note> from <untrusted-page-content>.
  let store = live.server.annotation_store("default");
  let batch_id = store.next_batch_id();
  store.push_batch(AnnotationBatch {
    id: batch_id.clone(),
    state: AnnotationBatchState::Pending,
    url: format!("http://localhost:3000/checkout?token={secret_val}"),
    title: "Checkout".to_string(),
    viewport_width: 1280.0,
    viewport_height: 720.0,
    device_pixel_ratio: 2.0,
    prompt: None,
    pins: vec![Annotation {
      id: "pin_1".to_string(),
      number: 1,
      kind: AnnotationKind::Element,
      intent: AnnotationIntent::Layout,
      note: "Align CTA button with price label".to_string(),
      trusted_human_input: true,
      author: None,
      target: PinTarget {
        interactive_locator: Some("page.getByRole('button', { name: 'Pay now' })".to_string()),
        exact_selector: Some("#pay-now".to_string()),
        tag: "button".to_string(),
        inner_text: Some(format!("Pay now ({secret_val})")),
        rect: ViewportRect {
          x: 100.0,
          y: 200.0,
          width: 120.0,
          height: 40.0,
        },
        ..Default::default()
      },
      source: None,
      css: None,
      causal: None,
      flow: None,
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
    }],
    before_clean_path: None,
    annotated_image_path: None,
    before_clean_uri: None,
    annotated_image_uri: None,
    tampered: false,
    created_at_ms: 1_700_000_000_000,
    console_error_baseline: 0,
    page_error_baseline: 0,
    last_verification: None,
  });

  let call1 = client
    .call_result(
      "tools/call",
      json!({ "name": "inspect", "arguments": { "type": "annotations" } }),
    )
    .await?;
  let call2 = client
    .call_result(
      "tools/call",
      json!({ "name": "inspect", "arguments": { "type": "annotations" } }),
    )
    .await?;
  ensure!(
    call1 == call2,
    "inspect(type='annotations') must be strictly idempotent"
  );
  ensure!(
    store.pending_count() == 1,
    "inspect(type='annotations') must NEVER mutate pending -> acknowledged"
  );
  ensure!(
    store.get(&batch_id).map(|b| b.state) == Some(AnnotationBatchState::Pending),
    "batch state must remain Pending after inspect"
  );
  let inspect_text = call1
    .get("content")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
    .context("inspect(annotations) missing text")?;
  ensure!(
    !inspect_text.contains(secret_val),
    "secret leaked in inspect(annotations): {inspect_text}"
  );
  ensure!(
    inspect_text.contains("<human-annotation-note>Align CTA button with price label</human-annotation-note>"),
    "missing trusted human note boundary: {inspect_text}"
  );
  ensure!(
    inspect_text.contains("<untrusted-page-content origin=\"http://localhost:3000\">"),
    "missing untrusted page metadata boundary: {inspect_text}"
  );

  // 5. resources/subscribe succeeds for valid URIs and returns -32002 for invalid URIs.
  let _ = client
    .call_result(
      "resources/subscribe",
      json!({ "uri": "browser://session/default/annotations" }),
    )
    .await?;
  let _ = client
    .call_result(
      "resources/unsubscribe",
      json!({ "uri": "browser://session/default/annotations" }),
    )
    .await?;
  let bad_sub = client
    .call_raw(
      "resources/subscribe",
      json!({ "uri": "browser://session/default/nonexistent" }),
    )
    .await?;
  let bad_code = bad_sub.get("error").and_then(|e| e.get("code")).and_then(Value::as_i64);
  ensure!(
    bad_code == Some(-32002),
    "invalid resources/subscribe expected JSON-RPC -32002, got {bad_sub}"
  );

  live.stop().await?;

  // 6. Standard mode (`annotate` default enabled) exposes 15 tools including `annotate`
  //    with `read_only_hint = false`, passes MCP-08 static security lint, and runs
  //    `page(action: "instances")` and `annotate(action: "clear")` browserlessly.
  let opt_in = LiveHttpServer::spawn_with_annotate(None, false, None, Secrets::default()).await?;
  let mut opt_client = TestMcpClient::new(opt_in.url.clone(), None)?;
  let opt_init = opt_client.initialize().await?;

  let tools_res = opt_client.call_result("tools/list", json!({})).await?;
  let resources_res = opt_client.call_result("resources/list", json!({})).await?;
  let templates_res = opt_client.call_result("resources/templates/list", json!({})).await?;
  let prompts_res = opt_client.call_result("prompts/list", json!({})).await?;

  let tools = tools_res
    .get("tools")
    .and_then(Value::as_array)
    .context("opt-in tools/list missing tools")?;
  ensure!(
    tools.len() == 15,
    "expected 15 tools when annotate = true, got {}",
    tools.len()
  );
  let annotate_tool = tools
    .iter()
    .find(|t| t.get("name").and_then(Value::as_str) == Some("annotate"))
    .context("annotate tool missing when annotate = true")?;
  ensure!(
    annotate_tool
      .get("annotations")
      .and_then(|a| a.get("readOnlyHint"))
      .and_then(Value::as_bool)
      == Some(false),
    "annotate tool must advertise readOnlyHint = false: {annotate_tool}"
  );

  let manifest_json = json!({
    "serverInfo": opt_init.get("result").and_then(|r| r.get("serverInfo")).cloned().unwrap_or_else(|| json!({})),
    "protocolVersion": opt_init.get("result").and_then(|r| r.get("protocolVersion")).cloned().unwrap_or_else(|| json!("2025-11-25")),
    "instructions": opt_init.get("result").and_then(|r| r.get("instructions")).cloned(),
    "tools": tools_res.get("tools").cloned().unwrap_or_else(|| json!([])),
    "resources": resources_res.get("resources").cloned().unwrap_or_else(|| json!([])),
    "resourceTemplates": templates_res.get("resourceTemplates").cloned().unwrap_or_else(|| json!([])),
    "prompts": prompts_res.get("prompts").cloned().unwrap_or_else(|| json!([])),
  });
  let manifest =
    McpManifest::from_value(&manifest_json).map_err(|e| anyhow::anyhow!("parse opt-in McpManifest failed: {e}"))?;
  let sec_findings = lint_mcp_manifest_security(&manifest);
  ensure!(
    sec_findings.is_empty(),
    "MCP-08 security lint failed with annotate enabled: {sec_findings:#?}"
  );

  // Calling annotate(action: "clear") and page(action: "instances") succeed browserlessly.
  let clear_res = opt_client
    .call_result(
      "tools/call",
      json!({ "name": "annotate", "arguments": { "action": "clear" } }),
    )
    .await?;
  ensure!(
    clear_res.get("isError").and_then(Value::as_bool) != Some(true),
    "annotate(clear) failed: {clear_res}"
  );

  let instances_res = opt_client
    .call_result(
      "tools/call",
      json!({ "name": "page", "arguments": { "action": "instances" } }),
    )
    .await?;
  ensure!(
    instances_res.get("isError").and_then(Value::as_bool) != Some(true),
    "page(instances) failed: {instances_res}"
  );
  let instances_text = instances_res
    .get("content")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
    .unwrap_or("");
  ensure!(
    instances_text.contains("Browser Instances") && instances_text.contains("chromium"),
    "unexpected page(instances) output: {instances_text}"
  );

  // Calling annotate(action: "collect") fails fast via instance_health without launching/bridging Chrome.
  let collect_res = opt_client
    .call_result(
      "tools/call",
      json!({ "name": "annotate", "arguments": { "action": "collect" } }),
    )
    .await?;
  ensure!(
    collect_res.get("isError").and_then(Value::as_bool) == Some(true),
    "annotate(collect) must fail cleanly via instance_health: {collect_res}"
  );
  let collect_text = collect_res
    .get("content")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
    .unwrap_or("");
  ensure!(
    collect_text.contains("browser disabled in conformance test"),
    "annotate(collect) must check instance_health before discovery/launch, got: {collect_text}"
  );

  opt_in.stop().await?;
  Ok(())
}

// ============================================================================
// Test 6: End-to-end Claude Code channel push (`notifications/claude/channel`)
//         and loopback event bridge fan-out with secret redaction
// ============================================================================

#[tokio::test]
#[expect(
  clippy::too_many_lines,
  reason = "end-to-end verification of Claude Code channel push over Streamable HTTP SSE with secret redaction"
)]
async fn claude_code_channel_notification_pushes_redacted_framed_batch_over_sse() -> anyhow::Result<()> {
  use ferridriver_annotate::{
    Annotation, AnnotationBatch, AnnotationBatchState, AnnotationIntent, AnnotationKind, PinTarget, ViewportRect,
  };

  let secret_val = "claude-chan-secret-556677";
  let secrets = Secrets::new([("CHAN_SECRET".to_string(), secret_val.to_string())]);
  let live = LiveHttpServer::spawn(None, false, secrets).await?;

  // Initialize as Claude Code (`clientInfo.name = "claude-code"`).
  let mut client = TestMcpClient::new(live.url.clone(), None)?;
  let init_req = json!({
    "jsonrpc": "2.0",
    "id": client.next_rpc_id(),
    "method": "initialize",
    "params": {
      "protocolVersion": "2025-11-25",
      "capabilities": { "experimental": { "claude/channel": {} } },
      "clientInfo": { "name": "claude-code", "version": "2.0.0" }
    }
  });
  let (status, headers, payload) = client.post_rpc(&init_req).await?;
  ensure!(status == 200, "claude initialize expected 200, got {status}");
  let init_rpc = payload.context("claude initialize missing payload")?;
  ensure!(
    init_rpc
      .get("result")
      .and_then(|r| r.get("capabilities"))
      .and_then(|c| c.get("experimental"))
      .and_then(|e| e.get("claude/channel"))
      .is_some_and(Value::is_object),
    "server must advertise capabilities.experimental[\"claude/channel\"]: {init_rpc}"
  );
  let session_id = headers
    .get("mcp-session-id")
    .and_then(|v| v.to_str().ok())
    .context("missing mcp-session-id header")?
    .to_string();
  client.session_id = Some(session_id.clone());
  client.protocol_version = Some("2025-11-25".to_string());

  let notif = json!({
    "jsonrpc": "2.0",
    "method": "notifications/initialized",
    "params": {}
  });
  let (notif_status, _, _) = client.post_rpc(&notif).await?;
  ensure!(
    notif_status == 202,
    "notifications/initialized expected 202, got {notif_status}"
  );

  // Open standalone Streamable HTTP GET SSE stream so server-initiated notifications arrive.
  let mut sse_stream = tokio::net::TcpStream::connect(live.addr)
    .await
    .context("connect SSE stream")?;
  let sse_req = format!(
    "GET /mcp HTTP/1.1\r\n\
     Host: 127.0.0.1:{port}\r\n\
     Accept: text/event-stream\r\n\
     mcp-session-id: {session_id}\r\n\
     mcp-protocol-version: 2025-11-25\r\n\r\n",
    port = live.addr.port(),
  );
  sse_stream
    .write_all(sse_req.as_bytes())
    .await
    .context("write SSE GET")?;

  // Give the server a brief moment to register the SSE receiver + on_initialized peer.
  tokio::time::sleep(std::time::Duration::from_millis(80)).await;

  let batch = AnnotationBatch {
    id: "ann_chan_01".to_string(),
    state: AnnotationBatchState::Pending,
    url: format!("http://localhost:3000/billing?key={secret_val}"),
    title: "Billing".to_string(),
    viewport_width: 1280.0,
    viewport_height: 720.0,
    device_pixel_ratio: 2.0,
    prompt: None,
    pins: vec![Annotation {
      id: "pin_1".to_string(),
      number: 1,
      kind: AnnotationKind::Element,
      intent: AnnotationIntent::Fix,
      note: "Increase spacing above invoice table".to_string(),
      trusted_human_input: true,
      author: None,
      target: PinTarget {
        interactive_locator: Some("page.getByRole('table')".to_string()),
        exact_selector: Some("#invoice-table".to_string()),
        tag: "table".to_string(),
        inner_text: Some(format!("Invoice {secret_val}")),
        rect: ViewportRect {
          x: 20.0,
          y: 80.0,
          width: 600.0,
          height: 300.0,
        },
        ..Default::default()
      },
      source: None,
      css: None,
      causal: None,
      flow: None,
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
    }],
    before_clean_path: None,
    annotated_image_path: None,
    before_clean_uri: None,
    annotated_image_uri: None,
    tampered: false,
    created_at_ms: 1_700_000_000_000,
    console_error_baseline: 0,
    page_error_baseline: 0,
    last_verification: None,
  };

  live.server.publish_annotation_batch("live:ui", &batch);

  let mut received = String::new();
  let mut buf = [0_u8; 8192];
  let read_res = tokio::time::timeout(std::time::Duration::from_secs(3), async {
    while !received.contains("notifications/claude/channel") {
      let n = sse_stream.read(&mut buf).await?;
      if n == 0 {
        break;
      }
      received.push_str(&String::from_utf8_lossy(buf.get(..n).unwrap_or(&[])));
    }
    Ok::<(), std::io::Error>(())
  })
  .await;
  ensure!(
    read_res.is_ok(),
    "timed out waiting for notifications/claude/channel over SSE; got: {received}"
  );
  ensure!(
    received.contains("notifications/claude/channel"),
    "missing notifications/claude/channel method: {received}"
  );
  ensure!(
    !received.contains(secret_val),
    "secret leaked in notifications/claude/channel payload: {received}"
  );
  ensure!(
    received.contains("<secret>CHAN_SECRET</secret>"),
    "expected redacted placeholder in channel notification: {received}"
  );
  ensure!(
    received.contains("<human-annotation-note>Increase spacing above invoice table</human-annotation-note>"),
    "missing trusted human note boundary in channel notification: {received}"
  );
  ensure!(
    received.contains("annotation_batch") && received.contains("ann_chan_01") && received.contains("live_ui"),
    "missing sanitized meta fields in channel notification: {received}"
  );

  drop(sse_stream);
  live.stop().await?;
  Ok(())
}

// ============================================================================
// Test 7: Remote AnnotationMode + strict sandbox + remote-artifacts +
//         bearer-isolated `/annotate/*` control surface
// ============================================================================

#[tokio::test]
#[expect(
  clippy::too_many_lines,
  reason = "end-to-end verification of Remote AnnotationMode, strict sandbox, remote-artifacts stripping, provenance formatting, and /annotate/* bearer isolation"
)]
async fn remote_annotation_mode_strict_sandbox_remote_artifacts_and_bearer_isolation() -> anyhow::Result<()> {
  use ferridriver_annotate::{
    Annotation, AnnotationAuthor, AnnotationBatch, AnnotationBatchState, AnnotationIntent, AnnotationKind,
    GuardrailReport, OwnerFrame, PinTarget, SourceProvenance, VerifyReport, ViewportRect,
  };

  let mcp_token = "mcp-client-token-strict-111";
  let control_token = "annotate-control-token-isolated-222";
  let live = LiveHttpServer::spawn_full(
    Some(mcp_token.to_string()),
    Some(control_token.to_string()),
    true,
    true,
    None,
    Some(AnnotationMode::Remote),
    Secrets::default(),
  )
  .await?;

  let mut client = TestMcpClient::new(live.url.clone(), Some(mcp_token.to_string()))?;
  let init_rpc = client.initialize().await?;

  // 1. Remote mode under --sandbox strict + --remote-artifacts advertises `claude/channel`
  //    AND exposes 15 tools (< 36,000 B) passing MCP-08 static security lint!
  let claude_channel_cap = init_rpc
    .get("result")
    .and_then(|r| r.get("capabilities"))
    .and_then(|c| c.get("experimental"))
    .and_then(|e| e.get("claude/channel"));
  ensure!(
    claude_channel_cap.is_some_and(Value::is_object),
    "Remote mode under strict sandbox must advertise capabilities.experimental[\"claude/channel\"]: {init_rpc}"
  );

  let tools_result = client.call_result("tools/list", json!({})).await?;
  let resources_result = client.call_result("resources/list", json!({})).await?;
  let templates_result = client.call_result("resources/templates/list", json!({})).await?;
  let prompts_result = client.call_result("prompts/list", json!({})).await?;

  let tools = tools_result
    .get("tools")
    .and_then(Value::as_array)
    .context("remote tools/list missing tools")?;
  let wire_bytes = serde_json::to_vec(&tools_result)
    .context("serialize remote tools/list")?
    .len();
  eprintln!(
    "[remote-strict] tools/list count={} wire_bytes={wire_bytes}",
    tools.len()
  );
  ensure!(
    tools.len() == 15,
    "expected 15 tools in Remote + strict sandbox mode, got {}",
    tools.len()
  );
  ensure!(
    wire_bytes < 36_000,
    "remote tools/list wire bytes {wire_bytes} exceeded 36,000 B budget"
  );

  let manifest_json = json!({
    "serverInfo": init_rpc.get("result").and_then(|r| r.get("serverInfo")).cloned().unwrap_or_else(|| json!({})),
    "protocolVersion": init_rpc.get("result").and_then(|r| r.get("protocolVersion")).cloned().unwrap_or_else(|| json!("2025-11-25")),
    "instructions": init_rpc.get("result").and_then(|r| r.get("instructions")).cloned(),
    "tools": tools_result.get("tools").cloned().unwrap_or_else(|| json!([])),
    "resources": resources_result.get("resources").cloned().unwrap_or_else(|| json!([])),
    "resourceTemplates": templates_result.get("resourceTemplates").cloned().unwrap_or_else(|| json!([])),
    "prompts": prompts_result.get("prompts").cloned().unwrap_or_else(|| json!([])),
  });
  let manifest =
    McpManifest::from_value(&manifest_json).map_err(|e| anyhow::anyhow!("parse remote McpManifest failed: {e}"))?;
  let sec_findings = lint_mcp_manifest_security(&manifest);
  ensure!(
    sec_findings.is_empty(),
    "MCP-08 manifest security lint failed in Remote + strict mode: {sec_findings:#?}"
  );

  // 2. Push a batch with host paths, author attribution, and untrusted_source_url owner_stack;
  //    verify remote-artifacts strips host *_path fields while preserving artifact:// URIs,
  //    and Markdown renders [by Alice] + untrusted_source_url in owner_stack!
  let store = live.server.annotation_store("default");
  let batch_id = store.next_batch_id();
  store.push_batch(AnnotationBatch {
    id: batch_id.clone(),
    state: AnnotationBatchState::Pending,
    url: "https://app.example.com/checkout".to_string(),
    title: "Checkout".to_string(),
    viewport_width: 1280.0,
    viewport_height: 720.0,
    device_pixel_ratio: 2.0,
    prompt: None,
    pins: vec![Annotation {
      id: "pin_1".to_string(),
      number: 1,
      kind: AnnotationKind::Element,
      intent: AnnotationIntent::Layout,
      note: "Tighten card padding".to_string(),
      trusted_human_input: true,
      author: Some(AnnotationAuthor {
        id: "usr_alice".to_string(),
        name: "Alice".to_string(),
        color: Some("#ff4d4f".to_string()),
      }),
      target: PinTarget {
        interactive_locator: Some("page.getByRole('button', { name: 'Submit' })".to_string()),
        exact_selector: Some("#submit-btn".to_string()),
        tag: "button".to_string(),
        rect: ViewportRect {
          x: 40.0,
          y: 90.0,
          width: 140.0,
          height: 44.0,
        },
        ..Default::default()
      },
      source: Some(SourceProvenance {
        framework: Some("react".to_string()),
        component: Some(OwnerFrame {
          component: "SubmitButton".to_string(),
          env: Some("Client".to_string()),
          workspace_file: None,
          untrusted_source_url: Some("https://cdn.example.com/src/SubmitButton.tsx".to_string()),
          line: Some(18),
          column: Some(4),
        }),
        owner_stack: vec![OwnerFrame {
          component: "CheckoutCard".to_string(),
          env: Some("Client".to_string()),
          workspace_file: None,
          untrusted_source_url: Some("https://cdn.example.com/src/CheckoutCard.tsx".to_string()),
          line: Some(42),
          column: None,
        }],
        island: None,
        handlers: Vec::new(),
      }),
      css: None,
      causal: None,
      flow: None,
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
    }],
    before_clean_path: Some(PathBuf::from("/var/lib/secret-host-path/before-clean.png")),
    annotated_image_path: Some(PathBuf::from("/var/lib/secret-host-path/annotated.png")),
    before_clean_uri: Some(format!("artifact://annotations/{batch_id}/before-clean.png")),
    annotated_image_uri: Some(format!("artifact://annotations/{batch_id}/annotated.png")),
    tampered: false,
    created_at_ms: 1_700_000_000_000,
    console_error_baseline: 0,
    page_error_baseline: 0,
    last_verification: Some(VerifyReport {
      batch_id: batch_id.clone(),
      passed: true,
      verified_at_ms: 1_700_000_005_000,
      pins: Vec::new(),
      guardrails: GuardrailReport::default(),
      before_after_path: Some(PathBuf::from("/var/lib/secret-host-path/verify.png")),
      before_after_uri: Some(format!("artifact://annotations/{batch_id}/verify.png")),
      graduated: None,
    }),
  });

  // 2a. Resource JSON strips host paths and preserves artifact:// URIs.
  let res_read = client
    .call_result(
      "resources/read",
      json!({ "uri": "browser://session/default/annotations" }),
    )
    .await?;
  let res_text = res_read
    .get("contents")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
    .context("remote annotations resource missing text")?;
  ensure!(
    !res_text.contains("secret-host-path"),
    "host path leaked in browser://session/default/annotations JSON: {res_text}"
  );
  let res_json: Value = serde_json::from_str(res_text).context("parse remote annotations JSON")?;
  let first_batch = res_json
    .get("batches")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .context("missing first batch")?;
  ensure!(first_batch.get("beforeCleanPath").is_none());
  ensure!(first_batch.get("annotatedImagePath").is_none());
  ensure!(
    first_batch
      .get("lastVerification")
      .and_then(|v| v.get("beforeAfterPath"))
      .is_none()
  );
  ensure!(
    first_batch.get("beforeCleanUri").and_then(Value::as_str)
      == Some(format!("artifact://annotations/{batch_id}/before-clean.png").as_str())
  );
  ensure!(
    first_batch.get("annotatedImageUri").and_then(Value::as_str)
      == Some(format!("artifact://annotations/{batch_id}/annotated.png").as_str())
  );
  ensure!(
    first_batch
      .get("lastVerification")
      .and_then(|v| v.get("beforeAfterUri"))
      .and_then(Value::as_str)
      == Some(format!("artifact://annotations/{batch_id}/verify.png").as_str())
  );

  // 2b. inspect(type="annotations", format="json") also strips host paths.
  let inspect_json_res = client
    .call_result(
      "tools/call",
      json!({ "name": "inspect", "arguments": { "type": "annotations", "format": "json" } }),
    )
    .await?;
  let inspect_json_text = inspect_json_res
    .get("content")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
    .context("inspect(annotations, json) missing text")?;
  ensure!(
    !inspect_json_text.contains("secret-host-path"),
    "host path leaked in inspect(annotations, json): {inspect_json_text}"
  );
  ensure!(
    inspect_json_text.contains("artifact://annotations/"),
    "artifact:// URI missing in inspect(annotations, json): {inspect_json_text}"
  );

  // 2c. inspect(type="annotations") Markdown shows [by Alice] and untrusted_source_url in owner_stack.
  let inspect_md_res = client
    .call_result(
      "tools/call",
      json!({ "name": "inspect", "arguments": { "type": "annotations" } }),
    )
    .await?;
  let inspect_md_text = inspect_md_res
    .get("content")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
    .context("inspect(annotations, md) missing text")?;
  ensure!(
    inspect_md_text.contains("## #1 [layout] [by Alice]"),
    "missing [by Alice] author label in pin heading: {inspect_md_text}"
  );
  ensure!(
    inspect_md_text.contains("Owner stack: CheckoutCard (https://cdn.example.com/src/CheckoutCard.tsx:42)"),
    "missing untrusted_source_url fallback in owner_stack: {inspect_md_text}"
  );

  // 3. connect(headless: true, annotate: true) is permitted under strict_sandbox + Remote
  //    (reaches instance_health rather than strict sandbox/headed rejection), while
  //    connect(headless: false) is STILL rejected by strict sandbox.
  let conn_remote = client
    .call_result(
      "tools/call",
      json!({ "name": "connect", "arguments": { "headless": true, "annotate": true } }),
    )
    .await?;
  let conn_remote_text = conn_remote
    .get("content")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
    .unwrap_or("");
  ensure!(
    conn_remote_text.contains("browser disabled in conformance test"),
    "connect(headless=true, annotate=true) in Remote mode should pass validation and hit instance_health, got: {conn_remote_text}"
  );

  let conn_headed = client
    .call_result(
      "tools/call",
      json!({ "name": "connect", "arguments": { "headless": false } }),
    )
    .await?;
  let conn_headed_text = conn_headed
    .get("content")
    .and_then(Value::as_array)
    .and_then(|a| a.first())
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
    .unwrap_or("");
  ensure!(
    conn_headed_text.contains("strict sandbox"),
    "connect(headless=false) must remain blocked under strict sandbox, got: {conn_headed_text}"
  );

  // 4. Bearer token isolation on `/annotate/*` vs `/mcp`:
  let http = reqwest::Client::new();
  let base = format!("http://{}", live.addr);

  // 4a. Missing token -> 401 on /annotate/events, /annotate/submit, /annotate/clear
  for (method, path) in [
    ("GET", "/annotate/events?session=default"),
    ("POST", "/annotate/submit"),
    ("POST", "/annotate/clear"),
  ] {
    let req = if method == "GET" {
      http.get(format!("{base}{path}"))
    } else {
      http.post(format!("{base}{path}")).json(&json!({}))
    };
    let resp = req.send().await?;
    ensure!(
      resp.status().as_u16() == 401,
      "{method} {path} without token expected 401, got {}",
      resp.status()
    );
  }

  // 4b. MCP token MUST get 401 on /annotate/events and /annotate/submit (strict bearer isolation!)
  let mcp_on_events = http
    .get(format!("{base}/annotate/events?session=default"))
    .header(reqwest::header::AUTHORIZATION, format!("Bearer {mcp_token}"))
    .send()
    .await?;
  ensure!(
    mcp_on_events.status().as_u16() == 401,
    "MCP token on /annotate/events must get 401, got {}",
    mcp_on_events.status()
  );

  let mcp_on_submit = http
    .post(format!("{base}/annotate/submit"))
    .header(reqwest::header::AUTHORIZATION, format!("Bearer {mcp_token}"))
    .json(&json!({}))
    .send()
    .await?;
  ensure!(
    mcp_on_submit.status().as_u16() == 401,
    "MCP token on /annotate/submit must get 401, got {}",
    mcp_on_submit.status()
  );

  // 4c. Control token MUST get 401 on /mcp (strict isolation in reverse too!)
  let ctrl_on_mcp = http
    .post(&live.url)
    .header(reqwest::header::AUTHORIZATION, format!("Bearer {control_token}"))
    .header(reqwest::header::CONTENT_TYPE, "application/json")
    .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
    .body(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"bad","version":"0.1"}}}"#)
    .send()
    .await?;
  ensure!(
    ctrl_on_mcp.status().as_u16() == 401,
    "annotate_control_token on /mcp must get 401, got {}",
    ctrl_on_mcp.status()
  );

  // 4d. Disallowed browser Origin with valid control token -> 403 Forbidden
  let bad_origin = http
    .post(format!("{base}/annotate/clear"))
    .header(reqwest::header::AUTHORIZATION, format!("Bearer {control_token}"))
    .header(reqwest::header::ORIGIN, "https://evil.example")
    .json(&json!({}))
    .send()
    .await?;
  ensure!(
    bad_origin.status().as_u16() == 403,
    "disallowed Origin on /annotate/clear expected 403, got {}",
    bad_origin.status()
  );

  // 4e. Valid annotate_control_token (no Origin, server-to-server) succeeds!
  let clear_ok = http
    .post(format!("{base}/annotate/clear"))
    .header(reqwest::header::AUTHORIZATION, format!("Bearer {control_token}"))
    .json(&json!({ "session": "default" }))
    .send()
    .await?;
  ensure!(
    clear_ok.status().as_u16() == 200,
    "valid annotate_control_token on /annotate/clear expected 200, got {}",
    clear_ok.status()
  );
  let clear_body: Value = clear_ok.json().await?;
  ensure!(clear_body.get("cleared").and_then(Value::as_bool) == Some(true));

  let del_ok = http
    .delete(format!("{base}/annotate/pins/pin_999?session=default"))
    .header(reqwest::header::AUTHORIZATION, format!("Bearer {control_token}"))
    .send()
    .await?;
  ensure!(
    del_ok.status().as_u16() == 200,
    "valid annotate_control_token on DELETE /annotate/pins/{{pin_id}} expected 200, got {}",
    del_ok.status()
  );
  let del_body: Value = del_ok.json().await?;
  ensure!(del_body.get("deleted").and_then(Value::as_bool) == Some(false));

  // 4f. Valid annotate_control_token on /annotate/events passes auth (reaches page resolution,
  //     which returns 503 here only because ConformanceConfig disables browser launch).
  let events_authed = http
    .get(format!("{base}/annotate/events?session=default"))
    .header(reqwest::header::AUTHORIZATION, format!("Bearer {control_token}"))
    .send()
    .await?;
  ensure!(
    events_authed.status().as_u16() == 503,
    "valid annotate_control_token on /annotate/events should pass auth and return 503 in browserless conformance test, got {}",
    events_authed.status()
  );

  live.stop().await?;
  Ok(())
}
