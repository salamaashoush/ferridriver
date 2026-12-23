//! Juggler, the protocol of Playwright's Firefox build: JSON messages,
//! each ended by a NUL byte, over the pipe `-juggler-pipe` opens.
//!
//! A message names its session in `sessionId`; the browser's own has
//! none. Ids count for the whole connection. After
//! `packages/playwright-core/src/server/firefox/ffConnection.ts`.

use crate::webkit::transport::{ReaderHandle, Transport, TransportError, WriterHandle};
use ferridriver_driver::operation_budget::OperationBudget;
use ferridriver_driver::transport_tasks::TransportTasks;
use ferridriver_error::{FerriError, Result as FerriResult};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use tokio::sync::{mpsc, oneshot};

/// How long a command may take when the operation it is part of sets no
/// limit.
const REPLY_TIMEOUT_MS: u64 = 30_000;

/// The browser never answers `Browser.close`, so its id is one no other
/// message has.
const CLOSE_ID: i64 = -9999;

#[derive(Debug, Clone, thiserror::Error)]
pub enum JugglerError {
  /// The browser refused the command.
  #[error("{method}: {message}")]
  Refused { method: String, message: String },
  #[error("{method}: the page has crashed")]
  Crashed { method: String },
  /// The session, or the whole connection, ended before the answer.
  #[error("{method}: target closed")]
  Closed { method: String },
  #[error("{method}: no answer within {ms} ms")]
  Timeout { method: String, ms: u64 },
  #[error("{method}: {message}")]
  Malformed { method: String, message: String },
}

impl From<JugglerError> for FerriError {
  fn from(error: JugglerError) -> Self {
    match error {
      JugglerError::Timeout { method, ms } => FerriError::timeout(format!("juggler: waiting for {method} reply"), ms),
      other => FerriError::backend(format!("juggler: {other}")),
    }
  }
}

/// An event of a session, as the browser sent it.
#[derive(Debug, Clone)]
pub struct Event {
  pub method: String,
  pub params: Value,
}

#[derive(Serialize)]
struct Request<'a, P> {
  id: i64,
  method: &'a str,
  params: P,
  #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
  session_id: Option<&'a str>,
}

#[derive(Deserialize)]
struct Incoming {
  id: Option<i64>,
  method: Option<String>,
  #[serde(default)]
  params: Value,
  #[serde(default)]
  result: Value,
  error: Option<Refusal>,
  #[serde(rename = "sessionId", default)]
  session_id: String,
}

#[derive(Deserialize)]
struct Refusal {
  #[serde(default)]
  message: String,
}

enum Outcome {
  Answered(Value),
  Refused(String),
  Crashed,
  Closed,
}

struct Pending {
  session: String,
  answer: oneshot::Sender<Outcome>,
}

/// The events of one session. They are kept until somebody listens: the
/// first ones of a page come right after the event that announces it.
enum Listeners {
  Waiting(Vec<Event>),
  Live(Vec<mpsc::UnboundedSender<Event>>),
}

/// Told of each event as it is read, before anything later is: what it
/// keeps is up to date by the time a later answer arrives, which a task
/// reading [`Session::events`] cannot promise. It must not block or use
/// the connection.
pub type Observer = Arc<dyn Fn(&Event) + Send + Sync>;

struct SessionState {
  observer: Option<Observer>,
  listeners: Listeners,
  crashed: bool,
}

#[derive(Default)]
struct State {
  closed: bool,
  pending: FxHashMap<i64, Pending>,
  sessions: FxHashMap<String, SessionState>,
}

impl State {
  fn end(&mut self, session: &str, outcome: impl Fn() -> Outcome) -> Vec<(oneshot::Sender<Outcome>, Outcome)> {
    let ids: Vec<i64> = self
      .pending
      .iter()
      .filter(|(_, pending)| pending.session == session)
      .map(|(id, _)| *id)
      .collect();
    ids
      .iter()
      .filter_map(|id| self.pending.remove(id))
      .map(|pending| (pending.answer, outcome()))
      .collect()
  }
}

pub struct Connection {
  writer: WriterHandle,
  next_id: AtomicI64,
  state: Mutex<State>,
  tasks: TransportTasks,
}

impl Connection {
  /// Start reading `transport`.
  #[must_use]
  pub fn spawn(transport: Transport) -> Arc<Self> {
    let Transport {
      reader,
      writer,
      shutdown,
      mut tasks,
    } = transport;
    let (ready, connection) = oneshot::channel();
    tasks.push(tokio::spawn(async move {
      if let Ok(connection) = connection.await {
        read(connection, reader).await;
      }
    }));
    let mut state = State::default();
    state.sessions.insert(String::new(), SessionState::new());
    let connection = Arc::new(Self {
      writer,
      next_id: AtomicI64::new(1),
      state: Mutex::new(state),
      tasks: TransportTasks::new(shutdown, tasks),
    });
    let _ = ready.send(Arc::downgrade(&connection));
    connection
  }

