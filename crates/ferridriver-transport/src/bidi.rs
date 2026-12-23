//! WebSocket transport for `WebDriver` `BiDi` protocol.
//!
//! Handles connection, command/response correlation, and event dispatch.
//! The reader looks at a message once, for its envelope. What an answer says
//! is read by whoever asked, and an event by the first who listens.

use dashmap::DashMap;
use futures::StreamExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::{Bytes, Message, Utf8Bytes};
use tracing::{debug, trace, warn};

use ferridriver_bidi_proto::{BidiEvent, Command};
use ferridriver_driver::json_scan;
use ferridriver_driver::operation_budget::OperationBudget;
use ferridriver_driver::transport_tasks::{self, TransportTasks};
use ferridriver_error::{FerriError, Result};
use ferridriver_types::protocol::Prepared;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::notification::Notification;

// ── Types ──────────────────────────────────────────────────────────────────

/// Error from a `BiDi` command.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct BidiError {
  pub error: String,
  #[serde(default)]
  pub message: String,
}

impl std::fmt::Display for BidiError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "BiDi error '{}': {}", self.error, self.message)
  }
}

impl BidiError {
  /// Convert this protocol error into a typed [`FerriError`] for `method`.
  #[must_use]
  pub fn into_error(self, method: &str) -> FerriError {
    if matches!(self.error.as_str(), "no such frame" | "target closed") {
      FerriError::target_closed(Some(self.to_string()))
    } else if matches!(self.error.as_str(), "unknown command" | "unsupported operation") {
      FerriError::unsupported(format!("{method}: {self}"))
    } else {
      FerriError::protocol(method, self.to_string())
    }
  }
}

/// What a command came to, as the browser wrote it.
#[derive(Debug, Clone)]
pub struct Answer(Bytes);

impl Answer {
  /// The answer as JSON.
  #[must_use]
  pub fn json(&self) -> &[u8] {
    if self.0.is_empty() { b"{}" } else { &self.0 }
  }

  /// The answer by its type.
  ///
  /// # Errors
  /// When it does not say what the protocol has `method` answer.
  pub fn read<R: DeserializeOwned>(&self, method: &str) -> Result<R> {
    serde_json::from_slice(self.json()).map_err(|error| {
      FerriError::protocol(
        method,
        format!("the answer does not say what the protocol has it say: {error}"),
      )
    })
  }
}

pub type BidiResult = std::result::Result<Answer, BidiError>;

/// An event of the browser.
pub type BidiMessage = Notification<BidiEvent>;

/// Run by the reader on each event, in wire order, before the event is
/// tapped and before any later reply is routed. For state a reply must
/// already reflect (the frame tree after a `history.pushState` the caller
/// just evaluated): a listener draining a tap can lag the reply that
/// follows the event. Must not block. Returning `false` removes it.
pub type EventObserver = Arc<dyn Fn(&BidiMessage) -> bool + Send + Sync>;

enum TapMessage {
  Event(Arc<BidiMessage>),
  Barrier(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct EventBarrier {
  sender: mpsc::WeakUnboundedSender<TapMessage>,
}

impl EventBarrier {
  /// Wait until all events queued before this barrier have been consumed.
  ///
  /// # Errors
  /// Returns an error if the event consumer has already closed.
  pub async fn wait(&self) -> Result<()> {
    let (tx, rx) = oneshot::channel();
    self
      .sender
      .upgrade()
      .ok_or_else(|| FerriError::backend("BiDi event consumer closed"))?
      .send(TapMessage::Barrier(tx))
      .map_err(|_| FerriError::backend("BiDi event consumer closed"))?;
    rx.await.map_err(|_| FerriError::backend("BiDi event consumer closed"))
  }
}

pub struct EventTap {
  receiver: mpsc::UnboundedReceiver<TapMessage>,
  barrier: EventBarrier,
}

impl EventTap {
  fn new() -> (mpsc::UnboundedSender<TapMessage>, Self) {
    let (sender, receiver) = mpsc::unbounded_channel();
    let barrier = EventBarrier {
      sender: sender.downgrade(),
    };
    (sender, Self { receiver, barrier })
  }

  /// Return a barrier handle that synchronizes with this tap's reader.
  #[must_use]
  pub fn barrier(&self) -> EventBarrier {
    self.barrier.clone()
  }

  /// Receive the next event in wire order, or `None` once the transport closes.
  pub async fn recv(&mut self) -> Option<Arc<BidiMessage>> {
    while let Some(message) = self.receiver.recv().await {
      match message {
        TapMessage::Event(event) => return Some(event),
        TapMessage::Barrier(done) => {
          let _ = done.send(());
        },
      }
    }
    None
  }
}

/// Pending command map: command ID -> oneshot sender for the response.
type PendingMap = DashMap<u64, oneshot::Sender<BidiResult>>;

struct PendingCommand<'a> {
  pending: &'a PendingMap,
  id: u64,
}

impl Drop for PendingCommand<'_> {
  fn drop(&mut self) {
    self.pending.remove(&self.id);
  }
}

