//! In-process `ferrimock` routing (`page.routeMock` / `context.routeMock`) and
//! [`MockRouteHandle`] NAPI bindings.
//!
//! Reuses the exact same declarative mock files and directories as
//! `ferrimock serve` and `ferrimock proxy` (YAML, JSON, HAR, GraphQL
//! schemas, worlds, state machines, AI/MCP/SSE/WebSocket mocks) with zero
//! per-request FFI overhead.

use std::path::Path;
use std::sync::Arc;

use ferridriver::mock::{Expected, HarLoadOptions, MockNotFound, MockRouter, UrlMatchingMode};
use ferridriver::url_matcher::UrlMatcher;
use napi::Result;
use napi::bindgen_prelude::Either;
use napi_derive::napi;

use crate::error::IntoNapi;

/// Live handle returned by `page.routeMock(options?)` and
/// `browserContext.routeMock(options?)`.
#[napi]
pub struct MockRouteHandle {
  router: Arc<MockRouter>,
  disposable: Arc<ferridriver::Disposable>,
}

impl MockRouteHandle {
  pub(crate) fn new(router: Arc<MockRouter>, disposable: ferridriver::Disposable) -> Self {
    Self {
      router,
      disposable: Arc::new(disposable),
    }
  }
}

#[napi]
#[expect(
  clippy::needless_pass_by_value,
  reason = "napi-derive takes JS strings and option values by value"
)]
impl MockRouteHandle {
  /// Unregister this mock route from the page or context. Idempotent.
  #[napi]
  pub async fn dispose(&self) -> Result<()> {
    let disposable = Arc::clone(&self.disposable);
    disposable.dispose().await.into_napi()
  }

  /// Alias for [`MockRouteHandle::dispose`].
  #[napi]
  pub async fn remove(&self) -> Result<()> {
    let disposable = Arc::clone(&self.disposable);
    disposable.dispose().await.into_napi()
  }

  /// Number of mocks currently registered in the router.
  #[napi(getter)]
  pub fn mock_count(&self) -> u32 {
    u32::try_from(self.router.mock_count()).unwrap_or(u32::MAX)
  }

  /// Lock-free hit/miss/error/patch/canary statistics snapshot.
  #[napi]
  pub fn stats(&self) -> Result<serde_json::Value> {
    serde_json::to_value(self.router.stats())
      .map_err(|e| napi::Error::from_reason(format!("serialize mock stats: {e}")))
  }

  /// Per-mock hit coverage report from `ferrimock`.
  #[napi]
  pub fn coverage(&self) -> Result<serde_json::Value> {
    serde_json::to_value(self.router.coverage())
      .map_err(|e| napi::Error::from_reason(format!("serialize mock coverage: {e}")))
  }

  /// Unmatched requests recorded when `trackUnmatched: true` was enabled.
  #[napi]
  pub fn unmatched(&self) -> Result<serde_json::Value> {
    serde_json::to_value(self.router.unmatched())
      .map_err(|e| napi::Error::from_reason(format!("serialize mock unmatched report: {e}")))
  }

  /// Assert that mock `id` matched `expected` times.
  ///
  /// `expected` accepts:
  /// - omitted / `undefined` (`atLeast: 1`)
  /// - a non-negative integer `n` (`exactly: n`)
  /// - `'never'` | `'once'` | `'called'`
  /// - `{ exactly?: number; atLeast?: number; atMost?: number; never?: boolean }`
  ///
  /// Returns the actual match count when satisfied; throws an `Error` otherwise.
  #[napi(
    ts_args_type = "id: string, expected?: number | 'never' | 'once' | 'called' | { exactly?: number; atLeast?: number; atMost?: number; never?: boolean }"
  )]
  pub fn verify(&self, id: String, expected: Option<serde_json::Value>) -> Result<u32> {
    let exp = parse_expected(expected)?;
    let matched = self
      .router
      .verify(&id, exp)
      .map_err(|e| napi::Error::from_reason(e.to_string()))?;
    Ok(u32::try_from(matched).unwrap_or(u32::MAX))
  }
}

