//! The `Runtime` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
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
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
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
  #[serde(rename = "iterator")]
  Iterator,
  #[serde(rename = "generator")]
  Generator,
  #[serde(rename = "error")]
  Error,
  #[serde(rename = "proxy")]
  Proxy,
  #[serde(rename = "promise")]
  Promise,
  #[serde(rename = "typedarray")]
  Typedarray,
  #[serde(rename = "arraybuffer")]
  Arraybuffer,
  #[serde(rename = "dataview")]
  Dataview,
  #[serde(rename = "webassemblymemory")]
  Webassemblymemory,
  #[serde(rename = "wasmvalue")]
  Wasmvalue,
  #[serde(rename = "deferredmodule")]
  Deferredmodule,
  #[serde(rename = "trustedtype")]
  Trustedtype,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeepSerializedValueType {
  #[serde(rename = "undefined")]
  Undefined,
  #[serde(rename = "null")]
  Null,
  #[serde(rename = "string")]
  String,
  #[serde(rename = "number")]
  Number,
  #[serde(rename = "boolean")]
  Boolean,
  #[serde(rename = "bigint")]
  Bigint,
  #[serde(rename = "regexp")]
  Regexp,
  #[serde(rename = "date")]
  Date,
  #[serde(rename = "symbol")]
  Symbol,
  #[serde(rename = "array")]
  Array,
  #[serde(rename = "object")]
  Object,
  #[serde(rename = "function")]
  Function,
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
  #[serde(rename = "arraybuffer")]
  Arraybuffer,
  #[serde(rename = "node")]
  Node,
  #[serde(rename = "window")]
  Window,
  #[serde(rename = "generator")]
  Generator,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeepSerializedValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: DeepSerializedValueType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub weak_local_object_reference: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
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
  #[serde(rename = "accessor")]
  Accessor,
  #[serde(rename = "bigint")]
  Bigint,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PropertyPreview {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: PropertyPreviewType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value_preview: Option<ObjectPreview>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub subtype: Option<ObjectSubtype>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryPreview {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub key: Option<ObjectPreview>,
  pub value: ObjectPreview,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectPreview {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: ObjectType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub subtype: Option<ObjectSubtype>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub description: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub overflow: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub properties: Vec<PropertyPreview>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub entries: Option<Vec<EntryPreview>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomPreview {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub header: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub body_getter_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteObject {
  #[serde(default, deserialize_with = "crate::or_default")]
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
  pub unserializable_value: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub description: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub deep_serialized_value: Option<Box<DeepSerializedValue>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub preview: Option<Box<ObjectPreview>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub custom_preview: Option<Box<CustomPreview>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFrame {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub function_name: String,
  pub script_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub line_number: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub column_number: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackTraceId {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub debugger_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackTrace {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub description: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub call_frames: Vec<CallFrame>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent: Option<Box<StackTrace>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub parent_id: Option<StackTraceId>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionDetails {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub exception_id: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub line_number: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub column_number: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub script_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack_trace: Option<StackTrace>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exception: Option<RemoteObject>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub execution_context_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exception_meta_data: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwaitPromiseResponse {
  pub result: RemoteObject,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exception_details: Option<Box<ExceptionDetails>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AwaitPromise<'a> {
  pub promise_object_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub return_by_value: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub generate_preview: Option<bool>,
}

impl Command for AwaitPromise<'_> {
  const METHOD: &'static str = "Runtime.awaitPromise";
  type Response = AwaitPromiseResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFunctionOnResponse {
  pub result: RemoteObject,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exception_details: Option<Box<ExceptionDetails>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallArgument {
  #[serde(
    default,
    deserialize_with = "crate::present",
    skip_serializing_if = "Option::is_none"
  )]
  pub value: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unserializable_value: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SerializationOptionsSerialization {
  #[serde(rename = "deep")]
  Deep,
  #[serde(rename = "json")]
  Json,
  #[serde(rename = "idOnly")]
  IdOnly,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SerializationOptions {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub serialization: SerializationOptionsSerialization,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_depth: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub additional_parameters: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFunctionOn<'a> {
  pub function_declaration: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub arguments: Option<&'a [CallArgument]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub silent: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub return_by_value: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub generate_preview: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_gesture: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub await_promise: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub execution_context_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_group: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub throw_on_side_effect: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unique_context_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub serialization_options: Option<SerializationOptions>,
}

impl Command for CallFunctionOn<'_> {
  const METHOD: &'static str = "Runtime.callFunctionOn";
  type Response = CallFunctionOnResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disable {}

impl Command for Disable {
  const METHOD: &'static str = "Runtime.disable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "Runtime.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateResponse {
  pub result: RemoteObject,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exception_details: Option<Box<ExceptionDetails>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Evaluate<'a> {
  pub expression: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_group: Option<&'a str>,
  #[serde(rename = "includeCommandLineAPI", skip_serializing_if = "Option::is_none")]
  pub include_command_line_api: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub silent: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub context_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub return_by_value: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub generate_preview: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_gesture: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub await_promise: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub throw_on_side_effect: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timeout: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub disable_breaks: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub repl_mode: Option<bool>,
  #[serde(rename = "allowUnsafeEvalBlockedByCSP", skip_serializing_if = "Option::is_none")]
  pub allow_unsafe_eval_blocked_by_csp: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unique_context_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub serialization_options: Option<SerializationOptions>,
}

impl Command for Evaluate<'_> {
  const METHOD: &'static str = "Runtime.evaluate";
  type Response = EvaluateResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PropertyDescriptor {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<RemoteObject>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub writable: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub get: Option<RemoteObject>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub set: Option<RemoteObject>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub configurable: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub enumerable: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub was_thrown: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_own: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub symbol: Option<RemoteObject>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalPropertyDescriptor {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<RemoteObject>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivatePropertyDescriptor {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<RemoteObject>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub get: Option<RemoteObject>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub set: Option<RemoteObject>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetPropertiesResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub result: Vec<PropertyDescriptor>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_properties: Option<Vec<InternalPropertyDescriptor>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub private_properties: Option<Vec<PrivatePropertyDescriptor>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exception_details: Option<Box<ExceptionDetails>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetProperties<'a> {
  pub object_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub own_properties: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub accessor_properties_only: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub generate_preview: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub non_indexed_properties_only: Option<bool>,
}

impl Command for GetProperties<'_> {
  const METHOD: &'static str = "Runtime.getProperties";
  type Response = GetPropertiesResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseObject<'a> {
  pub object_id: &'a str,
}

impl Command for ReleaseObject<'_> {
  const METHOD: &'static str = "Runtime.releaseObject";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseObjectGroup<'a> {
  pub object_group: &'a str,
}

impl Command for ReleaseObjectGroup<'_> {
  const METHOD: &'static str = "Runtime.releaseObjectGroup";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunIfWaitingForDebugger {}

impl Command for RunIfWaitingForDebugger {
  const METHOD: &'static str = "Runtime.runIfWaitingForDebugger";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddBinding<'a> {
  pub name: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub execution_context_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub execution_context_name: Option<&'a str>,
}

impl Command for AddBinding<'_> {
  const METHOD: &'static str = "Runtime.addBinding";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveBinding<'a> {
  pub name: &'a str,
}

impl Command for RemoveBinding<'_> {
  const METHOD: &'static str = "Runtime.removeBinding";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingCalledEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub payload: String,
  pub execution_context_id: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConsoleAPICalledType {
  #[serde(rename = "log")]
  Log,
  #[serde(rename = "debug")]
  Debug,
  #[serde(rename = "info")]
  Info,
  #[serde(rename = "error")]
  Error,
  #[serde(rename = "warning")]
  Warning,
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
  #[serde(rename = "profile")]
  Profile,
  #[serde(rename = "profileEnd")]
  ProfileEnd,
  #[serde(rename = "count")]
  Count,
  #[serde(rename = "timeEnd")]
  TimeEnd,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleAPICalledEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: ConsoleAPICalledType,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub args: Vec<RemoteObject>,
  pub execution_context_id: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack_trace: Option<StackTrace>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub context: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionThrownEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: f64,
  pub exception_details: ExceptionDetails,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionContextDescription {
  pub id: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unique_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub aux_data: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionContextCreatedEvent {
  pub context: ExecutionContextDescription,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionContextDestroyedEvent {
  pub execution_context_id: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub execution_context_unique_id: Option<String>,
}
