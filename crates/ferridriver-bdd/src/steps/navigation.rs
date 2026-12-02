//! Navigation step definitions.

use crate::step::StepError;
use ferridriver_bdd_macros::{given, step, then};
use ferridriver_test::expect::expect;

#[given("I navigate to {string}")]
async fn navigate(world: &mut BrowserWorld, url: String) {
  let resolved = super::resolve_url(&url);
  let _ = world.take_state::<super::ActiveFrame>();
  world
    .page()?
    .goto(&resolved)
    .await
    .map_err(|e| StepError::wrap(format!("navigate to \"{resolved}\""), &e))?;
}

#[given("I go back")]
async fn go_back(world: &mut BrowserWorld) {
  let _ = world.take_state::<super::ActiveFrame>();
  world
    .page()?
    .go_back()
    .await
    .map_err(|e| StepError::wrap("go back", &e))?;
}

#[given("I go forward")]
async fn go_forward(world: &mut BrowserWorld) {
  let _ = world.take_state::<super::ActiveFrame>();
  world
    .page()?
    .go_forward()
    .await
    .map_err(|e| StepError::wrap("go forward", &e))?;
}

#[step("I reload the page")]
async fn reload(world: &mut BrowserWorld) {
  let _ = world.take_state::<super::ActiveFrame>();
  world
    .page()?
    .reload()
    .await
    .map_err(|e| StepError::wrap("reload", &e))?;
}

#[then("the URL should contain {string}")]
async fn url_contains(world: &mut BrowserWorld, expected: String) {
  expect(world.page()?)
    .to_contain_url(&expected)
    .await
    .map_err(StepError::from)?;
}

#[then("the URL should be {string}")]
async fn url_equals(world: &mut BrowserWorld, expected: String) {
  expect(world.page()?)
    .to_have_url(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("the URL should not contain {string}")]
async fn url_not_contains(world: &mut BrowserWorld, expected: String) {
  expect(world.page()?)
    .not()
    .to_contain_url(&expected)
    .await
    .map_err(StepError::from)?;
}

#[then("the URL should not be {string}")]
async fn url_not_equals(world: &mut BrowserWorld, expected: String) {
  expect(world.page()?)
    .not()
    .to_have_url(expected.as_str())
    .await
    .map_err(StepError::from)?;
}
