//! Network request interception -- `page.route()` / `page.unroute()`.
//!
//! Mirrors Playwright's Route API for intercepting, mocking, and modifying
//! network requests. Uses CDP Fetch domain on Chrome backends.
//!
//! The handler receives a `Route` object and must call exactly one of
//! `fulfill()`, `continue_route()`, or `abort()`. If the handler drops
//! the `Route` without calling any method, the request is continued
//! with no modifications (fail-open).
//!
//! ```no_run
//! # use ferridriver::prelude::*;
//! # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame, route: Route) -> Result<()> {
//! page.route("**/api/*", |route| async move {
//!     if route.request().url().contains("block-me") {
//!         return route.abort().reason(AbortReason::BlockedByClient).await;
//!     }
//!     route.fulfill().body("mocked").header("x-from", "route").await
//! }).await?;
//! # Ok(())
//! # }
//! ```

use rustc_hash::FxHashMap;

/// How to respond to an intercepted request.
#[derive(Debug, Clone)]
pub enum RouteAction {
  /// Continue the request, optionally modifying URL/method/headers/postData.
  Continue(ContinueOverrides),
  /// Fulfill with a custom response (mock).
  Fulfill(FulfillResponse),
  /// Abort the request with an error reason.
  Abort(String),
  /// Pass to the next matching handler, applying the given overrides to
  /// the request the next handler observes. Mirrors Playwright's
  /// `route.fallback(options?)`: consumed by [`run_route_chain`], never
  /// delivered to a backend resolution path.
  Fallback(ContinueOverrides),
  /// The handler's JS URL predicate did not match this request. Distinct
  /// from [`Self::Fallback`]: Playwright evaluates predicates during
  /// matching, before a handler's `times` budget is consumed — so the
  /// chain refunds the consumed unit and moves on. Emitted only by the
  /// binding layers' predicate wrappers via [`Route::reject_as_unmatched`];
  /// consumed by [`run_route_chain`], never delivered to a backend.
  PredicateRejected,
}

impl RouteAction {
  /// Send the request on as it is.
  #[must_use]
  pub fn go() -> Self {
    Self::Continue(ContinueOverrides::default())
  }

  /// Leave the request as it is to the next handler that matches.
  #[must_use]
  pub fn pass() -> Self {
    Self::Fallback(ContinueOverrides::default())
  }
}

impl From<FulfillResponse> for RouteAction {
  fn from(response: FulfillResponse) -> Self {
    Self::Fulfill(response)
  }
}

impl From<AbortReason> for RouteAction {
  fn from(reason: AbortReason) -> Self {
    Self::Abort(reason.as_str().to_owned())
  }
}

/// What a page is told of a request [`Route::abort`] ends. Playwright:
/// the `errorCode` of `route.abort(errorCode?)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AbortReason {
  /// An operation was aborted, by its user for one.
  Aborted,
  /// Permission to access a resource, other than the network, was denied.
  AccessDenied,
  /// The IP address is unreachable.
  AddressUnreachable,
  /// The client chose to block the request.
  BlockedByClient,
  /// The response came with requirements which are not met.
  BlockedByResponse,
  /// A connection timed out for want of an ACK for data sent.
  ConnectionAborted,
  /// A connection was closed.
  ConnectionClosed,
  /// A connection attempt failed.
  ConnectionFailed,
  /// A connection attempt was refused.
  ConnectionRefused,
  /// A connection was reset.
  ConnectionReset,
  /// The Internet connection has been lost.
  InternetDisconnected,
  /// The host name could not be resolved.
  NameNotResolved,
  /// An operation timed out.
  TimedOut,
  /// Any other failure.
  #[default]
  Failed,
}

impl AbortReason {
  /// Playwright's name of it.
  #[must_use]
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Aborted => "aborted",
      Self::AccessDenied => "accessdenied",
      Self::AddressUnreachable => "addressunreachable",
      Self::BlockedByClient => "blockedbyclient",
      Self::BlockedByResponse => "blockedbyresponse",
      Self::ConnectionAborted => "connectionaborted",
      Self::ConnectionClosed => "connectionclosed",
      Self::ConnectionFailed => "connectionfailed",
      Self::ConnectionRefused => "connectionrefused",
      Self::ConnectionReset => "connectionreset",
      Self::InternetDisconnected => "internetdisconnected",
      Self::NameNotResolved => "namenotresolved",
      Self::TimedOut => "timedout",
      Self::Failed => "failed",
    }
  }
}

fn owned_pairs<K: Into<String>, V: Into<String>>(pairs: impl IntoIterator<Item = (K, V)>) -> Vec<(String, String)> {
  let owned = pairs.into_iter().map(|(name, value)| (name.into(), value.into()));
  owned.collect()
}

/// Overrides when continuing an intercepted request.
#[derive(Debug, Clone, Default)]
pub struct ContinueOverrides {
  /// Override the URL (must keep same protocol).
  pub url: Option<String>,
  /// Override the HTTP method.
  pub method: Option<String>,
  /// Override request headers.
  pub headers: Option<Vec<(String, String)>>,
  /// Override the request body (raw bytes, will be base64-encoded for CDP).
  pub post_data: Option<Vec<u8>>,
}

impl ContinueOverrides {
  /// These, and those of `before` that they leave alone.
  pub(crate) fn over(self, before: &Self) -> Self {
    Self {
      url: self.url.or_else(|| before.url.clone()),
      method: self.method.or_else(|| before.method.clone()),
      headers: self.headers.or_else(|| before.headers.clone()),
      post_data: self.post_data.or_else(|| before.post_data.clone()),
    }
  }
}

/// A mocked response for fulfilling an intercepted request.
#[derive(Debug, Clone)]
pub struct FulfillResponse {
  /// HTTP status code (default: 200).
  pub status: u16,
  /// Response headers.
  pub headers: Vec<(String, String)>,
  /// Response body.
  pub body: Vec<u8>,
  /// Content type (convenience, added to headers if set).
  pub content_type: Option<String>,
}

impl Default for FulfillResponse {
  fn default() -> Self {
    Self {
      status: 200,
      headers: vec![],
      body: vec![],
      content_type: None,
    }
  }
}

impl FulfillResponse {
  /// Build a `200 OK` JSON response (`content-type: application/json`).
  ///
  /// # Errors
  ///
  /// Returns [`crate::error::FerriError`] if `value` fails to serialize.
  pub fn json<T: serde::Serialize>(value: &T) -> crate::error::Result<Self> {
    let body = serde_json::to_vec(value)?;
    Ok(Self {
      status: 200,
      headers: Vec::new(),
      body,
      content_type: Some("application/json".to_owned()),
    })
  }

  /// Build a `200 OK` plain-text response (`content-type: text/plain; charset=utf-8`).
  #[must_use]
  pub fn text(body: impl Into<String>) -> Self {
    Self {
      status: 200,
      headers: Vec::new(),
      body: body.into().into_bytes(),
      content_type: Some("text/plain; charset=utf-8".to_owned()),
    }
  }

  /// Build a `200 OK` HTML response (`content-type: text/html; charset=utf-8`).
  #[must_use]
  pub fn html(body: impl Into<String>) -> Self {
    Self {
      status: 200,
      headers: Vec::new(),
      body: body.into().into_bytes(),
      content_type: Some("text/html; charset=utf-8".to_owned()),
    }
  }

  /// Build an empty response with the given HTTP status code.
  #[must_use]
  pub fn status(status: u16) -> Self {
    Self {
      status,
      ..Self::default()
    }
  }

  /// Override the HTTP status code on this response.
  #[must_use]
  pub fn with_status(mut self, status: u16) -> Self {
    self.status = status;
    self
  }

  /// Append a response header.
  #[must_use]
  pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
    self.headers.push((name.into(), value.into()));
    self
  }

  /// Add these headers to the response.
  #[must_use]
  pub fn with_headers<K: Into<String>, V: Into<String>>(mut self, headers: impl IntoIterator<Item = (K, V)>) -> Self {
    self.headers.extend(owned_pairs(headers));
    self
  }

  #[must_use]
  pub fn with_body(mut self, body: impl Into<Vec<u8>>) -> Self {
    self.body = body.into();
    self
  }

  #[must_use]
  pub fn with_content_type(mut self, content_type: impl Into<String>) -> Self {
    self.content_type = Some(content_type.into());
    self
  }

  /// Construct a response from explicit status, headers, and body bytes.
  /// Useful for HTTP mock adapters (such as `ferrimock`).
  #[must_use]
  pub fn from_parts(status: u16, headers: Vec<(String, String)>, body: Vec<u8>) -> Self {
    let content_type = headers
      .iter()
      .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
      .map(|(_, v)| v.clone());
    Self {
      status,
      headers,
      body,
      content_type,
    }
  }

  /// Effective response headers, appending `content-type` when `content_type`
  /// is set and no `content-type` header (case-insensitive) is already present.
  #[must_use]
  pub fn effective_headers(&self) -> Vec<(String, String)> {
    let mut out = self.headers.clone();
    if let Some(ct) = &self.content_type
      && !out.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
    {
      out.push(("content-type".to_string(), ct.clone()));
    }
    out
  }
}

