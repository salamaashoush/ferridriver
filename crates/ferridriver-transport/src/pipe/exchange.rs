//! Commands and their answers, and events and those who listen to them.
//!
//! Ids count for the whole pipe, so an answer finds its command by its id
//! alone. An event belongs to a route: the browser, or a page of it. `K`
//! says which, `E` is what an event is, and `A` what an answer is.

use std::collections::hash_map::Entry;
use std::hash::Hash;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use ferridriver_driver::operation_budget::OperationBudget;
use ferridriver_driver::transport_tasks::TransportTasks;
use ferridriver_error::{FerriError, Result as FerriResult};
use futures::future::BoxFuture;
use rustc_hash::FxHashMap;
use serde::Serialize;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, watch};

use super::transport::{Transport, TransportError, WriterHandle, read_frames, write_frames};

/// How long an answer may take when the operation its command is part of
/// sets no limit: a browser that hangs leaves the pipe open.
const REPLY_TIMEOUT_MS: u64 = 30_000;

#[derive(Debug, Error)]
pub enum ConnectionError {
  #[error("transport: {0}")]
  Transport(#[from] TransportError),
  /// The browser refused the command.
  #[error("protocol error: {0}")]
  Protocol(String),
  #[error("connection closed before reply for {method:?}")]
  Closed { method: String },
  #[error("the page crashed before reply for {method:?}")]
  Crashed { method: String },
  #[error("timed out after {ms}ms waiting for reply to {method:?}")]
  Timeout { method: String, ms: u64 },
  #[error("json: {0}")]
  Json(#[from] serde_json::Error),
}

impl From<ConnectionError> for FerriError {
  fn from(error: ConnectionError) -> Self {
    match error {
      ConnectionError::Timeout { method, ms } => FerriError::timeout(format!("waiting for {method} reply"), ms),
      closed @ (ConnectionError::Closed { .. } | ConnectionError::Transport(TransportError::Closed)) => {
        FerriError::closed(closed.to_string())
      },
      other => FerriError::backend(other.to_string()),
    }
  }
}

/// Told of each event of a route as it is read, before anything later is
/// answered or told: what it keeps is up to date by the time a later
/// answer arrives, which a task that reads [`Exchange::events`] cannot
/// promise. It must not block, nor use the exchange.
pub type Observer<E> = Arc<dyn Fn(&E) + Send + Sync>;

enum Outcome<A> {
  Answered(A),
  Refused(String),
  Crashed,
  Closed,
}

/// The events of a route are kept until somebody listens: the first ones
/// of a page come right behind the event that announces it.
enum Listeners<E> {
  Waiting(Vec<E>),
  Live(Vec<mpsc::UnboundedSender<E>>),
}

struct Route<E> {
  listeners: Listeners<E>,
  observers: Vec<Observer<E>>,
  crashed: bool,
}

impl<E> Default for Route<E> {
  fn default() -> Self {
    Self {
      listeners: Listeners::Waiting(Vec::new()),
      observers: Vec::new(),
      crashed: false,
    }
  }
}

struct State<K, E, A> {
  closed: bool,
  pending: FxHashMap<i64, (K, oneshot::Sender<Outcome<A>>)>,
  routes: FxHashMap<K, Route<E>>,
}

pub struct Exchange<K, E, A> {
  writer: WriterHandle,
  next_id: AtomicI64,
  state: Mutex<State<K, E, A>>,
  tasks: TransportTasks,
}

/// A command that was sent. Dropping it gives up on the answer.
pub struct Waiting<K: Clone + Eq + Hash, E: Clone, A> {
  exchange: Weak<Exchange<K, E, A>>,
  id: i64,
  budget: OperationBudget,
  answer: oneshot::Receiver<Outcome<A>>,
}

impl<K, E, A> Exchange<K, E, A>
where
  K: Clone + Eq + Hash + Send + 'static,
  E: Clone + Send + 'static,
  A: Send + 'static,
{
  /// Read `transport`, lending each message to `receive`. What is not JSON
  /// ends the pipe; what is not a message is passed over.
  #[must_use]
  pub fn spawn(
    transport: Transport,
    receive: impl Fn(&Self, &[u8]) -> Result<(), serde_json::Error> + Send + Sync + 'static,
  ) -> Arc<Self> {
    let Transport { read, write } = transport;
    let (shutdown, stopping) = watch::channel(false);
    let (writer, queued) = WriterHandle::new(stopping.clone());
    let until_stopped = |work: BoxFuture<'static, ()>| {
      let (mut stopping, ended) = (stopping.clone(), shutdown.clone());
      tokio::spawn(async move {
        tokio::select! {
          biased;
          _ = stopping.wait_for(|stopping| *stopping) => {},
          () = work => {},
        }
        ended.send_replace(true);
      })
    };
    let (ready, exchange) = oneshot::channel::<Weak<Self>>();
    let tasks = vec![
      until_stopped(Box::pin(write_frames(write, queued))),
      until_stopped(Box::pin(async move {
        let Ok(exchange) = exchange.await else { return };
        read_frames(read, |frame| {
          let Some(exchange) = exchange.upgrade() else {
            return ControlFlow::Break(());
          };
          exchange.receive(frame, &receive)
        })
        .await;
        if let Some(exchange) = exchange.upgrade() {
          exchange.fail_all();
        }
      })),
    ];
    let exchange = Arc::new(Self::new(writer, TransportTasks::new(shutdown, tasks)));
    let _ = ready.send(Arc::downgrade(&exchange));
    exchange
  }

  fn receive(&self, frame: &[u8], receive: &impl Fn(&Self, &[u8]) -> Result<(), serde_json::Error>) -> ControlFlow<()> {
    tracing::debug!(target: "ferridriver::pipe", "recv: {}", String::from_utf8_lossy(frame));
    match receive(self, frame) {
      Ok(()) => ControlFlow::Continue(()),
      Err(error) if error.is_data() => {
        tracing::warn!(target: "ferridriver::pipe", "a message was not understood: {error}");
        ControlFlow::Continue(())
      },
      Err(error) => {
        tracing::error!(target: "ferridriver::pipe", "the browser sent what is not JSON: {error}");
        ControlFlow::Break(())
      },
    }
  }
}

impl<K: Clone + Eq + Hash, E: Clone, A> Exchange<K, E, A> {
  fn new(writer: WriterHandle, tasks: TransportTasks) -> Self {
    Self {
      writer,
      next_id: AtomicI64::new(1),
      state: Mutex::new(State {
        closed: false,
        pending: FxHashMap::default(),
        routes: FxHashMap::default(),
      }),
      tasks,
    }
  }

