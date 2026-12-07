//! RFC 6265 cookie parsing, matching, serialization, and in-memory jar.
//!
//! Kept in `ferridriver` rather than relying on `ferrijs_fetch::cookie` so
//! Playwright 1.65 + `#44353` RFC 6265 rules (strict path boundary matching,
//! host-only vs dot-domain matching, nameless cookies, and default-path
//! calculation without a trailing slash) are enforced uniformly across
//! `cookies()`, `addCookies()`, `rewrite_cookie()`, standalone requests,
//! context-bound requests, and custom TLS requests.

use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::backend::{CookieData, SameSite};

/// RFC 6265 upper bound Playwright clamps cookie expiry to
/// (`server/network.ts::kMaxCookieExpiresDateInSeconds`).
const MAX_COOKIE_EXPIRES_SECONDS: f64 = 253_402_300_799.0;

/// RFC 6265 §5.1.4 default-path algorithm (`#44353`):
/// directory of `uri_path` excluding the final slash, except `"/"` for root
/// or paths with at most one leading slash.
#[must_use]
pub fn default_cookie_path(uri_path: &str) -> String {
  if !uri_path.starts_with('/') {
    return "/".to_string();
  }
  match uri_path.rsplit_once('/') {
    Some(("", _)) | None => "/".to_string(),
    Some((dir, _)) => dir.to_string(),
  }
}

/// Secure-cookie carve-out: Playwright sends `Secure` cookies over
/// plain HTTP to localhost names (`server/network.ts::isLocalHostname`).
fn is_local_hostname(hostname: &str) -> bool {
  let host = hostname.to_ascii_lowercase();
  host == "localhost" || host.ends_with(".localhost")
}

/// RFC 6265 §5.1.3 domain-match:
/// - Host-only cookies (no leading `.`) match only the exact hostname
///   (case-insensitive), never subdomains.
/// - Dot-prefixed domain cookies (`.example.com`) match the bare domain
///   (`example.com`) and any subdomain (`sub.example.com`) on a dot boundary,
///   excluding IP addresses.
#[must_use]
pub fn cookie_domain_matches(hostname: &str, domain: &str) -> bool {
  if domain.is_empty() {
    return false;
  }
  if hostname.eq_ignore_ascii_case(domain) {
    return true;
  }
  let Some(bare) = domain.strip_prefix('.') else {
    return false;
  };
  if bare.is_empty() {
    return false;
  }
  let host_unbracketed = hostname
    .strip_prefix('[')
    .and_then(|s| s.strip_suffix(']'))
    .unwrap_or(hostname);
  if host_unbracketed.parse::<IpAddr>().is_ok() {
    return false;
  }
  let host_lc = hostname.to_ascii_lowercase();
  let bare_lc = bare.to_ascii_lowercase();
  let dom_lc = domain.to_ascii_lowercase();
  host_lc == bare_lc || host_lc.ends_with(&dom_lc)
}

/// RFC 6265 §5.1.4 path-match:
/// - Identical `request_path` and `cookie_path`, OR
/// - `cookie_path` is a prefix of `request_path` and either `cookie_path`
///   ends with `'/'` or the next character in `request_path` is `'/'`.
///
/// Thus `Path=/api` matches `/api`, `/api/`, `/api/v2` but NOT `/apiv2`,
/// and `Path=/foo/` matches `/foo/` and `/foo/bar` but NOT `/foo`.
#[must_use]
pub fn cookie_path_matches(request_path: &str, cookie_path: &str) -> bool {
  if request_path == cookie_path {
    return true;
  }
  if cookie_path.is_empty() {
    return false;
  }
  request_path
    .strip_prefix(cookie_path)
    .is_some_and(|rest| cookie_path.ends_with('/') || rest.starts_with('/'))
}

/// A session cookie (`None` or negative `expires`) never expires here.
#[must_use]
pub fn is_expired(cookie: &CookieData) -> bool {
  cookie.expires.is_some_and(|expires| {
    expires >= 0.0
      && expires
        < SystemTime::now()
          .duration_since(UNIX_EPOCH)
          .map_or(0.0, |d| d.as_secs_f64())
  })
}

