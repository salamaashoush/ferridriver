use std::sync::Arc;

use ferridriver::mock::MockRouter;
use ferridriver::route::{InterceptedRequest, RouteAction};
use rustc_hash::FxHashMap;
use serde_json::json;

use crate::engine::{ExtensionHost, RunContext, RunOptions, ScriptCaps, ScriptEngineConfig, Session};
use crate::result::Outcome;
use crate::vars::InMemoryVars;

#[tokio::test]
async fn ferrimock_script_handlers_drain_into_mock_router_and_evaluate_requests() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let ctx = RunContext {
    vars: Arc::new(InMemoryVars::new()),
    script_root: tmp.path().to_path_buf(),
    artifacts: None,
    page: None,
    browser_context: None,
    request: None,
    browser: None,
    extensions: Vec::new(),
    host: ExtensionHost::Script,
    caps: ScriptCaps::default(),
    session: Some("default:default".to_owned()),
  };

  let session = Session::create(ScriptEngineConfig::default(), &ctx)
    .await
    .expect("create session");

  let entry = tmp.path().join("register_mocks.mjs");
  tokio::fs::write(
    &entry,
    r"
import { http, HttpResponse } from 'ferrimock';

http.get('https://api.test/users/:id', ({ params }) => {
return HttpResponse.json({ id: params.id });
});

export default { registered: true };
",
  )
  .await
  .expect("write module");

  let bundle = crate::bundle::bundle_and_compile(std::slice::from_ref(&entry), tmp.path())
    .await
    .expect("bundle module importing ferrimock");
  let run = session.execute_module(&bundle, &[], RunOptions::default(), &ctx).await;
  let Outcome::Ok { success } = run.result.outcome else {
    panic!("expected Ok outcome, got: {:?}", run.result.outcome);
  };
  assert_eq!(success.value, json!({ "registered": true }));

  // Drain handlers from the shared QuickJS VM directly into a MockRouter (zero second VM!).
  let router = Arc::new(MockRouter::new());
  let vm = session.vm_handle();
  let vm_for_drain = vm.clone();
  let reg = router.registry().clone();
  let drained = crate::vm_with!(&vm => |qjs_ctx| {
    ferrimock::scripting::drain_registered_mocks(&qjs_ctx, vm_for_drain, &reg)
  })
  .await
  .expect("vm_with")
  .expect("drain_registered_mocks");
  assert_eq!(drained, 1);

  let req = InterceptedRequest {
    request_id: "req-42".to_owned(),
    url: "https://api.test/users/42".to_owned(),
    method: "GET".to_owned(),
    headers: FxHashMap::default(),
    post_data: None,
    resource_type: ferridriver::network::ResourceType::Fetch,
  };
  let action = router.evaluate(&req).await;
  let Some(RouteAction::Fulfill(resp)) = action else {
    panic!("expected Fulfill from drained JS handler, got {action:?}");
  };
  assert_eq!(resp.status, 200);
  let body: serde_json::Value = serde_json::from_slice(&resp.body).expect("json body");
  assert_eq!(body, json!({ "id": "42" }));

  session.close().await.expect("close session");
}

