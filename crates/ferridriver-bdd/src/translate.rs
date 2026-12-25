//! Translation layer: converts Gherkin features into ferridriver-test `TestPlan`.
//!
//! Each Feature becomes a `TestSuite`, each Scenario becomes a `TestCase`.
//! The test function for each scenario runs the BDD steps via the `StepRegistry`,
//! emitting step events through `TestInfo::begin_step()` for real-time reporting.

use std::sync::Arc;
use std::time::Duration;

use ferridriver_script::TEST_SKIP_SENTINEL;
use ferridriver_test::FixturePool;
use ferridriver_test::config::TestConfig;
use ferridriver_test::model::{
  AttachmentBody, EachHook, ExpectedStatus, Hooks, Prepare, ScopeLifetime, StepCategory, SuiteMode, SuiteScope,
  TestAnnotation, TestCase, TestFailure, TestFn, TestId, TestInfo, TestPlan, TestStatus, TestSuite,
};
use ferridriver_test::reporter::{ReporterEvent, RunHookOutcome};

use crate::executor::{ScenarioExecutor, StepEvent, StepObserver};
use crate::feature::FeatureSet;
use crate::hook::{Hook, HookPoint, HookRegistry};
use crate::messages::{Documents, HookDocument};
use crate::registry::StepRegistry;
use crate::scenario::{self, ScenarioExecution, ScenarioStatus, ScenarioStep, StepStatus};
use crate::snippet::SnippetStyle;
use crate::world::BrowserWorld;

/// Translate parsed Gherkin features into a `TestPlan` for the core test runner.
pub fn translate_features(
  feature_set: &FeatureSet,
  registry: &Arc<StepRegistry>,
  config: &TestConfig,
  options: &scenario::ExpandOptions,
) -> TestPlan {
  let mut suites = Vec::new();
  let run_scope = Arc::new(SuiteScope {
    key: "bdd run".into(),
    lifetime: ScopeLifetime::Worker,
    hooks: suite_hooks(registry, &HookReach::Run, config),
    ..SuiteScope::default()
  });

  let mut documents = Documents::default();
  let wanted = crate::messages::wanted(config);
  if wanted {
    documents.hooks(
      HOOK_KINDS
        .iter()
        .flat_map(|(point, kind)| hook_documents(registry, *point, kind)),
    );
  }

  for feature in &feature_set.features {
    let scenarios = scenario::expand_feature_with(feature, options);
    if scenarios.is_empty() {
      continue;
    }
    if wanted {
      documents.feature(feature, &scenarios);
      documents.definitions(registry, scenarios.iter());
      for scenario in &scenarios {
        let hooks = |point| {
          registry
            .hooks()
            .get(point, &scenario.tags)
            .into_iter()
            .map(Hook::id)
            .collect::<Vec<_>>()
        };
        let (before, after) = (hooks(HookPoint::BeforeScenario), hooks(HookPoint::AfterScenario));
        documents.test_case(scenario, registry, &before, &after, SnippetStyle::Rust);
      }
    }

    let feature_name = feature.feature.name.clone();
    let feature_path = feature.path.display().to_string();
    let feature_tags = feature
      .feature
      .tags
      .iter()
      .map(|tag| tag.name.clone())
      .collect::<Vec<_>>();
    let mode = suite_mode_from_tags(scenarios.iter().flat_map(|s| s.tags.iter().map(String::as_str)));
    let mut hooks = suite_hooks(registry, &HookReach::Feature(feature_tags), config);
    hooks.after_each.push(after_scenario_hook());

    let test_cases: Vec<TestCase> = scenarios
      .into_iter()
      .map(|s| translate_scenario(s, Arc::clone(registry), config))
      .collect();

    suites.push(TestSuite {
      name: feature_name.clone(),
      file: feature_path.clone(),
      tests: test_cases,
      annotations: Vec::new(),
      scope: Arc::new(SuiteScope {
        key: feature_path,
        label: feature_name,
        mode,
        hooks,
        parent: Some(Arc::clone(&run_scope)),
        ..SuiteScope::default()
      }),
    });
  }

  apply_scenario_order(&mut suites, &config.order);

  let total_tests = suites.iter().map(|s| s.tests.len()).sum();
  TestPlan {
    documents: documents.into_messages().into(),
    repetitions_expanded: false,
    suites,
    total_tests,
    shard: None,
    fully_parallel: config.fully_parallel,
  }
}

