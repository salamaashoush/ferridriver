//! Tier-0 XHR/fetch/GraphQL API crystallizer (`capture-api`).
//!
//! Analyzes captured browser network exchanges (from live `BrowserContext`
//! network logs or recorded HAR 1.2 `.har` / `.zip` archives), filters out
//! static assets and third-party analytics noise, strips volatile/hop-by-hop
//! headers, parameterizes sensitive credentials (`{{COOKIE}}`,
//! `{{AUTH_TOKEN}}`, `{{CSRF_TOKEN}}`), detects GraphQL operations and
//! normalized REST path templates (`:id`), deduplicates endpoints, and emits
//! both a structured JSON [`ApiManifest`] and a deterministic TypeScript
//! Ferridriver `request` replay script ([`ApiManifest::emit_typescript_script`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{FerriError, Result};

/// Static asset URL extensions skipped during API crystallization.
const STATIC_ASSET_EXTENSIONS: &[&str] = &[
  ".js", ".mjs", ".cjs", ".css", ".map", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".ico", ".avif", ".bmp",
  ".tiff", ".woff", ".woff2", ".ttf", ".otf", ".eot", ".mp4", ".webm", ".mp3", ".wav", ".ogg", ".m4a", ".pdf", ".wasm",
  ".zip", ".tar", ".gz",
];

/// Browser resource types that represent static assets rather than API calls.
const STATIC_RESOURCE_TYPES: &[&str] = &[
  "document",
  "stylesheet",
  "image",
  "media",
  "font",
  "script",
  "manifest",
  "websocket",
  "eventsource",
  "cspviolationreport",
  "ping",
  "preflight",
];

/// Known third-party analytics, telemetry, and ad-tracking host suffixes.
const ANALYTICS_HOST_SUFFIXES: &[&str] = &[
  "google-analytics.com",
  "analytics.google.com",
  "googletagmanager.com",
  "doubleclick.net",
  "googlesyndication.com",
  "googleadservices.com",
  "segment.io",
  "segment.com",
  "mixpanel.com",
  "amplitude.com",
  "hotjar.com",
  "hotjar.io",
  "fullstory.com",
  "sentry.io",
  "datadoghq.com",
  "datadoghq.eu",
  "newrelic.com",
  "nr-data.net",
  "clarity.ms",
  "facebook.net",
  "posthog.com",
  "intercom.io",
  "heapanalytics.com",
  "plausible.io",
  "cloudflareinsights.com",
  "hubspot.com",
  "hs-analytics.net",
  "optimizely.com",
  "launchdarkly.com",
  "bugsnag.com",
  "rollbar.com",
];

/// Known analytics/telemetry path prefixes (even when proxied first-party).
const ANALYTICS_PATH_PREFIXES: &[&str] = &[
  "/cdn-cgi/rum",
  "/cdn-cgi/beacon",
  "/_vercel/insights",
  "/_vercel/speed-insights",
  "/gtag/",
  "/g/collect",
  "/j/collect",
  "/analytics/collect",
  "/telemetry/",
  "/beacon/",
];

/// Volatile, hop-by-hop, and browser-managed headers stripped from crystallized
/// API endpoints so replay requests remain deterministic and clean.
const VOLATILE_HEADERS: &[&str] = &[
  "date",
  "etag",
  "x-request-id",
  "x-correlation-id",
  "x-trace-id",
  "x-amzn-trace-id",
  "x-b3-traceid",
  "x-b3-spanid",
  "traceparent",
  "tracestate",
  "cf-ray",
  "cf-connecting-ip",
  "cf-ipcountry",
  "cf-visitor",
  "content-length",
  "host",
  "connection",
  "keep-alive",
  "accept-encoding",
  "transfer-encoding",
  "upgrade",
  "proxy-connection",
  "te",
  "trailer",
  "sec-ch-ua",
  "sec-ch-ua-mobile",
  "sec-ch-ua-platform",
  "sec-fetch-site",
  "sec-fetch-mode",
  "sec-fetch-dest",
  "sec-fetch-user",
  "user-agent",
  "origin",
  "referer",
  "pragma",
  "cache-control",
  "if-none-match",
  "if-modified-since",
  "priority",
  "dnt",
  "upgrade-insecure-requests",
];

/// Sensitive query parameter keys redacted to `{{AUTH_TOKEN}}`.
const SENSITIVE_QUERY_KEYS: &[&str] = &[
  "token",
  "access_token",
  "auth_token",
  "api_key",
  "apikey",
  "auth",
  "secret",
  "client_secret",
  "session_id",
  "sid",
  "key",
];

/// Placeholder emitted for Cookie headers.
pub const PLACEHOLDER_COOKIE: &str = "{{COOKIE}}";
/// Placeholder emitted for Authorization / API-key tokens.
pub const PLACEHOLDER_AUTH_TOKEN: &str = "{{AUTH_TOKEN}}";
/// Placeholder emitted for CSRF / XSRF tokens.
pub const PLACEHOLDER_CSRF_TOKEN: &str = "{{CSRF_TOKEN}}";

/// One captured HTTP request/response exchange fed into the crystallizer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedExchange {
  pub method: String,
  pub url: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub resource_type: Option<String>,
  #[serde(default)]
  pub request_headers: Vec<(String, String)>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub request_body: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub status: Option<u16>,
  #[serde(default)]
  pub response_headers: Vec<(String, String)>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub response_content_type: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub response_body: Option<String>,
}

/// Filtering and inference options for [`capture_from_exchanges`] and
/// [`capture_from_har_json`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CaptureApiOptions {
  /// Primary first-party origin (e.g. `"https://app.example.com"`).
  /// When omitted, inferred from the first document/API request in the trace.
  pub origin: Option<String>,
  /// Treat subdomains sharing the same registrable site as first-party
  /// (e.g. `api.example.com` for `app.example.com`). Default: `true`.
  pub include_subdomains: Option<bool>,
  /// Include third-party API hosts instead of restricting to first-party.
  /// Known analytics/telemetry hosts are still filtered. Default: `false`.
  pub allow_third_party: bool,
}

/// Discriminator between REST and GraphQL crystallized endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApiKind {
  Rest,
  Graphql,
}

/// Extracted GraphQL operation details.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphQlOperation {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub operation_name: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub operation_type: Option<String>,
  pub query: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub sample_variables: Option<serde_json::Value>,
}

/// One deduplicated, sanitized API endpoint ready for deterministic replay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiEndpoint {
  pub kind: ApiKind,
  pub method: String,
  pub origin: String,
  pub path_template: String,
  pub sample_url: String,
  #[serde(default)]
  pub query_params: Vec<String>,
  #[serde(default)]
  pub headers: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub sample_request_body: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub sample_response_status: Option<u16>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub response_content_type: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub graphql: Option<GraphQlOperation>,
  pub call_count: usize,
}

