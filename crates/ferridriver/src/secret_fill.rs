//! Origin-scoped native blind secret injection (`fill_secret`).
//!
//! Secrets live host-side in [`ScopedSecretStore`] alongside an explicit list
//! of allowed RFC 6454 origin patterns (for example `https://app.example.com`
//! or `https://*.example.com`). Callers reference secrets by name only; the
//! plaintext value is never returned across the API boundary, never rendered
//! in [`std::fmt::Debug`] output, and always registered with [`Secrets`] for
//! output redaction.

use std::fmt;
use std::sync::Arc;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::Page;
use crate::error::FerriError;
use crate::protocol::{SerializedArgument, result_to_serde};
use crate::response::Secrets;

/// Public metadata for one configured scoped secret (never contains the value).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedSecretMetadata {
  /// Secret identifier used by callers of [`fill_secret`].
  pub name: String,
  /// Allowed origin patterns (for example `https://app.example.com`,
  /// `https://*.example.com`).
  pub origins: Vec<String>,
}

/// Error returned when a scoped secret fill is refused or fails.
///
/// Messages intentionally never contain secret plaintext.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SecretFillError {
  /// No scoped secret with this name exists in the store.
  #[error("secret \"{name}\" is not configured in the scoped secret store")]
  SecretNotFound { name: String },
  /// The secret exists, but declares no allowed origins.
  #[error("secret \"{name}\" has no allowed origins configured")]
  NoOriginsConfigured { name: String },
  /// The page or frame URL is not a valid HTTP(S) origin (e.g. `about:blank`,
  /// `data:`, `javascript:`, or `file:`).
  #[error("secret \"{name}\" cannot be filled on opaque or invalid URL \"{url}\"")]
  InvalidOrigin { name: String, url: String },
  /// The page or target frame origin does not match any allowed origin pattern.
  #[error("secret \"{name}\" is not permitted on origin \"{actual_origin}\"")]
  OriginDenied { name: String, actual_origin: String },
  /// The target element lives inside a cross-origin iframe.
  #[error(
    "secret \"{name}\" cannot be filled into a cross-origin frame \
     (page origin \"{page_origin}\", frame origin \"{frame_origin}\")"
  )]
  CrossOriginFrame {
    name: String,
    page_origin: String,
    frame_origin: String,
  },
  /// Resolving or filling the target element failed.
  #[error("failed to fill secret \"{name}\": {message}")]
  FillFailed { name: String, message: String },
}

impl From<SecretFillError> for FerriError {
  fn from(err: SecretFillError) -> Self {
    match err {
      SecretFillError::SecretNotFound { .. }
      | SecretFillError::NoOriginsConfigured { .. }
      | SecretFillError::InvalidOrigin { .. }
      | SecretFillError::OriginDenied { .. }
      | SecretFillError::CrossOriginFrame { .. } => Self::invalid_argument("secret", err.to_string()),
      SecretFillError::FillFailed { message, .. } => Self::evaluation(message),
    }
  }
}

#[derive(Clone)]
struct ScopedSecretEntry {
  value: String,
  origins: Vec<String>,
}

impl fmt::Debug for ScopedSecretEntry {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("ScopedSecretEntry")
      .field("value", &"[REDACTED]")
      .field("origins", &self.origins)
      .finish()
  }
}

/// Host-side store mapping secret names to their plaintext values and allowed
/// origin patterns.
///
/// [`fmt::Debug`] is implemented manually to redact every secret value.
#[derive(Clone, Default)]
pub struct ScopedSecretStore {
  entries: FxHashMap<String, ScopedSecretEntry>,
}

impl fmt::Debug for ScopedSecretStore {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let mut names: Vec<&str> = self.entries.keys().map(String::as_str).collect();
    names.sort_unstable();
    let mut map = f.debug_map();
    for name in names {
      if let Some(entry) = self.entries.get(name) {
        map.entry(&name, entry);
      }
    }
    map.finish()
  }
}

impl ScopedSecretStore {
  /// Create an empty store.
  #[must_use]
  pub fn new() -> Self {
    Self::default()
  }