/// Playwright: the options of `route.fulfill(options?)`.
#[derive(Debug, Default)]
pub struct FulfillOptions {
  pub status: Option<i32>,
  pub headers: Option<Vec<(String, String)>>,
  pub body: Option<Vec<u8>>,
  pub json: Option<serde_json::Value>,
  pub content_type: Option<String>,
  pub path: Option<std::path::PathBuf>,
  pub response: Option<crate::http_client::HttpResponse>,
  /// Whether `headers` add to those of `response`, by name, rather than
  /// replace them all as they do for a script.
  pub(crate) layered: bool,
  /// Why the value given as `json` has no JSON form.
  pub(crate) refused: Option<crate::error::FerriError>,
}

/// Playwright: the `errorCode` of `route.abort(errorCode?)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct AbortOptions {
  pub reason: AbortReason,
}

impl FulfillOptions {
  /// # Errors
  /// Rejects conflicting bodies, unreadable files, and disposed responses.
  pub async fn resolve(self) -> crate::error::Result<FulfillResponse> {
    use crate::error::FerriError;
    if let Some(refused) = self.refused {
      return Err(refused);
    }
    if self.body.is_some() && self.json.is_some() {
      return Err(FerriError::invalid_argument(
        "fulfill",
        "Can specify either body or json parameters",
      ));
    }
    let json_content_type = self.json.as_ref().is_some_and(|value| match value {
      serde_json::Value::Null | serde_json::Value::Bool(false) => false,
      serde_json::Value::Number(number) => number.as_f64() != Some(0.0),
      serde_json::Value::String(text) => !text.is_empty(),
      _ => true,
    });
    let mut body = match self.json {
      Some(value) => Some(serde_json::to_vec(&value).map_err(|error| FerriError::backend(error.to_string()))?),
      None => self.body,
    };
    let mut status = self.status;
    let mut headers = self.headers;
    if let Some(response) = self.response {
      status = status.or_else(|| Some(i32::from(response.status())));
      headers = if self.layered {
        Some(layered_headers(&response, headers.unwrap_or_default()))
      } else {
        headers.or_else(|| Some(response.headers_object()))
      };
      if body.is_none() && self.path.is_none() {
        body = Some(response.body_shared()?.to_vec());
      }
    }
    let mut content_type = self.content_type;
    if content_type.is_none() && json_content_type {
      content_type = Some("application/json".into());
    }
    if let Some(path) = self.path.filter(|path| !path.as_os_str().is_empty()) {
      body = Some(
        tokio::fs::read(&path)
          .await
          .map_err(|error| FerriError::io(format!("reading route fulfillment body {}", path.display()), error))?,
      );
      if content_type.is_none() {
        content_type = Some(crate::locator::guess_mime_type(&path.to_string_lossy()).to_owned());
      }
    }
    let status = match status.filter(|status| *status != 0) {
      Some(status) => u16::try_from(status)
        .map_err(|_| FerriError::invalid_argument("status", format!("{status} is not an HTTP status")))?,
      None => 200,
    };
    let body = body.unwrap_or_default();
    let mut headers: Vec<_> = headers
      .unwrap_or_default()
      .into_iter()
      .map(|(name, value)| (name.to_ascii_lowercase(), value))
      .collect();
    if let Some(value) = &content_type {
      headers.retain(|(name, _)| name != "content-type");
      headers.push(("content-type".into(), value.clone()));
    }
    if !body.is_empty() && !headers.iter().any(|(name, _)| name == "content-length") {
      headers.push(("content-length".into(), body.len().to_string()));
    }
    Ok(FulfillResponse {
      status,
      headers,
      body,
      content_type,
    })
  }
}

/// The headers of `response` under `own`. Its body is served as it was read,
/// decoded and of its own length, so what says otherwise is left out.
fn layered_headers(response: &crate::http_client::HttpResponse, own: Vec<(String, String)>) -> Vec<(String, String)> {
  let dropped = ["content-encoding", "content-length", "transfer-encoding"];
  let under = response.headers_object().into_iter().filter(|(name, _)| {
    !dropped.iter().any(|dropped| name.eq_ignore_ascii_case(dropped))
      && !own.iter().any(|(set, _)| name.eq_ignore_ascii_case(set))
  });
  let under: Vec<_> = under.collect();
  under.into_iter().chain(own).collect()
}

/// An intercepted request with metadata.
#[derive(Debug, Clone)]
pub struct InterceptedRequest {
  /// CDP Fetch request ID (needed for fulfill/continue/abort).
  pub request_id: String,
  /// Request URL.
  pub url: String,
  /// HTTP method.
  pub method: String,
  /// Request headers.
  pub headers: FxHashMap<String, String>,
  /// POST body (if any).
  pub post_data: Option<Vec<u8>>,
  /// What the page asked for it as.
  pub resource_type: crate::network::ResourceType,
}

/// Playwright: `route.fetch(options?: { headers?, maxRedirects?,
/// maxRetries?, method?, postData?, timeout?, url? })`. Each field, when
/// set, replaces what the intercepted request carries.
#[derive(Debug, Clone, Default)]
pub struct RouteFetchOptions {
  pub url: Option<String>,
  pub method: Option<String>,
  pub headers: Option<Vec<(String, String)>>,
  pub post_data: Option<Vec<u8>>,
  /// Redirects to follow; 0 follows none. 20 when unset.
  pub max_redirects: Option<u32>,
  /// Retries on a reset connection.
  pub max_retries: Option<u32>,
  /// Milliseconds for the whole request; 0 waits forever.
  pub timeout: Option<u64>,
}

impl InterceptedRequest {
  /// A handler reads no secret in the headers of its request. Those it hands
  /// back as it read them are sent as the page did.
  fn restore_redacted(&self, headers: &mut [(String, String)]) {
    for (name, value) in headers {
      if value == crate::secret_fill::REDACTED
        && let Some(sent) = self.header(name)
      {
        sent.clone_into(value);
      }
    }
  }

  /// The request to give the handlers when the browser never told of it.
  fn unannounced(&self) -> crate::network::Request {
    crate::network::Request::new(crate::network::RequestInit {
      id: self.request_id.clone(),
      url: self.url.clone(),
      method: self.method.clone(),
      resource_type: self.resource_type,
      is_navigation_request: false,
      post_data: self.post_data.clone(),
      headers: self.headers.clone(),
      frame_id: None,
      page_guid: None,
      redirected_from: None,
      timing: None,
      raw_headers_fn: None,
    })
  }

  /// The body as text. `None` without one, or where it is not UTF-8.
  #[must_use]
  pub fn post_data_text(&self) -> Option<&str> {
    std::str::from_utf8(self.post_data.as_deref()?).ok()
  }

  /// Look up a request header value case-insensitively.
  #[must_use]
  pub fn header(&self, name: &str) -> Option<&str> {
    if let Some(v) = self.headers.get(name) {
      return Some(v.as_str());
    }
    self
      .headers
      .iter()
      .find(|(k, _)| k.eq_ignore_ascii_case(name))
      .map(|(_, v)| v.as_str())
  }

  /// Extract the RFC 6454 origin of [`Self::url`], if parseable and non-opaque.
  #[must_use]
  pub fn origin(&self) -> Option<String> {
    let parsed = url::Url::parse(self.url.trim()).ok()?;
    let origin = parsed.origin().ascii_serialization();
    (origin != "null" && !origin.is_empty()).then_some(origin)
  }

  /// Send this request, with `options` layered over it, through
  /// `client`, which for a route is its context's request client: its
  /// cookies and defaults apply, as Playwright's `_innerFetch` applies
  /// them. `net_guard` is the caller's network policy, if it has one.
  /// [`Route::fetch`] is this for a handler in Rust.
  ///
  /// # Errors
  ///
  /// Returns an error if the request fails or the policy refuses it.
  pub async fn fetch_through(
    &self,
    client: &crate::http_client::HttpClient,
    options: RouteFetchOptions,
    net_guard: Option<crate::http_client::NetGuard>,
  ) -> crate::error::Result<crate::http_client::HttpResponse> {
    let given = options.headers.map(|mut headers| {
      self.restore_redacted(&mut headers);
      headers
    });
    let headers = given.unwrap_or_else(|| {
      // Drop the browser's `cookie` header when inheriting from the paused
      // request so the context's `HttpClient` attaches the authoritative
      // context cookies itself (Playwright's `_innerFetch` strips `cookie`
      // unless the caller explicitly supplied `headers`).
      self
        .headers
        .iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("cookie"))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
    });
    let request = crate::http_client::RequestOptions {
      method: Some(options.method.unwrap_or_else(|| self.method.clone())),
      headers: Some(crate::http_client::replayable_headers(headers)),
      data: options.post_data.or_else(|| self.post_data.clone()),
      max_redirects: options.max_redirects,
      max_retries: options.max_retries,
      timeout: options.timeout.map(std::time::Duration::from_millis),
      net_guard,
      ..Default::default()
    };
    client
      .fetch(options.url.as_deref().unwrap_or(&self.url))
      .options(request)
      .await
  }
}

/// What a second answer to one route is refused with, in Playwright's words.
pub const ALREADY_HANDLED: &str = "Route is already handled!";

