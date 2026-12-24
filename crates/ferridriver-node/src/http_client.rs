//! NAPI bindings for the HTTP client (backs the Playwright-style
//! `request` API and the WHATWG `fetch` global).

use crate::error::IntoNapi;
use napi::Result;
use napi::bindgen_prelude::{
  Buffer, FromNapiValue, Function, JsObjectValue as _, JsValue as _, Object, PromiseRaw, TypeName, Uint8Array, Unknown,
  ValidateNapiValue,
};
use napi_derive::napi;
use rustc_hash::FxHashMap;

/// Playwright 1.65 `params` union (`string | URLSearchParams | Record<string, string | number | boolean>`)
/// lowered at the NAPI boundary.
#[derive(Debug, Clone)]
pub enum JsParamsInput {
  Query(String),
  UrlSearchParams(String),
  Record(FxHashMap<String, serde_json::Value>),
}

impl TypeName for JsParamsInput {
  fn type_name() -> &'static str {
    "Record<string, string | number | boolean> | URLSearchParams | string"
  }

  fn value_type() -> napi::ValueType {
    napi::ValueType::Unknown
  }
}

impl ValidateNapiValue for JsParamsInput {}

#[expect(unsafe_code, reason = "napi-rs declares FromNapiValue::from_napi_value unsafe")]
impl FromNapiValue for JsParamsInput {
  unsafe fn from_napi_value(env: napi::sys::napi_env, napi_val: napi::sys::napi_value) -> napi::Result<Self> {
    let mut kind = 0;
    // SAFETY: `env` and `napi_val` are live handles passed by napi-rs;
    // `kind` is a writable out-parameter.
    let status = unsafe { napi::sys::napi_typeof(env, napi_val, &raw mut kind) };
    napi::check_status!(status)?;
    if kind == napi::sys::ValueType::napi_string {
      // SAFETY: `napi_val` was just verified to be a JS string in `env`.
      let query = unsafe { String::from_napi_value(env, napi_val)? };
      return Ok(Self::Query(query));
    }
    if kind != napi::sys::ValueType::napi_object {
      return Err(napi::Error::new(
        napi::Status::InvalidArg,
        "params must be a string, URLSearchParams, or plain object".to_owned(),
      ));
    }

    let env_wrap = napi::Env::from_raw(env);
    let global = env_wrap.get_global()?;
    let ctor: Unknown<'_> = global.get_named_property("URLSearchParams")?;
    let mut ctor_kind = 0;
    // SAFETY: `ctor.raw()` is a live handle in `env`'s scope; `ctor_kind` is a
    // writable out-parameter.
    let status = unsafe { napi::sys::napi_typeof(env, ctor.raw(), &raw mut ctor_kind) };
    napi::check_status!(status)?;
    if ctor_kind == napi::sys::ValueType::napi_function {
      let mut is_usp = false;
      // SAFETY: `napi_val` and `ctor.raw()` are live handles in `env`'s scope;
      // `is_usp` is a writable out-parameter.
      let status = unsafe { napi::sys::napi_instanceof(env, napi_val, ctor.raw(), &raw mut is_usp) };
      napi::check_status!(status)?;
      if is_usp {
        // SAFETY: `env` and `napi_val` are live handles passed by napi-rs.
        let obj = unsafe { Object::from_napi_value(env, napi_val)? };
        let to_string: Function<'_, (), String> = obj.get_named_property("toString")?;
        let query = to_string.apply(obj, ())?;
        return Ok(Self::UrlSearchParams(query));
      }
    }

    // SAFETY: `napi_val` is a live JS object in `env`.
    let map = unsafe { FxHashMap::<String, serde_json::Value>::from_napi_value(env, napi_val)? };
    Ok(Self::Record(map))
  }
}

/// Request `data` input distinguishing binary `Buffer`/`Uint8Array` from
/// strings and structured JSON values so raw byte payloads are never
/// JSON-encoded under `application/json*` headers.
#[derive(Debug, Clone)]
pub enum JsFetchData {
  Binary(Vec<u8>),
  Json(serde_json::Value),
}

impl TypeName for JsFetchData {
  fn type_name() -> &'static str {
    "string | Buffer | any"
  }

  fn value_type() -> napi::ValueType {
    napi::ValueType::Unknown
  }
}

impl ValidateNapiValue for JsFetchData {}

