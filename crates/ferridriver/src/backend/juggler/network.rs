//! Requests and their answers, after
//! `packages/playwright-core/src/server/firefox/ffNetworkManager.ts`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use rustc_hash::FxHashMap;
use tokio::sync::RwLock;

use super::Session;
use super::page::JugglerPage;
use super::protocol::network::{
  AbortInterceptedRequest, FulfillInterceptedRequest, GetResponseBody, HTTPHeader, RequestFailedEvent,
  RequestFinishedEvent, RequestWillBeSentEvent, ResourceTiming, ResponseReceivedEvent, ResumeInterceptedRequest,
  SetRequestInterception,
};
use super::protocol::page::{SetCacheDisabled, WebSocketClosedEvent, WebSocketCreatedEvent};
use crate::error::{FerriError, Result};
use crate::events::PageEvent;
use crate::network::{
  BodyFn, HeaderEntry, Headers, RemoteAddr, Request, RequestInit, RequestSizes, RequestTiming, ResourceType, Response,
  ResponseInit, SecurityDetails, WebSocket, WebSocketPayload,
};
use crate::route::{ContinueOverrides, FulfillResponse, InterceptedRequest, RegisteredRoute, RouteAction, RouteScope};

#[derive(Default)]
pub struct Network {
  /// Those that have not ended, and those that were redirected, which the
  /// request they led to names.
  requests: Mutex<FxHashMap<String, Request>>,
  sockets: Mutex<FxHashMap<String, WebSocket>>,
  pub(super) routes: Arc<RwLock<Vec<RegisteredRoute>>>,
  intercepting: AtomicBool,
}

impl Network {
  /// That of a page that starts with `routes`.
  pub(super) fn with_routes(routes: Vec<RegisteredRoute>) -> Self {
    Self {
      intercepting: AtomicBool::new(!routes.is_empty()),
      routes: Arc::new(RwLock::new(routes)),
      ..Self::default()
    }
  }

  fn request(&self, id: &str) -> Option<Request> {
    self
      .requests
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get(id)
      .cloned()
  }

  fn forget(&self, id: &str) -> Option<Request> {
    self.requests.lock().unwrap_or_else(PoisonError::into_inner).remove(id)
  }
}

/// Playwright's names for what asked for a resource.
fn resource_type(cause: &str, internal_cause: &str) -> ResourceType {
  if internal_cause == "TYPE_INTERNAL_EVENTSOURCE" {
    return ResourceType::EventSource;
  }
  match cause {
    "TYPE_SCRIPT" => ResourceType::Script,
    "TYPE_IMAGE" | "TYPE_IMAGESET" => ResourceType::Image,
    "TYPE_STYLESHEET" => ResourceType::Stylesheet,
    "TYPE_DOCUMENT" | "TYPE_SUBDOCUMENT" | "TYPE_REFRESH" => ResourceType::Document,
    "TYPE_XMLHTTPREQUEST" => ResourceType::Xhr,
    "TYPE_FONT" => ResourceType::Font,
    "TYPE_MEDIA" => ResourceType::Media,
    "TYPE_WEBSOCKET" => ResourceType::WebSocket,
    "TYPE_CSP_REPORT" => ResourceType::CspReport,
    "TYPE_BEACON" => ResourceType::Beacon,
    "TYPE_FETCH" => ResourceType::Fetch,
    "TYPE_WEB_MANIFEST" => ResourceType::Manifest,
    _ => ResourceType::Other,
  }
}

fn entries(headers: Vec<HTTPHeader>) -> Vec<HeaderEntry> {
  headers
    .into_iter()
    .map(|HTTPHeader { name, value }| HeaderEntry { name, value })
    .collect()
}

/// Headers by name, those sent more than once joined as Playwright joins
/// them.
fn by_name(headers: &[HeaderEntry]) -> Headers {
  let mut map = Headers::default();
  for HeaderEntry { name, value } in headers {
    let name = name.to_ascii_lowercase();
    let separator = if name == "set-cookie" { "\n" } else { ", " };
    map
      .entry(name)
      .and_modify(|joined: &mut String| {
        joined.push_str(separator);
        joined.push_str(value);
      })
      .or_insert_with(|| value.clone());
  }
  map
}

/// Firefox tells every moment in microseconds since the epoch, and 0 for
/// one that never came.
fn timing(timing: &ResourceTiming) -> RequestTiming {
  let after_start = |at: f64| {
    if at > 0.0 {
      (at - timing.start_time) / 1000.0
    } else {
      -1.0
    }
  };
  RequestTiming {
    start_time: timing.start_time / 1000.0,
    domain_lookup_start: after_start(timing.domain_lookup_start),
    domain_lookup_end: after_start(timing.domain_lookup_end),
    connect_start: after_start(timing.connect_start),
    secure_connection_start: after_start(timing.secure_connection_start),
    connect_end: after_start(timing.connect_end),
    request_start: after_start(timing.request_start),
    response_start: after_start(timing.response_start),
    response_end: -1.0,
  }
}