/// A paused network request. The handler must call exactly one of
/// `fulfill()`, `continue_route()`, or `abort()` to resume the request.
///
/// For user routes (`fail_closed == false`), dropping without calling any method
/// continues the request unmodified (fail-open). For internal security/egress
/// routes (`fail_closed == true`), dropping without a decision (including on
/// handler panic) aborts the request with `"blockedbyclient"` (fail-closed).
pub struct Route {
  request: InterceptedRequest,
  announced: Option<crate::network::Request>,
  action_tx: Option<tokio::sync::oneshot::Sender<RouteAction>>,
  client: Option<crate::http_client::HttpClient>,
  net_guard: Option<crate::http_client::NetGuard>,
  fail_closed: bool,
  undecided: Option<std::sync::Arc<Undecided>>,
}

/// What a route was registered on.
#[doc(hidden)]
#[derive(Clone)]
pub enum RoutedOn {
  Page(crate::Page),
  Context(crate::BrowserContext),
}

impl RoutedOn {
  /// The page that sent `request`, `None` once it has closed.
  #[must_use]
  pub fn page_of(&self, request: &crate::network::Request) -> Option<crate::Page> {
    match self {
      Self::Page(page) => Some(page.clone()),
      Self::Context(context) => {
        let sender = request.page_guid()?;
        let mut pages = context.pages().into_iter();
        pages.find(|page| page.inner().page_guid() == sender)
      },
    }
  }
}

/// Holds a request whose route was dropped without a decision until the
/// handler is done: one that failed must not let the request out.
#[derive(Default)]
struct Undecided(std::sync::Mutex<Handling>);

enum Handling {
  Running(Option<tokio::sync::oneshot::Sender<RouteAction>>),
  Done,
}

impl Default for Handling {
  fn default() -> Self {
    Self::Running(None)
  }
}

impl Undecided {
  fn dropped(&self, request: tokio::sync::oneshot::Sender<RouteAction>) {
    let mut handling = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match &mut *handling {
      Handling::Running(held) => *held = Some(request),
      Handling::Done => {
        let _ = request.send(RouteAction::go());
      },
    }
  }

  fn done(&self, failed: bool) {
    let mut handling = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Handling::Running(Some(request)) = std::mem::replace(&mut *handling, Handling::Done) {
      let _ = request.send(if failed {
        AbortReason::Failed.into()
      } else {
        RouteAction::go()
      });
    }
  }
}

/// A handler that panicked is never done.
impl Drop for Undecided {
  fn drop(&mut self) {
    self.done(true);
  }
}

/// A closure given to `route` as the handler of a registration.
pub(crate) fn handler<R: crate::handler::Reply<M>, M>(
  handler: impl Fn(Route) -> R + Send + Sync + 'static,
) -> RouteHandler {
  std::sync::Arc::new(move |mut route| {
    let undecided = std::sync::Arc::new(Undecided::default());
    route.undecided = Some(std::sync::Arc::clone(&undecided));
    handler(route).finish("route", move |failed| undecided.done(failed));
  })
}

impl std::fmt::Debug for Route {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Route")
      .field("request", &self.request)
      .finish_non_exhaustive()
  }
}

impl Route {
  /// Create a new Route with its response channel (fail-open on drop).
  #[must_use]
  pub(crate) fn new(mut request: InterceptedRequest, action_tx: tokio::sync::oneshot::Sender<RouteAction>) -> Self {
    request.headers = crate::network::lowercase_names(&request.headers);
    Self {
      request,
      announced: None,
      action_tx: Some(action_tx),
      client: None,
      net_guard: None,
      fail_closed: false,
      undecided: None,
    }
  }

  /// Create a new Route that fails closed (`RouteAction::Abort("blockedbyclient")`)
  /// if dropped without an explicit decision (used for internal security/egress routes).
  #[must_use]
  pub(crate) fn new_fail_closed(
    mut request: InterceptedRequest,
    action_tx: tokio::sync::oneshot::Sender<RouteAction>,
  ) -> Self {
    request.headers = crate::network::lowercase_names(&request.headers);
    Self {
      request,
      announced: None,
      action_tx: Some(action_tx),
      client: None,
      net_guard: None,
      fail_closed: true,
      undecided: None,
    }
  }

  /// Context-level [`crate::http_client::NetGuard`] attached to this route, if any.
  #[must_use]
  pub const fn net_guard(&self) -> Option<&crate::http_client::NetGuard> {
    self.net_guard.as_ref()
  }

  /// Whether dropping this `Route` without resolving it aborts the request
  /// (`true`) instead of continuing unmodified (`false`).
  #[must_use]
  pub const fn is_fail_closed(&self) -> bool {
    self.fail_closed
  }

  /// Playwright: `route.fetch(options?): Promise<APIResponse>`. Sends the
  /// intercepted request, with the options set layered over it, through the
  /// registering context's request client, under its network policy.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame, route: Route) -> Result<()> {
  /// page
  ///   .route("**/api/user", |route| async move {
  ///     let answer = route.fetch().timeout(5_000).await?;
  ///     route.fulfill().response(&answer).header("x-seen", "yes").await
  ///   })
  ///   .await?;
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// Returns an error if the route came from no context, or the request
  /// fails or the policy refuses it.
  #[track_caller]
  pub fn fetch(&self) -> crate::action::Action<'_, RouteFetchOptions, crate::http_client::HttpResponse> {
    crate::action::Action::new(move |options| {
      Box::pin(async move {
        let client = self.fetch_client()?;
        self
          .request
          .fetch_through(&client, options, self.net_guard.clone())
          .await
      })
    })
  }

  /// The client [`Self::fetch`] sends through, for a caller that cannot
  /// hold the route across the request.
  ///
  /// # Errors
  ///
  /// Returns an error if the route came from no context.
  pub fn fetch_client(&self) -> crate::error::Result<crate::http_client::HttpClient> {
    self.client.clone().ok_or_else(|| {
      crate::error::FerriError::unsupported("route.fetch needs the browser context the route was registered in")
    })
  }

  /// Playwright: `route.request(): Request`, the one the page's `request`
  /// event tells of. It has no response yet.
  #[must_use]
  pub fn request(&self) -> crate::network::Request {
    let announced = self.announced.clone();
    announced.unwrap_or_else(|| self.request.unannounced())
  }

  /// The request as it was intercepted, with what was overridden since.
  #[doc(hidden)]
  #[must_use]
  pub fn intercepted(&self) -> &InterceptedRequest {
    &self.request
  }

  /// Resolve the request at once, as a binding layer does.
  #[doc(hidden)]
  pub fn answer(mut self, action: impl Into<RouteAction>) {
    if let Some(tx) = self.action_tx.take() {
      let _ = tx.send(action.into());
    }
  }

  fn verb<O: Default + Send + 'static>(
    self,
    run: impl FnOnce(O) -> futures::future::BoxFuture<'static, crate::error::Result<RouteAction>> + Send + 'static,
  ) -> crate::action::Action<'static, O, ()> {
    crate::action::Action::new(move |options| {
      let action = run(options);
      Box::pin(async move {
        self.answer(action.await?);
        Ok(())
      })
    })
  }

  /// Playwright: `route.fulfill(options?)`. Answer the request here.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(page: Page) -> Result<()> {
  /// page
  ///   .route("**/api/user", |route| {
  ///     route.fulfill().status(201).json(&serde_json::json!({ "name": "Ada" }))
  ///   })
  ///   .await?;
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// Returns an error for both a body and JSON, a file that cannot be read,
  /// a value without a JSON form, and a response disposed of.
  pub fn fulfill(self) -> crate::action::Action<'static, FulfillOptions, ()> {
    self.verb(|options: FulfillOptions| Box::pin(async move { options.resolve().await.map(RouteAction::Fulfill) }))
  }

  /// Playwright: `route.continue(options?)`. Send the request on, changed
  /// where an option says so.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(page: Page) -> Result<()> {
  /// page
  ///   .route("**/api/*", |route| route.continue_route().method("POST").post_data("{}"))
  ///   .await?;
  /// # Ok(())
  /// # }
  /// ```
  pub fn continue_route(self) -> crate::action::Action<'static, ContinueOverrides, ()> {
    self.verb(|overrides| Box::pin(std::future::ready(Ok(RouteAction::Continue(overrides)))))
  }

  /// Playwright: `route.fallback(options?)`. Leave the request, changed
  /// where an option says so, to the next handler that matches, or to the
  /// network when there is none.
  pub fn fallback(self) -> crate::action::Action<'static, ContinueOverrides, ()> {
    self.verb(|overrides| Box::pin(std::future::ready(Ok(RouteAction::Fallback(overrides)))))
  }

  /// Playwright: `route.abort(errorCode?)`. The page is told that the
  /// request failed, for `reason` where one is set.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(page: Page) -> Result<()> {
  /// page
  ///   .route("**/*.png", |route| route.abort().reason(AbortReason::BlockedByClient))
  ///   .await?;
  /// # Ok(())
  /// # }
  /// ```
  pub fn abort(self) -> crate::action::Action<'static, AbortOptions, ()> {
    self.verb(|options: AbortOptions| Box::pin(std::future::ready(Ok(options.reason.into()))))
  }

  /// Report that this handler's JS URL predicate did not match the
  /// request. Binding-layer use only (predicates are async JS calls, so
  /// they run inside the wrapped handler rather than the sync Rust
  /// matcher); the chain refunds the handler's `times` unit and
  /// continues to the next handler, mirroring Playwright where a
  /// predicate is evaluated during matching, before `willExpire`.
  #[doc(hidden)]
  pub fn reject_as_unmatched(self) {
    self.answer(RouteAction::PredicateRejected);
  }
}

