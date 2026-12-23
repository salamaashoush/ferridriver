//! JSON-RPC routing for Playwright's `WebKit` Inspector protocol.
//!
//! The protocol nests three logical levels, but they are NOT three
//! types — they are three ways of *wrapping an outbound message* and
//! one *routing key* for inbound events:
//!
//! - **Browser** — root. `Playwright.*`. Envelope: `{id, method, params}`.
//! - **Page proxy** — keyed by `pageProxyId`. `Target.*`, `Dialog.*`,
//!   `Emulation.*`. Envelope gains a `pageProxyId` field.
//! - **Target** — the inner page session. `Page.*`, `Runtime.*`,
//!   `DOM.*`, `Network.*`, `Input.*`, `Console.*`. The message is
//!   JSON-encoded and shipped as the `message` field of a
//!   `Target.sendMessageToTarget` call on the parent page proxy;
//!   replies arrive wrapped in `Target.dispatchMessageFromTarget`.
//!
//! Per `wkConnection.ts`, message ids come from a single connection-wide
//! counter, so a response routes back purely by `id` — no per-level id
//! space. Only *events* need routing, by `RouteKey`.

use super::protocol::Envelope;
use crate::pipe::{ConnectionError, Exchange, Observer, Transport, Waiting};
use ferridriver_error::Result as FerriResult;
use ferridriver_webkit_proto::playwright::Close;
use ferridriver_webkit_proto::target::SendMessageToTarget;
use ferridriver_webkit_proto::{Command, WebKitEvent};
use serde::Serialize;
use serde_json::Value;
use serde_json::value::RawValue;
use std::sync::Arc;
use tokio::sync::mpsc;

/// Sentinel id `Playwright.close` is sent with — the child never
/// answers it, so inbound frames carrying it are dropped.
const BROWSER_CLOSE_ID: i64 = -9999;

const WRAPPER: &str = SendMessageToTarget::METHOD;

/// See [`Observer`].
pub type RouteObserver = Observer<Envelope>;

/// Routing key for inbound events. Responses do not need this — they
/// route by global id — but a pending callback is tagged with it so
/// closing a route can reject the calls still waiting on it.
#[derive(Clone, PartialEq, Eq, Hash)]
enum RouteKey {
  Browser,
  PageProxy(String),
  Target(String),
}

/// The answer of a command, as the text it came in.
type Answer = Option<Box<RawValue>>;

type Sent = Waiting<RouteKey, Envelope, Answer>;

pub struct Connection {
  exchange: Arc<Exchange<RouteKey, Envelope, Answer>>,
}

impl Connection {
  /// Read `transport` and return a shared connection handle.
  #[must_use]
  pub fn spawn(transport: Transport) -> Arc<Self> {
    Arc::new(Self {
      exchange: Exchange::spawn(transport, |exchange, frame| {
        dispatch(exchange, serde_json::from_slice(frame)?);
        Ok(())
      }),
    })
  }

  /// Resolves once the inspector pipe has ended.
  pub fn closed(&self) -> futures::future::BoxFuture<'static, ()> {
    self.exchange.closed()
  }

  /// Begin closing the inspector pipe and fail all pending callbacks.
  pub fn start_close(&self) {
    self.exchange.start_close();
  }

  /// Send the fire-and-forget `Playwright.close` request and fail all pending callbacks.
  ///
  /// # Errors
  /// Returns an error if the outbound inspector pipe is already closed.
  pub fn request_browser_close(&self) -> Result<(), ConnectionError> {
    let result = self.exchange.tell(&Message {
      id: BROWSER_CLOSE_ID,
      method: Close::METHOD,
      params: Close {},
      page_proxy_id: None,
    });
    self.exchange.fail_all();
    result
  }

  /// # Errors
  ///
  /// Returns an error when one of the inspector pipe's I/O tasks ends with a failure other than
  /// cancellation during cleanup.
  pub async fn close(&self) -> FerriResult<()> {
    self.exchange.close().await
  }

  /// Handle on the root browser session.
  #[must_use]
  pub fn browser_session(self: &Arc<Self>) -> Session {
    Session {
      conn: Arc::clone(self),
      kind: SessionKind::Browser,
    }
  }

  /// Handle on the page-proxy session for `page_proxy_id`.
  #[must_use]
  pub fn page_proxy_session(self: &Arc<Self>, page_proxy_id: impl Into<String>) -> Session {
    Session {
      conn: Arc::clone(self),
      kind: SessionKind::PageProxy {
        page_proxy_id: page_proxy_id.into(),
      },
    }
  }

  /// Handle on the inner target session reached through `page_proxy_id`.
  #[must_use]
  pub fn target_session(self: &Arc<Self>, page_proxy_id: impl Into<String>, target_id: impl Into<String>) -> Session {
    Session {
      conn: Arc::clone(self),
      kind: SessionKind::Target {
        page_proxy_id: page_proxy_id.into(),
        target_id: target_id.into(),
      },
    }
  }

  /// Reject every pending call on a route and drop its event stream.
  /// Called when a page proxy or target goes away.
  pub fn close_route(&self, page_proxy_id: Option<&str>, target_id: Option<&str>) {
    let key = match (page_proxy_id, target_id) {
      (_, Some(t)) => RouteKey::Target(t.to_string()),
      (Some(p), None) => RouteKey::PageProxy(p.to_string()),
      (None, None) => RouteKey::Browser,
    };
    self.exchange.end(&key);
  }
}

