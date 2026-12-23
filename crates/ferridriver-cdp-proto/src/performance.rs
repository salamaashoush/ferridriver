//! The `Performance` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnableTimeDomain {
  #[serde(rename = "timeTicks")]
  TimeTicks,
  #[serde(rename = "threadTicks")]
  ThreadTicks,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub time_domain: Option<EnableTimeDomain>,
}

impl Command for Enable {
  const METHOD: &'static str = "Performance.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metric {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetMetricsResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub metrics: Vec<Metric>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetMetrics {}

impl Command for GetMetrics {
  const METHOD: &'static str = "Performance.getMetrics";
  type Response = GetMetricsResponse;
}