fn body_of(session: &Session, request: &Request) -> BodyFn {
  let (session, id) = (session.clone(), request.id().to_string());
  let what = format!("{} {}", request.method(), request.url());
  Arc::new(move || {
    let (session, id, what) = (session.clone(), id.clone(), what.clone());
    Box::pin(async move {
      let body = session.send(&GetResponseBody { request_id: &id }).await?;
      if body.evicted == Some(true) {
        return Err(FerriError::backend(format!("Response body for {what} was evicted!")));
      }
      BASE64
        .decode(body.base64body)
        .map_err(|error| FerriError::protocol("Network.getResponseBody", error.to_string()))
    })
  })
}

impl JugglerPage {
  pub(super) async fn request_will_be_sent(&self, event: RequestWillBeSentEvent) {
    // A handshake is told of by the events of its WebSocket.
    if event.cause == "TYPE_WEBSOCKET" {
      return;
    }
    let redirected_from = event.redirected_from.as_deref().and_then(|id| self.network.forget(id));
    let frame_id = redirected_from
      .as_ref()
      .and_then(|request| request.frame_id().map(str::to_string))
      .or(event.frame_id);
    let Some(frame_id) = frame_id else { return };
    if event.method == "OPTIONS" && !event.is_intercepted {
      return;
    }
    let post_data = event.post_data.and_then(|data| BASE64.decode(data).ok());
    let raw = entries(event.headers);
    let mut headers = by_name(&raw);
    if let Some(secrets) = self.shared.scoped_secrets.load_full() {
      secrets.scrub_headers(&mut headers);
    }
    let kind = resource_type(&event.cause, &event.internal_cause);
    if event.is_intercepted {
      self.intercepted(InterceptedRequest {
        request_id: event.request_id.clone(),
        url: event.url.clone(),
        method: event.method.clone(),
        headers: by_name(&raw),
        post_data: post_data
          .as_deref()
          .map(|body| String::from_utf8_lossy(body).into_owned()),
        resource_type: kind,
      });
    }
    let request = Request::new(RequestInit {
      id: event.request_id.clone(),
      url: event.url,
      method: event.method,
      resource_type: kind,
      is_navigation_request: event.navigation_id.is_some(),
      post_data,
      headers,
      frame_id: Some(frame_id.clone()),
      page_guid: Some(self.target_id.to_string()),
      redirected_from,
      timing: None,
      raw_headers_fn: None,
    });
    if let Some(navigation) = event.navigation_id {
      if self.documents.is_main(&frame_id) {
        self.documents.navigations.pending(&event.request_id, &navigation);
        self.documents.navigations.requested(&navigation, request.clone());
      }
    }
    self
      .network
      .requests
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .insert(event.request_id, request.clone());
    crate::state::push_capped(
      &mut *self.logs.load().network.write().await,
      request.clone(),
      crate::state::NETWORK_LOG_CAP,
    );
    self.events.emit(PageEvent::Request(request));
  }

  pub(super) async fn response_received(&self, event: ResponseReceivedEvent) {
    let Some(request) = self.network.request(&event.request_id) else {
      return;
    };
    request.update_timing(timing(&event.timing));
    let headers = entries(event.headers);
    let port = event.remote_port.and_then(|port| u16::try_from(port).ok());
    let response = Response::new(ResponseInit {
      url: request.url().to_string(),
      status: event.status.into(),
      status_text: event.status_text,
      from_service_worker: event.from_service_worker,
      http_version: None,
      headers: by_name(&headers),
      remote_addr: event
        .remote_ip_address
        .zip(port)
        .map(|(ip_address, port)| RemoteAddr { ip_address, port }),
      security_details: event.security_details.map(|details| SecurityDetails {
        protocol: Some(details.protocol),
        subject_name: Some(details.subject_name),
        issuer: Some(details.issuer),
        valid_from: Some(details.valid_from),
        valid_to: Some(details.valid_to),
      }),
      body_fn: Some(body_of(&self.session, &request)),
      raw_headers_fn: Some(crate::network::known_raw_headers(headers)),
      request: request.clone(),
    });
    request.set_response(&response).await;
    self.events.emit(PageEvent::Response(response));
  }

