//! CDP per-page network request/response tracking, `WebMCP` invocation guard, and cookie conversion.

use ferridriver_cdp_proto::network::{
  Cookie, CookieParam, CookieSameSite, LoadingFailedEvent, LoadingFinishedEvent, RequestServedFromCacheEvent,
  RequestWillBeSentEvent, RequestWillBeSentExtraInfoEvent, ResourceTiming, Response as ToldResponse,
  ResponseReceivedEvent, ResponseReceivedExtraInfoEvent, WebSocketCreatedEvent, WebSocketFrame,
  WebSocketFrameErrorEvent,
};

use super::*;
use crate::backend::SameSite;
use crate::backend::requests::{Open, Requests};
use crate::network::MeasuredSizes;
use crate::network::WebSocketPayload;

// ── NetworkTracker ─────────────────────────────────────────────────────────
//
// Per-page bookkeeping for live `Request` / `Response` / `WebSocket`
// objects. CDP delivers network events out of order — `responseReceived`
// can fire before `requestWillBeSentExtraInfo`; `loadingFinished` arrives
// independently. Tracker indexes by request id and threads the same
// `Request` Arc through every event so listeners see live state.

pub(super) struct NetworkTracker {
  transport: Arc<CdpTransport>,
  requests: Arc<Requests>,
  /// The main frame of a page target has the target's id.
  main_frame: Arc<str>,
  exchanges: std::sync::Mutex<Exchanges>,
  websockets: std::sync::Mutex<FxHashMap<String, WebSocket>>,
}

/// How many exchanges nothing is going on in are kept for extra info that is
/// still to come, or for the request that extra info is waiting for. Chromium
/// also tells of requests it never announces, and promises extra info it
/// never sends.
const PARKED_EXCHANGES: usize = 256;

/// The requests of the page by CDP id, each until it has ended and the
/// headers the network saw for it are in.
#[derive(Default)]
struct Exchanges {
  by_id: FxHashMap<String, Exchange>,
  /// The ones without a request in flight, oldest first.
  parked: std::collections::VecDeque<String>,
}

/// Everything under one CDP request id: a request and what it was redirected
/// to.
#[derive(Default)]
struct Exchange {
  /// A request was announced for it: a WebSocket's handshake has none.
  begun: bool,
  /// The requests extra info is to be expected of, in order.
  hops: Vec<Hop>,
  /// The headers of each trip over the network, there and back. A trip whose
  /// challenge was answered with credentials is no hop.
  sent: Vec<Vec<HeaderEntry>>,
  received: Vec<Received>,
  served_from_cache: bool,
  ended: bool,
  taken_back: Option<RawHeaders>,
}

struct Received {
  status: i64,
  headers: Vec<HeaderEntry>,
  size: Option<u64>,
}

struct Hop {
  request: network::Request,
  response: Option<Response>,
  /// Chromium has said that extra info is to come.
  promised: bool,
  /// The trips whose headers the two have.
  sent: Option<usize>,
  received: Option<usize>,
}

/// Raw headers to hand to their request or response, once no lock is held.
enum RawHeaders {
  Sent(network::Request, Vec<HeaderEntry>),
  Received(Response, Vec<HeaderEntry>, Option<u64>),
}

async fn hand_over(headers: Vec<RawHeaders>) {
  for headers in headers {
    match headers {
      RawHeaders::Sent(request, headers) => request.set_raw_headers(headers).await,
      RawHeaders::Received(response, headers, size) => {
        response.request().measured(MeasuredSizes {
          response_headers: size,
          ..MeasuredSizes::default()
        });
        response.set_raw_headers(headers).await;
      },
    }
  }
}

impl Exchange {
  fn begin(&mut self, request: &network::Request) {
    self.begun = true;
    self.served_from_cache = false;
    self.hops.push(Hop {
      request: request.clone(),
      response: None,
      promised: false,
      sent: None,
      received: None,
    });
  }

  /// `response` answers the last request. Extra info comes with it unless
  /// `extra` says otherwise or the cache answered, whatever `extra` says then
  /// (<https://crbug.com/1340398>).
  fn respond(&mut self, response: &Response, extra: Option<bool>) {
    let Some(hop) = self.hops.last_mut() else { return };
    if hop.response.is_none() && (extra == Some(false) || self.served_from_cache) {
      if hop.sent.is_some() {
        // Those were of the request that follows, told of ahead of it.
        let own = crate::network::headers_map_to_split_array(&hop.request.headers(), "\n", "\n");
        self.taken_back = Some(RawHeaders::Sent(hop.request.clone(), own));
      }
      self.hops.pop();
    } else {
      hop.response = Some(response.clone());
      hop.promised = extra == Some(true);
      hop.received = None;
    }
  }

