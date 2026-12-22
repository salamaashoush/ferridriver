//! Loopback-only (`127.0.0.1:0`) authenticated HTTP & SSE event bridge for
//! visual annotation batch notifications (`ferridriver annotate wait` and
//! editor extensions).
//!
//! Each active session bridge binds an ephemeral loopback port, authenticates
//! requests with a 128-bit random bearer token verified in constant time, and
//! publishes an atomic `0600` [`AnnotateEventDescriptor`] that is automatically
//! removed on [`Drop`].

use std::convert::Infallible;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse as _, Response};
use axum::routing::get;
use axum::{Json, Router};
use ferridriver::annotate::{AnnotateEventDescriptor, remove_event_descriptor, write_event_descriptor};
use ring::rand::{SecureRandom as _, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

/// Broadcast channel capacity for published annotation batch envelopes.
const EVENT_CHANNEL_CAPACITY: usize = 16;

/// Default long-poll timeout for `GET /next` (5 minutes).
const DEFAULT_NEXT_TIMEOUT_MS: u64 = 300_000;

/// Minimum allowed `timeout_ms` for `GET /next`.
const MIN_NEXT_TIMEOUT_MS: u64 = 1_000;

/// Maximum allowed `timeout_ms` for `GET /next`.
const MAX_NEXT_TIMEOUT_MS: u64 = 600_000;

/// SSE keepalive comment interval for `GET /events`.
const SSE_KEEPALIVE_INTERVAL_SECS: u64 = 15;

/// Wire payload delivered by `GET /next` and `GET /events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventEnvelope {
  pub seq: u64,
  pub session: String,
  pub batch_id: String,
  pub markdown: String,
  pub batch: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct NextQuery {
  after: Option<u64>,
  timeout_ms: Option<u64>,
}

struct BridgeState {
  token: String,
  seq: AtomicU64,
  latest: RwLock<Option<EventEnvelope>>,
  tx: broadcast::Sender<EventEnvelope>,
  shutdown: CancellationToken,
}

/// Live handle to a per-session loopback annotation event server.
///
/// Dropping this handle cancels the background HTTP listener and removes its
/// on-disk [`AnnotateEventDescriptor`] (PID-guarded).
pub struct EventBridgeHandle {
  pid: u32,
  session: String,
  port: u16,
  #[cfg_attr(
    not(test),
    expect(dead_code, reason = "bearer token retained for diagnostics and unit tests")
  )]
  token: String,
  state: Arc<BridgeState>,
  shutdown: CancellationToken,
}

impl std::fmt::Debug for EventBridgeHandle {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("EventBridgeHandle")
      .field("pid", &self.pid)
      .field("session", &self.session)
      .field("port", &self.port)
      .finish_non_exhaustive()
  }
}

impl Drop for EventBridgeHandle {
  fn drop(&mut self) {
    self.shutdown.cancel();
    remove_event_descriptor(self.pid, &self.session);
  }
}

impl EventBridgeHandle {
  /// Bind a new loopback `127.0.0.1:0` event server for `session`, write its
  /// `0600` [`AnnotateEventDescriptor`], and start serving `/next` and `/events`.
  ///
  /// # Errors
  ///
  /// Returns an I/O error if random token generation, loopback TCP binding,
  /// or atomic descriptor persistence fails.
  pub async fn start(session: String) -> Result<Self, std::io::Error> {
    let token = generate_bearer_token()?;
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?;
    let port = listener.local_addr()?.port();
    let pid = std::process::id();
    let started_at_ms = now_ms();

    let descriptor = AnnotateEventDescriptor {
      pid,
      session: session.clone(),
      port,
      token: token.clone(),
      started_at_ms,
    };
    write_event_descriptor(&descriptor).map_err(|err| std::io::Error::other(err.to_string()))?;

    let (tx, _rx) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
    let shutdown = CancellationToken::new();
    let state = Arc::new(BridgeState {
      token: token.clone(),
      seq: AtomicU64::new(0),
      latest: RwLock::new(None),
      tx,
      shutdown: shutdown.clone(),
    });

    let app = Router::new()
      .route("/next", get(handle_next))
      .route("/events", get(handle_events))
      .with_state(Arc::clone(&state));

    let serve_shutdown = shutdown.clone();
    tokio::spawn(async move {
      let res = axum::serve(listener, app)
        .with_graceful_shutdown(serve_shutdown.cancelled_owned())
        .await;
      if let Err(err) = res {
        tracing::debug!(%err, "annotation event bridge exited with error");
      }
    });

    Ok(Self {
      pid,
      session,
      port,
      token,
      state,
      shutdown,
    })
  }