/// Crystallized Tier-0 API manifest produced from captured network exchanges.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiManifest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub origin: Option<String>,
  pub total_exchanges: usize,
  pub captured_api_calls: usize,
  pub skipped_noise: usize,
  #[serde(default)]
  pub required_params: Vec<String>,
  #[serde(default)]
  pub endpoints: Vec<ApiEndpoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct EndpointKey {
  kind: ApiKind,
  method: String,
  origin: String,
  path_template: String,
  graphql_op: String,
}

/// Crystallize a slice of [`CapturedExchange`] records into an [`ApiManifest`].
#[must_use]
pub fn capture_from_exchanges(exchanges: &[CapturedExchange], options: &CaptureApiOptions) -> ApiManifest {
  let primary_origin = options
    .origin
    .as_deref()
    .and_then(normalize_origin)
    .or_else(|| infer_primary_origin(exchanges));
  let include_subdomains = options.include_subdomains.unwrap_or(true);

  let mut dedup: BTreeMap<EndpointKey, ApiEndpoint> = BTreeMap::new();
  let mut required_params: BTreeSet<String> = BTreeSet::new();
  let mut captured_api_calls = 0usize;
  let mut skipped_noise = 0usize;

  for ex in exchanges {
    let method = ex.method.trim().to_ascii_uppercase();
    if method.is_empty() || method == "OPTIONS" {
      skipped_noise += 1;
      continue;
    }

    let Ok(parsed_url) = Url::parse(ex.url.trim()) else {
      skipped_noise += 1;
      continue;
    };
    if !matches!(parsed_url.scheme(), "http" | "https") {
      skipped_noise += 1;
      continue;
    }
    let Some(host) = parsed_url.host_str() else {
      skipped_noise += 1;
      continue;
    };

    if is_analytics_request(host, parsed_url.path()) {
      skipped_noise += 1;
      continue;
    }

    let exchange_origin = format_origin(&parsed_url);
    if !options.allow_third_party
      && let Some(target_origin) = primary_origin.as_deref()
      && !is_first_party(&exchange_origin, target_origin, include_subdomains)
    {
      skipped_noise += 1;
      continue;
    }

    let response_ct = ex.response_content_type.clone().or_else(|| {
      ex.response_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.clone())
    });

    if !is_api_exchange(ex, &parsed_url, &method, response_ct.as_deref()) {
      skipped_noise += 1;
      continue;
    }

    let (sanitized_headers, header_params) = sanitize_request_headers(&ex.request_headers);
    required_params.extend(header_params);

    let (sanitized_url, query_keys, query_params_needed) = sanitize_url(&parsed_url);
    required_params.extend(query_params_needed);

    let graphql_ops = detect_graphql_operations(&parsed_url, ex.request_body.as_deref());
    let ctx = ExchangeMeta {
      method,
      origin: exchange_origin,
      path_template: normalize_rest_path(parsed_url.path()),
      sanitized_url,
      query_keys,
      sanitized_headers,
      status: ex.status,
      response_ct,
    };

    if graphql_ops.is_empty() {
      captured_api_calls += 1;
      let sample_body = ex
        .request_body
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(parse_or_string_json);
      record_rest_endpoint(&mut dedup, ctx, sample_body);
    } else {
      captured_api_calls += graphql_ops.len();
      record_graphql_ops(&mut dedup, &ctx, graphql_ops);
    }
  }

  ApiManifest {
    origin: primary_origin,
    total_exchanges: exchanges.len(),
    captured_api_calls,
    skipped_noise,
    required_params: required_params.into_iter().collect(),
    endpoints: dedup.into_values().collect(),
  }
}

struct ExchangeMeta {
  method: String,
  origin: String,
  path_template: String,
  sanitized_url: String,
  query_keys: Vec<String>,
  sanitized_headers: BTreeMap<String, String>,
  status: Option<u16>,
  response_ct: Option<String>,
}

fn record_graphql_ops(dedup: &mut BTreeMap<EndpointKey, ApiEndpoint>, ctx: &ExchangeMeta, ops: Vec<GraphQlOperation>) {
  for op in ops {
    let op_identity = op
      .operation_name
      .clone()
      .unwrap_or_else(|| compact_whitespace(&op.query));
    let key = EndpointKey {
      kind: ApiKind::Graphql,
      method: ctx.method.clone(),
      origin: ctx.origin.clone(),
      path_template: ctx.path_template.clone(),
      graphql_op: op_identity,
    };
    let body_json = build_graphql_body_value(&op);
    dedup
      .entry(key)
      .and_modify(|existing| {
        existing.call_count += 1;
        merge_headers(&mut existing.headers, &ctx.sanitized_headers);
        merge_query_params(&mut existing.query_params, &ctx.query_keys);
        if existing.sample_response_status.is_none() {
          existing.sample_response_status = ctx.status;
        }
      })
      .or_insert_with(|| ApiEndpoint {
        kind: ApiKind::Graphql,
        method: ctx.method.clone(),
        origin: ctx.origin.clone(),
        path_template: ctx.path_template.clone(),
        sample_url: ctx.sanitized_url.clone(),
        query_params: ctx.query_keys.clone(),
        headers: ctx.sanitized_headers.clone(),
        sample_request_body: Some(body_json),
        sample_response_status: ctx.status,
        response_content_type: ctx.response_ct.clone(),
        graphql: Some(op),
        call_count: 1,
      });
  }
}

fn record_rest_endpoint(
  dedup: &mut BTreeMap<EndpointKey, ApiEndpoint>,
  ctx: ExchangeMeta,
  sample_body: Option<serde_json::Value>,
) {
  let key = EndpointKey {
    kind: ApiKind::Rest,
    method: ctx.method.clone(),
    origin: ctx.origin.clone(),
    path_template: ctx.path_template.clone(),
    graphql_op: String::new(),
  };

  dedup
    .entry(key)
    .and_modify(|existing| {
      existing.call_count += 1;
      merge_headers(&mut existing.headers, &ctx.sanitized_headers);
      merge_query_params(&mut existing.query_params, &ctx.query_keys);
      if existing.sample_request_body.is_none() && sample_body.is_some() {
        existing.sample_request_body.clone_from(&sample_body);
      }
      if existing.sample_response_status.is_none() {
        existing.sample_response_status = ctx.status;
      }
    })
    .or_insert_with(|| ApiEndpoint {
      kind: ApiKind::Rest,
      method: ctx.method,
      origin: ctx.origin,
      path_template: ctx.path_template,
      sample_url: ctx.sanitized_url,
      query_params: ctx.query_keys,
      headers: ctx.sanitized_headers,
      sample_request_body: sample_body,
      sample_response_status: ctx.status,
      response_content_type: ctx.response_ct,
      graphql: None,
      call_count: 1,
    });
}