/// Whether `cookie` should be sent on a request to `url` per RFC 6265
/// (scheme/secure, domain-match, path-match, and expiration).
#[must_use]
pub fn cookie_matches_url(cookie: &CookieData, url: &reqwest::Url) -> bool {
  let hostname = url.host_str().unwrap_or("");
  if cookie.secure && url.scheme() != "https" && !is_local_hostname(hostname) {
    return false;
  }
  if !cookie_domain_matches(hostname, &cookie.domain) {
    return false;
  }
  if !cookie_path_matches(url.path(), &cookie.path) {
    return false;
  }
  !is_expired(cookie)
}

/// Parse one raw `Set-Cookie` header value into a [`CookieData`] before
/// applying response-URL domain/path defaults.
///
/// Supports RFC 6265bis nameless cookies: `Set-Cookie: token` (no `=`) stores
/// `name = ""` and `value = "token"`. Returns `None` when both name and value
/// are empty.
#[must_use]
pub fn parse_raw_set_cookie(header: &str) -> Option<CookieData> {
  let mut parts = header.split(';');
  let name_value = parts.next()?.trim();
  let (name, value) = match name_value.split_once('=') {
    Some((k, v)) => (k.trim().to_string(), v.trim().to_string()),
    None => (String::new(), name_value.to_string()),
  };
  if name.is_empty() && value.is_empty() {
    return None;
  }

  let mut cookie = CookieData {
    name,
    value,
    domain: String::new(),
    path: String::new(),
    secure: false,
    http_only: false,
    expires: None,
    same_site: Some(SameSite::Lax),
    url: None,
    partition_key: None,
  };
  let mut has_max_age = false;

  for part in parts {
    let trimmed = part.trim();
    if trimmed.is_empty() {
      continue;
    }
    let (attr, attr_value) = match trimmed.split_once('=') {
      Some((k, v)) => (k.trim(), v.trim()),
      None => (trimmed, ""),
    };
    match attr.to_ascii_lowercase().as_str() {
      "expires" if !has_max_age => {
        if let Ok(when) = httpdate::parse_http_date(attr_value) {
          let secs = when.duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
          cookie.expires = Some(secs.min(MAX_COOKIE_EXPIRES_SECONDS));
        }
      },
      "max-age" => {
        if let Ok(delta) = attr_value.parse::<i64>() {
          has_max_age = true;
          if delta <= 0 {
            cookie.expires = Some(0.0);
          } else {
            let now = SystemTime::now()
              .duration_since(UNIX_EPOCH)
              .map_or(0.0, |d| d.as_secs_f64());
            let delta = f64::from(u32::try_from(delta).unwrap_or(u32::MAX));
            cookie.expires = Some((now + delta).min(MAX_COOKIE_EXPIRES_SECONDS));
          }
        }
      },
      "domain" => {
        let cleaned = attr_value.trim_start_matches('.').to_ascii_lowercase();
        if !cleaned.is_empty() {
          if cleaned.parse::<IpAddr>().is_ok() {
            cookie.domain = cleaned;
          } else {
            cookie.domain = format!(".{cleaned}");
          }
        }
      },
      "path" => cookie.path = attr_value.to_string(),
      "secure" => cookie.secure = true,
      "httponly" => cookie.http_only = true,
      "samesite" => {
        cookie.same_site = match attr_value.to_ascii_lowercase().as_str() {
          "none" => Some(SameSite::None),
          "strict" => Some(SameSite::Strict),
          "lax" => Some(SameSite::Lax),
          _ => cookie.same_site,
        };
      },
      _ => {},
    }
  }

  Some(cookie)
}