  /// Record and broadcast a finalized annotation batch, returning its new
  /// strictly monotonic sequence number (`1`, `2`, ...).
  #[must_use]
  pub fn publish(&self, batch_id: String, markdown: String, batch_json: serde_json::Value) -> u64 {
    let mut guard = self
      .state
      .latest
      .write()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let seq = self.state.seq.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    let envelope = EventEnvelope {
      seq,
      session: self.session.clone(),
      batch_id,
      markdown,
      batch: batch_json,
    };
    *guard = Some(envelope.clone());
    let _ = self.state.tx.send(envelope);
    drop(guard);
    seq
  }

  /// Ephemeral loopback TCP port this bridge is listening on.
  #[must_use]
  pub const fn port(&self) -> u16 {
    self.port
  }

  /// Session name owned by this bridge.
  #[must_use]
  pub fn session(&self) -> &str {
    &self.session
  }
}

fn generate_bearer_token() -> Result<String, std::io::Error> {
  let rng = SystemRandom::new();
  let mut bytes = [0_u8; 16];
  rng
    .fill(&mut bytes)
    .map_err(|_| std::io::Error::other("failed to generate random bearer token"))?;
  let mut hex = String::with_capacity(32);
  for byte in bytes {
    let _ = write!(hex, "{byte:02x}");
  }
  Ok(hex)
}

fn constant_time_eq(expected: &[u8], provided: &[u8]) -> bool {
  if expected.len() != provided.len() {
    return false;
  }
  let mut diff = 0_u8;
  for (a, b) in expected.iter().zip(provided.iter()) {
    diff |= a ^ b;
  }
  diff == 0
}

fn is_authorized(headers: &HeaderMap, expected_token: &str) -> bool {
  let Some(presented) = headers
    .get(header::AUTHORIZATION)
    .and_then(|v| v.to_str().ok())
    .and_then(|v| v.strip_prefix("Bearer "))
  else {
    return false;
  };
  constant_time_eq(expected_token.as_bytes(), presented.as_bytes())
}

fn unauthorized_response() -> Response {
  (
    StatusCode::UNAUTHORIZED,
    [(header::WWW_AUTHENTICATE, "Bearer")],
    "unauthorized",
  )
    .into_response()
}

fn now_ms() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .ok()
    .and_then(|d| u64::try_from(d.as_millis()).ok())
    .unwrap_or(0)
}

async fn handle_next(
  State(state): State<Arc<BridgeState>>,
  headers: HeaderMap,
  Query(query): Query<NextQuery>,
) -> Response {
  if !is_authorized(&headers, &state.token) {
    return unauthorized_response();
  }

  let after = query.after.unwrap_or(0);
  let timeout_ms = query
    .timeout_ms
    .unwrap_or(DEFAULT_NEXT_TIMEOUT_MS)
    .clamp(MIN_NEXT_TIMEOUT_MS, MAX_NEXT_TIMEOUT_MS);

  // Subscribe BEFORE reading `latest` so a concurrent `publish()` can never be missed.
  let mut rx = state.tx.subscribe();

  let current = state
    .latest
    .read()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone();
  if let Some(ev) = current
    && ev.seq > after
  {
    return (StatusCode::OK, Json(ev)).into_response();
  }

  let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
  loop {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
      return StatusCode::NO_CONTENT.into_response();
    }
    tokio::select! {
      biased;
      () = state.shutdown.cancelled() => {
        return StatusCode::NO_CONTENT.into_response();
      },
      res = tokio::time::timeout(remaining, rx.recv()) => match res {
        Ok(Ok(ev)) => {
          if ev.seq > after {
            return (StatusCode::OK, Json(ev)).into_response();
          }
        },
        Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
          let latest = state
            .latest
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
          if let Some(ev) = latest
            && ev.seq > after
          {
            return (StatusCode::OK, Json(ev)).into_response();
          }
        },
        Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => {
          return StatusCode::NO_CONTENT.into_response();
        },
      },
    }
  }
}

