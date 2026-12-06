//! RFC 9421 Web Bot Auth configuration (`[webBotAuth]`).

use std::fmt;
use std::path::{Path, PathBuf};

use ferridriver::web_bot_auth::{
  DEFAULT_LABEL, DEFAULT_TAG, DEFAULT_VALIDITY_SECS, WebBotAuthConfig, WebBotAuthSigner,
};
use serde::{Deserialize, Serialize};

/// Configuration under `[webBotAuth]` in `ferridriver.toml`.
///
/// ```toml
/// [webBotAuth]
/// enabled = true
/// signatureAgent = "https://agent.example.com/.well-known/http-message-signatures-directory"
/// privateKeyEnv = "WEB_BOT_AUTH_PRIVATE_KEY"
/// origins = ["https://app.example.com", "https://*.example.com"]
/// ```
///
/// [`fmt::Debug`] is implemented manually so inline private key material never
/// leaks into diagnostics.
#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WebBotAuthFileConfig {
  /// Enable RFC 9421 Web Bot Auth signing on matching [`Self::origins`].
  pub enabled: bool,
  /// HTTPS public key directory URL advertised in `Signature-Agent`.
  pub signature_agent: Option<String>,
  /// Optional `keyid` override. Defaults to the RFC 7638 JWK thumbprint of the
  /// configured Ed25519 key.
  pub key_id: Option<String>,
  /// Environment variable name holding a PKCS#8 PEM private key or 32-byte
  /// base64url Ed25519 seed (preferred over inline `privateKeyPem`).
  pub private_key_env: Option<String>,
  /// Filesystem path to a PKCS#8 PEM private key file (relative paths resolve
  /// against the declaring config file's directory when available).
  pub private_key_path: Option<String>,
  /// Optional inline PKCS#8 PEM private key (intended for ephemeral/local tests).
  pub private_key_pem: Option<String>,
  /// RFC 9421 signature dictionary label (default `"sig1"`).
  pub label: Option<String>,
  /// RFC 9421 `tag` parameter (default `"web-bot-auth"`).
  pub tag: Option<String>,
  /// Signature validity window in seconds (default `300`, max `3600`).
  pub validity_secs: Option<u64>,
  /// Also cover `"@method"` in the RFC 9421 signature base (default `false`).
  pub include_method: bool,
  /// Also cover `"@path"` in the RFC 9421 signature base (default `false`).
  pub include_path: bool,
  /// Allowlisted RFC 6454 origin patterns (e.g. `"https://app.example.com"`,
  /// `"https://*.example.com"`). Empty signs nothing (fail-closed).
  pub origins: Vec<String>,
}

impl fmt::Debug for WebBotAuthFileConfig {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("WebBotAuthFileConfig")
      .field("enabled", &self.enabled)
      .field("signature_agent", &self.signature_agent)
      .field("key_id", &self.key_id)
      .field("private_key_env", &self.private_key_env)
      .field("private_key_path", &self.private_key_path)
      .field("private_key_pem", &self.private_key_pem.as_ref().map(|_| "[REDACTED]"))
      .field("label", &self.label)
      .field("tag", &self.tag)
      .field("validity_secs", &self.validity_secs)
      .field("include_method", &self.include_method)
      .field("include_path", &self.include_path)
      .field("origins", &self.origins)
      .finish()
  }
}

impl WebBotAuthFileConfig {
  /// Validate structural settings when `[webBotAuth]` is enabled, without
  /// requiring runtime environment variables or key files to exist yet.
  ///
  /// # Errors
  ///
  /// Returns an error if `enabled = true` and metadata (`signatureAgent`,
  /// `label`, `tag`, `validitySecs`, `origins`) is invalid or no key source is
  /// configured.
  pub fn validate(&self) -> anyhow::Result<()> {
    if !self.enabled {
      return Ok(());
    }
    let key_sources = usize::from(self.private_key_pem.is_some())
      + usize::from(self.private_key_env.is_some())
      + usize::from(self.private_key_path.is_some());
    if key_sources == 0 {
      anyhow::bail!(
        "[webBotAuth]: set one of `privateKeyEnv`, `privateKeyPath`, or `privateKeyPem` when `enabled = true`"
      );
    }
    if key_sources > 1 {
      anyhow::bail!("[webBotAuth]: set only one of `privateKeyEnv`, `privateKeyPath`, or `privateKeyPem`");
    }
    let preview = self.to_metadata_config();
    preview
      .validate_metadata()
      .map_err(|e| anyhow::anyhow!("[webBotAuth]: {e}"))?;
    Ok(())
  }

