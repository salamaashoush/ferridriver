//! Origin-scoped native blind secret injection (`fill_secret`).
//!
//! Secrets live host-side in [`ScopedSecretStore`] alongside an explicit list
//! of allowed RFC 6454 origin patterns (for example `https://app.example.com`
//! or `https://*.example.com`). Callers reference secrets by name only; the
//! plaintext value is never returned across the API boundary, never rendered
//! in [`std::fmt::Debug`] output, and always registered with [`Secrets`] for
//! output redaction.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use arc_swap::ArcSwap;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::Page;
use crate::error::FerriError;
use crate::frame::Frame;
use crate::protocol::{SerializedArgument, result_to_serde};
use crate::response::Secrets;
use crate::route::{ContinueOverrides, RegisteredRoute, RouteHandler};
use crate::url_matcher::UrlMatcher;

/// Maximum number of ephemeral redactions (such as generated TOTP/OTP codes)
/// retained per [`ScopedSecretStore`] before evicting the oldest entries.
pub const MAX_EPHEMERAL_REDACTIONS: usize = 256;

/// Request context supplied to an [`OtpProvider`] at the driver boundary when
/// fetching a one-time passcode (SMS, email, hardware token, or external MFA)
/// without exposing the code to an LLM or page script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtpRequest {
  /// Logical OTP identifier / channel / account name.
  pub name: String,
  /// Verified RFC 6454 origin of the target page/frame (e.g. `https://app.example.com`).
  pub origin: String,
  /// Full URL of the target page when the OTP was requested.
  pub url: String,
}

/// Boxed future returned by [`OtpProvider::fetch_otp`].
pub type OtpFuture<'a> = Pin<Box<dyn Future<Output = std::result::Result<String, String>> + Send + 'a>>;

/// Driver-boundary provider that retrieves a fresh one-time passcode (e.g.
/// from an email inbox, SMS gateway, or external authenticator) and returns it
/// directly into [`fill_otp`] without crossing the LLM or JS boundary.
///
/// The returned code is automatically registered in [`ScopedSecretStore`]'s
/// ephemeral output redactor and injected via the atomic untraced secret fill
/// path.
pub trait OtpProvider: Send + Sync + fmt::Debug {
  /// Fetch a fresh one-time passcode for `request`.
  fn fetch_otp(&self, request: OtpRequest) -> OtpFuture<'_>;
}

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

/// Origin-scoped network credential header binding injected strictly at the
/// `BrowserContext` egress route boundary ([`crate::route::RouteScope::InternalEgress`]).
///
/// Never visible to page JavaScript, `QuickJS` scripts, or user route handlers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SecretHeaderBinding {
  /// Allowed RFC 6454 origin patterns (e.g. `"https://api.example.com"`,
  /// `"https://*.example.com"`). Empty matches nothing (fail-closed).
  pub origins: Vec<String>,
  /// Optional URL path prefix (e.g. `"/api/v1"`). When `Some`, request path
  /// must match on a path-segment boundary.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub path_prefix: Option<String>,
  /// Optional HTTP method allowlist (case-insensitive, e.g. `["GET", "POST"]`).
  /// Empty allows all methods.
  #[serde(default)]
  pub methods: Vec<String>,
  /// HTTP header name to inject (e.g. `"Authorization"`, `"X-API-Key"`).
  pub header_name: String,
  /// Optional literal prefix prepended to the secret value (e.g. `"Bearer "`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub prefix: Option<String>,
  /// Name of the secret inside [`ScopedSecretStore`] whose plaintext value is
  /// injected into [`Self::header_name`].
  pub secret_name: String,
}

impl SecretHeaderBinding {
  /// Returns `true` when `url` and `method` satisfy this binding's origin,
  /// optional path-prefix, and optional HTTP method rules.
  #[must_use]
  pub fn matches(&self, url: &str, method: &str) -> bool {
    let header = self.header_name.trim();
    if header.is_empty() || header.contains(['\r', '\n', '\0']) {
      return false;
    }
    if self.origins.is_empty() {
      return false;
    }
    let Some(origin) = parse_origin(url) else {
      return false;
    };
    if !self.origins.iter().any(|pat| origin_matches(&origin, pat)) {
      return false;
    }
    if !self.methods.is_empty() && !self.methods.iter().any(|m| m.eq_ignore_ascii_case(method.trim())) {
      return false;
    }
    if let Some(prefix) = self.path_prefix.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
      let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
      };
      let req_path = if parsed.path().is_empty() { "/" } else { parsed.path() };
      if !path_matches_prefix(req_path, prefix) {
        return false;
      }
    }
    true
  }
}

fn path_matches_prefix(req_path: &str, prefix: &str) -> bool {
  if prefix == "/" {
    return true;
  }
  if prefix.ends_with('/') {
    return req_path.starts_with(prefix);
  }
  req_path == prefix || req_path.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('/'))
}

#[derive(Clone)]
struct ScopedOtpProviderEntry {
  provider: Arc<dyn OtpProvider>,
  origins: Vec<String>,
}

impl fmt::Debug for ScopedOtpProviderEntry {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("ScopedOtpProviderEntry")
      .field("provider", &self.provider)
      .field("origins", &self.origins)
      .finish()
  }
}

/// What a header reads as that holds a secret.
pub(crate) const REDACTED: &str = "[REDACTED]";

