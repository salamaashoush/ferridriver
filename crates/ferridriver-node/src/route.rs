//! NAPI Route class — mirrors Playwright's Route interface.
//!
//! The handler receives a Route object and must call exactly one of
//! `fulfill()`, `continue_()`, or `abort()` to resume the paused request.

use napi::bindgen_prelude::{Buffer, ClassInstance, Either, JsObjectValue, Object, PromiseRaw};
use napi::{Env, Result, ValueType};
use napi_derive::napi;
use std::sync::{Arc, Mutex};

/// The paused route, until it is answered. Shared with the dispatch that runs
/// the handler.
pub(crate) type SharedRoute = Arc<Mutex<Option<ferridriver::route::Route>>>;

pub(crate) fn take(route: &SharedRoute) -> Option<ferridriver::route::Route> {
  route.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
}

/// A paused network request. Call `fulfill()`, `continue()`, `fallback()` or
/// `abort()` to resume it.
#[napi]
pub struct Route {
  inner: SharedRoute,
  request: ferridriver::network::Request,
  page: Option<ferridriver::Page>,
}

impl Route {
  pub(crate) fn new(
    inner: SharedRoute,
    request: ferridriver::network::Request,
    page: Option<ferridriver::Page>,
  ) -> Self {
    Self { inner, request, page }
  }

  fn answer(&self) -> Result<ferridriver::route::Route> {
    take(&self.inner).ok_or_else(already_handled)
  }
}

fn already_handled() -> napi::Error {
  napi::Error::from_reason(ferridriver::route::ALREADY_HANDLED)
}

fn settled(env: &Env, answered: Result<()>) -> Result<PromiseRaw<'_, ()>> {
  match answered {
    Ok(()) => PromiseRaw::resolve(env, ()),
    Err(error) => PromiseRaw::reject(env, error),
  }
}

/// Options for `route.continue(options?)` and `route.fallback(options?)`.
#[napi(object)]
pub struct ContinueOptions {
  /// Override request URL.
  pub url: Option<String>,
  /// Override HTTP method.
  pub method: Option<String>,
  /// Override request headers.
  pub headers: Option<crate::types::HashMap<String, String>>,
  /// Override POST body.
  pub post_data: Option<Either<String, Buffer>>,
}

impl ContinueOptions {
  fn into_core(self) -> ferridriver::route::ContinueOverrides {
    ferridriver::route::ContinueOverrides {
      url: self.url,
      method: self.method,
      headers: self.headers.map(|headers| headers.into_iter().collect()),
      post_data: self.post_data.map(body_bytes),
    }
  }
}

fn body_bytes(body: Either<String, Buffer>) -> Vec<u8> {
  match body {
    Either::A(text) => text.into_bytes(),
    Either::B(bytes) => bytes.to_vec(),
  }
}

/// Options for `route.fetch(options?)`.
#[napi(object)]
pub struct RouteFetchOptions {
  /// Override request URL.
  pub url: Option<String>,
  /// Override HTTP method.
  pub method: Option<String>,
  /// Override request headers.
  pub headers: Option<crate::types::HashMap<String, String>>,
  /// Override POST body.
  pub post_data: Option<Either<String, Buffer>>,
  /// Redirects to follow; 0 follows none. 20 when unset.
  pub max_redirects: Option<u32>,
  /// Retries on a reset connection.
  pub max_retries: Option<u32>,
  /// Milliseconds for the whole request; 0 waits forever.
  pub timeout: Option<f64>,
}

#[napi]
impl Route {
  /// The URL of the intercepted request.
  #[napi(getter)]
  pub fn url(&self) -> String {
    self.request.url().to_string()
  }

  /// The HTTP method of the intercepted request.
  #[napi(getter)]
  pub fn method(&self) -> String {
    self.request.method().to_string()
  }

  /// The resource type (document, script, stylesheet, image, etc.).
  #[napi(getter)]
  pub fn resource_type(&self) -> String {
    self.request.resource_type().to_string()
  }

  /// The POST body of the intercepted request, if any.
  #[napi(getter)]
  pub fn post_data(&self) -> Option<String> {
    self.request.post_data()
  }

  /// Playwright: `route.request(): Request`, the object the handler is given
  /// beside the route.
  #[napi(ts_return_type = "Request")]
  pub fn request(&self) -> crate::identity::RequestObject {
    crate::identity::RequestObject {
      request: self.request.clone(),
      page: self.page.clone(),
    }
  }