  /// Register a secret and the origin patterns permitted to receive it.
  ///
  /// Empty secret values are ignored so an unset environment variable cannot
  /// register an empty string in the store or redactor.
  pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>, origins: Vec<String>) {
    let name = name.into();
    let value = value.into();
    if name.is_empty() || value.is_empty() {
      return;
    }
    self.entries.insert(name, ScopedSecretEntry { value, origins });
  }

  /// Whether the store holds no secrets.
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }

  /// Number of configured secrets in the store.
  #[must_use]
  pub fn len(&self) -> usize {
    self.entries.len()
  }

  /// Whether a secret with `name` is present.
  #[must_use]
  pub fn contains(&self, name: &str) -> bool {
    self.entries.contains_key(name)
  }

  /// List configured secret names and their allowed origin patterns, sorted by
  /// name. Never returns secret values.
  #[must_use]
  pub fn list(&self) -> Vec<ScopedSecretMetadata> {
    let mut out: Vec<ScopedSecretMetadata> = self
      .entries
      .iter()
      .map(|(name, entry)| ScopedSecretMetadata {
        name: name.clone(),
        origins: entry.origins.clone(),
      })
      .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
  }

  /// Build a [`Secrets`] redactor covering every secret held in this store.
  #[must_use]
  pub fn to_redactor(&self) -> Secrets {
    Secrets::new(
      self
        .entries
        .iter()
        .map(|(name, entry)| (name.clone(), entry.value.clone())),
    )
  }

  /// Validate that `secret_name` exists and is permitted on both `page_url`
  /// and `frame_url` (and that `frame_url` is same-origin with `page_url`).
  ///
  /// # Errors
  ///
  /// Returns [`SecretFillError`] if the secret is missing, has no origins,
  /// either URL has an opaque/invalid origin, `frame_url` is cross-origin
  /// relative to `page_url`, or the origin is not in the secret's allowlist.
  pub fn verify_target_origins(
    &self,
    secret_name: &str,
    page_url: &str,
    frame_url: &str,
  ) -> Result<(), SecretFillError> {
    let entry = self.entry_for_origin(secret_name, page_url)?;
    let page_origin = parse_origin(page_url).ok_or_else(|| SecretFillError::InvalidOrigin {
      name: secret_name.to_owned(),
      url: page_url.to_owned(),
    })?;
    let frame_origin = parse_origin(frame_url).ok_or_else(|| SecretFillError::InvalidOrigin {
      name: secret_name.to_owned(),
      url: frame_url.to_owned(),
    })?;

    if frame_origin != page_origin {
      return Err(SecretFillError::CrossOriginFrame {
        name: secret_name.to_owned(),
        page_origin: page_origin.format_origin(),
        frame_origin: frame_origin.format_origin(),
      });
    }

    if !entry.origins.iter().any(|pat| origin_matches(&frame_origin, pat)) {
      return Err(SecretFillError::OriginDenied {
        name: secret_name.to_owned(),
        actual_origin: frame_origin.format_origin(),
      });
    }

    Ok(())
  }

  /// Validate that `secret_name` is permitted on `url` alone.
  ///
  /// # Errors
  ///
  /// Returns [`SecretFillError`] when missing, unconfigured, invalid, or denied.
  pub fn check_origin(&self, secret_name: &str, url: &str) -> Result<(), SecretFillError> {
    self.entry_for_origin(secret_name, url).map(|_| ())
  }

  fn entry_for_origin(&self, secret_name: &str, url: &str) -> Result<&ScopedSecretEntry, SecretFillError> {
    let entry = self
      .entries
      .get(secret_name)
      .ok_or_else(|| SecretFillError::SecretNotFound {
        name: secret_name.to_owned(),
      })?;
    if entry.origins.is_empty() {
      return Err(SecretFillError::NoOriginsConfigured {
        name: secret_name.to_owned(),
      });
    }
    let origin = parse_origin(url).ok_or_else(|| SecretFillError::InvalidOrigin {
      name: secret_name.to_owned(),
      url: url.to_owned(),
    })?;
    if !entry.origins.iter().any(|pat| origin_matches(&origin, pat)) {
      return Err(SecretFillError::OriginDenied {
        name: secret_name.to_owned(),
        actual_origin: origin.format_origin(),
      });
    }
    Ok(entry)
  }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ElementFrameProbe {
  connected: bool,
  is_frame_element: bool,
  is_top: bool,
  frame_url: String,
}

