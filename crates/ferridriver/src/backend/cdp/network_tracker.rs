//! CDP per-page network request/response tracking, `WebMCP` invocation guard, and cookie conversion.

use ferridriver_cdp_proto::network::{
  Cookie, CookieParam, CookieSameSite, LoadingFailedEvent, LoadingFinishedEvent, RequestWillBeSentEvent,
  RequestWillBeSentExtraInfoEvent, ResourceTiming, Response as ToldResponse, ResponseReceivedEvent,
  ResponseReceivedExtraInfoEvent, WebSocketCreatedEvent, WebSocketFrame, WebSocketFrameErrorEvent,
};
use ferridriver_types::protocol::name_of;

use super::*;
use crate::backend::SameSite;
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
  session_id: Option<Arc<str>>,
  /// Owning page's target id — stamped on every captured `Request` as
  /// its `page_guid` for context-level page attribution (HAR pages,
  /// page-scoped HAR update recording).
  target_id: Arc<str>,
  requests: std::sync::Mutex<FxHashMap<String, network::Request>>,
  responses: std::sync::Mutex<FxHashMap<String, Response>>,
  websockets: std::sync::Mutex<FxHashMap<String, WebSocket>>,
  // Buffered extra-info events that may arrive before the main events.
  pending_request_extra: std::sync::Mutex<FxHashMap<String, Vec<HeaderEntry>>>,
  pending_response_extra: std::sync::Mutex<FxHashMap<String, Vec<HeaderEntry>>>,
  nav_request_slot: crate::network::NavRequestSlot,
  scoped_secrets: Arc<arc_swap::ArcSwapOption<crate::secret_fill::ScopedSecretStore>>,
}

fn lock_map<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Build an optional raw-headers fallback for provisional CDP headers without
/// capturing the [`NetworkTracker`] (which would form an `Arc` cycle through
/// `requests`/`responses`). When no provisional value carries CDP's `\n`
/// multi-value join, `None` lets [`Request`]/[`Response`] fall back directly
/// to `provisional_headers` with zero closure allocation.
fn provisional_raw_headers_fn(headers: &Headers) -> Option<RawHeadersFn> {
  headers
    .values()
    .any(|v| v.contains('\n'))
    .then(|| crate::network::known_raw_headers(crate::network::headers_map_to_split_array(headers, "\n", "\n")))
}

impl NetworkTracker {
  pub(super) fn new(
    transport: Arc<CdpTransport>,
    session_id: Option<Arc<str>>,
    target_id: Arc<str>,
    nav_request_slot: crate::network::NavRequestSlot,
    scoped_secrets: Arc<arc_swap::ArcSwapOption<crate::secret_fill::ScopedSecretStore>>,
  ) -> Self {
    Self {
      transport,
      session_id,
      target_id,
      requests: std::sync::Mutex::new(FxHashMap::default()),
      responses: std::sync::Mutex::new(FxHashMap::default()),
      websockets: std::sync::Mutex::new(FxHashMap::default()),
      pending_request_extra: std::sync::Mutex::new(FxHashMap::default()),
      pending_response_extra: std::sync::Mutex::new(FxHashMap::default()),
      nav_request_slot,
      scoped_secrets,
    }
  }