  fn state(&self) -> MutexGuard<'_, State<K, E, A>> {
    self.state.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// Send a command. `message` writes it out under the id it is given.
  ///
  /// # Errors
  /// When the pipe has ended, the operation is out of time, or the message
  /// cannot be written as JSON.
  pub fn send<M: Serialize>(
    self: &Arc<Self>,
    route: &K,
    method: &str,
    message: impl FnOnce(i64) -> Result<M, ConnectionError>,
  ) -> Result<Waiting<K, E, A>, ConnectionError> {
    let (waiting, message) = self.hold(route, method, message)?;
    self.writer.send(&message?, || {
      if self.state().closed {
        return Err(closed(method));
      }
      waiting
        .budget
        .remaining_ms()
        .map(|_| ())
        .map_err(|expired| timeout(method, expired.timeout_ms))
    })?;
    Ok(waiting)
  }

  /// Wait for the answer to a command that goes out inside another.
  ///
  /// # Errors
  /// When the pipe has ended.
  pub fn hold<M>(
    self: &Arc<Self>,
    route: &K,
    method: &str,
    message: impl FnOnce(i64) -> M,
  ) -> Result<(Waiting<K, E, A>, M), ConnectionError> {
    let budget =
      OperationBudget::current(REPLY_TIMEOUT_MS).map_err(|error| ConnectionError::Protocol(error.to_string()))?;
    let id = self.next_id.fetch_add(1, Ordering::Relaxed);
    let (sender, answer) = oneshot::channel();
    let waiting = Waiting {
      exchange: Arc::downgrade(self),
      id,
      budget,
      answer,
    };
    let mut state = self.state();
    if state.closed {
      drop(state);
      return Err(closed(method));
    }
    state.pending.insert(id, (route.clone(), sender));
    drop(state);
    let message = message(id);
    Ok((waiting, message))
  }