#[expect(unsafe_code, reason = "napi-rs declares FromNapiValue::from_napi_value unsafe")]
impl FromNapiValue for JsFetchData {
  unsafe fn from_napi_value(env: napi::sys::napi_env, napi_val: napi::sys::napi_value) -> napi::Result<Self> {
    let mut is_buffer = false;
    // SAFETY: `env` and `napi_val` are live handles passed by napi-rs;
    // `is_buffer` is a writable out-parameter.
    let status = unsafe { napi::sys::napi_is_buffer(env, napi_val, &raw mut is_buffer) };
    napi::check_status!(status)?;
    if is_buffer {
      // SAFETY: `napi_val` was just verified to be a Node Buffer.
      let buf = unsafe { Buffer::from_napi_value(env, napi_val)? };
      return Ok(Self::Binary(buf.to_vec()));
    }
    let mut is_typed_array = false;
    // SAFETY: `env` and `napi_val` are live handles passed by napi-rs;
    // `is_typed_array` is a writable out-parameter.
    let status = unsafe { napi::sys::napi_is_typedarray(env, napi_val, &raw mut is_typed_array) };
    napi::check_status!(status)?;
    if is_typed_array {
      // SAFETY: `napi_val` is a typed array; `Uint8Array::from_napi_value` validates element type.
      if let Ok(arr) = unsafe { Uint8Array::from_napi_value(env, napi_val) } {
        return Ok(Self::Binary(arr.to_vec()));
      }
    }
    // SAFETY: `env` and `napi_val` are live handles passed by napi-rs.
    let val = unsafe { serde_json::Value::from_napi_value(env, napi_val)? };
    Ok(Self::Json(val))
  }
}

/// Playwright's `request.newContext(options?)` bag.
#[napi(object, js_name = "NewContextOptions")]
#[derive(Debug, Clone, Default)]
pub struct HttpClientOptions {
  /// Base URL prepended to relative paths.
  // napi camelCases these to `baseUrl` / `extraHttpHeaders` /
  // `ignoreHttpsErrors`; Playwright keeps the acronyms upper-case, and a
  // mis-spelled key binds to nothing and is silently ignored.
  #[napi(js_name = "baseURL")]
  pub base_url: Option<String>,
  /// Headers every request sends.
  #[napi(js_name = "extraHTTPHeaders")]
  pub extra_http_headers: Option<crate::types::HashMap<String, String>>,
  /// Default timeout in milliseconds.
  pub timeout: Option<f64>,
  /// Ignore HTTPS certificate errors.
  #[napi(js_name = "ignoreHTTPSErrors")]
  pub ignore_https_errors: Option<bool>,
  /// What answers a Basic challenge: one set of credentials or a list.
  #[napi(
    ts_type = "{ username: string; password: string; origin?: string; send?: 'always' | 'unauthorized' } | Array<{ username: string; password: string; origin?: string; send?: 'always' | 'unauthorized' }>"
  )]
  pub http_credentials: Option<crate::context::NapiHttpCredentialsInput>,
  /// `user-agent` every request sends unless it names its own.
  pub user_agent: Option<String>,
  /// Throw on a 4xx or 5xx answer unless the request says otherwise.
  pub fail_on_status_code: Option<bool>,
  /// Redirects a request follows unless it says otherwise.
  pub max_redirects: Option<u32>,
  /// A `storageState` file path or object: its cookies seed the context.
  #[napi(ts_type = "string | { cookies?: any[]; origins?: any[] }")]
  pub storage_state: Option<serde_json::Value>,
  /// An HTTP(S) or SOCKS proxy every request goes through, credentials
  /// included.
  pub proxy: Option<crate::context::NapiProxyConfig>,
  /// Per-origin client TLS certificates for mutual TLS.
  #[napi(
    ts_type = "Array<{ origin: string; certPath?: string; cert?: Buffer | string; keyPath?: string; key?: Buffer | string; pfxPath?: string; pfx?: Buffer | string; passphrase?: string }>"
  )]
  pub client_certificates: Option<serde_json::Value>,
  /// Extra PEM root CA certificates (inline PEM text or file paths) to trust.
  pub ca_certs: Option<Vec<String>>,
}

