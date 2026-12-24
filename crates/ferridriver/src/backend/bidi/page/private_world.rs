//! The page's private world as a named sandbox of every browsing context.

use std::sync::{Arc, Weak};

use ferridriver_bidi_proto::BidiEvent;
use ferridriver_bidi_proto::script::{
  AddPreloadScript, CallFunction, ChannelArgument, ChannelValue, Evaluate, LocalValue, RemoteValue,
  RemovePreloadScript, ResultOwnership, Target,
};
use serde_json::Value;

use super::{BidiElement, BidiPage, remote};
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
        match event.event() {
          // The channel bears the world's name, which no other page's does.
          Some(BidiEvent::ScriptMessage(said)) if said.channel == world.name => {
            if let (Some(frame), Some(message)) = (&said.source.context, said.data.as_str()) {
              world.tell(frame, message);
            }
          },
          Some(BidiEvent::BrowsingContextContextDestroyed(gone)) if *gone.context == *page => break,
          _ => {},
        }
      }
    });
    let tell = format!("channel => {{ globalThis.{TELL} = text => channel(text); }}");
    let channel = ChannelValue::new(world.name.as_str());
    let listening = ChannelArgument {
      value: channel.value.clone(),
    };
    self.preload_in_world(world, &tell, &[listening]).await?;
    let arguments = [LocalValue::Channel(channel)];
    for frame in self.get_frame_tree().await? {
      let ran = self
        .session
        .run(CallFunction {
          function_declaration: &tell,
          arguments: Some(&arguments),
          target: Target::sandboxed(frame.frame_id, world.name.as_str()),
          result_ownership: Some(ResultOwnership::None),
          ..Default::default()
        })
        .await;
      if let Err(error) = ran {
        tracing::debug!(%error, "a frame has no private world");
      }
    }
    Ok(())
  }

  async fn preload_in_world(
    &self,
    world: &WorldState,
    function: &str,
    arguments: &[ChannelArgument],
  ) -> Result<String> {
    let added = self
      .send(&AddPreloadScript {
        function_declaration: function,
        arguments: Some(arguments),
        contexts: Some(&[&self.context_id]),
        sandbox: Some(&world.name),
        ..Default::default()
      })
      .await?;
    Ok(added.script)
  }

  pub(crate) async fn register_in_world(&self, world: &WorldState, source: &str) -> Result<Registrations> {
    let script = self
      .preload_in_world(world, &format!("() => {{ {source} }}"), &[])
      .await?;
    Ok(vec![(None, script)])
  }

  pub(crate) async fn unregister_in_world(&self, registrations: Registrations) {
    for (_, script) in registrations {
      let _ = self.send(&RemovePreloadScript { script: &script }).await;
    }
  }

  async fn result_in_world(&self, world: &WorldState, frame: Option<&str>, expression: &str) -> Result<RemoteValue> {
    self
      .session
      .run(Evaluate {
        expression,
        target: Target::sandboxed(frame.unwrap_or(&self.context_id), world.name.as_str()),
        await_promise: true,
        result_ownership: Some(ResultOwnership::None),
        ..Default::default()
      })
      .await
  }

  pub(crate) async fn evaluate_in_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<Option<Value>> {
    let value = self.result_in_world(world, frame, expression).await?;
    Ok(remote::json(&value))
  }

  pub(crate) async fn element_of_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<AnyElement> {
    let answer = self.result_in_world(world, frame, expression).await?;
    // A shared reference names the node in every world of its document.
    let shared = answer
      .shared_id()
      .ok_or_else(|| FerriError::detached("the element is gone"))?;
    Ok(AnyElement::Bidi(BidiElement::new(
      Arc::clone(&self.session),
      frame.map_or_else(|| Arc::clone(&self.context_id), Arc::from),
      shared.to_owned(),
    )))
  }
}
