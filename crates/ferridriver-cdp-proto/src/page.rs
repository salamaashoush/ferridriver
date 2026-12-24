//! The `Page` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewport {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub x: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub y: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub width: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub height: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub scale: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddScriptToEvaluateOnNewDocumentResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub identifier: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddScriptToEvaluateOnNewDocument<'a> {
  pub source: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub world_name: Option<&'a str>,
  #[serde(rename = "includeCommandLineAPI", skip_serializing_if = "Option::is_none")]
  pub include_command_line_api: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub run_immediately: Option<bool>,
}

impl Command for AddScriptToEvaluateOnNewDocument<'_> {
  const METHOD: &'static str = "Page.addScriptToEvaluateOnNewDocument";
  type Response = AddScriptToEvaluateOnNewDocumentResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BringToFront {}

impl Command for BringToFront {
  const METHOD: &'static str = "Page.bringToFront";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureScreenshotResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub data: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureScreenshotFormat {
  #[serde(rename = "jpeg")]
  Jpeg,
  #[serde(rename = "png")]
  Png,
  #[serde(rename = "webp")]
  Webp,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureScreenshot {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub format: Option<CaptureScreenshotFormat>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub quality: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub clip: Option<Viewport>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub from_surface: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub capture_beyond_viewport: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub optimize_for_speed: Option<bool>,
}

impl Command for CaptureScreenshot {
  const METHOD: &'static str = "Page.captureScreenshot";
  type Response = CaptureScreenshotResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateIsolatedWorldResponse {
  pub execution_context_id: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateIsolatedWorld<'a> {
  pub frame_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub world_name: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub grant_univeral_access: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub content_security_policy: Option<&'a str>,
}

impl Command for CreateIsolatedWorld<'_> {
  const METHOD: &'static str = "Page.createIsolatedWorld";
  type Response = CreateIsolatedWorldResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disable {}

impl Command for Disable {
  const METHOD: &'static str = "Page.disable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub enable_file_chooser_opened_event: Option<bool>,
}

impl Command for Enable {
  const METHOD: &'static str = "Page.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityOriginDetails {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub is_localhost: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdFrameType {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "child")]
  Child,
  #[serde(rename = "root")]
  Root,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdFrameExplanation {
  #[serde(rename = "ParentIsAd")]
  ParentIsAd,
  #[serde(rename = "CreatedByAdScript")]
  CreatedByAdScript,
  #[serde(rename = "MatchedBlockingRule")]
  MatchedBlockingRule,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdFrameStatus {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub ad_frame_type: AdFrameType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub explanations: Option<Vec<AdFrameExplanation>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecureContextType {
  #[serde(rename = "Secure")]
  Secure,
  #[serde(rename = "SecureLocalhost")]
  SecureLocalhost,
  #[serde(rename = "InsecureScheme")]
  InsecureScheme,
  #[serde(rename = "InsecureAncestor")]
  InsecureAncestor,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrossOriginIsolatedContextType {
  #[serde(rename = "Isolated")]
  Isolated,
  #[serde(rename = "NotIsolated")]
  NotIsolated,
  #[serde(rename = "NotIsolatedFeatureDisabled")]
  NotIsolatedFeatureDisabled,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GatedAPIFeatures {
  #[serde(rename = "SharedArrayBuffers")]
  SharedArrayBuffers,
  #[serde(rename = "SharedArrayBuffersTransferAllowed")]
  SharedArrayBuffersTransferAllowed,
  #[serde(rename = "PerformanceMeasureMemory")]
  PerformanceMeasureMemory,
  #[serde(rename = "PerformanceProfile")]
  PerformanceProfile,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
  pub id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent_id: Option<String>,
  pub loader_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url_fragment: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub domain_and_registry: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub security_origin: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub security_origin_details: Option<SecurityOriginDetails>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub mime_type: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unreachable_url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ad_frame_status: Option<AdFrameStatus>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub secure_context_type: Option<SecureContextType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cross_origin_isolated_context_type: Option<CrossOriginIsolatedContextType>,
  #[serde(rename = "gatedAPIFeatures", skip_serializing_if = "Option::is_none")]
  pub gated_api_features: Option<Vec<GatedAPIFeatures>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameTree {
  pub frame: Frame,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub child_frames: Option<Vec<FrameTree>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetFrameTreeResponse {
  pub frame_tree: FrameTree,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetFrameTree {}

impl Command for GetFrameTree {
  const METHOD: &'static str = "Page.getFrameTree";
  type Response = GetFrameTreeResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutViewport {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub page_x: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub page_y: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub client_width: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub client_height: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualViewport {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub offset_x: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub offset_y: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub page_x: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub page_y: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub client_width: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub client_height: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub scale: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub zoom: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetLayoutMetricsResponse {
  pub layout_viewport: LayoutViewport,
  pub visual_viewport: VisualViewport,
  pub content_size: crate::dom::Rect,
  pub css_layout_viewport: LayoutViewport,
  pub css_visual_viewport: VisualViewport,
  pub css_content_size: crate::dom::Rect,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetLayoutMetrics {}

impl Command for GetLayoutMetrics {
  const METHOD: &'static str = "Page.getLayoutMetrics";
  type Response = GetLayoutMetricsResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionType {
  #[serde(rename = "link")]
  Link,
  #[serde(rename = "typed")]
  Typed,
  #[serde(rename = "address_bar")]
  AddressBar,
  #[serde(rename = "auto_bookmark")]
  AutoBookmark,
  #[serde(rename = "auto_subframe")]
  AutoSubframe,
  #[serde(rename = "manual_subframe")]
  ManualSubframe,
  #[serde(rename = "generated")]
  Generated,
  #[serde(rename = "auto_toplevel")]
  AutoToplevel,
  #[serde(rename = "form_submit")]
  FormSubmit,
  #[serde(rename = "reload")]
  Reload,
  #[serde(rename = "keyword")]
  Keyword,
  #[serde(rename = "keyword_generated")]
  KeywordGenerated,
  #[serde(rename = "other")]
  Other,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigationEntry {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub id: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(rename = "userTypedURL", default, deserialize_with = "crate::or_default")]
  pub user_typed_url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub title: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub transition_type: TransitionType,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetNavigationHistoryResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub current_index: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub entries: Vec<NavigationEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetNavigationHistory {}

impl Command for GetNavigationHistory {
  const METHOD: &'static str = "Page.getNavigationHistory";
  type Response = GetNavigationHistoryResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetNavigationHistory {}

impl Command for ResetNavigationHistory {
  const METHOD: &'static str = "Page.resetNavigationHistory";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandleJavaScriptDialog<'a> {
  pub accept: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub prompt_text: Option<&'a str>,
}

impl Command for HandleJavaScriptDialog<'_> {
  const METHOD: &'static str = "Page.handleJavaScriptDialog";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigateResponse {
  pub frame_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub loader_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub error_text: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_download: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReferrerPolicy {
  #[serde(rename = "noReferrer")]
  NoReferrer,
  #[serde(rename = "noReferrerWhenDowngrade")]
  NoReferrerWhenDowngrade,
  #[serde(rename = "origin")]
  Origin,
  #[serde(rename = "originWhenCrossOrigin")]
  OriginWhenCrossOrigin,
  #[serde(rename = "sameOrigin")]
  SameOrigin,
  #[serde(rename = "strictOrigin")]
  StrictOrigin,
  #[serde(rename = "strictOriginWhenCrossOrigin")]
  StrictOriginWhenCrossOrigin,
  #[serde(rename = "unsafeUrl")]
  UnsafeUrl,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Navigate<'a> {
  pub url: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub referrer: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub transition_type: Option<TransitionType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub referrer_policy: Option<ReferrerPolicy>,
}

impl Command for Navigate<'_> {
  const METHOD: &'static str = "Page.navigate";
  type Response = NavigateResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigateToHistoryEntry {
  pub entry_id: i64,
}

impl Command for NavigateToHistoryEntry {
  const METHOD: &'static str = "Page.navigateToHistoryEntry";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintToPDFResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub data: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stream: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrintToPDFTransferMode {
  #[serde(rename = "ReturnAsBase64")]
  AsBase64,
  #[serde(rename = "ReturnAsStream")]
  AsStream,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintToPDF<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub landscape: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub display_header_footer: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub print_background: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub scale: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub paper_width: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub paper_height: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub margin_top: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub margin_bottom: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub margin_left: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub margin_right: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub page_ranges: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub header_template: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub footer_template: Option<&'a str>,
  #[serde(rename = "preferCSSPageSize", skip_serializing_if = "Option::is_none")]
  pub prefer_css_page_size: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub transfer_mode: Option<PrintToPDFTransferMode>,
  #[serde(rename = "generateTaggedPDF", skip_serializing_if = "Option::is_none")]
  pub generate_tagged_pdf: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub generate_document_outline: Option<bool>,
}

impl Command for PrintToPDF<'_> {
  const METHOD: &'static str = "Page.printToPDF";
  type Response = PrintToPDFResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reload<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ignore_cache: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub script_to_evaluate_on_load: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub loader_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub check_for_repost: Option<bool>,
}

impl Command for Reload<'_> {
  const METHOD: &'static str = "Page.reload";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveScriptToEvaluateOnNewDocument<'a> {
  pub identifier: &'a str,
}

impl Command for RemoveScriptToEvaluateOnNewDocument<'_> {
  const METHOD: &'static str = "Page.removeScriptToEvaluateOnNewDocument";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastFrameAck {
  pub session_id: i64,
}

impl Command for ScreencastFrameAck {
  const METHOD: &'static str = "Page.screencastFrameAck";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetBypassCSP {
  pub enabled: bool,
}

impl Command for SetBypassCSP {
  const METHOD: &'static str = "Page.setBypassCSP";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDocumentContent<'a> {
  pub frame_id: &'a str,
  pub html: &'a str,
}

impl Command for SetDocumentContent<'_> {
  const METHOD: &'static str = "Page.setDocumentContent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetLifecycleEventsEnabled {
  pub enabled: bool,
}

impl Command for SetLifecycleEventsEnabled {
  const METHOD: &'static str = "Page.setLifecycleEventsEnabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartScreencastFormat {
  #[serde(rename = "jpeg")]
  Jpeg,
  #[serde(rename = "png")]
  Png,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScreencast {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub format: Option<StartScreencastFormat>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub quality: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_width: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_height: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub every_nth_frame: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_frames_in_flight: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub send_last_frame: Option<bool>,
}

impl Command for StartScreencast {
  const METHOD: &'static str = "Page.startScreencast";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScreenRecordingResponse {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stream: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartScreenRecordingCaptureArea {
  #[serde(rename = "target")]
  Target,
  #[serde(rename = "browserWindow")]
  BrowserWindow,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScreenRecording {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub audio: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_width: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_height: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_rate: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub capture_area: Option<StartScreenRecordingCaptureArea>,
}

impl Command for StartScreenRecording {
  const METHOD: &'static str = "Page.startScreenRecording";
  type Response = StartScreenRecordingResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopScreenRecordingResponse {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stream: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopScreenRecording {}

impl Command for StopScreenRecording {
  const METHOD: &'static str = "Page.stopScreenRecording";
  type Response = StopScreenRecordingResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopLoading {}

impl Command for StopLoading {
  const METHOD: &'static str = "Page.stopLoading";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Close {}

impl Command for Close {
  const METHOD: &'static str = "Page.close";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopScreencast {}

impl Command for StopScreencast {
  const METHOD: &'static str = "Page.stopScreencast";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetInterceptFileChooserDialogMode {
  #[serde(rename = "handle")]
  Handle,
  #[serde(rename = "cancel")]
  Cancel,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetInterceptFileChooserDialog {
  pub enabled: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cancel: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub mode: Option<SetInterceptFileChooserDialogMode>,
}

impl Command for SetInterceptFileChooserDialog {
  const METHOD: &'static str = "Page.setInterceptFileChooserDialog";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomContentEventFiredEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileChooserOpenedMode {
  #[serde(rename = "selectSingle")]
  Single,
  #[serde(rename = "selectMultiple")]
  Multiple,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileChooserOpenedType {
  #[serde(rename = "openFile")]
  OpenFile,
  #[serde(rename = "saveFile")]
  SaveFile,
  #[serde(rename = "directory")]
  Directory,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChooserOpenedEvent {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub mode: FileChooserOpenedMode,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub r#type: Option<FileChooserOpenedType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub request_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameAttachedEvent {
  pub frame_id: String,
  pub parent_frame_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack: Option<crate::runtime::StackTrace>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameDetachedReason {
  #[serde(rename = "remove")]
  Remove,
  #[serde(rename = "swap")]
  Swap,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameDetachedEvent {
  pub frame_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reason: Option<FrameDetachedReason>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NavigationType {
  #[serde(rename = "Navigation")]
  Navigation,
  #[serde(rename = "BackForwardCacheRestore")]
  BackForwardCacheRestore,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameNavigatedEvent {
  pub frame: Frame,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub r#type: Option<NavigationType>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameStartedNavigatingNavigationType {
  #[serde(rename = "reload")]
  Reload,
  #[serde(rename = "reloadBypassingCache")]
  ReloadBypassingCache,
  #[serde(rename = "restore")]
  Restore,
  #[serde(rename = "restoreWithPost")]
  RestoreWithPost,
  #[serde(rename = "historySameDocument")]
  HistorySameDocument,
  #[serde(rename = "historyDifferentDocument")]
  HistoryDifferentDocument,
  #[serde(rename = "sameDocument")]
  SameDocument,
  #[serde(rename = "differentDocument")]
  DifferentDocument,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameStartedNavigatingEvent {
  pub frame_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  pub loader_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation_type: FrameStartedNavigatingNavigationType,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientNavigationReason {
  #[serde(rename = "anchorClick")]
  AnchorClick,
  #[serde(rename = "formSubmissionGet")]
  FormSubmissionGet,
  #[serde(rename = "formSubmissionPost")]
  FormSubmissionPost,
  #[serde(rename = "httpHeaderRefresh")]
  HttpHeaderRefresh,
  #[serde(rename = "initialFrameNavigation")]
  InitialFrameNavigation,
  #[serde(rename = "metaTagRefresh")]
  MetaTagRefresh,
  #[serde(rename = "other")]
  Other,
  #[serde(rename = "pageBlockInterstitial")]
  PageBlockInterstitial,
  #[serde(rename = "reload")]
  Reload,
  #[serde(rename = "scriptInitiated")]
  ScriptInitiated,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientNavigationDisposition {
  #[serde(rename = "currentTab")]
  CurrentTab,
  #[serde(rename = "newTab")]
  NewTab,
  #[serde(rename = "newWindow")]
  NewWindow,
  #[serde(rename = "download")]
  Download,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameRequestedNavigationEvent {
  pub frame_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub reason: ClientNavigationReason,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub disposition: ClientNavigationDisposition,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavascriptDialogClosedEvent {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub result: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub user_input: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DialogType {
  #[serde(rename = "alert")]
  Alert,
  #[serde(rename = "confirm")]
  Confirm,
  #[serde(rename = "prompt")]
  Prompt,
  #[serde(rename = "beforeunload")]
  Beforeunload,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavascriptDialogOpeningEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub message: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: DialogType,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub has_browser_handler: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub default_prompt: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEventEvent {
  pub frame_id: String,
  pub loader_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadEventFiredEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NavigatedWithinDocumentNavigationType {
  #[serde(rename = "fragment")]
  Fragment,
  #[serde(rename = "historyApi")]
  HistoryApi,
  #[serde(rename = "other")]
  Other,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigatedWithinDocumentEvent {
  pub frame_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation_type: NavigatedWithinDocumentNavigationType,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastFrameMetadata {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub offset_top: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub page_scale_factor: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub device_width: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub device_height: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub scroll_offset_x: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub scroll_offset_y: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timestamp: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub monotonic_timestamp: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastFrameEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub data: String,
  pub metadata: ScreencastFrameMetadata,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub session_id: i64,
}
