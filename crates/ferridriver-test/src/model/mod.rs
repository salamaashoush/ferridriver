//! Core test model types: `TestId`, `TestCase`, `TestSuite`, `TestPlan`, `TestOutcome`,
//! `TestInfo`, `TestStep`, `SuiteMode`.

mod info;
mod outcome;
mod scope;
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
pub use info::{AttemptProgress, OpenStep, OpenSteps, RecordedStep, StepHandle, TestInfo, TestOutput};
pub use outcome::{
  Attachment, AttachmentBody, Context, ExpectedStatus, IntoTestResult, TestAnnotation, TestFailure, TestModifiers,
  TestOutcome, TestOutcomeKind, TestStatus, outcome_kind,
};
#[doc(hidden)]
pub use outcome::{caller_frame, suite_frame};
pub use scope::{EachHook, Grouping, Hooks, ScopeLifetime, SuiteScope};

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

/// What a host makes for a test on the test's own budget.
#[derive(Clone)]
pub struct Prepare {
  /// Runs before the `beforeEach` hooks, and registers its own teardown on
  /// the pool.
  pub before_hooks: TestFn,
  /// Runs after them, for what only the body needs.
  pub before_body: Option<TestFn>,
}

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
  /// Makes what the test's hooks and body run in, for a host that keeps it
  /// outside the fixture pool.
  pub prepare: Option<Prepare>,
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
  /// Suite-level annotations (applied to all children).
  pub annotations: Vec<TestAnnotation>,
  /// What the tests are declared in.
  pub scope: Arc<SuiteScope>,
}

impl TestSuite {
  /// The machine-independent name of what this suite's tests run with under
  /// `project`: the config-root-relative file, then the scope. `None` when
  /// each of them schedules on its own.
  #[must_use]
  pub fn group_key(&self, project: &str, fully_parallel: bool) -> Option<String> {
    let label = match self.scope.grouping(fully_parallel) {
      Grouping::File => "",
      Grouping::Scope(scope) => &scope.label,
      Grouping::SharedHooks | Grouping::Alone => return None,
    };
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
  /// The project's `fullyParallel`: whether the tests of a file that says
  /// nothing about it may run at once.
  pub fully_parallel: bool,
  /// What the plan was made of, as Cucumber Messages, for the reports that
  /// quote it. Empty unless one of this run does.
  pub documents: std::sync::Arc<[serde_json::Value]>,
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
#[derive(Default)]
pub struct SuiteDef {
  /// Suite ID (e.g. `"file::SuiteName"`), which hooks, child suites and
  /// tests refer to.
  pub id: String,
  /// The suite around this one, defined before it.
  pub parent: Option<String>,
  pub name: String,
  /// See [`SuiteScope::label`].
  pub label: String,
  pub file: String,
  /// `None` to follow the suite around it.
  pub mode: Option<SuiteMode>,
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
/// Links each suite to the one around it, so that a hook reaches the tests
/// of every suite inside the one it is declared in. This is the single place
/// where that happens; callers just register flat data.
#[derive(Default)]
pub struct TestPlanBuilder {
  tests: Vec<(String, TestCase)>,
  suites: Vec<SuiteDef>,
  hooks: Vec<HookDef>,
}

impl TestPlanBuilder {
  #[must_use]
  pub fn new() -> Self {
    Self::default()
  }

  /// Add a test to the suite its id names.
  pub fn add_test(&mut self, test: TestCase) {
    self.tests.push((test.id.suite.clone().unwrap_or_default(), test));
  }

  /// Add a test to the suite defined as `suite_id`, for a front end that has
  /// two suites of one name.
  pub fn add_test_in(&mut self, suite_id: impl Into<String>, test: TestCase) {
    self.tests.push((suite_id.into(), test));
  }

  pub fn add_suite(&mut self, suite: SuiteDef) {
    self.suites.push(suite);
  }

  pub fn add_hook(&mut self, hook: HookDef) {
    self.hooks.push(hook);
  }

  /// Consume the builder and produce a `TestPlan`.
  ///
  /// A test whose suite was never defined goes into one of its own.
  #[must_use]
  pub fn build(self) -> TestPlan {
    use rustc_hash::FxHashMap;

    let mut hook_map: FxHashMap<String, Hooks> = FxHashMap::default();
    for h in self.hooks {
      let hooks = hook_map.entry(h.suite_id).or_default();
      match h.kind {
        HookKind::BeforeAll(f) => hooks.before_all.push(f),
        HookKind::AfterAll(f) => hooks.after_all.push(f),
        HookKind::BeforeEach(f) => hooks.before_each.push(f.into()),
        HookKind::AfterEach(f) => hooks.after_each.push(f.into()),
      }
    }

    let mut defined: FxHashMap<String, (String, String, Arc<SuiteScope>)> = FxHashMap::default();
    for def in self.suites {
      let parent = def.parent.as_ref().and_then(|id| defined.get(id));
      let scope = Arc::new(SuiteScope {
        hooks: hook_map.remove(&def.id).unwrap_or_default(),
        parent: parent.map(|(_, _, scope)| Arc::clone(scope)),
        key: def.id.clone(),
        label: def.label,
        mode: def.mode,
        lifetime: ScopeLifetime::default(),
      });
      defined.insert(def.id, (def.name, def.file, scope));
    }

    // Suites in the order their first test was added: the dispatcher queues
    // them in plan order, and Playwright runs files in discovery order and
    // tests in declaration order.
    let mut suites: Vec<TestSuite> = Vec::new();
    let mut position: FxHashMap<String, usize> = FxHashMap::default();
    let total_tests = self.tests.len();
    for (key, test) in self.tests {
      let index = *position.entry(key).or_insert_with_key(|key| {
        let (name, file, scope) = defined.get(key).cloned().unwrap_or_else(|| {
          let scope = SuiteScope {
            hooks: hook_map.remove(key).unwrap_or_default(),
            key: key.clone(),
            label: key.clone(),
            ..SuiteScope::default()
          };
          let name = if key.is_empty() { "tests" } else { key };
          (name.to_string(), String::new(), Arc::new(scope))
        });
        suites.push(TestSuite {
          name,
          file,
          tests: Vec::new(),
          annotations: Vec::new(),
          scope,
        });
        suites.len() - 1
      });
      suites[index].tests.push(test);
    }

    TestPlan {
      suites,
      total_tests,
      ..TestPlan::default()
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
  pub page: ferridriver::Page,
  pub context: Arc<ferridriver::context::BrowserContext>,
  pub request: Arc<ferridriver::http_client::HttpClient>,
  pub test_info: Arc<TestInfo>,
  pub modifiers: Arc<TestModifiers>,
  pub browser_config: crate::config::BrowserConfig,
  // BDD fields (None for E2E tests/hooks)
  pub bdd_args: Option<Vec<serde_json::Value>>,
  pub bdd_data_table: Option<Vec<Vec<String>>>,
  pub bdd_doc_string: Option<String>,
}