  /// Resolve `[webBotAuth]` into a runtime [`WebBotAuthConfig`] ready to pass
  /// to [`ferridriver::http_client::HttpClientOptions`] or
  /// [`WebBotAuthSigner::from_config`]. Returns `Ok(None)` when disabled.
  ///
  /// # Errors
  ///
  /// Returns an error if `enabled = true` and validation fails or a configured
  /// `privateKeyEnv` variable is unset.
  pub fn resolve(&self, base_dir: Option<&Path>) -> anyhow::Result<Option<WebBotAuthConfig>> {
    if !self.enabled {
      return Ok(None);
    }
    self.validate()?;

    let mut cfg = self.to_metadata_config();
    if let Some(pem) = &self.private_key_pem {
      cfg.private_key_pkcs8_pem = Some(pem.clone());
    } else if let Some(env_name) = &self.private_key_env {
      let value = std::env::var(env_name)
        .map_err(|_| anyhow::anyhow!("[webBotAuth]: environment variable {env_name:?} is not set"))?;
      cfg.private_key_pkcs8_pem = Some(value);
    } else if let Some(raw_path) = &self.private_key_path {
      let expanded = shellexpand::tilde(raw_path);
      let path = PathBuf::from(expanded.as_ref());
      let resolved = if path.is_absolute() {
        path
      } else if let Some(dir) = base_dir {
        dir.join(path)
      } else {
        path
      };
      cfg.private_key_path = Some(resolved);
    }

    Ok(Some(cfg))
  }

  /// Resolve `[webBotAuth]` and construct a ready-to-use [`WebBotAuthSigner`].
  /// Returns `Ok(None)` when disabled.
  ///
  /// # Errors
  ///
  /// Returns an error if config resolution or key loading fails.
  pub fn build_signer(&self, base_dir: Option<&Path>) -> anyhow::Result<Option<WebBotAuthSigner>> {
    let Some(cfg) = self.resolve(base_dir)? else {
      return Ok(None);
    };
    let signer = WebBotAuthSigner::from_config(&cfg).map_err(|e| anyhow::anyhow!("[webBotAuth]: {e}"))?;
    Ok(Some(signer))
  }

