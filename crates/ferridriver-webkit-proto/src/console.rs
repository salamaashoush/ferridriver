//! The `Console` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelSource {
  #[serde(rename = "xml")]
  Xml,
  #[serde(rename = "javascript")]
  Javascript,
  #[serde(rename = "network")]
  Network,
  #[serde(rename = "console-api")]
  ConsoleApi,
  #[serde(rename = "storage")]
  Storage,
  #[serde(rename = "rendering")]
  Rendering,
  #[serde(rename = "css")]
  Css,
  #[serde(rename = "accessibility")]
  Accessibility,
  #[serde(rename = "security")]
  Security,
  #[serde(rename = "content-blocker")]
  ContentBlocker,
  #[serde(rename = "media")]
  Media,
  #[serde(rename = "mediasource")]
  Mediasource,
  #[serde(rename = "webrtc")]
  Webrtc,
  #[serde(rename = "itp-debug")]
  ItpDebug,
  #[serde(rename = "private-click-measurement")]
  PrivateClickMeasurement,
  #[serde(rename = "payment-request")]
  PaymentRequest,
  #[serde(rename = "other")]
  Other,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConsoleMessageLevel {
  #[serde(rename = "log")]
  Log,
  #[serde(rename = "info")]
  Info,
  #[serde(rename = "warning")]
  Warning,
  #[serde(rename = "error")]
  Error,
  #[serde(rename = "debug")]
  Debug,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConsoleMessageType {
  #[serde(rename = "log")]
  Log,
  #[serde(rename = "dir")]
  Dir,
  #[serde(rename = "dirxml")]
  Dirxml,
  #[serde(rename = "table")]
  Table,
  #[serde(rename = "trace")]
  Trace,
  #[serde(rename = "clear")]
  Clear,
  #[serde(rename = "startGroup")]
  StartGroup,
  #[serde(rename = "startGroupCollapsed")]
  StartGroupCollapsed,
  #[serde(rename = "endGroup")]
  EndGroup,
  #[serde(rename = "assert")]
  Assert,
  #[serde(rename = "timing")]
  Timing,
  #[serde(rename = "profile")]
  Profile,
  #[serde(rename = "profileEnd")]
  ProfileEnd,
  #[serde(rename = "image")]
  Image,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFrame {
  pub function_name: String,
  pub url: String,
  pub script_id: String,
  pub line_number: u32,
  pub column_number: u32,
}

#[expect(clippy::struct_field_names, reason = "these are the names of the protocol")]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackTrace {
  pub call_frames: Vec<CallFrame>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub top_call_frame_is_boundary: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub truncated: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent_stack_trace: Option<Box<StackTrace>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleMessage {
  pub source: ChannelSource,
  pub level: ConsoleMessageLevel,
  pub text: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub r#type: Option<ConsoleMessageType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub line: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub column: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub repeat_count: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parameters: Option<Vec<crate::runtime::RemoteObject>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack_trace: Option<StackTrace>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub network_request_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timestamp: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageAddedEvent {
  pub message: ConsoleMessage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageRepeatCountUpdatedEvent {
  pub count: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timestamp: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "Console.enable";
  type Response = EmptyResponse;
}