async fn handle_events(State(state): State<Arc<BridgeState>>, headers: HeaderMap) -> Response {
  if !is_authorized(&headers, &state.token) {
    return unauthorized_response();
  }

  let rx = state.tx.subscribe();
  let shutdown = state.shutdown.clone();
  let stream = futures::stream::unfold((rx, shutdown), |(mut rx, shutdown)| async move {
    loop {
      tokio::select! {
        biased;
        () = shutdown.cancelled() => return None,
        res = rx.recv() => match res {
          Ok(ev) => {
            let data = serde_json::to_string(&ev).unwrap_or_default();
            let sse_event = Event::default().event("annotation_batch").data(data);
            return Some((Ok::<Event, Infallible>(sse_event), (rx, shutdown)));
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

#[cfg(test)]
mod tests {
  use super::*;
  use ferridriver::annotate::{event_descriptor_path, read_live_event_descriptor};
  use serde_json::json;
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
  use tokio::net::TcpStream;

  fn unique_session(tag: &str) -> String {
    format!("evt_test_{tag}_{}", now_ms())
  }

  #[tokio::test]
  async fn rejects_missing_and_invalid_bearer_tokens_with_401() -> Result<(), Box<dyn std::error::Error>> {
    let session = unique_session("auth");
    let bridge = EventBridgeHandle::start(session).await?;
    let base = format!("http://127.0.0.1:{}", bridge.port());
    let http = reqwest::Client::new();

    for path in ["/next?after=0&timeout_ms=1000", "/events"] {
      let missing = http.get(format!("{base}{path}")).send().await?;
      assert_eq!(missing.status(), reqwest::StatusCode::UNAUTHORIZED);

      let wrong = http
        .get(format!("{base}{path}"))
        .header(reqwest::header::AUTHORIZATION, "Bearer deadbeef")
        .send()
        .await?;
      assert_eq!(wrong.status(), reqwest::StatusCode::UNAUTHORIZED);
    }
    Ok(())
  }

  #[tokio::test]
  async fn next_returns_200_immediately_when_batch_already_published() -> Result<(), Box<dyn std::error::Error>> {
    let session = unique_session("immediate");
    let bridge = EventBridgeHandle::start(session.clone()).await?;
    let seq = bridge.publish(
      "ann_01".to_string(),
      "# Visual Annotations `ann_01`".to_string(),
      json!({ "id": "ann_01", "pins": [] }),
    );
    assert_eq!(seq, 1);

    let url = format!("http://127.0.0.1:{}/next?after=0&timeout_ms=5000", bridge.port());
    let resp = reqwest::Client::new()
      .get(url)
      .header(reqwest::header::AUTHORIZATION, format!("Bearer {}", bridge.token))
      .send()
      .await?;
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let body: EventEnvelope = resp.json().await?;
    assert_eq!(body.seq, 1);
    assert_eq!(body.session, session);
    assert_eq!(body.batch_id, "ann_01");
    assert!(body.markdown.contains("ann_01"));
    assert_eq!(body.batch.get("id").and_then(serde_json::Value::as_str), Some("ann_01"));
    Ok(())
  }

  #[tokio::test]
  async fn next_wakes_up_asynchronously_when_batch_published() -> Result<(), Box<dyn std::error::Error>> {
    let session = unique_session("wakeup");
    let bridge = Arc::new(EventBridgeHandle::start(session.clone()).await?);
    let port = bridge.port();
    let token = bridge.token.clone();

    let waiter = tokio::spawn(async move {
      let url = format!("http://127.0.0.1:{port}/next?after=0&timeout_ms=5000");
      reqwest::Client::new()
        .get(url)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
    });

    tokio::time::sleep(Duration::from_millis(60)).await;
    let seq = bridge.publish(
      "ann_02".to_string(),
      "Updated layout pin".to_string(),
      json!({ "id": "ann_02" }),
    );
    assert_eq!(seq, 1);

    let resp = waiter.await??;
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let body: EventEnvelope = resp.json().await?;
    assert_eq!(body.seq, 1);
    assert_eq!(body.batch_id, "ann_02");
    assert_eq!(body.session, session);
    Ok(())
  }

  #[tokio::test]
  async fn next_returns_204_on_timeout() -> Result<(), Box<dyn std::error::Error>> {
    let session = unique_session("timeout");
    let bridge = EventBridgeHandle::start(session).await?;

    let url = format!("http://127.0.0.1:{}/next?after=0&timeout_ms=1000", bridge.port());
    let resp = reqwest::Client::new()
      .get(url)
      .header(reqwest::header::AUTHORIZATION, format!("Bearer {}", bridge.token))
      .send()
      .await?;
    assert_eq!(resp.status(), reqwest::StatusCode::NO_CONTENT);
    Ok(())
  }

  #[tokio::test]
  async fn sse_events_delivers_annotation_batch_event() -> Result<(), Box<dyn std::error::Error>> {
    let session = unique_session("sse");
    let bridge = Arc::new(EventBridgeHandle::start(session.clone()).await?);
    let port = bridge.port();
    let token = bridge.token.clone();

    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    let req = format!(
      "GET /events HTTP/1.1\r\n\
       Host: 127.0.0.1:{port}\r\n\
       Authorization: Bearer {token}\r\n\
       Accept: text/event-stream\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await?;

    // Give the handler a brief moment to register its broadcast subscriber.
    tokio::time::sleep(Duration::from_millis(60)).await;
    let seq = bridge.publish(
      "ann_sse_01".to_string(),
      "SSE payload".to_string(),
      json!({ "id": "ann_sse_01" }),
    );
    assert_eq!(seq, 1);

    let mut acc = String::new();
    let mut buf = [0_u8; 4096];
    let read_res = tokio::time::timeout(Duration::from_secs(3), async {
      while !acc.contains("ann_sse_01") {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
          break;
        }
        acc.push_str(&String::from_utf8_lossy(buf.get(..n).unwrap_or(&[])));
      }
      Ok::<(), std::io::Error>(())
    })
    .await;
    assert!(read_res.is_ok(), "timed out waiting for SSE frame; got: {acc}");
    assert!(
      acc.contains("text/event-stream"),
      "expected text/event-stream header, got: {acc}"
    );
    assert!(
      acc.contains("event: annotation_batch"),
      "expected annotation_batch SSE event, got: {acc}"
    );
    assert!(acc.contains("ann_sse_01"), "expected batch_id in SSE data, got: {acc}");
    assert!(acc.contains(&session), "expected session in SSE data, got: {acc}");
    Ok(())
  }

  #[tokio::test]
  async fn descriptor_file_is_written_on_start_and_removed_on_drop() -> Result<(), Box<dyn std::error::Error>> {
    let session = unique_session("drop");
    let pid = std::process::id();
    let path = event_descriptor_path(pid, &session);

    {
      let bridge = EventBridgeHandle::start(session.clone()).await?;
      assert!(path.exists(), "descriptor file must exist while bridge is alive");
      let live = read_live_event_descriptor(Some(&session)).expect("live event descriptor");
      assert_eq!(live.pid, pid);
      assert_eq!(live.session, session);
      assert_eq!(live.port, bridge.port());
      assert_eq!(live.token, bridge.token);
      assert_eq!(live.token.len(), 32);
    }

    assert!(!path.exists(), "descriptor file must be removed when bridge drops");
    assert!(read_live_event_descriptor(Some(&session)).is_none());
    Ok(())
  }
}
