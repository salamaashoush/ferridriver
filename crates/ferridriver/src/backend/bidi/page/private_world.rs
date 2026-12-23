//! The page's private world as a named sandbox of every browsing context.

use std::sync::{Arc, Weak};

use serde_json::{Value, json};

use super::{BidiElement, BidiPage, EvaluateResult};
use crate::backend::AnyElement;
use crate::error::{FerriError, Result};
use crate::private_world::{TELL, WorldState};

type Registrations = Vec<(Option<String>, String)>;

impl BidiPage {
  pub(crate) async fn open_world(&self, world: &Arc<WorldState>) -> Result<()> {
    let mut events = self.session.transport.tap_events();
    let page = Arc::clone(&self.context_id);
    let world_of_task: Weak<WorldState> = Arc::downgrade(world);
    tokio::spawn(async move {
      while let Some(event) = events.recv().await {
        let Some(world) = world_of_task.upgrade() else { break };
        let text = |pointer: &str| event.params.pointer(pointer).and_then(Value::as_str);
        match event.method.as_str() {
          // The channel bears the world's name, which no other page's does.
          "script.message" if text("/channel") == Some(&world.name) => {
            if let (Some(frame), Some(message)) = (text("/source/context"), text("/data/value")) {
              world.tell(frame, message);
            }
          },
          "browsingContext.contextDestroyed" if text("/context") == Some(&page) => break,
          _ => {},
        }
      }
    });
    let tell = format!("channel => {{ globalThis.{TELL} = text => channel(text); }}");
    let channel = json!([{ "type": "channel", "value": { "channel": world.name } }]);
    self.preload_in_world(world, &tell, &channel).await?;
    for frame in self.get_frame_tree().await? {
      let ran = self
        .cmd(
          "script.callFunction",
          json!({
            "functionDeclaration": tell,
            "arguments": channel,
            "target": { "context": frame.frame_id, "sandbox": world.name },
            "awaitPromise": false,
            "resultOwnership": "none",
          }),
        )
        .await;
      if let Err(error) = ran {
        tracing::debug!(%error, "a frame has no private world");
      }
    }
    Ok(())
  }

  async fn preload_in_world(&self, world: &WorldState, function: &str, arguments: &Value) -> Result<String> {
    let added = self
      .cmd(
        "script.addPreloadScript",
        json!({
          "functionDeclaration": function,
          "arguments": arguments,
          "contexts": [&*self.context_id],
          "sandbox": world.name,
        }),
      )
      .await?;
    let script = added.get("script").and_then(Value::as_str);
    script
      .map(str::to_owned)
      .ok_or_else(|| FerriError::protocol("script.addPreloadScript", "missing script id"))
  }

  pub(crate) async fn register_in_world(&self, world: &WorldState, source: &str) -> Result<Registrations> {
    let script = self
      .preload_in_world(world, &format!("() => {{ {source} }}"), &json!([]))
      .await?;
    Ok(vec![(None, script)])
  }

  pub(crate) async fn unregister_in_world(&self, registrations: Registrations) {
    for (_, script) in registrations {
      let _ = self
        .cmd("script.removePreloadScript", json!({ "script": script }))
        .await;
    }
  }

  async fn result_in_world(&self, world: &WorldState, frame: Option<&str>, expression: &str) -> Result<Value> {
    self
      .cmd(
        "script.evaluate",
        json!({
          "expression": expression,
          "target": { "context": frame.unwrap_or(&self.context_id), "sandbox": world.name },
          "awaitPromise": true,
          "resultOwnership": "none",
        }),
      )
      .await
  }

  pub(crate) async fn evaluate_in_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<Option<Value>> {
    match serde_json::from_value(self.result_in_world(world, frame, expression).await?)? {
      EvaluateResult::Success { result } => Ok(result.to_json()),
      EvaluateResult::Exception { exception_details } => Err(FerriError::evaluation(exception_details.text)),
    }
  }

  pub(crate) async fn element_of_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<AnyElement> {
    let answer = self.result_in_world(world, frame, expression).await?;
    // A shared reference names the node in every world of its document.
    let shared = answer.pointer("/result/sharedId").and_then(Value::as_str);
    let shared = shared.ok_or_else(|| FerriError::backend("the element is gone"))?;
    Ok(AnyElement::Bidi(BidiElement::new(
      Arc::clone(&self.session),
      frame.map_or_else(|| Arc::clone(&self.context_id), Arc::from),
      shared.to_owned(),
    )))
  }
}