/// Convert live [`crate::network::Request`] objects from a `BrowserContext`
/// network log into an [`ApiManifest`].
pub async fn capture_from_requests(requests: &[crate::network::Request], options: &CaptureApiOptions) -> ApiManifest {
  let mut exchanges = Vec::with_capacity(requests.len());
  for req in requests {
    let raw_req_headers = req.headers_array().await;
    let request_headers: Vec<(String, String)> = raw_req_headers.into_iter().map(|h| (h.name, h.value)).collect();

    let (status, response_headers, response_content_type) = if let Some(resp) = req.existing_response().await {
      let raw_resp_headers = resp.headers_array().await;
      let ct = raw_resp_headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("content-type"))
        .map(|h| h.value.clone());
      let headers: Vec<(String, String)> = raw_resp_headers.into_iter().map(|h| (h.name, h.value)).collect();
      let status = u16::try_from(resp.status()).ok();
      (status, headers, ct)
    } else {
      (None, Vec::new(), None)
    };

    exchanges.push(CapturedExchange {
      method: req.method().to_string(),
      url: req.url().to_string(),
      resource_type: Some(req.resource_type().to_string()),
      request_headers,
      request_body: req.post_data(),
      status,
      response_headers,
      response_content_type,
      response_body: None,
    });
  }
  capture_from_exchanges(&exchanges, options)
}

// ── HAR 1.2 ingestion ────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct HarDocument {
  log: HarLog,
}

#[derive(Debug, Deserialize)]
struct HarLog {
  #[serde(default)]
  entries: Vec<HarEntry>,
}

#[derive(Debug, Deserialize)]
struct HarEntry {
  #[serde(default, rename = "_resourceType")]
  resource_type: Option<String>,
  request: HarRequest,
  #[serde(default)]
  response: Option<HarResponse>,
}

#[derive(Debug, Deserialize)]
struct HarRequest {
  method: String,
  url: String,
  #[serde(default)]
  headers: Vec<HarNameValue>,
  #[serde(default, rename = "postData")]
  post_data: Option<HarPostData>,
}

#[derive(Debug, Deserialize)]
struct HarPostData {
  #[serde(default)]
  text: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HarResponse {
  #[serde(default)]
  status: i64,
  #[serde(default)]
  headers: Vec<HarNameValue>,
  #[serde(default)]
  content: Option<HarContent>,
}

#[derive(Debug, Deserialize)]
struct HarContent {
  #[serde(default, rename = "mimeType")]
  mime_type: Option<String>,
  #[serde(default)]
  text: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HarNameValue {
  name: String,
  value: String,
}

/// Parse a HAR 1.2 JSON document and crystallize its API endpoints into an
/// [`ApiManifest`].
///
/// # Errors
///
/// Returns an error if `har_json` is not valid HAR 1.2 JSON.
pub fn capture_from_har_json(har_json: &str, options: &CaptureApiOptions) -> Result<ApiManifest> {
  let doc: HarDocument = serde_json::from_str(har_json)
    .map_err(|e| FerriError::invalid_argument("capture_from_har_json", format!("invalid HAR 1.2 JSON: {e}")))?;

  let exchanges: Vec<CapturedExchange> = doc
    .log
    .entries
    .into_iter()
    .map(|entry| {
      let request_headers: Vec<(String, String)> =
        entry.request.headers.into_iter().map(|h| (h.name, h.value)).collect();
      let request_body = entry.request.post_data.and_then(|p| p.text);
      let (status, response_headers, response_content_type, response_body) = match entry.response {
        Some(resp) => {
          let headers: Vec<(String, String)> = resp.headers.into_iter().map(|h| (h.name, h.value)).collect();
          let ct = resp
            .content
            .as_ref()
            .and_then(|c| c.mime_type.clone())
            .filter(|s| !s.is_empty() && s != "x-unknown")
            .or_else(|| {
              headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                .map(|(_, v)| v.clone())
            });
          let body = resp.content.and_then(|c| c.text);
          let status = u16::try_from(resp.status).ok().filter(|&s| s > 0);
          (status, headers, ct, body)
        },
        None => (None, Vec::new(), None, None),
      };

      CapturedExchange {
        method: entry.request.method,
        url: entry.request.url,
        resource_type: entry.resource_type,
        request_headers,
        request_body,
        status,
        response_headers,
        response_content_type,
        response_body,
      }
    })
    .collect();

  Ok(capture_from_exchanges(&exchanges, options))
}

/// Load a `.har` JSON file or `.zip` HAR archive from disk and crystallize its
/// API endpoints into an [`ApiManifest`].
///
/// # Errors
///
/// Returns an error if the file cannot be read or is not valid HAR 1.2 JSON.
pub fn capture_from_har_path(path: &Path, options: &CaptureApiOptions) -> Result<ApiManifest> {
  if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
    let file = std::fs::File::open(path)
      .map_err(|e| FerriError::backend(format!("open HAR archive {}: {e}", path.display())))?;
    let mut archive = zip::ZipArchive::new(file)
      .map_err(|e| FerriError::invalid_argument("capture_from_har_path", format!("invalid HAR zip: {e}")))?;
    let mut har_json: Option<String> = None;
    for i in 0..archive.len() {
      let mut entry = archive
        .by_index(i)
        .map_err(|e| FerriError::backend(format!("read HAR zip {}: {e}", path.display())))?;
      let name = entry
        .name()
        .map_err(|e| FerriError::backend(format!("read HAR zip {}: {e}", path.display())))?
        .into_owned();
      if name.to_ascii_lowercase().ends_with(".har") {
        let mut json = String::new();
        std::io::Read::read_to_string(&mut entry, &mut json)
          .map_err(|e| FerriError::backend(format!("read {name} from HAR zip: {e}")))?;
        har_json = Some(json);
        break;
      }
    }
    let json = har_json.ok_or_else(|| {
      FerriError::invalid_argument(
        "capture_from_har_path",
        format!("no .har entry found inside {}", path.display()),
      )
    })?;
    return capture_from_har_json(&json, options);
  }

