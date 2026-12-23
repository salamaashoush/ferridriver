//! The `Worker` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerCreatedEvent {
  pub worker_id: String,
  pub url: String,
  pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerTerminatedEvent {
  pub worker_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchMessageFromWorkerEvent {
  pub worker_id: String,
  pub message: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "Worker.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Initialized<'a> {
  pub worker_id: &'a str,
}

impl Command for Initialized<'_> {
  const METHOD: &'static str = "Worker.initialized";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageToWorker<'a> {
  pub worker_id: &'a str,
  pub message: &'a str,
}

impl Command for SendMessageToWorker<'_> {
  const METHOD: &'static str = "Worker.sendMessageToWorker";
  type Response = EmptyResponse;
}
