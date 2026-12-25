//! `WebKit` network and `WebSocket` event handlers.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ferridriver_webkit_proto::network::{
  self as proto, LoadingFailedEvent, LoadingFinishedEvent, RequestWillBeSentEvent, ResponseReceivedEvent,
  WebSocketCreatedEvent, WebSocketFrame, WebSocketFrameErrorEvent,
};
use ferridriver_webkit_proto::page::ResourceType as ToldType;
use serde_json::Value;

use super::TargetListenerCtx;
use crate::network::{
  BodyFn, Headers, MeasuredSizes, RemoteAddr, Request as NetworkRequest, RequestInit, RequestTiming, ResourceType,
  Response, ResponseInit, SecurityDetails, WebSocket, WebSocketPayload,
};

/// A request is sent, or a redirect of the one before it under the same id.
pub(super) async fn handle_request_will_be_sent(ctx: &TargetListenerCtx, mut event: RequestWillBeSentEvent) {
  let previous = event.redirect_response.take().zip(ctx.requests.take(&event.request_id));
  let mut redirected_from = None;
  if let Some((redirect, open)) = previous {
    tell_sent_headers(ctx, &open.request, &redirect).await;
    let end = redirect
      .timing
      .as_ref()
      .map_or(-1.0, |_| open.since_sent(event.timestamp));
    let response = build_response(&open.request, redirect, None);
    ctx.requests.answered(response).await;
    ctx
      .requests
      .finished(open.request.clone(), end, MeasuredSizes::default())
      .await;
    redirected_from = Some(open.request);
  }

  let kind = event.r#type.map_or_default(resource_type);
  let document =
    (kind == ResourceType::Document && super::is_main_frame(ctx, &event.frame_id)).then(|| event.loader_id.clone());
  let sent_at = event.timestamp;
  if let Some(request) = ctx.requests.begin(sent(event, redirected_from), sent_at) {
    let log = arc_swap::Guard::into_inner(ctx.network_log.load());
    ctx.requests.announce(request, document.as_deref(), &log).await;
  }
}

/// The request `event` tells of.
pub(super) fn sent(event: RequestWillBeSentEvent, redirected_from: Option<NetworkRequest>) -> RequestInit {
  let kind = event.r#type.map_or_default(resource_type);
  RequestInit {
    id: event.request_id,
    url: event.request.url,
    method: event.request.method,
    resource_type: kind,
    is_navigation_request: kind == ResourceType::Document,
    post_data: event.request.post_data.and_then(|data| BASE64.decode(data).ok()),
    headers: string_headers(&event.request.headers),
    frame_id: Some(event.frame_id),
    page_guid: None,
    redirected_from,
    // `walltime` is epoch seconds (wkInterceptableRequest.ts: `* 1000`).
    timing: (event.walltime > 0.0).then(|| RequestTiming {
      start_time: event.walltime * 1000.0,
      ..RequestTiming::empty()
    }),
    raw_headers_fn: None,
  }
}

/// Playwright's names for what asked for a resource
/// (`wkInterceptableRequest.ts::toResourceType`).
pub(super) fn resource_type(told: ToldType) -> ResourceType {
  match told {
    ToldType::Document => ResourceType::Document,
    ToldType::StyleSheet => ResourceType::Stylesheet,
    ToldType::Image => ResourceType::Image,
    ToldType::Font => ResourceType::Font,
    ToldType::Script => ResourceType::Script,
    ToldType::Xhr => ResourceType::Xhr,
    ToldType::Fetch => ResourceType::Fetch,
    ToldType::Ping => ResourceType::Ping,
    ToldType::Beacon => ResourceType::Beacon,
    ToldType::WebSocket => ResourceType::WebSocket,
    ToldType::EventSource => ResourceType::EventSource,
    ToldType::Other | ToldType::Unknown => ResourceType::Other,
  }
}

/// `WebKit` tells milliseconds since the start, and what did not happen as
/// -1000. On macOS a lookup can start before the request does.
fn timing(told: &proto::ResourceTiming) -> RequestTiming {
  let known = |at: f64| if at > 0.0 { at } else { -1.0 };
  RequestTiming {
    start_time: 0.0,
    domain_lookup_start: known(told.domain_lookup_start),
    domain_lookup_end: known(told.domain_lookup_end),
    connect_start: known(told.connect_start),
    secure_connection_start: known(told.secure_connection_start),
    connect_end: known(told.connect_end),
    request_start: known(told.request_start),
    response_start: known(told.response_start),
    response_end: -1.0,
  }
}

