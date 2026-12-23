//! The page's private world as a named isolated world, in the page's process and those of its
//! out-of-process iframes.

use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use ferridriver_cdp_proto::dom::{DescribeNode, GetNodeForLocation, ResolveNode};
use ferridriver_cdp_proto::page::{
  AddScriptToEvaluateOnNewDocument, CreateIsolatedWorld, RemoveScriptToEvaluateOnNewDocument,
};
use ferridriver_cdp_proto::runtime::{
  AddBinding, BindingCalledEvent, Evaluate, ExecutionContextCreatedEvent, ExecutionContextDestroyedEvent, ReleaseObject,
};
use serde::Deserialize as _;
use serde_json::{Value, json};

use super::CdpPage;
use crate::backend::AnyElement;
use crate::error::{FerriError, Result};
use crate::private_world::{TELL, WorldContext, WorldState};

/// How often to look for iframe processes that appeared.
const RENDERER_POLL: Duration = Duration::from_millis(500);

const WATCHED: &[&str] = &[
  "Runtime.bindingCalled",
  "Runtime.executionContextCreated",
  "Runtime.executionContextDestroyed",
  "Runtime.executionContextsCleared",
];

type Registrations = Vec<(Option<String>, String)>;

impl CdpPage {
  pub(crate) async fn open_world(&self, world: &Arc<WorldState>) -> Result<()> {
    // Before anything is installed, so that no event is missed.
    let mut events = self.transport().tap_event_methods(WATCHED, None);
    self.enter_session(world).await?;
    let mut known = vec![self.primary_session_id().map(str::to_owned)];
    for renderer in self.active_renderer_pages() {
      if let Err(error) = renderer.enter_session(world).await {
        tracing::debug!(%error, "an iframe has no private world");
      }
      known.push(renderer.primary_session_id().map(str::to_owned));
    }

    let page = self.clone();
    let world: Weak<WorldState> = Arc::downgrade(world);
    let task = tokio::spawn(async move {
      let mut renderers = tokio::time::interval(RENDERER_POLL);
      renderers.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
      loop {
        tokio::select! {
          _ = renderers.tick() => {
            let Some(world) = world.upgrade() else { break };
            for renderer in page.active_renderer_pages() {
              let session = renderer.primary_session_id().map(str::to_owned);
              if known.contains(&session) {
                continue;
              }
              // One attempt each: a dying renderer must not be retried every tick.
              known.push(session);
              if let Err(error) = renderer.join_world(&world).await {
                tracing::debug!(%error, "a new iframe has no private world");
              }
            }
          },
          event = events.recv() => {
            let (Some(event), Some(world)) = (event, world.upgrade()) else { break };
            let session = event.get("sessionId").and_then(Value::as_str);
            if known.iter().any(|known| known.as_deref() == session) {
              follow(&world, session, &event);
            }
          },
        }
      }
    });
    self.abort_task_on_close(task.abort_handle());
    Ok(())
  }

  /// Give this renderer the binding, and the frames it has now the world.
  async fn enter_session(&self, world: &WorldState) -> Result<()> {
    if let Some(session) = self.primary_session_id() {
      // A session with bindings must not be recycled for another page.
      self.transport().mark_session_state_dirty(session);
    }
    self
      .send_typed(&AddBinding {
        name: TELL,
        execution_context_name: Some(&world.name),
      })
      .await?;
    let mut frames = vec![self.main_frame_id_or_target().to_owned()];
    for frame in self.get_frame_tree().await.unwrap_or_default() {
      if !frame.frame_id.is_empty() && !frames.contains(&frame.frame_id) {
        frames.push(frame.frame_id);
      }
    }
    let made = frames.iter().map(|frame| self.make_context(world, frame));
    for made in futures::future::join_all(made).await {
      if let Err(error) = made {
        tracing::debug!(%error, "a frame has no private world");
      }
    }
    Ok(())
  }

  /// [`Self::enter_session`] for a renderer that appeared after scripts were installed.
  async fn join_world(&self, world: &WorldState) -> Result<()> {
    self.enter_session(world).await?;
    let session = self.primary_session_id().map(str::to_owned);
    for source in world.sources() {
      let registration = self.register_here(world, &source).await?;
      {
        let mut scripts = world.scripts.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(script) = scripts.iter_mut().find(|script| script.source == source) {
          script.registrations.push(registration);
        }
      }
      let contexts: Vec<WorldContext> = {
        let contexts = world.contexts.read().unwrap_or_else(PoisonError::into_inner);
        contexts
          .values()
          .filter(|context| context.session == session)
          .cloned()
          .collect()
      };
      for context in contexts {
        self.evaluate_in(&context, &source, true).await?;
      }
    }
    Ok(())
  }

