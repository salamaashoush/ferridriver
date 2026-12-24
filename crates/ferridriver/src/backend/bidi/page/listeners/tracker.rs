//! `BidiNetworkTracker` — per-page live `Request`/`Response` bookkeeping and auth handling.

use ferridriver_bidi_proto::network::{
  AuthCredentials, AuthRequiredParameters, BeforeRequestSentParameters, ContinueWithAuth, ContinueWithAuthAction,
  DataType, FetchErrorParameters, Header, Initiator, InitiatorType, RequestData, ResponseCompletedParameters,
  ResponseData, ResponseStartedParameters,
};

use super::super::{
  Arc, BodyFn, EventEmitter, FxHashMap, NetworkRequest, NetworkSettings, PageEvent, RequestInit, Response,
  ResponseInit, RwLock, network,
};
use crate::network::ResourceType;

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
  requests: std::sync::Mutex<FxHashMap<String, NetworkRequest>>,
  responses: std::sync::Mutex<FxHashMap<String, Response>>,
  nav_request_slot: crate::network::NavRequestSlot,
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
  scoped_secrets: Arc<arc_swap::ArcSwapOption<crate::secret_fill::ScopedSecretStore>>,
}

impl BidiNetworkTracker {
  pub(super) fn new(
    session: Arc<crate::backend::bidi::session::BidiSession>,
    context_id: Arc<str>,
    nav_request_slot: crate::network::NavRequestSlot,
    credentials: Arc<std::sync::Mutex<Option<Vec<crate::options::HttpCredentials>>>>,
    network: Arc<std::sync::Mutex<NetworkSettings>>,
    scoped_secrets: Arc<arc_swap::ArcSwapOption<crate::secret_fill::ScopedSecretStore>>,
  ) -> Self {
    Self {
      session,
      context_id,
      requests: std::sync::Mutex::new(FxHashMap::default()),
      responses: std::sync::Mutex::new(FxHashMap::default()),
      nav_request_slot,
      credentials,
      network,
      attempted_auth: std::sync::Mutex::new(rustc_hash::FxHashSet::default()),
      scoped_secrets,
    }
  }

  pub(super) async fn on_before_request_sent(
    self: &Arc<Self>,
    params: &BeforeRequestSentParameters,
    emitter: &EventEmitter,
    network_log: &Arc<RwLock<Vec<NetworkRequest>>>,
  ) {
    let req = &params.request;
    let id = req.request.clone();
    let mut header_entries = header_entries(&req.headers);
    if let Some(store) = self.scoped_secrets.load_full() {
      store.scrub_header_entries(&mut header_entries);
    }
    let headers = crate::network::headers_array_to_map(&header_entries);
    let raw_headers_fn = crate::network::known_raw_headers(header_entries);
    let resource_type = resource_type(req, params.initiator.as_ref());
    let body_size = req.body_size.unwrap_or(0);
    let post_data = if body_size > 0 {
      self.session.get_request_body(&id).await
    } else {
      None
    };

    // Redirects: BiDi reuses the request id and signals the prior with
    // `redirectCount`. When the count > 0, treat it like the next hop.
    let redirected_from = if params.redirect_count > 0 {
      self
        .requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&id)
    } else {
      None
    };

    let new_request = network::Request::new(RequestInit {
      id: id.clone(),
      url: req.url.clone(),
      method: req.method.clone(),
      resource_type,
      is_navigation_request: params.navigation.is_some(),
      post_data,
      headers,
      frame_id: params.context.clone(),
      page_guid: Some(self.context_id.to_string()),
      redirected_from,
      // BiDi event `timestamp` is epoch milliseconds.
      timing: (params.timestamp > 0).then(|| network::RequestTiming {
        start_time: crate::backend::common::u64_to_f64(params.timestamp),
        ..network::RequestTiming::empty()
      }),
      raw_headers_fn: Some(raw_headers_fn),
    });
    if req.headers_size > 0 || body_size > 0 {
      new_request.update_sizes(network::RequestSizes {
        request_body: body_size,
        request_headers: req.headers_size,
        response_body: 0,
        response_headers: 0,
      });
    }

    self
      .requests
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .insert(id, new_request.clone());

    // Main-document navigations: update the per-page slot so
    // `BidiPage::goto` / `reload` / `go_back` / `go_forward` can
    // resolve the final main-document `Response` after the
    // lifecycle wait completes. BiDi flags a navigation request via
    // the `navigation` field on `network.beforeRequestSent`; the
    // slot therefore tracks each redirect hop (same request id,
    // reused across the chain). A child frame's document is a
    // navigation request of its own browsing context.
    if new_request.is_navigation_request() && new_request.frame_id() == Some(&*self.context_id) {
      self.nav_request_slot.set(new_request.clone());
    }

