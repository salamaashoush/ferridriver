//! The `Accessibility` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "Accessibility.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AXPropertyName {
  #[serde(rename = "actions")]
  Actions,
  #[serde(rename = "busy")]
  Busy,
  #[serde(rename = "disabled")]
  Disabled,
  #[serde(rename = "editable")]
  Editable,
  #[serde(rename = "focusable")]
  Focusable,
  #[serde(rename = "focused")]
  Focused,
  #[serde(rename = "hidden")]
  Hidden,
  #[serde(rename = "hiddenRoot")]
  HiddenRoot,
  #[serde(rename = "invalid")]
  Invalid,
  #[serde(rename = "keyshortcuts")]
  Keyshortcuts,
  #[serde(rename = "settable")]
  Settable,
  #[serde(rename = "roledescription")]
  Roledescription,
  #[serde(rename = "live")]
  Live,
  #[serde(rename = "atomic")]
  Atomic,
  #[serde(rename = "relevant")]
  Relevant,
  #[serde(rename = "root")]
  Root,
  #[serde(rename = "autocomplete")]
  Autocomplete,
  #[serde(rename = "hasPopup")]
  HasPopup,
  #[serde(rename = "level")]
  Level,
  #[serde(rename = "multiselectable")]
  Multiselectable,
  #[serde(rename = "orientation")]
  Orientation,
  #[serde(rename = "multiline")]
  Multiline,
  #[serde(rename = "readonly")]
  Readonly,
  #[serde(rename = "required")]
  Required,
  #[serde(rename = "valuemin")]
  Valuemin,
  #[serde(rename = "valuemax")]
  Valuemax,
  #[serde(rename = "valuetext")]
  Valuetext,
  #[serde(rename = "checked")]
  Checked,
  #[serde(rename = "expanded")]
  Expanded,
  #[serde(rename = "modal")]
  Modal,
  #[serde(rename = "pressed")]
  Pressed,
  #[serde(rename = "selected")]
  Selected,
  #[serde(rename = "activedescendant")]
  Activedescendant,
  #[serde(rename = "controls")]
  Controls,
  #[serde(rename = "describedby")]
  Describedby,
  #[serde(rename = "details")]
  Details,
  #[serde(rename = "errormessage")]
  Errormessage,
  #[serde(rename = "flowto")]
  Flowto,
  #[serde(rename = "labelledby")]
  Labelledby,
  #[serde(rename = "owns")]
  Owns,
  #[serde(rename = "url")]
  Url,
  #[serde(rename = "activeFullscreenElement")]
  ActiveFullscreenElement,
  #[serde(rename = "activeModalDialog")]
  ActiveModalDialog,
  #[serde(rename = "activeAriaModalDialog")]
  ActiveAriaModalDialog,
  #[serde(rename = "ariaHiddenElement")]
  AriaHiddenElement,
  #[serde(rename = "ariaHiddenSubtree")]
  AriaHiddenSubtree,
  #[serde(rename = "emptyAlt")]
  EmptyAlt,
  #[serde(rename = "emptyText")]
  EmptyText,
  #[serde(rename = "inertElement")]
  InertElement,
  #[serde(rename = "inertSubtree")]
  InertSubtree,
  #[serde(rename = "labelContainer")]
  LabelContainer,
  #[serde(rename = "labelFor")]
  LabelFor,
  #[serde(rename = "notRendered")]
  NotRendered,
  #[serde(rename = "notVisible")]
  NotVisible,
  #[serde(rename = "presentationalRole")]
  PresentationalRole,
  #[serde(rename = "probablyPresentational")]
  ProbablyPresentational,
  #[serde(rename = "inactiveCarouselTabContent")]
  InactiveCarouselTabContent,
  #[serde(rename = "uninteresting")]
  Uninteresting,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AXValueType {
  #[serde(rename = "boolean")]
  Boolean,
  #[serde(rename = "tristate")]
  Tristate,
  #[serde(rename = "booleanOrUndefined")]
  BooleanOrUndefined,
  #[serde(rename = "idref")]
  Idref,
  #[serde(rename = "idrefList")]
  IdrefList,
  #[serde(rename = "integer")]
  Integer,
  #[serde(rename = "node")]
  Node,
  #[serde(rename = "nodeList")]
  NodeList,
  #[serde(rename = "number")]
  Number,
  #[serde(rename = "string")]
  String,
  #[serde(rename = "computedString")]
  ComputedString,
  #[serde(rename = "token")]
  Token,
  #[serde(rename = "tokenList")]
  TokenList,
  #[serde(rename = "domRelation")]
  DomRelation,
  #[serde(rename = "role")]
  Role,
  #[serde(rename = "internalRole")]
  InternalRole,
  #[serde(rename = "valueUndefined")]
  ValueUndefined,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AXRelatedNode {
  #[serde(rename = "backendDOMNodeId")]
  pub backend_dom_node_id: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub idref: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub text: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AXValueSourceType {
  #[serde(rename = "attribute")]
  Attribute,
  #[serde(rename = "implicit")]
  Implicit,
  #[serde(rename = "style")]
  Style,
  #[serde(rename = "contents")]
  Contents,
  #[serde(rename = "placeholder")]
  Placeholder,
  #[serde(rename = "relatedElement")]
  RelatedElement,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AXValueNativeSourceType {
  #[serde(rename = "description")]
  Description,
  #[serde(rename = "figcaption")]
  Figcaption,
  #[serde(rename = "label")]
  Label,
  #[serde(rename = "labelfor")]
  Labelfor,
  #[serde(rename = "labelwrapped")]
  Labelwrapped,
  #[serde(rename = "legend")]
  Legend,
  #[serde(rename = "rubyannotation")]
  Rubyannotation,
  #[serde(rename = "tablecaption")]
  Tablecaption,
  #[serde(rename = "title")]
  Title,
  #[serde(rename = "other")]
  Other,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AXValueSource {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: AXValueSourceType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<AXValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub attribute: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub attribute_value: Option<AXValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub superseded: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub native_source: Option<AXValueNativeSourceType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub native_source_value: Option<AXValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub invalid: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub invalid_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AXValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: AXValueType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub related_nodes: Option<Vec<AXRelatedNode>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub sources: Option<Vec<AXValueSource>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AXProperty {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: AXPropertyName,
  pub value: AXValue,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AXNode {
  pub node_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub ignored: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ignored_reasons: Option<Vec<AXProperty>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub role: Option<AXValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub chrome_role: Option<AXValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<AXValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub description: Option<AXValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<AXValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub properties: Option<Vec<AXProperty>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub child_ids: Option<Vec<String>>,
  #[serde(rename = "backendDOMNodeId", skip_serializing_if = "Option::is_none")]
  pub backend_dom_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetPartialAXTreeResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub nodes: Vec<AXNode>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetPartialAXTree<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub fetch_relatives: Option<bool>,
}

impl Command for GetPartialAXTree<'_> {
  const METHOD: &'static str = "Accessibility.getPartialAXTree";
  type Response = GetPartialAXTreeResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetFullAXTreeResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub nodes: Vec<AXNode>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetFullAXTree<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub depth: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<&'a str>,
}

impl Command for GetFullAXTree<'_> {
  const METHOD: &'static str = "Accessibility.getFullAXTree";
  type Response = GetFullAXTreeResponse;
}
