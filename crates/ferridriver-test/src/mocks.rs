//! Declarative `[test.mocks]` loader for mounting `ferrimock` directories and
//! files onto test browser contexts.

use std::path::Path;
use std::sync::Arc;

use ferridriver::mock::{HarLoadOptions, MockNotFound, MockRouter, UrlMatchingMode};
use ferridriver::{FerriError, UrlMatcher};

use crate::config::{MockNotFoundConfig, MocksConfig};

/// Build a [`MockRouter`] from a declarative [`MocksConfig`], resolving
/// relative `dir` and `files` paths against `config_dir` when present.
///
/// Returns `Ok(None)` when `mocks.is_empty()`.
///
/// # Errors
///
/// Returns an error if `mocks.url` is empty or an invalid glob pattern, or if
/// loading `dir` or any entry in `files` fails.
pub async fn build_mock_router(
  mocks: &MocksConfig,
  config_dir: Option<&Path>,
) -> ferridriver::error::Result<Option<Arc<MockRouter>>> {
  if mocks.is_empty() {
    return Ok(None);
  }

  let resolved = mocks.resolved_against(config_dir);
  let not_found = resolved
    .not_found
    .as_ref()
    .map_or(MockNotFound::Continue, not_found_policy);

  let mut router = MockRouter::new()
    .with_not_found(not_found)
    .with_unmatched_tracking(resolved.track_unmatched);

  if let Some(raw_url) = resolved.url.as_deref() {
    let glob = raw_url.trim();
    if glob.is_empty() {
      return Err(FerriError::invalid_argument(
        "mocks.url",
        "`[test.mocks].url` glob filter must not be empty",
      ));
    }
    let matcher = UrlMatcher::glob(glob).map_err(|e| {
      FerriError::invalid_argument("mocks.url", format!("invalid `[test.mocks].url` glob '{glob}': {e}"))
    })?;
    router = router.with_url_filter(matcher);
  }

  let mut har_options = HarLoadOptions {
    url_matching: Some(UrlMatchingMode::HostScoped),
    ..HarLoadOptions::default()
  };
  if let Some(preserve_latency) = resolved.preserve_latency {
    har_options.preserve_latency = preserve_latency;
  }

  if let Some(dir) = resolved.dir.as_deref() {
    router.load_directory(dir).await?;
  }
  for file in &resolved.files {
    router.load_path_with_har_options(file, har_options.clone()).await?;
  }

  Ok(Some(Arc::new(router)))
}

fn not_found_policy(config: &MockNotFoundConfig) -> MockNotFound {
  match config {
    MockNotFoundConfig::Continue => MockNotFound::Continue,
    MockNotFoundConfig::Abort { reason } => MockNotFound::Abort { reason: reason.clone() },
    MockNotFoundConfig::Status { status, body } => MockNotFound::Status {
      status: *status,
      body: body.clone(),
    },
  }
}

#[cfg(test)]
mod tests {
  use std::path::PathBuf;

  use ferridriver::route::{InterceptedRequest, RouteAction, run_route_chain};
  use rustc_hash::FxHashMap;

  use super::*;

  fn request(method: &str, url: &str) -> InterceptedRequest {
    InterceptedRequest {
      request_id: "req-1".to_owned(),
      url: url.to_owned(),
      method: method.to_owned(),
      headers: FxHashMap::default(),
      post_data: None,
      resource_type: ferridriver::network::ResourceType::Fetch,
    }
  }

  #[tokio::test]
  async fn empty_mocks_config_returns_none() {
    let router = build_mock_router(&MocksConfig::default(), None)
      .await
      .expect("empty config succeeds");
    assert!(router.is_none());
  }

  #[tokio::test]
  async fn builds_and_mounts_router_from_relative_dir_and_har_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mocks_dir = tmp.path().join("mocks");
    std::fs::create_dir_all(&mocks_dir).expect("create mocks dir");
    std::fs::write(
      mocks_dir.join("users.yaml"),
      r#"
mocks:
  - id: list-users
    match:
      method: GET
      url: /api/users
    response:
      status: 200
      headers:
        content-type: application/json
      body: '[{"id":1,"name":"Ada"}]'
"#,
    )
    .expect("write users.yaml");

