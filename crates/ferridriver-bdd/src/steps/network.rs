//! Network interception/mocking step definitions.
//!
//! Uses the `page.route()` / `page.unroute()` API to intercept, mock,
//! and block network requests during BDD scenarios.

use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::step::StepError;
use crate::world::BrowserWorld;
use ferridriver::route::{ContinueOverrides, FulfillResponse, InterceptedRequest};
use ferridriver::url_matcher::UrlMatcher;
use ferridriver_bdd_macros::{given, then, when};
use ferridriver_test::expect::expect_poll;

/// Matches an intercepted request URL against either a Playwright glob
/// (when the pattern contains glob metacharacters such as `*` or `{...}`)
/// or a plain substring (so both `"/api/users"` and `"**/api/users"` work).
#[derive(Clone)]
pub(crate) enum RequestMatcher {
  Substring(String),
  Glob(UrlMatcher),
}

impl RequestMatcher {
  pub(crate) fn parse(pattern: &str) -> Result<Self, StepError> {
    if pattern.contains(['*', '{', '}']) {
      let matcher =
        UrlMatcher::glob(pattern).map_err(|e| StepError::wrap(format!("invalid url pattern \"{pattern}\""), &e))?;
      Ok(Self::Glob(matcher))
    } else {
      Ok(Self::Substring(pattern.to_string()))
    }
  }

  #[must_use]
  pub(crate) fn matches(&self, url: &str) -> bool {
    match self {
      Self::Substring(sub) => url.contains(sub.as_str()),
      Self::Glob(matcher) => matcher.matches(url),
    }
  }
}

/// Thread-safe log of intercepted requests stored in world state.
#[derive(Clone, Default)]
pub struct InterceptedRequests(Arc<Mutex<Vec<InterceptedRequest>>>);

impl InterceptedRequests {
  fn push(&self, req: InterceptedRequest) {
    self
      .0
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .push(req);
  }

  fn count_matching(&self, matcher: &RequestMatcher) -> usize {
    let log = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    log.iter().filter(|r| matcher.matches(&r.url)).count()
  }
}

/// Infer MIME content type from a fixture file extension.
fn content_type_for_path(path: &Path) -> &'static str {
  match path.extension().and_then(|e| e.to_str()) {
    Some("json") => "application/json",
    Some("html" | "htm") => "text/html",
    Some("xml") => "application/xml",
    Some("txt") => "text/plain",
    Some("css") => "text/css",
    Some("js") => "application/javascript",
    _ => "application/octet-stream",
  }
}

/// Shared implementation for fixture-backed route mocks.
async fn mock_fixture_route(
  world: &BrowserWorld,
  pattern: &str,
  fixture_path: &str,
  status: i32,
) -> Result<(), StepError> {
  let path = world.resolve_fixture_path(fixture_path);
  let body = std::fs::read(&path).map_err(|e| StepError::from(format!("read fixture {}: {e}", path.display())))?;
  let content_type = content_type_for_path(&path).to_string();
  let matcher =
    UrlMatcher::glob(pattern).map_err(|e| StepError::wrap(format!("invalid url pattern \"{pattern}\""), &e))?;
  world
    .page()?
    .route(
      matcher,
      Arc::new(move |route| {
        route.fulfill(FulfillResponse {
          status,
          body: body.clone(),
          content_type: Some(content_type.clone()),
          ..FulfillResponse::default()
        });
      }),
      None,
    )
    .await
    .map_err(|e| StepError::wrap(format!("mock with fixture \"{fixture_path}\""), &e))?;
  Ok(())
}

/// Get or initialize the intercepted-requests tracker in world state.
fn intercepted_requests(world: &mut BrowserWorld) -> InterceptedRequests {
  if let Some(existing) = world.get_state::<InterceptedRequests>() {
    return existing.clone();
  }
  let tracker = InterceptedRequests::default();
  world.set_state(tracker.clone());
  tracker
}

