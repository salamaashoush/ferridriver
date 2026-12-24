//! `HttpClientJs` + `HttpResponseJs`: JS wrappers for HTTP calls from
//! the runner side (separate from the page's own network).

use std::sync::Arc;
use std::time::Duration;

use either::Either;
use ferridriver::http_client::{HttpClient, HttpResponse, RequestOptions};
use rquickjs::function::Opt;
use rquickjs::promise::Promised;
use rquickjs::{Class, Ctx, JsLifetime, Value, class::Trace};
use rustc_hash::FxHashMap;
use serde::Deserialize;

use crate::bindings::convert::FerriResultCtxExt;
use crate::bindings::convert::serde_from_js;
use crate::bindings::convert::type_error;

/// Shape of per-request options accepted from JS. Playwright's
/// option-bag shapes (`packages/playwright-core/src/client/fetch.ts`,
/// types `APIRequestContext.get(url, options)`): camelCase keys,
/// `headers` a plain object, `form` a plain object with
/// string/number/boolean values, `params` a string, `URLSearchParams`, or
/// plain object (parsed separately in [`parse_params_js`]), `data` a string,
/// `Uint8Array`/`Buffer`/`ArrayBuffer`, or serializable JSON value (parsed
/// separately in [`parse_data_js`]), `timeout` in milliseconds. `json` is a
/// ferridriver extension (explicit JSON body; Playwright routes
/// serializable bodies through `data`).
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsRequestOptions {
  method: Option<String>,
  headers: Option<FxHashMap<String, String>>,
  json: Option<serde_json::Value>,
  form: Option<FxHashMap<String, serde_json::Value>>,
  timeout: Option<u64>,
  fail_on_status_code: Option<bool>,
  max_redirects: Option<u32>,
  redirect: Option<String>,
  max_retries: Option<u32>,
  // serde's camelCase would spell this `ignoreHttpsErrors`; Playwright's
  // option keeps the acronym upper-case, so it must be named explicitly
  // or the key silently never binds and the client default wins.
  #[serde(rename = "ignoreHTTPSErrors")]
  ignore_https_errors: Option<bool>,
  multipart: Option<serde_json::Map<String, serde_json::Value>>,
}

impl JsRequestOptions {
  fn into_core(
    self,
    split: ferridriver::http_client::SplitData,
    params: Option<Vec<(String, String)>>,
  ) -> Result<RequestOptions, String> {
    Ok(RequestOptions {
      method: self.method.map(|m| m.to_ascii_uppercase()),
      headers: self.headers.map(|h| h.into_iter().collect()),
      data: split.data,
      text_data: split.text_data,
      json_data: split.json_data,
      form: self
        .form
        .map(|f| RequestOptions::scalar_map_to_pairs("form", f))
        .transpose()?,
      params,
      timeout: self.timeout.map(Duration::from_millis),
      fail_on_status_code: self.fail_on_status_code,
      max_redirects: self.max_redirects,
      redirect: self
        .redirect
        .as_deref()
        .map(RequestOptions::parse_redirect)
        .transpose()?
        .unwrap_or_default(),
      max_retries: self.max_retries,
      ignore_https_errors: self.ignore_https_errors,
      multipart: self
        .multipart
        .map(ferridriver::http_client::MultipartField::from_json_map)
        .transpose()?,
      // Set by `with_guard` after parsing — never from JS input.
      net_guard: None,
      ..Default::default()
    })
  }
}

/// Extract Playwright's `params` option: a query string (with optional leading
/// `'?'`), a `URLSearchParams` instance, or a plain scalar record.
fn parse_params_js<'js>(
  ctx: &Ctx<'js>,
  obj: &rquickjs::Object<'js>,
) -> rquickjs::Result<Option<Vec<(String, String)>>> {
  let val: Value<'js> = obj.get("params")?;
  if val.is_undefined() || val.is_null() {
    return Ok(None);
  }
  if let Some(s) = val.as_string() {
    let text = s.to_string()?;
    return Ok(Some(RequestOptions::parse_params_string(&text)));
  }
  if let Some(param_obj) = val.as_object() {
    let is_usp = ctx
      .globals()
      .get::<_, Option<rquickjs::Object<'js>>>("URLSearchParams")?
      .is_some_and(|ctor| param_obj.is_instance_of(&ctor));
    if is_usp {
      let to_string: rquickjs::Function<'js> = param_obj.get("toString")?;
      let query: String = to_string.call((rquickjs::function::This(param_obj.clone()),))?;
      return Ok(Some(RequestOptions::parse_params_string(&query)));
    }
    let map: FxHashMap<String, serde_json::Value> = serde_from_js(ctx, val)?;
    let pairs = RequestOptions::scalar_map_to_pairs("params", map)
      .map_err(|m| type_error(ctx, format!("request options: {m}")))?;
    return Ok(Some(pairs));
  }
  Err(type_error(
    ctx,
    "request options: params must be a string, URLSearchParams, or plain object".to_string(),
  ))
}

