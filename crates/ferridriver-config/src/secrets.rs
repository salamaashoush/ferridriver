//! Secret sources and origin-scoped blind injection configuration (`[secrets]`).

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use ferridriver::secret_fill::{ScopedSecretStore, SecretHeaderBinding};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

/// Configuration for one origin-scoped secret under `[secrets.scoped.<NAME>]`.
///
/// ```toml
/// [secrets.scoped.APP_PASSWORD]
/// env = "APP_PASSWORD"
/// origins = ["https://app.example.com", "https://*.example.com"]
/// ```
#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScopedSecretConfig {
  /// Environment variable holding the secret value (preferred over inline
  /// `value`).
  pub env: Option<String>,
  /// Optional literal secret value (for ephemeral or local test configs).
  pub value: Option<String>,
  /// Origin patterns permitted to receive this secret (e.g.
  /// `"https://app.example.com"`, `"https://*.example.com"`).
  pub origins: Vec<String>,
}

impl fmt::Debug for ScopedSecretConfig {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("ScopedSecretConfig")
      .field("env", &self.env)
      .field("value", &self.value.as_ref().map(|_| "[REDACTED]"))
      .field("origins", &self.origins)
      .finish()
  }
}

/// Where the secret values come from.
///
/// Names, not values, live in the config document — a credential committed
/// next to the code it authenticates is the failure this is meant to reduce.
/// Both sources produce the same `name -> value` map; the responses that
/// carry them are redacted by name.
///
/// ```toml
/// [secrets]
/// file = ".env.secrets"
/// env = ["APP_PASSWORD", "API_TOKEN"]
///
/// [secrets.scoped.APP_PASSWORD]
/// env = "APP_PASSWORD"
/// origins = ["https://app.example.com", "https://*.example.com"]
/// ```
#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct SecretsConfig {
  /// A dotenv file (`NAME=value` per line) read at startup. Relative to
  /// the config file that declared it. A missing file is an error, not a
  /// silent empty map: an operator who names a secrets file and gets no
  /// redaction has to be told.
  pub file: Option<String>,
  /// Environment variable names whose values are secret. A name that is
  /// not set in the environment contributes nothing.
  pub env: Vec<String>,
  /// Optional origin-scoped secrets eligible for blind injection via
  /// `secrets.fill(selector, name)` and `secrets.fillTotp(selector, name)`.
  /// Every resolved scoped secret is also registered with the output redactor.
  pub scoped: BTreeMap<String, ScopedSecretConfig>,
  /// Optional origin/path/method-scoped network credential header bindings
  /// injected strictly at the `BrowserContext` egress boundary (`[[secrets.headers]]`).
  pub headers: Vec<SecretHeaderBinding>,
}

impl SecretsConfig {
  /// Resolve to the `name -> value` pairs, reading the dotenv file, the named
  /// environment variables, and every resolved `[secrets.scoped]` entry.
  ///
  /// # Errors
  ///
  /// Returns an error if a configured [`Self::file`] cannot be read or
  /// parsed.
  pub fn resolve(&self) -> anyhow::Result<Vec<(String, String)>> {
    let mut pairs = self.read_file_pairs()?;
    let file_map: FxHashMap<&str, &str> = pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();

    let mut env_pairs = Vec::new();
    for name in &self.env {
      if let Ok(value) = std::env::var(name) {
        env_pairs.push((name.clone(), value));
      }
    }

    let mut scoped_pairs = Vec::new();
    for (name, cfg) in &self.scoped {
      if let Some(value) = resolve_scoped_value(name, cfg, &file_map) {
        scoped_pairs.push((name.clone(), value));
      }
    }

    pairs.extend(env_pairs);
    pairs.extend(scoped_pairs);
    Ok(pairs)
  }

  /// Resolve `[secrets.scoped]` into a host-side [`ScopedSecretStore`].
  ///
  /// # Errors
  ///
  /// Returns an error if a configured [`Self::file`] cannot be read.
  pub fn resolve_scoped(&self) -> anyhow::Result<ScopedSecretStore> {
    let mut store = ScopedSecretStore::new();
    if self.scoped.is_empty() && self.headers.is_empty() {
      return Ok(store);
    }
    let file_pairs = self.read_file_pairs()?;
    let file_map: FxHashMap<&str, &str> = file_pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    for (name, cfg) in &self.scoped {
      if let Some(value) = resolve_scoped_value(name, cfg, &file_map) {
        store.insert(name.clone(), value, cfg.origins.clone());
      }
    }
    for binding in &self.headers {
      store.add_header_binding(binding.clone());
    }
    Ok(store)
  }

