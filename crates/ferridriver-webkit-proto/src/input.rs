//! The `Input` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchKeyType {
  #[serde(rename = "keyDown")]
  Down,
  #[serde(rename = "keyUp")]
  Up,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchKeyEvent<'a> {
  pub r#type: DispatchKeyType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub modifiers: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub text: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unmodified_text: Option<&'a str>,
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
  pub mac_commands: Option<&'a [String]>,
}

impl Command for DispatchKeyEvent<'_> {
  const METHOD: &'static str = "Input.dispatchKeyEvent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchMouseType {
  #[serde(rename = "move")]
  Move,
  #[serde(rename = "down")]
  Down,
  #[serde(rename = "up")]
  Up,
  #[serde(rename = "wheel")]
  Wheel,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchMouseButton {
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
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchMouseEvent {
  pub r#type: DispatchMouseType,
  pub x: f64,
  pub y: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub modifiers: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub button: Option<DispatchMouseButton>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub buttons: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub click_count: Option<u32>,
}

impl Command for DispatchMouseEvent {
  const METHOD: &'static str = "Input.dispatchMouseEvent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchWheelEvent {
  pub x: f64,
  pub y: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub modifiers: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub delta_x: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub delta_y: Option<f64>,
}

impl Command for DispatchWheelEvent {
  const METHOD: &'static str = "Input.dispatchWheelEvent";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchTapEvent {
  pub x: f64,
  pub y: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub modifiers: Option<u32>,
}

impl Command for DispatchTapEvent {
  const METHOD: &'static str = "Input.dispatchTapEvent";
  type Response = EmptyResponse;
}
