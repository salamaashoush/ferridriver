//! `BidiNetworkTracker` — per-page live `Request`/`Response` bookkeeping and auth handling.

use ferridriver_bidi_proto::network::{
  AuthCredentials, AuthRequiredParameters, BeforeRequestSentParameters, ContinueWithAuth, ContinueWithAuthAction,
  DataType, FetchErrorParameters, FetchTimingInfo, Header, Initiator, InitiatorType, RequestData,
  ResponseCompletedParameters, ResponseData, ResponseStartedParameters,
};

use super::super::{Arc, BodyFn, NetworkRequest, NetworkSettings, RequestInit, Response, ResponseInit, RwLock};
use crate::backend::requests::{Open, Requests};
use crate::network::{MeasuredSizes, RequestTiming, ResourceType};

use super::route_actions::{auth_attempt_key, forget_auth_attempts};

/// Per-page bookkeeping for live `Request` / `Response` lifecycle objects
/// across the `BiDi` network event sequence (`beforeRequestSent` →
/// `responseStarted` → `responseCompleted` / `fetchError`).
///
/// W3C `BiDi` today does not expose `WebSocket` frame events — Playwright's
/// own `BiDi` backend skips `WebSocket` handling for the same reason — so
/// `WebSocket.body()` / `WebSocket` frame observation surface the typed
/// `FerriError::Unsupported` instead of dangling indefinitely.
pub(super) struct BidiNetworkTracker {
  session: Arc<crate::backend::bidi::session::BidiSession>,
  /// Owning page's top-level browsing-context id — stamped on every
  /// captured `Request` as its `page_guid` for context-level page
  /// attribution.
  context_id: Arc<str>,
  requests: Arc<Requests>,
  /// Shared with [`BidiPage::http_credentials`] — answers
  /// `network.authRequired` challenges.
  credentials: Arc<std::sync::Mutex<Option<Vec<crate::options::HttpCredentials>>>>,
  /// Shared with [`BidiPage::network`]; its proxy's credentials answer
  /// the proxy's challenges.
  network: Arc<std::sync::Mutex<NetworkSettings>>,
  /// Request ids already answered with `provideCredentials`. A repeat
  /// challenge for the same request means the credentials were wrong —
  /// cancel instead of looping (Playwright's
  /// `_attemptedAuthentications`). Cleared on request completion.
  attempted_auth: std::sync::Mutex<rustc_hash::FxHashSet<String>>,
}

impl BidiNetworkTracker {
  pub(super) fn new(
    session: Arc<crate::backend::bidi::session::BidiSession>,
    context_id: Arc<str>,
    requests: Arc<Requests>,
    credentials: Arc<std::sync::Mutex<Option<Vec<crate::options::HttpCredentials>>>>,
    network: Arc<std::sync::Mutex<NetworkSettings>>,
  ) -> Self {
    Self {
      session,
      context_id,
      requests,
      credentials,
      network,
      attempted_auth: std::sync::Mutex::new(rustc_hash::FxHashSet::default()),
    }
  }

  pub(super) async fn on_before_request_sent(
    &self,
    params: &BeforeRequestSentParameters,
    network_log: &RwLock<Vec<NetworkRequest>>,
  ) {
    let req = &params.request;
    let mut header_entries = header_entries(&req.headers);
    self.requests.scrub(&mut header_entries);
    let post_data = match req.body_size {
      Some(1..) => self.session.get_request_body(&req.request).await,
      _ => None,
    };
    // A redirect goes by the id of the request before it.
    let previous = (params.redirect_count > 0).then(|| self.requests.take(&req.request));
    let init = RequestInit {
      id: req.request.clone(),
      url: req.url.clone(),
      method: req.method.clone(),
      resource_type: resource_type(req, params.initiator.as_ref()),
      is_navigation_request: params.navigation.is_some(),
      post_data,
      headers: crate::network::headers_array_to_map(&header_entries),
      frame_id: params.context.clone(),
      page_guid: None,
      redirected_from: previous.flatten().map(|open| open.request),
      // BiDi event `timestamp` is epoch milliseconds.
      timing: (params.timestamp > 0).then(|| RequestTiming {
        start_time: crate::backend::common::u64_to_f64(params.timestamp),
        ..RequestTiming::empty()
      }),
      raw_headers_fn: Some(crate::network::known_raw_headers(header_entries)),
    };
    let Some(request) = self.requests.begin(init, 0.0) else {
      return;
    };
    request.measured(MeasuredSizes {
      request_body: req.body_size,
      ..MeasuredSizes::default()
    });
    // A child frame's document is a navigation of its own browsing context.
    let of_page = params.context.as_deref() == Some(&*self.context_id);
    let document = params.navigation.as_deref().filter(|_| of_page);
    self.requests.announce(request, document, network_log).await;
  }

