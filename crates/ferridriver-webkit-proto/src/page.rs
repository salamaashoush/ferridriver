//! The `Page` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceType {
  #[serde(rename = "Document")]
  Document,
  #[serde(rename = "StyleSheet")]
  StyleSheet,
  #[serde(rename = "Image")]
  Image,
  #[serde(rename = "Font")]
  Font,
  #[serde(rename = "Script")]
  Script,
  #[serde(rename = "XHR")]
  Xhr,
  #[serde(rename = "Fetch")]
  Fetch,
  #[serde(rename = "Ping")]
  Ping,
  #[serde(rename = "Beacon")]
  Beacon,
  #[serde(rename = "WebSocket")]
  WebSocket,
  #[serde(rename = "EventSource")]
  EventSource,
  #[serde(rename = "Other")]
  Other,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomContentEventFiredEvent {
  pub timestamp: f64,
  pub frame_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadEventFiredEvent {
  pub timestamp: f64,
  pub frame_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
  pub id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent_id: Option<String>,
  pub loader_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  pub url: String,
  pub security_origin: String,
  pub mime_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameNavigatedEvent {
  pub frame: Frame,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameAttachedEvent {
  pub frame_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent_frame_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameDetachedEvent {
  pub frame_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigatedWithinDocumentEvent {
  pub frame_id: String,
  pub url: String,
  #[serde(rename = "baseURL", skip_serializing_if = "Option::is_none")]
  pub base_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WillCheckNavigationPolicyEvent {
  pub frame_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DidCheckNavigationPolicyEvent {
  pub frame_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cancel: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChooserOpenedEvent {
  pub frame_id: String,
  pub element: crate::runtime::RemoteObject,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "Page.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reload {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ignore_cache: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub revalidate_all_resources: Option<bool>,
}

impl Command for Reload {
  const METHOD: &'static str = "Page.reload";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoBack {}

impl Command for GoBack {
  const METHOD: &'static str = "Page.goBack";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoForward {}

impl Command for GoForward {
  const METHOD: &'static str = "Page.goForward";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideUserAgent<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<&'a str>,
}

impl Command for OverrideUserAgent<'_> {
  const METHOD: &'static str = "Page.overrideUserAgent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverridePlatform<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<&'a str>,
}

impl Command for OverridePlatform<'_> {
  const METHOD: &'static str = "Page.overridePlatform";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Setting {
  #[serde(rename = "PrivateClickMeasurementDebugModeEnabled")]
  PrivateClickMeasurementDebugModeEnabled,
  #[serde(rename = "AuthorAndUserStylesEnabled")]
  AuthorAndUserStylesEnabled,
  #[serde(rename = "FixedBackgroundsPaintRelativeToDocument")]
  FixedBackgroundsPaintRelativeToDocument,
  #[serde(rename = "FullScreenEnabled")]
  FullScreenEnabled,
  #[serde(rename = "ICECandidateFilteringEnabled")]
  ICECandidateFilteringEnabled,
  #[serde(rename = "ITPDebugModeEnabled")]
  ITPDebugModeEnabled,
  #[serde(rename = "ImagesEnabled")]
  ImagesEnabled,
  #[serde(rename = "InputTypeMonthEnabled")]
  InputTypeMonthEnabled,
  #[serde(rename = "InputTypeWeekEnabled")]
  InputTypeWeekEnabled,
  #[serde(rename = "MediaCaptureRequiresSecureConnection")]
  MediaCaptureRequiresSecureConnection,
  #[serde(rename = "MockCaptureDevicesEnabled")]
  MockCaptureDevicesEnabled,
  #[serde(rename = "NeedsSiteSpecificQuirks")]
  NeedsSiteSpecificQuirks,
  #[serde(rename = "NotificationsEnabled")]
  NotificationsEnabled,
  #[serde(rename = "PointerLockEnabled")]
  PointerLockEnabled,
  #[serde(rename = "PushAPIEnabled")]
  PushAPIEnabled,
  #[serde(rename = "ScriptEnabled")]
  ScriptEnabled,
  #[serde(rename = "ShowDebugBorders")]
  ShowDebugBorders,
  #[serde(rename = "ShowRepaintCounter")]
  ShowRepaintCounter,
  #[serde(rename = "WebSecurityEnabled")]
  WebSecurityEnabled,
  #[serde(rename = "DeviceOrientationEventEnabled")]
  DeviceOrientationEventEnabled,
  #[serde(rename = "SpeechRecognitionEnabled")]
  SpeechRecognitionEnabled,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideSetting {
  pub setting: Setting,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<bool>,
}

impl Command for OverrideSetting {
  const METHOD: &'static str = "Page.overrideSetting";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UserPreferenceName {
  #[serde(rename = "PrefersReducedMotion")]
  ReducedMotion,
  #[serde(rename = "PrefersContrast")]
  Contrast,
  #[serde(rename = "PrefersColorScheme")]
  ColorScheme,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UserPreferenceValue {
  #[serde(rename = "NoPreference")]
  NoPreference,
  #[serde(rename = "Reduce")]
  Reduce,
  #[serde(rename = "More")]
  More,
  #[serde(rename = "Light")]
  Light,
  #[serde(rename = "Dark")]
  Dark,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideUserPreference {
  pub name: UserPreferenceName,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<UserPreferenceValue>,
}

impl Command for OverrideUserPreference {
  const METHOD: &'static str = "Page.overrideUserPreference";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameResource {
  pub url: String,
  pub r#type: ResourceType,
  pub mime_type: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub failed: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub canceled: Option<bool>,
  #[serde(rename = "sourceMapURL", skip_serializing_if = "Option::is_none")]
  pub source_map_url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub target_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameResourceTree {
  pub frame: Frame,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub child_frames: Option<Vec<FrameResourceTree>>,
  pub resources: Vec<FrameResource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetResourceTreeResponse {
  pub frame_tree: FrameResourceTree,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetResourceTree {}

impl Command for GetResourceTree {
  const METHOD: &'static str = "Page.getResourceTree";
  type Response = GetResourceTreeResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetBootstrapScript<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source: Option<&'a str>,
}

impl Command for SetBootstrapScript<'_> {
  const METHOD: &'static str = "Page.setBootstrapScript";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetEmulatedMedia<'a> {
  pub media: &'a str,
}

impl Command for SetEmulatedMedia<'_> {
  const METHOD: &'static str = "Page.setEmulatedMedia";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ForcedColors {
  #[serde(rename = "Active")]
  Active,
  #[serde(rename = "None")]
  None,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetForcedColors {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub forced_colors: Option<ForcedColors>,
}

impl Command for SetForcedColors {
  const METHOD: &'static str = "Page.setForcedColors";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTimeZone<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub time_zone: Option<&'a str>,
}

impl Command for SetTimeZone<'_> {
  const METHOD: &'static str = "Page.setTimeZone";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTouchEmulationEnabled {
  pub enabled: bool,
}

impl Command for SetTouchEmulationEnabled {
  const METHOD: &'static str = "Page.setTouchEmulationEnabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotRectResponse {
  #[serde(rename = "dataURL")]
  pub data_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoordinateSystem {
  #[serde(rename = "Viewport")]
  Viewport,
  #[serde(rename = "Page")]
  Page,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotRect {
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
  pub coordinate_system: CoordinateSystem,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub omit_device_scale_factor: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub scale: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub format: Option<crate::generic_types::ImageFormat>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub quality: Option<u32>,
}

impl Command for SnapshotRect {
  const METHOD: &'static str = "Page.snapshotRect";
  type Response = SnapshotRectResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetScreenSizeOverride {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub width: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub height: Option<i64>,
}

impl Command for SetScreenSizeOverride {
  const METHOD: &'static str = "Page.setScreenSizeOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertText<'a> {
  pub text: &'a str,
}

impl Command for InsertText<'_> {
  const METHOD: &'static str = "Page.insertText";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetInterceptFileChooserDialog {
  pub enabled: bool,
}

impl Command for SetInterceptFileChooserDialog {
  const METHOD: &'static str = "Page.setInterceptFileChooserDialog";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDefaultBackgroundColorOverride {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub color: Option<crate::dom::RGBAColor>,
}

impl Command for SetDefaultBackgroundColorOverride {
  const METHOD: &'static str = "Page.setDefaultBackgroundColorOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateUserWorld<'a> {
  pub name: &'a str,
}

impl Command for CreateUserWorld<'_> {
  const METHOD: &'static str = "Page.createUserWorld";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetBypassCSP {
  pub enabled: bool,
}

impl Command for SetBypassCSP {
  const METHOD: &'static str = "Page.setBypassCSP";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateScrollingState {}

impl Command for UpdateScrollingState {
  const METHOD: &'static str = "Page.updateScrollingState";
  type Response = EmptyResponse;
}