impl Drop for Route {
  fn drop(&mut self) {
    let Some(tx) = self.action_tx.take() else { return };
    if self.fail_closed {
      let _ = tx.send(RouteAction::Abort("blockedbyclient".to_owned()));
    } else if let Some(undecided) = &self.undecided {
      undecided.dropped(tx);
    } else {
      let _ = tx.send(RouteAction::go());
    }
  }
}

/// Route handler function type.
/// Receives a `Route` object; must call one of `fulfill()`, `continue_route()`, or `abort()`.
/// Must be Send + Sync since it's called from async tasks.
pub type RouteHandler = std::sync::Arc<dyn Fn(Route) + Send + Sync>;

/// Async request adapter trait for external HTTP mock / proxy engines (such as
/// `ferrimock`) that want to plug directly into `page.route` / `context.route`.
///
/// Returning `Some(action)` resolves the intercepted request with that
/// [`RouteAction`]; returning `None` falls back to the next matching route
/// handler (or continues unmodified).
pub trait AsyncRouteAdapter: Send + Sync {
  fn handle<'a>(&'a self, request: &'a InterceptedRequest) -> futures::future::BoxFuture<'a, Option<RouteAction>>;
}

/// Adapt an [`AsyncRouteAdapter`] into a [`RouteHandler`] suitable for
/// [`crate::Page::route`] or [`crate::BrowserContext::route`].
#[must_use]
pub fn route_handler_from_adapter(adapter: std::sync::Arc<dyn AsyncRouteAdapter>) -> RouteHandler {
  std::sync::Arc::new(move |route: Route| {
    let adapter = std::sync::Arc::clone(&adapter);
    match tokio::runtime::Handle::try_current() {
      Ok(handle) => {
        handle.spawn(async move {
          let req = route.intercepted().clone();
          let action = adapter.handle(&req).await;
          route.answer(action.unwrap_or_else(|| RouteAction::Fallback(ContinueOverrides::default())));
        });
      },
      Err(_) => route.answer(RouteAction::pass()),
    }
  })
}

/// Which registration surface a route came from. Playwright keeps page
/// routes (`page._routes`) and context routes (`context._routes`) in
/// separate lists — page routes are consulted first, and
/// `page.unrouteAll` / `context.unrouteAll` each clear only their own
/// scope. ferridriver stores both in the page's single route list, so
/// the scope tag preserves those semantics.
///
/// Internal security/egress routes ([`Self::InternalGuard`] and
/// [`Self::InternalEgress`]) are attached automatically by
/// `BrowserContextOptions` (`navigation_policy`, `action_gate`,
/// `web_bot_auth`, `scoped_secrets` header bindings) and are immune to user
/// `unroute` / `unrouteAll` calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteScope {
  /// Registered via `page.route` / `page.routeFromHAR`.
  Page,
  /// Registered via `context.route` / `context.routeFromHAR` and fanned
  /// out to every page of the context.
  Context,
  /// Pre-route security guard (navigation policy, out-of-band `ActionGate`)
  /// executed before any user route handler.
  InternalGuard,
  /// Post-route egress transformer (RFC 9421 Web Bot Auth signing, blind
  /// secret header injection, post-rewrite policy verification) executed only
  /// on requests continuing to the network, never exposed to user routes.
  InternalEgress,
}

impl RouteScope {
  /// Whether this scope belongs to internal `BrowserContext` enforcement and
  /// must never be cleared by user `unroute` / `unrouteAll` calls.
  #[must_use]
  pub const fn is_internal(self) -> bool {
    matches!(self, Self::InternalGuard | Self::InternalEgress)
  }
}

/// A registered route: URL matcher + handler.
///
/// Matching delegates to [`crate::url_matcher::UrlMatcher::matches`]; equality
/// for `unroute` uses [`crate::url_matcher::UrlMatcher::equivalent`] so a
/// caller passing the same glob string later can retire the registration.
///
/// Cloning shares the `times` budget: a context-scoped route cloned onto
/// several pages consumes one context-wide counter, matching Playwright
/// where the context holds a single `RouteHandler` for all its pages.
#[derive(Clone)]
pub struct RegisteredRoute {
  /// Matcher that decides which URLs this route intercepts.
  pub matcher: crate::url_matcher::UrlMatcher,
  /// The handler function.
  pub handler: RouteHandler,
  /// Remaining number of times this handler may fire (Playwright `times`
  /// option). `None` means unlimited. Interior-mutable so the interception
  /// loop can decrement it without upgrading its read lock; a route whose
  /// counter has reached zero is skipped (and pruned opportunistically).
  pub remaining: Option<std::sync::Arc<std::sync::atomic::AtomicU32>>,
  /// Whether this registration is page- or context-scoped.
  pub scope: RouteScope,
  /// The request client of the registering page's context, which
  /// `route.fetch()` sends through.
  pub client: Option<crate::http_client::HttpClient>,
  /// Optional context-level network guard enforced on `route.fetch()`.
  pub net_guard: Option<crate::http_client::NetGuard>,
}

impl std::fmt::Debug for RegisteredRoute {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RegisteredRoute")
      .field("matcher", &self.matcher)
      .field("scope", &self.scope)
      .finish_non_exhaustive()
  }
}

/// Stable identity of a route handler closure. `route`'s caller keeps
/// the `RouteHandler` it passed, so it can name that exact registration
/// later — which is what `unroute(url, handler)` needs and what a
/// matcher alone cannot express.
#[must_use]
pub fn route_handler_id(handler: &RouteHandler) -> usize {
  std::sync::Arc::as_ptr(handler).cast::<()>() as usize
}

impl RegisteredRoute {
  /// Whether the matcher takes `url`. A predicate that panics does not,
  /// except a guard's, which has to stop what it could not judge.
  fn takes(&self, url: &str) -> bool {
    let guards = matches!(self.scope, RouteScope::InternalGuard | RouteScope::InternalEgress);
    crate::callback::contained(|| self.matcher.matches(url)).unwrap_or(guards)
  }

  /// Build a page-scoped registration, optionally limited to `times`
  /// invocations.
  #[must_use]
  pub fn new(matcher: crate::url_matcher::UrlMatcher, handler: RouteHandler, times: Option<u32>) -> Self {
    Self::scoped(matcher, handler, times, RouteScope::Page)
  }

  /// Build a context-scoped registration. Clones of the returned value
  /// share one `times` budget across every page they are installed on.
  #[must_use]
  pub fn context_scoped(matcher: crate::url_matcher::UrlMatcher, handler: RouteHandler, times: Option<u32>) -> Self {
    Self::scoped(matcher, handler, times, RouteScope::Context)
  }

  /// Build an internal pre-route guard registration (unlimited lifetime,
  /// immune to user `unroute` / `unrouteAll`).
  #[must_use]
  pub fn internal_guard(matcher: crate::url_matcher::UrlMatcher, handler: RouteHandler) -> Self {
    Self::scoped(matcher, handler, None, RouteScope::InternalGuard)
  }

  /// Build an internal post-route egress transformer registration (runs only
  /// when continuing to the network, immune to user `unroute` / `unrouteAll`).
  #[must_use]
  pub fn internal_egress(matcher: crate::url_matcher::UrlMatcher, handler: RouteHandler) -> Self {
    Self::scoped(matcher, handler, None, RouteScope::InternalEgress)
  }

  fn scoped(
    matcher: crate::url_matcher::UrlMatcher,
    handler: RouteHandler,
    times: Option<u32>,
    scope: RouteScope,
  ) -> Self {
    Self {
      matcher,
      handler,
      remaining: times.map(|t| std::sync::Arc::new(std::sync::atomic::AtomicU32::new(t))),
      scope,
      client: None,
      net_guard: None,
    }
  }

  /// The request client `route.fetch()` uses for requests this route
  /// intercepts.
  #[must_use]
  pub fn with_client(mut self, client: Option<crate::http_client::HttpClient>) -> Self {
    self.client = client;
    self
  }

  /// Context-level [`crate::http_client::NetGuard`] attached to routes fired by
  /// this registration.
  #[must_use]
  pub fn with_net_guard(mut self, net_guard: Option<crate::http_client::NetGuard>) -> Self {
    self.net_guard = net_guard;
    self
  }

  /// Whether this route may still fire (unlimited, or counter > 0).
  #[must_use]
  pub fn live(&self) -> bool {
    self
      .remaining
      .as_ref()
      .is_none_or(|c| c.load(std::sync::atomic::Ordering::Acquire) > 0)
  }

  /// Stable identity of the underlying handler closure — used by the
  /// chain driver to skip handlers that already ran for this request,
  /// and by `unroute(url, handler)` to remove exactly the registration
  /// a caller names rather than every route sharing its matcher.
  #[must_use]
  pub fn handler_id(&self) -> usize {
    route_handler_id(&self.handler)
  }
}

