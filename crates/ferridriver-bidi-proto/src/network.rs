//! The `network` module.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddDataCollectorResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub collector: String,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum DataType {
  #[serde(rename = "request")]
  Request,
  #[serde(rename = "response")]
  Response,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum CollectorType {
  #[serde(rename = "blob")]
  Blob,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddDataCollector<'a> {
  pub data_types: &'a [DataType],
  pub max_encoded_data_size: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub collector_type: Option<CollectorType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for AddDataCollector<'_> {
  const METHOD: &'static str = "network.addDataCollector";
  type Response = AddDataCollectorResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddInterceptResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub intercept: String,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum InterceptPhase {
  #[serde(rename = "beforeRequestSent")]
  BeforeRequestSent,
  #[serde(rename = "responseStarted")]
  ResponseStarted,
  #[serde(rename = "authRequired")]
  AuthRequired,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UrlPatternPattern {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub protocol: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub hostname: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub port: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pathname: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub search: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UrlPatternString {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub pattern: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum UrlPattern {
  #[serde(rename = "pattern")]
  Pattern(UrlPatternPattern),
  #[serde(rename = "string")]
  String(UrlPatternString),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddIntercept<'a> {
  pub phases: &'a [InterceptPhase],
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url_patterns: Option<&'a [UrlPattern]>,
}

impl Command for AddIntercept<'_> {
  const METHOD: &'static str = "network.addIntercept";
  type Response = AddInterceptResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StringValue {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Base64Value {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum BytesValue {
  #[serde(rename = "string")]
  String(StringValue),
  #[serde(rename = "base64")]
  Base64(Base64Value),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookieHeader {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: BytesValue,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Header {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: BytesValue,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueRequest<'a> {
  pub request: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub body: Option<BytesValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cookies: Option<&'a [CookieHeader]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub headers: Option<&'a [Header]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub method: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<&'a str>,
}

impl Command for ContinueRequest<'_> {
  const METHOD: &'static str = "network.continueRequest";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum SameSite {
  #[serde(rename = "strict")]
  Strict,
  #[serde(rename = "lax")]
  Lax,
  #[serde(rename = "none")]
  None,
  #[serde(rename = "default")]
  Default,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCookieHeader {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: BytesValue,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub domain: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub http_only: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub expiry: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_age: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub path: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub same_site: Option<SameSite>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub secure: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(tag = "type", rename = "password")]
pub struct AuthCredentials {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub username: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub password: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueResponse<'a> {
  pub request: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cookies: Option<&'a [SetCookieHeader]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub credentials: Option<AuthCredentials>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub headers: Option<&'a [Header]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reason_phrase: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub status_code: Option<u64>,
}

impl Command for ContinueResponse<'_> {
  const METHOD: &'static str = "network.continueResponse";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ContinueWithAuthAction {
  #[serde(rename = "provideCredentials")]
  ProvideCredentials,
  #[serde(rename = "default")]
  Default,
  #[serde(rename = "cancel")]
  Cancel,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueWithAuth<'a> {
  pub request: &'a str,
  pub action: ContinueWithAuthAction,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub credentials: Option<AuthCredentials>,
}

impl Command for ContinueWithAuth<'_> {
  const METHOD: &'static str = "network.continueWithAuth";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisownData<'a> {
  pub data_type: DataType,
  pub collector: &'a str,
  pub request: &'a str,
}

impl Command for DisownData<'_> {
  const METHOD: &'static str = "network.disownData";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailRequest<'a> {
  pub request: &'a str,
}

impl Command for FailRequest<'_> {
  const METHOD: &'static str = "network.failRequest";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetDataResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub bytes: BytesValue,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetData<'a> {
  pub data_type: DataType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub collector: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub disown: Option<bool>,
  pub request: &'a str,
}

impl Command for GetData<'_> {
  const METHOD: &'static str = "network.getData";
  type Response = GetDataResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvideResponse<'a> {
  pub request: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub body: Option<BytesValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cookies: Option<&'a [SetCookieHeader]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub headers: Option<&'a [Header]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reason_phrase: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub status_code: Option<u64>,
}

impl Command for ProvideResponse<'_> {
  const METHOD: &'static str = "network.provideResponse";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveDataCollector<'a> {
  pub collector: &'a str,
}

impl Command for RemoveDataCollector<'_> {
  const METHOD: &'static str = "network.removeDataCollector";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveIntercept<'a> {
  pub intercept: &'a str,
}

impl Command for RemoveIntercept<'_> {
  const METHOD: &'static str = "network.removeIntercept";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum CacheBehavior {
  #[serde(rename = "default")]
  Default,
  #[serde(rename = "bypass")]
  Bypass,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCacheBehavior<'a> {
  pub cache_behavior: CacheBehavior,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
}

impl Command for SetCacheBehavior<'_> {
  const METHOD: &'static str = "network.setCacheBehavior";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetExtraHeaders<'a> {
  pub headers: &'a [Header],
  #[serde(skip_serializing_if = "Option::is_none")]
  pub contexts: Option<&'a [&'a str]>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_contexts: Option<&'a [&'a str]>,
}

impl Command for SetExtraHeaders<'_> {
  const METHOD: &'static str = "network.setExtraHeaders";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: BytesValue,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub domain: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub path: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub size: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub http_only: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub secure: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub same_site: SameSite,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub expiry: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchTimingInfo {
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub time_origin: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub request_time: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub redirect_start: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub redirect_end: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub fetch_start: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub dns_start: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub dns_end: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub connect_start: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub connect_end: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub tls_start: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub request_start: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub response_start: f64,
  #[serde(
    serialize_with = "crate::values::number",
    default,
    deserialize_with = "crate::or_default"
  )]
  pub response_end: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestData {
  pub request: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub method: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub headers: Vec<Header>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub cookies: Vec<Cookie>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub headers_size: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub body_size: Option<u64>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub destination: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub initiator_type: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timings: FetchTimingInfo,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseContent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthChallenge {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub scheme: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub realm: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseData {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub protocol: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub status: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub status_text: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub from_cache: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub headers: Vec<Header>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub mime_type: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub bytes_received: u64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub headers_size: Option<u64>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub body_size: Option<u64>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub content: ResponseContent,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub auth_challenges: Option<Vec<AuthChallenge>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthRequiredParameters {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub context: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub is_blocked: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub redirect_count: u64,
  pub request: RequestData,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub intercepts: Option<Vec<String>>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub response: ResponseData,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum InitiatorType {
  #[serde(rename = "parser")]
  Parser,
  #[serde(rename = "script")]
  Script,
  #[serde(rename = "preflight")]
  Preflight,
  #[serde(rename = "other")]
  Other,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Initiator {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub column_number: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub line_number: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub request: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack_trace: Option<crate::script::StackTrace>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub r#type: Option<InitiatorType>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeforeRequestSentParameters {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub context: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub is_blocked: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub redirect_count: u64,
  pub request: RequestData,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub intercepts: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub initiator: Option<Initiator>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchErrorParameters {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub context: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub is_blocked: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub redirect_count: u64,
  pub request: RequestData,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub intercepts: Option<Vec<String>>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub error_text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseCompletedParameters {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub context: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub is_blocked: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub redirect_count: u64,
  pub request: RequestData,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub intercepts: Option<Vec<String>>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub response: ResponseData,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseStartedParameters {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub context: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub is_blocked: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub navigation: Option<String>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub redirect_count: u64,
  pub request: RequestData,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub timestamp: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub intercepts: Option<Vec<String>>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub response: ResponseData,
}