  /// Send a message that is never answered.
  ///
  /// # Errors
  /// When the pipe has ended.
  pub fn tell(&self, message: &impl Serialize) -> Result<(), ConnectionError> {
    self.writer.send(message, || {
      if self.state().closed {
        return Err(TransportError::Closed.into());
      }
      Ok(())
    })
  }

  /// The answer to command `id`, or why the browser refused it.
  pub fn answer(&self, id: i64, answer: Result<A, String>) {
    let pending = self.state().pending.remove(&id);
    if let Some((_, sender)) = pending {
      let _ = sender.send(match answer {
        Ok(value) => Outcome::Answered(value),
        Err(message) => Outcome::Refused(message),
      });
    }
  }

  /// An event of `route`.
  pub fn deliver(&self, route: &K, event: E) {
    let observers = {
      let mut state = self.state();
      if state.closed {
        return;
      }
      match state.routes.get(route) {
        Some(route) => route.observers.clone(),
        None => state.routes.entry(route.clone()).or_default().observers.clone(),
      }
    };
    // Outside the lock: an observer may set up the route of a page this
    // event announces.
    for observer in &observers {
      observer(&event);
    }
    let mut state = self.state();
    let Some(route) = state.routes.get_mut(route) else {
      return;
    };
    match &mut route.listeners {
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

  /// Every event of `route` from now on and, for the first to listen,
  /// those that came already.
  #[must_use]
  pub fn events(&self, route: &K) -> mpsc::UnboundedReceiver<E> {
    let (sender, receiver) = mpsc::unbounded_channel();
    let mut state = self.state();
    if state.closed {
      return receiver;
    }
    let route = match state.routes.entry(route.clone()) {
      Entry::Occupied(entry) => entry.into_mut(),
      Entry::Vacant(entry) => entry.insert(Route::default()),
    };
    match &mut route.listeners {
      Listeners::Live(listeners) => listeners.push(sender),
      Listeners::Waiting(events) => {
        for event in std::mem::take(events) {
          let _ = sender.send(event);
        }
        route.listeners = Listeners::Live(vec![sender]);
      },
    }
    receiver
  }

  /// Have `observer` told of the events of `route`, those kept for the
  /// first listener included.
  pub fn observe(&self, route: &K, observer: Observer<E>) {
    let mut state = self.state();
    if state.closed {
      return;
    }
    let route = state.routes.entry(route.clone()).or_default();
    if let Listeners::Waiting(events) = &route.listeners {
      for event in events {
        observer(event);
      }
    }
    route.observers.push(observer);
  }

  /// The page of `route` is gone: nothing more is told of it, and what
  /// waits for an answer from it gets none.
  pub fn end(&self, route: &K) {
    let failed = {
      let mut state = self.state();
      state.routes.remove(route);
      state.take(route)
    };
    for sender in failed {
      let _ = sender.send(Outcome::Closed);
    }
  }

  /// The page of `route` crashed. It answers nothing any more, but is
  /// there until it is closed.
  pub fn crash(&self, route: &K) {
    let failed = {
      let mut state = self.state();
      state.routes.entry(route.clone()).or_default().crashed = true;
      state.take(route)
    };
    for sender in failed {
      let _ = sender.send(Outcome::Crashed);
    }
  }

  #[must_use]
  pub fn is_crashed(&self, route: &K) -> bool {
    self.state().routes.get(route).is_some_and(|route| route.crashed)
  }

  /// Resolves once the pipe has ended.
  pub fn closed(&self) -> BoxFuture<'static, ()> {
    self.tasks.closed()
  }

  /// Fail what waits for an answer.
  pub fn fail_all(&self) {
    let pending = {
      let mut state = self.state();
      state.closed = true;
      state.routes.clear();
      std::mem::take(&mut state.pending)
    };
    for (_, sender) in pending.into_values() {
      let _ = sender.send(Outcome::Closed);
    }
  }

  /// Fail what waits for an answer, and stop the tasks of the pipe.
  pub fn start_close(&self) {
    self.fail_all();
    self.tasks.start_close();
  }

  /// # Errors
  /// When a task of the pipe failed other than by being stopped.
  pub async fn close(&self) -> FerriResult<()> {
    self.start_close();
    self.tasks.close().await
  }
}

impl<K: Eq + Hash, E, A> State<K, E, A> {
  fn take(&mut self, route: &K) -> Vec<oneshot::Sender<Outcome<A>>> {
    self
      .pending
      .extract_if(|_, (of, _)| of == route)
      .map(|(_, (_, sender))| sender)
      .collect()
  }
}

impl<K: Clone + Eq + Hash, E: Clone, A> Waiting<K, E, A> {
  /// # Errors
  /// Naming `method`, when the browser refused the command, or did not answer before the
  /// page or the pipe went away or the operation was out of time.
  pub async fn answer(&mut self, method: &str) -> Result<A, ConnectionError> {
    let budget = self.budget;
    match budget.wait(&mut self.answer).await {
      Ok(Ok(Outcome::Answered(answer))) => Ok(answer),
      Ok(Ok(Outcome::Refused(message))) => Err(ConnectionError::Protocol(message)),
      Ok(Ok(Outcome::Crashed)) => Err(ConnectionError::Crashed { method: method.into() }),
      Ok(Ok(Outcome::Closed) | Err(_)) => Err(closed(method)),
      Err(expired) => Err(timeout(method, expired.timeout_ms)),
    }
  }
}

fn closed(method: &str) -> ConnectionError {
  ConnectionError::Closed { method: method.into() }
}

fn timeout(method: &str, ms: u64) -> ConnectionError {
  ConnectionError::Timeout {
    method: method.into(),
    ms,
  }
}

impl<K: Clone + Eq + Hash, E: Clone, A> Drop for Waiting<K, E, A> {
  fn drop(&mut self) {
    if let Some(exchange) = self.exchange.upgrade() {
      exchange.state().pending.remove(&self.id);
    }
  }
}

#[cfg(test)]
impl<K: Clone + Eq + Hash, E: Clone, A> Exchange<K, E, A> {
  /// An exchange whose messages a test reads.
  pub(crate) fn test() -> (Arc<Self>, mpsc::UnboundedReceiver<Vec<u8>>) {
    let (shutdown, stopping) = watch::channel(false);
    let (writer, queued) = WriterHandle::new(stopping);
    let tasks = TransportTasks::new(shutdown, Vec::new());
    (Arc::new(Self::new(writer, tasks)), queued)
  }