  async fn make_context(&self, world: &WorldState, frame: &str) -> Result<WorldContext> {
    let made = self
      .send_typed(&CreateIsolatedWorld {
        frame_id: frame,
        world_name: Some(&world.name),
        grant_univeral_access: Some(true),
      })
      .await?;
    let context = WorldContext {
      session: self.primary_session_id().map(str::to_owned),
      id: made.execution_context_id,
    };
    world.enter(frame, context.clone());
    Ok(context)
  }

  async fn register_here(&self, world: &WorldState, source: &str) -> Result<(Option<String>, String)> {
    let added = self
      .send_typed(&AddScriptToEvaluateOnNewDocument {
        source,
        world_name: Some(&world.name),
        include_command_line_api: None,
        run_immediately: Some(false),
      })
      .await?;
    Ok((self.primary_session_id().map(str::to_owned), added.identifier))
  }

  pub(crate) async fn register_in_world(&self, world: &WorldState, source: &str) -> Result<Registrations> {
    let mut registrations = vec![self.register_here(world, source).await?];
    for renderer in self.active_renderer_pages() {
      match renderer.register_here(world, source).await {
        Ok(registration) => registrations.push(registration),
        Err(error) => tracing::debug!(%error, "an iframe does not take a private script"),
      }
    }
    Ok(registrations)
  }

  pub(crate) async fn unregister_in_world(&self, registrations: Registrations) {
    for (session, identifier) in registrations {
      let remove = RemoveScriptToEvaluateOnNewDocument {
        identifier: &identifier,
      };
      let _ = self.transport().send(session.as_deref(), &remove).await;
    }
  }

  /// The world's context in a frame, made if the frame has none: a document that loaded while no
  /// script was installed gets none by itself.
  async fn world_context(&self, world: &WorldState, frame: Option<&str>) -> Result<WorldContext> {
    let frame = frame.unwrap_or_else(|| self.main_frame_id_or_target());
    if let Some(context) = world.context(frame) {
      return Ok(context);
    }
    match self.renderer_for_frame(frame).await? {
      Some(renderer) => renderer.make_context(world, frame).await,
      None => self.make_context(world, frame).await,
    }
  }

  async fn evaluate_in(
    &self,
    context: &WorldContext,
    expression: &str,
    by_value: bool,
  ) -> Result<ferridriver_cdp_proto::runtime::RemoteObject> {
    let evaluate = Evaluate {
      expression,
      context_id: Some(context.id),
      return_by_value: Some(by_value),
      await_promise: Some(by_value),
      user_gesture: None,
      silent: Some(true),
    };
    let answer = self.transport().send(context.session.as_deref(), &evaluate).await?;
    match answer.exception_details {
      Some(exception) => Err(FerriError::evaluation(
        exception
          .exception
          .and_then(|thrown| thrown.description)
          .unwrap_or(exception.text),
      )),
      None => Ok(answer.result),
    }
  }

