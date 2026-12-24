//! The page's private world: one of Juggler's own named worlds, which can
//! have scripts and a binding to itself.

use std::sync::{Arc, PoisonError, Weak};

use serde_json::Value;

use super::element::JugglerElement;
use super::page::{CONTEXT_WAIT, JugglerPage, remote, value_of};
use super::protocol::page::{AddBinding, BindingCalledEvent};
use crate::backend::AnyElement;
use crate::error::{FerriError, Result};
use crate::private_world::{TELL, WorldState};

/// The page's private world, for the listener that hears what is said in
/// it.
#[derive(Default)]
pub(super) struct OpenWorld(std::sync::RwLock<Option<Weak<WorldState>>>);

impl OpenWorld {
  fn get(&self) -> Option<Arc<WorldState>> {
    self
      .0
      .read()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()?
      .upgrade()
  }
}

impl JugglerPage {
  pub(crate) async fn open_world(&self, world: &Arc<WorldState>) -> Result<()> {
    *self.world.0.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::downgrade(world));
    // An init script is what makes the browser give frames a world.
    self.add_script_to(Some(&world.name), "").await?;
    self
      .send(&AddBinding {
        world_name: Some(&world.name),
        name: TELL,
        script: "",
      })
      .await?;
    Ok(())
  }

  pub(crate) async fn register_in_world(
    &self,
    world: &WorldState,
    source: &str,
  ) -> Result<Vec<(Option<String>, String)>> {
    Ok(vec![(None, self.add_script_to(Some(&world.name), source).await?)])
  }

  pub(crate) async fn unregister_in_world(&self, registrations: Vec<(Option<String>, String)>) {
    for (_, id) in registrations {
      if let Err(error) = self.remove_init_script(&id).await {
        tracing::debug!(%error, "a private script went with its page");
      }
    }
  }

  /// Whether `event` was said in the private world, and passed on.
  pub(super) fn told_in_world(&self, event: &BindingCalledEvent) -> bool {
    if event.name != TELL {
      return false;
    }
    let frame = self.documents.frame_of(&event.execution_context_id);
    if let (Some(world), Some(frame), Some(said)) = (self.world.get(), frame, event.payload.as_str()) {
      world.tell(&frame, said);
    }
    true
  }

  pub(crate) async fn evaluate_in_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<Option<Value>> {
    let context = self.documents.context(frame, &world.name, CONTEXT_WAIT).await?;
    self
      .evaluate_in(&context, expression, true)
      .await
      .map(|result| Some(value_of(result)))
  }

  pub(crate) async fn element_of_world(
    &self,
    world: &WorldState,
    frame: Option<&str>,
    expression: &str,
  ) -> Result<AnyElement> {
    let gone = || FerriError::detached("the element is gone");
    let context = self.documents.context(frame, &world.name, CONTEXT_WAIT).await?;
    let held = self.evaluate_in(&context, expression, false).await?;
    let held = remote(&context, &held).ok_or_else(gone)?;
    let main = self
      .documents
      .context(frame, super::documents::MAIN, CONTEXT_WAIT)
      .await?;
    let adopted = self.adopt(&held, &main).await;
    self.release(&held).await?;
    Ok(AnyElement::Juggler(JugglerElement::new(self.clone(), adopted?)))
  }
}
