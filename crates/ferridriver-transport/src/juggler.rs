//! Juggler, the protocol of Playwright's Firefox build, over the pipe
//! `-juggler-pipe` opens.
//!
//! A message names its session in `sessionId`; the browser's own has
//! none. After
//! `packages/playwright-core/src/server/firefox/ffConnection.ts`.

use std::sync::Arc;

use ferridriver_driver::json_scan::scan_envelope;
use ferridriver_error::Result as FerriResult;
use ferridriver_juggler_proto::{Command, Event, JugglerEvent, browser, page};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::pipe::{ConnectionError, Exchange, Observer, Transport, Waiting};

/// The browser never answers `Browser.close`, so its id is one no other
/// message has.
const CLOSE_ID: i64 = -9999;

/// The session of a page, or that of the browser, which has no name.
type Route = Arc<str>;

#[derive(Serialize)]
struct Outgoing<'a, C> {
  id: i64,
  method: &'static str,
  params: &'a C,
  #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
  session_id: Option<&'a str>,
}

/// Messages are taken apart by the scanner, and what is in them is read
/// once, straight into its type: an event by the reader, which knows it by
/// its name, an answer by the caller, who knows what was asked.
type Pages = Exchange<Route, JugglerEvent, Box<[u8]>>;

#[derive(Deserialize)]
struct Refusal {
  #[serde(default)]
  message: String,
}

pub struct Connection {
  exchange: Arc<Pages>,
}

impl Connection {
  /// Start reading `transport`.
  #[must_use]
  pub fn spawn(transport: Transport) -> Arc<Self> {
    Arc::new(Self {
      exchange: Exchange::spawn(transport, receive),
    })
  }

  /// Resolves once the pipe has ended.
  pub fn closed(&self) -> futures::future::BoxFuture<'static, ()> {
    self.exchange.closed()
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
      route: id.into(),
    }
  }

  /// Ask the browser to quit. It ends the pipe instead of answering.
  ///
  /// # Errors
  /// When the pipe has already ended.
  pub fn request_close(&self) -> Result<(), ConnectionError> {
    self.exchange.tell(&Outgoing {
      id: CLOSE_ID,
      method: browser::Close::METHOD,
      params: &browser::Close {},
      session_id: None,
    })
  }

  /// Fail what waits for an answer and stop the tasks of the pipe.
  pub fn start_close(&self) {
    self.exchange.start_close();
  }

  /// # Errors
  /// When a task of the pipe failed other than by being stopped.
  pub async fn close(&self) -> FerriResult<()> {
    self.exchange.close().await
  }
}

fn receive(exchange: &Pages, frame: &[u8]) -> Result<(), serde_json::Error> {
  receive_from(exchange, None, frame)
}

/// The route of a worker: it has no session of its own, and speaks through
/// that of its page.
fn worker_route(page: &str, worker: &str) -> Route {
  format!("{page}/{worker}").into()
}

fn receive_from(exchange: &Pages, worker: Option<&Route>, frame: &[u8]) -> Result<(), serde_json::Error> {
  let message = scan_envelope(frame);
  if let (Ok(id @ 1..), true) = (i64::try_from(message.id), message.method.is_empty()) {
    let answer = if message.error.is_empty() {
      Ok(message.result.into())
    } else {
      Err(serde_json::from_slice::<Refusal>(message.error)?.message)
    };
    exchange.answer(id, answer);
    return Ok(());
  }
  let method = String::from_utf8_lossy(message.method);
  if method.is_empty() {
    // An answer nobody waits for, unless it is not JSON at all.
    return serde_json::from_slice::<IgnoredAny>(frame).map(|_| ());
  }
  let event = match JugglerEvent::parse(&method, message.params) {
    Ok(Some(event)) => event,
    Ok(None) => {
      tracing::debug!(target: "ferridriver::juggler", "an event we do not know: {method}");
      return Ok(());
    },
    Err(error) => {
      tracing::warn!(target: "ferridriver::juggler", "{method} was not understood: {error}");
      return Ok(());
    },
  };
  let route: Route = match worker {
    Some(worker) => Arc::clone(worker),
    None => String::from_utf8_lossy(message.session_id).into(),
  };
  let ended: Option<Route> = match &event {
    JugglerEvent::BrowserDetachedFromTarget(gone) => Some(gone.session_id.as_str().into()),
    JugglerEvent::PageWorkerDestroyed(gone) => Some(worker_route(&route, &gone.worker_id)),
    JugglerEvent::PageDispatchMessageFromWorker(said) => {
      let worker = worker_route(&route, &said.worker_id);
      return receive_from(exchange, Some(&worker), said.message.as_bytes());
    },
    _ => None,
  };
  let crashed = matches!(event, JugglerEvent::PageCrashed);
  exchange.deliver(&route, event);
  if crashed {
    exchange.crash(&route);
  }
  if let Some(route) = ended {
    exchange.end(&route);
  }
  Ok(())
}