  /// Match the extra info there is with the hops, and take what a hop does
  /// not have yet.
  fn settle(&mut self) -> Vec<RawHeaders> {
    let mut found = Vec::from_iter(self.taken_back.take());
    let mut trip = 0;
    for hop in &mut self.hops {
      let sent = if let Some(response) = &hop.response {
        let challenged = |trip| {
          let status = self.received.get(trip).map(|received: &Received| received.status);
          status.is_some_and(|status| matches!(status, 401 | 407) && status != i64::from(response.status()))
        };
        while challenged(trip) {
          trip += 1;
        }
        if hop.received != Some(trip)
          && let Some(received) = self.received.get(trip)
        {
          hop.received = Some(trip);
          let headers = received.headers.clone();
          found.push(RawHeaders::Received(response.clone(), headers, received.size));
        }
        trip
      } else {
        // In flight: its last trip so far.
        trip.max(self.sent.len().saturating_sub(1))
      };
      if hop.sent != Some(sent)
        && let Some(headers) = self.sent.get(sent)
      {
        hop.sent = Some(sent);
        found.push(RawHeaders::Sent(hop.request.clone(), headers.clone()));
      }
      trip = sent + 1;
    }
    found
  }

  /// Nothing more is to come: the request has ended, and every response that
  /// was promised extra info has it.
  fn is_over(&self) -> bool {
    self.ended && self.hops.iter().all(|hop| !hop.promised || hop.received.is_some())
  }
}

impl Exchanges {
  /// Work on the exchange of `id`, making it one if there is none, and let go
  /// of it once it is over.
  fn with<R>(&mut self, id: &str, work: impl FnOnce(&mut Exchange) -> R) -> (R, Vec<RawHeaders>) {
    let exchange = self.by_id.entry(id.to_string()).or_default();
    let done = work(exchange);
    let headers = exchange.settle();
    let over = exchange.is_over();
    let live = exchange.begun && !exchange.ended;
    if over || live {
      self.parked.retain(|parked| parked != id);
    } else if !self.parked.iter().any(|parked| parked == id) {
      self.parked.push_back(id.to_string());
    }
    if over {
      self.by_id.remove(id);
    }
    while self.parked.len() > PARKED_EXCHANGES
      && let Some(oldest) = self.parked.pop_front()
    {
      self.by_id.remove(&oldest);
    }
    (done, headers)
  }

  fn forget(&mut self, id: &str) {
    self.by_id.remove(id);
    self.parked.retain(|parked| parked != id);
  }
}

fn lock_map<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Build an optional raw-headers fallback for provisional CDP headers without
/// capturing the [`NetworkTracker`] (which would form an `Arc` cycle through
/// `exchanges`). When no provisional value carries CDP's `\n`
/// multi-value join, `None` lets [`Request`]/[`Response`] fall back directly
/// to `provisional_headers` with zero closure allocation.
fn provisional_raw_headers_fn(headers: &Headers) -> Option<RawHeadersFn> {
  headers
    .values()
    .any(|v| v.contains('\n'))
    .then(|| crate::network::known_raw_headers(crate::network::headers_map_to_split_array(headers, "\n", "\n")))
}

impl NetworkTracker {
  pub(super) fn new(transport: Arc<CdpTransport>, requests: Arc<Requests>, main_frame: Arc<str>) -> Self {
    Self {
      transport,
      requests,
      main_frame,
      exchanges: std::sync::Mutex::default(),
      websockets: std::sync::Mutex::default(),
    }
  }

  pub(super) fn main_frame(&self) -> &str {
    &self.main_frame
  }

  pub(super) fn transport(&self) -> &Arc<CdpTransport> {
    &self.transport
  }

  /// What the page asked for the request of `network_id` as. Chromium calls
  /// a `fetch()` it pauses "XHR", and which it was only the announcement
  /// says, on its way from another process.
  pub(super) async fn asked_as(
    &self,
    paused: ferridriver_cdp_proto::network::ResourceType,
    network_id: Option<&str>,
  ) -> network::ResourceType {
    /// One that is never announced is not held up for long.
    const ANNOUNCED: std::time::Duration = std::time::Duration::from_secs(1);
    let kind = resource_type(paused);
    let Some(id) = network_id.filter(|_| kind == network::ResourceType::Xhr) else {
      return kind;
    };
    let told = tokio::time::timeout(ANNOUNCED, self.requests.told(id)).await;
    told.map_or(kind, |request| request.kind())
  }