/// What the documents of a run call the hooks that have a name in Cucumber.
const HOOK_KINDS: [(HookPoint, &str); 6] = [
  (HookPoint::BeforeAll, "BEFORE_TEST_RUN"),
  (HookPoint::BeforeScenario, "BEFORE_TEST_CASE"),
  (HookPoint::BeforeStep, "BEFORE_TEST_STEP"),
  (HookPoint::AfterStep, "AFTER_TEST_STEP"),
  (HookPoint::AfterScenario, "AFTER_TEST_CASE"),
  (HookPoint::AfterAll, "AFTER_TEST_RUN"),
];

fn hook_documents<'a>(
  registry: &'a StepRegistry,
  point: HookPoint,
  kind: &'static str,
) -> impl Iterator<Item = HookDocument<'a>> {
  let hooks = registry.hooks().get_global(point).into_iter();
  hooks.map(move |hook| HookDocument {
    id: hook.id(),
    kind,
    name: None,
    tags: hook.tag_filter.as_ref().map(ToString::to_string),
    location: Some((hook.location.file.as_ref(), hook.location.line)),
  })
}

/// Put the scenarios in the order asked for: as written, `reverse`, or, within
/// each feature, `random` or `random:<seed>`.
pub(crate) fn apply_scenario_order(suites: &mut [TestSuite], order: &str) {
  if order == "reverse" {
    suites.reverse();
    for suite in suites {
      suite.tests.reverse();
    }
    return;
  }
  if !order.starts_with("random") {
    return;
  }
  let seed: u64 = if let Some(seed_str) = order.strip_prefix("random:") {
    seed_str.parse().unwrap_or_else(|_| {
      use std::hash::{Hash, Hasher};
      let mut hasher = std::collections::hash_map::DefaultHasher::new();
      seed_str.hash(&mut hasher);
      hasher.finish()
    })
  } else {
    std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map_or(42, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
  };
  tracing::info!("shuffling scenarios with seed {seed}");
  for suite in suites {
    fisher_yates_shuffle(&mut suite.tests, seed);
  }
}

/// What a scope's hooks run around.
#[derive(Clone)]
enum HookReach {
  Run,
  /// A feature with these tags.
  Feature(Vec<String>),
}

impl HookReach {
  fn hooks<'a>(&self, registry: &'a StepRegistry, point: HookPoint) -> Vec<&'a Hook> {
    match self {
      Self::Run => registry.hooks().of_run(point),
      Self::Feature(tags) => registry.hooks().of_feature(point, tags),
    }
  }
}

fn suite_hooks(registry: &Arc<StepRegistry>, reach: &HookReach, config: &TestConfig) -> Hooks {
  let of = |points: &[HookPoint]| {
    let hooks = points
      .iter()
      .filter_map(|point| suite_hook(registry, *point, reach, config));
    hooks.collect()
  };
  match reach {
    HookReach::Run => Hooks {
      before_all: of(&[HookPoint::BeforeAll]),
      after_all: of(&[HookPoint::AfterAll]),
      ..Hooks::default()
    },
    HookReach::Feature(_) => Hooks {
      before_all: of(&[HookPoint::BeforeAll, HookPoint::BeforeFeature]),
      after_all: of(&[HookPoint::AfterFeature, HookPoint::AfterAll]),
      ..Hooks::default()
    },
  }
}

/// The hooks of `point` within `reach`, or `None` when there are none, so
/// the runner opens no suite browser context where nothing runs.
fn suite_hook(
  registry: &Arc<StepRegistry>,
  point: HookPoint,
  reach: &HookReach,
  config: &TestConfig,
) -> Option<ferridriver_test::model::SuiteHookFn> {
  if reach.hooks(registry, point).is_empty() {
    return None;
  }
  let registry = Arc::clone(registry);
  let reach = reach.clone();
  let browser_config = Arc::new(config.browser.clone());
  Some(Arc::new(move |pool| {
    let registry = Arc::clone(&registry);
    let reach = reach.clone();
    let browser_config = Arc::clone(&browser_config);
    Box::pin(async move {
      let mut world = Box::pin(build_suite_world(pool, &browser_config)).await?;
      let observer = RunHookObserver::new(Arc::clone(world.test_info()));
      HookRegistry::run(point, &reach.hooks(&registry, point), &mut world, &observer)
        .await
        .map_err(TestFailure::from)
    })
  }))
}

/// The world a suite hook runs in. A suite pool holds no test, so there are
/// no per-test modifiers to read: the hook gets its own.
async fn build_suite_world(
  pool: FixturePool,
  browser_config: &ferridriver_test::config::BrowserConfig,
) -> Result<Box<BrowserWorld>, TestFailure> {
  let modifiers = Arc::new(ferridriver_test::model::TestModifiers::default());
  Box::pin(world_on(&pool, modifiers, browser_config)).await
}

