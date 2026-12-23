//! Dedicated workers over the `Worker` domain (Playwright's
//! `wkWorkers.ts`). A worker has no target of its own: commands for it
//! travel inside `Worker.sendMessageToWorker` on the page's target
//! session, and its replies come back as `Worker.dispatchMessageFromWorker`.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use ferridriver_webkit_proto::runtime::{CallFunctionOn, Evaluate, ReleaseObject};
use ferridriver_webkit_proto::worker::{DispatchMessageFromWorkerEvent, SendMessageToWorker, WorkerCreatedEvent};
use ferridriver_webkit_proto::{Command, WebKitEvent};
use rustc_hash::FxHashMap;
use serde_json::value::RawValue;

use super::connection::Session;
use super::protocol::Envelope;
use super::remote;
use crate::error::{FerriError, Result};

/// What a worker says inside `Worker.dispatchMessageFromWorker`.
type Reply = Result<Box<RawValue>>;
type Pending = FxHashMap<i64, tokio::sync::oneshot::Sender<Reply>>;

#[derive(serde::Serialize)]
struct Outgoing<'a, C> {
  id: i64,
  method: &'static str,
  params: &'a C,
}

/// The replies a worker owes, and its global object once known.
#[derive(Default)]
pub(crate) struct WorkerInbox {
  next_id: AtomicI64,
  pending: std::sync::Mutex<Pending>,
  global: tokio::sync::Mutex<Option<String>>,
}

impl WorkerInbox {
  /// Hand a reply the worker dispatched to whoever is waiting for it.
  fn deliver(&self, message: Envelope) {
    let waiter = message.id.and_then(|id| {
      self
        .pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&id)
    });
    if let Some(waiter) = waiter {
      let _ = waiter.send(match message.error {
        Some(error) => Err(FerriError::protocol("worker", error.message)),
        None => Ok(message.result.unwrap_or_else(|| RawValue::NULL.to_owned())),
      });
    }
  }

  /// Fail every waiting command: the worker is gone.
  pub(crate) fn close(&self) {
    let pending = std::mem::take(&mut *self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    for (_, waiter) in pending {
      let _ = waiter.send(Err(FerriError::target_closed(Some("Worker was closed".into()))));
    }
  }
}

/// One dedicated worker of a `WebKit` page.
#[derive(Clone)]
pub struct WebKitWorker {
  session: Session,
  worker_id: Arc<str>,
  inbox: Arc<WorkerInbox>,
}

impl WebKitWorker {
  pub(crate) fn new(session: Session, worker_id: &str, inbox: Arc<WorkerInbox>) -> Self {
    Self {
      session,
      worker_id: Arc::from(worker_id),
      inbox,
    }
  }

  async fn send<C: Command>(&self, command: &C) -> Result<C::Response> {
    let id = self.inbox.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    let (reply, replied) = tokio::sync::oneshot::channel();
    self
      .inbox
      .pending
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .insert(id, reply);
    let message = serde_json::to_string(&Outgoing {
      id,
      method: C::METHOD,
      params: command,
    })?;
    if let Err(error) = self
      .session
      .send(&SendMessageToWorker {
        worker_id: &self.worker_id,
        message: &message,
      })
      .await
    {
      self
        .inbox
        .pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&id);
      return Err(FerriError::protocol("Worker.sendMessageToWorker", error.to_string()));
    }
    let reply = replied
      .await
      .map_err(|_| FerriError::target_closed(Some("Worker was closed".into())))??;
    Ok(serde_json::from_str(reply.get())?)
  }

  async fn ensure_global(&self) -> Result<String> {
    let mut global = self.inbox.global.lock().await;
    if global.is_none() {
      let bootstrap = Evaluate {
        expression: &crate::worker::worker_bootstrap_expression(),
        ..Default::default()
      };
      *global = self.send(&bootstrap).await?.result.object_id;
    }
    global
      .clone()
      .ok_or_else(|| FerriError::protocol("Runtime.evaluate", "worker global has no object id"))
  }

  /// `WebKit`'s `Runtime.evaluate` cannot await a promise, so the
  /// expression runs through `Runtime.callFunctionOn` on the worker's
  /// global object, which can.
  async fn call_utility_evaluate_impl(
    &self,
    fn_source: &str,
    args: &[crate::protocol::SerializedValue],
    handles: &[crate::protocol::HandleId],
    is_function: Option<bool>,
    return_by_value: bool,
  ) -> Result<crate::js_handle::EvaluateResult> {
    let global = self.ensure_global().await?;
    let normalized = crate::js_handle::normalize_evaluation_expression(fn_source, is_function);
    let mut arguments = remote::utility_arguments(is_function, return_by_value, &normalized, args)?;
    for handle in handles {
      match handle {
        crate::protocol::HandleId::WebKit(obj_id) => {
          arguments.push(remote::by_id(obj_id));
        },
        _ => {
          return Err(FerriError::invalid_argument(
            "arg",
            "a handle belongs to its own realm and cannot be passed to a worker",
          ));
        },
      }
    }

    let reply = self
      .send(&CallFunctionOn {
        object_id: &global,
        function_declaration: crate::worker::WORKER_UTILITY_EVAL_WRAPPER,
        arguments: Some(&arguments),
        return_by_value: Some(return_by_value),
        emulate_user_gesture: Some(true),
        await_promise: Some(true),
        ..Default::default()
      })
      .await?;
    remote::evaluated(&remote::outcome(reply.result, reply.was_thrown)?, return_by_value)
  }

  async fn release_handle_impl(&self, remote: &crate::js_handle::HandleRemote) -> Result<()> {
    let crate::js_handle::HandleRemote::WebKit(obj_id) = remote else {
      return Ok(());
    };
    let _ = self.send(&ReleaseObject { object_id: obj_id }).await;
    Ok(())
  }
}