  /// Resolves once the pipe has ended.
  pub fn closed(&self) -> futures::future::BoxFuture<'static, ()> {
    self.tasks.closed()
  }

  /// The browser's own session.
  #[must_use]
  pub fn root(self: &Arc<Self>) -> Session {
    self.session("")
  }

  /// The session a page was attached with.
  #[must_use]
  pub fn session(self: &Arc<Self>, id: &str) -> Session {
    Session {
      connection: Arc::clone(self),
      id: id.into(),
    }
  }

  /// Ask the browser to quit. It ends the pipe instead of answering.
  ///
  /// # Errors
  /// When the pipe has already ended.
  pub fn request_close(&self) -> Result<(), TransportError> {
    self.writer.send_checked(
      &Request {
        id: CLOSE_ID,
        method: "Browser.close",
        params: serde_json::json!({}),
        session_id: None,
      },
      || Ok(()),
    )
  }

  /// Fail what waits for an answer and stop the pipe's tasks.
  pub fn start_close(&self) {
    let pending = {
      let mut state = self.state();
      state.closed = true;
      state.sessions.clear();
      std::mem::take(&mut state.pending)
    };
    for pending in pending.into_values() {
      let _ = pending.answer.send(Outcome::Closed);
    }
    self.tasks.start_close();
  }

  /// # Errors
  /// When a task of the pipe failed other than by being stopped.
  pub async fn close(&self) -> FerriResult<()> {
    self.start_close();
    self.tasks.close().await
  }

  fn state(&self) -> MutexGuard<'_, State> {
    self.state.lock().unwrap_or_else(PoisonError::into_inner)
  }

  fn receive(&self, message: Incoming) {
    if let Some(id) = message.id {
      let pending = self.state().pending.remove(&id);
      if let Some(pending) = pending {
        let _ = pending.answer.send(match message.error {
          Some(refusal) => Outcome::Refused(refusal.message),
          None => Outcome::Answered(message.result),
        });
      }
      return;
    }
    let Some(method) = message.method else { return };
    // A page's session opens and ends in events of the browser's, ahead
    // of and behind everything the page itself sends.
    let (opened, ended) = match (method.as_str(), message.params["sessionId"].as_str()) {
      ("Browser.attachedToTarget", Some(id)) => (Some(id.to_string()), None),
      ("Browser.detachedFromTarget", Some(id)) => (None, Some(id.to_string())),
      _ => (None, None),
    };
    let failed = {
      let mut state = self.state();
      if let Some(id) = opened {
        state.sessions.entry(id).or_insert_with(SessionState::new);
      }
      let crashed = method == "Page.crashed";
      if let Some(session) = state.sessions.get_mut(&message.session_id) {
        session.crashed |= crashed;
        session.deliver(Event {
          method,
          params: message.params,
        });
      }
      if crashed {
        state.end(&message.session_id, || Outcome::Crashed)
      } else if let Some(id) = ended {
        state.sessions.remove(&id);
        state.end(&id, || Outcome::Closed)
      } else {
        Vec::new()
      }
    };
    for (answer, outcome) in failed {
      let _ = answer.send(outcome);
    }
  }
}

impl SessionState {
  fn new() -> Self {
    Self {
      observer: None,
      listeners: Listeners::Waiting(Vec::new()),
      crashed: false,
    }
  }

  fn deliver(&mut self, event: Event) {
    if let Some(observer) = &self.observer {
      observer(&event);
    }
    match &mut self.listeners {
      Listeners::Waiting(events) => events.push(event),
      Listeners::Live(listeners) => {
        listeners.retain(|listener| !listener.is_closed());
        if let Some((last, others)) = listeners.split_last() {
          for listener in others {
            let _ = listener.send(event.clone());
          }
          let _ = last.send(event);
        }
      },
    }
  }
}

async fn read(connection: Weak<Connection>, mut reader: ReaderHandle) {
  while let Some(frame) = reader.recv().await {
    let Some(connection) = connection.upgrade() else { return };
    match frame.and_then(|frame| {
      tracing::debug!(target: "ferridriver::juggler", "recv: {frame}");
      serde_json::from_value::<Incoming>(frame).map_err(TransportError::Json)
    }) {
      Ok(message) => connection.receive(message),
      Err(TransportError::Json(error)) => {
        tracing::warn!(target: "ferridriver::juggler", "a message was not understood: {error}");
      },
      Err(error) => {
        tracing::error!(target: "ferridriver::juggler", "the pipe failed: {error}");
        break;
      },
    }
  }
  if let Some(connection) = connection.upgrade() {
    connection.start_close();
  }
}

