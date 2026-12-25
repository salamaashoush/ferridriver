//! Test runner orchestrator: overlaps browser launch with test dispatch,
//! handles retries with flaky detection.

use std::sync::Arc;
use std::time::Instant;

use rustc_hash::FxHashMap;
use tokio::sync::mpsc;

use crate::config::{CliOverrides, TestConfig};
use crate::dispatcher::{Dispatcher, TestAssignment, TestGroup, Turn};
use crate::exit;
use crate::fixture::{FixturePool, FixtureScope, builtin_fixtures, validate_dag_with_globals};
use crate::model::{Grouping, TestHooks, TestPlan, TestStatus};
use crate::reporter::{EventBus, EventBusBuilder, ReporterDriver, ReporterEvent, ReporterSet};
use crate::run_servers::RunServers;
use crate::shard;
use crate::worker::{Worker, WorkerTestResult};

use ferridriver::Browser;
use ferridriver::options::LaunchPlan;
use ferridriver::state::ConnectMode;

/// One run's event plumbing: the bus tests emit into, plus the reporters
/// draining it — the session's, and any this run added.
/// See [`TestRunner::start_run_bus`].
pub struct RunBus {
  pub bus: EventBus,
  reporters: Option<tokio::task::JoinHandle<ReporterSet>>,
  extra_reporters: Option<tokio::task::JoinHandle<ReporterSet>>,
}

#[cfg_attr(
  not(all(feature = "watch-ui", feature = "ui-server")),
  expect(
    dead_code,
    reason = "session browser helpers in `runner::browser` are only called when `watch_ui` is compiled"
  )
)]
mod browser;
mod projects;
#[cfg(test)]
mod tests;
#[cfg(all(feature = "watch-ui", feature = "ui-server"))]
mod watch_ui;

pub use browser::BrowserHandle;
use browser::{SharedBrowser, build_launch_plan, same_launch};
pub(crate) use projects::select_projects;
pub use projects::{ExecuteSummary, PlanNarrower, ProjectHooks, ProjectPlans, ProjectRun, ProjectStream};
use projects::{shuffle_work, with_shuffle_seed};
#[cfg(all(feature = "watch-ui", feature = "ui-server"))]
pub use watch_ui::{PlanBuild, WatchPlanFactory};

#[cfg(not(all(feature = "watch-ui", feature = "ui-server")))]
mod watch_ui_stub {
  use super::TestRunner;
  use crate::exit;
  use crate::model::TestPlan;

  /// What a cycle's factory produced: the plan, and what went wrong
  /// building it.
  #[derive(Default)]
  pub struct PlanBuild {
    pub plan: TestPlan,
    pub errors: Vec<String>,
  }

  impl PlanBuild {
    /// A build that went fine.
    #[must_use]
    pub fn ok(plan: TestPlan) -> Self {
      Self {
        plan,
        errors: Vec::new(),
      }
    }

    /// A build that produced nothing but the reason it produced nothing.
    #[must_use]
    pub fn failed(plan: TestPlan, error: impl Into<String>) -> Self {
      Self {
        plan,
        errors: vec![error.into()],
      }
    }
  }

  /// Async closure producing a fresh [`PlanBuild`] for a watch cycle.
  pub type WatchPlanFactory =
    Box<dyn Fn(Option<Vec<std::path::PathBuf>>) -> futures::future::BoxFuture<'static, PlanBuild> + Send + Sync>;

  impl TestRunner {
    /// Run in watch mode (requires the `watch-ui` and `ui-server` / `full` features).
    #[expect(
      clippy::unused_async,
      clippy::unused_async_trait_impl,
      clippy::needless_pass_by_ref_mut,
      reason = "matches the signature of `watch_ui::TestRunner::run_watch`"
    )]
    pub async fn run_watch(&mut self, _plan_factory: WatchPlanFactory, _watch_root: std::path::PathBuf) -> i32 {
      eprintln!("Error: --watch mode requires the `full` (watch-ui + ui-server) feature on `ferridriver-test`.");
      exit::USAGE
    }

    /// Run in UI mode (requires the `watch-ui` and `ui-server` / `full` features).
    #[expect(
      clippy::unused_async,
      clippy::unused_async_trait_impl,
      clippy::needless_pass_by_ref_mut,
      reason = "matches the signature of `watch_ui::TestRunner::run_ui`"
    )]
    pub async fn run_ui(
      &mut self,
      _plan_factory: WatchPlanFactory,
      _watch_root: std::path::PathBuf,
      _port: Option<u16>,
    ) -> i32 {
      eprintln!("Error: --ui mode requires the `full` (watch-ui + ui-server) feature on `ferridriver-test`.");
      exit::USAGE
    }

    /// Serve the run through the test-server UI app (requires the `watch-ui` and `ui-server` / `full` features).
    #[expect(
      clippy::unused_async,
      clippy::unused_async_trait_impl,
      clippy::needless_pass_by_ref_mut,
      reason = "matches the signature of `watch_ui::TestRunner::run_test_server`"
    )]
    pub async fn run_test_server(
      &mut self,
      _plan_factory: WatchPlanFactory,
      _root: std::path::PathBuf,
      _host: Option<String>,
      _port: Option<u16>,
    ) -> i32 {
      eprintln!(
        "Error: --ui test server mode requires the `full` (watch-ui + ui-server) feature on `ferridriver-test`."
      );
      exit::USAGE
    }
  }
}

#[cfg(not(all(feature = "watch-ui", feature = "ui-server")))]
pub use watch_ui_stub::{PlanBuild, WatchPlanFactory};

/// Libtest `--ignored` / `--include-ignored` selection mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum IgnoredMode {
  #[default]
  Normal,
  OnlyIgnored,
  IncludeIgnored,
}

/// Top-level test runner.
pub struct TestRunner {
  config: Arc<TestConfig>,
  hooks: TestHooks,
  reporters: ReporterSet,
  overrides: CliOverrides,
  /// Shared browser for watch and UI modes (persists across runs).
  shared_browser: Option<SharedBrowser>,
  /// When set, `execute()` does not emit `RunStarted` / `RunFinished`. The
  /// multi-project orchestrator turns this on for every per-project run so a
  /// single aggregate run boundary is emitted once around all projects,
  /// rather than one pair per project (which would reset terminal counters
  /// and finalize reporters mid-run).
  suppress_run_boundary: bool,
  /// Cooperative cancel for an in-flight `execute` (UI Stop).
  run_stop: RunStop,
  /// Something is watching this run's traces as they are recorded, so
  /// events are flushed per line instead of buffered.
  live_traces: bool,
  /// Plans discovered per project, when discovery itself differs per
  /// project rather than the projects narrowing one shared plan.
  ///
  /// Spec files are discovered once and narrowed — a project's `testDir`
  /// and `grep` select from the same corpus. BDD is not like that: a
  /// project names its own feature globs, its own step graph and its own
  /// tag expression, so its scenarios are a different discovery, not a
  /// subset of someone else's. Empty for every other host, which then
  /// pays nothing for this.
  /// Shared, so a watch or UI cycle can refresh it in place: the plan
  /// factory those loops call hands back one plan, and rebinding a field
  /// on the runner from inside the closure is not something its
  /// signature allows.
  project_plans: ProjectPlans,
  /// Worker numbers for the run in flight, shared with every project of
  /// it — see the reservation in [`Self::execute_with_summary`].
  worker_ids: Arc<std::sync::atomic::AtomicU32>,
  /// The run's worker slots when projects share them; a runner on its
  /// own makes its own.
  run_slots: Option<Arc<crate::dispatcher::RunSlots>>,
  /// The project's roster, when the run that started it ranked it
  /// before it began.
  project_roster: Option<Arc<crate::dispatcher::WorkerRoster>>,
  /// Test durations from earlier runs, shared by every project of a run.
  timings: Option<Arc<crate::timings::Timings>>,
  /// Programmatically seeded `FixtureScope::Global` fixture values (e.g.
  /// registered via [`crate::app::Harness::fixture`]).
  seeded_global_fixtures: Arc<FxHashMap<String, Arc<dyn std::any::Any + Send + Sync>>>,
  /// The `Global` fixtures of the run this one is a project of, which sets
  /// them up before its projects and tears them down after.
  run_globals: Option<Arc<FixturePool>>,
  /// Where the run this one is a project of keeps its own files; its
  /// config's `outputDir` is the project's.
  run_output_dir: Option<std::path::PathBuf>,
  /// The harness's app servers, until the run starts them.
  app_servers: Arc<std::sync::Mutex<Vec<crate::app::StartServer>>>,
  /// Listing output format (`--list --format pretty|terse|json`).
  list_format: crate::config::ListFormat,
  /// Libtest `--ignored` / `--include-ignored` handling.
  ignored_mode: IgnoredMode,
  /// Optional runtime self-healing hook attached to every test browser context
  /// (strictly invoked on locator interaction misses, never on assertions).
  heal_hook: Option<Arc<dyn ferridriver::heal::HealHook>>,
}

/// Drop and annotate what a reporter's `preprocess` asked for, under
/// `project_name`. A case is named by its stable id under that project,
/// so excluding a test in one project leaves the same test running in
/// another.
///
/// Applied after the run's own filters, which means an exclusion does
/// not rebalance `--shard`. Playwright's answer to that is
/// `TestRun.skipSharding()`, which a reporter that reshapes the corpus
/// is expected to call and which the runner honours.
fn apply_run_edits(plan: &mut TestPlan, project_name: &str, edits: &crate::reporter::TestRunEdits) {
  if edits.excluded.is_empty() && edits.annotations.is_empty() {
    return;
  }
  for suite in &mut plan.suites {
    suite
      .tests
      .retain(|test| !edits.excluded.contains(&test.id.stable_id(project_name)));
    for test in &mut suite.tests {
      let id = test.id.stable_id(project_name);
      for (target, annotation) in &edits.annotations {
        if *target == id {
          test.annotations.push(annotation.clone());
        }
      }
    }
  }
  plan.total_tests = plan.suites.iter().map(|suite| suite.tests.len()).sum();
}

/// Playwright's `onEnd` returning `{ status }`: a reporter may decide
/// how the run ended, and the exit code follows it. Read once, after
/// the reporters have drained and finalized.
fn apply_status_override(reporters: &ReporterSet, exit_code: i32) -> i32 {
  match reporters.status_override() {
    Some(crate::reporter::RunStatus::Passed) => exit::PASSED,
    Some(_) => exit::worst(exit_code, exit::FAILED),
    None => exit_code,
  }
}

