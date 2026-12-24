//! Web workers a page started. Playwright: `class Worker`
//! (`packages/playwright-core/src/client/worker.ts`).
//!
//! A worker is a realm of its own: no DOM, no injected selector engine,
//! reachable through the backend's own session for it. Evaluation runs
//! Playwright's utility script there, so values cross with the same
//! serialisation a page's do.

use std::sync::Arc;

use crate::action::Action;
use crate::error::{FerriError, Result};
use crate::evaluate::PageCall;
use crate::event::EventKey;
use crate::events::{EventWait, ListenerId};
use crate::js_handle::{EvaluateResult, HandleRemote, JSHandle};
use crate::protocol::{HandleId, SerializedArgument, SerializedValue};

/// Events a [`Worker`] emits. Playwright's `WorkerEventMap`.
#[derive(Debug, Clone)]
pub enum WorkerEvent {
  /// The worker terminated, or its page closed or navigated away.
  Close(Worker),
  /// A `console.*` call in the worker.
  Console(crate::console_message::ConsoleMessage),
}

impl crate::events::EmitterEvent for WorkerEvent {
  fn matches_name(name: &str, event: &Self) -> bool {
    matches!(
      (name, event),
      ("close", WorkerEvent::Close(_)) | ("console", WorkerEvent::Console(_))
    )
  }

  fn ends(_: &str, event: &Self) -> Option<FerriError> {
    matches!(event, WorkerEvent::Close(_)).then(worker_closed)
  }
}

fn worker_closed() -> FerriError {
  FerriError::target_closed(Some("Worker was closed".into()))
}

/// Emitter for [`WorkerEvent`]s.
pub type WorkerEventEmitter = crate::events::Emitter<WorkerEvent>;

/// The backend session a worker's evaluations go through.
pub(crate) trait WorkerSession: Send + Sync {
  /// Evaluate `fn_source` via the worker's utility script with serialized
  /// arguments and worker-realm handles. When `return_by_value` is `true`,
  /// answers [`EvaluateResult::Value`]; when `false`, answers
  /// [`EvaluateResult::Handle`].
  fn call_utility_evaluate<'a>(
    &'a self,
    fn_source: &'a str,
    args: &'a [SerializedValue],
    handles: &'a [HandleId],
    is_function: Option<bool>,
    return_by_value: bool,
  ) -> futures::future::BoxFuture<'a, Result<EvaluateResult>>;

  /// Release a remote object minted in this worker.
  fn release_handle<'a>(&'a self, remote: &'a HandleRemote) -> futures::future::BoxFuture<'a, Result<()>>;
}

struct WorkerInner {
  id: String,
  url: String,
  realm: Arc<dyn WorkerSession>,
  closed: tokio::sync::watch::Sender<bool>,
  events: WorkerEventEmitter,
  timeouts: crate::timeout_settings::OwnerTimeouts,
}

/// A dedicated web worker. Cheap to clone; clones are the same worker.
#[derive(Clone)]
pub struct Worker {
  inner: Arc<WorkerInner>,
}

impl Worker {
  pub(crate) fn new(id: String, url: String, realm: Arc<dyn WorkerSession>) -> Self {
    Self {
      inner: Arc::new(WorkerInner {
        id,
        url,
        realm,
        closed: tokio::sync::watch::channel(false).0,
        events: WorkerEventEmitter::default(),
        timeouts: crate::timeout_settings::OwnerTimeouts::default(),
      }),
    }
  }

  /// The page or, of a service worker, the context whose default timeout its
  /// waits go by.
  pub(crate) fn belongs_to(&self, owner: &Arc<crate::timeout_settings::TimeoutSettings>) {
    self.inner.timeouts.belongs_to(owner);
  }

