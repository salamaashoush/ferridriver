//! Browser navigation egress policy (`allow.navigate` / `deny.navigate` / `blockPrivateNetworks`).
//!
//! Validates target URLs against scheme rules, exact/wildcard host patterns
//! (with deny-wins precedence), and private/non-global network ranges (including
//! async DNS resolution checks for DNS-rebinding defense).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::error::FerriError;

/// Default permitted URL schemes when constructing a [`NavigationPolicy`].
pub const DEFAULT_ALLOWED_SCHEMES: &[&str] = &["http", "https"];

/// Default timeout for async DNS resolution when `block_private_networks` is enabled.
const DNS_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);

/// Error returned when a target URL violates a [`NavigationPolicy`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("navigation to {url} blocked by policy: {reason}")]
pub struct NavigationBlocked {
  /// The target URL that was rejected.
  pub url: String,
  /// Human-readable reason explaining which policy rule rejected the URL.
  pub reason: String,
}

impl NavigationBlocked {
  fn new(url: impl Into<String>, reason: impl Into<String>) -> Self {
    Self {
      url: url.into(),
      reason: reason.into(),
    }
  }
}

impl From<NavigationBlocked> for FerriError {
  fn from(err: NavigationBlocked) -> Self {
    Self::navigation(err.url, format!("blocked by navigation policy: {}", err.reason))
  }
}

/// Browser navigation egress policy evaluated before the browser touches a URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NavigationPolicy {
  /// Host or URL allowlist patterns (`example.com`, `*.example.com`,
  /// `example.com:8443`, `https://app.example.com/**`). Empty allows all
  /// non-denied hosts.
  pub allow_navigate: Vec<String>,
  /// Host or URL denylist patterns. Always takes precedence over
  /// [`Self::allow_navigate`].
  pub deny_navigate: Vec<String>,
  /// Block navigation to loopback, RFC 1918, CGNAT, link-local / cloud
  /// metadata, IPv6 ULA, IPv4-mapped IPv6, NAT64, 6to4, and
  /// `localhost` / `*.localhost`.
  pub block_private_networks: bool,
  /// Permitted URL schemes (default: `["http", "https"]`). `about:blank` is
  /// always permitted for initial blank tab creation.
  pub allow_schemes: Vec<String>,
}

impl Default for NavigationPolicy {
  fn default() -> Self {
    Self {
      allow_navigate: Vec::new(),
      deny_navigate: Vec::new(),
      block_private_networks: false,
      allow_schemes: DEFAULT_ALLOWED_SCHEMES.iter().map(|s| (*s).to_owned()).collect(),
    }
  }
}

impl NavigationPolicy {
  /// Construct a policy with the given rules.
  #[must_use]
  pub fn new(
    allow_navigate: Vec<String>,
    deny_navigate: Vec<String>,
    block_private_networks: bool,
    allow_schemes: Vec<String>,
  ) -> Self {
    Self {
      allow_navigate,
      deny_navigate,
      block_private_networks,
      allow_schemes,
    }
  }

  /// Synchronously validate `raw_url` against scheme rules, private-network
  /// literals/`localhost` rules, `deny_navigate`, and `allow_navigate`.
  ///
  /// # Errors
  ///
  /// Returns [`NavigationBlocked`] when the URL is malformed or violates any
  /// policy rule.
  pub fn check_url(&self, raw_url: &str) -> Result<(), NavigationBlocked> {
    let trimmed = raw_url.trim();
    if trimmed.eq_ignore_ascii_case("about:blank") {
      return Ok(());
    }

    let parsed = Url::parse(trimmed).map_err(|e| NavigationBlocked::new(trimmed, format!("invalid URL: {e}")))?;

    self.check_parsed_url(trimmed, &parsed)
  }

  /// Validate `raw_url` synchronously and, when [`Self::block_private_networks`]
  /// is enabled, resolve any domain hostname asynchronously and verify that
  /// every returned IP address is globally routable (DNS-rebinding defense).
  ///
  /// # Errors
  ///
  /// Returns [`NavigationBlocked`] when synchronous checks fail, DNS resolution
  /// fails or times out, or any resolved IP address belongs to a private or
  /// non-global range.
  pub async fn check_url_async(&self, raw_url: &str) -> Result<(), NavigationBlocked> {
    let trimmed = raw_url.trim();
    if trimmed.eq_ignore_ascii_case("about:blank") {
      return Ok(());
    }

    let parsed = Url::parse(trimmed).map_err(|e| NavigationBlocked::new(trimmed, format!("invalid URL: {e}")))?;
    self.check_parsed_url(trimmed, &parsed)?;

    if !self.block_private_networks {
      return Ok(());
    }

    let Some(Host::Domain(domain)) = parsed.host() else {
      // Literal IPv4/IPv6 addresses were already validated synchronously above.
      return Ok(());
    };

    let port = parsed.port_or_known_default().unwrap_or(80);
    let lookup_target = (domain.to_owned(), port);
    let resolved = tokio::time::timeout(DNS_LOOKUP_TIMEOUT, tokio::net::lookup_host(lookup_target))
      .await
      .map_err(|_| {
        NavigationBlocked::new(
          trimmed,
          format!(
            "DNS lookup for host \"{domain}\" timed out after {}ms while enforcing blockPrivateNetworks",
            DNS_LOOKUP_TIMEOUT.as_millis()
          ),
        )
      })?
      .map_err(|e| {
        NavigationBlocked::new(
          trimmed,
          format!("DNS lookup for host \"{domain}\" failed while enforcing blockPrivateNetworks: {e}"),
        )
      })?;

    let ips: Vec<IpAddr> = resolved.map(|addr| addr.ip()).collect();
    self.check_resolved_ips(trimmed, domain, &ips)
  }

