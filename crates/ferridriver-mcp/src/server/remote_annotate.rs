//! Bearer-isolated `/annotate/*` HTTP & SSE control surface mounted on the
//! existing `ferridriver-mcp` HTTP port when `HttpOptions::annotate_control_token`
//! is configured.
//!
//! Strictly authenticated against `annotate_control_token` via constant-time
//! SHA-256 comparison — NEVER accepts `FERRIDRIVER_MCP_TOKEN` or any tenant
//! MCP bearer token.

use ferridriver_annotate::FlowRequest;
use ferridriver_annotate::PageAnnotations as _;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use ferridriver::error::FerriError;
use ferridriver_annotate::{
  AnnotationAuthor, AnnotationHubEvent, AnnotationStoreEvent, EditRequest, ExternalSurfaceGuard, MessageRole, PinInput,
  PinPatch, PinReply,
};
use futures::future::BoxFuture;
use serde::Deserialize;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::server::McpServer;

/// SSE keepalive comment interval for `GET /annotate/events`.
const SSE_KEEPALIVE_INTERVAL_SECS: u64 = 15;

/// How long a tab the session does not know yet is waited for.
const TAB_ADOPTION_GRACE: Duration = Duration::from_secs(2);

/// How often an attached viewer's tab and staged pin positions are checked.
const SURFACE_REFRESH_INTERVAL: Duration = Duration::from_secs(1);

/// Default timeout passed in `AnnotateOptions` for remote pin staging/submission.
const REMOTE_ANNOTATE_TIMEOUT_MS: u64 = 120_000;

#[derive(Clone)]
struct RemoteAnnotateState {
  server: McpServer,
  token_digest: [u8; 32],
  allowed_origins: Arc<[String]>,
  allowed_hosts: Arc<[String]>,
  shutdown: CancellationToken,
}

#[derive(Debug, Default, Deserialize)]
struct SessionQuery {
  session: Option<String>,
  page: Option<String>,
}

#[derive(Debug, Deserialize)]
struct InspectBody {
  #[serde(default)]
  session: Option<String>,
  #[serde(default)]
  page: Option<String>,
  x: f64,
  y: f64,
}

#[derive(Debug, Deserialize)]
struct StagePinBody {
  #[serde(default)]
  session: Option<String>,
  #[serde(default)]
  page: Option<String>,
  pin: PinInput,
}

#[derive(Debug, Deserialize)]
struct PatchPinBody {
  #[serde(default)]
  session: Option<String>,
  #[serde(default)]
  page: Option<String>,
  patch: PinPatch,
}

#[derive(Debug, Deserialize)]
struct EditsBody {
  #[serde(default)]
  session: Option<String>,
  #[serde(default)]
  page: Option<String>,
  edits: Vec<EditRequest>,
}

#[derive(Debug, Deserialize)]
struct ReplyBody {
  #[serde(default)]
  session: Option<String>,
  text: String,
  #[serde(default)]
  author: Option<AnnotationAuthor>,
}

#[derive(Debug, Deserialize)]
struct FreezeBody {
  #[serde(default)]
  session: Option<String>,
  #[serde(default)]
  page: Option<String>,
  frozen: bool,
}

#[derive(Debug, Deserialize)]
struct FlowBody {
  #[serde(default)]
  session: Option<String>,
  #[serde(default)]
  page: Option<String>,
  action: FlowRequest,
}

#[derive(Debug, Default, Deserialize)]
struct SubmitBody {
  #[serde(default)]
  session: Option<String>,
  #[serde(default)]
  page: Option<String>,
  #[serde(default)]
  pins: Option<Vec<PinInput>>,
}

#[derive(Debug, Default, Deserialize)]
struct ClearBody {
  #[serde(default)]
  session: Option<String>,
  #[serde(default)]
  page: Option<String>,
}