/// Route one inbound envelope. A frame carrying an `id` is a response
/// (route by global id); a frame carrying a `method` is an event
/// (route by [`RouteKey`]). `Target.dispatchMessageFromTarget` is
/// transport plumbing — its inner message is unwrapped and re-routed.
fn dispatch(conn: &Exchange<RouteKey, Envelope, Answer>, env: Envelope) {
  if env.id == Some(BROWSER_CLOSE_ID) {
    return;
  }
  if let Some(id) = env.id {
    conn.answer(id, response_of(env));
    return;
  }
  let Some(method) = env.method.as_deref() else {
    return;
  };
  if method == "Target.dispatchMessageFromTarget" {
    if let Some(WebKitEvent::TargetDispatchMessageFromTarget(said)) = env.event()
      && let Ok(inner) = serde_json::from_str::<Envelope>(&said.message)
    {
      route_target_inner(conn, said.target_id, inner);
    }
    return;
  }
  match env.page_proxy_id.clone() {
    Some(proxy) => conn.deliver(&RouteKey::PageProxy(proxy), env),
    None => conn.deliver(&RouteKey::Browser, env),
  }
}

fn route_target_inner(conn: &Exchange<RouteKey, Envelope, Answer>, target_id: String, env: Envelope) {
  if let Some(id) = env.id {
    conn.answer(id, response_of(env));
  } else if env.method.is_some() {
    conn.deliver(&RouteKey::Target(target_id), env);
  }
}

/// Consumes the envelope so large result payloads (screenshot base64,
/// resource bodies) move into the caller's oneshot instead of being
/// deep-cloned.
fn response_of(env: Envelope) -> Result<Answer, String> {
  match env.error {
    Some(err) => Err(err.message),
    None => Ok(env.result),
  }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Message<'a, P> {
  id: i64,
  method: &'a str,
  params: P,
  #[serde(skip_serializing_if = "Option::is_none")]
  page_proxy_id: Option<&'a str>,
}

/// Which level of the protocol a [`Session`] speaks. Determines how
/// outbound messages are wrapped and which [`RouteKey`] events route to.
#[derive(Clone)]
enum SessionKind {
  Browser,
  PageProxy { page_proxy_id: String },
  Target { page_proxy_id: String, target_id: String },
}

/// A command ready to be sent, for a list of different ones.
pub struct Prepared {
  method: &'static str,
  params: Result<Box<RawValue>, serde_json::Error>,
}

impl Prepared {
  #[must_use]
  pub fn new<C: ferridriver_webkit_proto::Command>(command: &C) -> Self {
    Self {
      method: C::METHOD,
      params: serde_json::value::to_raw_value(command),
    }
  }

  #[must_use]
  pub fn method(&self) -> &'static str {
    self.method
  }
}

/// A protocol session — one handle, three flavours. Cloning is cheap
/// (an `Arc` bump plus a couple of `String`s) and every clone shares
/// the connection's id space and callback table.
#[derive(Clone)]
pub struct Session {
  conn: Arc<Connection>,
  kind: SessionKind,
}

impl Session {
  /// The underlying [`Connection`] handle.
  #[must_use]
  pub fn connection_handle(&self) -> Arc<Connection> {
    Arc::clone(&self.conn)
  }