  /// Validate a set of DNS-resolved IP addresses for `domain` against
  /// [`Self::block_private_networks`].
  ///
  /// # Errors
  ///
  /// Returns [`NavigationBlocked`] when [`Self::block_private_networks`] is
  /// enabled and `ips` is empty or contains any private/non-global IP address.
  pub fn check_resolved_ips(&self, raw_url: &str, domain: &str, ips: &[IpAddr]) -> Result<(), NavigationBlocked> {
    if !self.block_private_networks {
      return Ok(());
    }
    if ips.is_empty() {
      return Err(NavigationBlocked::new(
        raw_url,
        format!("host \"{domain}\" resolved to no IP addresses while enforcing blockPrivateNetworks"),
      ));
    }
    for &ip in ips {
      if is_private_ip(ip) {
        return Err(NavigationBlocked::new(
          raw_url,
          format!("host \"{domain}\" resolved to private/non-global IP address {ip} (blockPrivateNetworks is enabled)"),
        ));
      }
    }
    Ok(())
  }

  fn check_parsed_url(&self, raw_url: &str, parsed: &Url) -> Result<(), NavigationBlocked> {
    let scheme = parsed.scheme();
    if !self.allow_schemes.iter().any(|s| s.eq_ignore_ascii_case(scheme)) {
      let allowed = if self.allow_schemes.is_empty() {
        "none".to_owned()
      } else {
        self.allow_schemes.join(", ")
      };
      return Err(NavigationBlocked::new(
        raw_url,
        format!("scheme \"{scheme}\" is not allowed (allowed schemes: {allowed})"),
      ));
    }

    if self.block_private_networks {
      check_private_host(raw_url, parsed)?;
    }

    for pattern in &self.deny_navigate {
      if url_matches_rule(parsed, pattern) {
        return Err(NavigationBlocked::new(
          raw_url,
          format!("matched denyNavigate rule \"{pattern}\""),
        ));
      }
    }

    if !self.allow_navigate.is_empty() && !self.allow_navigate.iter().any(|p| url_matches_rule(parsed, p)) {
      let host_desc = parsed.host_str().unwrap_or("<no host>");
      return Err(NavigationBlocked::new(
        raw_url,
        format!("host \"{host_desc}\" did not match any allowNavigate rule"),
      ));
    }

    Ok(())
  }

