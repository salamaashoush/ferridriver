//! TypeScript test-file front-end for the ferridriver test runner.
//!
//! Mirrors `ferridriver-bdd`'s role for `.test.ts`/`.spec.ts` files:
//! discover files from `[test].testMatch`, rolldown-bundle them once to
//! `QuickJS` bytecode, evaluate the bundle in a collection session to
//! snapshot every `test`/`describe` registration, translate the
//! snapshot into a core [`TestPlan`], and execute each body through a
//! per-worker `QuickJS` session — all inside the single
//! `ferridriver-test` `TestRunner` pipeline (workers, fixtures,
//! retries, reporters, tracing).
//!
//! This is the only crate that depends on both `ferridriver-script`
//! and `ferridriver-test`; it contains no rquickjs code — every VM
//! interaction goes through the typed surface `ferridriver-script`
//! exports (`collect_tests`, `run_test_body`, `run_standalone_hook`,
//! [`ferridriver_test::host::TestHostBridge`]).

mod translate;

use ferridriver_script::CompiledBundleExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use dashmap::DashMap;
use ferridriver_script::{CollectedTests, CompiledBundle, bundle_and_compile_named, collect_tests, eval_bundle};
use ferridriver_test::config::{CliOverrides, FilePattern, TestConfig};
use ferridriver_test::discovery::FileMatcher;
use ferridriver_test::model::TestPlan;
use tokio::sync::OnceCell;

pub use ferridriver_test::host::InfoBridge;
pub use translate::translate_tests;

/// Bundle module label — appears in stack frames before source-map
/// remap and namespaces the bytecode disk cache.
const BUNDLE_NAME: &str = "ferridriver-tests.js";

/// The `[scripting]` sandbox caps the test VM runs with. Set once by
/// the `ferridriver test` entry point from resolved config; unset ⇒
/// locked down ([`ferridriver_script::ScriptCaps::default`]).
static TEST_SCRIPT_CAPS: OnceLock<ferridriver_script::ScriptCaps> = OnceLock::new();

/// Install the test VM sandbox caps. Call before the run; idempotent
/// (first set wins).
pub fn set_test_script_caps(caps: ferridriver_script::ScriptCaps) {
  let _ = TEST_SCRIPT_CAPS.set(caps);
}

/// Declared sidecar specs the test VM exposes as
/// `sidecars.connect(name)`. Same threading as
/// [`set_test_script_caps`].
static TEST_SIDECARS: OnceLock<Vec<ferridriver_script::sidecar::SidecarSpec>> = OnceLock::new();

pub fn set_test_sidecars(sidecars: Vec<ferridriver_script::sidecar::SidecarSpec>) {
  let _ = TEST_SIDECARS.set(sidecars);
}

/// Extensions the test VMs load, compiled once for the run. Same
/// threading as [`set_test_script_caps`]; unset ⇒ none, which is what a
/// harness binary with no config gets.
static TEST_EXTENSIONS: OnceLock<Vec<ferridriver_script::ExtensionBinding>> = OnceLock::new();

pub fn set_test_extensions(extensions: Vec<ferridriver_script::ExtensionBinding>) {
  let _ = TEST_EXTENSIONS.set(extensions);
}

/// The bindings every test VM installs — the collection session and each
/// worker alike, because a fixture or matcher an extension contributes
/// has to exist where tests are COLLECTED as well as where they run.
fn test_extensions() -> Vec<ferridriver_script::ExtensionBinding> {
  TEST_EXTENSIONS.get().cloned().unwrap_or_default()
}

fn test_caps() -> ferridriver_script::ScriptCaps {
  ferridriver_script::global_hooks::caps_with_suite_env(TEST_SCRIPT_CAPS.get().cloned().unwrap_or_default())
}

/// [`test_caps`] for tests that are given `variables`.
fn test_caps_with(variables: &Variables) -> ferridriver_script::ScriptCaps {
  ferridriver_script::global_hooks::caps_reading(test_caps(), variables.keys().cloned())
}

