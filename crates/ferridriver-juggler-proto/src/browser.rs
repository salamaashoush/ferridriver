//! The `Browser` domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetInfoType {
  #[serde(rename = "page")]
  Page,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetInfo {
  pub r#type: TargetInfoType,
  pub target_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub opener_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedToTargetEvent {
  pub session_id: String,
  pub target_info: TargetInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedFromTargetEvent {
  pub session_id: String,
  pub target_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadCreatedEvent {
  pub uuid: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<String>,
  pub page_target_id: String,
  pub frame_id: String,
  pub url: String,
  pub suggested_file_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadFinishedEvent {
  pub uuid: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub canceled: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPreference {
  pub name: String,
  pub value: Value,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable<'a> {
  pub attach_to_default_context: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_prefs: Option<&'a [UserPreference]>,
}

impl Command for Enable<'_> {
  const METHOD: &'static str = "Browser.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBrowserContextResponse {
  pub browser_context_id: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBrowserContext {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub remove_on_detach: Option<bool>,
}

impl Command for CreateBrowserContext {
  const METHOD: &'static str = "Browser.createBrowserContext";
  type Response = CreateBrowserContextResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveBrowserContext<'a> {
  pub browser_context_id: &'a str,
}

impl Command for RemoveBrowserContext<'_> {
  const METHOD: &'static str = "Browser.removeBrowserContext";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewPageResponse {
  pub target_id: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewPage<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub background: Option<bool>,
}

impl Command for NewPage<'_> {
  const METHOD: &'static str = "Browser.newPage";
  type Response = NewPageResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Close {}

impl Command for Close {
  const METHOD: &'static str = "Browser.close";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetInfoResponse {
  pub user_agent: String,
  pub version: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetInfo {}

impl Command for GetInfo {
  const METHOD: &'static str = "Browser.getInfo";
  type Response = GetInfoResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetExtraHTTPHeaders<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub headers: &'a [crate::network::HTTPHeader],
}

impl Command for SetExtraHTTPHeaders<'_> {
  const METHOD: &'static str = "Browser.setExtraHTTPHeaders";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearCache {}

impl Command for ClearCache {
  const METHOD: &'static str = "Browser.clearCache";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetBrowserProxyType {
  #[serde(rename = "http")]
  Http,
  #[serde(rename = "https")]
  Https,
  #[serde(rename = "socks")]
  Socks,
  #[serde(rename = "socks4")]
  Socks4,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetBrowserProxy<'a> {
  pub r#type: SetBrowserProxyType,
  pub bypass: &'a [String],
  pub host: &'a str,
  pub port: u32,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub username: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub password: Option<&'a str>,
}

impl Command for SetBrowserProxy<'_> {
  const METHOD: &'static str = "Browser.setBrowserProxy";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetContextProxy<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub r#type: SetBrowserProxyType,
  pub bypass: &'a [String],
  pub host: &'a str,
  pub port: u32,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub username: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub password: Option<&'a str>,
}

impl Command for SetContextProxy<'_> {
  const METHOD: &'static str = "Browser.setContextProxy";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetHTTPCredentials<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub credentials: Option<&'a [crate::network::HTTPCredentials]>,
}

impl Command for SetHTTPCredentials<'_> {
  const METHOD: &'static str = "Browser.setHTTPCredentials";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetRequestInterception<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub enabled: bool,
}

impl Command for SetRequestInterception<'_> {
  const METHOD: &'static str = "Browser.setRequestInterception";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCacheDisabled<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub cache_disabled: bool,
}

impl Command for SetCacheDisabled<'_> {
  const METHOD: &'static str = "Browser.setCacheDisabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Geolocation {
  pub latitude: f64,
  pub longitude: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub accuracy: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetGeolocationOverride<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub geolocation: Option<Geolocation>,
}

impl Command for SetGeolocationOverride<'_> {
  const METHOD: &'static str = "Browser.setGeolocationOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetUserAgentOverride<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub user_agent: Option<&'a str>,
}

impl Command for SetUserAgentOverride<'_> {
  const METHOD: &'static str = "Browser.setUserAgentOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPlatformOverride<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub platform: Option<&'a str>,
}

impl Command for SetPlatformOverride<'_> {
  const METHOD: &'static str = "Browser.setPlatformOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetBypassCSP<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  #[serde(rename = "bypassCSP")]
  pub bypass_csp: Option<bool>,
}

impl Command for SetBypassCSP<'_> {
  const METHOD: &'static str = "Browser.setBypassCSP";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetIgnoreHTTPSErrors<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  #[serde(rename = "ignoreHTTPSErrors")]
  pub ignore_https_errors: Option<bool>,
}

impl Command for SetIgnoreHTTPSErrors<'_> {
  const METHOD: &'static str = "Browser.setIgnoreHTTPSErrors";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetJavaScriptDisabled<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub java_script_disabled: bool,
}

impl Command for SetJavaScriptDisabled<'_> {
  const METHOD: &'static str = "Browser.setJavaScriptDisabled";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetLocaleOverride<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub locale: Option<&'a str>,
}