  fn read_file_pairs(&self) -> anyhow::Result<Vec<(String, String)>> {
    let Some(file) = self.file.as_deref() else {
      return Ok(Vec::new());
    };
    let path = PathBuf::from(shellexpand::tilde(file).into_owned());
    let text =
      std::fs::read_to_string(&path).map_err(|e| anyhow::anyhow!("[secrets] reading {}: {e}", path.display()))?;
    Ok(parse_dotenv(&text))
  }
}

fn resolve_scoped_value(name: &str, cfg: &ScopedSecretConfig, file_map: &FxHashMap<&str, &str>) -> Option<String> {
  if let Some(value) = &cfg.value {
    return Some(value.clone());
  }
  if let Some(env_name) = &cfg.env {
    return std::env::var(env_name).ok();
  }
  file_map
    .get(name)
    .map(|v| (*v).to_owned())
    .or_else(|| std::env::var(name).ok())
}

/// Parse the dotenv subset a secrets file needs: `NAME=value` per line,
/// `#` comments, an optional `export ` prefix, and single- or
/// double-quoted values (quotes stripped, no escape processing — a
/// credential is a literal).
pub(crate) fn parse_dotenv(text: &str) -> Vec<(String, String)> {
  let mut out = Vec::new();
  for line in text.lines() {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
      continue;
    }
    let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
    let Some((name, value)) = line.split_once('=') else {
      continue;
    };
    let name = name.trim();
    if name.is_empty() {
      continue;
    }
    let value = value.trim();
    let value = value
      .strip_prefix('"')
      .and_then(|v| v.strip_suffix('"'))
      .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
      .unwrap_or(value);
    out.push((name.to_string(), value.to_string()));
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn scoped_secret_config_debug_redacts_value() {
    let cfg = ScopedSecretConfig {
      env: None,
      value: Some("top-secret-password".to_owned()),
      origins: vec!["https://app.example.com".to_owned()],
    };
    let rendered = format!("{cfg:?}");
    assert!(!rendered.contains("top-secret-password"), "{rendered}");
    assert!(rendered.contains("[REDACTED]"), "{rendered}");
  }

  #[test]
  fn scoped_secrets_parse_from_toml_and_register_for_redaction() {
    let cfg: SecretsConfig = toml::from_str(
      r#"
[scoped.APP_PASSWORD]
value = "hunter2-scoped"
origins = ["https://app.example.com", "https://*.example.com"]
"#,
    )
    .expect("parse scoped secrets");

    let pairs = cfg.resolve().expect("resolve pairs");
    assert!(pairs.contains(&("APP_PASSWORD".to_owned(), "hunter2-scoped".to_owned())));

    let store = cfg.resolve_scoped().expect("resolve scoped store");
    assert_eq!(store.len(), 1);
    assert!(
      store
        .check_origin("APP_PASSWORD", "https://app.example.com/login")
        .is_ok()
    );
    assert!(store.check_origin("APP_PASSWORD", "https://evil.org/login").is_err());
    assert!(!format!("{store:?}").contains("hunter2-scoped"));
  }

  #[test]
  fn secret_header_bindings_parse_from_toml_into_scoped_store() {
    let cfg: SecretsConfig = toml::from_str(
      r#"
[scoped.API_TOKEN]
value = "tok-secret-12345"
origins = ["https://api.example.com"]

[[headers]]
origins = ["https://api.example.com"]
pathPrefix = "/v1"
methods = ["POST"]
headerName = "Authorization"
prefix = "Bearer "
secretName = "API_TOKEN"
"#,
    )
    .expect("parse secrets with header bindings");

    let store = cfg.resolve_scoped().expect("resolve scoped store");
    assert_eq!(store.header_bindings().len(), 1);
    let injected = store.headers_for_request("https://api.example.com/v1/items", "POST");
    assert_eq!(
      injected,
      vec![("Authorization".to_owned(), "Bearer tok-secret-12345".to_owned())]
    );
    assert_eq!(
      store.headers_for_request("https://api.example.com/v1/items", "GET"),
      Vec::<(String, String)>::new()
    );
  }
}
