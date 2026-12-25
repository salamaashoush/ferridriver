//! `BrowserWorld`: shared scenario state with fixtures, variables, and typed extensions.

use std::any::{Any, TypeId};
use std::sync::Arc;

use rustc_hash::FxHashMap;

use ferridriver::Page;
use ferridriver::context::BrowserContext;

/// Shared mutable state for a single BDD scenario.
///
/// Holds the unified `TestFixtures` from the core runner, plus scenario-specific
/// state (variables, typed extensions, registry). Built-in steps access page/context
/// via delegate methods; NAPI step handlers access the full `TestFixtures` directly.
pub struct BrowserWorld {
  fixtures: Option<ferridriver_test::model::TestFixtures>,
  test_info: Arc<ferridriver_test::model::TestInfo>,
  modifiers: Arc<ferridriver_test::model::TestModifiers>,
  browser_config: ferridriver_test::config::BrowserConfig,
  request: Arc<ferridriver::http_client::HttpClient>,
  vars: FxHashMap<String, String>,
  state: FxHashMap<TypeId, Box<dyn Any + Send + Sync>>,
  registry: Option<Arc<crate::registry::StepRegistry>>,
  feature_dir: Option<std::path::PathBuf>,
}

impl BrowserWorld {
  /// Create a new world from the unified test fixtures.
  #[must_use]
  pub fn new(fixtures: ferridriver_test::model::TestFixtures) -> Self {
    Self {
      test_info: Arc::clone(&fixtures.test_info),
      modifiers: Arc::clone(&fixtures.modifiers),
      browser_config: fixtures.browser_config.clone(),
      request: Arc::clone(&fixtures.request),
      fixtures: Some(fixtures),
      vars: FxHashMap::default(),
      state: FxHashMap::default(),
      registry: None,
      feature_dir: None,
    }
  }

  #[must_use]
  pub fn without_browser(
    test_info: Arc<ferridriver_test::model::TestInfo>,
    request: Arc<ferridriver::http_client::HttpClient>,
    browser_config: ferridriver_test::config::BrowserConfig,
  ) -> Self {
    Self::without_browser_with_modifiers(
      test_info,
      request,
      browser_config,
      Arc::new(ferridriver_test::model::TestModifiers::default()),
    )
  }

  /// Create a world without browser fixtures, sharing live `TestModifiers`
  /// with the test worker so runtime `skip()` / `slow()` / `fail()` calls take effect.
  #[must_use]
  pub fn without_browser_with_modifiers(
    test_info: Arc<ferridriver_test::model::TestInfo>,
    request: Arc<ferridriver::http_client::HttpClient>,
    browser_config: ferridriver_test::config::BrowserConfig,
    modifiers: Arc<ferridriver_test::model::TestModifiers>,
  ) -> Self {
    Self {
      fixtures: None,
      test_info,
      request,
      browser_config,
      modifiers,
      vars: FxHashMap::default(),
      state: FxHashMap::default(),
      registry: None,
      feature_dir: None,
    }
  }

  #[must_use]
  pub fn modifiers(&self) -> &Arc<ferridriver_test::model::TestModifiers> {
    &self.modifiers
  }

  /// Access the unified test fixtures.
  ///
  /// # Errors
  ///
  /// When the scenario did not request browser fixtures.
  pub fn fixtures(&self) -> Result<&ferridriver_test::model::TestFixtures, crate::step::StepError> {
    self
      .fixtures
      .as_ref()
      .ok_or_else(|| crate::step::StepError::from("scenario did not request browser fixtures".to_string()))
  }

  /// Mutable access to the unified test fixtures.
  ///
  /// # Errors
  ///
  /// When the scenario did not request browser fixtures.
  pub fn fixtures_mut(&mut self) -> Result<&mut ferridriver_test::model::TestFixtures, crate::step::StepError> {
    self
      .fixtures
      .as_mut()
      .ok_or_else(|| crate::step::StepError::from("scenario did not request browser fixtures".to_string()))
  }

  // ── Delegate accessors (used by built-in steps) ──

  /// # Errors
  ///
  /// When the scenario did not request browser fixtures.
  pub fn page(&self) -> Result<&Page, crate::step::StepError> {
    Ok(&self.fixtures()?.page)
  }

  /// Replace the active page Arc entirely (used for tab switching).
  ///
  /// # Errors
  ///
  /// When the scenario did not request browser fixtures.
  pub fn set_page(&mut self, page: Page) -> Result<(), crate::step::StepError> {
    self.fixtures_mut()?.page = page;
    Ok(())
  }

  /// # Errors
  ///
  /// When the scenario did not request browser fixtures.
  pub fn context(&self) -> Result<&BrowserContext, crate::step::StepError> {
    Ok(&self.fixtures()?.context)
  }

  /// # Errors
  ///
  /// When the scenario did not request browser fixtures.
  pub fn browser(&self) -> Result<&ferridriver::Browser, crate::step::StepError> {
    Ok(&self.fixtures()?.browser)
  }

  #[must_use]
  pub fn request(&self) -> &ferridriver::http_client::HttpClient {
    &self.request
  }

  /// Clone the underlying `Arc<HttpClient>` handle for API requests.
  #[must_use]
  pub fn request_arc(&self) -> Arc<ferridriver::http_client::HttpClient> {
    Arc::clone(&self.request)
  }

  #[must_use]
  pub fn test_info(&self) -> &Arc<ferridriver_test::model::TestInfo> {
    &self.test_info
  }

