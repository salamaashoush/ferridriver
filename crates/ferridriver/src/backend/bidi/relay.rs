//! One `WebDriver` `BiDi` session shared by every client of a served
//! browser.
//!
//! Firefox holds one `BiDi` session at a time, and the served browser's own
//! connection holds it, so a client cannot open another. Each client is
//! joined to that one instead: its `session.new` is answered with the
//! session's capabilities, its commands reach the browser under ids of the
//! shared connection and come back under its own, and an event reaches it
//! when one of its own subscriptions names the event. What a client ends is
//! its own: `session.end`, `browser.close` or hanging up removes its
//! subscriptions and what it added (user contexts, intercepts, data
//! collectors, preload scripts), and the browser and every other client
//! carry on. The browser's launch proxy wanting credentials is answered
//! here, for every client's pages: no client knows the password, and a
//! client answering the challenge without it would fail the request.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ferridriver_bidi_proto::BidiEvent;
use ferridriver_bidi_proto::browser::{self, CreateUserContext, RemoveUserContext};
use ferridriver_bidi_proto::browsing_context::{BaseInfo, GetTree};
use ferridriver_bidi_proto::network::{
  AddDataCollector, AddIntercept, AuthCredentials, ContinueWithAuth, ContinueWithAuthAction, RemoveDataCollector,
  RemoveIntercept,
};
use ferridriver_bidi_proto::script::{AddPreloadScript, RemovePreloadScript};
use ferridriver_bidi_proto::session::{End, New, Subscribe, SubscribeResult, Unsubscribe};
use ferridriver_types::protocol::{Command, EmptyResponse, Prepared};
use futures::{SinkExt as _, StreamExt as _};
use rustc_hash::FxHashMap;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::session::BidiSession;
use super::transport::{BidiMessage, BidiResult, EventBarrier};

/// Bounds the requests remembered as answered on a long-lived server.
const ANSWERED_REMEMBERED: usize = 10_000;

/// What one client subscribed to: the subscription the browser knows it
/// by, when the browser names one, and what it covers.
#[derive(Debug, Clone)]
struct Subscription {
  id: Option<String>,
  events: Vec<String>,
  /// Top-level contexts; an event of one of them or of a frame inside
  /// one is covered.
  contexts: Option<Vec<String>>,
  user_contexts: Option<Vec<String>>,
}

impl Subscription {
  fn names(&self, method: &str) -> bool {
    self.events.iter().any(|event| {
      event == method
        || method
          .strip_prefix(event.as_str())
          .is_some_and(|rest| rest.starts_with('.'))
    })
  }
}

/// Where an event is of: most name a context, those of a script its source.
#[derive(Default, Deserialize)]
struct Place {
  context: Option<String>,
  source: Option<Box<Place>>,
}

impl Place {
  fn context(&self) -> Option<&str> {
    self
      .context
      .as_deref()
      .or_else(|| self.source.as_ref().and_then(|source| source.context()))
  }
}

/// Where each browsing context sits: its parent and its user context, as
/// the browser announced them.
#[derive(Default)]
struct Tree {
  parents: FxHashMap<String, Option<String>>,
  user_contexts: FxHashMap<String, String>,
}

impl Tree {
  fn top(&self, context: &str) -> String {
    let mut current = context.to_string();
    for _ in 0..64 {
      match self.parents.get(&current) {
        Some(Some(parent)) => current.clone_from(parent),
        _ => break,
      }
    }
    current
  }

  fn user_context(&self, context: &str) -> Option<&str> {
    self.user_contexts.get(&self.top(context)).map(String::as_str)
  }

  fn add(&mut self, info: &BaseInfo, parent: Option<&str>) {
    let parent = info.parent.as_deref().or(parent);
    self.place(&info.context, parent, &info.user_context);
    for child in info.children.iter().flatten() {
      self.add(child, Some(&info.context));
    }
  }

  fn place(&mut self, context: &str, parent: Option<&str>, user_context: &str) {
    self.parents.insert(context.to_owned(), parent.map(str::to_owned));
    if !user_context.is_empty() {
      self.user_contexts.insert(context.to_owned(), user_context.to_owned());
    }
  }