/// Blindly inject the secret named `secret_name` from `store` into the element
/// matching `selector` on `page`.
///
/// Enforces three guards before touching the element:
/// 1. `page.url()` must match one of the secret's allowed origin patterns.
/// 2. The resolved element must live in a same-origin frame whose URL also
///    matches the secret's allowed origin patterns (blocking cross-origin
///    iframe exfiltration).
/// 3. The plaintext value is never returned to the caller and any error
///    surfaced by the browser backend is redacted via `store.to_redactor()`.
///
/// # Errors
///
/// Returns [`SecretFillError`] if the secret is missing, the origin or frame
/// check fails, or filling the element fails.
pub async fn fill_secret(
  page: &Arc<Page>,
  selector: &str,
  secret_name: &str,
  store: &ScopedSecretStore,
) -> Result<(), SecretFillError> {
  // (a) Verify top-level page origin before touching any DOM element.
  let page_url = page.url();
  let entry = store.entry_for_origin(secret_name, &page_url)?;
  let redactor = store.to_redactor();

  // Resolve the target element so we can inspect its owning document/frame.
  let element = page
    .locator(selector)
    .element_handle()
    .await
    .map_err(|e| SecretFillError::FillFailed {
      name: secret_name.to_owned(),
      message: redactor.redact(&e.to_string()).into_owned(),
    })?;

  let result = async {
    // (b) Inspect the element's owning document URL and top-window identity.
    let probe_val = element
      .as_js_handle()
      .evaluate(
        "el => { \
          const doc = el && el.ownerDocument; \
          const win = doc && doc.defaultView; \
          const tag = (el && el.tagName || '').toUpperCase(); \
          let isTop = false; \
          if (win) { try { isTop = (win === win.top); } catch (_) { isTop = false; } } \
          const frameUrl = (doc && ((doc.location && doc.location.href) || doc.URL)) || ''; \
          return { \
            connected: !!(el && el.isConnected && doc && win), \
            isFrameElement: tag === 'IFRAME' || tag === 'FRAME', \
            isTop, \
            frameUrl \
          }; \
        }",
        SerializedArgument::default(),
        Some(true),
      )
      .await
      .map_err(|e| SecretFillError::FillFailed {
        name: secret_name.to_owned(),
        message: redactor.redact(&e.to_string()).into_owned(),
      })?;

    let probe: ElementFrameProbe = result_to_serde(&probe_val).map_err(|e| SecretFillError::FillFailed {
      name: secret_name.to_owned(),
      message: redactor.redact(&e.to_string()).into_owned(),
    })?;

    if !probe.connected {
      return Err(SecretFillError::FillFailed {
        name: secret_name.to_owned(),
        message: "target element is not connected to a live document".to_owned(),
      });
    }
    if probe.is_frame_element {
      return Err(SecretFillError::FillFailed {
        name: secret_name.to_owned(),
        message: "cannot fill a secret directly into an <iframe>/<frame> element".to_owned(),
      });
    }

    // Re-read page.url() after resolving the element to shrink navigation races.
    let current_page_url = page.url();
    store.verify_target_origins(secret_name, &current_page_url, &probe.frame_url)?;

    if let Ok(Some(owner_frame)) = element.owner_frame().await {
      let owner_url = owner_frame.url();
      if !owner_url.is_empty() {
        store.verify_target_origins(secret_name, &current_page_url, &owner_url)?;
      }
    }

    // (c) Fill the validated element without returning plaintext.
    let fill_res = if probe.is_top {
      element.fill(&entry.value).await
    } else {
      page.locator(selector).fill(&entry.value).await
    };
    fill_res.map_err(|e| SecretFillError::FillFailed {
      name: secret_name.to_owned(),
      message: redactor.redact(&e.to_string()).into_owned(),
    })
  }
  .await;

  let _ = element.dispose().await;
  result
}

/// Parsed RFC 6454 tuple origin (`scheme`, normalized `host`, effective `port`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedOrigin {
  scheme: String,
  host: String,
  port: u16,
}

impl ParsedOrigin {
  fn format_origin(&self) -> String {
    let default_port = default_port(&self.scheme);
    let host = if self.host.contains(':') {
      format!("[{}]", self.host)
    } else {
      self.host.clone()
    };
    if Some(self.port) == default_port {
      format!("{}://{host}", self.scheme)
    } else {
      format!("{}://{host}:{}", self.scheme, self.port)
    }
  }
}

fn default_port(scheme: &str) -> Option<u16> {
  match scheme {
    "http" => Some(80),
    "https" => Some(443),
    _ => None,
  }
}