async fn world_on(
  pool: &FixturePool,
  modifiers: Arc<ferridriver_test::model::TestModifiers>,
  browser_config: &ferridriver_test::config::BrowserConfig,
) -> Result<Box<BrowserWorld>, TestFailure> {
  let browser: Arc<ferridriver::Browser> = pool
    .get("browser")
    .await
    .map_err(|e| TestFailure::wrap("fixture 'browser' failed", &e))?;
  let page: ferridriver::Page = pool
    .get::<ferridriver::Page>("page")
    .await
    .map(Arc::unwrap_or_clone)
    .map_err(|e| TestFailure::wrap("fixture 'page' failed", &e))?;
  let context: Arc<ferridriver::context::BrowserContext> = pool
    .get("context")
    .await
    .map_err(|e| TestFailure::wrap("fixture 'context' failed", &e))?;
  let request: Arc<ferridriver::http_client::HttpClient> = pool
    .get("request")
    .await
    .map_err(|e| TestFailure::wrap("fixture 'request' failed", &e))?;
  let test_info: Arc<TestInfo> = pool
    .get("test_info")
    .await
    .map_err(|e| TestFailure::wrap("fixture 'test_info' failed", &e))?;

  Ok(Box::new(BrowserWorld::new(ferridriver_test::model::TestFixtures {
    browser,
    page,
    context,
    request,
    test_info,
    modifiers,
    browser_config: browser_config.clone(),
    bdd_args: None,
    bdd_data_table: None,
    bdd_doc_string: None,
  })))
}

/// Extract per-scenario retry override from `@retries:N` tags (playwright-bdd).
/// When repeated, the last valid `@retries:N` tag wins.
#[must_use]
pub fn scenario_retries(scenario: &ScenarioExecution) -> Option<u32> {
  let mut retries = None;
  for tag in &scenario.tags {
    if let Some(raw) = tag.strip_prefix("@retries:")
      && let Ok(n) = raw.parse::<u32>()
    {
      retries = Some(n);
    }
  }
  retries
}

/// Extract per-scenario timeout override from `@timeout:N` tags (milliseconds, playwright-bdd).
/// When repeated, the last valid `@timeout:N` tag wins.
#[must_use]
pub fn scenario_timeout(scenario: &ScenarioExecution) -> Option<Duration> {
  let mut timeout = None;
  for tag in &scenario.tags {
    if let Some(raw) = tag.strip_prefix("@timeout:")
      && let Ok(ms) = raw.parse::<u64>()
    {
      timeout = Some(Duration::from_millis(ms));
    }
  }
  timeout
}

/// Resolve suite execution mode from `@serial`, `@mode:serial`, `@mode:parallel`,
/// and `@mode:default` tags.
///
/// Returns `None` when no mode tag is present so callers can apply their default.
/// When multiple mode tags appear, the last one wins.
#[must_use]
pub fn suite_mode_from_tags<'a>(tags: impl IntoIterator<Item = &'a str>) -> Option<SuiteMode> {
  let mut mode = None;
  for tag in tags {
    match tag {
      "@serial" | "@mode:serial" => mode = Some(SuiteMode::Serial),
      "@mode:parallel" => mode = Some(SuiteMode::Parallel),
      "@mode:default" => mode = Some(SuiteMode::Ordered),
      _ => {},
    }
  }
  mode
}

/// Map `@use(key=value, ...)` tags to a Playwright-style `use` bag for
/// [`TestCase::use_options`] — the BDD analog of `test.use`. The worker
/// merges the bag over the config's context options BEFORE the
/// scenario's browser context is created, so creation-time options
/// (locale, timezoneId, userAgent, viewport scalars, ...) take effect
/// on every backend, including the ones whose web processes latch them
/// at spawn. Repeatable; later tags override earlier keys. A bare key
/// (`@use(hasTouch)`) means `true`; values parse as bool/number when
/// they look like one, else string.
#[must_use]
pub fn scenario_use_options(scenario: &ScenarioExecution) -> Option<serde_json::Value> {
  let mut map = serde_json::Map::new();
  for tag in &scenario.tags {
    let Some(body) = tag.strip_prefix("@use(").and_then(|s| s.strip_suffix(')')) else {
      continue;
    };
    for pair in body.split(',') {
      let pair = pair.trim();
      if pair.is_empty() {
        continue;
      }
      match pair.split_once('=') {
        Some((key, value)) => {
          map.insert(key.trim().to_string(), parse_use_value(value.trim()));
        },
        None => {
          map.insert(pair.to_string(), serde_json::Value::Bool(true));
        },
      }
    }
  }
  (!map.is_empty()).then_some(serde_json::Value::Object(map))
}

