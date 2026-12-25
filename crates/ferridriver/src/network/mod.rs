//! Network lifecycle objects: `Request`, `Response`, `WebSocket`.
//!
//! Mirrors Playwright's client-side `Request` / `Response` / `WebSocket`
//! classes from `packages/playwright-core/src/client/network.ts`. Live
//! object references — listeners hold a `Request` and can call
//! `request.response().await` later; the future resolves when the
//! response (or failure) is recorded by the backend.
//!
//! Ownership is strictly acyclic (`RedirectChain -> RequestState ->
//! ResponseState`) while outer handles (`Request`, `Response`) carry the
//! `Arc<RedirectChain>` so holding any single hop or response keeps the full
//! chain alive and drops everything cleanly once all handles are released.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use arc_swap::ArcSwapOption;
use rustc_hash::FxHashMap;
use tokio::sync::{Notify, RwLock};

use crate::error::{FerriError, Result};
use crate::route::ContinueOverrides;
use crate::secret_fill::ScopedSecretStore;

mod headers;
mod resource_type;
mod response;
#[cfg(test)]
mod tests;
mod websocket;

use headers::url_decode_form;
pub(crate) use headers::{
  get_header_value, headers_array_to_map, headers_map_to_split_array, headers_to_array, known_raw_headers,
  lowercase_names, overridden,
};
pub use resource_type::ResourceType;
pub(crate) use response::ResponseState;
pub use response::{Response, ResponseInit};
pub use websocket::{WebSocket, WebSocketEvent, WebSocketPayload};

/// Header map. Lower-case-keyed combined view (matches Playwright's
/// `headers(): Headers` shape).
pub type Headers = FxHashMap<String, String>;

/// Single header entry preserving original case and duplicate keys.
pub use ferridriver_types::HeaderEntry;

/// Resource timing in milliseconds since `startTime`. Sentinel values:
/// `start_time` is wall-clock ms (Unix epoch), every other field is `-1.0`
/// when not measured (matches Playwright's `ResourceTiming`).
#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestTiming {
  pub start_time: f64,
  pub domain_lookup_start: f64,
  pub domain_lookup_end: f64,
  pub connect_start: f64,
  pub secure_connection_start: f64,
  pub connect_end: f64,
  pub request_start: f64,
  pub response_start: f64,
  pub response_end: f64,
}

impl RequestTiming {
  pub(crate) fn empty() -> Self {
    Self {
      start_time: 0.0,
      domain_lookup_start: -1.0,
      domain_lookup_end: -1.0,
      connect_start: -1.0,
      secure_connection_start: -1.0,
      connect_end: -1.0,
      request_start: -1.0,
      response_start: -1.0,
      response_end: -1.0,
    }
  }
}

impl Default for RequestTiming {
  fn default() -> Self {
    Self::empty()
  }
}

/// Wall-clock epoch milliseconds (the `RequestTiming::start_time` unit).
pub(crate) fn now_epoch_ms() -> f64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .unwrap_or_default()
    .as_secs_f64()
    * 1000.0
}

/// Body / header byte counts for a completed request. Field names mirror
/// Playwright's `RequestSizes` over the wire (camelCase via serde rename);
/// the Rust field identifiers drop the `_size` suffix so they read
/// cleanly at call sites without all four sharing a postfix.
#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
pub struct RequestSizes {
  #[serde(rename = "requestBodySize")]
  pub request_body: u64,
  #[serde(rename = "requestHeadersSize")]
  pub request_headers: u64,
  #[serde(rename = "responseBodySize")]
  pub response_body: u64,
  #[serde(rename = "responseHeadersSize")]
  pub response_headers: u64,
}

/// What a browser measured of an exchange. The rest is worked out from the
/// headers, as Playwright does (`server/network.ts`, `internalSizes`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MeasuredSizes {
  pub(crate) request_body: Option<u64>,
  pub(crate) response_headers: Option<u64>,
  pub(crate) response_body: Option<u64>,
  /// The headers and the body of the response together.
  pub(crate) transferred: Option<u64>,
}

/// The bytes of `headers` as HTTP/1.1 has them, below a first line of `line`.
fn head_size(line: usize, headers: &[HeaderEntry]) -> u64 {
  let headers = headers.iter().map(|header| header.name.len() + header.value.len() + 4);
  (line + headers.sum::<usize>()) as u64
}

/// Server IP + port. Resolved from CDP `responseReceived.response.remoteIPAddress`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAddr {
  pub ip_address: String,
  pub port: u16,
}

/// TLS certificate info. Resolved from CDP `responseReceived.response.securityDetails`.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityDetails {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub protocol: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub subject_name: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub issuer: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub valid_from: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub valid_to: Option<f64>,
}