  /// Whether `other` is this same worker.
  #[must_use]
  pub fn is_same(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.inner, &other.inner)
  }

  /// What its backend calls it: on CDP, the id of its session.
  pub(crate) fn id(&self) -> &str {
    &self.inner.id
  }

  /// Playwright: `worker.url(): string`.
  #[must_use]
  pub fn url(&self) -> &str {
    &self.inner.url
  }

  /// Whether the worker has closed.
  #[must_use]
  pub fn is_closed(&self) -> bool {
    *self.inner.closed.borrow()
  }

  /// The worker's event emitter (`worker.on('close')`).
  #[must_use]
  pub fn events(&self) -> &WorkerEventEmitter {
    &self.inner.events
  }

  /// Mark the worker closed and tell its listeners, once.
  pub(crate) fn did_close(&self) {
    if !self.inner.closed.send_replace(true) {
      self.inner.events.emit(WorkerEvent::Close(self.clone()));
    }
  }

  /// Resolves once the worker has closed.
  pub async fn closed(&self) {
    let mut closed = self.inner.closed.subscribe();
    let _ = closed.wait_for(|closed| *closed).await;
  }

  /// Call `listener` with what each `event` brings. Returns an id for
  /// [`Self::off`].
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame, worker: Worker) -> Result<()> {
  /// worker.on(event::Console, |message| println!("{}", message.text()));
  /// # Ok(())
  /// # }
  /// ```
  pub fn on<K: EventKey<WorkerEvent>>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) + Send + Sync + 'static,
  ) -> ListenerId {
    self.inner.events.on(event, listener)
  }

  /// [`Self::on`] with an async `listener`, each call a task of its own.
  pub fn on_async<K: EventKey<WorkerEvent>, Fut: std::future::Future<Output = ()> + Send + 'static>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> Fut + Send + Sync + 'static,
  ) -> ListenerId {
    self.inner.events.on_async(event, listener)
  }

  /// [`Self::on`], for the next `event` alone.
  pub fn once<K: EventKey<WorkerEvent>>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) + Send + Sync + 'static,
  ) -> ListenerId {
    self.inner.events.once(event, listener)
  }

  /// Remove a listener.
  pub fn off(&self, id: ListenerId) {
    self.inner.events.off(id);
  }

  /// Playwright: `worker.waitForEvent('close' | 'console', { timeout? })`,
  /// for the default timeout of its page or context unless told otherwise.
  /// Listens from this call, so what the caller triggers before awaiting is
  /// not missed.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame, worker: Worker) -> Result<()> {
  /// let logged = worker.wait_for_event(event::Console).timeout(5_000);
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// Fails for an event a worker does not have, at the timeout, and when the
  /// worker closes first.
  pub fn wait_for_event<K: EventKey<WorkerEvent>>(&self, event: K) -> EventWait<WorkerEvent, K::Payload> {
    let name = event.name().to_owned();
    let wait = self.inner.events.wait_for_event(event, self.inner.timeouts.timeout());
    match name.as_str() {
      "close" | "console" if !self.is_closed() => wait,
      "close" => match K::payload(WorkerEvent::Close(self.clone())) {
        Some(closed) => wait.settled(Ok(closed)),
        None => wait,
      },
      "console" => wait.settled(Err(worker_closed())),
      other => wait.settled(Err(FerriError::invalid_argument(
        "event",
        format!("a worker emits \"close\" and \"console\", not {other:?}"),
      ))),
    }
  }

  /// Shared evaluation choke point for [`Self::evaluate`],
  /// [`Self::evaluate_handle`], and worker-owned [`JSHandle`] methods.
  pub(crate) async fn call_utility_evaluate(
    &self,
    fn_source: &str,
    args: &[SerializedValue],
    handles: &[HandleId],
    is_function: Option<bool>,
    return_by_value: bool,
  ) -> Result<EvaluateResult> {
    if self.is_closed() {
      return Err(worker_closed());
    }
    let mut closed = self.inner.closed.subscribe();
    tokio::select! {
      res = self.inner.realm.call_utility_evaluate(fn_source, args, handles, is_function, return_by_value) => res,
      _ = closed.wait_for(|closed| *closed) => {
        Err(worker_closed())
      },
    }
  }

  /// Release a remote handle owned by this worker.
  pub(crate) async fn release_handle(&self, remote: &HandleRemote) -> Result<()> {
    if self.is_closed() {
      return Ok(());
    }
    self.inner.realm.release_handle(remote).await
  }

  /// Playwright: `worker.evaluate(pageFunction, arg?): Promise<R>`. Runs
  /// in the worker's global scope.
  ///
  /// # Errors
  ///
  /// Returns an error if `arg` holds functions or foreign-realm handles, the
  /// function throws, the worker closes first, or the result does not fit
  /// `T`.
  #[track_caller]
  pub fn evaluate<'a, T: serde::de::DeserializeOwned + 'a>(
    &self,
    fn_source: impl AsRef<str>,
  ) -> Action<'a, PageCall, T> {
    let fn_source = fn_source.as_ref();
    let worker = self.clone();
    let fn_source = fn_source.to_string();
    crate::evaluate::call_for(move |arg, ()| async move { worker.evaluate_serialized(&fn_source, arg, None).await })
  }

  /// [`Self::evaluate`] for callers holding an already serialized argument
  /// and an explicit function-or-expression flag (the bindings).
  ///
  /// # Errors
  ///
  /// See [`Self::evaluate`].
  pub async fn evaluate_serialized(
    &self,
    fn_source: &str,
    arg: SerializedArgument,
    is_function: Option<bool>,
  ) -> Result<SerializedValue> {
    if !arg.functions.is_empty() {
      return Err(FerriError::invalid_argument(
        "arg",
        "functions cannot be passed to a worker",
      ));
    }
    let empty = arg.handles.is_empty()
      && matches!(
        arg.value,
        SerializedValue::Special(crate::protocol::SpecialValue::Undefined)
      );
    let args: &[SerializedValue] = if empty { &[] } else { std::slice::from_ref(&arg.value) };
    let result = self
      .call_utility_evaluate(fn_source, args, &arg.handles, is_function, true)
      .await?;
    match result {
      EvaluateResult::Value(v) => Ok(v),
      EvaluateResult::Handle(..) => Err(FerriError::evaluation(
        "Worker::evaluate: backend returned handle in returnByValue=true mode",
      )),
    }
  }

  /// Playwright: `worker.evaluateHandle(pageFunction, arg?): Promise<JSHandle>`.
  /// Runs `fn_source` in the worker's global scope and returns a [`JSHandle`]
  /// bound to this worker's execution realm.
  ///
  /// # Errors
  ///
  /// Returns an error if `arg` holds functions or foreign-realm handles, the
  /// function throws, or the worker closes first.
  #[track_caller]
  pub fn evaluate_handle(&self, fn_source: impl AsRef<str>) -> Action<'static, PageCall, JSHandle> {
    self.evaluate_handle_action(fn_source.as_ref())
  }

  #[track_caller]
  fn evaluate_handle_action(&self, fn_source: &str) -> Action<'static, PageCall, JSHandle> {
    let worker = self.clone();
    let fn_source = fn_source.to_string();
    crate::evaluate::call(move |arg, ()| async move { worker.evaluate_handle_serialized(&fn_source, arg, None).await })
  }

  /// [`Self::evaluate_handle`] for callers holding an already serialized
  /// argument (the bindings).
  ///
  /// # Errors
  ///
  /// See [`Self::evaluate_handle`].
  pub async fn evaluate_handle_serialized(
    &self,
    fn_source: &str,
    arg: SerializedArgument,
    is_function: Option<bool>,
  ) -> Result<JSHandle> {
    if !arg.functions.is_empty() {
      return Err(FerriError::invalid_argument(
        "arg",
        "functions cannot be passed to a worker",
      ));
    }
    let empty = arg.handles.is_empty()
      && matches!(
        arg.value,
        SerializedValue::Special(crate::protocol::SpecialValue::Undefined)
      );
    let args: &[SerializedValue] = if empty { &[] } else { std::slice::from_ref(&arg.value) };
    let result = self
      .call_utility_evaluate(fn_source, args, &arg.handles, is_function, false)
      .await?;
    match result {
      EvaluateResult::Handle(backing, _) => Ok(JSHandle::from_worker_backing(self.clone(), backing)),
      EvaluateResult::Value(_) => Err(FerriError::evaluation(
        "Worker::evaluate_handle: backend returned value in returnByValue=false mode",
      )),
    }
  }
}