/// Per-request options. Mirrors Playwright's `APIRequestContext`
/// option bag (`packages/playwright-core/types/types.d.ts`): `headers`
/// a plain object, `form` a plain object with string/number/boolean values,
/// `params` a query string, `URLSearchParams`, or scalar record, `timeout`
/// in milliseconds.
#[napi(object, object_to_js = false)]
#[derive(Debug, Clone, Default)]
pub struct FetchOptions {
  /// HTTP method override (`fetch` only; the verb helpers set it).
  pub method: Option<String>,
  /// Extra headers for this request.
  pub headers: Option<crate::types::HashMap<String, String>>,
  /// Request body: a `Buffer` is sent raw, a string is sent raw (or JSON-encoded
  /// when `Content-Type` is `application/json*` and the string is not valid JSON),
  /// and any other serializable value is sent as JSON.
  #[napi(ts_type = "string | Buffer | any")]
  pub data: Option<JsFetchData>,
  /// URL-encoded form data.
  #[napi(ts_type = "Record<string, string | number | boolean>")]
  pub form: Option<FxHashMap<String, serde_json::Value>>,
  /// Query string parameters.
  #[napi(ts_type = "Record<string, string | number | boolean> | URLSearchParams | string")]
  pub params: Option<JsParamsInput>,
  /// Timeout in milliseconds.
  pub timeout: Option<f64>,
  /// Fail with error on 4xx/5xx.
  pub fail_on_status_code: Option<bool>,
  /// Max redirects.
  pub max_redirects: Option<i32>,
  #[napi(ts_type = "'follow' | 'manual' | 'error'")]
  pub redirect: Option<String>,
  /// Retry on a connection reset up to this many times.
  pub max_retries: Option<i32>,
  /// Per-request override of the client-level TLS posture.
  #[napi(js_name = "ignoreHTTPSErrors")]
  pub ignore_https_errors: Option<bool>,
  /// `multipart/form-data` body. A value is a scalar text field, or
  /// `{ name, mimeType, buffer }` for a file part.
  #[napi(
    ts_type = "Record<string, string | number | boolean | { name: string, mimeType?: string, buffer: Buffer | string }>"
  )]
  pub multipart: Option<FxHashMap<String, serde_json::Value>>,
}

/// Lower a Playwright `params` / `form` map through the ONE core
/// implementation, so this binding and the `QuickJS` one cannot disagree
/// about what a scalar bag means.
fn scalar_map_to_pairs(field: &str, map: FxHashMap<String, serde_json::Value>) -> Result<Vec<(String, String)>> {
  ferridriver::http_client::RequestOptions::scalar_map_to_pairs(field, map).map_err(napi::Error::from_reason)
}

fn lower_params(params: JsParamsInput) -> Result<Vec<(String, String)>> {
  match params {
    JsParamsInput::Query(query) | JsParamsInput::UrlSearchParams(query) => {
      Ok(ferridriver::http_client::RequestOptions::parse_params_string(&query))
    },
    JsParamsInput::Record(map) => scalar_map_to_pairs("params", map),
  }
}

impl FetchOptions {
  fn into_core(self) -> Result<ferridriver::http_client::RequestOptions> {
    let split = match self.data {
      Some(JsFetchData::Binary(bytes)) => ferridriver::http_client::SplitData {
        data: Some(bytes),
        ..Default::default()
      },
      Some(JsFetchData::Json(val)) => ferridriver::http_client::RequestOptions::split_data(Some(val), None),
      None => ferridriver::http_client::SplitData::default(),
    };
    Ok(ferridriver::http_client::RequestOptions {
      method: self.method.map(|m| m.to_ascii_uppercase()),
      headers: self.headers.map(|h| h.into_iter().collect()),
      json_data: split.json_data,
      data: split.data,
      text_data: split.text_data,
      form: self.form.map(|f| scalar_map_to_pairs("form", f)).transpose()?,
      params: self.params.map(lower_params).transpose()?,
      timeout: self
        .timeout
        .map(|t| std::time::Duration::from_millis(crate::types::f64_to_u64(t))),
      fail_on_status_code: self.fail_on_status_code,
      max_redirects: self.max_redirects.map(i32::cast_unsigned),
      redirect: self
        .redirect
        .as_deref()
        .map(ferridriver::http_client::RequestOptions::parse_redirect)
        .transpose()
        .map_err(napi::Error::from_reason)?
        .unwrap_or_default(),
      max_retries: self.max_retries.map(i32::cast_unsigned),
      ignore_https_errors: self.ignore_https_errors,
      multipart: self
        .multipart
        .map(|m| ferridriver::http_client::MultipartField::from_json_map(m).map_err(napi::Error::from_reason))
        .transpose()?,
      // The Node binding is the trusted Playwright-in-Rust surface, not
      // the script sandbox — no network guard is imposed here.
      net_guard: None,
      ..Default::default()
    })
  }
}