/// Extract Playwright's `data` (and ferridriver's `json`) option, keeping
/// binary `Buffer`/`Uint8Array`/`ArrayBuffer` separate from string `data`
/// so `build_request` never JSON-encodes raw byte payloads.
fn parse_data_js<'js>(
  ctx: &Ctx<'js>,
  obj: &rquickjs::Object<'js>,
  explicit_json: Option<serde_json::Value>,
) -> rquickjs::Result<ferridriver::http_client::SplitData> {
  if let Some(json) = explicit_json {
    return Ok(ferridriver::http_client::SplitData {
      json_data: Some(json),
      ..Default::default()
    });
  }
  let val: Value<'js> = obj.get("data")?;
  if val.is_undefined() || val.is_null() {
    return Ok(ferridriver::http_client::SplitData::default());
  }
  if let Some(s) = val.as_string() {
    return Ok(ferridriver::http_client::SplitData {
      text_data: Some(s.to_string()?),
      ..Default::default()
    });
  }
  if let Some(data_obj) = val.as_object() {
    if let Some(buf) = rquickjs::ArrayBuffer::from_object(data_obj.clone())
      && let Some(bytes) = crate::bindings::convert::array_buffer_bytes(&buf, 0, usize::MAX)
    {
      return Ok(ferridriver::http_client::SplitData {
        data: Some(bytes),
        ..Default::default()
      });
    }
    if let Ok(ta) = rquickjs::TypedArray::<u8>::from_object(data_obj.clone())
      && let Some(bytes) = crate::bindings::convert::typed_array_bytes(&ta)
    {
      return Ok(ferridriver::http_client::SplitData {
        data: Some(bytes),
        ..Default::default()
      });
    }
  }
  let json_val: serde_json::Value = serde_from_js(ctx, val)?;
  Ok(RequestOptions::split_data(Some(json_val), None))
}

fn parse_options<'js>(ctx: &Ctx<'js>, value: Opt<Value<'js>>) -> rquickjs::Result<Option<RequestOptions>> {
  match value.0 {
    Some(v) if !v.is_undefined() && !v.is_null() => {
      let obj = v
        .as_object()
        .cloned()
        .ok_or_else(|| type_error(ctx, "request options must be an object".to_string()))?;
      let params = parse_params_js(ctx, &obj)?;
      let parsed: JsRequestOptions = serde_from_js(ctx, v)?;
      let split = parse_data_js(ctx, &obj, parsed.json.clone())?;
      let core = parsed
        .into_core(split, params)
        .map_err(|m| type_error(ctx, format!("request options: {m}")))?;
      Ok(Some(core))
    },
    _ => Ok(None),
  }
}

// ── HttpClientJs ──────────────────────────────────────────────────────

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "APIRequestContext")]
pub struct HttpClientJs {
  #[qjs(skip_trace)]
  inner: Arc<HttpClient>,
  /// Shared network authority: realm policy plus optional extension
  /// `allow.net` attenuation, enforced by the engine on every hop.
  #[qjs(skip_trace)]
  authority: crate::bindings::net_policy::NetAuthority,
}

impl HttpClientJs {
  #[must_use]
  pub fn new(inner: Arc<HttpClient>) -> Self {
    Self {
      inner,
      authority: crate::bindings::net_policy::NetAuthority::realm(),
    }
  }

  /// Same underlying context, refusing every host outside `net`. Used to
  /// build the per-tool `request` an extension handler receives when its
  /// manifest declares `allow.net`.
  ///
  /// # Errors
  ///
  /// An entry that is not a host rule.
  pub fn with_net(inner: Arc<HttpClient>, net: &[String]) -> Result<Self, String> {
    Ok(Self {
      inner,
      authority: crate::bindings::net_policy::NetAuthority::from_net_list(net)?,
    })
  }

