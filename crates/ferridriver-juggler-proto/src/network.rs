//! The `Network` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HTTPHeader {
  pub name: String,
  pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HTTPCredentials {
  pub username: String,
  pub password: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub origin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestWillBeSentEvent {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<String>,
  pub request_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub redirected_from: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub post_data: Option<String>,
  pub headers: Vec<HTTPHeader>,
  pub is_intercepted: bool,
  pub url: String,
  pub method: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub navigation_id: Option<String>,
  pub cause: String,
  pub internal_cause: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityDetails {
  pub protocol: String,
  pub subject_name: String,
  pub issuer: String,
  pub valid_from: f64,
  pub valid_to: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceTiming {
  pub start_time: f64,
  pub domain_lookup_start: f64,
  pub domain_lookup_end: f64,
  pub connect_start: f64,
  pub secure_connection_start: f64,
  pub connect_end: f64,
  pub request_start: f64,
  pub response_start: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseReceivedEvent {
  pub security_details: Option<SecurityDetails>,
  pub request_id: String,
  pub from_cache: bool,
  #[serde(rename = "remoteIPAddress", skip_serializing_if = "Option::is_none")]
  pub remote_ip_address: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub remote_port: Option<i64>,
  pub status: u32,
  pub status_text: String,
  pub headers: Vec<HTTPHeader>,
  pub timing: ResourceTiming,
  pub from_service_worker: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestFinishedEvent {
  pub request_id: String,
  pub response_end_time: f64,
  pub transfer_size: u32,
  pub encoded_body_size: u32,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub protocol_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestFailedEvent {
  pub request_id: String,
  pub error_code: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetRequestInterception {
  pub enabled: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub bypass_service_worker: Option<bool>,
}

impl Command for SetRequestInterception {
  const METHOD: &'static str = "Network.setRequestInterception";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetExtraHTTPHeaders<'a> {
  pub headers: &'a [HTTPHeader],
}

impl Command for SetExtraHTTPHeaders<'_> {
  const METHOD: &'static str = "Network.setExtraHTTPHeaders";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AbortInterceptedRequest<'a> {
  pub request_id: &'a str,
  pub error_code: &'a str,
}

impl Command for AbortInterceptedRequest<'_> {
  const METHOD: &'static str = "Network.abortInterceptedRequest";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeInterceptedRequest<'a> {
  pub request_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub method: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub headers: Option<&'a [HTTPHeader]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub post_data: Option<&'a str>,
}

impl Command for ResumeInterceptedRequest<'_> {
  const METHOD: &'static str = "Network.resumeInterceptedRequest";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FulfillInterceptedRequest<'a> {
  pub request_id: &'a str,
  pub status: u32,
  pub status_text: &'a str,
  pub headers: &'a [HTTPHeader],
  #[serde(skip_serializing_if = "Option::is_none")]
  pub base64body: Option<&'a str>,
}

impl Command for FulfillInterceptedRequest<'_> {
  const METHOD: &'static str = "Network.fulfillInterceptedRequest";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetResponseBodyResponse {
  pub base64body: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub evicted: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetResponseBody<'a> {
  pub request_id: &'a str,
}

impl Command for GetResponseBody<'_> {
  const METHOD: &'static str = "Network.getResponseBody";
  type Response = GetResponseBodyResponse;
}