fn fail_pending(pending: &PendingMap) {
  let ids: Vec<u64> = pending.iter().map(|entry| *entry.key()).collect();
  for id in ids {
    let Some((_, tx)) = pending.remove(&id) else {
      continue;
    };
    let _ = tx.send(Err(BidiError {
      error: "target closed".into(),
      message: "BiDi transport closed".into(),
    }));
  }
}

// ── Transport ──────────────────────────────────────────────────────────────

/// The one WebSocket every context of a `BiDi` browser is driven over.
pub struct BidiTransport {
  next_id: AtomicU64,
  pending: Arc<PendingMap>,
  write_tx: mpsc::Sender<Message>,
  event_tx: Arc<arc_swap::ArcSwapOption<broadcast::Sender<Arc<BidiMessage>>>>,
  /// Lossless taps fed by the reader in wire order before the broadcast
  /// fanout. State-mutating consumers (frame cache, network tracker,
  /// route interception) use these; a broadcast `Lagged` drop there
  /// corrupts tracker state, see the CDP dispatcher's tap rationale.
  event_taps: Arc<std::sync::Mutex<Vec<mpsc::UnboundedSender<TapMessage>>>>,
  observers: Arc<std::sync::Mutex<Vec<EventObserver>>>,
  /// Set by [`Self::start_close`] before the browser process is killed.
  /// Firefox dies without sending a WebSocket close frame, so the
  /// reader sees a TCP reset (`ResetWithoutClosingHandshake`) — during
  /// an intentional shutdown that's expected teardown, not an error
  /// worth a WARN.
  closing: Arc<AtomicBool>,
  tasks: TransportTasks,
}

impl Drop for BidiTransport {
  fn drop(&mut self) {
    self.start_close();
  }
}

fn websocket_request(
  ws_url: &str,
  headers: Option<&rustc_hash::FxHashMap<String, String>>,
) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request> {
  use tokio_tungstenite::tungstenite::client::IntoClientRequest;
  let mut request = ws_url
    .into_client_request()
    .map_err(|e| FerriError::backend(format!("BiDi WebSocket request failed: {e}")))?;
  if let Some(headers) = headers {
    use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue};
    for (name, value) in headers {
      let name = HeaderName::try_from(name.as_str())
        .map_err(|e| FerriError::invalid_argument("headers", format!("invalid header name: {e}")))?;
      let value = HeaderValue::try_from(value.as_str())
        .map_err(|e| FerriError::invalid_argument("headers", format!("invalid header value: {e}")))?;
      request.headers_mut().insert(name, value);
    }
  }
  Ok(request)
}

async fn connect_socket(
  ws_url: &str,
  headers: Option<&rustc_hash::FxHashMap<String, String>>,
) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>> {
  let request = websocket_request(ws_url, headers)?;
  let budget = OperationBudget::current(30_000)?;
  let (socket, _) = budget
    .wait(Box::pin(crate::ws::connect_async_with_config(request, None, true)))
    .await
    .map_err(|error| error.error("connecting BiDi WebSocket"))?
    .map_err(|error| FerriError::backend(format!("BiDi WebSocket connection failed: {error}")))?;
  Ok(socket)
}