// ── BodyFetcher ─────────────────────────────────────────────────────────────

/// Backend-supplied async closure that fetches a response body lazily.
/// Used by `Response::body()` so the actual `Network.getResponseBody`
/// (CDP) / `network.fetchBodyBytes` (`BiDi`) round-trip happens on demand,
/// not as part of every `responseReceived` event.
pub type BodyFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send>> + Send + Sync>;

/// Backend-supplied async closure that fetches actual headers (after
/// HSTS, cookie injection, redirects). CDP delivers them via push event;
/// for backends without push, the `Response` calls this lazily.
pub type RawHeadersFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Vec<HeaderEntry>>> + Send>> + Send + Sync>;

// ── RedirectChain ───────────────────────────────────────────────────────────

/// Acyclic owner for all hops of an HTTP redirect chain.
///
/// Storing the ordered hops in one shared container held by outer [`Request`]
/// handles breaks the doubly-linked `redirected_from <-> redirected_to` `Arc`
/// cycle while guaranteeing that holding any hop keeps the whole chain alive
/// for bidirectional traversal. Non-redirected requests keep `rest` empty
/// (`Vec::new()`, zero heap allocation).
struct RedirectChain {
  first: Arc<RequestState>,
  rest: Mutex<Vec<Arc<RequestState>>>,
}

impl RedirectChain {
  fn single(first: Arc<RequestState>) -> Arc<Self> {
    Arc::new(Self {
      first,
      rest: Mutex::new(Vec::new()),
    })
  }

  fn append(&self, next: Arc<RequestState>) -> usize {
    let mut rest = self.rest.lock().unwrap_or_else(PoisonError::into_inner);
    rest.push(next);
    rest.len()
  }

  fn get(&self, hop: usize) -> Option<Arc<RequestState>> {
    if hop == 0 {
      return Some(Arc::clone(&self.first));
    }
    self
      .rest
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get(hop - 1)
      .cloned()
  }
}

// ── Request ─────────────────────────────────────────────────────────────────

/// Live reference to a network request. Mirrors Playwright's `Request`.
///
/// Cheaply cloneable; every clone shares the same underlying state. Sync
/// getters (`url`, `method`, ...) read immutable fields. Async accessors
/// (`response`, `all_headers`) wait until the backend records the result.
#[derive(Clone)]
pub struct Request {
  pub(super) inner: Arc<RequestState>,
  chain: Arc<RedirectChain>,
  hop: usize,
}

/// Two handles are equal when they are the one request: a redirect's next hop
/// is another under the same protocol id.
impl PartialEq for Request {
  fn eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.inner, &other.inner)
  }
}

impl Eq for Request {}

impl std::fmt::Debug for Request {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Request")
      .field("id", &self.inner.id)
      .field("method", &self.inner.method)
      .field("url", &self.inner.url)
      .field("resource_type", &self.inner.resource_type)
      .finish_non_exhaustive()
  }
}

/// Sync-readable mutable metadata stored inline inside [`RequestState`] so
/// timing/size/failure updates require no separate heap `Arc` allocations.
struct RequestSyncState {
  timing: RequestTiming,
  measured: MeasuredSizes,
  failure: Option<String>,
}

pub(crate) struct RequestState {
  // Immutable — set at construction.
  id: String,
  url: String,
  method: String,
  resource_type: ResourceType,
  is_navigation_request: bool,
  post_data: Option<Vec<u8>>,
  provisional_headers: Headers,
  frame_id: Option<String>,
  /// Stable identity of the page whose listener captured this request
  /// (CDP `targetId` / `WebKit` `pageProxyId` / `BiDi` top-level context
  /// id). Stamped at capture time so context-level consumers (HAR
  /// `pages`/`pageref`, page-scoped `routeFromHAR({update})`) can
  /// attribute entries without a frame-to-page reverse lookup.
  page_guid: Option<String>,

  // Sync-readable mutable fields (`timing()`, `sizes()`, `failure()`).
  sync: Mutex<RequestSyncState>,

  // Async-only mutable state (guarded by `state`).
  state: RwLock<RequestMutState>,

  // Wakers — `notify_waiters()` on every state transition.
  outcome_notify: Notify,
  headers_notify: Notify,

  // Async fetcher (immutable after construction).
  raw_headers_fn: Option<RawHeadersFn>,

  /// What the handlers of its route changed.
  overridden: OnceLock<Box<Overridden>>,
  /// It was given to a route.
  routed: AtomicBool,
  /// The main frame sent it, whatever that is called by now.
  of_main_frame: AtomicBool,
  /// Those of its page, which no header may show.
  secrets: Option<Arc<ArcSwapOption<ScopedSecretStore>>>,
}

