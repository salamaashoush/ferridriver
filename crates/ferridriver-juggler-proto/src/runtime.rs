//! The `Runtime` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptLocation {
  pub column_number: u32,
  pub line_number: u32,
  pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ObjectType {
  #[serde(rename = "object")]
  Object,
  #[serde(rename = "function")]
  Function,
  #[serde(rename = "undefined")]
  Undefined,
  #[serde(rename = "string")]
  String,
  #[serde(rename = "number")]
  Number,
  #[serde(rename = "boolean")]
  Boolean,
  #[serde(rename = "symbol")]
  Symbol,
  #[serde(rename = "bigint")]
  Bigint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ObjectSubtype {
  #[serde(rename = "array")]
  Array,
  #[serde(rename = "null")]
  Null,
  #[serde(rename = "node")]
  Node,
  #[serde(rename = "regexp")]
  Regexp,
  #[serde(rename = "date")]
  Date,
  #[serde(rename = "map")]
  Map,
  #[serde(rename = "set")]
  Set,
  #[serde(rename = "weakmap")]
  Weakmap,
  #[serde(rename = "weakset")]
  Weakset,
  #[serde(rename = "error")]
  Error,
  #[serde(rename = "proxy")]
  Proxy,
  #[serde(rename = "promise")]
  Promise,
  #[serde(rename = "typedarray")]
  Typedarray,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnserializableValue {
  #[serde(rename = "Infinity")]
  Infinity,
  #[serde(rename = "-Infinity")]
  NegInfinity,
  #[serde(rename = "-0")]
  NegZero,
  #[serde(rename = "NaN")]
  NaN,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteObject {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub r#type: Option<ObjectType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub subtype: Option<ObjectSubtype>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unserializable_value: Option<UnserializableValue>,
  #[serde(
    default,
    deserialize_with = "crate::present",
    skip_serializing_if = "Option::is_none"
  )]
  pub value: Option<Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuxData {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionContextCreatedEvent {
  pub execution_context_id: String,
  pub aux_data: AuxData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionContextDestroyedEvent {
  pub execution_context_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleEvent {
  pub execution_context_id: String,
  pub args: Vec<RemoteObject>,
  pub r#type: String,
  pub location: ScriptLocation,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionDetails {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub text: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack: Option<String>,
  #[serde(
    default,
    deserialize_with = "crate::present",
    skip_serializing_if = "Option::is_none"
  )]
  pub value: Option<Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateResponse {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub result: Option<RemoteObject>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exception_details: Option<ExceptionDetails>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Evaluate<'a> {
  pub execution_context_id: &'a str,
  pub expression: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub return_by_value: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_gesture: Option<bool>,
}

impl Command for Evaluate<'_> {
  const METHOD: &'static str = "Runtime.evaluate";
  type Response = EvaluateResponse;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFunctionResponse {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub result: Option<RemoteObject>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exception_details: Option<ExceptionDetails>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFunctionArgument {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unserializable_value: Option<UnserializableValue>,
  #[serde(
    default,
    deserialize_with = "crate::present",
    skip_serializing_if = "Option::is_none"
  )]
  pub value: Option<Value>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFunction<'a> {
  pub execution_context_id: &'a str,
  pub function_declaration: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub return_by_value: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_gesture: Option<bool>,
  pub args: &'a [CallFunctionArgument],
}

impl Command for CallFunction<'_> {
  const METHOD: &'static str = "Runtime.callFunction";
  type Response = CallFunctionResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisposeObject<'a> {
  pub execution_context_id: &'a str,
  pub object_id: &'a str,
}

impl Command for DisposeObject<'_> {
  const METHOD: &'static str = "Runtime.disposeObject";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectProperty {
  pub name: String,
  pub value: RemoteObject,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetObjectPropertiesResponse {
  pub properties: Vec<ObjectProperty>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetObjectProperties<'a> {
  pub execution_context_id: &'a str,
  pub object_id: &'a str,
}

impl Command for GetObjectProperties<'_> {
  const METHOD: &'static str = "Runtime.getObjectProperties";
  type Response = GetObjectPropertiesResponse;
}