  pub(crate) fn is_idle(&self) -> bool {
    self.state().pending.is_empty()
  }
}

#[cfg(test)]
mod tests {
  use serde_json::{Value, json};

  use super::*;

  type Test = Exchange<&'static str, i32, Value>;

  fn send(exchange: &Arc<Test>, route: &'static str) -> Waiting<&'static str, i32, Value> {
    exchange.send(&route, "M", |id| Ok(json!({ "id": id }))).expect("sent")
  }

  #[tokio::test]
  async fn answers_find_their_command_whatever_their_order() {
    let (exchange, _queued) = Test::test();
    let (mut first, mut second) = (send(&exchange, "a"), send(&exchange, "b"));
    exchange.answer(second.id, Err("no".into()));
    exchange.answer(first.id, Ok(json!(1)));
    assert_eq!(first.answer("M").await.expect("answer"), json!(1));
    assert!(matches!(second.answer("M").await, Err(ConnectionError::Protocol(message)) if message == "no"));
    drop(send(&exchange, "a"));
    assert!(exchange.is_idle());
  }

  #[tokio::test]
  async fn a_route_that_ends_fails_only_its_own() {
    let (exchange, _queued) = Test::test();
    let (mut gone, mut crashed, mut there) = (send(&exchange, "a"), send(&exchange, "b"), send(&exchange, "c"));
    exchange.end(&"a");
    exchange.crash(&"b");
    exchange.answer(there.id, Ok(json!(null)));
    assert!(matches!(gone.answer("M").await, Err(ConnectionError::Closed { .. })));
    assert!(matches!(
      crashed.answer("M").await,
      Err(ConnectionError::Crashed { .. })
    ));
    assert!(there.answer("M").await.is_ok());
    assert!(exchange.is_crashed(&"b") && !exchange.is_crashed(&"a"));
  }

  #[tokio::test]
  async fn the_first_events_of_a_route_are_kept() {
    let (exchange, _queued) = Test::test();
    exchange.deliver(&"a", 1);
    let observed = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&observed);
    exchange.observe(&"a", Arc::new(move |event| seen.lock().expect("lock").push(*event)));
    let mut first = exchange.events(&"a");
    exchange.deliver(&"a", 2);
    let mut second = exchange.events(&"a");
    exchange.deliver(&"a", 3);
    exchange.deliver(&"b", 4);
    let read =
      |events: &mut mpsc::UnboundedReceiver<i32>| std::iter::from_fn(|| events.try_recv().ok()).collect::<Vec<_>>();
    assert_eq!(read(&mut first), [1, 2, 3]);
    assert_eq!(read(&mut second), [3]);
    assert_eq!(*observed.lock().expect("lock"), [1, 2, 3]);
  }

