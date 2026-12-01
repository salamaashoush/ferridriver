//! JavaScript step definitions driven by the shared `QuickJS` engine.
//!
//! `ferridriver-script` owns the VM and every binding (`page`,
//! `locator`, ...); this module loads cucumber-js-shaped `.js` step
//! files into that VM as ES modules (so shared `import './helpers.js'`
//! works) and drives them from the Rust BDD core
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
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use ferridriver_script::{
  CompiledBundle, CompiledBundleExt as _, HookArg, InMemoryVars, JsArg, RunContext, ScenarioSpec, ScriptAttachment,
  ScriptEngineConfig, Session, StepOutcome, VmHandle, begin_scenario, bundle_and_compile, collect_registry,
  drain_attachments, end_scenario, eval_bundle, invoke_hook, invoke_step, is_source_file, set_hook_world,
};
use ferridriver_test::FixturePool;
use ferridriver_test::fixture_graph::dominant_fixture_set;
use ferridriver_test::host::TestWorldData;
use ferridriver_test::host::{InfoBridge, static_annotation_pairs};
use ferridriver_test::model::{AttachmentBody, TestFixtures, TestInfo};
use tokio::sync::OnceCell;

use crate::feature::FeatureSet;
use crate::filter::TagExpression;
use crate::param_type::CustomParamType;
use crate::registry::StepRegistry;
use crate::scenario::ScenarioExecution;
use crate::step::{MatchError, StepError, StepFixtures, StepHandler, StepKind, StepLocation, StepMatch, StepParam};
use crate::world::BrowserWorld;

const JS_STEP_LOCATION: &str = "<js-step>";

const DEFAULT_STEP_GLOBS: &[&str] = &[
  "steps/**/*.js",
  "steps/**/*.ts",
  "step_definitions/**/*.js",
  "step_definitions/**/*.ts",
];

/// Status of one step in a JS-driven scenario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsStepStatus {
  Passed,
  Failed(String),
  Skipped,
  Undefined(String),
  Pending,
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

/// Result of one scenario.
#[derive(Debug, Clone)]
pub struct JsScenarioResult {
  pub name: String,
  pub tags: Vec<String>,
  pub steps: Vec<JsStepResult>,
  pub passed: bool,
}

/// One registered JS hook, with the fixture chain and names its body
/// resolves from (`bindSteps(test)` registrations; the ambient
/// `Before`/`After` resolve from the base chain).
struct HookEntry {
  idx: usize,
  kind: String,
  tags: Option<TagExpression>,
  fixture_set: usize,
  requested: Option<Vec<String>>,
}

/// A loaded JS step suite bound to one shared-engine session (one per
/// `ferridriver-test` worker).
pub struct JsBddSession {
  session: Session,
  registry: Arc<StepRegistry>,
  hooks: Vec<HookEntry>,
  bundle: Arc<CompiledBundle>,
  cwd: Arc<Path>,
  /// The `test.extend` chains the step bundle registered, indexed by
  /// fixture set — what a scenario's chain is picked out of.
  fixture_sets: Vec<Vec<usize>>,
  fixture_slots: Vec<Vec<ferridriver_test::fixture_graph::FixtureSlot>>,
  /// Cucumber `--world-parameters` exposed to every scenario as
  /// `this.parameters`.
  world_parameters: serde_json::Value,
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

/// Open the live reporter step for `step`: it streams `StepStarted`
/// during the scenario and is the trace span protocol actions nest under
/// while the handler runs.
async fn open_step(
  test_info: &TestInfo,
  feature_path: &str,
  step: &crate::scenario::ScenarioStep,
) -> ferridriver_test::model::StepHandle {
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
    "bdd_arguments": step.cucumber_arguments(),
  }));
  handle
}

/// Forward the scenario's queued `this.attach`/`this.log` attachments
/// into the test result so the messages / HTML / Allure reporters
/// surface them (the Cucumber screenshot-/text-on-failure idiom). The
/// name is derived from the media type (Cucumber attachments are
/// unnamed).
async fn forward_attachments(test_info: &TestInfo, atts: Vec<ScriptAttachment>) {
  for a in atts {
    let name = if a.media_type.starts_with("image/") {
      "screenshot"
    } else if a.media_type.starts_with("text/x.cucumber.log") {
      "log"
    } else {
      "attachment"
    };
    test_info
      .attach(name.to_string(), a.media_type, AttachmentBody::Bytes(a.bytes))
      .await;
  }
}

impl JsBddSession {
  #[must_use]
  pub fn registry(&self) -> Arc<StepRegistry> {
    Arc::clone(&self.registry)
  }

  /// Drain attachments queued by `this.attach`/`this.log` during the
  /// just-run scenario (clears the queue for the next scenario).
  pub async fn drain_attachments(&self) -> Vec<ScriptAttachment> {
    drain_attachments(&self.session.vm_handle()).await.unwrap_or_default()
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
    Self::load(bundle, cwd, &BddSessionSetup::default()).await
  }