/// HAR loading options for `routeMock({ harOptions })`.
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct RouteMockHarOptions {
  /// Preserve each HAR entry's recorded latency as a response delay (default: `true`).
  pub preserve_latency: Option<bool>,
  /// Multi-origin URL matching mode for HAR entries: `'exact' | 'hostScoped' | 'pathOnly'`
  /// (defaults to `'hostScoped'`).
  #[napi(ts_type = "'exact' | 'hostScoped' | 'pathOnly'")]
  pub url_matching: Option<String>,
}

/// Options for `page.routeMock(options?)` and `browserContext.routeMock(options?)`.
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct RouteMockOptions {
  /// Load all declarative mock files (`.yaml`, `.yml`, `.json`, `.har`, schemas)
  /// from a `ferrimock` directory.
  pub dir: Option<String>,
  /// Load a single declarative `ferrimock` file (`.yaml`, `.yml`, `.json`,
  /// `.har`, `.har.gz`, `.har.zip`, `.graphql`, `.gql`).
  pub file: Option<String>,
  /// Load multiple declarative `ferrimock` files in order.
  pub files: Option<Vec<String>>,
  /// Load a single file or directory (auto-detected).
  pub path: Option<String>,
  /// Inline `ferrimock` YAML collection string.
  pub yaml: Option<String>,
  /// Inline `ferrimock` JSON collection string.
  pub json: Option<String>,
  /// Inline HAR 1.2 JSON string.
  pub har: Option<String>,
  /// Restrict browser-level interception to URLs matching this glob or `RegExp`.
  #[napi(ts_type = "string | RegExp")]
  pub url: Option<Either<String, crate::types::JsRegExpLike>>,
  /// Action when no mock matches an intercepted request:
  /// `'continue' | 'abort' | { status: number; body?: string }`.
  #[napi(ts_type = "'continue' | 'abort' | { status: number; body?: string }")]
  pub not_found: Option<serde_json::Value>,
  /// Options applied when loading HAR files or inline HAR JSON.
  pub har_options: Option<RouteMockHarOptions>,
  /// Record unmatched requests for inspection via `handle.unmatched()`.
  pub track_unmatched: Option<bool>,
}

/// Validated, `Send` representation of [`RouteMockOptions`] ready to build a
/// [`MockRouter`] on an async worker task.
pub(crate) struct ParsedRouteMockOptions {
  pub(crate) dir: Option<String>,
  pub(crate) file: Option<String>,
  pub(crate) files: Vec<String>,
  pub(crate) path: Option<String>,
  pub(crate) yaml: Option<String>,
  pub(crate) json: Option<String>,
  pub(crate) har: Option<String>,
  pub(crate) url_filter: Option<UrlMatcher>,
  pub(crate) not_found: MockNotFound,
  pub(crate) har_options: HarLoadOptions,
  pub(crate) track_unmatched: bool,
}

/// Validate and lower [`RouteMockOptions`] synchronously at the NAPI boundary.
pub(crate) fn parse_route_mock_options(options: Option<RouteMockOptions>) -> Result<ParsedRouteMockOptions> {
  let Some(opts) = options else {
    return Ok(ParsedRouteMockOptions {
      dir: None,
      file: None,
      files: Vec::new(),
      path: None,
      yaml: None,
      json: None,
      har: None,
      url_filter: None,
      not_found: MockNotFound::Continue,
      har_options: default_har_load_options(),
      track_unmatched: false,
    });
  };

  let url_filter = opts.url.map(crate::types::string_or_regex_to_rust).transpose()?;
  let not_found = parse_not_found(opts.not_found)?;
  let har_options = parse_har_load_options(opts.har_options)?;

  Ok(ParsedRouteMockOptions {
    dir: opts.dir,
    file: opts.file,
    files: opts.files.unwrap_or_default(),
    path: opts.path,
    yaml: opts.yaml,
    json: opts.json,
    har: opts.har,
    url_filter,
    not_found,
    har_options,
    track_unmatched: opts.track_unmatched.unwrap_or(false),
  })
}