  fn to_metadata_config(&self) -> WebBotAuthConfig {
    WebBotAuthConfig {
      key_id: self.key_id.clone(),
      private_key_pkcs8_pem: None,
      private_key_path: None,
      signature_agent: self.signature_agent.clone().unwrap_or_default(),
      label: self.label.clone().unwrap_or_else(|| DEFAULT_LABEL.to_owned()),
      tag: self.tag.clone().unwrap_or_else(|| DEFAULT_TAG.to_owned()),
      validity_secs: self.validity_secs.unwrap_or(DEFAULT_VALIDITY_SECS),
      origins: self.origins.clone(),
      include_method: self.include_method,
      include_path: self.include_path,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferridriver::web_bot_auth::verify_request;

  #[test]
  fn deserializes_camel_case_toml_and_builds_signer() {
    let kp = WebBotAuthSigner::generate_keypair().expect("generate keypair");
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("bot.pem"), &kp.private_key_pkcs8_pem).expect("write key");

    let doc: crate::FerridriverConfig = toml::from_str(
      r#"
[webBotAuth]
enabled = true
signatureAgent = "https://agent.example.com/.well-known/http-message-signatures-directory"
privateKeyPath = "./bot.pem"
label = "bot1"
tag = "web-bot-auth"
validitySecs = 600
includeMethod = true
origins = ["https://app.example.com", "https://*.example.com"]
"#,
    )
    .expect("parse ferridriver.toml");

    assert!(doc.web_bot_auth.enabled);
    assert_eq!(doc.web_bot_auth.label.as_deref(), Some("bot1"));
    assert_eq!(doc.web_bot_auth.validity_secs, Some(600));
    assert!(doc.web_bot_auth.include_method);
    assert!(!doc.web_bot_auth.include_path);
    assert_eq!(
      doc.web_bot_auth.origins,
      vec!["https://app.example.com", "https://*.example.com"]
    );

    let signer = doc
      .web_bot_auth
      .build_signer(Some(dir.path()))
      .expect("build signer")
      .expect("enabled signer");
    assert_eq!(signer.public_jwk(), &kp.public_jwk);

    let out = signer
      .sign_request_at("https://app.example.com/status", "GET", 1_700_000_000, "cfg-nonce")
      .expect("signed");
    let headers: Vec<(String, String)> = out
      .as_pairs()
      .into_iter()
      .map(|(k, v)| (k.to_owned(), v.to_owned()))
      .collect();
    ferridriver::web_bot_auth::verify_request_with_context(
      "app.example.com",
      Some("GET"),
      None,
      &headers,
      signer.public_jwk(),
      1_700_000_100,
    )
    .expect("verify signed headers");

    assert!(signer.sign_request("https://other.invalid/", "GET").is_none());
  }

  #[test]
  fn disabled_config_resolves_to_none() {
    let cfg = WebBotAuthFileConfig::default();
    assert!(cfg.validate().is_ok());
    assert!(cfg.resolve(None).expect("resolve").is_none());
    assert!(cfg.build_signer(None).expect("build").is_none());
  }

  #[test]
  fn debug_redacts_inline_private_key() {
    let kp = WebBotAuthSigner::generate_keypair().expect("kp");
    let secret_line = kp.private_key_pkcs8_pem.lines().nth(1).expect("line").to_owned();
    let cfg = WebBotAuthFileConfig {
      enabled: true,
      signature_agent: Some("https://agent.example.com/.well-known/http-message-signatures-directory".to_owned()),
      private_key_pem: Some(kp.private_key_pkcs8_pem),
      origins: vec!["https://app.example.com".to_owned()],
      ..WebBotAuthFileConfig::default()
    };
    let rendered = format!("{cfg:?}");
    assert!(!rendered.contains(&secret_line), "{rendered}");
    assert!(rendered.contains("[REDACTED]"), "{rendered}");

    let signer = cfg.build_signer(None).expect("build").expect("some");
    let out = signer
      .sign_request_at("https://app.example.com/", "GET", 1_700_000_000, "inline")
      .expect("signed");
    let headers: Vec<(String, String)> = out
      .as_pairs()
      .into_iter()
      .map(|(k, v)| (k.to_owned(), v.to_owned()))
      .collect();
    verify_request("app.example.com", &headers, signer.public_jwk(), 1_700_000_010).expect("verify");
  }

  #[test]
  fn validation_rejects_missing_or_multiple_key_sources_and_bad_validity() {
    let missing_key = WebBotAuthFileConfig {
      enabled: true,
      signature_agent: Some("https://agent.example.com/.well-known/http-message-signatures-directory".to_owned()),
      ..WebBotAuthFileConfig::default()
    };
    assert!(missing_key.validate().is_err());

    let both_keys = WebBotAuthFileConfig {
      enabled: true,
      signature_agent: Some("https://agent.example.com/.well-known/http-message-signatures-directory".to_owned()),
      private_key_env: Some("BOT_KEY".to_owned()),
      private_key_path: Some("./bot.pem".to_owned()),
      ..WebBotAuthFileConfig::default()
    };
    assert!(both_keys.validate().is_err());

    let too_long = WebBotAuthFileConfig {
      enabled: true,
      signature_agent: Some("https://agent.example.com/.well-known/http-message-signatures-directory".to_owned()),
      private_key_env: Some("BOT_KEY".to_owned()),
      validity_secs: Some(9_999),
      ..WebBotAuthFileConfig::default()
    };
    assert!(too_long.validate().is_err());
  }
}