/// The engine config a test VM runs with. One function, because the
/// collection session and a worker diverging is how a registration
/// index shifts between the two.
fn test_engine_config(
  console: Option<Arc<dyn ferridriver_script::ConsoleSink>>,
  variables: &Variables,
) -> ferridriver_script::ScriptEngineConfig {
  ferridriver_script::ScriptEngineConfig {
    sidecars: TEST_SIDECARS.get().cloned().unwrap_or_default(),
    console_sink: console,
    env: test_env(variables),
    ..Default::default()
  }
}

/// Environment variables only these tests see.
type Variables = std::collections::BTreeMap<String, String>;

fn test_env(variables: &Variables) -> Vec<(String, String)> {
  let own = variables.iter().map(|(name, value)| (name.clone(), value.clone()));
  ferridriver_test::config::run_env().into_iter().chain(own).collect()
}

/// Discover test entry files for the config's `testMatch` globs,
/// resolved against `cwd` (and `testDir` when set). `.feature` globs
/// belong to the BDD path and are skipped here; `testIgnore` prunes.
///
/// With projects, each collects its own files under its own `testDir`,
/// `testMatch` and `testIgnore` (falling back to the config's), as
/// Playwright's `collectFilesForProject` does, and the bundle holds every
/// project's; the runner then gives each project only its own.
///
/// A file `scriptMatch` also names is a script, not a test file.
#[must_use]
pub fn discover_test_files(config: &TestConfig, cwd: &Path) -> Vec<PathBuf> {
  let scripts = discover_script_files(config, cwd);
  let mut files = if config.projects.is_empty() {
    discover_sources(config, cwd, &config.test_match)
  } else {
    let mut files: Vec<PathBuf> = config
      .projects
      .iter()
      .flat_map(|project| {
        let merged = with_default_match(config.merge_project(project));
        discover_sources(&merged, cwd, &merged.test_match)
      })
      .collect();
    files.sort();
    files.dedup();
    files
  };
  files.retain(|file| !scripts.contains(file));
  files
}

/// A config naming no test files of its own discovers Playwright's
/// default ones, unless it names only scripts.
fn with_default_match(mut config: TestConfig) -> TestConfig {
  if config.test_match.is_empty() && config.script_match.is_empty() {
    config.test_match = DEFAULT_TEST_MATCH.iter().map(|s| (*s).into()).collect();
  }
  config
}

/// Discover the files `scriptMatch` names, which run as plain scripts.
#[must_use]
pub fn discover_script_files(config: &TestConfig, cwd: &Path) -> Vec<PathBuf> {
  discover_sources(config, cwd, &config.script_match)
}

fn discover_sources<P: Clone + Into<FilePattern>>(config: &TestConfig, cwd: &Path, patterns: &[P]) -> Vec<PathBuf> {
  let base = match &config.test_dir {
    Some(dir) => cwd.join(dir),
    None => cwd.to_path_buf(),
  };
  let ignore = FileMatcher::new(&config.test_ignore);
  let git = config
    .respects_git_ignore()
    .then(|| ferridriver_test::git_ignore::GitIgnore::below(&base));
  // A path that leads out of the test directory names files on its own.
  let (elsewhere, within): (Vec<FilePattern>, Vec<FilePattern>) = patterns
    .iter()
    .map(|pattern| pattern.clone().into())
    .partition(|pattern| match pattern {
      FilePattern::Glob(glob) => Path::new(glob).is_absolute() || glob.starts_with(".."),
      FilePattern::RegExp(_) => false,
    });
  let mut files: Vec<PathBuf> = elsewhere
    .iter()
    .filter_map(|pattern| glob::glob(&base.join(pattern.to_string()).to_string_lossy()).ok())
    .flat_map(Iterator::flatten)
    .collect();
  let within = FileMatcher::new(&within);
  if !within.is_empty() {
    let left_out = |path: &Path, is_folder: bool| {
      (is_folder && ignore.covers(path)) || git.as_ref().is_some_and(|git| git.ignores(path, is_folder))
    };
    collect_files(&base, &left_out, &mut |file| {
      if within.matches(&file) {
        files.push(file);
      }
    });
  }
  files.retain(|file| ferridriver_script::is_source_file(file) && !ignore.matches(file));
  files.sort();
  files.dedup();
  files
}