/// All that was overridden by now, and by the handler after: a getter borrows
/// from it, so none is ever replaced.
struct Overridden {
  by_now: ContinueOverrides,
  next: OnceLock<Box<Overridden>>,
}

struct RequestMutState {
  raw_headers: Option<Vec<HeaderEntry>>,
  response: Option<Arc<ResponseState>>,
}

impl Request {
  /// Construct a fresh `Request`. Called by backend listeners on the
  /// initial `requestWillBeSent` / `beforeRequestSent` event. When
  /// `init.redirected_from` is set, the constructor appends this hop to the
  /// prior request's redirect chain synchronously.
  #[must_use]
  pub fn new(init: RequestInit) -> Self {
    Self::with_secrets(init, None)
  }

  /// [`Self::new`] for a page whose `secrets` no header may show.
  pub(crate) fn with_secrets(mut init: RequestInit, secrets: Option<Arc<ArcSwapOption<ScopedSecretStore>>>) -> Self {
    if let Some(store) = secrets.as_ref().and_then(|secrets| secrets.load_full()) {
      store.scrub_headers(&mut init.headers);
    }
    let timing = init.timing.unwrap_or_else(|| RequestTiming {
      // Wall-clock anchor at capture time — backends without a
      // wall-time sample in their request event still satisfy the
      // epoch-ms `start_time` contract.
      start_time: now_epoch_ms(),
      ..RequestTiming::empty()
    });
    let inner = Arc::new(RequestState {
      id: init.id,
      url: without_fragment(init.url),
      method: init.method,
      resource_type: init.resource_type,
      is_navigation_request: init.is_navigation_request,
      post_data: init.post_data,
      provisional_headers: init.headers,
      frame_id: init.frame_id,
      page_guid: init.page_guid,
      sync: Mutex::new(RequestSyncState {
        timing,
        measured: MeasuredSizes::default(),
        failure: None,
      }),
      state: RwLock::new(RequestMutState {
        raw_headers: None,
        response: None,
      }),
      outcome_notify: Notify::new(),
      headers_notify: Notify::new(),
      raw_headers_fn: init.raw_headers_fn,
      overridden: OnceLock::new(),
      routed: AtomicBool::new(false),
      of_main_frame: AtomicBool::new(false),
      secrets,
    });

    let (chain, hop) = match init.redirected_from {
      Some(prev) => {
        let hop = prev.chain.append(Arc::clone(&inner));
        (prev.chain, hop)
      },
      None => (RedirectChain::single(Arc::clone(&inner)), 0),
    };

    Self { inner, chain, hop }
  }

  /// What the handlers of its route have changed so far.
  fn overrides(&self) -> Option<&ContinueOverrides> {
    let mut last = self.inner.overridden.get()?;
    while let Some(next) = last.next.get() {
      last = next;
    }
    Some(&last.by_now)
  }

  /// A handler of its route sent it on with `overrides`, which it reads with
  /// from here on (`client/network.ts::_applyFallbackOverrides`).
  pub(crate) fn apply_overrides(&self, mut overrides: ContinueOverrides) {
    if let Some(headers) = &mut overrides.headers
      && let Some(store) = self.inner.secrets.as_ref().and_then(|secrets| secrets.load_full())
    {
      store.scrub_pairs(headers);
    }
    let mut slot = &self.inner.overridden;
    let mut before = None;
    while let Some(overridden) = slot.get() {
      before = Some(&overridden.by_now);
      slot = &overridden.next;
    }
    // One handler decides at a time, so nobody else is filling the slot.
    let _ = slot.set(Box::new(Overridden {
      by_now: before.map_or_else(|| overrides.clone(), |before| overrides.clone().over(before)),
      next: OnceLock::new(),
    }));
  }

  /// Give it to a route. Whether it was the first time.
  pub(crate) fn begin_route(&self) -> bool {
    !self.inner.routed.swap(true, Ordering::Relaxed)
  }

  pub(crate) fn is_routed(&self) -> bool {
    self.inner.routed.load(Ordering::Relaxed)
  }

  /// The main frame sent it from a process that is yet to take the page over,
  /// and with it to name the frame anew.
  pub(crate) fn sent_by_main_frame(&self) {
    self.inner.of_main_frame.store(true, Ordering::Relaxed);
  }

  pub(crate) fn is_of_main_frame(&self) -> bool {
    self.inner.of_main_frame.load(Ordering::Relaxed)
  }

  /// The address the page asked for, whatever a route made of it.
  pub(crate) fn asked_url(&self) -> &str {
    &self.inner.url
  }

  fn body(&self) -> Option<&[u8]> {
    let overridden = self.overrides().and_then(|overrides| overrides.post_data.as_deref());
    overridden.or(self.inner.post_data.as_deref())
  }

