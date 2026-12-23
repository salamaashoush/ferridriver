//! The `Network` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdScriptIdentifier {
  pub script_id: String,
  pub debugger_id: String,
  #[serde(default)]
  pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdAncestry {
  #[serde(default)]
  pub ancestry_chain: Vec<AdScriptIdentifier>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub root_script_filterlist_rule: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdProvenance {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub filterlist_rule: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ad_script_ancestry: Option<AdAncestry>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceType {
  #[serde(rename = "Document")]
  Document,
  #[serde(rename = "Stylesheet")]
  Stylesheet,
  #[serde(rename = "Image")]
  Image,
  #[serde(rename = "Media")]
  Media,
  #[serde(rename = "Font")]
  Font,
  #[serde(rename = "Script")]
  Script,
  #[serde(rename = "TextTrack")]
  TextTrack,
  #[serde(rename = "XHR")]
  Xhr,
  #[serde(rename = "Fetch")]
  Fetch,
  #[serde(rename = "Prefetch")]
  Prefetch,
  #[serde(rename = "EventSource")]
  EventSource,
  #[serde(rename = "WebSocket")]
  WebSocket,
  #[serde(rename = "Manifest")]
  Manifest,
  #[serde(rename = "SignedExchange")]
  SignedExchange,
  #[serde(rename = "Ping")]
  Ping,
  #[serde(rename = "CSPViolationReport")]
  CSPViolationReport,
  #[serde(rename = "Preflight")]
  Preflight,
  #[serde(rename = "FedCM")]
  FedCM,
  #[serde(rename = "EmailVerification")]
  EmailVerification,
  #[serde(rename = "Other")]
  Other,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorReason {
  #[serde(rename = "Failed")]
  Failed,
  #[serde(rename = "Aborted")]
  Aborted,
  #[serde(rename = "TimedOut")]
  TimedOut,
  #[serde(rename = "AccessDenied")]
  AccessDenied,
  #[serde(rename = "ConnectionClosed")]
  ConnectionClosed,
  #[serde(rename = "ConnectionReset")]
  ConnectionReset,
  #[serde(rename = "ConnectionRefused")]
  ConnectionRefused,
  #[serde(rename = "ConnectionAborted")]
  ConnectionAborted,
  #[serde(rename = "ConnectionFailed")]
  ConnectionFailed,
  #[serde(rename = "NameNotResolved")]
  NameNotResolved,
  #[serde(rename = "InternetDisconnected")]
  InternetDisconnected,
  #[serde(rename = "AddressUnreachable")]
  AddressUnreachable,
  #[serde(rename = "BlockedByClient")]
  BlockedByClient,
  #[serde(rename = "BlockedByResponse")]
  BlockedByResponse,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostDataEntry {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub bytes: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourcePriority {
  #[serde(rename = "VeryLow")]
  VeryLow,
  #[serde(rename = "Low")]
  Low,
  #[serde(rename = "Medium")]
  Medium,
  #[serde(rename = "High")]
  High,
  #[serde(rename = "VeryHigh")]
  VeryHigh,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestReferrerPolicy {
  #[serde(rename = "unsafe-url")]
  UnsafeUrl,
  #[serde(rename = "no-referrer-when-downgrade")]
  NoReferrerWhenDowngrade,
  #[serde(rename = "no-referrer")]
  NoReferrer,
  #[serde(rename = "origin")]
  Origin,
  #[serde(rename = "origin-when-cross-origin")]
  OriginWhenCrossOrigin,
  #[serde(rename = "same-origin")]
  SameOrigin,
  #[serde(rename = "strict-origin")]
  StrictOrigin,
  #[serde(rename = "strict-origin-when-cross-origin")]
  StrictOriginWhenCrossOrigin,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrustTokenOperationType {
  #[serde(rename = "Issuance")]
  Issuance,
  #[serde(rename = "Redemption")]
  Redemption,
  #[serde(rename = "Signing")]
  Signing,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrustTokenParamsRefreshPolicy {
  #[serde(rename = "UseCached")]
  UseCached,
  #[serde(rename = "Refresh")]
  Refresh,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustTokenParams {
  #[serde(default)]
  pub operation: TrustTokenOperationType,
  #[serde(default)]
  pub refresh_policy: TrustTokenParamsRefreshPolicy,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub issuers: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
  #[serde(default)]
  pub url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url_fragment: Option<String>,
  #[serde(default)]
  pub method: String,
  #[serde(default)]
  pub headers: std::collections::BTreeMap<String, String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub post_data: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub has_post_data: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub post_data_entries: Option<Vec<PostDataEntry>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub mixed_content_type: Option<crate::security::MixedContentType>,
  #[serde(default)]
  pub initial_priority: ResourcePriority,
  #[serde(default)]
  pub referrer_policy: RequestReferrerPolicy,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_link_preload: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub trust_token_params: Option<TrustTokenParams>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_same_site: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_ad_related: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ad_provenance: Option<AdProvenance>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearBrowserCache {}

impl Command for ClearBrowserCache {
  const METHOD: &'static str = "Network.clearBrowserCache";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearBrowserCookies {}

impl Command for ClearBrowserCookies {
  const METHOD: &'static str = "Network.clearBrowserCookies";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookiePartitionKey {
  #[serde(default)]
  pub top_level_site: String,
  #[serde(default)]
  pub has_cross_site_ancestor: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteCookies<'a> {
  pub name: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub domain: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub path: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub partition_key: Option<CookiePartitionKey>,
}

impl Command for DeleteCookies<'_> {
  const METHOD: &'static str = "Network.deleteCookies";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disable {}

impl Command for Disable {
  const METHOD: &'static str = "Network.disable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionType {
  #[serde(rename = "none")]
  None,
  #[serde(rename = "cellular2g")]
  Cellular2g,
  #[serde(rename = "cellular3g")]
  Cellular3g,
  #[serde(rename = "cellular4g")]
  Cellular4g,
  #[serde(rename = "bluetooth")]
  Bluetooth,
  #[serde(rename = "ethernet")]
  Ethernet,
  #[serde(rename = "wifi")]
  Wifi,
  #[serde(rename = "wimax")]
  Wimax,
  #[serde(rename = "other")]
  Other,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmulateNetworkConditions {
  pub offline: bool,
  pub latency: f64,
  pub download_throughput: f64,
  pub upload_throughput: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub connection_type: Option<ConnectionType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub packet_loss: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub packet_queue_length: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub packet_reordering: Option<bool>,
}

impl Command for EmulateNetworkConditions {
  const METHOD: &'static str = "Network.emulateNetworkConditions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_total_buffer_size: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_resource_buffer_size: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub max_post_data_size: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub report_direct_socket_traffic: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub enable_durable_messages: Option<bool>,
}

impl Command for Enable {
  const METHOD: &'static str = "Network.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetResponseBodyResponse {
  #[serde(default)]
  pub body: String,
  #[serde(default)]
  pub base64_encoded: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetResponseBody<'a> {
  pub request_id: &'a str,
}

impl Command for GetResponseBody<'_> {
  const METHOD: &'static str = "Network.getResponseBody";
  type Response = GetResponseBodyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetBypassServiceWorker {
  pub bypass: bool,
}

impl Command for SetBypassServiceWorker {
  const METHOD: &'static str = "Network.setBypassServiceWorker";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCacheDisabled {
  pub cache_disabled: bool,
}

impl Command for SetCacheDisabled {
  const METHOD: &'static str = "Network.setCacheDisabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCookieResponse {
  #[serde(default)]
  pub success: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CookieSameSite {
  #[serde(rename = "Strict")]
  Strict,
  #[serde(rename = "Lax")]
  Lax,
  #[serde(rename = "None")]
  None,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CookiePriority {
  #[serde(rename = "Low")]
  Low,
  #[serde(rename = "Medium")]
  Medium,
  #[serde(rename = "High")]
  High,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CookieSourceScheme {
  #[serde(rename = "Unset")]
  Unset,
  #[serde(rename = "NonSecure")]
  NonSecure,
  #[serde(rename = "Secure")]
  Secure,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCookie<'a> {
  pub name: &'a str,
  pub value: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub domain: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub path: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub secure: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub http_only: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub same_site: Option<CookieSameSite>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub expires: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub priority: Option<CookiePriority>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source_scheme: Option<CookieSourceScheme>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source_port: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub partition_key: Option<CookiePartitionKey>,
}

impl Command for SetCookie<'_> {
  const METHOD: &'static str = "Network.setCookie";
  type Response = SetCookieResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookieParam {
  #[serde(default)]
  pub name: String,
  #[serde(default)]
  pub value: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub domain: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub path: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub secure: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub http_only: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub same_site: Option<CookieSameSite>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub expires: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub priority: Option<CookiePriority>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source_scheme: Option<CookieSourceScheme>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source_port: Option<i64>,
  #[serde(
    default,
    deserialize_with = "crate::partition_key",
    skip_serializing_if = "Option::is_none"
  )]
  pub partition_key: Option<CookiePartitionKey>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCookies<'a> {
  pub cookies: &'a [CookieParam],
}

impl Command for SetCookies<'_> {
  const METHOD: &'static str = "Network.setCookies";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetExtraHTTPHeaders {
  pub headers: std::collections::BTreeMap<String, String>,
}

impl Command for SetExtraHTTPHeaders {
  const METHOD: &'static str = "Network.setExtraHTTPHeaders";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetUserAgentOverride<'a> {
  pub user_agent: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub accept_language: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub platform: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_agent_metadata: Option<crate::emulation::UserAgentMetadata>,
}

impl Command for SetUserAgentOverride<'_> {
  const METHOD: &'static str = "Network.setUserAgentOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockedReason {
  #[serde(rename = "other")]
  Other,
  #[serde(rename = "csp")]
  Csp,
  #[serde(rename = "mixed-content")]
  MixedContent,
  #[serde(rename = "origin")]
  Origin,
  #[serde(rename = "inspector")]
  Inspector,
  #[serde(rename = "integrity")]
  Integrity,
  #[serde(rename = "subresource-filter")]
  SubresourceFilter,
  #[serde(rename = "content-type")]
  ContentType,
  #[serde(rename = "coep-frame-resource-needs-coep-header")]
  CoepFrameResourceNeedsCoepHeader,
  #[serde(rename = "coop-sandboxed-iframe-cannot-navigate-to-coop-page")]
  CoopSandboxedIframeCannotNavigateToCoopPage,
  #[serde(rename = "corp-not-same-origin")]
  CorpNotSameOrigin,
  #[serde(rename = "corp-not-same-origin-after-defaulted-to-same-origin-by-coep")]
  CorpNotSameOriginAfterDefaultedToSameOriginByCoep,
  #[serde(rename = "corp-not-same-origin-after-defaulted-to-same-origin-by-dip")]
  CorpNotSameOriginAfterDefaultedToSameOriginByDip,
  #[serde(rename = "corp-not-same-origin-after-defaulted-to-same-origin-by-coep-and-dip")]
  CorpNotSameOriginAfterDefaultedToSameOriginByCoepAndDip,
  #[serde(rename = "corp-not-same-site")]
  CorpNotSameSite,
  #[serde(rename = "sri-message-signature-mismatch")]
  SriMessageSignatureMismatch,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CorsError {
  #[serde(rename = "DisallowedByMode")]
  DisallowedByMode,
  #[serde(rename = "InvalidResponse")]
  InvalidResponse,
  #[serde(rename = "WildcardOriginNotAllowed")]
  WildcardOriginNotAllowed,
  #[serde(rename = "MissingAllowOriginHeader")]
  MissingAllowOriginHeader,
  #[serde(rename = "MultipleAllowOriginValues")]
  MultipleAllowOriginValues,
  #[serde(rename = "InvalidAllowOriginValue")]
  InvalidAllowOriginValue,
  #[serde(rename = "AllowOriginMismatch")]
  AllowOriginMismatch,
  #[serde(rename = "InvalidAllowCredentials")]
  InvalidAllowCredentials,
  #[serde(rename = "CorsDisabledScheme")]
  CorsDisabledScheme,
  #[serde(rename = "PreflightInvalidStatus")]
  PreflightInvalidStatus,
  #[serde(rename = "PreflightDisallowedRedirect")]
  PreflightDisallowedRedirect,
  #[serde(rename = "PreflightWildcardOriginNotAllowed")]
  PreflightWildcardOriginNotAllowed,
  #[serde(rename = "PreflightMissingAllowOriginHeader")]
  PreflightMissingAllowOriginHeader,
  #[serde(rename = "PreflightMultipleAllowOriginValues")]
  PreflightMultipleAllowOriginValues,
  #[serde(rename = "PreflightInvalidAllowOriginValue")]
  PreflightInvalidAllowOriginValue,
  #[serde(rename = "PreflightAllowOriginMismatch")]
  PreflightAllowOriginMismatch,
  #[serde(rename = "PreflightInvalidAllowCredentials")]
  PreflightInvalidAllowCredentials,
  #[serde(rename = "PreflightMissingAllowExternal")]
  PreflightMissingAllowExternal,
  #[serde(rename = "PreflightInvalidAllowExternal")]
  PreflightInvalidAllowExternal,
  #[serde(rename = "InvalidAllowMethodsPreflightResponse")]
  InvalidAllowMethodsPreflightResponse,
  #[serde(rename = "InvalidAllowHeadersPreflightResponse")]
  InvalidAllowHeadersPreflightResponse,
  #[serde(rename = "MethodDisallowedByPreflightResponse")]
  MethodDisallowedByPreflightResponse,
  #[serde(rename = "HeaderDisallowedByPreflightResponse")]
  HeaderDisallowedByPreflightResponse,
  #[serde(rename = "RedirectContainsCredentials")]
  RedirectContainsCredentials,
  #[serde(rename = "InsecureLocalNetwork")]
  InsecureLocalNetwork,
  #[serde(rename = "InvalidLocalNetworkAccess")]
  InvalidLocalNetworkAccess,
  #[serde(rename = "NoCorsRedirectModeNotFollow")]
  NoCorsRedirectModeNotFollow,
  #[serde(rename = "LocalNetworkAccessPermissionDenied")]
  LocalNetworkAccessPermissionDenied,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorsErrorStatus {
  #[serde(default)]
  pub cors_error: CorsError,
  #[serde(default)]
  pub failed_parameter: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadingFailedEvent {
  pub request_id: String,
  #[serde(default)]
  pub timestamp: f64,
  #[serde(default)]
  pub r#type: ResourceType,
  #[serde(default)]
  pub error_text: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub canceled: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub blocked_reason: Option<BlockedReason>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cors_error_status: Option<CorsErrorStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadingFinishedEvent {
  pub request_id: String,
  #[serde(default)]
  pub timestamp: f64,
  #[serde(default)]
  pub encoded_data_length: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub encoded_body_length: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InitiatorType {
  #[serde(rename = "parser")]
  Parser,
  #[serde(rename = "script")]
  Script,
  #[serde(rename = "preload")]
  Preload,
  #[serde(rename = "SignedExchange")]
  SignedExchange,
  #[serde(rename = "preflight")]
  Preflight,
  #[serde(rename = "FedCM")]
  FedCM,
  #[serde(rename = "EmailVerification")]
  EmailVerification,
  #[serde(rename = "other")]
  Other,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Initiator {
  #[serde(default)]
  pub r#type: InitiatorType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub stack: Option<crate::runtime::StackTrace>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub line_number: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub column_number: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub request_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceWorkerRouterSource {
  #[serde(rename = "network")]
  Network,
  #[serde(rename = "cache")]
  Cache,
  #[serde(rename = "fetch-event")]
  FetchEvent,
  #[serde(rename = "race-network-and-fetch-handler")]
  RaceNetworkAndFetchHandler,
  #[serde(rename = "race-network-and-cache")]
  RaceNetworkAndCache,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceWorkerRouterInfo {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub rule_id_matched: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub matched_source_type: Option<ServiceWorkerRouterSource>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub actual_source_type: Option<ServiceWorkerRouterSource>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceTiming {
  #[serde(default)]
  pub request_time: f64,
  #[serde(default)]
  pub proxy_start: f64,
  #[serde(default)]
  pub proxy_end: f64,
  #[serde(default)]
  pub dns_start: f64,
  #[serde(default)]
  pub dns_end: f64,
  #[serde(default)]
  pub connect_start: f64,
  #[serde(default)]
  pub connect_end: f64,
  #[serde(default)]
  pub ssl_start: f64,
  #[serde(default)]
  pub ssl_end: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub worker_start: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub worker_ready: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub worker_fetch_start: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub worker_respond_with_settled: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub worker_router_evaluation_start: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub worker_cache_lookup_start: Option<f64>,
  #[serde(default)]
  pub send_start: f64,
  #[serde(default)]
  pub send_end: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub push_start: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub push_end: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub receive_headers_start: Option<f64>,
  #[serde(default)]
  pub receive_headers_end: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceWorkerResponseSource {
  #[serde(rename = "cache-storage")]
  CacheStorage,
  #[serde(rename = "http-cache")]
  HttpCache,
  #[serde(rename = "fallback-code")]
  FallbackCode,
  #[serde(rename = "network")]
  Network,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlternateProtocolUsage {
  #[serde(rename = "alternativeJobWonWithoutRace")]
  AlternativeJobWonWithoutRace,
  #[serde(rename = "alternativeJobWonRace")]
  AlternativeJobWonRace,
  #[serde(rename = "mainJobWonRace")]
  MainJobWonRace,
  #[serde(rename = "mappingMissing")]
  MappingMissing,
  #[serde(rename = "broken")]
  Broken,
  #[serde(rename = "dnsAlpnH3JobWonWithoutRace")]
  DnsAlpnH3JobWonWithoutRace,
  #[serde(rename = "dnsAlpnH3JobWonRace")]
  DnsAlpnH3JobWonRace,
  #[serde(rename = "unspecifiedReason")]
  UnspecifiedReason,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedCertificateTimestamp {
  #[serde(default)]
  pub status: String,
  #[serde(default)]
  pub origin: String,
  #[serde(default)]
  pub log_description: String,
  #[serde(default)]
  pub log_id: String,
  #[serde(default)]
  pub timestamp: f64,
  #[serde(default)]
  pub hash_algorithm: String,
  #[serde(default)]
  pub signature_algorithm: String,
  #[serde(default)]
  pub signature_data: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CertificateTransparencyCompliance {
  #[serde(rename = "unknown")]
  Unknown,
  #[serde(rename = "not-compliant")]
  NotCompliant,
  #[serde(rename = "compliant")]
  Compliant,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unlisted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityDetails {
  #[serde(default)]
  pub protocol: String,
  #[serde(default)]
  pub key_exchange: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub key_exchange_group: Option<String>,
  #[serde(default)]
  pub cipher: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub mac: Option<String>,
  pub certificate_id: i64,
  #[serde(default)]
  pub subject_name: String,
  #[serde(default)]
  pub san_list: Vec<String>,
  #[serde(default)]
  pub issuer: String,
  #[serde(default)]
  pub valid_from: f64,
  #[serde(default)]
  pub valid_to: f64,
  #[serde(default)]
  pub signed_certificate_timestamp_list: Vec<SignedCertificateTimestamp>,
  #[serde(default)]
  pub certificate_transparency_compliance: CertificateTransparencyCompliance,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub server_signature_algorithm: Option<i64>,
  #[serde(default)]
  pub encrypted_client_hello: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
  #[serde(default)]
  pub url: String,
  #[serde(default)]
  pub status: i64,
  #[serde(default)]
  pub status_text: String,
  #[serde(default)]
  pub headers: std::collections::BTreeMap<String, String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub headers_text: Option<String>,
  #[serde(default)]
  pub mime_type: String,
  #[serde(default)]
  pub charset: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub request_headers: Option<std::collections::BTreeMap<String, String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub request_headers_text: Option<String>,
  #[serde(default)]
  pub connection_reused: bool,
  #[serde(default)]
  pub connection_id: f64,
  #[serde(rename = "remoteIPAddress", skip_serializing_if = "Option::is_none")]
  pub remote_ip_address: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub remote_port: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub from_disk_cache: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub from_service_worker: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub from_prefetch_cache: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub from_early_hints: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub service_worker_router_info: Option<ServiceWorkerRouterInfo>,
  #[serde(default)]
  pub encoded_data_length: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timing: Option<ResourceTiming>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub service_worker_response_source: Option<ServiceWorkerResponseSource>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub response_time: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cache_storage_cache_name: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub protocol: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub alternate_protocol_usage: Option<AlternateProtocolUsage>,
  #[serde(default)]
  pub security_state: crate::security::SecurityState,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub security_details: Option<SecurityDetails>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RenderBlockingBehavior {
  #[serde(rename = "Blocking")]
  Blocking,
  #[serde(rename = "InBodyParserBlocking")]
  InBodyParserBlocking,
  #[serde(rename = "NonBlocking")]
  NonBlocking,
  #[serde(rename = "NonBlockingDynamic")]
  NonBlockingDynamic,
  #[serde(rename = "PotentiallyBlocking")]
  PotentiallyBlocking,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestWillBeSentEvent {
  pub request_id: String,
  pub loader_id: String,
  #[serde(rename = "documentURL", default)]
  pub document_url: String,
  pub request: Request,
  #[serde(default)]
  pub timestamp: f64,
  #[serde(default)]
  pub wall_time: f64,
  pub initiator: Initiator,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub redirect_has_extra_info: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub redirect_response: Option<Response>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub r#type: Option<ResourceType>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub has_user_gesture: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub render_blocking_behavior: Option<RenderBlockingBehavior>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseReceivedEvent {
  pub request_id: String,
  pub loader_id: String,
  #[serde(default)]
  pub timestamp: f64,
  #[serde(default)]
  pub r#type: ResourceType,
  pub response: Response,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub has_extra_info: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketClosedEvent {
  pub request_id: String,
  #[serde(default)]
  pub timestamp: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketCreatedEvent {
  pub request_id: String,
  #[serde(default)]
  pub url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub initiator: Option<Initiator>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrameErrorEvent {
  pub request_id: String,
  #[serde(default)]
  pub timestamp: f64,
  #[serde(default)]
  pub error_message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrame {
  #[serde(default)]
  pub opcode: f64,
  #[serde(default)]
  pub mask: bool,
  #[serde(default)]
  pub payload_data: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrameReceivedEvent {
  pub request_id: String,
  #[serde(default)]
  pub timestamp: f64,
  pub response: WebSocketFrame,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrameSentEvent {
  pub request_id: String,
  #[serde(default)]
  pub timestamp: f64,
  pub response: WebSocketFrame,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
  #[serde(default)]
  pub name: String,
  #[serde(default)]
  pub value: String,
  #[serde(default)]
  pub domain: String,
  #[serde(default)]
  pub path: String,
  #[serde(default)]
  pub expires: f64,
  #[serde(default)]
  pub size: i64,
  #[serde(default)]
  pub http_only: bool,
  #[serde(default)]
  pub secure: bool,
  #[serde(default)]
  pub session: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub same_site: Option<CookieSameSite>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub priority: Option<CookiePriority>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source_scheme: Option<CookieSourceScheme>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source_port: Option<i64>,
  #[serde(
    default,
    deserialize_with = "crate::partition_key",
    skip_serializing_if = "Option::is_none"
  )]
  pub partition_key: Option<CookiePartitionKey>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub partition_key_opaque: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CookieBlockedReason {
  #[serde(rename = "SecureOnly")]
  SecureOnly,
  #[serde(rename = "NotOnPath")]
  NotOnPath,
  #[serde(rename = "DomainMismatch")]
  DomainMismatch,
  #[serde(rename = "SameSiteStrict")]
  SameSiteStrict,
  #[serde(rename = "SameSiteLax")]
  SameSiteLax,
  #[serde(rename = "SameSiteUnspecifiedTreatedAsLax")]
  SameSiteUnspecifiedTreatedAsLax,
  #[serde(rename = "SameSiteNoneInsecure")]
  SameSiteNoneInsecure,
  #[serde(rename = "UserPreferences")]
  UserPreferences,
  #[serde(rename = "ThirdPartyPhaseout")]
  ThirdPartyPhaseout,
  #[serde(rename = "UnknownError")]
  UnknownError,
  #[serde(rename = "SchemefulSameSiteStrict")]
  SchemefulSameSiteStrict,
  #[serde(rename = "SchemefulSameSiteLax")]
  SchemefulSameSiteLax,
  #[serde(rename = "SchemefulSameSiteUnspecifiedTreatedAsLax")]
  SchemefulSameSiteUnspecifiedTreatedAsLax,
  #[serde(rename = "NameValuePairExceedsMaxSize")]
  NameValuePairExceedsMaxSize,
  #[serde(rename = "PortMismatch")]
  PortMismatch,
  #[serde(rename = "SchemeMismatch")]
  SchemeMismatch,
  #[serde(rename = "AnonymousContext")]
  AnonymousContext,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CookieExemptionReason {
  #[serde(rename = "None")]
  None,
  #[serde(rename = "UserSetting")]
  UserSetting,
  #[serde(rename = "EnterprisePolicy")]
  EnterprisePolicy,
  #[serde(rename = "StorageAccess")]
  StorageAccess,
  #[serde(rename = "TopLevelStorageAccess")]
  TopLevelStorageAccess,
  #[serde(rename = "Scheme")]
  Scheme,
  #[serde(rename = "SameSiteNoneCookiesInSandbox")]
  SameSiteNoneCookiesInSandbox,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssociatedCookie {
  pub cookie: Cookie,
  #[serde(default)]
  pub blocked_reasons: Vec<CookieBlockedReason>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exemption_reason: Option<CookieExemptionReason>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectTiming {
  #[serde(default)]
  pub request_time: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceBoundSessionKey {
  #[serde(default)]
  pub site: String,
  #[serde(default)]
  pub id: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Usage {
  #[serde(rename = "NotInScope")]
  NotInScope,
  #[serde(rename = "InScopeRefreshNotYetNeeded")]
  InScopeRefreshNotYetNeeded,
  #[serde(rename = "InScopeRefreshNotAllowed")]
  InScopeRefreshNotAllowed,
  #[serde(rename = "ProactiveRefreshNotPossible")]
  ProactiveRefreshNotPossible,
  #[serde(rename = "ProactiveRefreshAttempted")]
  ProactiveRefreshAttempted,
  #[serde(rename = "Deferred")]
  Deferred,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceBoundSessionWithUsage {
  pub session_key: DeviceBoundSessionKey,
  #[serde(default)]
  pub usage: Usage,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum IPAddressSpace {
  #[serde(rename = "Loopback")]
  Loopback,
  #[serde(rename = "Local")]
  Local,
  #[serde(rename = "Public")]
  Public,
  #[serde(rename = "Unknown")]
  Unknown,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unlisted,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LocalNetworkAccessRequestPolicy {
  #[serde(rename = "Allow")]
  Allow,
  #[serde(rename = "BlockFromInsecureToMorePrivate")]
  BlockFromInsecureToMorePrivate,
  #[serde(rename = "WarnFromInsecureToMorePrivate")]
  WarnFromInsecureToMorePrivate,
  #[serde(rename = "PermissionBlock")]
  PermissionBlock,
  #[serde(rename = "PermissionWarn")]
  PermissionWarn,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientSecurityState {
  #[serde(default)]
  pub initiator_is_secure_context: bool,
  #[serde(rename = "initiatorIPAddressSpace", default)]
  pub initiator_ip_address_space: IPAddressSpace,
  #[serde(default)]
  pub local_network_access_request_policy: LocalNetworkAccessRequestPolicy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestWillBeSentExtraInfoEvent {
  pub request_id: String,
  #[serde(default)]
  pub associated_cookies: Vec<AssociatedCookie>,
  #[serde(default)]
  pub headers: std::collections::BTreeMap<String, String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub connect_timing: Option<ConnectTiming>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub device_bound_session_usages: Option<Vec<DeviceBoundSessionWithUsage>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub client_security_state: Option<ClientSecurityState>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub site_has_cookie_in_other_partition: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub applied_network_conditions_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetCookieBlockedReason {
  #[serde(rename = "SecureOnly")]
  SecureOnly,
  #[serde(rename = "SameSiteStrict")]
  SameSiteStrict,
  #[serde(rename = "SameSiteLax")]
  SameSiteLax,
  #[serde(rename = "SameSiteUnspecifiedTreatedAsLax")]
  SameSiteUnspecifiedTreatedAsLax,
  #[serde(rename = "SameSiteNoneInsecure")]
  SameSiteNoneInsecure,
  #[serde(rename = "UserPreferences")]
  UserPreferences,
  #[serde(rename = "ThirdPartyPhaseout")]
  ThirdPartyPhaseout,
  #[serde(rename = "SyntaxError")]
  SyntaxError,
  #[serde(rename = "SchemeNotSupported")]
  SchemeNotSupported,
  #[serde(rename = "OverwriteSecure")]
  OverwriteSecure,
  #[serde(rename = "InvalidDomain")]
  InvalidDomain,
  #[serde(rename = "InvalidPrefix")]
  InvalidPrefix,
  #[serde(rename = "UnknownError")]
  UnknownError,
  #[serde(rename = "SchemefulSameSiteStrict")]
  SchemefulSameSiteStrict,
  #[serde(rename = "SchemefulSameSiteLax")]
  SchemefulSameSiteLax,
  #[serde(rename = "SchemefulSameSiteUnspecifiedTreatedAsLax")]
  SchemefulSameSiteUnspecifiedTreatedAsLax,
  #[serde(rename = "NameValuePairExceedsMaxSize")]
  NameValuePairExceedsMaxSize,
  #[serde(rename = "DisallowedCharacter")]
  DisallowedCharacter,
  #[serde(rename = "NoCookieContent")]
  NoCookieContent,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedSetCookieWithReason {
  #[serde(default)]
  pub blocked_reasons: Vec<SetCookieBlockedReason>,
  #[serde(default)]
  pub cookie_line: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cookie: Option<Cookie>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExemptedSetCookieWithReason {
  #[serde(default)]
  pub exemption_reason: CookieExemptionReason,
  #[serde(default)]
  pub cookie_line: String,
  pub cookie: Cookie,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseReceivedExtraInfoEvent {
  pub request_id: String,
  #[serde(default)]
  pub blocked_cookies: Vec<BlockedSetCookieWithReason>,
  #[serde(default)]
  pub headers: std::collections::BTreeMap<String, String>,
  #[serde(rename = "resourceIPAddressSpace", default)]
  pub resource_ip_address_space: IPAddressSpace,
  #[serde(default)]
  pub status_code: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub headers_text: Option<String>,
  #[serde(
    default,
    deserialize_with = "crate::partition_key",
    skip_serializing_if = "Option::is_none"
  )]
  pub cookie_partition_key: Option<CookiePartitionKey>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cookie_partition_key_opaque: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub exempted_cookies: Option<Vec<ExemptedSetCookieWithReason>>,
}