/// Cooperative cancel signal for an in-flight [`TestRunner::execute`].
/// Requesting a stop trips the dispatcher's hard-stop: workers drop
/// queued items and exit after their current test, and `execute`
/// unwinds normally — contexts close, traces stop, live-trace entries
/// unregister. Dropping the `execute` future instead would detach the
/// spawned worker tasks: the in-flight tests would keep driving the
/// shared browser behind an "idle" UI and overlap the next run.
#[derive(Clone)]
pub struct RunStop(Arc<tokio::sync::watch::Sender<StopLevel>>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum StopLevel {
  Running,
  /// The tests running end by themselves, and nothing new starts.
  Finishing,
  /// `globalTimeout` ran out: the tests running are cut short.
  TimedOut,
}

impl Default for RunStop {
  fn default() -> Self {
    Self(Arc::new(tokio::sync::watch::channel(StopLevel::Running).0))
  }
}

impl RunStop {
  /// Ask the in-flight run to stop after the tests currently executing.
  pub fn request(&self) {
    self.raise(StopLevel::Finishing);
  }

  /// End the in-flight run now: the tests executing are cut short, and
  /// what is around them is torn down.
  fn time_out(&self) {
    self.raise(StopLevel::TimedOut);
  }

  fn raise(&self, level: StopLevel) {
    self.0.send_if_modified(|current| {
      let raised = *current < level;
      *current = level.max(*current);
      raised
    });
  }

  fn reset(&self) {
    self.0.send_replace(StopLevel::Running);
  }

  /// Whether a stop was asked for — the difference between a run that
  /// finished and one that was cut short.
  pub(crate) fn is_requested(&self) -> bool {
    *self.0.borrow() != StopLevel::Running
  }

  fn is_timed_out(&self) -> bool {
    *self.0.borrow() == StopLevel::TimedOut
  }

  async fn wait(&self) {
    self.reached(StopLevel::Finishing).await;
  }

  /// Resolves once the tests running are to be cut short.
  pub(crate) async fn interrupted(&self) {
    self.reached(StopLevel::TimedOut).await;
  }

  async fn reached(&self, wanted: StopLevel) {
    // The sender lives in `self`, so the wait can only end by the level.
    let _ = self.0.subscribe().wait_for(|level| *level >= wanted).await;
  }
}

impl TestRunner {
  /// Build a runner with no programmatic suite hooks. For runners that need
  /// `before_all` / `after_all` closures, use [`TestRunner::with_hooks`].
  #[must_use]
  pub fn new(config: TestConfig, overrides: CliOverrides) -> Self {
    Self::with_hooks(config, TestHooks::default(), overrides)
  }

  /// Build a runner with programmatic suite hooks supplied at construction.
  #[must_use]
  pub fn with_hooks(config: TestConfig, hooks: TestHooks, mut overrides: CliOverrides) -> Self {
    if overrides.shard.is_none() {
      overrides.shard.clone_from(&config.shard);
    }
    let reporters = crate::reporter::create_reporters(&config.reporter, &config);
    let list_format = if overrides.list_json {
      crate::config::ListFormat::Json
    } else {
      crate::config::ListFormat::Default
    };
    Self {
      config: Arc::new(config),
      hooks,
      reporters,
      overrides,
      shared_browser: None,
      suppress_run_boundary: false,
      run_stop: RunStop::default(),
      live_traces: false,
      project_plans: ProjectPlans::default(),
      worker_ids: Arc::new(std::sync::atomic::AtomicU32::new(0)),
      run_slots: None,
      project_roster: None,
      timings: None,
      seeded_global_fixtures: Arc::new(FxHashMap::default()),
      run_globals: None,
      run_output_dir: None,
      app_servers: Arc::default(),
      list_format,
      ignored_mode: IgnoredMode::Normal,
      heal_hook: None,
    }
  }

  /// Attach a runtime [`ferridriver::heal::HealHook`] (e.g.
  /// [`ferridriver::heal::DeterministicHealHook`] or
  /// [`ferridriver::heal::ChainedHealHook`]) to every test browser context.
  ///
  /// The hook is invoked strictly on user-interaction locator misses and never
  /// on assertions.
  #[must_use]
  pub fn with_heal_hook(mut self, hook: Arc<dyn ferridriver::heal::HealHook>) -> Self {
    self.heal_hook = Some(hook);
    self
  }

  /// Access the configured runtime [`ferridriver::heal::HealHook`], if any.
  #[must_use]
  pub fn heal_hook(&self) -> Option<&Arc<dyn ferridriver::heal::HealHook>> {
    self.heal_hook.as_ref()
  }

  /// Build a lazy [`BrowserHandle`] configured from this runner's browser
  /// settings (connection mode, launch plan, and `context_reuse`).
  ///
  /// # Errors
  ///
  /// Returns an error if the configured browser launch plan or connection mode
  /// cannot be resolved.
  pub fn build_browser_handle(&self) -> ferridriver::Result<Arc<BrowserHandle>> {
    let plan = build_launch_plan(&self.config.browser).map_err(ferridriver::FerriError::backend)?;
    let connection = self
      .config
      .browser
      .resolve_instance()
      .map_err(|e| ferridriver::FerriError::backend(e.to_string()))?
      .unwrap_or(ConnectMode::Launch);
    Ok(Arc::new(
      BrowserHandle::with_connection(plan, connection).recycling_contexts(self.config.context_reuse),
    ))
  }

  /// Create a standby [`crate::worker::WarmWorker`] configured with this
  /// runner's `TestConfig`, `HealHook`, seeded global fixtures, explicit
  /// parallel `slot` (`parallelIndex`), and a lazy [`BrowserHandle`] ready for
  /// repeated single-test hot dispatch via
  /// [`crate::worker::WarmWorker::run_test`].
  ///
  /// The returned worker owns its dedicated global fixture pool and tears it
  /// down cleanly on [`crate::worker::WarmWorker::shutdown`].
  ///
  /// # Errors
  ///
  /// Returns an error if the browser launch plan cannot be resolved.
  pub fn spawn_warm_worker(
    &self,
    slot: usize,
    custom_fixtures: FxHashMap<String, crate::fixture::FixtureDef>,
    event_bus: Option<EventBus>,
  ) -> ferridriver::Result<crate::worker::WarmWorker> {
    let browser_handle = self.build_browser_handle()?;
    let id = self.worker_ids.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let slot_u32 = u32::try_from(slot).unwrap_or(u32::MAX);
    let worker = Worker::new(id, slot_u32, Arc::clone(&self.config), event_bus, self.live_traces)
      .with_run_ignored(self.ignored_mode != IgnoredMode::Normal)
      .with_heal_hook(self.heal_hook.clone());
    let global_pool = self.build_global_pool(custom_fixtures);
    Ok(crate::worker::WarmWorker::new(worker, browser_handle, (*global_pool).clone()).with_owned_global_pool(true))
  }

  /// Hot-dispatch a single [`crate::model::TestCase`] against an existing warm
  /// [`BrowserHandle`] without tearing down the browser afterward.
  pub async fn run_single_test(
    &self,
    browser_handle: &Arc<BrowserHandle>,
    test: crate::model::TestCase,
  ) -> crate::worker::SingleTestRun {
    let id = self.worker_ids.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let worker = Worker::new(id, 0, Arc::clone(&self.config), None, self.live_traces)
      .with_run_ignored(self.ignored_mode != IgnoredMode::Normal)
      .with_heal_hook(self.heal_hook.clone());
    let global_pool = self.build_global_pool(FxHashMap::default());
    let assignment = crate::dispatcher::TestAssignment {
      test,
      attempt: 1,
      scope: Arc::default(),
    };
    worker.run_single_test(browser_handle, &global_pool, assignment).await
  }

  /// Seed pre-constructed values into the run's shared [`FixtureScope::Global`]
  /// fixture pool so every worker and test can inject them by name.
  #[must_use]
  pub fn with_global_fixtures(mut self, fixtures: FxHashMap<String, Arc<dyn std::any::Any + Send + Sync>>) -> Self {
    self.seeded_global_fixtures = Arc::new(fixtures);
    self
  }

  pub(crate) fn set_app_servers(&mut self, servers: Vec<crate::app::StartServer>) {
    self.app_servers = Arc::new(std::sync::Mutex::new(servers));
  }

  /// Configure the `--list` output format (including libtest `--format terse`).
  pub fn set_list_format(&mut self, format: crate::config::ListFormat) {
    self.list_format = format;
    self.overrides.list_json = matches!(format, crate::config::ListFormat::Json);
  }

  /// Configure libtest `--ignored` / `--include-ignored` behavior.
  pub fn set_ignored_filter(&mut self, ignored_only: bool, include_ignored: bool) {
    self.ignored_mode = if ignored_only {
      IgnoredMode::OnlyIgnored
    } else if include_ignored {
      IgnoredMode::IncludeIgnored
    } else {
      IgnoredMode::Normal
    };
  }

  /// Give each named project the plan it runs, replacing the shared one.
  ///
  /// A project with no entry here still narrows the plan passed to
  /// [`Self::run`], so a host can mix the two — which is what keeps a
  /// config that declares no per-project discovery on exactly the path
  /// it was on before, building one plan and one bundle.
  pub fn set_project_plans(&self, plans: FxHashMap<String, TestPlan>) {
    self.project_plans.set(plans);
  }

  /// The store [`Self::set_project_plans`] writes to, so a watch cycle's
  /// plan factory can refresh it as the corpus changes on disk.
  #[must_use]
  pub fn project_plans(&self) -> ProjectPlans {
    self.project_plans.clone()
  }

  /// Playwright's `Reporter.preprocess`: hand every reporter the corpus
  /// before the run and apply what they ask for.
  ///
  /// The view is the projects this run will EXECUTE. Playwright also
  /// prepends the unfiltered dependency projects and marks them
  /// read-only so a reporter cannot edit a setup project; here they are
  /// simply not in the tree, which enforces the same rule by absence.
  ///
  /// Returns the edits, so each project can drop what was excluded
  /// under ITS name — the plan is shared across projects, and the same
  /// test excluded in one project still runs in another.
  async fn preprocess_corpus(&mut self, plan: &TestPlan) -> Result<crate::reporter::TestRunEdits, String> {
    let mut edits = crate::reporter::TestRunEdits::default();
    if self.reporters.is_empty() {
      return Ok(edits);
    }
    let runs: Vec<ProjectRun> = if self.config.projects.is_empty() {
      self.project_runs()
    } else {
      let selected = select_projects(
        &self.config.projects,
        &self.overrides.project_filter,
        self.overrides.include_non_default_projects,
      )?;
      self
        .project_runs()
        .into_iter()
        .enumerate()
        .filter(|(idx, _)| selected.contains(idx))
        .map(|(_, run)| run)
        .collect()
    };
    let narrowed: Vec<TestPlan> = runs
      .iter()
      .map(|run| {
        let mut narrowed = run.narrow(plan);
        self.apply_run_filters(&mut narrowed, &run.name)?;
        Ok(narrowed)
      })
      .collect::<Result<_, String>>()?;
    let project_plans: Vec<crate::reporter::api::ProjectPlan<'_>> = runs
      .iter()
      .zip(narrowed.iter())
      .map(|(run, plan)| crate::reporter::api::ProjectPlan {
        name: run.name.as_str(),
        config: run.config.as_ref(),
        project: run.project_config(),
        plan,
      })
      .collect();
    let preamble = crate::reporter::api::RunPreamble::build(&self.config, &project_plans);
    self.reporters.preprocess(&preamble, &mut edits).await?;
    if edits.skip_sharding {
      // The reporter has taken sharding over itself.
      self.overrides.shard = None;
    }
    Ok(edits)
  }

  /// Append an additional reporter after construction (e.g., NAPI `ResultCollector`).
  pub fn add_reporter(&mut self, reporter: Box<dyn crate::reporter::Reporter>) {
    self.reporters.add(reporter);
  }

  /// The resolved configuration this runner runs with.
  #[must_use]
  pub fn config(&self) -> &TestConfig {
    &self.config
  }

  /// The command-line choices this runner was built with.
  #[must_use]
  pub fn overrides(&self) -> &CliOverrides {
    &self.overrides
  }

  /// A runner for one caller-driven run: this runner's browser, hooks
  /// and stop signal under a different config and overrides. Reporters
  /// stay with this runner — the caller owns the run's event bus.
  #[must_use]
  pub fn with_run_options(&self, config: Arc<TestConfig>, overrides: CliOverrides) -> Self {
    Self {
      config,
      hooks: self.hooks.clone(),
      reporters: ReporterSet::default(),
      overrides,
      shared_browser: self.shared_browser.clone(),
      suppress_run_boundary: self.suppress_run_boundary,
      run_stop: self.run_stop.clone(),
      live_traces: self.live_traces,
      project_plans: self.project_plans.clone(),
      worker_ids: Arc::clone(&self.worker_ids),
      run_slots: self.run_slots.clone(),
      project_roster: None,
      timings: self.timings.clone(),
      seeded_global_fixtures: Arc::clone(&self.seeded_global_fixtures),
      run_globals: self.run_globals.clone(),
      run_output_dir: self.run_output_dir.clone(),
      app_servers: Arc::clone(&self.app_servers),
      list_format: self.list_format,
      ignored_mode: self.ignored_mode,
      heal_hook: self.heal_hook.clone(),
    }
  }

  /// The projects this runner covers: its `[[test.projects]]` merged
  /// onto the config, or the config itself when it declares none.
  #[must_use]
  pub fn project_runs(&self) -> Vec<ProjectRun> {
    if self.config.projects.is_empty() {
      return vec![ProjectRun {
        name: self.config.name.clone().unwrap_or_default(),
        config: Arc::clone(&self.config),
        project: None,
        plan: None,
      }];
    }
    self
      .config
      .projects
      .iter()
      .map(|project| {
        let mut config = self.config.merge_project(project);
        if let Some(headless) = self.overrides.headless_override {
          config.browser.headless = headless;
          config.browser.headless_override = Some(headless);
        }
        ProjectRun {
          name: project.name.clone(),
          config: Arc::new(config),
          project: Some(project.clone()),
          plan: self.project_plans.get(&project.name),
        }
      })
      .collect()
  }

  /// Cancel the run in flight (the UI's Stop). Workers drop what is
  /// queued and finish what they started, so `execute` still unwinds
  /// cleanly.
  pub fn request_stop(&self) {
    self.run_stop.request();
  }

  /// Clear a previous cancellation before starting a new run.
  pub fn reset_stop(&self) {
    self.run_stop.reset();
  }

  /// Build the event bus for one run, wiring the configured reporters
  /// plus any this run adds (`runTests({ reporters })`).
  ///
  /// The configured reporters are taken for the duration and handed back
  /// by [`Self::finish_run_bus`] — the same take/restore the watch loop
  /// does, so reporter state survives across runs. `extra` belongs to
  /// the one run: it is finalized and dropped with it.
  ///
  /// A caller that watches the stream itself subscribes per project
  /// instead (see [`ProjectStream`]), so this takes no subscriber.
  pub fn start_run_bus(&mut self, extra: ReporterSet) -> RunBus {
    let mut builder = EventBusBuilder::new();
    let reporters = (!self.reporters.is_empty()).then(|| {
      let subscription = builder.subscribe();
      let reporters = std::mem::take(&mut self.reporters);
      tokio::spawn(ReporterDriver::new(reporters, subscription).run())
    });
    let extra_reporters = (!extra.is_empty()).then(|| {
      let subscription = builder.subscribe();
      tokio::spawn(ReporterDriver::new(extra, subscription).run())
    });
    RunBus {
      bus: builder.build(),
      reporters,
      extra_reporters,
    }
  }

  /// Close a run's bus, wait for its reporters to drain, and take the
  /// configured ones back.
  pub async fn finish_run_bus(&mut self, run: RunBus) {
    run.bus.close();
    if let Some(reporters) = run.reporters
      && let Ok(reporters) = reporters.await
    {
      self.reporters = reporters;
    }
    if let Some(extra) = run.extra_reporters {
      let _ = extra.await;
    }
  }

  /// Publish the configured `baseUrl` through
  /// [`crate::config::run_base_url`] so
  /// URL-resolving consumers outside the config path (BDD step
  /// definitions) see it. When no `baseUrl` is configured, the
  /// webServer startup path exports the first server's URL instead.
  fn publish_base_url(&self) {
    if let Some(url) = &self.config.base_url {
      crate::config::publish_run_base_url(url);
    }
  }

  /// Run the full test plan. Returns exit code (0 = all passed).
  ///
  /// When `config.projects` is non-empty, topologically sorts projects by
  /// dependencies and runs each with a merged config. Otherwise runs the
  /// plan directly (single-project path).
  ///
  /// Convenience wrapper: creates an `EventBus`, subscribes a `ReporterDriver`,
  /// and delegates to `execute()`. For real-time external observation (TUI, WebSocket),
  /// use `execute()` directly with a custom bus.
  pub async fn run(&mut self, plan: TestPlan) -> i32 {
    if let Err(message) = self.validate_selection(&plan) {
      eprintln!("Error: {message}");
      return exit::USAGE;
    }
    if self.overrides.list_only {
      return match self.list_format {
        crate::config::ListFormat::Terse => self.print_terse_list(&plan),
        _ => self.print_list(&plan),
      };
    }
    // Playwright's `config.expect.timeout`: make the configured default
    // visible to every bare `expect()` in this process. A project with
    // its own `expect` block narrows it again per test, in the worker.
    ferridriver_expect::set_default_expect_timeout(std::time::Duration::from_millis(
      self.config.resolved_expect(None).timeout_ms(),
    ));
    ferridriver::actions::set_stable_check(match self.config.stable_check {
      ferridriver_config::test::StableCheck::Playwright => ferridriver::actions::StableCheck::Playwright,
      ferridriver_config::test::StableCheck::Frame => ferridriver::actions::StableCheck::Frame,
    });
    self.publish_base_url();
    // A fresh run numbers its workers from zero again (watch and UI
    // sessions run many).
    self.worker_ids.store(0, std::sync::atomic::Ordering::SeqCst);
    let global_timeout = self.config.global_timeout;
    let stop = self.run_stop.clone();
    let grace = std::time::Duration::from_millis(self.config.timeout.max(30_000).saturating_mul(4));
    let rebaseline = crate::snapshot::rebaseline::Rebaseline::begin(&self.config);
    let inner = async move {
      // ── Multi-project path ──
      if !self.config.projects.is_empty() {
        return Box::pin(self.run_projects(plan)).await;
      }

      // ── Single-project path ──
      let mut plan = plan;
      plan.expand_repetitions(self.config.repetitions());
      match self.preprocess_corpus(&plan).await {
        Ok(edits) => {
          let project = self.config.name.clone().unwrap_or_default();
          apply_run_edits(&mut plan, &project, &edits);
        },
        Err(message) => {
          eprintln!("Error: reporter preprocess failed: {message}");
          return exit::FAILED;
        },
      }

      let mut builder = EventBusBuilder::new();
      let driver_handle = if self.reporters.is_empty() {
        None
      } else {
        let reporter_sub = builder.subscribe();
        let reporters = std::mem::take(&mut self.reporters);
        let driver = ReporterDriver::new(reporters, reporter_sub);
        Some(tokio::spawn(driver.run()))
      };
      let bus = builder.build();

      let exit_code = self.execute(plan, bus.clone()).await;

      // Explicitly close senders so the driver's recv() returns None.
      // Cannot rely on Drop — tokio::spawn defers task deallocation,
      // keeping Arc<EventBusInner> alive after JoinHandle::await returns.
      bus.close();

      if let Some(driver_handle) = driver_handle
        && let Ok(reporters) = driver_handle.await
      {
        self.reporters = reporters;
      }

      let exit_code = apply_status_override(&self.reporters, exit_code);
      // A watch session goes on after a run that timed out.
      if self.run_stop.is_timed_out() {
        self.run_stop.reset();
      }
      exit_code
    };

    let exit_code = if global_timeout > 0 {
      let limit = std::time::Duration::from_millis(global_timeout);
      let timer = tokio::spawn(async move {
        tokio::time::sleep(limit).await;
        eprintln!("Error: Timed out waiting {global_timeout}ms for the entire test run");
        stop.time_out();
      });
      // The run ends by itself once it is told to; this is for one that
      // something outside every other limit holds up.
      let code = tokio::time::timeout(limit + grace, inner).await.unwrap_or_else(|_| {
        eprintln!("Error: the run did not end after its global timeout; leaving it");
        exit::FAILED
      });
      timer.abort();
      code
    } else {
      inner.await
    };
    rebaseline.finish();
    exit_code
  }

  /// [`Self::run`] for a one-shot command. The first SIGINT or SIGTERM
  /// stops the run after the tests in flight, which then reports as
  /// interrupted and exits [`exit::INTERRUPTED`]; a second exits at once.
  ///
  /// Not part of `run` itself: once a signal handler is installed the
  /// default disposition never comes back, and a watch loop between runs
  /// must still die on Ctrl+C.
  pub async fn run_with_signals(&mut self, plan: TestPlan) -> i32 {
    let stop = self.run_stop.clone();
    let listener = tokio::spawn(async move {
      wait_for_termination().await;
      eprintln!("\nInterrupted: finishing the tests in flight (interrupt again to stop now)");
      stop.request();
      wait_for_termination().await;
      std::process::exit(exit::INTERRUPTED);
    });
    let code = Box::pin(self.run(plan)).await;
    listener.abort();
    code
  }

  /// Core execution engine. Emits events on the provided `EventBus`.
  ///
  /// Takes `&self` — no reporter ownership, no mutable state. The caller
  /// controls who subscribes to the bus (reporters, TUI, external consumers).
  ///
  /// The bus is consumed by value and dropped when execution completes,
  /// closing all subscriber channels and signaling consumers to finalize.
  pub async fn execute(&self, plan: TestPlan, event_bus: EventBus) -> i32 {
    self.execute_with_summary(plan, event_bus).await.exit_code
  }

  pub(super) fn no_tests_found_summary(event_bus: &EventBus) -> ExecuteSummary {
    eprintln!("Error: No tests found");
    if event_bus.has_subscribers() {
      event_bus.emit(ReporterEvent::RunError {
        error: Box::new(crate::model::TestFailure::msg("No tests found")),
        worker_info: None,
      });
    }
    ExecuteSummary {
      exit_code: exit::FAILED,
      ..Default::default()
    }
  }

  fn pass_with_no_tests(&self) -> bool {
    self.config.pass_with_no_tests || self.overrides.pass_with_no_tests
  }

  /// Apply every filter except `--shard` (test ids, positional files,
  /// locations, grep, tag, ignored).
  fn apply_non_shard_filters(&self, plan: &mut TestPlan, project: &str) {
    crate::discovery::tag_all(plan, &self.config.tag);
    if !self.overrides.test_ids.is_empty() {
      crate::discovery::filter_by_test_ids(plan, project, &self.overrides.test_ids);
    }
    // The positional files, as Playwright filters a project's files by
    // them. A file:line argument narrows its file to those lines below.
    if !self.overrides.test_files.is_empty() {
      let cwd = std::env::current_dir().unwrap_or_default();
      let files = crate::discovery::FileFilter::new(&self.overrides.test_files, &cwd);
      crate::discovery::filter_by_file(plan, |file| files.matches(file));
    }
    if !self.overrides.locations.is_empty() {
      crate::discovery::filter_by_locations(plan, &self.overrides.locations);
    }
    // Apply grep: CLI overrides take precedence, then config-level grep.
    let grep = self.overrides.grep.as_ref().or(self.config.config_grep.as_ref());
    let grep_inv = self
      .overrides
      .grep_invert
      .as_ref()
      .or(self.config.config_grep_invert.as_ref());
    if let Some(grep) = grep {
      crate::discovery::filter_by_grep(plan, grep, false);
    }
    if let Some(grep_inv) = grep_inv {
      crate::discovery::filter_by_grep(plan, grep_inv, true);
    }
    if let Some(tag) = &self.overrides.tag {
      crate::discovery::filter_by_tag(plan, tag);
    }
    if self.ignored_mode == IgnoredMode::OnlyIgnored {
      crate::discovery::filter_by_ignored(plan, &self.config.browser);
    }
  }

  fn apply_shard_filter(&self, plan: &mut TestPlan, project: &str) -> Result<(), String> {
    if let Some(shard_arg) = &self.overrides.shard {
      shard::filter_by_shard(
        plan,
        &crate::model::ShardInfo {
          current: shard_arg.current,
          total: shard_arg.total,
        },
        project,
        self.overrides.shard_assignment.as_ref(),
      )?;
    }
    Ok(())
  }

  /// Narrow `plan` by what the command line and the config asked for
  /// (test ids, locations, grep, tag, then shard), with ids computed under
  /// `project`. Returns the number of matched tests BEFORE sharding so a
  /// sharded run can tell "0 tests matched across all shards" apart from
  /// "this specific shard received 0 tests".
  fn apply_run_filters(&self, plan: &mut TestPlan, project: &str) -> Result<usize, String> {
    self.apply_non_shard_filters(plan, project);
    let matched_before_shard = plan.total_tests;
    self.apply_shard_filter(plan, project)?;
    Ok(matched_before_shard)
  }

  /// Everything that decides which tests of `plan` run, in the order
  /// `execute` applies it: the non-shard run filters, `.only`,
  /// `--last-failed`, then `--shard` and `repeatEach`. Returns the number
  /// of matched tests before sharding.
  fn select_tests(&self, plan: &mut TestPlan, project: &str) -> Result<usize, String> {
    plan.fully_parallel = self.config.fully_parallel;
    self.apply_non_shard_filters(plan, project);
    crate::discovery::filter_by_only(plan);
    if self.overrides.last_failed {
      let recorded_in = self.run_output_dir.as_ref().unwrap_or(&self.config.output_dir);
      crate::discovery::filter_by_rerun(plan, &recorded_in.join("@rerun.txt"));
    }
    let matched_before_shard = plan.total_tests;
    self.apply_shard_filter(plan, project)?;
    plan.expand_repetitions(self.config.repetitions());
    Ok(matched_before_shard)
  }

  /// Core execution engine, returning the full per-run tally. `execute()` is
  /// the thin `i32` wrapper; the multi-project orchestrator uses the summary
  /// to aggregate counts across concurrently-run projects.
  #[tracing::instrument(skip_all, fields(workers = self.config.worker_count(), tests = plan.total_tests))]
  pub async fn execute_with_summary(&self, mut plan: TestPlan, event_bus: EventBus) -> ExecuteSummary {
    let project = self.config.name.clone().unwrap_or_default();
    let matched_before_shard = match self.prepare_plan(&mut plan, &project) {
      Ok(matched) => matched,
      Err(summary) => return summary,
    };
    // Only the outermost runner: projects run concurrently and share one
    // output directory, which their orchestrator holds for all of them.
    let scratch = (!self.suppress_run_boundary).then(|| {
      crate::scratch::Scratch::enter(
        &crate::identity::root(&self.config),
        &self.config.output_dir,
        self.config.preserve_output == "never",
      )
    });

    let total_tests = plan.total_tests;
    tracing::debug!(
      target: "ferridriver::runner",
      total_tests,
      matched_before_shard,
      suites = plan.suites.len(),
      "test plan after filtering",
    );
    if total_tests == 0 {
      if matched_before_shard == 0 && !self.pass_with_no_tests() && !self.suppress_run_boundary {
        return Self::no_tests_found_summary(&event_bus);
      }
      tracing::info!(target: "ferridriver::runner", "no tests found");
      return ExecuteSummary::default();
    }

    // Never launch more workers than tests — extra workers launch browsers for nothing.
    let num_workers = self
      .config
      .worker_count()
      .min(u32::try_from(total_tests).unwrap_or(u32::MAX))
      .max(1);

    // Custom `#[fixture]` definitions, collected once and seeded into every
    // worker's fixture pool so tests can resolve them via `ctx.get`.
    let custom_fixtures = crate::discovery::collect_rust_fixtures();
    if let Err(summary) = self.check_fixtures(&plan, &custom_fixtures, &event_bus) {
      return summary;
    }

    // ── Web server lifecycle ──
    // Follows Playwright's pattern: start servers, publish the base URL.
    let servers = match self.start_servers(&event_bus, total_tests).await {
      Ok(servers) => servers,
      Err(summary) => return summary,
    };

    let emit_boundary = event_bus.has_subscribers() && !self.suppress_run_boundary;
    if emit_boundary {
      self.emit_run_started(&event_bus, &plan, total_tests, num_workers);
    }

    let global_pool = match &self.run_globals {
      Some(shared) => Arc::clone(shared),
      None => self.build_global_pool(custom_fixtures),
    };
    let start = Instant::now();

    if let Err(e) = self.set_up_global_scope(&global_pool).await {
      self.tear_down_global_scope(&global_pool, &event_bus).await;
      servers.stop().await;
      Self::report_setup_failure(
        e.context("global setup failed"),
        &event_bus,
        emit_boundary,
        total_tests,
        start,
      );
      return ExecuteSummary::none_ran(total_tests);
    }

    let workers =
      match Box::pin(self.run_workers(&plan, &event_bus, Arc::clone(&global_pool), num_workers, &project)).await {
        Ok(workers) => workers,
        Err(summary) => {
          self.tear_down_global_scope(&global_pool, &event_bus).await;
          servers.stop().await;
          return summary;
        },
      };

    let global_cleanup_failed = self.tear_down_global_scope(&global_pool, &event_bus).await;

    let duration = start.elapsed();
    let counts = RunCounts::of(&workers.attempt_history);
    self.drop_passing_output(&workers.attempt_history);

    let server_died = servers.stop().await;

    // The loose trace files were only interesting while their tests were
    // running; the ones worth keeping are zipped into each test's own
    // output directory by now.
    drop(scratch);

    let infrastructure_failed = workers.infrastructure_failed || global_cleanup_failed || server_died;
    let summary = ExecuteSummary {
      exit_code: self.run_exit_code(&counts, infrastructure_failed || workers.launch_failed),
      total: total_tests,
      passed: counts.passed,
      failed: counts.failed,
      skipped: counts.skipped,
      flaky: counts.flaky,
    };
    if emit_boundary {
      let failed = counts.failed > 0
        || infrastructure_failed
        || workers.launch_failed
        || (self.config.fail_on_flaky_tests && counts.flaky > 0);
      Self::emit_run_finished(&event_bus, &summary, total_tests, duration, self.run_status(failed));
    }
    summary
  }

  /// Queue the plan's work and run it on workers that come and go with
  /// it, collecting every result.
  ///
  /// # Errors
  ///
  /// Returns the summary of a run whose browser selection or connection
  /// is invalid; nothing ran.
  async fn run_workers(
    &self,
    plan: &TestPlan,
    event_bus: &EventBus,
    global_pool: Arc<FixturePool>,
    num_workers: u32,
    project: &str,
  ) -> Result<WorkersRun, ExecuteSummary> {
    let (launch_plan, connection) = match self.browser_launch() {
      Ok(launch) => launch,
      Err(message) => {
        eprintln!("Error: {message}");
        return Err(ExecuteSummary {
          exit_code: exit::USAGE,
          ..ExecuteSummary::default()
        });
      },
    };

    let dispatcher = Arc::new(Dispatcher::new());
    let (timings, owns_timings) = match &self.timings {
      Some(timings) => (Arc::clone(timings), false),
      None => (
        Arc::new(crate::timings::Timings::load(&crate::identity::root(&self.config))),
        true,
      ),
    };
    let (slots, roster) = self.queue_work(
      test_groups(plan, num_workers as usize),
      &dispatcher,
      &timings,
      num_workers,
    );

    // ── Spawn workers with lazy browser launch ──
    // Each worker holds a `BrowserHandle` that launches the browser on first
    // fixture access. Tests that never resolve `browser`/`context`/`page`
    // (config-only tests, request-only tests) skip the launch entirely —
    // critical in CI where Chromium's first-launch can exceed 30s.
    let (result_tx, result_rx) = mpsc::channel::<WorkerTestResult>(256);
    let shared_browser = self.matching_shared_browser(&launch_plan, &connection);
    let launch_failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (workers_per_browser, run_shared_handles) = shared_browser_pool(
      &launch_plan,
      &connection,
      num_workers,
      shared_browser.is_some(),
      self.config.context_reuse,
      &launch_failed,
    );
    let spawner = WorkerSpawner {
      config: Arc::clone(&self.config),
      event_bus: event_bus.has_subscribers().then(|| event_bus.clone()),
      live_traces: self.live_traces,
      run_ignored: self.ignored_mode != IgnoredMode::Normal,
      worker_ids: Arc::clone(&self.worker_ids),
      project_worker_seq: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
      workers_per_browser,
      dispatcher: Arc::clone(&dispatcher),
      result_tx,
      global_pool,
      shared_browser,
      run_shared_handles: run_shared_handles.clone(),
      launch_plan,
      connection,
      // Set by any worker whose browser failed to launch: the tests it
      // could not run fail, and the run reports an infrastructure failure
      // rather than a verdict on them.
      launch_failed,
      slots,
      roster: Arc::clone(&roster),
      heal_hook: self.heal_hook.clone(),
      stop: self.run_stop.clone(),
    };
    let mut worker_handles: Vec<_> = roster
      .enlist(&dispatcher.queue())
      .into_iter()
      .map(|place| spawner.spawn(place))
      .collect();

    let attempt_history = Box::pin(self.collect_results(
      ResultCollection {
        dispatcher: &dispatcher,
        roster: &roster,
        timings: &timings,
        project,
        total_tests: plan.total_tests,
        spawner: &spawner,
      },
      result_rx,
      &mut worker_handles,
    ))
    .await;

    if owns_timings && let Err(error) = timings.save() {
      tracing::warn!(target: "ferridriver::runner", "could not keep test durations: {error}");
    }

    let infrastructure_failed = join_workers(worker_handles, event_bus).await;
    for handle in run_shared_handles {
      if let Err(error) = handle.close().await {
        tracing::warn!(target: "ferridriver::runner", "shared browser cleanup failed: {error}");
      }
    }
    Ok(WorkersRun {
      attempt_history,
      infrastructure_failed,
      launch_failed: spawner.launch_failed.load(std::sync::atomic::Ordering::SeqCst),
    })
  }

  /// Narrow `plan` to what this run executes, after the `--forbid-only`
  /// check.
  ///
  /// # Errors
  ///
  /// Returns the summary of a run that cannot start: a filter that does
  /// not apply, or an `.only` that `--forbid-only` refuses.
  fn prepare_plan(&self, plan: &mut TestPlan, project: &str) -> Result<usize, ExecuteSummary> {
    let refused = |exit_code| ExecuteSummary {
      exit_code,
      ..Default::default()
    };
    // ── Forbid-only check, before `.only` narrows the plan ──
    if self.config.forbid_only || self.overrides.forbid_only {
      let mut candidates = plan.clone();
      if let Err(message) = self.apply_run_filters(&mut candidates, project) {
        eprintln!("Error: {message}");
        return Err(refused(exit::USAGE));
      }
      if let Err(e) = crate::discovery::check_forbid_only(&candidates) {
        eprint!("{e}");
        return Err(refused(exit::FAILED));
      }
    }

    let matched_before_shard = match self.select_tests(plan, project) {
      Ok(matched) => matched,
      Err(message) => {
        eprintln!("Error: {message}");
        return Err(refused(exit::USAGE));
      },
    };
    Ok(matched_before_shard)
  }

  /// Validate the fixture graph the run's tests will resolve against.
  ///
  /// # Errors
  ///
  /// Returns the summary of a run that cannot start: a browser selection
  /// the built-in fixtures reject, fixtures that do not form a DAG, or a
  /// test that takes one there is not.
  fn check_fixtures(
    &self,
    plan: &TestPlan,
    custom_fixtures: &FxHashMap<String, crate::fixture::FixtureDef>,
    event_bus: &EventBus,
  ) -> Result<(), ExecuteSummary> {
    let total_tests = plan.total_tests;
    let mut fixture_defs = match builtin_fixtures(&self.config.browser) {
      Ok(definitions) => definitions,
      Err(error) => {
        tracing::error!("invalid browser selection: {error}");
        eprintln!("Error: invalid browser selection: {error}");
        return Err(ExecuteSummary {
          exit_code: exit::USAGE,
          total: total_tests,
          failed: total_tests,
          ..Default::default()
        });
      },
    };
    for (name, def) in custom_fixtures {
      fixture_defs.insert(name.clone(), def.clone());
    }
    let seeded_names: Vec<String> = self.seeded_global_fixtures.keys().cloned().collect();
    let valid = crate::discovery::check_fixture_names()
      .and_then(|()| validate_dag_with_globals(&fixture_defs, &seeded_names))
      .and_then(|()| {
        let mut known: std::collections::BTreeSet<&str> = fixture_defs.keys().map(String::as_str).collect();
        known.extend(crate::fixture::INJECTED_FIXTURES.iter().map(|(name, _)| *name));
        known.extend(seeded_names.iter().map(String::as_str));
        crate::discovery::check_requested_fixtures(plan, &known)
      });
    if let Err(e) = valid {
      tracing::error!(target: "ferridriver::fixture", "fixture DAG error: {e}");
      // Nothing has run yet; without this the run exits non-zero with
      // no output at all, the reason only reachable through RUST_LOG.
      event_bus.emit(ReporterEvent::RunError {
        error: Box::new(crate::model::TestFailure::msg(format!("Invalid fixtures: {e}"))),
        worker_info: None,
      });
      return Err(ExecuteSummary {
        exit_code: exit::FAILED,
        total: total_tests,
        failed: total_tests,
        ..Default::default()
      });
    }
    Ok(())
  }

  /// Start the configured web servers and the harness's app servers,
  /// publishing the first one's URL as the base URL when none is configured.
  ///
  /// # Errors
  ///
  /// Returns the summary of a run whose servers did not come up; the
  /// failure is reported on `event_bus` and nothing is left running.
  async fn start_servers(&self, event_bus: &EventBus, total_tests: usize) -> Result<RunServers, ExecuteSummary> {
    let apps = std::mem::take(
      &mut *self
        .app_servers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let servers = RunServers::start(&self.config.web_server, apps, event_bus)
      .await
      .map_err(|error| {
        tracing::error!(target: "ferridriver::runner", "{error}");
        event_bus.emit(ReporterEvent::RunError {
          error: Box::new(crate::model::TestFailure::msg(error)),
          worker_info: None,
        });
        ExecuteSummary {
          exit_code: exit::INFRASTRUCTURE,
          ..ExecuteSummary::none_ran(total_tests)
        }
      })?;
    if let Some(url) = servers.base_url()
      && self.config.base_url.is_none()
    {
      crate::config::publish_run_base_url(&url);
      tracing::info!(target: "ferridriver::runner", "served base_url={url}");
    }
    Ok(servers)
  }

  /// The run's `metadata`, with the shuffle seed and, per
  /// `captureGitInfo`, the git state.
  fn run_metadata(&self) -> serde_json::Value {
    let mut run_metadata = with_shuffle_seed(self.config.metadata.clone(), self.overrides.shuffle.as_deref());
    if run_metadata.is_null() {
      run_metadata = serde_json::json!({});
    }
    let Some(map) = run_metadata.as_object_mut() else {
      return run_metadata;
    };
    if self.config.capture_git_info.commit == Some(true) {
      let info = crate::git_info::GitInfo::capture();
      map.insert("git".into(), serde_json::to_value(&info).unwrap_or_default());
    }
    let directory = std::env::current_dir().unwrap_or_default();
    crate::commit_info::capture(map, self.config.capture_git_info, &directory);
    if map.is_empty() {
      return self.config.metadata.clone();
    }
    run_metadata
  }

  /// Emit `RunStarted` for a single-project run boundary.
  fn emit_run_started(&self, event_bus: &EventBus, plan: &TestPlan, total_tests: usize, num_workers: u32) {
    let project_plans = [crate::reporter::api::ProjectPlan {
      name: self.config.name.as_deref().unwrap_or_default(),
      config: &self.config,
      project: None,
      plan,
    }];
    let metadata = self.run_metadata();
    event_bus.emit(ReporterEvent::RunStarted {
      total_tests,
      num_workers,
      start_time: std::time::SystemTime::now(),
      preamble: Arc::new(
        crate::reporter::api::RunPreamble::build(&self.config, &project_plans).with_metadata(&metadata),
      ),
      metadata,
    });
  }

  /// Build the run's single shared [`FixtureScope::Global`] pool, seeded with
  /// any programmatic [`crate::app::Harness`] global fixtures.
  fn build_global_pool(&self, custom_fixtures: FxHashMap<String, crate::fixture::FixtureDef>) -> Arc<FixturePool> {
    let global_pool = Arc::new(FixturePool::new(custom_fixtures, FixtureScope::Global));
    for (name, value) in self.seeded_global_fixtures.iter() {
      global_pool.inject_any(name, Arc::clone(value));
    }
    global_pool
  }

  /// Resolve `Global`-scoped `auto` fixtures once and run all global setup
  /// hooks, unless the run around this one did.
  async fn set_up_global_scope(&self, global_pool: &FixturePool) -> Result<(), crate::model::TestFailure> {
    if self.run_globals.is_some() {
      return Ok(());
    }
    tokio::select! {
      ready = self.resolve_global_scope(global_pool) => ready,
      () = self.run_stop.interrupted() => Err(crate::model::TestFailure::msg("the run timed out")),
    }
  }

  async fn resolve_global_scope(&self, global_pool: &FixturePool) -> Result<(), crate::model::TestFailure> {
    for name in global_pool.auto_fixture_names_for(FixtureScope::Global) {
      let pool = global_pool.clone();
      crate::worker::run_caught(async move { pool.resolve(&name).await.map_err(crate::model::TestFailure::from) })
        .await?;
    }
    self.run_global_setup(global_pool).await
  }

  /// Run global teardown hooks and tear down the shared `Global` fixture pool
  /// once after all workers finish, unless the run around this one does.
  /// Returns `true` if any cleanup failed.
  async fn tear_down_global_scope(&self, global_pool: &FixturePool, event_bus: &EventBus) -> bool {
    if self.run_globals.is_some() {
      return false;
    }
    let mut failed = self.report_global_teardown(global_pool, event_bus).await;
    let limit = std::time::Duration::from_millis(self.config.timeout);
    if let Err(err) = global_pool.teardown_within(limit).await {
      failed = true;
      tracing::error!(target: "ferridriver::runner", "global fixture teardown failed: {err}");
      event_bus.emit(ReporterEvent::RunError {
        error: Box::new(crate::model::TestFailure::msg(format!(
          "global fixture teardown failed: {err}"
        ))),
        worker_info: None,
      });
    }
    failed
  }

  /// Run the global teardown hooks, reporting each failure as a run error.
  /// Returns whether any failed.
  async fn report_global_teardown(&self, pool: &FixturePool, event_bus: &EventBus) -> bool {
    let errors = self.run_global_teardown(pool).await;
    let failed = !errors.is_empty();
    for error in errors {
      event_bus.emit(ReporterEvent::RunError {
        error: Box::new(error.context("global teardown failed")),
        worker_info: None,
      });
    }
    failed
  }

  /// Run every global setup function in order against the shared Global pool,
  /// catching panics cleanly.
  ///
  /// # Errors
  ///
  /// Returns the first setup failure or panic; the ones after it do not run.
  async fn run_global_setup(&self, global_pool: &FixturePool) -> Result<(), crate::model::TestFailure> {
    let named = !(self.config.global_setup.is_empty() && self.config.global_teardown.is_empty());
    if named && self.hooks.global_teardown_fns.is_empty() && !self.suppress_run_boundary {
      tracing::warn!(
        target: "ferridriver::runner",
        "globalSetup and globalTeardown name modules, which only `ferridriver test` and `ferridriver bdd` run",
      );
    }
    for setup_fn in &self.hooks.global_setup_fns {
      crate::worker::run_caught(setup_fn(global_pool.clone())).await?;
    }
    Ok(())
  }

  /// Report that the run could not be set up: logged, and on the run's own
  /// boundary as a run error and a run of nothing but failures.
  fn report_setup_failure(
    e: crate::model::TestFailure,
    event_bus: &EventBus,
    emit_boundary: bool,
    total_tests: usize,
    start: Instant,
  ) {
    tracing::error!(target: "ferridriver::runner", "{e}");
    if !emit_boundary {
      return;
    }
    // A setup failure belongs to no test; without this channel
    // every report would show a run of zero failures.
    event_bus.emit(ReporterEvent::RunError {
      error: Box::new(e),
      worker_info: None,
    });
    event_bus.emit(ReporterEvent::RunFinished {
      total: total_tests,
      passed: 0,
      failed: total_tests,
      skipped: 0,
      flaky: 0,
      duration: start.elapsed(),
      status: crate::reporter::RunStatus::Failed,
    });
  }

  /// How a run that has finished reads: failed, stopped, or passed.
  fn run_status(&self, failed: bool) -> crate::reporter::RunStatus {
    if self.run_stop.is_timed_out() {
      crate::reporter::RunStatus::TimedOut
    } else if failed {
      crate::reporter::RunStatus::Failed
    } else if self.run_stop.is_requested() {
      crate::reporter::RunStatus::Interrupted
    } else {
      crate::reporter::RunStatus::Passed
    }
  }

  /// Run every global teardown function against the shared Global pool,
  /// catching panics and collecting all failures so every teardown runs.
  async fn run_global_teardown(&self, global_pool: &FixturePool) -> Vec<crate::model::TestFailure> {
    let mut errors = Vec::new();
    for teardown_fn in &self.hooks.global_teardown_fns {
      if let Err(e) = crate::worker::run_caught(teardown_fn(global_pool.clone())).await {
        tracing::error!(target: "ferridriver::runner", "global teardown error: {e}");
        errors.push(e);
      }
    }
    errors
  }

  /// Order the work (shuffled, or longest first) and queue it on
  /// `dispatcher` through this run's roster, which is returned with the
  /// slots its workers draw from.
  fn queue_work(
    &self,
    mut groups: Vec<TestGroup>,
    dispatcher: &Dispatcher,
    timings: &crate::timings::Timings,
    num_workers: u32,
  ) -> (Arc<crate::dispatcher::RunSlots>, Arc<crate::dispatcher::WorkerRoster>) {
    let project = self.config.name.clone().unwrap_or_default();
    if let Some(seed) = &self.overrides.shuffle {
      shuffle_work(&mut groups, seed);
    } else {
      // Longest first, so the run does not end on one long test while the
      // other workers wait. A test that never ran has no length to go by
      // and goes first, in plan order.
      // Tests that need the same kind of worker stay together, since each
      // change of kind starts another.
      // Scenarios put in an order of their own stay in it.
      let as_planned = !matches!(self.config.order.as_str(), "" | "defined");
      groups.sort_by_cached_key(|group| {
        let estimate = timings.estimate(group, &project).filter(|_| !as_planned);
        let (known, longest) = estimate.map_or((false, std::cmp::Reverse(0)), |ms| (true, std::cmp::Reverse(ms)));
        (
          group.worker_options().map(|options| options.to_string()),
          known,
          longest,
        )
      });
    }
    let slots = self
      .run_slots
      .clone()
      .unwrap_or_else(|| crate::dispatcher::RunSlots::new(num_workers));
    let roster = self
      .project_roster
      .clone()
      .unwrap_or_else(|| crate::dispatcher::WorkerRoster::new(num_workers as usize, num_workers as usize));
    roster.begin(num_workers as usize);
    for group in groups {
      let expected = timings.expected(group.tests(), &project);
      roster.enqueue(expected, Turn::Last, || dispatcher.enqueue(group, Turn::Last));
    }
    slots.started(&roster);
    (slots, roster)
  }

  /// The launch plan and connection the configured browser resolves to.
  ///
  /// # Errors
  ///
  /// Returns the reason the browser selection or connection is invalid.
  fn browser_launch(&self) -> Result<(LaunchPlan, ConnectMode), String> {
    let launch_plan = build_launch_plan(&self.config.browser)?;
    let connection = match self.config.browser.resolve_instance() {
      Ok(connection) => connection.unwrap_or(ConnectMode::Launch),
      Err(error) => {
        tracing::error!("invalid browser connection: {error}");
        return Err(format!("invalid browser connection: {error}"));
      },
    };
    Ok((launch_plan, connection))
  }

  /// A session's browser is only this run's browser when this run would
  /// have launched the same one: projects differ in backend, channel and
  /// headedness, and borrowing the session's Chromium for a `WebKit`
  /// project would run the tests on the wrong engine.
  fn matching_shared_browser(&self, launch_plan: &LaunchPlan, connection: &ConnectMode) -> Option<Arc<Browser>> {
    let shared_browser = self
      .shared_browser
      .as_ref()
      .filter(|shared| shared.connection == *connection && same_launch(&shared.plan, launch_plan))
      .map(|shared| Arc::clone(&shared.browser));
    if shared_browser.is_none() && self.shared_browser.is_some() {
      tracing::debug!(
        target: "ferridriver::runner",
        project = self.config.name.as_deref().unwrap_or_default(),
        "session browser does not match this run's launch plan; launching its own",
      );
    }
    shared_browser
  }

  /// Collect results as workers send them, re-dispatching retries and
  /// enlisting workers as the queue needs them, until every worker has
  /// left. Returns every test's statuses with what it was declared to
  /// end in: a `test.fail()` test that fails is a pass, and only the pair
  /// says so.
  async fn collect_results(
    &self,
    cx: ResultCollection<'_>,
    mut result_rx: mpsc::Receiver<WorkerTestResult>,
    worker_handles: &mut Vec<WorkerHandle>,
  ) -> AttemptHistory {
    let ResultCollection {
      dispatcher,
      roster,
      timings,
      project,
      total_tests,
      spawner,
    } = cx;
    let mut attempt_history = AttemptHistory::default();
    let mut final_count = 0usize;
    let mut failure_count = 0usize;
    let max_failures = if self.config.fail_fast {
      1 // fail_fast = stop after first failure
    } else {
      self.config.max_failures as usize // 0 = unlimited
    };

    // `retryStrategy: 'isolated'`: a retry waits here until every test has
    // either finished or joined it, then they run one at a time.
    let isolated = self.config.retry_strategy == crate::config::RetryStrategy::Isolated;
    let mut waiting_retries: std::collections::VecDeque<WorkerTestResult> = std::collections::VecDeque::new();
    let turn = match self.config.retry_strategy {
      crate::config::RetryStrategy::Immediate => Turn::Next,
      crate::config::RetryStrategy::Deferred | crate::config::RetryStrategy::Isolated => Turn::Last,
    };
    let retry = |result: WorkerTestResult| requeue(dispatcher, roster, timings, project, turn, result);

    let enlist = |handles: &mut Vec<WorkerHandle>| {
      let joining = roster.enlist(&dispatcher.queue()).into_iter();
      handles.extend(joining.map(|place| spawner.spawn(place)));
    };

    let mut stop_requested = false;
    let mut left_behind = usize::MAX;
    loop {
      let result = tokio::select! {
        biased;
        result = result_rx.recv() => result,
        // A worker sends its last result before it leaves, so with every
        // worker gone and nothing left to read, the run is over.
        () = roster.emptied() => {
          if !result_rx.is_empty() {
            continue;
          }
          // A worker that died took nothing but its own tests with it;
          // others run what it left, as long as that gets less.
          let left = dispatcher.queue().len();
          if left == 0 || left >= left_behind || dispatcher.is_stopped() || self.run_stop.is_requested() {
            break;
          }
          left_behind = left;
          enlist(worker_handles);
          continue;
        },
        () = self.run_stop.wait(), if !stop_requested => {
          // UI Stop: trip the dispatcher's hard-stop so workers drop
          // queued items and exit after their current test, then keep
          // draining results until the workers finish — the run unwinds
          // normally (contexts closed, traces stopped).
          stop_requested = true;
          dispatcher.stop();
          continue;
        },
      };
      let Some(result) = result else { break };
      record_attempt(&mut attempt_history, timings, project, &result.outcome);

      if result.should_retry {
        tracing::debug!(
          target: "ferridriver::runner",
          test = result.assignment.test.id.full_name(),
          attempt = result.outcome.attempt,
          "retrying failed test",
        );
        if isolated {
          waiting_retries.push_back(result);
        } else {
          retry(result);
        }
      } else {
        final_count += 1;
        // Track failures for max_failures / fail_fast.
        if crate::model::outcome_kind(&[result.outcome.status], result.outcome.expected_status)
          == crate::model::TestOutcomeKind::Unexpected
        {
          failure_count += 1;
        }
      }

      // Stop early if max_failures reached. Use `stop()` (hard cancel)
      // rather than `close()` so workers drop the buffered queue instead
      // of draining it.
      if max_failures > 0 && failure_count >= max_failures {
        tracing::info!(
          target: "ferridriver::runner",
          failure_count,
          max_failures,
          "max failures reached, stopping",
        );
        dispatcher.stop();
      }

      if final_count >= total_tests {
        dispatcher.close();
      } else {
        let waiting = waiting_retries.iter().map(|waiting| 1 + waiting.serial_tail.len());
        if final_count + waiting.sum::<usize>() >= total_tests
          && let Some(next) = waiting_retries.pop_front()
        {
          retry(next);
        }
      }
      if !dispatcher.is_stopped() && !self.run_stop.is_requested() {
        enlist(worker_handles);
      }
    }
    attempt_history
  }

  /// `preserve_output: "failures-only"`: delete the output directories of
  /// the tests that did not fail.
  fn drop_passing_output(&self, attempt_history: &AttemptHistory) {
    if self.config.preserve_output != "failures-only" {
      return;
    }
    for (test_key, (attempts, expected)) in attempt_history {
      if crate::model::outcome_kind(attempts, *expected) != crate::model::TestOutcomeKind::Unexpected {
        let test_output_dir = self.config.output_dir.join(crate::worker::test_artifact_dir_name(
          test_key,
          self.config.name.as_deref().unwrap_or_default(),
        ));
        if test_output_dir.exists() {
          let _ = std::fs::remove_dir_all(&test_output_dir);
        }
      }
    }
  }

  /// The run's exit status from its counts and how it ended.
  fn run_exit_code(&self, counts: &RunCounts, infrastructure_failed: bool) -> i32 {
    let mut exit_code = if counts.failed > 0 || (self.config.fail_on_flaky_tests && counts.flaky > 0) {
      exit::FAILED
    } else {
      exit::PASSED
    };
    if infrastructure_failed {
      exit_code = exit::worst(exit_code, exit::INFRASTRUCTURE);
    }
    if self.run_stop.is_timed_out() {
      exit_code = exit::worst(exit_code, exit::FAILED);
    } else if self.run_stop.is_requested() {
      exit_code = exit::worst(exit_code, exit::INTERRUPTED);
    }
    if exit_code == exit::FAILED && counts.failed == 0 && counts.flaky > 0 && self.config.fail_on_flaky_tests {
      let flaky = counts.flaky;
      tracing::warn!(
        target: "ferridriver::runner",
        flaky,
        "fail_on_flaky_tests: flagging exit 1 for {flaky} flaky test(s)",
      );
    }
    exit_code
  }
}

/// Queue a failed test again for its next attempt, with the serial tests
/// that never started behind it.
fn requeue(
  dispatcher: &Dispatcher,
  roster: &crate::dispatcher::WorkerRoster,
  timings: &crate::timings::Timings,
  project: &str,
  turn: Turn,
  result: WorkerTestResult,
) {
  let group = TestGroup::retry(result.assignment, result.serial_tail);
  let expected = timings.expected(group.tests(), project);
  roster.enqueue(expected, turn, || dispatcher.enqueue(group, turn));
}

/// The plan as what a worker runs in one go, as Playwright's
/// `createTestGroups` divides it (`runner/testGroups.ts`): the tests of a
/// file or of an ordered scope together and in the order they are written,
/// tests that share a `beforeAll` in as many parts as there are workers,
/// and every other test alone.
fn test_groups(plan: &TestPlan, workers: usize) -> Vec<TestGroup> {
  struct Building {
    group: TestGroup,
    /// Suites it takes tests from. Their tests may be written in between
    /// each other.
    suites: Vec<String>,
    shared_hooks: bool,
  }
  let mut groups: Vec<Building> = Vec::new();
  let mut joined: FxHashMap<(String, String, u32, String), usize> = FxHashMap::default();
  for suite in &plan.suites {
    for test in &suite.tests {
      let (within, shared_hooks) = match suite.scope.grouping(plan.fully_parallel) {
        Grouping::File => (Some("file".to_string()), false),
        Grouping::Scope(scope) => (Some(format!("scope {}", scope.key)), false),
        Grouping::SharedHooks => (Some("hooks".to_string()), true),
        Grouping::Alone => (None, false),
      };
      let index = within.map(|within| {
        let options = test.worker_options().map_or_default(|options| options.to_string());
        let key = (options, suite.file.clone(), test.id.repeat_each_index, within);
        *joined.entry(key).or_insert(groups.len())
      });
      let index = index.unwrap_or(groups.len());
      if index == groups.len() {
        groups.push(Building {
          group: TestGroup::default(),
          suites: Vec::new(),
          shared_hooks,
        });
      }
      let building = &mut groups[index];
      if !building.suites.contains(&suite.scope.key) {
        building.suites.push(suite.scope.key.clone());
      }
      building.group.assignments.push(TestAssignment {
        test: test.clone(),
        attempt: 1,
        scope: Arc::clone(&suite.scope),
      });
    }
  }
  groups
    .into_iter()
    .flat_map(|building| {
      let mut assignments = building.group.assignments;
      if building.suites.len() > 1 {
        assignments.sort_by_key(|assignment| assignment.test.id.line.unwrap_or(usize::MAX));
      }
      let size = if building.shared_hooks {
        assignments.len().div_ceil(workers.max(1)).max(1)
      } else {
        assignments.len().max(1)
      };
      let parts: Vec<TestGroup> = assignments
        .chunks(size)
        .map(|part| TestGroup {
          assignments: part.to_vec(),
        })
        .collect();
      parts
    })
    .collect()
}

/// Add an attempt to its test's history, and its duration to the
/// timings unless it was skipped.
fn record_attempt(
  attempt_history: &mut AttemptHistory,
  timings: &crate::timings::Timings,
  project: &str,
  outcome: &crate::model::TestOutcome,
) {
  let entry = attempt_history
    .entry(outcome.test_id.clone())
    .or_insert_with(|| (Vec::new(), outcome.expected_status));
  entry.0.push(outcome.status);
  entry.1 = outcome.expected_status;
  if outcome.status != TestStatus::Skipped {
    timings.record(outcome.test_id.stable_id(project), outcome.duration);
  }
}

/// What a worker failed to clean up, with its [`api::WorkerInfo`] so
/// `Reporter.onError(error, workerInfo)` receives it.
struct WorkerExitError {
  worker_info: crate::reporter::api::WorkerInfo,
  message: String,
}

type WorkerHandle = tokio::task::JoinHandle<Vec<WorkerExitError>>;

/// Wait for every worker to finish. Returns whether any failed to clean
/// up, each failure reported on `event_bus` as a run error with the
/// originating worker's `WorkerInfo` when available.
async fn join_workers(worker_handles: Vec<WorkerHandle>, event_bus: &EventBus) -> bool {
  let mut infrastructure_failed = false;
  for handle in worker_handles {
    match handle.await {
      Ok(failed) => {
        for WorkerExitError { worker_info, message } in failed {
          infrastructure_failed = true;
          event_bus.emit(ReporterEvent::RunError {
            error: Box::new(crate::model::TestFailure::msg(format!(
              "worker cleanup failed: {message}"
            ))),
            worker_info: Some(Box::new(worker_info)),
          });
        }
      },
      Err(join_err) => {
        infrastructure_failed = true;
        event_bus.emit(ReporterEvent::RunError {
          error: Box::new(crate::model::TestFailure::msg(format!(
            "worker cleanup failed: {join_err}"
          ))),
          worker_info: None,
        });
      },
    }
  }
  infrastructure_failed
}

/// What a run's workers did.
struct WorkersRun {
  attempt_history: AttemptHistory,
  /// A worker failed to clean up.
  infrastructure_failed: bool,
  /// A worker's browser failed to launch.
  launch_failed: bool,
}

/// Every test's statuses, with what it was declared to end in.
type AttemptHistory = FxHashMap<crate::model::TestId, (Vec<TestStatus>, crate::model::ExpectedStatus)>;

/// The final tally of a run, flaky detection included.
struct RunCounts {
  passed: usize,
  failed: usize,
  skipped: usize,
  flaky: usize,
}

impl RunCounts {
  fn of(attempt_history: &AttemptHistory) -> Self {
    let mut counts = Self {
      passed: 0,
      failed: 0,
      skipped: 0,
      flaky: 0,
    };
    for (attempts, expected) in attempt_history.values() {
      match crate::model::outcome_kind(attempts, *expected) {
        crate::model::TestOutcomeKind::Expected => counts.passed += 1,
        crate::model::TestOutcomeKind::Flaky => {
          counts.flaky += 1;
          counts.passed += 1;
        },
        crate::model::TestOutcomeKind::Skipped => counts.skipped += 1,
        crate::model::TestOutcomeKind::Unexpected => counts.failed += 1,
      }
    }
    counts
  }
}

/// What [`TestRunner::collect_results`] reads while the run goes.
struct ResultCollection<'a> {
  dispatcher: &'a Arc<Dispatcher>,
  roster: &'a Arc<crate::dispatcher::WorkerRoster>,
  timings: &'a Arc<crate::timings::Timings>,
  project: &'a str,
  total_tests: usize,
  spawner: &'a WorkerSpawner,
}

/// Pool workers across lazy shared browser processes (up to
/// `workers_per_browser` workers per process, default 4) for local Chromium
/// and `WebKit` launches.
///
/// Sharing cuts cold-start contention and memory, while bounding fan-in per
/// browser keeps Chrome's single browser IO/UI thread from saturating at high
/// worker counts. `BiDi`/Firefox is excluded because Firefox runs with
/// `dom.ipc.processCount = 1`, which would serialize workers onto one content
/// thread. Set `FERRIDRIVER_SHARE_BROWSER=0` to disable, or
/// `FERRIDRIVER_WORKERS_PER_BROWSER=N` to tune pool size.
fn shared_browser_pool(
  launch_plan: &LaunchPlan,
  connection: &ConnectMode,
  num_workers: u32,
  has_shared_browser: bool,
  context_reuse: bool,
  launch_failed: &Arc<std::sync::atomic::AtomicBool>,
) -> (usize, Vec<Arc<BrowserHandle>>) {
  const DEFAULT_WORKERS_PER_SHARED_BROWSER: usize = 4;
  let share_enabled = !matches!(std::env::var("FERRIDRIVER_SHARE_BROWSER").as_deref(), Ok("0" | "false"));
  let workers_per_browser = std::env::var("FERRIDRIVER_WORKERS_PER_BROWSER")
    .ok()
    .and_then(|v| v.parse::<usize>().ok())
    .filter(|&n| n > 0)
    .unwrap_or(DEFAULT_WORKERS_PER_SHARED_BROWSER);
  // A persistent profile holds one browser process: Chrome refuses a second
  // launch into a `--user-data-dir` in use (exit 21), so every worker of a
  // run whose plan pins one shares a single browser, whatever the pool size.
  let pinned_profile = launch_plan.user_data_dir.is_some();
  let handles = if (share_enabled || pinned_profile)
    && !has_shared_browser
    && num_workers > 1
    && (workers_per_browser > 1 || pinned_profile)
    && *connection == ConnectMode::Launch
    && (matches!(
      launch_plan.backend,
      ferridriver::backend::BackendKind::CdpPipe | ferridriver::backend::BackendKind::CdpWs
    ) || (!cfg!(windows) && launch_plan.backend == ferridriver::backend::BackendKind::WebKit))
  {
    let pool_size = if pinned_profile {
      1
    } else {
      (num_workers as usize).div_ceil(workers_per_browser)
    };
    (0..pool_size)
      .map(|_| {
        Arc::new(
          BrowserHandle::with_connection(launch_plan.clone(), connection.clone())
            .reporting_launch_failure(Arc::clone(launch_failed))
            .recycling_contexts(context_reuse),
        )
      })
      .collect()
  } else {
    Vec::new()
  };
  (workers_per_browser, handles)
}

/// The config a worker runs a spec's own worker options with, and the
/// browser those ask for.
fn worker_setup(
  config: &TestConfig,
  options: &serde_json::Value,
) -> ferridriver::error::Result<(Arc<TestConfig>, LaunchPlan, ConnectMode)> {
  let config = config
    .with_worker_options(options)
    .map_err(|error| ferridriver::FerriError::invalid_argument("test.use", error.to_string()))?;
  let plan = build_launch_plan(&config.browser).map_err(ferridriver::FerriError::backend)?;
  let connection = config.browser.resolve_instance()?.unwrap_or(ConnectMode::Launch);
  Ok((Arc::new(config), plan, connection))
}

/// Starts the run's workers. Worker numbers are handed out per RUN, not
/// per runner: projects execute concurrently, and two workers numbered 0
/// would share a scratch directory, a `.playwright-artifacts-0` the UI
/// reads, and — via the per-worker script session — the "test currently
/// running" that `test.step()` and `test.info()` resolve against.
///
/// Workers come and go with the work, as Playwright's do: one leaves once
/// the queue is empty, handing its slot to a project still running, and
/// work queued later (a retry) enlists new ones.
struct WorkerSpawner {
  config: Arc<TestConfig>,
  event_bus: Option<EventBus>,
  live_traces: bool,
  run_ignored: bool,
  worker_ids: Arc<std::sync::atomic::AtomicU32>,
  project_worker_seq: Arc<std::sync::atomic::AtomicUsize>,
  workers_per_browser: usize,
  dispatcher: Arc<Dispatcher>,
  result_tx: mpsc::Sender<WorkerTestResult>,
  global_pool: Arc<FixturePool>,
  shared_browser: Option<Arc<Browser>>,
  run_shared_handles: Vec<Arc<BrowserHandle>>,
  launch_plan: LaunchPlan,
  connection: ConnectMode,
  launch_failed: Arc<std::sync::atomic::AtomicBool>,
  slots: Arc<crate::dispatcher::RunSlots>,
  roster: Arc<crate::dispatcher::WorkerRoster>,
  heal_hook: Option<Arc<dyn ferridriver::heal::HealHook>>,
  stop: RunStop,
}

impl WorkerSpawner {
  fn spawn(&self, place: crate::dispatcher::RosterPlace) -> WorkerHandle {
    let config = Arc::clone(&self.config);
    let event_bus = self.event_bus.clone();
    let live_traces = self.live_traces;
    let run_ignored = self.run_ignored;
    let worker_ids = Arc::clone(&self.worker_ids);
    let project_worker_seq = Arc::clone(&self.project_worker_seq);
    let workers_per_browser = self.workers_per_browser;
    let queue = self.dispatcher.queue();
    let tx = self.result_tx.clone();
    let global_pool = Arc::clone(&self.global_pool);
    let shared = self.shared_browser.clone();
    let run_shared_handles = self.run_shared_handles.clone();
    let run_plan = self.launch_plan.clone();
    let run_connection = self.connection.clone();
    let stop_flag = self.dispatcher.stop_flag();
    let launch_failed = Arc::clone(&self.launch_failed);
    let slots = Arc::clone(&self.slots);
    let roster = Arc::clone(&self.roster);
    let heal_hook = self.heal_hook.clone();
    let stop = self.stop.clone();

    tokio::spawn(async move {
      // Held until the browser has closed: giving the slot back at the
      // last test would overlap the next worker's launch with a live
      // browser.
      let lease = slots.take(&roster).await;
      place.attach_pending_grant(lease.pending_grant());
      let run_shared = if run_shared_handles.is_empty() {
        None
      } else {
        // Assign sequentially in chunks of `workers_per_browser` so a run
        // that only acquires a few slots launches only the needed browsers.
        let seq = project_worker_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let bucket = (seq / workers_per_browser) % run_shared_handles.len();
        Some(Arc::clone(&run_shared_handles[bucket]))
      };
      let mut failed = Vec::new();
      let mut pending: Option<TestGroup> = None;
      loop {
        let id = worker_ids.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let options = pending.as_ref().and_then(TestGroup::worker_options);
        let set_up = match &options {
          None => Ok((Arc::clone(&config), run_plan.clone(), run_connection.clone())),
          Some(options) => worker_setup(&config, options),
        };
        let (config, plan, connection) = match set_up {
          Ok(set_up) => set_up,
          Err(error) => {
            // Options no worker can be made with fail the tests that ask
            // for them, and the rest go on.
            let worker = Worker::new(id, lease.index(), Arc::clone(&config), event_bus.clone(), live_traces);
            if let Some(group) = pending.take() {
              let failure = crate::model::TestFailure::from(error);
              worker.fail_group(group, &failure, &tx).await;
            }
            continue;
          },
        };
        let own_browser = connection != run_connection || !same_launch(&plan, &run_plan);
        let worker = Worker::new(id, lease.index(), Arc::clone(&config), event_bus.clone(), live_traces)
          .with_options(options)
          .with_run_ignored(run_ignored)
          .with_heal_hook(heal_hook.clone())
          .with_stop(stop.clone());
        let custom_pool = (*global_pool).clone();
        let browser_handle = if let Some(b) = shared.as_ref().filter(|_| !own_browser) {
          Arc::new(BrowserHandle::from_shared(Arc::clone(b)))
        } else if let Some(shared_handle) = run_shared.as_ref().filter(|_| !own_browser)
          && shared_handle.try_get().is_none_or(|b| b.is_connected())
        {
          Arc::new(shared_handle.borrow_shared_scoped(u64::from(id) + 1))
        } else {
          Arc::new(
            BrowserHandle::with_connection(plan.clone(), connection.clone())
              .reporting_launch_failure(Arc::clone(&launch_failed))
              .recycling_contexts(config.context_reuse),
          )
        };
        let exit = Box::pin(worker.run(
          browser_handle,
          custom_pool,
          queue.clone(),
          &place,
          tx.clone(),
          Arc::clone(&stop_flag),
          pending,
        ))
        .await;
        failed.extend(exit.errors.into_iter().map(|message| WorkerExitError {
          worker_info: crate::reporter::api::worker_info(id, lease.index(), &config),
          message,
        }));
        pending = exit.pending;
        if (pending.is_none() && !exit.restart) || stop_flag.load(std::sync::atomic::Ordering::SeqCst) {
          break;
        }
      }
      failed
    })
  }
}

/// The next SIGINT or SIGTERM.
async fn wait_for_termination() {
  #[cfg(unix)]
  {
    use tokio::signal::unix::{SignalKind, signal};
    if let Ok(mut terminate) = signal(SignalKind::terminate()) {
      tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = terminate.recv() => {},
      }
      return;
    }
  }
  let _ = tokio::signal::ctrl_c().await;
}