  /// Synchronously validate a WebSocket target URL (`ws://` or `wss://`)
  /// against this policy. `ws` is permitted when `ws` or `http` is in
  /// `allow_schemes`; `wss` is permitted when `wss` or `https` is in
  /// `allow_schemes`. Host allow/deny rules and `block_private_networks`
  /// apply identically to HTTP(S) navigation.
  ///
  /// # Errors
  ///
  /// Returns [`NavigationBlocked`] when the URL is malformed or violates any
  /// policy rule.
  pub fn check_websocket_url(&self, raw_url: &str) -> Result<(), NavigationBlocked> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
      return Err(NavigationBlocked::new(raw_url, "empty WebSocket URL is not allowed"));
    }
    let parsed =
      Url::parse(trimmed).map_err(|e| NavigationBlocked::new(raw_url, format!("invalid WebSocket URL: {e}")))?;
    self.check_parsed_websocket_url(trimmed, &parsed)
  }

  /// Validate a WebSocket target URL (`ws://` or `wss://`) including async DNS
  /// resolution checks when [`Self::block_private_networks`] is enabled.
  ///
  /// # Errors
  ///
  /// Returns [`NavigationBlocked`] when the URL violates any policy rule or
  /// resolves to a private/non-global IP address.
  pub async fn check_websocket_url_async(&self, raw_url: &str) -> Result<(), NavigationBlocked> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
      return Err(NavigationBlocked::new(raw_url, "empty WebSocket URL is not allowed"));
    }
    let parsed =
      Url::parse(trimmed).map_err(|e| NavigationBlocked::new(raw_url, format!("invalid WebSocket URL: {e}")))?;
    self.check_parsed_websocket_url(trimmed, &parsed)?;

    if !self.block_private_networks {
      return Ok(());
    }
    let Some(Host::Domain(domain)) = parsed.host() else {
      return Ok(());
    };
    let port = parsed.port_or_known_default().unwrap_or(443);
    let lookup_future = tokio::net::lookup_host((domain, port));
    let resolved = tokio::time::timeout(DNS_LOOKUP_TIMEOUT, lookup_future)
      .await
      .map_err(|_| {
        NavigationBlocked::new(
          trimmed,
          format!("DNS resolution for WebSocket host \"{domain}\" timed out while enforcing blockPrivateNetworks"),
        )
      })?
      .map_err(|e| {
        NavigationBlocked::new(
          trimmed,
          format!("DNS resolution for WebSocket host \"{domain}\" failed while enforcing blockPrivateNetworks: {e}"),
        )
      })?;
    let ips: Vec<IpAddr> = resolved.map(|addr| addr.ip()).collect();
    self.check_resolved_ips(trimmed, domain, &ips)
  }

  fn check_parsed_websocket_url(&self, raw_url: &str, parsed: &Url) -> Result<(), NavigationBlocked> {
    let scheme = parsed.scheme().to_ascii_lowercase();
    let http_equiv_scheme = match scheme.as_str() {
      "ws" => "http",
      "wss" => "https",
      _ => {
        return Err(NavigationBlocked::new(
          raw_url,
          format!("WebSocket scheme \"{scheme}\" is not allowed (expected ws or wss)"),
        ));
      },
    };
    let scheme_allowed = self
      .allow_schemes
      .iter()
      .any(|s| s.eq_ignore_ascii_case(&scheme) || s.eq_ignore_ascii_case(http_equiv_scheme));
    if !scheme_allowed {
      return Err(NavigationBlocked::new(
        raw_url,
        format!("WebSocket scheme \"{scheme}\" is not permitted by allowSchemes"),
      ));
    }

    if self.block_private_networks {
      check_private_host(raw_url, parsed)?;
    }

    let mut http_equiv = parsed.clone();
    let _ = http_equiv.set_scheme(http_equiv_scheme);

    for pattern in &self.deny_navigate {
      if url_matches_rule(parsed, pattern) || url_matches_rule(&http_equiv, pattern) {
        return Err(NavigationBlocked::new(
          raw_url,
          format!("WebSocket matched denyNavigate rule \"{pattern}\""),
        ));
      }
    }

    if !self.allow_navigate.is_empty()
      && !self
        .allow_navigate
        .iter()
        .any(|p| url_matches_rule(parsed, p) || url_matches_rule(&http_equiv, p))
    {
      let host_desc = parsed.host_str().unwrap_or("<no host>");
      return Err(NavigationBlocked::new(
        raw_url,
        format!("WebSocket host \"{host_desc}\" did not match any allowNavigate rule"),
      ));
    }

    Ok(())
  }

  /// Merge a child context's policy onto this browser-level baseline policy so
  /// child options can tighten restrictions but never weaken or bypass `self`.
  #[must_use]
  pub fn merge_stricter(&self, child: &Self) -> Self {
    let block_private_networks = self.block_private_networks || child.block_private_networks;
    let allow_schemes: Vec<String> = self
      .allow_schemes
      .iter()
      .filter(|s| child.allow_schemes.iter().any(|cs| cs.eq_ignore_ascii_case(s)))
      .cloned()
      .collect();

    let mut deny_navigate = self.deny_navigate.clone();
    for rule in &child.deny_navigate {
      if !deny_navigate.iter().any(|existing| existing.eq_ignore_ascii_case(rule)) {
        deny_navigate.push(rule.clone());
      }
    }

    let allow_navigate = if self.allow_navigate.is_empty() {
      child.allow_navigate.clone()
    } else if child.allow_navigate.is_empty() {
      self.allow_navigate.clone()
    } else {
      // Keep only child allow rules that are themselves permitted by `self`;
      // if none qualify (e.g. child tried to widen or pivot to an unauthorized
      // host), retain `self.allow_navigate` so parent restrictions always hold.
      let narrowed: Vec<String> = child
        .allow_navigate
        .iter()
        .filter(|rule| rule_permitted_by_parent(rule, &self.allow_navigate))
        .cloned()
        .collect();
      if narrowed.is_empty() {
        self.allow_navigate.clone()
      } else {
        narrowed
      }
    };

    Self {
      allow_navigate,
      deny_navigate,
      block_private_networks,
      allow_schemes,
    }
  }
}

fn rule_permitted_by_parent(child_rule: &str, parent_rules: &[String]) -> bool {
  let trimmed = child_rule.trim();
  if trimmed.is_empty() || trimmed == "*" {
    return false;
  }
  if parent_rules.iter().any(|p| p.trim().eq_ignore_ascii_case(trimmed)) {
    return true;
  }
  // Wildcard child rules only pass if an exact match exists above (never let a
  // wildcard silently widen a narrower parent rule).
  if trimmed.contains('*') {
    return false;
  }
  let candidate_url = if trimmed.contains("://") {
    trimmed.to_owned()
  } else {
    format!("https://{trimmed}/")
  };
  let Ok(parsed) = Url::parse(&candidate_url) else {
    return false;
  };
  parent_rules.iter().any(|p| url_matches_rule(&parsed, p))
}

/// Returns `true` when `ip` belongs to a loopback, private, link-local,
/// CGNAT, ULA, multicast, reserved, IPv4-mapped, NAT64, 6to4, or other
/// non-globally-routable range.
#[must_use]
pub fn is_private_ip(ip: IpAddr) -> bool {
  match ip {
    IpAddr::V4(v4) => is_private_ipv4(v4),
    IpAddr::V6(v6) => is_private_ipv6(v6),
  }
}

