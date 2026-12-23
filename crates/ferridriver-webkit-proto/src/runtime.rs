//! The `Runtime` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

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
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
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
  #[serde(rename = "error")]
  Error,
  #[serde(rename = "map")]
  Map,
  #[serde(rename = "set")]
  Set,
  #[serde(rename = "weakmap")]
  Weakmap,
  #[serde(rename = "weakset")]
  Weakset,
  #[serde(rename = "iterator")]
  Iterator,
  #[serde(rename = "class")]
  Class,
  #[serde(rename = "proxy")]
  Proxy,
  #[serde(rename = "weakref")]
  Weakref,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PropertyPreviewType {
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
  #[serde(rename = "accessor")]
  Accessor,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PropertyPreview {
  pub name: String,
  pub r#type: PropertyPreviewType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub subtype: Option<ObjectSubtype>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value_preview: Option<ObjectPreview>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_private: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryPreview {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub key: Option<ObjectPreview>,
  pub value: ObjectPreview,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectPreview {
  pub r#type: ObjectType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub subtype: Option<ObjectSubtype>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub description: Option<String>,
  pub lossless: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub overflow: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub properties: Option<Vec<PropertyPreview>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub entries: Option<Vec<EntryPreview>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub size: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteObject {
  pub r#type: ObjectType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub subtype: Option<ObjectSubtype>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub class_name: Option<String>,
  #[serde(
    default,
    deserialize_with = "crate::present",
    skip_serializing_if = "Option::is_none"
  )]
  pub value: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub description: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub size: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub class_prototype: Option<Box<RemoteObject>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub preview: Option<ObjectPreview>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionContextType {
  #[serde(rename = "normal")]
  Normal,
  #[serde(rename = "user")]
  User,
  #[serde(rename = "internal")]
  Internal,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionContextDescription {
  pub id: i64,
  pub r#type: ExecutionContextType,
  pub name: String,
  pub frame_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionContextCreatedEvent {
  pub context: ExecutionContextDescription,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingCalledEvent {
  pub context_id: i64,
  pub name: String,
  pub argument: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateResponse {
  pub result: RemoteObject,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub was_thrown: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub saved_result_index: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Evaluate<'a> {
  pub expression: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_group: Option<&'a str>,
  #[serde(rename = "includeCommandLineAPI", skip_serializing_if = "Option::is_none")]
  pub include_command_line_api: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub do_not_pause_on_exceptions_and_mute_console: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub context_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub return_by_value: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub generate_preview: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub save_result: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub emulate_user_gesture: Option<bool>,
}

impl Command for Evaluate<'_> {
  const METHOD: &'static str = "Runtime.evaluate";
  type Response = EvaluateResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFunctionOnResponse {
  pub result: RemoteObject,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub was_thrown: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallArgument {
  #[serde(
    default,
    deserialize_with = "crate::present",
    skip_serializing_if = "Option::is_none"
  )]
  pub value: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFunctionOn<'a> {
  pub object_id: &'a str,
  pub function_declaration: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub arguments: Option<&'a [CallArgument]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub do_not_pause_on_exceptions_and_mute_console: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub return_by_value: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub generate_preview: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub emulate_user_gesture: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub await_promise: Option<bool>,
}

impl Command for CallFunctionOn<'_> {
  const METHOD: &'static str = "Runtime.callFunctionOn";
  type Response = CallFunctionOnResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddBinding<'a> {
  pub name: &'a str,
}

impl Command for AddBinding<'_> {
  const METHOD: &'static str = "Runtime.addBinding";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseObject<'a> {
  pub object_id: &'a str,
}

impl Command for ReleaseObject<'_> {
  const METHOD: &'static str = "Runtime.releaseObject";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "Runtime.enable";
  type Response = EmptyResponse;
}