fn parse_use_value(raw: &str) -> serde_json::Value {
  match raw {
    "true" => serde_json::Value::Bool(true),
    "false" => serde_json::Value::Bool(false),
    _ => {
      if let Ok(n) = raw.parse::<i64>() {
        serde_json::Value::Number(n.into())
      } else if let Some(n) = raw.parse::<f64>().ok().and_then(serde_json::Number::from_f64) {
        serde_json::Value::Number(n)
      } else {
        serde_json::Value::String(raw.to_string())
      }
    },
  }
}

/// Translate a single scenario into a `TestCase`.
/// Map a scenario's Gherkin tags to core `TestAnnotation`s
/// (`@wip`/`@only`/`@skip(...)`/`@fixme(...)`/`@fail(...)`/`@slow(...)`
/// and `@key(value)` -> `Info`). Shared by the Rust-step and JS-step
/// translation paths.
#[must_use]
pub fn scenario_annotations(scenario: &ScenarioExecution) -> Vec<TestAnnotation> {
  let mut annotations: Vec<TestAnnotation> = Vec::with_capacity(scenario.tags.len() + 1);

  for tag in &scenario.tags {
    annotations.push(TestAnnotation::Tag(tag.clone()));

    match tag.as_str() {
      "@wip" | "@pending" => annotations.push(TestAnnotation::Skip {
        reason: Some("tagged @wip/@pending".to_string()),
        condition: None,
      }),
      "@only" => annotations.push(TestAnnotation::Only),
      "@skip" => annotations.push(TestAnnotation::Skip {
        reason: Some("tagged @skip".to_string()),
        condition: None,
      }),
      "@fixme" => annotations.push(TestAnnotation::Fixme {
        reason: Some("tagged @fixme".to_string()),
        condition: None,
      }),
      "@fail" => annotations.push(TestAnnotation::Fail {
        reason: Some("tagged @fail".to_string()),
        condition: None,
      }),
      "@slow" => annotations.push(TestAnnotation::Slow {
        reason: Some("tagged @slow".to_string()),
        condition: None,
      }),
      _ => {
        // Parameterised forms: `@kind(cond)` for the known kinds, then the
        // generic `@key(value)` -> Info for everything else.
        if let Some(cond) = tag.strip_prefix("@skip(").and_then(|s| s.strip_suffix(')')) {
          annotations.push(TestAnnotation::Skip {
            reason: Some(format!("tagged @skip({cond})")),
            condition: Some(cond.to_string()),
          });
        } else if let Some(cond) = tag.strip_prefix("@fixme(").and_then(|s| s.strip_suffix(')')) {
          annotations.push(TestAnnotation::Fixme {
            reason: Some(format!("tagged @fixme({cond})")),
            condition: Some(cond.to_string()),
          });
        } else if let Some(cond) = tag.strip_prefix("@fail(").and_then(|s| s.strip_suffix(')')) {
          annotations.push(TestAnnotation::Fail {
            reason: Some(format!("tagged @fail({cond})")),
            condition: Some(cond.to_string()),
          });
        } else if let Some(cond) = tag.strip_prefix("@slow(").and_then(|s| s.strip_suffix(')')) {
          annotations.push(TestAnnotation::Slow {
            reason: Some(format!("tagged @slow({cond})")),
            condition: Some(cond.to_string()),
          });
        } else if let Some(rest) = tag.strip_prefix('@').and_then(|r| r.strip_suffix(')'))
          && let Some((key, value)) = rest.split_once('(')
          && !matches!(key, "fixme" | "skip" | "fail" | "slow" | "only" | "use")
        {
          annotations.push(TestAnnotation::Info {
            type_name: key.to_string(),
            description: value.to_string(),
          });
        }
      },
    }
  }

  annotations
}

/// The test id of a scenario (or one row of an outline), the same for
/// every translation of it: a run, a dry run, a listing.
#[must_use]
pub fn scenario_id(scenario: &ScenarioExecution, line: Option<usize>) -> TestId {
  TestId {
    repeat_each_index: 0,
    file: scenario.feature_path.display().to_string(),
    // A `Rule` and a Scenario Outline are each a describe around what
    // they hold, the way `playwright-bdd` renders them — so a row's
    // title path is feature > [rule >] outline > row.
    suite: Some(
      std::iter::once(scenario.feature_name.clone())
        .chain(scenario.describe_path.iter().cloned())
        .collect::<Vec<_>>()
        .join("::"),
    ),
    name: scenario.name.clone(),
    line,
    // Gherkin locations are line-only; a column would be invented.
    column: None,
    root_path: None,
  }
}