fn is_private_ipv4(v4: Ipv4Addr) -> bool {
  let [a, b, c, _d] = v4.octets();
  // 0.0.0.0/8 (unspecified / "this network")
  a == 0
    // 10.0.0.0/8 (RFC 1918)
    || a == 10
    // 100.64.0.0/10 (RFC 6598 CGNAT / Shared Address Space)
    || (a == 100 && (b & 0b1100_0000) == 64)
    // 127.0.0.0/8 (loopback)
    || a == 127
    // 169.254.0.0/16 (link-local & cloud metadata IMDS 169.254.169.254)
    || (a == 169 && b == 254)
    // 172.16.0.0/12 (RFC 1918)
    || (a == 172 && (b & 0b1111_0000) == 16)
    // 192.0.0.0/24 (IETF protocol assignments)
    || (a == 192 && b == 0 && c == 0)
    // 192.0.2.0/24, 198.51.100.0/24, 203.0.113.0/24 (documentation)
    || v4.is_documentation()
    // 192.168.0.0/16 (RFC 1918)
    || (a == 192 && b == 168)
    // 198.18.0.0/15 (benchmarking)
    || (a == 198 && (b == 18 || b == 19))
    // 224.0.0.0/4 (multicast) and 240.0.0.0/4 (reserved / broadcast 255.255.255.255)
    || a >= 224
}

fn is_private_ipv6(v6: Ipv6Addr) -> bool {
  let seg = v6.segments();

  // ::/96 (unspecified ::, loopback ::1, and deprecated IPv4-compatible ::a.b.c.d)
  if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0 {
    return true;
  }

  // ::ffff:0:0/96 (IPv4-mapped IPv6)
  if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0xffff {
    return true;
  }

  // ::ffff:0:0:0/96 (IPv4-translated, RFC 2765)
  if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0xffff && seg[5] == 0 {
    return true;
  }

  // 64:ff9b::/96 (NAT64 well-known prefix, RFC 6052) and 64:ff9b:1::/48 (NAT64 local-use, RFC 8215)
  if seg[0] == 0x0064 && seg[1] == 0xff9b {
    if seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0 {
      return true;
    }
    if seg[2] == 0x0001 {
      return true;
    }
  }

  // 100::/64 (discard-only prefix, RFC 6666)
  if seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 {
    return true;
  }

  // 2001:db8::/32 (documentation, RFC 3849)
  if seg[0] == 0x2001 && seg[1] == 0x0db8 {
    return true;
  }

  // 2002::/16 (6to4 tunneling, RFC 3056 / deprecated RFC 7526)
  if seg[0] == 0x2002 {
    return true;
  }

  // fc00::/7 (Unique Local Addresses, RFC 4193)
  if (seg[0] & 0xfe00) == 0xfc00 {
    return true;
  }

  // fe80::/10 (link-local unicast) and fec0::/10 (deprecated site-local)
  if (seg[0] & 0xffc0) == 0xfe80 || (seg[0] & 0xffc0) == 0xfec0 {
    return true;
  }

  // ff00::/8 (multicast)
  if (seg[0] & 0xff00) == 0xff00 {
    return true;
  }

  false
}

fn check_private_host(raw_url: &str, parsed: &Url) -> Result<(), NavigationBlocked> {
  match parsed.host() {
    Some(Host::Ipv4(v4)) => {
      if is_private_ipv4(v4) {
        return Err(NavigationBlocked::new(
          raw_url,
          format!("private/non-global IPv4 address {v4} is blocked (blockPrivateNetworks is enabled)"),
        ));
      }
    },
    Some(Host::Ipv6(v6)) => {
      if is_private_ipv6(v6) {
        return Err(NavigationBlocked::new(
          raw_url,
          format!("private/non-global IPv6 address [{v6}] is blocked (blockPrivateNetworks is enabled)"),
        ));
      }
    },
    Some(Host::Domain(domain)) => {
      let normalized = normalize_host(domain);
      if is_localhost_name(&normalized) {
        return Err(NavigationBlocked::new(
          raw_url,
          format!("local hostname \"{domain}\" is blocked (blockPrivateNetworks is enabled)"),
        ));
      }
      if let Ok(ip) = normalized.parse::<IpAddr>()
        && is_private_ip(ip)
      {
        return Err(NavigationBlocked::new(
          raw_url,
          format!("private/non-global IP address {ip} is blocked (blockPrivateNetworks is enabled)"),
        ));
      }
    },
    None => {},
  }
  Ok(())
}

fn normalize_host(host: &str) -> String {
  let trimmed = host.trim();
  let unbracketed = trimmed
    .strip_prefix('[')
    .and_then(|s| s.strip_suffix(']'))
    .unwrap_or(trimmed);
  unbracketed.trim_end_matches('.').to_ascii_lowercase()
}

fn is_localhost_name(normalized_host: &str) -> bool {
  normalized_host == "localhost"
    || normalized_host.ends_with(".localhost")
    || normalized_host == "ip6-localhost"
    || normalized_host == "ip6-loopback"
}

