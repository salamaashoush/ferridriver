//! Core test model types: `TestId`, `TestCase`, `TestSuite`, `TestPlan`, `TestOutcome`,
//! `TestInfo`, `TestStep`, `SuiteMode`.

mod info;
mod outcome;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::fixture::FixturePool;

pub use ferrijs_test::model::{
  HookOwner, HookPhase, HookRegistration, HookScope, ShardInfo, StepCategory, StepLocation, StepStatus, SuiteMode,
  TestId, TestStep, hex_prefix, nest_steps,
};
pub use info::{OpenStep, OpenSteps, RecordedStep, StepHandle, TestInfo, TestOutput};
pub use outcome::{
  Attachment, AttachmentBody, Context, ExpectedStatus, IntoTestResult, TestAnnotation, TestFailure, TestModifiers,
  TestOutcome, TestOutcomeKind, TestStatus, outcome_kind,
};
#[doc(hidden)]
pub use outcome::{caller_frame, suite_frame};

// ── Test Function ──

/// The async test body: takes a fixture pool, returns success or failure.
/// Uses `Arc` so tests can be re-dispatched for retries and repeatEach.
pub type TestFn =
  Arc<dyn Fn(FixturePool) -> Pin<Box<dyn Future<Output = Result<(), TestFailure>> + Send>> + Send + Sync>;

// ── Test Case ──

/// Sets up fixtures and answers the `use` options they stand for, as one
/// JSON object keyed like `use`.
pub type OptionsFn = Arc<
  dyn Fn(FixturePool) -> Pin<Box<dyn Future<Output = Result<serde_json::Value, TestFailure>> + Send>> + Send + Sync,
>;

/// A single test case with metadata and body.
#[derive(Clone)]
pub struct TestCase {
  pub id: TestId,
  pub test_fn: TestFn,
  /// Fixture names this test requests (drives DAG resolution).
  pub fixture_requests: Vec<String>,
  /// Annotations: skip, slow, fixme, tags.
  pub annotations: Vec<TestAnnotation>,
  /// Per-test timeout override.
  pub timeout: Option<Duration>,
  /// Per-test retry override.
  pub retries: Option<crate::config::Retries>,
  /// Expected status (for `test.fail()` annotation).
  pub expected_status: ExpectedStatus,
  /// Per-test fixture overrides from `test.use()`. Merged with global config by the worker.
  pub use_options: Option<serde_json::Value>,
  /// Sets up the test's own versions of the built-in options, such as a
  /// `storageState` a fixture makes, before a context is made from them.
  pub option_fixtures: Option<OptionsFn>,
  /// Arbitrary metadata for a domain the core does not model — the same
  /// role [`TestStep::metadata`] plays for a step. A BDD scenario
  /// carries its Gherkin source here (keywords, descriptions, tag
  /// lines) so the cucumber-json reporter can quote them without the
  /// runner learning what Gherkin is.
  pub metadata: Option<serde_json::Value>,
}

/// The `use` keys that say what a worker and its browser are, as
/// Playwright's worker-scoped options do.
const WORKER_OPTIONS: &[&str] = &[
  "browserName",
  "channel",
  "connectOptions",
  "defaultBrowserType",
  "headless",
  "launchOptions",
  "screenshot",
  "trace",
  "video",
];

impl TestCase {
  /// What the test's own `use` says about its worker. Tests that differ
  /// here cannot share one.
  #[must_use]
  pub fn worker_options(&self) -> Option<serde_json::Value> {
    let used = self.use_options.as_ref()?.as_object()?;
    let options: serde_json::Map<_, _> = WORKER_OPTIONS
      .iter()
      .filter_map(|key| Some(((*key).to_string(), used.get(*key)?.clone())))
      .collect();
    (!options.is_empty()).then_some(serde_json::Value::Object(options))
  }
}

// ── Test Suite ──

/// A group of tests (maps to `test.describe` / `#[cfg(test)] mod`).
#[derive(Clone)]
pub struct TestSuite {
  pub name: String,
  pub file: String,
  pub tests: Vec<TestCase>,
  pub hooks: Hooks,
  /// Suite-level annotations (applied to all children).
  pub annotations: Vec<TestAnnotation>,
  /// Execution mode for this suite.
  pub mode: SuiteMode,
  /// The serial scope a serial suite belongs to, named by its describe
  /// path within the file (empty for a file-level `describe.configure
  /// ({ mode: 'serial' })`). A `describe` nested in a serial one is a
  /// suite of its own but not a group of its own: every suite of one
  /// file naming the same scope runs as one group, on one worker. `None`
  /// makes a serial suite its own scope.
  pub serial_scope: Option<String>,
}

impl TestSuite {
  /// The scope label this suite's serial group is named by, or `None`
  /// when its tests schedule independently.
  #[must_use]
  pub fn serial_label(&self) -> Option<&str> {
    (self.mode != SuiteMode::Parallel).then(|| self.serial_scope.as_deref().unwrap_or(&self.name))
  }

