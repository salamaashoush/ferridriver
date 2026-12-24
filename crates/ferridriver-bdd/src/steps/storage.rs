//! LocalStorage/SessionStorage step definitions.

use crate::step::StepError;
use crate::world::BrowserWorld;
use ferridriver_bdd_macros::{step, then, when};
use ferridriver_test::expect::expect_poll;

/// The step's text as the page function's argument, never spliced into its
/// source, so no value can end the string it would sit in.
fn strings(values: &[&str]) -> Result<ferridriver::protocol::SerializedArgument, StepError> {
  ferridriver::protocol::argument_from_serde(values).map_err(|e| StepError::wrap("serialize the step's values", &e))
}

async fn assert_storage_equals(
  world: &BrowserWorld,
  storage_obj: &'static str,
  key: &str,
  expected: &str,
) -> Result<(), StepError> {
  let page = world.page()?.clone();
  let arg = strings(&[key])?;
  let expr = format!("([key]) => {storage_obj}.getItem(key)");
  expect_poll(move || {
    let p = page.clone();
    let arg = arg.clone();
    let expr = expr.clone();
    async move {
      p.evaluate_serialized(&expr, arg, Some(true))
        .await
        .ok()
        .and_then(|val| val.as_str().map(str::to_string))
    }
  })
  .to_equal(Some(expected.to_string()))
  .await
  .map_err(StepError::from)
}

#[when("I set local storage {string} to {string}")]
async fn set_local_storage(world: &mut BrowserWorld, key: String, value: String) {
  world
    .page()?
    .evaluate_serialized(
      "([key, value]) => localStorage.setItem(key, value)",
      strings(&[&key, &value])?,
      Some(true),
    )
    .await
    .map_err(|e| StepError::wrap(format!("set localStorage \"{key}\""), &e))?;
}

#[when("I remove local storage {string}")]
async fn remove_local_storage(world: &mut BrowserWorld, key: String) {
  world
    .page()?
    .evaluate_serialized("([key]) => localStorage.removeItem(key)", strings(&[&key])?, Some(true))
    .await
    .map_err(|e| StepError::wrap(format!("remove localStorage \"{key}\""), &e))?;
}

#[step("I clear local storage")]
async fn clear_local_storage(world: &mut BrowserWorld) {
  world
    .page()?
    .evaluate_serialized(
      "localStorage.clear()",
      ferridriver::protocol::SerializedArgument::default(),
      None,
    )
    .await
    .map_err(|e| StepError::wrap("clear localStorage", &e))?;
}

#[when("I set session storage {string} to {string}")]
async fn set_session_storage(world: &mut BrowserWorld, key: String, value: String) {
  world
    .page()?
    .evaluate_serialized(
      "([key, value]) => sessionStorage.setItem(key, value)",
      strings(&[&key, &value])?,
      Some(true),
    )
    .await
    .map_err(|e| StepError::wrap(format!("set sessionStorage \"{key}\""), &e))?;
}

#[when("I remove session storage {string}")]
async fn remove_session_storage(world: &mut BrowserWorld, key: String) {
  world
    .page()?
    .evaluate_serialized(
      "([key]) => sessionStorage.removeItem(key)",
      strings(&[&key])?,
      Some(true),
    )
    .await
    .map_err(|e| StepError::wrap(format!("remove sessionStorage \"{key}\""), &e))?;
}

#[step("I clear session storage")]
async fn clear_session_storage(world: &mut BrowserWorld) {
  world
    .page()?
    .evaluate_serialized(
      "sessionStorage.clear()",
      ferridriver::protocol::SerializedArgument::default(),
      None,
    )
    .await
    .map_err(|e| StepError::wrap("clear sessionStorage", &e))?;
}

#[then("local storage {string} should equal {string}")]
async fn local_storage_should_equal(world: &mut BrowserWorld, key: String, expected: String) {
  assert_storage_equals(world, "localStorage", &key, &expected).await?;
}

#[then("session storage {string} should equal {string}")]
async fn session_storage_should_equal(world: &mut BrowserWorld, key: String, expected: String) {
  assert_storage_equals(world, "sessionStorage", &key, &expected).await?;
}

// ── Storage State save/load (Playwright auth pattern) ──────────────────

#[step("I save the storage state to {string}")]
async fn save_storage_state(world: &mut BrowserWorld, file_path: String) {
  // Writes go to the per-test output dir, not the feature/source-tree
  // path. Previously this used `resolve_fixture_path` which anchored
  // against the feature dir, so `save … "mocks/cookie-state.json"`
  // overwrote checked-in fixtures during a normal run.
  let path = world.resolve_output_path(&file_path);
  let state = world
    .page()?
    .storage_state()
    .await
    .map_err(|e| StepError::wrap("save storage state", &e))?;

  let json =
    serde_json::to_string_pretty(&state).map_err(|e| StepError::from(format!("serialize storage state: {e}")))?;

  if let Some(parent) = path.parent() {
    std::fs::create_dir_all(parent).map_err(|e| StepError::from(format!("create dir for {}: {e}", path.display())))?;
  }
  std::fs::write(&path, json)
    .map_err(|e| StepError::from(format!("write storage state to {}: {e}", path.display())))?;
}

#[step("I load the storage state from {string}")]
async fn load_storage_state(world: &mut BrowserWorld, file_path: String) {
  // Read order: per-test output dir first (a `save → load` round-trip
  // within one scenario reads what was just written), then the feature
  // dir (committed fixtures).
  let path = world.resolve_io_path(&file_path);
  let json = std::fs::read_to_string(&path)
    .map_err(|e| StepError::from(format!("read storage state from {}: {e}", path.display())))?;

  let state: serde_json::Value =
    serde_json::from_str(&json).map_err(|e| StepError::from(format!("parse storage state: {e}")))?;

  world
    .page()?
    .set_storage_state(&state)
    .await
    .map_err(|e| StepError::wrap("load storage state", &e))?;
}
