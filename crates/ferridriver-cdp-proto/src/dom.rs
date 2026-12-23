//! The `DOM` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PhysicalAxes {
  #[serde(rename = "Horizontal")]
  Horizontal,
  #[serde(rename = "Vertical")]
  Vertical,
  #[serde(rename = "Both")]
  Both,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogicalAxes {
  #[serde(rename = "Inline")]
  Inline,
  #[serde(rename = "Block")]
  Block,
  #[serde(rename = "Both")]
  Both,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PseudoType {
  #[serde(rename = "first-line")]
  FirstLine,
  #[serde(rename = "first-letter")]
  FirstLetter,
  #[serde(rename = "checkmark")]
  Checkmark,
  #[serde(rename = "before")]
  Before,
  #[serde(rename = "after")]
  After,
  #[serde(rename = "expand-icon")]
  ExpandIcon,
  #[serde(rename = "picker-icon")]
  PickerIcon,
  #[serde(rename = "interest-button")]
  InterestButton,
  #[serde(rename = "marker")]
  Marker,
  #[serde(rename = "backdrop")]
  Backdrop,
  #[serde(rename = "column")]
  Column,
  #[serde(rename = "selection")]
  Selection,
  #[serde(rename = "search-text")]
  SearchText,
  #[serde(rename = "target-text")]
  TargetText,
  #[serde(rename = "spelling-error")]
  SpellingError,
  #[serde(rename = "grammar-error")]
  GrammarError,
  #[serde(rename = "highlight")]
  Highlight,
  #[serde(rename = "first-line-inherited")]
  FirstLineInherited,
  #[serde(rename = "scroll-marker")]
  ScrollMarker,
  #[serde(rename = "scroll-marker-group")]
  ScrollMarkerGroup,
  #[serde(rename = "scroll-button")]
  ScrollButton,
  #[serde(rename = "scrollbar")]
  Scrollbar,
  #[serde(rename = "scrollbar-thumb")]
  ScrollbarThumb,
  #[serde(rename = "scrollbar-button")]
  ScrollbarButton,
  #[serde(rename = "scrollbar-track")]
  ScrollbarTrack,
  #[serde(rename = "scrollbar-track-piece")]
  ScrollbarTrackPiece,
  #[serde(rename = "scrollbar-corner")]
  ScrollbarCorner,
  #[serde(rename = "resizer")]
  Resizer,
  #[serde(rename = "input-list-button")]
  InputListButton,
  #[serde(rename = "view-transition")]
  ViewTransition,
  #[serde(rename = "view-transition-group")]
  ViewTransitionGroup,
  #[serde(rename = "view-transition-image-pair")]
  ViewTransitionImagePair,
  #[serde(rename = "view-transition-group-children")]
  ViewTransitionGroupChildren,
  #[serde(rename = "view-transition-old")]
  ViewTransitionOld,
  #[serde(rename = "view-transition-new")]
  ViewTransitionNew,
  #[serde(rename = "placeholder")]
  Placeholder,
  #[serde(rename = "file-selector-button")]
  FileSelectorButton,
  #[serde(rename = "details-content")]
  DetailsContent,
  #[serde(rename = "picker")]
  Picker,
  #[serde(rename = "select-listbox")]
  SelectListbox,
  #[serde(rename = "permission-icon")]
  PermissionIcon,
  #[serde(rename = "overscroll-area-parent")]
  OverscrollAreaParent,
  #[serde(rename = "skeleton")]
  Skeleton,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShadowRootType {
  #[serde(rename = "user-agent")]
  UserAgent,
  #[serde(rename = "open")]
  Open,
  #[serde(rename = "closed")]
  Closed,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendNode {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub node_type: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub node_name: String,
  pub backend_node_id: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompatibilityMode {
  #[serde(rename = "QuirksMode")]
  QuirksMode,
  #[serde(rename = "LimitedQuirksMode")]
  LimitedQuirksMode,
  #[serde(rename = "NoQuirksMode")]
  NoQuirksMode,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Node {
  pub node_id: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent_id: Option<i64>,
  pub backend_node_id: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub node_type: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub node_name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub local_name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub node_value: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub child_node_count: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub children: Option<Vec<Node>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub attributes: Option<Vec<String>>,
  #[serde(rename = "documentURL", skip_serializing_if = "Option::is_none")]
  pub document_url: Option<String>,
  #[serde(rename = "baseURL", skip_serializing_if = "Option::is_none")]
  pub base_url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub public_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub system_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_subset: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub xml_version: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pseudo_type: Option<PseudoType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pseudo_identifier: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub shadow_root_type: Option<ShadowRootType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub content_document: Option<Box<Node>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub shadow_roots: Option<Vec<Node>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub template_content: Option<Box<Node>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pseudo_elements: Option<Vec<Node>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub imported_document: Option<Box<Node>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub distributed_nodes: Option<Vec<BackendNode>>,
  #[serde(rename = "isSVG", skip_serializing_if = "Option::is_none")]
  pub is_svg: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub compatibility_mode: Option<CompatibilityMode>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub assigned_slot: Option<BackendNode>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_scrollable: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub affected_by_starting_styles: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub adopted_style_sheets: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ad_provenance: Option<crate::network::AdProvenance>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DescribeNodeResponse {
  pub node: Node,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DescribeNode<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub depth: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pierce: Option<bool>,
}

impl Command for DescribeNode<'_> {
  const METHOD: &'static str = "DOM.describeNode";
  type Response = DescribeNodeResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub x: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub y: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub width: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub height: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollIntoViewIfNeeded<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub rect: Option<Rect>,
}

impl Command for ScrollIntoViewIfNeeded<'_> {
  const METHOD: &'static str = "DOM.scrollIntoViewIfNeeded";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disable {}

impl Command for Disable {
  const METHOD: &'static str = "DOM.disable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnableIncludeWhitespace {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "all")]
  All,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub include_whitespace: Option<EnableIncludeWhitespace>,
}

impl Command for Enable {
  const METHOD: &'static str = "DOM.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Focus<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<&'a str>,
}

impl Command for Focus<'_> {
  const METHOD: &'static str = "DOM.focus";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShapeOutsideInfo {
  pub bounds: Vec<f64>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub shape: Vec<Value>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub margin_shape: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxModel {
  pub content: Vec<f64>,
  pub padding: Vec<f64>,
  pub border: Vec<f64>,
  pub margin: Vec<f64>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub width: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub height: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub shape_outside: Option<ShapeOutsideInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetBoxModelResponse {
  pub model: BoxModel,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetBoxModel<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<&'a str>,
}

impl Command for GetBoxModel<'_> {
  const METHOD: &'static str = "DOM.getBoxModel";
  type Response = GetBoxModelResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetContentQuadsResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub quads: Vec<Vec<f64>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetContentQuads<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<&'a str>,
}

impl Command for GetContentQuads<'_> {
  const METHOD: &'static str = "DOM.getContentQuads";
  type Response = GetContentQuadsResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetDocumentResponse {
  pub root: Node,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetDocument {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub depth: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pierce: Option<bool>,
}

impl Command for GetDocument {
  const METHOD: &'static str = "DOM.getDocument";
  type Response = GetDocumentResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetNodeForLocationResponse {
  pub backend_node_id: i64,
  pub frame_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetNodeForLocation {
  pub x: i64,
  pub y: i64,
  #[serde(rename = "includeUserAgentShadowDOM", skip_serializing_if = "Option::is_none")]
  pub include_user_agent_shadow_dom: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ignore_pointer_events_none: Option<bool>,
}

impl Command for GetNodeForLocation {
  const METHOD: &'static str = "DOM.getNodeForLocation";
  type Response = GetNodeForLocationResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushNodesByBackendIdsToFrontendResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub node_ids: Vec<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushNodesByBackendIdsToFrontend<'a> {
  pub backend_node_ids: &'a [i64],
}

impl Command for PushNodesByBackendIdsToFrontend<'_> {
  const METHOD: &'static str = "DOM.pushNodesByBackendIdsToFrontend";
  type Response = PushNodesByBackendIdsToFrontendResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuerySelectorResponse {
  pub node_id: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuerySelector<'a> {
  pub node_id: i64,
  pub selector: &'a str,
}

impl Command for QuerySelector<'_> {
  const METHOD: &'static str = "DOM.querySelector";
  type Response = QuerySelectorResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestNodeResponse {
  pub node_id: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestNode<'a> {
  pub object_id: &'a str,
}

impl Command for RequestNode<'_> {
  const METHOD: &'static str = "DOM.requestNode";
  type Response = RequestNodeResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveNodeResponse {
  pub object: crate::runtime::RemoteObject,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveNode<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_group: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub execution_context_id: Option<i64>,
}

impl Command for ResolveNode<'_> {
  const METHOD: &'static str = "DOM.resolveNode";
  type Response = ResolveNodeResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetFileInputFiles<'a> {
  pub files: &'a [String],
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<&'a str>,
}

impl Command for SetFileInputFiles<'_> {
  const METHOD: &'static str = "DOM.setFileInputFiles";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetFrameOwnerResponse {
  pub backend_node_id: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetFrameOwner<'a> {
  pub frame_id: &'a str,
}

impl Command for GetFrameOwner<'_> {
  const METHOD: &'static str = "DOM.getFrameOwner";
  type Response = GetFrameOwnerResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rgba {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub g: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub b: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub a: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScrollOrientation {
  #[serde(rename = "horizontal")]
  Horizontal,
  #[serde(rename = "vertical")]
  Vertical,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}