  /// The machine-independent name of this suite's serial group under
  /// `project`: the config-root-relative file, then the scope. `None`
  /// for a parallel suite.
  #[must_use]
  pub fn group_key(&self, project: &str) -> Option<String> {
    let label = self.serial_label()?;
    let file = self
      .tests
      .first()
      .map_or(self.file.as_str(), |test| test.id.anchored_file());
    let mut key = String::new();
    if !project.is_empty() {
      use std::fmt::Write as _;
      let _ = write!(key, "[{project}] ");
    }
    key.push_str(file);
    if !label.is_empty() {
      key.push_str(" > ");
      key.push_str(label);
    }
    Some(key)
  }
}

/// Lifecycle hooks attached to a suite.
#[derive(Clone, Default)]
pub struct Hooks {
  /// Runs once per suite per worker (no test context).
  pub before_all: Vec<SuiteHookFn>,
  /// Runs once per suite per worker on teardown (no test context).
  pub after_all: Vec<SuiteHookFn>,
  /// Runs before each test (receives test info with tags, name, step API).
  pub before_each: Vec<HookFn>,
  /// Runs after each test, even on failure (receives test info).
  pub after_each: Vec<HookFn>,
}

/// Suite-scoped hook (`before_all` / `after_all`). Receives only the fixture pool.
/// Runs once per suite per worker, no test context available.
pub type SuiteHookFn =
  Arc<dyn Fn(FixturePool) -> Pin<Box<dyn Future<Output = Result<(), TestFailure>> + Send>> + Send + Sync>;

/// Test-scoped hook (`before_each` / `after_each`). Receives fixture pool + `TestInfo`.
/// `TestInfo` provides access to test tags, name, step API, and event bus.
pub type HookFn = Arc<
  dyn Fn(FixturePool, Arc<TestInfo>) -> Pin<Box<dyn Future<Output = Result<(), TestFailure>> + Send>> + Send + Sync,
>;

/// Programmatic suite-level hooks supplied by the test author at runtime.
///
/// Lives separately from `TestConfig` because the closure types close over
/// runtime fixture and failure values defined in this crate, which cannot be
/// expressed in the data-only `ferridriver-config` schema.
#[derive(Clone, Default)]
pub struct TestHooks {
  /// Hooks invoked once per run, before any test and after `webServer`.
  pub global_setup_fns: Vec<SuiteHookFn>,
  /// Hooks invoked once per run, after all tests finish. They run after a
  /// failed setup as well.
  pub global_teardown_fns: Vec<SuiteHookFn>,
}

impl std::fmt::Debug for TestHooks {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("TestHooks")
      .field("global_setup_fns", &format!("[{} fn(s)]", self.global_setup_fns.len()))
      .field(
        "global_teardown_fns",
        &format!("[{} fn(s)]", self.global_teardown_fns.len()),
      )
      .finish()
  }
}

// ── Test Plan ──

/// The full test plan after discovery + filtering + sharding.
#[derive(Clone, Default)]
pub struct TestPlan {
  /// Cloned and filtered execution plans must not expand repetitions again.
  pub repetitions_expanded: bool,
  pub suites: Vec<TestSuite>,
  /// Total test count (after filtering, before retry expansion).
  pub total_tests: usize,
  /// Shard info if sharding is active.
  pub shard: Option<ShardInfo>,
}

impl TestPlan {
  /// Record every test's file relative to `root`, the config root, so
  /// its stable id and group key are the same from any working directory
  /// and on any machine. Front-ends call this once on the plan they build.
  pub fn anchor(&mut self, root: &std::path::Path) {
    let root = crate::identity::comparable_path(root);
    for suite in &mut self.suites {
      for test in &mut suite.tests {
        test.id.root_path = Some(crate::identity::relative_to(&root, &test.id.file));
      }
    }
  }

  pub(crate) fn expand_repetitions(&mut self, count: u32) {
    if self.repetitions_expanded {
      return;
    }
    self.repetitions_expanded = true;
    let count = count.max(1);
    let original_suites = self.suites.len();
    for repeat_each_index in 1..count {
      for index in 0..original_suites {
        let mut suite = self.suites[index].clone();
        for test in &mut suite.tests {
          test.id.repeat_each_index = repeat_each_index;
        }
        self.suites.push(suite);
      }
    }
    self.total_tests = self.suites.iter().map(|suite| suite.tests.len()).sum();
  }
}

// ── Plan Builder ──

/// Suite metadata for plan building.
pub struct SuiteDef {
  /// Suite ID (e.g. `"file::SuiteName"`). Must match `TestCase.id.suite`.
  pub id: String,
  pub name: String,
  pub file: String,
  pub mode: SuiteMode,
  /// See [`TestSuite::serial_scope`].
  pub serial_scope: Option<String>,
}

/// Hook registration for plan building.
pub struct HookDef {
  /// Suite ID this hook belongs to. Empty string = root/default suite.
  pub suite_id: String,
  pub kind: HookKind,
}