/// Build and populate an in-process [`MockRouter`] from parsed options.
pub(crate) async fn build_mock_router(opts: ParsedRouteMockOptions) -> Result<Arc<MockRouter>> {
  let mut router = MockRouter::new()
    .with_not_found(opts.not_found)
    .with_unmatched_tracking(opts.track_unmatched);

  if let Some(url_filter) = opts.url_filter {
    router = router.with_url_filter(url_filter);
  }

  if let Some(dir) = opts.dir {
    router.load_directory(Path::new(&dir)).await.into_napi()?;
  }
  if let Some(path) = opts.path {
    router
      .load_path_with_har_options(Path::new(&path), opts.har_options.clone())
      .await
      .into_napi()?;
  }
  if let Some(file) = opts.file {
    router
      .load_file_with_har_options(Path::new(&file), opts.har_options.clone())
      .await
      .into_napi()?;
  }
  for file in opts.files {
    router
      .load_file_with_har_options(Path::new(&file), opts.har_options.clone())
      .await
      .into_napi()?;
  }
  if let Some(yaml) = opts.yaml {
    router.load_yaml_str(&yaml).await.into_napi()?;
  }
  if let Some(json) = opts.json {
    router.load_json_str(&json).await.into_napi()?;
  }
  if let Some(har) = opts.har {
    router
      .load_har_str_with_options(&har, opts.har_options)
      .await
      .into_napi()?;
  }

  Ok(Arc::new(router))
}

fn invalid_arg(reason: impl Into<String>) -> napi::Error {
  napi::Error::new(napi::Status::InvalidArg, reason.into())
}

fn default_har_load_options() -> HarLoadOptions {
  HarLoadOptions {
    url_matching: Some(UrlMatchingMode::HostScoped),
    ..HarLoadOptions::default()
  }
}

fn parse_har_load_options(options: Option<RouteMockHarOptions>) -> Result<HarLoadOptions> {
  let mut out = default_har_load_options();
  let Some(o) = options else {
    return Ok(out);
  };
  if let Some(preserve_latency) = o.preserve_latency {
    out.preserve_latency = preserve_latency;
  }
  if let Some(mode) = o.url_matching {
    out.url_matching = Some(match mode.as_str() {
      "exact" | "fullOrigin" | "full_origin" => UrlMatchingMode::FullOrigin,
      "hostScoped" | "host_scoped" => UrlMatchingMode::HostScoped,
      "pathOnly" | "path_only" => UrlMatchingMode::PathOnly,
      other => {
        return Err(invalid_arg(format!(
          "routeMock: invalid harOptions.urlMatching {other:?} (expected 'exact', 'hostScoped', or 'pathOnly')"
        )));
      },
    });
  }
  Ok(out)
}

fn parse_not_found(value: Option<serde_json::Value>) -> Result<MockNotFound> {
  let Some(value) = value.filter(|v| !v.is_null()) else {
    return Ok(MockNotFound::Continue);
  };
  match value {
    serde_json::Value::String(s) => match s.as_str() {
      "continue" => Ok(MockNotFound::Continue),
      "abort" => Ok(MockNotFound::abort()),
      other => Err(invalid_arg(format!(
        "routeMock: invalid notFound {other:?} (expected 'continue', 'abort', or {{ status, body? }})"
      ))),
    },
    serde_json::Value::Object(map) => {
      if let Some(status_val) = map.get("status").filter(|v| !v.is_null()) {
        let status = parse_json_i32(status_val, "routeMock: notFound.status")?;
        let body = parse_optional_json_string(map.get("body"), "routeMock: notFound.body")?;
        return Ok(MockNotFound::Status { status, body });
      }
      if let Some(mode_val) = map.get("mode").filter(|v| !v.is_null()) {
        let mode = mode_val
          .as_str()
          .ok_or_else(|| invalid_arg("routeMock: notFound.mode must be a string"))?;
        return match mode {
          "continue" => Ok(MockNotFound::Continue),
          "abort" => {
            let reason = parse_optional_json_string(map.get("reason"), "routeMock: notFound.reason")?;
            Ok(MockNotFound::Abort { reason })
          },
          "status" => {
            let body = parse_optional_json_string(map.get("body"), "routeMock: notFound.body")?;
            Ok(MockNotFound::Status { status: 404, body })
          },
          other => Err(invalid_arg(format!(
            "routeMock: invalid notFound.mode {other:?} (expected 'continue', 'abort', or 'status')"
          ))),
        };
      }
      if let Some(abort_val) = map.get("abort").filter(|v| !v.is_null()) {
        let reason = abort_val
          .as_str()
          .ok_or_else(|| invalid_arg("routeMock: notFound.abort must be a string"))?;
        return Ok(MockNotFound::abort_with(reason));
      }
      Err(invalid_arg(
        "routeMock: notFound must be 'continue', 'abort', or { status: number, body?: string }",
      ))
    },
    _ => Err(invalid_arg(
      "routeMock: notFound must be 'continue', 'abort', or { status: number, body?: string }",
    )),
  }
}

