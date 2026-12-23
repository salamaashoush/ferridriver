//! The `Playwright` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[expect(clippy::struct_field_names, reason = "these are the names of the protocol")]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageProxyCreatedEvent {
  pub browser_context_id: String,
  pub page_proxy_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub opener_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageProxyDestroyedEvent {
  pub page_proxy_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvisionalLoadFailedEvent {
  pub page_proxy_id: String,
  pub loader_id: String,
  pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadCreatedEvent {
  pub page_proxy_id: String,
  pub frame_id: String,
  pub uuid: String,
  pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadFilenameSuggestedEvent {
  pub uuid: String,
  pub suggested_filename: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadFinishedEvent {
  pub uuid: String,
  pub error: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "Playwright.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetInfoResponse {
  pub os: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetInfo {}

impl Command for GetInfo {
  const METHOD: &'static str = "Playwright.getInfo";
  type Response = GetInfoResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Close {}

impl Command for Close {
  const METHOD: &'static str = "Playwright.close";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateContextResponse {
  pub browser_context_id: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateContext<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub proxy_server: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub proxy_bypass_list: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub enable_storage_partitioning: Option<bool>,
}

impl Command for CreateContext<'_> {
  const METHOD: &'static str = "Playwright.createContext";
  type Response = CreateContextResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteContext<'a> {
  pub browser_context_id: &'a str,
}

impl Command for DeleteContext<'_> {
  const METHOD: &'static str = "Playwright.deleteContext";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePageResponse {
  pub page_proxy_id: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePage<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub background: Option<bool>,
}

impl Command for CreatePage<'_> {
  const METHOD: &'static str = "Playwright.createPage";
  type Response = CreatePageResponse;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigateResponse {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub loader_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Navigate<'a> {
  pub url: &'a str,
  pub page_proxy_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub referrer: Option<&'a str>,
}

impl Command for Navigate<'_> {
  const METHOD: &'static str = "Playwright.navigate";
  type Response = NavigateResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantFileReadAccess<'a> {
  pub page_proxy_id: &'a str,
  pub paths: &'a [String],
}

impl Command for GrantFileReadAccess<'_> {
  const METHOD: &'static str = "Playwright.grantFileReadAccess";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakePageScreenshotResponse {
  #[serde(rename = "dataURL")]
  pub data_url: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TakePageScreenshot<'a> {
  pub page_proxy_id: &'a str,
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub omit_device_scale_factor: Option<bool>,
}

impl Command for TakePageScreenshot<'_> {
  const METHOD: &'static str = "Playwright.takePageScreenshot";
  type Response = TakePageScreenshotResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetIgnoreCertificateErrors<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub ignore: bool,
}

impl Command for SetIgnoreCertificateErrors<'_> {
  const METHOD: &'static str = "Playwright.setIgnoreCertificateErrors";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosePage<'a> {
  pub page_proxy_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub run_before_unload: Option<bool>,
}

impl Command for ClosePage<'_> {
  const METHOD: &'static str = "Playwright.closePage";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CookieSameSitePolicy {
  #[serde(rename = "None")]
  None,
  #[serde(rename = "Lax")]
  Lax,
  #[serde(rename = "Strict")]
  Strict,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
  pub name: String,
  pub value: String,
  pub domain: String,
  pub path: String,
  pub expires: f64,
  pub http_only: bool,
  pub secure: bool,
  pub session: bool,
  pub same_site: CookieSameSitePolicy,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub partition_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetAllCookiesResponse {
  pub cookies: Vec<Cookie>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetAllCookies<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for GetAllCookies<'_> {
  const METHOD: &'static str = "Playwright.getAllCookies";
  type Response = GetAllCookiesResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCookieParam {
  pub name: String,
  pub value: String,
  pub domain: String,
  pub path: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub expires: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub http_only: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub secure: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub session: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub same_site: Option<CookieSameSitePolicy>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub partition_key: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCookies<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub cookies: &'a [SetCookieParam],
}

impl Command for SetCookies<'_> {
  const METHOD: &'static str = "Playwright.setCookies";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteAllCookies<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for DeleteAllCookies<'_> {
  const METHOD: &'static str = "Playwright.deleteAllCookies";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Geolocation {
  pub timestamp: f64,
  pub latitude: f64,
  pub longitude: f64,
  pub accuracy: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetGeolocationOverride<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub geolocation: Option<Geolocation>,
}

impl Command for SetGeolocationOverride<'_> {
  const METHOD: &'static str = "Playwright.setGeolocationOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetLanguages<'a> {
  pub languages: &'a [String],
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for SetLanguages<'_> {
  const METHOD: &'static str = "Playwright.setLanguages";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Behavior {
  #[serde(rename = "allow")]
  Allow,
  #[serde(rename = "deny")]
  Deny,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDownloadBehavior<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub behavior: Option<Behavior>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub download_path: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for SetDownloadBehavior<'_> {
  const METHOD: &'static str = "Playwright.setDownloadBehavior";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelDownload<'a> {
  pub uuid: &'a str,
}

impl Command for CancelDownload<'_> {
  const METHOD: &'static str = "Playwright.cancelDownload";
  type Response = EmptyResponse;
}
