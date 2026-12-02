//! Wait step definitions using proper APIs (expect auto-retry, locator `wait_for`).

use std::time::Duration;

use crate::step::StepError;
use ferridriver_bdd_macros::{step, when};
use ferridriver_test::expect::{POLL_INTERVALS, expect};

#[step("I wait {int} millisecond(s)")]
async fn wait_ms(_world: &mut BrowserWorld, ms: i64) {
  let ms = u64::try_from(ms).map_err(|_| StepError::from(format!("cannot wait {ms} milliseconds")))?;
  tokio::time::sleep(Duration::from_millis(ms)).await;
}

#[step("I wait {int} second(s)")]
async fn wait_seconds(_world: &mut BrowserWorld, seconds: i64) {
  let seconds = u64::try_from(seconds).map_err(|_| StepError::from(format!("cannot wait {seconds} seconds")))?;
  tokio::time::sleep(Duration::from_secs(seconds)).await;
}

#[step("I wait for {string}")]
async fn wait_for_selector(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_attached().await.map_err(StepError::from)?;
}

#[step("I wait for {string} to contain {string}")]
async fn wait_for_text(world: &mut BrowserWorld, selector: String, expected: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator)
    .to_contain_text(expected.as_str())
    .await
    .map_err(StepError::from)?;
}

#[step("I wait for {string} to be visible")]
async fn wait_for_visible(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_visible().await.map_err(StepError::from)?;
}

#[step("I wait for {string} to be hidden")]
async fn wait_for_hidden(world: &mut BrowserWorld, selector: String) {
  let locator = super::selector_locator(world, &selector)?;
  expect(&locator).to_be_hidden().await.map_err(StepError::from)?;
}

#[when("I wait for the page to load")]
async fn wait_for_page_load(world: &mut BrowserWorld) {
  world
    .page()?
    .wait_for_load_state(Some("load"))
    .await
    .map_err(|e| StepError::wrap("wait for page load", &e))?;
}

#[when("I wait for load state {string}")]
async fn wait_for_load_state(world: &mut BrowserWorld, state: String) {
  match state.as_str() {
    "load" | "domcontentloaded" | "networkidle" => {},
    _ => {
      return Err(StepError::from(format!(
        "unknown load state \"{state}\" (expected \"load\", \"domcontentloaded\", or \"networkidle\")"
      )));
    },
  }
  world
    .page()?
    .wait_for_load_state(Some(&state))
    .await
    .map_err(|e| StepError::wrap(format!("wait for load state \"{state}\""), &e))?;
}

#[when("I wait for URL to contain {string}")]
async fn wait_for_url_to_contain(world: &mut BrowserWorld, expected: String) {
  expect(world.page()?)
    .to_contain_url(&expected)
    .await
    .map_err(StepError::from)?;
}

/// Retry an assertion step until it passes or the timeout is reached.
/// Example: `Then within 5 seconds, "h1" should have text "Hello"`
///
/// Reuses the live `BrowserWorld` across retry attempts so variables, typed
/// state (active frame, dialogs, intercepted requests, API responses),
/// `feature_dir`, data tables, and docstrings are preserved.
#[step(regex = r#"^within (\d+) seconds?, (.+)$"#)]
async fn within_seconds(
  world: &mut BrowserWorld,
  timeout_secs: String,
  inner_step: String,
  table: Option<&DataTable>,
  docstring: Option<&str>,
) {
  let timeout_secs: u64 = timeout_secs
    .parse()
    .map_err(|e| StepError::from(format!("invalid timeout: {e}")))?;

  let timeout = Duration::from_secs(timeout_secs);
  let registry = world
    .registry_arc()
    .ok_or_else(|| StepError::from("step registry not available for retry step"))?;

  // Pre-match the inner step once to validate it exists.
  let step_match = registry
    .find_match(&inner_step)
    .map_err(|e| StepError::from(format!("inner step not found: {e}")))?;
  let handler = std::sync::Arc::clone(&step_match.def.handler);
  let params = step_match.params;

  if timeout.is_zero() {
    handler(world, params, table, docstring).await?;
    return Ok(());
  }

  let deadline = tokio::time::Instant::now() + timeout;
  let mut attempt = 0_usize;
  let mut last_err: Option<StepError> = None;

  loop {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    match tokio::time::timeout(remaining, handler(world, params.clone(), table, docstring)).await {
      Ok(Ok(())) => break,
      Ok(Err(err)) => {
        if err.is_pending() || err.is_skipped() {
          return Err(err);
        }
        last_err = Some(err);
      },
      Err(_) => {
        let err =
          last_err.unwrap_or_else(|| StepError::from(format!("step \"{inner_step}\" timed out after {timeout_secs}s")));
        return Err(StepError {
          message: format!("{} (timed out after {timeout_secs}s)", err.message),
          ..err
        });
      },
    }

    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
      let err =
        last_err.unwrap_or_else(|| StepError::from(format!("step \"{inner_step}\" timed out after {timeout_secs}s")));
      return Err(StepError {
        message: format!("{} (timed out after {timeout_secs}s)", err.message),
        ..err
      });
    }

    let delay_ms = POLL_INTERVALS
      .get(attempt)
      .copied()
      .or_else(|| POLL_INTERVALS.last().copied())
      .unwrap_or(250);
    attempt = attempt.saturating_add(1);
    let sleep_for = Duration::from_millis(delay_ms).min(remaining);
    if !sleep_for.is_zero() {
      ferridriver::abort::sleep(sleep_for).await;
    }
    if ferridriver::abort::current().is_some_and(|s| s.is_aborted()) {
      return Err(StepError::from("step aborted"));
    }
  }
}
