//! The `input` module.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(tag = "type", rename = "pause")]
pub struct PauseAction {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub duration: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoneSourceActions {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub actions: Vec<PauseAction>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyDownAction {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyUpAction {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum KeySourceAction {
  #[serde(rename = "pause")]
  Pause(PauseAction),
  #[serde(rename = "keyDown")]
  KeyDown(KeyDownAction),
  #[serde(rename = "keyUp")]
  KeyUp(KeyUpAction),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeySourceActions {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub actions: Vec<KeySourceAction>,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum PointerType {
  #[serde(rename = "mouse")]
  Mouse,
  #[serde(rename = "pen")]
  Pen,
  #[serde(rename = "touch")]
  Touch,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PointerParameters {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pointer_type: Option<PointerType>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PointerDownAction {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub button: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub width: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub height: Option<u64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub pressure: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub tangential_pressure: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub twist: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub altitude_angle: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub azimuth_angle: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PointerUpAction {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub button: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(tag = "type", rename = "element")]
pub struct ElementOrigin {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub element: crate::script::SharedReference,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Origin {
  #[serde(rename = "viewport")]
  Viewport,
  #[serde(rename = "pointer")]
  Pointer,
  #[serde(untagged)]
  Of(ElementOrigin),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PointerMoveAction {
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
  #[serde(skip_serializing_if = "Option::is_none")]
  pub duration: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub origin: Option<Origin>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub width: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub height: Option<u64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub pressure: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub tangential_pressure: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub twist: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub altitude_angle: Option<f64>,
  #[serde(
    serialize_with = "crate::values::number_if_any",
    skip_serializing_if = "Option::is_none"
  )]
  pub azimuth_angle: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum PointerSourceAction {
  #[serde(rename = "pause")]
  Pause(PauseAction),
  #[serde(rename = "pointerDown")]
  PointerDown(PointerDownAction),
  #[serde(rename = "pointerUp")]
  PointerUp(PointerUpAction),
  #[serde(rename = "pointerMove")]
  PointerMove(PointerMoveAction),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PointerSourceActions {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parameters: Option<PointerParameters>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub actions: Vec<PointerSourceAction>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WheelScrollAction {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub x: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub y: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub delta_x: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub delta_y: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub duration: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum WheelSourceAction {
  #[serde(rename = "pause")]
  Pause(PauseAction),
  #[serde(rename = "scroll")]
  Scroll(WheelScrollAction),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WheelSourceActions {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub actions: Vec<WheelSourceAction>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum SourceActions {
  #[serde(rename = "none")]
  None(NoneSourceActions),
  #[serde(rename = "key")]
  Key(KeySourceActions),
  #[serde(rename = "pointer")]
  Pointer(PointerSourceActions),
  #[serde(rename = "wheel")]
  Wheel(WheelSourceActions),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PerformActions<'a> {
  pub context: &'a str,
  pub actions: &'a [SourceActions],
}

impl Command for PerformActions<'_> {
  const METHOD: &'static str = "input.performActions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseActions<'a> {
  pub context: &'a str,
}

impl Command for ReleaseActions<'_> {
  const METHOD: &'static str = "input.releaseActions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetFiles<'a> {
  pub context: &'a str,
  pub element: crate::script::SharedReference,
  pub files: &'a [&'a str],
}

impl Command for SetFiles<'_> {
  const METHOD: &'static str = "input.setFiles";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDialogInfo {
  pub context: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub element: Option<crate::script::SharedReference>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub multiple: bool,
}