  /// The shared underlying context — lets the extension dispatch wrap the
  /// session's `request` with a net allow-list without re-creating it.
  #[must_use]
  pub fn inner_arc(&self) -> Arc<HttpClient> {
    Arc::clone(&self.inner)
  }

  /// Shared body of every HTTP method. The engine enforces the policy on
  /// the initial URL, every redirect hop and every resolved address via
  /// [`NetGuard`]; the metadata endpoints are blocked unconditionally. A
  /// refusal is a rejection with the permission error.
  fn dispatch<'js>(
    &self,
    ctx: Ctx<'js>,
    verb: Verb,
    url: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Promised<impl std::future::Future<Output = rquickjs::Result<HttpResponseJs>> + 'js>> {
    self.dispatch_with(ctx, verb, url, options, None)
  }

  /// [`Self::dispatch`] with a `Request`-derived base the caller's
  /// `options` are layered over.
  fn dispatch_with<'js>(
    &self,
    ctx: Ctx<'js>,
    verb: Verb,
    url: String,
    options: Opt<Value<'js>>,
    base: Option<RequestOptions>,
  ) -> rquickjs::Result<Promised<impl std::future::Future<Output = rquickjs::Result<HttpResponseJs>> + 'js>> {
    let guard = self.authority.guard(&ctx);
    let opts = RequestOptions::merge_over(base, parse_options(&ctx, options)?);
    let inner = Arc::clone(&self.inner);
    Ok(Promised::from(async move {
      let mut opts = opts.unwrap_or_default();
      if let Some(method) = verb.method() {
        opts.method = Some(method.to_string());
      }
      opts.net_guard = Some(guard);
      let resp = inner.fetch(&url).options(opts).await.into_js_with(&ctx)?;
      Ok(HttpResponseJs::new(resp))
    }))
  }
}

#[derive(Clone, Copy)]
enum Verb {
  Get,
  Post,
  Put,
  Delete,
  Patch,
  Head,
  Fetch,
}

impl Verb {
  const fn method(self) -> Option<&'static str> {
    match self {
      Self::Get => Some("GET"),
      Self::Post => Some("POST"),
      Self::Put => Some("PUT"),
      Self::Delete => Some("DELETE"),
      Self::Patch => Some("PATCH"),
      Self::Head => Some("HEAD"),
      Self::Fetch => None,
    }
  }
}

/// Playwright's `request.newContext(options?)` bag.
#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JsNewContextOptions {
  #[serde(rename = "baseURL")]
  base_url: Option<String>,
  #[serde(rename = "extraHTTPHeaders")]
  extra_http_headers: Option<rustc_hash::FxHashMap<String, String>>,
  http_credentials: Option<crate::bindings::browser::JsHttpCredentialsInput>,
  #[serde(rename = "ignoreHTTPSErrors")]
  ignore_https_errors: Option<bool>,
  timeout: Option<f64>,
  user_agent: Option<String>,
  fail_on_status_code: Option<bool>,
  max_redirects: Option<u32>,
  storage_state: Option<serde_json::Value>,
  proxy: Option<JsProxy>,
  client_certificates: Option<Vec<ferridriver::options::ClientCertificate>>,
  ca_certs: Option<Vec<String>>,
}

/// Playwright's `ProxySettings`.
#[derive(serde::Deserialize)]
struct JsProxy {
  server: String,
  bypass: Option<String>,
  username: Option<String>,
  password: Option<String>,
}