/// API response from an HTTP request.
#[napi(js_name = "APIResponse")]
pub struct HttpResponse {
  pub(crate) inner: ferridriver::http_client::HttpResponse,
}

/// What Playwright's `APIResponse` hands back as a promise and this
/// response already holds: its body is buffered when it is made. Resolved
/// or rejected synchronously on the JS thread without spawning a Tokio task.
fn settled<T>(env: &napi::Env, value: Result<T>) -> Result<PromiseRaw<'_, T>>
where
  T: napi::bindgen_prelude::ToNapiValue,
{
  match value {
    Ok(v) => PromiseRaw::resolve(env, v),
    Err(err) => PromiseRaw::reject(env, err),
  }
}

#[napi]
#[expect(
  clippy::needless_pass_by_value,
  reason = "napi-derive takes JS strings, functions and option bags only by value"
)]
impl HttpResponse {
  #[napi]
  pub fn redirected(&self) -> bool {
    self.inner.redirected()
  }

  #[napi]
  pub fn unfollowed_redirect(&self) -> bool {
    self.inner.unfollowed_redirect()
  }

  /// Playwright: `apiResponse.status(): number`.
  #[napi]
  pub fn status(&self) -> i32 {
    i32::from(self.inner.status())
  }

  /// Playwright: `apiResponse.statusText(): string` (e.g. "OK").
  #[napi]
  pub fn status_text(&self) -> String {
    self.inner.status_text().to_string()
  }

  /// Playwright: `apiResponse.url(): string`, the URL after redirects.
  #[napi]
  pub fn url(&self) -> String {
    self.inner.url().to_string()
  }

  /// Whether the response status is 200-299.
  #[napi]
  pub fn ok(&self) -> bool {
    self.inner.ok()
  }

  /// Playwright: `apiResponse.timing(): ResourceTiming`. Milliseconds
  /// from `startTime`; `-1` for a phase that did not happen.
  #[napi]
  pub fn timing(&self) -> crate::network::RequestTiming {
    self.inner.timing().into()
  }

  /// Playwright: `apiResponse.securityDetails(): Promise<SecurityDetails | null>`.
  /// The server certificate's subject, issuer and validity; `null` for
  /// a response that did not arrive over TLS.
  #[napi(ts_return_type = "Promise<SecurityDetails | null>")]
  pub fn security_details<'env>(
    &self,
    env: &'env napi::Env,
  ) -> Result<PromiseRaw<'env, Option<crate::network::SecurityDetails>>> {
    settled(env, Ok(self.inner.security_details().map(Into::into)))
  }

  /// Playwright: `apiResponse.serverAddr(): Promise<RemoteAddr | null>`.
  /// Resolved peer address, or `null` when the transport didn't surface
  /// one.
  #[napi(ts_return_type = "Promise<{ ipAddress: string, port: number } | null>")]
  pub fn server_addr<'env>(
    &self,
    env: &'env napi::Env,
  ) -> Result<PromiseRaw<'env, Option<crate::network::RemoteAddr>>> {
    let addr = self.inner.server_addr().map(|a| crate::network::RemoteAddr {
      ip_address: a.ip_address.clone(),
      port: u32::from(a.port),
    });
    settled(env, Ok(addr))
  }

  /// Playwright: `apiResponse.headers(): { [key: string]: string }` —
  /// lowercased names, duplicates combined.
  #[napi(ts_return_type = "Record<string, string>")]
  pub fn headers(&self) -> crate::types::HashMap<String, String> {
    self.inner.headers_object().into_iter().collect()
  }

  /// Playwright: `apiResponse.headersArray(): HeadersArray` — every
  /// header verbatim, duplicates and original casing preserved.
  #[napi(ts_return_type = "Array<{ name: string, value: string }>")]
  pub fn headers_array(&self) -> Vec<crate::network::HeaderEntry> {
    self
      .inner
      .headers()
      .iter()
      .map(|(name, value)| crate::network::HeaderEntry {
        name: name.clone(),
        value: value.clone(),
      })
      .collect()
  }

  /// Combined value of a single header, or `null` when absent.
  #[napi]
  pub fn header(&self, name: String) -> Option<String> {
    self.inner.header(&name)
  }

  /// Playwright: `apiResponse.text(): Promise<string>`.
  #[napi]
  pub fn text<'env>(&self, env: &'env napi::Env) -> Result<PromiseRaw<'env, String>> {
    settled(env, self.inner.text().into_napi())
  }

  /// Playwright: `apiResponse.json(): Promise<Serializable>`.
  #[napi(ts_return_type = "Promise<any>")]
  pub fn json<'env>(&self, env: &'env napi::Env) -> Result<PromiseRaw<'env, serde_json::Value>> {
    settled(env, self.inner.json_value().into_napi())
  }

  /// Playwright: `apiResponse.body(): Promise<Buffer>`.
  #[napi]
  pub fn body<'env>(&self, env: &'env napi::Env) -> Result<PromiseRaw<'env, napi::bindgen_prelude::Buffer>> {
    settled(env, self.inner.body().map(|b| b.to_vec().into()).into_napi())
  }

  /// Playwright: `apiResponse.dispose(): Promise<void>` — release the
  /// buffered body. Status, headers and URL stay readable; body
  /// accessors then reject.
  #[napi(ts_return_type = "Promise<void>")]
  pub fn dispose<'env>(&mut self, env: &'env napi::Env) -> Result<PromiseRaw<'env, ()>> {
    self.inner.dispose();
    settled(env, Ok(()))
  }
}