  pub(super) async fn on_response_started(&self, params: &ResponseStartedParameters) {
    let id = &*params.request.request;
    if let Some(open) = self.requests.get(id) {
      open.request.update_timing(timing(&params.request.timings));
      let response = self.build_response(open.request, &params.response, id);
      self.requests.answered(response).await;
    }
  }

  pub(super) async fn on_response_completed(&self, params: &ResponseCompletedParameters) {
    let id = &*params.request.request;
    // A redirect is kept for the request that follows it under the same id.
    let redirected = matches!(params.response.status, 301 | 302 | 303 | 307 | 308);
    let open = if redirected {
      self.requests.get(id)
    } else {
      self.requests.take(id)
    };
    let Some(Open { request, .. }) = open else { return };
    // One from the cache may have no start of its own.
    if request.existing_response().await.is_none() {
      request.update_timing(timing(&params.request.timings));
      let response = self.build_response(request.clone(), &params.response, id);
      self.requests.answered(response).await;
    }
    self.forget_auth_attempts(id);
    let ended = params.request.timings.response_end;
    let end = if ended > 0.0 {
      ended - request.timing().start_time
    } else {
      -1.0
    };
    let sizes = MeasuredSizes {
      request_body: params.request.body_size,
      response_headers: params.response.headers_size.filter(|size| *size > 0),
      response_body: params.response.body_size,
      ..MeasuredSizes::default()
    };
    self.requests.finished(request, end, sizes).await;
  }

  pub(super) async fn on_fetch_error(&self, params: &FetchErrorParameters) {
    let id = &*params.request.request;
    self.forget_auth_attempts(id);
    if let Some(open) = self.requests.take(id) {
      self.requests.failed(open.request, -1.0, &params.error_text).await;
    }
  }

  fn forget_auth_attempts(&self, request: &str) {
    let mut attempted = self
      .attempted_auth
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    forget_auth_attempts(&mut attempted, request);
  }

  /// The session-wide `authRequired`-phase intercept pauses every auth
  /// challenge; this either answers it from the stored credentials or
  /// cancels it (surfacing the 401). Model:
  /// `bidiNetworkManager.ts::_onAuthRequired`. The
  /// `network.continueWithAuth` round-trip is spawned so the event
  /// listener never stalls behind it; a failure (e.g. the request died
  /// while the answer was in flight) is logged, matching Playwright's
  /// `sendMayFail`.
  pub(super) fn on_auth_required(&self, params: &AuthRequiredParameters) {
    let request_id = &*params.request.request;
    let is_basic = params
      .response
      .auth_challenges
      .iter()
      .flatten()
      .any(|challenge| challenge.scheme.starts_with("Basic"));
    let creds = self.credentials.lock().ok().and_then(|slot| slot.clone());
    let matching = creds
      .as_deref()
      .and_then(|list| crate::options::matching_http_credentials(list, &params.request.url));
    // Chromium reports neither the challenges nor reliably the status
    // over BiDi, so as in `bidiNetworkManager.ts` a challenge that is not
    // a plain 401 and matches no site credentials is taken for the proxy's.
    let status = params.response.status;
    let from_proxy = status == 407 || (status != 401 && matching.is_none());
    let answering = if from_proxy {
      self.network.lock().ok().and_then(|network| {
        network
          .proxy
          .as_ref()
          .and_then(crate::options::ProxyConfig::credentials)
      })
    } else {
      matching.filter(|_| is_basic).cloned()
    };
    // A second challenge for the same request: the credentials were
    // rejected — cancel so the 401 surfaces instead of retrying forever.
    let credentials = answering.filter(|_| {
      self
        .attempted_auth
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(auth_attempt_key(request_id, from_proxy))
    });
    let session = Arc::clone(&self.session);
    let request = params.request.request.clone();
    tracing::debug!(
      context = %self.context_id,
      request,
      event_context = ?params.context,
      answered = credentials.is_some(),
      "answering HTTP authentication challenge"
    );
    tokio::spawn(async move {
      let answer = ContinueWithAuth {
        request: &request,
        action: if credentials.is_some() {
          ContinueWithAuthAction::ProvideCredentials
        } else {
          ContinueWithAuthAction::Cancel
        },
        credentials: credentials.map(|credentials| AuthCredentials {
          username: credentials.username,
          password: credentials.password,
        }),
      };
      if let Err(e) = session.send(&answer).await {
        tracing::debug!("network.continueWithAuth failed: {e}");
      }
    });
  }