/// Every file under `directory`, leaving out what Playwright's `collectFiles` does and what
/// `left_out` says of a path and whether it is a folder.
fn collect_files(directory: &Path, left_out: &impl Fn(&Path, bool) -> bool, found: &mut impl FnMut(PathBuf)) {
  let Ok(entries) = std::fs::read_dir(directory) else {
    return;
  };
  for entry in entries.flatten() {
    let path = entry.path();
    // Not through a linked directory, which may lead back here.
    if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
      let name = entry.file_name();
      if name != "node_modules" && name != ".git" && !left_out(&path, true) {
        collect_files(&path, left_out, found);
      }
    } else if path.is_file() && !left_out(&path, false) {
      found(path);
    }
  }
}

/// A loaded per-worker test session: one `QuickJS` VM with the bundled
/// test module evaluated (registrations live in the VM's registry).
pub struct JsTestSession {
  session: ferridriver_script::Session,
  console: Arc<TestConsole>,
}

/// Routes a spec's `console.*` to the test that printed it.
///
/// One per worker session: the console global is installed per VM, while
/// the output belongs to whichever test that VM is running. The test
/// invocation binds its buffer around the body and unbinds after, so a
/// line printed between tests (module top level, a stray timer) is
/// dropped rather than charged to the wrong test.
#[derive(Default)]
pub struct TestConsole {
  /// The running test, which owns both the buffer the line lands in and
  /// the bus it is published on.
  target: std::sync::Mutex<Option<Arc<ferridriver_test::model::TestInfo>>>,
}

impl std::fmt::Debug for TestConsole {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("TestConsole").finish_non_exhaustive()
  }
}

impl TestConsole {
  fn bind(&self, test_info: Arc<ferridriver_test::model::TestInfo>) {
    if let Ok(mut target) = self.target.lock() {
      *target = Some(test_info);
    }
  }

  fn unbind(&self) {
    if let Ok(mut target) = self.target.lock() {
      *target = None;
    }
  }
}

impl ferridriver_script::ConsoleSink for TestConsole {
  fn emit(&self, entry: &ferridriver_script::ConsoleEntry) {
    use ferridriver_script::ConsoleLevel;
    let Ok(target) = self.target.lock() else { return };
    let Some(test_info) = target.as_ref() else { return };
    // Node's split, which Playwright's reporters assume: warnings and
    // errors are stderr, everything else stdout.
    let stderr = matches!(entry.level, ConsoleLevel::Warn | ConsoleLevel::Error);
    test_info.emit_output(stderr, &entry.message);
  }
}

/// What a module registered, compared between the collection pass and
/// every worker. The fixture-set count matters as much as the test
/// count: a body resolves its fixtures by set INDEX, so a chain built
/// under a condition would silently point at another chain's fixtures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Registrations {
  tests: usize,
  fixture_sets: usize,
}

impl Registrations {
  fn of(collected: &ferridriver_script::CollectedTests) -> Self {
    Self {
      tests: collected.tests.len(),
      fixture_sets: collected.fixture_sets.len(),
    }
  }
}