/// The body of `request.newContext`: options to a standalone context
/// carrying `authority`, the network policy of the context it came from.
fn new_api_context<'js>(
  ctx: &Ctx<'js>,
  options: Opt<Value<'js>>,
  authority: crate::bindings::net_policy::NetAuthority,
) -> rquickjs::Result<HttpClientJs> {
  let options: JsNewContextOptions = match options.0 {
    Some(v) if !v.is_undefined() && !v.is_null() => serde_from_js(ctx, v)?,
    _ => JsNewContextOptions::default(),
  };
  let proxy = options.proxy.map(|p| ferridriver::options::ProxyConfig {
    server: p.server,
    bypass: p.bypass,
    username: p.username,
    password: p.password,
  });
  if let Some(proxy) = &proxy {
    let guard = authority.guard(ctx);
    ferridriver::http_client::check_proxy(proxy, &guard).into_js_with(ctx)?;
  }
  let client_certificates = options.client_certificates.unwrap_or_default();
  for cert in &client_certificates {
    for path in [&cert.cert_path, &cert.key_path, &cert.pfx_path].into_iter().flatten() {
      crate::bindings::convert::readable(ctx, path)?;
    }
  }
  let ca_certs = options.ca_certs.unwrap_or_default();
  for entry in &ca_certs {
    if !entry.contains("-----BEGIN CERTIFICATE-----") {
      crate::bindings::convert::readable(ctx, std::path::Path::new(entry))?;
    }
  }
  let storage = match options.storage_state {
    None => None,
    Some(serde_json::Value::String(path)) => {
      let path = std::path::PathBuf::from(path);
      crate::bindings::convert::readable(ctx, &path)?;
      let text = std::fs::read_to_string(&path)
        .map_err(|e| type_error(ctx, format!("storageState: read {}: {e}", path.display())))?;
      Some(serde_json::from_str(&text).map_err(|e| type_error(ctx, format!("storageState: {e}")))?)
    },
    Some(inline) => Some(serde_json::from_value(inline).map_err(|e| type_error(ctx, format!("storageState: {e}")))?),
  };
  let core = ferridriver::http_client::HttpClientOptions {
    base_url: options.base_url,
    extra_http_headers: options.extra_http_headers.unwrap_or_default().into_iter().collect(),
    timeout: options
      .timeout
      .map(|ms| std::time::Duration::from_millis(crate::bindings::convert::ms_f64_to_u64(ms))),
    ignore_https_errors: options.ignore_https_errors.unwrap_or(false),
    http_credentials: options
      .http_credentials
      .and_then(crate::bindings::browser::JsHttpCredentialsInput::into_core)
      .unwrap_or_default(),
    user_agent: options.user_agent,
    fail_on_status_code: options.fail_on_status_code,
    max_redirects: options.max_redirects,
    proxy,
    client_certificates,
    ca_certs,
    web_bot_auth: None,
  };
  let client = HttpClient::try_new(core, storage).into_js_with(ctx)?;
  Ok(HttpClientJs {
    inner: Arc::new(client),
    authority,
  })
}