/// Whether any live route matches `url` — cheap pre-check the backend
/// interception loops run before parsing the full request payload.
#[must_use]
pub(crate) fn any_matching_route(routes: &[RegisteredRoute], url: &str) -> bool {
  let url = url.split_once('#').map_or(url, |(request_url, _)| request_url);
  routes.iter().any(|r| r.live() && r.takes(url))
}

/// Take away the routes of `scope` for `matcher`, only that of `handler_id`
/// when there is one. Internal routes are not the caller's to take.
pub(crate) fn remove_routes(
  routes: &mut Vec<RegisteredRoute>,
  matcher: &crate::url_matcher::UrlMatcher,
  scope: RouteScope,
  handler_id: Option<usize>,
) {
  if !scope.is_internal() {
    routes.retain(|route| {
      route.scope != scope
        || !route.matcher.equivalent(matcher)
        || handler_id.is_some_and(|id| route.handler_id() != id)
    });
  }
}

/// Take away every route of `scope`, or all but the internal ones.
pub(crate) fn remove_all_routes(routes: &mut Vec<RegisteredRoute>, scope: Option<RouteScope>) {
  match scope {
    Some(scope) if scope.is_internal() => {},
    Some(scope) => routes.retain(|route| route.scope != scope),
    None => routes.retain(|route| route.scope.is_internal()),
  }
}

/// Select the next live route matching `url` in Playwright precedence
/// order — page-scoped registrations first, context-scoped after, newest
/// first within each scope (Playwright `unshift`s new handlers and scans
/// in order; our lists append, so precedence scans in reverse) — skipping
/// handlers already consulted for this request. Consumes one unit of the
/// selected route's `times` budget (Playwright removes an expiring
/// handler *before* invoking it) and prunes it once exhausted.
fn take_next_handler(routes: &mut Vec<RegisteredRoute>, url: &str, tried: &[usize]) -> Option<PickedRoute> {
  let pick = |scope: RouteScope, routes: &Vec<RegisteredRoute>| {
    routes
      .iter()
      .enumerate()
      .rev()
      .find(|(_, r)| r.scope == scope && r.live() && !tried.contains(&r.handler_id()) && r.takes(url))
      .map(|(i, _)| i)
  };
  let idx = pick(RouteScope::Page, routes).or_else(|| pick(RouteScope::Context, routes))?;
  let handler = std::sync::Arc::clone(&routes[idx].handler);
  let client = routes[idx].client.clone();
  let net_guard = routes[idx].net_guard.clone();
  let id = routes[idx].handler_id();
  let budget = routes[idx].remaining.clone();
  let exhausted = routes[idx].remaining.as_ref().is_some_and(|c| {
    c.try_update(
      std::sync::atomic::Ordering::AcqRel,
      std::sync::atomic::Ordering::Acquire,
      |n| n.checked_sub(1),
    )
    .map_or(true, |prev| prev <= 1)
  });
  let removed = exhausted.then(|| routes.remove(idx));
  Some(PickedRoute {
    internal: false,
    handler,
    client,
    net_guard,
    id,
    index: idx,
    budget,
    removed,
  })
}

/// One selected route registration plus what [`run_route_chain`] needs
/// to refund the consumed `times` unit when the handler's JS predicate
/// reports the request as unmatched.
struct PickedRoute {
  /// A handler of our own, not one the user registered.
  internal: bool,
  handler: RouteHandler,
  client: Option<crate::http_client::HttpClient>,
  net_guard: Option<crate::http_client::NetGuard>,
  id: usize,
  /// Original position in the route list, for reinstating a route that
  /// was pruned on (what turned out to be a phantom) exhaustion.
  index: usize,
  budget: Option<std::sync::Arc<std::sync::atomic::AtomicU32>>,
  /// The registration removed on exhaustion — held so a predicate
  /// rejection can put it back.
  removed: Option<RegisteredRoute>,
}

impl PickedRoute {
  /// What the handler decides on `request`. A handler of our own that never
  /// decides blocks it, one of the user lets it go on.
  async fn offer(&self, request: &InterceptedRequest, announced: &crate::network::Request) -> RouteAction {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut route = if self.internal {
      Route::new_fail_closed(request.clone(), tx)
    } else {
      Route::new(request.clone(), tx)
    };
    route.announced = Some(announced.clone());
    route.client = self.client.clone();
    route.net_guard = self.net_guard.clone();
    // Unwinding drops the route, which answers as for one never decided.
    let _ = crate::callback::contained(|| (self.handler)(route));
    rx.await.unwrap_or_else(|_| {
      if self.internal {
        RouteAction::Abort("blockedbyclient".to_owned())
      } else {
        RouteAction::go()
      }
    })
  }
}

/// Take on what a handler overrode, and return it as it goes to the network.
fn changed(
  request: &mut InterceptedRequest,
  announced: &crate::network::Request,
  mut overrides: ContinueOverrides,
) -> ContinueOverrides {
  announced.apply_overrides(overrides.clone());
  if let Some(mut headers) = overrides.headers.take() {
    request.restore_redacted(&mut headers);
    overrides.headers = Some(crate::network::overridden(&request.headers, headers));
  }
  apply_overrides(request, &overrides);
  overrides
}

/// Apply fallback overrides to the request view the next handler sees.
fn apply_overrides(request: &mut InterceptedRequest, overrides: &ContinueOverrides) {
  if let Some(url) = &overrides.url {
    request.url.clone_from(url);
  }
  if let Some(method) = &overrides.method {
    request.method.clone_from(method);
  }
  if let Some(headers) = &overrides.headers {
    request.headers = headers.iter().cloned().collect();
  }
  if let Some(body) = &overrides.post_data {
    request.post_data = Some(body.clone());
  }
}

fn take_next_internal_handler(
  routes: &[RegisteredRoute],
  scope: RouteScope,
  url: &str,
  tried: &[usize],
) -> Option<PickedRoute> {
  let (idx, route) = routes
    .iter()
    .enumerate()
    .find(|(_, r)| r.scope == scope && r.live() && !tried.contains(&r.handler_id()) && r.takes(url))?;
  Some(PickedRoute {
    internal: true,
    handler: std::sync::Arc::clone(&route.handler),
    client: route.client.clone(),
    net_guard: route.net_guard.clone(),
    id: route.handler_id(),
    index: idx,
    budget: None,
    removed: None,
  })
}

/// Drive the full handler chain for one intercepted request and return
/// the terminal action to execute against the wire. Mirrors Playwright's
/// `Page._onRoute` → `BrowserContext._onRoute` walk, bracketed by internal
/// context-level security/egress hooks:
///
/// 1. [`RouteScope::InternalGuard`] handlers run first in registration order
///    (navigation policy, out-of-band `ActionGate`). An `Abort` or `Fulfill`
///    terminates immediately before any user route sees the request.
/// 2. User handlers run in Playwright precedence order (`Page` before
///    `Context`, newest first within each), with full `times` and `fallback`
///    semantics.
/// 3. [`RouteScope::InternalEgress`] handlers run in registration order **only**
///    when the user phase yields `RouteAction::Continue` — operating against the
///    final effective `(url, method, headers)` so RFC 9421 signing, blind secret
///    headers, and post-rewrite navigation checks never leak to user route
///    handlers or mocked fulfillments.
pub async fn run_route_chain(
  routes: &tokio::sync::RwLock<Vec<RegisteredRoute>>,
  request: InterceptedRequest,
) -> RouteAction {
  route_request(routes, request, None).await
}