impl crate::worker::WorkerSession for WebKitWorker {
  fn call_utility_evaluate<'a>(
    &'a self,
    fn_source: &'a str,
    args: &'a [crate::protocol::SerializedValue],
    handles: &'a [crate::protocol::HandleId],
    is_function: Option<bool>,
    return_by_value: bool,
  ) -> futures::future::BoxFuture<'a, Result<crate::js_handle::EvaluateResult>> {
    Box::pin(self.call_utility_evaluate_impl(fn_source, args, handles, is_function, return_by_value))
  }

  fn release_handle<'a>(
    &'a self,
    remote: &'a crate::js_handle::HandleRemote,
  ) -> futures::future::BoxFuture<'a, Result<()>> {
    Box::pin(self.release_handle_impl(remote))
  }
}

/// The workers of one page, by `workerId`.
pub(crate) type Workers = Arc<std::sync::Mutex<FxHashMap<String, (crate::worker::Worker, Arc<WorkerInbox>)>>>;

/// `Worker.workerCreated`: announce the worker, then let it run
/// (`Worker.initialized`), as `wkWorkers.ts` does.
pub(crate) fn created(
  event: WorkerCreatedEvent,
  session: &Session,
  workers: &Workers,
  emitter: &crate::events::EventEmitter,
) {
  let worker_id = event.worker_id;
  let inbox = Arc::new(WorkerInbox::default());
  let realm = WebKitWorker::new(session.clone(), &worker_id, Arc::clone(&inbox));
  let worker = crate::worker::Worker::new(worker_id.clone(), event.url, Arc::new(realm.clone()));
  workers
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .insert(worker_id.clone(), (worker.clone(), inbox));
  emitter.emit(crate::events::PageEvent::Worker(worker));
  let session = session.clone();
  tokio::spawn(async move {
    let initialized = ferridriver_webkit_proto::worker::Initialized { worker_id: &worker_id };
    // The console is on before the script runs.
    let _ = tokio::join!(
      biased;
      realm.send(&ferridriver_webkit_proto::runtime::Enable {}),
      realm.send(&ferridriver_webkit_proto::console::Enable {}),
      session.send(&initialized),
    );
  });
}

/// `Worker.dispatchMessageFromWorker`: a reply to one of our commands, or
/// an event of the worker's own, which is answered with the worker.
pub(crate) fn dispatched(
  event: &DispatchMessageFromWorkerEvent,
  workers: &Workers,
) -> Option<(crate::worker::Worker, WebKitEvent)> {
  let message: Envelope = serde_json::from_str(&event.message).ok()?;
  let (worker, inbox) = workers
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .get(&event.worker_id)
    .cloned()?;
  if message.method.is_some() {
    return message.event().map(|event| (worker, event));
  }
  inbox.deliver(message);
  None
}

/// `Worker.workerTerminated`, or every worker when `worker_id` is `None`:
/// the page's target went away with them.
pub(crate) fn terminated(worker_id: Option<&str>, workers: &Workers) {
  let gone: Vec<_> = {
    let mut workers = workers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match worker_id {
      Some(id) => workers.remove(id).into_iter().collect(),
      None => workers.drain().map(|(_, entry)| entry).collect(),
    }
  };
  for (worker, inbox) in gone {
    inbox.close();
    worker.did_close();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn a_reply_reaches_its_waiter_and_closing_fails_the_rest() {
    let inbox = WorkerInbox::default();
    let (first, first_reply) = tokio::sync::oneshot::channel();
    let (second, second_reply) = tokio::sync::oneshot::channel();
    inbox.pending.lock().unwrap().insert(1, first);
    inbox.pending.lock().unwrap().insert(2, second);
    inbox.deliver(serde_json::from_str(r#"{"id":1,"result":{"value":"ok"}}"#).unwrap());
    assert_eq!(first_reply.await.unwrap().unwrap().get(), r#"{"value":"ok"}"#);
    inbox.close();
    assert!(second_reply.await.unwrap().unwrap_err().is_target_closed_error());
  }
}