/// Extract the scenario's 1-based source line from its `file:line`
/// location string.
#[must_use]
pub fn scenario_line(scenario: &ScenarioExecution) -> Option<usize> {
  scenario
    .location
    .rsplit_once(':')
    .and_then(|(_, l)| l.parse::<usize>().ok())
}

/// A scenario the runner has set up: what its phases share.
struct OpenScenario {
  world: tokio::sync::Mutex<Box<BrowserWorld>>,
  scenario: Arc<ScenarioExecution>,
  executor: ScenarioExecutor,
}

/// What an [`OpenScenario`] is kept under in its test's fixture pool.
const OPEN_SCENARIO: &str = "__bdd_scenario";

impl OpenScenario {
  fn observer(&self, world: &BrowserWorld) -> TestInfoObserver {
    TestInfoObserver {
      test_info: Arc::clone(world.test_info()),
      feature_path: self.scenario.feature_path.display().to_string(),
      open: std::sync::Mutex::new(None),
    }
  }

  async fn run(&self) -> Result<(), TestFailure> {
    let mut world = self.world.lock().await;
    let observer = self.observer(&world);
    let ran = self.executor.run_steps(&mut world, &self.scenario, &observer).await;
    if ran.unfinished {
      let test_info = world.test_info();
      test_info
        .non_retriable
        .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if ran.status() == ScenarioStatus::Skipped {
      let skipped = ran.steps.iter().find(|step| step.status == StepStatus::Skipped);
      let reason = skipped.and_then(|step| step.error.as_deref()).unwrap_or_default();
      return Err(TestFailure::msg(format!("{TEST_SKIP_SENTINEL}{reason}")));
    }
    match ran.error {
      Some(message) => Err(ran.origin.failure(message)),
      None => Ok(()),
    }
  }

  async fn run_after_hooks(&self) -> Result<(), TestFailure> {
    let mut world = self.world.lock().await;
    let observer = self.observer(&world);
    let ended = self
      .executor
      .run_after_hooks(&mut world, &self.scenario, &observer)
      .await;
    let test_info = Arc::clone(world.test_info());
    let passed = matches!(
      test_info.progress.status(),
      Some(TestStatus::Passed | TestStatus::Skipped)
    );
    if (ended.is_err() || !passed)
      && let Some(bytes) = self.executor.failure_screenshot(&world).await
    {
      attach_failure_screenshot(&test_info, bytes).await;
    }
    ended.map_err(TestFailure::msg)
  }
}

/// The `AfterScenario` hooks, as the runner's own: they run however the
/// scenario ended, and each is a step of its own.
fn after_scenario_hook() -> EachHook {
  EachHook {
    call: Arc::new(|pool, _| {
      Box::pin(async move {
        match pool.try_get_cached::<OpenScenario>(OPEN_SCENARIO) {
          Some(open) => open.run_after_hooks().await,
          None => Ok(()),
        }
      })
    }),
    reported: false,
  }
}

/// Written to disk so reporters clone a path, not the PNG bytes, and the UI
/// server can serve it with a download link.
async fn attach_failure_screenshot(test_info: &TestInfo, bytes: Vec<u8>) {
  let _ = std::fs::create_dir_all(&test_info.output_dir);
  let path = test_info
    .output_dir
    .join(format!("failure-screenshot-retry{}.png", test_info.retry));
  let body = match std::fs::write(&path, &bytes) {
    Ok(()) => AttachmentBody::Path(path),
    Err(_) => AttachmentBody::Bytes(bytes),
  };
  test_info
    .attach("failure-screenshot".to_string(), "image/png".to_string(), body)
    .await;
}

/// The world of a scenario, on its test's own fixtures.
async fn scenario_world(
  pool: &FixturePool,
  browser_config: &ferridriver_test::config::BrowserConfig,
) -> Result<Box<BrowserWorld>, TestFailure> {
  let modifiers = pool
    .get("__test_modifiers")
    .await
    .map_err(|e| TestFailure::wrap("fixture '__test_modifiers' failed", &e))?;
  Box::pin(world_on(pool, modifiers, browser_config)).await
}

fn translate_scenario(scenario: ScenarioExecution, registry: Arc<StepRegistry>, config: &TestConfig) -> TestCase {
  let step_timeout = Duration::from_millis(config.step_timeout());
  let screenshot_on_failure = config.screenshot_on_failure;
  let strict = config.strict;
  let browser_config = Arc::new(config.browser.clone());

  // Build the immutable TestCase metadata up front (borrows `scenario`),
  // then move the scenario into an Arc so the per-invocation closure shares
  // it via a cheap refcount bump instead of deep-cloning the step Vec.
  let annotations = scenario_annotations(&scenario);
  let use_options = scenario_use_options(&scenario);
  let retries = scenario_retries(&scenario);
  let timeout = scenario_timeout(&scenario);
  let line = scenario_line(&scenario);
  // The Gherkin facts a cucumber-json document quotes and the run never
  // reads. Carried as opaque metadata, so the core stays domain-free.
  let metadata = serde_json::to_value(&scenario.source).ok();
  let id = scenario_id(&scenario, line);
  let scenario = Arc::new(scenario);

  let executor = ScenarioExecutor::new(registry, step_timeout, strict, screenshot_on_failure);
  let prepare: TestFn = Arc::new(move |pool: FixturePool| {
    let scenario = Arc::clone(&scenario);
    let executor = executor.clone();
    let browser_config = Arc::clone(&browser_config);
    Box::pin(async move {
      let open = OpenScenario {
        world: tokio::sync::Mutex::new(Box::pin(scenario_world(&pool, &browser_config)).await?),
        scenario,
        executor,
      };
      pool.inject(OPEN_SCENARIO, Arc::new(open));
      Ok(())
    })
  });
  let test_fn: TestFn = Arc::new(|pool: FixturePool| {
    Box::pin(async move {
      let open: Arc<OpenScenario> = pool.get(OPEN_SCENARIO).await?;
      open.run().await
    })
  });

  TestCase {
    option_fixtures: None,
    id,
    prepare: Some(Prepare {
      before_hooks: prepare,
      before_body: None,
    }),
    test_fn,
    fixture_requests: vec![
      "browser".to_string(),
      "context".to_string(),
      "page".to_string(),
      "test_info".to_string(),
      "request".to_string(),
    ],
    annotations,
    timeout,
    retries: retries.map(Into::into),
    expected_status: ExpectedStatus::Pass,
    use_options,
    metadata,
  }
}

// ── TestInfo observer ───────────────────────────────────────────────────────

/// Observer that bridges `ScenarioExecutor` step events to `TestInfo` for
/// the test runner's real-time reporting pipeline. Steps are LIVE
/// boundaries: `on_step_start` opens the `TestInfo` step (streaming
/// `StepStarted` to reporters and making the step's trace span the
/// recorder's current parent so the handler's protocol actions nest
/// under it), `on_step` closes it with the outcome. Steps skipped
/// after a failure never start; they get a zero-duration boundary at
/// `on_step` time.
struct TestInfoObserver {
  test_info: Arc<TestInfo>,
  feature_path: String,
  open: std::sync::Mutex<Option<ferridriver_test::model::StepHandle>>,
}

impl TestInfoObserver {
  fn step_metadata(step: &ScenarioStep, text: &str) -> serde_json::Value {
    serde_json::json!({
      "bdd_keyword": step.keyword.trim(),
      "bdd_text": text,
      "bdd_line": step.line,
      "bdd_arguments": step.cucumber_arguments(),
      "bdd_step": step.id,
    })
  }

