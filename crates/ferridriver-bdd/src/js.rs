//! JavaScript step definitions driven by the shared `QuickJS` engine.
//!
//! `ferridriver-script` owns the VM and every binding (`page`,
//! `locator`, ...); this module loads cucumber-js and `playwright-bdd`
//! `.js`/`.ts` step files into that VM as ES modules (so shared
//! `import './helpers.js'` works) and drives them from the Rust BDD core
//! (`feature`/`scenario`/`filter`/`registry`). No matching, outline
//! expansion or tag logic lives here.
//!
//! A scenario runs against one object that is both the cucumber World
//! and the test's fixture bag: this module decides which `test.extend`
//! chain it resolves from (the union of what its matched steps and
//! applicable hooks were bound to, via
//! `ferridriver_test::fixture_graph::dominant_fixture_set`) and which
//! names to set up (what those bodies destructured), then hands both to
//! `begin_scenario`. The step registry is per-VM JavaScript state, so
//! one engine session is created per `ferridriver-test` worker:
//! scenarios run in parallel across workers, each VM driving its own
//! scenarios, and a `{ scope: "worker" }` fixture is shared by every
//! scenario that worker runs.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, OnceLock, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use dashmap::DashMap;
use ferridriver_script::bindings::bdd::{
  PickleStepArg, WorkerHookWorld, set_default_timeout_if_unset, set_worker_hook_world,
};
use ferridriver_script::bindings::registry::AttachmentQueue;
use ferridriver_script::{
  BlockArg, CompiledBundle, CompiledBundleExt as _, HookArg, InMemoryVars, JsArg, RunContext, ScenarioSpec,
  ScriptAttachment, ScriptEngineConfig, Session, StepOutcome, TEST_SKIP_SENTINEL, VmHandle, begin_scenario,
  bundle_and_compile, collect_registry, end_scenario, eval_bundle, invoke_hook, invoke_step, is_source_file,
};
use ferridriver_test::FixturePool;
use ferridriver_test::fixture_graph::dominant_fixture_set;
use ferridriver_test::host::{InfoBridge, TestWorldData, static_annotation_pairs};
use ferridriver_test::model::{
  Attachment, AttachmentBody, EachHook, StepHandle, TestFailure, TestFixtures, TestInfo, TestModifiers, TestStatus,
};
use ferridriver_test::reporter::{EventBus, ReporterEvent, RunHookOutcome};
use tokio::sync::OnceCell;

use crate::feature::{FeatureSet, ParsedFeature};
use crate::filter::TagExpression;
use crate::messages::{Documents, HookDocument};
use crate::param_type::CustomParamType;
use crate::registry::StepRegistry;
use crate::scenario::{ScenarioExecution, ScenarioStep, StepStatus};
use crate::snippet::SnippetStyle;
use crate::step::{MatchError, StepError, StepFixtures, StepHandler, StepKind, StepLocation, StepMatch, StepParam};
use crate::world::BrowserWorld;

const JS_STEP_LOCATION: &str = "<js-step>";

const DEFAULT_STEP_GLOBS: &[&str] = &[
  "steps/**/*.js",
  "steps/**/*.ts",
  "step_definitions/**/*.js",
  "step_definitions/**/*.ts",
];

/// Typed world state carrying the currently executing step into
/// [`js_step_handler`] so `invoke_step` updates `$step.title` in-place
/// without an extra VM round-trip.
struct CurrentStep {
  title: String,
  /// Its table is written before its doc string.
  table_first: bool,
}

/// Status of one step in a JS-driven scenario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsStepStatus {
  Passed,
  Failed(String),
  Skipped,
  Undefined(String),
  /// More than one definition matches it.
  Ambiguous(String),
  Pending,
}

impl JsStepStatus {
  /// What Cucumber calls it, the worst of several being the last here.
  const fn kind(&self) -> StepStatus {
    match self {
      Self::Passed => StepStatus::Passed,
      Self::Failed(_) => StepStatus::Failed,
      Self::Skipped => StepStatus::Skipped,
      Self::Undefined(_) => StepStatus::Undefined,
      Self::Ambiguous(_) => StepStatus::Ambiguous,
      Self::Pending => StepStatus::Pending,
    }
  }

  const fn error(&self) -> Option<&String> {
    match self {
      Self::Failed(error) | Self::Undefined(error) | Self::Ambiguous(error) => Some(error),
      Self::Passed | Self::Skipped | Self::Pending => None,
    }
  }
}

/// Result of one step.
#[derive(Debug, Clone)]
pub struct JsStepResult {
  pub keyword: String,
  pub text: String,
  pub line: usize,
  pub duration: Duration,
  pub status: JsStepStatus,
}

impl JsStepResult {
  /// What went on around the steps, listed among them.
  fn outside(keyword: &str, text: &str, status: JsStepStatus) -> Self {
    Self {
      keyword: keyword.into(),
      text: text.into(),
      line: 0,
      duration: Duration::ZERO,
      status,
    }
  }
}

/// How far a scenario's `Before` hooks and steps got.
#[derive(Default)]
struct JsStepsRun {
  steps: Vec<JsStepResult>,
  /// Something failed, or is pending or undefined.
  failed: bool,
  skipped: bool,
}

impl JsStepsRun {
  fn fail(&mut self, keyword: &str, text: &str, message: String) {
    let failed = JsStepStatus::Failed(message);
    self.steps.push(JsStepResult::outside(keyword, text, failed));
    self.failed = true;
  }

  /// The result an `After` hook reads: that of the step that went worst.
  fn status(&self) -> &'static str {
    let badness = |status: &StepStatus| match status {
      StepStatus::Passed => 0,
      StepStatus::Skipped => 1,
      StepStatus::Pending => 2,
      StepStatus::Undefined => 3,
      StepStatus::Ambiguous => 4,
      StepStatus::Failed => 5,
    };
    let steps = self.steps.iter().map(|step| step.status.kind());
    let hooks = self.skipped.then_some(StepStatus::Skipped);
    let worst = steps.chain(hooks).max_by_key(badness);
    worst.unwrap_or(StepStatus::Passed).message()
  }

  /// What the first step that did not pass said.
  fn message(&self) -> Option<String> {
    self.steps.iter().find_map(|step| match &step.status {
      JsStepStatus::Pending => Some(format!("pending: {}{}", step.keyword, step.text)),
      status => status.error().cloned(),
    })
  }

  /// The test outcome this makes. Not strict, an undefined or pending step
  /// is reported as such and does not fail the test.
  fn verdict(&self, strict: bool) -> Result<(), TestFailure> {
    let failed = |step: &JsStepResult| matches!(step.status, JsStepStatus::Failed(_) | JsStepStatus::Ambiguous(_));
    if self.failed && (strict || self.steps.iter().any(failed)) {
      let message = self.message().unwrap_or_else(|| "scenario failed".to_string());
      return Err(TestFailure::msg(message));
    }
    if self.skipped {
      return Err(TestFailure::msg(format!("{TEST_SKIP_SENTINEL}scenario skipped")));
    }
    Ok(())
  }
}

/// What the `After` hooks are told about the scenario.
struct ScenarioEnd {
  status: &'static str,
  message: Option<String>,
  duration: Duration,
  will_be_retried: bool,
}

/// Result of one scenario.
#[derive(Debug, Clone)]
pub struct JsScenarioResult {
  pub name: String,
  pub tags: Vec<String>,
  pub steps: Vec<JsStepResult>,
  pub passed: bool,
  /// True when the scenario was dynamically skipped (`this.skip()`,
  /// `return 'skipped'`, `test.skip()`, `testInfo.skip()`) with no failure.
  pub skipped: bool,
  pub duration: Duration,
}

/// Lifecycle point of a JS hook, used to partition hooks into dedicated
/// pre-sorted buckets at load time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HookKind {
  BeforeAll,
  AfterAll,
  Before,
  After,
  BeforeStep,
  AfterStep,
}

impl HookKind {
  fn from_str(s: &str) -> Option<Self> {
    match s {
      "BeforeAll" => Some(Self::BeforeAll),
      "AfterAll" => Some(Self::AfterAll),
      "Before" => Some(Self::Before),
      "After" => Some(Self::After),
      "BeforeStep" => Some(Self::BeforeStep),
      "AfterStep" => Some(Self::AfterStep),
      _ => None,
    }
  }

  const fn is_after(self) -> bool {
    matches!(self, Self::AfterAll | Self::After | Self::AfterStep)
  }

  /// What the documents of a run call it.
  const fn message(self) -> &'static str {
    match self {
      Self::BeforeAll => "BEFORE_TEST_RUN",
      Self::AfterAll => "AFTER_TEST_RUN",
      Self::Before => "BEFORE_TEST_CASE",
      Self::After => "AFTER_TEST_CASE",
      Self::BeforeStep => "BEFORE_TEST_STEP",
      Self::AfterStep => "AFTER_TEST_STEP",
    }
  }

  const fn default_title(self) -> &'static str {
    match self {
      Self::BeforeAll => "BeforeAll hook",
      Self::AfterAll => "AfterAll hook",
      Self::Before => "Before hook",
      Self::After => "After hook",
      Self::BeforeStep => "BeforeStep hook",
      Self::AfterStep => "AfterStep hook",
    }
  }
}

/// One registered JS hook, with the fixture chain, names, ordering, and
/// remapped source location captured at registration time.
struct HookEntry {
  idx: usize,
  /// What the documents of a run call it.
  id: String,
  name: Option<String>,
  order: i32,
  tags: Option<TagExpression>,
  fixture_set: usize,
  requested: Option<Vec<String>>,
  location: Option<ferridriver_test::model::StepLocation>,
}

/// Hooks partitioned by [`HookKind`], pre-sorted stably by `order`
/// (ascending FIFO for `Before*`; descending LIFO for `After*`).
#[derive(Default)]
struct PartitionedHooks {
  before_all: Vec<HookEntry>,
  after_all: Vec<HookEntry>,
  before: Vec<HookEntry>,
  after: Vec<HookEntry>,
  before_step: Vec<HookEntry>,
  after_step: Vec<HookEntry>,
}

impl PartitionedHooks {
  fn from_collected(hooks: &[ferridriver_script::CollectedHook], bundle: &CompiledBundle) -> anyhow::Result<Self> {
    let mut out = Self::default();
    for (idx, h) in hooks.iter().enumerate() {
      let Some(kind) = HookKind::from_str(&h.hook_type) else {
        continue;
      };
      let tags = match h.tags.as_deref() {
        Some(raw) => Some(TagExpression::parse(raw).map_err(|e| {
          anyhow::anyhow!(
            "invalid tag expression `{raw}` on {} hook{}: {e}",
            h.hook_type,
            h.name.as_deref().map_or_default(|n| format!(" `{n}`"))
          )
        })?),
        None => None,
      };
      let location = remap_js_location(bundle, h.file.as_deref(), h.line)
        .map(|(file, line)| ferridriver_test::model::StepLocation::new(file, line));
      let id = location.as_ref().map_or_else(
        || format!("hook {idx}"),
        |at| format!("hook {idx} {}:{}", at.file, at.line),
      );
      let entry = HookEntry {
        idx,
        id,
        name: h.name.clone(),
        order: h.order.unwrap_or(0),
        tags,
        fixture_set: h.fixture_set.unwrap_or(0),
        requested: h.requested.clone(),
        location,
      };
      out.bucket_mut(kind).push(entry);
    }
    // Stable FIFO sort for `Before*`; stable LIFO (higher order first,
    // last-registered first on ties) for `After*`.
    out.before_all.sort_by_key(|h| h.order);
    out.before.sort_by_key(|h| h.order);
    out.before_step.sort_by_key(|h| h.order);

    out.after_all.sort_by_key(|h| h.order);
    out.after_all.reverse();
    out.after.sort_by_key(|h| h.order);
    out.after.reverse();
    out.after_step.sort_by_key(|h| h.order);
    out.after_step.reverse();

    Ok(out)
  }

  fn bucket(&self, kind: HookKind) -> &[HookEntry] {
    match kind {
      HookKind::BeforeAll => &self.before_all,
      HookKind::AfterAll => &self.after_all,
      HookKind::Before => &self.before,
      HookKind::After => &self.after,
      HookKind::BeforeStep => &self.before_step,
      HookKind::AfterStep => &self.after_step,
    }
  }

  fn bucket_mut(&mut self, kind: HookKind) -> &mut Vec<HookEntry> {
    match kind {
      HookKind::BeforeAll => &mut self.before_all,
      HookKind::AfterAll => &mut self.after_all,
      HookKind::Before => &mut self.before,
      HookKind::After => &mut self.after,
      HookKind::BeforeStep => &mut self.before_step,
      HookKind::AfterStep => &mut self.after_step,
    }
  }