  let json =
    std::fs::read_to_string(path).map_err(|e| FerriError::backend(format!("read HAR file {}: {e}", path.display())))?;
  capture_from_har_json(&json, options)
}

// ── TypeScript replay script generator ──────────────────────────────────────

impl ApiManifest {
  /// Emit a clean, deterministic TypeScript Ferridriver `request` replay script
  /// covering every crystallized REST and GraphQL endpoint in this manifest.
  #[must_use]
  pub fn emit_typescript_script(&self) -> String {
    let mut out = String::new();
    out.push_str("// Generated by ferridriver capture-api (Tier-0 deterministic API replay)\n");
    if let Some(origin) = &self.origin {
      let _ = writeln!(out, "// Primary origin: {origin}");
    }
    let _ = writeln!(
      out,
      "// Endpoints: {} (crystallized from {} API calls; {} noise exchanges skipped)\n",
      self.endpoints.len(),
      self.captured_api_calls,
      self.skipped_noise,
    );

    out.push_str("const params: Record<string, string> = {\n");
    for param in &self.required_params {
      let _ = writeln!(out, "  {param}: process.env.{param} ?? '',");
    }
    out.push_str("};\n\n");

    out.push_str(
      "function interpolate(value: string): string {\n\
       \x20 return value.replace(/\\{\\{([A-Z0-9_]+)\\}\\}/g, (_, key: string) => params[key] ?? '');\n\
       }\n\n\
       function buildHeaders(raw: Record<string, string>): Record<string, string> {\n\
       \x20 const resolved: Record<string, string> = {};\n\
       \x20 for (const [k, v] of Object.entries(raw)) {\n\
       \x20   const val = interpolate(v);\n\
       \x20   if (val.length > 0) resolved[k] = val;\n\
       \x20 }\n\
       \x20 return resolved;\n\
       }\n\n",
    );

    if self.endpoints.is_empty() {
      out.push_str("export async function replayApi() {\n  return [];\n}\n");
      return out;
    }

    let mut used_names: BTreeMap<String, usize> = BTreeMap::new();
    let mut fn_names = Vec::with_capacity(self.endpoints.len());

    for endpoint in &self.endpoints {
      let base_name = derive_ts_fn_name(endpoint);
      let count = used_names.entry(base_name.clone()).or_insert(0);
      *count += 1;
      let fn_name = if *count == 1 {
        base_name
      } else {
        format!("{base_name}{count}")
      };
      fn_names.push(fn_name.clone());
      emit_endpoint_ts_fn(&mut out, endpoint, &fn_name);
    }

    out.push_str("export async function replayAll() {\n  const results = [];\n");
    for fn_name in &fn_names {
      let _ = writeln!(out, "  results.push(await {fn_name}());");
    }
    out.push_str("  return results;\n}\n");
    out
  }
}

fn emit_endpoint_ts_fn(out: &mut String, endpoint: &ApiEndpoint, fn_name: &str) {
  let method_lower = endpoint.method.to_ascii_lowercase();
  let request_method = match method_lower.as_str() {
    "get" | "post" | "put" | "patch" | "delete" | "head" => method_lower.as_str(),
    _ => "fetch",
  };
  let headers_literal = serde_json::to_string(&endpoint.headers).unwrap_or_else(|_| "{}".to_owned());

  if let Some(gql) = &endpoint.graphql {
    let op_label = gql.operation_name.as_deref().unwrap_or("anonymous");
    let _ = writeln!(out, "/** GraphQL `{op_label}` ({}x observed) */", endpoint.call_count);
    let _ = writeln!(
      out,
      "export async function {fn_name}(variables: Record<string, unknown> = {}) {{",
      gql
        .sample_variables
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok())
        .unwrap_or_else(|| "{}".to_owned()),
    );
    let url_literal = serde_json::to_string(&endpoint.sample_url).unwrap_or_else(|_| "\"\"".to_owned());
    let query_literal = serde_json::to_string(&gql.query).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = writeln!(out, "  const url = interpolate({url_literal});");
    let _ = writeln!(out, "  const headers = buildHeaders({headers_literal});");
    if let Some(op_name) = &gql.operation_name {
      let op_name_lit = serde_json::to_string(op_name).unwrap_or_else(|_| "\"\"".to_owned());
      let _ = writeln!(
        out,
        "  const response = await request.{request_method}(url, {{ headers, data: {{ operationName: {op_name_lit}, query: {query_literal}, variables }} }});"
      );
    } else {
      let _ = writeln!(
        out,
        "  const response = await request.{request_method}(url, {{ headers, data: {{ query: {query_literal}, variables }} }});"
      );
    }
    out.push_str("  return response;\n}\n\n");
    return;
  }

  let _ = writeln!(
    out,
    "/** {} {} ({}x observed) */",
    endpoint.method, endpoint.path_template, endpoint.call_count
  );
  let has_id = endpoint.path_template.contains(":id");
  if has_id {
    let _ = writeln!(out, "export async function {fn_name}(id?: string) {{");
  } else {
    let _ = writeln!(out, "export async function {fn_name}() {{");
  }
  let template_url = format!("{}{}", endpoint.origin, endpoint.path_template);
  let sample_lit = serde_json::to_string(&endpoint.sample_url).unwrap_or_else(|_| "\"\"".to_owned());
  let template_lit = serde_json::to_string(&template_url).unwrap_or_else(|_| "\"\"".to_owned());

  if has_id {
    let _ = writeln!(
      out,
      "  const url = id ? interpolate({template_lit}).replace(':id', encodeURIComponent(id)) : interpolate({sample_lit});"
    );
  } else {
    let _ = writeln!(out, "  const url = interpolate({sample_lit});");
  }
  let _ = writeln!(out, "  const headers = buildHeaders({headers_literal});");

  if request_method == "fetch" {
    let method_lit = serde_json::to_string(&endpoint.method).unwrap_or_else(|_| "\"GET\"".to_owned());
    if let Some(body) = &endpoint.sample_request_body {
      let body_lit = serde_json::to_string(body).unwrap_or_else(|_| "null".to_owned());
      let _ = writeln!(
        out,
        "  const response = await request.fetch(url, {{ method: {method_lit}, headers, data: {body_lit} }});"
      );
    } else {
      let _ = writeln!(
        out,
        "  const response = await request.fetch(url, {{ method: {method_lit}, headers }});"
      );
    }
  } else if let Some(body) = &endpoint.sample_request_body {
    let body_lit = serde_json::to_string(body).unwrap_or_else(|_| "null".to_owned());
    let _ = writeln!(
      out,
      "  const response = await request.{request_method}(url, {{ headers, data: {body_lit} }});"
    );
  } else {
    let _ = writeln!(
      out,
      "  const response = await request.{request_method}(url, {{ headers }});"
    );
  }
  out.push_str("  return response;\n}\n\n");
}

// ── Internal helpers ─────────────────────────────────────────────────────────

fn normalize_origin(raw: &str) -> Option<String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return None;
  }
  let parsed = Url::parse(trimmed).ok()?;
  if !matches!(parsed.scheme(), "http" | "https") {
    return None;
  }
  Some(format_origin(&parsed))
}

fn format_origin(url: &Url) -> String {
  let scheme = url.scheme().to_ascii_lowercase();
  let host = url.host_str().unwrap_or("").to_ascii_lowercase();
  match url.port() {
    Some(port) => format!("{scheme}://{host}:{port}"),
    None => format!("{scheme}://{host}"),
  }
}

fn infer_primary_origin(exchanges: &[CapturedExchange]) -> Option<String> {
  // Prefer the first non-analytics document request if present.
  for ex in exchanges {
    if ex
      .resource_type
      .as_deref()
      .is_some_and(|rt| rt.eq_ignore_ascii_case("document"))
      && let Ok(url) = Url::parse(ex.url.trim())
      && matches!(url.scheme(), "http" | "https")
      && let Some(host) = url.host_str()
      && !is_analytics_request(host, url.path())
    {
      return Some(format_origin(&url));
    }
  }
  // Otherwise pick the first non-analytics, non-static HTTP(S) exchange.
  for ex in exchanges {
    if let Ok(url) = Url::parse(ex.url.trim())
      && matches!(url.scheme(), "http" | "https")
      && let Some(host) = url.host_str()
      && !is_analytics_request(host, url.path())
      && !has_static_extension(url.path())
    {
      return Some(format_origin(&url));
    }
  }
  None
}

