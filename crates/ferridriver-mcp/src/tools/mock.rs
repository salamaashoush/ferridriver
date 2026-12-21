//! In-process `ferrimock` management MCP tool (`mock`), scoped per browser session/context.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use ferridriver::mock::{Expected, HarLoadOptions, MockNotFound, MockRouter, UrlMatchingMode};
use ferridriver::url_matcher::UrlMatcher;
use rmcp::{ErrorData, handler::server::wrapper::Parameters, model::CallToolResult, tool, tool_router};

use crate::params::{MockNotFoundMode, MockParams, MockToolAction, MockVerifyMode};
use crate::server::McpServer;

#[tool_router(router = mock_router, vis = "pub")]
impl McpServer {
  #[tool(
    name = "mock",
    title = "In-Process HTTP / WS / AI / MCP Mock Router",
    description = "Manage in-process `ferrimock` mocks mounted directly on the active browser context (zero external server). \
    Supports declarative REST, GraphQL, WebSocket (`ws:`), OpenAI/Anthropic/Gemini `ai:`, Streamable HTTP `mcp:`, `sse:`, and host-scoped HAR 1.2 (`.har`/`.har.gz`/`.har.zip`) replay. \
    REQUIRED param `action`: \
    `load_path` (pass `path` to a `ferrimock` directory or `.yaml`/`.yml`/`.json`/`.har`/`.har.gz`/`.har.zip`/`.graphql`/`.gql` file), \
    `load_yaml` (pass `yaml`), `load_json` (pass `json`), `load_har` (pass `har`), \
    `clear` (unmount and discard active mocks), `stats` (hit/miss/error/patch/canary counters), \
    `coverage` (per-mock hit coverage), `unmatched` (unmatched request log when `track_unmatched: true`), \
    `verify` (assert `mock_id` hit count with `expected` and `count`). \
    Optional `url` glob pre-filter (e.g. `**/api/**`) skips non-matching browser traffic; optional `preserve_latency` toggles HAR delay replay. \
    Mocks loaded before `navigate` automatically intercept the first page load.",
    annotations(read_only_hint = false, open_world_hint = false)
  )]
  async fn mock(&self, Parameters(p): Parameters<MockParams>) -> Result<CallToolResult, ErrorData> {
    self
      .on_session(p.session.as_opt(), async |s| match p.action {
        MockToolAction::LoadYaml => {
          let yaml = p
            .yaml
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| Self::err("mock(action='load_yaml') requires a non-empty `yaml` parameter"))?;
          self.mock_load(&s, &p, MockPayload::Yaml(yaml)).await
        },
        MockToolAction::LoadJson => {
          let json = p
            .json
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| Self::err("mock(action='load_json') requires a non-empty `json` parameter"))?;
          self.mock_load(&s, &p, MockPayload::Json(json)).await
        },
        MockToolAction::LoadHar => {
          let har = p
            .har
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| Self::err("mock(action='load_har') requires a non-empty `har` parameter"))?;
          self.mock_load(&s, &p, MockPayload::Har(har)).await
        },
        MockToolAction::LoadPath => {
          let raw_path = p
            .path
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| Self::err("mock(action='load_path') requires a non-empty `path` parameter"))?;
          let resolved = self.resolve_mock_path(raw_path)?;
          self.mock_load(&s, &p, MockPayload::Path(&resolved)).await
        },
        MockToolAction::Clear => {
          let cleared = if let Some(prev) = self.state.take_mock_state(&s) {
            prev.disposable.dispose().await.map_err(Self::err)?;
            true
          } else {
            false
          };
          let out = serde_json::json!({
            "ok": true,
            "action": "clear",
            "cleared": cleared,
            "session": s,
          });
          self.ok_json(&out)
        },
        MockToolAction::Stats => {
          let router = self.state.mock_router(&s);
          let out = match router {
            Some(router) => serde_json::json!({
              "active": true,
              "session": s,
              "mock_count": router.mock_count(),
              "stats": router.stats(),
            }),
            None => serde_json::json!({
              "active": false,
              "session": s,
              "mock_count": 0,
              "stats": ferridriver::mock::MockRouterStats::default(),
            }),
          };
          self.ok_json(&out)
        },
        MockToolAction::Coverage => {
          let router = self.state.mock_router(&s);
          let out = match router {
            Some(router) => serde_json::json!({
              "active": true,
              "session": s,
              "coverage": router.coverage(),
            }),
            None => serde_json::json!({
              "active": false,
              "session": s,
              "coverage": serde_json::Value::Null,
            }),
          };
          self.ok_json(&out)
        },
        MockToolAction::Unmatched => {
          let router = self.state.mock_router(&s);
          let out = match router {
            Some(router) => serde_json::json!({
              "active": true,
              "session": s,
              "unmatched": router.unmatched(),
            }),
            None => serde_json::json!({
              "active": false,
              "session": s,
              "unmatched": { "requests": [], "total": 0, "dropped": 0 },
            }),
          };
          self.ok_json(&out)
        },
        MockToolAction::Verify => {
          let mock_id = p
            .mock_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| Self::err("mock(action='verify') requires a non-empty `mock_id` parameter"))?;
          let router = self
            .state
            .mock_router(&s)
            .ok_or_else(|| Self::err(format!("no active mock router mounted for session '{s}'")))?;
          let expected = resolve_expected(p.expected, p.count);
          match router.verify(mock_id, expected) {
            Ok(matched) => {
              let out = serde_json::json!({
                "ok": true,
                "action": "verify",
                "session": s,
                "mock_id": mock_id,
                "matched": matched,
              });
              self.ok_json(&out)
            },
            Err(err) => Err(Self::err(format!("mock verification failed: {err}"))),
          }
        },
      })
      .await
  }
}