    crate::state::push_capped(
      &mut *network_log.write().await,
      new_request.clone(),
      crate::state::NETWORK_LOG_CAP,
    );
    emitter.emit(PageEvent::Request(new_request));
  }

  pub(super) async fn on_response_started(
    self: &Arc<Self>,
    params: &ResponseStartedParameters,
    emitter: &EventEmitter,
  ) {
    let request_id = &*params.request.request;
    let Some(req) = self
      .requests
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .get(request_id)
      .cloned()
    else {
      return;
    };
    let response = self.build_response(req.clone(), &params.response, request_id);
    self
      .responses
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .insert(request_id.to_string(), response.clone());
    req.set_response(&response).await;
    emitter.emit(PageEvent::Response(response));
  }

  pub(super) async fn on_response_completed(
    self: &Arc<Self>,
    params: &ResponseCompletedParameters,
    emitter: &EventEmitter,
  ) {
    let request_id = &*params.request.request;
    let Some(req) = self
      .requests
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .get(request_id)
      .cloned()
    else {
      return;
    };
    // BiDi sometimes omits responseStarted (e.g. cache-served responses);
    // synthesise the Response here if necessary.
    let mut synthesized = None;
    if req.existing_response().await.is_none() {
      let response = self.build_response(req.clone(), &params.response, request_id);
      req.set_response(&response).await;
      emitter.emit(PageEvent::Response(response.clone()));
      synthesized = Some(response);
    }
    let sizes = network::RequestSizes {
      request_body: params.request.body_size.unwrap_or(0),
      request_headers: params.request.headers_size,
      response_body: params.response.bytes_received,
      response_headers: params.response.headers_size.unwrap_or(0),
    };
    if [
      sizes.request_body,
      sizes.request_headers,
      sizes.response_body,
      sizes.response_headers,
    ] != [0; 4]
    {
      req.update_sizes(sizes);
    }
    let response = synthesized.or_else(|| {
      self
        .responses
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(request_id)
    });
    if let Some(resp) = response {
      resp.finish_success().await;
    }
    forget_auth_attempts(
      &mut self
        .attempted_auth
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner),
      request_id,
    );
    // A redirect is kept for the request that follows it under the same id.
    if !matches!(params.response.status, 301 | 302 | 303 | 307 | 308) {
      self
        .requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(request_id);
    }
    emitter.emit(PageEvent::RequestFinished(req));
  }

  /// The session-wide `authRequired`-phase intercept pauses every auth
  /// challenge; this either answers it from the stored credentials or
  /// cancels it (surfacing the 401). Model:
  /// `bidiNetworkManager.ts::_onAuthRequired`. The
  /// `network.continueWithAuth` round-trip is spawned so the event
  /// listener never stalls behind it; a failure (e.g. the request died
  /// while the answer was in flight) is logged, matching Playwright's
  /// `sendMayFail`.
  pub(super) fn on_auth_required(self: &Arc<Self>, params: &AuthRequiredParameters) {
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

  pub(super) async fn on_fetch_error(self: &Arc<Self>, params: &FetchErrorParameters, emitter: &EventEmitter) {
    let request_id = &*params.request.request;
    let Some(req) = self
      .requests
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .remove(request_id)
    else {
      return;
    };
    let error_text = if params.error_text.is_empty() {
      "net::ERR_FAILED".to_string()
    } else {
      params.error_text.clone()
    };
    req.set_failure(error_text.clone());
    let response = self
      .responses
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .remove(request_id);
    if let Some(resp) = response {
      resp.finish_failure(crate::error::FerriError::backend(error_text)).await;
    }
    forget_auth_attempts(
      &mut self
        .attempted_auth
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner),
      request_id,
    );
    emitter.emit(PageEvent::RequestFailed(req));
  }

  fn build_response(self: &Arc<Self>, request: NetworkRequest, resp: &ResponseData, request_id: &str) -> Response {
    let entries = header_entries(&resp.headers);
    Response::new(ResponseInit {
      request,
      url: resp.url.clone(),
      status: i64::try_from(resp.status).unwrap_or(0),
      status_text: resp.status_text.clone(),
      from_service_worker: resp.from_cache,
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

  fn make_body_fn(self: &Arc<Self>, request_id: &str) -> BodyFn {
    let session = Arc::clone(&self.session);
    let request_id = request_id.to_string();
    Arc::new(move || {
      let session = Arc::clone(&session);
      let request_id = request_id.clone();
      Box::pin(async move { session.body(&request_id, DataType::Response).await })
    })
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
      crate::network::NavRequestSlot::new(),
      Arc::default(),
      Arc::default(),
      Arc::new(arc_swap::ArcSwapOption::empty()),
    ));
    let log = Arc::new(RwLock::new(Vec::new()));
    let emitter = EventEmitter::new();
    let kept = || {
      (
        tracker.requests.lock().unwrap().len(),
        tracker.responses.lock().unwrap().len(),
      )
    };

    for (url, status, redirects) in [("http://a.test/old", 302, 0), ("http://a.test/new", 200, 1)] {
      let sent = told(event("1", url, redirects, &json!({})));
      tracker.on_before_request_sent(&sent, &emitter, &log).await;
      let started = told(event("1", url, redirects, &answered(url, status)));
      tracker.on_response_started(&started, &emitter).await;
      let completed = told(event("1", url, redirects, &answered(url, status)));
      tracker.on_response_completed(&completed, &emitter).await;
    }
    assert_eq!(kept(), (0, 0));
    let last = log.read().await.last().cloned().unwrap();
    assert_eq!(last.redirected_from().unwrap().url(), "http://a.test/old");
  }
}
