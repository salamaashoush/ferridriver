//! The `storage` module.

use serde::{Deserialize, Serialize};

use crate::Command;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartitionKey {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source_origin: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCookiesResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub cookies: Vec<crate::network::Cookie>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub partition_key: PartitionKey,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookieFilter {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<crate::network::BytesValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub domain: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub path: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub size: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub http_only: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub secure: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub same_site: Option<crate::network::SameSite>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub expiry: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowsingContextPartitionDescriptor {
  pub context: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageKeyPartitionDescriptor {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source_origin: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum PartitionDescriptor {
  #[serde(rename = "context")]
  Context(BrowsingContextPartitionDescriptor),
  #[serde(rename = "storageKey")]
  StorageKey(StorageKeyPartitionDescriptor),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCookies {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub filter: Option<CookieFilter>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub partition: Option<PartitionDescriptor>,
}

impl Command for GetCookies {
  const METHOD: &'static str = "storage.getCookies";
  type Response = GetCookiesResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCookieResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub partition_key: PartitionKey,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartialCookie {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: crate::network::BytesValue,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub domain: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub path: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub http_only: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub secure: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub same_site: Option<crate::network::SameSite>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub expiry: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCookie {
  pub cookie: PartialCookie,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub partition: Option<PartitionDescriptor>,
}

impl Command for SetCookie {
  const METHOD: &'static str = "storage.setCookie";
  type Response = SetCookieResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteCookiesResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub partition_key: PartitionKey,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteCookies {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub filter: Option<CookieFilter>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub partition: Option<PartitionDescriptor>,
}

impl Command for DeleteCookies {
  const METHOD: &'static str = "storage.deleteCookies";
  type Response = DeleteCookiesResult;
}