fn url_matches_rule(url: &Url, raw_rule: &str) -> bool {
  let rule = raw_rule.trim();
  if rule.is_empty() {
    return false;
  }
  if rule == "*" {
    return true;
  }

  let (rule_scheme, rest) = match rule.split_once("://") {
    Some((scheme, after)) => (Some(scheme.to_ascii_lowercase()), after),
    None => (None, rule),
  };

  if let Some(ref expected_scheme) = rule_scheme
    && expected_scheme != "*"
    && !url.scheme().eq_ignore_ascii_case(expected_scheme)
  {
    return false;
  }

  let (authority, path_pattern) = match rest.split_once('/') {
    Some((auth, path_tail)) => (auth, Some(format!("/{path_tail}"))),
    None => (rest, None),
  };

  let Some((rule_host, rule_port)) = split_authority(authority) else {
    return false;
  };

  let Some(url_host_raw) = url.host_str() else {
    return false;
  };
  let url_host = normalize_host(url_host_raw);

  if !host_matches_pattern(&url_host, &rule_host) {
    return false;
  }

  // Port matching:
  // - Explicit port on the rule (`example.com:8443`, `https://example.com:8443`)
  //   must match the URL's effective port.
  // - If a scheme was explicitly given on the rule without a port
  //   (`https://example.com`), match the scheme's default port so origin-scoped
  //   rules don't accidentally match arbitrary non-standard ports.
  // - If neither scheme nor port was given (`example.com`, `*.example.com`),
  //   match any port.
  let expected_port = rule_port.or_else(|| rule_scheme.as_deref().and_then(default_port_for_scheme));
  if let Some(port) = expected_port
    && url.port_or_known_default() != Some(port)
  {
    return false;
  }

  if let Some(ref pat) = path_pattern
    && !path_matches_glob(url.path(), pat)
  {
    return false;
  }

  true
}

fn default_port_for_scheme(scheme: &str) -> Option<u16> {
  match scheme {
    "http" | "ws" => Some(80),
    "https" | "wss" => Some(443),
    _ => None,
  }
}

fn split_authority(authority: &str) -> Option<(String, Option<u16>)> {
  let authority = authority.trim();
  if authority.is_empty() {
    return None;
  }
  // Bracketed IPv6 literal, optionally followed by `:port`.
  if let Some(after_open) = authority.strip_prefix('[') {
    let (ipv6_str, tail) = after_open.split_once(']')?;
    let host = normalize_host(ipv6_str);
    if tail.is_empty() {
      return Some((host, None));
    }
    let port_str = tail.strip_prefix(':')?;
    let port = port_str.parse::<u16>().ok()?;
    return Some((host, Some(port)));
  }

  if let Some((host_part, port_part)) = authority.rsplit_once(':')
    && !host_part.contains(':')
    && let Ok(port) = port_part.parse::<u16>()
  {
    return Some((normalize_host(host_part), Some(port)));
  }

  Some((normalize_host(authority), None))
}

fn host_matches_pattern(url_host: &str, rule_host: &str) -> bool {
  if rule_host == "*" {
    return true;
  }
  if let Some(suffix) = rule_host.strip_prefix("*.") {
    if suffix.is_empty() || suffix.contains('*') {
      return false;
    }
    // Subdomain-only match: `*.example.com` matches `sub.example.com` and
    // `a.b.example.com`, but NOT bare `example.com` or `evil-example.com`.
    return url_host.len() > suffix.len() + 1
      && url_host.ends_with(suffix)
      && url_host
        .strip_suffix(suffix)
        .is_some_and(|prefix| prefix.ends_with('.'));
  }
  url_host == rule_host
}

fn path_matches_glob(path: &str, pattern: &str) -> bool {
  if pattern == "/**" || pattern == "/*" || pattern == "*" {
    return true;
  }
  if let Some(prefix) = pattern.strip_suffix("/**") {
    return path == prefix
      || path
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
  }
  if let Some(prefix) = pattern.strip_suffix("/*") {
    return path
      .strip_prefix(prefix)
      .and_then(|rest| rest.strip_prefix('/'))
      .is_some_and(|seg| !seg.contains('/'));
  }
  if !pattern.contains('*') {
    return path == pattern;
  }
  wildcard_match(path, pattern)
}

/// Simple `*`-glob matching without regex compilation or string slicing.
fn wildcard_match(text: &str, pattern: &str) -> bool {
  let text_chars: Vec<char> = text.chars().collect();
  let pat_chars: Vec<char> = pattern.chars().collect();
  let (mut text_idx, mut pat_idx) = (0usize, 0usize);
  let mut star_pat_idx: Option<usize> = None;
  let mut star_text_idx = 0usize;

  while text_idx < text_chars.len() {
    if pat_idx < pat_chars.len() && pat_chars[pat_idx] == text_chars[text_idx] {
      text_idx += 1;
      pat_idx += 1;
    } else if pat_idx < pat_chars.len() && pat_chars[pat_idx] == '*' {
      star_pat_idx = Some(pat_idx);
      star_text_idx = text_idx;
      pat_idx += 1;
    } else if let Some(saved_pat) = star_pat_idx {
      pat_idx = saved_pat + 1;
      star_text_idx += 1;
      text_idx = star_text_idx;
    } else {
      return false;
    }
  }
  while pat_idx < pat_chars.len() && pat_chars[pat_idx] == '*' {
    pat_idx += 1;
  }
  pat_idx == pat_chars.len()
}