#[rquickjs::methods]
impl HttpClientJs {
  /// Playwright: `request.newContext(options?): Promise<APIRequestContext>`.
  /// A context made here answers to the same network policy as this one.
  #[qjs(rename = "newContext")]
  #[must_use]
  pub fn new_context<'js>(
    &self,
    ctx: Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> Promised<impl std::future::Future<Output = rquickjs::Result<HttpClientJs>> + 'js> {
    let authority = self.authority.clone();
    Promised(async move { new_api_context(&ctx, options, authority) })
  }

  /// Playwright: `apiRequestContext.storageState()`.
  ///
  /// # Errors
  ///
  /// Rejects with the core error when the client cannot read its cookie jar.
  #[qjs(rename = "storageState")]
  pub async fn storage_state<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let state = self.inner.storage_state().await.into_js_with(&ctx)?;
    crate::bindings::convert::serde_to_js(&ctx, &state)
  }

  /// Playwright: `apiRequestContext.get(url, options?)`.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed `options` bag. The returned promise
  /// rejects with the core error when the request fails or the network policy
  /// refuses a hop.
  #[qjs(rename = "get")]
  pub fn get<'js>(
    &self,
    ctx: Ctx<'js>,
    url: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Promised<impl std::future::Future<Output = rquickjs::Result<HttpResponseJs>> + 'js>> {
    self.dispatch(ctx, Verb::Get, url, options)
  }

  /// Playwright: `apiRequestContext.post(url, options?)`.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed `options` bag. The returned promise
  /// rejects with the core error when the request fails or the network policy
  /// refuses a hop.
  #[qjs(rename = "post")]
  pub fn post<'js>(
    &self,
    ctx: Ctx<'js>,
    url: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Promised<impl std::future::Future<Output = rquickjs::Result<HttpResponseJs>> + 'js>> {
    self.dispatch(ctx, Verb::Post, url, options)
  }

  /// Playwright: `apiRequestContext.put(url, options?)`.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed `options` bag. The returned promise
  /// rejects with the core error when the request fails or the network policy
  /// refuses a hop.
  #[qjs(rename = "put")]
  pub fn put<'js>(
    &self,
    ctx: Ctx<'js>,
    url: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Promised<impl std::future::Future<Output = rquickjs::Result<HttpResponseJs>> + 'js>> {
    self.dispatch(ctx, Verb::Put, url, options)
  }

  /// Playwright: `apiRequestContext.delete(url, options?)`.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed `options` bag. The returned promise
  /// rejects with the core error when the request fails or the network policy
  /// refuses a hop.
  #[qjs(rename = "delete")]
  pub fn delete<'js>(
    &self,
    ctx: Ctx<'js>,
    url: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Promised<impl std::future::Future<Output = rquickjs::Result<HttpResponseJs>> + 'js>> {
    self.dispatch(ctx, Verb::Delete, url, options)
  }

  /// Playwright: `apiRequestContext.patch(url, options?)`.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed `options` bag. The returned promise
  /// rejects with the core error when the request fails or the network policy
  /// refuses a hop.
  #[qjs(rename = "patch")]
  pub fn patch<'js>(
    &self,
    ctx: Ctx<'js>,
    url: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Promised<impl std::future::Future<Output = rquickjs::Result<HttpResponseJs>> + 'js>> {
    self.dispatch(ctx, Verb::Patch, url, options)
  }

  /// Playwright: `apiRequestContext.head(url, options?)`.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed `options` bag. The returned promise
  /// rejects with the core error when the request fails or the network policy
  /// refuses a hop.
  #[qjs(rename = "head")]
  pub fn head<'js>(
    &self,
    ctx: Ctx<'js>,
    url: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Promised<impl std::future::Future<Output = rquickjs::Result<HttpResponseJs>> + 'js>> {
    self.dispatch(ctx, Verb::Head, url, options)
  }

  /// Playwright: `fetch(urlOrRequest: string | Request, options?)`.
  ///
  /// A page-network `Request` contributes its URL, method, headers and
  /// post body; anything the caller also passes in `options` wins, per
  /// Playwright's `_innerFetch`.
  /// The union is spelled as `Either`, which converts by trying a
  /// `Request` first and falling back to a string — so an argument that
  /// is neither is rejected by the conversion with rquickjs's own type
  /// error, instead of by a hand-written downcast chain.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed `options` bag. The returned promise
  /// rejects with the core error when the request fails or the network policy
  /// refuses a hop.
  #[qjs(rename = "fetch")]
  pub fn fetch<'js>(
    &self,
    ctx: Ctx<'js>,
    url_or_request: Either<Class<'js, crate::bindings::network::RequestJs>, String>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Promised<impl std::future::Future<Output = rquickjs::Result<HttpResponseJs>> + 'js>> {
    let (url, from_request) = match url_or_request {
      Either::Left(request) => {
        let request = request.borrow();
        (
          request.url(),
          Some(RequestOptions::from_page_request(request.inner_ref())),
        )
      },
      Either::Right(url) => (url, None),
    };
    self.dispatch_with(ctx, Verb::Fetch, url, options, from_request)
  }

  /// Playwright: `dispose()` — release the context's resources. The
  /// underlying client is reference-counted and shared with the browser
  /// context that vended it, so this drops this binding's handle rather
  /// than tearing the shared pool down under other holders.
  #[qjs(rename = "dispose")]
  #[expect(
    clippy::unused_self,
    reason = "a JS instance method: `&self` is what makes rquickjs check `this` is an APIRequestContext"
  )]
  pub fn dispose(&self) {}

  /// Playwright: `cookies(urls?: string | string[])`. The cookies of
  /// the browser context this client is bound to, or of its own jar.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` when `urls` is neither a string nor a string
  /// array, or with the core error when the cookies cannot be read.
  #[qjs(rename = "cookies")]
  pub async fn cookies<'js>(&self, ctx: Ctx<'js>, urls: Opt<Value<'js>>) -> rquickjs::Result<Value<'js>> {
    let urls = crate::bindings::context::cookie_urls(&ctx, urls.0)?;
    let cookies = self.inner.cookies().urls(&urls).await.into_js_with(&ctx)?;
    crate::bindings::convert::serde_to_js(&ctx, &cookies)
  }

  /// Playwright: `addCookies(cookies)`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` when `cookies` is not an array of cookie
  /// objects, or with the core error when one is refused.
  #[qjs(rename = "addCookies")]
  pub async fn add_cookies<'js>(&self, ctx: Ctx<'js>, cookies: Value<'js>) -> rquickjs::Result<()> {
    let parsed: Vec<ferridriver::backend::SetCookieParams> = serde_from_js(&ctx, cookies)?;
    let cookies = parsed.into_iter().map(Into::into).collect();
    self.inner.add_cookies(cookies).await.into_js_with(&ctx)
  }

  /// Playwright: `clearCookies(options?: { name?, domain?, path? })`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` when `options` is not an object or a filter is
  /// neither a string nor a `RegExp`, or with the core error.
  #[qjs(rename = "clearCookies")]
  pub async fn clear_cookies<'js>(&self, ctx: Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<()> {
    let filter = crate::bindings::context::clear_cookie_options(&ctx, options.0, "APIRequestContext.clearCookies")?;
    self
      .inner
      .clear_cookies()
      .maybe_options(filter)
      .await
      .into_js_with(&ctx)
  }

  /// Playwright: `apiRequestContext.tracing` — returns a `Tracing` controller
  /// recording HTTP requests made through this `APIRequestContext`.
  #[qjs(get, rename = "tracing")]
  #[must_use]
  pub fn tracing(&self) -> crate::bindings::tracing::TracingJs {
    crate::bindings::tracing::TracingJs::from_tracing(self.inner.tracing())
  }
}

