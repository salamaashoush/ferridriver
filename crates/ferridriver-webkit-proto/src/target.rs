//! The `Target` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetInfoType {
  #[serde(rename = "page")]
  Page,
  #[serde(rename = "frame")]
  Frame,
  #[serde(rename = "service-worker")]
  ServiceWorker,
  #[serde(rename = "worker")]
  Worker,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetInfo {
  pub target_id: String,
  pub r#type: TargetInfoType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_provisional: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_paused: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub process_identifier: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetCreatedEvent {
  pub target_info: TargetInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetDestroyedEvent {
  pub target_id: String,
  pub crashed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DidCommitProvisionalTargetEvent {
  pub old_target_id: String,
  pub new_target_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchMessageFromTargetEvent {
  pub target_id: String,
  pub message: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Resume<'a> {
  pub target_id: &'a str,
}

impl Command for Resume<'_> {
  const METHOD: &'static str = "Target.resume";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageToTarget<'a> {
  pub target_id: &'a str,
  pub message: &'a str,
}

impl Command for SendMessageToTarget<'_> {
  const METHOD: &'static str = "Target.sendMessageToTarget";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Activate<'a> {
  pub target_id: &'a str,
}

impl Command for Activate<'_> {
  const METHOD: &'static str = "Target.activate";
  type Response = EmptyResponse;
}
