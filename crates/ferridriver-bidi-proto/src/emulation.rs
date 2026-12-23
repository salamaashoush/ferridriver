//! The `emulation` module.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ForcedColorsModeTheme {
  #[serde(rename = "light")]
  Light,
  #[serde(rename = "dark")]
  Dark,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetForcedColorsModeThemeOverride<'a> {
  pub theme: Option<ForcedColorsModeTheme>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetForcedColorsModeThemeOverride<'_> {
  const METHOD: &'static str = "emulation.setForcedColorsModeThemeOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeolocationCoordinates {
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub latitude: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub longitude: f64,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(tag = "type", rename = "positionUnavailable")]
pub struct GeolocationPositionError {}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetGeolocationOverride<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub coordinates: Option<Option<GeolocationCoordinates>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub error: Option<GeolocationPositionError>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetGeolocationOverride<'_> {
  const METHOD: &'static str = "emulation.setGeolocationOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetLocaleOverride<'a> {
  pub locale: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetLocaleOverride<'_> {
  const METHOD: &'static str = "emulation.setLocaleOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesAnyHover {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "hover")]
  Hover,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesAnyPointer {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "coarse")]
  Coarse,
  #[serde(rename = "fine")]
  Fine,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesColorGamut {
  #[serde(rename = "srgb")]
  Srgb,
  #[serde(rename = "p3")]
  P3,
  #[serde(rename = "rec2020")]
  Rec2020,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesDisplayMode {
  #[serde(rename = "fullscreen")]
  Fullscreen,
  #[serde(rename = "standalone")]
  Standalone,
  #[serde(rename = "minimal-ui")]
  MinimalUi,
  #[serde(rename = "browser")]
  Browser,
  #[serde(rename = "picture-in-picture")]
  PictureInPicture,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesDynamicRange {
  #[serde(rename = "standard")]
  Standard,
  #[serde(rename = "high")]
  High,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesEnvironmentBlending {
  #[serde(rename = "opaque")]
  Opaque,
  #[serde(rename = "additive")]
  Additive,
  #[serde(rename = "subtractive")]
  Subtractive,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesForcedColors {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "active")]
  Active,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesHover {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "hover")]
  Hover,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesInvertedColors {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "inverted")]
  Inverted,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesNavControls {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "back")]
  Back,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesOverflowBlock {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "scroll")]
  Scroll,
  #[serde(rename = "optional-paged")]
  OptionalPaged,
  #[serde(rename = "paged")]
  Paged,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesOverflowInline {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "scroll")]
  Scroll,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesPointer {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "coarse")]
  Coarse,
  #[serde(rename = "fine")]
  Fine,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesPrefersColorScheme {
  #[serde(rename = "light")]
  Light,
  #[serde(rename = "dark")]
  Dark,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesPrefersContrast {
  #[serde(rename = "no-preference")]
  NoPreference,
  #[serde(rename = "more")]
  More,
  #[serde(rename = "less")]
  Less,
  #[serde(rename = "custom")]
  Custom,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesPrefersReducedData {
  #[serde(rename = "no-preference")]
  NoPreference,
  #[serde(rename = "reduce")]
  Reduce,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesPrefersReducedMotion {
  #[serde(rename = "no-preference")]
  NoPreference,
  #[serde(rename = "reduce")]
  Reduce,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesPrefersReducedTransparency {
  #[serde(rename = "no-preference")]
  NoPreference,
  #[serde(rename = "reduce")]
  Reduce,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesScan {
  #[serde(rename = "interlace")]
  Interlace,
  #[serde(rename = "progressive")]
  Progressive,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesScripting {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "initial-only")]
  InitialOnly,
  #[serde(rename = "enabled")]
  Enabled,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesUpdate {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "slow")]
  Slow,
  #[serde(rename = "fast")]
  Fast,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesVideoColorGamut {
  #[serde(rename = "srgb")]
  Srgb,
  #[serde(rename = "p3")]
  P3,
  #[serde(rename = "rec2020")]
  Rec2020,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaFeaturesVideoDynamicRange {
  #[serde(rename = "standard")]
  Standard,
  #[serde(rename = "high")]
  High,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaFeatures {
  #[serde(rename = "any-hover", skip_serializing_if = "Option::is_none")]
  pub any_hover: Option<Option<MediaFeaturesAnyHover>>,
  #[serde(rename = "any-pointer", skip_serializing_if = "Option::is_none")]
  pub any_pointer: Option<Option<MediaFeaturesAnyPointer>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub color: Option<Option<u64>>,
  #[serde(rename = "color-gamut", skip_serializing_if = "Option::is_none")]
  pub color_gamut: Option<Option<MediaFeaturesColorGamut>>,
  #[serde(rename = "color-index", skip_serializing_if = "Option::is_none")]
  pub color_index: Option<Option<u64>>,
  #[serde(rename = "display-mode", skip_serializing_if = "Option::is_none")]
  pub display_mode: Option<Option<MediaFeaturesDisplayMode>>,
  #[serde(rename = "dynamic-range", skip_serializing_if = "Option::is_none")]
  pub dynamic_range: Option<Option<MediaFeaturesDynamicRange>>,
  #[serde(rename = "environment-blending", skip_serializing_if = "Option::is_none")]
  pub environment_blending: Option<Option<MediaFeaturesEnvironmentBlending>>,
  #[serde(rename = "forced-colors", skip_serializing_if = "Option::is_none")]
  pub forced_colors: Option<Option<MediaFeaturesForcedColors>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub grid: Option<Option<u64>>,
  #[serde(rename = "horizontal-viewport-segments", skip_serializing_if = "Option::is_none")]
  pub horizontal_viewport_segments: Option<Option<u64>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub hover: Option<Option<MediaFeaturesHover>>,
  #[serde(rename = "inverted-colors", skip_serializing_if = "Option::is_none")]
  pub inverted_colors: Option<Option<MediaFeaturesInvertedColors>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub monochrome: Option<Option<u64>>,
  #[serde(rename = "nav-controls", skip_serializing_if = "Option::is_none")]
  pub nav_controls: Option<Option<MediaFeaturesNavControls>>,
  #[serde(rename = "overflow-block", skip_serializing_if = "Option::is_none")]
  pub overflow_block: Option<Option<MediaFeaturesOverflowBlock>>,
  #[serde(rename = "overflow-inline", skip_serializing_if = "Option::is_none")]
  pub overflow_inline: Option<Option<MediaFeaturesOverflowInline>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pointer: Option<Option<MediaFeaturesPointer>>,
  #[serde(rename = "prefers-color-scheme", skip_serializing_if = "Option::is_none")]
  pub prefers_color_scheme: Option<Option<MediaFeaturesPrefersColorScheme>>,
  #[serde(rename = "prefers-contrast", skip_serializing_if = "Option::is_none")]
  pub prefers_contrast: Option<Option<MediaFeaturesPrefersContrast>>,
  #[serde(rename = "prefers-reduced-data", skip_serializing_if = "Option::is_none")]
  pub prefers_reduced_data: Option<Option<MediaFeaturesPrefersReducedData>>,
  #[serde(rename = "prefers-reduced-motion", skip_serializing_if = "Option::is_none")]
  pub prefers_reduced_motion: Option<Option<MediaFeaturesPrefersReducedMotion>>,
  #[serde(rename = "prefers-reduced-transparency", skip_serializing_if = "Option::is_none")]
  pub prefers_reduced_transparency: Option<Option<MediaFeaturesPrefersReducedTransparency>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub scan: Option<Option<MediaFeaturesScan>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub scripting: Option<Option<MediaFeaturesScripting>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub update: Option<Option<MediaFeaturesUpdate>>,
  #[serde(rename = "vertical-viewport-segments", skip_serializing_if = "Option::is_none")]
  pub vertical_viewport_segments: Option<Option<u64>>,
  #[serde(rename = "video-color-gamut", skip_serializing_if = "Option::is_none")]
  pub video_color_gamut: Option<Option<MediaFeaturesVideoColorGamut>>,
  #[serde(rename = "video-dynamic-range", skip_serializing_if = "Option::is_none")]
  pub video_dynamic_range: Option<Option<MediaFeaturesVideoDynamicRange>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetMediaFeaturesOverride<'a> {
  pub features: Option<MediaFeatures>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetMediaFeaturesOverride<'_> {
  const METHOD: &'static str = "emulation.setMediaFeaturesOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(tag = "type", rename = "offline")]
pub struct NetworkConditionsOffline {}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetNetworkConditions<'a> {
  pub network_conditions: Option<NetworkConditionsOffline>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetNetworkConditions<'_> {
  const METHOD: &'static str = "emulation.setNetworkConditions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenArea {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub width: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub height: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetScreenSettingsOverride<'a> {
  pub screen_area: Option<ScreenArea>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetScreenSettingsOverride<'_> {
  const METHOD: &'static str = "emulation.setScreenSettingsOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ScreenOrientationNatural {
  #[serde(rename = "portrait")]
  Portrait,
  #[serde(rename = "landscape")]
  Landscape,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ScreenOrientationType {
  #[serde(rename = "portrait-primary")]
  PortraitPrimary,
  #[serde(rename = "portrait-secondary")]
  PortraitSecondary,
  #[serde(rename = "landscape-primary")]
  LandscapePrimary,
  #[serde(rename = "landscape-secondary")]
  LandscapeSecondary,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenOrientation {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub natural: ScreenOrientationNatural,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: ScreenOrientationType,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetScreenOrientationOverride<'a> {
  pub screen_orientation: Option<ScreenOrientation>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetScreenOrientationOverride<'_> {
  const METHOD: &'static str = "emulation.setScreenOrientationOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetUserAgentOverride<'a> {
  pub user_agent: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetUserAgentOverride<'_> {
  const METHOD: &'static str = "emulation.setUserAgentOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetScriptingEnabled<'a> {
  pub enabled: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetScriptingEnabled<'_> {
  const METHOD: &'static str = "emulation.setScriptingEnabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ScrollbarType {
  #[serde(rename = "classic")]
  Classic,
  #[serde(rename = "overlay")]
  Overlay,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetScrollbarTypeOverride<'a> {
  pub scrollbar_type: Option<ScrollbarType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetScrollbarTypeOverride<'_> {
  const METHOD: &'static str = "emulation.setScrollbarTypeOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTimezoneOverride<'a> {
  pub timezone: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetTimezoneOverride<'_> {
  const METHOD: &'static str = "emulation.setTimezoneOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTouchOverride<'a> {
  pub max_touch_points: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetTouchOverride<'_> {
  const METHOD: &'static str = "emulation.setTouchOverride";
  type Response = EmptyResponse;
}
