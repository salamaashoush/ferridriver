//! The `log` module.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Level {
  #[serde(rename = "debug")]
  Debug,
  #[serde(rename = "info")]
  Info,
  #[serde(rename = "warn")]
  Warn,
  #[serde(rename = "error")]
  Error,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleLogEntry {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub level: Level,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub source: crate::script::Source,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack_trace: Option<crate::script::StackTrace>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub method: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub args: Vec<crate::script::RemoteValue>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavascriptLogEntry {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub level: Level,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub source: crate::script::Source,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack_trace: Option<crate::script::StackTrace>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenericLogEntry {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub level: Level,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub source: crate::script::Source,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub text: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack_trace: Option<crate::script::StackTrace>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Entry {
  #[serde(rename = "console")]
  Console(ConsoleLogEntry),
  #[serde(rename = "javascript")]
  Javascript(JavascriptLogEntry),
  #[serde(untagged)]
  GenericLogEntry(GenericLogEntry),
}
