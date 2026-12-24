//! Interaction step definitions: click, fill, type, hover, drag, scroll, select, check.

use crate::step::StepError;
use ferridriver::options::Role;
use ferridriver_bdd_macros::when;

#[when("I click {string}")]
async fn click(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .click()
    .await
    .map_err(|e| StepError::wrap(format!("click \"{selector}\""), &e))?;
}

#[when("I double click {string}")]
async fn double_click(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .dblclick()
    .await
    .map_err(|e| StepError::wrap(format!("double click \"{selector}\""), &e))?;
}

#[when("I right click {string}")]
async fn right_click(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .right_click()
    .await
    .map_err(|e| StepError::wrap(format!("right click \"{selector}\""), &e))?;
}

#[when("I fill {string} with {string}")]
async fn fill(world: &mut BrowserWorld, selector: String, value: String) {
  super::selector_locator(world, &selector)?
    .fill(&value)
    .await
    .map_err(|e| StepError::wrap(format!("fill \"{selector}\" with \"{value}\""), &e))?;
}

#[when("I clear {string}")]
async fn clear(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .clear()
    .await
    .map_err(|e| StepError::wrap(format!("clear \"{selector}\""), &e))?;
}

#[when("I type {string} into {string}")]
async fn type_into(world: &mut BrowserWorld, text: String, selector: String) {
  super::selector_locator(world, &selector)?
    .type_text(&text)
    .await
    .map_err(|e| StepError::wrap(format!("type \"{text}\" into \"{selector}\""), &e))?;
}

#[when("I hover over {string}")]
async fn hover(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .hover()
    .await
    .map_err(|e| StepError::wrap(format!("hover \"{selector}\""), &e))?;
}

#[when("I focus on {string}")]
async fn focus(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .focus()
    .await
    .map_err(|e| StepError::wrap(format!("focus \"{selector}\""), &e))?;
}

#[when("I select {string} from {string}")]
async fn select_option(world: &mut BrowserWorld, value: String, selector: String) {
  // Playwright's plain-string selectOption: the option's value or its label.
  super::selector_locator(world, &selector)?
    .select_option(ferridriver::options::SelectOptionValue::by_value_or_label(
      value.clone(),
    ))
    .await
    .map_err(|e| StepError::wrap(format!("select \"{value}\" from \"{selector}\""), &e))?;
}

#[when("I check {string}")]
async fn check(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .check()
    .await
    .map_err(|e| StepError::wrap(format!("check \"{selector}\""), &e))?;
}

#[when("I uncheck {string}")]
async fn uncheck(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .uncheck()
    .await
    .map_err(|e| StepError::wrap(format!("uncheck \"{selector}\""), &e))?;
}

#[when("I scroll down")]
async fn scroll_down(world: &mut BrowserWorld) {
  world
    .page()?
    .evaluate_serialized(
      "window.scrollBy(0, 500)",
      ferridriver::protocol::SerializedArgument::default(),
      None,
    )
    .await
    .map_err(|e| StepError::wrap("scroll down", &e))?;
}

#[when("I scroll up")]
async fn scroll_up(world: &mut BrowserWorld) {
  world
    .page()?
    .evaluate_serialized(
      "window.scrollBy(0, -500)",
      ferridriver::protocol::SerializedArgument::default(),
      None,
    )
    .await
    .map_err(|e| StepError::wrap("scroll up", &e))?;
}

#[when("I scroll to {string}")]
async fn scroll_to(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .scroll_into_view_if_needed()
    .await
    .map_err(|e| StepError::wrap(format!("scroll to \"{selector}\""), &e))?;
}

#[when("I drag {string} to {string}")]
async fn drag(world: &mut BrowserWorld, source: String, target: String) {
  let target_locator = super::selector_locator(world, &target)?;
  super::selector_locator(world, &source)?
    .drag_to(&target_locator)
    .await
    .map_err(|e| StepError::wrap(format!("drag \"{source}\" to \"{target}\""), &e))?;
}

#[when("I click the first {string}")]
async fn click_first(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .first()
    .click()
    .await
    .map_err(|e| StepError::wrap(format!("click first \"{selector}\""), &e))?;
}

#[when("I click the last {string}")]
async fn click_last(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .last()
    .click()
    .await
    .map_err(|e| StepError::wrap(format!("click last \"{selector}\""), &e))?;
}

#[when("I click the {int}th {string}")]
async fn click_nth(world: &mut BrowserWorld, n: i64, selector: String) {
  let idx = super::non_negative(n, "an element index")?;
  let idx = i32::try_from(idx).map_err(|_| StepError::from(format!("{n} is out of range for an element index")))?;
  super::selector_locator(world, &selector)?
    .nth(idx)
    .click()
    .await
    .map_err(|e| StepError::wrap(format!("click {n}th \"{selector}\""), &e))?;
}

#[when("I tap {string}")]
async fn tap_element(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .tap()
    .await
    .map_err(|e| StepError::wrap(format!("tap \"{selector}\""), &e))?;
}

#[when("I blur {string}")]
async fn blur(world: &mut BrowserWorld, selector: String) {
  super::selector_locator(world, &selector)?
    .blur()
    .await
    .map_err(|e| StepError::wrap(format!("blur \"{selector}\""), &e))?;
}

// ── Semantic Playwright locator steps ──────────────────────────────────

#[when("I click the {string} button")]
async fn click_button(world: &mut BrowserWorld, name: String) {
  let strict = world.page()?.strict_selectors();
  super::target_frame(world)?
    .get_by_role(Role::Button)
    .name(name.as_str())
    .into_locator()
    .strict(strict)
    .click()
    .await
    .map_err(|e| StepError::wrap(format!("click the \"{name}\" button"), &e))?;
}

#[when("I click the {string} link")]
async fn click_link(world: &mut BrowserWorld, name: String) {
  let strict = world.page()?.strict_selectors();
  super::target_frame(world)?
    .get_by_role(Role::Link)
    .name(name.as_str())
    .into_locator()
    .strict(strict)
    .click()
    .await
    .map_err(|e| StepError::wrap(format!("click the \"{name}\" link"), &e))?;
}

#[when("I fill the {string} field with {string}")]
async fn fill_field(world: &mut BrowserWorld, label: String, value: String) {
  let strict = world.page()?.strict_selectors();
  let frame = super::target_frame(world)?;
  let by_label = frame.get_by_label(label.as_str()).into_locator();
  let by_placeholder = frame.get_by_placeholder(label.as_str()).into_locator();
  by_label
    .or(&by_placeholder)
    .strict(strict)
    .fill(&value)
    .await
    .map_err(|e| StepError::wrap(format!("fill the \"{label}\" field with \"{value}\""), &e))?;
}
