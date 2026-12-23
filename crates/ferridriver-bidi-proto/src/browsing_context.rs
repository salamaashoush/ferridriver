//! The `browsingContext` module.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Activate<'a> {
  pub context: &'a str,
}

impl Command for Activate<'_> {
  const METHOD: &'static str = "browsingContext.activate";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureScreenshotResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub data: String,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum CaptureScreenshotOrigin {
  #[serde(rename = "viewport")]
  Viewport,
  #[serde(rename = "document")]
  Document,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageFormat {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: String,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub quality: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxClipRectangle {
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub x: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub y: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub width: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub height: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElementClipRectangle {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub element: crate::script::SharedReference,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ClipRectangle {
  #[serde(rename = "box")]
  Box(BoxClipRectangle),
  #[serde(rename = "element")]
  Element(ElementClipRectangle),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageSize {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_width: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_height: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureScreenshot<'a> {
  pub context: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub origin: Option<CaptureScreenshotOrigin>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub format: Option<ImageFormat>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub clip: Option<ClipRectangle>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub image_size: Option<ImageSize>,
}

impl Command for CaptureScreenshot<'_> {
  const METHOD: &'static str = "browsingContext.captureScreenshot";
  type Response = CaptureScreenshotResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Close<'a> {
  pub context: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub prompt_unload: Option<bool>,
}

impl Command for Close<'_> {
  const METHOD: &'static str = "browsingContext.close";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateResult {
  pub context: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum CreateType {
  #[serde(rename = "tab")]
  Tab,
  #[serde(rename = "window")]
  Window,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Create<'a> {
  pub r#type: CreateType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reference_context: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub background: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<&'a str>,
}

impl Command for Create<'_> {
  const METHOD: &'static str = "browsingContext.create";
  type Response = CreateResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub children: Option<Vec<BaseInfo>>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub client_window: String,
  pub context: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub original_opener: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub user_context: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetTreeResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub contexts: Vec<BaseInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetTree<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_depth: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub root: Option<&'a str>,
  #[serde(rename = "moz:scope", skip_serializing_if = "Option::is_none")]
  pub moz_scope: Option<&'a str>,
}

impl Command for GetTree<'_> {
  const METHOD: &'static str = "browsingContext.getTree";
  type Response = GetTreeResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandleUserPrompt<'a> {
  pub context: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub accept: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_text: Option<&'a str>,
}

impl Command for HandleUserPrompt<'_> {
  const METHOD: &'static str = "browsingContext.handleUserPrompt";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocateNodesResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub nodes: Vec<crate::script::NodeRemoteValue>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityLocatorValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub role: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityLocator {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: AccessibilityLocatorValue,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CssLocator {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextLocatorValue {
  pub context: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextLocator {
  pub value: ContextLocatorValue,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum InnerTextLocatorMatchType {
  #[serde(rename = "full")]
  Full,
  #[serde(rename = "partial")]
  Partial,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InnerTextLocator {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ignore_case: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub match_type: Option<InnerTextLocatorMatchType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_depth: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XPathLocator {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Locator {
  #[serde(rename = "accessibility")]
  Accessibility(AccessibilityLocator),
  #[serde(rename = "css")]
  Css(CssLocator),
  #[serde(rename = "context")]
  Context(ContextLocator),
  #[serde(rename = "innerText")]
  InnerText(InnerTextLocator),
  #[serde(rename = "xpath")]
  Xpath(XPathLocator),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocateNodes<'a> {
  pub context: &'a str,
  pub locator: Locator,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_node_count: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub serialization_options: Option<crate::script::SerializationOptions>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub start_nodes: Option<&'a [crate::script::SharedReference]>,
}

impl Command for LocateNodes<'_> {
  const METHOD: &'static str = "browsingContext.locateNodes";
  type Response = LocateNodesResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigateResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ReadinessState {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "interactive")]
  Interactive,
  #[serde(rename = "complete")]
  Complete,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Navigate<'a> {
  pub context: &'a str,
  pub url: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub wait: Option<ReadinessState>,
}

impl Command for Navigate<'_> {
  const METHOD: &'static str = "browsingContext.navigate";
  type Response = NavigateResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub data: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintMarginParameters {
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub bottom: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub left: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub right: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub top: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum PrintOrientation {
  #[serde(rename = "portrait")]
  Portrait,
  #[serde(rename = "landscape")]
  Landscape,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintPageParameters {
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub height: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub width: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PrintPageRanges {
  Number(u64),
  Text(String),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Print<'a> {
  pub context: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub background: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub margin: Option<PrintMarginParameters>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub orientation: Option<PrintOrientation>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub page: Option<PrintPageParameters>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub page_ranges: Option<&'a [PrintPageRanges]>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub scale: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub shrink_to_fit: Option<bool>,
}

impl Command for Print<'_> {
  const METHOD: &'static str = "browsingContext.print";
  type Response = PrintResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reload<'a> {
  pub context: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ignore_cache: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub wait: Option<ReadinessState>,
}

impl Command for Reload<'_> {
  const METHOD: &'static str = "browsingContext.reload";
  type Response = NavigateResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetBypassCsp<'a> {
  pub bypass: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetBypassCsp<'_> {
  const METHOD: &'static str = "browsingContext.setBypassCSP";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewport {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub width: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub height: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetViewport<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub context: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub viewport: Option<Option<Viewport>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub device_pixel_ratio: Option<Option<f64>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetViewport<'_> {
  const METHOD: &'static str = "browsingContext.setViewport";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScreencastResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub screencast: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaTrackConstraints {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub width: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub height: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_rate: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScreencast<'a> {
  pub context: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub mime_type: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub video: Option<MediaTrackConstraints>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub audio: Option<bool>,
}

impl Command for StartScreencast<'_> {
  const METHOD: &'static str = "browsingContext.startScreencast";
  type Response = StartScreencastResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopScreencastResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub path: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopScreencast<'a> {
  pub screencast: &'a str,
}

impl Command for StopScreencast<'_> {
  const METHOD: &'static str = "browsingContext.stopScreencast";
  type Response = StopScreencastResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraverseHistory<'a> {
  pub context: &'a str,
  pub delta: i64,
}

impl Command for TraverseHistory<'_> {
  const METHOD: &'static str = "browsingContext.traverseHistory";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextCreatedParameters {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub children: Option<Vec<BaseInfo>>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub client_window: String,
  pub context: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub original_opener: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub user_context: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub has_planned_navigation: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseNavigationInfo {
  pub context: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryUpdatedParameters {
  pub context: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadWillBeginParams {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub download: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub suggested_filename: String,
  pub context: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadCanceledParams {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub download: String,
  pub context: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadCompleteParams {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub download: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub filepath: Option<String>,
  pub context: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status")]
pub enum DownloadEndParams {
  #[serde(rename = "canceled")]
  Canceled(DownloadCanceledParams),
  #[serde(rename = "complete")]
  Complete(DownloadCompleteParams),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum UserPromptType {
  #[serde(rename = "alert")]
  Alert,
  #[serde(rename = "beforeunload")]
  Beforeunload,
  #[serde(rename = "confirm")]
  Confirm,
  #[serde(rename = "prompt")]
  Prompt,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPromptClosedParameters {
  pub context: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub accepted: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: UserPromptType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_text: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPromptOpenedParameters {
  pub context: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub handler: crate::session::UserPromptHandlerType,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub message: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: UserPromptType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub default_value: Option<String>,
}