  /// The headers a route's handler gave it, which go before those the
  /// browser tells.
  fn overridden_headers(&self) -> Option<Vec<HeaderEntry>> {
    let headers = self.overrides()?.headers.as_ref()?;
    let entries = headers.iter().map(|(name, value)| HeaderEntry {
      name: name.clone(),
      value: value.clone(),
    });
    Some(entries.collect())
  }

  // -- Sync getters ---------------------------------------------------------

  #[must_use]
  pub fn url(&self) -> &str {
    let overridden = self.overrides().and_then(|overrides| overrides.url.as_deref());
    overridden.unwrap_or(&self.inner.url)
  }
  #[must_use]
  pub fn method(&self) -> &str {
    let overridden = self.overrides().and_then(|overrides| overrides.method.as_deref());
    overridden.unwrap_or(&self.inner.method)
  }
  #[must_use]
  pub fn resource_type(&self) -> &str {
    self.inner.resource_type.as_str()
  }
  #[must_use]
  pub(crate) fn kind(&self) -> ResourceType {
    self.inner.resource_type
  }
  #[must_use]
  pub fn id(&self) -> &str {
    &self.inner.id
  }
  #[must_use]
  pub fn is_navigation_request(&self) -> bool {
    self.inner.is_navigation_request
  }
  #[must_use]
  pub fn frame_id(&self) -> Option<&str> {
    self.inner.frame_id.as_deref()
  }

  /// Stable capture-time page identity — see the `RequestState` field.
  #[must_use]
  pub fn page_guid(&self) -> Option<&str> {
    self.inner.page_guid.as_deref()
  }

  /// POST body as UTF-8 text (matches Playwright's `postData()`). Returns
  /// `None` for non-POST requests or non-UTF-8 bodies.
  #[must_use]
  pub fn post_data(&self) -> Option<String> {
    std::str::from_utf8(self.body()?).ok().map(str::to_owned)
  }

  /// POST body as raw bytes (matches Playwright's `postDataBuffer()`).
  #[must_use]
  pub fn post_data_buffer(&self) -> Option<Vec<u8>> {
    self.body().map(<[u8]>::to_vec)
  }

  /// POST body parsed as JSON or `application/x-www-form-urlencoded`.
  /// Mirrors Playwright's `postDataJSON()`: returns the parsed value or
  /// `None` if there's no body. Errors if the body is not valid JSON for
  /// non-form content types.
  ///
  /// # Errors
  ///
  /// Returns an error if the post data is set but cannot be parsed as JSON
  /// (and the content type is not `application/x-www-form-urlencoded`).
  pub fn post_data_json(&self) -> Result<Option<serde_json::Value>> {
    let Some(body) = self.post_data() else {
      return Ok(None);
    };
    if self
      .headers()
      .get("content-type")
      .is_some_and(|kind| kind.contains("application/x-www-form-urlencoded"))
    {
      let mut entries = serde_json::Map::new();
      for (k, v) in url_decode_form(&body) {
        entries.insert(k, serde_json::Value::String(v));
      }
      return Ok(Some(serde_json::Value::Object(entries)));
    }
    serde_json::from_str(&body)
      .map(Some)
      .map_err(|_| FerriError::Backend(format!("POST data is not a valid JSON object: {body}")))
  }

  /// Provisional headers (matches Playwright's deprecated `headers()`).
  /// For the post-extraInfo headers use `all_headers()`.
  #[must_use]
  pub fn headers(&self) -> Headers {
    self.overridden_headers().map_or_else(
      || lowercase_names(&self.inner.provisional_headers),
      |headers| headers_array_to_map(&headers),
    )
  }

  /// Headers as `[{name, value}]` preserving order and duplicates.
  ///
  /// Playwright's `headersArray()`, which resolves the ACTUAL headers
  /// (`_actualHeaders()` in `client/network.ts`) rather than the
  /// provisional ones -- duplicates only survive there. Falls back to
  /// the provisional list when the backend cannot produce them.
  pub async fn headers_array(&self) -> Vec<HeaderEntry> {
    self
      .fetch_raw_headers()
      .await
      .unwrap_or_else(|_| headers_to_array(&self.inner.provisional_headers))
  }

  /// All headers, awaiting raw header push or fetch if needed.
  ///
  /// # Errors
  ///
  /// Returns an error if the raw-header fetcher fails.
  pub async fn all_headers(&self) -> Result<Headers> {
    let raw = self.fetch_raw_headers().await?;
    Ok(headers_array_to_map(&raw))
  }

  /// Single header value (case-insensitive). Returns `None` when the
  /// header is absent. Multiple values are joined with `, ` (or `\n` for
  /// `Set-Cookie`) per Playwright's `headerValue()` contract.
  ///
  /// # Errors
  ///
  /// Returns an error if the raw-header fetcher fails.
  pub async fn header_value(&self, name: &str) -> Result<Option<String>> {
    let raw = self.fetch_raw_headers().await?;
    Ok(get_header_value(&raw, name))
  }