  fn matching<'a>(&'a self, kind: HookKind, tags: Option<&[String]>) -> Vec<&'a HookEntry> {
    let bucket = self.bucket(kind);
    if bucket.is_empty() {
      return Vec::new();
    }
    bucket
      .iter()
      .filter(|h| match (h.tags.as_ref(), tags) {
        (Some(expr), Some(t)) => expr.matches(t),
        (Some(_), None) => false,
        (None, _) => true,
      })
      .collect()
  }

  /// Every hook, for the documents of a run.
  fn documents(&self) -> impl Iterator<Item = HookDocument<'_>> {
    let kinds = [
      HookKind::BeforeAll,
      HookKind::Before,
      HookKind::BeforeStep,
      HookKind::AfterStep,
      HookKind::After,
      HookKind::AfterAll,
    ];
    kinds.into_iter().flat_map(|kind| {
      self.bucket(kind).iter().map(move |hook| HookDocument {
        id: hook.id.clone(),
        kind: kind.message(),
        name: hook.name.as_deref(),
        tags: hook.tags.as_ref().map(ToString::to_string),
        location: hook.location.as_ref().map(|at| (at.file.as_str(), at.line)),
      })
    })
  }

  fn ids(&self, kind: HookKind, tags: &[String]) -> Vec<String> {
    let hooks = self.matching(kind, Some(tags));
    hooks.into_iter().map(|hook| hook.id.clone()).collect()
  }

  fn scenario_hooks_iter(&self) -> impl Iterator<Item = &HookEntry> {
    self
      .before
      .iter()
      .chain(self.after.iter())
      .chain(self.before_step.iter())
      .chain(self.after_step.iter())
  }
}

/// Outcome of running a set of hooks at one lifecycle point.
enum HookRunOutcome {
  Passed,
  Skipped,
  Pending,
  Failed(String),
}

/// Remap a captured JS call-site `(file, line)` through the bundle's source
/// map so diagnostics and `--list-steps` point to the original `.ts`/`.js`
/// source line.
fn remap_js_location(bundle: &CompiledBundle, file: Option<&str>, line: u32) -> Option<(String, u32)> {
  let file = file?;
  if let Some((src, src_line, _col)) = bundle.remap_frame(file, line, 0) {
    return Some((src, src_line));
  }
  Some((file.to_string(), line))
}

/// Format a [`MatchError::Ambiguous`] error with an extra hint when one of the
/// conflicting definitions is a ferridriver built-in step and another is a user
/// JS/TS step.
fn format_ambiguous_error(err: &MatchError) -> String {
  let base = err.to_string();
  if let MatchError::Ambiguous { matches, .. } = err {
    let has_builtin = matches.iter().any(|loc| {
      loc.file.contains("crates/ferridriver-bdd/src/steps/") || loc.file.starts_with("crates/ferridriver-bdd/")
    });
    let has_user = matches.iter().any(|loc| {
      !loc.file.contains("crates/ferridriver-bdd/src/steps/") && !loc.file.starts_with("crates/ferridriver-bdd/")
    });
    if has_builtin && has_user {
      return format!(
        "{base}\n\nHint: one of the matching definitions is a ferridriver built-in step. \
         Set `builtinSteps = false` in `[test]` to disable built-in steps."
      );
    }
  }
  base
}