/// Playwright's `APIRequestContext`: the HTTP client behind `request`
/// and `page.request`.
#[napi(js_name = "APIRequestContext")]
pub struct HttpClient {
  inner: ferridriver::http_client::HttpClient,
}

impl HttpClient {
  pub(crate) fn wrap(inner: ferridriver::http_client::HttpClient) -> Self {
    Self { inner }
  }
}

/// Playwright: `request.newContext(options?): Promise<APIRequestContext>`,
/// `request` being the module's `APIRequest`.
///
/// # Errors
///
/// When napi cannot create the promise; an option the client cannot honour
/// rejects it instead.
#[napi(namespace = "request", ts_return_type = "Promise<APIRequestContext>")]
pub fn new_context(env: &napi::Env, options: Option<HttpClientOptions>) -> Result<PromiseRaw<'_, HttpClient>> {
  env.spawn_future(async move { build_context(options) })
}

fn build_context(options: Option<HttpClientOptions>) -> Result<HttpClient> {
  let opts = options.unwrap_or_default();
  let client_certificates = opts
    .client_certificates
    .map(serde_json::from_value::<Vec<ferridriver::options::ClientCertificate>>)
    .transpose()
    .map_err(|e| napi::Error::from_reason(format!("clientCertificates: {e}")))?
    .unwrap_or_default();
  let ca_certs = opts.ca_certs.unwrap_or_default();
  let proxy = opts.proxy.map(|p| ferridriver::options::ProxyConfig {
    server: p.server,
    bypass: p.bypass,
    username: p.username,
    password: p.password,
  });
  let storage = opts
    .storage_state
    .map(|input| {
      let value = crate::context::resolve_storage_state_input(input).map_err(napi::Error::from_reason)?;
      serde_json::from_value::<ferridriver::options::StorageState>(value)
        .map_err(|e| napi::Error::from_reason(format!("storageState: {e}")))
    })
    .transpose()?;
  let core_opts = ferridriver::http_client::HttpClientOptions {
    base_url: opts.base_url,
    extra_http_headers: opts.extra_http_headers.unwrap_or_default().into_iter().collect(),
    timeout: opts
      .timeout
      .map(|t| std::time::Duration::from_millis(crate::types::f64_to_u64(t))),
    ignore_https_errors: opts.ignore_https_errors.unwrap_or(false),
    http_credentials: opts
      .http_credentials
      .and_then(crate::context::http_credentials_list)
      .unwrap_or_default(),
    user_agent: opts.user_agent,
    fail_on_status_code: opts.fail_on_status_code,
    max_redirects: opts.max_redirects,
    proxy,
    client_certificates,
    ca_certs,
    web_bot_auth: None,
  };
  let client = ferridriver::http_client::HttpClient::try_new(core_opts, storage).into_napi()?;
  Ok(HttpClient::wrap(client))
}

