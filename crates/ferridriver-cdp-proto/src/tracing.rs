//! The `Tracing` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct End {}

impl Command for End {
  const METHOD: &'static str = "Tracing.end";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartTransferMode {
  #[serde(rename = "ReportEvents")]
  ReportEvents,
  #[serde(rename = "ReturnAsStream")]
  ReturnAsStream,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamFormat {
  #[serde(rename = "json")]
  Json,
  #[serde(rename = "proto")]
  Proto,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamCompression {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "gzip")]
  Gzip,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TraceConfigRecordMode {
  #[serde(rename = "recordUntilFull")]
  RecordUntilFull,
  #[serde(rename = "recordContinuously")]
  RecordContinuously,
  #[serde(rename = "recordAsMuchAsPossible")]
  RecordAsMuchAsPossible,
  #[serde(rename = "echoToConsole")]
  EchoToConsole,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceConfig {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub record_mode: Option<TraceConfigRecordMode>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub trace_buffer_size_in_kb: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub enable_sampling: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub enable_systrace: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub enable_argument_filter: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub included_categories: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub excluded_categories: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub synthetic_delays: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub memory_dump_config: Option<Value>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TracingBackend {
  #[serde(rename = "auto")]
  Auto,
  #[serde(rename = "chrome")]
  Chrome,
  #[serde(rename = "system")]
  System,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Start<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub categories: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub options: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub buffer_usage_reporting_interval: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub transfer_mode: Option<StartTransferMode>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stream_format: Option<StreamFormat>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stream_compression: Option<StreamCompression>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub trace_config: Option<TraceConfig>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub perfetto_config: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tracing_backend: Option<TracingBackend>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub screenshot_max_size: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub screenshot_max_count: Option<i64>,
}

impl Command for Start<'_> {
  const METHOD: &'static str = "Tracing.start";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataCollectedEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: Vec<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TracingCompleteEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub data_loss_occurred: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stream: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub trace_format: Option<StreamFormat>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stream_compression: Option<StreamCompression>,
}
