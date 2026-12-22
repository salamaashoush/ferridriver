//! Bearer-isolated `/annotate/*` HTTP & SSE control surface mounted on the
//! existing `ferridriver-mcp` HTTP port when `HttpOptions::annotate_control_token`
//! is configured.
//!
//! Strictly authenticated against `annotate_control_token` via constant-time
//! SHA-256 comparison — NEVER accepts `FERRIDRIVER_MCP_TOKEN` or any tenant
//! MCP bearer token.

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
use ferridriver::annotate::{AnnotationHubEvent, ExternalSurfaceGuard, PinInput, PinPatch};
use ferridriver::error::FerriError;
use serde::Deserialize;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::server::{McpServer, sess};

/// SSE keepalive comment interval for `GET /annotate/events`.
const SSE_KEEPALIVE_INTERVAL_SECS: u64 = 15;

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
}

#[derive(Debug, Deserialize)]
struct InspectBody {
  #[serde(default)]
  session: Option<String>,
  x: f64,
  y: f64,
}

#[derive(Debug, Deserialize)]
struct StagePinBody {
  #[serde(default)]
  session: Option<String>,
  pin: PinInput,
}

#[derive(Debug, Deserialize)]
struct PatchPinBody {
  #[serde(default)]
  session: Option<String>,
  patch: PinPatch,
}

#[derive(Debug, Default, Deserialize)]
struct SubmitBody {
  #[serde(default)]
  session: Option<String>,
  #[serde(default)]
  pins: Option<Vec<PinInput>>,
}

#[derive(Debug, Default, Deserialize)]
struct ClearBody {
  #[serde(default)]
  session: Option<String>,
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
  #[expect(
    deprecated,
    reason = "ring 0.17 deprecated constant_time::verify_slices_are_equal without a direct slice-comparison replacement"
  )]
  ring::constant_time::verify_slices_are_equal(expected_digest, &presented_digest).is_ok()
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

async fn resolve_page_for_remote(server: &McpServer, session: &str) -> Result<Arc<ferridriver::Page>, Response> {
  if let Some(page) = server.existing_page(session).await {
    return Ok(page);
  }
  let _guard = server.session_guard(session).await;
  Box::pin(server.page(session))
    .await
    .map_err(|err| json_error(server, StatusCode::SERVICE_UNAVAILABLE, err.message))
}

struct SseStreamState {
  _guard: ExternalSurfaceGuard,
  pending_snapshot: Option<AnnotationHubEvent>,
  rx: broadcast::Receiver<AnnotationHubEvent>,
  shutdown: CancellationToken,
}

async fn handle_events(State(state): State<RemoteAnnotateState>, Query(query): Query<SessionQuery>) -> Response {
  let session = sess(query.session.as_ref()).to_string();
  let page = match resolve_page_for_remote(&state.server, &session).await {
    Ok(p) => p,
    Err(resp) => return resp,
  };
  page.set_annotation_store(state.server.annotation_store(&session)).await;

  let (guard, snapshot, rx) = page.attach_annotation_surface().await;
  let stream_state = SseStreamState {
    _guard: guard,
    pending_snapshot: Some(snapshot),
    rx,
    shutdown: state.shutdown.clone(),
  };

  let stream = futures::stream::unfold(stream_state, |mut st| async move {
    if let Some(snap) = st.pending_snapshot.take() {
      let data = serde_json::to_string(&snap).unwrap_or_default();
      return Some((Ok::<Event, Infallible>(Event::default().data(data)), st));
    }
    loop {
      tokio::select! {
        biased;
        () = st.shutdown.cancelled() => return None,
        recv = st.rx.recv() => match recv {
          Ok(ev) => {
            let data = serde_json::to_string(&ev).unwrap_or_default();
            return Some((Ok::<Event, Infallible>(Event::default().data(data)), st));
          },
          Err(broadcast::error::RecvError::Lagged(_)) => {},
          Err(broadcast::error::RecvError::Closed) => return None,
        },
      }
    }
  });

  Sse::new(stream)
    .keep_alive(
      KeepAlive::new()
        .interval(Duration::from_secs(SSE_KEEPALIVE_INTERVAL_SECS))
        .text("keepalive"),
    )
    .into_response()
}

async fn handle_inspect(State(state): State<RemoteAnnotateState>, Json(body): Json<InspectBody>) -> Response {
  let session = sess(body.session.as_ref()).to_string();
  let page = match resolve_page_for_remote(&state.server, &session).await {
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
  let session = sess(body.session.as_ref()).to_string();
  let page = match resolve_page_for_remote(&state.server, &session).await {
    Ok(p) => p,
    Err(resp) => return resp,
  };

  body.pin.trusted_human_input = true;
  let opts = state.server.build_annotate_options(None, REMOTE_ANNOTATE_TIMEOUT_MS);
  match Box::pin(page.stage_annotation_pin(body.pin, &opts)).await {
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
  let session = sess(body.session.as_ref()).to_string();
  let page = match resolve_page_for_remote(&state.server, &session).await {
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

async fn handle_delete_pin(
  State(state): State<RemoteAnnotateState>,
  Path(pin_id): Path<String>,
  Query(query): Query<SessionQuery>,
) -> Response {
  let session = sess(query.session.as_ref()).to_string();
  let deleted = if let Some(page) = state.server.existing_page(&session).await {
    page.delete_staged_annotation_pin(&pin_id).await
  } else {
    false
  };

  (StatusCode::OK, Json(serde_json::json!({ "deleted": deleted }))).into_response()
}

async fn handle_submit(State(state): State<RemoteAnnotateState>, body: Option<Json<SubmitBody>>) -> Response {
  let payload = body.map_or_default(|Json(b)| b);
  let session = sess(payload.session.as_ref()).to_string();
  let page = match resolve_page_for_remote(&state.server, &session).await {
    Ok(p) => p,
    Err(resp) => return resp,
  };
  page.set_annotation_store(state.server.annotation_store(&session)).await;

  let opts = state.server.build_annotate_options(None, REMOTE_ANNOTATE_TIMEOUT_MS);
  let submit_res = if let Some(mut pins) = payload.pins {
    for pin in &mut pins {
      pin.trusted_human_input = true;
    }
    Box::pin(page.submit_annotations(pins, &opts)).await
  } else {
    Box::pin(page.submit_staged_annotations(&opts)).await
  };

  match submit_res {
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
  let body_session = body.and_then(|Json(b)| b.session);
  let session = sess(body_session.as_ref().or(query.session.as_ref())).to_string();
  if let Some(page) = state.server.existing_page(&session).await {
    page.clear_staged_annotations().await;
  }

  (StatusCode::OK, Json(serde_json::json!({ "cleared": true }))).into_response()
}
