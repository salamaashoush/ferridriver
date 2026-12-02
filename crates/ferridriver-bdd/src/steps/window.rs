//! Window/tab management step definitions.
//!
//! Uses `context.new_page()`, `context.pages()`, `page.close()`, and
//! `page.bring_to_front()` for tab management. The active page index is
//! tracked via typed state in `BrowserWorld`.

use std::time::Duration;

use crate::step::StepError;
use ferridriver_bdd_macros::{step, then, when};
use ferridriver_test::expect::expect_poll;

#[when("I open a new tab")]
async fn open_new_tab(world: &mut BrowserWorld) {
  let page = world
    .context()?
    .new_page()
    .await
    .map_err(|e| StepError::wrap("open new tab", &e))?;

  // Replace the active page with the newly opened tab and clear any frame context.
  let _ = world.take_state::<super::ActiveFrame>();
  world.set_page(page)?;
}

#[when("I switch to tab {int}")]
async fn switch_to_tab(world: &mut BrowserWorld, index: i64) {
  let pages = world
    .context()?
    .discover_pages()
    .await
    .map_err(|e| StepError::wrap("list tabs", &e))?;

  let idx = super::non_negative(index, "a tab index")?;
  let page = pages
    .into_iter()
    .nth(idx)
    .ok_or_else(|| StepError::from(format!("tab index {idx} out of range")))?;

  page
    .bring_to_front()
    .await
    .map_err(|e| StepError::wrap(format!("bring tab {idx} to front"), &e))?;

  let _ = world.take_state::<super::ActiveFrame>();
  world.set_page(page)?;
}

#[when("I close the current tab")]
async fn close_current_tab(world: &mut BrowserWorld) {
  world
    .page()?
    .close()
    .await
    .map_err(|e| StepError::wrap("close tab", &e))?;

  let _ = world.take_state::<super::ActiveFrame>();

  // After closing, switch to the first remaining page if available.
  let pages = world
    .context()?
    .discover_pages()
    .await
    .map_err(|e| StepError::wrap("list tabs after close", &e))?;

  if let Some(page) = pages.into_iter().next() {
    world.set_page(page)?;
  }
}

#[then("I should see {int} tab(s)")]
async fn should_see_tab_count(world: &mut BrowserWorld, expected: i64) {
  let ctx = world.context()?.clone();
  let expected_count = super::non_negative(expected, "a tab count")?;
  expect_poll(move || {
    let c = ctx.clone();
    async move { c.discover_pages().await.map_or(0, |p| p.len()) }
  })
  .with_timeout(Duration::from_secs(5))
  .to_equal(expected_count)
  .await
  .map_err(StepError::from)?;
}

#[step("I bring tab to front")]
async fn bring_to_front(world: &mut BrowserWorld) {
  world
    .page()?
    .bring_to_front()
    .await
    .map_err(|e| StepError::wrap("bring tab to front", &e))?;
}