  pub(super) async fn on_request_will_be_sent(
    self: &Arc<Self>,
    event: &RequestWillBeSentEvent,
    network_log: &Arc<RwLock<Vec<NetworkRequest>>>,
    emitter: &crate::events::EventEmitter,
  ) {
    let request_id = event.request_id.clone();
    let request = &event.request;
    let mut headers: Headers = request.headers.clone().into_iter().collect();
    if let Some(store) = self.scoped_secrets.load_full() {
      store.scrub_headers(&mut headers);
    }

    // Redirect detection: when redirectResponse is set we synthesise a
    // Response on the prior request, then create a NEW request linked
    // to it via redirected_from. Same CDP requestId is reused for the
    // chain, so we re-key the prior in the tracker map.
    let redirected_from = if let Some(redirect_resp) = &event.redirect_response {
      let prev = lock_map(&self.requests).remove(&request_id);
      if let Some(prev) = prev {
        let synthesised = self.build_response(prev.clone(), redirect_resp, &request_id);
        prev.set_response(&synthesised).await;
        synthesised.finish_success().await;
        emitter.emit(crate::events::PageEvent::Response(synthesised));
        emitter.emit(crate::events::PageEvent::RequestFinished(prev.clone()));
        Some(prev)
      } else {
        None
      }
    } else {
      None
    };

    let raw_headers_fn = provisional_raw_headers_fn(&headers);

    // `wallTime` is epoch seconds — the one wall-clock sample CDP
    // provides for a request (`ResourceTiming.requestTime` is monotonic).
    let timing = (event.wall_time > 0.0).then(|| network::RequestTiming {
      start_time: event.wall_time * 1000.0,
      ..network::RequestTiming::empty()
    });

    let new_request = network::Request::new(RequestInit {
      id: request_id.clone(),
      url: request.url.clone(),
      method: request.method.clone(),
      resource_type: event.r#type.map_or_default(name_of),
      // CDP marks a document's request by naming it after its loader.
      is_navigation_request: event.request_id == event.loader_id,
      post_data: request.post_data.as_ref().map(|body| body.clone().into_bytes()),
      headers,
      frame_id: event.frame_id.clone(),
      page_guid: Some(self.target_id.to_string()),
      redirected_from,
      timing,
      raw_headers_fn,
    });

    let extras = lock_map(&self.pending_request_extra).remove(&request_id);
    if let Some(extras) = extras {
      new_request.set_raw_headers(extras).await;
    }

    lock_map(&self.requests).insert(request_id, new_request.clone());

    // Main-document navigations: update the per-page slot so
    // `AnyPage::goto` / `reload` / history traversals can resolve the
    // final `Response` after the lifecycle waiter fires. CDP flags a
    // request as navigation by setting `loaderId == requestId`; the
    // slot therefore tracks each redirect hop (same requestId, reused
    // across the chain) and naturally ends up pointing at the final
    // request in the chain when redirects settle. A child frame's
    // document is a navigation request too, and loads after the page's
    // own; a page target's main frame has the target's id.
    if new_request.is_navigation_request() && new_request.frame_id() == Some(&*self.target_id) {
      self.nav_request_slot.set(new_request.clone());
    }

    crate::state::push_capped(
      &mut *network_log.write().await,
      new_request.clone(),
      crate::state::NETWORK_LOG_CAP,
    );
    emitter.emit(crate::events::PageEvent::Request(new_request));
  }

  pub(super) async fn on_request_extra_info(self: &Arc<Self>, event: &RequestWillBeSentExtraInfoEvent) {
    let request_id = event.request_id.as_str();
    let mut raw = raw_headers(&event.headers);
    if let Some(store) = self.scoped_secrets.load_full() {
      store.scrub_header_entries(&mut raw);
    }
    let req = lock_map(&self.requests).get(request_id).cloned();
    if let Some(req) = req {
      req.set_raw_headers(raw).await;
    } else {
      lock_map(&self.pending_request_extra).insert(request_id.to_string(), raw);
    }
  }

  pub(super) async fn on_response_received(
    self: &Arc<Self>,
    event: &ResponseReceivedEvent,
    emitter: &crate::events::EventEmitter,
  ) {
    let request_id = event.request_id.as_str();
    let Some(req) = lock_map(&self.requests).get(request_id).cloned() else {
      return;
    };
    let response = self.build_response(req.clone(), &event.response, request_id);
    let extras = lock_map(&self.pending_response_extra).remove(request_id);
    if let Some(extras) = extras {
      response.set_raw_headers(extras).await;
    }
    lock_map(&self.responses).insert(request_id.to_string(), response.clone());
    req.set_response(&response).await;
    emitter.emit(crate::events::PageEvent::Response(response));
  }

  pub(super) async fn on_response_extra_info(self: &Arc<Self>, event: &ResponseReceivedExtraInfoEvent) {
    let request_id = event.request_id.as_str();
    let raw = raw_headers(&event.headers);
    let resp = lock_map(&self.responses).get(request_id).cloned();
    if let Some(resp) = resp {
      resp.set_raw_headers(raw).await;
    } else {
      lock_map(&self.pending_response_extra).insert(request_id.to_string(), raw);
    }
  }

  pub(super) async fn on_loading_finished(
    self: &Arc<Self>,
    event: &LoadingFinishedEvent,
    emitter: &crate::events::EventEmitter,
  ) {
    let request_id = event.request_id.as_str();
    let Some(req) = lock_map(&self.requests).get(request_id).cloned() else {
      return;
    };
    let total_encoded = event.encoded_data_length;
    if total_encoded > 0.0 {
      // Best-effort allocation of `encodedDataLength` to body vs
      // headers. CDP doesn't split it — Playwright treats the full
      // value as response body size for `responseBodySize` and
      // queries `getResponseBody` for the actual body byte length on
      // demand. We mirror that: store raw transfer length here.
      req.update_sizes(RequestSizes {
        response_body: f64_to_u64_saturating(total_encoded),
        ..RequestSizes::default()
      });
    }
    let resp = lock_map(&self.responses).get(request_id).cloned();
    if let Some(resp) = resp {
      resp.finish_success().await;
    }
    emitter.emit(crate::events::PageEvent::RequestFinished(req));
  }

