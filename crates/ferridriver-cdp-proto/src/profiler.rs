//! The `Profiler` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disable {}

impl Command for Disable {
  const METHOD: &'static str = "Profiler.disable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "Profiler.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {}

impl Command for Start {
  const METHOD: &'static str = "Profiler.start";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartPreciseCoverageResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartPreciseCoverage {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub call_count: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub detailed: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub allow_triggered_updates: Option<bool>,
}

impl Command for StartPreciseCoverage {
  const METHOD: &'static str = "Profiler.startPreciseCoverage";
  type Response = StartPreciseCoverageResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionTickInfo {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub line: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub ticks: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileNode {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub id: i64,
  pub call_frame: crate::runtime::CallFrame,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub hit_count: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub children: Option<Vec<i64>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub deopt_reason: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub position_ticks: Option<Vec<PositionTickInfo>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub nodes: Vec<ProfileNode>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub start_time: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub end_time: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub samples: Option<Vec<i64>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub time_deltas: Option<Vec<i64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopResponse {
  pub profile: Profile,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stop {}

impl Command for Stop {
  const METHOD: &'static str = "Profiler.stop";
  type Response = StopResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopPreciseCoverage {}

impl Command for StopPreciseCoverage {
  const METHOD: &'static str = "Profiler.stopPreciseCoverage";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageRange {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub start_offset: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub end_offset: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub count: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionCoverage {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub function_name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub ranges: Vec<CoverageRange>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub is_block_coverage: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptCoverage {
  pub script_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub functions: Vec<FunctionCoverage>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakePreciseCoverageResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub result: Vec<ScriptCoverage>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TakePreciseCoverage {}

impl Command for TakePreciseCoverage {
  const METHOD: &'static str = "Profiler.takePreciseCoverage";
  type Response = TakePreciseCoverageResponse;
}