/// Hook kind with the associated callback.
pub enum HookKind {
  BeforeAll(SuiteHookFn),
  AfterAll(SuiteHookFn),
  BeforeEach(HookFn),
  AfterEach(HookFn),
}

/// Builds a `TestPlan` from flat test cases, suite definitions, and hooks.
///
/// Groups tests by `TestCase.id.suite`, attaches hooks to matching suites,
/// and respects suite mode (parallel/serial). This is the single place
/// where suite→test→hook association happens — callers (NAPI, CLI, macros)
/// just register flat data.
pub struct TestPlanBuilder {
  tests: Vec<TestCase>,
  suites: Vec<SuiteDef>,
  hooks: Vec<HookDef>,
}

impl Default for TestPlanBuilder {
  fn default() -> Self {
    Self::new()
  }
}

impl TestPlanBuilder {
  #[must_use]
  pub fn new() -> Self {
    Self {
      tests: Vec::new(),
      suites: Vec::new(),
      hooks: Vec::new(),
    }
  }

  pub fn add_test(&mut self, test: TestCase) {
    self.tests.push(test);
  }

  pub fn add_suite(&mut self, suite: SuiteDef) {
    self.suites.push(suite);
  }

  pub fn add_hook(&mut self, hook: HookDef) {
    self.hooks.push(hook);
  }

  /// Consume the builder and produce a `TestPlan`.
  ///
  /// Tests are grouped by `id.suite` (matching `SuiteDef.id`).
  /// Tests without a suite go into a default parallel suite.
  /// Hooks are attached to their matching suite by `suite_id`.
  #[must_use]
  pub fn build(self) -> TestPlan {
    use rustc_hash::FxHashMap;

    // Index suite metadata by ID.
    let suite_meta: FxHashMap<String, (String, String, SuiteMode, Option<String>)> = self
      .suites
      .into_iter()
      .map(|s| (s.id, (s.name, s.file, s.mode, s.serial_scope)))
      .collect();

    // Group tests by suite key, suites in the order their first test was
    // added: the dispatcher queues them in plan order, and Playwright runs
    // files in discovery order and tests in declaration order.
    let mut grouped: Vec<(String, Vec<TestCase>)> = Vec::new();
    let mut position: FxHashMap<String, usize> = FxHashMap::default();
    for tc in self.tests {
      let key = tc.id.suite.clone().unwrap_or_default();
      let index = *position.entry(key.clone()).or_insert_with(|| {
        grouped.push((key, Vec::new()));
        grouped.len() - 1
      });
      grouped[index].1.push(tc);
    }

    // Build hooks per suite.
    let mut hook_map: FxHashMap<String, Hooks> = FxHashMap::default();
    for h in self.hooks {
      let hooks = hook_map.entry(h.suite_id).or_default();
      match h.kind {
        HookKind::BeforeAll(f) => hooks.before_all.push(f),
        HookKind::AfterAll(f) => hooks.after_all.push(f),
        HookKind::BeforeEach(f) => hooks.before_each.push(f),
        HookKind::AfterEach(f) => hooks.after_each.push(f),
      }
    }

    // Assemble suites.
    let mut plan_suites: Vec<TestSuite> = Vec::new();
    let mut total = 0usize;

    for (suite_key, tests) in grouped {
      total += tests.len();
      let (name, file, mode, serial_scope) = if suite_key.is_empty() {
        ("tests".to_string(), String::new(), SuiteMode::Parallel, None)
      } else if let Some((n, f, m, scope)) = suite_meta.get(&suite_key) {
        (n.clone(), f.clone(), *m, scope.clone())
      } else {
        // Suite ID exists on tests but no SuiteDef was registered — use defaults.
        (suite_key.clone(), String::new(), SuiteMode::Parallel, None)
      };
      let hooks = hook_map.remove(&suite_key).unwrap_or_default();
      plan_suites.push(TestSuite {
        name,
        file,
        tests,
        hooks,
        annotations: Vec::new(),
        mode,
        serial_scope,
      });
    }

    TestPlan {
      repetitions_expanded: false,
      suites: plan_suites,
      total_tests: total,
      shard: None,
    }
  }
}

// ── Unified Fixtures ──

/// Unified fixture bag for test/step/hook callbacks.
///
/// E2E tests and hooks get browser/page/context/request/testInfo.
/// BDD steps additionally get `args/data_table/doc_string`.
/// BDD hooks get the E2E fields with BDD fields as None.
#[derive(Clone)]
pub struct TestFixtures {
  pub browser: Arc<ferridriver::Browser>,
  pub page: Arc<ferridriver::Page>,
  pub context: Arc<ferridriver::context::ContextRef>,
  pub request: Arc<ferridriver::http_client::HttpClient>,
  pub test_info: Arc<TestInfo>,
  pub modifiers: Arc<TestModifiers>,
  pub browser_config: crate::config::BrowserConfig,
  // BDD fields (None for E2E tests/hooks)
  pub bdd_args: Option<Vec<serde_json::Value>>,
  pub bdd_data_table: Option<Vec<Vec<String>>>,
  pub bdd_doc_string: Option<String>,
}
