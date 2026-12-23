//! Dedicated workers over the `Worker` domain (Playwright's
//! `wkWorkers.ts`). A worker has no target of its own: commands for it
//! travel inside `Worker.sendMessageToWorker` on the page's target
//! session, and its replies come back as `Worker.dispatchMessageFromWorker`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rustc_hash::FxHashMap;
use serde_json::{Value, json};

use super::connection::Session;
use crate::error::{FerriError, Result};

type Pending = FxHashMap<u64, tokio::sync::oneshot::Sender<Result<Value>>>;

/// The replies a worker owes, and its global object once known.
#[derive(Default)]
pub(crate) struct WorkerInbox {
  next_id: AtomicU64,
  pending: std::sync::Mutex<Pending>,
  global: tokio::sync::Mutex<Option<String>>,
}

impl WorkerInbox {
  /// Hand a reply the worker dispatched to whoever is waiting for it.
  pub(crate) fn deliver(&self, message: &Value) {
    let Some(id) = message.get("id").and_then(Value::as_u64) else {
      return;
    };
    let Some(waiter) = self
      .pending
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .remove(&id)
    else {
      return;
    };
    let reply = match message.get("error") {
      Some(error) => Err(FerriError::protocol(
        "worker",
        error
          .get("message")
          .and_then(Value::as_str)
          .unwrap_or("worker command failed"),
      )),
      None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
    };
    let _ = waiter.send(reply);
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

  async fn command(&self, method: &str, params: Value) -> Result<Value> {
    let id = self.inbox.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    let (reply, replied) = tokio::sync::oneshot::channel();
    self
      .inbox
      .pending
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .insert(id, reply);
    let message = json!({ "id": id, "method": method, "params": params }).to_string();
    if let Err(error) = self
      .session
      .send(
        "Worker.sendMessageToWorker",
        json!({ "workerId": &*self.worker_id, "message": message }),
      )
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
    replied
      .await
      .map_err(|_| FerriError::target_closed(Some("Worker was closed".into())))?
  }

  async fn ensure_global(&self) -> Result<String> {
    let mut global = self.inbox.global.lock().await;
    if global.is_none() {
      let reply = self
        .command(
          "Runtime.evaluate",
          json!({ "expression": crate::worker::worker_bootstrap_expression() }),
        )
        .await?;
      *global = reply
        .pointer("/result/objectId")
        .and_then(Value::as_str)
        .map(str::to_string);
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
    let serialized_args = serde_json::to_string(args)?;

    let mut call_args = Vec::with_capacity(5 + handles.len());
    call_args.push(json!({ "value": is_function }));
    call_args.push(json!({ "value": return_by_value }));
    call_args.push(json!({ "value": normalized }));
    call_args.push(json!({ "value": args.len() }));
    call_args.push(json!({ "value": serialized_args }));
    for handle in handles {
      match handle {
        crate::protocol::HandleId::WebKit(obj_id) => {
          call_args.push(json!({ "objectId": obj_id }));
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
      .command(
        "Runtime.callFunctionOn",
        json!({
          "objectId": global,
          "functionDeclaration": crate::worker::WORKER_UTILITY_EVAL_WRAPPER,
          "arguments": call_args,
          "awaitPromise": true,
          "returnByValue": return_by_value,
          "emulateUserGesture": true,
        }),
      )
      .await?;
    if reply.get("wasThrown").and_then(Value::as_bool) == Some(true) {
      let message = reply
        .pointer("/result/description")
        .and_then(Value::as_str)
        .unwrap_or("worker evaluation threw");
      return Err(FerriError::evaluation(message));
    }
    let result_obj = reply.get("result").cloned().unwrap_or(Value::Null);
    if return_by_value {
      let raw = result_obj.get("value").cloned().unwrap_or(Value::Null);
      Ok(crate::js_handle::EvaluateResult::Value(
        crate::worker::decode_evaluation(raw)?,
      ))
    } else if let Some(obj_id) = result_obj.get("objectId").and_then(Value::as_str) {
      Ok(crate::js_handle::EvaluateResult::Handle(
        crate::js_handle::JSHandleBacking::Remote(crate::js_handle::HandleRemote::WebKit(Arc::from(obj_id))),
        false,
      ))
    } else {
      let value = result_obj.get("value").cloned().unwrap_or(Value::Null);
      let ty = result_obj.get("type").and_then(Value::as_str).unwrap_or("");
      let serialized = if value.is_null() {
        if ty == "undefined" {
          crate::protocol::SerializedValue::Special(crate::protocol::SpecialValue::Undefined)
        } else {
          crate::protocol::SerializedValue::Special(crate::protocol::SpecialValue::Null)
        }
      } else {
        let mut ctx = crate::protocol::SerializationContext::default();
        crate::protocol::SerializedValue::from_json(&value, &mut ctx)
      };
      Ok(crate::js_handle::EvaluateResult::Handle(
        crate::js_handle::JSHandleBacking::Value(serialized),
        false,
      ))
    }
  }

  async fn release_handle_impl(&self, remote: &crate::js_handle::HandleRemote) -> Result<()> {
    let crate::js_handle::HandleRemote::WebKit(obj_id) = remote else {
      return Ok(());
    };
    let _ = self
      .command("Runtime.releaseObject", json!({ "objectId": &**obj_id }))
      .await;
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
pub(crate) fn created(params: &Value, session: &Session, workers: &Workers, emitter: &crate::events::EventEmitter) {
  let Some(worker_id) = params.get("workerId").and_then(Value::as_str) else {
    return;
  };
  let inbox = Arc::new(WorkerInbox::default());
  let realm = WebKitWorker::new(session.clone(), worker_id, Arc::clone(&inbox));
  let worker = crate::worker::Worker::new(
    worker_id.to_string(),
    params
      .get("url")
      .and_then(Value::as_str)
      .unwrap_or_default()
      .to_string(),
    Arc::new(realm.clone()),
  );
  workers
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .insert(worker_id.to_string(), (worker.clone(), inbox));
  emitter.emit(crate::events::PageEvent::Worker(worker));
  let session = session.clone();
  let worker_id = worker_id.to_string();
  tokio::spawn(async move {
    let initialized = ferridriver_webkit_proto::worker::Initialized { worker_id: &worker_id };
    // The console is on before the script runs.
    let _ = tokio::join!(
      biased;
      realm.command("Runtime.enable", json!({})),
      realm.command("Console.enable", json!({})),
      session.send_typed(&initialized),
    );
  });
}

/// An event of a worker's own console.
pub(crate) struct WorkerSaid {
  pub(crate) worker: crate::worker::Worker,
  pub(crate) method: String,
  pub(crate) params: Value,
}

/// `Worker.dispatchMessageFromWorker`: a reply to one of our commands, or
/// an event of the worker's own, of which those of its console are answered.
pub(crate) fn dispatched(params: &Value, workers: &Workers) -> Option<WorkerSaid> {
  let worker_id = params.get("workerId").and_then(Value::as_str)?;
  let message: Value = serde_json::from_str(params.get("message").and_then(Value::as_str)?).ok()?;
  let (worker, inbox) = workers
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .get(worker_id)
    .cloned()?;
  let method = message.get("method").and_then(Value::as_str);
  if let Some(method) = method.filter(|method| method.starts_with("Console.")) {
    return Some(WorkerSaid {
      worker,
      method: method.to_string(),
      params: message.get("params").cloned()?,
    });
  }
  inbox.deliver(&message);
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
    inbox.deliver(&json!({ "id": 1, "result": { "result": { "value": "\"ok\"" } } }));
    assert_eq!(
      first_reply.await.unwrap().unwrap(),
      json!({ "result": { "value": "\"ok\"" } })
    );
    inbox.close();
    assert!(second_reply.await.unwrap().unwrap_err().is_target_closed_error());
  }
}