#[given("I mock requests to {string} with status {int} and body {string}")]
async fn mock_with_status_and_body(world: &mut BrowserWorld, pattern: String, status: i64, body: String) {
  let status = i32::try_from(status).map_err(|_| StepError::from(format!("invalid status code: {status}")))?;
  let body_bytes = body.into_bytes();
  let matcher =
    UrlMatcher::glob(&pattern).map_err(|e| StepError::wrap(format!("invalid url pattern \"{pattern}\""), &e))?;
  world
    .page()?
    .route(
      matcher,
      Arc::new(move |route| {
        route.fulfill(FulfillResponse {
          status,
          body: body_bytes.clone(),
          ..FulfillResponse::default()
        });
      }),
      None,
    )
    .await
    .map_err(|e| StepError::wrap(format!("mock requests to \"{pattern}\""), &e))?;
}

#[given("I mock requests to {string} with JSON {string}")]
async fn mock_with_json(world: &mut BrowserWorld, pattern: String, json_body: String) {
  let body_bytes = json_body.into_bytes();
  let matcher =
    UrlMatcher::glob(&pattern).map_err(|e| StepError::wrap(format!("invalid url pattern \"{pattern}\""), &e))?;
  world
    .page()?
    .route(
      matcher,
      Arc::new(move |route| {
        route.fulfill(FulfillResponse {
          status: 200,
          body: body_bytes.clone(),
          content_type: Some("application/json".to_string()),
          ..FulfillResponse::default()
        });
      }),
      None,
    )
    .await
    .map_err(|e| StepError::wrap(format!("mock JSON requests to \"{pattern}\""), &e))?;
}

#[given("I mock requests to {string} with fixture {string}")]
async fn mock_with_fixture(world: &mut BrowserWorld, pattern: String, fixture_path: String) {
  mock_fixture_route(world, &pattern, &fixture_path, 200).await?;
}

#[given("I mock requests to {string} with fixture {string} and status {int}")]
async fn mock_with_fixture_and_status(world: &mut BrowserWorld, pattern: String, fixture_path: String, status: i64) {
  let status = i32::try_from(status).map_err(|_| StepError::from(format!("invalid status code: {status}")))?;
  mock_fixture_route(world, &pattern, &fixture_path, status).await?;
}

#[given("I block requests to {string}")]
async fn block_requests(world: &mut BrowserWorld, pattern: String) {
  let matcher =
    UrlMatcher::glob(&pattern).map_err(|e| StepError::wrap(format!("invalid url pattern \"{pattern}\""), &e))?;
  world
    .page()?
    .route(
      matcher,
      Arc::new(|route| {
        route.abort(Some("BlockedByClient"));
      }),
      None,
    )
    .await
    .map_err(|e| StepError::wrap(format!("block requests to \"{pattern}\""), &e))?;
}

#[given("I intercept requests to {string}")]
async fn intercept_requests(world: &mut BrowserWorld, pattern: String) {
  let tracker = intercepted_requests(world);
  let matcher =
    UrlMatcher::glob(&pattern).map_err(|e| StepError::wrap(format!("invalid url pattern \"{pattern}\""), &e))?;
  world
    .page()?
    .route(
      matcher,
      Arc::new(move |route| {
        tracker.push(route.request().clone());
        route.continue_route(ContinueOverrides::default());
      }),
      None,
    )
    .await
    .map_err(|e| StepError::wrap(format!("intercept requests to \"{pattern}\""), &e))?;
}

#[when("I remove route for {string}")]
async fn remove_route(world: &mut BrowserWorld, pattern: String) {
  let matcher =
    UrlMatcher::glob(&pattern).map_err(|e| StepError::wrap(format!("invalid url pattern \"{pattern}\""), &e))?;
  world
    .page()?
    .unroute(&matcher, None)
    .await
    .map_err(|e| StepError::wrap(format!("remove route for \"{pattern}\""), &e))?;
}

#[then("a request to {string} should have been made")]
async fn assert_request_made(world: &mut BrowserWorld, pattern: String) {
  let tracker = intercepted_requests(world);
  let matcher = RequestMatcher::parse(&pattern)?;
  expect_poll(move || {
    let t = tracker.clone();
    let m = matcher.clone();
    async move { t.count_matching(&m) > 0 }
  })
  .to_equal(true)
  .await
  .map_err(|_| {
    StepError::from(format!(
      "expected at least one request matching \"{pattern}\", but none were intercepted"
    ))
  })?;
}