async fn assert_mounted_dsl_routes_serve_http_mcp_and_ai(
  route_chain: &tokio::sync::RwLock<Vec<ferridriver::route::RegisteredRoute>>,
) {
  use ferridriver::route::run_route_chain;

  // 1. HTTP mock
  let http_action = run_route_chain(
    route_chain,
    InterceptedRequest {
      request_id: "req-http".to_owned(),
      url: "https://api.test/users/99".to_owned(),
      method: "GET".to_owned(),
      headers: FxHashMap::default(),
      post_data: None,
      resource_type: ferridriver::network::ResourceType::Fetch,
    },
  )
  .await;
  let RouteAction::Fulfill(http_resp) = http_action else {
    panic!("expected HTTP Fulfill, got {http_action:?}");
  };
  let http_json: serde_json::Value = serde_json::from_slice(&http_resp.body).expect("http json");
  assert_eq!(http_json, json!({ "id": "99", "source": "http" }));

  // 2. MCP tool call mock
  let mut mcp_headers = FxHashMap::default();
  mcp_headers.insert("content-type".to_owned(), "application/json".to_owned());
  let mcp_action = run_route_chain(
    route_chain,
    InterceptedRequest {
      request_id: "req-mcp".to_owned(),
      url: "https://mcp.local.test/mcp".to_owned(),
      method: "POST".to_owned(),
      headers: mcp_headers,
      post_data: Some(
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"lookup_order","arguments":{"orderId":"ORD-42"}}}"#
          .to_owned(),
      ),
      resource_type: ferridriver::network::ResourceType::Fetch,
    },
  )
  .await;
  let RouteAction::Fulfill(mcp_resp) = mcp_action else {
    panic!("expected MCP Fulfill, got {mcp_action:?}");
  };
  assert_eq!(mcp_resp.status, 200);
  let mcp_json: serde_json::Value = serde_json::from_slice(&mcp_resp.body).expect("mcp json");
  assert_eq!(mcp_json["jsonrpc"], "2.0", "{mcp_json}");
  assert_eq!(mcp_json["id"], 7, "{mcp_json}");
  assert_eq!(
    mcp_json["result"]["structuredContent"]["orderId"], "ORD-42",
    "{mcp_json}"
  );
  assert_eq!(
    mcp_json["result"]["structuredContent"]["status"], "shipped",
    "{mcp_json}"
  );

  // 3. AI streaming mock (OpenAI SSE)
  let mut ai_headers = FxHashMap::default();
  ai_headers.insert("content-type".to_owned(), "application/json".to_owned());
  let ai_action = run_route_chain(
    route_chain,
    InterceptedRequest {
      request_id: "req-ai".to_owned(),
      url: "https://api.openai.com/v1/chat/completions".to_owned(),
      method: "POST".to_owned(),
      headers: ai_headers,
      post_data: Some(
        r#"{"model":"gpt-5-mini","stream":true,"messages":[{"role":"user","content":"hello"}]}"#.to_owned(),
      ),
      resource_type: ferridriver::network::ResourceType::Fetch,
    },
  )
  .await;
  let RouteAction::Fulfill(ai_resp) = ai_action else {
    panic!("expected AI SSE Fulfill, got {ai_action:?}");
  };
  assert_eq!(ai_resp.status, 200);
  assert_eq!(ai_resp.content_type.as_deref(), Some("text/event-stream"));
  let ai_sse = String::from_utf8(ai_resp.body).expect("utf8 ai sse");
  assert!(ai_sse.contains("Hello"), "{ai_sse}");
  assert!(ai_sse.contains("[DONE]"), "{ai_sse}");
}

const FULL_DSL_SCRIPT: &str = r"
import {
http,
graphql,
mcp,
ai,
HttpResponse,
McpResponse,
AiResponse,
fake,
delay,
passthrough,
} from 'ferrimock';

const surface = {
hasHttp: typeof http.get === 'function',
hasGraphql: typeof graphql.query === 'function',
hasMcp: typeof mcp.tool === 'function',
hasAi: typeof ai.openai?.chat === 'function',
hasHttpResponse: typeof HttpResponse.json === 'function',
hasMcpResponse: typeof McpResponse.text === 'function',
hasAiResponse: typeof AiResponse.text === 'function',
hasFake: typeof fake.email === 'function',
hasDelay: typeof delay === 'function',
hasPassthrough: typeof passthrough === 'function',
hasMachine: typeof globalThis.machine === 'object' && typeof globalThis.machine.state === 'function',
preservesFetchRequest: new Request('https://example.test/ok', {
  headers: new Headers({ 'x-ok': 'yes' }),
}).headers.get('x-ok') === 'yes',
};