  pub(super) async fn on_loading_failed(
    self: &Arc<Self>,
    event: &LoadingFailedEvent,
    emitter: &crate::events::EventEmitter,
  ) {
    let request_id = event.request_id.as_str();
    let Some(req) = lock_map(&self.requests).get(request_id).cloned() else {
      return;
    };
    let error_text = match event.error_text.as_str() {
      "" => "net::ERR_FAILED".to_string(),
      text => text.to_string(),
    };
    req.set_failure(error_text.clone());
    let resp = lock_map(&self.responses).get(request_id).cloned();
    if let Some(resp) = resp {
      resp.finish_failure(error_text).await;
    }
    emitter.emit(crate::events::PageEvent::RequestFailed(req));
  }

  pub(super) fn on_websocket_created(
    self: &Arc<Self>,
    event: &WebSocketCreatedEvent,
    emitter: &crate::events::EventEmitter,
  ) {
    let request_id = event.request_id.as_str();
    let ws = WebSocket::new(event.url.clone());
    lock_map(&self.websockets).insert(request_id.to_string(), ws.clone());
    emitter.emit(crate::events::PageEvent::WebSocket(ws));
  }

  /// `deliver` a frame that carries something to the socket of `request_id`.
  pub(super) fn on_websocket_frame(
    self: &Arc<Self>,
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

  pub(super) fn on_websocket_error(self: &Arc<Self>, event: &WebSocketFrameErrorEvent) {
    if let Some(ws) = lock_map(&self.websockets).get(&event.request_id) {
      ws.emit_error(event.error_message.clone());
    }
  }

  pub(super) fn on_websocket_closed(self: &Arc<Self>, request_id: &str) {
    let ws = lock_map(&self.websockets).remove(request_id);
    if let Some(ws) = ws {
      ws.emit_close();
    }
  }

  fn build_response(self: &Arc<Self>, request: network::Request, told: &ToldResponse, request_id: &str) -> Response {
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
    request.update_timing(told.timing.as_ref().map_or_default(request_timing));

    let body_fn = self.make_response_body_fn(request_id);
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

  fn make_response_body_fn(self: &Arc<Self>, request_id: &str) -> BodyFn {
    let transport = Arc::clone(&self.transport);
    let session_id = self.session_id.clone();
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
    // CDP `requestTime` is MONOTONIC seconds, not wall clock — the
    // request's epoch-ms anchor (from `requestWillBeSent.wallTime`)
    // survives the merge in `Request::update_timing`.
    start_time: 0.0,
    domain_lookup_start: timing.dns_start,
    domain_lookup_end: timing.dns_end,
    connect_start: timing.connect_start,
    secure_connection_start: timing.ssl_start,
    connect_end: timing.connect_end,
    request_start: timing.send_start,
    response_start: timing.receive_headers_start.unwrap_or(-1.0),
    response_end: timing.receive_headers_end,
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

  #[tokio::test]
  async fn tracker_drops_cleanly_without_arc_cycle_and_splits_multiline_provisional_headers() {
    let dispatcher = Arc::new(CdpDispatcher::new());
    let transport = Arc::new(CdpTransport::from_test_dispatcher(dispatcher));
    let tracker = Arc::new(NetworkTracker::new(
      transport,
      Some(Arc::from("sid-1")),
      Arc::from("target-1"),
      crate::network::NavRequestSlot::new(),
      Arc::new(arc_swap::ArcSwapOption::empty()),
    ));
    let weak = Arc::downgrade(&tracker);
    let network_log = Arc::new(RwLock::new(Vec::new()));
    let emitter = crate::events::EventEmitter::new();

    tracker
      .on_request_will_be_sent(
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
        &emitter,
      )
      .await;
    tracker
      .on_response_received(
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
        &emitter,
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
    let secrets_slot = Arc::new(arc_swap::ArcSwapOption::from(Some(Arc::new(store))));

    let dispatcher = Arc::new(CdpDispatcher::new());
    let transport = Arc::new(CdpTransport::from_test_dispatcher(dispatcher));
    let tracker = Arc::new(NetworkTracker::new(
      transport,
      Some(Arc::from("sid-sec")),
      Arc::from("target-sec"),
      crate::network::NavRequestSlot::new(),
      secrets_slot,
    ));
    let network_log = Arc::new(RwLock::new(Vec::new()));
    let emitter = crate::events::EventEmitter::new();
    let mut sub = emitter.subscribe();

    tracker
      .on_request_will_be_sent(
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
        &emitter,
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
