//! CDP `Network`, `Fetch`, `Storage`, `Security`, `Accessibility`, `Tracing`, `HeapProfiler`, `Performance` domains.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "Network.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct Disable {}

impl Command for Disable {
  const METHOD: &'static str = "Network.disable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetExtraHttpHeaders<'a> {
  pub headers: &'a Value,
}

impl Command for SetExtraHttpHeaders<'_> {
  const METHOD: &'static str = "Network.setExtraHTTPHeaders";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCacheDisabled {
  pub cache_disabled: bool,
}

impl Command for SetCacheDisabled {
  const METHOD: &'static str = "Network.setCacheDisabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetBypassServiceWorker {
  pub bypass: bool,
}

impl Command for SetBypassServiceWorker {
  const METHOD: &'static str = "Network.setBypassServiceWorker";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmulateNetworkConditions {
  pub offline: bool,
  pub latency: f64,
  pub download_throughput: f64,
  pub upload_throughput: f64,
}

impl Command for EmulateNetworkConditions {
  const METHOD: &'static str = "Network.emulateNetworkConditions";
  type Response = EmptyResponse;
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct ClearBrowserCache {}

impl Command for ClearBrowserCache {
  const METHOD: &'static str = "Network.clearBrowserCache";
  type Response = EmptyResponse;
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct ClearBrowserCookies {}

impl Command for ClearBrowserCookies {
  const METHOD: &'static str = "Network.clearBrowserCookies";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetResponseBody<'a> {
  pub request_id: &'a str,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetResponseBodyResponse {
  #[serde(default)]
  pub body: String,
  #[serde(default)]
  pub base64_encoded: bool,
}

impl Command for GetResponseBody<'_> {
  const METHOD: &'static str = "Network.getResponseBody";
  type Response = GetResponseBodyResponse;
}

/// Chrome 129+ CDP `Network.CookiePartitionKey` object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookiePartitionKey {
  pub top_level_site: String,
  #[serde(default)]
  pub has_cross_site_ancestor: bool,
}

/// Extract a CHIPS `partitionKey` top-level site from a CDP JSON value.
///
/// Chrome <129 returned `partitionKey` as a bare string (`"https://example.com"`),
/// whereas Chrome 129+ returns an object `{ topLevelSite, hasCrossSiteAncestor? }`.
/// Both forms normalize to `Some(top_level_site)` when non-empty.
#[must_use]
pub fn parse_cdp_partition_key(value: &Value) -> Option<String> {
  match value {
    Value::String(s) if !s.is_empty() => Some(s.clone()),
    Value::Object(map) => map
      .get("topLevelSite")
      .and_then(Value::as_str)
      .filter(|s| !s.is_empty())
      .map(str::to_string),
    _ => None,
  }
}

/// Serialize a Playwright `partitionKey` string into Chrome 129+'s
/// `Network.CookiePartitionKey` wire object.
#[must_use]
pub fn cdp_partition_key_param(top_level_site: &str) -> CookiePartitionKey {
  CookiePartitionKey {
    top_level_site: top_level_site.to_string(),
    has_cross_site_ancestor: false,
  }
}

/// Deserialize CDP `Network.Cookie.partitionKey` accepting either a legacy
/// string or Chrome 129+'s `{ topLevelSite, hasCrossSiteAncestor? }` object.
fn deserialize_cdp_partition_key<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
  D: serde::Deserializer<'de>,
{
  let value: Option<Value> = Option::deserialize(deserializer)?;
  Ok(value.as_ref().and_then(parse_cdp_partition_key))
}

#[expect(clippy::ref_option, reason = "serde serialize_with passes the field by reference")]
fn serialize_cdp_partition_key<S>(key: &Option<String>, serializer: S) -> Result<S::Ok, S::Error>
where
  S: serde::Serializer,
{
  match key {
    Some(site) => cdp_partition_key_param(site).serialize(serializer),
    None => serializer.serialize_none(),
  }
}

/// CDP `Network.Cookie` returned by `Network.getCookies` / `Storage.getCookies`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
  pub name: String,
  pub value: String,
  #[serde(default)]
  pub domain: String,
  #[serde(default)]
  pub path: String,
  #[serde(default)]
  pub expires: Option<f64>,
  #[serde(default)]
  pub http_only: bool,
  #[serde(default)]
  pub secure: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub same_site: Option<String>,
  #[serde(
    default,
    rename = "partitionKey",
    deserialize_with = "deserialize_cdp_partition_key",
    skip_serializing_if = "Option::is_none"
  )]
  pub partition_key: Option<String>,
}

/// CDP `Network.CookieParam` accepted by `Network.setCookie` / `Storage.setCookies`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookieParam {
  pub name: String,
  pub value: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub domain: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub path: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub secure: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub http_only: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub same_site: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expires: Option<f64>,
  #[serde(
    default,
    rename = "partitionKey",
    deserialize_with = "deserialize_cdp_partition_key",
    serialize_with = "serialize_cdp_partition_key",
    skip_serializing_if = "Option::is_none"
  )]
  pub partition_key: Option<String>,
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn cdp_cookie_deserializes_legacy_string_partition_key() {
    let raw = json!({
      "name": "__Host-sid",
      "value": "abc",
      "domain": "embed.example.com",
      "path": "/",
      "secure": true,
      "httpOnly": true,
      "sameSite": "None",
      "partitionKey": "https://top.example.com"
    });
    let cookie: Cookie = serde_json::from_value(raw).unwrap();
    assert_eq!(cookie.partition_key.as_deref(), Some("https://top.example.com"));
  }

  #[test]
  fn cdp_cookie_deserializes_chrome_129_object_partition_key() {
    let raw = json!({
      "name": "__Host-sid",
      "value": "abc",
      "domain": "embed.example.com",
      "path": "/",
      "secure": true,
      "httpOnly": false,
      "partitionKey": {
        "topLevelSite": "https://top.example.com",
        "hasCrossSiteAncestor": true
      }
    });
    let cookie: Cookie = serde_json::from_value(raw).unwrap();
    assert_eq!(cookie.partition_key.as_deref(), Some("https://top.example.com"));

    let without_flag = json!({
      "name": "c",
      "value": "v",
      "partitionKey": { "topLevelSite": "https://site.test" }
    });
    let parsed: Cookie = serde_json::from_value(without_flag).unwrap();
    assert_eq!(parsed.partition_key.as_deref(), Some("https://site.test"));

    let empty = json!({
      "name": "c",
      "value": "v",
      "partitionKey": { "topLevelSite": "" }
    });
    let parsed_empty: Cookie = serde_json::from_value(empty).unwrap();
    assert_eq!(parsed_empty.partition_key, None);
  }

  #[test]
  fn cdp_cookie_param_roundtrips_partition_key() {
    let param = CookieParam {
      name: "__Host-chip".into(),
      value: "val".into(),
      url: None,
      domain: Some("embed.example.com".into()),
      path: Some("/".into()),
      secure: Some(true),
      http_only: Some(true),
      same_site: Some("None".into()),
      expires: None,
      partition_key: Some("https://top.example.com".into()),
    };
    let wire = serde_json::to_value(&param).unwrap();
    assert_eq!(
      wire["partitionKey"],
      json!({ "topLevelSite": "https://top.example.com", "hasCrossSiteAncestor": false })
    );

    let back: CookieParam = serde_json::from_value(wire).unwrap();
    assert_eq!(back, param);

    let unpartitioned = CookieParam {
      partition_key: None,
      ..param
    };
    let wire_none = serde_json::to_value(&unpartitioned).unwrap();
    assert!(wire_none.get("partitionKey").is_none());
  }
}
