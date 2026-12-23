//! The `Input` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchDragType {
  #[serde(rename = "dragEnter")]
  DragEnter,
  #[serde(rename = "dragOver")]
  DragOver,
  #[serde(rename = "drop")]
  Drop,
  #[serde(rename = "dragCancel")]
  DragCancel,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DragDataItem {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub mime_type: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub data: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub title: Option<String>,
  #[serde(rename = "baseURL", skip_serializing_if = "Option::is_none")]
  pub base_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DragData {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub items: Vec<DragDataItem>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub files: Option<Vec<String>>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub drag_operations_mask: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchDragEvent {
  pub r#type: DispatchDragType,
  pub x: f64,
  pub y: f64,
  pub data: DragData,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub modifiers: Option<i64>,
}

impl Command for DispatchDragEvent {
  const METHOD: &'static str = "Input.dispatchDragEvent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchKeyType {
  #[serde(rename = "keyDown")]
  KeyDown,
  #[serde(rename = "keyUp")]
  KeyUp,
  #[serde(rename = "rawKeyDown")]
  RawKeyDown,
  #[serde(rename = "char")]
  Char,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchKeyEvent<'a> {
  pub r#type: DispatchKeyType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub modifiers: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timestamp: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub text: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unmodified_text: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub key_identifier: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub code: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub key: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub windows_virtual_key_code: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub native_virtual_key_code: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub auto_repeat: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_keypad: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_system_key: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub location: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub commands: Option<&'a [String]>,
}

impl Command for DispatchKeyEvent<'_> {
  const METHOD: &'static str = "Input.dispatchKeyEvent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertText<'a> {
  pub text: &'a str,
}

impl Command for InsertText<'_> {
  const METHOD: &'static str = "Input.insertText";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchMouseType {
  #[serde(rename = "mousePressed")]
  Pressed,
  #[serde(rename = "mouseReleased")]
  Released,
  #[serde(rename = "mouseMoved")]
  Moved,
  #[serde(rename = "mouseWheel")]
  Wheel,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "left")]
  Left,
  #[serde(rename = "middle")]
  Middle,
  #[serde(rename = "right")]
  Right,
  #[serde(rename = "back")]
  Back,
  #[serde(rename = "forward")]
  Forward,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchMousePointerType {
  #[serde(rename = "mouse")]
  Mouse,
  #[serde(rename = "pen")]
  Pen,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchMouseEvent {
  pub r#type: DispatchMouseType,
  pub x: f64,
  pub y: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub modifiers: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timestamp: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub button: Option<MouseButton>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub buttons: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub click_count: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub force: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tangential_pressure: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tilt_x: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tilt_y: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub twist: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub delta_x: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub delta_y: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pointer_type: Option<DispatchMousePointerType>,
}

impl Command for DispatchMouseEvent {
  const METHOD: &'static str = "Input.dispatchMouseEvent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchTouchType {
  #[serde(rename = "touchStart")]
  Start,
  #[serde(rename = "touchEnd")]
  End,
  #[serde(rename = "touchMove")]
  Move,
  #[serde(rename = "touchCancel")]
  Cancel,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TouchPoint {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub x: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub y: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub radius_x: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub radius_y: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub rotation_angle: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub force: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tangential_pressure: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tilt_x: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tilt_y: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub twist: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub id: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchTouchEvent<'a> {
  pub r#type: DispatchTouchType,
  pub touch_points: &'a [TouchPoint],
  #[serde(skip_serializing_if = "Option::is_none")]
  pub modifiers: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timestamp: Option<f64>,
}

impl Command for DispatchTouchEvent<'_> {
  const METHOD: &'static str = "Input.dispatchTouchEvent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetInterceptDrags {
  pub enabled: bool,
}

impl Command for SetInterceptDrags {
  const METHOD: &'static str = "Input.setInterceptDrags";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DragInterceptedEvent {
  pub data: DragData,
}
