//! Variable management step definitions.

use crate::step::StepError;
use ferridriver_bdd_macros::{step, then, when};

#[step("I set variable {string} to {string}")]
async fn set_variable(world: &mut BrowserWorld, name: String, value: String) {
  world.set_var(name, value);
}

#[when("I store the text of {string} as {string}")]
async fn store_text(world: &mut BrowserWorld, selector: String, var_name: String) {
  let text = super::selector_locator(world, &selector)?
    .text_content()
    .await
    .map_err(|e| StepError::wrap(format!("get text of \"{selector}\""), &e))?
    .unwrap_or_default();

  world.set_var(var_name, text);
}

#[when("I store the value of {string} as {string}")]
async fn store_value(world: &mut BrowserWorld, selector: String, var_name: String) {
  let value = super::selector_locator(world, &selector)?
    .input_value()
    .await
    .map_err(|e| StepError::wrap(format!("get value of \"{selector}\""), &e))?;

  world.set_var(var_name, value);
}

#[then("variable {string} should equal {string}")]
async fn variable_should_equal(world: &mut BrowserWorld, name: String, expected: String) {
  let actual = world
    .var(&name)
    .ok_or_else(|| StepError::from(format!("variable \"{name}\" is not set")))?;
  if actual != expected {
    return Err(StepError {
      message: format!("expected variable \"{name}\" to equal {expected:?}, got {actual:?}"),
      diff: Some((expected, actual.to_string())),
      pending: false,
      skipped: false,
    });
  }
}