// ── HttpResponseJs ────────────────────────────────────────────────────────────

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "APIResponse")]
pub struct HttpResponseJs {
  #[qjs(skip_trace)]
  inner: HttpResponse,
}

impl HttpResponseJs {
  #[must_use]
  pub fn new(inner: HttpResponse) -> Self {
    Self { inner }
  }

  /// Clone of the wrapped core `HttpResponse` for cross-binding
  /// consumers (used by `expect()` to lift a `HttpResponseJs` into an
  /// `ApiResponse` assertion target).
  #[must_use]
  pub fn inner_clone(&self) -> HttpResponse {
    self.inner.clone()
  }

  fn security_details_object<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let Some(details) = self.inner.security_details() else {
      return Ok(Value::new_null(ctx));
    };
    let obj = rquickjs::Object::new(ctx)?;
    if let Some(protocol) = details.protocol {
      obj.set("protocol", protocol)?;
    }
    if let Some(subject_name) = details.subject_name {
      obj.set("subjectName", subject_name)?;
    }
    if let Some(issuer) = details.issuer {
      obj.set("issuer", issuer)?;
    }
    if let Some(valid_from) = details.valid_from {
      obj.set("validFrom", valid_from)?;
    }
    if let Some(valid_to) = details.valid_to {
      obj.set("validTo", valid_to)?;
    }
    Ok(obj.into_value())
  }
}

#[rquickjs::methods]
#[expect(
  clippy::needless_pass_by_value,
  reason = "rquickjs hands methods their `Ctx` and JS string arguments by value"
)]
impl HttpResponseJs {
  #[qjs(rename = "redirected")]
  pub fn redirected(&self) -> bool {
    self.inner.redirected()
  }

  #[qjs(rename = "unfollowedRedirect")]
  pub fn unfollowed_redirect(&self) -> bool {
    self.inner.unfollowed_redirect()
  }

  #[qjs(rename = "status")]
  pub fn status(&self) -> i32 {
    i32::from(self.inner.status())
  }

  #[qjs(rename = "statusText")]
  pub fn status_text(&self) -> String {
    self.inner.status_text().to_string()
  }

  #[qjs(rename = "url")]
  pub fn url(&self) -> String {
    self.inner.url().to_string()
  }

  #[qjs(rename = "ok")]
  pub fn ok(&self) -> bool {
    self.inner.ok()
  }