impl BidiTransport {
  /// Connect to a `BiDi` WebSocket endpoint.
  ///
  /// # Errors
  /// Returns an error if the WebSocket handshake fails or times out.
  pub async fn connect(ws_url: &str) -> Result<Self> {
    Self::connect_with_headers(ws_url, None).await
  }

  /// Connect to a `BiDi` WebSocket endpoint with optional handshake headers.
  ///
  /// # Errors
  /// Returns an error if any header is invalid or the WebSocket handshake fails.
  pub async fn connect_with_headers(
    ws_url: &str,
    headers: Option<&rustc_hash::FxHashMap<String, String>>,
  ) -> Result<Self> {
    debug!("BiDi connecting");
    let (write, read) = connect_socket(ws_url, headers).await?.split();
    let pending: Arc<PendingMap> = Arc::new(DashMap::default());

    // Writer task
    let (write_tx, write_rx) = mpsc::channel::<Message>(256);
    let (shutdown, stopping) = tokio::sync::watch::channel(false);
    let writer = tokio::spawn(transport_tasks::write_websocket(write, write_rx, stopping));

    // Event broadcast channel — sized to absorb a worst-case page
    // load fan-out so slow subscribers don't get `RecvError::Lagged`
    // (which would, e.g., make the frame-cache listener miss a
    // `browsingContext.contextDestroyed` and leak stale frames). See
    // `EVENT_BROADCAST_CAPACITY` in the CDP transport for the same
    // rationale.
    let (event_tx, _) = broadcast::channel::<Arc<BidiMessage>>(4096);
    let event_tx = Arc::new(arc_swap::ArcSwapOption::from(Some(Arc::new(event_tx))));
    let event_tx2 = Arc::clone(&event_tx);
    let event_taps: Arc<std::sync::Mutex<Vec<mpsc::UnboundedSender<TapMessage>>>> =
      Arc::new(std::sync::Mutex::new(Vec::new()));
    let event_taps2 = Arc::clone(&event_taps);
    let observers: Arc<std::sync::Mutex<Vec<EventObserver>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observers2 = Arc::clone(&observers);

    let closing = Arc::new(AtomicBool::new(false));
    let closing2 = Arc::clone(&closing);

    // Reader task
    let pending2 = Arc::clone(&pending);
    let reader_ended = shutdown.clone();
    let reader = tokio::spawn(async move {
      let mut read = read;
      while let Some(result) = read.next().await {
        let msg = match result {
          Ok(m) => m,
          Err(e) => {
            if closing2.load(Ordering::Relaxed) {
              debug!("BiDi WebSocket ended during shutdown: {e:?}");
            } else {
              warn!("BiDi WebSocket error: {e:?}");
            }
            break;
          },
        };
        let text = match msg {
          Message::Text(t) => t,
          Message::Close(frame) => {
            debug!("BiDi WebSocket close frame: {frame:?}");
            break;
          },
          _ => continue,
        };
        if closing2.load(Ordering::Acquire) {
          continue;
        }
        receive(&text, &pending2, &observers2, &event_taps2, &event_tx2);
      }
      // WebSocket closed — drain pending oneshots so in-flight
      // `send_command` awaits return immediately with a `target_closed`
      // error instead of waiting the full 60s response timeout.
      // Mirrors the CDP pipe/ws reader fix.
      closing2.store(true, Ordering::Release);
      event_tx2.store(None);
      lock(&event_taps2).clear();
      lock(&observers2).clear();
      fail_pending(&pending2);
      reader_ended.send_replace(true);
      debug!("BiDi reader task ended");
    });

    debug!("BiDi transport connected");
    Ok(Self {
      next_id: AtomicU64::new(0),
      pending,
      write_tx,
      event_tx,
      event_taps,
      observers,
      closing,
      tasks: TransportTasks::new(shutdown, vec![reader, writer]),
    })
  }

  /// Reject commands and request a close handshake independently of queue capacity.
  /// This also marks expected process termination for the reader's diagnostics.
  pub fn start_close(&self) {
    self.closing.store(true, Ordering::Release);
    self.event_tx.store(None);
    lock(&self.event_taps).clear();
    lock(&self.observers).clear();
    fail_pending(&self.pending);
    self.tasks.start_close();
  }

