//! RFC 9421 HTTP Message Signatures (Web Bot Auth) signer, verifier, and
//! public key directory helper.
//!
//! Implements Ed25519 signing and verification conforming to RFC 9421 (HTTP
//! Message Signatures), RFC 8941 (Structured Field Values), RFC 7638 (JWK
//! Thumbprint), and the Web Bot Auth architecture draft
//! (`draft-meunier-web-bot-auth-architecture` /
//! `draft-meunier-http-message-signatures-directory`).
//!
//! # Origin Allowlist (Fail-Closed)
//!
//! Outbound requests are signed **only** when the target URL's RFC 6454 origin
//! matches an entry in [`WebBotAuthConfig::origins`]. When `origins` is empty
//! or the target origin does not match, [`WebBotAuthSigner::sign_request`]
//! returns `None` so third-party origins never receive signatures.

use std::fmt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::rand::{SecureRandom as _, SystemRandom};
use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::FerriError;
use crate::secret_fill::origin_matches_pattern;

/// Default RFC 9421 signature label (`sig1`).
pub const DEFAULT_LABEL: &str = "sig1";
/// Default RFC 9421 signature `tag` parameter (`web-bot-auth`).
pub const DEFAULT_TAG: &str = "web-bot-auth";
/// Default signature validity window in seconds (5 minutes).
pub const DEFAULT_VALIDITY_SECS: u64 = 300;
/// Maximum permitted signature validity window in seconds (1 hour).
pub const MAX_VALIDITY_SECS: u64 = 3_600;
/// Media type for RFC `draft-meunier-http-message-signatures-directory` responses.
pub const DIRECTORY_CONTENT_TYPE: &str = "application/http-message-signatures-directory+json";

/// PKCS#8 v1 DER prefix for a 32-byte Ed25519 private seed (RFC 8410).
const ED25519_PKCS8_V1_PREFIX: [u8; 16] = [
  0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

const PEM_PRIVATE_KEY_HEADER: &str = "-----BEGIN PRIVATE KEY-----";
const PEM_PRIVATE_KEY_FOOTER: &str = "-----END PRIVATE KEY-----";

/// Errors produced when configuring, loading, or generating Web Bot Auth keys.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WebBotAuthError {
  /// Configuration field is missing or violates RFC 9421 / Web Bot Auth rules.
  #[error("invalid web bot auth configuration ({field}): {message}")]
  InvalidConfig { field: &'static str, message: String },
  /// Failed to read a private key file from disk.
  #[error("failed to read web bot auth private key from {path}: {message}")]
  Io { path: PathBuf, message: String },
  /// Private or public key material could not be decoded or validated.
  #[error("invalid Ed25519 key material: {0}")]
  InvalidKey(String),
  /// Cryptographic RNG or key generation failed.
  #[error("cryptographic operation failed: {0}")]
  Crypto(String),
}

impl From<WebBotAuthError> for FerriError {
  fn from(err: WebBotAuthError) -> Self {
    Self::invalid_argument("webBotAuth", err.to_string())
  }
}

/// Errors produced when verifying an incoming RFC 9421 Web Bot Auth signature.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
  /// A required signature header (`Signature-Input` or `Signature`) is absent.
  #[error("missing required header: {0}")]
  MissingHeader(&'static str),
  /// A covered component referenced in `Signature-Input` is absent or unavailable.
  #[error("missing covered component: {0}")]
  MissingComponent(String),
  /// `Signature-Input` or `Signature` failed RFC 8941 / RFC 9421 parsing.
  #[error("malformed signature header: {0}")]
  MalformedHeader(String),
  /// The `alg` parameter is unsupported (expected `ed25519`).
  #[error("unsupported signature algorithm: {0}")]
  UnsupportedAlgorithm(String),
  /// The `keyid` parameter does not match the supplied public JWK's `kid`.
  #[error("keyid mismatch: expected \"{expected}\", got \"{actual}\"")]
  KeyIdMismatch { expected: String, actual: String },
  /// The supplied public JWK is not a valid Ed25519 OKP key.
  #[error("invalid public JWK: {0}")]
  InvalidPublicKey(String),
  /// Signature `created` timestamp is in the future relative to `now_unix`.
  #[error("signature is not yet valid (created={created}, now={now})")]
  NotYetValid { created: u64, now: u64 },
  /// Signature `expires` timestamp has passed relative to `now_unix` (or `expires < created`).
  #[error("signature has expired (expires={expires}, now={now})")]
  Expired { expires: u64, now: u64 },
  /// Ed25519 cryptographic signature verification failed.
  #[error("signature verification failed")]
  InvalidSignature,
}

/// Configuration for RFC 9421 Web Bot Auth request signing.
///
/// [`fmt::Debug`] is implemented manually so private key material never leaks
/// into logs, traces, or error diagnostics.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WebBotAuthConfig {
  /// Optional explicit `keyid`. When `None`, derived as the RFC 7638 SHA-256
  /// JWK thumbprint of the Ed25519 public key.
  pub key_id: Option<String>,
  /// Inline PKCS#8 PEM private key (or raw 32-byte base64url Ed25519 seed).
  /// Mutually exclusive with [`Self::private_key_path`].
  pub private_key_pkcs8_pem: Option<String>,
  /// Filesystem path to a PKCS#8 PEM private key file (or raw 32-byte
  /// base64url Ed25519 seed). Mutually exclusive with
  /// [`Self::private_key_pkcs8_pem`].
  pub private_key_path: Option<PathBuf>,
  /// HTTPS public key directory URL advertised in `Signature-Agent`
  /// (for example `"https://agent.example.com/.well-known/http-message-signatures-directory"`).
  pub signature_agent: String,
  /// RFC 9421 signature dictionary label (default `"sig1"`).
  pub label: String,
  /// RFC 9421 `tag` parameter (default `"web-bot-auth"`).
  pub tag: String,
  /// Signature lifetime in seconds (`expires = created + validity_secs`).
  /// Defaults to `300`, capped at `3600`.
  pub validity_secs: u64,
  /// Allowlisted RFC 6454 origin patterns (e.g. `"https://app.example.com"`,
  /// `"https://*.example.com"`). Empty signs nothing (fail-closed).
  pub origins: Vec<String>,
  /// Also cover `"@method"` in the signature base (default `false`).
  pub include_method: bool,
  /// Also cover `"@path"` in the signature base (default `false`).
  pub include_path: bool,
}

impl Default for WebBotAuthConfig {
  fn default() -> Self {
    Self {
      key_id: None,
      private_key_pkcs8_pem: None,
      private_key_path: None,
      signature_agent: String::new(),
      label: DEFAULT_LABEL.to_owned(),
      tag: DEFAULT_TAG.to_owned(),
      validity_secs: DEFAULT_VALIDITY_SECS,
      origins: Vec::new(),
      include_method: false,
      include_path: false,
    }
  }
}

impl fmt::Debug for WebBotAuthConfig {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("WebBotAuthConfig")
      .field("key_id", &self.key_id)
      .field(
        "private_key_pkcs8_pem",
        &self.private_key_pkcs8_pem.as_ref().map(|_| "[REDACTED]"),
      )
      .field("private_key_path", &self.private_key_path)
      .field("signature_agent", &self.signature_agent)
      .field("label", &self.label)
      .field("tag", &self.tag)
      .field("validity_secs", &self.validity_secs)
      .field("origins", &self.origins)
      .field("include_method", &self.include_method)
      .field("include_path", &self.include_path)
      .finish_non_exhaustive()
  }
}