  pub(super) async fn on_request_will_be_sent(
    &self,
    session: Option<&str>,
    frame: Option<&str>,
    event: &RequestWillBeSentEvent,
    network_log: &RwLock<Vec<NetworkRequest>>,
  ) {
    let request_id = event.request_id.as_str();
    let request = &event.request;
    // The id is reused for the whole chain of redirects.
    let previous = event.redirect_response.as_ref().zip(self.requests.take(request_id));
    let mut redirected_from = None;
    if let Some((redirect, open)) = previous {
      let response = self.build_response(session, &open, redirect, request_id);
      let ((), raw) = lock_map(&self.exchanges).with(request_id, |exchange| {
        exchange.respond(&response, event.redirect_has_extra_info);
      });
      hand_over(raw).await;
      self.requests.answered(response).await;
      let end = open.since_sent(event.timestamp);
      self
        .requests
        .finished(open.request.clone(), end, MeasuredSizes::default())
        .await;
      redirected_from = Some(open.request);
    }

    let headers: Headers = request.headers.clone().into_iter().collect();
    let raw_headers_fn = provisional_raw_headers_fn(&headers);
    // CDP marks a document's request by naming it after its loader.
    let is_navigation_request = event.request_id == event.loader_id;
    let init = RequestInit {
      id: request_id.to_string(),
      url: request.url.clone(),
      method: request.method.clone(),
      resource_type: event.r#type.map_or_default(resource_type),
      is_navigation_request,
      post_data: post_data(request),
      headers,
      // A worker's requests name none.
      frame_id: event.frame_id.as_deref().or(frame).map(str::to_owned),
      page_guid: None,
      redirected_from,
      // `wallTime` is epoch seconds, the one wall-clock sample CDP has of a
      // request.
      timing: (event.wall_time > 0.0).then(|| network::RequestTiming {
        start_time: event.wall_time * 1000.0,
        ..network::RequestTiming::empty()
      }),
      raw_headers_fn,
    };
    let Some(request) = self.requests.begin(init, event.timestamp) else {
      return;
    };
    let ((), raw) = lock_map(&self.exchanges).with(request_id, |exchange| {
      exchange.ended = false;
      exchange.begin(&request);
    });
    hand_over(raw).await;
    let of_main_frame = event.frame_id.as_deref() == Some(&*self.main_frame);
    let document = (is_navigation_request && of_main_frame).then_some(event.loader_id.as_str());
    self.requests.announce(request, document, network_log).await;
  }

  pub(super) async fn on_request_extra_info(&self, event: &RequestWillBeSentExtraInfoEvent) {
    let request_id = event.request_id.as_str();
    let mut raw = raw_headers(&event.headers);
    self.requests.scrub(&mut raw);
    let ((), raw) = lock_map(&self.exchanges).with(request_id, |exchange| exchange.sent.push(raw));
    hand_over(raw).await;
  }

  pub(super) fn on_served_from_cache(&self, event: &RequestServedFromCacheEvent) {
    if self.requests.get(&event.request_id).is_some() {
      lock_map(&self.exchanges).with(&event.request_id, |exchange| exchange.served_from_cache = true);
    }
  }

  pub(super) async fn on_response_received(&self, session: Option<&str>, event: &ResponseReceivedEvent) {
    let request_id = event.request_id.as_str();
    let Some(open) = self.requests.get(request_id) else {
      return;
    };
    let response = self.build_response(session, &open, &event.response, request_id);
    let ((), raw) = lock_map(&self.exchanges).with(request_id, |exchange| {
      exchange.respond(&response, event.has_extra_info);
    });
    hand_over(raw).await;
    self.requests.answered(response).await;
  }

  pub(super) async fn on_response_extra_info(&self, event: &ResponseReceivedExtraInfoEvent) {
    let received = Received {
      status: event.status_code,
      headers: raw_headers(&event.headers),
      size: event.headers_text.as_ref().map(|text| text.len() as u64),
    };
    let ((), raw) = lock_map(&self.exchanges).with(&event.request_id, |exchange| exchange.received.push(received));
    hand_over(raw).await;
  }

  /// The request of `id` has ended: hand it out with the headers that came
  /// with its end.
  async fn end(&self, id: &str) -> Option<Open> {
    let open = self.requests.take(id)?;
    let ((), raw) = lock_map(&self.exchanges).with(id, |exchange| exchange.ended = true);
    hand_over(raw).await;
    Some(open)
  }

  pub(super) async fn on_loading_finished(&self, event: &LoadingFinishedEvent) {
    let Some(open) = self.end(&event.request_id).await else {
      return;
    };
    let end = open.since_sent(event.timestamp);
    let sizes = MeasuredSizes {
      transferred: Some(f64_to_u64_saturating(event.encoded_data_length)),
      ..MeasuredSizes::default()
    };
    self.requests.finished(open.request, end, sizes).await;
  }

  pub(super) async fn on_loading_failed(&self, event: &LoadingFailedEvent) {
    let Some(open) = self.end(&event.request_id).await else {
      return;
    };
    let end = open.since_sent(event.timestamp);
    self.requests.failed(open.request, end, &event.error_text).await;
  }

  pub(super) fn on_websocket_created(&self, event: &WebSocketCreatedEvent, emitter: &crate::events::EventEmitter) {
    let request_id = event.request_id.as_str();
    let ws = WebSocket::new(event.url.clone());
    lock_map(&self.websockets).insert(request_id.to_string(), ws.clone());
    emitter.emit(crate::events::PageEvent::WebSocket(ws));
  }