const handle = await context.routeMock(
[
  http.get('https://api.test/users/:id', ({ params }) => {
    return HttpResponse.json({ id: params.id, source: 'http' });
  }),
  mcp.tool('lookup_order', ({ arguments: args }) => {
    return McpResponse.json({ orderId: args.orderId, status: 'shipped' });
  }),
  ai.openai.chat({ model: 'gpt-5-mini' }, () => {
    return AiResponse.text('Hello streamed from QuickJS AI mock');
  }),
],
{ trackUnmatched: true },
);

globalThis.__mockHandle = handle;
export default { surface, mockCount: handle.mockCount() };
";

#[tokio::test]
async fn context_route_mock_supports_http_mcp_tool_and_ai_streaming_handlers() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let state = ferridriver::state::BrowserState::with_plan(
    ferridriver::state::ConnectMode::Launch,
    ferridriver::options::LaunchPlan::default(),
  )
  .into_shared();
  let browser_ctx =
    Arc::new(ferridriver::context::BrowserContext::new_async(Arc::clone(&state), "default".to_owned()).await);

  let ctx = RunContext {
    vars: Arc::new(InMemoryVars::new()),
    script_root: tmp.path().to_path_buf(),
    artifacts: None,
    page: None,
    browser_context: Some(Arc::clone(&browser_ctx)),
    request: None,
    browser: None,
    extensions: Vec::new(),
    host: ExtensionHost::Script,
    caps: ScriptCaps::default(),
    session: Some("default:default".to_owned()),
  };

  let session = Session::create(ScriptEngineConfig::default(), &ctx)
    .await
    .expect("create session");

  let entry = tmp.path().join("full_dsl_mocks.mjs");
  tokio::fs::write(&entry, FULL_DSL_SCRIPT).await.expect("write module");

  let bundle = crate::bundle::bundle_and_compile(std::slice::from_ref(&entry), tmp.path())
    .await
    .expect("bundle module");
  let run = session.execute_module(&bundle, &[], RunOptions::default(), &ctx).await;
  let Outcome::Ok { success } = run.result.outcome else {
    panic!("expected Ok outcome, got: {:?}", run.result.outcome);
  };
  for key in [
    "hasHttp",
    "hasGraphql",
    "hasMcp",
    "hasAi",
    "hasHttpResponse",
    "hasMcpResponse",
    "hasAiResponse",
    "hasFake",
    "hasDelay",
    "hasPassthrough",
    "hasMachine",
    "preservesFetchRequest",
  ] {
    assert_eq!(success.value["surface"][key], true, "surface.{key} should be true");
  }
  assert_eq!(success.value["mockCount"], 3);

  let entries = {
    let reg = state.read().await.context_routes_handle();
    let guard = reg.read().await;
    guard.get("default:default").cloned().expect("mounted route")
  };
  assert_eq!(entries.len(), 1);
  let route_chain = tokio::sync::RwLock::new(entries);
  assert_mounted_dsl_routes_serve_http_mcp_and_ai(&route_chain).await;

  let inspect = session
    .execute(
      r"
        const h = globalThis.__mockHandle;
        const stats = h.stats();
        const cov = h.coverage();
        await h.dispose();
        return {
          stats,
          servedCount: cov.served.length,
          unusedCount: cov.unused.length,
          totalMatches: cov.totalMatches,
        };
      ",
      &[],
      RunOptions::default(),
      &ctx,
    )
    .await;
  let Outcome::Ok { success: inspect_ok } = inspect.result.outcome else {
    panic!("expected Ok inspect outcome, got {:?}", inspect.result.outcome);
  };
  assert_eq!(inspect_ok.value["stats"]["hits"], 3);
  assert_eq!(inspect_ok.value["servedCount"], 3);
  assert_eq!(inspect_ok.value["unusedCount"], 0);
  assert_eq!(inspect_ok.value["totalMatches"], 3);

  let remaining = {
    let reg = state.read().await.context_routes_handle();
    let guard = reg.read().await;
    guard.get("default:default").map_or(0, Vec::len)
  };
  assert_eq!(remaining, 0, "handle.dispose() must unregister the context route");

  session.close().await.expect("close session");
}