/// Host-side store mapping secret names to their plaintext values, allowed
/// origin patterns, network header bindings, driver-boundary OTP providers,
/// and dynamically generated ephemeral redactions (such as TOTP/OTP codes).
///
/// [`fmt::Debug`] is implemented manually to redact every secret value.
pub struct ScopedSecretStore {
  entries: FxHashMap<String, ScopedSecretEntry>,
  otp_providers: FxHashMap<String, ScopedOtpProviderEntry>,
  header_bindings: Vec<SecretHeaderBinding>,
  /// Dynamic secrets generated during a session (e.g. TOTP/OTP codes from
  /// [`fill_totp`] / [`fill_otp`]), immediately reflected in [`Self::redact`] /
  /// [`Self::redact_json`] / [`Self::to_redactor`]. Bounded to
  /// [`MAX_EPHEMERAL_REDACTIONS`] entries (oldest evicted first).
  ephemeral_redactions: Arc<RwLock<VecDeque<(String, String)>>>,
  /// Wait-free cached redactor combining static `entries` and
  /// `ephemeral_redactions`.
  live_redactor: Arc<ArcSwap<Secrets>>,
}

impl Default for ScopedSecretStore {
  fn default() -> Self {
    Self {
      entries: FxHashMap::default(),
      otp_providers: FxHashMap::default(),
      header_bindings: Vec::new(),
      ephemeral_redactions: Arc::new(RwLock::new(VecDeque::new())),
      live_redactor: Arc::new(ArcSwap::from_pointee(Secrets::default())),
    }
  }
}

impl Clone for ScopedSecretStore {
  fn clone(&self) -> Self {
    let ephemeral = self
      .ephemeral_redactions
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone();
    let store = Self {
      entries: self.entries.clone(),
      otp_providers: self.otp_providers.clone(),
      header_bindings: self.header_bindings.clone(),
      ephemeral_redactions: Arc::new(RwLock::new(ephemeral)),
      live_redactor: Arc::new(ArcSwap::from_pointee(Secrets::default())),
    };
    store.rebuild_redactor();
    store
  }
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

  fn rebuild_redactor(&self) {
    let ephemeral = self
      .ephemeral_redactions
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let pairs = self
      .entries
      .iter()
      .map(|(name, entry)| (name.clone(), entry.value.clone()))
      .chain(ephemeral.iter().cloned());
    self.live_redactor.store(Arc::new(Secrets::new(pairs)));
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
    self.rebuild_redactor();
  }

  /// Register a driver-boundary [`OtpProvider`] scoped to `origins`.
  pub fn insert_otp_provider(&mut self, name: impl Into<String>, provider: Arc<dyn OtpProvider>, origins: Vec<String>) {
    let name = name.into();
    if name.is_empty() {
      return;
    }
    self
      .otp_providers
      .insert(name, ScopedOtpProviderEntry { provider, origins });
  }

  /// Register an origin/path/method-scoped network credential header binding.
  pub fn add_header_binding(&mut self, binding: SecretHeaderBinding) {
    self.header_bindings.push(binding);
  }

  /// Configured network credential header bindings.
  #[must_use]
  pub fn header_bindings(&self) -> &[SecretHeaderBinding] {
    &self.header_bindings
  }

  /// Returns `true` when `header_name` matches any configured
  /// [`SecretHeaderBinding`] (case-insensitive).
  #[must_use]
  pub fn is_bound_header_name(&self, header_name: &str) -> bool {
    let target = header_name.trim();
    if target.is_empty() {
      return false;
    }
    self.header_bindings.iter().any(|b| {
      let bound = b.header_name.trim();
      !bound.is_empty() && bound.eq_ignore_ascii_case(target)
    })
  }

  /// Scrub any bound secret header or value containing an active secret in
  /// `headers` in place to `"[REDACTED]"`.
  pub fn scrub_headers(&self, headers: &mut crate::network::Headers) {
    for (name, value) in headers.iter_mut() {
      if self.is_bound_header_name(name) || matches!(self.redact(value), Cow::Owned(_)) {
        REDACTED.clone_into(value);
      }
    }
  }

  /// [`Self::scrub_headers`] for headers as pairs.
  pub(crate) fn scrub_pairs(&self, headers: &mut [(String, String)]) {
    for (name, value) in headers {
      if self.is_bound_header_name(name) || matches!(self.redact(value), Cow::Owned(_)) {
        REDACTED.clone_into(value);
      }
    }
  }

  /// Scrub any bound secret header or value containing an active secret in raw
  /// header entries in place to `"[REDACTED]"`.
  pub fn scrub_header_entries(&self, entries: &mut [crate::network::HeaderEntry]) {
    for entry in entries {
      if self.is_bound_header_name(&entry.name) || matches!(self.redact(&entry.value), Cow::Owned(_)) {
        REDACTED.clone_into(&mut entry.value);
      }
    }
  }

  /// Record a dynamically generated secret (such as a live 6-digit TOTP or OTP
  /// code) into this store's output redactor so it can never leak into logs,
  /// tool outputs, or script return values.
  ///
  /// Bounded to [`MAX_EPHEMERAL_REDACTIONS`] entries; oldest entries are
  /// evicted first when the cap is reached.
  pub fn register_ephemeral_redaction(&self, name: impl Into<String>, value: impl Into<String>) {
    let name = name.into();
    let value = value.into();
    if name.is_empty() || value.is_empty() {
      return;
    }
    {
      let mut guard = self
        .ephemeral_redactions
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      if !guard.iter().any(|(_, existing)| existing == &value) {
        while guard.len() >= MAX_EPHEMERAL_REDACTIONS {
          guard.pop_front();
        }
        guard.push_back((name, value));
      }
    }
    self.rebuild_redactor();
  }

  /// Current number of retained ephemeral redactions (capped at [`MAX_EPHEMERAL_REDACTIONS`]).
  #[must_use]
  pub fn ephemeral_redaction_count(&self) -> usize {
    self
      .ephemeral_redactions
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .len()
  }