impl std::fmt::Debug for Worker {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Worker")
      .field("id", &self.inner.id)
      .field("url", &self.inner.url)
      .field("closed", &self.is_closed())
      .finish_non_exhaustive()
  }
}

/// [`crate::backend::cdp::UTILITY_EVAL_WRAPPER`] for a worker realm (no
/// `window`, no selector engine): assumes `globalThis.__fd` was installed
/// during worker bootstrap.
pub(crate) const WORKER_UTILITY_EVAL_WRAPPER: &str = "function(isFn, retVal, expr, count, serializedArgs, ...handles) {\
    const fd = globalThis.__fd;\
    if (!fd) throw new Error('ferridriver: utility script missing');\
    const parsed = count > 0 ? JSON.parse(serializedArgs) : [];\
    const us = fd.__us || (fd.__us = fd.newUtilityScript());\
    const result = us.evaluate(isFn, retVal, expr, parsed, handles);\
    if (result && typeof result.then === 'function') {\
      return result.then(r => {\
        if (retVal) {\
          const encoded = JSON.stringify(r);\
          return encoded === undefined ? null : encoded;\
        }\
        return r;\
      });\
    }\
    if (retVal) {\
      const encoded = JSON.stringify(result);\
      return encoded === undefined ? null : encoded;\
    }\
    return result;\
  }";