  fn build_response(&self, request: NetworkRequest, resp: &ResponseData, request_id: &str) -> Response {
    let entries = header_entries(&resp.headers);
    Response::new(ResponseInit {
      request,
      url: resp.url.clone(),
      status: i64::try_from(resp.status).unwrap_or(0),
      status_text: resp.status_text.clone(),
      // `BiDi` tells of the cache, not of a service worker.
      from_service_worker: false,
      // e.g. "http/1.1", the same source as Playwright's
      // `_setHttpVersion(params.response.protocol)`.
      http_version: Some(resp.protocol.clone()).filter(|protocol| !protocol.is_empty()),
      headers: crate::network::headers_array_to_map(&entries),
      // `BiDi` tells neither the server's address nor of its certificate.
      remote_addr: None,
      security_details: None,
      body_fn: Some(self.make_body_fn(request_id)),
      raw_headers_fn: Some(crate::network::known_raw_headers(entries)),
    })
  }

  fn make_body_fn(&self, request_id: &str) -> BodyFn {
    let session = Arc::clone(&self.session);
    let request_id = request_id.to_string();
    Arc::new(move || {
      let session = Arc::clone(&session);
      let request_id = request_id.clone();
      Box::pin(async move { session.body(&request_id, DataType::Response).await })
    })
  }
}

/// Firefox tells every moment in milliseconds since the epoch, and 0 for one
/// that never came.
fn timing(told: &FetchTimingInfo) -> RequestTiming {
  let after_start = |at: f64| if at > 0.0 { at - told.request_time } else { -1.0 };
  RequestTiming {
    start_time: told.request_time,
    domain_lookup_start: after_start(told.dns_start),
    domain_lookup_end: after_start(told.dns_end),
    connect_start: after_start(told.connect_start),
    secure_connection_start: after_start(told.tls_start),
    connect_end: after_start(told.connect_end),
    request_start: after_start(told.request_start),
    response_start: after_start(told.response_start),
    response_end: -1.0,
  }
}

/// Serialized origin (`scheme://host[:port]`) for permission grants and
/// credential-origin matching. Opaque origins (`data:`, `about:`,
/// unparsable URLs) return `None` — grants/credentials never apply to
/// them (Playwright skips `'null'` origins the same way).
pub(in crate::backend::bidi::page) fn permissions_origin(url: &str) -> Option<String> {
  let parsed = reqwest::Url::parse(url).ok()?;
  let origin = parsed.origin();
  if !origin.is_tuple() {
    return None;
  }
  Some(origin.ascii_serialization())
}

/// Map `BiDi` `RequestData.destination` / `initiatorType` / `event.initiator.type`
/// into Playwright's canonical `ResourceType` vocabulary (mirrors
/// `bidiNetworkManager.ts::resourceTypeFromBidi`).
pub(in crate::backend::bidi::page) fn resource_type(
  request: &RequestData,
  initiator: Option<&Initiator>,
) -> ResourceType {
  match request.destination.as_str() {
    "audio" | "video" => ResourceType::Media,
    "audioworklet" | "paintworklet" | "script" | "serviceworker" | "sharedworker" | "worker" => ResourceType::Script,
    "document" | "frame" | "iframe" => ResourceType::Document,
    "font" => ResourceType::Font,
    "image" => ResourceType::Image,
    "style" => ResourceType::Stylesheet,
    "track" => ResourceType::TextTrack,
    "" => match request.initiator_type.as_deref() {
      Some("fetch") => ResourceType::Fetch,
      Some("font") => ResourceType::Font,
      Some("xmlhttprequest") => ResourceType::Xhr,
      None => match initiator.and_then(|initiator| initiator.r#type) {
        Some(InitiatorType::Script) => ResourceType::Xhr,
        _ => ResourceType::Document,
      },
      Some(_) => ResourceType::Other,
    },
    _ => ResourceType::Other,
  }
}