/// One session: the browser's, or a page's.
#[derive(Clone)]
pub struct Session {
  connection: Arc<Connection>,
  id: Arc<str>,
}

impl Session {
  #[must_use]
  pub fn id(&self) -> &str {
    &self.id
  }

  #[must_use]
  pub fn connection(&self) -> &Arc<Connection> {
    &self.connection
  }

  /// Every event from now on, and before the first listener also those
  /// that came already.
  #[must_use]
  pub fn events(&self) -> mpsc::UnboundedReceiver<Event> {
    let (sender, receiver) = mpsc::unbounded_channel();
    if let Some(session) = self.connection.state().sessions.get_mut(&*self.id) {
      match &mut session.listeners {
        Listeners::Live(listeners) => listeners.push(sender),
        Listeners::Waiting(events) => {
          for event in std::mem::take(events) {
            let _ = sender.send(event);
          }
          session.listeners = Listeners::Live(vec![sender]);
        },
      }
    }
    receiver
  }

  /// Have `observer` told of every event, those that came already
  /// included. A session has one, set before anybody listens.
  pub fn observe(&self, observer: Observer) {
    if let Some(session) = self.connection.state().sessions.get_mut(&*self.id) {
      if let Listeners::Waiting(events) = &session.listeners {
        for event in events {
          observer(event);
        }
      }
      session.observer = Some(observer);
    }
  }

  /// Send a command and wait for its answer. The command is on its way
  /// when this returns, so commands sent in turn arrive in that order
  /// however their answers are awaited.
  ///
  /// # Errors
  /// When the browser refuses the command, the page crashes or closes
  /// before it answers, or the operation runs out of time.
  pub fn send<P: Serialize>(
    &self,
    method: &str,
    params: P,
  ) -> impl Future<Output = Result<Value, JugglerError>> + Send + 'static {
    let id = self.connection.next_id.fetch_add(1, Ordering::Relaxed);
    let (answer, answered) = oneshot::channel();
    let budget = OperationBudget::current(REPLY_TIMEOUT_MS);
    let started = self.start(id, method, params, answer);
    let forget = Forget {
      connection: Arc::downgrade(&self.connection),
      id,
    };
    let method = method.to_string();
    async move {
      let _forget = forget;
      started?;
      let budget = budget.map_err(|error| JugglerError::Malformed {
        method: method.clone(),
        message: error.to_string(),
      })?;
      let outcome = match budget.wait(answered).await {
        Ok(outcome) => outcome.unwrap_or(Outcome::Closed),
        Err(expired) => {
          return Err(JugglerError::Timeout {
            method,
            ms: expired.timeout_ms,
          });
        },
      };
      match outcome {
        Outcome::Answered(value) => Ok(value),
        Outcome::Refused(message) => Err(JugglerError::Refused { method, message }),
        Outcome::Crashed => Err(JugglerError::Crashed { method }),
        Outcome::Closed => Err(JugglerError::Closed { method }),
      }
    }
  }

  fn start<P: Serialize>(
    &self,
    id: i64,
    method: &str,
    params: P,
    answer: oneshot::Sender<Outcome>,
  ) -> Result<(), JugglerError> {
    {
      let mut state = self.connection.state();
      // A page that crashed can still be closed.
      let crashed = state
        .sessions
        .get(&*self.id)
        .filter(|_| !state.closed)
        .map(|session| session.crashed && method != "Page.close");
      match crashed {
        None => return Err(JugglerError::Closed { method: method.into() }),
        Some(true) => return Err(JugglerError::Crashed { method: method.into() }),
        Some(false) => {},
      }
      state.pending.insert(
        id,
        Pending {
          session: self.id.to_string(),
          answer,
        },
      );
    }
    let request = Request {
      id,
      method,
      params,
      session_id: Some(&*self.id).filter(|id| !id.is_empty()),
    };
    self
      .connection
      .writer
      .send_checked(&request, || Ok(()))
      .map_err(|error: TransportError| match error {
        TransportError::Json(error) => JugglerError::Malformed {
          method: method.into(),
          message: error.to_string(),
        },
        _ => JugglerError::Closed { method: method.into() },
      })
  }
}

/// Takes a command nobody waits for any more out of the table.
struct Forget {
  connection: Weak<Connection>,
  id: i64,
}

