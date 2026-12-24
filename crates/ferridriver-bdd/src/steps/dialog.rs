//! Dialog handling step definitions.
//!
//! ferridriver mirrors Playwright's event-based dialog model: you
//! register a `page.on('dialog', ...)` listener before the action that
//! triggers the dialog. These steps install a single listener per page
//! in `BrowserWorld` and record every dialog into a typed log for the
//! assertion steps to read; subsequent `I accept/dismiss/type` steps
//! swap the active responder rather than stacking duplicate listeners.

use std::sync::{Arc, Mutex};

use crate::step::StepError;
use crate::world::BrowserWorld;
use ferridriver::Page;
use ferridriver::events::PageEvent;
use ferridriver_bdd_macros::{given, then};
use ferridriver_test::expect::expect_poll;

/// A recorded dialog snapshot: just the fields the step assertions
/// need. Keeping a pure-data snapshot avoids retaining the live
/// `Dialog` handle past its single-shot accept/dismiss lifetime.
#[derive(Clone, Debug)]
struct DialogRecord {
  message: String,
}

/// Active response policy for incoming browser dialogs.
#[derive(Clone, Debug)]
enum DialogAction {
  Accept(Option<String>),
  Dismiss,
}

/// Tracks dialog events and the active responder for a scenario.
#[derive(Clone)]
struct DialogState {
  entries: Arc<Mutex<Vec<DialogRecord>>>,
  action: Arc<Mutex<DialogAction>>,
  installed_pages: Vec<ferridriver::page::WeakPage>,
}

impl DialogState {
  fn new(action: DialogAction) -> Self {
    Self {
      entries: Arc::new(Mutex::new(Vec::new())),
      action: Arc::new(Mutex::new(action)),
      installed_pages: Vec::new(),
    }
  }

  fn last_message(&self) -> Option<String> {
    self
      .entries
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .last()
      .map(|d| d.message.clone())
  }

  fn len(&self) -> usize {
    self
      .entries
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .len()
  }

  fn is_installed_on(&self, page: &Page) -> bool {
    self
      .installed_pages
      .iter()
      .any(|weak| weak.upgrade().is_some_and(|installed| installed == *page))
  }
}

/// Update the active dialog response policy and register the page's `"dialog"`
/// listener at most once per page in this `BrowserWorld`.
fn set_dialog_action(world: &mut BrowserWorld, action: DialogAction) -> Result<(), StepError> {
  let page = world.page()?.clone();

  if let Some(state) = world.get_state_mut::<DialogState>() {
    *state.action.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = action;
    state.installed_pages.retain(|weak| weak.upgrade().is_some());
  } else {
    world.set_state(DialogState::new(action));
  }

  let Some(state) = world.get_state_mut::<DialogState>() else {
    return Err(StepError::from("dialog state was not stored in the world"));
  };

  if state.is_installed_on(&page) {
    return Ok(());
  }

  state.installed_pages.push(page.downgrade());
  let entries = Arc::clone(&state.entries);
  let action_slot = Arc::clone(&state.action);

  page.events().on("dialog", move |event: PageEvent| {
    if let PageEvent::Dialog(dialog) = event {
      entries
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(DialogRecord {
          message: dialog.message().to_string(),
        });
      let current_action = action_slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
      // Dispatch the async accept/dismiss on a single tokio task so
      // the broadcast callback stays non-blocking.
      tokio::spawn(async move {
        match current_action {
          DialogAction::Accept(prompt_text) => {
            let _ = match prompt_text {
              Some(text) => dialog.accept_with(text).await,
              None => dialog.accept().await,
            };
          },
          DialogAction::Dismiss => {
            let _ = dialog.dismiss().await;
          },
        }
      });
    }
  });

  Ok(())
}

#[given("I accept the dialog")]
async fn accept_dialog(world: &mut BrowserWorld) {
  set_dialog_action(world, DialogAction::Accept(None))?;
}

#[given("I dismiss the dialog")]
async fn dismiss_dialog(world: &mut BrowserWorld) {
  set_dialog_action(world, DialogAction::Dismiss)?;
}

#[given("I type {string} in the dialog")]
async fn type_in_dialog(world: &mut BrowserWorld, text: String) {
  set_dialog_action(world, DialogAction::Accept(Some(text)))?;
}

#[then("I should see dialog with text {string}")]
async fn should_see_dialog_text(world: &mut BrowserWorld, expected: String) {
  let state = world
    .get_state::<DialogState>()
    .cloned()
    .ok_or_else(|| StepError::from("no dialog handler was set -- use 'I accept/dismiss the dialog' first"))?;

  let exp = expected.clone();
  expect_poll(move || {
    let s = state.clone();
    let e = exp.clone();
    async move { s.last_message().is_some_and(|m| m.contains(&e)) }
  })
  .with_timeout(std::time::Duration::from_secs(5))
  .to_equal(true)
  .await
  .map_err(StepError::from)?;
}

#[then("I should have seen {int} dialog(s)")]
async fn should_have_seen_dialog_count(world: &mut BrowserWorld, expected: i64) {
  let state = world
    .get_state::<DialogState>()
    .cloned()
    .ok_or_else(|| StepError::from("no dialog handler was set -- use 'I accept/dismiss the dialog' first"))?;

  let expected_count = super::non_negative(expected, "a dialog count")?;
  expect_poll(move || {
    let s = state.clone();
    async move { s.len() }
  })
  .with_timeout(std::time::Duration::from_secs(5))
  .to_equal(expected_count)
  .await
  .map_err(StepError::from)?;
}