/// The headers one by one: one sent twice arrives as two.
pub(in crate::backend::bidi::page) fn header_entries(headers: &[Header]) -> Vec<crate::network::HeaderEntry> {
  headers
    .iter()
    .map(|header| crate::network::HeaderEntry {
      name: header.name.clone(),
      value: header.value.as_sent().to_owned(),
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use futures::{SinkExt as _, StreamExt as _};
  use serde_json::json;
  use tokio_tungstenite::tungstenite::Message;

  use super::*;

  /// A session with a browser that has nothing to say.
  async fn session() -> Arc<crate::backend::bidi::session::BidiSession> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
      let (stream, _) = listener.accept().await.unwrap();
      let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
      while let Some(Ok(message)) = socket.next().await {
        let Ok(command) = serde_json::from_str::<serde_json::Value>(message.to_text().unwrap_or_default()) else {
          continue;
        };
        let result = match command["method"].as_str() {
          Some("session.new") => json!({ "sessionId": "s", "capabilities": { "browserName": "firefox" } }),
          Some("session.subscribe") => json!({ "subscription": "all" }),
          Some("browser.getUserContexts") => json!({ "userContexts": [] }),
          Some("network.addDataCollector") => json!({ "collector": "c" }),
          Some("network.addIntercept") => json!({ "intercept": "i" }),
          _ => json!({}),
        };
        let answer = json!({ "type": "success", "id": command["id"], "result": result });
        if socket.send(Message::text(answer.to_string())).await.is_err() {
          return;
        }
      }
    });
    let connected = crate::backend::bidi::session::BidiSession::connect_with_proxy(&url, None).await;
    Arc::new(connected.unwrap())
  }

  fn told<T: serde::de::DeserializeOwned>(event: serde_json::Value) -> T {
    serde_json::from_value(event).unwrap()
  }

  /// What every network event says, with `more` of its own.
  fn event(id: &str, url: &str, redirects: u64, more: &serde_json::Value) -> serde_json::Value {
    let mut event = json!({
      "context": "page", "isBlocked": false, "navigation": null, "redirectCount": redirects, "timestamp": 1,
      "request": { "request": id, "url": url, "method": "GET", "headers": [], "cookies": [], "headersSize": 0,
        "bodySize": 0, "destination": "", "initiatorType": "fetch",
        "timings": { "timeOrigin": 0, "requestTime": 0, "redirectStart": 0, "redirectEnd": 0, "fetchStart": 0,
          "dnsStart": 0, "dnsEnd": 0, "connectStart": 0, "connectEnd": 0, "tlsStart": 0, "requestStart": 0,
          "responseStart": 0, "responseEnd": 0 } },
    });
    for (name, value) in more.as_object().unwrap() {
      event[name] = value.clone();
    }
    event
  }

  fn answered(url: &str, status: u16) -> serde_json::Value {
    json!({ "response": { "url": url, "protocol": "http/1.1", "status": status, "statusText": "", "fromCache": false,
      "headers": [], "mimeType": "", "bytesReceived": 0, "headersSize": 0, "bodySize": 0, "content": { "size": 0 } } })
  }

  #[tokio::test]
  async fn a_finished_request_is_let_go_and_a_redirect_waits_for_the_next() {
    let tracker = Arc::new(BidiNetworkTracker::new(
      session().await,
      Arc::from("page"),
      crate::backend::SharedPageState::new("page").requests(Arc::from("page"), &Arc::default()),
      Arc::default(),
      Arc::default(),
    ));
    let log = Arc::new(RwLock::new(Vec::new()));

    for (url, status, redirects) in [("http://a.test/old", 302, 0), ("http://a.test/new", 200, 1)] {
      let sent = told(event("1", url, redirects, &json!({})));
      tracker.on_before_request_sent(&sent, &log).await;
      let started = told(event("1", url, redirects, &answered(url, status)));
      tracker.on_response_started(&started).await;
      let completed = told(event("1", url, redirects, &answered(url, status)));
      tracker.on_response_completed(&completed).await;
    }
    assert!(tracker.requests.get("1").is_none());
    let last = log.read().await.last().cloned().unwrap();
    assert_eq!(last.redirected_from().unwrap().url(), "http://a.test/old");
  }
}