impl WebBotAuthConfig {
  /// Validate non-key structural parameters (`signature_agent`, `label`, `tag`,
  /// `validity_secs`, `origins`).
  ///
  /// # Errors
  ///
  /// Returns [`WebBotAuthError::InvalidConfig`] when any field violates RFC
  /// 9421 or Web Bot Auth constraints.
  pub fn validate_metadata(&self) -> Result<(), WebBotAuthError> {
    let agent = self.signature_agent.trim();
    if agent.is_empty() {
      return Err(WebBotAuthError::InvalidConfig {
        field: "signatureAgent",
        message: "must be a non-empty HTTPS directory URL".to_owned(),
      });
    }
    let parsed_agent = Url::parse(agent).map_err(|err| WebBotAuthError::InvalidConfig {
      field: "signatureAgent",
      message: format!("invalid URL {agent:?}: {err}"),
    })?;
    if !parsed_agent.scheme().eq_ignore_ascii_case("https") || parsed_agent.host_str().is_none() {
      return Err(WebBotAuthError::InvalidConfig {
        field: "signatureAgent",
        message: format!("must use https:// with a host, got {agent:?}"),
      });
    }
    if !is_sf_string_safe(agent) {
      return Err(WebBotAuthError::InvalidConfig {
        field: "signatureAgent",
        message: "must contain only printable ASCII characters".to_owned(),
      });
    }

    if !is_sf_key(&self.label) {
      return Err(WebBotAuthError::InvalidConfig {
        field: "label",
        message: format!(
          "invalid RFC 8941 key {:?}; must start with lowercase ASCII letter or '*' and contain [a-z0-9_.*-]",
          self.label
        ),
      });
    }

    if self.tag.is_empty() || !is_sf_string_safe(&self.tag) {
      return Err(WebBotAuthError::InvalidConfig {
        field: "tag",
        message: "must be a non-empty printable ASCII string".to_owned(),
      });
    }

    if let Some(kid) = &self.key_id
      && (kid.is_empty() || !is_sf_string_safe(kid))
    {
      return Err(WebBotAuthError::InvalidConfig {
        field: "keyId",
        message: "must be a non-empty printable ASCII string".to_owned(),
      });
    }

    if self.validity_secs == 0 || self.validity_secs > MAX_VALIDITY_SECS {
      return Err(WebBotAuthError::InvalidConfig {
        field: "validitySecs",
        message: format!(
          "must be between 1 and {MAX_VALIDITY_SECS} seconds, got {}",
          self.validity_secs
        ),
      });
    }

    for origin in &self.origins {
      if origin.trim().is_empty() {
        return Err(WebBotAuthError::InvalidConfig {
          field: "origins",
          message: "origin allowlist entries must be non-empty".to_owned(),
        });
      }
    }

    Ok(())
  }
}

/// Public Ed25519 JSON Web Key published in
/// `/.well-known/http-message-signatures-directory`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicJwk {
  /// Key type (`"OKP"`).
  pub kty: String,
  /// Curve name (`"Ed25519"`).
  pub crv: String,
  /// Base64url-encoded (no padding) 32-byte Ed25519 public key.
  pub x: String,
  /// Key identifier (RFC 7638 SHA-256 JWK thumbprint by default).
  pub kid: String,
  /// Optional JWK usage (`"sig"`).
  #[serde(rename = "use", default, skip_serializing_if = "Option::is_none")]
  pub key_use: Option<String>,
}

impl PublicJwk {
  /// Build a [`PublicJwk`] from raw 32-byte Ed25519 public key bytes, deriving
  /// `kid` via RFC 7638 unless overridden.
  ///
  /// # Errors
  ///
  /// Returns [`WebBotAuthError::InvalidKey`] if `public_key_bytes` is not 32
  /// bytes long.
  pub fn from_ed25519_bytes(public_key_bytes: &[u8], kid_override: Option<String>) -> Result<Self, WebBotAuthError> {
    if public_key_bytes.len() != 32 {
      return Err(WebBotAuthError::InvalidKey(format!(
        "expected 32-byte Ed25519 public key, got {} bytes",
        public_key_bytes.len()
      )));
    }
    let x = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(public_key_bytes);
    let kid = match kid_override {
      Some(k) if !k.is_empty() => k,
      _ => jwk_thumbprint_from_x(&x),
    };
    Ok(Self {
      kty: "OKP".to_owned(),
      crv: "Ed25519".to_owned(),
      x,
      kid,
      key_use: Some("sig".to_owned()),
    })
  }

  /// Decode the 32-byte Ed25519 public key from this JWK.
  ///
  /// # Errors
  ///
  /// Returns [`VerifyError::InvalidPublicKey`] if `kty != "OKP"`,
  /// `crv != "Ed25519"`, or `x` is not a valid 32-byte base64url value.
  pub fn decode_ed25519_bytes(&self) -> Result<[u8; 32], VerifyError> {
    if self.kty != "OKP" {
      return Err(VerifyError::InvalidPublicKey(format!(
        "expected kty=\"OKP\", got {:?}",
        self.kty
      )));
    }
    if self.crv != "Ed25519" {
      return Err(VerifyError::InvalidPublicKey(format!(
        "expected crv=\"Ed25519\", got {:?}",
        self.crv
      )));
    }
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
      .decode(self.x.as_bytes())
      .map_err(|err| VerifyError::InvalidPublicKey(format!("invalid base64url x: {err}")))?;
    let bytes: [u8; 32] = raw.try_into().map_err(|vec: Vec<u8>| {
      VerifyError::InvalidPublicKey(format!("expected 32-byte Ed25519 public key, got {} bytes", vec.len()))
    })?;
    Ok(bytes)
  }

  /// Compute the RFC 7638 SHA-256 JWK thumbprint of this key.
  #[must_use]
  pub fn thumbprint(&self) -> String {
    jwk_thumbprint_from_x(&self.x)
  }
}

/// Newly generated Ed25519 keypair (PKCS#8 PEM private key + public JWK).
///
/// [`fmt::Debug`] redacts [`Self::private_key_pkcs8_pem`].
#[derive(Clone, PartialEq, Eq)]
pub struct GeneratedKeypair {
  /// PKCS#8 PEM-encoded Ed25519 private key.
  pub private_key_pkcs8_pem: String,
  /// Corresponding public JWK with RFC 7638 `kid`.
  pub public_jwk: PublicJwk,
}

impl fmt::Debug for GeneratedKeypair {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("GeneratedKeypair")
      .field("private_key_pkcs8_pem", &"[REDACTED]")
      .field("public_jwk", &self.public_jwk)
      .finish()
  }
}

/// Signed RFC 9421 HTTP headers for a single outbound request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedHeaders {
  /// Value for the `Signature-Agent` HTTP header (RFC 8941 String).
  pub signature_agent: String,
  /// Value for the `Signature-Input` HTTP header.
  pub signature_input: String,
  /// Value for the `Signature` HTTP header (`<label>=:<base64>:`).
  pub signature: String,
}

impl SignedHeaders {
  /// Return the three header `(name, value)` pairs using canonical lowercase
  /// header names.
  #[must_use]
  pub fn as_pairs(&self) -> [(&'static str, &str); 3] {
    [
      ("signature-agent", self.signature_agent.as_str()),
      ("signature-input", self.signature_input.as_str()),
      ("signature", self.signature.as_str()),
    ]
  }
}

/// RFC 9421 Ed25519 request signer scoped to an explicit origin allowlist.
pub struct WebBotAuthSigner {
  key_pair: Ed25519KeyPair,
  public_jwk: PublicJwk,
  signature_agent_url: String,
  signature_agent_header: String,
  label: String,
  tag: String,
  validity_secs: u64,
  origins: Vec<String>,
  include_method: bool,
  include_path: bool,
  rng: SystemRandom,
}

impl fmt::Debug for WebBotAuthSigner {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("WebBotAuthSigner")
      .field("key_pair", &"[REDACTED]")
      .field("public_jwk", &self.public_jwk)
      .field("signature_agent_url", &self.signature_agent_url)
      .field("label", &self.label)
      .field("tag", &self.tag)
      .field("validity_secs", &self.validity_secs)
      .field("origins", &self.origins)
      .field("include_method", &self.include_method)
      .field("include_path", &self.include_path)
      .finish_non_exhaustive()
  }
}