  /// Close the WebSocket transport and wait for its reader/writer tasks to exit.
  ///
  /// # Errors
  /// Returns an error if a background transport task failed unexpectedly.
  pub async fn close(&self) -> Result<()> {
    self.start_close();
    self.tasks.close().await
  }

  /// Send a command and read its answer.
  ///
  /// # Errors
  /// Returns an error if the transport is closed, the command times out, the
  /// browser refuses it, or the answer is not what the protocol has.
  pub async fn send<C: Command>(&self, command: &C) -> Result<C::Response> {
    self.answer(C::METHOD, command).await?.read(C::METHOD)
  }

  /// Send a command written before.
  ///
  /// # Errors
  /// As [`Self::send`], or when the command could not be written.
  pub async fn send_prepared<R: DeserializeOwned>(&self, command: &Prepared) -> Result<R> {
    let method = command.method();
    let params = command
      .params()
      .map_err(|error| FerriError::protocol(method, error.to_string()))?;
    self.answer(method, params).await?.read(method)
  }

  async fn answer<P: Serialize + ?Sized>(&self, method: &str, params: &P) -> Result<Answer> {
    self
      .send_raw(method, params)
      .await?
      .map_err(|error| error.into_error(method))
  }

  /// Send a command and await the browser's answer as it gave it: its
  /// result, or its error code and message. The outer error is the
  /// transport's own, the connection closed or the time up.
  ///
  /// # Errors
  /// Returns an error if the transport fails or times out.
  pub async fn send_raw<P: Serialize + ?Sized>(&self, method: &str, params: &P) -> Result<BidiResult> {
    use std::io::Write as _;

    let budget = OperationBudget::current(60_000)?;
    let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    let (tx, rx) = oneshot::channel();

    // Register pending before sending (avoid race)
    self.pending.insert(id, tx);
    let _pending = PendingCommand {
      pending: &self.pending,
      id,
    };
    if self.closing.load(Ordering::Acquire) {
      return Err(FerriError::target_closed(Some(
        "BiDi WebSocket connection closed".into(),
      )));
    }

    // Build command JSON directly in a single buffer (no intermediate String or Value envelope).
    let mut buf = Vec::with_capacity(128 + method.len());
    let _ = write!(buf, r#"{{"id":{id},"method":"{method}","params":"#);
    serde_json::to_writer(&mut buf, params)?;
    buf.push(b'}');
    let cmd = String::from_utf8(buf).map_err(|e| FerriError::backend(format!("UTF-8: {e}")))?;
    trace!("BiDi send id={id}: {method}");

    budget.send(&self.write_tx, Message::Text(cmd.into())).await?;
    budget
      .wait(rx)
      .await
      .map_err(|error| error.error(format!("BiDi command '{method}'")))?
      .map_err(|_| FerriError::backend("BiDi command response channel dropped"))
  }

  /// Resolves once the connection to the browser has ended.
  pub fn closed(&self) -> futures::future::BoxFuture<'static, ()> {
    self.tasks.closed()
  }

  /// Subscribe to `BiDi` events. Returns a broadcast receiver.
  /// Receivers filter by event method at the receive site.
  #[must_use]
  pub fn subscribe_events(&self) -> broadcast::Receiver<Arc<BidiMessage>> {
    self
      .event_tx
      .load()
      .as_ref()
      .map_or_else(|| broadcast::channel(1).1, |sender| sender.subscribe())
  }

  /// Run `observer` on every event from the reader, in wire order, until
  /// it returns `false` or the transport closes. See [`EventObserver`].
  pub fn observe_events(&self, observer: EventObserver) {
    if self.closing.load(Ordering::Acquire) {
      return;
    }
    lock(&self.observers).push(observer);
  }

  /// Lossless, wire-ordered event tap. Never drops; consumers filter by
  /// method at the receive site. State-mutating consumers MUST use this
  /// instead of [`Self::subscribe_events`].
  #[must_use]
  pub fn tap_events(&self) -> EventTap {
    let (tx, rx) = EventTap::new();
    let mut taps = lock(&self.event_taps);
    if !self.closing.load(Ordering::Acquire) {
      taps.push(tx);
    }
    rx
  }
}