/// The headers of a message: the protocol has them as an object.
pub(super) fn string_headers(headers: &Value) -> Headers {
  headers
    .as_object()
    .into_iter()
    .flatten()
    .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_string())))
    .collect()
}

/// What Playwright's `WebKit` build joins repeated `Set-Cookie` values
/// with. A comma is ambiguous inside a cookie's `Expires` date, so off
/// macOS the build substitutes a marker no header can contain
/// (`wkInterceptableRequest.ts::wkSetCookieSeparator`).
const SET_COOKIE_SEPARATOR: &str = if cfg!(target_os = "macos") {
  ","
} else {
  "playwright-set-cookie-separator"
};

/// `WebKit` tells the headers a request went out with, its cookies among
/// them, along with the response
/// (`wkInterceptableRequest.ts::createResponse`).
async fn tell_sent_headers(ctx: &TargetListenerCtx, request: &NetworkRequest, response: &proto::Response) {
  let sent = response.request_headers.as_ref().map_or_default(string_headers);
  if sent.is_empty() {
    return;
  }
  let mut sent = crate::network::headers_to_array(&sent);
  if !sent.iter().any(|header| header.name.eq_ignore_ascii_case("host"))
    && let Ok(url) = url::Url::parse(request.url())
    && let Some(host) = url.host_str()
  {
    sent.push(crate::network::HeaderEntry {
      name: "Host".to_string(),
      value: url
        .port()
        .map_or_else(|| host.to_string(), |port| format!("{host}:{port}")),
    });
  }
  ctx.requests.scrub(&mut sent);
  request.set_raw_headers(sent).await;
}

/// Build a [`Response`] for `request`, whose body `body_fn` fetches.
fn build_response(request: &NetworkRequest, response: proto::Response, body_fn: Option<BodyFn>) -> Response {
  request.update_timing(response.timing.as_ref().map_or_default(timing));
  let headers = string_headers(&response.headers);
  // The protocol reports response headers as a map, so a header the
  // server sent twice arrives joined and would otherwise be one entry.
  // Playwright splits the same value the same way
  // (`wkInterceptableRequest.ts`: `headersObjectToArray(headers, ',',
  // wkSetCookieSeparator)`), and its WebKit build joins `Set-Cookie`
  // with a marker off macOS precisely so that one can be split back
  // without guessing.
  let raw_headers = crate::network::headers_map_to_split_array(&headers, ",", SET_COOKIE_SEPARATOR);
  // `wkPage.ts` reads the certificate the same way; WebKit reports no
  // issuer.
  let certificate = response.security.and_then(|security| security.certificate);
  Response::new(ResponseInit {
    request: request.clone(),
    url: response.url,
    status: response.status.into(),
    status_text: response.status_text,
    from_service_worker: response.source == proto::ResponseSource::ServiceWorker,
    // Both come with the metrics, once the response is complete.
    http_version: None,
    remote_addr: None,
    headers,
    security_details: certificate.map(|certificate| SecurityDetails {
      protocol: None,
      subject_name: certificate.subject,
      issuer: None,
      valid_from: certificate.valid_from,
      valid_to: certificate.valid_until,
    }),
    body_fn,
    raw_headers_fn: Some(crate::network::known_raw_headers(raw_headers)),
  })
}

pub(super) async fn handle_response_received(ctx: &TargetListenerCtx, event: ResponseReceivedEvent) {
  let Some(open) = ctx.requests.get(&event.request_id) else {
    return;
  };
  let body_fn = build_body_fn(ctx.target(), event.request_id);
  tell_sent_headers(ctx, &open.request, &event.response).await;
  let response = build_response(&open.request, event.response, Some(body_fn));
  ctx.requests.answered(response).await;
}