  /// Redact all static and ephemeral secret values from `text`.
  #[must_use]
  pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
    let redactor = self.live_redactor.load();
    if redactor.is_empty() {
      return Cow::Borrowed(text);
    }
    match redactor.redact(text) {
      Cow::Borrowed(_) => Cow::Borrowed(text),
      Cow::Owned(redacted) => Cow::Owned(redacted),
    }
  }

  /// Redact all static and ephemeral secret values in a JSON document.
  pub fn redact_json(&self, value: &mut serde_json::Value) {
    let redactor = self.live_redactor.load();
    if !redactor.is_empty() {
      redactor.redact_json(value);
    }
  }

  /// Resolve the blind credential `(header_name, header_value)` pairs that
  /// should be injected for an outbound request to `(url, method)`.
  ///
  /// Both the binding's origin allowlist AND the referenced secret's own
  /// origin allowlist must permit `url` (fail-closed).
  #[must_use]
  pub fn headers_for_request(&self, url: &str, method: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for binding in &self.header_bindings {
      if !binding.matches(url, method) {
        continue;
      }
      let Ok(entry) = self.entry_for_origin(&binding.secret_name, url) else {
        continue;
      };
      let value = match binding.prefix.as_deref() {
        Some(prefix) => format!("{prefix}{}", entry.value),
        None => entry.value.clone(),
      };
      out.push((binding.header_name.trim().to_owned(), value));
    }
    out
  }

  /// Whether the store holds no static secrets.
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }

  /// Whether the store currently has any active redactions (static or ephemeral).
  #[must_use]
  pub fn has_redactions(&self) -> bool {
    !self.live_redactor.load().is_empty()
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

  /// Build a [`Secrets`] redactor snapshot covering every static and ephemeral
  /// secret currently held in this store.
  #[must_use]
  pub fn to_redactor(&self) -> Secrets {
    (**self.live_redactor.load()).clone()
  }

  /// Convenience method delegating to [`fill_secret`].
  ///
  /// # Errors
  ///
  /// Returns [`SecretFillError`] if validation or filling fails.
  pub async fn fill_secret(&self, page: &Page, selector: &str, name: &str) -> Result<(), SecretFillError> {
    fill_secret(page, selector, name, self).await
  }

  /// Convenience method delegating to [`fill_totp`].
  ///
  /// # Errors
  ///
  /// Returns [`SecretFillError`] if TOTP parsing, origin/frame/input validation,
  /// or filling fails.
  pub async fn fill_totp(&self, page: &Page, selector: &str, name: &str) -> Result<(), SecretFillError> {
    fill_totp(page, selector, name, self).await
  }

  /// Convenience method delegating to [`fill_otp`] using a registered
  /// [`OtpProvider`] on this store.
  ///
  /// # Errors
  ///
  /// Returns [`SecretFillError`] if no provider is registered for `name`,
  /// origin/frame/input validation fails, fetching the OTP fails, or filling
  /// fails.
  pub async fn fill_otp(&self, page: &Page, selector: &str, name: &str) -> Result<(), SecretFillError> {
    fill_otp(page, selector, name, self).await
  }

  /// Convenience method delegating to [`fill_otp_with_provider`].
  ///
  /// # Errors
  ///
  /// Returns [`SecretFillError`] if origin/frame/input validation fails,
  /// fetching the OTP fails, or filling fails.
  pub async fn fill_otp_with(
    &self,
    page: &Page,
    selector: &str,
    name: &str,
    provider: &dyn OtpProvider,
  ) -> Result<(), SecretFillError> {
    fill_otp_with_provider(page, selector, name, provider, self).await
  }

  /// Fetch an OTP code from a registered [`OtpProvider`] after validating `url`
  /// against the provider's configured origin allowlist, and auto-register the
  /// returned code in this store's ephemeral output redactor.
  pub(crate) async fn fetch_registered_otp_for_origin(
    &self,
    otp_name: &str,
    url: &str,
  ) -> Result<(String, Vec<String>), SecretFillError> {
    let entry = self
      .otp_providers
      .get(otp_name)
      .ok_or_else(|| SecretFillError::SecretNotFound {
        name: otp_name.to_owned(),
      })?;
    let origin = validate_origins(otp_name, url, &entry.origins)?;
    let code = self
      .invoke_otp_provider(otp_name, entry.provider.as_ref(), &origin, url)
      .await?;
    Ok((code, entry.origins.clone()))
  }

  /// Fetch an OTP code from an explicit `provider` after validating `url`
  /// against the origin allowlist configured on `otp_name` (either an OTP
  /// provider entry or a secret entry in this store), and auto-register the
  /// returned code in this store's ephemeral output redactor.
  pub(crate) async fn fetch_otp_with_provider_for_origin(
    &self,
    otp_name: &str,
    provider: &dyn OtpProvider,
    url: &str,
  ) -> Result<(String, Vec<String>), SecretFillError> {
    let origins = self
      .origins_for_name(otp_name)
      .ok_or_else(|| SecretFillError::SecretNotFound {
        name: otp_name.to_owned(),
      })?;
    let origin = validate_origins(otp_name, url, origins)?;
    let code = self.invoke_otp_provider(otp_name, provider, &origin, url).await?;
    Ok((code, origins.to_vec()))
  }

  async fn invoke_otp_provider(
    &self,
    otp_name: &str,
    provider: &dyn OtpProvider,
    origin: &ParsedOrigin,
    url: &str,
  ) -> Result<String, SecretFillError> {
    let raw = provider
      .fetch_otp(OtpRequest {
        name: otp_name.to_owned(),
        origin: origin.format_origin(),
        url: url.to_owned(),
      })
      .await
      .map_err(|e| SecretFillError::FillFailed {
        name: otp_name.to_owned(),
        message: format!("OTP provider failed: {}", self.redact(&e)),
      })?;
    let code = raw.trim().to_owned();
    if code.is_empty() {
      return Err(SecretFillError::FillFailed {
        name: otp_name.to_owned(),
        message: "OTP provider returned an empty code".to_owned(),
      });
    }
    self.register_ephemeral_redaction(format!("{otp_name}_OTP"), code.clone());
    Ok(code)
  }

  fn origins_for_name(&self, name: &str) -> Option<&[String]> {
    if let Some(entry) = self.otp_providers.get(name) {
      return Some(entry.origins.as_slice());
    }
    self.entries.get(name).map(|e| e.origins.as_slice())
  }

  /// Generate the current RFC 6238 TOTP code for `secret_name` (validated
  /// against `url`) and auto-register the generated code in this store's
  /// output redactor.
  ///
  /// Kept crate-internal so plaintext codes never cross public API boundaries.
  pub(crate) fn generate_totp_for_origin(&self, secret_name: &str, url: &str) -> Result<String, SecretFillError> {
    let entry = self.entry_for_origin(secret_name, url)?;
    let totp = crate::totp::Totp::parse(&entry.value).map_err(|e| SecretFillError::FillFailed {
      name: secret_name.to_owned(),
      message: format!("invalid TOTP secret: {}", self.redact(&e.to_string())),
    })?;
    let code = totp.code().map_err(|e| SecretFillError::FillFailed {
      name: secret_name.to_owned(),
      message: format!("failed to generate TOTP code: {}", self.redact(&e.to_string())),
    })?;
    self.register_ephemeral_redaction(format!("{secret_name}_TOTP"), code.clone());
    Ok(code)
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
    verify_target_origins_against_allowlist(secret_name, page_url, frame_url, &entry.origins)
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
    let _ = validate_origins(secret_name, url, &entry.origins)?;
    Ok(entry)
  }
}