impl JsTestSession {
  /// Create the worker session and evaluate the precompiled bundle.
  /// The registration count is checked against the collection pass —
  /// a mismatch means test files register nondeterministically
  /// (registration inside conditionals on ambient state), which would
  /// desync body indices from the plan.
  ///
  /// # Errors
  ///
  /// Fails when the session cannot be created, the bundle fails to
  /// evaluate, or the registration count diverges from the plan's.
  async fn load(
    bundle: Arc<CompiledBundle>,
    cwd: &Path,
    expected: Registrations,
    variables: &Variables,
  ) -> anyhow::Result<Self> {
    let run_ctx = ferridriver_script::RunContext {
      vars: Arc::new(ferridriver_script::InMemoryVars::new()),
      script_root: cwd.to_path_buf(),
      artifacts: None,
      page: None,
      browser_context: None,
      request: None,
      browser: None,
      extensions: test_extensions(),
      host: ferridriver_script::ExtensionHost::Test,
      caps: test_caps_with(variables),
      session: None,
    };
    let console = Arc::new(TestConsole::default());
    let engine_config = test_engine_config(
      Some(Arc::clone(&console) as Arc<dyn ferridriver_script::ConsoleSink>),
      variables,
    );
    let session = ferridriver_script::Session::create(engine_config, &run_ctx)
      .await
      .map_err(|e| anyhow::anyhow!("session create: {}", e.message))?;
    let vm = session.vm_handle();
    eval_bundle(&vm, &bundle)
      .await
      .map_err(|e| anyhow::anyhow!("test bundle failed to load: {}", bundle.format_error(&e)))?;
    let collected = collect_tests(&vm)
      .await
      .map_err(|e| anyhow::anyhow!("collect tests: {}", e.message))?;
    let registered = Registrations::of(&collected);
    if registered != expected {
      anyhow::bail!(
        "test registration is nondeterministic: collection saw {} tests and {} fixture sets, this worker \
         registered {} and {} — register tests and build `test.extend` / `mergeTests` chains unconditionally \
         at module top level",
        expected.tests,
        expected.fixture_sets,
        registered.tests,
        registered.fixture_sets
      );
    }
    Ok(Self { session, console })
  }

  #[must_use]
  pub fn session(&self) -> &ferridriver_script::Session {
    &self.session
  }

  /// Send this session's `console.*` to `test_info` until
  /// [`Self::release_console`].
  pub(crate) fn capture_console(&self, test_info: Arc<ferridriver_test::model::TestInfo>) {
    self.console.bind(test_info);
  }

  /// What is printed from here on belongs to no test.
  pub(crate) fn release_console(&self) {
    self.console.unbind();
  }

  #[must_use]
  pub fn vm_handle(&self) -> ferridriver_script::VmHandle {
    self.session.vm_handle()
  }
}

/// Per-plan worker-session pool: one `QuickJS` VM per worker index, owned
/// by the plan that created it. A pool per run (instead of a process
/// global) keeps concurrent `TestRunner` runs — parallel projects, the
/// runner's own tests — from evicting each other's live VMs, and makes
/// watch-mode invalidation trivial (new plan ⇒ new pool).
pub struct SessionPool {
  bundle: Arc<CompiledBundle>,
  cwd: Arc<Path>,
  expected: Registrations,
  /// Pre-loaded collection VM donated to the first worker that requests a
  /// session, eliminating one redundant `QuickJS` VM creation + bundle eval.
  seed: Mutex<Option<JsTestSession>>,
  slots: DashMap<u32, Arc<OnceCell<Arc<JsTestSession>>>>,
  variables: Variables,
  /// The files the bundle was made from, as they were then.
  sources: Vec<(PathBuf, Option<std::time::SystemTime>)>,
  /// What the worker fixtures' teardown may take before the VM is halted.
  teardown_limit: Option<Duration>,
}

impl SessionPool {
  fn new(
    bundle: Arc<CompiledBundle>,
    cwd: PathBuf,
    expected: Registrations,
    seed: Option<JsTestSession>,
    variables: Variables,
    timeout_ms: u64,
  ) -> Self {
    let sources = bundle.source_files(&cwd).into_iter();
    Self {
      sources: sources.map(|file| (file.clone(), modified(&file))).collect(),
      variables,
      bundle,
      cwd: Arc::from(cwd),
      expected,
      seed: Mutex::new(seed),
      slots: DashMap::new(),
      teardown_limit: (timeout_ms > 0).then(|| Duration::from_millis(timeout_ms)),
    }
  }

