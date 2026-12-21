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
use ferridriver_mcp::server::{McpServer, McpServerConfig};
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
  secrets: Secrets,
}

impl ConformanceConfig {
  fn new(root: PathBuf) -> Self {
    Self {
      root,
      strict_sandbox: false,
      secrets: Secrets::default(),
    }
  }

  fn with_strict_sandbox(mut self, strict: bool) -> Self {
    self.strict_sandbox = strict;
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

  fn instance_health(&self, _instance: &str) -> Result<(), String> {
    Err("browser disabled in conformance test".to_string())
  }
}

struct LiveHttpServer {
  addr: SocketAddr,
  url: String,
  shutdown: CancellationToken,
  handle: JoinHandle<anyhow::Result<Served>>,
  _tmp: tempfile::TempDir,
}

impl LiveHttpServer {
  async fn spawn(token: Option<String>, strict_sandbox: bool, secrets: Secrets) -> anyhow::Result<Self> {
    let tmp = tempfile::tempdir().context("create temp dir")?;
    let cfg = ConformanceConfig::new(tmp.path().to_path_buf())
      .with_strict_sandbox(strict_sandbox)
      .with_secrets(secrets);
    let server = McpServer::with_options(ConnectMode::Launch, BackendKind::CdpPipe, true, Arc::new(cfg));
    let listener = TcpListener::bind((LOOPBACK, 0)).await.context("bind ephemeral port")?;
    let addr = listener.local_addr().context("listener local_addr")?;
    let options = HttpOptions::default();
    let shutdown = options.shutdown.clone();
    let handle =
      tokio::spawn(async move { serve_http_on_listener(listener, vec![HttpClient { token, server }], options).await });
    let url = format!("http://{addr}/mcp");
    Ok(Self {
      addr,
      url,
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

async fn raw_http(addr: SocketAddr, request: &str) -> anyhow::Result<String> {
  let mut stream = tokio::net::TcpStream::connect(addr).await.context("connect raw TCP")?;
  stream.write_all(request.as_bytes()).await.context("write raw HTTP")?;
  stream.shutdown().await.context("shutdown write half")?;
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

  let errors: Vec<_> = report
    .findings
    .iter()
    .filter(|f| f.verdict == FindingVerdict::Violated && f.severity == DiagnosticSeverity::Error)
    .collect();
  ensure!(
    errors.is_empty(),
    "ferrimock-verify MCP-01..09 reported {} error finding(s):\n{}",
    errors.len(),
    report.render_text()
  );
  ensure!(
    report.proved_count >= 15,
    "expected substantial proved checks from MCP-01..09, got only {}",
    report.proved_count
  );
  Ok(())
}

// ============================================================================
// Test 2: Tool catalog size, token budget, and MCP-08 static security lint
// ============================================================================

#[tokio::test]
async fn mcp_tool_catalog_passes_mcp_08_security_lint_and_token_budget() -> anyhow::Result<()> {
  let live = LiveHttpServer::spawn(None, false, Secrets::default()).await?;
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
    "tools/list count={} wire_bytes={} (down from 59,395 B) tools={tool_names:?}",
    tools.len(),
    wire_bytes
  );

  ensure!(
    tools.len() == 14,
    "expected exactly 14 tools, got {}: {tool_names:?}",
    tools.len()
  );
  ensure!(
    wire_bytes < 36_000,
    "tools/list wire bytes {wire_bytes} exceeded 36,000 B token budget"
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
    "MCP-08 manifest security lint found {} issue(s): {sec_findings:#?}",
    sec_findings.len()
  );

  live.stop().await?;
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
  ensure!(tools.len() == 14, "expected 14 tools, got {}", tools.len());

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

  // 7. resources/read on all 3 ferridriver://docs/* topics succeeds without Chrome
  for (topic, expected_snippet) in [
    ("ferrimock", "routeMock"),
    ("scripting", "run_script"),
    ("bdd-steps", "run_bdd"),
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

  // 4. Strict sandbox blocks `connect({ url: 'http://127.0.0.1:9222' })` cleanly
  let connect_res = client
    .call_result(
      "tools/call",
      json!({
        "name": "connect",
        "arguments": { "url": "http://127.0.0.1:9222" }
      }),
    )
    .await?;
  ensure!(
    connect_res.get("isError").and_then(Value::as_bool) == Some(true),
    "strict sandbox must reject connect(url) with isError=true, got: {connect_res}"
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
    "expected strict sandbox rejection message for connect(url), got: {connect_text}"
  );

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