  fn step_location(&self, step: &ScenarioStep) -> ferridriver_test::model::StepLocation {
    ferridriver_test::model::StepLocation::new(self.feature_path.clone(), u32::try_from(step.line).unwrap_or(0))
  }

  fn take_open(&self) -> Option<ferridriver_test::model::StepHandle> {
    self
      .open
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .take()
  }
}

impl StepObserver for TestInfoObserver {
  fn on_hook_start<'a>(
    &'a self,
    hook: &'a Hook,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    Box::pin(async move {
      let location = ferridriver_test::model::StepLocation::new(hook.location.file.to_string(), hook.location.line);
      let mut handle = self
        .test_info
        .begin_step_at(hook_title(hook.point), StepCategory::Hook, Some(location))
        .await;
      handle.metadata = Some(serde_json::json!({ "bdd_hook": hook.id() }));
      *self.open.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
    })
  }

  fn on_hook<'a>(
    &'a self,
    _hook: &'a Hook,
    error: Option<String>,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    if let Some(handle) = self.take_open() {
      handle.end(error);
    }
    Box::pin(std::future::ready(()))
  }

  fn on_step_start<'a>(
    &'a self,
    step: &'a ScenarioStep,
    text: &'a str,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    Box::pin(async move {
      let title = format!("{}{}", step.keyword, text);
      let mut handle = self
        .test_info
        .begin_step_at(&title, StepCategory::TestStep, Some(self.step_location(step)))
        .await;
      handle.metadata = Some(Self::step_metadata(step, text));
      *self.open.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
    })
  }

  fn on_step<'a>(
    &'a self,
    event: StepEvent<'a>,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    Box::pin(async move {
      let mut handle = if let Some(handle) = self.take_open() {
        handle
      } else {
        // Skipped before starting (a previous step failed): open the
        // boundary now so the step still shows up everywhere.
        let title = format!("{}{}", event.step.keyword, event.text);
        let mut handle = self
          .test_info
          .begin_step_at(&title, StepCategory::TestStep, Some(self.step_location(event.step)))
          .await;
        handle.metadata = Some(Self::step_metadata(event.step, event.text));
        handle
      };
      if let Some(metadata) = &mut handle.metadata {
        metadata["bdd_status"] = serde_json::json!(event.result.status.message());
      }
      match event.result.status {
        StepStatus::Passed => handle.end(None),
        StepStatus::Failed | StepStatus::Ambiguous => handle.end(event.result.error.clone()),
        StepStatus::Skipped => handle.skip(event.result.error.clone()),
        StepStatus::Pending | StepStatus::Undefined => handle.pending(event.result.error.clone()),
      }
    })
  }
}