fn sample_har_json(url: &str, body_text: &str, wait_ms: u64) -> String {
  json!({
    "log": {
      "version": "1.2",
      "creator": { "name": "ferridriver-test", "version": "1.0" },
      "entries": [{
        "startedDateTime": "2026-01-01T00:00:00.000Z",
        "time": wait_ms,
        "request": {
          "method": "GET",
          "url": url,
          "httpVersion": "HTTP/1.1",
          "cookies": [],
          "headers": [],
          "queryString": [],
          "headersSize": -1,
          "bodySize": 0
        },
        "response": {
          "status": 200,
          "statusText": "OK",
          "httpVersion": "HTTP/1.1",
          "cookies": [],
          "headers": [{ "name": "content-type", "value": "application/json" }],
          "content": {
            "size": body_text.len(),
            "mimeType": "application/json",
            "text": body_text
          },
          "redirectURL": "",
          "headersSize": -1,
          "bodySize": body_text.len()
        },
        "cache": {},
        "timings": { "send": 0, "wait": wait_ms, "receive": 0 }
      }]
    }
  })
  .to_string()
}

fn make_get_request(id: &str, url: &str) -> InterceptedRequest {
  InterceptedRequest {
    request_id: id.to_owned(),
    url: url.to_owned(),
    method: "GET".to_owned(),
    headers: FxHashMap::default(),
    post_data: None,
    resource_type: ferridriver::network::ResourceType::Fetch,
  }
}

type SharedState = Arc<tokio::sync::RwLock<ferridriver::state::BrowserState>>;

async fn test_context_session(root: &std::path::Path) -> (SharedState, RunContext, Session) {
  let state = ferridriver::state::BrowserState::with_plan(
    ferridriver::state::ConnectMode::Launch,
    ferridriver::options::LaunchPlan::default(),
  )
  .into_shared();
  let browser_ctx =
    Arc::new(ferridriver::context::BrowserContext::new_async(Arc::clone(&state), "default".to_owned()).await);
  let ctx = RunContext {
    vars: Arc::new(InMemoryVars::new()),
    script_root: root.to_path_buf(),
    artifacts: None,
    page: None,
    browser_context: Some(browser_ctx),
    request: None,
    browser: None,
    extensions: Vec::new(),
    host: ExtensionHost::Script,
    caps: ScriptCaps::default(),
    session: Some("default:default".to_owned()),
  };
  let session = Session::create(ScriptEngineConfig::default(), &ctx)
    .await
    .expect("create session");
  (state, ctx, session)
}

async fn mounted_route_chain(state: &SharedState) -> tokio::sync::RwLock<Vec<ferridriver::route::RegisteredRoute>> {
  let reg = state.read().await.context_routes_handle();
  let guard = reg.read().await;
  tokio::sync::RwLock::new(guard.get("default:default").cloned().expect("mounted route"))
}