  /// `deliver` a frame that carries something to the socket of `request_id`.
  pub(super) fn on_websocket_frame(
    &self,
    request_id: &str,
    frame: &WebSocketFrame,
    deliver: impl FnOnce(&WebSocket, WebSocketPayload),
  ) {
    let payload = opcode(frame).and_then(|opcode| WebSocketPayload::of_frame(opcode, frame.payload_data.clone()));
    if let Some(payload) = payload
      && let Some(ws) = lock_map(&self.websockets).get(request_id)
    {
      deliver(ws, payload);
    }
  }

  pub(super) fn on_websocket_error(&self, event: &WebSocketFrameErrorEvent) {
    if let Some(ws) = lock_map(&self.websockets).get(&event.request_id) {
      ws.emit_error(event.error_message.clone());
    }
  }

  pub(super) fn on_websocket_closed(&self, request_id: &str) {
    // The handshake has extra info too, of a request nobody announced.
    lock_map(&self.exchanges).forget(request_id);
    let ws = lock_map(&self.websockets).remove(request_id);
    if let Some(ws) = ws {
      ws.emit_close();
    }
  }

  fn build_response(&self, session: Option<&str>, open: &Open, told: &ToldResponse, request_id: &str) -> Response {
    let headers: Headers = told.headers.clone().into_iter().collect();
    let port = told.remote_port.and_then(|port| u16::try_from(port).ok()).unwrap_or(0);
    let remote_addr = told
      .remote_ip_address
      .clone()
      .map(|ip_address| RemoteAddr { ip_address, port });
    let security_details = told.security_details.as_ref().map(|details| SecurityDetails {
      protocol: Some(details.protocol.clone()),
      subject_name: Some(details.subject_name.clone()),
      issuer: Some(details.issuer.clone()),
      valid_from: Some(details.valid_from),
      valid_to: Some(details.valid_to),
    });
    let request = open.request.clone();
    let cached = lock_map(&self.exchanges)
      .by_id
      .get(request_id)
      .is_some_and(|exchange| exchange.served_from_cache);
    let timing = told.timing.as_ref().filter(|_| !cached);
    request.update_timing(timing.map_or_default(|timing| RequestTiming {
      // Told by the clock of the protocol, whose offset the start gives.
      start_time: request.timing().start_time + (timing.request_time - open.sent_at) * 1000.0,
      ..request_timing(timing)
    }));

    let body_fn = self.make_response_body_fn(session, request_id);
    let raw_headers_fn = provisional_raw_headers_fn(&headers);

    Response::new(ResponseInit {
      request,
      url: told.url.clone(),
      status: told.status,
      status_text: told.status_text.clone(),
      from_service_worker: told.from_service_worker == Some(true),
      http_version: told.protocol.clone(),
      headers,
      remote_addr,
      security_details,
      body_fn: Some(body_fn),
      raw_headers_fn,
    })
  }

  fn make_response_body_fn(&self, session: Option<&str>, request_id: &str) -> BodyFn {
    let transport = Arc::clone(&self.transport);
    let session_id = session.map(str::to_owned);
    let request_id = request_id.to_string();
    Arc::new(move || {
      let transport = Arc::clone(&transport);
      let session_id = session_id.clone();
      let request_id = request_id.clone();
      Box::pin(async move {
        let resp = transport
          .send(
            session_id.as_deref(),
            &ferridriver_cdp_proto::network::GetResponseBody {
              request_id: &request_id,
            },
          )
          .await
          .map_err(|e| crate::error::FerriError::Protocol {
            method: "Network.getResponseBody".into(),
            message: e.to_string(),
          })?;
        if resp.base64_encoded {
          base64::engine::general_purpose::STANDARD
            .decode(&resp.body)
            .map_err(|e| crate::error::FerriError::Backend(format!("base64 decode: {e}")))
        } else {
          Ok(resp.body.into_bytes())
        }
      })
    })
  }
}

/// Playwright's names for what asked for a resource
/// (`crNetworkManager.ts::toResourceType`).
pub(super) fn resource_type(told: ferridriver_cdp_proto::network::ResourceType) -> network::ResourceType {
  use ferridriver_cdp_proto::network::ResourceType as Told;
  use network::ResourceType;
  match told {
    Told::Document => ResourceType::Document,
    Told::Stylesheet => ResourceType::Stylesheet,
    Told::Image => ResourceType::Image,
    Told::Media => ResourceType::Media,
    Told::Font => ResourceType::Font,
    Told::Script => ResourceType::Script,
    Told::TextTrack => ResourceType::TextTrack,
    Told::Xhr => ResourceType::Xhr,
    Told::Fetch => ResourceType::Fetch,
    Told::EventSource => ResourceType::EventSource,
    Told::WebSocket => ResourceType::WebSocket,
    Told::Manifest => ResourceType::Manifest,
    Told::Ping => ResourceType::Ping,
    Told::CSPViolationReport => ResourceType::CspReport,
    Told::Prefetch
    | Told::SignedExchange
    | Told::Preflight
    | Told::FedCM
    | Told::EmailVerification
    | Told::Other
    | Told::Unknown => ResourceType::Other,
  }
}