/// The title of a hook in a report.
const fn hook_title(point: HookPoint) -> &'static str {
  match point {
    HookPoint::BeforeAll => "BeforeAll hook",
    HookPoint::AfterAll => "AfterAll hook",
    HookPoint::BeforeFeature => "BeforeFeature hook",
    HookPoint::AfterFeature => "AfterFeature hook",
    HookPoint::BeforeScenario => "Before hook",
    HookPoint::AfterScenario => "After hook",
    HookPoint::BeforeStep => "BeforeStep hook",
    HookPoint::AfterStep => "AfterStep hook",
  }
}

/// Reports the hooks that run once around a feature or the run.
struct RunHookObserver {
  test_info: Arc<TestInfo>,
  started: std::sync::Mutex<(std::time::SystemTime, std::time::Instant)>,
}

impl RunHookObserver {
  fn new(test_info: Arc<TestInfo>) -> Self {
    let now = (std::time::SystemTime::now(), std::time::Instant::now());
    Self {
      test_info,
      started: std::sync::Mutex::new(now),
    }
  }

  fn started(&self) -> std::sync::MutexGuard<'_, (std::time::SystemTime, std::time::Instant)> {
    self.started.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
  }
}

impl StepObserver for RunHookObserver {
  fn on_step<'a>(
    &'a self,
    _event: StepEvent<'a>,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    Box::pin(std::future::ready(()))
  }

  fn on_hook_start<'a>(
    &'a self,
    _hook: &'a Hook,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    *self.started() = (std::time::SystemTime::now(), std::time::Instant::now());
    Box::pin(std::future::ready(()))
  }

  fn on_hook<'a>(
    &'a self,
    hook: &'a Hook,
    error: Option<String>,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    let (start_time, started) = *self.started();
    if let Some(bus) = &self.test_info.event_bus {
      bus.emit(ReporterEvent::RunHookFinished(Arc::new(RunHookOutcome {
        hook_id: hook.id(),
        project: self.test_info.project_name().unwrap_or_default(),
        worker_id: self.test_info.worker_index,
        error,
        start_time,
        duration: started.elapsed(),
        attachments: Vec::new(),
      })));
    }
    Box::pin(std::future::ready(()))
  }
}

/// What a run says about a step no definition matches: the step, the
/// nearest definitions, and a snippet that would implement it.
#[must_use]
pub fn undefined_step_message(step: &ScenarioStep, text: &str, suggestions: &[String]) -> String {
  undefined_step_message_with_style(step, None, text, suggestions, crate::snippet::SnippetStyle::Rust)
}