  /// Whether every file the plan was built from is still what it was.
  #[must_use]
  pub fn is_current(&self) -> bool {
    self.sources.iter().all(|(file, then)| modified(file) == *then)
  }

  pub(crate) async fn get(
    self: &Arc<Self>,
    worker_index: u32,
    fixtures: &ferridriver_test::FixturePool,
  ) -> Result<Arc<JsTestSession>, String> {
    let owner = fixtures
      .scope_root(ferridriver_test::FixtureScope::Worker)
      .ok_or_else(|| "test session requires a worker fixture scope".to_string())?;
    let cell = Arc::clone(
      &self
        .slots
        .entry(worker_index)
        .or_insert_with(|| Arc::new(OnceCell::new())),
    );
    let bundle = Arc::clone(&self.bundle);
    let cwd = Arc::clone(&self.cwd);
    let expected = self.expected;
    cell
      .get_or_try_init(|| async move {
        let seeded = self
          .seed
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .take();
        // Module top levels ran in it without what `globalSetup` put in the
        // environment since.
        let seeded = seeded.filter(|_| ferridriver_test::config::suite_env().is_empty());
        let session = match seeded {
          Some(s) => {
            // The collection VM was created before `webServer` started and
            // published `FERRIDRIVER_BASE_URL`; sync the run env into the
            // reused session before any test or child process reads it.
            s.session()
              .publish_env(&test_env(&self.variables))
              .await
              .map_err(|e| e.message)?;
            Arc::new(s)
          },
          None => Arc::new(
            JsTestSession::load(bundle, &cwd, expected, &self.variables)
              .await
              .map_err(|e| e.to_string())?,
          ),
        };
        let key = format!("__js_session_{:p}", Arc::as_ptr(self));
        owner.inject(&key, Arc::clone(&session));
        let sessions = Arc::clone(self);
        owner.register_teardown(
          &key,
          Arc::clone(&session) as _,
          Arc::new(move |_| {
            let sessions = Arc::clone(&sessions);
            Box::pin(async move {
              sessions
                .teardown_worker(worker_index)
                .await
                .map_err(ferridriver::FerriError::backend)
            })
          }),
        );
        Ok::<_, String>(session)
      })
      .await
      .cloned()
  }

  /// Resume every suspended worker-scoped fixture and drop the cached
  /// sessions. Call once after `TestRunner::run` returns.
  ///
  /// # Errors
  ///
  /// Every worker fixture teardown that failed, joined.
  pub async fn teardown(&self) -> Result<(), String> {
    let _ = self
      .seed
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .take();
    let workers: Vec<u32> = self.slots.iter().map(|entry| *entry.key()).collect();
    let mut errors = Vec::new();
    for worker in workers {
      errors.extend(self.teardown_worker(worker).await.err());
    }
    if errors.is_empty() {
      Ok(())
    } else {
      Err(errors.join("; "))
    }
  }

  async fn teardown_worker(&self, worker: u32) -> Result<(), String> {
    let Some((_, cell)) = self.slots.remove(&worker) else {
      return Ok(());
    };
    let Some(session) = cell.get() else { return Ok(()) };
    let torn_down = async {
      session.session().start_phase(self.teardown_limit).await?;
      ferridriver_script::teardown_worker_fixtures(&session.vm_handle()).await
    };
    torn_down
      .await
      .map_err(|e| format!("worker fixture teardown failed: {}", self.bundle.format_error(&e)))
  }
}

fn modified(file: &Path) -> Option<std::time::SystemTime> {
  file.metadata().and_then(|file| file.modified()).ok()
}

/// The compiled bundle + collection snapshot a plan is built from.
pub struct TsTestSource {
  pub bundle: Arc<CompiledBundle>,
  pub collected: CollectedTests,
  pub files: Vec<PathBuf>,
  /// Plain scripts, each compiled on its own: its top level runs as a
  /// test's body, never at collection.
  pub scripts: Vec<ScriptSource>,
  /// Pre-loaded collection VM ready to hand to the first worker.
  collected_session: Option<JsTestSession>,
}