fn is_first_party(candidate_origin: &str, primary_origin: &str, include_subdomains: bool) -> bool {
  if candidate_origin.eq_ignore_ascii_case(primary_origin) {
    return true;
  }
  if !include_subdomains {
    return false;
  }
  let (Ok(cand), Ok(prim)) = (Url::parse(candidate_origin), Url::parse(primary_origin)) else {
    return false;
  };
  let (Some(cand_host), Some(prim_host)) = (cand.host_str(), prim.host_str()) else {
    return false;
  };
  let cand_root = registrable_site(cand_host);
  let prim_root = registrable_site(prim_host);
  cand_root.eq_ignore_ascii_case(prim_root)
}

fn registrable_site(host: &str) -> &str {
  let host = host.trim_end_matches('.');
  // IPv4/IPv6 or single-label host (e.g. localhost)
  if host.parse::<std::net::IpAddr>().is_ok() || !host.contains('.') {
    return host;
  }
  let parts: Vec<&str> = host.split('.').collect();
  if parts.len() <= 2 {
    return host;
  }
  // Preserve common two-part public suffixes like `.co.uk`, `.com.au`, `.org.uk`.
  let last = parts[parts.len() - 1];
  let second_last = parts[parts.len() - 2];
  let take = if last.len() == 2 && matches!(second_last, "co" | "com" | "org" | "net" | "gov" | "edu" | "ac") {
    3
  } else {
    2
  };
  let start_idx = parts.len().saturating_sub(take);
  let prefix_len: usize = parts[..start_idx].iter().map(|p| p.len() + 1).sum();
  host.get(prefix_len..).unwrap_or(host)
}

fn is_analytics_request(host: &str, path: &str) -> bool {
  let host_lower = host.to_ascii_lowercase();
  if ANALYTICS_HOST_SUFFIXES
    .iter()
    .any(|suffix| host_lower == *suffix || host_lower.ends_with(&format!(".{suffix}")))
  {
    return true;
  }
  let path_lower = path.to_ascii_lowercase();
  ANALYTICS_PATH_PREFIXES
    .iter()
    .any(|prefix| path_lower.starts_with(prefix))
}

fn has_static_extension(path: &str) -> bool {
  let path_lower = path.to_ascii_lowercase();
  STATIC_ASSET_EXTENSIONS.iter().any(|ext| path_lower.ends_with(ext))
}

fn is_api_exchange(ex: &CapturedExchange, url: &Url, method: &str, response_ct: Option<&str>) -> bool {
  if has_static_extension(url.path()) {
    return false;
  }

  let has_graphql_payload = !detect_graphql_operations(url, ex.request_body.as_deref()).is_empty();
  if has_graphql_payload {
    return true;
  }

  if let Some(rt) = ex.resource_type.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    let rt_lower = rt.to_ascii_lowercase();
    if matches!(rt_lower.as_str(), "xhr" | "fetch") {
      return true;
    }
    if STATIC_RESOURCE_TYPES.contains(&rt_lower.as_str()) {
      return false;
    }
  }

  // Fallback heuristic when resource_type is absent (e.g. raw HAR 1.2 exports).
  if let Some(ct) = response_ct {
    let essence = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if essence.contains("json") || essence.contains("graphql") || essence == "application/xml" {
      return true;
    }
    if essence.starts_with("image/")
      || essence.starts_with("font/")
      || essence.starts_with("audio/")
      || essence.starts_with("video/")
      || essence == "text/css"
      || essence == "text/html"
      || essence.contains("javascript")
    {
      return false;
    }
  }

  let req_ct = ex
    .request_headers
    .iter()
    .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
    .map(|(_, v)| v.to_ascii_lowercase());
  if req_ct
    .as_deref()
    .is_some_and(|ct| ct.contains("json") || ct.contains("graphql"))
  {
    return true;
  }

  let path_lower = url.path().to_ascii_lowercase();
  if path_lower.contains("/api/")
    || path_lower.starts_with("/api")
    || path_lower.contains("/graphql")
    || path_lower.contains("/v1/")
    || path_lower.contains("/v2/")
    || path_lower.contains("/rpc/")
  {
    return true;
  }

  matches!(method, "POST" | "PUT" | "PATCH" | "DELETE")
}

fn sanitize_request_headers(headers: &[(String, String)]) -> (BTreeMap<String, String>, BTreeSet<String>) {
  let mut out = BTreeMap::new();
  let mut required = BTreeSet::new();

  for (raw_name, raw_value) in headers {
    let name = raw_name.trim();
    if name.is_empty() || name.starts_with(':') {
      continue;
    }
    let lower = name.to_ascii_lowercase();
    if VOLATILE_HEADERS.contains(&lower.as_str()) {
      continue;
    }

    if lower == "cookie" {
      out.insert(lower, PLACEHOLDER_COOKIE.to_owned());
      required.insert("COOKIE".to_owned());
      continue;
    }

    if lower == "authorization" || lower == "proxy-authorization" {
      let trimmed = raw_value.trim();
      let redacted = match trimmed.split_once(' ') {
        Some((scheme, _)) if scheme.eq_ignore_ascii_case("bearer") => format!("Bearer {PLACEHOLDER_AUTH_TOKEN}"),
        Some((scheme, _)) if scheme.eq_ignore_ascii_case("basic") => format!("Basic {PLACEHOLDER_AUTH_TOKEN}"),
        _ => PLACEHOLDER_AUTH_TOKEN.to_owned(),
      };
      out.insert(lower, redacted);
      required.insert("AUTH_TOKEN".to_owned());
      continue;
    }

    if matches!(
      lower.as_str(),
      "x-api-key" | "api-key" | "x-auth-token" | "x-access-token" | "x-secret-key"
    ) {
      out.insert(lower, PLACEHOLDER_AUTH_TOKEN.to_owned());
      required.insert("AUTH_TOKEN".to_owned());
      continue;
    }

    if is_csrf_header(&lower) {
      out.insert(lower, PLACEHOLDER_CSRF_TOKEN.to_owned());
      required.insert("CSRF_TOKEN".to_owned());
      continue;
    }

    out.insert(lower, raw_value.trim().to_owned());
  }

  (out, required)
}

fn is_csrf_header(lower_name: &str) -> bool {
  matches!(
    lower_name,
    "x-csrf-token"
      | "x-xsrf-token"
      | "csrf-token"
      | "xsrf-token"
      | "x-csrftoken"
      | "anti-csrf-token"
      | "requestverificationtoken"
      | "x-anti-forgery-token"
  ) || lower_name.contains("csrf")
    || lower_name.contains("xsrf")
}