  pub(super) async fn request_finished(&self, event: RequestFinishedEvent) {
    let Some(request) = self.network.request(&event.request_id) else {
      return;
    };
    let Some(response) = request.existing_response().await else {
      return;
    };
    // One that was redirected is looked for by the request it led to.
    if !(300..400).contains(&response.status()) {
      self.network.forget(&event.request_id);
    }
    // Firefox may put the end of a short answer ahead of its start.
    let mut timing = request.timing();
    let end = if event.response_end_time > 0.0 {
      event.response_end_time / 1000.0 - timing.start_time
    } else {
      -1.0
    };
    timing.response_end = end.max(timing.response_start);
    request.update_timing(timing);
    request.update_sizes(RequestSizes {
      request_body: request.post_data_buffer().map_or(0, |body| body.len() as u64),
      response_body: event.encoded_body_size.into(),
      ..RequestSizes::default()
    });
    if let Some(version) = event.protocol_version {
      response.set_http_version(version).await;
    }
    response.finish_success().await;
    self.events.emit(PageEvent::RequestFinished(request));
  }

  pub(super) async fn request_failed(&self, event: RequestFailedEvent) {
    self
      .documents
      .navigations
      .request_failed(&event.request_id, &event.error_code);
    let Some(request) = self.network.forget(&event.request_id) else {
      return;
    };
    if let Some(response) = request.existing_response().await {
      response
        .finish_failure(FerriError::backend(event.error_code.clone()))
        .await;
    }
    request.set_failure(event.error_code);
    self.events.emit(PageEvent::RequestFailed(request));
  }

  // ── WebSockets ──

  fn socket(&self, frame: &str, id: &str) -> Option<WebSocket> {
    self
      .network
      .sockets
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get(&socket_id(frame, id))
      .cloned()
  }

  pub(super) fn socket_created(&self, event: WebSocketCreatedEvent) {
    let socket = WebSocket::new(event.request_url);
    self
      .network
      .sockets
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .insert(socket_id(&event.frame_id, &event.wsid), socket.clone());
    self.events.emit(PageEvent::WebSocket(socket));
  }

  pub(super) fn socket_frame(&self, frame: &str, id: &str, opcode: u32, data: String, sent: bool) {
    if let (Some(socket), Some(payload)) = (self.socket(frame, id), WebSocketPayload::of_frame(opcode, data)) {
      if sent {
        socket.emit_frame_sent(payload);
      } else {
        socket.emit_frame_received(payload);
      }
    }
  }

  pub(super) fn socket_closed(&self, event: WebSocketClosedEvent) {
    let closed = self
      .network
      .sockets
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .remove(&socket_id(&event.frame_id, &event.wsid));
    if let Some(socket) = closed {
      if !event.error.is_empty() {
        socket.emit_error(event.error);
      }
      socket.emit_close();
    }
  }

  // ── Routes ──

  /// # Errors
  /// When the page goes away.
  pub async fn route(&self, route: RegisteredRoute) -> Result<()> {
    if route.scope == RouteScope::Context {
      let shared = route.clone();
      self
        .context
        .change_routes(|routes| {
          if !routes.iter().any(|known| known.handler_id() == shared.handler_id()) {
            routes.push(shared);
          }
        })
        .await?;
    }
    let mut routes = self.network.routes.write().await;
    // One of the context's may be here from the page's start.
    if !routes.iter().any(|known| known.handler_id() == route.handler_id()) {
      routes.push(route);
    }
    drop(routes);
    self.update_interception().await
  }

  /// # Errors
  /// When the page goes away.
  pub async fn unroute(
    &self,
    matcher: &crate::url_matcher::UrlMatcher,
    scope: RouteScope,
    handler_id: Option<usize>,
  ) -> Result<()> {
    if scope == RouteScope::Context {
      let remove = |routes: &mut Vec<RegisteredRoute>| {
        crate::route::remove_routes(routes, matcher, scope, handler_id);
      };
      self.context.change_routes(remove).await?;
    }
    crate::route::remove_routes(&mut *self.network.routes.write().await, matcher, scope, handler_id);
    self.update_interception().await
  }

  /// # Errors
  /// When the page goes away.
  pub async fn unroute_all(&self, _behavior: crate::options::UnrouteBehavior, scope: Option<RouteScope>) -> Result<()> {
    if scope == Some(RouteScope::Context) {
      let remove = |routes: &mut Vec<RegisteredRoute>| crate::route::remove_all_routes(routes, scope);
      self.context.change_routes(remove).await?;
    }
    crate::route::remove_all_routes(&mut *self.network.routes.write().await, scope);
    self.update_interception().await
  }

  /// Have the browser hold requests back while there are routes. What it
  /// has in its cache is never requested, so there is no cache meanwhile.
  async fn update_interception(&self) -> Result<()> {
    let wanted = !self.network.routes.read().await.is_empty();
    if self.network.intercepting.swap(wanted, Ordering::SeqCst) == wanted {
      return Ok(());
    }
    let intercept = SetRequestInterception {
      enabled: wanted,
      bypass_service_worker: None,
    };
    let cache = SetCacheDisabled { cache_disabled: wanted };
    futures::try_join!(self.send(&intercept), self.send(&cache))?;
    Ok(())
  }