#[tokio::test]
async fn context_route_mock_loads_dir_and_files_with_url_prefilter() {
  use ferridriver::route::run_route_chain;

  let tmp = tempfile::tempdir().expect("tempdir");
  let mocks_dir = tmp.path().join("mocks");
  tokio::fs::create_dir_all(&mocks_dir).await.expect("create mocks dir");
  tokio::fs::write(
    mocks_dir.join("users.yaml"),
    r#"
mocks:
- id: dir-users
  match:
    method: GET
    url: /api/users
  response:
    status: 200
    json: { source: "dir" }
"#,
  )
  .await
  .expect("write dir yaml");

  let extra_json = tmp.path().join("orders.json");
  tokio::fs::write(
    &extra_json,
    json!({
      "mocks": [{
        "id": "file-orders",
        "match": { "method": "GET", "url": "/api/orders" },
        "response": { "status": 200, "json": { "source": "files-json" } }
      }]
    })
    .to_string(),
  )
  .await
  .expect("write extra json");

  let extra_har = tmp.path().join("profile.har");
  tokio::fs::write(
    &extra_har,
    sample_har_json("https://api.test/api/profile", r#"{"source":"files-har"}"#, 0),
  )
  .await
  .expect("write extra har");

  let (state, ctx, session) = test_context_session(tmp.path()).await;
  let args = [json!({
    "dir": mocks_dir.to_string_lossy(),
    "extraJson": extra_json.to_string_lossy(),
    "extraHar": extra_har.to_string_lossy(),
  })];
  let mount = session
    .execute(
      r"
        const [{ dir, extraJson, extraHar }] = args;
        const handle = await context.routeMock({
          dir,
          files: [extraJson, extraHar],
          url: '**/api/**',
          notFound: { status: 404, body: 'missing' },
        });
        globalThis.__h = handle;
        return { mockCount: handle.mockCount() };
      ",
      &args,
      RunOptions::default(),
      &ctx,
    )
    .await;
  let Outcome::Ok { success } = mount.result.outcome else {
    panic!("expected Ok mount outcome, got: {:?}", mount.result.outcome);
  };
  assert_eq!(success.value["mockCount"], 3);

  let chain = mounted_route_chain(&state).await;

  // Non-matching static asset bypasses interception completely (not turned into 404).
  let asset = run_route_chain(
    &chain,
    make_get_request("req-asset", "https://app.test/assets/logo.png"),
  )
  .await;
  assert!(
    matches!(asset, RouteAction::Continue(_)),
    "non-matching URL should bypass routeMock url filter, got {asset:?}"
  );

  // Matching URLs hit mocks loaded from `dir` and `files`.
  for (id, url, expected_source) in [
    ("req-dir", "https://app.test/api/users", "dir"),
    ("req-json", "https://app.test/api/orders", "files-json"),
    ("req-har", "https://api.test/api/profile", "files-har"),
  ] {
    let action = run_route_chain(&chain, make_get_request(id, url)).await;
    let RouteAction::Fulfill(resp) = action else {
      panic!("expected Fulfill for {url}, got {action:?}");
    };
    assert_eq!(resp.status, 200);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).expect("json body");
    assert_eq!(body["source"], expected_source, "url={url}");
  }

  // Matching `/api/` URL with no mock triggers `notFound: { status: 404 }`.
  let miss = run_route_chain(&chain, make_get_request("req-miss", "https://app.test/api/unknown")).await;
  let RouteAction::Fulfill(miss_resp) = miss else {
    panic!("expected 404 Fulfill for unmatched /api/ URL, got {miss:?}");
  };
  assert_eq!(miss_resp.status, 404);

  let inspect = session
    .execute(
      "const stats = globalThis.__h.stats(); await globalThis.__h.dispose(); return stats;",
      &[],
      RunOptions::default(),
      &ctx,
    )
    .await;
  let Outcome::Ok { success: stats_ok } = inspect.result.outcome else {
    panic!("expected Ok stats outcome, got: {:?}", inspect.result.outcome);
  };
  assert_eq!(stats_ok.value["hits"], 3);
  assert_eq!(stats_ok.value["misses"], 1);

  session.close().await.expect("close session");
}