/// One plain script and its module.
pub struct ScriptSource {
  pub file: PathBuf,
  pub bundle: Arc<CompiledBundle>,
}

/// Discover, bundle and collect — everything up to translation. Returns
/// `None` when no test files match (the caller decides whether that is
/// an error).
///
/// # Errors
///
/// Fails when bundling, the collection session, or bundle evaluation
/// fails.
pub async fn load_ts_tests(config: &TestConfig, cwd: &Path) -> anyhow::Result<Option<TsTestSource>> {
  load_ts_tests_with(config, cwd, &Variables::new()).await
}

async fn load_ts_tests_with(
  config: &TestConfig,
  cwd: &Path,
  variables: &Variables,
) -> anyhow::Result<Option<TsTestSource>> {
  let files = discover_test_files(config, cwd);
  let script_files = discover_script_files(config, cwd);
  if files.is_empty() && script_files.is_empty() {
    return Ok(None);
  }
  if !script_files.is_empty() && (!files.is_empty() || script_files.len() > 1) {
    ferridriver_script::bundle::mark_multi_graph_realm();
  }
  // Workers evaluate the test bundle whether or not there are test files,
  // so a run of scripts alone gets an empty one.
  let bundle = Arc::new(if files.is_empty() {
    ferridriver_script::compile_bundled_source("export {};\n", BUNDLE_NAME, None)
      .await
      .map_err(|e| anyhow::anyhow!("compile an empty test bundle: {}", e.message))?
  } else {
    bundle_and_compile_named(&files, cwd, BUNDLE_NAME)
      .await
      .map_err(|e| anyhow::anyhow!("bundle test files: {}", e.message))?
  });
  let mut scripts = Vec::with_capacity(script_files.len());
  for (index, file) in script_files.into_iter().enumerate() {
    // A name of its own per script: frames are mapped by module name.
    let name = format!("ferridriver-script-{index}.js");
    let script = bundle_and_compile_named(std::slice::from_ref(&file), cwd, &name)
      .await
      .map_err(|e| anyhow::anyhow!("bundle script {}: {}", file.display(), e.message))?;
    scripts.push(ScriptSource {
      file,
      bundle: Arc::new(script),
    });
  }

  // Collection session: built with the exact same `TestConsole` sink and
  // engine config as a worker session, so it is handed straight to the
  // first worker via `SessionPool` instead of being discarded and rebuilt.
  let run_ctx = ferridriver_script::RunContext {
    vars: Arc::new(ferridriver_script::InMemoryVars::new()),
    script_root: cwd.to_path_buf(),
    artifacts: None,
    page: None,
    browser_context: None,
    request: None,
    browser: None,
    extensions: test_extensions(),
    host: ferridriver_script::ExtensionHost::Test,
    caps: test_caps_with(variables),
    session: None,
  };
  let console = Arc::new(TestConsole::default());
  let engine_config = test_engine_config(
    Some(Arc::clone(&console) as Arc<dyn ferridriver_script::ConsoleSink>),
    variables,
  );
  let session = ferridriver_script::Session::create(engine_config, &run_ctx)
    .await
    .map_err(|e| anyhow::anyhow!("collection session: {}", e.message))?;
  let vm = session.vm_handle();
  eval_bundle(&vm, &bundle)
    .await
    .map_err(|e| anyhow::anyhow!("test bundle failed to load: {}", bundle.format_error(&e)))?;
  let collected = collect_tests(&vm)
    .await
    .map_err(|e| anyhow::anyhow!("collect tests: {}", e.message))?;
  Ok(Some(TsTestSource {
    bundle,
    collected,
    files,
    scripts,
    collected_session: Some(JsTestSession { session, console }),
  }))
}

/// Discover + bundle + collect + translate in one call — the plan the
/// `ferridriver test` CLI feeds to `TestRunner::run`, plus the session
/// pool to tear down after the run.
///
/// # Errors
///
/// Propagates [`load_ts_tests`] and [`translate_tests`] failures.
pub async fn build_ts_plan(config: &TestConfig, cwd: &Path) -> anyhow::Result<Option<(TestPlan, Arc<SessionPool>)>> {
  build_ts_plan_with(config, cwd, Variables::new()).await
}