/// Build the pair of internal `BrowserContext` route guards enforcing `policy`
/// across navigations, clicks, 3xx redirects, iframes, and subresource requests:
///
/// 1. [`crate::route::RouteScope::InternalGuard`] validates every intercepted
///    request before any user route runs (blocking denied schemes, hosts, and
///    private/IMDS targets fail-closed).
/// 2. [`crate::route::RouteScope::InternalEgress`] re-validates the final URL
///    after user routes complete so a user route calling
///    `route.continue({ url: ... })` cannot bypass the context's policy.
#[must_use]
pub fn build_navigation_policy_routes(policy: NavigationPolicy) -> [crate::route::RegisteredRoute; 2] {
  let policy = std::sync::Arc::new(policy);

  let make_handler = |policy: std::sync::Arc<NavigationPolicy>| -> crate::route::RouteHandler {
    std::sync::Arc::new(move |route: crate::route::Route| {
      let policy = std::sync::Arc::clone(&policy);
      let url = route.intercepted().url.clone();
      match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
          handle.spawn(async move {
            match policy.check_url_async(&url).await {
              Ok(()) => route.answer(crate::route::RouteAction::pass()),
              Err(blocked) => {
                tracing::warn!(
                  target: "ferridriver::navigation_policy",
                  url = %blocked.url,
                  reason = %blocked.reason,
                  "request blocked by BrowserContext NavigationPolicy"
                );
                route.answer(crate::route::AbortReason::BlockedByClient);
              },
            }
          });
        },
        Err(_) => match policy.check_url(&url) {
          Ok(()) => route.answer(crate::route::RouteAction::pass()),
          Err(_) => route.answer(crate::route::AbortReason::BlockedByClient),
        },
      }
    })
  };

  let guard = crate::route::RegisteredRoute::internal_guard(
    crate::url_matcher::UrlMatcher::any(),
    make_handler(std::sync::Arc::clone(&policy)),
  );
  let egress =
    crate::route::RegisteredRoute::internal_egress(crate::url_matcher::UrlMatcher::any(), make_handler(policy));
  [guard, egress]
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::net::{Ipv4Addr, Ipv6Addr};

  fn private_blocking_policy() -> NavigationPolicy {
    NavigationPolicy {
      block_private_networks: true,
      ..NavigationPolicy::default()
    }
  }

  #[test]
  fn scheme_validation_defaults_to_http_and_https_plus_about_blank() {
    let policy = NavigationPolicy::default();
    assert!(policy.check_url("https://example.com/path").is_ok());
    assert!(policy.check_url("http://example.com").is_ok());
    assert!(policy.check_url("about:blank").is_ok());
    assert!(policy.check_url("ABOUT:BLANK").is_ok());

    let file_err = policy.check_url("file:///etc/passwd").expect_err("file blocked");
    assert!(file_err.reason.contains("file"), "{file_err}");
    let js_err = policy.check_url("javascript:alert(1)").expect_err("javascript blocked");
    assert!(js_err.reason.contains("javascript"), "{js_err}");
    let data_err = policy
      .check_url("data:text/html,<h1>hi</h1>")
      .expect_err("data blocked");
    assert!(data_err.reason.contains("data"), "{data_err}");
  }

  #[test]
  fn custom_allow_schemes_restricts_to_https_only() {
    let policy = NavigationPolicy {
      allow_schemes: vec!["https".to_owned()],
      ..NavigationPolicy::default()
    };
    assert!(policy.check_url("https://example.com").is_ok());
    assert!(policy.check_url("about:blank").is_ok());
    assert!(policy.check_url("http://example.com").is_err());
  }

  #[test]
  fn exact_wildcard_port_and_deny_wins_matching() {
    let policy = NavigationPolicy {
      allow_navigate: vec![
        "example.com".to_owned(),
        "*.example.com".to_owned(),
        "api.partner.io:8443".to_owned(),
      ],
      deny_navigate: vec!["admin.example.com".to_owned(), "*.internal.example.com".to_owned()],
      block_private_networks: false,
      allow_schemes: vec!["http".to_owned(), "https".to_owned()],
    };

    assert!(policy.check_url("https://example.com/home").is_ok());
    assert!(policy.check_url("https://EXAMPLE.COM./home").is_ok());
    assert!(policy.check_url("https://app.example.com/").is_ok());
    assert!(policy.check_url("https://a.b.example.com/").is_ok());
    assert!(policy.check_url("https://api.partner.io:8443/v1").is_ok());

    // Wrong port for host:port rule.
    assert!(policy.check_url("https://api.partner.io/v1").is_err());
    assert!(policy.check_url("https://api.partner.io:9000/v1").is_err());

    // Deny wins over allow.
    let deny_err = policy
      .check_url("https://admin.example.com/settings")
      .expect_err("deny must win");
    assert!(deny_err.reason.contains("denyNavigate"), "{deny_err}");
    assert!(policy.check_url("https://db.internal.example.com/").is_err());

    // Lookalike suffix must NOT match `*.example.com`.
    assert!(policy.check_url("https://evil-example.com/").is_err());
    assert!(policy.check_url("https://other.org/").is_err());
  }

  #[test]
  fn empty_allow_list_permits_all_non_denied_hosts() {
    let policy = NavigationPolicy {
      deny_navigate: vec!["blocked.example.com".to_owned()],
      ..NavigationPolicy::default()
    };
    assert!(policy.check_url("https://anywhere.example.org/").is_ok());
    assert!(policy.check_url("https://blocked.example.com/").is_err());
  }

  #[test]
  fn url_glob_rules_with_paths_match_accurately() {
    let policy = NavigationPolicy {
      allow_navigate: vec!["https://app.example.com/docs/**".to_owned()],
      deny_navigate: vec!["https://app.example.com/docs/secret/**".to_owned()],
      ..NavigationPolicy::default()
    };
    assert!(policy.check_url("https://app.example.com/docs/getting-started").is_ok());
    assert!(policy.check_url("https://app.example.com/docs/a/b").is_ok());
    assert!(policy.check_url("https://app.example.com/docs/secret/key").is_err());
    assert!(policy.check_url("https://app.example.com/billing").is_err());
    assert!(policy.check_url("http://app.example.com/docs/getting-started").is_err());
    assert!(
      policy
        .check_url("https://app.example.com:8443/docs/getting-started")
        .is_err()
    );
  }

  #[test]
  fn blocks_private_ipv4_ranges_and_allows_public_ipv4() {
    let policy = private_blocking_policy();
    let blocked = [
      "http://0.0.0.0/",
      "http://127.0.0.1/",
      "http://127.255.255.254:8080/",
      "http://10.0.0.1/",
      "http://172.16.0.1/",
      "http://172.31.255.254/",
      "http://192.168.1.1/",
      "http://100.64.0.1/",
      "http://100.127.255.254/",
      "http://169.254.169.254/latest/meta-data/",
      "http://224.0.0.1/",
      "http://255.255.255.255/",
    ];
    for url in blocked {
      assert!(
        policy.check_url(url).is_err(),
        "expected private IPv4 to be blocked: {url}"
      );
    }

    let allowed = [
      "http://93.184.216.34/",
      "https://1.1.1.1/",
      "http://172.15.255.254/",
      "http://172.32.0.1/",
      "http://100.63.255.254/",
      "http://100.128.0.1/",
    ];
    for url in allowed {
      assert!(
        policy.check_url(url).is_ok(),
        "expected public IPv4 to be allowed: {url}"
      );
    }
  }

  #[test]
  fn blocks_private_ipv6_mapped_nat64_6to4_and_localhost() {
    let policy = private_blocking_policy();
    let blocked = [
      "http://[::1]/",
      "http://[::]/",
      "http://[fe80::1]/",
      "http://[fc00::1]/",
      "http://[fd12:3456:789a::1]/",
      "http://[::ffff:127.0.0.1]/",
      "http://[::ffff:169.254.169.254]/",
      "http://[::ffff:10.0.0.1]/",
      "http://[64:ff9b::127.0.0.1]/",
      "http://[64:ff9b::169.254.169.254]/",
      "http://[64:ff9b:1::1]/",
      "http://[2002:7f00:0001::1]/",
      "http://[2002:0a00:0001::1]/",
      "http://[ff02::1]/",
      "http://localhost/",
      "http://localhost:3000/api",
      "https://localhost./",
      "http://sub.localhost/",
      "http://a.b.localhost:8080/",
    ];
    for url in blocked {
      assert!(
        policy.check_url(url).is_err(),
        "expected private IPv6/localhost to be blocked: {url}"
      );
    }

    // Public global IPv6 addresses remain permitted.
    assert!(
      policy
        .check_url("https://[2606:2800:220:1:248:1893:25c8:1946]/")
        .is_ok()
    );
    assert!(policy.check_url("https://[2001:4860:4860::8888]/").is_ok());
  }

  #[test]
  fn check_resolved_ips_rejects_dns_rebinding_with_mixed_public_and_private_ips() {
    let policy = private_blocking_policy();
    let public_v4 = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));
    let metadata_v4 = IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254));
    let nat64_v6 = IpAddr::V6("64:ff9b::7f00:1".parse::<Ipv6Addr>().expect("nat64"));

    assert!(
      policy
        .check_resolved_ips("https://example.com", "example.com", &[public_v4])
        .is_ok()
    );
    assert!(
      policy
        .check_resolved_ips("https://rebind.example", "rebind.example", &[public_v4, metadata_v4])
        .is_err()
    );
    assert!(
      policy
        .check_resolved_ips("https://nat64.example", "nat64.example", &[nat64_v6])
        .is_err()
    );
    assert!(
      policy
        .check_resolved_ips("https://empty.example", "empty.example", &[])
        .is_err()
    );
  }

  #[tokio::test]
  async fn check_url_async_blocks_localhost_and_unresolvable_hosts_when_blocking_private() {
    let policy = private_blocking_policy();
    assert!(policy.check_url_async("about:blank").await.is_ok());
    assert!(policy.check_url_async("http://localhost:8080").await.is_err());
    assert!(policy.check_url_async("http://127.0.0.1:8080").await.is_err());
    assert!(policy.check_url_async("https://1.1.1.1/").await.is_ok());
    // RFC 2606 `.invalid` fails DNS resolution and must fail closed.
    assert!(policy.check_url_async("https://nonexistent.invalid/").await.is_err());
  }

  #[tokio::test]
  async fn context_navigation_policy_routes_block_denied_schemes_imds_hosts_and_url_rewrites() {
    use crate::route::{ContinueOverrides, InterceptedRequest, RegisteredRoute, RouteAction, run_route_chain};
    use crate::url_matcher::UrlMatcher;
    use rustc_hash::FxHashMap;
    use std::sync::Arc;

    let policy = NavigationPolicy {
      allow_navigate: vec!["1.1.1.1".to_owned(), "93.184.216.34".to_owned()],
      deny_navigate: vec!["93.184.216.34".to_owned()],
      block_private_networks: true,
      allow_schemes: vec!["https".to_owned()],
    };
    let [guard, egress] = build_navigation_policy_routes(policy);
    let routes = tokio::sync::RwLock::new(vec![guard, egress]);

    let req = |url: &str| InterceptedRequest {
      request_id: "r1".to_owned(),
      url: url.to_owned(),
      method: "GET".to_owned(),
      headers: FxHashMap::default(),
      post_data: None,
      resource_type: crate::network::ResourceType::Document,
    };

    // Allowed public IP over https passes.
    assert!(matches!(
      run_route_chain(&routes, req("https://1.1.1.1/")).await,
      RouteAction::Continue(_)
    ));
    // Denied scheme (http, file, javascript) blocked fail-closed.
    assert!(matches!(
      run_route_chain(&routes, req("http://1.1.1.1/")).await,
      RouteAction::Abort(ref r) if r == "blockedbyclient"
    ));
    assert!(matches!(
      run_route_chain(&routes, req("file:///etc/passwd")).await,
      RouteAction::Abort(ref r) if r == "blockedbyclient"
    ));
    assert!(matches!(
      run_route_chain(&routes, req("javascript:alert(1)")).await,
      RouteAction::Abort(ref r) if r == "blockedbyclient"
    ));
    // Cloud metadata IMDS & private IPs blocked fail-closed.
    assert!(matches!(
      run_route_chain(&routes, req("https://169.254.169.254/latest/meta-data/")).await,
      RouteAction::Abort(ref r) if r == "blockedbyclient"
    ));
    assert!(matches!(
      run_route_chain(&routes, req("https://127.0.0.1/admin")).await,
      RouteAction::Abort(ref r) if r == "blockedbyclient"
    ));
    // Deny-wins host blocked.
    assert!(matches!(
      run_route_chain(&routes, req("https://93.184.216.34/")).await,
      RouteAction::Abort(ref r) if r == "blockedbyclient"
    ));

    // User route attempting to rewrite an allowed URL to IMDS is still blocked by InternalEgress!
    let evil_rewrite = RegisteredRoute::new(
      UrlMatcher::any(),
      Arc::new(|route| {
        route.answer(crate::route::RouteAction::Continue(ContinueOverrides {
          url: Some("https://169.254.169.254/latest/meta-data/".to_owned()),
          ..Default::default()
        }));
      }),
      None,
    );
    routes.write().await.push(evil_rewrite);
    assert!(matches!(
      run_route_chain(&routes, req("https://1.1.1.1/")).await,
      RouteAction::Abort(ref r) if r == "blockedbyclient"
    ));
  }

  #[test]
  fn websocket_policy_enforces_schemes_hosts_and_private_networks() {
    let policy = NavigationPolicy {
      allow_navigate: vec!["https://app.example.com".to_owned()],
      deny_navigate: vec!["https://app.example.com/admin/**".to_owned()],
      block_private_networks: true,
      allow_schemes: vec!["https".to_owned()],
    };

    // wss maps to https and matches allow_navigate.
    assert!(policy.check_websocket_url("wss://app.example.com/ws").is_ok());
    // Plain ws is blocked when only https is allowed.
    assert!(policy.check_websocket_url("ws://app.example.com/ws").is_err());
    // Deny rule applies to WebSocket paths too.
    assert!(
      policy
        .check_websocket_url("wss://app.example.com/admin/stream")
        .is_err()
    );
    // Private/loopback/metadata hosts are blocked.
    assert!(policy.check_websocket_url("wss://127.0.0.1/ws").is_err());
    assert!(policy.check_websocket_url("wss://169.254.169.254/ws").is_err());
    assert!(policy.check_websocket_url("wss://localhost/ws").is_err());
    // Non-allowlisted host is blocked.
    assert!(policy.check_websocket_url("wss://evil.example/ws").is_err());
  }

  #[test]
  fn merge_stricter_prevents_child_from_weakening_parent_policy() {
    let parent = NavigationPolicy {
      allow_navigate: vec!["*.example.com".to_owned()],
      deny_navigate: vec!["admin.example.com".to_owned()],
      block_private_networks: true,
      allow_schemes: vec!["https".to_owned()],
    };

    // Hostile child tries to disable private-network blocking, allow http/file,
    // clear deny_navigate, and pivot allow_navigate to evil.com.
    let hostile_child = NavigationPolicy {
      allow_navigate: vec!["evil.com".to_owned()],
      deny_navigate: Vec::new(),
      block_private_networks: false,
      allow_schemes: vec!["http".to_owned(), "https".to_owned(), "file".to_owned()],
    };
    let merged = parent.merge_stricter(&hostile_child);
    assert!(merged.block_private_networks);
    assert_eq!(merged.allow_schemes, vec!["https".to_owned()]);
    assert!(merged.deny_navigate.contains(&"admin.example.com".to_owned()));
    assert!(merged.check_url("https://evil.com/").is_err());
    assert!(merged.check_url("https://admin.example.com/").is_err());
    assert!(merged.check_url("http://app.example.com/").is_err());
    assert!(merged.check_url("https://app.example.com/").is_ok());

    // Cooperative child narrows allow_navigate to a permitted subdomain and adds a deny rule.
    let stricter_child = NavigationPolicy {
      allow_navigate: vec!["app.example.com".to_owned()],
      deny_navigate: vec!["app.example.com/secret/**".to_owned()],
      block_private_networks: false,
      allow_schemes: vec!["https".to_owned()],
    };
    let narrowed = parent.merge_stricter(&stricter_child);
    assert!(narrowed.block_private_networks);
    assert!(narrowed.check_url("https://app.example.com/ok").is_ok());
    assert!(narrowed.check_url("https://other.example.com/").is_err());
    assert!(narrowed.check_url("https://app.example.com/secret/key").is_err());
  }
}