  /// Create a shared-engine session and link the precompiled bundled
  /// step module (one `Module::load`, no parse, no resolver — imports
  /// are inlined by rolldown). Builds the Rust step registry from what
  /// the module registered.
  ///
  /// # Errors
  ///
  /// When the session cannot be created, the bundle or an extension fails to evaluate, a
  /// registered step or parameter type is invalid, a config `use` key matches no fixture,
  /// or a `BeforeAll` hook throws.
  pub async fn load(bundle: Arc<CompiledBundle>, cwd: &Path, setup: &BddSessionSetup) -> anyhow::Result<Self> {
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
      // `[scripting]` caps threaded from resolved config by the
      // `ferridriver bdd` entry (`set_bdd_script_caps`), exactly like
      // the MCP server. Unset (macro/harness path with no config) ⇒
      // locked down — the safe default.
      caps: BDD_SCRIPT_CAPS.get().cloned().unwrap_or_default(),
      session: None,
    };

    let engine_config = ScriptEngineConfig {
      sidecars: BDD_SIDECARS.get().cloned().unwrap_or_default(),
      sidecar_pool: Some(bdd_sidecar_pool(setup.worker_index)),
      env: ferridriver_test::config::run_env(),
      ..Default::default()
    };
    let session = Session::create(engine_config, &run_ctx)
      .await
      .map_err(|e| anyhow::anyhow!("session create: {}", e.message))?;

    // Link the single bundled module (top-level Given/When/Then run).
    let vm = session.vm_handle();
    eval_bundle(&vm, &bundle)
      .await
      .map_err(|e| anyhow::anyhow!("step bundle failed to load: {}", bundle.format_error(&e)))?;
    let snapshot = collect_registry(&vm)
      .await
      .map_err(|e| anyhow::anyhow!("collect registry: {}", e.message))?;

    // The chains exist now, so the config's open `use` keys can be
    // decided — the same check the spec host runs after collection.
    if !open_use_keys.is_empty() {
      let chains: Vec<_> = (0..snapshot.fixture_sets.len())
        .map(|set| snapshot.fixture_slots(set))
        .collect();
      ferridriver_test::fixture_graph::validate_use_keys(open_use_keys.iter().map(String::as_str), &chains)
        .map_err(|e| anyhow::anyhow!(e))?;
    }

    let registry = step_registry(&vm, &bundle, &snapshot, setup.builtin_steps)?;

    let hooks = snapshot
      .hooks
      .iter()
      .enumerate()
      .map(|(i, h)| HookEntry {
        idx: i,
        kind: h.hook_type.clone(),
        tags: h.tags.as_deref().and_then(|t| TagExpression::parse(t).ok()),
        fixture_set: h.fixture_set.unwrap_or(0),
        requested: h.requested.clone(),
      })
      .collect();