/// Expression that installs `globalThis.__fd` once and returns `globalThis`.
pub(crate) fn worker_bootstrap_expression() -> String {
  let utility = crate::selectors::UTILITY_SCRIPT_JS;
  format!("(() => {{ if (!globalThis.__fd) {{ {utility} }} return globalThis; }})()")
}

/// Decode a `returnByValue=true` utility-script result string back into a
/// [`SerializedValue`].
pub(crate) fn decode_evaluation(value: serde_json::Value) -> Result<SerializedValue> {
  match value {
    serde_json::Value::Null => Ok(SerializedValue::Special(crate::protocol::SpecialValue::Undefined)),
    serde_json::Value::String(encoded) => {
      let wire: serde_json::Value = serde_json::from_str(&encoded)
        .map_err(|error| FerriError::protocol("worker evaluate", format!("result is not JSON: {error}")))?;
      serde_json::from_value(wire)
        .map_err(|error| FerriError::protocol("worker evaluate", format!("result is not a serialised value: {error}")))
    },
    other => Err(FerriError::protocol(
      "worker evaluate",
      format!("expected the serialised result as a string, got {other}"),
    )),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::js_handle::JSHandleBacking;
  use std::sync::Mutex;

  #[derive(Default)]
  struct MockWorkerSession {
    calls: Mutex<Vec<(String, usize, usize, bool)>>,
    released: Mutex<Vec<String>>,
  }

  impl WorkerSession for MockWorkerSession {
    fn call_utility_evaluate<'a>(
      &'a self,
      fn_source: &'a str,
      args: &'a [SerializedValue],
      handles: &'a [HandleId],
      _is_function: Option<bool>,
      return_by_value: bool,
    ) -> futures::future::BoxFuture<'a, Result<EvaluateResult>> {
      let source = fn_source.to_string();
      let args_len = args.len();
      let handles_len = handles.len();
      Box::pin(async move {
        self
          .calls
          .lock()
          .unwrap()
          .push((source.clone(), args_len, handles_len, return_by_value));
        if return_by_value {
          if source == "h => h" {
            return Ok(EvaluateResult::Value(SerializedValue::Str("from-remote".into())));
          }
          Ok(EvaluateResult::Value(SerializedValue::Number(42.0)))
        } else if source.contains("primitive") {
          Ok(EvaluateResult::Handle(
            JSHandleBacking::Value(SerializedValue::Number(7.0)),
            false,
          ))
        } else {
          Ok(EvaluateResult::Handle(
            JSHandleBacking::Remote(HandleRemote::Cdp {
              object_id: Arc::from("worker-obj-1"),
              session_id: Some(Arc::from("worker-sid-1")),
            }),
            false,
          ))
        }
      })
    }

    fn release_handle<'a>(&'a self, remote: &'a HandleRemote) -> futures::future::BoxFuture<'a, Result<()>> {
      let id = match remote {
        HandleRemote::Cdp { object_id, .. } => object_id.to_string(),
        _ => "other".to_string(),
      };
      Box::pin(async move {
        self.released.lock().unwrap().push(id);
        Ok(())
      })
    }
  }

  #[test]
  fn a_result_decodes_from_its_wire_string() {
    assert!(matches!(
      decode_evaluation(serde_json::Value::Null).unwrap(),
      SerializedValue::Special(crate::protocol::SpecialValue::Undefined)
    ));
    assert!(matches!(
      decode_evaluation(serde_json::json!("42")).unwrap(),
      SerializedValue::Number(n) if (n - 42.0).abs() < f64::EPSILON
    ));
    assert!(decode_evaluation(serde_json::json!(42)).is_err());
  }

  fn worker() -> Worker {
    let realm: Arc<dyn WorkerSession> = Arc::new(MockWorkerSession::default());
    Worker::new("w-1".into(), "https://example.test/worker.js".into(), realm)
  }

  #[tokio::test]
  async fn a_wait_fails_once_the_worker_closes() {
    let worker = worker();
    let logged = worker.wait_for_event(crate::event::Console).timeout(0);
    let closed = worker.wait_for_event(crate::event::Close).timeout(0);
    worker.did_close();
    assert!(logged.await.unwrap_err().is_target_closed_error());
    assert!(closed.await.unwrap().is_same(&worker));

    let late = worker.wait_for_event(crate::event::Console).timeout(0);
    assert!(late.await.unwrap_err().is_target_closed_error());
    let late = worker.wait_for_event(crate::event::Close).timeout(0);
    assert!(late.await.unwrap().is_same(&worker));
  }

  #[tokio::test]
  async fn a_wait_lasts_as_long_as_the_page_says() {
    let (worker, page) = (worker(), Arc::default());
    worker.belongs_to(&page);
    page.set_timeout(20);
    let error = worker.wait_for_event("console").await.err();
    assert!(
      matches!(error, Some(FerriError::Timeout { timeout_ms: 20, .. })),
      "{error:?}"
    );
    assert!(
      worker
        .wait_for_event("message")
        .await
        .is_err_and(|e| !e.is_timeout_error())
    );
  }

  #[tokio::test]
  async fn worker_evaluate_handle_supports_remote_and_primitive_handles_and_dispose() {
    let session = Arc::new(MockWorkerSession::default());
    let worker = Worker::new(
      "w-1".into(),
      "https://example.test/worker.js".into(),
      Arc::clone(&session) as Arc<dyn WorkerSession>,
    );

    // Remote-backed handle
    let handle = worker
      .evaluate_handle_serialized("() => ({ x: 1 })", SerializedArgument::default(), Some(true))
      .await
      .unwrap();
    assert!(handle.page().is_none());
    assert!(handle.worker().is_some_and(|w| w.is_same(&worker)));
    assert!(handle.as_element().is_none());

    let val = handle.json_value().await.unwrap();
    assert!(matches!(val, SerializedValue::Str(ref s) if s == "from-remote"));

    let evaluated = handle
      .evaluate_serialized("(obj, n) => obj.x + n", SerializedArgument::default(), Some(true))
      .await
      .unwrap();
    assert!(matches!(evaluated, SerializedValue::Number(n) if (n - 42.0).abs() < f64::EPSILON));

    let prop = handle.get_property("x").await.unwrap();
    assert!(prop.worker().is_some_and(|w| w.is_same(&worker)));

    // Dispose releases once and is idempotent.
    handle.dispose().await.unwrap();
    handle.dispose().await.unwrap();
    assert!(handle.is_disposed());
    assert_eq!(*session.released.lock().unwrap(), vec!["worker-obj-1".to_string()]);
    assert!(handle.json_value().await.unwrap_err().is_target_closed_error());

    // Primitive-backed handle short-circuits json_value and dispose without remote release.
    let prim = worker
      .evaluate_handle_serialized("() => /* primitive */ 7", SerializedArgument::default(), Some(true))
      .await
      .unwrap();
    assert!(matches!(prim.json_value().await.unwrap(), SerializedValue::Number(n) if (n - 7.0).abs() < f64::EPSILON));
    prim.dispose().await.unwrap();
    assert_eq!(session.released.lock().unwrap().len(), 1);

    // Closed worker rejects evaluate_handle cleanly.
    worker.did_close();
    assert!(
      worker
        .evaluate_handle_serialized("() => ({})", SerializedArgument::default(), Some(true))
        .await
        .unwrap_err()
        .is_target_closed_error()
    );
  }
}