/// The body of a request, whose text alone would have lost what is no UTF-8.
pub(super) fn post_data(request: &ferridriver_cdp_proto::network::Request) -> Option<Vec<u8>> {
  let entries = request.post_data_entries.iter().flatten();
  let body: Vec<u8> = entries
    .filter_map(|entry| {
      base64::engine::general_purpose::STANDARD
        .decode(entry.bytes.as_deref()?)
        .ok()
    })
    .flatten()
    .collect();
  if body.is_empty() {
    return request.post_data.clone().map(String::into_bytes);
  }
  Some(body)
}

/// The kind of a frame. Chromium tells it as a number of any sort.
fn opcode(frame: &WebSocketFrame) -> Option<u32> {
  u32::try_from(f64_to_u64_saturating(frame.opcode)).ok()
}

fn raw_headers(headers: &std::collections::BTreeMap<String, String>) -> Vec<HeaderEntry> {
  // CDP joins duplicate header values with `\n`; explode them back so
  // Playwright's `headersArray()` shape is preserved.
  headers
    .iter()
    .flat_map(|(name, value)| {
      value.split('\n').map(|value| HeaderEntry {
        name: name.clone(),
        value: value.to_string(),
      })
    })
    .collect()
}

fn request_timing(timing: &ResourceTiming) -> RequestTiming {
  RequestTiming {
    start_time: 0.0,
    domain_lookup_start: timing.dns_start,
    domain_lookup_end: timing.dns_end,
    connect_start: timing.connect_start,
    secure_connection_start: timing.ssl_start,
    connect_end: timing.connect_end,
    request_start: timing.send_start,
    response_start: timing.receive_headers_end,
    response_end: -1.0,
  }
}

/// Cancels a `WebMCP` invocation whose caller stopped waiting, so the page's
/// tool sees its signal abort instead of running on unobserved.
pub(super) struct PendingWebMcpInvocation {
  pub(super) transport: Arc<CdpTransport>,
  pub(super) session_id: Option<Arc<str>>,
  pub(super) id: Option<String>,
}

impl Drop for PendingWebMcpInvocation {
  fn drop(&mut self) {
    let Some(id) = self.id.take() else { return };
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
      return;
    };
    let transport = Arc::clone(&self.transport);
    let session_id = self.session_id.clone();
    runtime.spawn(async move {
      if let Err(error) = transport
        .send(
          session_id.as_deref(),
          &ferridriver_cdp_proto::web_mcp::CancelInvocation { invocation_id: &id },
        )
        .await
      {
        tracing::debug!(%error, "WebMCP invocation could not be canceled");
      }
    });
  }
}

/// A cookie as `Storage.getCookies` and `Network.getCookies` return it.
pub(super) fn cookie_from_cdp(cookie: Cookie) -> CookieData {
  CookieData {
    name: cookie.name,
    value: cookie.value,
    domain: cookie.domain,
    path: cookie.path,
    secure: cookie.secure,
    http_only: cookie.http_only,
    // -1 is a cookie of the session, and 0 one nobody told of.
    expires: (cookie.expires != 0.0).then_some(cookie.expires),
    same_site: cookie.same_site.and_then(|same_site| match same_site {
      CookieSameSite::Strict => Some(SameSite::Strict),
      CookieSameSite::Lax => Some(SameSite::Lax),
      CookieSameSite::None => Some(SameSite::None),
      CookieSameSite::Unknown => None,
    }),
    url: None,
    partition_key: cookie.partition_key.map(|key| key.top_level_site),
  }
}