enum MockPayload<'a> {
  Yaml(&'a str),
  Json(&'a str),
  Har(&'a str),
  Path(&'a Path),
}

impl MockPayload<'_> {
  const fn action_name(&self) -> &'static str {
    match self {
      Self::Yaml(_) => "load_yaml",
      Self::Json(_) => "load_json",
      Self::Har(_) => "load_har",
      Self::Path(_) => "load_path",
    }
  }
}

impl McpServer {
  fn ok_json(&self, value: &serde_json::Value) -> Result<CallToolResult, ErrorData> {
    let text = serde_json::to_string_pretty(value).map_err(Self::err)?;
    Ok(self.ok_text(text))
  }

  fn mock_sandbox_roots(&self) -> Vec<PathBuf> {
    let mut roots = Vec::with_capacity(2);
    if let Some(dir) = self.artifacts_dir.as_ref() {
      roots.push(dir.root().to_path_buf());
    } else {
      roots.push(self.config.artifacts_root());
    }
    if let Some(root) = self.script_root.as_ref() {
      roots.push(root.clone());
    } else {
      roots.push(self.config.script_root());
    }
    roots
  }

  fn resolve_mock_path(&self, raw: &str) -> Result<PathBuf, ErrorData> {
    let raw_path = Path::new(raw);
    if !self.config.strict_sandbox() {
      return Ok(raw_path.to_path_buf());
    }
    if raw_path.components().any(|c| matches!(c, Component::ParentDir)) {
      return Err(Self::err(format!(
        "mock(action='load_path') path '{raw}' rejected in strict sandbox: parent directory ('..') traversal is not allowed"
      )));
    }
    let canonical_roots: Vec<(PathBuf, PathBuf)> = self
      .mock_sandbox_roots()
      .into_iter()
      .filter_map(|root| std::fs::canonicalize(&root).ok().map(|canon| (root, canon)))
      .collect();
    if canonical_roots.is_empty() {
      return Err(Self::err(
        "mock(action='load_path') rejected in strict sandbox: no readable artifacts_root or script_root is available",
      ));
    }
    let candidate = if raw_path.is_absolute() {
      let within_declared = canonical_roots
        .iter()
        .any(|(orig, canon)| raw_path.starts_with(orig) || raw_path.starts_with(canon));
      if !within_declared {
        return Err(Self::err(format!(
          "mock(action='load_path') path '{raw}' rejected in strict sandbox: absolute paths outside artifacts_root/script_root are not allowed"
        )));
      }
      raw_path.to_path_buf()
    } else {
      canonical_roots
        .iter()
        .map(|(_, canon)| canon.join(raw_path))
        .find(|p| p.exists())
        .ok_or_else(|| {
          Self::err(format!(
            "mock(action='load_path') path '{raw}' not found inside artifacts_root or script_root"
          ))
        })?
    };
    let resolved = std::fs::canonicalize(&candidate)
      .map_err(|e| Self::err(format!("mock(action='load_path') path '{raw}': {e}")))?;
    if !canonical_roots.iter().any(|(_, canon)| resolved.starts_with(canon)) {
      return Err(Self::err(format!(
        "mock(action='load_path') path '{raw}' rejected in strict sandbox: resolved path escapes artifacts_root/script_root"
      )));
    }
    Ok(resolved)
  }

  async fn mock_load(
    &self,
    session: &str,
    p: &MockParams,
    payload: MockPayload<'_>,
  ) -> Result<CallToolResult, ErrorData> {
    let url_filter = match p.url.as_deref() {
      Some(raw) => {
        let glob = raw.trim();
        if glob.is_empty() {
          return Err(Self::err("`url` filter must not be empty"));
        }
        Some(UrlMatcher::glob(glob).map_err(|e| Self::err(format!("invalid `url` glob '{glob}': {e}")))?)
      },
      None => None,
    };

    let replace = p.replace.unwrap_or(false);
    let existing = (!replace).then(|| self.state.mock_router(session)).flatten();

    // Reuse the mounted router in place when not replacing and neither `not_found` nor `url` changed.
    let (router, needs_mount) = match (existing, p.not_found, url_filter) {
      (Some(router), None, None) => {
        if let Some(track) = p.track_unmatched {
          router.set_track_unmatched(track);
        }
        (router, false)
      },
      (Some(router), _, new_filter) => {
        let mut rebuilt = MockRouter::from_registry(router.registry().clone()).with_not_found(build_not_found(p));
        let track = p.track_unmatched.unwrap_or_else(|| router.matcher().tracks_unmatched());
        rebuilt = rebuilt.with_unmatched_tracking(track);
        if let Some(matcher) = new_filter.or_else(|| router.url_filter().cloned()) {
          rebuilt = rebuilt.with_url_filter(matcher);
        }
        (Arc::new(rebuilt), true)
      },
      (None, _, new_filter) => {
        let mut router = MockRouter::new()
          .with_not_found(build_not_found(p))
          .with_unmatched_tracking(p.track_unmatched.unwrap_or(false));
        if let Some(matcher) = new_filter {
          router = router.with_url_filter(matcher);
        }
        (Arc::new(router), true)
      },
    };

    let had_ws_before = router.has_ws_mocks();
    let har_options = build_har_options(p);
    let loaded = match payload {
      MockPayload::Yaml(yaml) => router.load_yaml_str(yaml).await.map_err(Self::err)?,
      MockPayload::Json(json) => router.load_json_str(json).await.map_err(Self::err)?,
      MockPayload::Har(har) => router
        .load_har_str_with_options(har, har_options)
        .await
        .map_err(Self::err)?,
      MockPayload::Path(path) => router
        .load_path_with_har_options(path, har_options)
        .await
        .map_err(Self::err)?,
    };

    let needs_mount = needs_mount || (!had_ws_before && router.has_ws_mocks());
    if needs_mount {
      let ctx_ref = ferridriver::context::ContextRef::new_async(self.state.state_arc(), session.to_owned()).await;
      let disposable = ctx_ref.route_mock(Arc::clone(&router)).await.map_err(Self::err)?;
      if let Some(prev) = self.state.set_mock_state(session, Arc::clone(&router), disposable) {
        prev.dispose().await.map_err(Self::err)?;
      }
    }

    let mut out = serde_json::json!({
      "ok": true,
      "action": payload.action_name(),
      "session": session,
      "loaded": loaded,
      "total_mocks": router.mock_count(),
    });
    if let Some(url) = p.url.as_deref().map(str::trim) {
      out["url_filter"] = serde_json::Value::String(url.to_owned());
    }
    if router.has_ws_mocks() {
      out["has_ws_mocks"] = serde_json::Value::Bool(true);
    }
    self.ok_json(&out)
  }
}

fn build_har_options(p: &MockParams) -> HarLoadOptions {
  let mut options = HarLoadOptions {
    url_matching: Some(UrlMatchingMode::HostScoped),
    ..HarLoadOptions::default()
  };
  if let Some(preserve_latency) = p.preserve_latency {
    options.preserve_latency = preserve_latency;
  }
  options
}

fn build_not_found(p: &MockParams) -> MockNotFound {
  match p.not_found.unwrap_or(MockNotFoundMode::Continue) {
    MockNotFoundMode::Continue => MockNotFound::Continue,
    MockNotFoundMode::Abort => MockNotFound::Abort {
      reason: p.not_found_reason.clone(),
    },
    MockNotFoundMode::Status => MockNotFound::Status {
      status: p.not_found_status.unwrap_or(404),
      body: p.not_found_body.clone(),
    },
  }
}

fn resolve_expected(mode: Option<MockVerifyMode>, count: Option<u64>) -> Expected {
  match mode {
    None => match count {
      Some(n) => Expected::Exactly(n),
      None => Expected::AtLeast(1),
    },
    Some(MockVerifyMode::Exactly) => Expected::Exactly(count.unwrap_or(1)),
    Some(MockVerifyMode::AtLeast) => Expected::AtLeast(count.unwrap_or(1)),
    Some(MockVerifyMode::AtMost) => Expected::AtMost(count.unwrap_or(0)),
    Some(MockVerifyMode::Never) => Expected::Never,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferridriver::backend::BackendKind;
  use ferridriver::route::{InterceptedRequest, RouteAction, run_route_chain};
  use ferridriver::state::ConnectMode;
  use rustc_hash::FxHashMap;
  use serde_json::json;

  fn parse_result_json(result: &CallToolResult) -> serde_json::Value {
    let text = result
      .content
      .iter()
      .find_map(|block| block.as_text().map(|t| t.text.as_str()))
      .expect("text content block");
    serde_json::from_str(text).expect("valid JSON response")
  }

  fn sample_request(method: &str, url: &str) -> InterceptedRequest {
    InterceptedRequest {
      request_id: "req-1".to_owned(),
      url: url.to_owned(),
      method: method.to_owned(),
      headers: FxHashMap::default(),
      post_data: None,
      resource_type: "Fetch".to_owned(),
    }
  }

  #[test]
  fn mock_tool_is_registered_with_expected_schema() {
    let router = McpServer::tool_router();
    let tool = router.get("mock").expect("mock tool registered");
    assert_eq!(tool.name.as_ref(), "mock");
    let props = tool
      .input_schema
      .get("properties")
      .and_then(serde_json::Value::as_object)
      .expect("mock schema properties");
    for field in [
      "action",
      "path",
      "yaml",
      "json",
      "har",
      "url",
      "preserve_latency",
      "not_found",
      "track_unmatched",
      "replace",
      "mock_id",
      "expected",
      "count",
      "session",
    ] {
      assert!(props.contains_key(field), "missing schema property '{field}'");
    }
  }

  const DEMO_YAML: &str = r#"
mocks:
  - id: get-profile
    match:
      method: GET
      host: api.demo.test
      url: /v1/profile
    response:
      status: 200
      headers:
        content-type: application/json
      body: '{"user":"ada"}'
  - id: unused-mock
    match:
      method: GET
      host: api.demo.test
      url: /v1/never-called
    response:
      status: 200
      body: "unused"
"#;

  #[tokio::test]
  async fn mock_tool_yaml_load_stats_coverage_unmatched_verify_and_clear() {
    let server = McpServer::new(ConnectMode::Launch, BackendKind::CdpPipe);

    // 1. Load declarative YAML mocks with unmatched tracking enabled.
    let load_params: MockParams = serde_json::from_value(json!({
      "action": "load_yaml",
      "yaml": DEMO_YAML,
      "track_unmatched": true,
    }))
    .expect("deserialize load_yaml");
    let load_res = server.mock(Parameters(load_params)).await.expect("load_yaml ok");
    let load_json = parse_result_json(&load_res);
    assert_eq!(load_json["ok"], true);
    assert_eq!(load_json["loaded"], 2);
    assert_eq!(load_json["total_mocks"], 2);

    // 2. Drive the actual context-registered route chain (proves route_mock mounted on ContextRef).
    let entries = {
      let state = server.state.read().await;
      let reg = state.context_routes_handle();
      let guard = reg.read().await;
      guard.get("default:default").cloned().expect("mounted context route")
    };
    assert_eq!(entries.len(), 1);
    let routes = tokio::sync::RwLock::new(entries);

    let hit = run_route_chain(&routes, sample_request("GET", "https://api.demo.test/v1/profile")).await;
    let RouteAction::Fulfill(resp) = hit else {
      panic!("expected Fulfill from MCP-mounted mock, got {hit:?}");
    };
    assert_eq!(resp.body, br#"{"user":"ada"}"#);

    let miss = run_route_chain(&routes, sample_request("GET", "https://other.demo.test/unknown")).await;
    assert!(matches!(miss, RouteAction::Continue(_)));

    // 3. Stats
    let stats_params: MockParams = serde_json::from_value(json!({ "action": "stats" })).expect("stats params");
    let stats_json = parse_result_json(&server.mock(Parameters(stats_params)).await.expect("stats ok"));
    assert_eq!(stats_json["active"], true);
    assert_eq!(stats_json["mock_count"], 2);
    assert_eq!(stats_json["stats"]["hits"], 1);
    assert_eq!(stats_json["stats"]["misses"], 1);

    // 4. Coverage
    let cov_params: MockParams = serde_json::from_value(json!({ "action": "coverage" })).expect("coverage params");
    let cov_json = parse_result_json(&server.mock(Parameters(cov_params)).await.expect("coverage ok"));
    assert_eq!(cov_json["active"], true);
    assert_eq!(cov_json["coverage"]["served"].as_array().map(Vec::len), Some(1));
    assert_eq!(cov_json["coverage"]["unused"].as_array().map(Vec::len), Some(1));
    assert_eq!(cov_json["coverage"]["totalMatches"], 1);

    // 5. Unmatched
    let unm_params: MockParams = serde_json::from_value(json!({ "action": "unmatched" })).expect("unmatched params");
    let unm_json = parse_result_json(&server.mock(Parameters(unm_params)).await.expect("unmatched ok"));
    assert_eq!(unm_json["unmatched"]["total"], 1);

    // 6. Verify (pass + fail)
    let verify_ok_params: MockParams = serde_json::from_value(json!({
      "action": "verify",
      "mock_id": "get-profile",
      "expected": "exactly",
      "count": 1,
    }))
    .expect("verify params");
    let verify_json = parse_result_json(&server.mock(Parameters(verify_ok_params)).await.expect("verify ok"));
    assert_eq!(verify_json["ok"], true);
    assert_eq!(verify_json["matched"], 1);

    let verify_never_params: MockParams = serde_json::from_value(json!({
      "action": "verify",
      "mock_id": "unused-mock",
      "expected": "never",
    }))
    .expect("verify never params");
    let verify_never_json = parse_result_json(
      &server
        .mock(Parameters(verify_never_params))
        .await
        .expect("verify never ok"),
    );
    assert_eq!(verify_never_json["matched"], 0);

    let verify_fail_params: MockParams = serde_json::from_value(json!({
      "action": "verify",
      "mock_id": "get-profile",
      "expected": "exactly",
      "count": 2,
    }))
    .expect("verify fail params");
    assert!(
      server.mock(Parameters(verify_fail_params)).await.is_err(),
      "verify must fail when actual hit count != expected"
    );

    // 7. Clear
    let clear_params: MockParams = serde_json::from_value(json!({ "action": "clear" })).expect("clear params");
    let clear_json = parse_result_json(&server.mock(Parameters(clear_params)).await.expect("clear ok"));
    assert_eq!(clear_json["cleared"], true);

    let remaining_routes = {
      let state = server.state.read().await;
      let reg = state.context_routes_handle();
      let guard = reg.read().await;
      guard.get("default:default").map_or(0, Vec::len)
    };
    assert_eq!(remaining_routes, 0, "clear must dispose the context route");

    let stats_after: MockParams = serde_json::from_value(json!({ "action": "stats" })).expect("stats after");
    let stats_after_json = parse_result_json(&server.mock(Parameters(stats_after)).await.expect("stats after ok"));
    assert_eq!(stats_after_json["active"], false);
  }

  struct TempDirGuard(PathBuf);

  impl TempDirGuard {
    fn new(label: &str) -> Self {
      use std::sync::atomic::{AtomicU64, Ordering};
      static SEQ: AtomicU64 = AtomicU64::new(0);
      let id = SEQ.fetch_add(1, Ordering::Relaxed);
      let dir = std::env::temp_dir().join(format!("ferridriver-mcp-mock-{label}-{}-{id}", std::process::id()));
      std::fs::create_dir_all(&dir).expect("create temp mock dir");
      Self(dir)
    }

    fn path(&self) -> &Path {
      &self.0
    }
  }

  impl Drop for TempDirGuard {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  #[tokio::test]
  async fn mock_tool_load_path_file_and_directory_with_url_pre_filter() {
    let tmp = TempDirGuard::new("load-path");
    let yaml_file = tmp.path().join("api.yaml");
    std::fs::write(
      &yaml_file,
      r#"
mocks:
  - id: api-users
    match:
      method: GET
      url: /api/users
    response:
      status: 200
      headers:
        content-type: application/json
      body: '{"users":["ada"]}'
"#,
    )
    .expect("write api.yaml");

    let server = McpServer::new(ConnectMode::Launch, BackendKind::CdpPipe);

    // 1. Load single YAML file with browser-level `**/api/**` URL pre-filter and 404 fallback.
    let file_params: MockParams = serde_json::from_value(json!({
      "action": "load_path",
      "path": yaml_file.to_string_lossy(),
      "url": "**/api/**",
      "not_found": "status",
      "not_found_status": 404,
      "preserve_latency": false,
    }))
    .expect("deserialize load_path file");
    let file_res = server.mock(Parameters(file_params)).await.expect("load_path file ok");
    let file_json = parse_result_json(&file_res);
    assert_eq!(file_json["ok"], true);
    assert_eq!(file_json["action"], "load_path");
    assert_eq!(file_json["loaded"], 1);
    assert_eq!(file_json["total_mocks"], 1);
    assert_eq!(file_json["url_filter"], "**/api/**");

    let entries = {
      let state = server.state.read().await;
      let reg = state.context_routes_handle();
      let guard = reg.read().await;
      guard.get("default:default").cloned().expect("mounted context route")
    };
    assert_eq!(entries.len(), 1);
    let routes = tokio::sync::RwLock::new(entries);

    // Non-matching static asset bypasses interception completely (Continue, not 404, and 0 misses).
    let asset = run_route_chain(&routes, sample_request("GET", "https://app.demo.test/assets/app.js")).await;
    assert!(
      matches!(asset, RouteAction::Continue(_)),
      "static asset outside url filter must bypass interception, got {asset:?}"
    );
    let stats_mid: MockParams = serde_json::from_value(json!({ "action": "stats" })).expect("stats");
    let stats_mid_json = parse_result_json(&server.mock(Parameters(stats_mid)).await.expect("stats ok"));
    assert_eq!(stats_mid_json["stats"]["hits"], 0);
    assert_eq!(stats_mid_json["stats"]["misses"], 0);

    // Matching `/api/users` is fulfilled by the loaded file mock.
    let api_hit = run_route_chain(&routes, sample_request("GET", "https://app.demo.test/api/users")).await;
    let RouteAction::Fulfill(resp) = api_hit else {
      panic!("expected Fulfill for /api/users, got {api_hit:?}");
    };
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, br#"{"users":["ada"]}"#);

    // Matching `/api/missing` hits the mock router and returns the configured 404 fallback.
    let api_miss = run_route_chain(&routes, sample_request("GET", "https://app.demo.test/api/missing")).await;
    let RouteAction::Fulfill(miss_resp) = api_miss else {
      panic!("expected 404 Fulfill for /api/missing, got {api_miss:?}");
    };
    assert_eq!(miss_resp.status, 404);

    // 2. Add a second mock file and load the entire directory with `replace: true` and `url: "**/api/**"`.
    std::fs::write(
      tmp.path().join("orders.yaml"),
      r#"
mocks:
  - id: api-orders
    match:
      method: GET
      url: /api/orders
    response:
      status: 200
      body: '{"orders":[1]}'
"#,
    )
    .expect("write orders.yaml");

    let dir_params: MockParams = serde_json::from_value(json!({
      "action": "load_path",
      "path": tmp.path().to_string_lossy(),
      "url": "**/api/**",
      "replace": true,
    }))
    .expect("deserialize load_path dir");
    let dir_res = server.mock(Parameters(dir_params)).await.expect("load_path dir ok");
    let dir_json = parse_result_json(&dir_res);
    assert_eq!(dir_json["ok"], true);
    assert_eq!(dir_json["action"], "load_path");
    assert_eq!(dir_json["loaded"], 2);
    assert_eq!(dir_json["total_mocks"], 2);

    let dir_entries = {
      let state = server.state.read().await;
      let reg = state.context_routes_handle();
      let guard = reg.read().await;
      guard.get("default:default").cloned().expect("mounted context route")
    };
    assert_eq!(dir_entries.len(), 1);
    let dir_routes = tokio::sync::RwLock::new(dir_entries);

    let orders_hit = run_route_chain(&dir_routes, sample_request("GET", "https://app.demo.test/api/orders")).await;
    let RouteAction::Fulfill(orders_resp) = orders_hit else {
      panic!("expected Fulfill for /api/orders from directory load, got {orders_hit:?}");
    };
    assert_eq!(orders_resp.body, br#"{"orders":[1]}"#);

    let static_skip = run_route_chain(&dir_routes, sample_request("GET", "https://app.demo.test/logo.png")).await;
    assert!(matches!(static_skip, RouteAction::Continue(_)));
  }
}