  async fn fetch_raw_headers(&self) -> Result<Vec<HeaderEntry>> {
    if let Some(headers) = self.overridden_headers() {
      return Ok(headers);
    }
    {
      let state = self.inner.state.read().await;
      if let Some(raw) = state.raw_headers.clone() {
        return Ok(raw);
      }
    }
    if let Some(f) = &self.inner.raw_headers_fn {
      let raw = f().await?;
      let mut state = self.inner.state.write().await;
      if state.raw_headers.is_none() {
        state.raw_headers = Some(raw.clone());
      }
      self.inner.headers_notify.notify_waiters();
      return Ok(raw);
    }
    Ok(headers_to_array(&self.inner.provisional_headers))
  }

  // -- Redirect chain ------------------------------------------------------

  #[must_use]
  pub fn redirected_from(&self) -> Option<Request> {
    let prev_hop = self.hop.checked_sub(1)?;
    let inner = self.chain.get(prev_hop)?;
    Some(Request {
      inner,
      chain: Arc::clone(&self.chain),
      hop: prev_hop,
    })
  }

  /// Sync — Playwright's `Request.redirectedTo(): Request | null`.
  #[must_use]
  pub fn redirected_to(&self) -> Option<Request> {
    let next_hop = self.hop + 1;
    let inner = self.chain.get(next_hop)?;
    Some(Request {
      inner,
      chain: Arc::clone(&self.chain),
      hop: next_hop,
    })
  }

  // -- Outcome -------------------------------------------------------------

  /// Failure text, if the request failed before producing a response.
  /// Sync — mirrors Playwright's `request.failure()` getter.
  #[must_use]
  pub fn failure(&self) -> Option<String> {
    self
      .inner
      .sync
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .failure
      .clone()
  }

  /// Wait for the response (or failure) to be recorded. Mirrors
  /// Playwright's `request.response(): Promise<Response | null>`.
  ///
  /// Returns `Ok(None)` for a request that failed.
  ///
  /// # Errors
  ///
  /// Currently infallible (preserved for forward-compat with cancellation).
  pub async fn response(&self) -> Result<Option<Response>> {
    loop {
      let waiter = self.inner.outcome_notify.notified();
      tokio::pin!(waiter);
      // Re-arm before reading state so we don't miss a signal that
      // races with the read.
      waiter.as_mut().enable();
      {
        let state = self.inner.state.read().await;
        if let Some(r) = state.response.as_ref() {
          return Ok(Some(Response::from_parts(self.clone(), Arc::clone(r))));
        }
        if self
          .inner
          .sync
          .lock()
          .unwrap_or_else(PoisonError::into_inner)
          .failure
          .is_some()
        {
          return Ok(None);
        }
      }
      waiter.await;
    }
  }

  /// Existing response without waiting (matches Playwright's
  /// `_response` private accessor used by the test runner).
  pub async fn existing_response(&self) -> Option<Response> {
    self
      .inner
      .state
      .read()
      .await
      .response
      .as_ref()
      .map(|r| Response::from_parts(self.clone(), Arc::clone(r)))
  }

  // -- Timing / sizes ------------------------------------------------------

  /// Sync — Playwright's `Request.timing(): ResourceTiming`.
  #[must_use]
  pub fn timing(&self) -> RequestTiming {
    self.inner.sync.lock().unwrap_or_else(PoisonError::into_inner).timing
  }

  /// Per Playwright: throws if the request didn't reach response (no
  /// transfer happened), and waits for the transfer to end otherwise.
  ///
  /// # Errors
  ///
  /// Returns an error if the request hasn't received a response.
  pub async fn sizes(&self) -> Result<RequestSizes> {
    let Some(response) = self.response().await? else {
      return Err(FerriError::Backend("Unable to fetch sizes for failed request".into()));
    };
    // One that broke off has sizes too.
    let _ = response.finished().await;
    let (sent, received) = (self.headers_array().await, response.headers_array().await);
    let measured = self.inner.sync.lock().unwrap_or_else(PoisonError::into_inner).measured;

    let path = url::Url::parse(self.url()).map_or(0, |url| url.path().len());
    let request_line = self.method().len() + path + "  HTTP/1.1\r\n".len();
    let status_line = response.status_text().len() + "HTTP/1.1 200 \r\n\r\n".len();
    let response_headers = measured
      .response_headers
      .unwrap_or_else(|| head_size(status_line, &received));
    let content_length = || get_header_value(&received, "content-length")?.parse().ok();
    let response_body = measured
      .response_body
      .or_else(|| Some(measured.transferred?.saturating_sub(response_headers)))
      .or_else(content_length);
    Ok(RequestSizes {
      request_body: measured
        .request_body
        .unwrap_or_else(|| self.body().map_or(0, <[u8]>::len) as u64),
      request_headers: head_size(request_line, &sent),
      response_body: response_body.unwrap_or(0),
      response_headers,
    })
  }