  #[tokio::test(start_paused = true)]
  async fn a_command_gives_up_with_the_operation_it_is_part_of() {
    let (exchange, _queued) = Test::test();
    let budget = OperationBudget::new(50).expect("budget");
    let answer = budget.scope(async { send(&exchange, "a").answer("M").await }).await;
    assert!(matches!(answer, Err(ConnectionError::Timeout { ms: 50, .. })));
    assert!(exchange.is_idle());
  }

  #[tokio::test]
  async fn a_closed_exchange_takes_no_command() {
    let (exchange, _queued) = Test::test();
    let mut events = exchange.events(&"a");
    let mut waiting = send(&exchange, "a");
    exchange.close().await.expect("close");
    assert!(matches!(waiting.answer("M").await, Err(ConnectionError::Closed { .. })));
    assert!(events.recv().await.is_none());
    assert!(exchange.events(&"a").recv().await.is_none());
    let refused = exchange.send(&"a", "M", |id| Ok(json!({ "id": id })));
    assert!(matches!(refused, Err(ConnectionError::Closed { .. })));
  }

  #[tokio::test]
  async fn what_is_not_json_ends_the_pipe() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let (read, mut input) = tokio::io::duplex(128);
    let (write, mut output) = tokio::io::duplex(128);
    let exchange = Exchange::<&str, i32, Value>::spawn(Transport::new(read, write), |exchange, frame| {
      exchange.deliver(&"a", serde_json::from_slice(frame)?);
      Ok(())
    });
    let mut events = exchange.events(&"a");
    input.write_all(b"\"no number\"\x007\0not json\0").await.expect("write");
    assert_eq!(events.recv().await, Some(7));
    assert!(events.recv().await.is_none());
    assert_eq!(output.read(&mut [0]).await.expect("read"), 0, "our end is closed too");
    assert!(matches!(
      exchange.send(&"a", "M", Ok),
      Err(ConnectionError::Closed { .. })
    ));
    exchange.close().await.expect("close");
  }
}
