//! The `browser` module.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Close {}

impl Command for Close {
  const METHOD: &'static str = "browser.close";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserContextInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub user_context: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateUserContext {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub accept_insecure_certs: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub proxy: Option<crate::session::ProxyConfiguration>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unhandled_prompt_behavior: Option<crate::session::UserPromptHandler>,
}

impl Command for CreateUserContext {
  const METHOD: &'static str = "browser.createUserContext";
  type Response = UserContextInfo;
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ClientWindowState {
  #[serde(rename = "fullscreen")]
  Fullscreen,
  #[serde(rename = "maximized")]
  Maximized,
  #[serde(rename = "minimized")]
  Minimized,
  #[serde(rename = "normal")]
  Normal,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientWindowInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub active: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub client_window: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub height: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub state: ClientWindowState,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub width: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub x: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub y: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetClientWindowsResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub client_windows: Vec<ClientWindowInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetClientWindows {}

impl Command for GetClientWindows {
  const METHOD: &'static str = "browser.getClientWindows";
  type Response = GetClientWindowsResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetUserContextsResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub user_contexts: Vec<UserContextInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetUserContexts {}

impl Command for GetUserContexts {
  const METHOD: &'static str = "browser.getUserContexts";
  type Response = GetUserContextsResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveUserContext<'a> {
  pub user_context: &'a str,
}

impl Command for RemoveUserContext<'_> {
  const METHOD: &'static str = "browser.removeUserContext";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetClientWindowState<'a> {
  pub client_window: &'a str,
  pub state: ClientWindowState,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub width: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub height: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub x: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub y: Option<i64>,
}

impl Command for SetClientWindowState<'_> {
  const METHOD: &'static str = "browser.setClientWindowState";
  type Response = ClientWindowInfo;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadBehaviorAllowed {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub destination_folder: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum DownloadBehavior {
  #[serde(rename = "allowed")]
  Allowed(DownloadBehaviorAllowed),
  #[serde(rename = "denied")]
  Denied,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDownloadBehavior<'a> {
  pub download_behavior: Option<DownloadBehavior>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetDownloadBehavior<'_> {
  const METHOD: &'static str = "browser.setDownloadBehavior";
  type Response = EmptyResponse;
}