  // -- Internal mutators (called by backend listeners) ---------------------

  /// Record raw headers from `requestWillBeSentExtraInfo` / equivalent.
  pub async fn set_raw_headers(&self, raw: Vec<HeaderEntry>) {
    let mut state = self.inner.state.write().await;
    state.raw_headers = Some(raw);
    drop(state);
    self.inner.headers_notify.notify_waiters();
  }

  /// Take over a backend's timing. A `start_time` of 0 leaves the one the
  /// request was made with.
  pub fn update_timing(&self, timing: RequestTiming) {
    let mut sync = self.inner.sync.lock().unwrap_or_else(PoisonError::into_inner);
    let start_time = if timing.start_time > 0.0 {
      timing.start_time
    } else {
      sync.timing.start_time
    };
    sync.timing = RequestTiming { start_time, ..timing };
  }

  /// The response ended `end` milliseconds after the request started, or at a
  /// time nobody knows when negative. A short one may be told of out of
  /// order, and one from a cache has no other times than this
  /// (`server/network.ts`, `_requestFinished`).
  pub(crate) fn ended(&self, end: f64) {
    let mut sync = self.inner.sync.lock().unwrap_or_else(PoisonError::into_inner);
    let timing = &mut sync.timing;
    timing.response_end = end.max(timing.response_start);
    for unknown in [&mut timing.request_start, &mut timing.response_start] {
      if *unknown < 0.0 {
        *unknown = timing.response_end;
      }
    }
  }

  /// Add what a backend has measured to what it did before.
  pub(crate) fn measured(&self, sizes: MeasuredSizes) {
    let mut sync = self.inner.sync.lock().unwrap_or_else(PoisonError::into_inner);
    let known = sync.measured;
    sync.measured = MeasuredSizes {
      request_body: sizes.request_body.or(known.request_body),
      response_headers: sizes.response_headers.or(known.response_headers),
      response_body: sizes.response_body.or(known.response_body),
      transferred: sizes.transferred.or(known.transferred),
    };
  }

  pub async fn set_response(&self, response: &Response) {
    let mut state = self.inner.state.write().await;
    state.response = Some(Arc::clone(&response.inner));
    drop(state);
    self.inner.outcome_notify.notify_waiters();
  }

  pub fn set_failure(&self, error_text: String) {
    self.inner.sync.lock().unwrap_or_else(PoisonError::into_inner).failure = Some(error_text);
    self.inner.outcome_notify.notify_waiters();
  }

  /// JSON snapshot of the request's current state. Used by MCP's
  /// `diagnostics(type=network)` tool which serialises the per-context
  /// network log to a flat array of strings — the live `Request`
  /// object isn't itself `serde::Serialize` because its waiters / locks
  /// would have to be excluded anyway.
  pub async fn to_diagnostic_json(&self) -> serde_json::Value {
    let state = self.inner.state.read().await;
    let response_headers = state.response.as_ref().map(|r| lowercase_names(&r.provisional_headers));
    let mime_type = response_headers
      .as_ref()
      .and_then(|headers| headers.get("content-type").cloned());
    serde_json::json!({
      "id": self.inner.id,
      "method": self.inner.method,
      "url": self.inner.url,
      "resourceType": self.inner.resource_type,
      "isNavigationRequest": self.inner.is_navigation_request,
      "status": state.response.as_ref().map(|r| r.status),
      "mimeType": mime_type,
      "headers": self.inner.provisional_headers,
      "responseHeaders": response_headers,
      "postData": self.post_data(),
      "failure": self.failure(),
    })
  }

  /// Compact JSON snapshot: stable id, method, status, resourceType, and URL.
  ///
  /// The full [`Self::to_diagnostic_json`] record carries every request and
  /// response header, which on a real page adds up to hundreds of kilobytes
  /// across the log. Most questions asked of the network log ("where did this
  /// asset load from", "did this call 404") need only these summary fields,
  /// while `id` lets callers pick a specific request for [`Self::to_detail_json`].
  pub async fn to_summary_json(&self) -> serde_json::Value {
    let state = self.inner.state.read().await;
    serde_json::json!({
      "id": self.inner.id,
      "method": self.inner.method,
      "status": state.response.as_ref().map(|r| r.status),
      "resourceType": self.inner.resource_type,
      "url": self.inner.url,
      "failure": self.failure(),
    })
  }

