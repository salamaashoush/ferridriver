//! The `Page` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Size {
  pub width: f64,
  pub height: f64,
}

#[expect(clippy::struct_field_names, reason = "these are the names of the protocol")]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewport {
  pub viewport_size: Size,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub device_scale_factor: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub screen_size: Option<Size>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_mobile: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitScript {
  pub script: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub world_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FiredName {
  #[serde(rename = "load")]
  Load,
  #[serde(rename = "DOMContentLoaded")]
  DOMContentLoaded,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventFiredEvent {
  pub frame_id: String,
  pub name: FiredName,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UncaughtErrorEvent {
  pub frame_id: String,
  pub message: String,
  pub stack: String,
  pub location: crate::runtime::ScriptLocation,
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
pub struct NavigationStartedEvent {
  pub frame_id: String,
  pub navigation_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigationCommittedEvent {
  pub frame_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub navigation_id: Option<String>,
  pub url: String,
  pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigationAbortedEvent {
  pub frame_id: String,
  pub navigation_id: String,
  pub error_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SameDocumentNavigationEvent {
  pub frame_id: String,
  pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DialogOpenedType {
  #[serde(rename = "prompt")]
  Prompt,
  #[serde(rename = "alert")]
  Alert,
  #[serde(rename = "confirm")]
  Confirm,
  #[serde(rename = "beforeunload")]
  Beforeunload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogOpenedEvent {
  pub dialog_id: String,
  pub r#type: DialogOpenedType,
  pub message: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub default_value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogClosedEvent {
  pub dialog_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingCalledEvent {
  pub execution_context_id: String,
  pub name: String,
  pub payload: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkClickedPhase {
  #[serde(rename = "before")]
  Before,
  #[serde(rename = "after")]
  After,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkClickedEvent {
  pub phase: LinkClickedPhase,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChooserOpenedEvent {
  pub execution_context_id: String,
  pub element: crate::runtime::RemoteObject,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerCreatedEvent {
  pub worker_id: String,
  pub frame_id: String,
  pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerDestroyedEvent {
  pub worker_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchMessageFromWorkerEvent {
  pub worker_id: String,
  pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketCreatedEvent {
  pub frame_id: String,
  pub wsid: String,
  #[serde(rename = "requestURL")]
  pub request_url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub worker_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketOpenedEvent {
  pub frame_id: String,
  pub request_id: String,
  pub wsid: String,
  #[serde(rename = "effectiveURL")]
  pub effective_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketClosedEvent {
  pub frame_id: String,
  pub wsid: String,
  pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrameSentEvent {
  pub frame_id: String,
  pub wsid: String,
  pub opcode: u32,
  pub data: String,
  pub timestamp: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrameReceivedEvent {
  pub frame_id: String,
  pub wsid: String,
  pub opcode: u32,
  pub data: String,
  pub timestamp: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastFrameEvent {
  pub data: String,
  pub device_width: f64,
  pub device_height: f64,
  pub timestamp: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Close {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub run_before_unload: Option<bool>,
}

impl Command for Close {
  const METHOD: &'static str = "Page.close";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetFileInputFiles<'a> {
  pub frame_id: &'a str,
  pub object_id: &'a str,
  pub files: &'a [String],
}

impl Command for SetFileInputFiles<'_> {
  const METHOD: &'static str = "Page.setFileInputFiles";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddBinding<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub world_name: Option<&'a str>,
  pub name: &'a str,
  pub script: &'a str,
}

impl Command for AddBinding<'_> {
  const METHOD: &'static str = "Page.addBinding";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetViewportSize {
  pub viewport_size: Option<Size>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub device_scale_factor: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub screen_size: Option<Size>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_mobile: Option<bool>,
}

impl Command for SetViewportSize {
  const METHOD: &'static str = "Page.setViewportSize";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetZoom {
  pub zoom: i64,
}

impl Command for SetZoom {
  const METHOD: &'static str = "Page.setZoom";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BringToFront {}

impl Command for BringToFront {
  const METHOD: &'static str = "Page.bringToFront";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetEmulatedMediaType {
  #[serde(rename = "screen")]
  Screen,
  #[serde(rename = "print")]
  Print,
  #[serde(rename = "")]
  Unset,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetEmulatedMedia {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub r#type: Option<SetEmulatedMediaType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub color_scheme: Option<crate::browser::ColorScheme>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reduced_motion: Option<crate::browser::ReducedMotion>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub forced_colors: Option<crate::browser::ForcedColors>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contrast: Option<crate::browser::Contrast>,
}

impl Command for SetEmulatedMedia {
  const METHOD: &'static str = "Page.setEmulatedMedia";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCacheDisabled {
  pub cache_disabled: bool,
}

impl Command for SetCacheDisabled {
  const METHOD: &'static str = "Page.setCacheDisabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DescribeNodeResponse {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub content_frame_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub owner_frame_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DescribeNode<'a> {
  pub frame_id: &'a str,
  pub object_id: &'a str,
}

impl Command for DescribeNode<'_> {
  const METHOD: &'static str = "Page.describeNode";
  type Response = DescribeNodeResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollIntoViewIfNeeded<'a> {
  pub frame_id: &'a str,
  pub object_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub rect: Option<Rect>,
}

impl Command for ScrollIntoViewIfNeeded<'_> {
  const METHOD: &'static str = "Page.scrollIntoViewIfNeeded";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetInitScripts<'a> {
  pub scripts: &'a [InitScript],
}

impl Command for SetInitScripts<'_> {
  const METHOD: &'static str = "Page.setInitScripts";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigateResponse {
  pub navigation_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Navigate<'a> {
  pub frame_id: &'a str,
  pub url: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub referer: Option<&'a str>,
}

impl Command for Navigate<'_> {
  const METHOD: &'static str = "Page.navigate";
  type Response = NavigateResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoBackResponse {
  pub success: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoBack<'a> {
  pub frame_id: &'a str,
}

impl Command for GoBack<'_> {
  const METHOD: &'static str = "Page.goBack";
  type Response = GoBackResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoForwardResponse {
  pub success: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoForward<'a> {
  pub frame_id: &'a str,
}

impl Command for GoForward<'_> {
  const METHOD: &'static str = "Page.goForward";
  type Response = GoForwardResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reload {}

impl Command for Reload {
  const METHOD: &'static str = "Page.reload";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptNodeResponse {
  pub remote_object: Option<crate::runtime::RemoteObject>,
}

#[expect(clippy::struct_field_names, reason = "these are the names of the protocol")]
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptNode<'a> {
  pub frame_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<&'a str>,
  pub execution_context_id: &'a str,
}

impl Command for AdoptNode<'_> {
  const METHOD: &'static str = "Page.adoptNode";
  type Response = AdoptNodeResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotResponse {
  pub data: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenshotMimeType {
  #[serde(rename = "image/png")]
  Png,
  #[serde(rename = "image/jpeg")]
  Jpeg,
  #[serde(rename = "image/webp")]
  Webp,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Screenshot {
  pub mime_type: ScreenshotMimeType,
  pub clip: Rect,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub quality: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub omit_device_scale_factor: Option<bool>,
}

impl Command for Screenshot {
  const METHOD: &'static str = "Page.screenshot";
  type Response = ScreenshotResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DOMPoint {
  pub x: f64,
  pub y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DOMQuad {
  pub p1: DOMPoint,
  pub p2: DOMPoint,
  pub p3: DOMPoint,
  pub p4: DOMPoint,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetContentQuadsResponse {
  pub quads: Vec<DOMQuad>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetContentQuads<'a> {
  pub frame_id: &'a str,
  pub object_id: &'a str,
}

impl Command for GetContentQuads<'_> {
  const METHOD: &'static str = "Page.getContentQuads";
  type Response = GetContentQuadsResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchKeyEvent<'a> {
  pub r#type: &'a str,
  pub key: &'a str,
  pub key_code: u32,
  pub location: u32,
  pub code: &'a str,
  pub repeat: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub text: Option<&'a str>,
}

impl Command for DispatchKeyEvent<'_> {
  const METHOD: &'static str = "Page.dispatchKeyEvent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchTouchEventResponse {
  pub default_prevented: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchTouchType {
  #[serde(rename = "touchStart")]
  Start,
  #[serde(rename = "touchEnd")]
  End,
  #[serde(rename = "touchMove")]
  Move,
  #[serde(rename = "touchCancel")]
  Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TouchPoint {
  pub x: f64,
  pub y: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub radius_x: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub radius_y: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub rotation_angle: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub force: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchTouchEvent<'a> {
  pub r#type: DispatchTouchType,
  pub touch_points: &'a [TouchPoint],
  pub modifiers: u32,
}

impl Command for DispatchTouchEvent<'_> {
  const METHOD: &'static str = "Page.dispatchTouchEvent";
  type Response = DispatchTouchEventResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchTapEvent {
  pub x: f64,
  pub y: f64,
  pub modifiers: u32,
}

impl Command for DispatchTapEvent {
  const METHOD: &'static str = "Page.dispatchTapEvent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchMouseType {
  #[serde(rename = "mousedown")]
  Mousedown,
  #[serde(rename = "mousemove")]
  Mousemove,
  #[serde(rename = "mouseup")]
  Mouseup,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchMouseEvent {
  pub r#type: DispatchMouseType,
  pub button: u32,
  pub x: f64,
  pub y: f64,
  pub modifiers: u32,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub click_count: Option<u32>,
  pub buttons: u32,
}

impl Command for DispatchMouseEvent {
  const METHOD: &'static str = "Page.dispatchMouseEvent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchWheelEvent {
  pub x: f64,
  pub y: f64,
  pub delta_x: f64,
  pub delta_y: f64,
  pub delta_z: f64,
  pub modifiers: u32,
}

impl Command for DispatchWheelEvent {
  const METHOD: &'static str = "Page.dispatchWheelEvent";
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
pub struct Crash {}

impl Command for Crash {
  const METHOD: &'static str = "Page.crash";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandleDialog<'a> {
  pub dialog_id: &'a str,
  pub accept: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub prompt_text: Option<&'a str>,
}

impl Command for HandleDialog<'_> {
  const METHOD: &'static str = "Page.handleDialog";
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
pub struct SendMessageToWorker<'a> {
  pub frame_id: &'a str,
  pub worker_id: &'a str,
  pub message: &'a str,
}

impl Command for SendMessageToWorker<'_> {
  const METHOD: &'static str = "Page.sendMessageToWorker";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScreencast {
  pub width: f64,
  pub height: f64,
  pub quality: u32,
}

impl Command for StartScreencast {
  const METHOD: &'static str = "Page.startScreencast";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastFrameAck {}

impl Command for ScreencastFrameAck {
  const METHOD: &'static str = "Page.screencastFrameAck";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopScreencast {}

impl Command for StopScreencast {
  const METHOD: &'static str = "Page.stopScreencast";
  type Response = EmptyResponse;
}