/// [`run_route_chain`] for the request the page's `request` event tells of,
/// if there is one. It takes on what 1 and 2 override, and nothing of 3.
pub(crate) async fn route_request(
  routes: &tokio::sync::RwLock<Vec<RegisteredRoute>>,
  mut request: InterceptedRequest,
  announced: Option<crate::network::Request>,
) -> RouteAction {
  request.url = crate::network::without_fragment(request.url);
  let announced = announced.unwrap_or_else(|| request.unannounced());
  announced.begin_route();
  let mut accumulated = ContinueOverrides::default();

  // Phase 1: internal pre-route security guards (registration order).
  let mut tried_guards: Vec<usize> = Vec::new();
  loop {
    let picked = {
      let guard = routes.read().await;
      take_next_internal_handler(&guard, RouteScope::InternalGuard, &request.url, &tried_guards)
    };
    let Some(picked) = picked else {
      break;
    };
    tried_guards.push(picked.id);
    match picked.offer(&request, &announced).await {
      RouteAction::Fallback(overrides) | RouteAction::Continue(overrides) => {
        let overrides = changed(&mut request, &announced, overrides);
        accumulated = overrides.over(&accumulated);
      },
      RouteAction::PredicateRejected => {},
      terminal @ (RouteAction::Abort(_) | RouteAction::Fulfill(_)) => return terminal,
    }
  }

  // Phase 2: user page-scoped and context-scoped handlers.
  let mut tried: Vec<usize> = Vec::new();
  let final_continue = loop {
    let picked = {
      let mut guard = routes.write().await;
      take_next_handler(&mut guard, &request.url, &tried)
    };
    let Some(picked) = picked else {
      break accumulated;
    };
    tried.push(picked.id);
    match picked.offer(&request, &announced).await {
      RouteAction::Fallback(overrides) => {
        let overrides = changed(&mut request, &announced, overrides);
        accumulated = overrides.over(&accumulated);
      },
      RouteAction::PredicateRejected => {
        // The JS predicate did not match, so the handler never really
        // fired: refund its `times` unit and reinstate the registration
        // if the phantom consumption pruned it. Playwright never charges
        // in the first place (predicates run during matching).
        let mut guard = routes.write().await;
        if let Some(budget) = &picked.budget {
          budget.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        if let Some(route) = picked.removed {
          let at = picked.index.min(guard.len());
          guard.insert(at, route);
        }
      },
      RouteAction::Continue(overrides) => {
        let overrides = changed(&mut request, &announced, overrides);
        break overrides.over(&accumulated);
      },
      terminal => return terminal,
    }
  };

  // Phase 3: internal egress transformers (signing, blind credential headers,
  // post-rewrite policy verification) — only on requests continuing to the wire.
  let mut egress_overrides = final_continue;
  let mut tried_egress: Vec<usize> = Vec::new();
  loop {
    let picked = {
      let guard = routes.read().await;
      take_next_internal_handler(&guard, RouteScope::InternalEgress, &request.url, &tried_egress)
    };
    let Some(picked) = picked else {
      return RouteAction::Continue(egress_overrides);
    };
    tried_egress.push(picked.id);
    match picked.offer(&request, &announced).await {
      RouteAction::Fallback(overrides) | RouteAction::Continue(overrides) => {
        apply_overrides(&mut request, &overrides);
        egress_overrides = overrides.over(&egress_overrides);
      },
      RouteAction::PredicateRejected => {},
      terminal @ (RouteAction::Abort(_) | RouteAction::Fulfill(_)) => return terminal,
    }
  }
}

/// Sniff a fulfilled body's MIME type when the handler supplied no
/// `contentType` and no `content-type` header.
///
/// Chromium and Firefox receive our fulfilled response without a
/// content-type header and run WHATWG MIME sniffing on the bytes, so an
/// HTML body renders as HTML. `WebKit`'s `Network.interceptRequestWithResponse`
/// takes an explicit `mimeType` instead and never sniffs (Playwright
/// hardcodes `text/plain` there and diverges from its own Chromium
/// behavior). Running the sniffing step ourselves keeps fulfill
/// semantics identical across backends.
///
/// Implements the "identifying a resource's computed MIME type" HTML
/// patterns from <https://mimesniff.spec.whatwg.org/#identifying-a-resource-with-an-unknown-mime-type>:
/// optional leading whitespace, a known tag pattern, then a
/// tag-terminating byte (space or `>`). Falls back to `text/plain`.
#[must_use]
pub(crate) fn sniff_content_type(body: &[u8]) -> &'static str {
  const HTML_PATTERNS: &[&str] = &[
    "<!DOCTYPE HTML",
    "<HTML",
    "<HEAD",
    "<SCRIPT",
    "<IFRAME",
    "<H1",
    "<DIV",
    "<FONT",
    "<TABLE",
    "<A",
    "<STYLE",
    "<TITLE",
    "<B",
    "<BODY",
    "<BR",
    "<P",
    "<!--",
  ];
  let trimmed = body
    .iter()
    .position(|b| !matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' '))
    .map_or(&[][..], |start| &body[start..]);
  for pattern in HTML_PATTERNS {
    let plen = pattern.len();
    if trimmed.len() > plen
      && trimmed[..plen].eq_ignore_ascii_case(pattern.as_bytes())
      && matches!(trimmed[plen], b' ' | b'>')
    {
      return "text/html";
    }
    // A comment pattern is complete without a terminating byte.
    if *pattern == "<!--" && trimmed.len() >= plen && trimmed[..plen].eq_ignore_ascii_case(pattern.as_bytes()) {
      return "text/html";
    }
  }
  "text/plain"
}