fn parse_expected(value: Option<serde_json::Value>) -> Result<Expected> {
  let Some(value) = value.filter(|v| !v.is_null()) else {
    return Ok(Expected::AtLeast(1));
  };
  match value {
    serde_json::Value::Number(n) => Ok(Expected::Exactly(parse_json_number_u64(&n, "expected")?)),
    serde_json::Value::String(s) => match s.as_str() {
      "never" => Ok(Expected::Never),
      "once" => Ok(Expected::Exactly(1)),
      "called" => Ok(Expected::AtLeast(1)),
      other => Err(invalid_arg(format!(
        "invalid verify expected '{other}': expected a number, 'never', 'once', 'called', or object"
      ))),
    },
    serde_json::Value::Object(map) => {
      if let Some(never_val) = map.get("never").filter(|v| !v.is_null()) {
        match never_val.as_bool() {
          Some(true) => return Ok(Expected::Never),
          Some(false) => {},
          None => return Err(invalid_arg("expected.never must be a boolean")),
        }
      }
      if let Some(v) = map.get("exactly").filter(|v| !v.is_null()) {
        return Ok(Expected::Exactly(parse_json_u64(v, "expected.exactly")?));
      }
      if let Some(v) = map
        .get("atLeast")
        .or_else(|| map.get("at_least"))
        .filter(|v| !v.is_null())
      {
        return Ok(Expected::AtLeast(parse_json_u64(v, "expected.atLeast")?));
      }
      if let Some(v) = map
        .get("atMost")
        .or_else(|| map.get("at_most"))
        .filter(|v| !v.is_null())
      {
        return Ok(Expected::AtMost(parse_json_u64(v, "expected.atMost")?));
      }
      Err(invalid_arg(
        "verify expected must be a number, 'never' | 'once' | 'called', or { exactly | atLeast | atMost | never }",
      ))
    },
    _ => Err(invalid_arg(
      "verify expected must be a number, 'never' | 'once' | 'called', or { exactly | atLeast | atMost | never }",
    )),
  }
}

fn parse_optional_json_string(value: Option<&serde_json::Value>, label: &str) -> Result<Option<String>> {
  match value {
    None | Some(serde_json::Value::Null) => Ok(None),
    Some(serde_json::Value::String(s)) => Ok(Some(s.clone())),
    Some(_) => Err(invalid_arg(format!("{label} must be a string"))),
  }
}

#[expect(
  clippy::cast_possible_truncation,
  reason = "validated finite integer within i32 bounds before cast"
)]
fn parse_json_i32(value: &serde_json::Value, label: &str) -> Result<i32> {
  if let Some(i) = value.as_i64()
    && let Ok(val) = i32::try_from(i)
  {
    return Ok(val);
  }
  if let Some(f) = value.as_f64()
    && f.is_finite()
    && f.fract() == 0.0
    && f >= f64::from(i32::MIN)
    && f <= f64::from(i32::MAX)
  {
    return Ok(f as i32);
  }
  Err(invalid_arg(format!("{label} must be an integer")))
}

