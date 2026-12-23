//! What stands in for a private world over classic `WebDriver`, whose scripts all run in the
//! page's own: neither can it call back nor run a script before a document's. The page is asked
//! instead, for what was said and whether its document still has the scripts.

use std::sync::{Arc, Weak};
use std::time::Duration;

use serde_json::{Value, json};

use super::page::WebDriverPage;
use crate::backend::AnyElement;
use crate::error::Result;
use crate::private_world::{TELL, WorldState};

const POLL: Duration = Duration::from_millis(120);

impl WebDriverPage {
  pub(crate) fn open_world(&self, world: &Arc<WorldState>) {
    let page = self.clone();
    let world: Weak<WorldState> = Arc::downgrade(world);
    tokio::spawn(async move {
      let mut tick = tokio::time::interval(POLL);
      tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
      loop {
        tick.tick().await;
        let Some(world) = world.upgrade() else { break };
        if page.is_closed() {
          break;
        }
        // Asking takes the browser's only command slot, so an unused world costs nothing.
        if world.sources().is_empty() {
          continue;
        }
        let frames = match page.get_frame_tree().await {
          Ok(frames) => frames,
          Err(error) => {
            tracing::debug!(%error, "cannot ask a page about its private scripts");
            continue;
          },
        };
        for frame in frames {
          page.ask_world(&world, &frame.frame_id).await;
        }
      }
    });
  }

  async fn ask_world(&self, world: &WorldState, frame: &str) {
    let ask = format!("globalThis.{TELL} ? globalThis.{TELL}.said.splice(0) : null");
    match self.evaluate_in_frame(&ask, frame).await {
      Ok(Some(Value::Array(said))) => {
        for text in said.iter().filter_map(Value::as_str) {
          world.tell(frame, text);
        }
      },
      Ok(_) => {
        let start = format!("{};\n{}", tell_js(), world.sources().join(";\n"));
        if let Err(error) = self.evaluate_statements(Some(frame), &start).await {
          tracing::debug!(%error, "a document did not run a private script");
        }
      },
      Err(error) => tracing::debug!(%error, "a frame did not answer"),
    }
  }

  async fn evaluate_statements(&self, frame: Option<&str>, source: &str) -> Result<Option<Value>> {
    let expression = format!("(0, eval)({})", json!(source));
    match frame {
      Some(frame) => self.evaluate_in_frame(&expression, frame).await,
      None => self.evaluate(&expression).await,
    }
  }

  pub(crate) async fn evaluate_in_world(&self, frame: Option<&str>, expression: &str) -> Result<Option<Value>> {
    self
      .evaluate_statements(frame, &format!("{};\n{expression}", tell_js()))
      .await
  }

  pub(crate) async fn element_of_world(&self, frame: Option<&str>, expression: &str) -> Result<AnyElement> {
    let page = self.in_frame(frame)?;
    Ok(AnyElement::WebDriver(page.evaluate_to_element(expression).await?))
  }
}

fn tell_js() -> String {
  format!("globalThis.{TELL} ??= Object.assign(text => void globalThis.{TELL}.said.push(text), {{ said: [] }})")
}