  /// Playwright: `apiResponse.serverAddr(): Promise<{ ipAddress, port } | null>`.
  /// Resolved peer address, or `null` when the transport didn't surface one.
  ///
  /// # Errors
  ///
  /// Throws when the engine cannot allocate the promise.
  #[qjs(rename = "serverAddr")]
  pub fn server_addr<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<rquickjs::Promise<'js>> {
    let value = match self.inner.server_addr() {
      Some(addr) => rquickjs::Object::new(ctx.clone()).and_then(|obj| {
        obj.set("ipAddress", addr.ip_address.clone())?;
        obj.set("port", addr.port)?;
        Ok(obj.into_value())
      }),
      None => Ok(Value::new_null(ctx.clone())),
    };
    crate::bindings::convert::settled_promise(&ctx, value)
  }

  /// Playwright: `apiResponse.timing(): ResourceTiming`. Milliseconds
  /// from `startTime`; `-1` for a phase that did not happen.
  ///
  /// # Errors
  ///
  /// Throws when the engine cannot allocate the timing object.
  #[qjs(rename = "timing")]
  pub fn timing<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let timing = self.inner.timing();
    let obj = rquickjs::Object::new(ctx)?;
    obj.set("startTime", timing.start_time)?;
    obj.set("domainLookupStart", timing.domain_lookup_start)?;
    obj.set("domainLookupEnd", timing.domain_lookup_end)?;
    obj.set("connectStart", timing.connect_start)?;
    obj.set("secureConnectionStart", timing.secure_connection_start)?;
    obj.set("connectEnd", timing.connect_end)?;
    obj.set("requestStart", timing.request_start)?;
    obj.set("responseStart", timing.response_start)?;
    obj.set("responseEnd", timing.response_end)?;
    Ok(obj.into_value())
  }

  /// Playwright: `apiResponse.securityDetails(): Promise<SecurityDetails | null>`.
  /// The server certificate's subject, issuer and validity; `null` for
  /// a response that did not arrive over TLS.
  ///
  /// # Errors
  ///
  /// Throws when the engine cannot allocate the promise.
  #[qjs(rename = "securityDetails")]
  pub fn security_details<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<rquickjs::Promise<'js>> {
    let value = self.security_details_object(ctx.clone());
    crate::bindings::convert::settled_promise(&ctx, value)
  }

  /// Playwright: `apiResponse.dispose(): Promise<void>` — release the
  /// buffered body. Status, headers and URL stay readable; body
  /// accessors then reject.
  ///
  /// # Errors
  ///
  /// Throws when the engine cannot allocate the promise.
  #[qjs(rename = "dispose")]
  pub fn dispose<'js>(&mut self, ctx: Ctx<'js>) -> rquickjs::Result<rquickjs::Promise<'js>> {
    self.inner.dispose();
    crate::bindings::convert::settled_promise(&ctx, Ok(()))
  }

  /// Playwright: `apiResponse.body(): Promise<Buffer>` — raw bytes as
  /// a `Uint8Array`.
  ///
  /// The view is built directly over the response's own buffer instead
  /// of copying it twice (slice -> `Vec` -> JS heap), which matters for
  /// a large body. rquickjs keeps the `Bytes` alive for as long as the
  /// `ArrayBuffer` lives, and marks it immutable — so writing through
  /// the returned array throws rather than corrupting a buffer other
  /// readers of the same response still share.
  ///
  /// # Errors
  ///
  /// Throws when the engine cannot allocate the promise.
  #[qjs(rename = "body")]
  pub fn body<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<rquickjs::Promise<'js>> {
    let value = self.inner.body_shared().into_js_with(&ctx).and_then(|bytes| {
      let buffer = rquickjs::ArrayBuffer::from_source_immutable(ctx.clone(), bytes)?;
      crate::bindings::convert::node_buffer(&ctx, buffer)
    });
    crate::bindings::convert::settled_promise(&ctx, value)
  }

  /// Playwright: `apiResponse.text(): Promise<string>`.
  ///
  /// # Errors
  ///
  /// Throws when the engine cannot allocate the promise.
  #[qjs(rename = "text")]
  pub fn text<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<rquickjs::Promise<'js>> {
    let value = self.inner.text_str().into_js_with(&ctx);
    crate::bindings::convert::settled_promise(&ctx, value)
  }

  /// Playwright: `apiResponse.json(): Promise<Serializable>`.
  ///
  /// # Errors
  ///
  /// Throws when the engine cannot allocate the promise.
  #[qjs(rename = "json")]
  pub fn json<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<rquickjs::Promise<'js>> {
    // Parse the borrowed UTF-8 body straight into a JS value with QuickJS's
    // C JSON parser — zero String copy and zero serde_json::Value middle
    // allocation. `json_parse` does not touch `globalThis.JSON`.
    let value = self
      .inner
      .text_str()
      .into_js_with(&ctx)
      .and_then(|text| ctx.json_parse(text));
    crate::bindings::convert::settled_promise(&ctx, value)
  }

  /// All response headers as an array of `{name, value}` tuples (Playwright's
  /// `headersArray` shape).
  ///
  /// # Errors
  ///
  /// Throws when the engine cannot allocate the array.
  #[qjs(rename = "headersArray")]
  pub fn headers_array<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    crate::bindings::convert::name_value_array_to_js(
      &ctx,
      self.inner.headers().iter().map(|(n, v)| (n.as_str(), v.as_str())),
    )
  }

  /// All response headers as a flat object: lowercased names, duplicates
  /// combined (Playwright's `apiResponse.headers()`).
  ///
  /// # Errors
  ///
  /// Throws when the engine cannot allocate the object.
  #[qjs(rename = "headers")]
  pub fn headers<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let obj = rquickjs::Object::new(ctx)?;
    for (name, value) in self.inner.headers_object() {
      obj.set(name, value)?;
    }
    Ok(obj.into_value())
  }

  /// Combined value of a single header, or `null` if absent.
  #[qjs(rename = "header")]
  pub fn header(&self, name: String) -> crate::bindings::convert::Null<String> {
    crate::bindings::convert::Null(self.inner.header(&name))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parse_options_supports_params_string_url_search_params_and_record() {
    let rt = rquickjs::Runtime::new().expect("runtime");
    let ctx = rquickjs::Context::full(&rt).expect("context");
    ctx.with(|ctx| {
      // Install a minimal URLSearchParams class matching the WHATWG contract.
      ctx
        .eval::<(), _>(
          r"
          globalThis.URLSearchParams = class URLSearchParams {
            constructor(init) { this._str = init; }
            toString() { return this._str; }
          };
        ",
        )
        .expect("define URLSearchParams");

      let val: Value<'_> = ctx.eval(r#"({ params: "?a=1&b=two&a=3" })"#).expect("eval");
      let opts = parse_options(&ctx, Opt(Some(val))).expect("parse").expect("some");
      assert_eq!(
        opts.params,
        Some(vec![
          ("a".into(), "1".into()),
          ("b".into(), "two".into()),
          ("a".into(), "3".into()),
        ])
      );

      let val: Value<'_> = ctx
        .eval(r#"({ params: new URLSearchParams("k=hello+world&k=2") })"#)
        .expect("eval");
      let opts = parse_options(&ctx, Opt(Some(val))).expect("parse").expect("some");
      assert_eq!(
        opts.params,
        Some(vec![("k".into(), "hello world".into()), ("k".into(), "2".into()),])
      );

      let val: Value<'_> = ctx.eval(r"({ params: { n: 7, ok: true } })").expect("eval");
      let opts = parse_options(&ctx, Opt(Some(val))).expect("parse").expect("some");
      let mut pairs = opts.params.expect("pairs");
      pairs.sort();
      assert_eq!(pairs, vec![("n".into(), "7".into()), ("ok".into(), "true".into())]);
    });
  }

  #[test]
  fn parse_options_keeps_binary_typed_array_distinct_from_string_data() {
    let rt = rquickjs::Runtime::new().expect("runtime");
    let ctx = rquickjs::Context::full(&rt).expect("context");
    ctx.with(|ctx| {
      let val: Value<'_> = ctx.eval(r#"({ data: "hello" })"#).expect("eval");
      let opts = parse_options(&ctx, Opt(Some(val))).expect("parse").expect("some");
      assert_eq!(opts.text_data.as_deref(), Some("hello"));
      assert!(opts.data.is_none());
      assert!(opts.json_data.is_none());

      let val: Value<'_> = ctx
        .eval(r"({ data: new Uint8Array([104, 105]).subarray(0, 2) })")
        .expect("eval");
      let opts = parse_options(&ctx, Opt(Some(val))).expect("parse").expect("some");
      assert_eq!(opts.data.as_deref(), Some(&b"hi"[..]));
      assert!(opts.text_data.is_none());
      assert!(opts.json_data.is_none());

      let val: Value<'_> = ctx.eval(r"({ data: { a: 1 } })").expect("eval");
      let opts = parse_options(&ctx, Opt(Some(val))).expect("parse").expect("some");
      assert_eq!(opts.json_data, Some(serde_json::json!({ "a": 1 })));
      assert!(opts.data.is_none());
      assert!(opts.text_data.is_none());
    });
  }
}
