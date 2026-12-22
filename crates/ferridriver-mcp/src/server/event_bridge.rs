//! Loopback-only (`127.0.0.1:0`) authenticated HTTP & SSE event bridge for
//! visual annotation batch notifications (`ferridriver annotate wait` and
//! editor extensions).
//!
//! Each active session bridge binds an ephemeral loopback port, authenticates
//! requests with a 128-bit random bearer token verified in constant time, and
//! publishes an atomic `0600` [`AnnotateEventDescriptor`] that is automatically
//! removed on [`Drop`].

use std::collections::VecDeque;
use std::convert::Infallible;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::{SecureRandom as _, SystemRandom};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse as _, Response};
use axum::routing::get;
use axum::{Json, Router};
use ferridriver_annotate::{AnnotateEventDescriptor, AnnotationStore, remove_event_descriptor, write_event_descriptor};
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
  /// The pin a person wrote about, when this is a message and not a new batch.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub reply_pin_id: Option<String>,
  pub markdown: String,
  pub batch: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct NextQuery {
  /// Return the first event past this one. Without it, the first not yet delivered.
  after: Option<u64>,
  timeout_ms: Option<u64>,
}

#[derive(Default)]
struct EventLog {
  events: VecDeque<EventEnvelope>,
  delivered: u64,
}

impl EventLog {
  fn next_after(&self, after: u64) -> Option<EventEnvelope> {
    self.events.iter().find(|event| event.seq > after).cloned()
  }
}

struct BridgeState {
  token: String,
  seq: AtomicU64,
  /// Recent events and the sequence number last handed to a caller without `after`.
  log: RwLock<EventLog>,
  store: Option<Arc<AnnotationStore>>,
  tx: broadcast::Sender<EventEnvelope>,
  shutdown: CancellationToken,
}

impl BridgeState {
  fn take_next(&self, after: Option<u64>) -> Option<EventEnvelope> {
    let event = {
      let mut log = self.log.write().unwrap_or_else(std::sync::PoisonError::into_inner);
      let event = log.next_after(after.unwrap_or(log.delivered))?;
      log.delivered = log.delivered.max(event.seq);
      event
    };
    if let Some(ref store) = self.store {
      store.mark_acknowledged(&event.batch_id);
      if let Some(ref pin_id) = event.reply_pin_id {
        store.mark_replies_delivered(&event.batch_id, pin_id);
      }
    }
    Some(event)
  }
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
  ///
  /// Batches handed out by `/next` are acknowledged in `store`.
  pub async fn start(session: String, store: Option<Arc<AnnotationStore>>) -> Result<Self, std::io::Error> {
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
      log: RwLock::new(EventLog::default()),
      store,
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
  pub fn publish(
    &self,
    batch_id: String,
    reply_pin_id: Option<String>,
    markdown: String,
    batch_json: serde_json::Value,
  ) -> u64 {
    let mut guard = self
      .state
      .log
      .write()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let seq = self.state.seq.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    let envelope = EventEnvelope {
      seq,
      session: self.session.clone(),
      batch_id,
      reply_pin_id,
      markdown,
      batch: batch_json,
    };
    guard.events.push_back(envelope.clone());
    if guard.events.len() > EVENT_CHANNEL_CAPACITY {
      guard.events.pop_front();
    }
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

  let timeout_ms = query
    .timeout_ms
    .unwrap_or(DEFAULT_NEXT_TIMEOUT_MS)
    .clamp(MIN_NEXT_TIMEOUT_MS, MAX_NEXT_TIMEOUT_MS);
  let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms));
  tokio::pin!(deadline);

  // Subscribe BEFORE reading the log so a concurrent `publish()` can never be missed.
  let mut rx = state.tx.subscribe();
  loop {
    if let Some(event) = state.take_next(query.after) {
      return (StatusCode::OK, Json(event)).into_response();
    }
    tokio::select! {
      biased;
      () = state.shutdown.cancelled() => return StatusCode::NO_CONTENT.into_response(),
      () = &mut deadline => return StatusCode::NO_CONTENT.into_response(),
      woken = rx.recv() => if matches!(woken, Err(broadcast::error::RecvError::Closed)) {
        return StatusCode::NO_CONTENT.into_response();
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
  use ferridriver_annotate::{event_descriptor_path, read_live_event_descriptor};
  use serde_json::json;
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
  use tokio::net::TcpStream;

  fn unique_session(tag: &str) -> String {
    format!("evt_test_{tag}_{}", now_ms())
  }

  #[tokio::test]
  async fn rejects_missing_and_invalid_bearer_tokens_with_401() -> Result<(), Box<dyn std::error::Error>> {
    let session = unique_session("auth");
    let bridge = EventBridgeHandle::start(session, None).await?;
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
    let bridge = EventBridgeHandle::start(session.clone(), None).await?;
    let seq = bridge.publish(
      "ann_01".to_string(),
      None,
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
    let bridge = Arc::new(EventBridgeHandle::start(session.clone(), None).await?);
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
      None,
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
    let bridge = EventBridgeHandle::start(session, None).await?;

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
    let bridge = Arc::new(EventBridgeHandle::start(session.clone(), None).await?);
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
      None,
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
      let bridge = EventBridgeHandle::start(session.clone(), None).await?;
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

  #[tokio::test]
  async fn waits_without_a_cursor_walk_every_batch_once() -> Result<(), std::io::Error> {
    let store = Arc::new(AnnotationStore::new());
    let bridge = EventBridgeHandle::start(unique_session("cursor"), Some(store)).await?;
    for id in ["ann_01", "ann_02"] {
      let _ = bridge.publish(id.to_owned(), None, String::new(), json!({}));
    }
    let next = |after| bridge.state.take_next(after).map(|event| event.batch_id);
    assert_eq!(next(None).as_deref(), Some("ann_01"));
    assert_eq!(next(None).as_deref(), Some("ann_02"));
    assert_eq!(next(None), None);
    assert_eq!(next(Some(0)).as_deref(), Some("ann_01"), "an explicit cursor replays");
    assert_eq!(next(None), None, "replaying does not rewind the cursor");
    Ok(())
  }

  /// Without this a reply read through `annotate wait` would come again from `collect`.
  #[tokio::test]
  async fn a_reply_taken_here_is_not_handed_out_again() -> Result<(), Box<dyn std::error::Error>> {
    use ferridriver_annotate::{AnnotationBatch, MessageRole};
    let store = Arc::new(AnnotationStore::new());
    let batch: AnnotationBatch = serde_json::from_value(json!({
      "id": "ann_01", "url": "http://localhost/", "title": "", "state": "pending",
      "viewportWidth": 800.0, "viewportHeight": 600.0, "devicePixelRatio": 1.0,
      "createdAtMs": now_ms(),
      "pins": [{
        "id": "p1", "number": 1, "kind": "element", "intent": "fix", "note": "n", "createdAtMs": now_ms(),
        "target": { "tag": "a", "rect": { "x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0 } },
      }],
    }))?;
    store.push_batch(batch);
    store.mark_acknowledged("ann_01");
    store.post_message("ann_01", "p1", MessageRole::Human, "Still wrong", None, None)?;
    assert_eq!(store.unread_replies(), 1);

    let bridge = EventBridgeHandle::start(unique_session("reply"), Some(Arc::clone(&store))).await?;
    let _ = bridge.publish("ann_01".to_owned(), Some("p1".to_owned()), String::new(), json!({}));
    let event = bridge.state.take_next(None).ok_or("an event")?;
    assert_eq!(event.reply_pin_id.as_deref(), Some("p1"));
    assert_eq!(store.unread_replies(), 0);
    Ok(())
  }
}