  /// Full JSON diagnostic detail for a single request, including request and
  /// response headers, status, resource type, timing, TLS security details,
  /// and response body (UTF-8 text cleanly truncated to `max_body_bytes` with
  /// `bodyTruncated` and `bodyBytes`, or base64 for binary/non-UTF-8 payloads).
  pub async fn to_detail_json(&self, max_body_bytes: usize) -> serde_json::Value {
    use base64::Engine as _;

    let request_headers = self.all_headers().await.unwrap_or_else(|_| self.headers());
    let timing = self.timing();
    let response = self.existing_response().await;
    let sizes = match &response {
      Some(response) if response.is_finished().await => self.sizes().await.ok(),
      _ => None,
    };

    let (
      status,
      status_text,
      response_headers,
      mime_type,
      http_version,
      server_addr,
      security_details,
      body,
      body_encoding,
      body_truncated,
      body_bytes,
    ) = if let Some(resp) = response {
      let headers = resp.all_headers().await.unwrap_or_else(|_| resp.headers());
      let mime = headers.get("content-type").cloned();
      let finished = resp.is_finished().await;
      let http_version = resp.http_version_now().await;
      let server_addr = if finished { resp.server_addr().await } else { None };
      let security_details = if finished { resp.security_details().await } else { None };
      let (body, encoding, truncated, byte_len) = if finished {
        match resp.bytes().await {
          Ok(bytes) => {
            let total_len = bytes.len();
            let treat_as_binary = is_binary_mime(mime.as_deref());
            if !treat_as_binary && let Ok(text) = std::str::from_utf8(&bytes) {
              if total_len <= max_body_bytes {
                (Some(text.to_string()), Some("utf8"), false, Some(total_len))
              } else {
                let boundary = text.floor_char_boundary(max_body_bytes);
                let truncated_text = text.get(..boundary).unwrap_or("");
                (Some(truncated_text.to_string()), Some("utf8"), true, Some(total_len))
              }
            } else {
              let preview_len = total_len.min(max_body_bytes);
              let slice = bytes.get(..preview_len).unwrap_or(&[]);
              let encoded = base64::engine::general_purpose::STANDARD.encode(slice);
              (
                Some(encoded),
                Some("base64"),
                total_len > max_body_bytes,
                Some(total_len),
              )
            }
          },
          Err(_) => (None, None, false, None),
        }
      } else {
        (None, None, false, None)
      };
      (
        Some(i64::from(resp.status())),
        Some(resp.status_text().to_string()),
        Some(headers),
        mime,
        http_version,
        server_addr,
        security_details,
        body,
        encoding,
        truncated,
        byte_len,
      )
    } else {
      (None, None, None, None, None, None, None, None, None, false, None)
    };

    serde_json::json!({
      "id": self.inner.id,
      "method": self.inner.method,
      "url": self.inner.url,
      "resourceType": self.inner.resource_type,
      "isNavigationRequest": self.inner.is_navigation_request,
      "status": status,
      "statusText": status_text,
      "mimeType": mime_type,
      "requestHeaders": request_headers,
      "responseHeaders": response_headers,
      "postData": self.post_data(),
      "failure": self.failure(),
      "timing": timing,
      "sizes": sizes,
      "httpVersion": http_version,
      "serverAddr": server_addr,
      "securityDetails": security_details,
      "body": body,
      "bodyEncoding": body_encoding,
      "bodyTruncated": body_truncated,
      "bodyBytes": body_bytes,
    })
  }
}

fn is_binary_mime(mime: Option<&str>) -> bool {
  let Some(raw) = mime else {
    return false;
  };
  let essence = raw.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
  if essence == "image/svg+xml" {
    return false;
  }
  essence.starts_with("image/")
    || essence.starts_with("audio/")
    || essence.starts_with("video/")
    || essence.starts_with("font/")
    || matches!(
      essence.as_str(),
      "application/octet-stream" | "application/pdf" | "application/zip" | "application/gzip" | "application/wasm"
    )
}

/// Construction parameters for a new `Request`.
pub struct RequestInit {
  pub id: String,
  pub url: String,
  pub method: String,
  pub resource_type: ResourceType,
  pub is_navigation_request: bool,
  pub post_data: Option<Vec<u8>>,
  pub headers: Headers,
  pub frame_id: Option<String>,
  pub page_guid: Option<String>,
  pub redirected_from: Option<Request>,
  pub timing: Option<RequestTiming>,
  pub raw_headers_fn: Option<RawHeadersFn>,
}

/// A request never carries its URL's fragment, though `WebKit` and `BiDi`
/// report it on a navigation (Playwright's `stripFragmentFromUrl`,
/// `server/network.ts`). Routes match and `url()` reads without it.
pub(crate) fn without_fragment(mut url: String) -> String {
  if let Some(hash) = url.find('#') {
    url.truncate(hash);
  }
  url
}