impl HttpClient {
  async fn send_verb(&self, method: &str, url: &str, options: Option<FetchOptions>) -> Result<HttpResponse> {
    let mut opts = options.map(FetchOptions::into_core).transpose()?.unwrap_or_default();
    opts.method = Some(method.to_string());
    let resp = self.inner.fetch(url).options(opts).await.into_napi()?;
    Ok(HttpResponse { inner: resp })
  }
}

#[napi]
#[expect(
  clippy::unused_self,
  reason = "Playwright declares these as instance methods, which napi-derive exposes only with a receiver"
)]
impl HttpClient {
  /// Playwright: `apiRequestContext.storageState(options?)`.
  #[napi]
  pub async fn storage_state(&self) -> Result<crate::context::NapiStorageState> {
    let state = self.inner.storage_state().await.into_napi()?;
    crate::context::NapiStorageState::try_from(state)
  }

  /// Send a GET request.
  #[napi]
  pub async fn get(&self, url: String, options: Option<FetchOptions>) -> Result<HttpResponse> {
    self.send_verb("GET", &url, options).await
  }

  /// Send a POST request.
  #[napi]
  pub async fn post(&self, url: String, options: Option<FetchOptions>) -> Result<HttpResponse> {
    self.send_verb("POST", &url, options).await
  }

  /// Send a PUT request.
  #[napi]
  pub async fn put(&self, url: String, options: Option<FetchOptions>) -> Result<HttpResponse> {
    self.send_verb("PUT", &url, options).await
  }

  /// Send a DELETE request.
  #[napi]
  pub async fn delete(&self, url: String, options: Option<FetchOptions>) -> Result<HttpResponse> {
    self.send_verb("DELETE", &url, options).await
  }

  /// Send a PATCH request.
  #[napi]
  pub async fn patch(&self, url: String, options: Option<FetchOptions>) -> Result<HttpResponse> {
    self.send_verb("PATCH", &url, options).await
  }

  /// Send a HEAD request.
  #[napi]
  pub async fn head(&self, url: String, options: Option<FetchOptions>) -> Result<HttpResponse> {
    self.send_verb("HEAD", &url, options).await
  }

  /// Mirrors Playwright `apiRequestContext.fetch(urlOrRequest, options?)`.
  ///
  /// A page-network `Request` contributes its URL, method, headers and
  /// post body; anything also given in `options` wins.
  #[napi(ts_args_type = "urlOrRequest: string | Request, options?: FetchOptions")]
  pub async fn fetch(
    &self,
    url_or_request: napi::Either<String, &crate::network::Request>,
    options: Option<FetchOptions>,
  ) -> Result<HttpResponse> {
    let (url, base) = match url_or_request {
      napi::Either::A(url) => (url, None),
      napi::Either::B(req) => (
        req.url(),
        Some(ferridriver::http_client::RequestOptions::from_page_request(&req.inner)),
      ),
    };
    let opts =
      ferridriver::http_client::RequestOptions::merge_over(base, options.map(FetchOptions::into_core).transpose()?);
    let resp = self.inner.fetch(&url).maybe_options(opts).await.into_napi()?;
    Ok(HttpResponse { inner: resp })
  }