/// Like [`undefined_step_message`], generating the snippet in the requested
/// [`SnippetStyle`](crate::snippet::SnippetStyle) and resolving `And`/`But`/`*`
/// from `prev_keyword`.
#[must_use]
pub fn undefined_step_message_with_style(
  step: &ScenarioStep,
  prev_keyword: Option<&str>,
  text: &str,
  suggestions: &[String],
  style: crate::snippet::SnippetStyle,
) -> String {
  use std::fmt::Write as _;
  let keyword = step.keyword.trim();
  let snippet = crate::snippet::generate_snippet_for_style(
    keyword,
    prev_keyword,
    text,
    step.table.is_some(),
    step.docstring.is_some(),
    style,
  );
  let mut msg = format!("undefined step: \"{text}\"");
  if !suggestions.is_empty() {
    msg.push_str("\n  did you mean:");
    for s in suggestions {
      let _ = write!(msg, "\n    - {s}");
    }
  }
  let _ = write!(msg, "\n\n  You can implement this step with:\n\n{snippet}");
  msg
}

/// What a run says about a step more than one definition matches.
#[must_use]
pub fn ambiguous_step_message(text: &str, matches: &[crate::step::StepLocation], expressions: &[String]) -> String {
  use std::fmt::Write as _;
  let mut msg = format!("ambiguous step: \"{text}\" matched {} definitions:", matches.len());
  for (i, (loc, expr)) in matches.iter().zip(expressions.iter()).enumerate() {
    let _ = write!(msg, "\n  {}. {} ({})", i + 1, expr, loc);
  }
  msg
}

/// Deterministic Fisher-Yates shuffle using a simple splitmix64 PRNG.
fn fisher_yates_shuffle<T>(items: &mut [T], seed: u64) {
  let len = items.len();
  if len <= 1 {
    return;
  }

  let mut state = seed;
  for i in (1..len).rev() {
    // splitmix64 step
    state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;

    let j = usize::try_from(z % (i as u64 + 1)).unwrap_or(i);
    items.swap(i, j);
  }
}

#[cfg(test)]
mod use_options_tests {
  use super::*;

  fn scenario_with_tags(tags: &[&str]) -> ScenarioExecution {
    ScenarioExecution {
      feature_name: "f".to_string(),
      feature_path: std::path::PathBuf::from("f.feature"),
      name: "s".to_string(),
      tags: tags.iter().map(|t| (*t).to_string()).collect(),
      location: "f.feature:1".to_string(),
      ..Default::default()
    }
  }

  #[test]
  fn use_tag_maps_to_use_options_bag() {
    let s = scenario_with_tags(&["@use(locale=de-DE)"]);
    assert_eq!(scenario_use_options(&s), Some(serde_json::json!({"locale": "de-DE"})));
  }

  #[test]
  fn use_tag_parses_types_and_merges_repeats() {
    let s = scenario_with_tags(&[
      "@use(locale=de-DE, hasTouch, deviceScaleFactor=2)",
      "@use(offline=false)",
      "@use(locale=fr-FR)",
    ]);
    assert_eq!(
      scenario_use_options(&s),
      Some(serde_json::json!({
        "locale": "fr-FR",
        "hasTouch": true,
        "deviceScaleFactor": 2,
        "offline": false,
      }))
    );
  }

  #[test]
  fn non_use_tags_produce_no_bag() {
    let s = scenario_with_tags(&["@smoke", "@skip(firefox)"]);
    assert_eq!(scenario_use_options(&s), None);
  }

  #[test]
  fn use_tag_is_not_an_info_annotation() {
    let s = scenario_with_tags(&["@use(locale=de-DE)"]);
    let annotations = scenario_annotations(&s);
    assert!(
      !annotations
        .iter()
        .any(|a| matches!(a, TestAnnotation::Info { type_name, .. } if type_name == "use")),
      "@use must not leak into Info annotations: {annotations:?}"
    );
  }

  #[test]
  fn retries_timeout_and_mode_special_tags() {
    let s = scenario_with_tags(&["@retries:2", "@timeout:15000", "@mode:serial"]);
    assert_eq!(scenario_retries(&s), Some(2));
    assert_eq!(scenario_timeout(&s), Some(Duration::from_secs(15)));
    assert_eq!(
      suite_mode_from_tags(s.tags.iter().map(String::as_str)),
      Some(SuiteMode::Serial)
    );

    assert_eq!(suite_mode_from_tags(["@serial"]), Some(SuiteMode::Serial));
    assert_eq!(suite_mode_from_tags(["@mode:parallel"]), Some(SuiteMode::Parallel));
    assert_eq!(suite_mode_from_tags(["@mode:default"]), Some(SuiteMode::Ordered));
    assert_eq!(suite_mode_from_tags(["@smoke"]), None);

    // Invalid numeric tags are ignored rather than panicking.
    let invalid = scenario_with_tags(&["@retries:abc", "@timeout:-5"]);
    assert_eq!(scenario_retries(&invalid), None);
    assert_eq!(scenario_timeout(&invalid), None);
  }
}