impl Drop for Forget {
  fn drop(&mut self) {
    if let Some(connection) = self.connection.upgrade() {
      connection.state().pending.remove(&self.id);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;
  use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

  struct Browser {
    input: DuplexStream,
    output: DuplexStream,
  }

  impl Browser {
    fn start() -> (Arc<Connection>, Self) {
      let (read, output) = tokio::io::duplex(4096);
      let (write, input) = tokio::io::duplex(4096);
      (Connection::spawn(Transport::new(read, write)), Self { input, output })
    }

    async fn say(&mut self, message: Value) {
      let mut bytes = message.to_string().into_bytes();
      bytes.push(0);
      self.output.write_all(&bytes).await.expect("write");
    }

    async fn hear(&mut self) -> Value {
      let mut bytes = Vec::new();
      loop {
        match self.input.read_u8().await.expect("read") {
          0 => return serde_json::from_slice(&bytes).expect("json"),
          byte => bytes.push(byte),
        }
      }
    }
  }

  #[tokio::test]
  async fn answers_find_their_command_whatever_their_order() {
    let (connection, mut browser) = Browser::start();
    let root = connection.root();
    let (first, second) = (
      root.send("Browser.getInfo", json!({})),
      root.send("Browser.clearCache", json!({})),
    );
    let (one, two) = (browser.hear().await, browser.hear().await);
    assert_eq!(
      (&one["method"], &two["method"]),
      (&json!("Browser.getInfo"), &json!("Browser.clearCache"))
    );
    assert_eq!(one.get("sessionId"), None);
    browser
      .say(json!({ "id": two["id"], "error": { "message": "no" } }))
      .await;
    browser
      .say(json!({ "id": one["id"], "result": { "version": "Firefox/1" } }))
      .await;
    assert_eq!(first.await.expect("answer")["version"], "Firefox/1");
    assert_eq!(second.await.expect_err("refused").to_string(), "Browser.clearCache: no");
  }

  #[tokio::test]
  async fn a_page_keeps_its_first_events_and_fails_its_commands_when_it_goes() {
    let (connection, mut browser) = Browser::start();
    let mut announced = connection.root().events();
    browser
      .say(json!({ "method": "Browser.attachedToTarget", "params": { "sessionId": "s", "targetInfo": {} } }))
      .await;
    browser
      .say(json!({ "method": "Page.ready", "params": {}, "sessionId": "s" }))
      .await;
    assert_eq!(
      announced.recv().await.expect("event").method,
      "Browser.attachedToTarget"
    );
    let page = connection.session("s");
    let observed = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&observed);
    page.observe(Arc::new(move |event| {
      seen.lock().expect("lock").push(event.method.clone());
    }));
    assert_eq!(*observed.lock().expect("lock"), ["Page.ready"]);
    assert_eq!(page.events().recv().await.expect("kept").method, "Page.ready");

    let reload = page.send("Page.reload", json!({}));
    assert_eq!(browser.hear().await["sessionId"], "s");
    browser
      .say(json!({ "method": "Page.crashed", "params": {}, "sessionId": "s" }))
      .await;
    assert!(matches!(reload.await, Err(JugglerError::Crashed { .. })));
    assert!(matches!(
      page.send("Page.reload", json!({})).await,
      Err(JugglerError::Crashed { .. })
    ));

    let close = page.send("Page.close", json!({}));
    browser
      .say(json!({ "method": "Browser.detachedFromTarget", "params": { "sessionId": "s", "targetId": "t" } }))
      .await;
    assert!(matches!(close.await, Err(JugglerError::Closed { .. })));
  }

  #[tokio::test(start_paused = true)]
  async fn a_command_gives_up_with_the_operation_it_is_part_of() {
    let (connection, _browser) = Browser::start();
    let budget = OperationBudget::new(50).expect("budget");
    let root = connection.root();
    let answer = budget
      .scope(async { root.send("Browser.getInfo", json!({})).await })
      .await;
    assert!(matches!(answer, Err(JugglerError::Timeout { ms: 50, .. })));
    assert!(connection.state().pending.is_empty());
  }

  #[tokio::test]
  async fn the_end_of_the_pipe_fails_what_waits() {
    let (connection, browser) = Browser::start();
    let info = connection.root().send("Browser.getInfo", json!({}));
    drop(browser);
    assert!(matches!(info.await, Err(JugglerError::Closed { .. })));
    connection.closed().await;
    assert!(matches!(
      connection.root().send("Browser.getInfo", json!({})).await,
      Err(JugglerError::Closed { .. })
    ));
  }
}