impl WebBotAuthSigner {
  /// Generate a fresh Ed25519 keypair, returning its PKCS#8 PEM private key
  /// and corresponding [`PublicJwk`] (with RFC 7638 thumbprint `kid`).
  ///
  /// # Errors
  ///
  /// Returns [`WebBotAuthError::Crypto`] if system randomness or keypair
  /// generation fails.
  pub fn generate_keypair() -> Result<GeneratedKeypair, WebBotAuthError> {
    let rng = SystemRandom::new();
    let doc = Ed25519KeyPair::generate_pkcs8(&rng)
      .map_err(|_| WebBotAuthError::Crypto("Ed25519 key generation failed".to_owned()))?;
    let key_pair = Ed25519KeyPair::from_pkcs8(doc.as_ref())
      .map_err(|err| WebBotAuthError::Crypto(format!("generated key rejected: {err}")))?;
    let public_jwk = PublicJwk::from_ed25519_bytes(key_pair.public_key().as_ref(), None)?;
    let private_key_pkcs8_pem = encode_pkcs8_pem(doc.as_ref());
    Ok(GeneratedKeypair {
      private_key_pkcs8_pem,
      public_jwk,
    })
  }

  /// Construct a signer from [`WebBotAuthConfig`], loading the Ed25519 private
  /// key from `private_key_pkcs8_pem` or `private_key_path`.
  ///
  /// # Errors
  ///
  /// Returns [`WebBotAuthError`] if configuration metadata is invalid, no key
  /// source (or both key sources) are supplied, the key file cannot be read,
  /// or the key material cannot be decoded.
  pub fn from_config(config: &WebBotAuthConfig) -> Result<Self, WebBotAuthError> {
    config.validate_metadata()?;

    let raw_key = match (&config.private_key_pkcs8_pem, &config.private_key_path) {
      (Some(pem), None) => pem.clone(),
      (None, Some(path)) => std::fs::read_to_string(path).map_err(|err| WebBotAuthError::Io {
        path: path.clone(),
        message: err.to_string(),
      })?,
      (Some(_), Some(_)) => {
        return Err(WebBotAuthError::InvalidConfig {
          field: "privateKeyPath",
          message: "specify either privateKeyPkcs8Pem or privateKeyPath, not both".to_owned(),
        });
      },
      (None, None) => {
        return Err(WebBotAuthError::InvalidConfig {
          field: "privateKeyPkcs8Pem",
          message: "either privateKeyPkcs8Pem or privateKeyPath must be configured".to_owned(),
        });
      },
    };

    let key_pair = parse_ed25519_key_material(&raw_key)?;
    Self::from_key_pair(key_pair, config)
  }

  /// Construct a signer directly from a raw 32-byte Ed25519 private seed and
  /// metadata from `config` (`private_key_pkcs8_pem` / `private_key_path` on
  /// `config` are ignored).
  ///
  /// # Errors
  ///
  /// Returns [`WebBotAuthError`] if `config` metadata is invalid or the seed
  /// is rejected.
  pub fn from_seed(seed: &[u8; 32], config: &WebBotAuthConfig) -> Result<Self, WebBotAuthError> {
    config.validate_metadata()?;
    let key_pair = key_pair_from_seed(seed)?;
    Self::from_key_pair(key_pair, config)
  }

  fn from_key_pair(key_pair: Ed25519KeyPair, config: &WebBotAuthConfig) -> Result<Self, WebBotAuthError> {
    let public_jwk = PublicJwk::from_ed25519_bytes(key_pair.public_key().as_ref(), config.key_id.clone())?;
    let signature_agent_url = config.signature_agent.trim().to_owned();
    let signature_agent_header = format_sf_string(&signature_agent_url);

    Ok(Self {
      key_pair,
      public_jwk,
      signature_agent_url,
      signature_agent_header,
      label: config.label.clone(),
      tag: config.tag.clone(),
      validity_secs: config.validity_secs,
      origins: config.origins.clone(),
      include_method: config.include_method,
      include_path: config.include_path,
      rng: SystemRandom::new(),
    })
  }

  /// Public JWK corresponding to this signer's Ed25519 key.
  #[must_use]
  pub fn public_jwk(&self) -> &PublicJwk {
    &self.public_jwk
  }

  /// Active `keyid` emitted in `Signature-Input` (RFC 7638 JWK thumbprint
  /// unless overridden in config).
  #[must_use]
  pub fn key_id(&self) -> &str {
    &self.public_jwk.kid
  }

  /// Configured HTTPS directory URL advertised in `Signature-Agent`.
  #[must_use]
  pub fn signature_agent(&self) -> &str {
    &self.signature_agent_url
  }

  /// Configured allowlisted origin patterns.
  #[must_use]
  pub fn origins(&self) -> &[String] {
    &self.origins
  }

  /// Returns `true` when `url` has an HTTP(S) origin matching at least one
  /// entry in [`Self::origins`]. Empty allowlists always return `false`.
  #[must_use]
  pub fn matches_origin(&self, url: &str) -> bool {
    if self.origins.is_empty() {
      return false;
    }
    self.origins.iter().any(|pat| origin_matches_pattern(url, pat))
  }

  /// Sign an outbound HTTP request to `url` with `method` using the current
  /// wall-clock Unix timestamp and a cryptographically random 16-byte nonce.
  ///
  /// Returns `None` when `url`'s origin is not in `origins` (fail-closed) or
  /// when `url` cannot be parsed.
  #[must_use]
  pub fn sign_request(&self, url: &str, method: &str) -> Option<SignedHeaders> {
    if !self.matches_origin(url) {
      return None;
    }
    let created = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let mut nonce_bytes = [0_u8; 16];
    self.rng.fill(&mut nonce_bytes).ok()?;
    let nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(nonce_bytes);
    self.sign_request_at(url, method, created, &nonce)
  }

  /// Sign an outbound HTTP request with an explicit `created` Unix timestamp
  /// and `nonce` string (useful for deterministic testing).
  ///
  /// Returns `None` when `url`'s origin is not in `origins`, `url` cannot be
  /// parsed, or `nonce` is not a valid RFC 8941 string.
  #[must_use]
  pub fn sign_request_at(&self, url: &str, method: &str, created: u64, nonce: &str) -> Option<SignedHeaders> {
    if !self.matches_origin(url) {
      return None;
    }
    if nonce.is_empty() || !is_sf_string_safe(nonce) {
      return None;
    }
    let parsed = Url::parse(url.trim()).ok()?;
    let authority = extract_authority(&parsed)?;
    let method_upper = method.trim().to_ascii_uppercase();
    let path = if parsed.path().is_empty() { "/" } else { parsed.path() };

    let expires = created.saturating_add(self.validity_secs);

    let mut covered = vec!["@authority", "signature-agent"];
    if self.include_method {
      covered.push("@method");
    }
    if self.include_path {
      covered.push("@path");
    }

    let component_list = covered
      .iter()
      .map(|name| format!("\"{name}\""))
      .collect::<Vec<_>>()
      .join(" ");

    let signature_params = format!(
      "({component_list});created={created};expires={expires};nonce={};keyid={};alg=\"ed25519\";tag={}",
      format_sf_string(nonce),
      format_sf_string(&self.public_jwk.kid),
      format_sf_string(&self.tag),
    );

    let mut base_lines = Vec::with_capacity(covered.len() + 1);
    base_lines.push(format!("\"@authority\": {authority}"));
    base_lines.push(format!("\"signature-agent\": {}", self.signature_agent_header));
    if self.include_method {
      base_lines.push(format!("\"@method\": {method_upper}"));
    }
    if self.include_path {
      base_lines.push(format!("\"@path\": {path}"));
    }
    base_lines.push(format!("\"@signature-params\": {signature_params}"));
    let signature_base = base_lines.join("\n");

    let sig = self.key_pair.sign(signature_base.as_bytes());
    let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig.as_ref());