impl Command for SetLocaleOverride<'_> {
  const METHOD: &'static str = "Browser.setLocaleOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTimezoneOverride<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub timezone_id: Option<&'a str>,
}

impl Command for SetTimezoneOverride<'_> {
  const METHOD: &'static str = "Browser.setTimezoneOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadOptionsBehavior {
  #[serde(rename = "saveToDisk")]
  SaveToDisk,
  #[serde(rename = "cancel")]
  Cancel,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadOptions {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub behavior: Option<DownloadOptionsBehavior>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub downloads_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDownloadOptions<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub download_options: Option<DownloadOptions>,
}

impl Command for SetDownloadOptions<'_> {
  const METHOD: &'static str = "Browser.setDownloadOptions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTouchOverride<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub has_touch: Option<bool>,
}

impl Command for SetTouchOverride<'_> {
  const METHOD: &'static str = "Browser.setTouchOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DefaultViewport {
  #[serde(rename = "maximized")]
  Maximized,
  #[serde(untagged)]
  Of(crate::page::Viewport),
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDefaultViewport<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub viewport: Option<DefaultViewport>,
}

impl Command for SetDefaultViewport<'_> {
  const METHOD: &'static str = "Browser.setDefaultViewport";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetInitScripts<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub scripts: &'a [crate::page::InitScript],
}

impl Command for SetInitScripts<'_> {
  const METHOD: &'static str = "Browser.setInitScripts";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddBinding<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub world_name: Option<&'a str>,
  pub name: &'a str,
  pub script: &'a str,
}

impl Command for AddBinding<'_> {
  const METHOD: &'static str = "Browser.addBinding";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantPermissions<'a> {
  pub origin: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub permissions: &'a [String],
}

impl Command for GrantPermissions<'_> {
  const METHOD: &'static str = "Browser.grantPermissions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetPermissions<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for ResetPermissions<'_> {
  const METHOD: &'static str = "Browser.resetPermissions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CookieOptionsSameSite {
  #[serde(rename = "Strict")]
  Strict,
  #[serde(rename = "Lax")]
  Lax,
  #[serde(rename = "None")]
  None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookieOptions {
  pub name: String,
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
  pub same_site: Option<CookieOptionsSameSite>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub expires: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCookies<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub cookies: &'a [CookieOptions],
}

impl Command for SetCookies<'_> {
  const METHOD: &'static str = "Browser.setCookies";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearCookies<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for ClearCookies<'_> {
  const METHOD: &'static str = "Browser.clearCookies";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
  pub name: String,
  pub domain: String,
  pub path: String,
  pub value: String,
  pub expires: f64,
  pub size: u32,
  pub http_only: bool,
  pub secure: bool,
  pub session: bool,
  pub same_site: CookieOptionsSameSite,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCookiesResponse {
  pub cookies: Vec<Cookie>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCookies<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for GetCookies<'_> {
  const METHOD: &'static str = "Browser.getCookies";
  type Response = GetCookiesResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Override {
  #[serde(rename = "online")]
  Online,
  #[serde(rename = "offline")]
  Offline,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetOnlineOverride<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub r#override: Option<Override>,
}

impl Command for SetOnlineOverride<'_> {
  const METHOD: &'static str = "Browser.setOnlineOverride";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorScheme {
  #[serde(rename = "dark")]
  Dark,
  #[serde(rename = "light")]
  Light,
  #[serde(rename = "no-preference")]
  NoPreference,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetColorScheme<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub color_scheme: Option<ColorScheme>,
}

impl Command for SetColorScheme<'_> {
  const METHOD: &'static str = "Browser.setColorScheme";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReducedMotion {
  #[serde(rename = "reduce")]
  Reduce,
  #[serde(rename = "no-preference")]
  NoPreference,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetReducedMotion<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub reduced_motion: Option<ReducedMotion>,
}

impl Command for SetReducedMotion<'_> {
  const METHOD: &'static str = "Browser.setReducedMotion";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ForcedColors {
  #[serde(rename = "active")]
  Active,
  #[serde(rename = "none")]
  None,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetForcedColors<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub forced_colors: Option<ForcedColors>,
}

impl Command for SetForcedColors<'_> {
  const METHOD: &'static str = "Browser.setForcedColors";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Contrast {
  #[serde(rename = "less")]
  Less,
  #[serde(rename = "more")]
  More,
  #[serde(rename = "custom")]
  Custom,
  #[serde(rename = "no-preference")]
  NoPreference,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetContrast<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  pub contrast: Option<Contrast>,
}

impl Command for SetContrast<'_> {
  const METHOD: &'static str = "Browser.setContrast";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
  pub width: f64,
  pub height: f64,
  pub quality: u32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetScreencastOptions<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub options: Option<Options>,
}

impl Command for SetScreencastOptions<'_> {
  const METHOD: &'static str = "Browser.setScreencastOptions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelDownload<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub uuid: Option<&'a str>,
}

impl Command for CancelDownload<'_> {
  const METHOD: &'static str = "Browser.cancelDownload";
  type Response = EmptyResponse;
}