  fn intercepted(&self, request: InterceptedRequest) {
    let (session, routes) = (self.session.clone(), Arc::clone(&self.network.routes));
    tokio::spawn(async move {
      let id = request.request_id.clone();
      let matched = crate::route::any_matching_route(&routes.read().await, &request.url);
      let action = if matched {
        crate::route::run_route_chain(&routes, request).await
      } else {
        RouteAction::Continue(ContinueOverrides::default())
      };
      let answered = match action {
        RouteAction::Fulfill(response) => fulfill(&session, &id, &response).await,
        RouteAction::Abort(reason) => {
          let abort = AbortInterceptedRequest {
            request_id: &id,
            error_code: &reason,
          };
          session.send(&abort).await.map(|_| ())
        },
        RouteAction::Continue(overrides) | RouteAction::Fallback(overrides) => resume(&session, &id, overrides).await,
        RouteAction::PredicateRejected => resume(&session, &id, ContinueOverrides::default()).await,
      };
      // The page may have gone, or given up on the request.
      if let Err(error) = answered {
        tracing::debug!(%error, "an intercepted request was not answered");
      }
    });
  }
}

fn socket_id(frame: &str, id: &str) -> String {
  format!("{frame}---{id}")
}

fn to_headers(headers: Vec<(String, String)>) -> Vec<HTTPHeader> {
  headers
    .into_iter()
    .map(|(name, value)| HTTPHeader { name, value })
    .collect()
}

async fn resume(
  session: &Session,
  id: &str,
  overrides: ContinueOverrides,
) -> std::result::Result<(), ferridriver_transport::pipe::ConnectionError> {
  let headers = overrides.headers.map(to_headers);
  let post_data = overrides.post_data.map(|body| BASE64.encode(body));
  let resume = ResumeInterceptedRequest {
    request_id: id,
    url: overrides.url.as_deref(),
    method: overrides.method.as_deref(),
    headers: headers.as_deref(),
    post_data: post_data.as_deref(),
  };
  session.send(&resume).await.map(|_| ())
}

async fn fulfill(
  session: &Session,
  id: &str,
  response: &FulfillResponse,
) -> std::result::Result<(), ferridriver_transport::pipe::ConnectionError> {
  // Cookies that were joined into one header are set apart again.
  let headers = response
    .effective_headers()
    .into_iter()
    .flat_map(|(name, value)| {
      let values: Vec<String> = if name.eq_ignore_ascii_case("set-cookie") {
        value.split('\n').map(str::to_string).collect()
      } else {
        vec![value]
      };
      values.into_iter().map(move |value| (name.clone(), value))
    })
    .collect();
  let status = u32::from(response.status);
  let fulfill = FulfillInterceptedRequest {
    request_id: id,
    status,
    status_text: crate::route::status_text(response.status),
    headers: &to_headers(headers),
    base64body: Some(&BASE64.encode(&response.body)),
  };
  session.send(&fulfill).await.map(|_| ())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn headers_sent_twice_are_joined_and_kept_apart() {
    let header = |name: &str, value: &str| HTTPHeader {
      name: name.into(),
      value: value.into(),
    };
    let sent = entries(vec![
      header("Set-Cookie", "a=1"),
      header("set-cookie", "b=2"),
      header("X-A", "1"),
      header("x-a", "2"),
    ]);
    let headers = by_name(&sent);
    assert_eq!(
      (headers["set-cookie"].as_str(), headers["x-a"].as_str()),
      ("a=1\nb=2", "1, 2")
    );
    assert_eq!(sent.len(), 4);
  }

  #[test]
  fn a_moment_that_never_came_is_minus_one() {
    let told = ResourceTiming {
      start_time: 2_000_000.0,
      domain_lookup_start: 0.0,
      domain_lookup_end: 0.0,
      connect_start: 0.0,
      secure_connection_start: 0.0,
      connect_end: 0.0,
      request_start: 2_001_500.0,
      response_start: 2_004_000.0,
    };
    let timing = timing(&told);
    assert!((timing.start_time - 2000.0).abs() < f64::EPSILON);
    assert!((timing.request_start - 1.5).abs() < f64::EPSILON);
    assert!((timing.connect_start + 1.0).abs() < f64::EPSILON);
  }

  #[test]
  fn what_asked_is_named_as_playwright_names_it() {
    assert_eq!(
      resource_type("TYPE_OTHER", "TYPE_INTERNAL_EVENTSOURCE"),
      ResourceType::EventSource
    );
    assert_eq!(resource_type("TYPE_SUBDOCUMENT", ""), ResourceType::Document);
    assert_eq!(resource_type("TYPE_PING", ""), ResourceType::Other);
  }
}