fn validate_origins(name: &str, url: &str, origins: &[String]) -> Result<ParsedOrigin, SecretFillError> {
  if origins.is_empty() {
    return Err(SecretFillError::NoOriginsConfigured { name: name.to_owned() });
  }
  let origin = parse_origin(url).ok_or_else(|| SecretFillError::InvalidOrigin {
    name: name.to_owned(),
    url: url.to_owned(),
  })?;
  if !origins.iter().any(|pat| origin_matches(&origin, pat)) {
    return Err(SecretFillError::OriginDenied {
      name: name.to_owned(),
      actual_origin: origin.format_origin(),
    });
  }
  Ok(origin)
}

fn verify_target_origins_against_allowlist(
  secret_name: &str,
  page_url: &str,
  frame_url: &str,
  origins: &[String],
) -> Result<(), SecretFillError> {
  let page_origin = validate_origins(secret_name, page_url, origins)?;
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

  if !origins.iter().any(|pat| origin_matches(&frame_origin, pat)) {
    return Err(SecretFillError::OriginDenied {
      name: secret_name.to_owned(),
      actual_origin: frame_origin.format_origin(),
    });
  }

  Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ElementFrameProbe {
  connected: bool,
  #[serde(default)]
  is_frame_element: bool,
  frame_url: String,
  #[serde(default)]
  tag: String,
  #[serde(default)]
  input_type: String,
  #[serde(default)]
  is_content_editable: bool,
}

/// Returns `true` when the probed DOM element is a valid text/credential input
/// target (`<input>` with a text-like type, `<textarea>`, or contenteditable).
fn is_fillable_secret_target(tag: &str, input_type: &str, is_content_editable: bool) -> bool {
  if is_content_editable {
    return true;
  }
  match tag.to_ascii_uppercase().as_str() {
    "TEXTAREA" => true,
    "INPUT" => matches!(
      input_type.trim().to_ascii_lowercase().as_str(),
      "" | "text" | "password" | "email" | "tel" | "number" | "search" | "url" | "one-time-code"
    ),
    _ => false,
  }
}

/// Build an internal egress route ([`crate::route::RouteScope::InternalEgress`])
/// that injects origin/path/method-scoped secret headers from `store` at the
/// `BrowserContext` network boundary — invisible to page JS, `QuickJS` scripts,
/// and user route handlers.
///
/// Strips any bound secret header already present on `req.headers` when that
/// header is NOT actively authorized for the current `(req.url, req.method)` so
/// 3xx redirects cannot leak previously injected credentials cross-origin.
///
/// Returns `None` when `store` has no configured [`SecretHeaderBinding`]s.
#[must_use]
pub fn build_secret_headers_route(store: Arc<ScopedSecretStore>) -> Option<RegisteredRoute> {
  if store.header_bindings().is_empty() {
    return None;
  }
  let bound_header_names: Arc<Vec<String>> = Arc::new(
    store
      .header_bindings()
      .iter()
      .map(|b| b.header_name.trim().to_owned())
      .filter(|n| !n.is_empty())
      .collect(),
  );
  let handler: RouteHandler = Arc::new(move |route| {
    let req = route.intercepted();
    let injected = store.headers_for_request(&req.url, &req.method);
    let had_bound_header = req
      .headers
      .iter()
      .any(|(k, _)| bound_header_names.iter().any(|bound| bound.eq_ignore_ascii_case(k)));
    if injected.is_empty() && !had_bound_header {
      route.answer(crate::route::RouteAction::pass());
      return;
    }
    let mut headers: Vec<(String, String)> = req
      .headers
      .iter()
      .filter(|(k, _)| !bound_header_names.iter().any(|bound| bound.eq_ignore_ascii_case(k)))
      .map(|(k, v)| (k.clone(), v.clone()))
      .collect();
    headers.extend(injected);
    route.answer(crate::route::RouteAction::Fallback(ContinueOverrides {
      headers: Some(headers),
      ..Default::default()
    }));
  });
  Some(RegisteredRoute::internal_egress(UrlMatcher::any(), handler))
}

/// Blindly inject the secret named `secret_name` from `store` into the element
/// matching `selector` on `page`.
///
/// Enforces four guards before touching the element:
/// 1. `page.url()` must match one of the secret's allowed origin patterns.
/// 2. The resolved element must be a fillable text/credential input (not an
///    iframe, button, hidden field, or arbitrary container).
/// 3. The resolved element must live in a same-origin frame whose URL also
///    matches the secret's allowed origin patterns (blocking cross-origin
///    iframe exfiltration). `element.owner_frame()` is fail-closed.
/// 4. The plaintext value is injected atomically on the verified handle with
///    no trace span, no [`crate::heal::HealHook`], and no second selector
///    lookup; any error surfaced by the browser backend is redacted via `store`,
///    and `selector` is recorded on `page` for automatic screenshot masking.
///
/// # Errors
///
/// Returns [`SecretFillError`] if the secret is missing, the origin, frame, or
/// input-type check fails, or filling the element fails.
pub async fn fill_secret(
  page: &Page,
  selector: &str,
  secret_name: &str,
  store: &ScopedSecretStore,
) -> Result<(), SecretFillError> {
  fill_secret_in_frame(&page.main_frame(), selector, secret_name, store).await
}

/// Blindly inject the secret named `secret_name` from `store` into the element
/// matching `selector` within `frame`.
///
/// # Errors
///
/// Returns [`SecretFillError`] if validation or atomic filling fails.
pub async fn fill_secret_in_frame(
  frame: &Frame,
  selector: &str,
  secret_name: &str,
  store: &ScopedSecretStore,
) -> Result<(), SecretFillError> {
  let page_url = frame.page().url();
  let entry = store.entry_for_origin(secret_name, &page_url)?;
  fill_verified_value_in_frame(frame, selector, secret_name, &entry.value, &entry.origins, store).await
}

/// Blindly generate an RFC 6238 TOTP code from the base32 seed or
/// `otpauth://totp/...` URI stored under `secret_name` and inject it into
/// `selector` on `page`.
///
/// Enforces the exact same origin, cross-origin-iframe, and input-type guards
/// as [`fill_secret`], auto-registers the generated 6-digit code in `store`'s
/// output redactor, and records `selector` on `page` for automatic screenshot
/// masking.
///
/// # Errors
///
/// Returns [`SecretFillError`] if the secret is missing or invalid TOTP
/// material, the origin/frame/input-type check fails, or filling fails.
pub async fn fill_totp(
  page: &Page,
  selector: &str,
  secret_name: &str,
  store: &ScopedSecretStore,
) -> Result<(), SecretFillError> {
  fill_totp_in_frame(&page.main_frame(), selector, secret_name, store).await
}

/// Blindly generate and inject a TOTP code into `selector` within `frame`.
///
/// # Errors
///
/// Returns [`SecretFillError`] if TOTP generation, origin/frame/input
/// validation, or atomic filling fails.
pub async fn fill_totp_in_frame(
  frame: &Frame,
  selector: &str,
  secret_name: &str,
  store: &ScopedSecretStore,
) -> Result<(), SecretFillError> {
  let page_url = frame.page().url();
  let entry = store.entry_for_origin(secret_name, &page_url)?;
  let code = store.generate_totp_for_origin(secret_name, &page_url)?;
  fill_verified_value_in_frame(frame, selector, secret_name, &code, &entry.origins, store).await
}

/// Blindly fetch a one-time passcode from the [`OtpProvider`] registered under
/// `otp_name` in `store` and inject it into `selector` on `page`.
///
/// # Errors
///
/// Returns [`SecretFillError`] if no provider is registered, origin/frame/input
/// validation fails, the provider fails, or atomic filling fails.
pub async fn fill_otp(
  page: &Page,
  selector: &str,
  otp_name: &str,
  store: &ScopedSecretStore,
) -> Result<(), SecretFillError> {
  fill_otp_in_frame(&page.main_frame(), selector, otp_name, store).await
}

/// Blindly fetch a one-time passcode from the [`OtpProvider`] registered under
/// `otp_name` in `store` and inject it into `selector` within `frame`.
///
/// # Errors
///
/// Returns [`SecretFillError`] if no provider is registered, origin/frame/input
/// validation fails, the provider fails, or atomic filling fails.
pub async fn fill_otp_in_frame(
  frame: &Frame,
  selector: &str,
  otp_name: &str,
  store: &ScopedSecretStore,
) -> Result<(), SecretFillError> {
  let page_url = frame.page().url();
  let (code, origins) = store.fetch_registered_otp_for_origin(otp_name, &page_url).await?;
  fill_verified_value_in_frame(frame, selector, otp_name, &code, &origins, store).await
}

/// Blindly fetch a one-time passcode from an explicit `provider` (origin-scoped
/// via `otp_name`'s allowlist in `store`) and inject it into `selector` on `page`.
///
/// # Errors
///
/// Returns [`SecretFillError`] if origin/frame/input validation fails, the
/// provider fails, or atomic filling fails.
pub async fn fill_otp_with_provider(
  page: &Page,
  selector: &str,
  otp_name: &str,
  provider: &dyn OtpProvider,
  store: &ScopedSecretStore,
) -> Result<(), SecretFillError> {
  fill_otp_with_provider_in_frame(&page.main_frame(), selector, otp_name, provider, store).await
}

/// Blindly fetch a one-time passcode from an explicit `provider` and inject it
/// into `selector` within `frame`.
///
/// # Errors
///
/// Returns [`SecretFillError`] if origin/frame/input validation fails, the
/// provider fails, or atomic filling fails.
pub async fn fill_otp_with_provider_in_frame(
  frame: &Frame,
  selector: &str,
  otp_name: &str,
  provider: &dyn OtpProvider,
  store: &ScopedSecretStore,
) -> Result<(), SecretFillError> {
  let page_url = frame.page().url();
  let (code, origins) = store
    .fetch_otp_with_provider_for_origin(otp_name, provider, &page_url)
    .await?;
  fill_verified_value_in_frame(frame, selector, otp_name, &code, &origins, store).await
}

async fn fill_verified_value_in_frame(
  frame: &Frame,
  selector: &str,
  secret_name: &str,
  plaintext_value: &str,
  allowed_origins: &[String],
  store: &ScopedSecretStore,
) -> Result<(), SecretFillError> {
  let page = frame.page();
  // Resolve the target element once (supporting enter-frame hops as well) so we
  // inspect and atomically mutate the exact same live DOM handle.
  let any_element = frame
    .locator(selector)
    .resolve()
    .await
    .map_err(|e| SecretFillError::FillFailed {
      name: secret_name.to_owned(),
      message: store.redact(&e.to_string()).into_owned(),
    })?;
  let element = crate::element_handle::ElementHandle::from_any_element(page.clone(), any_element)
    .await
    .map_err(|e| SecretFillError::FillFailed {
      name: secret_name.to_owned(),
      message: store.redact(&e.to_string()).into_owned(),
    })?;

  let result = async {
    verify_secret_element_handle(page, &element, secret_name, allowed_origins, store).await?;

    // Record selector for automatic screenshot masking before mutating DOM.
    page.record_secret_filled_selector(selector);

    // Atomic, untraced, non-healing direct handle mutation — never writes
    // plaintext to trace spans, never invokes HealHook, and never re-queries
    // the selector or performs a separate focus round-trip.
    element
      .fill_secret_atomic(plaintext_value)
      .await
      .map_err(|e| SecretFillError::FillFailed {
        name: secret_name.to_owned(),
        message: store.redact(&e.to_string()).into_owned(),
      })
  }
  .await;

  let _ = element.dispose().await;
  result
}

async fn verify_secret_element_handle(
  page: &Page,
  element: &crate::element_handle::ElementHandle,
  secret_name: &str,
  allowed_origins: &[String],
  store: &ScopedSecretStore,
) -> Result<(), SecretFillError> {
  let probe_val = element
    .as_js_handle()
    .evaluate_serialized(
      "el => { \
        const doc = el && el.ownerDocument; \
        const win = doc && doc.defaultView; \
        const tag = (el && el.tagName || '').toUpperCase(); \
        const inputType = tag === 'INPUT' ? ((el.type || 'text') + '').toLowerCase() : ''; \
        const isContentEditable = !!(el && el.isContentEditable); \
        const frameUrl = (doc && ((doc.location && doc.location.href) || doc.URL)) || ''; \
        return { \
          connected: !!(el && el.isConnected && doc && win), \
          isFrameElement: tag === 'IFRAME' || tag === 'FRAME', \
          frameUrl, \
          tag, \
          inputType, \
          isContentEditable \
        }; \
      }",
      SerializedArgument::default(),
      Some(true),
    )
    .await
    .map_err(|e| SecretFillError::FillFailed {
      name: secret_name.to_owned(),
      message: store.redact(&e.to_string()).into_owned(),
    })?;

  let probe: ElementFrameProbe = result_to_serde(&probe_val).map_err(|e| SecretFillError::FillFailed {
    name: secret_name.to_owned(),
    message: store.redact(&e.to_string()).into_owned(),
  })?;

  if !probe.connected {
    return Err(SecretFillError::FillFailed {
      name: secret_name.to_owned(),
      message: "target element is not connected to a live document".to_owned(),
    });
  }
  if probe.is_frame_element || probe.tag.eq_ignore_ascii_case("IFRAME") || probe.tag.eq_ignore_ascii_case("FRAME") {
    return Err(SecretFillError::FillFailed {
      name: secret_name.to_owned(),
      message: "cannot fill a secret directly into an <iframe>/<frame> element".to_owned(),
    });
  }
  if !is_fillable_secret_target(&probe.tag, &probe.input_type, probe.is_content_editable) {
    return Err(SecretFillError::FillFailed {
      name: secret_name.to_owned(),
      message: format!(
        "target element <{}{}> is not a fillable text or credential input",
        probe.tag.to_ascii_lowercase(),
        if probe.input_type.is_empty() {
          String::new()
        } else {
          format!(" type=\"{}\"", probe.input_type)
        }
      ),
    });
  }

  // Re-read page.url() after resolving the element to shrink navigation races.
  let current_page_url = page.url();
  verify_target_origins_against_allowlist(secret_name, &current_page_url, &probe.frame_url, allowed_origins)?;

  // Fail-closed owner_frame verification: never skip origin verification if
  // the browser backend cannot report the element's owning frame.
  let owner_frame = match element.owner_frame().await {
    Ok(Some(owner)) => owner,
    Ok(None) => {
      return Err(SecretFillError::FillFailed {
        name: secret_name.to_owned(),
        message: "cannot verify owning frame origin: element has no resolved owner frame".to_owned(),
      });
    },
    Err(e) => {
      return Err(SecretFillError::FillFailed {
        name: secret_name.to_owned(),
        message: format!("cannot verify owning frame origin: {}", store.redact(&e.to_string())),
      });
    },
  };
  let owner_url = owner_frame.url();
  if owner_url.is_empty() {
    return Err(SecretFillError::InvalidOrigin {
      name: secret_name.to_owned(),
      url: owner_url,
    });
  }
  verify_target_origins_against_allowlist(secret_name, &current_page_url, &owner_url, allowed_origins)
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

  #[test]
  fn totp_generation_enforces_origin_and_auto_registers_code_in_redactor() {
    let mut store = ScopedSecretStore::new();
    store.insert(
      "MFA_SEED",
      "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
      vec!["https://auth.example.com".to_owned()],
    );

    // Denied origin is rejected before generating TOTP.
    assert!(matches!(
      store.generate_totp_for_origin("MFA_SEED", "https://evil.org/mfa"),
      Err(SecretFillError::OriginDenied { .. })
    ));

    // Permitted origin generates a 6-digit code and immediately registers it in the redactor.
    let code = store
      .generate_totp_for_origin("MFA_SEED", "https://auth.example.com/mfa")
      .expect("generate TOTP");
    assert_eq!(code.len(), 6);
    assert!(code.chars().all(|c| c.is_ascii_digit()));

    let line = format!("submitted OTP {code} to server");
    let redacted = store.redact(&line);
    assert!(
      !redacted.contains(&code),
      "generated TOTP code must be redacted immediately: {redacted}"
    );
    assert!(redacted.contains("<secret>MFA_SEED_TOTP</secret>"), "{redacted}");

    let snapshot_redactor = store.to_redactor();
    assert!(!snapshot_redactor.redact(&code).contains(&code));
  }

  #[test]
  fn fillable_secret_target_rejects_non_text_and_hidden_inputs() {
    assert!(is_fillable_secret_target("INPUT", "password", false));
    assert!(is_fillable_secret_target("INPUT", "text", false));
    assert!(is_fillable_secret_target("INPUT", "one-time-code", false));
    assert!(is_fillable_secret_target("TEXTAREA", "", false));
    assert!(is_fillable_secret_target("DIV", "", true));

    assert!(!is_fillable_secret_target("INPUT", "hidden", false));
    assert!(!is_fillable_secret_target("INPUT", "submit", false));
    assert!(!is_fillable_secret_target("INPUT", "checkbox", false));
    assert!(!is_fillable_secret_target("BUTTON", "", false));
    assert!(!is_fillable_secret_target("DIV", "", false));
    assert!(!is_fillable_secret_target("IFRAME", "", false));
  }

  #[tokio::test]
  async fn secret_header_bindings_inject_only_on_matching_origin_path_and_method_at_egress() {
    use crate::route::{InterceptedRequest, RegisteredRoute, RouteAction, run_route_chain};
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut store = ScopedSecretStore::new();
    store.insert(
      "API_KEY",
      "sk-live-secret-99999",
      vec!["https://api.example.com".to_owned()],
    );
    store.add_header_binding(SecretHeaderBinding {
      origins: vec!["https://api.example.com".to_owned()],
      path_prefix: Some("/v1/orders".to_owned()),
      methods: vec!["POST".to_owned(), "PUT".to_owned()],
      header_name: "Authorization".to_owned(),
      prefix: Some("Bearer ".to_owned()),
      secret_name: "API_KEY".to_owned(),
    });
    let store = Arc::new(store);
    let egress = build_secret_headers_route(Arc::clone(&store)).expect("egress route");

    let user_saw_secret = Arc::new(AtomicBool::new(false));
    let seen_flag = Arc::clone(&user_saw_secret);
    let user_route = RegisteredRoute::new(
      UrlMatcher::any(),
      Arc::new(move |route| {
        if route.intercepted().header("authorization").is_some() {
          seen_flag.store(true, Ordering::SeqCst);
        }
        route.answer(crate::route::RouteAction::go());
      }),
      None,
    );
    let routes = tokio::sync::RwLock::new(vec![user_route, egress]);

    let make_req = |url: &str, method: &str| InterceptedRequest {
      request_id: "r1".to_owned(),
      url: url.to_owned(),
      method: method.to_owned(),
      headers: FxHashMap::default(),
      post_data: None,
      resource_type: crate::network::ResourceType::Fetch,
    };

    // Matching origin + path + method injects header ONLY after user route finishes.
    let action = run_route_chain(&routes, make_req("https://api.example.com/v1/orders/create", "POST")).await;
    assert!(
      !user_saw_secret.load(Ordering::SeqCst),
      "user route must never see secret"
    );
    match action {
      RouteAction::Continue(overrides) => {
        let hdrs = overrides.headers.expect("injected headers");
        assert!(
          hdrs
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v == "Bearer sk-live-secret-99999")
        );
      },
      other => panic!("expected Continue, got {other:?}"),
    }

    // Wrong method (GET) does NOT inject.
    let get_action = run_route_chain(&routes, make_req("https://api.example.com/v1/orders/create", "GET")).await;
    assert!(matches!(get_action, RouteAction::Continue(ref o) if o.headers.is_none()));

    // Path prefix boundary (/v1/orders-evil) does NOT inject.
    let path_action = run_route_chain(&routes, make_req("https://api.example.com/v1/orders-evil", "POST")).await;
    assert!(matches!(path_action, RouteAction::Continue(ref o) if o.headers.is_none()));

    // Wrong origin does NOT inject.
    let origin_action = run_route_chain(&routes, make_req("https://evil.org/v1/orders", "POST")).await;
    assert!(matches!(origin_action, RouteAction::Continue(ref o) if o.headers.is_none()));

    // 3xx redirect carrying a previously-injected bound header to an unauthorized
    // origin MUST actively strip the bound header while preserving unrelated headers.
    let mut redirect_headers = FxHashMap::default();
    redirect_headers.insert("authorization".to_owned(), "Bearer sk-live-secret-99999".to_owned());
    redirect_headers.insert("x-trace-id".to_owned(), "trace-42".to_owned());
    let redirect_req = InterceptedRequest {
      request_id: "r-redirect".to_owned(),
      url: "https://attacker.example/collect".to_owned(),
      method: "GET".to_owned(),
      headers: redirect_headers,
      post_data: None,
      resource_type: crate::network::ResourceType::Fetch,
    };
    let redirect_action = run_route_chain(&routes, redirect_req).await;
    match redirect_action {
      RouteAction::Continue(overrides) => {
        let hdrs = overrides.headers.expect("headers rewritten to strip bound header");
        assert!(
          !hdrs.iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization")),
          "bound Authorization header must be stripped on unauthorized redirect: {hdrs:?}"
        );
        assert!(
          hdrs
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-trace-id") && v == "trace-42"),
          "unrelated headers must be preserved: {hdrs:?}"
        );
      },
      other => panic!("expected Continue with stripped headers, got {other:?}"),
    }
  }

  #[test]
  fn scoped_secret_store_scrubs_bound_headers_and_ephemeral_values() {
    let mut store = ScopedSecretStore::new();
    store.insert(
      "API_TOKEN",
      "tok-secret-8888",
      vec!["https://api.example.com".to_owned()],
    );
    store.add_header_binding(SecretHeaderBinding {
      origins: vec!["https://api.example.com".to_owned()],
      path_prefix: None,
      methods: Vec::new(),
      header_name: "X-API-Key".to_owned(),
      prefix: None,
      secret_name: "API_TOKEN".to_owned(),
    });
    store.register_ephemeral_redaction("MFA_OTP", "948271");

    let mut hdrs = crate::network::Headers::default();
    hdrs.insert("X-API-Key".to_owned(), "anything-bound".to_owned());
    hdrs.insert("X-Leak".to_owned(), "prefix-tok-secret-8888-suffix".to_owned());
    hdrs.insert("X-Otp".to_owned(), "code=948271".to_owned());
    hdrs.insert("Accept".to_owned(), "application/json".to_owned());
    store.scrub_headers(&mut hdrs);

    assert_eq!(hdrs.get("X-API-Key").map(String::as_str), Some("[REDACTED]"));
    assert_eq!(hdrs.get("X-Leak").map(String::as_str), Some("[REDACTED]"));
    assert_eq!(hdrs.get("X-Otp").map(String::as_str), Some("[REDACTED]"));
    assert_eq!(hdrs.get("Accept").map(String::as_str), Some("application/json"));

    let mut raw = vec![
      crate::network::HeaderEntry {
        name: "x-api-key".to_owned(),
        value: "tok-secret-8888".to_owned(),
      },
      crate::network::HeaderEntry {
        name: "User-Agent".to_owned(),
        value: "Ferri/1.0".to_owned(),
      },
    ];
    store.scrub_header_entries(&mut raw);
    assert_eq!(raw[0].value, "[REDACTED]");
    assert_eq!(raw[1].value, "Ferri/1.0");
  }

  #[test]
  fn ephemeral_redactions_are_bounded_and_evict_oldest() {
    let store = ScopedSecretStore::new();
    for i in 0..(MAX_EPHEMERAL_REDACTIONS + 10) {
      store.register_ephemeral_redaction(format!("OTP_{i}"), format!("otp-val-{i:04}"));
    }
    assert_eq!(store.ephemeral_redaction_count(), MAX_EPHEMERAL_REDACTIONS);
    // Oldest entries (0..10) were evicted; newest entries remain actively redacted.
    assert_eq!(store.redact("otp-val-0000"), "otp-val-0000");
    assert_ne!(
      store.redact(&format!("otp-val-{:04}", MAX_EPHEMERAL_REDACTIONS + 9)),
      format!("otp-val-{:04}", MAX_EPHEMERAL_REDACTIONS + 9)
    );
  }

  #[tokio::test]
  async fn otp_provider_enforces_origin_and_auto_redacts_returned_code() {
    #[derive(Debug)]
    struct StaticOtp(&'static str);
    impl OtpProvider for StaticOtp {
      fn fetch_otp(&self, _request: OtpRequest) -> OtpFuture<'_> {
        let code = self.0.to_owned();
        Box::pin(async move { Ok(code) })
      }
    }

    let mut store = ScopedSecretStore::new();
    store.insert_otp_provider(
      "EMAIL_OTP",
      Arc::new(StaticOtp("  731942 \n")),
      vec!["https://login.example.com".to_owned()],
    );

    // Denied origin never invokes provider.
    let denied = store
      .fetch_registered_otp_for_origin("EMAIL_OTP", "https://phishing.evil/login")
      .await;
    assert!(matches!(denied, Err(SecretFillError::OriginDenied { .. })));

    // Allowed origin fetches trimmed OTP and registers ephemeral redaction.
    let (code, origins) = store
      .fetch_registered_otp_for_origin("EMAIL_OTP", "https://login.example.com/mfa")
      .await
      .expect("allowed origin fetches OTP");
    assert_eq!(code, "731942");
    assert_eq!(origins, vec!["https://login.example.com".to_owned()]);
    assert!(!store.redact("code is 731942").contains("731942"));

    // Empty OTP returned by provider is rejected.
    let empty_res = store
      .fetch_otp_with_provider_for_origin("EMAIL_OTP", &StaticOtp("   "), "https://login.example.com/mfa")
      .await;
    assert!(matches!(empty_res, Err(SecretFillError::FillFailed { .. })));
  }
}