    let har_path = tmp.path().join("extra.har");
    std::fs::write(
      &har_path,
      serde_json::json!({
        "log": {
          "version": "1.2",
          "creator": { "name": "test", "version": "1.0" },
          "entries": [{
            "startedDateTime": "2026-01-01T00:00:00.000Z",
            "time": 120,
            "request": {
              "method": "GET",
              "url": "https://app.test/api/orders",
              "httpVersion": "HTTP/1.1",
              "headers": [],
              "queryString": [],
              "cookies": [],
              "headersSize": -1,
              "bodySize": 0
            },
            "response": {
              "status": 200,
              "statusText": "OK",
              "httpVersion": "HTTP/1.1",
              "headers": [{ "name": "content-type", "value": "application/json" }],
              "cookies": [],
              "content": { "size": 15, "mimeType": "application/json", "text": "{\"orders\":[42]}" },
              "redirectURL": "",
              "headersSize": -1,
              "bodySize": 15
            },
            "cache": {},
            "timings": { "send": 0, "wait": 120, "receive": 0 }
          }]
        }
      })
      .to_string(),
    )
    .expect("write extra.har");

    let cfg = MocksConfig {
      dir: Some(PathBuf::from("./mocks")),
      files: vec![PathBuf::from("extra.har")],
      url: Some("**/api/**".into()),
      not_found: Some(MockNotFoundConfig::Status {
        status: 404,
        body: Some("missing mock".into()),
      }),
      preserve_latency: Some(false),
      track_unmatched: true,
    };

    let router = build_mock_router(&cfg, Some(tmp.path()))
      .await
      .expect("build router")
      .expect("router present");
    assert_eq!(router.mock_count(), 2);
    assert!(router.url_filter().is_some());

    // Mount on an isolated BrowserContext and verify route matching + disposal.
    let state = ferridriver::state::BrowserState::with_plan(
      ferridriver::state::ConnectMode::Launch,
      ferridriver::options::LaunchPlan::default(),
    )
    .into_shared();
    let ctx = ferridriver::context::BrowserContext::new_async(Arc::clone(&state), "default".to_owned()).await;
    let disp = ctx.route_mock(Arc::clone(&router)).await.expect("mount route_mock");

    let entries = {
      let reg = state.read().await.context_routes_handle();
      let guard = reg.read().await;
      guard.get("default:default").expect("context route").clone()
    };
    let chain = tokio::sync::RwLock::new(entries);

    // 1. YAML mock from `dir` fulfills `/api/users`.
    let users = run_route_chain(&chain, request("GET", "https://app.test/api/users")).await;
    let RouteAction::Fulfill(resp) = users else {
      panic!("expected Fulfill for /api/users, got {users:?}");
    };
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, br#"[{"id":1,"name":"Ada"}]"#);

    // 2. HAR mock from `files` fulfills `/api/orders`.
    let orders = run_route_chain(&chain, request("GET", "https://app.test/api/orders")).await;
    let RouteAction::Fulfill(resp) = orders else {
      panic!("expected Fulfill for /api/orders, got {orders:?}");
    };
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, br#"{"orders":[42]}"#);

    // 3. Non-matching URL outside `**/api/**` bypasses interception completely.
    let asset = run_route_chain(&chain, request("GET", "https://app.test/static/app.js")).await;
    assert!(matches!(asset, RouteAction::Continue(_)));

    // 4. Unmatched URL inside `**/api/**` triggers configured `notFound` 404 + unmatched tracking.
    let missing = run_route_chain(&chain, request("GET", "https://app.test/api/unknown")).await;
    let RouteAction::Fulfill(resp) = missing else {
      panic!("expected 404 Fulfill for /api/unknown, got {missing:?}");
    };
    assert_eq!(resp.status, 404);
    assert_eq!(resp.body, b"missing mock");
    assert_eq!(router.unmatched().total, 1);

    // 5. Disposing removes the mounted route cleanly.
    disp.dispose().await.expect("dispose");
    let reg = state.read().await.context_routes_handle();
    let guard = reg.read().await;
    assert!(guard.get("default:default").is_none_or(Vec::is_empty));
  }
}