  /// The request headers as a flat key/value object.
  #[napi(getter, ts_return_type = "Record<string, string>")]
  pub fn headers(&self) -> crate::types::HashMap<String, String> {
    self.request.headers()
  }

  #[napi(
    ts_args_type = "options?: { response?: APIResponse; status?: number; headers?: Record<string, string>; contentType?: string; body?: string | Buffer; json?: any; path?: string }",
    ts_return_type = "Promise<void>"
  )]
  pub fn fulfill<'env>(&self, env: &'env Env, options: Option<Object<'env>>) -> Result<PromiseRaw<'env, ()>> {
    let mut opts = ferridriver::route::FulfillOptions::default();
    if let Some(bag) = options {
      opts.status = bag.get("status")?;
      opts.content_type = bag.get("contentType")?;
      opts.path = bag.get::<String>("path")?.map(Into::into);
      opts.headers = bag
        .get::<rustc_hash::FxHashMap<String, String>>("headers")?
        .map(|headers| headers.into_iter().collect());
      opts.body = bag.get::<Either<String, Buffer>>("body")?.map(|body| match body {
        Either::A(text) => text.into_bytes(),
        Either::B(bytes) => bytes.to_vec(),
      });
      let json = bag.get_named_property_unchecked::<napi::Unknown<'_>>("json")?;
      if json.get_type()? != ValueType::Undefined {
        opts.json = Some(env.from_js_value(json)?);
      }
      opts.response = bag
        .get::<ClassInstance<'_, crate::http_client::HttpResponse>>("response")?
        .map(|response| response.inner.clone());
    }
    let shared = Arc::clone(&self.inner);
    env.spawn_future(async move {
      let response = opts
        .resolve()
        .await
        .map_err(|error| napi::Error::from_reason(error.to_string()))?;
      take(&shared).ok_or_else(already_handled)?.answer(response);
      Ok(())
    })
  }

  /// Playwright: `route.fetch(options?): Promise<APIResponse>`.
  #[napi(ts_return_type = "Promise<APIResponse>")]
  pub async fn fetch(&self, options: Option<RouteFetchOptions>) -> Result<crate::http_client::HttpResponse> {
    let mut fetch = ferridriver::route::RouteFetchOptions::default();
    if let Some(options) = options {
      fetch.url = options.url;
      fetch.method = options.method;
      fetch.headers = options.headers.map(|headers| headers.into_iter().collect());
      fetch.post_data = options.post_data.map(body_bytes);
      fetch.max_redirects = options.max_redirects;
      fetch.max_retries = options.max_retries;
      fetch.timeout = options.timeout.map(crate::types::f64_to_u64);
    }
    let (request, client) = {
      let route = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
      let route = route.as_ref().ok_or_else(already_handled)?;
      (
        route.intercepted().clone(),
        route.fetch_client().map_err(crate::error::to_napi)?,
      )
    };
    let inner = request
      .fetch_through(&client, fetch, None)
      .await
      .map_err(crate::error::to_napi)?;
    Ok(crate::http_client::HttpResponse { inner })
  }

  /// Playwright: `route.continue(options?): Promise<void>`.
  #[napi(js_name = "continue", ts_return_type = "Promise<void>")]
  pub fn continue_route<'env>(&self, env: &'env Env, options: Option<ContinueOptions>) -> Result<PromiseRaw<'env, ()>> {
    let overrides = options.map_or_default(ContinueOptions::into_core);
    settled(
      env,
      self
        .answer()
        .map(|route| route.answer(ferridriver::route::RouteAction::Continue(overrides))),
    )
  }

  /// Playwright: `route.fallback(options?): Promise<void>`: hand the request to
  /// the next matching handler with the given overrides applied.
  #[napi(ts_return_type = "Promise<void>")]
  pub fn fallback<'env>(&self, env: &'env Env, options: Option<ContinueOptions>) -> Result<PromiseRaw<'env, ()>> {
    let overrides = options.map_or_default(ContinueOptions::into_core);
    settled(
      env,
      self
        .answer()
        .map(|route| route.answer(ferridriver::route::RouteAction::Fallback(overrides))),
    )
  }

  /// Playwright: `route.abort(errorCode?): Promise<void>`.
  #[napi(ts_return_type = "Promise<void>")]
  pub fn abort<'env>(&self, env: &'env Env, error_code: Option<String>) -> Result<PromiseRaw<'env, ()>> {
    let reason = error_code.unwrap_or_else(|| "failed".to_owned());
    settled(
      env,
      self
        .answer()
        .map(|route| route.answer(ferridriver::route::RouteAction::Abort(reason))),
    )
  }
}