  async fn remote_in_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
    by_value: bool,
  ) -> Result<(WorldContext, ferridriver_cdp_proto::runtime::RemoteObject)> {
    let context = self.world_context(world, frame).await?;
    match self.evaluate_in(&context, expression, by_value).await {
      Err(error) if error.to_string().contains("Cannot find context") => {
        // The document changed and the event that says so is still on its way.
        world.leave(|_, known| *known == context);
        let context = self.world_context(world, frame).await?;
        Ok((context.clone(), self.evaluate_in(&context, expression, by_value).await?))
      },
      answer => Ok((context, answer?)),
    }
  }

  pub(crate) async fn evaluate_in_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<Option<Value>> {
    let (_, answer) = self.remote_in_world(world, frame, expression, true).await?;
    Ok(answer.value)
  }

  async fn node_in_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<(WorldContext, ferridriver_cdp_proto::dom::Node)> {
    let (context, held) = self.remote_in_world(world, frame, expression, false).await?;
    let object_id = held
      .object_id
      .ok_or_else(|| FerriError::backend("the element is gone"))?;
    let session = context.session.as_deref();
    let describe = DescribeNode {
      object_id: Some(&object_id),
      ..Default::default()
    };
    let described = self.transport().send(session, &describe).await;
    let _ = self
      .transport()
      .send(session, &ReleaseObject { object_id: &object_id })
      .await;
    Ok((context, described?.node))
  }

  pub(crate) async fn node_id_in_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<i64> {
    let (_, node) = self.node_in_world(world, frame, expression).await?;
    Ok(node.backend_node_id)
  }

  pub(crate) async fn element_of_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<AnyElement> {
    let gone = || FerriError::backend("the element is gone");
    let (context, node) = self.node_in_world(world, frame, expression).await?;
    let session = context.session.as_deref();
    // Without a context the node resolves into the page's own world.
    let resolved = self
      .transport()
      .send(
        session,
        &ResolveNode {
          backend_node_id: Some(node.backend_node_id),
          ..Default::default()
        },
      )
      .await?;
    let object_id = resolved.object.object_id.ok_or_else(gone)?;
    Ok(AnyElement::Cdp(self.element_from_object_id(
      Arc::from(object_id),
      context.session.as_deref().map(Arc::from),
    )))
  }

  /// Hold as `key` what is at a point inside a closed shadow root below the element `host`
  /// yields, which only the protocol can look into. `false` if there is no such root.
  pub(crate) async fn hold_in_closed_shadow(
    &self,
    world: &WorldState,
    host: &str,
    frame: Option<&str>,
    (x, y): (f64, f64),
    key: u64,
  ) -> Result<bool> {
    let (context, described) = self.node_in_world(world, frame, host).await?;
    let session = context.session.as_deref();
    let is_closed = |kind: Option<&str>| kind == Some("closed");
    if !described
      .shadow_roots
      .iter()
      .any(|root| is_closed(root.shadow_root_type.as_deref()))
    {
      return Ok(false);
    }
    // The protocol takes coordinates of the session's root document, scrolled.
    let start = "(() => {
      let x = 0, y = 0, w = window;
      try {
        for (; w !== w.parent && w.frameElement; w = w.parent) {
          const el = w.frameElement, box = el.getBoundingClientRect(), style = getComputedStyle(el);
          x += box.left + el.clientLeft + (parseFloat(style.paddingLeft) || 0);
          y += box.top + el.clientTop + (parseFloat(style.paddingTop) || 0);
        }
      } catch {}
      return [x + w.scrollX, y + w.scrollY];
    })()";
    let start = self.evaluate_in(&context, start, true).await?.value;
    let (left, top): (f64, f64) = start.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    let hit = self
      .transport()
      .send(
        session,
        &GetNodeForLocation {
          x: whole(x + left),
          y: whole(y + top),
          include_user_agent_shadow_dom: Some(false),
          ignore_pointer_events_none: Some(false),
        },
      )
      .await?;
    if hit.backend_node_id <= 0 || hit.backend_node_id == described.backend_node_id {
      return Ok(false);
    }
    let inside = self
      .transport()
      .send(
        session,
        &ResolveNode {
          backend_node_id: Some(hit.backend_node_id),
          execution_context_id: Some(context.id),
          ..Default::default()
        },
      )
      .await?;
    let Some(object_id) = inside.object.object_id else {
      return Ok(false);
    };
    let hold = json!({
      "objectId": object_id,
      "functionDeclaration": format!(
        "function() {{
          const el = this.nodeType === 1 ? this : this.parentElement;
          let host = el?.getRootNode().host;
          while (host && host !== {host}) host = host.getRootNode().host;
          if (!host) return false;
          (globalThis.__fdHeld ??= new Map()).set({key}, new WeakRef(el)); return true; }}"
      ),
      "returnByValue": true,
    });
    let answer = self
      .transport()
      .send_command(session, "Runtime.callFunctionOn", &hold)
      .await?;
    let _ = self
      .transport()
      .send(session, &ReleaseObject { object_id: &object_id })
      .await;
    Ok(answer.pointer("/result/value") == Some(&Value::Bool(true)))
  }
}

#[expect(
  clippy::cast_possible_truncation,
  reason = "clamped to the range of an i32, far beyond any page"
)]
fn whole(value: f64) -> i64 {
  value.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i64
}

/// Keep the world's contexts in step with the browser, and pass on what its code says.
fn follow(world: &WorldState, session: Option<&str>, event: &Value) {
  let Some(params) = event.get("params") else { return };
  match event.get("method").and_then(Value::as_str) {
    Some("Runtime.executionContextCreated") => {
      if let Ok(event) = ExecutionContextCreatedEvent::deserialize(params)
        && event.context.name == world.name
        && let Some(frame) = event.context.aux_data.and_then(|aux| aux.frame_id)
      {
        let context = WorldContext {
          session: session.map(str::to_owned),
          id: event.context.id,
        };
        world.enter(&frame, context);
      }
    },
    Some("Runtime.executionContextDestroyed") => {
      if let Ok(event) = ExecutionContextDestroyedEvent::deserialize(params) {
        world.leave(|_, known| known.id == event.execution_context_id && known.session.as_deref() == session);
      }
    },
    Some("Runtime.executionContextsCleared") => world.leave(|_, known| known.session.as_deref() == session),
    Some("Runtime.bindingCalled") => {
      if let Ok(event) = BindingCalledEvent::deserialize(params)
        && event.name == TELL
        && let Some(frame) = world.frame_of(session, event.execution_context_id)
      {
        world.tell(&frame, &event.payload);
      }
    },
    _ => {},
  }
}