fn sanitize_url(url: &Url) -> (String, Vec<String>, BTreeSet<String>) {
  let mut required = BTreeSet::new();
  let mut keys = BTreeSet::new();
  let mut sanitized = url.clone();
  sanitized.set_fragment(None);

  let pairs: Vec<(String, String)> = url
    .query_pairs()
    .map(|(k, v)| {
      let k_owned = k.into_owned();
      keys.insert(k_owned.clone());
      let lower = k_owned.to_ascii_lowercase();
      if SENSITIVE_QUERY_KEYS.contains(&lower.as_str()) {
        required.insert("AUTH_TOKEN".to_owned());
        (k_owned, PLACEHOLDER_AUTH_TOKEN.to_owned())
      } else if lower.contains("csrf") || lower.contains("xsrf") {
        required.insert("CSRF_TOKEN".to_owned());
        (k_owned, PLACEHOLDER_CSRF_TOKEN.to_owned())
      } else {
        (k_owned, v.into_owned())
      }
    })
    .collect();

  if pairs.is_empty() {
    sanitized.set_query(None);
  } else {
    let mut query_out = String::new();
    for (idx, (k, v)) in pairs.iter().enumerate() {
      if idx > 0 {
        query_out.push('&');
      }
      query_out.push_str(k);
      if !v.is_empty() {
        query_out.push('=');
        query_out.push_str(v);
      }
    }
    sanitized.set_query(Some(&query_out));
  }

  (sanitized.to_string(), keys.into_iter().collect(), required)
}

/// Normalize REST URL paths by replacing dynamic numeric, UUID, and hex
/// object-ID path segments with `:id`.
#[must_use]
pub fn normalize_rest_path(path: &str) -> String {
  if path.is_empty() || path == "/" {
    return "/".to_owned();
  }
  let mut out = String::with_capacity(path.len());
  for seg in path.split('/') {
    if seg.is_empty() {
      continue;
    }
    out.push('/');
    if is_dynamic_id_segment(seg) {
      out.push_str(":id");
    } else {
      out.push_str(seg);
    }
  }
  if out.is_empty() { "/".to_owned() } else { out }
}

fn is_dynamic_id_segment(seg: &str) -> bool {
  if seg.is_empty() {
    return false;
  }
  // Keep API version prefixes like `v1`, `v2`, `v10`.
  if seg.len() <= 4
    && let Some(rest) = seg.strip_prefix(['v', 'V'])
    && !rest.is_empty()
    && rest.bytes().all(|b| b.is_ascii_digit())
  {
    return false;
  }
  // Pure numeric IDs (e.g. `12345`).
  if seg.bytes().all(|b| b.is_ascii_digit()) {
    return true;
  }
  // Canonical UUID (8-4-4-4-12 hex with hyphens).
  if is_uuid(seg) {
    return true;
  }
  // 24-char or 32-char lowercase/uppercase hex IDs (Mongo ObjectId / compact UUID).
  if matches!(seg.len(), 24 | 32) && seg.bytes().all(|b| b.is_ascii_hexdigit()) {
    return true;
  }
  // Prefixed opaque IDs like `usr_01HZX8K3...`, `ord_9f8a7b6c5d`.
  if let Some((prefix, rest)) = seg.split_once('_')
    && (2..=6).contains(&prefix.len())
    && prefix.bytes().all(|b| b.is_ascii_alphabetic())
    && rest.len() >= 8
    && rest.bytes().all(|b| b.is_ascii_alphanumeric())
    && rest.bytes().any(|b| b.is_ascii_digit())
  {
    return true;
  }
  false
}

fn is_uuid(s: &str) -> bool {
  let bytes = s.as_bytes();
  if bytes.len() != 36 {
    return false;
  }
  for (idx, &b) in bytes.iter().enumerate() {
    if matches!(idx, 8 | 13 | 18 | 23) {
      if b != b'-' {
        return false;
      }
    } else if !b.is_ascii_hexdigit() {
      return false;
    }
  }
  true
}

fn detect_graphql_operations(url: &Url, request_body: Option<&str>) -> Vec<GraphQlOperation> {
  // 1. JSON POST body (`{ query, operationName?, variables? }` or batched array)
  if let Some(body) = request_body.map(str::trim).filter(|s| !s.is_empty())
    && let Ok(val) = serde_json::from_str::<serde_json::Value>(body)
  {
    match val {
      serde_json::Value::Object(map) => {
        if let Some(op) = parse_graphql_object(&map) {
          return vec![op];
        }
      },
      serde_json::Value::Array(items) => {
        let ops: Vec<GraphQlOperation> = items
          .iter()
          .filter_map(|item| item.as_object().and_then(parse_graphql_object))
          .collect();
        if !ops.is_empty() {
          return ops;
        }
      },
      _ => {},
    }
  }

  // 2. GET GraphQL query params (`?query=...&operationName=...&variables=...`)
  let mut query: Option<String> = None;
  let mut operation_name: Option<String> = None;
  let mut variables: Option<serde_json::Value> = None;
  for (k, v) in url.query_pairs() {
    match k.as_ref() {
      "query" if !v.trim().is_empty() => query = Some(v.into_owned()),
      "operationName" if !v.trim().is_empty() => operation_name = Some(v.into_owned()),
      "variables" if !v.trim().is_empty() => {
        variables = serde_json::from_str::<serde_json::Value>(&v).ok();
      },
      _ => {},
    }
  }
  if let Some(query_str) = query
    && (url.path().to_ascii_lowercase().contains("graphql") || looks_like_graphql_document(&query_str))
  {
    let (op_type, inferred_name) = parse_graphql_header(&query_str);
    return vec![GraphQlOperation {
      operation_name: operation_name.or(inferred_name),
      operation_type: op_type,
      query: query_str,
      sample_variables: variables,
    }];
  }

  Vec::new()
}

fn parse_graphql_object(map: &serde_json::Map<String, serde_json::Value>) -> Option<GraphQlOperation> {
  let query = map
    .get("query")
    .and_then(serde_json::Value::as_str)
    .map(str::trim)
    .filter(|s| !s.is_empty())?;
  let explicit_op = map
    .get("operationName")
    .and_then(serde_json::Value::as_str)
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(str::to_owned);
  let (op_type, inferred_name) = parse_graphql_header(query);
  if explicit_op.is_none() && !looks_like_graphql_document(query) {
    return None;
  }
  let sample_variables = map.get("variables").filter(|v| !v.is_null()).cloned();
  Some(GraphQlOperation {
    operation_name: explicit_op.or(inferred_name),
    operation_type: op_type,
    query: query.to_owned(),
    sample_variables,
  })
}

fn looks_like_graphql_document(text: &str) -> bool {
  let trimmed = text.trim_start();
  trimmed.starts_with('{')
    || trimmed.starts_with("query")
    || trimmed.starts_with("mutation")
    || trimmed.starts_with("subscription")
    || trimmed.starts_with("fragment")
}

fn parse_graphql_header(query: &str) -> (Option<String>, Option<String>) {
  let trimmed = query.trim_start();
  for kw in ["query", "mutation", "subscription"] {
    if let Some(rest) = trimmed.strip_prefix(kw) {
      let rest = rest.trim_start();
      let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
      let op_name = (!name.is_empty()).then_some(name);
      return (Some(kw.to_owned()), op_name);
    }
  }
  if trimmed.starts_with('{') {
    return (Some("query".to_owned()), None);
  }
  (None, None)
}