/// [`build_ts_plan`] for tests that see `variables` in `process.env` beside
/// the run's own.
///
/// # Errors
///
/// As [`build_ts_plan`].
pub async fn build_ts_plan_with(
  config: &TestConfig,
  cwd: &Path,
  variables: std::collections::BTreeMap<String, String>,
) -> anyhow::Result<Option<(TestPlan, Arc<SessionPool>)>> {
  let Some(mut source) = load_ts_tests_with(config, cwd, &variables).await? else {
    return Ok(None);
  };
  let pool = Arc::new(SessionPool::new(
    Arc::clone(&source.bundle),
    cwd.to_path_buf(),
    Registrations::of(&source.collected),
    source.collected_session.take(),
    variables,
    config.timeout,
  ));
  let plan = translate_tests(&source, config, cwd, &pool)?;
  Ok(Some((plan, pool)))
}

/// Default discovery globs when neither config nor CLI narrowed them —
/// the Playwright convention.
const DEFAULT_TEST_MATCH: &[&str] = &["**/*.spec.ts", "**/*.test.ts"];

fn empty_plan() -> TestPlan {
  TestPlan {
    documents: std::sync::Arc::default(),
    repetitions_expanded: false,
    suites: Vec::new(),
    total_tests: 0,
    shard: None,
    fully_parallel: false,
  }
}

async fn global_hooks(
  config: &TestConfig,
  cwd: &Path,
) -> Result<ferridriver_test::model::TestHooks, ferridriver_script::ScriptError> {
  let realm = ferridriver_script::global_hooks::HookRealm {
    caps: test_caps(),
    sidecars: TEST_SIDECARS.get().cloned().unwrap_or_default(),
    extensions: test_extensions(),
    host: ferridriver_script::ExtensionHost::Test,
  };
  ferridriver_script::global_hooks::load(config, cwd, realm).await
}

/// The `ferridriver test` entry point: resolve discovery globs, build
/// the plan, and run it through the core `TestRunner` — plain runs and
/// `--watch`/`--ui` (each cycle re-bundles and swaps in a fresh
/// session pool, tearing down the previous cycle's).
pub async fn run_ts_tests_with(mut config: TestConfig, overrides: CliOverrides) -> i32 {
  let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

  // Extensions load ONCE for the run, through the gate every host uses,
  // and the bindings serve the collection session and every worker. The
  // CLI has populated `overrides.extensions` since extensions existed;
  // until now nothing on this host read it.
  if !overrides.extensions.is_empty() && TEST_EXTENSIONS.get().is_none() {
    let caps = TEST_SCRIPT_CAPS.get().cloned().unwrap_or_default();
    let sidecar_names: Vec<String> = TEST_SIDECARS
      .get()
      .map_or_default(|s| s.iter().map(|s| s.name.clone()).collect());
    let env = ferridriver_script::RequirementEnv::from_caps(&caps, &sidecar_names);
    set_test_extensions(
      ferridriver_script::load_bindings(
        &overrides.extensions,
        &env,
        &caps.extension_policy,
        ferridriver_script::ExtensionHost::Test,
      )
      .await,
    );
  }

  // Positional files narrow what the config's testMatch finds, as in
  // Playwright; the runner applies them per project (see
  // `ferridriver_test::discovery::FileFilter`).
  config = with_default_match(config);

  if overrides.ui || overrides.watch {
    return Box::pin(watch_ts_tests(config, overrides, cwd)).await;
  }

  let (plan, pool) = match build_ts_plan(&config, &cwd).await {
    Ok(Some(built)) => built,
    Ok(None) => {
      eprintln!(
        "Error: No tests found (testMatch: {:?}, scriptMatch: {:?})",
        config.test_match.iter().map(ToString::to_string).collect::<Vec<_>>(),
        config.script_match
      );
      return i32::from(!(overrides.pass_with_no_tests || config.pass_with_no_tests));
    },
    Err(e) => {
      eprintln!("{e}");
      return 1;
    },
  };
  let hooks = match global_hooks(&config, &cwd).await {
    Ok(hooks) => hooks,
    Err(e) => {
      eprintln!("Error: {}", e.message);
      return 1;
    },
  };
  let code = ferridriver_test::runner::TestRunner::with_hooks(config, hooks, overrides)
    .run_with_signals(plan)
    .await;
  match pool.teardown().await {
    Ok(()) => code,
    Err(error) => {
      eprintln!("Error: {error}");
      ferridriver_test::exit::worst(code, ferridriver_test::exit::INFRASTRUCTURE)
    },
  }
}