/// Build the `/annotate/*` sub-router to merge onto the MCP HTTP `axum::Router`.
pub(crate) fn router(
  server: McpServer,
  token_digest: [u8; 32],
  allowed_origins: Vec<String>,
  allowed_hosts: Vec<String>,
  shutdown: CancellationToken,
) -> Router {
  let state = RemoteAnnotateState {
    server,
    token_digest,
    allowed_origins: Arc::from(allowed_origins),
    allowed_hosts: Arc::from(allowed_hosts),
    shutdown,
  };
  Router::new()
    .route("/annotate/events", get(handle_events))
    .route("/annotate/inspect", post(handle_inspect))
    .route("/annotate/pins", post(handle_stage_pin))
    .route(
      "/annotate/pins/{pin_id}",
      patch(handle_patch_pin).delete(handle_delete_pin),
    )
    .route("/annotate/pins/{pin_id}/edits", post(handle_edits))
    .route("/annotate/batches/{batch_id}/pins/{pin_id}/reply", post(handle_reply))
    .route("/annotate/flow", post(handle_flow))
    .route("/annotate/freeze", post(handle_freeze))
    .route("/annotate/submit", post(handle_submit))
    .route("/annotate/clear", post(handle_clear))
    .route_layer(middleware::from_fn_with_state(state.clone(), require_annotate_auth))
    .with_state(state)
}

async fn require_annotate_auth(State(state): State<RemoteAnnotateState>, request: Request, next: Next) -> Response {
  if let Some(resp) = validate_request_guards(&state, request.headers()) {
    return resp;
  }
  next.run(request).await
}

fn token_digest(token: &str) -> [u8; 32] {
  use sha2::Digest as _;
  sha2::Sha256::digest(token.as_bytes()).into()
}

fn verify_bearer(headers: &HeaderMap, expected_digest: &[u8; 32]) -> bool {
  let Some(presented) = headers
    .get(header::AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "))
  else {
    return false;
  };
  let presented_digest = token_digest(presented);
  aws_lc_rs::constant_time::verify_slices_are_equal(expected_digest, &presented_digest).is_ok()
}

/// Extract host without optional `:port` from an HTTP `Host` header value,
/// handling bracketed IPv6 literals (`[::1]:8080` -> `::1`).
fn strip_host_port(raw: &str) -> &str {
  let trimmed = raw.trim();
  if let Some(rest) = trimmed.strip_prefix('[') {
    rest.split(']').next().unwrap_or(trimmed)
  } else if let Some((host, port)) = trimmed.rsplit_once(':')
    && !host.contains(':')
    && port.bytes().all(|b| b.is_ascii_digit())
  {
    host
  } else {
    trimmed
  }
}

fn validate_request_guards(state: &RemoteAnnotateState, headers: &HeaderMap) -> Option<Response> {
  if !verify_bearer(headers, &state.token_digest) {
    return Some(
      (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        "a valid annotation control bearer token is required",
      )
        .into_response(),
    );
  }

  // `Origin` validation only blocks untrusted browser origins when an `Origin`
  // header is present (server-to-server loopback callers omit `Origin`).
  if let Some(origin_val) = headers.get(header::ORIGIN) {
    let allowed = origin_val.to_str().is_ok_and(|origin| {
      let trimmed = origin.trim();
      state
        .allowed_origins
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(trimmed))
    });
    if !allowed {
      return Some((StatusCode::FORBIDDEN, "Origin not allowed").into_response());
    }
  }

  // `Host` header DNS-rebinding check matching `/mcp`.
  if let Some(host_val) = headers.get(header::HOST) {
    let allowed = host_val.to_str().is_ok_and(|raw| {
      let host = strip_host_port(raw);
      state
        .allowed_hosts
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(host))
    });
    if !allowed {
      return Some((StatusCode::FORBIDDEN, "Host not allowed").into_response());
    }
  }

  None
}

fn json_error(server: &McpServer, status: StatusCode, msg: impl std::fmt::Display) -> Response {
  let redacted = server.redact_str(&msg.to_string());
  (status, Json(serde_json::json!({ "error": redacted }))).into_response()
}

fn map_ferri_error(server: &McpServer, err: &FerriError) -> Response {
  let status = match err {
    FerriError::InvalidArgument { .. } => StatusCode::BAD_REQUEST,
    FerriError::Unsupported { .. } => StatusCode::UNPROCESSABLE_ENTITY,
    _ => StatusCode::INTERNAL_SERVER_ERROR,
  };
  json_error(server, status, err)
}

