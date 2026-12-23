//! The `Screencast` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastFrameEvent {
  pub data: String,
  pub timestamp: f64,
  pub device_width: f64,
  pub device_height: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScreencastResponse {
  pub generation: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScreencast {
  pub width: f64,
  pub height: f64,
  pub toolbar_height: i64,
  pub quality: u32,
}

impl Command for StartScreencast {
  const METHOD: &'static str = "Screencast.startScreencast";
  type Response = StartScreencastResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopScreencast {}

impl Command for StopScreencast {
  const METHOD: &'static str = "Screencast.stopScreencast";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastFrameAck {
  pub generation: i64,
}

impl Command for ScreencastFrameAck {
  const METHOD: &'static str = "Screencast.screencastFrameAck";
  type Response = EmptyResponse;
}