/// One session: the browser's, or a page's.
#[derive(Clone)]
pub struct Session {
  connection: Arc<Connection>,
  route: Route,
}

impl Session {
  #[must_use]
  pub fn connection(&self) -> &Arc<Connection> {
    &self.connection
  }

  /// See [`Exchange::events`].
  #[must_use]
  pub fn events(&self) -> mpsc::UnboundedReceiver<JugglerEvent> {
    self.connection.exchange.events(&self.route)
  }

  /// See [`Observer`].
  pub fn observe(&self, observer: Observer<JugglerEvent>) {
    self.connection.exchange.observe(&self.route, observer);
  }

  /// Send a command and wait for its answer. It is on its way when this
  /// returns, so commands arrive in the order they are sent in, however
  /// their answers are awaited.
  ///
  /// # Errors
  /// When the browser refuses the command, or does not answer before the
  /// page crashes or closes or the operation runs out of time.
  pub fn send<C: Command>(
    &self,
    command: &C,
  ) -> impl Future<Output = Result<C::Response, ConnectionError>> + Send + use<C> {
    let sent = self.start(command);
    async move { decode(&sent?.answer(C::METHOD).await?) }
  }

  fn start<C: Command>(&self, command: &C) -> Result<Waiting<Route, JugglerEvent, Box<[u8]>>, ConnectionError> {
    let exchange = &self.connection.exchange;
    // A page that crashed can still be closed.
    if C::METHOD != page::Close::METHOD && exchange.is_crashed(&self.route) {
      return Err(ConnectionError::Crashed {
        method: C::METHOD.into(),
      });
    }
    exchange.send(&self.route, C::METHOD, |id| {
      Ok(Outgoing {
        id,
        method: C::METHOD,
        params: command,
        session_id: Some(&*self.route).filter(|route| !route.is_empty()),
      })
    })
  }
}

/// A worker of a page. What is said to it travels inside a command of the
/// page.
#[derive(Clone)]
pub struct WorkerSession {
  page: Session,
  frame: Arc<str>,
  worker: Arc<str>,
  route: Route,
}

impl WorkerSession {
  #[must_use]
  pub fn new(page: &Session, frame: &str, worker: &str) -> Self {
    Self {
      page: page.clone(),
      frame: frame.into(),
      worker: worker.into(),
      route: worker_route(&page.route, worker),
    }
  }

  /// See [`Exchange::events`].
  #[must_use]
  pub fn events(&self) -> mpsc::UnboundedReceiver<JugglerEvent> {
    self.page.connection.exchange.events(&self.route)
  }

  /// # Errors
  /// When the worker refuses the command, or it or its page goes away
  /// before the answer.
  pub async fn send<C: Command>(&self, command: &C) -> Result<C::Response, ConnectionError> {
    let exchange = &self.page.connection.exchange;
    let (mut waiting, message) = exchange.hold(&self.route, C::METHOD, |id| {
      serde_json::to_string(&Outgoing {
        id,
        method: C::METHOD,
        params: command,
        session_id: None,
      })
    })?;
    self
      .page
      .send(&page::SendMessageToWorker {
        frame_id: &self.frame,
        worker_id: &self.worker,
        message: &message?,
      })
      .await?;
    let answer = waiting.answer(C::METHOD).await?;
    decode(&answer)
  }
}

