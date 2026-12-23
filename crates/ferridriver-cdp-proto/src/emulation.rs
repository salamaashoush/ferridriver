//! The `Emulation` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearDeviceMetricsOverride {}

impl Command for ClearDeviceMetricsOverride {
  const METHOD: &'static str = "Emulation.clearDeviceMetricsOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearGeolocationOverride {}

impl Command for ClearGeolocationOverride {
  const METHOD: &'static str = "Emulation.clearGeolocationOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetFocusEmulationEnabled {
  pub enabled: bool,
}

impl Command for SetFocusEmulationEnabled {
  const METHOD: &'static str = "Emulation.setFocusEmulationEnabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCPUThrottlingRate {
  pub rate: f64,
}

impl Command for SetCPUThrottlingRate {
  const METHOD: &'static str = "Emulation.setCPUThrottlingRate";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDefaultBackgroundColorOverride {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub color: Option<crate::dom::Rgba>,
}

impl Command for SetDefaultBackgroundColorOverride {
  const METHOD: &'static str = "Emulation.setDefaultBackgroundColorOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenOrientationType {
  #[serde(rename = "portraitPrimary")]
  PortraitPrimary,
  #[serde(rename = "portraitSecondary")]
  PortraitSecondary,
  #[serde(rename = "landscapePrimary")]
  LandscapePrimary,
  #[serde(rename = "landscapeSecondary")]
  LandscapeSecondary,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenOrientation {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: ScreenOrientationType,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub angle: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayFeature {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub orientation: crate::dom::ScrollOrientation,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub offset: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub mask_length: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevicePostureType {
  #[serde(rename = "continuous")]
  Continuous,
  #[serde(rename = "folded")]
  Folded,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePosture {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: DevicePostureType,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetDeviceMetricsOverrideScrollbarType {
  #[serde(rename = "overlay")]
  Overlay,
  #[serde(rename = "classic")]
  Classic,
  #[serde(rename = "default")]
  Default,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetDeviceMetricsOverrideViewportMeta {
  #[serde(rename = "enable")]
  Enable,
  #[serde(rename = "default")]
  Default,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetDeviceMetricsOverrideTextLayoutMode {
  #[serde(rename = "mobile")]
  Mobile,
  #[serde(rename = "default")]
  Default,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDeviceMetricsOverride {
  pub width: i64,
  pub height: i64,
  pub device_scale_factor: f64,
  pub mobile: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub scale: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub screen_width: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub screen_height: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub position_x: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub position_y: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub dont_set_visible_size: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub screen_orientation: Option<ScreenOrientation>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub viewport: Option<crate::page::Viewport>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub display_feature: Option<DisplayFeature>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub device_posture: Option<DevicePosture>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub scrollbar_type: Option<SetDeviceMetricsOverrideScrollbarType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub screen_orientation_lock_emulation: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub viewport_meta: Option<SetDeviceMetricsOverrideViewportMeta>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub text_layout_mode: Option<SetDeviceMetricsOverrideTextLayoutMode>,
}

impl Command for SetDeviceMetricsOverride {
  const METHOD: &'static str = "Emulation.setDeviceMetricsOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaFeature {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetEmulatedMedia<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub media: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub features: Option<&'a [MediaFeature]>,
}

impl Command for SetEmulatedMedia<'_> {
  const METHOD: &'static str = "Emulation.setEmulatedMedia";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetGeolocationOverride {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub latitude: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub longitude: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub accuracy: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub altitude: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub altitude_accuracy: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub heading: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub speed: Option<f64>,
}

impl Command for SetGeolocationOverride {
  const METHOD: &'static str = "Emulation.setGeolocationOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetScriptExecutionDisabled {
  pub value: bool,
}

impl Command for SetScriptExecutionDisabled {
  const METHOD: &'static str = "Emulation.setScriptExecutionDisabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTouchEmulationEnabled {
  pub enabled: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_touch_points: Option<i64>,
}

impl Command for SetTouchEmulationEnabled {
  const METHOD: &'static str = "Emulation.setTouchEmulationEnabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetLocaleOverride<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub locale: Option<&'a str>,
}

impl Command for SetLocaleOverride<'_> {
  const METHOD: &'static str = "Emulation.setLocaleOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTimezoneOverride<'a> {
  pub timezone_id: &'a str,
}

impl Command for SetTimezoneOverride<'_> {
  const METHOD: &'static str = "Emulation.setTimezoneOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserAgentBrandVersion {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub brand: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserAgentMetadata {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub brands: Option<Vec<UserAgentBrandVersion>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub full_version_list: Option<Vec<UserAgentBrandVersion>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub full_version: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub platform: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub platform_version: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub architecture: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub model: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub mobile: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub bitness: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub wow64: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub form_factors: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetUserAgentOverride<'a> {
  pub user_agent: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub accept_language: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub platform: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_agent_metadata: Option<UserAgentMetadata>,
}

impl Command for SetUserAgentOverride<'_> {
  const METHOD: &'static str = "Emulation.setUserAgentOverride";
  type Response = EmptyResponse;
}
