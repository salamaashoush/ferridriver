//! The `HeapProfiler` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectGarbage {}

impl Command for CollectGarbage {
  const METHOD: &'static str = "HeapProfiler.collectGarbage";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "HeapProfiler.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeHeapSnapshot {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub report_progress: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub treat_global_objects_as_roots: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub capture_numeric_value: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub expose_internals: Option<bool>,
}

impl Command for TakeHeapSnapshot {
  const METHOD: &'static str = "HeapProfiler.takeHeapSnapshot";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddHeapSnapshotChunkEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub chunk: String,
}