    Some(SignedHeaders {
      signature_agent: self.signature_agent_header.clone(),
      signature_input: format!("{}={signature_params}", self.label),
      signature: format!("{}=:{sig_b64}:", self.label),
    })
  }

  /// Independent RFC 9421 verifier for round-trip testing and
  /// interoperability. Delegates to [`verify_request`].
  ///
  /// # Errors
  ///
  /// Returns [`VerifyError`] if headers are missing/malformed, the signature
  /// is expired or not yet valid, `keyid`/`alg` do not match, or the Ed25519
  /// signature does not verify.
  pub fn verify_request(
    authority: &str,
    headers: &[(String, String)],
    public_jwk: &PublicJwk,
    now_unix: u64,
  ) -> Result<(), VerifyError> {
    verify_request(authority, headers, public_jwk, now_unix)
  }

  /// Render a standard `{ "keys": [...] }` JSON document for
  /// `/.well-known/http-message-signatures-directory`. Delegates to
  /// [`format_jwk_directory`].
  #[must_use]
  pub fn format_jwk_directory(keys: &[PublicJwk]) -> String {
    format_jwk_directory(keys)
  }
}

fn is_web_bot_auth_header(name: &str) -> bool {
  name.eq_ignore_ascii_case("signature-agent")
    || name.eq_ignore_ascii_case("signature-input")
    || name.eq_ignore_ascii_case("signature")
}

