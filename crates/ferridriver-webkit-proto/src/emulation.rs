//! The `Emulation` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDeviceMetricsOverride {
  pub width: i64,
  pub height: i64,
  pub fixed_layout: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub device_scale_factor: Option<f64>,
}

impl Command for SetDeviceMetricsOverride {
  const METHOD: &'static str = "Emulation.setDeviceMetricsOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetJavaScriptEnabled {
  pub enabled: bool,
}

impl Command for SetJavaScriptEnabled {
  const METHOD: &'static str = "Emulation.setJavaScriptEnabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthCredentials {
  pub username: String,
  pub password: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub origin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyCredentials {
  pub username: String,
  pub password: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetAuthCredentials<'a> {
  pub credentials: &'a [AuthCredentials],
  #[serde(skip_serializing_if = "Option::is_none")]
  pub proxy_credentials: Option<ProxyCredentials>,
}

impl Command for SetAuthCredentials<'_> {
  const METHOD: &'static str = "Emulation.setAuthCredentials";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetActiveAndFocused {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub active: Option<bool>,
}

impl Command for SetActiveAndFocused {
  const METHOD: &'static str = "Emulation.setActiveAndFocused";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantPermissions<'a> {
  pub origin: &'a str,
  pub permissions: &'a [String],
}

impl Command for GrantPermissions<'_> {
  const METHOD: &'static str = "Emulation.grantPermissions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetPermissions {}

impl Command for ResetPermissions {
  const METHOD: &'static str = "Emulation.resetPermissions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetOrientationOverride {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub angle: Option<f64>,
}

impl Command for SetOrientationOverride {
  const METHOD: &'static str = "Emulation.setOrientationOverride";
  type Response = EmptyResponse;
}
