//! Live `WebSocket` handle and frame payload decoding.

use std::sync::Arc;

use crate::event::EventKey;
use crate::events::{EventWait, ListenerId};

/// WebSocket payload — text frames stay as `String`, binary frames carry bytes.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum WebSocketPayload {
  Text(String),
  Binary(Vec<u8>),
}

impl WebSocketPayload {
  /// What a frame carried. Like Playwright, a frame with nothing in it or
  /// an opcode other than text (1) or binary (2) is not reported: those are
  /// control frames, the close handshake among them.
  pub(crate) fn of_frame(opcode: u32, data: String) -> Option<Self> {
    use base64::Engine as _;
    if data.is_empty() {
      return None;
    }
    match opcode {
      1 => Some(Self::Text(data)),
      2 => {
        let bytes = base64::engine::general_purpose::STANDARD.decode(&data);
        Some(Self::Binary(bytes.unwrap_or_else(|_| data.into_bytes())))
      },
      _ => None,
    }
  }
}

/// Playwright's `WebSocketEventMap`.
#[derive(Debug, Clone)]
pub enum WebSocketEvent {
  /// `'framesent'`
  FrameSent(WebSocketPayload),
  /// `'framereceived'`
  FrameReceived(WebSocketPayload),
  /// `'socketerror'`
  Error(String),
  /// `'close'`
  Close,
}

impl crate::events::EmitterEvent for WebSocketEvent {
  fn matches_name(name: &str, event: &Self) -> bool {
    matches!(
      (name, event),
      ("framesent", WebSocketEvent::FrameSent(_))
        | ("framereceived", WebSocketEvent::FrameReceived(_))
        | ("socketerror", WebSocketEvent::Error(_))
        | ("close", WebSocketEvent::Close)
    )
  }

  fn ends(_: &str, event: &Self) -> Option<crate::error::FerriError> {
    matches!(event, WebSocketEvent::Close).then(socket_closed)
  }
}

fn socket_closed() -> crate::error::FerriError {
  crate::error::FerriError::target_closed(Some("Socket closed".into()))
}

/// A `WebSocket` a page opened, as Playwright's `WebSocket`.
#[derive(Clone)]
pub struct WebSocket {
  inner: Arc<WebSocketState>,
}

/// Two handles are equal when they are the one socket.
impl PartialEq for WebSocket {
  fn eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.inner, &other.inner)
  }
}

impl Eq for WebSocket {}

impl std::fmt::Debug for WebSocket {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("WebSocket")
      .field("url", &self.inner.url)
      .field("closed", &self.is_closed())
      .finish()
  }
}

pub(crate) struct WebSocketState {
  url: String,
  closed: std::sync::atomic::AtomicBool,
  events: crate::events::Emitter<WebSocketEvent>,
  timeouts: crate::timeout_settings::OwnerTimeouts,
}

impl WebSocket {
  #[must_use]
  pub fn new(url: String) -> Self {
    Self {
      inner: Arc::new(WebSocketState {
        url,
        closed: std::sync::atomic::AtomicBool::new(false),
        events: crate::events::Emitter::new(),
        timeouts: crate::timeout_settings::OwnerTimeouts::default(),
      }),
    }
  }

  #[must_use]
  pub fn url(&self) -> &str {
    &self.inner.url
  }

  #[must_use]
  pub fn is_closed(&self) -> bool {
    self.inner.closed.load(std::sync::atomic::Ordering::Acquire)
  }

  /// The socket's event emitter (`webSocket.on('framereceived', ...)`).
  /// Lossless: every frame reaches every listener in order.
  #[must_use]
  pub fn events(&self) -> &crate::events::Emitter<WebSocketEvent> {
    &self.inner.events
  }

  /// The page whose default timeout the socket's waits go by.
  pub(crate) fn belongs_to(&self, page: &Arc<crate::timeout_settings::TimeoutSettings>) {
    self.inner.timeouts.belongs_to(page);
  }

  /// How long a wait lasts when its caller does not say (ms): the default
  /// timeout of the page.
  #[must_use]
  pub fn default_timeout(&self) -> u64 {
    self.inner.timeouts.timeout()
  }

  /// Call `listener` with what each `event` brings. Returns an id for
  /// [`Self::off`].
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame, socket: WebSocket) -> Result<()> {
  /// socket.on(event::FrameReceived, |payload| println!("{payload:?}"));
  /// # Ok(())
  /// # }
  /// ```
  pub fn on<K: EventKey<WebSocketEvent>, R: crate::handler::Reply<M>, M>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> R + Send + Sync + 'static,
  ) -> ListenerId {
    self.inner.events.on(event, listener)
  }

  /// [`Self::on`], for the next `event` alone.
  pub fn once<K: EventKey<WebSocketEvent>, R: crate::handler::Reply<M>, M>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> R + Send + Sync + 'static,
  ) -> ListenerId {
    self.inner.events.once(event, listener)
  }

  /// Remove a listener.
  pub fn off(&self, id: ListenerId) {
    self.inner.events.off(id);
  }

  /// Playwright: `webSocket.waitForEvent(event, { timeout? })`, for the
  /// default timeout of the page unless told otherwise. Listens from this
  /// call. Fails when the socket closes first.
  pub fn wait_for_event<K: EventKey<WebSocketEvent>>(&self, event: K) -> EventWait<WebSocketEvent, K::Payload> {
    let awaits_close = event.name() == "close";
    let wait = self.inner.events.wait_for_event(event, self.default_timeout());
    if self.is_closed() && !awaits_close {
      return wait.settled(Err(socket_closed()));
    }
    wait
  }

  /// Subscribe to frame / error / close events. Subscribers see only
  /// events emitted after subscribing.
  #[must_use]
  pub fn subscribe(&self) -> crate::events::EventSubscription<WebSocketEvent> {
    self.inner.events.subscribe()
  }

  // -- Internal mutators ---------------------------------------------------

  pub fn emit_frame_sent(&self, payload: WebSocketPayload) {
    self.inner.events.emit(WebSocketEvent::FrameSent(payload));
  }
  pub fn emit_frame_received(&self, payload: WebSocketPayload) {
    self.inner.events.emit(WebSocketEvent::FrameReceived(payload));
  }
  pub fn emit_error(&self, message: String) {
    self.inner.events.emit(WebSocketEvent::Error(message));
  }
  pub fn emit_close(&self) {
    self.inner.closed.store(true, std::sync::atomic::Ordering::Release);
    self.inner.events.emit(WebSocketEvent::Close);
  }
}