/// Parse every `Set-Cookie` header value from a response relative to
/// `response_url`, applying RFC 6265 domain/default-path defaults and
/// discarding cookies whose `Domain` does not match `response_url`.
#[must_use]
pub fn parse_set_cookie_headers(response_url: &reqwest::Url, set_cookie_values: &[&str]) -> Vec<CookieData> {
  let hostname = response_url.host_str().unwrap_or("");
  let default_path = default_cookie_path(response_url.path());
  let mut cookies = Vec::new();
  for raw in set_cookie_values {
    let Some(mut cookie) = parse_raw_set_cookie(raw) else {
      continue;
    };
    if cookie.domain.is_empty() {
      cookie.domain = hostname.to_ascii_lowercase();
    }
    if !cookie_domain_matches(hostname, &cookie.domain) {
      continue;
    }
    if cookie.path.is_empty() || !cookie.path.starts_with('/') {
      cookie.path.clone_from(&default_path);
    }
    cookies.push(cookie);
  }
  cookies
}

/// Format one cookie pair for an outgoing `Cookie` header.
///
/// Nameless cookies (`name.is_empty()`) are formatted as `value` rather than
/// `=value` per RFC 6265bis and Playwright 1.65.
#[must_use]
pub fn format_cookie_pair(cookie: &CookieData) -> String {
  if cookie.name.is_empty() {
    cookie.value.clone()
  } else {
    format!("{}={}", cookie.name, cookie.value)
  }
}

/// Build the outgoing `Cookie` header value for `url` from `cookies`,
/// filtering with [`cookie_matches_url`], ordering longer paths first per
/// RFC 6265 §5.4 (preserving insertion order for equal path lengths), and
/// formatting nameless cookies without a leading `=`.
#[must_use]
pub fn format_cookie_header(cookies: &[CookieData], url: &reqwest::Url) -> Option<String> {
  let mut matched: Vec<&CookieData> = cookies.iter().filter(|c| cookie_matches_url(c, url)).collect();
  if matched.is_empty() {
    return None;
  }
  matched.sort_by_key(|a| std::cmp::Reverse(a.path.len()));
  let mut out = String::new();
  for cookie in matched {
    if !out.is_empty() {
      out.push_str("; ");
    }
    if cookie.name.is_empty() {
      out.push_str(&cookie.value);
    } else {
      out.push_str(&cookie.name);
      out.push('=');
      out.push_str(&cookie.value);
    }
  }
  (!out.is_empty()).then_some(out)
}

fn same_cookie(a: &CookieData, b: &CookieData) -> bool {
  a.name == b.name && a.domain.eq_ignore_ascii_case(&b.domain) && a.path == b.path && a.partition_key == b.partition_key
}

/// Standalone in-memory RFC 6265 cookie jar for [`super::HttpClient`].
#[derive(Debug, Default)]
pub(crate) struct CookieStore {
  cookies: Mutex<Vec<CookieData>>,
}

impl CookieStore {
  fn lock(&self) -> std::sync::MutexGuard<'_, Vec<CookieData>> {
    self.cookies.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  /// Store `cookies`, replacing any existing cookie with the same
  /// `(name, domain, path)` and pruning expired cookies (RFC 6265 §5.3).
  pub(crate) fn add(&self, cookies: impl IntoIterator<Item = CookieData>) {
    let mut stored = self.lock();
    for cookie in cookies {
      stored.retain(|other| !same_cookie(other, &cookie));
      stored.push(cookie);
    }
    stored.retain(|cookie| !is_expired(cookie));
  }

  /// Return all unexpired cookies, oldest first.
  #[must_use]
  pub(crate) fn all(&self) -> Vec<CookieData> {
    let mut stored = self.lock();
    stored.retain(|cookie| !is_expired(cookie));
    stored.clone()
  }

  /// Format the outgoing `Cookie` header value for `url`.
  #[must_use]
  pub(crate) fn cookie_header(&self, url: &reqwest::Url) -> Option<String> {
    let mut stored = self.lock();
    if stored.is_empty() {
      return None;
    }
    stored.retain(|cookie| !is_expired(cookie));
    format_cookie_header(&stored, url)
  }

  /// Remove all cookies matching `predicate`.
  pub(crate) fn remove(&self, predicate: impl Fn(&CookieData) -> bool) {
    self.lock().retain(|cookie| !predicate(cookie));
  }
}