/// A command with nothing to say is answered with nothing at all.
fn decode<T: serde::de::DeserializeOwned>(answer: &[u8]) -> Result<T, ConnectionError> {
  Ok(serde_json::from_slice(if answer.is_empty() {
    b"null"
  } else {
    answer
  })?)
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::{Value, json};

  fn connection() -> (Arc<Connection>, mpsc::UnboundedReceiver<Vec<u8>>) {
    let (exchange, queued) = Exchange::test();
    (Arc::new(Connection { exchange }), queued)
  }

  fn hear(queued: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> Value {
    let mut frame = queued.try_recv().expect("sent");
    assert_eq!(frame.pop(), Some(0));
    serde_json::from_slice(&frame).expect("json")
  }

  fn say(connection: &Connection, message: &Value) {
    receive(&connection.exchange, message.to_string().as_bytes()).expect("message");
  }

  #[tokio::test]
  async fn a_command_gets_the_answer_of_its_type() {
    let (connection, mut queued) = connection();
    let info = connection.root().send(&browser::GetInfo {});
    let sent = hear(&mut queued);
    assert_eq!(
      sent,
      json!({ "id": sent["id"], "method": "Browser.getInfo", "params": {} })
    );
    say(
      &connection,
      &json!({ "id": sent["id"], "result": { "version": "Firefox/1", "userAgent": "UA" } }),
    );
    assert_eq!(info.await.expect("info").version, "Firefox/1");
  }

  #[tokio::test]
  async fn a_page_that_crashed_can_only_be_closed() {
    let (connection, mut queued) = connection();
    let page = connection.session("s");
    let reload = page.send(&page::Reload {});
    assert_eq!(hear(&mut queued)["sessionId"], "s");
    say(
      &connection,
      &json!({ "method": "Page.crashed", "params": {}, "sessionId": "s" }),
    );
    assert!(matches!(reload.await, Err(ConnectionError::Crashed { .. })));
    assert!(matches!(
      page.send(&page::Reload {}).await,
      Err(ConnectionError::Crashed { .. })
    ));
    let close = page.send(&page::Close {
      run_before_unload: None,
    });
    assert_eq!(hear(&mut queued)["method"], "Page.close");
    let gone = json!({ "method": "Browser.detachedFromTarget", "params": { "sessionId": "s", "targetId": "t" } });
    say(&connection, &gone);
    assert!(matches!(close.await, Err(ConnectionError::Closed { .. })));
  }

  #[tokio::test]
  async fn a_worker_answers_through_its_page() {
    let (connection, mut queued) = connection();
    let page = connection.session("s");
    let worker = WorkerSession::new(&page, "f", "w");
    let mut events = worker.events();
    let info = tokio::spawn({
      let worker = worker.clone();
      async move { worker.send(&browser::GetInfo {}).await }
    });
    tokio::task::yield_now().await;
    let sent = hear(&mut queued);
    assert_eq!(
      (&sent["method"], &sent["params"]["workerId"]),
      (&json!("Page.sendMessageToWorker"), &json!("w"))
    );
    let inner: Value = serde_json::from_str(sent["params"]["message"].as_str().expect("text")).expect("json");
    say(&connection, &json!({ "id": sent["id"], "result": {} }));
    let from_worker = |message: Value| {
      let params = json!({ "workerId": "w", "message": message.to_string() });
      say(
        &connection,
        &json!({ "method": "Page.dispatchMessageFromWorker", "params": params, "sessionId": "s" }),
      );
    };
    from_worker(json!({ "method": "Page.ready", "params": {} }));
    from_worker(json!({ "id": inner["id"], "result": { "version": "1", "userAgent": "UA" } }));
    assert!(matches!(events.recv().await, Some(JugglerEvent::PageReady)));
    assert_eq!(info.await.expect("join").expect("info").version, "1");
  }
}