/// Build an internal egress route ([`crate::route::RouteScope::InternalEgress`])
/// that automatically signs outbound browser requests to allowlisted origins
/// using `signer`.
///
/// Behavior is fail-closed:
/// - Matching allowlisted origins receive fresh `Signature-Agent`,
///   `Signature-Input`, and `Signature` headers (replacing any existing values).
/// - Non-allowlisted origins are never signed; if a redirect carried over prior
///   signature headers, they are stripped before continuing.
#[must_use]
pub fn build_web_bot_auth_route(signer: std::sync::Arc<WebBotAuthSigner>) -> crate::route::RegisteredRoute {
  let handler: crate::route::RouteHandler = std::sync::Arc::new(move |route: crate::route::Route| {
    let req = route.intercepted();
    if let Some(signed) = signer.sign_request(&req.url, &req.method) {
      let mut headers: Vec<(String, String)> = req
        .headers
        .iter()
        .filter(|(k, _)| !is_web_bot_auth_header(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
      for (name, value) in signed.as_pairs() {
        headers.push((name.to_owned(), value.to_owned()));
      }
      route.answer(crate::route::RouteAction::Fallback(crate::route::ContinueOverrides {
        headers: Some(headers),
        ..Default::default()
      }));
    } else if req.headers.keys().any(|k| is_web_bot_auth_header(k)) {
      let stripped: Vec<(String, String)> = req
        .headers
        .iter()
        .filter(|(k, _)| !is_web_bot_auth_header(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
      route.answer(crate::route::RouteAction::Fallback(crate::route::ContinueOverrides {
        headers: Some(stripped),
        ..Default::default()
      }));
    } else {
      route.answer(crate::route::RouteAction::pass());
    }
  });
  crate::route::RegisteredRoute::internal_egress(crate::url_matcher::UrlMatcher::any(), handler)
}

/// Compute the RFC 7638 SHA-256 JWK thumbprint (base64url, no padding) for a
/// raw 32-byte Ed25519 public key.
///
/// # Errors
///
/// Returns [`WebBotAuthError::InvalidKey`] if `public_key_bytes` is not 32
/// bytes long.
pub fn jwk_thumbprint(public_key_bytes: &[u8]) -> Result<String, WebBotAuthError> {
  if public_key_bytes.len() != 32 {
    return Err(WebBotAuthError::InvalidKey(format!(
      "expected 32-byte Ed25519 public key, got {} bytes",
      public_key_bytes.len()
    )));
  }
  let x = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(public_key_bytes);
  Ok(jwk_thumbprint_from_x(&x))
}

fn jwk_thumbprint_from_x(x_b64url: &str) -> String {
  // RFC 7638 Section 3.2: lexicographically ordered required OKP members with no whitespace.
  let canonical = format!(r#"{{"crv":"Ed25519","kty":"OKP","x":"{x_b64url}"}}"#);
  let hash = digest(&SHA256, canonical.as_bytes());
  base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash.as_ref())
}

/// Render a standard `{ "keys": [...] }` JSON body for
/// `/.well-known/http-message-signatures-directory`.
#[must_use]
pub fn format_jwk_directory(keys: &[PublicJwk]) -> String {
  #[derive(Serialize)]
  struct Directory<'a> {
    keys: &'a [PublicJwk],
  }
  serde_json::to_string_pretty(&Directory { keys }).unwrap_or_else(|_| r#"{"keys":[]}"#.to_owned())
}

/// Independent RFC 9421 verifier for Web Bot Auth signatures covering
/// `@authority` and HTTP header fields (such as `signature-agent`).
///
/// For signatures that also cover `@method` or `@path`, use
/// [`verify_request_with_context`].
///
/// # Errors
///
/// Returns [`VerifyError`] when any required header is absent, malformed,
/// outside its `[created, expires]` validity window, mismatched on `keyid` or
/// `alg`, or fails Ed25519 verification.
pub fn verify_request(
  authority: &str,
  headers: &[(String, String)],
  public_jwk: &PublicJwk,
  now_unix: u64,
) -> Result<(), VerifyError> {
  verify_request_with_context(authority, None, None, headers, public_jwk, now_unix)
}

/// Independent RFC 9421 verifier that also supplies optional `@method` and
/// `@path` derived components when covered by `Signature-Input`.
///
/// # Errors
///
/// Returns [`VerifyError`] if verification fails for any reason.
pub fn verify_request_with_context(
  authority: &str,
  method: Option<&str>,
  path: Option<&str>,
  headers: &[(String, String)],
  public_jwk: &PublicJwk,
  now_unix: u64,
) -> Result<(), VerifyError> {
  let sig_input_header =
    lookup_header(headers, "signature-input").ok_or(VerifyError::MissingHeader("Signature-Input"))?;
  let sig_header = lookup_header(headers, "signature").ok_or(VerifyError::MissingHeader("Signature"))?;

  let parsed = parse_signature_input(&sig_input_header)?;

  if let Some(alg) = parsed.alg.as_deref()
    && !alg.eq_ignore_ascii_case("ed25519")
  {
    return Err(VerifyError::UnsupportedAlgorithm(alg.to_owned()));
  }

  let key_id = parsed
    .keyid
    .as_deref()
    .ok_or_else(|| VerifyError::MalformedHeader("Signature-Input missing keyid parameter".to_owned()))?;
  if key_id != public_jwk.kid {
    return Err(VerifyError::KeyIdMismatch {
      expected: public_jwk.kid.clone(),
      actual: key_id.to_owned(),
    });
  }

  let created = parsed
    .created
    .ok_or_else(|| VerifyError::MalformedHeader("Signature-Input missing created parameter".to_owned()))?;
  let expires = parsed
    .expires
    .ok_or_else(|| VerifyError::MalformedHeader("Signature-Input missing expires parameter".to_owned()))?;

  if expires < created || now_unix > expires {
    return Err(VerifyError::Expired { expires, now: now_unix });
  }
  if now_unix < created {
    return Err(VerifyError::NotYetValid { created, now: now_unix });
  }

  let raw_sig = extract_signature_bytes(&sig_header, &parsed.label)?;
  let pub_key_bytes = public_jwk.decode_ed25519_bytes()?;

  let mut base_lines = Vec::with_capacity(parsed.components.len() + 1);
  for component in &parsed.components {
    let value = match component.as_str() {
      "@authority" => authority.trim().to_ascii_lowercase(),
      "@method" => method
        .ok_or_else(|| VerifyError::MissingComponent("@method".to_owned()))?
        .trim()
        .to_ascii_uppercase(),
      "@path" => path
        .ok_or_else(|| VerifyError::MissingComponent("@path".to_owned()))?
        .to_owned(),
      other if other.starts_with('@') => {
        return Err(VerifyError::MissingComponent(other.to_owned()));
      },
      header_name => {
        lookup_header(headers, header_name).ok_or_else(|| VerifyError::MissingComponent(header_name.to_owned()))?
      },
    };
    base_lines.push(format!("\"{component}\": {value}"));
  }
  base_lines.push(format!("\"@signature-params\": {}", parsed.raw_params));
  let signature_base = base_lines.join("\n");

  UnparsedPublicKey::new(&ED25519, &pub_key_bytes)
    .verify(signature_base.as_bytes(), &raw_sig)
    .map_err(|_| VerifyError::InvalidSignature)
}

// ── Key parsing & encoding helpers ─────────────────────────────────────────

fn encode_pkcs8_pem(der: &[u8]) -> String {
  let b64 = base64::engine::general_purpose::STANDARD.encode(der);
  let mut pem = String::with_capacity(b64.len() + 64);
  pem.push_str(PEM_PRIVATE_KEY_HEADER);
  pem.push('\n');
  for chunk in b64.as_bytes().chunks(64) {
    if let Ok(line) = std::str::from_utf8(chunk) {
      pem.push_str(line);
      pem.push('\n');
    }
  }
  pem.push_str(PEM_PRIVATE_KEY_FOOTER);
  pem.push('\n');
  pem
}

fn parse_ed25519_key_material(raw: &str) -> Result<Ed25519KeyPair, WebBotAuthError> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Err(WebBotAuthError::InvalidKey("private key material is empty".to_owned()));
  }

  if trimmed.contains(PEM_PRIVATE_KEY_HEADER) {
    let der = decode_pkcs8_pem(trimmed)?;
    return Ed25519KeyPair::from_pkcs8(&der)
      .or_else(|_| Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der))
      .map_err(|err| WebBotAuthError::InvalidKey(format!("rejected PKCS#8 Ed25519 key: {err}")));
  }

  // Also accept a raw 32-byte Ed25519 seed encoded as base64url (no padding)
  // or standard base64, for parity with environment-injected raw seeds.
  let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
    .decode(trimmed.as_bytes())
    .or_else(|_| base64::engine::general_purpose::STANDARD.decode(trimmed.as_bytes()))
    .map_err(|err| {
      WebBotAuthError::InvalidKey(format!(
        "expected PKCS#8 PEM private key or 32-byte base64url seed: {err}"
      ))
    })?;
  let seed: [u8; 32] = decoded.try_into().map_err(|vec: Vec<u8>| {
    WebBotAuthError::InvalidKey(format!(
      "expected 32-byte Ed25519 seed or PKCS#8 PEM, got {} raw bytes",
      vec.len()
    ))
  })?;
  key_pair_from_seed(&seed)
}

fn key_pair_from_seed(seed: &[u8; 32]) -> Result<Ed25519KeyPair, WebBotAuthError> {
  let mut pkcs8_v1 = [0_u8; 48];
  pkcs8_v1[..16].copy_from_slice(&ED25519_PKCS8_V1_PREFIX);
  pkcs8_v1[16..].copy_from_slice(seed);
  Ed25519KeyPair::from_pkcs8_maybe_unchecked(&pkcs8_v1)
    .map_err(|err| WebBotAuthError::InvalidKey(format!("rejected Ed25519 seed: {err}")))
}

fn decode_pkcs8_pem(pem: &str) -> Result<Vec<u8>, WebBotAuthError> {
  let (_, after_begin) = pem
    .split_once(PEM_PRIVATE_KEY_HEADER)
    .ok_or_else(|| WebBotAuthError::InvalidKey("missing PKCS#8 BEGIN PRIVATE KEY header".to_owned()))?;
  let (body, _) = after_begin
    .split_once(PEM_PRIVATE_KEY_FOOTER)
    .ok_or_else(|| WebBotAuthError::InvalidKey("missing PKCS#8 END PRIVATE KEY footer".to_owned()))?;
  let compact: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
  base64::engine::general_purpose::STANDARD
    .decode(compact.as_bytes())
    .map_err(|err| WebBotAuthError::InvalidKey(format!("invalid PKCS#8 PEM base64: {err}")))
}

// ── RFC 9421 / RFC 8941 formatting & parsing helpers ───────────────────────

fn extract_authority(url: &Url) -> Option<String> {
  let host = url.host_str()?.to_ascii_lowercase();
  if host.is_empty() {
    return None;
  }
  match url.port() {
    Some(port) => Some(format!("{host}:{port}")),
    None => Some(host),
  }
}

fn is_sf_string_safe(value: &str) -> bool {
  value.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

fn is_sf_key(key: &str) -> bool {
  let mut bytes = key.bytes();
  let Some(first) = bytes.next() else {
    return false;
  };
  let valid_first = first.is_ascii_lowercase() || first == b'*';
  valid_first && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.' | b'*'))
}

fn format_sf_string(value: &str) -> String {
  let mut out = String::with_capacity(value.len() + 2);
  out.push('"');
  for ch in value.chars() {
    if ch == '\\' || ch == '"' {
      out.push('\\');
    }
    out.push(ch);
  }
  out.push('"');
  out
}

fn lookup_header(headers: &[(String, String)], name: &str) -> Option<String> {
  let mut combined = Vec::new();
  for (k, v) in headers {
    if k.eq_ignore_ascii_case(name) {
      combined.push(v.trim());
    }
  }
  if combined.is_empty() {
    None
  } else {
    Some(combined.join(", "))
  }
}

struct ParsedSignatureInput {
  label: String,
  raw_params: String,
  components: Vec<String>,
  created: Option<u64>,
  expires: Option<u64>,
  keyid: Option<String>,
  alg: Option<String>,
}

fn parse_signature_input(header: &str) -> Result<ParsedSignatureInput, VerifyError> {
  // Split first dictionary entry from any subsequent comma-separated members,
  // ignoring commas inside quoted strings.
  let entry = first_sf_dictionary_member(header.trim());
  let (raw_label, raw_params_slice) = entry
    .split_once('=')
    .ok_or_else(|| VerifyError::MalformedHeader("Signature-Input missing '=' separator".to_owned()))?;
  let label = raw_label.trim();
  if !is_sf_key(label) {
    return Err(VerifyError::MalformedHeader(format!(
      "invalid Signature-Input label {label:?}"
    )));
  }

  let raw_params = raw_params_slice.trim();
  let after_open = raw_params
    .strip_prefix('(')
    .ok_or_else(|| VerifyError::MalformedHeader("Signature-Input missing '(' component list".to_owned()))?;
  let (components_section, params_tail) = split_until_closing_paren(after_open)?;

  let components = parse_component_identifiers(components_section)?;
  if components.is_empty() {
    return Err(VerifyError::MalformedHeader(
      "Signature-Input covered components list is empty".to_owned(),
    ));
  }

  let mut created = None;
  let mut expires = None;
  let mut keyid = None;
  let mut alg = None;

  for param in split_sf_params(params_tail) {
    let param = param.trim();
    if param.is_empty() {
      continue;
    }
    let Some((k, v)) = param.split_once('=') else {
      continue;
    };
    let key = k.trim();
    let val = v.trim();
    match key {
      "created" => {
        created = Some(
          val
            .parse::<u64>()
            .map_err(|_| VerifyError::MalformedHeader(format!("invalid created timestamp {val:?}")))?,
        );
      },
      "expires" => {
        expires = Some(
          val
            .parse::<u64>()
            .map_err(|_| VerifyError::MalformedHeader(format!("invalid expires timestamp {val:?}")))?,
        );
      },
      "keyid" => {
        keyid = Some(parse_sf_string(val)?);
      },
      "alg" => {
        alg = Some(parse_sf_string(val)?);
      },
      _ => {},
    }
  }

  Ok(ParsedSignatureInput {
    label: label.to_owned(),
    raw_params: raw_params.to_owned(),
    components,
    created,
    expires,
    keyid,
    alg,
  })
}

fn first_sf_dictionary_member(input: &str) -> &str {
  let mut in_quotes = false;
  let mut escaped = false;
  let mut in_parens = false;
  for (idx, ch) in input.char_indices() {
    if in_quotes {
      if escaped {
        escaped = false;
      } else if ch == '\\' {
        escaped = true;
      } else if ch == '"' {
        in_quotes = false;
      }
      continue;
    }
    match ch {
      '"' => in_quotes = true,
      '(' => in_parens = true,
      ')' => in_parens = false,
      ',' if !in_parens => return input.split_at(idx).0,
      _ => {},
    }
  }
  input
}

fn split_until_closing_paren(input: &str) -> Result<(&str, &str), VerifyError> {
  let mut in_quotes = false;
  let mut escaped = false;
  for (idx, ch) in input.char_indices() {
    if in_quotes {
      if escaped {
        escaped = false;
      } else if ch == '\\' {
        escaped = true;
      } else if ch == '"' {
        in_quotes = false;
      }
      continue;
    }
    match ch {
      '"' => in_quotes = true,
      ')' => {
        let (inside, rest) = input.split_at(idx);
        let tail = rest.strip_prefix(')').unwrap_or_default();
        return Ok((inside, tail));
      },
      _ => {},
    }
  }
  Err(VerifyError::MalformedHeader(
    "Signature-Input missing closing ')'".to_owned(),
  ))
}

fn parse_component_identifiers(section: &str) -> Result<Vec<String>, VerifyError> {
  let mut out = Vec::new();
  let mut chars = section.chars().peekable();
  while let Some(&ch) = chars.peek() {
    if ch.is_ascii_whitespace() {
      chars.next();
      continue;
    }
    if ch != '"' {
      return Err(VerifyError::MalformedHeader(format!(
        "expected quoted component identifier, found {ch:?}"
      )));
    }
    chars.next(); // consume opening quote
    let mut name = String::new();
    let mut closed = false;
    while let Some(c) = chars.next() {
      if c == '\\' {
        let escaped = chars.next().ok_or_else(|| {
          VerifyError::MalformedHeader("unterminated escape sequence in component identifier".to_owned())
        })?;
        name.push(escaped);
      } else if c == '"' {
        closed = true;
        break;
      } else {
        name.push(c);
      }
    }
    if !closed {
      return Err(VerifyError::MalformedHeader(
        "unterminated quoted component identifier".to_owned(),
      ));
    }
    // Skip any RFC 9421 component parameters (e.g. ;sf) if present on an identifier.
    while let Some(&next) = chars.peek() {
      if next.is_ascii_whitespace() {
        break;
      }
      chars.next();
    }
    out.push(name);
  }
  Ok(out)
}

fn split_sf_params(tail: &str) -> Vec<&str> {
  let mut parts = Vec::new();
  let mut in_quotes = false;
  let mut escaped = false;
  let mut start = 0;
  for (idx, ch) in tail.char_indices() {
    if in_quotes {
      if escaped {
        escaped = false;
      } else if ch == '\\' {
        escaped = true;
      } else if ch == '"' {
        in_quotes = false;
      }
      continue;
    }
    match ch {
      '"' => in_quotes = true,
      ';' => {
        if idx > start {
          parts.push(tail.split_at(idx).0.split_at(start).1);
        }
        start = idx + 1;
      },
      _ => {},
    }
  }
  if start < tail.len() {
    parts.push(tail.split_at(start).1);
  }
  parts
}

fn parse_sf_string(raw: &str) -> Result<String, VerifyError> {
  let inner = raw
    .strip_prefix('"')
    .and_then(|s| s.strip_suffix('"'))
    .ok_or_else(|| VerifyError::MalformedHeader(format!("expected RFC 8941 quoted string, got {raw:?}")))?;
  let mut out = String::with_capacity(inner.len());
  let mut chars = inner.chars();
  while let Some(ch) = chars.next() {
    if ch == '\\' {
      let next = chars
        .next()
        .ok_or_else(|| VerifyError::MalformedHeader("dangling backslash in RFC 8941 string".to_owned()))?;
      out.push(next);
    } else {
      out.push(ch);
    }
  }
  Ok(out)
}

fn extract_signature_bytes(header: &str, expected_label: &str) -> Result<[u8; 64], VerifyError> {
  for member in header.split(',') {
    let member = member.trim();
    let Some((label, value)) = member.split_once('=') else {
      continue;
    };
    if label.trim() != expected_label {
      continue;
    }
    let val = value.trim();
    let b64 = val.strip_prefix(':').and_then(|s| s.strip_suffix(':')).ok_or_else(|| {
      VerifyError::MalformedHeader(format!("Signature value for {expected_label:?} must be :base64:"))
    })?;
    let decoded = base64::engine::general_purpose::STANDARD
      .decode(b64.as_bytes())
      .map_err(|err| VerifyError::MalformedHeader(format!("invalid Signature base64: {err}")))?;
    let sig: [u8; 64] = decoded.try_into().map_err(|vec: Vec<u8>| {
      VerifyError::MalformedHeader(format!("expected 64-byte Ed25519 signature, got {} bytes", vec.len()))
    })?;
    return Ok(sig);
  }
  Err(VerifyError::MalformedHeader(format!(
    "Signature header missing entry for label {expected_label:?}"
  )))
}

#[cfg(test)]
mod tests {
  use super::*;

  const AGENT_URL: &str = "https://agent.example.com/.well-known/http-message-signatures-directory";

  fn test_config(pem: String, origins: Vec<&str>) -> WebBotAuthConfig {
    WebBotAuthConfig {
      private_key_pkcs8_pem: Some(pem),
      signature_agent: AGENT_URL.to_owned(),
      origins: origins.into_iter().map(str::to_owned).collect(),
      ..WebBotAuthConfig::default()
    }
  }

  fn to_header_vec(signed: &SignedHeaders) -> Vec<(String, String)> {
    signed
      .as_pairs()
      .into_iter()
      .map(|(k, v)| (k.to_owned(), v.to_owned()))
      .collect()
  }

  #[test]
  fn generate_keypair_and_round_trip_sign_verify() {
    let kp = WebBotAuthSigner::generate_keypair().expect("generate keypair");
    assert!(kp.private_key_pkcs8_pem.starts_with(PEM_PRIVATE_KEY_HEADER));
    assert_eq!(kp.public_jwk.kty, "OKP");
    assert_eq!(kp.public_jwk.crv, "Ed25519");
    assert_eq!(kp.public_jwk.key_use.as_deref(), Some("sig"));
    assert_eq!(kp.public_jwk.kid, kp.public_jwk.thumbprint());

    let cfg = test_config(kp.private_key_pkcs8_pem.clone(), vec!["https://app.example.com"]);
    let signer = WebBotAuthSigner::from_config(&cfg).expect("build signer");
    assert_eq!(signer.key_id(), kp.public_jwk.kid);

    let out = signer
      .sign_request_at(
        "https://app.example.com/api/items",
        "GET",
        1_700_000_000,
        "test-nonce-123",
      )
      .expect("allowlisted origin should be signed");

    assert_eq!(out.signature_agent, format!("\"{AGENT_URL}\""));
    assert!(out.signature_input.starts_with(
      "sig1=(\"@authority\" \"signature-agent\");created=1700000000;expires=1700000300;nonce=\"test-nonce-123\";"
    ));
    assert!(out.signature_input.contains("alg=\"ed25519\""));
    assert!(out.signature_input.contains("tag=\"web-bot-auth\""));
    assert!(out.signature.starts_with("sig1=:"));
    assert!(out.signature.ends_with(':'));

    let headers = to_header_vec(&out);
    verify_request("app.example.com", &headers, signer.public_jwk(), 1_700_000_100).expect("signature should verify");
  }

  #[test]
  fn non_allowlisted_origins_are_never_signed() {
    let kp = WebBotAuthSigner::generate_keypair().expect("generate keypair");
    let cfg = test_config(
      kp.private_key_pkcs8_pem,
      vec!["https://app.example.com", "https://*.trusted.example"],
    );
    let signer = WebBotAuthSigner::from_config(&cfg).expect("build signer");

    assert!(signer.sign_request("https://app.example.com/home", "GET").is_some());
    assert!(signer.sign_request("https://app.example.com:443/home", "GET").is_some());
    assert!(signer.sign_request("https://api.trusted.example/v1", "POST").is_some());

    // Third-party, wrong scheme, wrong port, or apex mismatch must return None.
    assert!(signer.sign_request("https://third-party.evil/track", "GET").is_none());
    assert!(
      signer
        .sign_request("http://app.example.com/downgraded", "GET")
        .is_none()
    );
    assert!(
      signer
        .sign_request("https://app.example.com:8443/other-port", "GET")
        .is_none()
    );
    assert!(signer.sign_request("https://trusted.example/apex", "GET").is_none());
    assert!(signer.sign_request("https://evil-trusted.example/", "GET").is_none());
  }

  #[test]
  fn empty_origins_fail_closed() {
    let kp = WebBotAuthSigner::generate_keypair().expect("generate keypair");
    let cfg = test_config(kp.private_key_pkcs8_pem, vec![]);
    let signer = WebBotAuthSigner::from_config(&cfg).expect("build signer");
    assert!(signer.sign_request("https://app.example.com/", "GET").is_none());
  }

  #[test]
  fn optional_method_and_path_components_round_trip() {
    let kp = WebBotAuthSigner::generate_keypair().expect("generate keypair");
    let mut cfg = test_config(kp.private_key_pkcs8_pem, vec!["https://api.example.com:8443"]);
    cfg.include_method = true;
    cfg.include_path = true;
    cfg.label = "bot1".to_owned();
    let signer = WebBotAuthSigner::from_config(&cfg).expect("build signer");

    let out = signer
      .sign_request_at(
        "https://API.EXAMPLE.COM:8443/v2/orders?limit=10",
        "post",
        1_700_000_000,
        "nonce-abc",
      )
      .expect("sign");

    assert!(
      out
        .signature_input
        .starts_with("bot1=(\"@authority\" \"signature-agent\" \"@method\" \"@path\");")
    );

    let headers = to_header_vec(&out);
    verify_request_with_context(
      "api.example.com:8443",
      Some("POST"),
      Some("/v2/orders"),
      &headers,
      signer.public_jwk(),
      1_700_000_050,
    )
    .expect("verify with method and path");

    // Wrong method or path must fail verification.
    let err = verify_request_with_context(
      "api.example.com:8443",
      Some("GET"),
      Some("/v2/orders"),
      &headers,
      signer.public_jwk(),
      1_700_000_050,
    )
    .unwrap_err();
    assert_eq!(err, VerifyError::InvalidSignature);

    let err = verify_request_with_context(
      "api.example.com:8443",
      Some("POST"),
      Some("/v2/other"),
      &headers,
      signer.public_jwk(),
      1_700_000_050,
    )
    .unwrap_err();
    assert_eq!(err, VerifyError::InvalidSignature);
  }

  #[test]
  fn verifier_rejects_expired_future_tampered_and_wrong_key() {
    let kp1 = WebBotAuthSigner::generate_keypair().expect("kp1");
    let kp2 = WebBotAuthSigner::generate_keypair().expect("kp2");
    let cfg = test_config(kp1.private_key_pkcs8_pem, vec!["https://app.example.com"]);
    let signer = WebBotAuthSigner::from_config(&cfg).expect("signer");

    let out = signer
      .sign_request_at("https://app.example.com/resource", "GET", 1_700_000_000, "n1")
      .expect("signed");
    let headers = to_header_vec(&out);

    // Expired
    assert_eq!(
      verify_request("app.example.com", &headers, signer.public_jwk(), 1_700_000_301).unwrap_err(),
      VerifyError::Expired {
        expires: 1_700_000_300,
        now: 1_700_000_301,
      }
    );

    // Not yet valid
    assert_eq!(
      verify_request("app.example.com", &headers, signer.public_jwk(), 1_699_999_999).unwrap_err(),
      VerifyError::NotYetValid {
        created: 1_700_000_000,
        now: 1_699_999_999,
      }
    );

    // Tampered authority
    assert_eq!(
      verify_request("other.example.com", &headers, signer.public_jwk(), 1_700_000_010).unwrap_err(),
      VerifyError::InvalidSignature
    );

    // Wrong key (different kid)
    assert_eq!(
      verify_request("app.example.com", &headers, &kp2.public_jwk, 1_700_000_010).unwrap_err(),
      VerifyError::KeyIdMismatch {
        expected: kp2.public_jwk.kid.clone(),
        actual: signer.key_id().to_owned(),
      }
    );

    // Wrong key with spoofed kid -> cryptographic mismatch
    let mut spoofed = kp2.public_jwk;
    spoofed.kid = signer.key_id().to_owned();
    assert_eq!(
      verify_request("app.example.com", &headers, &spoofed, 1_700_000_010).unwrap_err(),
      VerifyError::InvalidSignature
    );
  }

  #[test]
  fn rfc7638_thumbprint_and_raw_seed_loading() {
    // RFC 8037 Appendix A.1 Ed25519 test vector (seed -> public key -> thumbprint)
    let seed_b64 = "nWGxne_9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A";
    let expected_x = "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo";
    let seed_bytes: [u8; 32] = base64::engine::general_purpose::URL_SAFE_NO_PAD
      .decode(seed_b64)
      .expect("decode seed")
      .try_into()
      .expect("32 bytes");

    let cfg = WebBotAuthConfig {
      signature_agent: AGENT_URL.to_owned(),
      origins: vec!["https://app.example.com".to_owned()],
      ..WebBotAuthConfig::default()
    };
    let signer = WebBotAuthSigner::from_seed(&seed_bytes, &cfg).expect("from_seed");
    assert_eq!(signer.public_jwk().x, expected_x);

    // Also verify loading raw base64url seed through WebBotAuthConfig::private_key_pkcs8_pem
    let mut seed_cfg = cfg;
    seed_cfg.private_key_pkcs8_pem = Some(seed_b64.to_owned());
    let signer2 = WebBotAuthSigner::from_config(&seed_cfg).expect("from_config with raw seed");
    assert_eq!(signer2.public_jwk(), signer.public_jwk());

    // RFC 8037 Appendix A.3 expected thumbprint for this exact OKP key:
    // SHA-256({"crv":"Ed25519","kty":"OKP","x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"})
    assert_eq!(signer.key_id(), "kPrK_qmxVWaYVA9wwBF6Iuo3vVzz7TxHCTwXBygrS4k");
    assert_eq!(
      jwk_thumbprint(&signer.public_jwk().decode_ed25519_bytes().expect("decode")).expect("thumbprint"),
      "kPrK_qmxVWaYVA9wwBF6Iuo3vVzz7TxHCTwXBygrS4k"
    );
  }

  #[test]
  fn format_jwk_directory_produces_standard_keys_json() {
    let kp = WebBotAuthSigner::generate_keypair().expect("kp");
    let json_text = format_jwk_directory(std::slice::from_ref(&kp.public_jwk));
    let parsed: serde_json::Value = serde_json::from_str(&json_text).expect("valid json");
    let keys = parsed["keys"].as_array().expect("keys array");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0]["kty"], "OKP");
    assert_eq!(keys[0]["crv"], "Ed25519");
    assert_eq!(keys[0]["x"], kp.public_jwk.x);
    assert_eq!(keys[0]["kid"], kp.public_jwk.kid);
    assert_eq!(keys[0]["use"], "sig");
  }

  #[test]
  fn debug_implementations_redact_private_keys() {
    let kp = WebBotAuthSigner::generate_keypair().expect("kp");
    let secret_fragment = kp.private_key_pkcs8_pem.lines().nth(1).expect("base64 line").to_owned();

    let kp_debug = format!("{kp:?}");
    assert!(!kp_debug.contains(&secret_fragment), "{kp_debug}");
    assert!(kp_debug.contains("[REDACTED]"), "{kp_debug}");

    let cfg = test_config(kp.private_key_pkcs8_pem, vec!["https://app.example.com"]);
    let cfg_debug = format!("{cfg:?}");
    assert!(!cfg_debug.contains(&secret_fragment), "{cfg_debug}");
    assert!(cfg_debug.contains("[REDACTED]"), "{cfg_debug}");

    let signer = WebBotAuthSigner::from_config(&cfg).expect("signer");
    let signer_debug = format!("{signer:?}");
    assert!(!signer_debug.contains(&secret_fragment), "{signer_debug}");
    assert!(signer_debug.contains("[REDACTED]"), "{signer_debug}");
  }

  #[test]
  fn config_validation_enforces_limits_and_https_agent() {
    let kp = WebBotAuthSigner::generate_keypair().expect("kp");

    // HTTP signature_agent rejected
    let mut cfg = test_config(kp.private_key_pkcs8_pem.clone(), vec!["https://app.example.com"]);
    cfg.signature_agent = "http://agent.example.com/.well-known/http-message-signatures-directory".to_owned();
    assert!(WebBotAuthSigner::from_config(&cfg).is_err());

    // validity_secs > 3600 rejected
    let mut cfg = test_config(kp.private_key_pkcs8_pem.clone(), vec!["https://app.example.com"]);
    cfg.validity_secs = MAX_VALIDITY_SECS + 1;
    assert!(WebBotAuthSigner::from_config(&cfg).is_err());

    // validity_secs == 0 rejected
    cfg.validity_secs = 0;
    assert!(WebBotAuthSigner::from_config(&cfg).is_err());

    // Invalid RFC 8941 label rejected
    let mut cfg = test_config(kp.private_key_pkcs8_pem, vec!["https://app.example.com"]);
    cfg.label = "SIG1".to_owned();
    assert!(WebBotAuthSigner::from_config(&cfg).is_err());
  }

  #[test]
  fn loads_pkcs8_pem_from_file_path() {
    let kp = WebBotAuthSigner::generate_keypair().expect("kp");
    let dir = tempfile::tempdir().expect("tempdir");
    let key_path = dir.path().join("bot.pem");
    std::fs::write(&key_path, &kp.private_key_pkcs8_pem).expect("write pem");

    let cfg = WebBotAuthConfig {
      private_key_path: Some(key_path),
      signature_agent: AGENT_URL.to_owned(),
      origins: vec!["https://app.example.com".to_owned()],
      ..WebBotAuthConfig::default()
    };
    let signer = WebBotAuthSigner::from_config(&cfg).expect("load from path");
    assert_eq!(signer.public_jwk(), &kp.public_jwk);
  }

  #[tokio::test]
  async fn browser_context_web_bot_auth_route_signs_allowlisted_and_fails_closed_elsewhere() {
    use crate::route::{InterceptedRequest, RouteAction, run_route_chain};
    use rustc_hash::FxHashMap;
    use std::sync::Arc;

    let kp = WebBotAuthSigner::generate_keypair().expect("kp");
    let cfg = test_config(kp.private_key_pkcs8_pem, vec!["https://app.example.com"]);
    let signer = Arc::new(WebBotAuthSigner::from_config(&cfg).expect("signer"));
    let routes = tokio::sync::RwLock::new(vec![build_web_bot_auth_route(Arc::clone(&signer))]);

    // 1. Allowlisted origin receives verifiable RFC 9421 headers.
    let mut initial_headers = FxHashMap::default();
    initial_headers.insert("accept".to_owned(), "application/json".to_owned());
    let allowed_req = InterceptedRequest {
      request_id: "r1".to_owned(),
      url: "https://app.example.com/api/items".to_owned(),
      method: "GET".to_owned(),
      headers: initial_headers,
      post_data: None,
      resource_type: crate::network::ResourceType::Fetch,
    };
    let action = run_route_chain(&routes, allowed_req).await;
    let headers = match action {
      RouteAction::Continue(overrides) => overrides.headers.expect("signed headers"),
      other => panic!("expected Continue, got {other:?}"),
    };
    assert!(headers.iter().any(|(k, v)| k == "accept" && v == "application/json"));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("now").as_secs();
    verify_request("app.example.com", &headers, signer.public_jwk(), now).expect("RFC 9421 signature must verify");

    // 2. Non-allowlisted origin is NOT signed, and stale signature headers are stripped (fail-closed).
    let mut stale_headers = FxHashMap::default();
    stale_headers.insert("signature".to_owned(), "sig1=:stale:".to_owned());
    stale_headers.insert("signature-input".to_owned(), "sig1=()".to_owned());
    stale_headers.insert("signature-agent".to_owned(), "\"https://stale.example\"".to_owned());
    stale_headers.insert("x-keep".to_owned(), "yes".to_owned());
    let denied_req = InterceptedRequest {
      request_id: "r2".to_owned(),
      url: "https://thirdparty.org/tracker".to_owned(),
      method: "GET".to_owned(),
      headers: stale_headers,
      post_data: None,
      resource_type: crate::network::ResourceType::Fetch,
    };
    let denied_action = run_route_chain(&routes, denied_req).await;
    let denied_headers = match denied_action {
      RouteAction::Continue(overrides) => overrides.headers.expect("stripped headers"),
      other => panic!("expected Continue, got {other:?}"),
    };
    assert!(denied_headers.iter().any(|(k, v)| k == "x-keep" && v == "yes"));
    assert!(
      !denied_headers.iter().any(|(k, _)| is_web_bot_auth_header(k)),
      "non-allowlisted origin must never carry signature headers: {denied_headers:?}"
    );
  }
}
