//! The `Debugger` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disable {}

impl Command for Disable {
  const METHOD: &'static str = "Debugger.disable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnableResponse {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub debugger_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_scripts_cache_size: Option<f64>,
}

impl Command for Enable {
  const METHOD: &'static str = "Debugger.enable";
  type Response = EnableResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetScriptSourceResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub script_source: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub bytecode: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetScriptSource<'a> {
  pub script_id: &'a str,
}

impl Command for GetScriptSource<'_> {
  const METHOD: &'static str = "Debugger.getScriptSource";
  type Response = GetScriptSourceResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Resume {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub terminate_on_resume: Option<bool>,
}

impl Command for Resume {
  const METHOD: &'static str = "Debugger.resume";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetSkipAllPauses {
  pub skip: bool,
}

impl Command for SetSkipAllPauses {
  const METHOD: &'static str = "Debugger.setSkipAllPauses";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Location {
  pub script_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub line_number: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub column_number: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeType {
  #[serde(rename = "global")]
  Global,
  #[serde(rename = "local")]
  Local,
  #[serde(rename = "with")]
  With,
  #[serde(rename = "closure")]
  Closure,
  #[serde(rename = "catch")]
  Catch,
  #[serde(rename = "block")]
  Block,
  #[serde(rename = "script")]
  Script,
  #[serde(rename = "eval")]
  Eval,
  #[serde(rename = "module")]
  Module,
  #[serde(rename = "wasm-expression-stack")]
  WasmExpressionStack,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeEmptyReason {
  #[serde(rename = "no-variables")]
  NoVariables,
  #[serde(rename = "all-unavailable")]
  AllUnavailable,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: ScopeType,
  pub object: crate::runtime::RemoteObject,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub start_location: Option<Location>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub end_location: Option<Location>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub empty_reason: Option<ScopeEmptyReason>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFrame {
  pub call_frame_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub function_name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub function_location: Option<Location>,
  pub location: Location,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub scope_chain: Vec<Scope>,
  pub this: crate::runtime::RemoteObject,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub return_value: Option<crate::runtime::RemoteObject>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub can_be_restarted: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PausedReason {
  #[serde(rename = "ambiguous")]
  Ambiguous,
  #[serde(rename = "assert")]
  Assert,
  #[serde(rename = "CSPViolation")]
  CSPViolation,
  #[serde(rename = "debugCommand")]
  DebugCommand,
  #[serde(rename = "DOM")]
  Dom,
  #[serde(rename = "EventListener")]
  EventListener,
  #[serde(rename = "exception")]
  Exception,
  #[serde(rename = "instrumentation")]
  Instrumentation,
  #[serde(rename = "OOM")]
  Oom,
  #[serde(rename = "other")]
  Other,
  #[serde(rename = "promiseRejection")]
  PromiseRejection,
  #[serde(rename = "XHR")]
  Xhr,
  #[serde(rename = "step")]
  Step,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PausedEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub call_frames: Vec<CallFrame>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub reason: PausedReason,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub data: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub hit_breakpoints: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub async_stack_trace: Option<crate::runtime::StackTrace>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub async_stack_trace_id: Option<crate::runtime::StackTraceId>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub async_call_stack_trace_id: Option<crate::runtime::StackTraceId>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptLanguage {
  #[serde(rename = "JavaScript")]
  JavaScript,
  #[serde(rename = "WebAssembly")]
  WebAssembly,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DebugSymbolsType {
  #[serde(rename = "SourceMap")]
  SourceMap,
  #[serde(rename = "EmbeddedDWARF")]
  EmbeddedDWARF,
  #[serde(rename = "ExternalDWARF")]
  ExternalDWARF,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugSymbols {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: DebugSymbolsType,
  #[serde(rename = "externalURL", skip_serializing_if = "Option::is_none")]
  pub external_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedBreakpoint {
  pub breakpoint_id: String,
  pub location: Location,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptParsedEvent {
  pub script_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub start_line: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub start_column: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub end_line: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub end_column: i64,
  pub execution_context_id: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub hash: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub build_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub execution_context_aux_data: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_live_edit: Option<bool>,
  #[serde(rename = "sourceMapURL", skip_serializing_if = "Option::is_none")]
  pub source_map_url: Option<String>,
  #[serde(rename = "hasSourceURL", skip_serializing_if = "Option::is_none")]
  pub has_source_url: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_module: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub length: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack_trace: Option<crate::runtime::StackTrace>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub code_offset: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub script_language: Option<ScriptLanguage>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub debug_symbols: Option<Vec<DebugSymbols>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub embedder_name: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub resolved_breakpoints: Option<Vec<ResolvedBreakpoint>>,
}
