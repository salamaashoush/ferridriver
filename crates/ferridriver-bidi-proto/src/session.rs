//! The `session` module.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub ready: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {}

impl Command for Status {
  const METHOD: &'static str = "session.status";
  type Response = StatusResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub session_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub capabilities: serde_json::Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct New<'a> {
  pub capabilities: &'a serde_json::Value,
}

impl Command for New<'_> {
  const METHOD: &'static str = "session.new";
  type Response = NewResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct End {}

impl Command for End {
  const METHOD: &'static str = "session.end";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub subscription: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscribe<'a> {
  pub events: &'a [&'a str],
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for Subscribe<'_> {
  const METHOD: &'static str = "session.subscribe";
  type Response = SubscribeResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unsubscribe<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub events: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub subscriptions: Option<&'a [&'a str]>,
}

impl Command for Unsubscribe<'_> {
  const METHOD: &'static str = "session.unsubscribe";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualProxyConfiguration {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub http_proxy: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ssl_proxy: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub socks_proxy: Option<String>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub socks_version: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub no_proxy: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PacProxyConfiguration {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub proxy_autoconfig_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "proxyType")]
pub enum ProxyConfiguration {
  #[serde(rename = "autodetect")]
  Autodetect,
  #[serde(rename = "direct")]
  Direct,
  #[serde(rename = "manual")]
  Manual(ManualProxyConfiguration),
  #[serde(rename = "pac")]
  Pac(PacProxyConfiguration),
  #[serde(rename = "system")]
  System,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum UserPromptHandlerType {
  #[serde(rename = "accept")]
  Accept,
  #[serde(rename = "dismiss")]
  Dismiss,
  #[serde(rename = "ignore")]
  Ignore,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPromptHandler {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub alert: Option<UserPromptHandlerType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub before_unload: Option<UserPromptHandlerType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub confirm: Option<UserPromptHandlerType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub default: Option<UserPromptHandlerType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub file: Option<UserPromptHandlerType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub prompt: Option<UserPromptHandlerType>,
}