async fn watch_ts_tests(config: TestConfig, overrides: CliOverrides, cwd: PathBuf) -> i32 {
  let ui_mode = overrides.ui;
  let ui_port = overrides.ui_port;
  let factory_config = config.clone();
  let factory_cwd = cwd.clone();
  // Each watch cycle owns a fresh pool; the previous cycle's suspended
  // worker fixtures are resumed before its sessions drop.
  let live_pool: Arc<Mutex<Option<Arc<SessionPool>>>> = Arc::new(Mutex::new(None));
  let factory: ferridriver_test::runner::WatchPlanFactory = Box::new(move |_changed| {
    let config = factory_config.clone();
    let cwd = factory_cwd.clone();
    let live_pool = Arc::clone(&live_pool);
    Box::pin(async move {
      let previous = live_pool
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
      if let Some(pool) = previous
        && let Err(error) = pool.teardown().await
      {
        eprintln!("Error: {error}");
      }
      match build_ts_plan(&config, &cwd).await {
        Ok(Some((plan, pool))) => {
          *live_pool.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(pool);
          ferridriver_test::runner::PlanBuild::ok(plan)
        },
        Ok(None) => {
          eprintln!(
            "no test files found (testMatch: {:?}, scriptMatch: {:?})",
            config.test_match, config.script_match
          );
          ferridriver_test::runner::PlanBuild::ok(empty_plan())
        },
        Err(e) => ferridriver_test::runner::PlanBuild::failed(empty_plan(), e.to_string()),
      }
    })
  });
  let hooks = match global_hooks(&config, &cwd).await {
    Ok(hooks) => hooks,
    Err(e) => {
      eprintln!("Error: {}", e.message);
      return 1;
    },
  };
  let mut runner = ferridriver_test::runner::TestRunner::with_hooks(config, hooks, overrides);
  if ui_mode {
    runner.run_test_server(factory, cwd, None, ui_port).await
  } else {
    runner.run_watch(factory, cwd).await
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferridriver_script::{ConsoleEntry, ConsoleLevel, ConsoleSink};

  fn entry(level: ConsoleLevel, message: &str) -> ConsoleEntry {
    ConsoleEntry {
      level,
      message: message.to_string(),
      ts_ms: 0,
    }
  }

  #[test]
  fn console_output_goes_to_the_test_that_printed_it() {
    let console = TestConsole::default();
    let test_info = Arc::new(ferridriver_test::model::TestInfo::new_anonymous());
    let output = Arc::clone(&test_info.output);

    // Nothing is bound yet: a line printed between tests belongs to no
    // test rather than to the next one.
    console.emit(&entry(ConsoleLevel::Log, "module top level"));

    console.bind(Arc::clone(&test_info));
    console.emit(&entry(ConsoleLevel::Log, "hello"));
    console.emit(&entry(ConsoleLevel::Warn, "careful"));
    console.emit(&entry(ConsoleLevel::Error, "boom"));
    console.unbind();
    console.emit(&entry(ConsoleLevel::Log, "after the test"));

    let held = output.lock().expect("output");
    assert_eq!(held.stdout, "hello\n");
    assert_eq!(held.stderr, "careful\nboom\n", "warnings and errors are stderr");
  }
}