/// Shared fixture-need analysis for both [`JsBddSession`] and [`StepPlanProbe`].
fn scenario_fixtures_for(
  fixture_sets: &[Vec<usize>],
  hooks: &PartitionedHooks,
  matches: &[Result<StepMatch<'_>, MatchError>],
  tags: &[String],
) -> Result<(usize, Vec<String>), String> {
  let mut sets: Vec<usize> = Vec::new();
  let mut names: Vec<String> = Vec::new();
  let mut take = |set: usize, requested: Option<&Vec<String>>| {
    if !sets.contains(&set) {
      sets.push(set);
    }
    for n in requested.into_iter().flatten() {
      if !names.contains(n) {
        names.push(n.clone());
      }
    }
  };
  for m in matches.iter().flatten() {
    if let Some(f) = &m.def.fixtures {
      take(f.set, f.names.as_ref());
    }
  }
  for hook in hooks.scenario_hooks_iter() {
    let applies = match hook.tags.as_ref() {
      Some(expr) => expr.matches(tags),
      None => true,
    };
    if applies {
      take(hook.fixture_set, hook.requested.as_ref());
    }
  }
  let set = dominant_fixture_set(fixture_sets, &sets)?;
  Ok((set, names))
}

fn needs_browser_for(
  fixture_sets: &[Vec<usize>],
  fixture_slots: &[Vec<ferridriver_test::fixture_graph::FixtureSlot>],
  hooks: &PartitionedHooks,
  matches: &[Result<StepMatch<'_>, MatchError>],
  tags: &[String],
) -> Result<bool, String> {
  use ferridriver_test::fixture_graph::{resolution_order, resolve_dep};
  if matches
    .iter()
    .flatten()
    .any(|matched| matched.def.fixtures.as_ref().is_none_or(|f| f.names.is_none()))
  {
    return Ok(true);
  }
  for hook in hooks.scenario_hooks_iter() {
    let applies = match hook.tags.as_ref() {
      Some(expr) => expr.matches(tags),
      None => true,
    };
    if applies && hook.requested.is_none() {
      return Ok(true);
    }
  }
  let (set, requested) = scenario_fixtures_for(fixture_sets, hooks, matches, tags)?;
  let slots = fixture_slots.get(set).map_or(&[][..], Vec::as_slice);
  let browser_fixture = |name: &str| matches!(name, "page" | "context" | "browser");
  if requested
    .iter()
    .any(|name| browser_fixture(name) && resolve_dep(slots, name, None).is_none())
  {
    return Ok(true);
  }
  for pos in resolution_order(slots, &requested, &|_| true)? {
    if slots[pos]
      .deps
      .iter()
      .any(|name| browser_fixture(name) && resolve_dep(slots, name, Some(pos)).is_none())
    {
      return Ok(true);
    }
  }
  Ok(false)
}

/// Snapshot of a step bundle's registrations built once at plan-construction
/// time (no `BeforeAll`, no browser) so [`translate_features_js_with_probe`]
/// can populate accurate per-scenario [`ferridriver_test::model::TestCase::fixture_requests`] —
/// enabling `ContextPool` prewarming for browser scenarios while keeping
/// pure-data scenarios browserless.
pub struct StepPlanProbe {
  registry: StepRegistry,
  hooks: PartitionedHooks,
  fixture_sets: Vec<Vec<usize>>,
  fixture_slots: Vec<Vec<ferridriver_test::fixture_graph::FixtureSlot>>,
}

impl StepPlanProbe {
  /// Whether `scenario` needs browser fixtures (`browser`/`context`/`page`).
  ///
  /// # Errors
  ///
  /// When the scenario mixes steps from unrelated `test.extend` chains or
  /// has an invalid fixture dependency graph.
  pub fn needs_browser(&self, scenario: &ScenarioExecution) -> Result<bool, String> {
    let matches: Vec<Result<StepMatch<'_>, MatchError>> = scenario
      .steps
      .iter()
      .map(|step| self.registry.find_match(&step.text))
      .collect();
    needs_browser_for(
      &self.fixture_sets,
      &self.fixture_slots,
      &self.hooks,
      &matches,
      &scenario.tags,
    )
  }

  /// What the plan of `scenarios`, with the feature each is from, is made of.
  fn documents(&self, features: &[(&ParsedFeature, Vec<ScenarioExecution>)]) -> Vec<serde_json::Value> {
    let mut documents = Documents::default();
    for (feature, scenarios) in features {
      documents.feature(feature, scenarios);
    }
    let scenarios = || features.iter().flat_map(|(_, scenarios)| scenarios);
    documents.definitions(&self.registry, scenarios());
    documents.hooks(self.hooks.documents());
    for scenario in scenarios() {
      let before = self.hooks.ids(HookKind::Before, &scenario.tags);
      let after = self.hooks.ids(HookKind::After, &scenario.tags);
      documents.test_case(scenario, &self.registry, &before, &after, SnippetStyle::TypeScript);
    }
    documents.into_messages()
  }

  /// Consume the probe and return its compiled [`StepRegistry`].
  #[must_use]
  pub fn into_registry(self) -> StepRegistry {
    self.registry
  }
}

/// A loaded JS step suite bound to one shared-engine session (one per
/// `ferridriver-test` worker).
pub struct JsBddSession {
  /// What the worker's own cleanup may take before the VM is halted.
  hook_limit: Option<Duration>,
  session: Session,
  registry: Arc<StepRegistry>,
  hooks: PartitionedHooks,
  bundle: Arc<CompiledBundle>,
  cwd: Arc<Path>,
  /// The `test.extend` chains the step bundle registered, indexed by
  /// fixture set — what a scenario's chain is picked out of.
  fixture_sets: Vec<Vec<usize>>,
  fixture_slots: Vec<Vec<ferridriver_test::fixture_graph::FixtureSlot>>,
  /// Cucumber `--world-parameters` exposed to every scenario as
  /// `this.parameters`.
  world_parameters: serde_json::Value,
  worker_index: u32,
  browser_name: String,
  project_name: Option<String>,
  /// Weak reference to the worker's browser (when available) so `AfterAll` /
  /// `AfterWorker` can access `{ browser }` without pinning the browser alive.
  worker_browser: Option<Weak<ferridriver::Browser>>,
  /// What steps and hooks attached that is not in the result yet.
  attachments: AttachmentQueue,
  /// Where the hooks of the run are reported.
  event_bus: Option<EventBus>,
  /// What its `BeforeAll` hooks failed with. No scenario runs in it then, and
  /// its `AfterAll` hooks still do.
  broken: Option<String>,
}

/// Everything a worker's step VM is built from, beyond the compiled
/// step bundle itself. Carried as one value because it is decided once
/// per run and every worker must be built identically — a session that
/// differs from its siblings is a scenario that passes on one worker
/// and fails on another.
#[derive(Clone)]
pub struct BddSessionSetup {
  /// Cucumber `--world-parameters`, exposed as `this.parameters`.
  pub world_parameters: serde_json::Value,
  /// Config `use` keys no built-in option claims. Decided against the
  /// chains this VM registered, once it has evaluated.
  pub open_use_keys: Arc<[String]>,
  /// Extensions, compiled and gated by the loader every host shares.
  /// Installed as bytecode, exactly as the MCP and script hosts install
  /// them — never bundled into the step module.
  pub extensions: Arc<[ferridriver_script::ExtensionBinding]>,
  /// Include ferridriver's built-in Rust step library.
  pub builtin_steps: bool,
  /// How long a step VM lives (`isolate`).
  pub isolate: ferridriver_test::config::BddIsolation,
  /// The worker the VM runs on, whose sidecar processes it shares.
  pub worker_index: Option<u32>,
  /// Default per-step timeout (ms) from `--step-timeout` / `[test].timeout`,
  /// seeded into the VM unless the suite called `setDefaultTimeout(...)`.
  pub default_step_timeout_ms: Option<u64>,
  /// What the worker's own cleanup may take (ms), zero for as long as it does.
  pub cleanup_timeout_ms: u64,
  /// Browser name exposed to worker hooks (`BeforeWorker` / `AfterWorker`).
  pub browser_name: String,
  /// Optional project name exposed on `$workerInfo.project.name`.
  pub project_name: Option<String>,
  /// What the step VM may do.
  pub caps: ferridriver_script::ScriptCaps,
  /// What `sidecars.connect(name)` finds.
  pub sidecars: Vec<ferridriver_script::sidecar::SidecarSpec>,
}

impl Default for BddSessionSetup {
  fn default() -> Self {
    Self {
      world_parameters: serde_json::Value::Null,
      open_use_keys: Arc::from([]),
      extensions: Arc::from([]),
      builtin_steps: true,
      isolate: ferridriver_test::config::BddIsolation::Worker,
      worker_index: None,
      default_step_timeout_ms: None,
      cleanup_timeout_ms: 0,
      browser_name: String::new(),
      project_name: None,
      caps: configured_caps(),
      sidecars: bdd_sidecars(),
    }
  }
}

/// Discover step entry files for the given globs (relative globs are
/// resolved against `cwd`). Empty globs fall back to the cucumber-js
/// defaults. `.ts`/`.tsx` are included — rolldown transpiles them.
#[must_use]
pub fn discover_step_files(globs: &[String], cwd: &Path) -> Vec<PathBuf> {
  let patterns: Vec<String> = if globs.is_empty() {
    DEFAULT_STEP_GLOBS.iter().map(|s| (*s).to_string()).collect()
  } else {
    globs.to_vec()
  };
  let mut files = Vec::new();
  for pat in patterns {
    let full = if Path::new(&pat).is_absolute() {
      pat
    } else {
      cwd.join(&pat).to_string_lossy().into_owned()
    };
    if let Ok(entries) = glob::glob(&full) {
      for entry in entries.flatten() {
        if is_source_file(&entry) {
          files.push(entry);
        }
      }
    }
  }
  files.sort();
  files.dedup();
  files
}

/// Discover extension entry files. Each path is a single source file or
/// a directory scanned **recursively** for
/// [`ferridriver_script::SOURCE_EXTENSIONS`] files (same rule the MCP
/// plugin loader uses, so one extension serves both hosts). A file the
/// user named explicitly is taken as-is regardless of extension.
pub fn discover_extension_files(specs: &[ferridriver_script::ExtensionSpec]) -> Vec<PathBuf> {
  let (files, errors) = ferridriver_script::discover::resolve_extension_specs_with_bases(specs);
  for (spec, err) in errors {
    tracing::warn!(extension = %spec, error = %err.message, "extension discovery failed; skipping");
  }
  files
}

/// Discover the step entry files and rolldown-bundle + tree-shake +
/// transpile them (plus `node_modules` / shared utils) into one module
/// compiled to bytecode, once, before workers spawn.
///
/// # Errors
///
/// As [`bundle_steps_with`].
pub async fn bundle_steps(globs: &[String], cwd: &Path) -> anyhow::Result<Arc<CompiledBundle>> {
  bundle_steps_with(globs, &[], cwd).await
}

/// Like [`bundle_steps`] but with the configured `extensions` taken into
/// account.
///
/// Extensions are NOT bundled in any more: they are compiled and gated
/// like every other host's (`ferridriver_script::extension_load`) and
/// installed into the session as bytecode. What survives here is the
/// overlap rule — a file reachable from BOTH the step globs and an
/// extension entry must be bundled ONCE, or its steps register twice
/// and every scenario using them fails Ambiguous. The extension entry
/// wins, because that is the copy the session installs.
///
/// # Errors
///
/// When neither the globs nor the extensions name a file, or the step files fail to
/// bundle or compile.
pub async fn bundle_steps_with(
  globs: &[String],
  extensions: &[ferridriver_script::ExtensionSpec],
  cwd: &Path,
) -> anyhow::Result<Arc<CompiledBundle>> {
  let mut files = discover_step_files(globs, cwd);
  let extension_files = discover_extension_files(extensions);
  let before = files.len();
  files.retain(|f| !extension_files.contains(f));
  if files.len() < before {
    tracing::warn!(
      target: "ferridriver::bdd",
      dropped = before - files.len(),
      "bdd.steps.claimed_by_extension: a step file is also an extension entry; \
       it is loaded once, as the extension, so its steps register once"
    );
  }
  files.sort();
  files.dedup();
  if files.is_empty() && extension_files.is_empty() {
    let pats: Vec<&str> = if globs.is_empty() {
      DEFAULT_STEP_GLOBS.to_vec()
    } else {
      globs.iter().map(String::as_str).collect()
    };
    anyhow::bail!(
      "no step or extension files found (globs: {:?}, extensions: {:?}, cwd: {})",
      pats,
      extensions,
      cwd.display()
    );
  }
  if files.is_empty() {
    // Every step file was claimed by an extension entry. The session
    // still evaluates a step module, so give it an empty one rather than
    // teaching every caller that the bundle is optional.
    let bundle = ferridriver_script::compile_bundled_source("export {};\n", "ferridriver-bdd-steps.js", None)
      .await
      .map_err(|e| anyhow::anyhow!("empty step bundle: {}", e.message))?;
    return Ok(Arc::new(bundle));
  }
  let bundle = bundle_and_compile(&files, cwd)
    .await
    .map_err(|e| anyhow::anyhow!("bundle step files: {}", e.message))?;
  Ok(Arc::new(bundle))
}

/// Open the reporter step of a hook. One around the scenario is known to the
/// documents of the run; one around a step is part of that step.
async fn open_hook(test_info: &TestInfo, kind: HookKind, hook: &HookEntry) -> StepHandle {
  let title = hook.name.as_deref().unwrap_or_else(|| kind.default_title());
  let category = ferridriver_test::model::StepCategory::Hook;
  let mut handle = test_info
    .begin_step_at(title.to_string(), category, hook.location.clone())
    .await;
  if matches!(kind, HookKind::Before | HookKind::After) {
    handle.metadata = Some(serde_json::json!({ "bdd_hook": hook.id }));
  }
  handle
}

/// Open the live reporter step for `step`: it streams `StepStarted`
/// during the scenario and is the trace span protocol actions nest under
/// while the handler runs.
async fn open_step(
  test_info: &TestInfo,
  feature_path: &str,
  step: &ScenarioStep,
  expression: Option<&str>,
) -> StepHandle {
  let location =
    ferridriver_test::model::StepLocation::new(feature_path.to_string(), u32::try_from(step.line).unwrap_or(0));
  let mut handle = test_info
    .begin_step_at(
      format!("{}{}", step.keyword, step.text),
      ferridriver_test::model::StepCategory::TestStep,
      Some(location),
    )
    .await;
  handle.metadata = Some(serde_json::json!({
    "bdd_keyword": step.keyword.trim(),
    "bdd_text": step.text,
    "bdd_line": step.line,
    "bdd_expression": expression.unwrap_or(""),
    "bdd_arguments": step.cucumber_arguments(),
    "bdd_step": step.id,
  }));
  handle
}

/// What a step or hook attached, as the result has it. It belongs to `step`.
fn attachment(attached: ScriptAttachment, step: Option<&str>) -> Attachment {
  let media_type = attached.media_type;
  let name = attached.file_name.unwrap_or_else(|| {
    let name = match media_type.as_str() {
      "text/uri-list" => "link",
      media if media.starts_with("image/") => "screenshot",
      media if media.starts_with("text/x.cucumber.log") => "log",
      _ => "attachment",
    };
    name.to_string()
  });
  Attachment {
    name,
    content_type: media_type,
    body: AttachmentBody::Bytes(attached.bytes),
    step_id: step.map(str::to_string),
  }
}

/// Add `attachments` to the test's result, under `step`.
async fn forward_attachments(test_info: &TestInfo, attachments: Vec<ScriptAttachment>, step: Option<&str>) {
  for attached in attachments {
    let Attachment {
      name,
      content_type,
      body,
      step_id,
    } = attachment(attached, step);
    test_info.attach_to_step(name, content_type, body, step_id).await;
  }
}

impl JsBddSession {
  #[must_use]
  pub fn registry(&self) -> Arc<StepRegistry> {
    Arc::clone(&self.registry)
  }

  /// Discover, bundle and load step files in one call (convenience for
  /// single-session callers / tests). Production uses [`bundle_steps`]
  /// once + [`JsBddSession::load`] per worker.
  ///
  /// # Errors
  ///
  /// As [`bundle_steps`] and [`JsBddSession::load`].
  pub async fn from_globs(globs: &[String], cwd: &Path) -> anyhow::Result<Self> {
    let bundle = bundle_steps(globs, cwd).await?;
    Box::pin(Self::load(bundle, cwd, &BddSessionSetup::default())).await
  }

  /// Create a shared-engine session and link the precompiled bundled
  /// step module (one `Module::load`, no parse, no resolver — imports
  /// are inlined by rolldown). Builds the Rust step registry from what
  /// the module registered.
  ///
  /// # Errors
  ///
  /// When the session cannot be created, the bundle or an extension fails to evaluate, a
  /// registered step, hook tag expression, or parameter type is invalid, a config `use`
  /// key matches no fixture, or a `BeforeAll` hook throws.
  pub async fn load(bundle: Arc<CompiledBundle>, cwd: &Path, setup: &BddSessionSetup) -> anyhow::Result<Self> {
    let session = Box::pin(Self::load_with_pool(bundle, cwd, setup, None)).await?;
    match &session.broken {
      Some(error) => anyhow::bail!("{error}"),
      None => Ok(session),
    }
  }

  async fn resolve_before_all_browser(
    hooks: &PartitionedHooks,
    worker_pool: Option<&FixturePool>,
  ) -> Option<Arc<ferridriver::Browser>> {
    let pool = worker_pool.filter(|_| !hooks.before_all.is_empty())?;
    let explicitly_wants_browser = hooks
      .before_all
      .iter()
      .any(|h| h.requested.as_ref().is_some_and(|r| r.iter().any(|n| n == "browser")));
    if explicitly_wants_browser {
      pool.get::<ferridriver::Browser>("browser").await.ok()
    } else {
      pool
        .scope_root(ferridriver_test::FixtureScope::Worker)
        .and_then(|root| root.try_get_cached::<ferridriver::Browser>("browser"))
    }
  }

  async fn load_with_pool(
    bundle: Arc<CompiledBundle>,
    cwd: &Path,
    setup: &BddSessionSetup,
    worker_pool: Option<&FixturePool>,
  ) -> anyhow::Result<Self> {
    let world_parameters = setup.world_parameters.clone();
    let open_use_keys: &[String] = &setup.open_use_keys;
    let run_ctx = RunContext {
      vars: Arc::new(InMemoryVars::new()),
      script_root: cwd.to_path_buf(),
      artifacts: None,
      page: None,
      browser_context: None,
      request: None,
      browser: None,
      extensions: setup.extensions.to_vec(),
      host: ferridriver_script::ExtensionHost::Bdd,
      caps: ferridriver_script::global_hooks::caps_with_suite_env(setup.caps.clone()),
      session: None,
    };

    let engine_config = ScriptEngineConfig {
      sidecars: setup.sidecars.clone(),
      sidecar_pool: Some(bdd_sidecar_pool(setup.worker_index)),
      env: ferridriver_test::config::run_env(),
      ..Default::default()
    };
    let session = Session::create(engine_config, &run_ctx)
      .await
      .map_err(|e| anyhow::anyhow!("session create: {}", e.message))?;

    let test_info = worker_pool.and_then(|pool| pool.try_get_cached::<TestInfo>("test_info"));
    let limit = test_info.as_ref().and_then(|info| info.progress.remaining());
    let event_bus = test_info.and_then(|info| info.event_bus.clone());
    let armed = session.start_phase(limit).await;
    armed.map_err(|e| anyhow::anyhow!("session create: {}", e.message))?;

    let vm = session.vm_handle();
    eval_bundle(&vm, &bundle)
      .await
      .map_err(|e| anyhow::anyhow!("step bundle failed to load: {}", bundle.format_error(&e)))?;
    if let Some(timeout_ms) = setup.default_step_timeout_ms {
      set_default_timeout_if_unset(&vm, timeout_ms)
        .await
        .map_err(|e| anyhow::anyhow!("seed default timeout: {}", e.message))?;
    }
    let snapshot = collect_registry(&vm)
      .await
      .map_err(|e| anyhow::anyhow!("collect registry: {}", e.message))?;

    if !open_use_keys.is_empty() {
      let chains: Vec<_> = (0..snapshot.fixture_sets.len())
        .map(|set| snapshot.fixture_slots(set))
        .collect();
      ferridriver_test::fixture_graph::validate_use_keys(open_use_keys.iter().map(String::as_str), &chains)
        .map_err(|e| anyhow::anyhow!(e))?;
    }

    let registry = step_registry(&vm, &bundle, &snapshot, setup.builtin_steps)?;
    let hooks = PartitionedHooks::from_collected(&snapshot.hooks, &bundle)?;
    let fixture_slots = (0..snapshot.fixture_sets.len())
      .map(|set| snapshot.fixture_slots(set))
      .collect();
    let before_all_browser = Self::resolve_before_all_browser(&hooks, worker_pool).await;
    let worker_browser = before_all_browser.as_ref().map(Arc::downgrade);

    let mut session = Self {
      hook_limit: (setup.cleanup_timeout_ms > 0).then(|| Duration::from_millis(setup.cleanup_timeout_ms)),
      session,
      registry: Arc::new(registry),
      hooks,
      bundle,
      cwd: Arc::from(cwd),
      fixture_sets: snapshot.fixture_sets,
      fixture_slots,
      world_parameters,
      worker_index: setup.worker_index.unwrap_or(0),
      browser_name: setup.browser_name.clone(),
      project_name: setup.project_name.clone(),
      worker_browser,
      attachments: snapshot.attachments,
      event_bus,
      broken: None,
    };

    if !session.hooks.before_all.is_empty() {
      set_worker_hook_world(
        &vm,
        &session.world_parameters,
        WorkerHookWorld {
          browser: before_all_browser,
          browser_name: session.browser_name.clone(),
          worker_index: session.worker_index,
          project_name: session.project_name.clone(),
        },
      )
      .await
      .map_err(|e| anyhow::anyhow!("world for BeforeAll: {}", e.message))?;
      let outcome = session
        .run_hooks(HookKind::BeforeAll, None, None, HookArg::default)
        .await;
      if let HookRunOutcome::Failed(error) = outcome {
        session.broken = Some(format!("BeforeAll hook failed: {error}"));
      }
    }
    Ok(session)
  }

  /// Run matching hooks of `kind`. Checks for empty/non-matching hooks BEFORE
  /// calling `arg_builder` (avoiding wasted allocations when no hooks match).
  ///
  /// Those of the run and `After*` hooks all run, even if one fails, and it
  /// aggregates every error. Records hook execution steps onto `test_info`
  /// when provided.
  async fn run_hooks(
    &self,
    kind: HookKind,
    tags: Option<&[String]>,
    test_info: Option<&TestInfo>,
    arg_builder: impl FnOnce() -> HookArg,
  ) -> HookRunOutcome {
    let matched = self.hooks.matching(kind, tags);
    if matched.is_empty() {
      return HookRunOutcome::Passed;
    }
    let vm = self.session.vm_handle();
    let arg = (!matches!(kind, HookKind::BeforeAll | HookKind::AfterAll)).then(arg_builder);
    let run_all = kind.is_after() || kind == HookKind::BeforeAll;
    let mut errors: Vec<String> = Vec::new();

    for hook in matched {
      let handle = match test_info {
        Some(test_info) => Some(open_hook(test_info, kind, hook).await),
        None => None,
      };
      let started = (SystemTime::now(), Instant::now());
      let outcome = match invoke_hook(&vm, hook.idx, arg.as_ref(), &self.bundle.module_name).await {
        Ok(StepOutcome::Passed) => HookRunOutcome::Passed,
        Ok(StepOutcome::Skipped) => HookRunOutcome::Skipped,
        Ok(StepOutcome::Pending) => HookRunOutcome::Pending,
        Err(error) => HookRunOutcome::Failed(self.bundle.format_error(&error)),
      };
      match (test_info, handle) {
        (Some(test_info), Some(handle)) => {
          // What a hook around a step attaches goes to the step.
          if matches!(kind, HookKind::Before | HookKind::After) {
            forward_attachments(test_info, self.attachments.take(), Some(&handle.step_id)).await;
          }
          match &outcome {
            HookRunOutcome::Passed => handle.end(None),
            HookRunOutcome::Skipped => handle.skip(None),
            HookRunOutcome::Pending => handle.pending(None),
            HookRunOutcome::Failed(error) => handle.end(Some(error.clone())),
          }
        },
        _ => self.report_run_hook(hook, &outcome, started),
      }
      match outcome {
        HookRunOutcome::Passed => {},
        HookRunOutcome::Failed(error) if run_all => errors.push(error),
        HookRunOutcome::Skipped | HookRunOutcome::Pending if run_all => {},
        stopped => return stopped,
      }
    }

    if errors.is_empty() {
      HookRunOutcome::Passed
    } else {
      HookRunOutcome::Failed(errors.join("\n"))
    }
  }

  /// Tell the reporters of a `BeforeAll` or `AfterAll` hook.
  fn report_run_hook(&self, hook: &HookEntry, outcome: &HookRunOutcome, (start_time, started): (SystemTime, Instant)) {
    let attached = self.attachments.take();
    let Some(bus) = &self.event_bus else { return };
    bus.emit(ReporterEvent::RunHookFinished(Arc::new(RunHookOutcome {
      hook_id: hook.id.clone(),
      project: self.project_name.clone().unwrap_or_default(),
      worker_id: self.worker_index,
      error: match outcome {
        HookRunOutcome::Failed(error) => Some(error.clone()),
        _ => None,
      },
      start_time,
      duration: started.elapsed(),
      attachments: attached.into_iter().map(|a| attachment(a, None)).collect(),
    })));
  }

  /// Run-level `AfterAll` / `AfterWorker` hooks (once per worker session).
  /// Runs ALL `AfterAll` hooks even if one fails.
  ///
  /// # Errors
  ///
  /// The formatted error(s) of any hook that throws.
  pub async fn after_all(&self) -> Result<(), String> {
    if self.hooks.after_all.is_empty() {
      return Ok(());
    }
    let vm = self.session.vm_handle();
    set_worker_hook_world(
      &vm,
      &self.world_parameters,
      WorkerHookWorld {
        browser: self.worker_browser.as_ref().and_then(Weak::upgrade),
        browser_name: self.browser_name.clone(),
        worker_index: self.worker_index,
        project_name: self.project_name.clone(),
      },
    )
    .await
    .map_err(|e| format!("world for AfterAll: {}", e.message))?;
    match self.run_hooks(HookKind::AfterAll, None, None, HookArg::default).await {
      HookRunOutcome::Failed(msg) => Err(msg),
      HookRunOutcome::Passed | HookRunOutcome::Skipped | HookRunOutcome::Pending => Ok(()),
    }
  }

  /// Resume every suspended worker-scoped fixture factory of this
  /// session's VM (the teardown half of each `use()`), after the last
  /// scenario the worker will run.
  ///
  /// # Errors
  ///
  /// The formatted error of a fixture teardown that throws.
  pub async fn teardown_worker_fixtures(&self) -> Result<(), String> {
    ferridriver_script::teardown_worker_fixtures(&self.session.vm_handle())
      .await
      .map_err(|e| self.bundle.format_error(&e))
  }

  fn match_steps(&self, scenario: &ScenarioExecution) -> Vec<Result<StepMatch<'_>, MatchError>> {
    scenario
      .steps
      .iter()
      .map(|step| self.registry.find_match(&step.text))
      .collect()
  }

  fn needs_browser_for_matches(
    &self,
    matches: &[Result<StepMatch<'_>, MatchError>],
    tags: &[String],
  ) -> Result<bool, String> {
    needs_browser_for(&self.fixture_sets, &self.fixture_slots, &self.hooks, matches, tags)
  }

  /// The fixtures + `testInfo` a scenario runs against — lowered by the
  /// same core helper the Playwright-spec host uses, so a step body
  /// sees exactly what a test body sees. The `use` bag is the project's
  /// `use` block overlaid with the scenario's own `@use(...)` tags.
  fn world_data(
    scenario: &ScenarioExecution,
    scenario_world: &BrowserWorld,
    cached_config_use: Option<&serde_json::Value>,
  ) -> TestWorldData {
    let test_info = scenario_world.test_info();
    let fallback_config_use;
    let config_use = if let Some(cached) = cached_config_use {
      Some(cached)
    } else {
      fallback_config_use = test_info
        .config_snapshot
        .as_ref()
        .and_then(|c| serde_json::to_value(&c.browser.use_options).ok());
      fallback_config_use.as_ref()
    };
    let use_options =
      ferridriver_test::host::merge_use_options(config_use, crate::translate::scenario_use_options(scenario).as_ref());
    let file = scenario.feature_path.display().to_string();
    let mut world = ferridriver_test::host::world_data(ferridriver_test::host::WorldMeta {
      test_info,
      title: &scenario.name,
      title_path: &test_info.title_path,
      file: &file,
      line: u32::try_from(crate::translate::scenario_line(scenario).unwrap_or(0)).unwrap_or(0),
      tags: &scenario.tags,
      locks: &[],
      // A scenario expected to fail is expressed as an annotation the
      // runner acts on, not as an inverted step outcome.
      expected_status: ferridriver_test::model::ExpectedStatus::Pass,
      browser_config: scenario_world.browser_config(),
      base_url: test_info.config_snapshot.as_ref().and_then(|c| c.base_url.as_deref()),
      use_options,
    });
    if let Ok(fixtures) = scenario_world.fixtures() {
      world.page = Some(fixtures.page.clone());
      world.context = Some(Arc::clone(&fixtures.context));
      world.browser = Some(Arc::clone(&fixtures.browser));
    }
    world.request = Some(scenario_world.request_arc());
    world
  }

  /// What a step may take from now on, in ms, unless the steps themselves
  /// say with `setDefaultTimeout`.
  ///
  /// # Errors
  ///
  /// When the VM has shut down.
  pub async fn set_step_timeout(&self, ms: u64) -> anyhow::Result<()> {
    set_default_timeout_if_unset(&self.session.vm_handle(), ms)
      .await
      .map_err(|e| anyhow::anyhow!("set the step timeout: {}", e.message))
  }

  /// Execute one expanded scenario: bind its World from the fixtures,
  /// run `Before` hooks, the steps, then `After` hooks.
  pub async fn run_scenario(&self, scenario: &ScenarioExecution, world: &mut BrowserWorld) -> JsScenarioResult {
    let started = Instant::now();
    let bridge = self.bridge(scenario, world);
    let mut ran = JsStepsRun::default();
    match self.begin(scenario, world, None, &bridge).await {
      Ok(()) => {
        self.run_steps(scenario, world, &mut ran).await;
        let end = ScenarioEnd {
          status: ran.status(),
          message: ran.message(),
          duration: started.elapsed(),
          will_be_retried: false,
        };
        if let Err(message) = self.run_after_hooks(scenario, world.test_info(), end).await {
          ran.fail("After", "hook", message);
        }
      },
      Err(message) => ran.fail("World", "bind fixtures", message),
    }
    if let Err(message) = self.end(&bridge).await.1 {
      ran.fail("Fixture", "teardown", message);
    }
    JsScenarioResult {
      name: scenario.name.clone(),
      tags: scenario.tags.clone(),
      passed: !ran.failed && !ran.skipped,
      skipped: ran.skipped && !ran.failed,
      steps: ran.steps,
      duration: started.elapsed(),
    }
  }

  fn bridge(&self, scenario: &ScenarioExecution, world: &BrowserWorld) -> Arc<InfoBridge> {
    Arc::new(InfoBridge::new(
      Arc::clone(world.test_info()),
      Arc::clone(world.modifiers()),
      Arc::new(self.session.deadline()),
      Arc::new(ferridriver_script::BundleSourceMap::new(
        Arc::clone(&self.bundle),
        Arc::clone(&self.cwd),
      )),
      Arc::clone(&self.cwd),
      world.test_info().timeout,
      static_annotation_pairs(&crate::translate::scenario_annotations(scenario)),
    ))
  }

  /// Make `scenario` the VM's current one, with its fixtures set up. It is
  /// open until [`Self::end`], also when this fails: a factory that failed
  /// may have left earlier ones waiting at their `use()`.
  async fn begin(
    &self,
    scenario: &ScenarioExecution,
    world: &mut BrowserWorld,
    cached_config_use: Option<&serde_json::Value>,
    bridge: &Arc<InfoBridge>,
  ) -> Result<(), String> {
    // Mirror the Rust executor: scope `world.resolve_fixture_path(...)`
    // to the feature file's directory so steps like
    // `I mock requests to "..." with fixture "mocks/page.html"` resolve
    // relative to the feature, not the process cwd.
    if let Some(dir) = scenario.feature_path.parent() {
      world.set_feature_dir(dir.to_path_buf());
    }
    let matches = self.match_steps(scenario);
    let (fixture_set, requested) = scenario_fixtures_for(&self.fixture_sets, &self.hooks, &matches, &scenario.tags)?;
    let spec = ScenarioSpec {
      world: Self::world_data(scenario, world, cached_config_use),
      parameters: self.world_parameters.clone(),
      fixture_set,
      requested,
      source_label: self.bundle.module_name.clone(),
    };
    begin_scenario(&self.session.vm_handle(), spec, Arc::clone(bridge) as _)
      .await
      .map_err(|e| self.bundle.format_error(&e))
  }

  /// Tear the scenario's fixtures down and take what it attached.
  async fn end(&self, bridge: &InfoBridge) -> (Vec<ScriptAttachment>, Result<(), String>) {
    let vm = self.session.vm_handle();
    let ended = match end_scenario(&vm).await {
      Ok(attachments) => (attachments, Ok(())),
      Err(e) => (self.attachments.take(), Err(self.bundle.format_error(&e))),
    };
    bridge.flush().await;
    ended
  }

  /// Run the `Before` hooks and then the steps, each after its predecessor
  /// passed, recording how far that got in `ran` as it goes.
  async fn run_steps(&self, scenario: &ScenarioExecution, world: &mut BrowserWorld, ran: &mut JsStepsRun) {
    let test_info = Arc::clone(world.test_info());
    let before = self
      .run_hooks(HookKind::Before, Some(&scenario.tags), Some(&test_info), || HookArg {
        name: scenario.name.clone(),
        uri: scenario.feature_path.display().to_string(),
        tags: scenario.tags.clone(),
        status: None,
        ..HookArg::default()
      })
      .await;
    let mut progress = match before {
      HookRunOutcome::Passed => Progress::Running,
      HookRunOutcome::Skipped => {
        ran.skipped = true;
        Progress::SkippedByUser
      },
      HookRunOutcome::Pending => {
        let pending = JsStepResult::outside("Before", "hook", JsStepStatus::Pending);
        ran.steps.push(pending);
        ran.failed = true;
        Progress::Stopped
      },
      HookRunOutcome::Failed(message) => {
        ran.fail("Before", "hook", message);
        Progress::Stopped
      },
    };

    let feature_path = scenario.feature_path.display().to_string();
    let matches = self.match_steps(scenario);
    for (step_idx, (step, matched)) in scenario.steps.iter().zip(matches).enumerate() {
      let expression = matched.as_ref().ok().map(|m| m.def.expression.as_str());
      let mut handle = open_step(&test_info, &feature_path, step, expression).await;
      let started = Instant::now();
      let status = match progress {
        Progress::Running => self.run_step(world, scenario, step_idx, step, matched).await,
        Progress::SkippedByUser => JsStepStatus::Skipped,
        // One without a definition is still told of.
        Progress::Stopped => matched.map_or_else(|error| unmatched(step, &error), |_| JsStepStatus::Skipped),
      };
      let duration = started.elapsed();
      forward_attachments(&test_info, self.attachments.take(), Some(&handle.step_id)).await;
      if let Some(metadata) = &mut handle.metadata {
        metadata["bdd_status"] = serde_json::json!(status.kind().message());
      }
      match &status {
        JsStepStatus::Passed => handle.end(None),
        JsStepStatus::Skipped => handle.skip(None),
        JsStepStatus::Pending => handle.pending(None),
        JsStepStatus::Undefined(message) => handle.pending(Some(message.clone())),
        JsStepStatus::Failed(message) | JsStepStatus::Ambiguous(message) => handle.end(Some(message.clone())),
      }
      if matches!(progress, Progress::Running) {
        match &status {
          JsStepStatus::Passed => {},
          JsStepStatus::Skipped => {
            ran.skipped = true;
            progress = Progress::SkippedByUser;
          },
          _ => {
            ran.failed = true;
            progress = Progress::Stopped;
          },
        }
      }
      ran.steps.push(JsStepResult {
        keyword: step.keyword.clone(),
        text: step.text.clone(),
        line: step.line,
        duration,
        status,
      });
    }
  }

  /// Run the `After` hooks, however the scenario ended: they are told how, so
  /// that `After(s => { if (s.result.status === 'FAILED') ... })` works (the
  /// screenshot-on-failure idiom).
  async fn run_after_hooks(
    &self,
    scenario: &ScenarioExecution,
    test_info: &TestInfo,
    end: ScenarioEnd,
  ) -> Result<(), String> {
    let ended = self
      .run_hooks(HookKind::After, Some(&scenario.tags), Some(test_info), || HookArg {
        name: scenario.name.clone(),
        uri: scenario.feature_path.display().to_string(),
        tags: scenario.tags.clone(),
        status: Some(end.status.to_string()),
        message: end.message,
        duration_ns: u64::try_from(end.duration.as_nanos()).ok(),
        pickle_step: None,
        test_step_id: None,
        will_be_retried: end.will_be_retried,
      })
      .await;
    match ended {
      HookRunOutcome::Failed(message) => Err(message),
      HookRunOutcome::Passed | HookRunOutcome::Skipped | HookRunOutcome::Pending => Ok(()),
    }
  }

  /// Run one matched step between its `BeforeStep` and `AfterStep`
  /// hooks.
  async fn run_step(
    &self,
    world: &mut BrowserWorld,
    scenario: &ScenarioExecution,
    step_idx: usize,
    step: &ScenarioStep,
    matched: Result<StepMatch<'_>, MatchError>,
  ) -> JsStepStatus {
    let matched = match matched {
      Ok(matched) => matched,
      Err(error) => return unmatched(step, &error),
    };
    let step_started = Instant::now();
    let test_info = Arc::clone(world.test_info());
    let test_step_id = format!("step-{step_idx}");

    // BeforeStep hooks — failure, skip, or pending prevents the step body
    // from running (cucumber-js & Rust executor parity).
    let before_outcome = self
      .run_hooks(HookKind::BeforeStep, Some(&scenario.tags), Some(&test_info), || {
        HookArg {
          name: scenario.name.clone(),
          uri: scenario.feature_path.display().to_string(),
          tags: scenario.tags.clone(),
          status: None,
          message: None,
          duration_ns: None,
          pickle_step: Some(PickleStepArg {
            text: step.text.clone(),
            keyword: step.keyword.clone(),
          }),
          test_step_id: Some(test_step_id.clone()),
          will_be_retried: false,
        }
      })
      .await;

    let mut status = match before_outcome {
      HookRunOutcome::Failed(msg) => JsStepStatus::Failed(msg),
      HookRunOutcome::Skipped => JsStepStatus::Skipped,
      HookRunOutcome::Pending => JsStepStatus::Pending,
      HookRunOutcome::Passed => {
        world.set_state(CurrentStep {
          title: step.text.clone(),
          table_first: step.table_first,
        });
        let docstring = step.docstring.as_ref().map(|docstring| docstring.content.as_str());
        match (matched.def.handler)(world, matched.params, step.table.as_ref(), docstring).await {
          Ok(()) => JsStepStatus::Passed,
          Err(e) if e.is_pending() => JsStepStatus::Pending,
          Err(e) if e.is_skipped() => JsStepStatus::Skipped,
          Err(e) => JsStepStatus::Failed(e.to_string()),
        }
      },
    };

    // AfterStep hooks — always run for an executed step (even on failure or
    // skip), reverse registration order; hook failure fails the step.
    let step_dur_ns = u64::try_from(step_started.elapsed().as_nanos()).ok();
    let after_outcome = self
      .run_hooks(HookKind::AfterStep, Some(&scenario.tags), Some(&test_info), || {
        HookArg {
          name: scenario.name.clone(),
          uri: scenario.feature_path.display().to_string(),
          tags: scenario.tags.clone(),
          status: Some(status.kind().message().to_string()),
          message: status.error().cloned(),
          duration_ns: step_dur_ns,
          pickle_step: Some(PickleStepArg {
            text: step.text.clone(),
            keyword: step.keyword.clone(),
          }),
          test_step_id: Some(test_step_id),
          will_be_retried: false,
        }
      })
      .await;

    if let HookRunOutcome::Failed(msg) = after_outcome {
      status = match status {
        JsStepStatus::Failed(prev) => JsStepStatus::Failed(format!("{prev}\nAfterStep hook failed: {msg}")),
        _ => JsStepStatus::Failed(msg),
      };
    }

    status
  }
}

/// How far a scenario got.
#[derive(Clone, Copy)]
enum Progress {
  Running,
  /// A step or hook said to skip the rest.
  SkippedByUser,
  /// Something failed, or is pending or undefined.
  Stopped,
}

/// The status of a step no single definition stands for.
fn unmatched(step: &ScenarioStep, error: &MatchError) -> JsStepStatus {
  match error {
    MatchError::Undefined { .. } => {
      let table = step.table.is_some();
      let snippet = crate::snippet::generate_js_snippet(&step.keyword, &step.text, table, step.docstring.is_some());
      JsStepStatus::Undefined(format!("{error}\n\nImplement with:\n\n{snippet}"))
    },
    MatchError::Ambiguous { .. } => JsStepStatus::Ambiguous(format_ambiguous_error(error)),
    MatchError::ParamParse { .. } => JsStepStatus::Failed(error.to_string()),
  }
}

/// The step registry a step bundle's registrations make, with the
/// built-in step library under them when `builtin_steps`.
fn step_registry(
  vm: &VmHandle,
  bundle: &Arc<CompiledBundle>,
  snapshot: &ferridriver_script::CollectedRegistry,
  builtin_steps: bool,
) -> anyhow::Result<StepRegistry> {
  let mut registry = if builtin_steps {
    StepRegistry::build()
  } else {
    StepRegistry::empty()
  };
  for pt in &snapshot.param_types {
    let param_type = CustomParamType {
      alternatives: pt.regexps.clone(),
      use_for_snippets: pt.use_for_snippets,
      prefer_for_regexp_match: pt.prefer_for_regexp_match,
      ..CustomParamType::new(pt.name.clone(), pt.regexps.join("|"))
    };
    registry
      .register_param_type(param_type)
      .map_err(|e| anyhow::anyhow!("defineParameterType `{}`: {}", pt.name, e))?;
  }
  for (idx, step) in snapshot.steps.iter().enumerate() {
    let kind = match step.kind.as_str() {
      "Given" => StepKind::Given,
      "When" => StepKind::When,
      "Then" => StepKind::Then,
      _ => StepKind::Step,
    };
    let handler = js_step_handler(vm.clone(), idx, Arc::clone(bundle));
    let loc = match remap_js_location(bundle, step.file.as_deref(), step.line) {
      Some((file, line)) => StepLocation::new(file, line),
      None => StepLocation::new(JS_STEP_LOCATION, 0),
    };
    registry
      .register_js(
        kind,
        &step.pattern,
        step.is_regex,
        handler,
        loc,
        StepFixtures {
          // An ambient `Given`/`When`/`Then` belongs to the base
          // chain: it is the one an extension's contributed fixtures
          // land in, so an unmodified suite still receives them.
          set: step.fixture_set.unwrap_or(0),
          names: step.requested.clone(),
        },
      )
      .map_err(|e| anyhow::anyhow!("register step `{}`: {}", step.pattern, e))?;
  }
  Ok(registry)
}

/// Evaluate `bundle` in a lightweight VM (no hooks run, no browser) and return
/// a [`StepPlanProbe`] containing the compiled [`StepRegistry`], hooks, and
/// fixture graph needed for `--dry-run`, `--list`, `--list-steps`, and
/// accurate per-scenario `fixture_requests` planning.
///
/// # Errors
///
/// When the step bundle fails to evaluate or registers an invalid step,
/// hook tag expression, or parameter type.
pub async fn collect_plan_probe(
  bundle: Arc<CompiledBundle>,
  cwd: &Path,
  setup: &BddSessionSetup,
) -> anyhow::Result<StepPlanProbe> {
  let run_ctx = RunContext {
    vars: Arc::new(InMemoryVars::new()),
    script_root: cwd.to_path_buf(),
    artifacts: None,
    page: None,
    browser_context: None,
    request: None,
    browser: None,
    extensions: setup.extensions.to_vec(),
    host: ferridriver_script::ExtensionHost::Bdd,
    caps: ferridriver_script::global_hooks::caps_with_suite_env(setup.caps.clone()),
    session: None,
  };
  let engine_config = ScriptEngineConfig {
    sidecars: setup.sidecars.clone(),
    sidecar_pool: Some(bdd_sidecar_pool(None)),
    env: ferridriver_test::config::run_env(),
    ..Default::default()
  };
  let session = Session::create(engine_config, &run_ctx)
    .await
    .map_err(|e| anyhow::anyhow!("session create: {}", e.message))?;
  let vm = session.vm_handle();
  eval_bundle(&vm, &bundle)
    .await
    .map_err(|e| anyhow::anyhow!("step bundle failed to load: {}", bundle.format_error(&e)))?;
  let snapshot = collect_registry(&vm)
    .await
    .map_err(|e| anyhow::anyhow!("collect registry: {}", e.message))?;
  let registry = step_registry(&vm, &bundle, &snapshot, setup.builtin_steps)?;
  let hooks = PartitionedHooks::from_collected(&snapshot.hooks, &bundle)?;
  let fixture_slots = (0..snapshot.fixture_sets.len())
    .map(|set| snapshot.fixture_slots(set))
    .collect();
  Ok(StepPlanProbe {
    registry,
    hooks,
    fixture_sets: snapshot.fixture_sets,
    fixture_slots,
  })
}

/// The step registry a worker would build from `bundle`, for matching
/// steps without running them (`--dry-run`, `--list`, `--list-steps`). The
/// bundle's top level is evaluated, as cucumber's dry run loads support code,
/// but no hook runs and no browser is involved.
///
/// # Errors
///
/// When the step bundle fails to evaluate or registers an invalid step.
pub async fn collect_step_registry(
  bundle: Arc<CompiledBundle>,
  cwd: &Path,
  setup: &BddSessionSetup,
) -> anyhow::Result<StepRegistry> {
  collect_plan_probe(bundle, cwd, setup)
    .await
    .map(StepPlanProbe::into_registry)
}

fn js_step_handler(vm: VmHandle, idx: usize, bundle: Arc<CompiledBundle>) -> StepHandler {
  Arc::new(move |world, params, table, doc| {
    let vm = vm.clone();
    let bundle = Arc::clone(&bundle);
    let params_js: Vec<JsArg> = params.iter().map(step_param_to_jsarg).collect();
    let step = world.get_state::<CurrentStep>();
    let step_title = step.map(|step| step.title.clone());
    let table = table.map(|table| BlockArg::Table(table.raw().to_vec()));
    let doc = doc.map(|text| BlockArg::DocString(text.to_string()));
    let mut blocks: Vec<BlockArg> = table.into_iter().chain(doc).collect();
    if step.is_some_and(|step| !step.table_first) {
      blocks.reverse();
    }
    let source = bundle.module_name.clone();
    Box::pin(async move {
      match invoke_step(&vm, idx, params_js, blocks, step_title, source).await {
        Ok(StepOutcome::Passed) => Ok(()),
        Ok(StepOutcome::Skipped) => Err(StepError::skipped("step skipped")),
        Ok(StepOutcome::Pending) => Err(StepError::pending("step returned 'pending'")),
        Err(e) => Err(StepError::from(bundle.format_error(&e))),
      }
    })
  })
}

fn step_param_to_jsarg(p: &StepParam) -> JsArg {
  match p {
    StepParam::BigInt(digits) => JsArg::BigInt(digits.clone()),
    StepParam::String(s) | StepParam::Word(s) | StepParam::BigDecimal(s) => JsArg::Str(s.clone()),
    StepParam::Int(i) => JsArg::Int(*i),
    StepParam::Float(f) => JsArg::Float(*f),
    StepParam::Custom {
      type_name,
      value,
      groups,
    } => JsArg::Custom {
      type_name: type_name.clone(),
      groups: if groups.is_empty() {
        vec![value.clone()]
      } else {
        groups.clone()
      },
    },
    StepParam::Absent => JsArg::Null,
  }
}

// ── Per-worker session cache + TestRunner integration ────────────────
//
// Per-worker `OnceCell`s keyed by `(worker_index, bundle_key, isolation_scope)`.
// The outer `DashMap` is sharded so concurrent workers fetching their own slot
// don't contend on a single mutex.
//
// IMPORTANT: we NEVER pin `Arc<JsBddSession>` inside the worker `FixturePool`:
// doing so would keep every per-feature / per-scenario QuickJS VM + OS thread
// alive until worker exit. Instead, one worker-level cleanup sentinel per
// `(worker_index, bundle_key)` tears down whatever remains in `WORKER_SESSIONS`
// when the worker exits, while `isolate = "feature"` evicts finished features
// immediately and `isolate = "scenario"` tears down immediately at the end of
// each scenario (and keys by retry attempt so retries never reuse dirty VMs).

type WorkerSessionCell = OnceCell<Arc<JsBddSession>>;
type WorkerSessions = DashMap<SessionKey, Arc<WorkerSessionCell>>;

/// A worker, the step graph it loads, and, under `isolate`, the feature
/// file or scenario+retry the VM belongs to (`None` shares it across them).
type SessionKey = (u32, u64, Option<Arc<str>>);
static WORKER_SESSIONS: OnceLock<WorkerSessions> = OnceLock::new();

/// What went wrong tearing down a VM the worker had moved on from, by worker
/// and step graph. The scenario running by then is not to blame, so it
/// waits for the worker's own teardown.
static EVICTION_ERRORS: OnceLock<DashMap<(u32, u64), Vec<String>>> = OnceLock::new();

/// Content key for a compiled step bundle.
fn bundle_key(bundle: &CompiledBundle) -> u64 {
  use std::hash::{Hash, Hasher};
  let mut h = rustc_hash::FxHasher::default();
  bundle.module_name.hash(&mut h);
  bundle.bytecode.hash(&mut h);
  h.finish()
}

fn configured_caps() -> ferridriver_script::ScriptCaps {
  BDD_SCRIPT_CAPS.read().unwrap_or_else(PoisonError::into_inner).clone()
}

fn bdd_caps() -> ferridriver_script::ScriptCaps {
  ferridriver_script::global_hooks::caps_with_suite_env(configured_caps())
}

/// The `globalSetup` and `globalTeardown` of `config`.
pub(crate) async fn global_hooks(
  config: &ferridriver_test::config::TestConfig,
) -> Result<ferridriver_test::model::TestHooks, ferridriver_script::ScriptError> {
  let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
  let realm = ferridriver_script::global_hooks::HookRealm {
    caps: bdd_caps(),
    sidecars: bdd_sidecars(),
    extensions: Vec::new(),
    host: ferridriver_script::ExtensionHost::Bdd,
  };
  ferridriver_script::global_hooks::load(config, &cwd, realm).await
}

/// The `[scripting]` caps a [`BddSessionSetup`] starts with, resolved from
/// config by the entry point of a run. A process may do several runs, each
/// with its own.
static BDD_SCRIPT_CAPS: LazyLock<RwLock<ferridriver_script::ScriptCaps>> = LazyLock::new(RwLock::default);

/// Say what the step VMs of the runs built from now on may do.
pub fn set_bdd_script_caps(caps: ferridriver_script::ScriptCaps) {
  *BDD_SCRIPT_CAPS.write().unwrap_or_else(PoisonError::into_inner) = caps;
}

/// The sidecars a [`BddSessionSetup`] starts with, as [`BDD_SCRIPT_CAPS`].
static BDD_SIDECARS: RwLock<Vec<ferridriver_script::sidecar::SidecarSpec>> = RwLock::new(Vec::new());

/// The sidecar pool of a worker. Every step VM the worker builds (one per
/// feature or scenario under `isolate`) talks to the same warm process, and
/// workers keep one each, as they did when each worker had one VM: a
/// sidecar that holds per-caller state, such as a cookie jar, is never
/// shared between scenarios running at once. A sidecar exits when the run
/// does, as its fd 3/4 close with this process.
fn bdd_sidecar_pool(worker: Option<u32>) -> ferridriver_script::bindings::SidecarPool {
  static POOLS: OnceLock<DashMap<Option<u32>, ferridriver_script::bindings::SidecarPool>> = OnceLock::new();
  POOLS
    .get_or_init(DashMap::new)
    .entry(worker)
    .or_insert_with(ferridriver_script::bindings::sidecar_pool)
    .clone()
}

/// Say which sidecars the step VMs of the runs built from now on may use.
pub fn set_bdd_sidecars(sidecars: Vec<ferridriver_script::sidecar::SidecarSpec>) {
  *BDD_SIDECARS.write().unwrap_or_else(PoisonError::into_inner) = sidecars;
}

/// The caps a BDD step VM runs with — also what the extension gate is
/// checked against, so a package's `requires` is answered by the same
/// environment its tools will run in.
#[must_use]
pub fn bdd_script_caps() -> ferridriver_script::ScriptCaps {
  bdd_caps()
}

#[must_use]
pub fn bdd_sidecars() -> Vec<ferridriver_script::sidecar::SidecarSpec> {
  BDD_SIDECARS.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Finish sessions left after an interrupted run. Normal workers register
/// cleanup with their fixture scope, before their browser closes.
///
/// # Errors
///
/// Every `AfterAll` hook and worker fixture teardown that failed, joined.
pub async fn teardown_worker_sessions() -> Result<(), String> {
  teardown_sessions_where(|_| true).await
}

/// Tear down every session whose key `chosen` picks, all of them even when
/// one fails.
async fn teardown_sessions_where(chosen: impl Fn(&SessionKey) -> bool) -> Result<(), String> {
  let Some(map) = WORKER_SESSIONS.get() else {
    return Ok(());
  };
  let keys: Vec<SessionKey> = map
    .iter()
    .map(|entry| entry.key().clone())
    .filter(|key| chosen(key))
    .collect();
  let mut errors = Vec::new();
  for key in keys {
    errors.extend(teardown_worker_session(key).await.err());
  }
  if errors.is_empty() {
    Ok(())
  } else {
    Err(errors.join("; "))
  }
}

async fn teardown_worker_session(key: SessionKey) -> Result<(), String> {
  let Some((_, cell)) = WORKER_SESSIONS.get().and_then(|map| map.remove(&key)) else {
    return Ok(());
  };
  let Some(session) = cell.get() else { return Ok(()) };
  let limit = session.hook_limit;
  let armed = session.session.start_phase(limit).await;
  armed.map_err(|e| session.bundle.format_error(&e))?;
  let hooks = session
    .after_all()
    .await
    .map_err(|e| format!("AfterAll hook failed: {e}"));
  let fixtures = session
    .teardown_worker_fixtures()
    .await
    .map_err(|e| format!("worker fixture teardown failed: {e}"));
  match (hooks, fixtures) {
    (Err(hooks), Err(fixtures)) => Err(format!("{hooks}; {fixtures}")),
    (hooks, fixtures) => hooks.and(fixtures),
  }
}

#[expect(
  clippy::too_many_arguments,
  reason = "worker session lookup takes worker/bundle/isolation context"
)]
async fn worker_session(
  worker_index: u32,
  bundle: Arc<CompiledBundle>,
  bundle_key: u64,
  cwd: Arc<Path>,
  setup: &BddSessionSetup,
  fixtures: &FixturePool,
  feature: &Path,
  scenario_id: &str,
  retry: u32,
) -> Result<(Arc<JsBddSession>, SessionKey), String> {
  let owner = fixtures
    .scope_root(ferridriver_test::FixtureScope::Worker)
    .ok_or_else(|| "BDD session requires a worker fixture scope".to_string())?;
  let map = WORKER_SESSIONS.get_or_init(DashMap::new);

  // Register ONE lightweight worker-level teardown sentinel per
  // `(worker_index, bundle_key)` — never pinning `Arc<JsBddSession>` on
  // `owner`, so evicted feature/scenario VMs drop immediately.
  let sentinel = format!("__bdd_worker_cleanup_{bundle_key}");
  if owner.try_get_cached::<()>(&sentinel).is_none() {
    let token = Arc::new(());
    owner.inject(&sentinel, Arc::clone(&token));
    owner.register_teardown(
      &sentinel,
      token as _,
      Arc::new(move |_| {
        Box::pin(async move {
          let last = teardown_sessions_where(|key| key.0 == worker_index && key.1 == bundle_key).await;
          let earlier = EVICTION_ERRORS
            .get()
            .and_then(|errors| errors.remove(&(worker_index, bundle_key)))
            .map_or_default(|(_, errors)| errors);
          let errors: Vec<String> = earlier.into_iter().chain(last.err()).collect();
          if errors.is_empty() {
            Ok(())
          } else {
            Err(ferridriver::FerriError::backend(errors.join("; ")))
          }
        })
      }),
    );
  }

  let scope_key: Option<Arc<str>> = match setup.isolate {
    ferridriver_test::config::BddIsolation::Worker => None,
    ferridriver_test::config::BddIsolation::Feature => Some(Arc::from(feature.display().to_string())),
    ferridriver_test::config::BddIsolation::Scenario => Some(Arc::from(format!("{scenario_id}#retry{retry}"))),
  };
  let mut worker_setup = setup.clone();
  worker_setup.worker_index = Some(worker_index);

  if scope_key.is_some() {
    // A worker runs one feature/scenario at a time: any previous VM for this
    // `(worker_index, bundle_key)` is finished, so tear it down and drop its
    // OS thread immediately (at most 1 live VM per worker).
    let finished =
      teardown_sessions_where(|key| key.0 == worker_index && key.1 == bundle_key && key.2 != scope_key).await;
    if let Err(error) = finished {
      EVICTION_ERRORS
        .get_or_init(DashMap::new)
        .entry((worker_index, bundle_key))
        .or_default()
        .push(error);
    }
  }

  let key: SessionKey = (worker_index, bundle_key, scope_key);
  let cell = map
    .entry(key.clone())
    .or_insert_with(|| Arc::new(OnceCell::new()))
    .clone();
  let session = cell
    .get_or_try_init(|| async move {
      let session = Arc::new(
        Box::pin(JsBddSession::load_with_pool(
          bundle,
          &cwd,
          &worker_setup,
          Some(fixtures),
        ))
        .await
        .map_err(|e| format!("the step files failed to load: {e}"))?,
      );
      Ok::<_, String>(session)
    })
    .await
    .cloned()?;
  match &session.broken {
    Some(error) => Err(error.clone()),
    None => Ok((session, key)),
  }
}

/// The world a JS scenario runs in: browser fixtures only when one of its
/// pre-matched steps or applicable hooks needs them, wired with the worker's
/// live `TestModifiers` so `test.skip()` / `test.fail()` / `test.slow()` take
/// effect on both browser and browserless paths.
async fn scenario_world(
  pool: &FixturePool,
  session: &JsBddSession,
  matches: &[Result<StepMatch<'_>, MatchError>],
  tags: &[String],
  test_info: &Arc<TestInfo>,
  request: Arc<ferridriver::http_client::HttpClient>,
  browser_config: &ferridriver_test::config::BrowserConfig,
) -> Result<Box<BrowserWorld>, TestFailure> {
  let modifiers: Arc<TestModifiers> = pool
    .get("__test_modifiers")
    .await
    .unwrap_or_else(|_| Arc::new(TestModifiers::default()));

  let world = if session
    .needs_browser_for_matches(matches, tags)
    .map_err(TestFailure::msg)?
  {
    let browser = pool
      .get("browser")
      .await
      .map_err(|e| TestFailure::wrap("fixture 'browser' failed", &e))?;
    let context = pool
      .get("context")
      .await
      .map_err(|e| TestFailure::wrap("fixture 'context' failed", &e))?;
    let page = pool
      .get::<ferridriver::Page>("page")
      .await
      .map(Arc::unwrap_or_clone)
      .map_err(|e| TestFailure::wrap("fixture 'page' failed", &e))?;
    BrowserWorld::new(TestFixtures {
      browser,
      page,
      context,
      request,
      test_info: Arc::clone(test_info),
      modifiers,
      browser_config: browser_config.clone(),
      bdd_args: None,
      bdd_data_table: None,
      bdd_doc_string: None,
    })
  } else {
    BrowserWorld::without_browser_with_modifiers(Arc::clone(test_info), request, browser_config.clone(), modifiers)
  };
  Ok(Box::new(world))
}

/// What names a scenario's VM under `isolate = "scenario"`.
fn scenario_vm_key(scenario: &ScenarioExecution) -> Arc<str> {
  Arc::from(format!(
    "{}:{}",
    scenario.feature_path.display(),
    crate::translate::scenario_line(scenario).unwrap_or(0)
  ))
}

/// Translate parsed Gherkin features into a `TestPlan` whose scenarios
/// execute through per-worker JS sessions.
#[must_use]
pub fn translate_features_js(
  feature_set: &FeatureSet,
  config: &ferridriver_test::config::TestConfig,
  bundle: &Arc<CompiledBundle>,
  cwd: &Path,
  extensions: Arc<[ferridriver_script::ExtensionBinding]>,
  options: &crate::scenario::ExpandOptions,
) -> ferridriver_test::model::TestPlan {
  translate_features_js_with_probe(feature_set, config, bundle, cwd, extensions, options, None)
}

struct JsPlanContext {
  cwd: Arc<Path>,
  bundle: Arc<CompiledBundle>,
  step_graph: u64,
  setup: Arc<BddSessionSetup>,
  cached_config_use: Option<Arc<serde_json::Value>>,
  browser_config: Arc<ferridriver_test::config::BrowserConfig>,
  default_retries: ferridriver_test::config::Retries,
  strict: bool,
}

/// What one scenario of the plan runs with.
struct ScenarioParts {
  scenario: Arc<ScenarioExecution>,
  /// See [`scenario_vm_key`].
  vm_key: Arc<str>,
  bundle: Arc<CompiledBundle>,
  cwd: Arc<Path>,
  step_graph: u64,
  setup: Arc<BddSessionSetup>,
  config_use: Option<Arc<serde_json::Value>>,
  browser_config: Arc<ferridriver_test::config::BrowserConfig>,
  retries: ferridriver_test::config::Retries,
}

/// A scenario open in its worker's VM: what the runner's phases share.
struct OpenScenario {
  parts: Arc<ScenarioParts>,
  session: Arc<JsBddSession>,
  session_key: SessionKey,
  test_info: Arc<TestInfo>,
  bridge: Arc<InfoBridge>,
  world: tokio::sync::Mutex<Box<BrowserWorld>>,
  ran: tokio::sync::Mutex<JsStepsRun>,
  started: Instant,
}

/// What an [`OpenScenario`] is kept under in its test's fixture pool.
const OPEN_SCENARIO: &str = "__js_scenario";

impl OpenScenario {
  /// The scenario in its worker's VM, which is started if this is its first.
  async fn open(pool: &FixturePool, parts: Arc<ScenarioParts>) -> Result<Self, TestFailure> {
    let started = Instant::now();
    let test_info: Arc<TestInfo> = pool
      .get("test_info")
      .await
      .map_err(|e| TestFailure::wrap("fixture 'test_info' failed", &e))?;
    let request = pool
      .get("request")
      .await
      .map_err(|e| TestFailure::wrap("fixture 'request' failed", &e))?;
    let session = Box::pin(worker_session(
      test_info.worker_index,
      Arc::clone(&parts.bundle),
      parts.step_graph,
      Arc::clone(&parts.cwd),
      &parts.setup,
      pool,
      &parts.scenario.feature_path,
      &parts.vm_key,
      test_info.retry,
    ))
    .await;
    if session.is_err() && test_info.progress.remaining() == Some(Duration::ZERO) {
      // The load was halted by the budget, which the runner answers for.
      return std::future::pending().await;
    }
    let (session, session_key) = session.map_err(|e| TestFailure::msg(e))?;
    let matches = session.match_steps(&parts.scenario);
    let world = Box::pin(scenario_world(
      pool,
      &session,
      &matches,
      &parts.scenario.tags,
      &test_info,
      request,
      &parts.browser_config,
    ))
    .await?;
    drop(matches);
    let bridge = session.bridge(&parts.scenario, &world);
    Ok(Self {
      parts,
      session,
      session_key,
      test_info,
      bridge,
      world: tokio::sync::Mutex::new(world),
      ran: tokio::sync::Mutex::new(JsStepsRun::default()),
      started,
    })
  }

  /// Open the scenario in the worker's VM, with the fixtures its steps and
  /// hooks need. It is closed with the test's own fixtures.
  async fn prepare(pool: &FixturePool, parts: Arc<ScenarioParts>) -> Result<(), TestFailure> {
    let open = Arc::new(Box::pin(Self::open(pool, parts)).await?);
    pool.inject(OPEN_SCENARIO, Arc::clone(&open));
    let closing = Arc::clone(&open);
    pool.register_teardown(
      OPEN_SCENARIO,
      Arc::clone(&open) as _,
      Arc::new(move |_| {
        let closing = Arc::clone(&closing);
        Box::pin(async move { closing.close().await.map_err(ferridriver::FerriError::backend) })
      }),
    );
    open.start_phase().await.map_err(TestFailure::msg)?;
    let begun = {
      let mut world = open.world.lock().await;
      let begun = open.session.begin(
        &open.parts.scenario,
        &mut world,
        open.parts.config_use.as_deref(),
        &open.bridge,
      );
      begun.await
    };
    open.settle(begun).await.map_err(TestFailure::msg)
  }

  /// Halt the VM when the runner's phase is over, should a step or a hook
  /// never let go of it.
  async fn start_phase(&self) -> Result<(), String> {
    let limit = self.test_info.progress.remaining();
    let vm = &self.session.session;
    vm.start_phase(limit)
      .await
      .map_err(|e| self.parts.bundle.format_error(&e))
  }

  async fn settle<T>(&self, ended: T) -> T {
    self.session.session.settle(&self.test_info.progress, ended).await
  }

  async fn run(&self, strict: bool) -> Result<(), TestFailure> {
    let mut world = self.world.lock().await;
    let mut ran = self.ran.lock().await;
    self.session.run_steps(&self.parts.scenario, &mut world, &mut ran).await;
    // Another attempt would find the same definitions.
    if !matches!(ran.status(), "PASSED" | "SKIPPED" | "FAILED") {
      self.test_info.non_retriable.store(true, Ordering::Relaxed);
    }
    self.settle(ran.verdict(strict)).await
  }

  async fn run_after_hooks(&self) -> Result<(), TestFailure> {
    self.start_phase().await.map_err(TestFailure::msg)?;
    let end = {
      let ran = self.ran.lock().await;
      let cut = match self.test_info.progress.status() {
        Some(TestStatus::TimedOut) => Some("the scenario timed out"),
        Some(TestStatus::Interrupted) => Some("the scenario was interrupted"),
        _ => None,
      };
      let status = if cut.is_some() { "FAILED" } else { ran.status() };
      let message = ran.message().or_else(|| cut.map(str::to_string));
      let failures: Vec<&str> = message.iter().map(String::as_str).collect();
      let retries = ferridriver_test::retries::granted(&self.parts.retries, &failures);
      ScenarioEnd {
        status,
        will_be_retried: status == "FAILED" && self.test_info.retry < retries,
        message,
        duration: self.started.elapsed(),
      }
    };
    let ended = self
      .session
      .run_after_hooks(&self.parts.scenario, &self.test_info, end)
      .await;
    self.settle(ended).await.map_err(TestFailure::msg)
  }

  async fn close(&self) -> Result<(), String> {
    let started = self.start_phase().await;
    let (attachments, ended) = self.session.end(&self.bridge).await;
    forward_attachments(&self.test_info, attachments, None).await;
    let vm = if self.parts.setup.isolate == ferridriver_test::config::BddIsolation::Scenario {
      teardown_worker_session(self.session_key.clone()).await
    } else {
      let vm = &self.session.session;
      vm.start_phase(None)
        .await
        .map_err(|e| self.parts.bundle.format_error(&e))
    };
    let errors: Vec<String> = [started, ended, vm].into_iter().filter_map(Result::err).collect();
    if errors.is_empty() {
      Ok(())
    } else {
      Err(errors.join("; "))
    }
  }
}

/// The `After` hooks, which report themselves by the names they were given.
fn after_hook() -> EachHook {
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

fn js_fixture_requests(scenario: &ScenarioExecution, probe: Option<&StepPlanProbe>) -> Vec<String> {
  if probe.is_some_and(|p| p.needs_browser(scenario).unwrap_or(false)) {
    vec!["browser", "context", "page", "test_info", "request"]
      .into_iter()
      .map(str::to_string)
      .collect()
  } else {
    vec!["test_info".to_string(), "request".to_string()]
  }
}

fn build_js_test_case(
  scenario: ScenarioExecution,
  ctx: &JsPlanContext,
  probe: Option<&StepPlanProbe>,
) -> ferridriver_test::model::TestCase {
  use ferridriver_test::model::{ExpectedStatus, Prepare, TestCase, TestFn};

  let id = crate::translate::scenario_id(&scenario, crate::translate::scenario_line(&scenario));
  let scenario_key = scenario_vm_key(&scenario);
  let annotations = crate::translate::scenario_annotations(&scenario);
  let use_options = crate::translate::scenario_use_options(&scenario);
  let retries = crate::translate::scenario_retries(&scenario);
  let timeout = crate::translate::scenario_timeout(&scenario);
  let effective_retries = retries.map_or_else(|| ctx.default_retries.clone(), ferridriver_test::config::Retries::from);
  let metadata = serde_json::to_value(&scenario.source).ok();
  let fixture_requests = js_fixture_requests(&scenario, probe);
  let scenario = Arc::new(scenario);

  let parts = Arc::new(ScenarioParts {
    scenario,
    vm_key: scenario_key,
    bundle: Arc::clone(&ctx.bundle),
    cwd: Arc::clone(&ctx.cwd),
    step_graph: ctx.step_graph,
    setup: Arc::clone(&ctx.setup),
    config_use: ctx.cached_config_use.clone(),
    browser_config: Arc::clone(&ctx.browser_config),
    retries: effective_retries,
  });
  let prepare: TestFn = Arc::new(move |pool: FixturePool| {
    let parts = Arc::clone(&parts);
    Box::pin(async move { Box::pin(OpenScenario::prepare(&pool, parts)).await })
  });
  let strict = ctx.strict;
  let test_fn: TestFn = Arc::new(move |pool: FixturePool| {
    Box::pin(async move {
      let open: Arc<OpenScenario> = pool.get(OPEN_SCENARIO).await?;
      Box::pin(open.run(strict)).await
    })
  });

  TestCase {
    option_fixtures: None,
    metadata,
    id,
    prepare: Some(Prepare {
      before_hooks: prepare,
      before_body: None,
    }),
    test_fn,
    fixture_requests,
    annotations,
    timeout,
    retries: retries.map(Into::into),
    expected_status: ExpectedStatus::Pass,
    use_options,
  }
}

/// Like [`translate_features_js`], using an optional [`StepPlanProbe`] to
/// populate accurate per-scenario `fixture_requests` so browser scenarios
/// activate `ContextPool` prewarming and launch outside scenario #1's timeout
/// budget while browserless scenarios never launch a browser.
#[must_use]
pub fn translate_features_js_with_probe(
  feature_set: &FeatureSet,
  config: &ferridriver_test::config::TestConfig,
  bundle: &Arc<CompiledBundle>,
  cwd: &Path,
  extensions: Arc<[ferridriver_script::ExtensionBinding]>,
  options: &crate::scenario::ExpandOptions,
  probe: Option<&StepPlanProbe>,
) -> ferridriver_test::model::TestPlan {
  use ferridriver_test::model::{Hooks, SuiteMode, SuiteScope, TestSuite};

  let ctx = JsPlanContext {
    cwd: Arc::from(cwd),
    bundle: Arc::clone(bundle),
    step_graph: bundle_key(bundle),
    setup: Arc::new(BddSessionSetup {
      world_parameters: config.world_parameters.clone(),
      open_use_keys: config.open_use_keys().into_iter().cloned().collect(),
      extensions,
      builtin_steps: config.builtin_steps,
      isolate: config.isolate,
      worker_index: None,
      default_step_timeout_ms: Some(config.step_timeout()),
      cleanup_timeout_ms: config.timeout,
      browser_name: config.browser.browser.clone(),
      project_name: config.name.clone(),
      caps: configured_caps(),
      sidecars: bdd_sidecars(),
    }),
    cached_config_use: serde_json::to_value(&config.browser.use_options).ok().map(Arc::new),
    browser_config: Arc::new(config.browser.clone()),
    default_retries: config.retries.clone(),
    strict: config.strict,
  };

  let mut features: Vec<(&ParsedFeature, Vec<ScenarioExecution>)> = Vec::new();
  for feature in &feature_set.features {
    let scenarios = crate::scenario::expand_feature_with(feature, options);
    if !scenarios.is_empty() {
      features.push((feature, scenarios));
    }
  }
  let documents = probe.filter(|_| crate::messages::wanted(config));
  let documents = documents.map_or_default(|probe| probe.documents(&features));

  let mut suites = Vec::new();
  for (feature, scenarios) in features {
    let feature_name = feature.feature.name.clone();
    let feature_path = feature.path.display().to_string();
    let tag_mode =
      crate::translate::suite_mode_from_tags(scenarios.iter().flat_map(|s| s.tags.iter().map(String::as_str)));
    let tests = scenarios
      .into_iter()
      .map(|s| build_js_test_case(s, &ctx, probe))
      .collect();

    // A VM per feature is only shared by scenarios that stay together.
    let own_vm = config.isolate == ferridriver_test::config::BddIsolation::Feature;
    suites.push(TestSuite {
      name: feature_name.clone(),
      file: feature_path.clone(),
      tests,
      annotations: Vec::new(),
      scope: Arc::new(SuiteScope {
        key: feature_path,
        label: feature_name,
        mode: tag_mode.or_else(|| own_vm.then_some(SuiteMode::Ordered)),
        hooks: Hooks {
          after_each: vec![after_hook()],
          ..Hooks::default()
        },
        ..SuiteScope::default()
      }),
    });
  }

  crate::translate::apply_scenario_order(&mut suites, &config.order);

  let total_tests = suites.iter().map(|s| s.tests.len()).sum();
  ferridriver_test::model::TestPlan {
    documents: documents.into(),
    repetitions_expanded: false,
    suites,
    total_tests,
    shard: None,
    fully_parallel: config.fully_parallel,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  async fn session_from_js(src: &str) -> JsBddSession {
    let bundle = Arc::new(
      ferridriver_script::compile_bundled_source(src, "steps.ts", None)
        .await
        .expect("compile steps"),
    );
    JsBddSession::load(
      bundle,
      Path::new("."),
      &BddSessionSetup {
        builtin_steps: false,
        ..Default::default()
      },
    )
    .await
    .expect("load session")
  }

  fn dummy_world() -> BrowserWorld {
    let test_info = Arc::new(TestInfo::new_anonymous());
    let request = Arc::new(ferridriver::http_client::HttpClient::new(
      ferridriver::http_client::HttpClientOptions::default(),
    ));
    BrowserWorld::without_browser(test_info, request, ferridriver_test::config::BrowserConfig::default())
  }

  fn simple_scenario(steps: &[(&str, &str)], tags: &[&str]) -> ScenarioExecution {
    ScenarioExecution {
      feature_name: "Demo".into(),
      feature_path: PathBuf::from("demo.feature"),
      name: "demo scenario".into(),
      tags: tags.iter().map(|t| (*t).to_string()).collect(),
      steps: steps
        .iter()
        .enumerate()
        .map(|(i, (kw, text))| ScenarioStep {
          keyword: (*kw).to_string(),
          text: (*text).to_string(),
          line: i + 3,
          ..Default::default()
        })
        .collect(),
      location: "demo.feature:2".into(),
      ..Default::default()
    }
  }

  #[tokio::test]
  async fn a_run_has_the_caps_it_was_set_up_with_not_those_of_the_first_run() {
    let bundle = Arc::new(
      ferridriver_script::compile_bundled_source(
        "Given('only {word} is set', name => {
          const seen = ['PATH', 'HOME'].filter(known => process.env[known]).join();
          if (seen !== name) throw new Error(`sees ${seen}`);
        });",
        "steps.ts",
        None,
      )
      .await
      .expect("compile steps"),
    );
    let mut setups = Vec::new();
    for name in ["PATH", "HOME"] {
      set_bdd_script_caps(ferridriver_script::ScriptCaps::resolve(&[name.to_string()]));
      setups.push((
        name,
        BddSessionSetup {
          builtin_steps: false,
          ..Default::default()
        },
      ));
    }
    set_bdd_script_caps(ferridriver_script::ScriptCaps::default());
    for (name, setup) in &setups {
      let session = JsBddSession::load(Arc::clone(&bundle), Path::new("."), setup)
        .await
        .expect("load session");
      let step = format!("only {name} is set");
      let result =
        Box::pin(session.run_scenario(&simple_scenario(&[("Given ", &step)], &[]), &mut dummy_world())).await;
      assert!(result.passed, "{name}: {:?}", result.steps);
    }
  }

  #[tokio::test]
  async fn invalid_hook_tag_expression_fails_loudly_at_load() {
    let bundle = Arc::new(
      ferridriver_script::compile_bundled_source("Before({ tags: '((invalid' }, () => {});", "steps.ts", None)
        .await
        .unwrap(),
    );
    let err = JsBddSession::load(
      bundle,
      Path::new("."),
      &BddSessionSetup {
        builtin_steps: false,
        ..Default::default()
      },
    )
    .await
    .err()
    .expect("invalid tag expression must fail load");
    assert!(err.to_string().contains("invalid tag expression"), "{err}");
  }

  #[tokio::test]
  async fn hook_ordering_error_aggregation_and_before_step_failure() {
    let src = r"
      globalThis.log = [];
      Before({ name: 'b2', order: 10 }, () => { globalThis.log.push('b2'); });
      Before({ name: 'b1', order: -5 }, () => { globalThis.log.push('b1'); });
      After({ name: 'a1', order: 0 }, () => { globalThis.log.push('a1'); throw new Error('after-1'); });
      After({ name: 'a2', order: 0 }, () => { globalThis.log.push('a2'); throw new Error('after-2'); });
      After({ name: 'a3', order: 10 }, () => { globalThis.log.push('a3'); });
      BeforeStep({ name: 'bs-fail' }, () => { throw new Error('before-step-boom'); });
      AfterStep({ name: 'as-run' }, () => { globalThis.log.push('after-step'); });
      Given('a step', () => { globalThis.log.push('step-body'); });
      Given('verify log', () => {
        const expected = 'b1,b2,after-step,a3,a2,a1';
        if (globalThis.log.join(',') !== expected) {
          throw new Error('got ' + globalThis.log.join(','));
        }
      });
    ";
    let session = session_from_js(src).await;
    let mut world = dummy_world();
    let sc = simple_scenario(&[("Given ", "a step")], &[]);
    let res = Box::pin(session.run_scenario(&sc, &mut world)).await;
    assert!(!res.passed);
    assert!(!res.skipped);
    // Step failed due to BeforeStep hook (not warn-only!)
    assert!(matches!(&res.steps[0].status, JsStepStatus::Failed(m) if m.contains("before-step-boom")));
    // Both failing After hooks ran and their errors were aggregated.
    let after_step = res.steps.iter().find(|s| s.keyword == "After").expect("after failure");
    match &after_step.status {
      JsStepStatus::Failed(m) => {
        assert!(m.contains("after-2") && m.contains("after-1"), "got: {m}");
      },
      other => panic!("expected Failed, got {other:?}"),
    }
  }

  #[tokio::test]
  async fn step_skip_stops_remaining_steps_and_propagates_skip_verdict() {
    let src = r"
      globalThis.ranSecond = false;
      Given('first skips', function () { this.skip(); });
      Then('second should not run', () => { globalThis.ranSecond = true; });
    ";
    let session = session_from_js(src).await;
    let mut world = dummy_world();
    let sc = simple_scenario(&[("Given ", "first skips"), ("Then ", "second should not run")], &[]);
    let res = Box::pin(session.run_scenario(&sc, &mut world)).await;
    assert!(res.skipped);
    assert!(!res.passed);
    assert_eq!(res.steps[0].status, JsStepStatus::Skipped);
    assert_eq!(res.steps[1].status, JsStepStatus::Skipped);
    let ran = JsStepsRun {
      steps: res.steps,
      failed: false,
      skipped: true,
    };
    let verdict = ran.verdict(true).unwrap_err();
    assert!(verdict.message.contains(TEST_SKIP_SENTINEL), "got: {}", verdict.message);
  }

  #[test]
  fn step_param_to_jsarg_preserves_bigint_bigdecimal_and_multi_group_custom() {
    assert!(matches!(
      step_param_to_jsarg(&StepParam::BigInt("999999999999999999999".into())),
      JsArg::BigInt(ref s) if s == "999999999999999999999"
    ));
    assert!(matches!(
      step_param_to_jsarg(&StepParam::BigDecimal("123.4567890123456789".into())),
      JsArg::Str(ref s) if s == "123.4567890123456789"
    ));
    match step_param_to_jsarg(&StepParam::Custom {
      type_name: "range".into(),
      value: "1..5".into(),
      groups: vec!["1".into(), "5".into()],
    }) {
      JsArg::Custom { type_name, groups } => {
        assert_eq!(type_name, "range");
        assert_eq!(groups, vec!["1", "5"]);
      },
      other => panic!("expected Custom, got {other:?}"),
    }
  }

  #[test]
  fn ambiguous_step_colliding_with_builtin_includes_hint() {
    let err = MatchError::Ambiguous {
      text: "I navigate to \"/\"".into(),
      matches: vec![
        StepLocation::new("crates/ferridriver-bdd/src/steps/navigation.rs", 20),
        StepLocation::new("steps/nav.ts", 5),
      ],
      expressions: vec!["I navigate to {string}".into(), "I navigate to {string}".into()],
    };
    let formatted = format_ambiguous_error(&err);
    assert!(formatted.contains("builtinSteps = false"), "{formatted}");
  }

  #[tokio::test]
  async fn translate_features_js_wires_tags_order_and_probe_fixture_requests() {
    let gherkin = r"
@mode:serial
Feature: Wiring
  @retries:2 @timeout:45000
  Scenario: Data only
    Given data step

  Scenario: Needs browser
    Given browser step
";
    let feature_set = FeatureSet::parse_text(gherkin).unwrap();
    let src = r"
      import { createBdd } from 'playwright-bdd';
      const { Given } = createBdd();
      Given('data step', async () => {});
      Given('browser step', async ({ page }) => { void page; });
    ";
    let bundle = Arc::new(
      ferridriver_script::compile_bundled_source(src, "steps.ts", None)
        .await
        .unwrap(),
    );
    let setup = BddSessionSetup {
      builtin_steps: false,
      ..Default::default()
    };
    let probe = collect_plan_probe(Arc::clone(&bundle), Path::new("."), &setup)
      .await
      .unwrap();
    let cfg = ferridriver_test::config::TestConfig {
      builtin_steps: false,
      order: "random:42".into(),
      ..ferridriver_test::config::TestConfig::default()
    };

    let plan = translate_features_js_with_probe(
      &feature_set,
      &cfg,
      &bundle,
      Path::new("."),
      Arc::from([]),
      &crate::scenario::ExpandOptions::default(),
      Some(&probe),
    );
    assert_eq!(plan.suites.len(), 1);
    assert_eq!(
      plan.suites[0].scope.mode,
      Some(ferridriver_test::model::SuiteMode::Serial)
    );
    let data_tc = plan.suites[0].tests.iter().find(|t| t.id.name == "Data only").unwrap();
    assert_eq!(data_tc.retries, Some(2.into()));
    assert_eq!(data_tc.timeout, Some(Duration::from_secs(45)));
    assert!(!data_tc.fixture_requests.iter().any(|f| f == "browser"));
    assert!(!data_tc.fixture_requests.iter().any(|f| f == "page"));

    let browser_tc = plan.suites[0]
      .tests
      .iter()
      .find(|t| t.id.name == "Needs browser")
      .unwrap();
    assert!(browser_tc.fixture_requests.iter().any(|f| f == "browser"));
    assert!(browser_tc.fixture_requests.iter().any(|f| f == "page"));
  }
}