/// The page a request acts on: the tab named by `target`, else the session's active one.
///
/// Boxed because opening a page is a deep future: every route would prove it `Send` anew,
/// which overflows the compiler.
fn resolve_page_for_remote<'a>(
  server: &'a McpServer,
  session: &'a str,
  target: Option<&'a str>,
) -> BoxFuture<'a, Result<ferridriver::Page, Response>> {
  Box::pin(async move {
    if let Some(page) = open_page(server, session, target).await {
      return Ok(page);
    }
    // A viewer may arrive before the agent's first tool call connects the browser.
    let active = if let Some(page) = server.existing_page(session).await {
      page
    } else {
      let _guard = server.session_guard(session).await;
      Box::pin(server.page(session))
        .await
        .map_err(|err| json_error(server, StatusCode::SERVICE_UNAVAILABLE, err.message))?
    };
    let Some(target) = target else {
      return Ok(active);
    };
    // The viewer watches the browser itself and learns of a tab before the session does.
    let deadline = tokio::time::Instant::now() + TAB_ADOPTION_GRACE;
    loop {
      if let Some(page) = server.page_by_target(session, target).await {
        return Ok(page);
      }
      if tokio::time::Instant::now() >= deadline {
        return Err(json_error(
          server,
          StatusCode::NOT_FOUND,
          format!("no open page with target id `{target}`"),
        ));
      }
      tokio::time::sleep(Duration::from_millis(100)).await;
    }
  })
}

/// Like [`resolve_page_for_remote`], but never opens a page.
async fn open_page(server: &McpServer, session: &str, target: Option<&str>) -> Option<ferridriver::Page> {
  match target {
    Some(target) => server.page_by_target(session, target).await,
    None => server.existing_page(session).await,
  }
}

/// One attached viewer. Without a pinned `target` it follows the session's active tab.
struct SseStreamState {
  server: McpServer,
  session: String,
  target: Option<String>,
  page: ferridriver::Page,
  _guard: ExternalSurfaceGuard,
  pending_snapshot: Option<AnnotationHubEvent>,
  rx: broadcast::Receiver<AnnotationHubEvent>,
  store_rx: broadcast::Receiver<AnnotationStoreEvent>,
  refresh: tokio::time::Interval,
  shutdown: CancellationToken,
}

impl SseStreamState {
  async fn attach(
    server: McpServer,
    session: String,
    target: Option<String>,
    page: ferridriver::Page,
    shutdown: CancellationToken,
  ) -> Self {
    let store = server.annotation_store(&session);
    page.set_annotation_store(Arc::clone(&store)).await;
    let (guard, snapshot, rx) = page.attach_annotation_surface().await;
    let mut refresh = tokio::time::interval(SURFACE_REFRESH_INTERVAL);
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    Self {
      server,
      session,
      target,
      page,
      _guard: guard,
      pending_snapshot: Some(snapshot),
      rx,
      store_rx: store.subscribe(),
      refresh,
      shutdown,
    }
  }

  fn frame(&self, event: &AnnotationHubEvent) -> Event {
    let mut value = serde_json::to_value(event).unwrap_or(serde_json::Value::Null);
    self.server.redact_json(&mut value);
    Event::default().data(value.to_string())
  }

  async fn snapshot(&self) -> AnnotationHubEvent {
    self.page.annotation_hub().await.snapshot()
  }

  /// Follow the active tab and re-measure the pins.
  async fn tick(&mut self) {
    if self.target.is_none()
      && let Some(active) = self.server.existing_page(&self.session).await
      && !active.inner().same_backend_page(self.page.inner())
    {
      *self = Self::attach(
        self.server.clone(),
        self.session.clone(),
        None,
        active,
        self.shutdown.clone(),
      )
      .await;
      return;
    }
    let hub = self.page.annotation_hub().await;
    hub.refresh_pins(&self.page).await;
  }

  async fn next(mut self) -> Option<(Result<Event, Infallible>, Self)> {
    loop {
      if let Some(snapshot) = self.pending_snapshot.take() {
        return Some((Ok(self.frame(&snapshot)), self));
      }
      let event = tokio::select! {
        biased;
        () = self.shutdown.cancelled() => return None,
        received = self.rx.recv() => match received {
          Ok(event) => event,
          // Skipped events cannot be replayed, but the state they led to can.
          Err(broadcast::error::RecvError::Lagged(_)) => self.snapshot().await,
          Err(broadcast::error::RecvError::Closed) => return None,
        },
        changed = self.store_rx.recv() => match changed {
          Ok(AnnotationStoreEvent::Submitted(_)) => continue,
          // The agent may be waiting on another tab than the one watched here.
          Ok(
            AnnotationStoreEvent::StateChanged { .. }
            | AnnotationStoreEvent::ThreadChanged { .. }
            | AnnotationStoreEvent::DraftsArrived
            | AnnotationStoreEvent::CollectChanged,
          )
          | Err(broadcast::error::RecvError::Lagged(_)) => {
            self.snapshot().await
          },
          Err(broadcast::error::RecvError::Closed) => return None,
        },
        _ = self.refresh.tick() => {
          if self.target.is_some() && self.page.is_closed() {
            return None;
          }
          Box::pin(self.tick()).await;
          continue;
        },
      };
      return Some((Ok(self.frame(&event)), self));
    }
  }
}