  /// `pageProxyId` for page-proxy and target sessions; `None` for the
  /// root browser session.
  #[must_use]
  pub fn page_proxy_id(&self) -> Option<&str> {
    match &self.kind {
      SessionKind::Browser => None,
      SessionKind::PageProxy { page_proxy_id } | SessionKind::Target { page_proxy_id, .. } => Some(page_proxy_id),
    }
  }

  /// `targetId` for target sessions; `None` otherwise.
  #[must_use]
  pub fn target_id(&self) -> Option<&str> {
    match &self.kind {
      SessionKind::Target { target_id, .. } => Some(target_id),
      _ => None,
    }
  }

  /// Send a strongly typed `WebKit` Inspector command and decode its reply into `C::Response`.
  ///
  /// # Errors
  ///
  /// Those of [`Self::send_raw`], and `ConnectionError::Json` when the answer
  /// is not a `C::Response`.
  pub async fn send<C: ferridriver_webkit_proto::Command>(&self, cmd: &C) -> Result<C::Response, ConnectionError> {
    let answer = self.exchange(C::METHOD, serde_json::value::to_raw_value(cmd)?).await?;
    Ok(serde_json::from_str(answer.as_deref().map_or("{}", RawValue::get))?)
  }

  /// Send a command made ahead of time, whatever its type.
  ///
  /// # Errors
  ///
  /// Those of [`Self::send_raw`].
  pub async fn send_prepared(&self, command: Prepared) -> Result<(), ConnectionError> {
    self.exchange(command.method, command.params?).await.map(|_| ())
  }

  /// Send `method`, whatever it is, and await its reply. For a caller with
  /// a command of its own; ours are typed.
  ///
  /// # Errors
  ///
  /// Returns `ConnectionError::Timeout` when the operation budget (30 seconds by default) runs out
  /// before the reply, `ConnectionError::Closed` when the connection closes first, and
  /// `ConnectionError::Protocol` when the browser answers with an error, including a rejected
  /// `Target.sendMessageToTarget` wrapper on a target session. `ConnectionError::Transport` or
  /// `ConnectionError::Json` come back when the message cannot be encoded or written.
  pub async fn send_raw(&self, method: &str, params: Value) -> Result<Value, ConnectionError> {
    let answer = self.exchange(method, serde_json::value::to_raw_value(&params)?).await?;
    Ok(serde_json::from_str(answer.as_deref().map_or("null", RawValue::get))?)
  }

  async fn exchange(&self, method: &str, params: Box<RawValue>) -> Result<Answer, ConnectionError> {
    let (mut command, wrapper) = self.start(method, &params)?;
    drop(params);
    if let Some(mut wrapper) = wrapper {
      wrapper.answer(WRAPPER).await?;
    }
    command.answer(method).await
  }

  /// Send a command, and answer it with the wrapper it went out in, if any.
  /// Not part of the future of [`Self::send_raw`], which every page holds many
  /// of.
  fn start(&self, method: &str, params: &RawValue) -> Result<(Sent, Option<Sent>), ConnectionError> {
    let exchange = &self.conn.exchange;
    let SessionKind::Target {
      page_proxy_id,
      target_id,
    } = &self.kind
    else {
      let command = exchange.send(&self.route_key(), method, |id| {
        Ok(Message {
          id,
          method,
          params,
          page_proxy_id: self.page_proxy_id(),
        })
      })?;
      return Ok((command, None));
    };
    // The command goes inside another, which has an id and an answer of its
    // own: a target that is gone refuses that one, and would never answer
    // the inner.
    let (command, inner) = exchange.hold(&self.route_key(), method, |id| {
      serde_json::to_string(&Message {
        id,
        method,
        params,
        page_proxy_id: None,
      })
    })?;
    let inner = inner?;
    let wrapper = exchange.send(&RouteKey::PageProxy(page_proxy_id.clone()), WRAPPER, |id| {
      Ok(Message {
        id,
        method: WRAPPER,
        params: SendMessageToTarget {
          target_id,
          message: &inner,
        },
        page_proxy_id: Some(page_proxy_id),
      })
    })?;
    Ok((command, Some(wrapper)))
  }

  /// Subscribe to this session's events.
  #[must_use]
  pub fn events(&self) -> mpsc::UnboundedReceiver<Envelope> {
    self.conn.exchange.events(&self.route_key())
  }

