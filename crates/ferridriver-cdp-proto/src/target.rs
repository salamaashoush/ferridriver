//! The `Target` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivateTarget<'a> {
  pub target_id: &'a str,
}

impl Command for ActivateTarget<'_> {
  const METHOD: &'static str = "Target.activateTarget";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachToTargetResponse {
  pub session_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachToTarget<'a> {
  pub target_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub flatten: Option<bool>,
}

impl Command for AttachToTarget<'_> {
  const METHOD: &'static str = "Target.attachToTarget";
  type Response = AttachToTargetResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachToBrowserTargetResponse {
  pub session_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachToBrowserTarget {}

impl Command for AttachToBrowserTarget {
  const METHOD: &'static str = "Target.attachToBrowserTarget";
  type Response = AttachToBrowserTargetResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseTargetResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub success: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseTarget<'a> {
  pub target_id: &'a str,
}

impl Command for CloseTarget<'_> {
  const METHOD: &'static str = "Target.closeTarget";
  type Response = CloseTargetResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBrowserContextResponse {
  pub browser_context_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBrowserContext<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub dispose_on_detach: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub proxy_server: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub proxy_bypass_list: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub origins_with_universal_network_access: Option<&'a [String]>,
}

impl Command for CreateBrowserContext<'_> {
  const METHOD: &'static str = "Target.createBrowserContext";
  type Response = CreateBrowserContextResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetBrowserContextsResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub browser_context_ids: Vec<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub default_browser_context_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetBrowserContexts {}

impl Command for GetBrowserContexts {
  const METHOD: &'static str = "Target.getBrowserContexts";
  type Response = GetBrowserContextsResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTargetResponse {
  pub target_id: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowState {
  #[serde(rename = "normal")]
  Normal,
  #[serde(rename = "minimized")]
  Minimized,
  #[serde(rename = "maximized")]
  Maximized,
  #[serde(rename = "fullscreen")]
  Fullscreen,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTarget<'a> {
  pub url: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub left: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub top: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub width: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub height: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub window_state: Option<WindowState>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub enable_begin_frame_control: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub new_window: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub background: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub for_tab: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub hidden: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub focus: Option<bool>,
}

impl Command for CreateTarget<'_> {
  const METHOD: &'static str = "Target.createTarget";
  type Response = CreateTargetResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachFromTarget<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub session_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub target_id: Option<&'a str>,
}

impl Command for DetachFromTarget<'_> {
  const METHOD: &'static str = "Target.detachFromTarget";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisposeBrowserContext<'a> {
  pub browser_context_id: &'a str,
}

impl Command for DisposeBrowserContext<'_> {
  const METHOD: &'static str = "Target.disposeBrowserContext";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetInfo {
  pub target_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub title: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub attached: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub opener_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub can_access_opener: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub opener_frame_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent_frame_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub subtype: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub embedder_data: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetTargetsResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub target_infos: Vec<TargetInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterEntry {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exclude: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub r#type: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetTargets {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub filter: Option<Vec<FilterEntry>>,
}

impl Command for GetTargets {
  const METHOD: &'static str = "Target.getTargets";
  type Response = GetTargetsResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetAutoAttach {
  pub auto_attach: bool,
  pub wait_for_debugger_on_start: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub flatten: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub filter: Option<Vec<FilterEntry>>,
}

impl Command for SetAutoAttach {
  const METHOD: &'static str = "Target.setAutoAttach";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDiscoverTargets {
  pub discover: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub filter: Option<Vec<FilterEntry>>,
}

impl Command for SetDiscoverTargets {
  const METHOD: &'static str = "Target.setDiscoverTargets";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedToTargetEvent {
  pub session_id: String,
  pub target_info: TargetInfo,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub waiting_for_debugger: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedFromTargetEvent {
  pub session_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub target_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetCreatedEvent {
  pub target_info: TargetInfo,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetDestroyedEvent {
  pub target_id: String,
}