async fn handle_events(State(state): State<RemoteAnnotateState>, Query(query): Query<SessionQuery>) -> Response {
  let session = state.server.session_name(query.session.as_ref());
  let page = match resolve_page_for_remote(&state.server, &session, query.page.as_deref()).await {
    Ok(p) => p,
    Err(resp) => return resp,
  };
  let viewer = SseStreamState::attach(state.server, session, query.page, page, state.shutdown).await;

  Sse::new(futures::stream::unfold(viewer, SseStreamState::next))
    .keep_alive(
      KeepAlive::new()
        .interval(Duration::from_secs(SSE_KEEPALIVE_INTERVAL_SECS))
        .text("keepalive"),
    )
    .into_response()
}

async fn handle_inspect(State(state): State<RemoteAnnotateState>, Json(body): Json<InspectBody>) -> Response {
  let session = state.server.session_name(body.session.as_ref());
  let page = match resolve_page_for_remote(&state.server, &session, body.page.as_deref()).await {
    Ok(p) => p,
    Err(resp) => return resp,
  };

  match page.inspect_point_for_annotation(body.x, body.y).await {
    Ok(result) => {
      let mut val = serde_json::to_value(&result).unwrap_or(serde_json::Value::Null);
      state.server.redact_json(&mut val);
      (StatusCode::OK, Json(val)).into_response()
    },
    Err(err) => map_ferri_error(&state.server, &err),
  }
}

async fn handle_stage_pin(State(state): State<RemoteAnnotateState>, Json(mut body): Json<StagePinBody>) -> Response {
  let session = state.server.session_name(body.session.as_ref());
  let page = match resolve_page_for_remote(&state.server, &session, body.page.as_deref()).await {
    Ok(p) => p,
    Err(resp) => return resp,
  };

  body.pin.trusted_human_input = true;
  let opts = state.server.build_annotate_options(None, REMOTE_ANNOTATE_TIMEOUT_MS);
  let staging: BoxFuture<'_, _> = Box::pin(page.stage_annotation_pin(body.pin, &opts));
  match staging.await {
    Ok(view) => {
      let mut val = serde_json::to_value(&view).unwrap_or(serde_json::Value::Null);
      state.server.redact_json(&mut val);
      (StatusCode::OK, Json(val)).into_response()
    },
    Err(err) => map_ferri_error(&state.server, &err),
  }
}

async fn handle_patch_pin(
  State(state): State<RemoteAnnotateState>,
  Path(pin_id): Path<String>,
  Json(body): Json<PatchPinBody>,
) -> Response {
  let session = state.server.session_name(body.session.as_ref());
  let page = match resolve_page_for_remote(&state.server, &session, body.page.as_deref()).await {
    Ok(p) => p,
    Err(resp) => return resp,
  };

  match page.update_staged_annotation_pin(&pin_id, body.patch).await {
    Ok(view) => {
      let mut val = serde_json::to_value(&view).unwrap_or(serde_json::Value::Null);
      state.server.redact_json(&mut val);
      (StatusCode::OK, Json(val)).into_response()
    },
    Err(err) => map_ferri_error(&state.server, &err),
  }
}

/// Answer with `result` as JSON, secrets taken out.
fn json_result(server: &McpServer, result: Result<impl serde::Serialize, FerriError>) -> Response {
  match result {
    Ok(value) => {
      let mut value = serde_json::to_value(&value).unwrap_or(serde_json::Value::Null);
      server.redact_json(&mut value);
      (StatusCode::OK, Json(value)).into_response()
    },
    Err(err) => map_ferri_error(server, &err),
  }
}

async fn handle_edits(
  State(state): State<RemoteAnnotateState>,
  Path(pin_id): Path<String>,
  Json(body): Json<EditsBody>,
) -> Response {
  let session = state.server.session_name(body.session.as_ref());
  let page = match resolve_page_for_remote(&state.server, &session, body.page.as_deref()).await {
    Ok(p) => p,
    Err(resp) => return resp,
  };
  let trying: BoxFuture<'_, _> = Box::pin(page.try_annotation_edits(&pin_id, body.edits));
  json_result(&state.server, trying.await)
}

