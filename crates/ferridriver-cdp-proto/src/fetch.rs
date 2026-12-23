//! The `Fetch` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disable {}

impl Command for Disable {
  const METHOD: &'static str = "Fetch.disable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestStage {
  #[serde(rename = "Request")]
  Request,
  #[serde(rename = "Response")]
  Response,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPattern {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url_pattern: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub resource_type: Option<crate::network::ResourceType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub request_stage: Option<RequestStage>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub patterns: Option<&'a [RequestPattern]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handle_auth_requests: Option<bool>,
}

impl Command for Enable<'_> {
  const METHOD: &'static str = "Fetch.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailRequest<'a> {
  pub request_id: &'a str,
  pub error_reason: crate::network::ErrorReason,
}

impl Command for FailRequest<'_> {
  const METHOD: &'static str = "Fetch.failRequest";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeaderEntry {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FulfillRequest<'a> {
  pub request_id: &'a str,
  pub response_code: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub response_headers: Option<&'a [HeaderEntry]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub binary_response_headers: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub body: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub response_phrase: Option<&'a str>,
}

impl Command for FulfillRequest<'_> {
  const METHOD: &'static str = "Fetch.fulfillRequest";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueRequest<'a> {
  pub request_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub method: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub post_data: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub headers: Option<&'a [HeaderEntry]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub intercept_response: Option<bool>,
}

impl Command for ContinueRequest<'_> {
  const METHOD: &'static str = "Fetch.continueRequest";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
  #[serde(rename = "Default")]
  Default,
  #[serde(rename = "CancelAuth")]
  CancelAuth,
  #[serde(rename = "ProvideCredentials")]
  ProvideCredentials,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthChallengeResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub response: Response,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub username: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub password: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueWithAuth<'a> {
  pub request_id: &'a str,
  pub auth_challenge_response: AuthChallengeResponse,
}

impl Command for ContinueWithAuth<'_> {
  const METHOD: &'static str = "Fetch.continueWithAuth";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPausedEvent {
  pub request_id: String,
  pub request: crate::network::Request,
  pub frame_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub resource_type: crate::network::ResourceType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub response_error_reason: Option<crate::network::ErrorReason>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub response_status_code: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub response_status_text: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub response_headers: Option<Vec<HeaderEntry>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub network_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub redirected_request_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthChallengeSource {
  #[serde(rename = "Server")]
  Server,
  #[serde(rename = "Proxy")]
  Proxy,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthChallenge {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source: Option<AuthChallengeSource>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub origin: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub scheme: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthRequiredEvent {
  pub request_id: String,
  pub request: crate::network::Request,
  pub frame_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub resource_type: crate::network::ResourceType,
  pub auth_challenge: AuthChallenge,
}