#[then("{int} request(s) to {string} should have been made")]
async fn assert_request_count(world: &mut BrowserWorld, expected: i64, pattern: String) {
  let tracker = intercepted_requests(world);
  let expected_usize = super::non_negative(expected, "a request count")?;
  let matcher = RequestMatcher::parse(&pattern)?;
  expect_poll(move || {
    let t = tracker.clone();
    let m = matcher.clone();
    async move { t.count_matching(&m) }
  })
  .to_equal(expected_usize)
  .await
  .map_err(StepError::from)?;
}

// ── Fetch + response assertion (cucumber-rest-bdd style) ───────────────

/// Last fetch response stored in world state for assertion chaining.
#[derive(Clone)]
struct LastFetchResponse {
  status: i32,
  body: String,
  headers: rustc_hash::FxHashMap<String, String>,
}

fn last_response(world: &BrowserWorld) -> Result<LastFetchResponse, StepError> {
  world
    .get_state::<LastFetchResponse>()
    .cloned()
    .ok_or_else(|| StepError::from("no fetch response stored -- use 'When I fetch \"...\"' first"))
}

#[when("I fetch {string}")]
async fn fetch_url(world: &mut BrowserWorld, url: String) {
  let js = format!(
    r"(async () => {{
      const r = await fetch({url});
      const hdrs = {{}};
      r.headers.forEach((v, k) => {{ hdrs[k] = v; }});
      return JSON.stringify({{ status: r.status, body: await r.text(), headers: hdrs }});
    }})()",
    url = serde_json::to_string(&url).unwrap_or_else(|_| format!("\"{url}\""))
  );
  let result = world
    .page()?
    .evaluate(&js, ferridriver::protocol::SerializedArgument::default(), None)
    .await
    .map_err(|e| StepError::wrap(format!("fetch \"{url}\""), &e))?;
  let result = result.as_string_lossy();

  let parsed: serde_json::Value =
    serde_json::from_str(&result).map_err(|e| StepError::from(format!("parse fetch result: {e}")))?;

  let headers: rustc_hash::FxHashMap<String, String> =
    parsed.get("headers").and_then(|h| h.as_object()).map_or_default(|obj| {
      obj
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
        .collect()
    });

  world.set_state(LastFetchResponse {
    status: parsed
      .get("status")
      .and_then(serde_json::Value::as_i64)
      .and_then(|s| i32::try_from(s).ok())
      .unwrap_or(0),
    body: parsed.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string(),
    headers,
  });
}

#[then("the response status should be {int}")]
async fn response_status_should_be(world: &mut BrowserWorld, expected: i64) {
  let resp = last_response(world)?;
  let expected = i32::try_from(expected).map_err(|_| StepError::from(format!("{expected} is not an HTTP status")))?;
  if resp.status != expected {
    return Err(StepError {
      message: format!("expected response status {expected}, got {}", resp.status),
      diff: Some((expected.to_string(), resp.status.to_string())),
      pending: false,
      skipped: false,
    });
  }
}

#[then("the response body should contain {string}")]
async fn response_body_should_contain(world: &mut BrowserWorld, expected: String) {
  let resp = last_response(world)?;
  if !resp.body.contains(&expected) {
    return Err(StepError {
      message: format!("response body does not contain \"{expected}\""),
      diff: Some((expected, resp.body)),
      pending: false,
      skipped: false,
    });
  }
}

#[then("the response body should equal {string}")]
async fn response_body_should_equal(world: &mut BrowserWorld, expected: String) {
  let resp = last_response(world)?;
  if resp.body.trim() != expected.trim() {
    return Err(StepError {
      message: "response body does not match expected".to_string(),
      diff: Some((expected, resp.body)),
      pending: false,
      skipped: false,
    });
  }
}

#[then("the response header {string} should contain {string}")]
async fn response_header_should_contain(world: &mut BrowserWorld, header: String, expected: String) {
  let resp = last_response(world)?;
  let header_val = resp.headers.get(&header.to_lowercase()).map_or("", String::as_str);
  if !header_val.contains(&expected) {
    return Err(StepError {
      message: format!("response header \"{header}\" does not contain \"{expected}\" (got \"{header_val}\")"),
      diff: Some((expected, header_val.to_string())),
      pending: false,
      skipped: false,
    });
  }
}
