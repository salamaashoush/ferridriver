//! In-process `ferrimock` management MCP tool (`mock`), scoped per browser session/context.

use std::sync::Arc;

use ferridriver::mock::{Expected, MockNotFound, MockRouter};
use rmcp::{ErrorData, handler::server::wrapper::Parameters, model::CallToolResult, tool, tool_router};

use crate::params::{MockNotFoundMode, MockParams, MockToolAction, MockVerifyMode};
use crate::server::McpServer;

#[tool_router(router = mock_router, vis = "pub")]
impl McpServer {
  #[tool(
    name = "mock",
    title = "In-Process HTTP / AI / MCP Mock Router",
    description = "Manage in-process `ferrimock` mocks mounted directly on the active browser context (zero external server). \
    Supports declarative REST, GraphQL, OpenAI/Anthropic/Gemini `ai:`, Streamable HTTP `mcp:`, `sse:`, and host-scoped HAR 1.2 replay. \
    REQUIRED param `action`: \
    `load_yaml` (pass `yaml`), `load_json` (pass `json`), `load_har` (pass `har`), \
    `clear` (unmount and discard active mocks), `stats` (hit/miss/error/patch/canary counters), \
    `coverage` (per-mock hit coverage), `unmatched` (unmatched request log when `track_unmatched: true`), \
    `verify` (assert `mock_id` hit count with `expected` and `count`). \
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
}

impl MockPayload<'_> {
  const fn action_name(&self) -> &'static str {
    match self {
      Self::Yaml(_) => "load_yaml",
      Self::Json(_) => "load_json",
      Self::Har(_) => "load_har",
    }
  }
}

impl McpServer {
  fn ok_json(&self, value: &serde_json::Value) -> Result<CallToolResult, ErrorData> {
    let text = serde_json::to_string_pretty(value).map_err(Self::err)?;
    Ok(self.ok_text(text))
  }

  async fn mock_load(&self, session: &str, p: &MockParams, payload: MockPayload<'_>) -> Result<CallToolResult, ErrorData> {
    let replace = p.replace.unwrap_or(false);
    let existing = (!replace).then(|| self.state.mock_router(session)).flatten();

    // Reuse the mounted router in place when not replacing and `not_found` was not changed.
    let (router, needs_mount) = match (existing, p.not_found) {
      (Some(router), None) => {
        if let Some(track) = p.track_unmatched {
          router.set_track_unmatched(track);
        }
        (router, false)
      },
      (Some(router), Some(_)) => {
        let mut rebuilt = MockRouter::from_registry(router.registry().clone())
          .with_not_found(build_not_found(p));
        let track = p.track_unmatched.unwrap_or_else(|| router.matcher().tracks_unmatched());
        rebuilt = rebuilt.with_unmatched_tracking(track);
        (Arc::new(rebuilt), true)
      },
      (None, _) => {
        let router = MockRouter::new()
          .with_not_found(build_not_found(p))
          .with_unmatched_tracking(p.track_unmatched.unwrap_or(false));
        (Arc::new(router), true)
      },
    };

    let loaded = match payload {
      MockPayload::Yaml(yaml) => router.load_yaml_str(yaml).await.map_err(Self::err)?,
      MockPayload::Json(json) => router.load_json_str(json).await.map_err(Self::err)?,
      MockPayload::Har(har) => router.load_har_str(har).await.map_err(Self::err)?,
    };

    if needs_mount {
      let ctx_ref = ferridriver::context::ContextRef::new_async(self.state.state_arc(), session.to_owned()).await;
      let disposable = ctx_ref.route_mock(Arc::clone(&router)).await.map_err(Self::err)?;
      if let Some(prev) = self.state.set_mock_state(session, Arc::clone(&router), disposable) {
        prev.dispose().await.map_err(Self::err)?;
      }
    }

    let out = serde_json::json!({
      "ok": true,
      "action": payload.action_name(),
      "session": session,
      "loaded": loaded,
      "total_mocks": router.mock_count(),
    });
    self.ok_json(&out)
  }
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
      "yaml",
      "json",
      "har",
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
    let verify_never_json = parse_result_json(&server.mock(Parameters(verify_never_params)).await.expect("verify never ok"));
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
}
