//! The `Network` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReferrerPolicy {
  #[serde(rename = "empty-string")]
  EmptyString,
  #[serde(rename = "no-referrer")]
  NoReferrer,
  #[serde(rename = "no-referrer-when-downgrade")]
  NoReferrerWhenDowngrade,
  #[serde(rename = "same-origin")]
  SameOrigin,
  #[serde(rename = "origin")]
  Origin,
  #[serde(rename = "strict-origin")]
  StrictOrigin,
  #[serde(rename = "origin-when-cross-origin")]
  OriginWhenCrossOrigin,
  #[serde(rename = "strict-origin-when-cross-origin")]
  StrictOriginWhenCrossOrigin,
  #[serde(rename = "unsafe-url")]
  UnsafeUrl,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
  pub url: String,
  pub method: String,
  pub headers: Value,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub post_data: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub referrer_policy: Option<ReferrerPolicy>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub integrity: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InitiatorType {
  #[serde(rename = "parser")]
  Parser,
  #[serde(rename = "script")]
  Script,
  #[serde(rename = "other")]
  Other,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Initiator {
  pub r#type: InitiatorType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack_trace: Option<crate::console::StackTrace>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub line_number: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResponseSource {
  #[serde(rename = "unknown")]
  Unknown,
  #[serde(rename = "network")]
  Network,
  #[serde(rename = "memory-cache")]
  MemoryCache,
  #[serde(rename = "disk-cache")]
  DiskCache,
  #[serde(rename = "service-worker")]
  ServiceWorker,
  #[serde(rename = "inspector-override")]
  InspectorOverride,
  /// One this protocol does not have.
  #[serde(other)]
  Unlisted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceTiming {
  pub start_time: f64,
  pub redirect_start: f64,
  pub redirect_end: f64,
  pub fetch_start: f64,
  pub domain_lookup_start: f64,
  pub domain_lookup_end: f64,
  pub connect_start: f64,
  pub connect_end: f64,
  pub secure_connection_start: f64,
  pub request_start: f64,
  pub response_start: f64,
  pub response_end: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
  pub url: String,
  pub status: u32,
  pub status_text: String,
  pub headers: Value,
  pub mime_type: String,
  pub source: ResponseSource,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub request_headers: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timing: Option<ResourceTiming>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub security: Option<crate::security::Security>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestWillBeSentEvent {
  pub request_id: String,
  pub frame_id: String,
  pub loader_id: String,
  #[serde(rename = "documentURL")]
  pub document_url: String,
  pub request: Request,
  pub timestamp: f64,
  pub walltime: f64,
  pub initiator: Initiator,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub redirect_response: Option<Response>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub r#type: Option<crate::page::ResourceType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub target_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseReceivedEvent {
  pub request_id: String,
  pub frame_id: String,
  pub loader_id: String,
  pub timestamp: f64,
  pub r#type: crate::page::ResourceType,
  pub response: Response,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MetricsPriority {
  #[serde(rename = "low")]
  Low,
  #[serde(rename = "medium")]
  Medium,
  #[serde(rename = "high")]
  High,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metrics {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub protocol: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub priority: Option<MetricsPriority>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub connection_identifier: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub remote_address: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub request_headers: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub request_header_bytes_sent: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub request_body_bytes_sent: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub response_header_bytes_received: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub response_body_bytes_received: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub response_body_decoded_size: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub security_connection: Option<crate::security::Connection>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_proxy_connection: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadingFinishedEvent {
  pub request_id: String,
  pub timestamp: f64,
  #[serde(rename = "sourceMapURL", skip_serializing_if = "Option::is_none")]
  pub source_map_url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub metrics: Option<Metrics>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadingFailedEvent {
  pub request_id: String,
  pub timestamp: f64,
  pub error_text: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub canceled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestInterceptedEvent {
  pub request_id: String,
  pub request: Request,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketRequest {
  pub headers: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketWillSendHandshakeRequestEvent {
  pub request_id: String,
  pub timestamp: f64,
  pub walltime: f64,
  pub request: WebSocketRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketResponse {
  pub status: u32,
  pub status_text: String,
  pub headers: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketHandshakeResponseReceivedEvent {
  pub request_id: String,
  pub timestamp: f64,
  pub response: WebSocketResponse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketCreatedEvent {
  pub request_id: String,
  pub url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub loader_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub worker_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketClosedEvent {
  pub request_id: String,
  pub timestamp: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrame {
  pub opcode: u32,
  pub mask: bool,
  pub payload_data: String,
  pub payload_length: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrameReceivedEvent {
  pub request_id: String,
  pub timestamp: f64,
  pub response: WebSocketFrame,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrameErrorEvent {
  pub request_id: String,
  pub timestamp: f64,
  pub error_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrameSentEvent {
  pub request_id: String,
  pub timestamp: f64,
  pub response: WebSocketFrame,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "Network.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetExtraHTTPHeaders {
  pub headers: Value,
}

impl Command for SetExtraHTTPHeaders {
  const METHOD: &'static str = "Network.setExtraHTTPHeaders";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetResponseBodyResponse {
  pub body: String,
  pub base64_encoded: bool,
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

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetResourceCachingDisabled {
  pub disabled: bool,
}

impl Command for SetResourceCachingDisabled {
  const METHOD: &'static str = "Network.setResourceCachingDisabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetInterceptionEnabled {
  pub enabled: bool,
}

impl Command for SetInterceptionEnabled {
  const METHOD: &'static str = "Network.setInterceptionEnabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetworkStage {
  #[serde(rename = "request")]
  Request,
  #[serde(rename = "response")]
  Response,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddInterception<'a> {
  pub url: &'a str,
  pub stage: NetworkStage,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub case_sensitive: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_regex: Option<bool>,
}

impl Command for AddInterception<'_> {
  const METHOD: &'static str = "Network.addInterception";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InterceptContinue<'a> {
  pub request_id: &'a str,
  pub stage: NetworkStage,
}

impl Command for InterceptContinue<'_> {
  const METHOD: &'static str = "Network.interceptContinue";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InterceptWithRequest<'a> {
  pub request_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub method: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub headers: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub post_data: Option<&'a str>,
}

impl Command for InterceptWithRequest<'_> {
  const METHOD: &'static str = "Network.interceptWithRequest";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InterceptRequestWithResponse<'a> {
  pub request_id: &'a str,
  pub content: &'a str,
  pub base64_encoded: bool,
  pub mime_type: &'a str,
  pub status: u32,
  pub status_text: &'a str,
  pub headers: Value,
}

impl Command for InterceptRequestWithResponse<'_> {
  const METHOD: &'static str = "Network.interceptRequestWithResponse";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceErrorType {
  #[serde(rename = "General")]
  General,
  #[serde(rename = "AccessControl")]
  AccessControl,
  #[serde(rename = "Cancellation")]
  Cancellation,
  #[serde(rename = "Timeout")]
  Timeout,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InterceptRequestWithError<'a> {
  pub request_id: &'a str,
  pub error_type: ResourceErrorType,
}

impl Command for InterceptRequestWithError<'_> {
  const METHOD: &'static str = "Network.interceptRequestWithError";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetEmulateOfflineState {
  pub offline: bool,
}

impl Command for SetEmulateOfflineState {
  const METHOD: &'static str = "Network.setEmulateOfflineState";
  type Response = EmptyResponse;
}