  #[must_use]
  pub fn browser_config(&self) -> &ferridriver_test::config::BrowserConfig {
    &self.browser_config
  }

  // ── Scenario variables ──

  #[must_use]
  pub fn vars(&self) -> &FxHashMap<String, String> {
    &self.vars
  }

  pub fn vars_mut(&mut self) -> &mut FxHashMap<String, String> {
    &mut self.vars
  }

  pub fn var(&self, name: &str) -> Option<&str> {
    self.vars.get(name).map(String::as_str)
  }

  pub fn set_var(&mut self, name: impl Into<String>, value: impl Into<String>) {
    self.vars.insert(name.into(), value.into());
  }

  // ── Typed state extensions ──

  #[must_use]
  pub fn get_state<T: Send + Sync + 'static>(&self) -> Option<&T> {
    self.state.get(&TypeId::of::<T>())?.downcast_ref()
  }

  pub fn get_state_mut<T: Send + Sync + 'static>(&mut self) -> Option<&mut T> {
    self.state.get_mut(&TypeId::of::<T>())?.downcast_mut()
  }

  pub fn set_state<T: Send + Sync + 'static>(&mut self, val: T) {
    self.state.insert(TypeId::of::<T>(), Box::new(val));
  }

  pub fn take_state<T: Send + Sync + 'static>(&mut self) -> Option<T> {
    self
      .state
      .remove(&TypeId::of::<T>())
      .and_then(|b| b.downcast().ok())
      .map(|b| *b)
  }

  // ── Registry + feature dir ──

  pub fn set_registry(&mut self, registry: Arc<crate::registry::StepRegistry>) {
    self.registry = Some(registry);
  }

  pub fn set_feature_dir(&mut self, dir: std::path::PathBuf) {
    self.feature_dir = Some(dir);
  }

  /// Clear scenario-specific state between runs. Fixtures are preserved.
  pub fn reset_scenario_state(&mut self) {
    self.vars.clear();
    self.state.clear();
    self.feature_dir = None;
  }

  #[must_use]
  pub fn resolve_fixture_path(&self, relative: &str) -> std::path::PathBuf {
    if let Some(dir) = &self.feature_dir {
      dir.join(relative)
    } else {
      std::path::PathBuf::from(relative)
    }
  }

  /// Resolve a relative path for writing artifacts that should NOT be
  /// committed (saved storage state, screenshot dumps, recording files).
  /// Anchors against the per-test `TestInfo::output_dir` so steps
  /// like `I save the storage state to "foo.json"` land under
  /// `test-results/...` instead of polluting the feature-file dir.
  ///
  /// Reads should use [`Self::resolve_io_path`], which tries the
  /// output dir first (round-trips within a scenario) and falls back
  /// to the feature dir (committed fixtures).
  #[must_use]
  pub fn resolve_output_path(&self, relative: &str) -> std::path::PathBuf {
    self.test_info.output_dir.join(relative)
  }

  /// Resolve a relative path for read+write round-trips: try the test
  /// output dir first (so a `save → load` within one scenario reads
  /// what was just written), fall back to the feature dir for
  /// committed fixtures.
  #[must_use]
  pub fn resolve_io_path(&self, relative: &str) -> std::path::PathBuf {
    let out = self.resolve_output_path(relative);
    if out.exists() {
      return out;
    }
    self.resolve_fixture_path(relative)
  }

  #[must_use]
  pub fn registry_arc(&self) -> Option<Arc<crate::registry::StepRegistry>> {
    self.registry.clone()
  }

  pub async fn attach(&self, name: &str, content_type: &str, data: Vec<u8>) {
    self
      .test_info
      .attach_to_step(
        name.to_string(),
        content_type.to_string(),
        ferridriver_test::model::AttachmentBody::Bytes(data),
        self.test_info.running_step(),
      )
      .await;
  }

  pub async fn log(&self, text: &str) {
    self
      .attach("log", "text/x.cucumber.log+plain", text.as_bytes().to_vec())
      .await;
  }

  /// Attach a URI link (`text/uri-list`), matching Cucumber's `World.link(url, title?)`.
  pub async fn link(&self, url: &str, title: Option<&str>) {
    let name = title.unwrap_or(url);
    self.attach(name, "text/uri-list", url.as_bytes().to_vec()).await;
  }

  /// # Errors
  ///
  /// When the world has no registry, no single definition matches `text`, or the step fails.
  pub async fn run_step(&mut self, text: &str) -> Result<(), crate::step::StepError> {
    let registry = self
      .registry
      .clone()
      .ok_or_else(|| crate::step::StepError::from("step composition requires registry (internal error)"))?;
    let step_match = registry
      .find_match(text)
      .map_err(|e| crate::step::StepError::from(e.to_string()))?;
    (step_match.def.handler)(self, step_match.params, None, None).await
  }

  #[must_use]
  pub fn interpolate(&self, text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();

    while let Some(c) = chars.next() {
      if c == '$' {
        if chars.peek() == Some(&'$') {
          chars.next();
          result.push('$');
        } else {
          let mut name = String::new();
          while let Some(&nc) = chars.peek() {
            if nc.is_alphanumeric() || nc == '_' {
              name.push(nc);
              chars.next();
            } else {
              break;
            }
          }
          if let Some(val) = self.vars.get(&name) {
            result.push_str(val);
          } else {
            result.push('$');
            result.push_str(&name);
          }
        }
      } else {
        result.push(c);
      }
    }

    result
  }
}