/// How long a frame's navigation waits for its document request to be seen
/// after its lifecycle says it finished: the two reach us on separate
/// consumers.
pub(crate) const NAV_REQUEST_GRACE: std::time::Duration = std::time::Duration::from_millis(250);

#[cfg(test)]
mod diagnostic_tests {
  use super::*;

  #[tokio::test]
  async fn diagnostic_summary_and_detail_json_include_headers_ids_and_truncated_bodies() {
    let mut req_headers = Headers::default();
    req_headers.insert("Authorization".into(), "Bearer tok".into());

    let request = Request::new(RequestInit {
      id: "req-42".into(),
      url: "https://api.example.test/items".into(),
      method: "POST".into(),
      resource_type: ResourceType::Fetch,
      is_navigation_request: false,
      post_data: Some(br#"{"q":"rust"}"#.to_vec()),
      headers: req_headers,
      frame_id: None,
      page_guid: None,
      redirected_from: None,
      timing: None,
      raw_headers_fn: None,
    });

    let mut resp_headers = Headers::default();
    resp_headers.insert("Content-Type".into(), "application/json; charset=utf-8".into());
    resp_headers.insert("Cache-Control".into(), "no-store".into());

    let response = Response::new(ResponseInit {
      url: "https://api.example.test/items".into(),
      request: request.clone(),
      status: 200,
      status_text: "OK".into(),
      from_service_worker: false,
      http_version: Some("h2".into()),
      headers: resp_headers,
      remote_addr: None,
      security_details: Some(SecurityDetails {
        protocol: Some("TLS 1.3".into()),
        issuer: Some("Let's Encrypt".into()),
        ..Default::default()
      }),
      body_fn: Some(Arc::new(|| {
        Box::pin(async { Ok("hello 🌍 world!".as_bytes().to_vec()) })
      })),
      raw_headers_fn: None,
    });
    response.finish_success().await;
    request.set_response(&response).await;

    let diag = request.to_diagnostic_json().await;
    assert_eq!(diag["id"], "req-42");
    assert_eq!(diag["responseHeaders"]["cache-control"], "no-store");
    assert_eq!(diag["mimeType"], "application/json; charset=utf-8");

    let summary = request.to_summary_json().await;
    assert_eq!(summary["id"], "req-42");
    assert_eq!(summary["resourceType"], "fetch");
    assert_eq!(summary["status"], 200);

    // Truncate right in the middle of the 4-byte 🌍 emoji (bytes 6..10) to verify char boundary safety.
    let detail = request.to_detail_json(8).await;
    assert_eq!(detail["status"], 200);
    assert_eq!(detail["resourceType"], "fetch");
    assert_eq!(detail["requestHeaders"]["authorization"], "Bearer tok");
    assert_eq!(detail["responseHeaders"]["cache-control"], "no-store");
    assert_eq!(detail["securityDetails"]["protocol"], "TLS 1.3");
    assert_eq!(detail["body"], "hello ");
    assert_eq!(detail["bodyEncoding"], "utf8");
    assert_eq!(detail["bodyTruncated"], true);
    assert_eq!(detail["bodyBytes"], "hello 🌍 world!".len());
  }

  #[tokio::test]
  async fn detail_json_encodes_binary_bodies_as_base64() {
    let request = Request::new(RequestInit {
      id: "req-bin".into(),
      url: "https://cdn.example.test/logo.png".into(),
      method: "GET".into(),
      resource_type: ResourceType::Image,
      is_navigation_request: false,
      post_data: None,
      headers: Headers::default(),
      frame_id: None,
      page_guid: None,
      redirected_from: None,
      timing: None,
      raw_headers_fn: None,
    });

    let mut resp_headers = Headers::default();
    resp_headers.insert("Content-Type".into(), "image/png".into());

    let response = Response::new(ResponseInit {
      url: "https://cdn.example.test/logo.png".into(),
      request: request.clone(),
      status: 200,
      status_text: "OK".into(),
      from_service_worker: false,
      http_version: None,
      headers: resp_headers,
      remote_addr: None,
      security_details: None,
      body_fn: Some(Arc::new(|| {
        Box::pin(async { Ok(vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A]) })
      })),
      raw_headers_fn: None,
    });
    response.finish_success().await;
    request.set_response(&response).await;

    let detail = request.to_detail_json(4).await;
    assert_eq!(detail["bodyEncoding"], "base64");
    assert_eq!(detail["bodyTruncated"], true);
    assert_eq!(detail["bodyBytes"], 6);
    assert_eq!(detail["body"], "iVBORw==");
  }
}