/// HTTP status text for common status codes.
#[must_use]
pub fn status_text(code: u16) -> &'static str {
  match code {
    201 => "Created",
    204 => "No Content",
    301 => "Moved Permanently",
    302 => "Found",
    304 => "Not Modified",
    400 => "Bad Request",
    401 => "Unauthorized",
    403 => "Forbidden",
    404 => "Not Found",
    405 => "Method Not Allowed",
    500 => "Internal Server Error",
    502 => "Bad Gateway",
    503 => "Service Unavailable",
    // 200 and all unknown codes default to "OK"
    _ => "OK",
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn headers_only_the_browser_may_set_stay_as_they_were() {
    let mut request = sample_request();
    request.headers = [("Host", "example.com"), ("Cookie", "a=1"), ("accept", "*/*")]
      .map(|(name, value)| (name.to_owned(), value.to_owned()))
      .into_iter()
      .collect();
    let of = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let given = vec![of("X-By", "one"), of("cookie", "b=2"), of("x-by", "two")];
    let handler: RouteHandler = std::sync::Arc::new(move |route: Route| {
      route.answer(RouteAction::Continue(ContinueOverrides {
        headers: Some(given.clone()),
        ..Default::default()
      }));
    });
    let routes = tokio::sync::RwLock::new(vec![RegisteredRoute::new(any_matcher(), handler, None)]);
    let RouteAction::Continue(overrides) = run_route_chain(&routes, request).await else {
      panic!("the request goes on");
    };
    let mut headers = overrides.headers.unwrap();
    headers.sort();
    assert_eq!(
      headers,
      [of("Cookie", "a=1"), of("Host", "example.com"), of("x-by", "two")]
    );
  }

  #[tokio::test]
  async fn a_secret_is_hidden_from_a_handler_and_sent_as_it_was() {
    let mut store = crate::secret_fill::ScopedSecretStore::new();
    store.insert("API_TOKEN", "tok-secret-8888", vec!["https://example.com".to_owned()]);
    let secrets = std::sync::Arc::new(arc_swap::ArcSwapOption::from_pointee(store));
    let sent = "Bearer tok-secret-8888";
    let mut request = sample_request();
    request.headers.insert("Authorization".into(), sent.into());
    let init = crate::network::RequestInit {
      id: request.request_id.clone(),
      url: request.url.clone(),
      method: request.method.clone(),
      resource_type: request.resource_type,
      is_navigation_request: false,
      post_data: None,
      headers: request.headers.clone(),
      frame_id: None,
      page_guid: None,
      redirected_from: None,
      timing: None,
      raw_headers_fn: None,
    };
    let announced = crate::network::Request::with_secrets(init, Some(secrets));
    let forward: RouteHandler = std::sync::Arc::new(|route: Route| {
      let mut headers: Vec<_> = route.request().headers().into_iter().collect();
      assert!(headers.iter().all(|(_, value)| !value.contains("8888")), "{headers:?}");
      headers.push(("x-copy".into(), "tok-secret-8888".into()));
      route.answer(RouteAction::Continue(ContinueOverrides {
        headers: Some(headers),
        ..Default::default()
      }));
    });
    let routes = tokio::sync::RwLock::new(vec![RegisteredRoute::new(any_matcher(), forward, None)]);
    let RouteAction::Continue(overrides) = route_request(&routes, request, Some(announced.clone())).await else {
      panic!("the request goes on");
    };
    let headers = overrides.headers.unwrap();
    assert!(headers.contains(&("authorization".into(), sent.into())), "{headers:?}");
    let shown = announced.headers();
    assert_eq!(shown["authorization"], "[REDACTED]");
    assert_eq!(shown["x-copy"], "[REDACTED]");
  }

  #[tokio::test]
  async fn fulfillment_preserves_null_and_rejects_conflicting_bodies() {
    let response = FulfillOptions {
      json: Some(serde_json::Value::Null),
      ..Default::default()
    }
    .resolve()
    .await
    .unwrap();
    assert_eq!(response.body, b"null");
    assert_eq!(response.headers, vec![("content-length".into(), "4".into())]);
    let error = FulfillOptions {
      json: Some(serde_json::Value::Null),
      body: Some(vec![]),
      ..Default::default()
    }
    .resolve()
    .await
    .unwrap_err();
    assert!(error.to_string().contains("Can specify either body or json"));
  }

  #[tokio::test]
  async fn fulfillment_normalizes_headers_and_overrides_content_type() {
    let response = FulfillOptions {
      status: Some(201),
      body: Some(vec![0, 128, 255]),
      content_type: Some("application/octet-stream".into()),
      headers: Some(vec![
        ("Content-Type".into(), "wrong".into()),
        ("X-Example".into(), "yes".into()),
      ]),
      ..Default::default()
    }
    .resolve()
    .await
    .unwrap();
    assert_eq!(response.status, 201);
    assert_eq!(response.body, [0, 128, 255]);
    assert_eq!(
      response.headers,
      vec![
        ("x-example".into(), "yes".into()),
        ("content-type".into(), "application/octet-stream".into()),
        ("content-length".into(), "3".into())
      ]
    );
  }

  #[tokio::test]
  async fn fulfillment_reports_unreadable_files() {
    let directory = tempfile::tempdir().unwrap();
    let error = FulfillOptions {
      path: Some(directory.path().join("missing.css")),
      ..Default::default()
    }
    .resolve()
    .await
    .unwrap_err();
    assert!(error.to_string().contains("missing.css"));
  }

  #[test]
  fn sniff_html_bodies() {
    assert_eq!(sniff_content_type(b"<!doctype html><body>x</body>"), "text/html");
    assert_eq!(sniff_content_type(b"<HTML><head></head></HTML>"), "text/html");
    assert_eq!(sniff_content_type(b"  \r\n\t<html lang=\"en\">"), "text/html");
    assert_eq!(sniff_content_type(b"<!-- comment page -->"), "text/html");
    assert_eq!(sniff_content_type(b"<DIV class='x'>y</DIV>"), "text/html");
  }

  #[test]
  fn sniff_non_html_bodies_default_to_text_plain() {
    assert_eq!(sniff_content_type(b"plain body"), "text/plain");
    assert_eq!(sniff_content_type(b"{\"json\": true}"), "text/plain");
    // `<htmlx` has no tag-terminating byte after the pattern.
    assert_eq!(sniff_content_type(b"<htmlx>"), "text/plain");
    assert_eq!(sniff_content_type(b""), "text/plain");
  }

  fn sample_request() -> InterceptedRequest {
    let mut headers = FxHashMap::default();
    headers.insert("x-from".to_string(), "test".to_string());
    InterceptedRequest {
      request_id: "req-1".to_string(),
      url: "https://example.com/api".to_string(),
      method: "POST".to_string(),
      headers,
      post_data: Some("hello".into()),
      resource_type: crate::network::ResourceType::Fetch,
    }
  }

  #[tokio::test]
  async fn fallback_sends_fallback_action_with_overrides() {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let route = Route::new(sample_request(), tx);
    route.answer(RouteAction::Fallback(ContinueOverrides {
      method: Some("PUT".to_string()),
      ..Default::default()
    }));
    match rx.await.expect("route action") {
      RouteAction::Fallback(o) => assert_eq!(o.method.as_deref(), Some("PUT")),
      other => panic!("expected Fallback, got {other:?}"),
    }
  }

  fn any_matcher() -> crate::url_matcher::UrlMatcher {
    crate::url_matcher::UrlMatcher::any()
  }

  fn fulfill_with_body(body: &'static str) -> RouteHandler {
    std::sync::Arc::new(move |route: Route| {
      route.answer(FulfillResponse {
        body: body.as_bytes().to_vec(),
        ..Default::default()
      });
    })
  }

  fn fulfilled_body(action: &RouteAction) -> &str {
    match action {
      RouteAction::Fulfill(resp) => std::str::from_utf8(&resp.body).expect("utf8 body"),
      other => panic!("expected Fulfill, got {other:?}"),
    }
  }

  #[tokio::test]
  async fn chain_picks_newest_registration_first() {
    let routes = tokio::sync::RwLock::new(vec![
      RegisteredRoute::new(any_matcher(), fulfill_with_body("old"), None),
      RegisteredRoute::new(any_matcher(), fulfill_with_body("new"), None),
    ]);
    let action = run_route_chain(&routes, sample_request()).await;
    assert_eq!(fulfilled_body(&action), "new");
  }

  #[tokio::test]
  async fn chain_prefers_page_scope_over_newer_context_scope() {
    let routes = tokio::sync::RwLock::new(vec![
      RegisteredRoute::new(any_matcher(), fulfill_with_body("page"), None),
      RegisteredRoute::context_scoped(any_matcher(), fulfill_with_body("context"), None),
    ]);
    let action = run_route_chain(&routes, sample_request()).await;
    assert_eq!(fulfilled_body(&action), "page");
  }

  #[tokio::test]
  async fn fallback_reaches_next_handler_with_overridden_request() {
    let seen_method = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let seen = std::sync::Arc::clone(&seen_method);
    let older: RouteHandler = std::sync::Arc::new(move |route: Route| {
      *seen.lock().expect("lock") = route.intercepted().method.clone();
      route.answer(FulfillResponse::default());
    });
    let newer: RouteHandler = std::sync::Arc::new(|route: Route| {
      route.answer(RouteAction::Fallback(ContinueOverrides {
        method: Some("PATCH".to_string()),
        ..Default::default()
      }));
    });
    let routes = tokio::sync::RwLock::new(vec![
      RegisteredRoute::new(any_matcher(), older, None),
      RegisteredRoute::new(any_matcher(), newer, None),
    ]);
    let action = run_route_chain(&routes, sample_request()).await;
    assert!(matches!(action, RouteAction::Fulfill(_)));
    assert_eq!(*seen_method.lock().expect("lock"), "PATCH");
  }

  #[tokio::test]
  async fn unclaimed_chain_continues_with_accumulated_overrides() {
    let only: RouteHandler = std::sync::Arc::new(|route: Route| {
      route.answer(RouteAction::Fallback(ContinueOverrides {
        method: Some("PUT".to_string()),
        ..Default::default()
      }));
    });
    let routes = tokio::sync::RwLock::new(vec![RegisteredRoute::new(any_matcher(), only, None)]);
    let action = run_route_chain(&routes, sample_request()).await;
    match action {
      RouteAction::Continue(o) => assert_eq!(o.method.as_deref(), Some("PUT")),
      other => panic!("expected Continue, got {other:?}"),
    }
  }

  #[tokio::test]
  async fn terminal_continue_merges_over_accumulated_fallback_overrides() {
    let older: RouteHandler = std::sync::Arc::new(|route: Route| {
      route.answer(RouteAction::Continue(ContinueOverrides {
        headers: Some(vec![("x-late".to_string(), "1".to_string())]),
        ..Default::default()
      }));
    });
    let newer: RouteHandler = std::sync::Arc::new(|route: Route| {
      route.answer(RouteAction::Fallback(ContinueOverrides {
        method: Some("PUT".to_string()),
        ..Default::default()
      }));
    });
    let routes = tokio::sync::RwLock::new(vec![
      RegisteredRoute::new(any_matcher(), older, None),
      RegisteredRoute::new(any_matcher(), newer, None),
    ]);
    let action = run_route_chain(&routes, sample_request()).await;
    match action {
      RouteAction::Continue(o) => {
        assert_eq!(o.method.as_deref(), Some("PUT"));
        assert_eq!(
          o.headers.as_deref(),
          Some(&[("x-late".to_string(), "1".to_string())][..])
        );
      },
      other => panic!("expected Continue, got {other:?}"),
    }
  }

  #[tokio::test]
  async fn times_budget_consumed_even_when_handler_falls_back() {
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let calls2 = std::sync::Arc::clone(&calls);
    let limited: RouteHandler = std::sync::Arc::new(move |route: Route| {
      calls2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
      route.answer(RouteAction::pass());
    });
    let routes = tokio::sync::RwLock::new(vec![RegisteredRoute::new(any_matcher(), limited, Some(1))]);
    let first = run_route_chain(&routes, sample_request()).await;
    assert!(matches!(first, RouteAction::Continue(_)));
    let second = run_route_chain(&routes, sample_request()).await;
    assert!(matches!(second, RouteAction::Continue(_)));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(routes.read().await.is_empty(), "exhausted route should be pruned");
  }

  #[tokio::test]
  async fn cloned_context_route_shares_times_budget_across_lists() {
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let calls2 = std::sync::Arc::clone(&calls);
    let handler: RouteHandler = std::sync::Arc::new(move |route: Route| {
      calls2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
      route.answer(FulfillResponse::default());
    });
    let shared = RegisteredRoute::context_scoped(any_matcher(), handler, Some(1));
    let page_a = tokio::sync::RwLock::new(vec![shared.clone()]);
    let page_b = tokio::sync::RwLock::new(vec![shared]);
    let first = run_route_chain(&page_a, sample_request()).await;
    assert!(matches!(first, RouteAction::Fulfill(_)));
    let second = run_route_chain(&page_b, sample_request()).await;
    assert!(
      matches!(second, RouteAction::Continue(_)),
      "budget spent on page A must exhaust the clone on page B"
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
  }

  #[tokio::test]
  async fn predicate_rejection_refunds_times_budget() {
    // A `times: 1` route whose JS predicate rejects the first request
    // must still fire for the second (Playwright evaluates predicates
    // during matching, before the budget is consumed).
    let accept = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let accept2 = std::sync::Arc::clone(&accept);
    let fulfilled = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let fulfilled2 = std::sync::Arc::clone(&fulfilled);
    let handler: RouteHandler = std::sync::Arc::new(move |route: Route| {
      if accept2.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
        route.reject_as_unmatched();
      } else {
        fulfilled2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        route.answer(FulfillResponse::default());
      }
    });
    let routes = tokio::sync::RwLock::new(vec![RegisteredRoute::new(any_matcher(), handler, Some(1))]);
    let first = run_route_chain(&routes, sample_request()).await;
    assert!(
      matches!(first, RouteAction::Continue(_)),
      "predicate-rejected request continues unrouted"
    );
    assert_eq!(
      routes.read().await.len(),
      1,
      "rejected predicate must not consume the times budget"
    );
    let second = run_route_chain(&routes, sample_request()).await;
    assert!(matches!(second, RouteAction::Fulfill(_)));
    assert_eq!(fulfilled.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(
      routes.read().await.is_empty(),
      "the real invocation consumes the budget and prunes"
    );
  }

  #[test]
  fn network_request_carries_interception_fields() {
    let (tx, _rx) = tokio::sync::oneshot::channel();
    let route = Route::new(sample_request(), tx);
    let req = route.request();
    assert_eq!(req.url(), "https://example.com/api");
    assert_eq!(req.method(), "POST");
    assert_eq!(req.resource_type(), "fetch");
    assert_eq!(req.post_data().as_deref(), Some("hello"));
    assert!(!req.is_navigation_request());
  }

  #[tokio::test]
  async fn fulfill_response_constructors_and_route_helpers() {
    #[derive(serde::Serialize)]
    struct Payload {
      ok: bool,
      count: u32,
    }

    let json = FulfillResponse::json(&Payload { ok: true, count: 3 })
      .unwrap()
      .with_status(201)
      .with_header("x-test", "1");
    assert_eq!(json.status, 201);
    assert_eq!(json.content_type.as_deref(), Some("application/json"));
    assert_eq!(
      serde_json::from_slice::<serde_json::Value>(&json.body).unwrap(),
      serde_json::json!({ "ok": true, "count": 3 })
    );
    assert!(json.effective_headers().iter().any(|(k, v)| k == "x-test" && v == "1"));

    let text = FulfillResponse::text("hello");
    assert_eq!(text.status, 200);
    assert_eq!(text.body, b"hello");
    assert_eq!(text.content_type.as_deref(), Some("text/plain; charset=utf-8"));

    let html = FulfillResponse::html("<h1>hi</h1>");
    assert_eq!(html.status, 200);
    assert_eq!(html.body, b"<h1>hi</h1>");
    assert_eq!(html.content_type.as_deref(), Some("text/html; charset=utf-8"));

    let empty = FulfillResponse::status(204);
    assert_eq!(empty.status, 204);
    assert_eq!(empty.body, b"");

    let (tx, rx) = tokio::sync::oneshot::channel();
    Route::new(sample_request(), tx)
      .fulfill()
      .json(&Payload { ok: true, count: 7 })
      .await
      .unwrap();
    match rx.await.unwrap() {
      RouteAction::Fulfill(resp) => {
        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type.as_deref(), Some("application/json"));
        assert_eq!(
          serde_json::from_slice::<serde_json::Value>(&resp.body).unwrap(),
          serde_json::json!({ "ok": true, "count": 7 })
        );
      },
      other => panic!("expected Fulfill, got {other:?}"),
    }

    let (tx, rx) = tokio::sync::oneshot::channel();
    Route::new(sample_request(), tx).continue_route().await.unwrap();
    assert!(matches!(rx.await.unwrap(), RouteAction::Continue(_)));

    let (tx, rx) = tokio::sync::oneshot::channel();
    Route::new(sample_request(), tx).abort().await.unwrap();
    match rx.await.unwrap() {
      RouteAction::Abort(reason) => assert_eq!(reason, "failed"),
      other => panic!("expected Abort, got {other:?}"),
    }
  }

  #[tokio::test]
  async fn internal_guard_runs_before_user_routes_and_egress_runs_only_on_continue() {
    let user_saw_secret = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let user_saw_secret_clone = std::sync::Arc::clone(&user_saw_secret);

    let egress: RouteHandler = std::sync::Arc::new(|route: Route| {
      let mut hdrs: Vec<(String, String)> = route
        .intercepted()
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
      hdrs.push(("authorization".to_owned(), "Bearer blind-secret".to_owned()));
      route.answer(RouteAction::Fallback(ContinueOverrides {
        headers: Some(hdrs),
        ..Default::default()
      }));
    });

    let user: RouteHandler = std::sync::Arc::new(move |route: Route| {
      if route.intercepted().header("authorization").is_some() {
        user_saw_secret_clone.store(true, std::sync::atomic::Ordering::SeqCst);
      }
      route.answer(RouteAction::go());
    });

    let routes = tokio::sync::RwLock::new(vec![
      RegisteredRoute::new(any_matcher(), user, None),
      RegisteredRoute::internal_egress(any_matcher(), egress),
    ]);

    let action = run_route_chain(&routes, sample_request()).await;
    assert!(
      !user_saw_secret.load(std::sync::atomic::Ordering::SeqCst),
      "user route must NEVER observe internal egress secret headers"
    );
    match action {
      RouteAction::Continue(overrides) => {
        let hdrs = overrides.headers.expect("egress injected headers");
        assert!(
          hdrs
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer blind-secret")
        );
      },
      other => panic!("expected Continue, got {other:?}"),
    }

    // InternalGuard abort takes precedence over user fulfill.
    let guard_abort: RouteHandler = std::sync::Arc::new(|route: Route| {
      route.answer(AbortReason::BlockedByClient);
    });
    let blocked_routes = tokio::sync::RwLock::new(vec![
      RegisteredRoute::new(any_matcher(), fulfill_with_body("bypassed"), None),
      RegisteredRoute::internal_guard(any_matcher(), guard_abort),
    ]);
    let blocked = run_route_chain(&blocked_routes, sample_request()).await;
    assert!(matches!(blocked, RouteAction::Abort(ref r) if r == "blockedbyclient"));
  }

  #[tokio::test]
  async fn async_route_adapter_bridges_mock_responses_and_fallbacks() {
    struct MockAdapter;
    impl AsyncRouteAdapter for MockAdapter {
      fn handle<'a>(&'a self, request: &'a InterceptedRequest) -> futures::future::BoxFuture<'a, Option<RouteAction>> {
        Box::pin(async move {
          if request.url.ends_with("/api") {
            Some(RouteAction::Fulfill(FulfillResponse::from_parts(
              200,
              vec![("content-type".to_owned(), "application/json".to_owned())],
              br#"{"mocked":true}"#.to_vec(),
            )))
          } else {
            None
          }
        })
      }
    }

    let handler = route_handler_from_adapter(std::sync::Arc::new(MockAdapter));
    let routes = tokio::sync::RwLock::new(vec![RegisteredRoute::new(any_matcher(), handler, None)]);
    let action = run_route_chain(&routes, sample_request()).await;
    assert_eq!(fulfilled_body(&action), r#"{"mocked":true}"#);

    let mut other_req = sample_request();
    other_req.url = "https://example.com/other".to_owned();
    let fallback_action = run_route_chain(&routes, other_req).await;
    assert!(matches!(fallback_action, RouteAction::Continue(_)));
  }

  #[tokio::test]
  async fn fail_closed_route_aborts_on_drop_and_internal_phases_fail_closed() {
    // Direct drop: fail-open continues, fail-closed aborts with blockedbyclient.
    let (tx_open, rx_open) = tokio::sync::oneshot::channel();
    drop(Route::new(sample_request(), tx_open));
    assert!(matches!(rx_open.await, Ok(RouteAction::Continue(_))));

    let (tx_closed, rx_closed) = tokio::sync::oneshot::channel();
    let closed_route = Route::new_fail_closed(sample_request(), tx_closed);
    assert!(closed_route.is_fail_closed());
    drop(closed_route);
    assert!(matches!(rx_closed.await, Ok(RouteAction::Abort(ref r)) if r == "blockedbyclient"));

    // Dropping a Route inside an InternalGuard handler aborts fail-closed.
    let dropping_guard: RouteHandler = std::sync::Arc::new(|route: Route| {
      drop(route);
    });
    let guard_routes = tokio::sync::RwLock::new(vec![RegisteredRoute::internal_guard(any_matcher(), dropping_guard)]);
    let guard_action = run_route_chain(&guard_routes, sample_request()).await;
    assert!(matches!(guard_action, RouteAction::Abort(ref r) if r == "blockedbyclient"));

    // Dropping a Route inside an InternalEgress handler also aborts fail-closed.
    let dropping_egress: RouteHandler = std::sync::Arc::new(|route: Route| {
      drop(route);
    });
    let egress_routes =
      tokio::sync::RwLock::new(vec![RegisteredRoute::internal_egress(any_matcher(), dropping_egress)]);
    let egress_action = run_route_chain(&egress_routes, sample_request()).await;
    assert!(matches!(egress_action, RouteAction::Abort(ref r) if r == "blockedbyclient"));
  }

  #[tokio::test]
  async fn a_request_goes_on_unless_its_handler_failed() {
    async fn outcome(user: RouteHandler) -> RouteAction {
      let routes = tokio::sync::RwLock::new(vec![RegisteredRoute::new(any_matcher(), user, None)]);
      run_route_chain(&routes, sample_request()).await
    }
    let aborted = |action: RouteAction| matches!(action, RouteAction::Abort(reason) if reason == "failed");
    assert!(matches!(
      outcome(handler(drop::<Route>)).await,
      RouteAction::Continue(_)
    ));
    assert!(matches!(
      outcome(handler(|route| async move { drop(route) })).await,
      RouteAction::Continue(_)
    ));
    let fails = |route: Route| async move {
      drop(route);
      Err::<(), _>("no")
    };
    assert!(aborted(outcome(handler(fails)).await));
    let refused = |route: Route| route.fulfill().path("/no/such/file");
    assert!(aborted(outcome(handler(refused)).await));
    let panics = |route: Route| async move {
      drop(route);
      std::fs::read("/no/such/file").unwrap();
    };
    assert!(aborted(outcome(handler(panics)).await));

    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    let keeps = move |route: Route| drop(tell.send(route));
    let late = async { drop(told.recv().await) };
    let (action, ()) = tokio::join!(outcome(handler(keeps)), late);
    assert!(matches!(action, RouteAction::Continue(_)));
  }
}