  /// Run `observer` on each of this session's events in wire order, from
  /// the reader, until the route closes. See [`RouteObserver`].
  pub fn observe(&self, observer: RouteObserver) {
    self.conn.exchange.observe(&self.route_key(), observer);
  }

  fn route_key(&self) -> RouteKey {
    match &self.kind {
      SessionKind::Browser => RouteKey::Browser,
      SessionKind::PageProxy { page_proxy_id } => RouteKey::PageProxy(page_proxy_id.clone()),
      SessionKind::Target { target_id, .. } => RouteKey::Target(target_id.clone()),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn raw(value: &Value) -> Box<RawValue> {
    serde_json::value::to_raw_value(value).unwrap()
  }
  use ferridriver_driver::operation_budget::OperationBudget;

  fn connection() -> (Arc<Connection>, mpsc::UnboundedReceiver<Vec<u8>>) {
    let (exchange, queued) = Exchange::test();
    (Arc::new(Connection { exchange }), queued)
  }

  async fn ids(queued: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> (i64, i64) {
    let mut frame = queued.recv().await.unwrap();
    assert_eq!(frame.pop(), Some(0));
    let envelope: Value = serde_json::from_slice(&frame).unwrap();
    let inner: Value = serde_json::from_str(envelope["params"]["message"].as_str().unwrap()).unwrap();
    (envelope["id"].as_i64().unwrap(), inner["id"].as_i64().unwrap())
  }

  #[tokio::test(start_paused = true)]
  async fn operation_budgets_allow_long_and_unlimited_nested_replies() {
    for timeout in [0, 90_000] {
      let (connection, mut queued) = connection();
      let session = connection.target_session("page", "target");
      let mut command = Box::pin(
        OperationBudget::new(timeout)
          .unwrap()
          .scope(session.send_raw("Runtime.evaluate", json!({}))),
      );
      assert!(futures::poll!(&mut command).is_pending());
      let (wrapper, inner) = ids(&mut queued).await;
      tokio::time::advance(std::time::Duration::from_secs(31)).await;
      assert!(futures::poll!(&mut command).is_pending());
      connection.exchange.answer(wrapper, Ok(Some(raw(&json!({})))));
      assert!(futures::poll!(&mut command).is_pending());
      tokio::time::advance(std::time::Duration::from_secs(31)).await;
      assert!(futures::poll!(&mut command).is_pending());
      connection.exchange.answer(inner, Ok(Some(raw(&json!({"value":42})))));
      assert_eq!(command.await.unwrap()["value"], 42);
      assert!(connection.exchange.is_idle());
    }
  }

  #[tokio::test(start_paused = true)]
  async fn operation_budget_is_shared_and_cancelled_nested_callbacks_are_removed() {
    let (connection, mut queued) = connection();
    let session = connection.target_session("page", "target");
    let mut command = Box::pin(
      OperationBudget::new(1000)
        .unwrap()
        .scope(session.send_raw("Runtime.evaluate", json!({}))),
    );
    assert!(futures::poll!(&mut command).is_pending());
    let (wrapper, inner) = ids(&mut queued).await;
    tokio::time::advance(std::time::Duration::from_millis(700)).await;
    connection.exchange.answer(wrapper, Ok(Some(raw(&json!({})))));
    assert!(futures::poll!(&mut command).is_pending());
    tokio::time::advance(std::time::Duration::from_millis(300)).await;
    assert!(matches!(command.await, Err(ConnectionError::Timeout { ms: 1000, .. })));
    assert!(connection.exchange.is_idle());
    connection.exchange.answer(inner, Ok(Some(raw(&json!({})))));
    for complete_wrapper in [false, true] {
      let mut command = Box::pin(session.send_raw("Runtime.evaluate", json!({})));
      assert!(futures::poll!(&mut command).is_pending());
      let (wrapper, inner) = ids(&mut queued).await;
      if complete_wrapper {
        connection.exchange.answer(wrapper, Ok(Some(raw(&json!({})))));
        assert!(futures::poll!(&mut command).is_pending());
      }
      drop(command);
      assert!(connection.exchange.is_idle());
      connection.exchange.answer(wrapper, Ok(Some(raw(&json!({})))));
      connection.exchange.answer(inner, Ok(Some(raw(&json!({})))));
      assert!(connection.exchange.is_idle());
    }
  }
}