/// A cookie as `Network.setCookie` and `Storage.setCookies` take it.
/// Playwright's `SetNetworkCookieParam.url` is forwarded: the browser
/// derives domain and path from it, so `addCookies([{ name, value, url }])`
/// works without either.
pub(super) fn cookie_to_cdp(cookie: &CookieData) -> CookieParam {
  let given = |text: &String| (!text.is_empty()).then(|| text.clone());
  CookieParam {
    name: cookie.name.clone(),
    value: cookie.value.clone(),
    url: cookie.url.clone(),
    domain: given(&cookie.domain),
    path: given(&cookie.path),
    secure: Some(cookie.secure),
    http_only: Some(cookie.http_only),
    expires: cookie.expires,
    same_site: cookie.same_site.map(|same_site| match same_site {
      SameSite::Strict => CookieSameSite::Strict,
      SameSite::Lax => CookieSameSite::Lax,
      SameSite::None => CookieSameSite::None,
    }),
    partition_key: cookie.partition_key.as_deref().map(Into::into),
    ..CookieParam::default()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  /// Read what a browser sent, with what its protocol always says.
  fn told<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> T {
    serde_json::from_value(value).unwrap()
  }
  use crate::backend::cdp::transport::CdpDispatcher;

  fn tracker(page: &str, shared: &crate::backend::SharedPageState) -> Arc<NetworkTracker> {
    let transport = Arc::new(CdpTransport::from_test_dispatcher(Arc::new(CdpDispatcher::new())));
    let requests = shared.requests(Arc::from(page), &Arc::default());
    Arc::new(NetworkTracker::new(transport, requests, Arc::from(page)))
  }

  #[tokio::test]
  async fn tracker_drops_cleanly_without_arc_cycle_and_splits_multiline_provisional_headers() {
    let tracker = tracker("target-1", &crate::backend::SharedPageState::new("target-1"));
    let weak = Arc::downgrade(&tracker);
    let network_log = Arc::new(RwLock::new(Vec::new()));

    tracker
      .on_request_will_be_sent(
        None,
        None,
        &told(json!({
          "loaderId": "loader",
          "initiator": { "type": "script" },
          "requestId": "req-1",
          "request": {
            "url": "https://example.test/api",
            "method": "GET",
            "headers": {
              "X-Multi": "one\ntwo",
              "Accept": "*/*"
            }
          },
          "type": "Fetch"
        })),
        &network_log,
      )
      .await;
    tracker
      .on_response_received(
        None,
        &told(json!({
          "loaderId": "loader",
          "initiator": { "type": "script" },
          "requestId": "req-1",
          "response": {
            "url": "https://example.test/api",
            "status": 200,
            "statusText": "OK",
            "headers": {
              "Set-Cookie": "a=1\nb=2"
            }
          }
        })),
      )
      .await;

    let req = network_log.read().await[0].clone();
    let req_headers = req.headers_array().await;
    let multi_vals: Vec<&str> = req_headers
      .iter()
      .filter(|h| h.name.eq_ignore_ascii_case("x-multi"))
      .map(|h| h.value.as_str())
      .collect();
    assert_eq!(multi_vals, vec!["one", "two"]);

    let resp = req.existing_response().await.expect("response attached");
    let cookies = resp.header_values("set-cookie").await.expect("response cookies");
    assert_eq!(cookies, vec!["a=1", "b=2"]);

    drop(tracker);
    assert!(
      weak.upgrade().is_none(),
      "NetworkTracker must not retain a strong Arc cycle through tracked requests/responses"
    );
  }

  /// A tracker told of one request at a time, and what it announced.
  struct Told {
    tracker: Arc<NetworkTracker>,
    log: Arc<RwLock<Vec<NetworkRequest>>>,
  }

  impl Told {
    fn new() -> Self {
      Self {
        tracker: tracker("target", &crate::backend::SharedPageState::new("target")),
        log: Arc::default(),
      }
    }

    fn response(url: &str, status: i64) -> serde_json::Value {
      json!({ "url": url, "status": status, "statusText": "", "headers": { "seen": "by the page" } })
    }

    async fn request(&self, id: &str, url: &str) {
      let event = json!({
        "requestId": id, "loaderId": "loader", "initiator": { "type": "script" }, "type": "Fetch",
        "request": { "url": url, "method": "GET", "headers": {} }
      });
      self
        .tracker
        .on_request_will_be_sent(None, None, &told(event), &self.log)
        .await;
    }

    async fn redirect(&self, id: &str, from: (&str, i64, bool), to: &str) {
      let event = json!({
        "requestId": id, "loaderId": "loader", "initiator": { "type": "script" }, "type": "Fetch",
        "request": { "url": to, "method": "GET", "headers": {} },
        "redirectResponse": Self::response(from.0, from.1), "redirectHasExtraInfo": from.2
      });
      self
        .tracker
        .on_request_will_be_sent(None, None, &told(event), &self.log)
        .await;
    }

    async fn sent(&self, id: &str, cookie: &str) {
      let event = json!({ "requestId": id, "headers": { "cookie": cookie } });
      self.tracker.on_request_extra_info(&told(event)).await;
    }

    async fn received(&self, id: &str, status: i64, cookie: &str) {
      let event = json!({ "requestId": id, "statusCode": status, "headers": { "set-cookie": cookie } });
      self.tracker.on_response_extra_info(&told(event)).await;
    }

    async fn respond(&self, id: &str, url: &str, status: i64, extra: bool) {
      let event = json!({
        "requestId": id, "loaderId": "loader", "type": "Fetch",
        "response": Self::response(url, status), "hasExtraInfo": extra
      });
      self.tracker.on_response_received(None, &told(event)).await;
    }

    async fn finish(&self, id: &str) {
      let event = json!({ "requestId": id, "timestamp": 1.0, "encodedDataLength": 1.0 });
      self.tracker.on_loading_finished(&told(event)).await;
    }

    async fn fail(&self, id: &str) {
      let event = json!({ "requestId": id, "timestamp": 1.0, "type": "Fetch", "errorText": "net::ERR_ABORTED" });
      self.tracker.on_loading_failed(&told(event)).await;
    }

    /// The `cookie` and `set-cookie` of each request so far.
    async fn cookies(&self) -> Vec<(Option<String>, Option<String>)> {
      let mut seen = Vec::new();
      for request in self.log.read().await.iter() {
        let received = match request.existing_response().await {
          Some(response) => response.header_value("set-cookie").await.unwrap(),
          None => None,
        };
        seen.push((request.header_value("cookie").await.unwrap(), received));
      }
      seen
    }

    fn kept(&self) -> usize {
      let exchanges = lock_map(&self.tracker.exchanges);
      assert!(exchanges.parked.iter().all(|id| exchanges.by_id.contains_key(id)));
      exchanges.by_id.len()
    }
  }

  fn both(sent: &str, received: &str) -> (Option<String>, Option<String>) {
    (Some(sent.to_string()), Some(received.to_string()))
  }

  #[tokio::test]
  async fn an_ended_request_is_let_go_once_its_extra_info_is_in() {
    let page = Told::new();
    page.request("early", "http://a.test/1").await;
    page.sent("early", "sent").await;
    page.received("early", 200, "received").await;
    page.respond("early", "http://a.test/1", 200, true).await;
    page.finish("early").await;
    assert_eq!(page.kept(), 0);

    page.request("late", "http://a.test/2").await;
    page.sent("late", "sent").await;
    page.respond("late", "http://a.test/2", 200, true).await;
    page.finish("late").await;
    assert_eq!(page.kept(), 1);
    page.received("late", 200, "received").await;
    assert_eq!(page.kept(), 0);

    page.request("failed", "http://a.test/3").await;
    page.fail("failed").await;
    page.request("cached", "http://a.test/4").await;
    let served = json!({ "requestId": "cached" });
    page.tracker.on_served_from_cache(&told(served));
    page.respond("cached", "http://a.test/4", 200, true).await;
    page.finish("cached").await;
    assert_eq!(page.kept(), 0);

    assert_eq!(
      page.cookies().await,
      [
        both("sent", "received"),
        both("sent", "received"),
        (None, None),
        (None, None)
      ]
    );
  }

  #[tokio::test]
  async fn each_hop_of_a_redirect_gets_its_own_extra_info() {
    let (first, second) = ("http://a.test/first", "http://a.test/second");
    // In the order the network has them, ahead of the events they belong to,
    // and after everything else.
    for order in ["with", "ahead", "after"] {
      let page = Told::new();
      page.request("1", first).await;
      if order != "after" {
        page.sent("1", "to first").await;
        page.received("1", 302, "of first").await;
      }
      if order == "ahead" {
        page.sent("1", "to second").await;
        page.received("1", 200, "of second").await;
      }
      page.redirect("1", (first, 302, true), second).await;
      if order == "with" {
        page.sent("1", "to second").await;
        page.received("1", 200, "of second").await;
      }
      page.respond("1", second, 200, true).await;
      page.finish("1").await;
      if order == "after" {
        page.sent("1", "to first").await;
        page.received("1", 302, "of first").await;
        page.sent("1", "to second").await;
        page.received("1", 200, "of second").await;
      }
      assert_eq!(
        page.cookies().await,
        [both("to first", "of first"), both("to second", "of second")],
        "{order}"
      );
      assert_eq!(page.kept(), 0, "{order}");
    }
  }

  #[tokio::test]
  async fn a_hop_without_extra_info_takes_none_of_the_next_ones() {
    let (first, second) = ("http://a.test/", "https://a.test/");
    let page = Told::new();
    page.request("1", first).await;
    page.sent("1", "to second").await;
    page.redirect("1", (first, 307, false), second).await;
    page.received("1", 200, "of second").await;
    page.respond("1", second, 200, true).await;
    page.finish("1").await;
    assert_eq!(page.cookies().await, [(None, None), both("to second", "of second")]);
    assert_eq!(page.kept(), 0);
  }

  #[tokio::test]
  async fn a_response_after_an_answered_challenge_gets_the_last_trip() {
    let page = Told::new();
    page.request("1", "http://a.test/").await;
    page.sent("1", "without credentials").await;
    page.received("1", 401, "challenge").await;
    page.sent("1", "with credentials").await;
    page.respond("1", "http://a.test/", 200, true).await;
    page.received("1", 200, "answer").await;
    page.finish("1").await;
    assert_eq!(page.cookies().await, [both("with credentials", "answer")]);
    assert_eq!(page.kept(), 0);
  }

  #[tokio::test]
  async fn extra_info_that_is_never_matched_does_not_pile_up() {
    let page = Told::new();
    for index in 0..PARKED_EXCHANGES * 2 {
      let id = format!("unannounced-{index}");
      page.sent(&id, "sent").await;
      let id = format!("promised-{index}");
      page.request(&id, "http://a.test/").await;
      page.respond(&id, "http://a.test/", 200, true).await;
      page.finish(&id).await;
    }
    assert_eq!(page.kept(), PARKED_EXCHANGES);
  }

  #[test]
  fn cookie_from_and_to_cdp_roundtrips_string_and_object_partition_keys() {
    let legacy = serde_json::json!({
      "name": "__Host-a",
      "value": "1",
      "domain": "embed.example.com",
      "path": "/",
      "secure": true,
      "httpOnly": true,
      "sameSite": "None",
      "partitionKey": "https://top.example.com"
    });
    let from_legacy = cookie_from_cdp(told(legacy));
    assert_eq!(from_legacy.partition_key.as_deref(), Some("https://top.example.com"));

    let chrome129 = serde_json::json!({
      "name": "__Host-b",
      "value": "2",
      "domain": "embed.example.com",
      "path": "/",
      "secure": true,
      "httpOnly": false,
      "partitionKey": {
        "topLevelSite": "https://parent.example.org",
        "hasCrossSiteAncestor": true
      }
    });
    let from_obj = cookie_from_cdp(told(chrome129));
    assert_eq!(from_obj.partition_key.as_deref(), Some("https://parent.example.org"));

    let wire = serde_json::to_value(cookie_to_cdp(&from_obj)).unwrap();
    assert_eq!(
      wire["partitionKey"],
      serde_json::json!({
        "topLevelSite": "https://parent.example.org",
        "hasCrossSiteAncestor": false
      })
    );
    let roundtrip = cookie_from_cdp(told(wire));
    assert_eq!(roundtrip.partition_key, from_obj.partition_key);

    let plain = cookie_from_cdp(told(serde_json::json!({
      "name": "plain",
      "value": "x",
      "domain": "example.com",
      "path": "/"
    })));
    assert_eq!(plain.partition_key, None);
    assert!(cookie_to_cdp(&plain).partition_key.is_none());
  }

  #[tokio::test]
  async fn tracker_scrubs_bound_secret_headers_from_network_log_events_and_extra_info() {
    use crate::secret_fill::{ScopedSecretStore, SecretHeaderBinding};

    let mut store = ScopedSecretStore::new();
    store.insert(
      "API_KEY",
      "sk-super-secret-7777",
      vec!["https://api.example.test".to_owned()],
    );
    store.add_header_binding(SecretHeaderBinding {
      origins: vec!["https://api.example.test".to_owned()],
      path_prefix: None,
      methods: Vec::new(),
      header_name: "Authorization".to_owned(),
      prefix: Some("Bearer ".to_owned()),
      secret_name: "API_KEY".to_owned(),
    });
    let shared = crate::backend::SharedPageState::new("target-sec");
    shared.scoped_secrets.store(Some(Arc::new(store)));
    let tracker = tracker("target-sec", &shared);
    let network_log = Arc::new(RwLock::new(Vec::new()));
    let mut sub = shared.events.subscribe();

    tracker
      .on_request_will_be_sent(
        None,
        None,
        &told(json!({
          "loaderId": "loader",
          "initiator": { "type": "script" },
          "requestId": "req-sec-1",
          "request": {
            "url": "https://api.example.test/v1/orders",
            "method": "POST",
            "headers": {
              "Authorization": "Bearer sk-super-secret-7777",
              "X-Custom": "contains sk-super-secret-7777",
              "Accept": "application/json"
            }
          },
          "type": "Fetch"
        })),
        &network_log,
      )
      .await;
    tracker
      .on_request_extra_info(&told(json!({
        "requestId": "req-sec-1",
        "headers": {
          "Authorization": "Bearer sk-super-secret-7777",
          "Accept": "application/json"
        }
      })))
      .await;

    let logged = network_log.read().await;
    assert_eq!(logged.len(), 1);
    let req = &logged[0];
    assert_eq!(
      req.headers().get("authorization").map(String::as_str),
      Some("[REDACTED]")
    );
    assert_eq!(req.headers().get("x-custom").map(String::as_str), Some("[REDACTED]"));
    assert_eq!(
      req.headers().get("accept").map(String::as_str),
      Some("application/json")
    );

    let all_hdrs = req.all_headers().await.expect("all_headers");
    assert_eq!(all_hdrs.get("authorization").map(String::as_str), Some("[REDACTED]"));
    assert_eq!(all_hdrs.get("accept").map(String::as_str), Some("application/json"));

    // PageEvent::Request must also carry scrubbed headers only.
    let ev = sub.recv().await.expect("PageEvent::Request");
    match ev {
      crate::events::PageEvent::Request(ev_req) => {
        assert_eq!(
          ev_req.headers().get("authorization").map(String::as_str),
          Some("[REDACTED]")
        );
      },
      other => panic!("expected PageEvent::Request, got {other:?}"),
    }
  }
}
