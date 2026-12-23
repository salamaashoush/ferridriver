//! The `script` module.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedReference {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub shared_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum NodePropertiesMode {
  #[serde(rename = "open")]
  Open,
  #[serde(rename = "closed")]
  Closed,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeProperties {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub node_type: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub child_node_count: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub attributes: Option<std::collections::BTreeMap<String, String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub children: Option<Vec<NodeRemoteValue>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub local_name: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub mode: Option<NodePropertiesMode>,
  #[serde(rename = "namespaceURI", skip_serializing_if = "Option::is_none")]
  pub namespace_uri: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_value: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub shadow_root: Option<Box<NodeRemoteValue>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub shared_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<NodeProperties>,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum SerializationOptionsIncludeShadowTree {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "open")]
  Open,
  #[serde(rename = "all")]
  All,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SerializationOptions {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_dom_depth: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_object_depth: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub include_shadow_tree: Option<SerializationOptionsIncludeShadowTree>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackFrame {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub column_number: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub function_name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub line_number: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackTrace {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub call_frames: Vec<StackFrame>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddPreloadScriptResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub script: String,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ResultOwnership {
  #[serde(rename = "root")]
  Root,
  #[serde(rename = "none")]
  None,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelProperties {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub channel: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub serialization_options: Option<SerializationOptions>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ownership: Option<ResultOwnership>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(tag = "type", rename = "channel")]
pub struct ChannelArgument {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: ChannelProperties,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddPreloadScript<'a> {
  pub function_declaration: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub arguments: Option<&'a [ChannelArgument]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub sandbox: Option<&'a str>,
}

impl Command for AddPreloadScript<'_> {
  const METHOD: &'static str = "script.addPreloadScript";
  type Response = AddPreloadScriptResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub sandbox: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub realm: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disown<'a> {
  pub handles: &'a [&'a str],
  pub target: Target,
}

impl Command for Disown<'_> {
  const METHOD: &'static str = "script.disown";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StringValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum SpecialNumber {
  #[serde(rename = "NaN")]
  NaN,
  #[serde(rename = "-0")]
  NegativeZero,
  #[serde(rename = "Infinity")]
  Infinity,
  #[serde(rename = "-Infinity")]
  NegativeInfinity,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Number {
  #[serde(serialize_with = "crate::values::number")]
  Number(f64),
  SpecialNumber(SpecialNumber),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NumberValue {
  pub value: Number,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BooleanValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BigIntValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrayRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<Vec<RemoteValue>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RemoteKey {
  RemoteValue(Box<RemoteValue>),
  Text(String),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<Vec<(RemoteKey, RemoteValue)>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegExpValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub pattern: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub flags: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegExpRemoteValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: RegExpValue,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DateRemoteValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<Vec<(RemoteKey, RemoteValue)>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<Vec<RemoteValue>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeakMapRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeakSetRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratorRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromiseRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TypedArrayRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrayBufferRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeListRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<Vec<RemoteValue>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlCollectionRemoteValue {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<Vec<RemoteValue>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowProxyProperties {
  pub context: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowProxyRemoteValue {
  pub value: WindowProxyProperties,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub internal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum RemoteValue {
  #[serde(rename = "undefined")]
  Undefined,
  #[serde(rename = "null")]
  Null,
  #[serde(rename = "string")]
  String(StringValue),
  #[serde(rename = "number")]
  Number(NumberValue),
  #[serde(rename = "boolean")]
  Boolean(BooleanValue),
  #[serde(rename = "bigint")]
  Bigint(BigIntValue),
  #[serde(rename = "symbol")]
  Symbol(SymbolRemoteValue),
  #[serde(rename = "array")]
  Array(ArrayRemoteValue),
  #[serde(rename = "object")]
  Object(ObjectRemoteValue),
  #[serde(rename = "function")]
  Function(FunctionRemoteValue),
  #[serde(rename = "regexp")]
  Regexp(RegExpRemoteValue),
  #[serde(rename = "date")]
  Date(DateRemoteValue),
  #[serde(rename = "map")]
  Map(MapRemoteValue),
  #[serde(rename = "set")]
  Set(SetRemoteValue),
  #[serde(rename = "weakmap")]
  Weakmap(WeakMapRemoteValue),
  #[serde(rename = "weakset")]
  Weakset(WeakSetRemoteValue),
  #[serde(rename = "generator")]
  Generator(GeneratorRemoteValue),
  #[serde(rename = "error")]
  Error(ErrorRemoteValue),
  #[serde(rename = "proxy")]
  Proxy(ProxyRemoteValue),
  #[serde(rename = "promise")]
  Promise(PromiseRemoteValue),
  #[serde(rename = "typedarray")]
  Typedarray(TypedArrayRemoteValue),
  #[serde(rename = "arraybuffer")]
  Arraybuffer(ArrayBufferRemoteValue),
  #[serde(rename = "nodelist")]
  Nodelist(NodeListRemoteValue),
  #[serde(rename = "htmlcollection")]
  Htmlcollection(HtmlCollectionRemoteValue),
  #[serde(rename = "node")]
  Node(NodeRemoteValue),
  #[serde(rename = "window")]
  Window(WindowProxyRemoteValue),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateResultSuccess {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub result: RemoteValue,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionDetails {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub column_number: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub exception: RemoteValue,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub line_number: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub stack_trace: StackTrace,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateResultException {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub exception_details: ExceptionDetails,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum EvaluateResult {
  #[serde(rename = "success")]
  Success(EvaluateResultSuccess),
  #[serde(rename = "exception")]
  Exception(EvaluateResultException),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: ChannelProperties,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrayLocalValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: Vec<LocalValue>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DateLocalValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LocalKey {
  LocalValue(Box<LocalValue>),
  Text(String),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapLocalValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: Vec<(LocalKey, LocalValue)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectLocalValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: Vec<(LocalKey, LocalValue)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegExpLocalValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: RegExpValue,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetLocalValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: Vec<LocalValue>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteObjectReference {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub handle: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub shared_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum LocalValue {
  #[serde(rename = "undefined")]
  Undefined,
  #[serde(rename = "null")]
  Null,
  #[serde(rename = "string")]
  String(StringValue),
  #[serde(rename = "number")]
  Number(NumberValue),
  #[serde(rename = "boolean")]
  Boolean(BooleanValue),
  #[serde(rename = "bigint")]
  Bigint(BigIntValue),
  #[serde(rename = "channel")]
  Channel(ChannelValue),
  #[serde(rename = "array")]
  Array(ArrayLocalValue),
  #[serde(rename = "date")]
  Date(DateLocalValue),
  #[serde(rename = "map")]
  Map(MapLocalValue),
  #[serde(rename = "object")]
  Object(ObjectLocalValue),
  #[serde(rename = "regexp")]
  Regexp(RegExpLocalValue),
  #[serde(rename = "set")]
  Set(SetLocalValue),
  #[serde(untagged)]
  SharedReference(SharedReference),
  #[serde(untagged)]
  RemoteObjectReference(RemoteObjectReference),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFunction<'a> {
  pub function_declaration: &'a str,
  pub await_promise: bool,
  pub target: Target,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub arguments: Option<&'a [LocalValue]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub result_ownership: Option<ResultOwnership>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub serialization_options: Option<SerializationOptions>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub this: Option<LocalValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_activation: Option<bool>,
}

impl Command for CallFunction<'_> {
  const METHOD: &'static str = "script.callFunction";
  type Response = EvaluateResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Evaluate<'a> {
  pub expression: &'a str,
  pub target: Target,
  pub await_promise: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub result_ownership: Option<ResultOwnership>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub serialization_options: Option<SerializationOptions>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_activation: Option<bool>,
}

impl Command for Evaluate<'_> {
  const METHOD: &'static str = "script.evaluate";
  type Response = EvaluateResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowRealmInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: String,
  pub context: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub sandbox: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DedicatedWorkerRealmInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub owners: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedWorkerRealmInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceWorkerRealmInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRealmInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaintWorkletRealmInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioWorkletRealmInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkletRealmInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum RealmInfo {
  #[serde(rename = "window")]
  Window(WindowRealmInfo),
  #[serde(rename = "dedicated-worker")]
  DedicatedWorker(DedicatedWorkerRealmInfo),
  #[serde(rename = "shared-worker")]
  SharedWorker(SharedWorkerRealmInfo),
  #[serde(rename = "service-worker")]
  ServiceWorker(ServiceWorkerRealmInfo),
  #[serde(rename = "worker")]
  Worker(WorkerRealmInfo),
  #[serde(rename = "paint-worklet")]
  PaintWorklet(PaintWorkletRealmInfo),
  #[serde(rename = "audio-worklet")]
  AudioWorklet(AudioWorkletRealmInfo),
  #[serde(rename = "worklet")]
  Worklet(WorkletRealmInfo),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetRealmsResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realms: Vec<RealmInfo>,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum RealmType {
  #[serde(rename = "window")]
  Window,
  #[serde(rename = "dedicated-worker")]
  DedicatedWorker,
  #[serde(rename = "shared-worker")]
  SharedWorker,
  #[serde(rename = "service-worker")]
  ServiceWorker,
  #[serde(rename = "worker")]
  Worker,
  #[serde(rename = "paint-worklet")]
  PaintWorklet,
  #[serde(rename = "audio-worklet")]
  AudioWorklet,
  #[serde(rename = "worklet")]
  Worklet,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetRealms<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub context: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub r#type: Option<RealmType>,
}

impl Command for GetRealms<'_> {
  const METHOD: &'static str = "script.getRealms";
  type Response = GetRealmsResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovePreloadScript<'a> {
  pub script: &'a str,
}

impl Command for RemovePreloadScript<'_> {
  const METHOD: &'static str = "script.removePreloadScript";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageParameters {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub channel: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub data: RemoteValue,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub source: Source,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealmDestroyedParameters {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
}
