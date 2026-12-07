//! Browser navigation egress policy configuration (`[browser.policy]`).

use ferridriver::navigation_policy::{DEFAULT_ALLOWED_SCHEMES, NavigationPolicy};
use serde::{Deserialize, Serialize};

/// Browser navigation egress policy loaded from `[browser.policy]` or
/// `[mcp.browser.policy]`.
///
/// ```toml
/// [browser.policy]
/// allowNavigate = ["example.com", "*.example.com"]
/// denyNavigate = ["admin.example.com"]
/// blockPrivateNetworks = true
/// allowSchemes = ["http", "https"]
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NavigationPolicyConfig {
  /// Host or URL allowlist patterns (`example.com`, `*.example.com`,
  /// `host:port`, `https://app.example.com/**`). Empty allows all non-denied
  /// hosts.
  #[serde(alias = "allow_navigate")]
  pub allow_navigate: Vec<String>,
  /// Host or URL denylist patterns. Always takes precedence over
  /// [`Self::allow_navigate`].
  #[serde(alias = "deny_navigate")]
  pub deny_navigate: Vec<String>,
  /// Block navigations to loopback, RFC 1918, CGNAT, link-local / cloud
  /// metadata, IPv6 ULA, IPv4-mapped IPv6, NAT64, 6to4, and
  /// `localhost` / `*.localhost`.
  #[serde(alias = "block_private_networks")]
  pub block_private_networks: bool,
  /// Permitted URL schemes. Defaults to `["http", "https"]`. `about:blank` is
  /// always permitted for initial blank tab creation.
  #[serde(alias = "allow_schemes")]
  pub allow_schemes: Vec<String>,
}

impl Default for NavigationPolicyConfig {
  fn default() -> Self {
    Self {
      allow_navigate: Vec::new(),
      deny_navigate: Vec::new(),
      block_private_networks: false,
      allow_schemes: DEFAULT_ALLOWED_SCHEMES.iter().map(|s| (*s).to_owned()).collect(),
    }
  }
}

impl NavigationPolicyConfig {
  /// Lower this config section into the engine's [`NavigationPolicy`].
  #[must_use]
  pub fn to_policy(&self) -> NavigationPolicy {
    NavigationPolicy::new(
      self.allow_navigate.clone(),
      self.deny_navigate.clone(),
      self.block_private_networks,
      self.allow_schemes.clone(),
    )
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn defaults_allow_http_and_https_only() {
    let cfg = NavigationPolicyConfig::default();
    assert_eq!(cfg.allow_navigate, [] as [String; 0]);
    assert_eq!(cfg.deny_navigate, [] as [String; 0]);
    assert!(!cfg.block_private_networks);
    assert_eq!(cfg.allow_schemes, vec!["http", "https"]);
  }

  #[test]
  fn toml_deserialization_populates_default_schemes_when_omitted() {
    let cfg: NavigationPolicyConfig = toml::from_str(
      r#"
allowNavigate = ["example.com", "*.example.com"]
denyNavigate = ["admin.example.com"]
blockPrivateNetworks = true
"#,
    )
    .expect("parse navigation policy");
    assert_eq!(cfg.allow_navigate, vec!["example.com", "*.example.com"]);
    assert_eq!(cfg.deny_navigate, vec!["admin.example.com"]);
    assert!(cfg.block_private_networks);
    assert_eq!(cfg.allow_schemes, vec!["http", "https"]);

    let policy = cfg.to_policy();
    assert!(policy.check_url("https://app.example.com").is_ok());
    assert!(policy.check_url("https://admin.example.com").is_err());
    assert!(policy.check_url("http://127.0.0.1").is_err());
    assert!(policy.check_url("file:///etc/passwd").is_err());
  }
}
