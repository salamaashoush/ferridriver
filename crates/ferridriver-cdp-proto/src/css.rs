//! The `CSS` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disable {}

impl Command for Disable {
  const METHOD: &'static str = "CSS.disable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "CSS.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForcePseudoState<'a> {
  pub node_id: i64,
  pub forced_pseudo_classes: &'a [String],
}

impl Command for ForcePseudoState<'_> {
  const METHOD: &'static str = "CSS.forcePseudoState";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSComputedStyleProperty {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputedStyleExtraFields {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub is_appearance_base: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetComputedStyleForNodeResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub computed_style: Vec<CSSComputedStyleProperty>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub extra_fields: Option<ComputedStyleExtraFields>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetComputedStyleForNode {
  pub node_id: i64,
}

impl Command for GetComputedStyleForNode {
  const METHOD: &'static str = "CSS.getComputedStyleForNode";
  type Response = GetComputedStyleForNodeResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRange {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub start_line: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub start_column: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub end_line: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub end_column: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSProperty {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub important: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub implicit: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub text: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parsed_ok: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub disabled: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub range: Option<SourceRange>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub longhand_properties: Option<Vec<CSSProperty>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShorthandEntry {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub important: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSStyle {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub css_properties: Vec<CSSProperty>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub shorthand_entries: Vec<ShorthandEntry>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub css_text: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub range: Option<SourceRange>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpecificityComponent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub a: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub b: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub c: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Specificity {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub a: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub b: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub c: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub components: Option<Vec<SpecificityComponent>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Value {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub range: Option<SourceRange>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub specificity: Option<Specificity>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectorList {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub selectors: Vec<Value>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StyleSheetOrigin {
  #[serde(rename = "injected")]
  Injected,
  #[serde(rename = "user-agent")]
  UserAgent,
  #[serde(rename = "inspector")]
  Inspector,
  #[serde(rename = "regular")]
  Regular,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CSSMediaSource {
  #[serde(rename = "mediaRule")]
  MediaRule,
  #[serde(rename = "importRule")]
  ImportRule,
  #[serde(rename = "linkedSheet")]
  LinkedSheet,
  #[serde(rename = "inlineSheet")]
  InlineSheet,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaQueryExpression {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub unit: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub feature: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value_range: Option<SourceRange>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub computed_length: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaQuery {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub expressions: Vec<MediaQueryExpression>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSMedia {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub source: CSSMediaSource,
  #[serde(rename = "sourceURL", skip_serializing_if = "Option::is_none")]
  pub source_url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub range: Option<SourceRange>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub media_list: Option<Vec<MediaQuery>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSContainerQuery {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub range: Option<SourceRange>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub physical_axes: Option<crate::dom::PhysicalAxes>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub logical_axes: Option<crate::dom::LogicalAxes>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub queries_scroll_state: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub queries_anchored: Option<bool>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub condition_text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSSupports {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub active: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub range: Option<SourceRange>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSLayer {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub range: Option<SourceRange>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSScope {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub range: Option<SourceRange>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CSSRuleType {
  #[serde(rename = "MediaRule")]
  MediaRule,
  #[serde(rename = "SupportsRule")]
  SupportsRule,
  #[serde(rename = "ContainerRule")]
  ContainerRule,
  #[serde(rename = "LayerRule")]
  LayerRule,
  #[serde(rename = "ScopeRule")]
  ScopeRule,
  #[serde(rename = "StyleRule")]
  StyleRule,
  #[serde(rename = "StartingStyleRule")]
  StartingStyleRule,
  #[serde(rename = "NavigationRule")]
  NavigationRule,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSStartingStyle {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub range: Option<SourceRange>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSNavigation {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub active: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub range: Option<SourceRange>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSRule {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
  pub selector_list: SelectorList,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub nesting_selectors: Option<Vec<String>>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: StyleSheetOrigin,
  pub style: CSSStyle,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub origin_tree_scope_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub media: Option<Vec<CSSMedia>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub container_queries: Option<Vec<CSSContainerQuery>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub supports: Option<Vec<CSSSupports>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub layers: Option<Vec<CSSLayer>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub scopes: Option<Vec<CSSScope>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub rule_types: Option<Vec<CSSRuleType>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub starting_styles: Option<Vec<CSSStartingStyle>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub navigations: Option<Vec<CSSNavigation>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleMatch {
  pub rule: CSSRule,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub matching_selectors: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PseudoElementMatches {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub pseudo_type: crate::dom::PseudoType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pseudo_identifier: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub matches: Vec<RuleMatch>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InheritedStyleEntry {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub inline_style: Option<CSSStyle>,
  #[serde(rename = "matchedCSSRules", default, deserialize_with = "crate::or_default")]
  pub matched_css_rules: Vec<RuleMatch>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InheritedPseudoElementMatches {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub pseudo_elements: Vec<PseudoElementMatches>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSKeyframeRule {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: StyleSheetOrigin,
  pub key_text: Value,
  pub style: CSSStyle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSKeyframesRule {
  pub animation_name: Value,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub keyframes: Vec<CSSKeyframeRule>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSPositionTryRule {
  pub name: Value,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: StyleSheetOrigin,
  pub style: CSSStyle,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSPropertyRule {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: StyleSheetOrigin,
  pub property_name: Value,
  pub style: CSSStyle,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSPropertyRegistration {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub property_name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub initial_value: Option<Value>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub inherits: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub syntax: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CSSAtRuleType {
  #[serde(rename = "font-face")]
  FontFace,
  #[serde(rename = "font-feature-values")]
  FontFeatureValues,
  #[serde(rename = "font-palette-values")]
  FontPaletteValues,
  #[serde(rename = "counter-style")]
  CounterStyle,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CSSAtRuleSubsection {
  #[serde(rename = "swash")]
  Swash,
  #[serde(rename = "annotation")]
  Annotation,
  #[serde(rename = "ornaments")]
  Ornaments,
  #[serde(rename = "stylistic")]
  Stylistic,
  #[serde(rename = "styleset")]
  Styleset,
  #[serde(rename = "character-variant")]
  CharacterVariant,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSAtRule {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: CSSAtRuleType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub subsection: Option<CSSAtRuleSubsection>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: StyleSheetOrigin,
  pub style: CSSStyle,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSFunctionParameter {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSFunctionConditionNode {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub media: Option<CSSMedia>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub container_queries: Option<CSSContainerQuery>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub supports: Option<CSSSupports>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub navigation: Option<CSSNavigation>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub children: Vec<CSSFunctionNode>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub condition_text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSFunctionNode {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub condition: Option<CSSFunctionConditionNode>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style: Option<CSSStyle>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSFunctionRule {
  pub name: Value,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style_sheet_id: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: StyleSheetOrigin,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub parameters: Vec<CSSFunctionParameter>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub children: Vec<CSSFunctionNode>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub origin_tree_scope_node_id: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetMatchedStylesForNodeResponse {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub inline_style: Option<CSSStyle>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub attributes_style: Option<CSSStyle>,
  #[serde(rename = "matchedCSSRules", skip_serializing_if = "Option::is_none")]
  pub matched_css_rules: Option<Vec<RuleMatch>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pseudo_elements: Option<Vec<PseudoElementMatches>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub inherited: Option<Vec<InheritedStyleEntry>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub inherited_pseudo_elements: Option<Vec<InheritedPseudoElementMatches>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub css_keyframes_rules: Option<Vec<CSSKeyframesRule>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub css_position_try_rules: Option<Vec<CSSPositionTryRule>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub active_position_fallback_index: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub css_property_rules: Option<Vec<CSSPropertyRule>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub css_property_registrations: Option<Vec<CSSPropertyRegistration>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub css_at_rules: Option<Vec<CSSAtRule>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent_layout_node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub css_function_rules: Option<Vec<CSSFunctionRule>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetMatchedStylesForNode {
  pub node_id: i64,
}

impl Command for GetMatchedStylesForNode {
  const METHOD: &'static str = "CSS.getMatchedStylesForNode";
  type Response = GetMatchedStylesForNodeResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetStyleSheetTextResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetStyleSheetText<'a> {
  pub style_sheet_id: &'a str,
}

impl Command for GetStyleSheetText<'_> {
  const METHOD: &'static str = "CSS.getStyleSheetText";
  type Response = GetStyleSheetTextResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartRuleUsageTracking {}

impl Command for StartRuleUsageTracking {
  const METHOD: &'static str = "CSS.startRuleUsageTracking";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleUsage {
  pub style_sheet_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub start_offset: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub end_offset: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub used: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopRuleUsageTrackingResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub rule_usage: Vec<RuleUsage>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopRuleUsageTracking {}

impl Command for StopRuleUsageTracking {
  const METHOD: &'static str = "CSS.stopRuleUsageTracking";
  type Response = StopRuleUsageTrackingResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CSSStyleSheetHeader {
  pub style_sheet_id: String,
  pub frame_id: String,
  #[serde(rename = "sourceURL", default, deserialize_with = "crate::or_default")]
  pub source_url: String,
  #[serde(rename = "sourceMapURL", skip_serializing_if = "Option::is_none")]
  pub source_map_url: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: StyleSheetOrigin,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub title: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub owner_node: Option<i64>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub disabled: bool,
  #[serde(rename = "hasSourceURL", skip_serializing_if = "Option::is_none")]
  pub has_source_url: Option<bool>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub is_inline: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub is_mutable: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub is_constructed: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub start_line: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub start_column: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub length: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub end_line: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub end_column: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub loading_failed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StyleSheetAddedEvent {
  pub header: CSSStyleSheetHeader,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StyleSheetRemovedEvent {
  pub style_sheet_id: String,
}