fn build_graphql_body_value(op: &GraphQlOperation) -> serde_json::Value {
  let mut map = serde_json::Map::new();
  if let Some(name) = &op.operation_name {
    map.insert("operationName".to_owned(), serde_json::Value::String(name.clone()));
  }
  map.insert("query".to_owned(), serde_json::Value::String(op.query.clone()));
  if let Some(vars) = &op.sample_variables {
    map.insert("variables".to_owned(), vars.clone());
  }
  serde_json::Value::Object(map)
}

fn parse_or_string_json(body: &str) -> serde_json::Value {
  serde_json::from_str::<serde_json::Value>(body).unwrap_or_else(|_| serde_json::Value::String(body.to_owned()))
}

fn compact_whitespace(s: &str) -> String {
  s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn merge_headers(target: &mut BTreeMap<String, String>, incoming: &BTreeMap<String, String>) {
  for (k, v) in incoming {
    target.entry(k.clone()).or_insert_with(|| v.clone());
  }
}

fn merge_query_params(target: &mut Vec<String>, incoming: &[String]) {
  let mut set: BTreeSet<String> = target.iter().cloned().collect();
  for k in incoming {
    set.insert(k.clone());
  }
  *target = set.into_iter().collect();
}

fn derive_ts_fn_name(endpoint: &ApiEndpoint) -> String {
  if let Some(gql) = &endpoint.graphql {
    if let Some(op) = &gql.operation_name {
      let clean = to_pascal_ident(op);
      if !clean.is_empty() {
        return format!("graphql{clean}");
      }
    }
    return "graphqlRequest".to_owned();
  }

  let method = endpoint.method.to_ascii_lowercase();
  let mut parts = String::new();
  for seg in endpoint.path_template.split('/').filter(|s| !s.is_empty()) {
    if seg == ":id" {
      parts.push_str("ById");
    } else {
      parts.push_str(&to_pascal_ident(seg));
    }
  }
  if parts.is_empty() {
    format!("{method}Root")
  } else {
    format!("{method}{parts}")
  }
}

fn to_pascal_ident(raw: &str) -> String {
  let mut out = String::new();
  for token in raw.split(|c: char| !c.is_ascii_alphanumeric()) {
    if token.is_empty() {
      continue;
    }
    let mut chars = token.chars();
    if let Some(first) = chars.next() {
      out.push(first.to_ascii_uppercase());
      out.extend(chars);
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn exchange(method: &str, url: &str) -> CapturedExchange {
    CapturedExchange {
      method: method.to_owned(),
      url: url.to_owned(),
      resource_type: Some("fetch".to_owned()),
      request_headers: Vec::new(),
      request_body: None,
      status: Some(200),
      response_headers: vec![("content-type".to_owned(), "application/json".to_owned())],
      response_content_type: Some("application/json".to_owned()),
      response_body: None,
    }
  }

  #[test]
  fn filters_static_assets_analytics_and_third_party_while_preserving_first_party_subdomains() {
    let exchanges = vec![
      CapturedExchange {
        resource_type: Some("document".to_owned()),
        response_content_type: Some("text/html".to_owned()),
        ..exchange("GET", "https://app.example.com/dashboard")
      },
      CapturedExchange {
        resource_type: Some("script".to_owned()),
        response_content_type: Some("application/javascript".to_owned()),
        ..exchange("GET", "https://app.example.com/assets/app.js")
      },
      CapturedExchange {
        resource_type: Some("stylesheet".to_owned()),
        response_content_type: Some("text/css".to_owned()),
        ..exchange("GET", "https://app.example.com/assets/main.css")
      },
      CapturedExchange {
        resource_type: Some("image".to_owned()),
        response_content_type: Some("image/png".to_owned()),
        ..exchange("GET", "https://app.example.com/logo.png")
      },
      CapturedExchange {
        resource_type: Some("font".to_owned()),
        response_content_type: Some("font/woff2".to_owned()),
        ..exchange("GET", "https://app.example.com/fonts/inter.woff2")
      },
      exchange("POST", "https://www.google-analytics.com/g/collect?v=2"),
      exchange("POST", "https://app.example.com/cdn-cgi/rum"),
      exchange("GET", "https://unrelated-vendor.org/api/widgets"),
      // First-party same origin and subdomain API calls should be kept.
      exchange("GET", "https://app.example.com/api/v1/users/101"),
      exchange(
        "GET",
        "https://api.example.com/v2/orders/550e8400-e29b-41d4-a716-446655440000",
      ),
    ];

    let manifest = capture_from_exchanges(&exchanges, &CaptureApiOptions::default());
    assert_eq!(manifest.origin.as_deref(), Some("https://app.example.com"));
    assert_eq!(manifest.total_exchanges, exchanges.len());
    assert_eq!(manifest.captured_api_calls, 2);
    assert_eq!(manifest.skipped_noise, exchanges.len() - 2);
    assert_eq!(manifest.endpoints.len(), 2);

    let paths: Vec<&str> = manifest.endpoints.iter().map(|e| e.path_template.as_str()).collect();
    assert!(paths.contains(&"/api/v1/users/:id"), "{paths:?}");
    assert!(paths.contains(&"/v2/orders/:id"), "{paths:?}");
  }

  #[test]
  fn deduplicates_rest_endpoints_by_normalized_id_template() {
    let exchanges = vec![
      exchange("GET", "https://app.example.com/api/users/123?page=1"),
      exchange("GET", "https://app.example.com/api/users/456?limit=20"),
      exchange(
        "GET",
        "https://app.example.com/api/users/550e8400-e29b-41d4-a716-446655440000",
      ),
      exchange("GET", "https://app.example.com/api/users/507f1f77bcf86cd799439011"),
    ];

    let manifest = capture_from_exchanges(&exchanges, &CaptureApiOptions::default());
    assert_eq!(manifest.endpoints.len(), 1);
    let ep = &manifest.endpoints[0];
    assert_eq!(ep.kind, ApiKind::Rest);
    assert_eq!(ep.path_template, "/api/users/:id");
    assert_eq!(ep.call_count, 4);
    assert_eq!(ep.query_params, vec!["limit", "page"]);
  }

  #[test]
  fn strips_volatile_headers_and_redacts_auth_cookie_and_csrf_into_placeholders() {
    let mut ex = exchange("POST", "https://app.example.com/api/checkout?token=raw_q_tok");
    ex.request_headers = vec![
      ("Host".into(), "app.example.com".into()),
      ("Date".into(), "Tue, 15 Dec 2026 00:00:00 GMT".into()),
      ("ETag".into(), "\"abc\"".into()),
      ("X-Request-Id".into(), "req-999".into()),
      ("CF-Ray".into(), "8a1b2c3d4e-SJC".into()),
      ("Content-Length".into(), "42".into()),
      ("Connection".into(), "keep-alive".into()),
      ("Accept-Encoding".into(), "gzip, deflate, br".into()),
      ("Cookie".into(), "session=super_secret_cookie".into()),
      ("Authorization".into(), "Bearer eyJhbGciOiJIUzI1NiJ9.secret".into()),
      ("X-CSRF-Token".into(), "csrf_live_98765".into()),
      ("Content-Type".into(), "application/json".into()),
      ("Accept".into(), "application/json".into()),
    ];
    ex.request_body = Some(r#"{"item":"book","qty":1}"#.into());

    let manifest = capture_from_exchanges(&[ex], &CaptureApiOptions::default());
    assert_eq!(manifest.endpoints.len(), 1);
    let ep = &manifest.endpoints[0];

    for dropped in [
      "host",
      "date",
      "etag",
      "x-request-id",
      "cf-ray",
      "content-length",
      "connection",
      "accept-encoding",
    ] {
      assert!(!ep.headers.contains_key(dropped), "volatile header '{dropped}' leaked");
    }

    assert_eq!(ep.headers.get("cookie").map(String::as_str), Some(PLACEHOLDER_COOKIE));
    assert_eq!(
      ep.headers.get("authorization").map(String::as_str),
      Some("Bearer {{AUTH_TOKEN}}")
    );
    assert_eq!(
      ep.headers.get("x-csrf-token").map(String::as_str),
      Some(PLACEHOLDER_CSRF_TOKEN)
    );
    assert_eq!(
      ep.headers.get("content-type").map(String::as_str),
      Some("application/json")
    );
    assert!(ep.sample_url.contains("token={{AUTH_TOKEN}}"), "{}", ep.sample_url);
    assert!(!ep.sample_url.contains("raw_q_tok"));
    assert_eq!(manifest.required_params, vec!["AUTH_TOKEN", "COOKIE", "CSRF_TOKEN"]);
  }

  #[test]
  fn detects_and_deduplicates_graphql_operations_and_emits_typescript_replay() {
    let mut gql_orders_1 = exchange("POST", "https://app.example.com/graphql");
    gql_orders_1.request_headers = vec![
      ("Authorization".into(), "Bearer secret-jwt".into()),
      ("Content-Type".into(), "application/json".into()),
    ];
    gql_orders_1.request_body = Some(
      json!({
        "operationName": "GetOrders",
        "query": "query GetOrders($limit: Int) { orders(limit: $limit) { id total } }",
        "variables": { "limit": 10 }
      })
      .to_string(),
    );

    let mut gql_orders_2 = gql_orders_1.clone();
    gql_orders_2.request_body = Some(
      json!({
        "operationName": "GetOrders",
        "query": "query GetOrders($limit: Int) { orders(limit: $limit) { id total } }",
        "variables": { "limit": 25 }
      })
      .to_string(),
    );

    let mut gql_mutation = exchange("POST", "https://app.example.com/graphql");
    gql_mutation.request_body = Some(
      json!({
        "query": "mutation UpdateProfile($name: String!) { updateProfile(name: $name) { id } }",
        "variables": { "name": "Alice" }
      })
      .to_string(),
    );

    let rest_get = exchange("GET", "https://app.example.com/api/items/42");

    let manifest = capture_from_exchanges(
      &[gql_orders_1, gql_orders_2, gql_mutation, rest_get],
      &CaptureApiOptions::default(),
    );
    assert_eq!(manifest.captured_api_calls, 4);
    assert_eq!(manifest.endpoints.len(), 3);

    let gql_eps: Vec<&ApiEndpoint> = manifest
      .endpoints
      .iter()
      .filter(|e| e.kind == ApiKind::Graphql)
      .collect();
    assert_eq!(gql_eps.len(), 2);

    let orders = gql_eps
      .iter()
      .find(|e| e.graphql.as_ref().and_then(|g| g.operation_name.as_deref()) == Some("GetOrders"))
      .expect("GetOrders operation");
    assert_eq!(orders.call_count, 2);

    let update = gql_eps
      .iter()
      .find(|e| e.graphql.as_ref().and_then(|g| g.operation_name.as_deref()) == Some("UpdateProfile"))
      .expect("inferred UpdateProfile operation name");
    assert_eq!(
      update.graphql.as_ref().and_then(|g| g.operation_type.as_deref()),
      Some("mutation")
    );

    let ts = manifest.emit_typescript_script();
    assert!(ts.contains("AUTH_TOKEN: process.env.AUTH_TOKEN ?? ''"), "{ts}");
    assert!(ts.contains("export async function graphqlGetOrders("), "{ts}");
    assert!(ts.contains("export async function graphqlUpdateProfile("), "{ts}");
    assert!(
      ts.contains("export async function getApiItemsById(id?: string)"),
      "{ts}"
    );
    assert!(ts.contains("await request.post(url,"), "{ts}");
    assert!(ts.contains("await request.get(url,"), "{ts}");
    assert!(ts.contains("export async function replayAll()"), "{ts}");
    assert!(!ts.contains("secret-jwt"), "raw token must never appear in emitted TS");
  }

  #[test]
  fn capture_from_har_json_parses_har_1_2_entries() {
    let har = json!({
      "log": {
        "version": "1.2",
        "entries": [
          {
            "_resourceType": "document",
            "request": { "method": "GET", "url": "https://shop.example.com/", "headers": [] },
            "response": { "status": 200, "headers": [], "content": { "mimeType": "text/html" } }
          },
          {
            "_resourceType": "image",
            "request": { "method": "GET", "url": "https://shop.example.com/hero.png", "headers": [] },
            "response": { "status": 200, "headers": [], "content": { "mimeType": "image/png" } }
          },
          {
            "_resourceType": "xhr",
            "request": {
              "method": "POST",
              "url": "https://shop.example.com/api/cart/items",
              "headers": [
                { "name": "Cookie", "value": "sid=abc" },
                { "name": "X-Request-Id", "value": "r-1" },
                { "name": "Content-Type", "value": "application/json" }
              ],
              "postData": { "mimeType": "application/json", "text": "{\"sku\":\"A1\"}" }
            },
            "response": {
              "status": 201,
              "headers": [{ "name": "content-type", "value": "application/json" }],
              "content": { "mimeType": "application/json", "text": "{\"ok\":true}" }
            }
          }
        ]
      }
    })
    .to_string();

    let manifest = capture_from_har_json(&har, &CaptureApiOptions::default()).expect("parse HAR");
    assert_eq!(manifest.origin.as_deref(), Some("https://shop.example.com"));
    assert_eq!(manifest.endpoints.len(), 1);
    let ep = &manifest.endpoints[0];
    assert_eq!(ep.method, "POST");
    assert_eq!(ep.path_template, "/api/cart/items");
    assert_eq!(ep.sample_response_status, Some(201));
    assert_eq!(ep.headers.get("cookie").map(String::as_str), Some(PLACEHOLDER_COOKIE));
    assert!(!ep.headers.contains_key("x-request-id"));
  }
}