    let fixture_slots = (0..snapshot.fixture_sets.len())
      .map(|set| snapshot.fixture_slots(set))
      .collect();
    let session = Self {
      session,
      registry: Arc::new(registry),
      hooks,
      bundle,
      cwd: Arc::from(cwd),
      fixture_sets: snapshot.fixture_sets,
      fixture_slots,
      world_parameters,
    };
    // `BeforeAll` runs before any scenario exists, so it gets the
    // world-shaped object rather than a fixture bag.
    set_hook_world(&vm, &session.world_parameters)
      .await
      .map_err(|e| anyhow::anyhow!("world for BeforeAll: {}", e.message))?;
    session
      .run_hooks("BeforeAll", None, None)
      .await
      .map_err(|e| anyhow::anyhow!(e))?;
    Ok(session)
  }

  /// The hooks of one kind that apply to `tags`, in run order (reverse
  /// registration for the `After*` family, as cucumber-js does).
  fn applicable_hooks(&self, kind: &str, tags: Option<&[String]>) -> Vec<&HookEntry> {
    let mut hooks: Vec<&HookEntry> = self
      .hooks
      .iter()
      .filter(|h| h.kind == kind)
      .filter(|h| match (h.tags.as_ref(), tags) {
        (Some(expr), Some(t)) => expr.matches(t),
        (Some(_), None) => false,
        (None, _) => true,
      })
      .collect();
    if kind == "After" || kind == "AfterAll" || kind == "AfterStep" {
      hooks.reverse();
    }
    hooks
  }

  async fn run_hooks(&self, kind: &str, tags: Option<&[String]>, arg: Option<&HookArg>) -> Result<(), String> {
    let vm = self.session.vm_handle();
    let indices: Vec<usize> = self.applicable_hooks(kind, tags).iter().map(|h| h.idx).collect();
    for idx in indices {
      if let Err(e) = invoke_hook(&vm, idx, arg, &self.bundle.module_name).await {
        return Err(self.bundle.format_error(&e));
      }
    }
    Ok(())
  }

  /// Run-level `AfterAll` hooks (once per worker session).
  ///
  /// # Errors
  ///
  /// The formatted error of the first hook that throws.
  pub async fn after_all(&self) -> Result<(), String> {
    let vm = self.session.vm_handle();
    set_hook_world(&vm, &self.world_parameters)
      .await
      .map_err(|e| format!("world for AfterAll: {}", e.message))?;
    self.run_hooks("AfterAll", None, None).await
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

  /// Which fixture chain this scenario resolves against, and every name
  /// its steps and hooks destructure off it. Auto fixtures of the chain
  /// are added by the resolver, so they need not be listed here.
  fn scenario_fixtures(
    &self,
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
    for kind in ["Before", "After", "BeforeStep", "AfterStep"] {
      for hook in self.applicable_hooks(kind, Some(tags)) {
        take(hook.fixture_set, hook.requested.as_ref());
      }
    }
    let set = dominant_fixture_set(&self.fixture_sets, &sets)?;
    Ok((set, names))
  }

  fn needs_browser(&self, scenario: &ScenarioExecution) -> Result<bool, String> {
    use ferridriver_test::fixture_graph::{resolution_order, resolve_dep};
    let matches: Vec<_> = scenario
      .steps
      .iter()
      .map(|step| self.registry.find_match(&step.text))
      .collect();
    if matches
      .iter()
      .flatten()
      .any(|matched| matched.def.fixtures.as_ref().is_none_or(|f| f.names.is_none()))
    {
      return Ok(true);
    }
    for kind in ["Before", "After", "BeforeStep", "AfterStep"] {
      if self
        .applicable_hooks(kind, Some(&scenario.tags))
        .iter()
        .any(|hook| hook.requested.is_none())
      {
        return Ok(true);
      }
    }
    let (set, requested) = self.scenario_fixtures(&matches, &scenario.tags)?;
    let slots = self.fixture_slots.get(set).map_or(&[][..], Vec::as_slice);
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

  /// The fixtures + `testInfo` a scenario runs against — lowered by the
  /// same core helper the Playwright-spec host uses, so a step body
  /// sees exactly what a test body sees. The `use` bag is the project's
  /// `use` block overlaid with the scenario's own `@use(...)` tags.
  fn world_data(scenario: &ScenarioExecution, scenario_world: &BrowserWorld) -> TestWorldData {
    let test_info = scenario_world.test_info();
    let config_use = test_info
      .config_snapshot
      .as_ref()
      .and_then(|c| serde_json::to_value(&c.browser.use_options).ok());
    let use_options = ferridriver_test::host::merge_use_options(
      config_use.as_ref(),
      crate::translate::scenario_use_options(scenario).as_ref(),
    );
    let file = scenario.feature_path.display().to_string();
    let mut world = ferridriver_test::host::world_data(ferridriver_test::host::WorldMeta {
      test_info,
      title: &scenario.name,
      title_path: &test_info.title_path,
      file: &file,
      line: u32::try_from(crate::translate::scenario_line(scenario).unwrap_or(0)).unwrap_or(0),
      tags: &scenario.tags,
      // A scenario expected to fail is expressed as an annotation the
      // runner acts on, not as an inverted step outcome.
      expected_status: ferridriver_test::model::ExpectedStatus::Pass,
      browser_config: scenario_world.browser_config(),
      base_url: test_info.config_snapshot.as_ref().and_then(|c| c.base_url.as_deref()),
      use_options,
    });
    if let Ok(fixtures) = scenario_world.fixtures() {
      world.page = Some(Arc::clone(&fixtures.page));
      world.context = Some(Arc::clone(&fixtures.context));
      world.browser = Some(Arc::clone(&fixtures.browser));
    }
    world.request = Some(Arc::new(scenario_world.request().clone()));
    world
  }

  /// Execute one expanded scenario: bind its World from the fixtures,
  /// run `Before` hooks, the steps, then `After` hooks.
  pub async fn run_scenario(&self, scenario: &ScenarioExecution, world: &mut BrowserWorld) -> JsScenarioResult {
    let vm = self.session.vm_handle();

    // Mirror the Rust executor: scope `world.resolve_fixture_path(...)`
    // to the feature file's directory so steps like
    // `I mock requests to "..." with fixture "mocks/page.html"` resolve
    // relative to the feature, not the process cwd. Without this the
    // JS-driven path resolves against cwd and every fixture-file step
    // errors with `No such file or directory`.
    if let Some(dir) = scenario.feature_path.parent() {
      world.set_feature_dir(dir.to_path_buf());
    }

    // Match every step up front: a scenario's fixture chain is decided
    // by what its steps destructure, and that has to be known before
    // the first `Before` hook runs. The matches are then consumed by
    // the execution loop below, so no step is matched twice.
    let matches: Vec<Result<StepMatch<'_>, MatchError>> = scenario
      .steps
      .iter()
      .map(|step| self.registry.find_match(&step.text))
      .collect();

    let (fixture_set, requested) = match self.scenario_fixtures(&matches, &scenario.tags) {
      Ok(v) => v,
      Err(msg) => return Self::world_failure(scenario, msg),
    };
    let spec = ScenarioSpec {
      world: Self::world_data(scenario, world),
      parameters: self.world_parameters.clone(),
      fixture_set,
      requested,
      source_label: self.bundle.module_name.clone(),
    };
    let bridge = Arc::new(InfoBridge::new(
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
    ));

    if let Err(e) = begin_scenario(&vm, spec, Arc::clone(&bridge) as _).await {
      let message = self.bundle.format_error(&e);
      // A factory that failed halfway may have parked earlier ones at
      // their `use()`; resume them, or they leak into the next scenario
      // with nothing left holding their teardown.
      if let Err(teardown) = end_scenario(&vm).await {
        tracing::warn!(
          target: "ferridriver::bdd",
          error = %self.bundle.format_error(&teardown),
          "fixture teardown after a failed scenario setup"
        );
      }
      return Self::world_failure(scenario, message);
    }

    let mut steps = Vec::with_capacity(scenario.steps.len());
    let mut failed = false;

    let before_arg = HookArg {
      name: scenario.name.clone(),
      uri: scenario.feature_path.display().to_string(),
      tags: scenario.tags.clone(),
      status: "PENDING".to_string(),
      message: None,
    };
    if let Err(msg) = self.run_hooks("Before", Some(&scenario.tags), Some(&before_arg)).await {
      steps.push(JsStepResult {
        keyword: "Before".into(),
        text: "hook".into(),
        line: 0,
        duration: Duration::ZERO,
        status: JsStepStatus::Failed(msg),
      });
      failed = true;
    }

    if !failed {
      failed = self.run_steps(world, scenario, matches, &mut steps).await;
    }
    if self.finish_scenario(&vm, world, scenario, failed, &mut steps).await {
      failed = true;
    }

    // Runtime annotations into the test result, and any step a mid-step
    // failure left open closed, exactly as the spec host does.
    bridge.flush().await;

    JsScenarioResult {
      name: scenario.name.clone(),
      tags: scenario.tags.clone(),
      passed: !failed,
      steps,
    }
  }

  /// Run the scenario's steps in order, each after its predecessor
  /// passed; once one does not, the rest are reported skipped. Returns
  /// whether a step did not pass.
  async fn run_steps(
    &self,
    world: &mut BrowserWorld,
    scenario: &ScenarioExecution,
    matches: Vec<Result<StepMatch<'_>, MatchError>>,
    steps: &mut Vec<JsStepResult>,
  ) -> bool {
    let mut failed = false;
    let test_info = Arc::clone(world.test_info());
    let feature_path = scenario.feature_path.display().to_string();
    for (step, matched) in scenario.steps.iter().zip(matches) {
      let handle = open_step(&test_info, &feature_path, step).await;
      if failed {
        handle.skip(None);
        steps.push(JsStepResult {
          keyword: step.keyword.clone(),
          text: step.text.clone(),
          line: step.line,
          duration: Duration::ZERO,
          status: JsStepStatus::Skipped,
        });
        continue;
      }
      let started = Instant::now();
      let status = self.run_step(world, scenario, step, matched, handle).await;
      failed = !matches!(status, JsStepStatus::Passed);
      steps.push(JsStepResult {
        keyword: step.keyword.clone(),
        text: step.text.clone(),
        line: step.line,
        duration: started.elapsed(),
        status,
      });
    }
    failed
  }

  /// Run the `After` hooks, then tear the scenario's fixtures down.
  /// Returns whether either failed.
  async fn finish_scenario(
    &self,
    vm: &VmHandle,
    world: &BrowserWorld,
    scenario: &ScenarioExecution,
    failed: bool,
    steps: &mut Vec<JsStepResult>,
  ) -> bool {
    let mut teardown_failed = false;
    // After hooks always run (cleanup), even on failure. Pass the
    // scenario result so `After(s => { if (s.result.status === 'FAILED')
    // ... })` works (the screenshot-on-failure idiom).
    let after_msg = steps.iter().find_map(|s| match &s.status {
      JsStepStatus::Failed(m) | JsStepStatus::Undefined(m) => Some(m.clone()),
      JsStepStatus::Pending => Some(format!("pending: {}{}", s.keyword, s.text)),
      _ => None,
    });
    let after_arg = HookArg {
      name: scenario.name.clone(),
      uri: scenario.feature_path.display().to_string(),
      tags: scenario.tags.clone(),
      status: if failed { "FAILED" } else { "PASSED" }.to_string(),
      message: after_msg,
    };
    if let Err(msg) = self.run_hooks("After", Some(&scenario.tags), Some(&after_arg)).await {
      world.test_info().record_step(ferridriver_test::model::RecordedStep {
        title: "After hook".to_string(),
        category: ferridriver_test::model::StepCategory::Hook,
        status: ferridriver_test::model::StepStatus::Failed,
        duration: Duration::ZERO,
        error: Some(msg.clone()),
        metadata: None,
      });
      steps.push(JsStepResult {
        keyword: "After".into(),
        text: "hook".into(),
        line: 0,
        duration: Duration::ZERO,
        status: JsStepStatus::Failed(msg),
      });
      teardown_failed = true;
    }

    // Teardown last: the fixture factories resume (LIFO) only once the
    // last step and every `After` hook are done with what they set up.
    if let Err(e) = end_scenario(vm).await {
      steps.push(JsStepResult {
        keyword: "Fixture".into(),
        text: "teardown".into(),
        line: 0,
        duration: Duration::ZERO,
        status: JsStepStatus::Failed(self.bundle.format_error(&e)),
      });
      teardown_failed = true;
    }
    teardown_failed
  }

  /// Run one matched step between its `BeforeStep` and `AfterStep`
  /// hooks, closing `step_handle` with the outcome.
  async fn run_step(
    &self,
    world: &mut BrowserWorld,
    scenario: &ScenarioExecution,
    step: &crate::scenario::ScenarioStep,
    matched: Result<StepMatch<'_>, MatchError>,
    step_handle: ferridriver_test::model::StepHandle,
  ) -> JsStepStatus {
    // BeforeStep hooks — mirror the Rust executor: a failing
    // step-scoped hook warns but never fails the step itself, and
    // skipped steps (after a failure) get no step hooks at all.
    let step_hook_arg = HookArg {
      name: scenario.name.clone(),
      uri: scenario.feature_path.display().to_string(),
      tags: scenario.tags.clone(),
      status: "PENDING".to_string(),
      message: None,
    };
    if let Err(msg) = self
      .run_hooks("BeforeStep", Some(&scenario.tags), Some(&step_hook_arg))
      .await
    {
      tracing::warn!(step = %step.text, "BeforeStep hook failed: {msg}");
    }

    let status = match matched {
      // An ambiguous step is a definition bug, not a missing
      // definition: it fails the scenario even under --no-strict,
      // exactly as the Rust-step executor treats it.
      Err(e @ crate::step::MatchError::Ambiguous { .. }) => JsStepStatus::Failed(e.to_string()),
      Err(e) => {
        // JS step authors need a JS snippet, not a Rust skeleton.
        let snip = crate::snippet::generate_js_snippet(
          &step.keyword,
          &step.text,
          step.table.is_some(),
          step.docstring.is_some(),
        );
        JsStepStatus::Undefined(format!("{e}\n\nImplement with:\n\n{snip}"))
      },
      Ok(m) => {
        let fut = (m.def.handler)(world, m.params, step.table.as_ref(), step.docstring.as_deref());
        match fut.await {
          Ok(()) => JsStepStatus::Passed,
          Err(e) if e.pending => JsStepStatus::Pending,
          Err(e) => JsStepStatus::Failed(e.to_string()),
        }
      },
    };
    // AfterStep hooks — always run for an executed step (even on
    // failure), reverse registration order, warn-only on error.
    let after_step_arg = HookArg {
      name: scenario.name.clone(),
      uri: scenario.feature_path.display().to_string(),
      tags: scenario.tags.clone(),
      status: match &status {
        JsStepStatus::Passed => "PASSED".to_string(),
        JsStepStatus::Pending => "PENDING".to_string(),
        JsStepStatus::Skipped => "SKIPPED".to_string(),
        JsStepStatus::Failed(_) | JsStepStatus::Undefined(_) => "FAILED".to_string(),
      },
      message: match &status {
        JsStepStatus::Failed(m) | JsStepStatus::Undefined(m) => Some(m.clone()),
        _ => None,
      },
    };
    if let Err(msg) = self
      .run_hooks("AfterStep", Some(&scenario.tags), Some(&after_step_arg))
      .await
    {
      tracing::warn!(step = %step.text, "AfterStep hook failed: {msg}");
    }

    match &status {
      JsStepStatus::Passed => step_handle.end(None),
      JsStepStatus::Skipped => step_handle.skip(None),
      JsStepStatus::Pending => step_handle.pending(None),
      JsStepStatus::Undefined(msg) => step_handle.pending(Some(msg.clone())),
      JsStepStatus::Failed(msg) => step_handle.end(Some(msg.clone())),
    }
    status
  }

  /// A scenario that never got as far as its first step: the fixture
  /// chain could not be chosen, or building the world failed.
  fn world_failure(scenario: &ScenarioExecution, message: String) -> JsScenarioResult {
    JsScenarioResult {
      name: scenario.name.clone(),
      tags: scenario.tags.clone(),
      steps: vec![JsStepResult {
        keyword: "World".into(),
        text: "bind fixtures".into(),
        line: 0,
        duration: Duration::ZERO,
        status: JsStepStatus::Failed(message),
      }],
      passed: false,
    }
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
    registry
      .register_param_type(CustomParamType {
        name: pt.name.clone(),
        regex: pt.regexp.clone(),
        transformer: None,
      })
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
    let loc = StepLocation {
      file: JS_STEP_LOCATION,
      line: 0,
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

/// The step registry a worker would build from `bundle`, for matching
/// steps without running them (`--dry-run`, `--list`). The bundle's top
/// level is evaluated, as cucumber's dry run loads support code, but no
/// hook runs and no browser is involved.
///
/// # Errors
/// When the step bundle fails to evaluate or registers an invalid step.
pub async fn collect_step_registry(
  bundle: Arc<CompiledBundle>,
  cwd: &Path,
  setup: &BddSessionSetup,
) -> anyhow::Result<StepRegistry> {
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
    caps: BDD_SCRIPT_CAPS.get().cloned().unwrap_or_default(),
    session: None,
  };
  let engine_config = ScriptEngineConfig {
    sidecars: BDD_SIDECARS.get().cloned().unwrap_or_default(),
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
  step_registry(&vm, &bundle, &snapshot, setup.builtin_steps)
}

fn js_step_handler(vm: VmHandle, idx: usize, bundle: Arc<CompiledBundle>) -> StepHandler {
  Arc::new(move |_world, params, table, doc| {
    let vm = vm.clone();
    let bundle = Arc::clone(&bundle);
    let params_json: Vec<JsArg> = params.iter().map(step_param_to_jsarg).collect();
    let data_table: Option<Vec<Vec<String>>> = table.map(|t| t.raw().to_vec());
    let doc_string: Option<String> = doc.map(str::to_string);
    Box::pin(async move {
      match invoke_step(
        &vm,
        idx,
        &params_json,
        data_table.as_deref(),
        doc_string.as_deref(),
        &bundle.module_name,
      )
      .await
      {
        Ok(StepOutcome::Passed | StepOutcome::Skipped) => Ok(()),
        Ok(StepOutcome::Pending) => Err(StepError::pending("step returned 'pending'")),
        Err(e) => Err(StepError::from(bundle.format_error(&e))),
      }
    })
  })
}

fn step_param_to_jsarg(p: &StepParam) -> JsArg {
  match p {
    StepParam::String(s) | StepParam::Word(s) => JsArg::Str(s.clone()),
    StepParam::Int(i) => JsArg::Int(*i),
    StepParam::Float(f) => JsArg::Float(*f),
    StepParam::Custom { type_name, value } => JsArg::Custom {
      type_name: type_name.clone(),
      raw: value.clone(),
    },
    StepParam::Absent => JsArg::Null,
  }
}

// ── Per-worker session cache + TestRunner integration ────────────────
//
// Per-worker `OnceCell`s keyed by `worker_index`. The outer `DashMap`
// is sharded so concurrent workers fetching their own slot don't
// contend on a single mutex. The inner `OnceCell` is per-worker, so
// `JsBddSession::load(...)` for worker N proceeds in parallel with
// worker M's load — only the same worker's repeated calls collapse to
// one init (the desired behaviour). Previous design used
// `Mutex<HashMap>` and held the lock across `load().await`, which
// serialised the first-scenario session load across every worker.

type WorkerSessionCell = OnceCell<Arc<JsBddSession>>;
/// Keyed on the worker AND the step graph it loads.
///
/// Two projects can bring different `steps` globs, and a worker runs
/// scenarios from both. Keyed on the worker alone, the second project's
/// scenarios would silently execute against the first project's step
/// definitions — the `OnceCell` is already initialised, so nothing
/// fails, it just answers with the wrong registry. Projects that share
/// a step graph still share one VM, because the key is the bundle's
/// content.
type WorkerSessions = DashMap<SessionKey, Arc<WorkerSessionCell>>;

/// A worker, the step graph it loads, and, under `isolate`, the feature
/// file or scenario the VM belongs to (`None` shares it across them).
type SessionKey = (u32, u64, Option<Arc<str>>);
static WORKER_SESSIONS: OnceLock<WorkerSessions> = OnceLock::new();

/// Content key for a compiled step bundle.
fn bundle_key(bundle: &CompiledBundle) -> u64 {
  use std::hash::{Hash, Hasher};
  let mut h = rustc_hash::FxHasher::default();
  bundle.module_name.hash(&mut h);
  bundle.bytecode.hash(&mut h);
  h.finish()
}

/// The `[scripting]` sandbox caps the BDD step VM runs with. Set once
/// by the `ferridriver bdd` entry point from resolved config (mirrors
/// how the MCP server threads them); unset ⇒ locked down
/// ([`ScriptCaps::default`]), the safe default for the macro/harness
/// path that has no config.
static BDD_SCRIPT_CAPS: OnceLock<ferridriver_script::ScriptCaps> = OnceLock::new();

/// Install the BDD step VM sandbox caps (the env allow-list). Call
/// before the run; idempotent (first set wins).
pub fn set_bdd_script_caps(caps: ferridriver_script::ScriptCaps) {
  let _ = BDD_SCRIPT_CAPS.set(caps);
}

/// Declared sidecar specs the BDD step VM exposes as
/// `sidecars.connect(name)`. Set once by the `ferridriver bdd` entry from
/// resolved config (same threading as [`BDD_SCRIPT_CAPS`]); unset ⇒ no
/// declared sidecars (`sidecars.connect` rejects every name).
static BDD_SIDECARS: OnceLock<Vec<ferridriver_script::sidecar::SidecarSpec>> = OnceLock::new();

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

/// Install the declared sidecar specs for the BDD step VM. Call before the
/// run; idempotent (first set wins).
pub fn set_bdd_sidecars(sidecars: Vec<ferridriver_script::sidecar::SidecarSpec>) {
  let _ = BDD_SIDECARS.set(sidecars);
}

/// The caps a BDD step VM runs with — also what the extension gate is
/// checked against, so a package's `requires` is answered by the same
/// environment its tools will run in.
#[must_use]
pub fn bdd_script_caps() -> ferridriver_script::ScriptCaps {
  BDD_SCRIPT_CAPS.get().cloned().unwrap_or_default()
}

#[must_use]
pub fn bdd_sidecars() -> Vec<ferridriver_script::sidecar::SidecarSpec> {
  BDD_SIDECARS.get().cloned().unwrap_or_default()
}

/// Finish sessions left after an interrupted run. Normal workers register
/// cleanup with their fixture scope, before their browser closes.
pub async fn teardown_worker_sessions() {
  let Some(map) = WORKER_SESSIONS.get() else { return };
  let keys: Vec<SessionKey> = map.iter().map(|entry| entry.key().clone()).collect();
  for key in keys {
    teardown_worker_session(key).await;
  }
}

async fn teardown_worker_session(key: SessionKey) {
  let Some(map) = WORKER_SESSIONS.get() else { return };
  let Some((_, cell)) = map.remove(&key) else { return };
  let Some(session) = cell.get() else { return };
  let worker = key.0;
  if let Err(e) = session.after_all().await {
    tracing::warn!(target: "ferridriver::bdd", worker, error = %e, "AfterAll hook failed");
  }
  if let Err(e) = session.teardown_worker_fixtures().await {
    tracing::warn!(target: "ferridriver::bdd", worker, error = %e, "worker fixture teardown failed");
  }
}

async fn worker_session(
  worker_index: u32,
  bundle: Arc<CompiledBundle>,
  bundle_key: u64,
  cwd: Arc<Path>,
  setup: BddSessionSetup,
  fixtures: &FixturePool,
  feature: &Path,
  scenario_id: &str,
) -> Result<Arc<JsBddSession>, String> {
  let owner = fixtures
    .scope_root(ferridriver_test::FixtureScope::Worker)
    .ok_or_else(|| "BDD session requires a worker fixture scope".to_string())?;
  let map = WORKER_SESSIONS.get_or_init(DashMap::new);
  let feature: Option<Arc<str>> = match setup.isolate {
    ferridriver_test::config::BddIsolation::Worker => None,
    ferridriver_test::config::BddIsolation::Feature => Some(Arc::from(feature.display().to_string())),
    ferridriver_test::config::BddIsolation::Scenario => Some(Arc::from(scenario_id)),
  };
  let mut setup = setup;
  setup.worker_index = Some(worker_index);
  if feature.is_some() {
    // A worker runs one file at a time: the VM of any other file it ran
    // is finished, so its AfterAll runs and its fixtures tear down now.
    let finished: Vec<SessionKey> = map
      .iter()
      .map(|entry| entry.key().clone())
      .filter(|key| key.0 == worker_index && key.1 == bundle_key && key.2 != feature)
      .collect();
    for key in finished {
      teardown_worker_session(key).await;
    }
  }
  let key: SessionKey = (worker_index, bundle_key, feature);
  let cell = map
    .entry(key.clone())
    .or_insert_with(|| Arc::new(OnceCell::new()))
    .clone();
  cell
    .get_or_try_init(|| async move {
      let session = Arc::new(
        Box::pin(JsBddSession::load(bundle, &cwd, &setup))
          .await
          .map_err(|e| e.to_string())?,
      );
      let name = format!("__bdd_session_{bundle_key}_{}", key.2.as_deref().unwrap_or_default());
      owner.inject(&name, Arc::clone(&session));
      owner.register_teardown(
        &name,
        Arc::clone(&session) as _,
        Arc::new(move |_| {
          let key = key.clone();
          Box::pin(async move {
            teardown_worker_session(key).await;
            Ok(())
          })
        }),
      );
      Ok::<_, String>(session)
    })
    .await
    .cloned()
}

/// The world a JS scenario runs in: browser fixtures only when one of its
/// steps or hooks needs them.
async fn scenario_world(
  pool: &FixturePool,
  session: &JsBddSession,
  scenario: &ScenarioExecution,
  test_info: &Arc<TestInfo>,
  request: Arc<ferridriver::http_client::HttpClient>,
  browser_config: &ferridriver_test::config::BrowserConfig,
) -> Result<BrowserWorld, ferridriver_test::model::TestFailure> {
  use ferridriver_test::model::TestFailure;
  let world = if session.needs_browser(scenario).map_err(TestFailure::msg)? {
    let browser = pool
      .get("browser")
      .await
      .map_err(|e| TestFailure::wrap("fixture 'browser' failed", &e))?;
    let context = pool
      .get("context")
      .await
      .map_err(|e| TestFailure::wrap("fixture 'context' failed", &e))?;
    let page = pool
      .get("page")
      .await
      .map_err(|e| TestFailure::wrap("fixture 'page' failed", &e))?;
    BrowserWorld::new(TestFixtures {
      browser,
      page,
      context,
      request,
      test_info: Arc::clone(test_info),
      modifiers: Arc::new(ferridriver_test::model::TestModifiers::default()),
      browser_config: browser_config.clone(),
      bdd_args: None,
      bdd_data_table: None,
      bdd_doc_string: None,
    })
  } else {
    BrowserWorld::without_browser(Arc::clone(test_info), request, browser_config.clone())
  };
  Ok(world)
}

/// The test outcome of a finished JS scenario.
fn scenario_verdict(result: &JsScenarioResult, strict: bool) -> Result<(), ferridriver_test::model::TestFailure> {
  if result.passed {
    return Ok(());
  }
  // Non-strict mode: undefined / pending steps don't fail the
  // test — they're reported as `StepStatus::Pending` and the
  // scenario passes overall (mirrors the Rust executor's
  // `Err(e) if e.pending && !self.strict` branch).
  let only_pending = !strict
    && result.steps.iter().all(|s| {
      matches!(
        s.status,
        JsStepStatus::Passed | JsStepStatus::Skipped | JsStepStatus::Pending | JsStepStatus::Undefined(_)
      )
    });
  if only_pending {
    return Ok(());
  }
  let msg = result
    .steps
    .iter()
    .find_map(|s| match &s.status {
      JsStepStatus::Failed(m) | JsStepStatus::Undefined(m) => Some(m.clone()),
      JsStepStatus::Pending => Some(format!("pending: {}{}", s.keyword, s.text)),
      _ => None,
    })
    .unwrap_or_else(|| "scenario failed".to_string());
  Err(ferridriver_test::model::TestFailure::msg(msg))
}

/// How a feature's scenarios are scheduled. A feature with a VM of its
/// own (`isolate = "feature"`) is one worker's, start to finish.
fn suite_mode(is_serial: bool, isolate: ferridriver_test::config::BddIsolation) -> ferridriver_test::model::SuiteMode {
  use ferridriver_test::model::SuiteMode;
  if is_serial {
    SuiteMode::Serial
  } else if isolate == ferridriver_test::config::BddIsolation::Feature {
    SuiteMode::Ordered
  } else {
    SuiteMode::Parallel
  }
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
/// execute through per-worker JS sessions. Reuses the core
/// `feature`/`scenario`/`filter` expansion and the shared
/// annotation/ordering helpers — only the per-scenario `test_fn`
/// differs from the Rust-step path.
#[must_use]
pub fn translate_features_js(
  feature_set: &FeatureSet,
  config: &ferridriver_test::config::TestConfig,
  bundle: &Arc<CompiledBundle>,
  cwd: &Path,
  extensions: Arc<[ferridriver_script::ExtensionBinding]>,
  options: &crate::scenario::ExpandOptions,
) -> ferridriver_test::model::TestPlan {
  use ferridriver_test::model::{ExpectedStatus, Hooks, TestCase, TestFailure, TestFn, TestSuite};

  let cwd: Arc<Path> = Arc::from(cwd);
  let step_graph = bundle_key(bundle);
  // Open `use` keys travel with the plan: what each one means is only
  // decidable once a worker VM has evaluated the step bundle and its
  // `test.extend` chains exist.
  let setup = BddSessionSetup {
    world_parameters: config.world_parameters.clone(),
    open_use_keys: config.open_use_keys().into_iter().cloned().collect(),
    extensions,
    builtin_steps: config.builtin_steps,
    isolate: config.isolate,
    worker_index: None,
  };
  let browser_config = Arc::new(config.browser.clone());
  let mut suites = Vec::new();

  for feature in &feature_set.features {
    let scenarios = crate::scenario::expand_feature_with(feature, options);
    if scenarios.is_empty() {
      continue;
    }
    let feature_name = feature.feature.name.clone();
    let feature_path = feature.path.display().to_string();
    let is_serial = scenarios.iter().any(|s| s.tags.iter().any(|t| t == "@serial"));

    let mut tests = Vec::new();
    for scenario in scenarios {
      // Build the immutable TestCase metadata up front, then move the
      // scenario into an Arc so the per-invocation closure shares it via a
      // refcount bump instead of deep-cloning the step Vec twice (mirrors
      // the Rust-step path in `translate::translate_scenario`).
      let id = crate::translate::scenario_id(&scenario, crate::translate::scenario_line(&scenario));
      let scenario_key = scenario_vm_key(&scenario);
      let annotations = crate::translate::scenario_annotations(&scenario);
      let use_options = crate::translate::scenario_use_options(&scenario);
      let metadata = serde_json::to_value(&scenario.source).ok();
      let scenario = Arc::new(scenario);

      let bundle = Arc::clone(bundle);
      let cwd = Arc::clone(&cwd);
      let browser_config = Arc::clone(&browser_config);
      let bdd_strict = config.strict;
      let setup = setup.clone();

      let test_fn: TestFn = Arc::new(move |pool: FixturePool| {
        let scenario = Arc::clone(&scenario);
        let scenario_key = Arc::clone(&scenario_key);
        let bundle = Arc::clone(&bundle);
        let cwd = Arc::clone(&cwd);
        let browser_config = Arc::clone(&browser_config);
        let bdd_strict = bdd_strict;
        let step_graph = step_graph;
        let setup = setup.clone();
        Box::pin(async move {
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
            bundle,
            step_graph,
            cwd,
            setup,
            &pool,
            &scenario.feature_path,
            &scenario_key,
          ))
          .await
          .map_err(|e| TestFailure::msg(format!("JS step load failed: {e}")))?;

          let mut world = scenario_world(&pool, &session, &scenario, &test_info, request, &browser_config).await?;

          let result = session.run_scenario(&scenario, &mut world).await;
          forward_attachments(&test_info, session.drain_attachments().await).await;

          scenario_verdict(&result, bdd_strict)
        })
      });

      tests.push(TestCase {
        metadata,
        id,
        test_fn,
        fixture_requests: vec!["test_info".to_string(), "request".to_string()],
        annotations,
        timeout: None,
        retries: None,
        expected_status: ExpectedStatus::Pass,
        use_options,
      });
    }

    suites.push(TestSuite {
      serial_scope: None,
      name: feature_name,
      file: feature_path,
      tests,
      hooks: Hooks::default(),
      annotations: Vec::new(),
      mode: suite_mode(is_serial, config.isolate),
    });
  }

  let total_tests = suites.iter().map(|s| s.tests.len()).sum();
  ferridriver_test::model::TestPlan {
    repetitions_expanded: false,
    suites,
    total_tests,
    shard: None,
  }
}
