//! Workers of a page, after `ffPage.ts::_onWorkerCreated`.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustc_hash::FxHashMap;
use tokio::sync::OnceCell;

use super::WorkerSession;
use super::page::{JugglerPage, by_value_argument, decode, object_argument, outcome};
use super::protocol::JugglerEvent;
use super::protocol::page::WorkerCreatedEvent;
use super::protocol::runtime::{CallFunction, DisposeObject, Evaluate};
use crate::error::{FerriError, Result};
use crate::events::PageEvent;
use crate::js_handle::{EvaluateResult, HandleRemote};
use crate::protocol::{HandleId, SerializedValue};
use crate::worker::{WORKER_UTILITY_EVAL_WRAPPER, Worker, worker_bootstrap_expression};

/// The workers of a page by id, with the frame that started each.
#[derive(Default)]
pub(super) struct Workers(Mutex<FxHashMap<String, (String, Worker)>>);

impl Workers {
  fn lock(&self) -> MutexGuard<'_, FxHashMap<String, (String, Worker)>> {
    self.0.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// Take out those of `frame`, or all.
  fn take_all(&self, frame: Option<&str>) -> Vec<Worker> {
    self
      .lock()
      .extract_if(|_, (of, _)| frame.is_none_or(|frame| of == frame))
      .map(|(_, (_, worker))| worker)
      .collect()
  }
}

/// The one realm of a worker.
struct Realm {
  session: WorkerSession,
  context: tokio::sync::watch::Receiver<Option<Arc<str>>>,
  bootstrapped: OnceCell<()>,
}

impl Realm {
  /// A worker says when its script can be spoken to.
  async fn context(&self) -> Result<Arc<str>> {
    let mut context = self.context.clone();
    let known = context.wait_for(Option::is_some).await;
    known
      .ok()
      .and_then(|context| context.clone())
      .ok_or_else(|| FerriError::target_closed(Some("Worker was closed".into())))
  }

  async fn evaluate(
    &self,
    source: &str,
    args: &[SerializedValue],
    handles: &[HandleId],
    is_function: Option<bool>,
    by_value: bool,
  ) -> Result<EvaluateResult> {
    let context = self.context().await?;
    self
      .bootstrapped
      .get_or_try_init(|| async {
        let answer = self
          .session
          .send(&Evaluate {
            execution_context_id: &context,
            expression: &worker_bootstrap_expression(),
            return_by_value: Some(false),
            user_gesture: None,
          })
          .await?;
        outcome(answer.result, answer.exception_details).map(|_| ())
      })
      .await?;
    let source = crate::js_handle::normalize_evaluation_expression(source, is_function);
    let mut arguments = vec![
      by_value_argument(is_function),
      by_value_argument(by_value),
      by_value_argument(source),
      by_value_argument(args.len()),
      by_value_argument(serde_json::to_string(args)?),
    ];
    for handle in handles {
      match handle {
        HandleId::Juggler { context: of, object } if **of == *context => arguments.push(object_argument(object)),
        _ => {
          return Err(FerriError::invalid_argument(
            "arg",
            "a handle belongs to its own realm and cannot be passed to a worker",
          ));
        },
      }
    }
    let answer = self
      .session
      .send(&CallFunction {
        execution_context_id: &context,
        function_declaration: WORKER_UTILITY_EVAL_WRAPPER,
        return_by_value: Some(by_value),
        user_gesture: Some(true),
        args: &arguments,
      })
      .await?;
    decode(&context, &outcome(answer.result, answer.exception_details)?, by_value)
  }
}

impl crate::worker::WorkerSession for Realm {
  fn call_utility_evaluate<'a>(
    &'a self,
    source: &'a str,
    args: &'a [SerializedValue],
    handles: &'a [HandleId],
    is_function: Option<bool>,
    by_value: bool,
  ) -> futures::future::BoxFuture<'a, Result<EvaluateResult>> {
    Box::pin(self.evaluate(source, args, handles, is_function, by_value))
  }

  fn release_handle<'a>(&'a self, remote: &'a HandleRemote) -> futures::future::BoxFuture<'a, Result<()>> {
    Box::pin(async move {
      if let HandleRemote::Juggler { context, object } = remote {
        let dispose = DisposeObject {
          execution_context_id: context,
          object_id: object,
        };
        self.session.send(&dispose).await?;
      }
      Ok(())
    })
  }
}

impl JugglerPage {
  pub(super) fn worker_created(&self, event: WorkerCreatedEvent) {
    let session = WorkerSession::new(&self.session, &event.frame_id, &event.worker_id);
    let mut events = session.events();
    let (found, context) = tokio::sync::watch::channel(None);
    let worker = Worker::new(
      event.worker_id.clone(),
      event.url,
      Arc::new(Realm {
        session,
        context,
        bootstrapped: OnceCell::new(),
      }),
    );
    self
      .workers
      .lock()
      .insert(event.worker_id, (event.frame_id, worker.clone()));
    self.events.emit(PageEvent::Worker(worker.clone()));
    let page = self.clone();
    tokio::spawn(async move {
      while let Some(event) = events.recv().await {
        match event {
          JugglerEvent::RuntimeExecutionContextCreated(created) => {
            found.send_replace(Some(Arc::from(created.execution_context_id)));
          },
          JugglerEvent::RuntimeConsole(message) => {
            let context: Arc<str> = message.execution_context_id.as_str().into();
            page.log(&context, Some(worker.clone()), message).await;
          },
          _ => {},
        }
      }
    });
  }

  pub(super) fn worker_destroyed(&self, id: &str) {
    let gone = self.workers.lock().remove(id);
    if let Some((_, worker)) = gone {
      worker.did_close();
    }
  }

  /// The workers of a document go with it.
  pub(super) fn workers_leave(&self, frame: Option<&str>) {
    for worker in self.workers.take_all(frame) {
      worker.did_close();
    }
  }
}
