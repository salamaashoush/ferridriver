//! Assertion step definitions using ferridriver-test's auto-retrying expect API.
//!
//! All assertions use `expect()` with `poll_until`-based auto-retry,
//! matching Playwright's behavior exactly.

use crate::step::StepError;
use ferridriver_bdd_macros::then;
use ferridriver_test::expect::expect;

// --- Semantic visibility assertions ---

#[then("I should see {string}")]
async fn should_see_text(world: &mut BrowserWorld, text: String) {
  let locator = super::target_frame(world)?.get_by_text(text).first();
  expect(&locator).to_be_visible().await.map_err(StepError::from)?;
}

#[then("I should not see {string}")]
async fn should_not_see_text(world: &mut BrowserWorld, text: String) {
  let locator = super::target_frame(world)?.get_by_text(text).first();
  expect(&locator).to_be_hidden().await.map_err(StepError::from)?;
}

#[then("{string} should be visible")]
async fn should_be_visible(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_visible().await.map_err(StepError::from)?;
}

#[then("{string} should be hidden")]
async fn should_be_hidden(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_hidden().await.map_err(StepError::from)?;
}

#[then("{string} should be enabled")]
async fn should_be_enabled(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_enabled().await.map_err(StepError::from)?;
}

#[then("{string} should be disabled")]
async fn should_be_disabled(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_disabled().await.map_err(StepError::from)?;
}

#[then("{string} should be checked")]
async fn should_be_checked(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_checked().await.map_err(StepError::from)?;
}

#[then("{string} should not be checked")]
async fn should_not_be_checked(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).not().to_be_checked().await.map_err(StepError::from)?;
}

#[then("{string} should contain text {string}")]
async fn should_contain_text(world: &mut BrowserWorld, selector: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_contain_text(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("{string} should have text {string}")]
async fn should_have_text(world: &mut BrowserWorld, selector: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_have_text(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("{string} should have value {string}")]
async fn should_have_value(world: &mut BrowserWorld, selector: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_have_value(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("{string} should have attribute {string} with value {string}")]
async fn should_have_attribute(world: &mut BrowserWorld, selector: String, attr: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_have_attribute(&attr, expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("{string} should have class {string}")]
async fn should_have_class(world: &mut BrowserWorld, selector: String, expected_class: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_have_class(expected_class.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("there should be {int} {string} element(s)")]
async fn should_have_count(world: &mut BrowserWorld, expected: i64, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_have_count(super::non_negative(expected, "an element count")?)
    .await
    .map_err(StepError::from)?;
}

#[then("the page title should be {string}")]
async fn page_title_equals(world: &mut BrowserWorld, expected: String) {
  expect(world.page()?)
    .to_have_title(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("the page title should contain {string}")]
async fn page_title_contains(world: &mut BrowserWorld, expected: String) {
  expect(world.page()?)
    .to_contain_title(&expected)
    .await
    .map_err(StepError::from)?;
}

#[then("the page title should not be {string}")]
async fn page_title_not_equals(world: &mut BrowserWorld, expected: String) {
  expect(world.page()?)
    .not()
    .to_have_title(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("the page title should not contain {string}")]
async fn page_title_not_contains(world: &mut BrowserWorld, expected: String) {
  expect(world.page()?)
    .not()
    .to_contain_title(&expected)
    .await
    .map_err(StepError::from)?;
}

// --- Negated assertions ---

#[then("{string} should not be visible")]
async fn should_not_be_visible(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).not().to_be_visible().await.map_err(StepError::from)?;
}

#[then("{string} should not be hidden")]
async fn should_not_be_hidden(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).not().to_be_hidden().await.map_err(StepError::from)?;
}

#[then("{string} should not contain text {string}")]
async fn should_not_contain_text(world: &mut BrowserWorld, selector: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .not()
    .to_contain_text(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("{string} should not have text {string}")]
async fn should_not_have_text(world: &mut BrowserWorld, selector: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .not()
    .to_have_text(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("{string} should not have class {string}")]
async fn should_not_have_class(world: &mut BrowserWorld, selector: String, expected_class: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .not()
    .to_have_class(expected_class.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("{string} should not have value {string}")]
async fn should_not_have_value(world: &mut BrowserWorld, selector: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .not()
    .to_have_value(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("{string} should not have attribute {string}")]
async fn should_not_have_attribute(world: &mut BrowserWorld, selector: String, attr: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .not()
    .to_have_attribute_exists(&attr)
    .await
    .map_err(StepError::from)?;
}

// --- State assertions ---

#[then("{string} should be focused")]
async fn should_be_focused(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_focused().await.map_err(StepError::from)?;
}

#[then("{string} should not be focused")]
async fn should_not_be_focused(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).not().to_be_focused().await.map_err(StepError::from)?;
}

#[then("{string} should be empty")]
async fn should_be_empty(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_empty().await.map_err(StepError::from)?;
}

#[then("{string} should not be empty")]
async fn should_not_be_empty(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).not().to_be_empty().await.map_err(StepError::from)?;
}

#[then("{string} should be editable")]
async fn should_be_editable(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_editable().await.map_err(StepError::from)?;
}

#[then("{string} should not be editable")]
async fn should_not_be_editable(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).not().to_be_editable().await.map_err(StepError::from)?;
}

#[then("{string} should be in viewport")]
async fn should_be_in_viewport(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_in_viewport().await.map_err(StepError::from)?;
}

#[then("{string} should be attached")]
async fn should_be_attached(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_attached().await.map_err(StepError::from)?;
}

// --- CSS assertions ---

#[then("{string} should have CSS {string} with value {string}")]
async fn should_have_css(world: &mut BrowserWorld, selector: String, property: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_have_css(&property, expected.as_str())
    .await
    .map_err(StepError::from)?;
}

// --- Accessibility assertions ---

#[then("{string} should have role {string}")]
async fn should_have_role(world: &mut BrowserWorld, selector: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_have_role(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("{string} should have accessible name {string}")]
async fn should_have_accessible_name(world: &mut BrowserWorld, selector: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_have_accessible_name(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[then("{string} should have accessible description {string}")]
async fn should_have_accessible_description(world: &mut BrowserWorld, selector: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_have_accessible_description(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

// --- ID assertion ---

#[then("{string} should have id {string}")]
async fn should_have_id(world: &mut BrowserWorld, selector: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_have_id(expected.as_str())
    .await
    .map_err(StepError::from)?;
}