fn normalize_host(host: &str) -> String {
  let trimmed = host.trim();
  let unbracketed = trimmed
    .strip_prefix('[')
    .and_then(|s| s.strip_suffix(']'))
    .unwrap_or(trimmed);
  unbracketed.trim_end_matches('.').to_ascii_lowercase()
}

fn parse_origin(raw_url: &str) -> Option<ParsedOrigin> {
  let parsed = Url::parse(raw_url.trim()).ok()?;
  let scheme = parsed.scheme().to_ascii_lowercase();
  if scheme != "http" && scheme != "https" {
    return None;
  }
  let host = normalize_host(parsed.host_str()?);
  if host.is_empty() {
    return None;
  }
  let port = parsed.port_or_known_default()?;
  Some(ParsedOrigin { scheme, host, port })
}

/// Returns `true` when `url` has an HTTP(S) tuple origin matching `pattern`
/// (e.g. `https://app.example.com`, `https://*.example.com`,
/// `https://app.example.com:8443`).
#[must_use]
pub fn origin_matches_pattern(url: &str, pattern: &str) -> bool {
  let Some(origin) = parse_origin(url) else {
    return false;
  };
  origin_matches(&origin, pattern)
}

fn origin_matches(origin: &ParsedOrigin, raw_pattern: &str) -> bool {
  let pattern = raw_pattern.trim();
  let Some((pat_scheme_raw, rest)) = pattern.split_once("://") else {
    return false;
  };
  let pat_scheme = pat_scheme_raw.to_ascii_lowercase();
  if pat_scheme != "http" && pat_scheme != "https" {
    return false;
  }
  if origin.scheme != pat_scheme {
    return false;
  }

  // Allow at most an optional trailing slash; reject path/query/fragment rules
  // so origin patterns stay strictly RFC 6454 origin-scoped.
  let authority = rest.strip_suffix('/').unwrap_or(rest);
  if authority.is_empty()
    || authority.contains('/')
    || authority.contains('?')
    || authority.contains('#')
    || authority.contains('@')
  {
    return false;
  }

  let Some((pat_host, explicit_port)) = split_pattern_authority(authority) else {
    return false;
  };
  let Some(pat_port) = explicit_port.or_else(|| default_port(&pat_scheme)) else {
    return false;
  };
  if origin.port != pat_port {
    return false;
  }

  if let Some(suffix) = pat_host.strip_prefix("*.") {
    if suffix.is_empty() || suffix.contains('*') {
      return false;
    }
    return origin.host.len() > suffix.len() + 1
      && origin.host.ends_with(suffix)
      && origin
        .host
        .strip_suffix(suffix)
        .is_some_and(|prefix| prefix.ends_with('.'));
  }

  origin.host == pat_host
}