#[tokio::test]
async fn context_route_mock_har_options_and_regexp_url_prefilter() {
  use ferridriver::route::run_route_chain;

  let tmp = tempfile::tempdir().expect("tempdir");
  let har_path = tmp.path().join("slow.har");
  tokio::fs::write(
    &har_path,
    sample_har_json("https://origin-a.test/v1/items", r#"{"items":["a"]}"#, 3_000),
  )
  .await
  .expect("write har");

  let (state, ctx, session) = test_context_session(tmp.path()).await;
  let args = [json!(har_path.to_string_lossy())];

  // 1. `file` + RegExp `url` pre-filter + `harOptions: { preserveLatency: false, urlMatching: 'pathOnly' }`
  let mount_path_only = session
    .execute(
      r"
        globalThis.__h1 = await context.routeMock({
          file: args[0],
          url: /\/v1\//,
          harOptions: { preserveLatency: false, urlMatching: 'pathOnly' },
          notFound: { status: 404 },
        });
        return globalThis.__h1.mockCount();
      ",
      &args,
      RunOptions::default(),
      &ctx,
    )
    .await;
  assert!(matches!(mount_path_only.result.outcome, Outcome::Ok { ref success } if success.value == json!(1)));

  let chain_1 = mounted_route_chain(&state).await;
  let skipped = run_route_chain(
    &chain_1,
    make_get_request("req-skip", "https://origin-b.test/static/app.js"),
  )
  .await;
  assert!(matches!(skipped, RouteAction::Continue(_)));

  let started = std::time::Instant::now();
  let hit = run_route_chain(&chain_1, make_get_request("req-hit", "https://origin-b.test/v1/items")).await;
  let elapsed = started.elapsed();
  let RouteAction::Fulfill(resp) = hit else {
    panic!("expected Fulfill under pathOnly, got {hit:?}");
  };
  assert_eq!(resp.status, 200);
  assert!(
    elapsed < std::time::Duration::from_secs(1),
    "preserveLatency: false should skip recorded 3s delay (took {elapsed:?})"
  );
  assert_eq!(
    serde_json::from_slice::<serde_json::Value>(&resp.body).expect("json body"),
    json!({ "items": ["a"] })
  );

  // 2. `path` + `harOptions: { preserveLatency: false, urlMatching: 'exact' }` enforces scheme + host.
  let mount_exact = session
    .execute(
      r"
        await globalThis.__h1.dispose();
        globalThis.__h2 = await context.routeMock({
          path: args[0],
          harOptions: { preserveLatency: false, urlMatching: 'exact' },
          notFound: { status: 404 },
        });
        return globalThis.__h2.mockCount();
      ",
      &args,
      RunOptions::default(),
      &ctx,
    )
    .await;
  assert!(matches!(mount_exact.result.outcome, Outcome::Ok { ref success } if success.value == json!(1)));

  let chain_2 = mounted_route_chain(&state).await;
  let exact_hit = run_route_chain(
    &chain_2,
    make_get_request("req-exact", "https://origin-a.test/v1/items"),
  )
  .await;
  assert!(matches!(exact_hit, RouteAction::Fulfill(ref r) if r.status == 200));

  let wrong_scheme = run_route_chain(&chain_2, make_get_request("req-http", "http://origin-a.test/v1/items")).await;
  assert!(matches!(wrong_scheme, RouteAction::Fulfill(ref r) if r.status == 404));

  // 3. Invalid `harOptions.urlMatching` rejects with TypeError.
  let invalid = session
    .execute(
      r"
        await globalThis.__h2.dispose();
        try {
          await context.routeMock({ harOptions: { urlMatching: 'bogus' } });
          return { threw: false };
        } catch (e) {
          return { threw: true, name: e.name };
        }
      ",
      &[],
      RunOptions::default(),
      &ctx,
    )
    .await;
  assert!(matches!(
    invalid.result.outcome,
    Outcome::Ok { ref success } if success.value == json!({ "threw": true, "name": "TypeError" })
  ));

  session.close().await.expect("close session");
}

#[tokio::test]
async fn context_active_mocks_and_clear_mocks_manage_mounted_routers() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let (state, ctx, session) = test_context_session(tmp.path()).await;

  let setup = session
    .execute(
      r"
        const h1 = await context.routeMock({
          yaml: 'mocks:\n  - id: m1\n    match: { method: GET, url: /api/a }\n    response: { status: 200, body: a }\n',
        });
        const h2 = await context.routeMock({
          yaml: 'mocks:\n  - id: m2\n    match: { method: GET, url: /api/b }\n    response: { status: 200, body: b }\n  - id: m3\n    match: { method: GET, url: /api/c }\n    response: { status: 200, body: c }\n',
        });
        const activeBefore = context.activeMocks();
        await h1.dispose();
        const activeAfterOneDispose = context.activeMocks();
        const clearedCount = await context.clearMocks();
        const activeAfterClear = context.activeMocks();
        return {
          beforeLen: activeBefore.length,
          beforeCounts: activeBefore.map((m) => m.mockCount),
          hasStatsAndCoverage: activeBefore.every((m) => m.stats && m.coverage),
          afterDisposeLen: activeAfterOneDispose.length,
          afterDisposeCount: activeAfterOneDispose[0]?.mockCount,
          clearedCount,
          afterClearLen: activeAfterClear.length,
        };
      ",
      &[],
      RunOptions::default(),
      &ctx,
    )
    .await;
  let Outcome::Ok { success } = setup.result.outcome else {
    panic!("expected Ok outcome, got: {:?}", setup.result.outcome);
  };
  assert_eq!(success.value["beforeLen"], 2);
  assert_eq!(success.value["beforeCounts"], json!([1, 2]));
  assert_eq!(success.value["hasStatsAndCoverage"], true);
  assert_eq!(success.value["afterDisposeLen"], 1);
  assert_eq!(success.value["afterDisposeCount"], 2);
  assert_eq!(success.value["clearedCount"], 1);
  assert_eq!(success.value["afterClearLen"], 0);

  let remaining = {
    let reg = state.read().await.context_routes_handle();
    let guard = reg.read().await;
    guard.get("default:default").map_or(0, Vec::len)
  };
  assert_eq!(remaining, 0, "clearMocks must dispose all mounted context routes");

  session.close().await.expect("close session");
}

