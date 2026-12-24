//! The page's private world as a user world of the target.
//!
//! `Page.createUserWorld` gives every frame one, now and later, but no script can be registered to
//! run in it: it is started from the event that announces its context.

use std::sync::{Arc, PoisonError, Weak};

use ferridriver_webkit_proto::dom::ResolveNode;
use ferridriver_webkit_proto::page::CreateUserWorld;
use ferridriver_webkit_proto::runtime::{
  CallArgument, CallFunctionOn, Evaluate, ExecutionContextDescription, ReleaseObject,
};
use serde_json::Value;

use super::{WebKitElement, WebKitPage, conn_err};
use crate::backend::AnyElement;
use crate::backend::webkit::connection::Session;
use crate::error::{FerriError, Result};
use crate::private_world::{TELL, WorldContext, WorldState};

/// How long a frame may take to announce its context.
const CONTEXT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The page's private world, for the listener that follows its target.
#[derive(Default)]
pub(crate) struct OpenWorld(std::sync::RwLock<Option<Weak<WorldState>>>);

impl OpenWorld {
  pub(crate) fn get(&self) -> Option<Arc<WorldState>> {
    self
      .0
      .read()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()?
      .upgrade()
  }

  /// Follow a `Runtime.executionContextCreated`.
  pub(crate) fn context_created(&self, context: ExecutionContextDescription, target: &Session) {
    let Some(world) = self.get().filter(|world| *world.name == context.name) else {
      return;
    };
    let world = Arc::downgrade(&world);
    tokio::spawn(serve_context(world, target.clone(), context.frame_id, context.id));
  }

  pub(crate) fn frame_detached(&self, frame: &str) {
    if let Some(world) = self.get() {
      world.leave(|known, _| known == frame);
    }
  }
}

/// Collects what is said until somebody asks: `Runtime.addBinding` reaches the page's own world
/// only.
const TELL_JS: &str = "(() => {
  const tell = text => { tell.said.push(text); tell.wake?.(); };
  tell.said = [];
  return tell;
})()";

/// Answers with what was said, once there is something.
const HEAR_JS: &str = "function(name) {
  const tell = globalThis[name];
  const take = () => tell.said.splice(0);
  return tell.said.length ? take() : new Promise(resolve => {
    tell.wake = () => { tell.wake = null; resolve(take()); };
  });
}";

/// How often to look whether a document that is being listened to is still there. A call into one
/// that went away gets no answer.
const LIVENESS: std::time::Duration = std::time::Duration::from_secs(1);

/// Start the world's scripts in a new context and pass on what they say, for as long as it lives.
async fn serve_context(world: Weak<WorldState>, target: Session, frame: String, id: i64) {
  let start = Evaluate {
    expression: &format!("globalThis.{TELL} = {TELL_JS}; this"),
    context_id: Some(id),
    ..Default::default()
  };
  let global = match target.send(&start).await {
    Ok(started) => started.result.object_id,
    Err(error) => {
      tracing::debug!(%error, "a document has no private world");
      None
    },
  };
  let (Some(global), Some(known)) = (global, world.upgrade()) else {
    return;
  };
  // Only now can code in it be heard. Contexts are numbered in order, and tasks may not be.
  if known.context(&frame).is_some_and(|current| current.id > id) {
    return;
  }
  known.enter(&frame, WorldContext { session: None, id });
  let sources = known.sources();
  drop(known);
  for source in sources {
    let run = Evaluate {
      expression: &source,
      context_id: Some(id),
      ..Default::default()
    };
    if let Err(error) = target.send(&run).await {
      tracing::debug!(%error, "a document did not run a private script");
    }
  }
  let name = [CallArgument {
    value: Some(TELL.into()),
    object_id: None,
  }];
  let listen = CallFunctionOn {
    object_id: &global,
    function_declaration: HEAR_JS,
    arguments: Some(&name),
    return_by_value: Some(true),
    await_promise: Some(true),
    ..Default::default()
  };
  loop {
    let mut hear = std::pin::pin!(target.send(&listen));
    let said = loop {
      tokio::select! {
        answer = &mut hear => break answer,
        () = tokio::time::sleep(LIVENESS) => {
          let current = world.upgrade().and_then(|world| world.context(&frame));
          if current.is_none_or(|current| current.id != id) {
            return;
          }
        },
      }
    };
    let (Ok(said), Some(world)) = (said, world.upgrade()) else {
      return;
    };
    let Some(Value::Array(said)) = said.result.value else {
      return;
    };
    for text in said.iter().filter_map(Value::as_str) {
      world.tell(&frame, text);
    }
  }
}

impl WebKitPage {
  pub(crate) async fn open_world(&self, world: &Arc<WorldState>) -> Result<()> {
    *self.private_world.0.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::downgrade(world));
    self
      .target_session()
      .send(&CreateUserWorld { name: &world.name })
      .await
      .map_err(conn_err)?;
    self.world_context(world, None).await.map(|_| ())
  }

  async fn world_context(&self, world: &WorldState, frame: Option<&str>) -> Result<i64> {
    let deadline = tokio::time::Instant::now() + CONTEXT_WAIT;
    loop {
      let main = {
        let cached = self.main_frame_id_cache.lock();
        cached.unwrap_or_else(PoisonError::into_inner).clone()
      };
      if let Some(context) = frame.or(main.as_deref()).and_then(|frame| world.context(frame)) {
        return Ok(context.id);
      }
      if tokio::time::Instant::now() >= deadline {
        return Err(FerriError::backend("the frame has no private world"));
      }
      tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
  }

  pub(crate) async fn evaluate_in_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<Option<Value>> {
    let context = self.world_context(world, frame).await?;
    self.eval_value_in_context(expression, Some(context)).await.map(Some)
  }

  pub(crate) async fn element_of_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<AnyElement> {
    let gone = || FerriError::detached("the element is gone");
    let context = self.world_context(world, frame).await?;
    let target = self.target_session();
    let held = target
      .send(&Evaluate {
        expression,
        context_id: Some(context),
        return_by_value: Some(false),
        ..Default::default()
      })
      .await
      .map_err(conn_err)?;
    let held = held.result.object_id.ok_or_else(gone)?;
    let main = self
      .main_frame_id_cache
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clone();
    let frame = frame.map(str::to_owned).or(main).ok_or_else(gone)?;
    let page_world = self.resolve_frame_context(&frame).await?;
    let adopted = target
      .send(&ResolveNode {
        object_id: Some(&held),
        execution_context_id: Some(page_world),
        ..Default::default()
      })
      .await
      .map_err(conn_err)?;
    let _ = target.send(&ReleaseObject { object_id: &held }).await;
    let adopted = adopted.object.object_id.ok_or_else(gone)?;
    Ok(AnyElement::WebKit(WebKitElement::new(target.clone(), adopted)))
  }
}