fn split_pattern_authority(authority: &str) -> Option<(String, Option<u16>)> {
  if let Some(after_open) = authority.strip_prefix('[') {
    let (ipv6, tail) = after_open.split_once(']')?;
    let host = normalize_host(ipv6);
    if host.is_empty() {
      return None;
    }
    if tail.is_empty() {
      return Some((host, None));
    }
    let port = tail.strip_prefix(':')?.parse::<u16>().ok()?;
    return Some((host, Some(port)));
  }

  if let Some((host_part, port_part)) = authority.rsplit_once(':')
    && !host_part.contains(':')
  {
    let host = normalize_host(host_part);
    if host.is_empty() {
      return None;
    }
    let port = port_part.parse::<u16>().ok()?;
    return Some((host, Some(port)));
  }

  let host = normalize_host(authority);
  if host.is_empty() {
    return None;
  }
  Some((host, None))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn origin_matching_enforces_scheme_host_wildcard_and_port() {
    assert!(origin_matches_pattern(
      "https://app.example.com/login?next=/home",
      "https://app.example.com"
    ));
    assert!(origin_matches_pattern(
      "https://app.example.com:443/login",
      "https://app.example.com"
    ));
    assert!(origin_matches_pattern(
      "https://APP.EXAMPLE.COM./login",
      "https://app.example.com/"
    ));
    assert!(origin_matches_pattern(
      "https://sub.example.com/auth",
      "https://*.example.com"
    ));
    assert!(origin_matches_pattern(
      "https://a.b.example.com/auth",
      "https://*.example.com"
    ));
    assert!(origin_matches_pattern(
      "https://app.example.com:8443/auth",
      "https://app.example.com:8443"
    ));
    assert!(origin_matches_pattern(
      "http://localhost:3000/login",
      "http://localhost:3000"
    ));

    // Scheme mismatch (`http` must not match `https` pattern).
    assert!(!origin_matches_pattern(
      "http://app.example.com/login",
      "https://app.example.com"
    ));
    // Port mismatch.
    assert!(!origin_matches_pattern(
      "https://app.example.com:8443/login",
      "https://app.example.com"
    ));
    // Apex does not match subdomain wildcard; lookalike suffix does not match.
    assert!(!origin_matches_pattern(
      "https://example.com/login",
      "https://*.example.com"
    ));
    assert!(!origin_matches_pattern(
      "https://evil-example.com/login",
      "https://*.example.com"
    ));
    // Opaque / non-HTTP(S) URLs are always rejected.
    assert!(!origin_matches_pattern("about:blank", "https://example.com"));
    assert!(!origin_matches_pattern("data:text/html,<input>", "https://example.com"));
    assert!(!origin_matches_pattern("javascript:alert(1)", "https://example.com"));
    assert!(!origin_matches_pattern("file:///etc/passwd", "https://example.com"));
  }

  #[test]
  fn store_debug_never_leaks_plaintext_and_list_returns_metadata_only() {
    let mut store = ScopedSecretStore::new();
    store.insert(
      "API_TOKEN",
      "super-secret-plaintext-value-999",
      vec!["https://app.example.com".to_owned()],
    );
    store.insert(
      "APP_PASSWORD",
      "hunter2-ultra-secret",
      vec!["https://*.example.com".to_owned()],
    );

    let debug_out = format!("{store:?}");
    let pretty_debug = format!("{store:#?}");
    assert!(!debug_out.contains("super-secret-plaintext-value-999"), "{debug_out}");
    assert!(!debug_out.contains("hunter2-ultra-secret"), "{debug_out}");
    assert!(
      !pretty_debug.contains("super-secret-plaintext-value-999"),
      "{pretty_debug}"
    );
    assert!(debug_out.contains("[REDACTED]"), "{debug_out}");

    let listed = store.list();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].name, "API_TOKEN");
    assert_eq!(listed[0].origins, vec!["https://app.example.com"]);
    assert_eq!(listed[1].name, "APP_PASSWORD");
    assert_eq!(listed[1].origins, vec!["https://*.example.com"]);

    // Redactor built from store redacts every secret value.
    let redactor = store.to_redactor();
    assert_eq!(
      redactor.redact("leaked super-secret-plaintext-value-999 and hunter2-ultra-secret"),
      "leaked <secret>API_TOKEN</secret> and <secret>APP_PASSWORD</secret>"
    );
  }

  #[test]
  fn verify_target_origins_rejects_cross_origin_iframe_and_denied_origins() {
    let mut store = ScopedSecretStore::new();
    store.insert(
      "APP_PASSWORD",
      "s3cr3t-value",
      vec![
        "https://login.example.com".to_owned(),
        "https://*.example.com".to_owned(),
      ],
    );

    // Same-origin main frame or same-origin iframe is allowed.
    assert!(
      store
        .verify_target_origins(
          "APP_PASSWORD",
          "https://login.example.com/auth",
          "https://login.example.com/iframe"
        )
        .is_ok()
    );

    // Cross-origin iframe is rejected even when the iframe's origin ALSO matches the wildcard!
    let cross_err = store
      .verify_target_origins(
        "APP_PASSWORD",
        "https://login.example.com/auth",
        "https://other.example.com/embed",
      )
      .expect_err("cross-origin iframe must be rejected");
    assert!(
      matches!(cross_err, SecretFillError::CrossOriginFrame { .. }),
      "{cross_err}"
    );
    assert!(!cross_err.to_string().contains("s3cr3t-value"));

    // Untrusted page origin is rejected.
    let denied_err = store
      .verify_target_origins("APP_PASSWORD", "https://evil.org/phish", "https://evil.org/phish")
      .expect_err("untrusted origin must be rejected");
    assert!(
      matches!(denied_err, SecretFillError::OriginDenied { .. }),
      "{denied_err}"
    );

    // Unknown secret returns SecretNotFound.
    let missing_err = store
      .verify_target_origins("UNKNOWN", "https://login.example.com", "https://login.example.com")
      .expect_err("unknown secret must fail");
    assert!(matches!(missing_err, SecretFillError::SecretNotFound { .. }));
  }
}