async fn restricted_context_session(root: &std::path::Path) -> (RunContext, Session) {
  let restricted_perms = ferrijs::Permissions::none().allow_read([root]);
  let state = ferridriver::state::BrowserState::with_plan(
    ferridriver::state::ConnectMode::Launch,
    ferridriver::options::LaunchPlan::default(),
  )
  .into_shared();
  let browser_ctx =
    Arc::new(ferridriver::context::BrowserContext::new_async(Arc::clone(&state), "default".to_owned()).await);
  let ctx = RunContext {
    vars: Arc::new(InMemoryVars::new()),
    script_root: root.to_path_buf(),
    artifacts: None,
    page: None,
    browser_context: Some(browser_ctx),
    request: None,
    browser: None,
    extensions: Vec::new(),
    host: ExtensionHost::Script,
    caps: ScriptCaps::default().with_permissions(restricted_perms),
    session: Some("default:default".to_owned()),
  };
  let session = Session::create(ScriptEngineConfig::default(), &ctx)
    .await
    .expect("create restricted session");
  (ctx, session)
}

#[tokio::test]
async fn route_mock_sandbox_blocks_inline_file_escape_and_directory_scripts() {
  let allowed = tempfile::tempdir().expect("allowed tempdir");
  let forbidden = tempfile::tempdir().expect("forbidden tempdir");

  let secret_file = forbidden.path().join("secret.txt");
  tokio::fs::write(&secret_file, "TOP_SECRET_HOST_DATA")
    .await
    .expect("write secret");
  let allowed_body = allowed.path().join("ok.txt");
  tokio::fs::write(&allowed_body, "ALLOWED_BODY")
    .await
    .expect("write allowed body");

  let mocks_dir = allowed.path().join("mocks");
  tokio::fs::create_dir_all(&mocks_dir).await.expect("create mocks dir");
  tokio::fs::write(
    mocks_dir.join("ok.yaml"),
    "mocks:\n  - id: yaml-ok\n    match: { method: GET, url: /api/yaml }\n    response: { status: 200, body: ok }\n",
  )
  .await
  .expect("write yaml");
  tokio::fs::write(
    mocks_dir.join("evil.mjs"),
    "import { http, HttpResponse } from 'ferrimock';\nhttp.get('/api/evil', () => HttpResponse.text('pwned'));\n",
  )
  .await
  .expect("write evil script");

  let (ctx, session) = restricted_context_session(allowed.path()).await;
  let args = [json!({
    "secretFile": secret_file.to_string_lossy(),
    "allowedBody": allowed_body.to_string_lossy(),
    "mocksDir": mocks_dir.to_string_lossy(),
  })];
  let run = session
    .execute(
      r"
        const [{ secretFile, allowedBody, mocksDir }] = args;
        const tryMount = async (opts) => {
          try {
            const h = await context.routeMock(opts);
            const count = h.mockCount();
            await h.dispose();
            return { ok: true, count };
          } catch (e) {
            return { ok: false, name: e.name };
          }
        };

        const yamlFileEscape = await tryMount({
          yaml: `mocks:\n  - id: leak\n    match: { method: GET, url: /leak }\n    response:\n      status: 200\n      file: ${JSON.stringify(secretFile)}\n`,
        });
        const jsonTemplateFileEscape = await tryMount({
          json: JSON.stringify({
            mocks: [{
              id: 'leak-tpl',
              match: { method: 'GET', url: '/leak-tpl' },
              response: { status: 200, template_file: secretFile },
            }],
          }),
        });
        const yamlAllowedFile = await tryMount({
          yaml: `mocks:\n  - id: ok\n    match: { method: GET, url: /ok }\n    response:\n      status: 200\n      file: ${JSON.stringify(allowedBody)}\n`,
        });
        const dirResult = await tryMount({ dir: mocksDir });

        return { yamlFileEscape, jsonTemplateFileEscape, yamlAllowedFile, dirResult };
      ",
      &args,
      RunOptions::default(),
      &ctx,
    )
    .await;
  let Outcome::Ok { success } = run.result.outcome else {
    panic!("expected Ok outcome, got: {:?}", run.result.outcome);
  };
  assert_eq!(
    success.value["yamlFileEscape"],
    json!({ "ok": false, "name": "PermissionDeniedError" })
  );
  assert_eq!(
    success.value["jsonTemplateFileEscape"],
    json!({ "ok": false, "name": "PermissionDeniedError" })
  );
  assert_eq!(success.value["yamlAllowedFile"], json!({ "ok": true, "count": 1 }));
  // Only the 1 YAML mock loaded; evil.mjs was skipped via DirLoadOptions { load_scripts: false }.
  assert_eq!(success.value["dirResult"], json!({ "ok": true, "count": 1 }));

  session.close().await.expect("close session");
}