async fn handle_reply(
  State(state): State<RemoteAnnotateState>,
  Path((batch_id, pin_id)): Path<(String, String)>,
  Json(body): Json<ReplyBody>,
) -> Response {
  let session = state.server.session_name(body.session.as_ref());
  let store = state.server.annotation_store(&session);
  let posted = store.post_message(&batch_id, &pin_id, MessageRole::Human, &body.text, body.author, None);
  if let Ok(ref pin) = posted {
    let reply = PinReply {
      batch_id,
      pin: pin.clone(),
    };
    state.server.publish_annotation_reply(&session, &reply);
  }
  json_result(
    &state.server,
    posted.map(|pin| ferridriver_annotate::sent_pin_view(&pin, None)),
  )
}

async fn handle_freeze(State(state): State<RemoteAnnotateState>, Json(body): Json<FreezeBody>) -> Response {
  let session = state.server.session_name(body.session.as_ref());
  let page = match resolve_page_for_remote(&state.server, &session, body.page.as_deref()).await {
    Ok(p) => p,
    Err(resp) => return resp,
  };
  let frozen = page.set_annotation_freeze(body.frozen).await;
  json_result(
    &state.server,
    frozen.map(|()| serde_json::json!({ "frozen": body.frozen })),
  )
}

async fn handle_flow(State(state): State<RemoteAnnotateState>, Json(body): Json<FlowBody>) -> Response {
  let session = state.server.session_name(body.session.as_ref());
  let page = match resolve_page_for_remote(&state.server, &session, body.page.as_deref()).await {
    Ok(p) => p,
    Err(resp) => return resp,
  };
  page.set_annotation_store(state.server.annotation_store(&session)).await;
  let opts = state.server.build_annotate_options(None, REMOTE_ANNOTATE_TIMEOUT_MS);
  let recorded: BoxFuture<'_, _> = Box::pin(page.record_annotation_flow(body.action, &opts));
  json_result(
    &state.server,
    recorded.await.map(|flow| serde_json::json!({ "flow": flow })),
  )
}

async fn handle_delete_pin(
  State(state): State<RemoteAnnotateState>,
  Path(pin_id): Path<String>,
  Query(query): Query<SessionQuery>,
) -> Response {
  let session = state.server.session_name(query.session.as_ref());
  let deleted = match open_page(&state.server, &session, query.page.as_deref()).await {
    Some(page) => page.delete_staged_annotation_pin(&pin_id).await,
    None => false,
  };

  (StatusCode::OK, Json(serde_json::json!({ "deleted": deleted }))).into_response()
}

async fn handle_submit(State(state): State<RemoteAnnotateState>, body: Option<Json<SubmitBody>>) -> Response {
  let payload = body.map_or_default(|Json(b)| b);
  let session = state.server.session_name(payload.session.as_ref());
  let page = match resolve_page_for_remote(&state.server, &session, payload.page.as_deref()).await {
    Ok(p) => p,
    Err(resp) => return resp,
  };
  page.set_annotation_store(state.server.annotation_store(&session)).await;

  let opts = state.server.build_annotate_options(None, REMOTE_ANNOTATE_TIMEOUT_MS);
  let submitting: BoxFuture<'_, _> = if let Some(mut pins) = payload.pins {
    for pin in &mut pins {
      pin.trusted_human_input = true;
    }
    Box::pin(page.submit_annotations(pins, &opts))
  } else {
    Box::pin(page.submit_staged_annotations(&opts))
  };

  match submitting.await {
    Ok(mut batch) => {
      state.server.publish_annotation_batch(&session, &batch);
      if state.server.config.remote_artifacts() {
        crate::tools::diagnostics::strip_host_paths_from_batch(&mut batch);
      }
      let mut val = serde_json::to_value(&batch).unwrap_or(serde_json::Value::Null);
      state.server.redact_json(&mut val);
      (StatusCode::OK, Json(val)).into_response()
    },
    Err(err) => map_ferri_error(&state.server, &err),
  }
}

async fn handle_clear(
  State(state): State<RemoteAnnotateState>,
  Query(query): Query<SessionQuery>,
  body: Option<Json<ClearBody>>,
) -> Response {
  let body = body.map_or_default(|Json(b)| b);
  let session = state
    .server
    .session_name(body.session.as_ref().or(query.session.as_ref()));
  let target = body.page.or(query.page);
  if let Some(page) = open_page(&state.server, &session, target.as_deref()).await {
    page.clear_staged_annotations().await;
  }

  (StatusCode::OK, Json(serde_json::json!({ "cleared": true }))).into_response()
}