  /// Playwright: `apiRequestContext.dispose(): Promise<void>`. The
  /// client is shared with whatever vended it, so there is nothing of
  /// its own to tear down.
  #[napi(ts_return_type = "Promise<void>")]
  pub fn dispose<'env>(&self, env: &'env napi::Env) -> Result<PromiseRaw<'env, ()>> {
    settled(env, Ok(()))
  }

  /// Playwright: `apiRequestContext.cookies(urls?: string | string[])`.
  /// The cookies of the browser context this client is bound to, or of
  /// its own jar.
  #[napi(ts_args_type = "urls?: string | string[]")]
  pub async fn cookies(
    &self,
    urls: Option<napi::Either<String, Vec<String>>>,
  ) -> Result<Vec<crate::types::CookieData>> {
    let cookies = self
      .inner
      .cookies()
      .urls(crate::context::cookie_urls(urls))
      .await
      .into_napi()?;
    Ok(cookies.iter().map(crate::types::CookieData::from).collect())
  }

  /// Playwright: `apiRequestContext.addCookies(cookies)`.
  #[napi]
  pub async fn add_cookies(&self, cookies: Vec<crate::types::CookieData>) -> Result<()> {
    let cookies = cookies.iter().map(ferridriver::backend::CookieData::from).collect();
    self.inner.add_cookies(cookies).await.into_napi()
  }

  /// Playwright: `apiRequestContext.clearCookies(options?: { name?, domain?, path? })`.
  #[napi]
  pub async fn clear_cookies(&self, options: Option<crate::types::ClearCookieOptions>) -> Result<()> {
    self
      .inner
      .clear_cookies()
      .maybe_options(options.map(Into::into))
      .await
      .into_napi()
  }

  /// Playwright: `apiRequestContext.tracing` — returns a `Tracing` controller
  /// recording HTTP requests made through this `APIRequestContext`.
  #[napi(getter)]
  #[must_use]
  pub fn tracing(&self) -> crate::tracing::Tracing {
    crate::tracing::Tracing::from_core(self.inner.tracing())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn client_certificates_are_validated_at_context_creation() {
    let empty = HttpClientOptions {
      client_certificates: Some(serde_json::json!([])),
      ..HttpClientOptions::default()
    };
    assert!(build_context(Some(empty)).is_ok());

    let bad_origin = HttpClientOptions {
      client_certificates: Some(serde_json::json!([{
        "origin": "http://insecure.example.com",
        "cert": "-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----",
        "key": "-----BEGIN PRIVATE KEY-----\nAA==\n-----END PRIVATE KEY-----"
      }])),
      ..HttpClientOptions::default()
    };
    let refused = build_context(Some(bad_origin)).err().map(|e| e.reason);
    assert!(refused.is_some_and(|reason| reason.contains("https")));
    assert!(build_context(None).is_ok());
  }

  #[tokio::test]
  async fn a_proxy_that_names_no_proxy_is_refused_where_it_is_given() {
    let proxy = |server: &str| HttpClientOptions {
      proxy: Some(crate::context::NapiProxyConfig {
        server: server.into(),
        bypass: None,
        username: None,
        password: None,
      }),
      ..HttpClientOptions::default()
    };
    let refused = build_context(Some(proxy("ftp://proxy.example.com")))
      .err()
      .map(|e| e.reason);
    assert!(refused.is_some_and(|reason| reason.contains("proxy")));
    assert!(build_context(Some(proxy("http://proxy.example.com:3128"))).is_ok());
  }

  #[test]
  fn fetch_options_lowers_params_string_url_search_params_and_record() {
    let from_str = FetchOptions {
      params: Some(JsParamsInput::Query("?a=1&b=two&a=3".into())),
      ..FetchOptions::default()
    }
    .into_core()
    .expect("string params");
    assert_eq!(
      from_str.params,
      Some(vec![
        ("a".into(), "1".into()),
        ("b".into(), "two".into()),
        ("a".into(), "3".into()),
      ])
    );

    let from_usp = FetchOptions {
      params: Some(JsParamsInput::UrlSearchParams("x=hello+world&y=1".into())),
      ..FetchOptions::default()
    }
    .into_core()
    .expect("URLSearchParams params");
    assert_eq!(
      from_usp.params,
      Some(vec![("x".into(), "hello world".into()), ("y".into(), "1".into()),])
    );

    let mut map = FxHashMap::default();
    map.insert("flag".into(), serde_json::json!(true));
    map.insert("count".into(), serde_json::json!(42));
    let from_map = FetchOptions {
      params: Some(JsParamsInput::Record(map)),
      ..FetchOptions::default()
    }
    .into_core()
    .expect("record params");
    let mut pairs = from_map.params.expect("pairs");
    pairs.sort();
    assert_eq!(
      pairs,
      vec![("count".into(), "42".into()), ("flag".into(), "true".into())]
    );
  }

  #[test]
  fn fetch_options_keeps_buffer_distinct_from_string_data() {
    let raw = FetchOptions {
      data: Some(JsFetchData::Binary(b"raw-bytes".to_vec())),
      ..FetchOptions::default()
    }
    .into_core()
    .expect("buffer data");
    assert_eq!(raw.data.as_deref(), Some(&b"raw-bytes"[..]));
    assert!(raw.text_data.is_none());
    assert!(raw.json_data.is_none());

    let text = FetchOptions {
      data: Some(JsFetchData::Json(serde_json::json!("hello"))),
      ..FetchOptions::default()
    }
    .into_core()
    .expect("string data");
    assert!(text.data.is_none());
    assert_eq!(text.text_data.as_deref(), Some("hello"));
    assert!(text.json_data.is_none());
  }
}