fn parse_json_u64(value: &serde_json::Value, label: &str) -> Result<u64> {
  let Some(n) = value.as_number() else {
    return Err(invalid_arg(format!("{label} must be a non-negative integer")));
  };
  parse_json_number_u64(n, label)
}

#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "validated finite non-negative integer before cast"
)]
fn parse_json_number_u64(n: &serde_json::Number, label: &str) -> Result<u64> {
  if let Some(u) = n.as_u64() {
    return Ok(u);
  }
  if let Some(f) = n.as_f64()
    && f.is_finite()
    && f >= 0.0
    && f.fract() == 0.0
  {
    return Ok(f as u64);
  }
  Err(invalid_arg(format!("{label} must be a non-negative integer")))
}

#[cfg(test)]
mod tests {
  use std::path::PathBuf;
  use std::sync::atomic::{AtomicU64, Ordering};

  use ferridriver::route::{InterceptedRequest, RouteAction};
  use rustc_hash::FxHashMap;
  use serde_json::json;

  use super::*;

  static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

  struct TempDir {
    path: PathBuf,
  }

  impl TempDir {
    fn new(prefix: &str) -> std::io::Result<Self> {
      let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
      let path = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
      std::fs::create_dir_all(&path)?;
      Ok(Self { path })
    }
  }

