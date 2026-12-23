//! The `WebMCP` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "WebMCP.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvokeToolResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub invocation_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvokeTool<'a> {
  pub frame_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tool_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tool_name: Option<&'a str>,
  pub input: &'a Value,
}

impl Command for InvokeTool<'_> {
  const METHOD: &'static str = "WebMCP.invokeTool";
  type Response = InvokeToolResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelInvocation<'a> {
  pub invocation_id: &'a str,
}

impl Command for CancelInvocation<'_> {
  const METHOD: &'static str = "WebMCP.cancelInvocation";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InvocationStatus {
  #[serde(rename = "Completed")]
  Completed,
  #[serde(rename = "Canceled")]
  Canceled,
  #[serde(rename = "Error")]
  Error,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolRespondedEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub invocation_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub status: InvocationStatus,
  #[serde(
    default,
    deserialize_with = "crate::present",
    skip_serializing_if = "Option::is_none"
  )]
  pub output: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub error_text: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exception: Option<crate::runtime::RemoteObject>,
}