  fn remove(&mut self, context: &str) {
    self.parents.remove(context);
    self.user_contexts.remove(context);
  }

  fn covers(&self, subscription: &Subscription, place: &Place) -> bool {
    if subscription.contexts.is_none() && subscription.user_contexts.is_none() {
      return true;
    }
    let Some(context) = place.context() else {
      return false;
    };
    if let Some(contexts) = &subscription.contexts {
      return contexts.contains(&self.top(context));
    }
    subscription
      .user_contexts
      .as_ref()
      .zip(self.user_context(context))
      .is_some_and(|(wanted, user_context)| wanted.iter().any(|wanted| wanted == user_context))
  }
}

/// A client joined to the session: where its messages go, what it
/// subscribed to, and what it added that outlives a command.
struct Client {
  outbox: mpsc::UnboundedSender<Message>,
  subscriptions: Vec<Subscription>,
  added: Vec<Added>,
}

/// What a command adds to the shared session. An intercept left behind
/// would hold every request of every client.
#[derive(Debug, PartialEq, Eq)]
enum Added {
  UserContext(String),
  Intercept(String),
  DataCollector(String),
  PreloadScript(String),
}

/// How an addition is named, in the answer of the command that makes it and
/// in the one that takes it away.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Named {
  user_context: Option<String>,
  intercept: Option<String>,
  collector: Option<String>,
  script: Option<String>,
}

impl Added {
  /// The addition `answer` to `method` tells of.
  fn by(method: &str, answer: &[u8]) -> Option<Self> {
    match method {
      CreateUserContext::METHOD => named(answer)?.user_context.map(Self::UserContext),
      AddIntercept::METHOD => named(answer)?.intercept.map(Self::Intercept),
      AddDataCollector::METHOD => named(answer)?.collector.map(Self::DataCollector),
      AddPreloadScript::METHOD => named(answer)?.script.map(Self::PreloadScript),
      _ => None,
    }
  }

  /// The addition `method` with `params` takes away.
  fn removed_by(method: &str, params: &[u8]) -> Option<Self> {
    match method {
      RemoveUserContext::METHOD => named(params)?.user_context.map(Self::UserContext),
      RemoveIntercept::METHOD => named(params)?.intercept.map(Self::Intercept),
      RemoveDataCollector::METHOD => named(params)?.collector.map(Self::DataCollector),
      RemovePreloadScript::METHOD => named(params)?.script.map(Self::PreloadScript),
      _ => None,
    }
  }

  fn removal(&self) -> Prepared {
    match self {
      Self::UserContext(user_context) => Prepared::new(&RemoveUserContext { user_context }),
      Self::Intercept(intercept) => Prepared::new(&RemoveIntercept { intercept }),
      Self::DataCollector(collector) => Prepared::new(&RemoveDataCollector { collector }),
      Self::PreloadScript(script) => Prepared::new(&RemovePreloadScript { script }),
    }
  }
}

fn named(json: &[u8]) -> Option<Named> {
  serde_json::from_slice(json).ok()
}

/// A command as a client sent it. Its id and what it says go on as they
/// came.
#[derive(Deserialize)]
struct Asked {
  #[serde(default)]
  id: Value,
  method: Option<String>,
  params: Option<Box<RawValue>>,
}

impl Asked {
  fn params(&self) -> &RawValue {
    self.params.as_deref().unwrap_or(RawValue::NULL)
  }