  impl Drop for TempDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.path);
    }
  }

  fn sample_request(method: &str, url: &str) -> InterceptedRequest {
    InterceptedRequest {
      request_id: "req-1".to_owned(),
      url: url.to_owned(),
      method: method.to_owned(),
      headers: FxHashMap::default(),
      post_data: None,
      resource_type: ferridriver::network::ResourceType::Fetch,
    }
  }

  #[test]
  fn parse_route_mock_options_defaults_and_fields() -> Result<()> {
    let empty = parse_route_mock_options(None)?;
    assert!(empty.url_filter.is_none());
    assert_eq!(empty.not_found, MockNotFound::Continue);
    assert!(!empty.track_unmatched);
    assert_eq!(empty.har_options.url_matching, Some(UrlMatchingMode::HostScoped));
    assert!(empty.har_options.preserve_latency);

    let full = parse_route_mock_options(Some(RouteMockOptions {
      dir: Some("/tmp/mocks".to_owned()),
      file: Some("/tmp/single.yaml".to_owned()),
      files: Some(vec!["/tmp/a.yaml".to_owned(), "/tmp/b.json".to_owned()]),
      path: Some("/tmp/auto".to_owned()),
      yaml: Some("mocks: []".to_owned()),
      json: Some(r#"{"mocks":[]}"#.to_owned()),
      har: Some(r#"{"log":{"version":"1.2","entries":[]}}"#.to_owned()),
      url: Some(Either::A("**/api/**".to_owned())),
      not_found: Some(json!({ "status": 404, "body": "missing" })),
      har_options: Some(RouteMockHarOptions {
        preserve_latency: Some(false),
        url_matching: Some("exact".to_owned()),
      }),
      track_unmatched: Some(true),
    }))?;

    assert_eq!(full.dir.as_deref(), Some("/tmp/mocks"));
    assert_eq!(full.file.as_deref(), Some("/tmp/single.yaml"));
    assert_eq!(full.files, vec!["/tmp/a.yaml", "/tmp/b.json"]);
    assert_eq!(full.path.as_deref(), Some("/tmp/auto"));
    assert!(
      full
        .url_filter
        .as_ref()
        .is_some_and(|m| m.matches("https://app.test/api/users"))
    );
    assert!(
      full
        .url_filter
        .as_ref()
        .is_some_and(|m| !m.matches("https://app.test/static/app.js"))
    );
    assert_eq!(
      full.not_found,
      MockNotFound::Status {
        status: 404,
        body: Some("missing".to_owned()),
      }
    );
    assert!(!full.har_options.preserve_latency);
    assert_eq!(full.har_options.url_matching, Some(UrlMatchingMode::FullOrigin));
    assert!(full.track_unmatched);
    Ok(())
  }

  #[test]
  fn parse_route_mock_options_supports_regex_url_and_not_found_variants() -> Result<()> {
    let re_opts = parse_route_mock_options(Some(RouteMockOptions {
      url: Some(Either::B(crate::types::JsRegExpLike {
        source: r"^https://api\.example\.test/v\d+/".to_owned(),
        flags: Some("i".to_owned()),
      })),
      not_found: Some(json!("abort")),
      har_options: Some(RouteMockHarOptions {
        preserve_latency: None,
        url_matching: Some("pathOnly".to_owned()),
      }),
      ..Default::default()
    }))?;

    assert!(
      re_opts
        .url_filter
        .as_ref()
        .is_some_and(|m| m.matches("https://API.example.test/v2/items"))
    );
    assert_eq!(re_opts.not_found, MockNotFound::abort());
    assert_eq!(re_opts.har_options.url_matching, Some(UrlMatchingMode::PathOnly));

    let bad_not_found = parse_route_mock_options(Some(RouteMockOptions {
      not_found: Some(json!("explode")),
      ..Default::default()
    }));
    assert!(bad_not_found.is_err());

    let bad_har_mode = parse_route_mock_options(Some(RouteMockOptions {
      har_options: Some(RouteMockHarOptions {
        preserve_latency: None,
        url_matching: Some("invalid".to_owned()),
      }),
      ..Default::default()
    }));
    assert!(bad_har_mode.is_err());
    Ok(())
  }

  #[test]
  fn parse_expected_accepts_all_forms_and_rejects_invalid() -> Result<()> {
    assert_eq!(parse_expected(None)?, Expected::AtLeast(1));
    assert_eq!(parse_expected(Some(serde_json::Value::Null))?, Expected::AtLeast(1));
    assert_eq!(parse_expected(Some(json!(0)))?, Expected::Exactly(0));
    assert_eq!(parse_expected(Some(json!(3)))?, Expected::Exactly(3));
    assert_eq!(parse_expected(Some(json!(2.0)))?, Expected::Exactly(2));
    assert_eq!(parse_expected(Some(json!("never")))?, Expected::Never);
    assert_eq!(parse_expected(Some(json!("once")))?, Expected::Exactly(1));
    assert_eq!(parse_expected(Some(json!("called")))?, Expected::AtLeast(1));
    assert_eq!(parse_expected(Some(json!({ "never": true })))?, Expected::Never);
    assert_eq!(parse_expected(Some(json!({ "exactly": 4 })))?, Expected::Exactly(4));
    assert_eq!(parse_expected(Some(json!({ "atLeast": 2 })))?, Expected::AtLeast(2));
    assert_eq!(parse_expected(Some(json!({ "atMost": 5 })))?, Expected::AtMost(5));

    assert!(parse_expected(Some(json!(-1))).is_err());
    assert!(parse_expected(Some(json!(1.5))).is_err());
    assert!(parse_expected(Some(json!("twice"))).is_err());
    assert!(parse_expected(Some(json!({}))).is_err());
    assert!(parse_expected(Some(json!({ "never": "yes" }))).is_err());
    assert!(parse_expected(Some(json!(true))).is_err());
    Ok(())
  }

  #[tokio::test]
  #[expect(
    clippy::too_many_lines,
    reason = "end-to-end test covering dir, file, inline yaml/har, url filter, stats, verify, and dispose"
  )]
  async fn build_mock_router_loads_yaml_dir_har_and_url_filter() -> std::result::Result<(), Box<dyn std::error::Error>>
  {
    let dir = TempDir::new("ferridriver-node-mock")?;
    let yaml_file = dir.path.join("dir_mock.yaml");
    std::fs::write(
      &yaml_file,
      r#"
mocks:
  - id: dir-users
    match:
      method: GET
      host: api.dir.test
      url: /users
    response:
      status: 200
      headers:
        content-type: application/json
      body: '[{"id":1}]'
"#,
    )?;

    let inline_yaml = r#"
mocks:
  - id: inline-health
    match:
      method: GET
      host: api.inline.test
      url: /health
    response:
      status: 200
      body: "ok"
"#;

    let inline_har = r#"{
      "log": {
        "version": "1.2",
        "creator": { "name": "test", "version": "1.0" },
        "entries": [
          {
            "startedDateTime": "2026-01-01T00:00:00.000Z",
            "time": 250,
            "request": {
              "method": "GET",
              "url": "https://api.har.test/v1/items",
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
              "content": { "size": 12, "mimeType": "application/json", "text": "{\"items\":[]}" },
              "redirectURL": "",
              "headersSize": -1,
              "bodySize": 12
            },
            "cache": {},
            "timings": { "send": 0, "wait": 250, "receive": 0 }
          }
        ]
      }
    }"#;

    let parsed = parse_route_mock_options(Some(RouteMockOptions {
      dir: Some(dir.path.to_string_lossy().into_owned()),
      yaml: Some(inline_yaml.to_owned()),
      har: Some(inline_har.to_owned()),
      url: Some(Either::A("https://api.*.test/**".to_owned())),
      not_found: Some(json!({ "status": 418, "body": "no match" })),
      har_options: Some(RouteMockHarOptions {
        preserve_latency: Some(false),
        url_matching: Some("hostScoped".to_owned()),
      }),
      track_unmatched: Some(true),
      ..Default::default()
    }))?;

    let router = build_mock_router(parsed).await?;
    assert_eq!(router.mock_count(), 3);
    assert!(
      router
        .url_filter()
        .is_some_and(|m| m.matches("https://api.dir.test/users"))
    );

    // 1. Directory YAML mock hit
    let dir_action = router
      .evaluate(&sample_request("GET", "https://api.dir.test/users"))
      .await;
    assert!(matches!(dir_action, Some(RouteAction::Fulfill(ref resp)) if resp.status == 200));

    // 2. Inline YAML mock hit
    let inline_action = router
      .evaluate(&sample_request("GET", "https://api.inline.test/health"))
      .await;
    assert!(matches!(
      inline_action,
      Some(RouteAction::Fulfill(ref resp)) if resp.status == 200 && resp.body == b"ok"
    ));

    // 3. Inline HAR mock hit (host-scoped, latency disabled)
    let har_action = router
      .evaluate(&sample_request("GET", "https://api.har.test/v1/items"))
      .await;
    assert!(matches!(
      har_action,
      Some(RouteAction::Fulfill(ref resp)) if resp.status == 200 && resp.body == br#"{"items":[]}"#
    ));

    // 4. Unmatched request returns configured 418 status and is tracked
    let miss_action = router
      .evaluate(&sample_request("GET", "https://api.other.test/missing"))
      .await;
    assert!(matches!(
      miss_action,
      Some(RouteAction::Fulfill(ref resp)) if resp.status == 418 && resp.body == b"no match"
    ));

    // 5. Verify MockRouteHandle inspection & verification APIs
    let disposed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let disposed_flag = Arc::clone(&disposed);
    let handle = MockRouteHandle::new(
      Arc::clone(&router),
      ferridriver::Disposable::new(move || async move {
        disposed_flag.store(true, Ordering::Release);
        Ok(())
      }),
    );
    assert_eq!(handle.mock_count(), 3);
    assert_eq!(handle.verify("dir-users".to_owned(), Some(json!("once")))?, 1);
    assert_eq!(handle.verify("inline-health".to_owned(), Some(json!(1)))?, 1);
    assert!(handle.verify("dir-users".to_owned(), Some(json!(2))).is_err());

    let stats = handle.stats()?;
    assert_eq!(stats["hits"], 3);
    assert_eq!(stats["misses"], 1);

    let coverage = handle.coverage()?;
    assert_eq!(coverage["totalMatches"], 3);

    let unmatched = handle.unmatched()?;
    assert_eq!(unmatched["total"], 1);

    assert!(!disposed.load(Ordering::Acquire));
    handle.dispose().await?;
    assert!(disposed.load(Ordering::Acquire));
    handle.remove().await?;
    Ok(())
  }
}