/// Take in one message: an answer goes to whoever asked, an event to those
/// who listen.
fn receive(
  frame: &Utf8Bytes,
  pending: &PendingMap,
  observers: &std::sync::Mutex<Vec<EventObserver>>,
  taps: &std::sync::Mutex<Vec<mpsc::UnboundedSender<TapMessage>>>,
  event_tx: &arc_swap::ArcSwapOption<broadcast::Sender<Arc<BidiMessage>>>,
) {
  let envelope = json_scan::scan_envelope(frame.as_bytes());
  if envelope.method.is_empty() {
    handle_answer(frame, &envelope, pending);
    return;
  }
  let sender = event_tx.load();
  let sender = sender.as_ref().filter(|sender| sender.receiver_count() > 0);
  let has_observers = !lock(observers).is_empty();
  let has_taps = !lock(taps).is_empty();
  if sender.is_none() && !has_observers && !has_taps {
    return;
  }
  let method = String::from_utf8_lossy(envelope.method);
  let Some(event) = BidiMessage::new(&method, "", envelope.params).map(Arc::new) else {
    warn!(%method, "a BiDi event is not JSON");
    return;
  };
  trace!(%method, "BiDi event");
  if has_observers || has_taps {
    deliver_losslessly(observers, taps, &event);
  }
  if let Some(sender) = sender {
    let _ = sender.send(event);
  }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Hand `event` to the observers, dropping the ones that are done, then to
/// the lossless taps: observers move state a reply must already reflect,
/// taps feed the state trackers that drain them.
fn deliver_losslessly(
  observers: &std::sync::Mutex<Vec<EventObserver>>,
  taps: &std::sync::Mutex<Vec<mpsc::UnboundedSender<TapMessage>>>,
  event: &Arc<BidiMessage>,
) {
  // Cloned out so an observer may register another; skip the Vec allocation
  // when no observers are registered (the common steady-state case).
  let current = {
    let guard = lock(observers);
    if guard.is_empty() { Vec::new() } else { guard.clone() }
  };
  if !current.is_empty() {
    let finished: Vec<EventObserver> = current.into_iter().filter(|observer| !observer(event)).collect();
    if !finished.is_empty() {
      lock(observers).retain(|observer| !finished.iter().any(|done| Arc::ptr_eq(done, observer)));
    }
  }
  lock(taps).retain(|tap| tap.send(TapMessage::Event(Arc::clone(event))).is_ok());
}

/// Hand an answer to whoever asked for it.
fn handle_answer(frame: &Utf8Bytes, envelope: &json_scan::Envelope<'_>, pending: &PendingMap) {
  let Some((id, asked)) = pending.remove(&envelope.id) else {
    trace!(id = envelope.id, "a BiDi answer nobody waits for");
    return;
  };
  let answer = if envelope.error.is_empty() {
    let bytes: &Bytes = frame.as_ref();
    Ok(Answer(bytes.slice_ref(envelope.result)))
  } else {
    Err(serde_json::from_str(frame).unwrap_or_else(|error| BidiError {
      error: "unknown error".into(),
      message: error.to_string(),
    }))
  };
  trace!(id, refused = answer.is_err(), "BiDi answer");
  let _ = asked.send(answer);
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn close_bypasses_a_full_command_queue() {
    let (write_tx, queued) = mpsc::channel(1);
    write_tx.send(Message::Text("already queued".into())).await.unwrap();
    let (shutdown, mut stopping) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(async move {
      stopping.wait_for(|stopping| *stopping).await.unwrap();
      assert_eq!(queued.len(), 1);
      drop(queued);
    });
    let transport = BidiTransport {
      next_id: AtomicU64::new(0),
      pending: Arc::new(DashMap::default()),
      write_tx,
      event_tx: Arc::new(arc_swap::ArcSwapOption::from(Some(Arc::new(broadcast::channel(1).0)))),
      event_taps: Arc::new(std::sync::Mutex::new(Vec::new())),
      observers: Arc::new(std::sync::Mutex::new(Vec::new())),
      closing: Arc::new(AtomicBool::new(false)),
      tasks: TransportTasks::new(shutdown, vec![worker]),
    };
    let mut events = transport.subscribe_events();
    let mut tap = transport.tap_events();
    let mut pending = Box::pin(
      OperationBudget::new(0)
        .unwrap()
        .scope(transport.send(&ferridriver_bidi_proto::session::Status {})),
    );
    assert!(futures::poll!(&mut pending).is_pending());
    transport.close().await.unwrap();
    assert!(matches!(pending.await, Err(FerriError::TargetClosed { .. })));
    assert!(transport.pending.is_empty());
    assert!(matches!(events.try_recv(), Err(broadcast::error::TryRecvError::Closed)));
    assert!(matches!(
      tap.receiver.try_recv(),
      Err(mpsc::error::TryRecvError::Disconnected)
    ));
    assert!(matches!(
      transport.subscribe_events().try_recv(),
      Err(broadcast::error::TryRecvError::Closed)
    ));
    assert!(matches!(
      transport.tap_events().receiver.try_recv(),
      Err(mpsc::error::TryRecvError::Disconnected)
    ));
  }

  #[tokio::test]
  async fn close_releases_the_socket_and_unbounded_pending_commands_with_handles_retained() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let (received, receipt) = oneshot::channel();
    let server = tokio::spawn(async move {
      let (stream, _) = listener.accept().await.unwrap();
      let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
      let request = socket.next().await.unwrap().unwrap();
      let request: serde_json::Value = serde_json::from_str(request.to_text().unwrap()).unwrap();
      assert_eq!(request["method"], "session.status");
      received.send(()).unwrap();
      while let Some(Ok(message)) = socket.next().await {
        if message.is_close() {
          break;
        }
        assert!(!message.is_text(), "close sent another protocol command");
      }
    });
    let transport = BidiTransport::connect(&endpoint).await.unwrap();
    let mut pending = Box::pin(
      OperationBudget::new(0)
        .unwrap()
        .scope(transport.send(&ferridriver_bidi_proto::session::Status {})),
    );
    assert!(futures::poll!(&mut pending).is_pending());
    receipt.await.unwrap();
    transport.close().await.unwrap();
    assert!(matches!(pending.await, Err(FerriError::TargetClosed { .. })));
    assert!(matches!(
      transport.send(&ferridriver_bidi_proto::session::Status {}).await,
      Err(FerriError::TargetClosed { .. })
    ));
    assert!(transport.pending.is_empty());
    tokio::time::timeout(std::time::Duration::from_secs(1), server)
      .await
      .unwrap()
      .unwrap();
  }

  #[tokio::test(start_paused = true)]
  async fn operation_budgets_cover_long_replies_and_queued_commands() {
    use ferridriver_driver::operation_budget::OperationBudget;
    let (write_tx, mut queued) = mpsc::channel(1);
    let transport = BidiTransport {
      next_id: AtomicU64::new(0),
      pending: Arc::new(DashMap::default()),
      write_tx,
      event_tx: Arc::new(arc_swap::ArcSwapOption::from(Some(Arc::new(broadcast::channel(1).0)))),
      event_taps: Arc::new(std::sync::Mutex::new(Vec::new())),
      observers: Arc::new(std::sync::Mutex::new(Vec::new())),
      closing: Arc::new(AtomicBool::new(false)),
      tasks: TransportTasks::new(tokio::sync::watch::channel(false).0, Vec::new()),
    };
    for timeout in [0, 90_000] {
      let mut command = Box::pin(
        OperationBudget::new(timeout)
          .unwrap()
          .scope(transport.send_raw("script.callFunction", &())),
      );
      assert!(futures::poll!(&mut command).is_pending());
      let message: serde_json::Value = serde_json::from_str(queued.recv().await.unwrap().to_text().unwrap()).unwrap();
      tokio::time::advance(std::time::Duration::from_secs(61)).await;
      assert!(futures::poll!(&mut command).is_pending());
      let answer = serde_json::json!({ "type": "success", "id": message["id"], "result": { "value": 42 } }).to_string();
      receive(
        &answer.into(),
        &transport.pending,
        &transport.observers,
        &transport.event_taps,
        &transport.event_tx,
      );
      assert_eq!(command.await.unwrap().unwrap().json(), br#"{"value":42}"#);
      assert!(transport.pending.is_empty());
    }
    transport.write_tx.send(Message::Text("queued".into())).await.unwrap();
    let mut command = Box::pin(
      OperationBudget::new(1000)
        .unwrap()
        .scope(transport.send_raw("script.callFunction", &())),
    );
    assert!(futures::poll!(&mut command).is_pending());
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    assert!(command.await.unwrap_err().is_timeout_error());
    assert!(transport.pending.is_empty());
    assert!(queued.recv().await.is_some());
    assert!(queued.try_recv().is_err());
  }

  #[tokio::test]
  async fn cancelled_command_releases_its_pending_response_slot() {
    let (write_tx, mut write_rx) = mpsc::channel(1);
    let transport = BidiTransport {
      next_id: AtomicU64::new(0),
      pending: Arc::new(DashMap::default()),
      write_tx,
      event_tx: Arc::new(arc_swap::ArcSwapOption::from(Some(Arc::new(broadcast::channel(1).0)))),
      event_taps: Arc::new(std::sync::Mutex::new(Vec::new())),
      observers: Arc::new(std::sync::Mutex::new(Vec::new())),
      closing: Arc::new(AtomicBool::new(false)),
      tasks: TransportTasks::new(tokio::sync::watch::channel(false).0, Vec::new()),
    };
    let mut command = Box::pin(transport.send(&ferridriver_bidi_proto::session::Status {}));
    assert!(futures::poll!(&mut command).is_pending());
    assert!(write_rx.recv().await.unwrap().is_text());
    assert_eq!(transport.pending.len(), 1);
    drop(command);
    assert!(
      transport.pending.is_empty(),
      "cancelled commands accumulate response slots"
    );
  }

  #[tokio::test]
  async fn event_barrier_waits_for_the_consumer_to_process_queued_responses() {
    let (sender, mut tap) = EventTap::new();
    let started = |status: u64| {
      let params = serde_json::json!({ "request": { "request": "1" }, "response": { "status": status } }).to_string();
      Arc::new(BidiMessage::new("network.responseStarted", "", params.as_bytes()).unwrap())
    };
    let status = |event: &BidiMessage| match event.event() {
      Some(BidiEvent::NetworkResponseStarted(started)) => started.response.status,
      _ => panic!("not a response"),
    };
    for status in [401, 200] {
      assert!(sender.send(TapMessage::Event(started(status))).is_ok());
    }
    let Some(challenge) = tap.recv().await else {
      panic!("missing challenge")
    };
    assert_eq!(status(&challenge), 401);
    let barrier = tap.barrier();
    let waiting = barrier.wait();
    tokio::pin!(waiting);
    assert!(futures::poll!(&mut waiting).is_pending());
    let Some(authenticated) = tap.recv().await else {
      panic!("missing authenticated response")
    };
    assert_eq!(status(&authenticated), 200);
    assert!(futures::poll!(&mut waiting).is_pending());
    let next = tap.recv();
    tokio::pin!(next);
    assert!(futures::poll!(&mut next).is_pending());
    assert!(waiting.await.is_ok());
  }

  #[test]
  fn a_refusal_is_told_in_the_words_of_the_browser() {
    let pending = PendingMap::default();
    let (asked, mut answered) = oneshot::channel();
    pending.insert(7, asked);
    receive(
      &r#"{"type":"error","id":7,"error":"unknown command","message":"no \"such\" thing"}"#.into(),
      &pending,
      &std::sync::Mutex::default(),
      &std::sync::Mutex::default(),
      &arc_swap::ArcSwapOption::empty(),
    );
    let refused = answered.try_recv().unwrap().unwrap_err();
    assert_eq!(refused.error, "unknown command");
    assert_eq!(refused.message, r#"no "such" thing"#);
    assert!(matches!(refused.into_error("a.b"), FerriError::Unsupported(_)));
  }

  #[tokio::test]
  async fn event_barrier_reports_a_stopped_consumer() {
    let (_sender, tap) = EventTap::new();
    let barrier = tap.barrier();
    drop(tap);
    assert!(barrier.wait().await.is_err());
  }
}