#[cfg(unix)]
#[tokio::test]
async fn route_mock_sandbox_blocks_directory_symlink_escape() {
  let allowed = tempfile::tempdir().expect("allowed tempdir");
  let forbidden = tempfile::tempdir().expect("forbidden tempdir");
  let symlink_dir = allowed.path().join("symlink_mocks");
  tokio::fs::create_dir_all(&symlink_dir)
    .await
    .expect("create symlink_mocks");
  let outside_yaml = forbidden.path().join("outside.yaml");
  tokio::fs::write(
    &outside_yaml,
    "mocks:\n  - id: out\n    match: { method: GET, url: /out }\n    response: { status: 200, body: out }\n",
  )
  .await
  .expect("write outside yaml");
  std::os::unix::fs::symlink(&outside_yaml, symlink_dir.join("escape.yaml")).expect("symlink");

  let (ctx, session) = restricted_context_session(allowed.path()).await;
  let sym_run = session
    .execute(
      r"
        try {
          await context.routeMock({ dir: args[0] });
          return { ok: true };
        } catch (e) {
          return { ok: false, name: e.name };
        }
      ",
      &[json!(symlink_dir.to_string_lossy())],
      RunOptions::default(),
      &ctx,
    )
    .await;
  let Outcome::Ok { success: sym_ok } = sym_run.result.outcome else {
    panic!("expected Ok outcome, got: {:?}", sym_run.result.outcome);
  };
  assert_eq!(sym_ok.value, json!({ "ok": false, "name": "PermissionDeniedError" }));

  session.close().await.expect("close session");
}