  /// What the command says, by its type.
  fn read<'a, T: Deserialize<'a>>(&'a self) -> Result<T, String> {
    serde_json::from_str(self.params().get()).map_err(|error| error.to_string())
  }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Subscribing {
  events: Vec<String>,
  contexts: Option<Vec<String>>,
  user_contexts: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Unsubscribing {
  events: Option<Vec<String>>,
  subscriptions: Option<Vec<String>>,
}

/// The shared session and every client joined to it.
pub(crate) struct Relay {
  session: Arc<BidiSession>,
  /// The launch proxy's credentials, when it wants them.
  proxy_credentials: Option<crate::options::HttpCredentials>,
  /// Requests whose proxy challenge was answered once: a second means the
  /// proxy refused the credentials, and answering again would never end.
  answered: std::sync::Mutex<rustc_hash::FxHashSet<String>>,
  clients: std::sync::Mutex<FxHashMap<u64, Client>>,
  tree: std::sync::Mutex<Tree>,
  /// Passed once every event received before it reached its clients, so a
  /// reply never overtakes the events the browser sent ahead of it.
  barrier: EventBarrier,
  next_client: AtomicU64,
  events: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
  fn drop(&mut self) {
    self.events.abort();
  }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The answer `result`, in JSON, to the command `id`.
fn success(id: &Value, result: &str) -> Message {
  Message::Text(format!(r#"{{"type":"success","id":{id},"result":{result}}}"#).into())
}

fn error(id: &Value, code: &str, message: &str) -> Message {
  Message::Text(
    json!({ "type": "error", "id": id, "error": code, "message": message })
      .to_string()
      .into(),
  )
}

/// What a client is told its command came to.
fn answered(id: &Value, answer: crate::error::Result<BidiResult>) -> Message {
  match answer {
    Ok(Ok(answer)) => success(id, &String::from_utf8_lossy(answer.json())),
    Ok(Err(refused)) => error(id, &refused.error, &refused.message),
    Err(failed) => error(id, "unknown error", &failed.to_string()),
  }
}

impl Relay {
  /// Shares `session` with clients joined by [`Self::join`], answering the
  /// launch proxy's challenges with `proxy_credentials`.
  pub(crate) async fn start(
    session: Arc<BidiSession>,
    proxy_credentials: Option<crate::options::HttpCredentials>,
  ) -> crate::error::Result<Arc<Self>> {
    let mut tap = session.transport.tap_events();
    let barrier = tap.barrier();
    let mut tree = Tree::default();
    for context in session.send(&GetTree::default()).await?.contexts {
      tree.add(&context, None);
    }
    Ok(Arc::new_cyclic(|relay: &std::sync::Weak<Self>| {
      let relay = std::sync::Weak::clone(relay);
      let events = tokio::spawn(async move {
        while let Some(event) = tap.recv().await {
          let Some(relay) = relay.upgrade() else { return };
          relay.deliver(&event);
        }
      });
      Self {
        session,
        proxy_credentials,
        answered: std::sync::Mutex::new(rustc_hash::FxHashSet::default()),
        clients: std::sync::Mutex::new(FxHashMap::default()),
        tree: std::sync::Mutex::new(tree),
        barrier,
        next_client: AtomicU64::new(1),
        events,
      }
    }))
  }

  /// Answers a challenge of the launch proxy with its credentials, once
  /// per request; `false` for any other event.
  fn answer_proxy(&self, event: &BidiMessage) -> bool {
    let (Some(credentials), Some(BidiEvent::NetworkAuthRequired(challenge))) = (&self.proxy_credentials, event.event())
    else {
      return false;
    };
    if challenge.response.status != 407 {
      return false;
    }
    let request = challenge.request.request.clone();
    let first = {
      let mut answered = lock(&self.answered);
      if answered.len() >= ANSWERED_REMEMBERED {
        answered.clear();
      }
      answered.insert(request.clone())
    };
    let credentials = first.then(|| AuthCredentials {
      username: credentials.username.clone(),
      password: credentials.password.clone(),
    });
    let session = Arc::clone(&self.session);
    tokio::spawn(async move {
      let answer = ContinueWithAuth {
        request: &request,
        action: if credentials.is_some() {
          ContinueWithAuthAction::ProvideCredentials
        } else {
          ContinueWithAuthAction::Cancel
        },
        credentials,
      };
      if let Err(failed) = session.send(&answer).await {
        tracing::debug!(target: "ferridriver::browser_server", %failed, "a proxy challenge was answered already");
      }
    });
    true
  }

  /// Hands `event` to every client one of whose subscriptions covers it.
  fn deliver(&self, event: &BidiMessage) {
    if self.answer_proxy(event) {
      return;
    }
    let mut tree = lock(&self.tree);
    match event.event() {
      Some(BidiEvent::BrowsingContextContextCreated(created)) => {
        tree.place(&created.context, created.parent.as_deref(), &created.user_context);
      },
      Some(BidiEvent::BrowsingContextContextDestroyed(gone)) => tree.remove(&gone.context),
      _ => {},
    }
    let place = std::cell::LazyCell::new(|| serde_json::from_str::<Place>(event.params()).unwrap_or_default());
    let text = std::cell::LazyCell::new(|| {
      let text = format!(
        r#"{{"type":"event","method":"{}","params":{}}}"#,
        event.method(),
        event.params()
      );
      tokio_tungstenite::tungstenite::Utf8Bytes::from(text)
    });
    for client in lock(&self.clients).values() {
      let mut subscriptions = client.subscriptions.iter();
      if subscriptions.any(|own| own.names(event.method()) && tree.covers(own, &place)) {
        let _ = client.outbox.send(Message::Text(text.clone()));
      }
    }
  }

  /// Joins `socket`, an admitted client, to the session until it hangs up,
  /// ends its session, or `stopped` says the server stopped.
  pub(crate) async fn join<S>(
    self: Arc<Self>,
    socket: tokio_tungstenite::WebSocketStream<S>,
    mut stopped: tokio::sync::watch::Receiver<bool>,
  ) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
  {
    let id = self.next_client.fetch_add(1, Ordering::Relaxed);
    let (mut sink, mut stream) = socket.split();
    let (outbox, mut queued) = mpsc::unbounded_channel::<Message>();
    lock(&self.clients).insert(
      id,
      Client {
        outbox: outbox.clone(),
        subscriptions: Vec::new(),
        added: Vec::new(),
      },
    );
    let writer = tokio::spawn(async move {
      while let Some(message) = queued.recv().await {
        let close = matches!(message, Message::Close(_));
        if sink.send(message).await.is_err() || close {
          break;
        }
      }
      let _ = sink.close().await;
    });
    let mut commands = tokio::task::JoinSet::new();
    loop {
      let frame = tokio::select! {
        frame = stream.next() => frame,
        Some(_) = commands.join_next(), if !commands.is_empty() => continue,
        () = crate::browser_server::until_stopped(&mut stopped) => break,
      };
      let text = match frame {
        Some(Ok(Message::Text(text))) => text,
        Some(Ok(Message::Close(_)) | Err(_)) | None => break,
        Some(Ok(_)) => continue,
      };
      let Ok(command) = serde_json::from_str::<Asked>(&text) else {
        let _ = outbox.send(error(&Value::Null, "invalid argument", "the command is not JSON"));
        continue;
      };
      let closing = command.method.as_deref() == Some(browser::Close::METHOD);
      let ending = closing || command.method.as_deref() == Some(End::METHOD);
      let relay = Arc::clone(&self);
      let outbox = outbox.clone();
      if ending {
        // Its last command: what it opened goes, then it is answered.
        relay.leave(id).await;
        let _ = outbox.send(success(&command.id, "{}"));
        if closing {
          let _ = outbox.send(Message::Close(None));
        }
        continue;
      }
      commands.spawn(async move {
        let reply = relay.command(id, &command).await;
        // Events the browser sent before this reply reach the client first.
        let _ = relay.barrier.wait().await;
        let _ = outbox.send(reply);
      });
    }
    commands.shutdown().await;
    self.leave(id).await;
    lock(&self.clients).remove(&id);
    drop(outbox);
    let _ = writer.await;
  }

  /// Carries out one command of client `id`, answered under its own id.
  async fn command(&self, client: u64, command: &Asked) -> Message {
    let id = &command.id;
    let Some(method) = command.method.as_deref() else {
      return error(id, "invalid argument", "the command names no method");
    };
    match method {
      New::METHOD => success(
        id,
        &json!({ "sessionId": self.session.session_id, "capabilities": self.session.capabilities }).to_string(),
      ),
      Subscribe::METHOD => self.subscribe(client, command).await,
      Unsubscribe::METHOD => self.unsubscribe(client, command).await,
      _ => {
        let answer = self.pass_on(method, command).await;
        if let (Ok(Ok(answer)), Some(joined)) = (&answer, lock(&self.clients).get_mut(&client)) {
          joined.added.extend(Added::by(method, answer.json()));
          if let Some(removed) = Added::removed_by(method, command.params().get().as_bytes()) {
            joined.added.retain(|added| *added != removed);
          }
        }
        answered(id, answer)
      },
    }
  }

  async fn pass_on(&self, method: &str, command: &Asked) -> crate::error::Result<BidiResult> {
    match command.params.as_deref() {
      Some(params) => self.session.transport.send_raw(method, params).await,
      None => self.session.transport.send_raw(method, &json!({})).await,
    }
  }

  async fn subscribe(&self, client: u64, command: &Asked) -> Message {
    let asked: Subscribing = match command.read() {
      Ok(asked) => asked,
      Err(reason) => return error(&command.id, "invalid argument", &format!("session.subscribe: {reason}")),
    };
    let contexts = asked.contexts.map(|contexts| {
      let tree = lock(&self.tree);
      contexts.iter().map(|context| tree.top(context)).collect()
    });
    let answer = self.pass_on(Subscribe::METHOD, command).await;
    if let (Ok(Ok(answer)), Some(joined)) = (&answer, lock(&self.clients).get_mut(&client)) {
      let subscribed: Option<SubscribeResult> = answer.read(Subscribe::METHOD).ok();
      joined.subscriptions.push(Subscription {
        id: subscribed
          .map(|subscribed| subscribed.subscription)
          .filter(|id| !id.is_empty()),
        events: asked.events,
        contexts,
        user_contexts: asked.user_contexts,
      });
    }
    answered(&command.id, answer)
  }

  /// Removes the client's own subscriptions: those it names, or those
  /// covering the events it names. A subscription of another client, or
  /// the served browser's own, is never removed.
  async fn unsubscribe(&self, client: u64, command: &Asked) -> Message {
    let id = &command.id;
    let asked: Unsubscribing = match command.read() {
      Ok(asked) => asked,
      Err(reason) => return error(id, "invalid argument", &format!("session.unsubscribe: {reason}")),
    };
    let removed: Vec<Subscription> = {
      let mut clients = lock(&self.clients);
      let Some(joined) = clients.get_mut(&client) else {
        return error(id, "invalid argument", "the client has left");
      };
      let (gone, kept): (Vec<Subscription>, Vec<Subscription>) = match (asked.subscriptions, asked.events) {
        (Some(named), _) => {
          if named
            .iter()
            .any(|name| !joined.subscriptions.iter().any(|own| own.id.as_deref() == Some(name)))
          {
            return error(id, "invalid argument", "no such subscription");
          }
          std::mem::take(&mut joined.subscriptions)
            .into_iter()
            .partition(|own| own.id.as_ref().is_some_and(|own| named.contains(own)))
        },
        (None, Some(events)) => std::mem::take(&mut joined.subscriptions)
          .into_iter()
          .partition(|own| own.events.iter().any(|event| events.contains(event))),
        (None, None) => return error(id, "invalid argument", "session.unsubscribe names nothing"),
      };
      joined.subscriptions = kept;
      gone
    };
    if removed.is_empty() {
      return error(id, "invalid argument", "no such subscription");
    }
    self.forget(&removed).await;
    success(id, "{}")
  }

  async fn forget(&self, subscriptions: &[Subscription]) {
    let ids: Vec<&str> = subscriptions.iter().filter_map(|own| own.id.as_deref()).collect();
    if ids.is_empty() {
      return;
    }
    if let Err(failed) = self
      .session
      .send(&Unsubscribe {
        events: None,
        subscriptions: Some(&ids),
      })
      .await
    {
      tracing::debug!(target: "ferridriver::browser_server", %failed, "a client's subscriptions outlived it");
    }
  }

  /// Ends what client `id` opened: its subscriptions, its user contexts
  /// (their pages with them), its intercepts, data collectors and preload
  /// scripts.
  async fn leave(&self, id: u64) {
    let (subscriptions, added) = {
      let mut clients = lock(&self.clients);
      let Some(joined) = clients.get_mut(&id) else {
        return;
      };
      (
        std::mem::take(&mut joined.subscriptions),
        std::mem::take(&mut joined.added),
      )
    };
    self.forget(&subscriptions).await;
    for added in added.into_iter().rev() {
      if let Err(failed) = self.session.send_prepared::<EmptyResponse>(&added.removal()).await {
        tracing::debug!(target: "ferridriver::browser_server", %failed, ?added, "what a client added outlived it");
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::{Added, BaseInfo, Place, Subscription, Tree};
  use serde_json::json;

  fn subscription(events: &[&str], contexts: Option<&[&str]>, user_contexts: Option<&[&str]>) -> Subscription {
    let owned = |items: &[&str]| items.iter().map(|item| (*item).to_string()).collect();
    Subscription {
      id: None,
      events: owned(events),
      contexts: contexts.map(owned),
      user_contexts: user_contexts.map(owned),
    }
  }

  fn info(told: serde_json::Value) -> BaseInfo {
    serde_json::from_value(told).unwrap()
  }

  fn place(params: serde_json::Value) -> Place {
    serde_json::from_value(params).unwrap()
  }

  #[test]
  fn what_a_client_adds_is_removed_by_its_own_command() {
    let intercept = || Some(Added::Intercept("i1".to_owned()));
    assert_eq!(Added::by("network.addIntercept", br#"{"intercept":"i1"}"#), intercept());
    assert_eq!(
      Added::removed_by("network.removeIntercept", br#"{"intercept":"i1"}"#),
      intercept()
    );
    let removal = intercept().unwrap().removal();
    assert_eq!(removal.method(), "network.removeIntercept");
    assert_eq!(removal.params().unwrap().get(), r#"{"intercept":"i1"}"#);
    assert_eq!(
      Added::by("browser.createUserContext", br#"{"userContext":"u1"}"#),
      Some(Added::UserContext("u1".to_owned()))
    );
    assert_eq!(Added::by("browsingContext.create", br#"{"context":"c1"}"#), None);
  }

  #[test]
  fn a_module_names_its_events_and_an_event_itself() {
    let module = subscription(&["browsingContext"], None, None);
    assert!(module.names("browsingContext.load"));
    assert!(!module.names("browsingContextual.load"));
    assert!(!module.names("network.beforeRequestSent"));
    assert!(subscription(&["log.entryAdded"], None, None).names("log.entryAdded"));
  }

  #[test]
  fn a_context_covers_the_frames_inside_it_and_a_user_context_its_pages() {
    let mut tree = Tree::default();
    tree.add(
      &info(json!({ "context": "tab", "userContext": "acme", "children": [{ "context": "frame", "children": [] }] })),
      None,
    );
    tree.add(&info(json!({ "context": "other", "userContext": "default" })), None);
    let tab = subscription(&["log"], Some(&["tab"]), None);
    assert!(tree.covers(&tab, &place(json!({ "source": { "context": "frame" } }))));
    assert!(!tree.covers(&tab, &place(json!({ "context": "other" }))));
    assert!(!tree.covers(&tab, &place(json!({}))));
    let acme = subscription(&["network"], None, Some(&["acme"]));
    assert!(tree.covers(&acme, &place(json!({ "context": "frame" }))));
    assert!(!tree.covers(&acme, &place(json!({ "context": "other" }))));
    tree.remove("frame");
    assert!(
      !tree.covers(&acme, &place(json!({ "context": "frame" }))),
      "a frame gone is no one's"
    );
    assert!(tree.covers(&subscription(&["log"], None, None), &place(json!({}))));
  }
}