/// Build a body-fetcher closure that runs `Network.getResponseBody`
/// against the given target session.
fn build_body_fn(target: crate::backend::webkit::connection::Session, request_id: String) -> BodyFn {
  Arc::new(move || {
    let target = target.clone();
    let request_id = request_id.clone();
    Box::pin(async move {
      let resp = target
        .send(&ferridriver_webkit_proto::network::GetResponseBody {
          request_id: &request_id,
        })
        .await
        .map_err(|e| crate::error::FerriError::backend(format!("getResponseBody: {e}")))?;
      if resp.base64_encoded {
        BASE64
          .decode(&resp.body)
          .map_err(|e| crate::error::FerriError::backend(format!("getResponseBody base64: {e}")))
      } else {
        Ok(resp.body.into_bytes())
      }
    })
  })
}

/// `Network.loadingFinished`: the response is complete, and its metrics
/// carry the server's address (`wkPage.ts::_onLoadingFinished`).
pub(super) async fn handle_loading_finished(ctx: &TargetListenerCtx, event: LoadingFinishedEvent) {
  let Some(open) = ctx.requests.take(&event.request_id) else {
    return;
  };
  let mut sizes = MeasuredSizes::default();
  if let Some(metrics) = event.metrics {
    let bytes = |count: Option<f64>| count.map(crate::backend::common::f64_to_u64_saturating);
    sizes.response_headers = bytes(metrics.response_header_bytes_received);
    sizes.response_body = bytes(metrics.response_body_bytes_received);
    if let Some(response) = open.request.existing_response().await {
      if let Some(addr) = metrics.remote_address.as_deref().and_then(parse_remote_address) {
        response.set_server_addr(addr).await;
      }
      if let Some(protocol) = metrics.protocol {
        response.set_http_version(protocol).await;
      }
      if let Some(protocol) = metrics.security_connection.and_then(|connection| connection.protocol) {
        response.set_security_protocol(protocol).await;
      }
    }
  }
  let end = open.since_sent(event.timestamp);
  ctx.requests.finished(open.request, end, sizes).await;
}

pub(super) async fn handle_loading_failed(ctx: &TargetListenerCtx, event: LoadingFailedEvent) {
  if let Some(open) = ctx.requests.take(&event.request_id) {
    let end = open.since_sent(event.timestamp);
    ctx.requests.failed(open.request, end, &event.error_text).await;
  }
}

/// `host:port` as `WebKit` reports it, an IPv6 host bare and bracketed in
/// the result (`wkPage.ts::parseRemoteAddress`).
pub(super) fn parse_remote_address(value: &str) -> Option<RemoteAddr> {
  let (host, port) = value.rsplit_once(':')?;
  let port = port.parse().ok()?;
  let ip_address = if host.contains(':') && !host.starts_with('[') {
    format!("[{host}]")
  } else {
    host.to_string()
  };
  Some(RemoteAddr { ip_address, port })
}

pub(super) type WebSockets = Arc<std::sync::Mutex<rustc_hash::FxHashMap<String, WebSocket>>>;

/// Register the socket by its request, and hand it to whoever waits for
/// one.
pub(super) fn handle_websocket_created(ctx: &TargetListenerCtx, event: WebSocketCreatedEvent) {
  let socket = WebSocket::new(event.url);
  ctx
    .websockets
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .insert(event.request_id, socket.clone());
  ctx.emitter.emit(crate::events::PageEvent::WebSocket(socket));
}

fn socket(websockets: &WebSockets, id: &str) -> Option<WebSocket> {
  websockets
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .get(id)
    .cloned()
}

pub(super) fn handle_websocket_frame(websockets: &WebSockets, id: &str, frame: WebSocketFrame, sent: bool) {
  let payload = WebSocketPayload::of_frame(frame.opcode, frame.payload_data);
  if let (Some(socket), Some(payload)) = (socket(websockets, id), payload) {
    if sent {
      socket.emit_frame_sent(payload);
    } else {
      socket.emit_frame_received(payload);
    }
  }
}

pub(super) fn handle_websocket_error(websockets: &WebSockets, event: WebSocketFrameErrorEvent) {
  if let Some(socket) = socket(websockets, &event.request_id) {
    socket.emit_error(event.error_message);
  }
}

pub(super) fn handle_websocket_closed(websockets: &WebSockets, id: &str) {
  let closed = websockets
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .remove(id);
  if let Some(socket) = closed {
    socket.emit_close();
  }
}
