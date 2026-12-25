//! Translate a [`CollectedTests`] snapshot into a core [`TestPlan`]:
//! remap registration locations to source files, resolve suite chains
//! (mode, annotations, `use` bags, hook lists), and wrap each body in
//! a `TestFn` that dispatches into the per-worker `QuickJS` session.

use ferridriver_script::CompiledBundleExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ferridriver_script::{CollectedAnnotation, CollectedTests, CompiledBundle};
use ferridriver_test::config::TestConfig;
use ferridriver_test::model::{
  ExpectedStatus, HookDef, HookFn, HookKind, Prepare, SuiteDef, SuiteMode, TestAnnotation, TestCase, TestFailure,
  TestFn, TestId, TestInfo, TestPlan, TestPlanBuilder,
};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::TsTestSource;
use ferridriver_test::host::{InfoBridge, static_annotation_pairs};
use ferridriver_test::host::{RunTestSpec, TestWorldData};

/// Resolved-per-suite chain data (ancestors included).
struct SuiteChain {
  /// `None` for file scope.
  path: Vec<String>,
  annotations: Vec<CollectedAnnotation>,
  use_options: Option<serde_json::Value>,
  retries: Option<ferridriver_test::config::Retries>,
  timeout_ms: Option<u64>,
}

fn remap_file(bundle: &CompiledBundle, cwd: &Path, file: &str, line: u32, col: u32) -> Option<(String, u32)> {
  let (src, src_line, _src_col) = bundle.remap_frame(file, line, col)?;
  let abs = resolve_source(cwd, &src);
  let process_dir = std::env::current_dir().ok();
  let rel = abs
    .strip_prefix(process_dir.as_deref().unwrap_or(cwd))
    .map_or_else(|_| abs.display().to_string(), |r| r.display().to_string());
  Some((rel, src_line))
}

pub(crate) use ferridriver_script::resolve_source;

fn merge_bag(base: &mut Option<serde_json::Value>, incoming: &serde_json::Value) {
  match base {
    Some(serde_json::Value::Object(b)) => {
      if let serde_json::Value::Object(inc) = incoming {
        for (k, v) in inc {
          b.insert(k.clone(), v.clone());
        }
      }
    },
    _ => *base = Some(incoming.clone()),
  }
}

fn lower_annotation(a: &CollectedAnnotation) -> Option<TestAnnotation> {
  match a.kind.as_str() {
    "skip" => Some(TestAnnotation::Skip {
      reason: a.value.clone(),
      condition: None,
    }),
    "fixme" => Some(TestAnnotation::Fixme {
      reason: a.value.clone(),
      condition: None,
    }),
    "slow" => Some(TestAnnotation::Slow {
      reason: a.value.clone(),
      condition: None,
    }),
    "only" => Some(TestAnnotation::Only),
    "tag" => a.value.clone().map(TestAnnotation::Tag),
    "lock" => a.value.clone().map(TestAnnotation::Lock),
    "info" => Some(TestAnnotation::Info {
      type_name: a.value.clone().unwrap_or_default(),
      description: a.description.clone().unwrap_or_default(),
    }),
    // Registration-time `fail` flips ExpectedStatus instead.
    _ => None,
  }
}

/// Pool fixture names for a JS-side requested name; scalars and custom
/// fixtures have no pool entry of their own.
fn pool_fixtures_for(name: &str) -> &'static [&'static str] {
  match name {
    "page" => &["page"],
    "context" => &["context"],
    "request" => &["request"],
    "browser" => &["browser"],
    "testInfo" => &["test_info"],
    _ => &[],
  }
}

const DEFAULT_REQUESTS: &[&str] = &["browser", "context", "page", "test_info", "request"];

/// Compute the core fixture requests for a test: the union over the
/// body's and each-hooks' destructured names plus the transitive deps
/// of every custom fixture involved. `None` anywhere ⇒ the
/// conservative default (everything).
fn fixture_requests(
  collected: &CollectedTests,
  test_idx: usize,
  hook_idxs: &[usize],
  modifier_idxs: &[usize],
) -> Vec<String> {
  let test = &collected.tests[test_idx];
  let mut names: Vec<String> = Vec::new();
  let mut conservative = false;
  let mut add_requested = |req: &Option<Vec<String>>, conservative: &mut bool| match req {
    Some(list) => {
      for n in list {
        if !names.contains(n) {
          names.push(n.clone());
        }
      }
    },
    None => *conservative = true,
  };
  add_requested(&test.requested, &mut conservative);
  for &h in hook_idxs {
    add_requested(&collected.hooks[h].requested, &mut conservative);
  }
  for &m in modifier_idxs {
    add_requested(&collected.modifiers[m].requested, &mut conservative);
  }
  if conservative {
    return DEFAULT_REQUESTS.iter().map(|s| (*s).to_string()).collect();
  }

  // Every custom fixture the test pulls in (auto ones included), then
  // the deps of those that resolve to no registration — those are the
  // ones the pool has to provide. Resolution is super-scoped, so a
  // `page` override depending on `{ page }` asks the pool for the
  // built-in page rather than looping.
  let slots = collected.fixture_slots(test.fixture_set);
  let Ok(needed) = ferridriver_test::fixture_graph::resolution_order(&slots, &names, &|_| true) else {
    // Malformed graph (cycle / self-reference with no base). Request
    // everything so the VM-side resolver is the one that reports it.
    return DEFAULT_REQUESTS.iter().map(|s| (*s).to_string()).collect();
  };
  for pos in needed {
    for dep in &slots[pos].deps {
      if ferridriver_test::fixture_graph::resolve_dep(&slots, dep, Some(pos)).is_none() && !names.contains(dep) {
        names.push(dep.clone());
      }
    }
  }

  let mut out: Vec<String> = Vec::new();
  // The bridge and testInfo always need test_info.
  out.push("test_info".to_string());
  for n in &names {
    for pool in pool_fixtures_for(n) {
      if !out.contains(&(*pool).to_string()) {
        out.push((*pool).to_string());
      }
    }
  }
  out
}

/// Suite chain (self + ancestors, outer→inner) for a collected suite.
fn chain_for(collected: &CollectedTests, suite: Option<usize>) -> SuiteChain {
  let mut idxs: Vec<usize> = Vec::new();
  let mut cur = suite;
  while let Some(i) = cur {
    idxs.push(i);
    cur = collected.suites[i].parent;
  }
  idxs.reverse(); // outer → inner

  let mut chain = SuiteChain {
    path: Vec::new(),
    annotations: Vec::new(),
    use_options: None,
    retries: None,
    timeout_ms: None,
  };
  for &i in &idxs {
    let s = &collected.suites[i];
    chain.path.push(s.name.clone());
    chain.annotations.extend(s.annotations.iter().cloned());
    if let Some(bag) = &s.use_options {
      merge_bag(&mut chain.use_options, bag);
    }
    if s.retries.is_some() {
      chain.retries.clone_from(&s.retries);
    }
    if s.timeout_ms.is_some() {
      chain.timeout_ms = s.timeout_ms;
    }
  }
  chain
}

fn lower_mode(mode: &str) -> SuiteMode {
  match mode {
    "serial" => SuiteMode::Serial,
    "default" => SuiteMode::Ordered,
    _ => SuiteMode::Parallel,
  }
}

/// Where everything a bundle registers outside its tests was written, looked
/// up in the source map once for the whole plan.
struct Registered {
  /// The file of each hook and suite modifier, by registration index.
  hook_files: Vec<Option<String>>,
  modifier_files: Vec<Option<String>>,
  /// What each file declares at its top level.
  files: FxHashMap<String, FileScope>,
  /// The id of each `describe`: its file and path, told apart where two in
  /// one file have the same.
  suite_ids: FxHashMap<(String, usize), String>,
  taken: FxHashSet<String>,
}

/// File-scope `test.use` bags + `describe.configure` for one file.
#[derive(Default)]
struct FileScope {
  use_options: Option<serde_json::Value>,
  mode: Option<SuiteMode>,
  retries: Option<ferridriver_test::config::Retries>,
  timeout_ms: Option<u64>,
  /// `test.skip(true, 'reason')` written at file scope. Applies to
  /// every test in the file, whatever the declaration order — the same
  /// rule Playwright's file-suite `_staticAnnotations` has.
  annotations: Vec<ferridriver_script::CollectedAnnotation>,
}

impl Registered {
  fn new(collected: &CollectedTests, bundle: &CompiledBundle, cwd: &Path) -> Self {
    let file_of = |file: &str, line, col| remap_file(bundle, cwd, file, line, col).map(|(file, _)| file);
    let mut files: FxHashMap<String, FileScope> = FxHashMap::default();
    for a in &collected.file_annotations {
      if let Some(file) = file_of(&a.file, a.line, a.col) {
        files.entry(file).or_default().annotations.push(a.annotation.clone());
      }
    }
    for u in &collected.file_use {
      if let Some(file) = file_of(&u.file, u.line, u.col) {
        merge_bag(&mut files.entry(file).or_default().use_options, &u.options);
      }
    }
    for c in &collected.file_configure {
      let Some(file) = file_of(&c.file, c.line, c.col) else {
        continue;
      };
      let scope = files.entry(file).or_default();
      if let Some(mode) = &c.mode {
        scope.mode = Some(lower_mode(mode));
      }
      if c.retries.is_some() {
        scope.retries.clone_from(&c.retries);
      }
      if c.timeout_ms.is_some() {
        scope.timeout_ms = c.timeout_ms;
      }
    }
    let hooks = collected.hooks.iter();
    let modifiers = collected.modifiers.iter();
    Self {
      hook_files: hooks.map(|h| file_of(&h.file, h.line, h.col)).collect(),
      modifier_files: modifiers.map(|m| file_of(&m.file, m.line, m.col)).collect(),
      files,
      suite_ids: FxHashMap::default(),
      taken: FxHashSet::default(),
    }
  }

  /// The hooks of `kind` declared around a test of `file` in `suite`,
  /// outer scopes first.
  fn hooks_around(&self, collected: &CollectedTests, file: &str, suite: Option<usize>, kind: &str) -> Vec<usize> {
    let hooks = collected.hooks.iter().zip(&self.hook_files);
    let declared: Vec<_> = hooks
      .map(|(hook, at)| (hook.suite, at.as_deref(), hook.kind == kind))
      .collect();
    declared_around(collected, file, suite, &declared)
  }

  /// The suite modifiers declared around a test, outer scopes first.
  fn modifiers_around(&self, collected: &CollectedTests, file: &str, suite: Option<usize>) -> Vec<usize> {
    let modifiers = collected.modifiers.iter().zip(&self.modifier_files);
    let declared: Vec<_> = modifiers
      .map(|(modifier, at)| (modifier.suite, at.as_deref(), true))
      .collect();
    declared_around(collected, file, suite, &declared)
  }

  /// Define `suite` of `file`, and the suites around it, on `builder`.
  /// Answers the id of the innermost.
  fn define_suite(
    &mut self,
    collected: &CollectedTests,
    builder: &mut TestPlanBuilder,
    file: &str,
    suite: Option<usize>,
  ) -> String {
    let Some(index) = suite else {
      if self.taken.insert(file.to_string()) {
        builder.add_suite(SuiteDef {
          id: file.to_string(),
          name: file.to_string(),
          file: file.to_string(),
          mode: self.files.get(file).and_then(|scope| scope.mode),
          ..SuiteDef::default()
        });
      }
      return file.to_string();
    };
    let key = (file.to_string(), index);
    if let Some(id) = self.suite_ids.get(&key) {
      return id.clone();
    }
    let parent = self.define_suite(collected, builder, file, collected.suites[index].parent);
    let path = suite_path(collected, index);
    let plain = format!("{file}::{}", path.join("::"));
    let mut id = plain.clone();
    let mut again = 1;
    while !self.taken.insert(id.clone()) {
      again += 1;
      id = format!("{plain}#{again}");
    }
    let label = path.join(" > ");
    builder.add_suite(SuiteDef {
      id: id.clone(),
      parent: Some(parent),
      name: label.clone(),
      label,
      file: file.to_string(),
      mode: collected.suites[index].mode.as_deref().map(lower_mode),
    });
    self.suite_ids.insert(key, id.clone());
    id
  }
}

/// The titles of `suite` and the describes around it, outermost first.
fn suite_path(collected: &CollectedTests, suite: usize) -> Vec<String> {
  let around = std::iter::successors(Some(suite), |&index| collected.suites[index].parent);
  let mut path: Vec<String> = around.map(|index| collected.suites[index].name.clone()).collect();
  path.reverse();
  path
}

/// Of `declared` (the suite and file each was written in, and whether it is
/// wanted), the ones that apply to a test of `file` in `suite`, outer scopes
/// first. One written at the top level applies to its own file: files are
/// bundled together.
fn declared_around(
  collected: &CollectedTests,
  file: &str,
  suite: Option<usize>,
  declared: &[(Option<usize>, Option<&str>, bool)],
) -> Vec<usize> {
  let around = std::iter::successors(suite, |&index| collected.suites[index].parent);
  let mut scopes: Vec<Option<usize>> = around.map(Some).collect();
  scopes.push(None);
  scopes.reverse();
  let mut out = Vec::new();
  for scope in scopes {
    let here = declared
      .iter()
      .enumerate()
      .filter(|(_, (within, at, wanted))| *wanted && *within == scope && (scope.is_some() || *at == Some(file)));
    out.extend(here.map(|(index, _)| index));
  }
  out
}

/// What a test runs: a body the test bundle registered, or a plain script.
enum TestBody {
  Registered(RunTestSpec),
  /// Its module is `TestFnParams::bundle`.
  Script,
}

/// Everything a test body closure needs, resolved at translation time.
struct TestFnParams {
  body: TestBody,
  sessions: Arc<crate::SessionPool>,
  /// The module the body's frames map through: the test bundle, or the
  /// script's own.
  bundle: Arc<CompiledBundle>,
  cwd: Arc<Path>,
  /// The root config's `use` block. Only the fallback: a run resolves
  /// the project's block off the worker's own config snapshot, because
  /// the plan is translated once and then filtered per project.
  config_use: Arc<serde_json::Value>,
  /// This test's own `use` bag — file `test.use` overlaid with its
  /// describe chain, nothing from any config layer.
  spec_use: Arc<serde_json::Value>,
  static_annotations: Arc<[(String, Option<String>)]>,
  tags: Arc<[String]>,
  locks: Arc<[String]>,
  title_path: Arc<[String]>,
  file: Arc<str>,
  title: Arc<str>,
  browser_config: ferridriver_test::config::BrowserConfig,
  base_url: Option<String>,
  expected_status: ExpectedStatus,
  requests: Vec<String>,
}

/// Resolve the pool fixtures the body requested into a [`TestWorldData`].
async fn build_world_data(
  pool: &ferridriver_test::FixturePool,
  test_info: &Arc<TestInfo>,
  p: &TestFnParams,
  requests: &[String],
) -> Result<TestWorldData, TestFailure> {
  // Playwright's `use` precedence, resolved here rather than at
  // translation time: the worker's config snapshot is the project's
  // merged config (config ⊕ project), and the spec's own bag is the
  // innermost layer. Baking it in at translation would freeze every
  // project onto the root config's block.
  let config_use = test_info
    .config_snapshot
    .as_ref()
    .and_then(|c| serde_json::to_value(&c.browser.use_options).ok())
    .unwrap_or_else(|| (*p.config_use).clone());
  let use_options = ferridriver_test::host::merge_use_options(Some(&config_use), Some(&p.spec_use));
  let mut world = ferridriver_test::host::world_data(ferridriver_test::host::WorldMeta {
    test_info,
    title: &p.title,
    title_path: &p.title_path,
    file: &p.file,
    line: u32::try_from(test_info.test_id.line.unwrap_or(0)).unwrap_or(0),
    tags: &p.tags,
    locks: &p.locks,
    expected_status: p.expected_status,
    browser_config: &p.browser_config,
    base_url: p.base_url.as_deref(),
    use_options,
  });
  for name in requests {
    match name.as_str() {
      "page" => {
        world.page = Some(
          pool
            .get::<ferridriver::Page>("page")
            .await
            .map(Arc::unwrap_or_clone)
            .map_err(|e| TestFailure::wrap("fixture 'page' failed", &e))?,
        );
      },
      "context" => {
        world.context = Some(
          pool
            .get("context")
            .await
            .map_err(|e| TestFailure::wrap("fixture 'context' failed", &e))?,
        );
      },
      "request" => {
        world.request = Some(
          pool
            .get("request")
            .await
            .map_err(|e| TestFailure::wrap("fixture 'request' failed", &e))?,
        );
      },
      "browser" => {
        world.browser = Some(
          pool
            .get("browser")
            .await
            .map_err(|e| TestFailure::wrap("fixture 'browser' failed", &e))?,
        );
      },
      _ => {},
    }
  }
  Ok(world)
}

/// A test open in its worker's VM: what the runner's phases share.
struct OpenTest {
  session: Arc<crate::JsTestSession>,
  bridge: Arc<InfoBridge>,
  source_map: Arc<ferridriver_script::BundleSourceMap>,
  bundle: Arc<CompiledBundle>,
  test_info: Arc<TestInfo>,
}

/// What a test open in the VM is kept under in its fixture pool.
const OPEN_TEST: &str = "__js_test";

impl OpenTest {
  /// The test `pool` belongs to, opened now unless it is already. It is
  /// closed with the test's fixtures.
  async fn of(pool: &ferridriver_test::FixturePool, p: &TestFnParams) -> Result<Arc<Self>, TestFailure> {
    if let Some(open) = pool.try_get_cached::<Self>(OPEN_TEST) {
      return Ok(open);
    }
    let test_info: Arc<TestInfo> = pool
      .get("test_info")
      .await
      .map_err(|e| TestFailure::wrap("fixture 'test_info' failed", &e))?;
    let session = p
      .sessions
      .get(test_info.worker_index, pool)
      .await
      .map_err(|e| TestFailure::msg(format!("test session load failed: {e}")))?;
    let modifiers = pool
      .get("__test_modifiers")
      .await
      .map_err(|e| TestFailure::wrap("fixture '__test_modifiers' failed", &e))?;
    let source_map = Arc::new(ferridriver_script::BundleSourceMap::new(
      Arc::clone(&p.bundle),
      Arc::clone(&p.cwd),
    ));
    let bridge = Arc::new(InfoBridge::new(
      Arc::clone(&test_info),
      modifiers,
      Arc::new(session.session().deadline()),
      Arc::clone(&source_map) as _,
      Arc::clone(&p.cwd),
      test_info.timeout,
      p.static_annotations.to_vec(),
    ));
    let open = Arc::new(Self {
      session,
      bridge,
      source_map,
      bundle: Arc::clone(&p.bundle),
      test_info,
    });
    pool.inject(OPEN_TEST, Arc::clone(&open));
    let closing = Arc::clone(&open);
    pool.register_teardown(
      OPEN_TEST,
      Arc::clone(&open) as _,
      Arc::new(move |_| {
        let closing = Arc::clone(&closing);
        Box::pin(async move { closing.close().await })
      }),
    );
    // What it prints is its output, from here until it is closed.
    open.session.capture_console(Arc::clone(&open.test_info));
    open.start_phase().await?;
    Ok(open)
  }

  /// Halt the VM when the runner's phase is over, should the test's code
  /// never let go of it.
  async fn start_phase(&self) -> Result<(), TestFailure> {
    let limit = self.test_info.progress.remaining();
    let session = self.session.session();
    session.start_phase(limit).await.map_err(|e| self.failure(&e))
  }

  async fn settle<T>(&self, ended: Result<T, ferridriver_script::ScriptError>) -> Result<T, TestFailure> {
    let session = self.session.session();
    let ended = session.settle(&self.test_info.progress, ended).await;
    ended.map_err(|e| self.failure(&e))
  }

  fn failure(&self, e: &ferridriver_script::ScriptError) -> TestFailure {
    script_failure(&self.bundle, &self.source_map, e, self.bridge.take_failure_context())
  }

  async fn close(&self) -> ferridriver::Result<()> {
    let session = self.session.session();
    let closed = async {
      session.start_phase(self.test_info.progress.remaining()).await?;
      ferridriver_script::close_test(&session.vm_handle()).await?;
      session.start_phase(None).await
    }
    .await;
    self.session.release_console();
    self.bridge.flush().await;
    closed.map_err(|e| ferridriver::FerriError::backend(self.bundle.format_error(&e)))
  }
}

/// What a test's `test.extend` chain does to the built-in options.
struct OverriddenOptions {
  fixtures: ferridriver_script::OptionFixtures,
  /// One of them, or a fixture it depends on, uses `browser`.
  needs_browser: bool,
}

fn overridden_options(
  collected: &CollectedTests,
  fixture_set: usize,
  spec_use: &serde_json::Value,
) -> Option<OverriddenOptions> {
  let slots = collected.fixture_slots(fixture_set);
  let names: Vec<String> = ferridriver_script::CONTEXT_OPTIONS
    .iter()
    .filter(|option| slots.iter().any(|slot| slot.name == **option))
    .map(|option| (*option).to_string())
    .collect();
  if names.is_empty() {
    return None;
  }
  // A chain that does not resolve fails when it is set up, with its reason.
  let order = ferridriver_test::fixture_graph::dependency_order(&slots, &names, &|_| true).unwrap_or_default();
  Some(OverriddenOptions {
    needs_browser: order
      .iter()
      .any(|&pos| slots[pos].deps.iter().any(|dep| dep == "browser")),
    fixtures: ferridriver_script::OptionFixtures {
      fixture_set,
      used: names
        .iter()
        .filter(|name| spec_use.get(name).is_some())
        .cloned()
        .collect(),
      names,
    },
  })
}

/// Set up the option fixtures in the worker's VM, and leave the test open
/// for the rest of it.
fn make_options_fn(p: Arc<TestFnParams>, overridden: OverriddenOptions) -> ferridriver_test::model::OptionsFn {
  let overridden = Arc::new(overridden);
  Arc::new(move |pool| {
    let p = Arc::clone(&p);
    let overridden = Arc::clone(&overridden);
    Box::pin(async move {
      let open = OpenTest::of(&pool, &p).await?;
      let requests: &[String] = if overridden.needs_browser {
        &["browser".to_string()]
      } else {
        &[]
      };
      let world = build_world_data(&pool, &open.test_info, &p, requests).await?;
      let values = ferridriver_script::open_test(
        &open.session.vm_handle(),
        overridden.fixtures.clone(),
        p.file.to_string(),
        world,
        Arc::clone(&open.bridge) as _,
      )
      .await;
      open.settle(values).await
    })
  })
}

/// Make the test the VM's current one, and apply its suite modifiers.
fn make_prepare_fn(p: Arc<TestFnParams>) -> TestFn {
  Arc::new(move |pool| {
    let p = Arc::clone(&p);
    Box::pin(async move {
      let open = OpenTest::of(&pool, &p).await?;
      let world = build_world_data(&pool, &open.test_info, &p, &p.requests).await?;
      let vm = open.session.vm_handle();
      let bridge = Arc::clone(&open.bridge) as _;
      let begun = match &p.body {
        TestBody::Registered(spec) => ferridriver_script::begin_test(&vm, spec.clone(), world, bridge).await,
        TestBody::Script => ferridriver_script::begin_script(&vm, p.file.to_string(), world, bridge).await,
      };
      open.settle(begun).await
    })
  })
}

/// Set up the fixtures the body of the open test asks for.
fn make_body_fixtures_fn(p: Arc<TestFnParams>) -> TestFn {
  Arc::new(move |pool| {
    let p = Arc::clone(&p);
    Box::pin(async move {
      let TestBody::Registered(spec) = &p.body else {
        return Ok(());
      };
      let open = OpenTest::of(&pool, &p).await?;
      let vm = open.session.vm_handle();
      let set_up = ferridriver_script::set_up_test_body(&vm, spec.test_idx, spec.source_label.clone()).await;
      open.settle(set_up).await
    })
  })
}

fn make_test_fn(p: Arc<TestFnParams>) -> TestFn {
  Arc::new(move |pool| {
    let p = Arc::clone(&p);
    Box::pin(async move {
      let open = OpenTest::of(&pool, &p).await?;
      let vm = open.session.vm_handle();
      let ended = match &p.body {
        TestBody::Registered(spec) => {
          ferridriver_script::run_test_body(&vm, spec.test_idx, spec.source_label.clone()).await
        },
        TestBody::Script => ferridriver_script::run_script_body(&vm, Arc::clone(&p.bundle)).await,
      };
      open.settle(ended).await
    })
  })
}

/// A `beforeEach` or `afterEach` hook of the test open in the VM. A test
/// that never got that far has nothing for it to run in.
fn make_each_hook(hook_idx: usize, after: bool, label: String) -> HookFn {
  Arc::new(move |pool, _| {
    let label = label.clone();
    Box::pin(async move {
      let Some(open) = pool.try_get_cached::<OpenTest>(OPEN_TEST) else {
        return Ok(());
      };
      if after {
        open.start_phase().await?;
      }
      let ended = ferridriver_script::run_test_hook(&open.session.vm_handle(), hook_idx, label).await;
      open.settle(ended).await
    })
  })
}

/// A thrown JS error as the runner's failure. With a stack, the stack
/// names the source position, so the message stays the error's own text;
/// without one, the message carries the location the bundle can map.
fn script_failure(
  bundle: &CompiledBundle,
  source_map: &ferridriver_script::BundleSourceMap,
  e: &ferridriver_script::ScriptError,
  error_context: Option<String>,
) -> TestFailure {
  let stack = e
    .stack
    .as_deref()
    .filter(|stack| !stack.trim().is_empty())
    .map(|stack| source_map.resolve_stack(stack));
  TestFailure {
    message: if stack.is_some() {
      e.message.clone()
    } else {
      bundle.format_error(e)
    },
    stack,
    diff: None,
    screenshot: None,
    error_context,
  }
}

/// Shared translation inputs.
struct PlanCx<'a> {
  source: &'a TsTestSource,
  config: &'a TestConfig,
  cwd: &'a Path,
  cwd_arc: Arc<Path>,
  config_use: Arc<serde_json::Value>,
  sessions: Arc<crate::SessionPool>,
}

/// Annotation/use-bag/timing metadata resolved for one test.
struct TestMeta {
  annotations: Vec<TestAnnotation>,
  expected_status: ExpectedStatus,
  use_bag: Option<serde_json::Value>,
  /// Only what the spec itself asked for. A test that names no timeout
  /// leaves this unset so the runner applies the config's — the run's
  /// config, which is not always the one discovery was done under (a UI
  /// run sends its own `timeout`).
  timeout_ms: Option<u64>,
  retries: Option<ferridriver_test::config::Retries>,
}

/// The names of the locks among `annotations`, each once, outermost first.
fn declared_locks(annotations: &[TestAnnotation]) -> Vec<String> {
  let mut locks = Vec::new();
  for annotation in annotations {
    if let TestAnnotation::Lock(name) = annotation
      && !locks.contains(name)
    {
      locks.push(name.clone());
    }
  }
  locks
}

/// `@word` tokens in a title are tags, the way `{ tag: [...] }` is
/// (Playwright: `testType.ts` reads both), so `--tag @smoke` and the
/// UI's tag filter see a test titled `logs in @smoke`.
fn title_tags(titles: &[String]) -> Vec<TestAnnotation> {
  titles
    .iter()
    .flat_map(|title| title.split_whitespace())
    .filter(|word| word.len() > 1 && word.starts_with('@'))
    .map(|tag| TestAnnotation::Tag(tag.to_string()))
    .collect()
}

fn resolve_meta(cx: &PlanCx<'_>, chain: &SuiteChain, fscope: &FileScope, test_idx: usize) -> TestMeta {
  let test = &cx.source.collected.tests[test_idx];
  let mut annotations: Vec<TestAnnotation> = Vec::new();
  let mut expected_status = ExpectedStatus::Pass;
  let mut seen_tags: Vec<String> = Vec::new();
  for tag in title_tags(&chain.path)
    .into_iter()
    .chain(title_tags(std::slice::from_ref(&test.title)))
  {
    if let TestAnnotation::Tag(name) = &tag
      && !seen_tags.contains(name)
    {
      seen_tags.push(name.clone());
      annotations.push(tag);
    }
  }
  // Suite chain first (skip/fixme/only propagate), then the test's
  // own. Registration-time `fail` flips the expectation.
  for a in fscope
    .annotations
    .iter()
    .chain(chain.annotations.iter())
    .chain(test.annotations.iter())
  {
    if a.kind == "fail" {
      expected_status = ExpectedStatus::Fail;
      continue;
    }
    if let Some(lowered) = lower_annotation(a) {
      annotations.push(lowered);
    }
  }

  // The spec's own bag: file `test.use` ⊕ describe chain (inner wins).
  // The config and project layers are overlaid under it at run time,
  // off the worker's config snapshot.
  let mut use_bag: Option<serde_json::Value> = None;
  if let Some(f) = &fscope.use_options {
    merge_bag(&mut use_bag, f);
  }
  if let Some(sb) = &chain.use_options {
    merge_bag(&mut use_bag, sb);
  }
  if let Some(bag) = use_bag.as_mut().and_then(serde_json::Value::as_object_mut) {
    ferridriver_test::config::expand_device_keys(bag);
    ferridriver_test::config::expand_context_options(bag);
  }

  TestMeta {
    annotations,
    expected_status,
    use_bag,
    timeout_ms: test.timeout_ms.or(chain.timeout_ms).or(fscope.timeout_ms),
    retries: test
      .retries
      .as_ref()
      .or(chain.retries.as_ref())
      .or(fscope.retries.as_ref())
      .cloned(),
  }
}

/// One collected test lowered to a core [`TestCase`], and the id of the
/// suite it goes in, which is defined on the builder.
fn lower_test(
  cx: &PlanCx<'_>,
  test_idx: usize,
  builder: &mut TestPlanBuilder,
  registered: &mut Registered,
) -> anyhow::Result<(String, TestCase)> {
  let collected = &cx.source.collected;
  let bundle = &cx.source.bundle;
  let test = &collected.tests[test_idx];
  let (file, line) = remap_file(bundle, cx.cwd, &test.file, test.line, test.col)
    .ok_or_else(|| anyhow::anyhow!("test `{}` has no source-mapped location", test.title))?;
  let suite_id = registered.define_suite(collected, builder, &file, test.suite);
  let chain = chain_for(collected, test.suite);
  // The id joins the describe titles with `::`, the separator
  // `TestId::title_path` splits on, so a nested `describe` stays its own
  // segment for every consumer of the path — `testInfo.titlePath`, the
  // title path a step continues, the reporter's name, the stable id.
  let suite_name = if chain.path.is_empty() {
    file.clone()
  } else {
    format!("{file}::{}", chain.path.join("::"))
  };

  let no_scope = FileScope::default();
  let fscope = registered.files.get(&file).unwrap_or(&no_scope);
  let meta = resolve_meta(cx, &chain, fscope, test_idx);
  let hooks_before = registered.hooks_around(collected, &file, test.suite, "beforeEach");
  let hooks_after = registered.hooks_around(collected, &file, test.suite, "afterEach");
  let modifiers = registered.modifiers_around(collected, &file, test.suite);
  let requests = fixture_requests(
    collected,
    test_idx,
    &[hooks_before.as_slice(), hooks_after.as_slice()].concat(),
    &modifiers,
  );

  let id = TestId {
    root_path: None,
    repeat_each_index: 0,
    file: file.clone(),
    suite: Some(suite_name),
    name: test.title.clone(),
    line: Some(line as usize),
    column: None,
  };
  // One derivation, core's — the same vector the runner's `TestInfo`
  // carries and a step's title path continues.
  let title_path: Vec<String> = id.title_path();
  let tags: Vec<String> = meta
    .annotations
    .iter()
    .filter_map(|a| match a {
      TestAnnotation::Tag(t) => Some(t.clone()),
      _ => None,
    })
    .collect();

  let params = Arc::new(TestFnParams {
    body: TestBody::Registered(RunTestSpec {
      test_idx,
      modifiers,
      hooks_before,
      hooks_after,
      source_label: file.clone(),
    }),
    sessions: Arc::clone(&cx.sessions),
    bundle: Arc::clone(bundle),
    cwd: Arc::clone(&cx.cwd_arc),
    config_use: Arc::clone(&cx.config_use),
    spec_use: Arc::new(meta.use_bag.clone().unwrap_or_else(|| serde_json::json!({}))),
    static_annotations: Arc::from(static_annotation_pairs(&meta.annotations)),
    tags: Arc::from(tags),
    locks: Arc::from(declared_locks(&meta.annotations)),
    title_path: Arc::from(title_path),
    file: Arc::from(file),
    title: Arc::from(test.title.as_str()),
    browser_config: cx.config.browser.clone(),
    base_url: cx.config.base_url.clone(),
    expected_status: meta.expected_status,
    requests: requests.clone(),
  });
  let option_fixtures = overridden_options(collected, test.fixture_set, &params.spec_use)
    .map(|overridden| make_options_fn(Arc::clone(&params), overridden));

  let has_fixtures = !collected.fixture_slots(test.fixture_set).is_empty();
  let case = TestCase {
    option_fixtures,
    metadata: None,
    id,
    prepare: Some(Prepare {
      before_hooks: make_prepare_fn(Arc::clone(&params)),
      before_body: has_fixtures.then(|| make_body_fixtures_fn(Arc::clone(&params))),
    }),
    test_fn: make_test_fn(params),
    fixture_requests: requests,
    annotations: meta.annotations,
    timeout: meta.timeout_ms.map(Duration::from_millis),
    retries: meta.retries,
    expected_status: meta.expected_status,
    use_options: meta.use_bag,
  };
  Ok((suite_id, case))
}

/// A plain script lowered to one test of a suite of its own, titled by the
/// file's name without its extensions. Its body needs every fixture a
/// script can name, and line 1 is where it starts.
fn lower_script(cx: &PlanCx<'_>, script: &crate::ScriptSource, builder: &mut TestPlanBuilder) -> TestCase {
  let process_dir = std::env::current_dir().ok();
  let file = script
    .file
    .strip_prefix(process_dir.as_deref().unwrap_or(cx.cwd))
    .map_or_else(|_| script.file.display().to_string(), |r| r.display().to_string());
  let title = script
    .file
    .file_name()
    .and_then(|name| name.to_str())
    .map(|name| name.split('.').next().unwrap_or(name))
    .filter(|stem| !stem.is_empty())
    .map_or_else(|| file.clone(), str::to_string);
  builder.add_suite(SuiteDef {
    id: file.clone(),
    name: file.clone(),
    file: file.clone(),
    ..SuiteDef::default()
  });
  let id = TestId {
    root_path: None,
    repeat_each_index: 0,
    file: file.clone(),
    suite: Some(file.clone()),
    name: title.clone(),
    line: Some(1),
    column: None,
  };
  let title_path: Vec<String> = id.title_path();
  let annotations = title_tags(std::slice::from_ref(&title));
  let tags: Vec<String> = annotations
    .iter()
    .filter_map(|a| match a {
      TestAnnotation::Tag(t) => Some(t.clone()),
      _ => None,
    })
    .collect();
  let requests: Vec<String> = DEFAULT_REQUESTS.iter().map(|s| (*s).to_string()).collect();
  let params = Arc::new(TestFnParams {
    body: TestBody::Script,
    sessions: Arc::clone(&cx.sessions),
    bundle: Arc::clone(&script.bundle),
    cwd: Arc::clone(&cx.cwd_arc),
    config_use: Arc::clone(&cx.config_use),
    spec_use: Arc::new(serde_json::json!({})),
    static_annotations: Arc::from(static_annotation_pairs(&annotations)),
    tags: Arc::from(tags),
    locks: Arc::from([]),
    title_path: Arc::from(title_path),
    file: Arc::from(file),
    title: Arc::from(title),
    browser_config: cx.config.browser.clone(),
    base_url: cx.config.base_url.clone(),
    expected_status: ExpectedStatus::Pass,
    requests: requests.clone(),
  });
  TestCase {
    option_fixtures: None,
    metadata: None,
    id,
    prepare: Some(Prepare {
      before_hooks: make_prepare_fn(Arc::clone(&params)),
      before_body: None,
    }),
    test_fn: make_test_fn(params),
    fixture_requests: requests,
    annotations,
    timeout: None,
    retries: None,
    expected_status: ExpectedStatus::Pass,
    use_options: None,
  }
}

/// Register every hook with the suite it is declared in. The `All` hooks run
/// standalone (own fixtures object, no test context), the `Each` hooks in
/// the test they surround.
fn lower_hooks(cx: &PlanCx<'_>, builder: &mut TestPlanBuilder, registered: &mut Registered) {
  let collected = &cx.source.collected;
  for (hook_idx, h) in collected.hooks.iter().enumerate() {
    let Some(file) = registered.hook_files[hook_idx].clone() else {
      continue;
    };
    let suite_id = registered.define_suite(collected, builder, &file, h.suite);
    let kind = match h.kind.as_str() {
      "beforeEach" => HookKind::BeforeEach(make_each_hook(hook_idx, false, file)),
      "afterEach" => HookKind::AfterEach(make_each_hook(hook_idx, true, file)),
      kind => {
        // The hook's own `use` layers, exactly as a test in the same scope
        // sees them: the file's `test.use` then its describe chain's. The
        // config and project layers go under them at run time.
        let mut spec_use = registered.files.get(&file).and_then(|scope| scope.use_options.clone());
        if let Some(bag) = &chain_for(collected, h.suite).use_options {
          merge_bag(&mut spec_use, bag);
        }
        let hook_fn = suite_hook_fn(SuiteHookParams {
          hook_idx,
          bundle: Arc::clone(&cx.source.bundle),
          cwd: Arc::clone(&cx.cwd_arc),
          sessions: Arc::clone(&cx.sessions),
          browser_config: cx.config.browser.clone(),
          base_url: cx.config.base_url.clone(),
          label: file,
          spec_use: Arc::new(spec_use.unwrap_or_else(|| serde_json::json!({}))),
          config_use: Arc::clone(&cx.config_use),
        });
        if kind == "beforeAll" {
          HookKind::BeforeAll(hook_fn)
        } else {
          HookKind::AfterAll(hook_fn)
        }
      },
    };
    builder.add_hook(HookDef { suite_id, kind });
  }
}

/// Everything one suite hook's closure captures.
struct SuiteHookParams {
  hook_idx: usize,
  bundle: Arc<CompiledBundle>,
  cwd: Arc<Path>,
  sessions: Arc<crate::SessionPool>,
  browser_config: ferridriver_test::config::BrowserConfig,
  base_url: Option<String>,
  label: String,
  /// The hook's file + describe `use` bags.
  spec_use: Arc<serde_json::Value>,
  /// Root-config `use`, used only when the pool carries no per-project
  /// snapshot.
  config_use: Arc<serde_json::Value>,
}

/// Build the core hook closure: resolve the worker's session, lower a
/// standalone world for it, and run the registered hook in it.
fn suite_hook_fn(p: SuiteHookParams) -> ferridriver_test::model::SuiteHookFn {
  let p = Arc::new(p);
  Arc::new(move |pool| {
    let h_idx = p.hook_idx;
    let bundle = Arc::clone(&p.bundle);
    let cwd = Arc::clone(&p.cwd);
    let sessions = Arc::clone(&p.sessions);
    let browser_config = p.browser_config.clone();
    let base_url = p.base_url.clone();
    let label = p.label.clone();
    let spec_use = Arc::clone(&p.spec_use);
    let config_use = Arc::clone(&p.config_use);
    Box::pin(async move {
      // The suite pool carries the worker's per-project test_info
      // (config_snapshot = merged project config); the captured
      // `browser_config` is the root config fallback.
      let cached_info = pool.try_get_cached::<TestInfo>("test_info");
      // A suite hook runs once per WORKER, so it belongs in that
      // worker's VM — module state a `beforeAll` seeds is invisible to
      // the tests of any other one.
      let session = sessions
        .get(cached_info.as_ref().map_or(0, |ti| ti.worker_index), &pool)
        .await
        .map_err(|e| TestFailure::msg(format!("test session load failed: {e}")))?;
      let test_info = cached_info
        .clone()
        .unwrap_or_else(|| Arc::new(TestInfo::new_anonymous()));
      let modifiers = Arc::new(ferridriver_test::model::TestModifiers::default());
      let browser = pool.get("browser").await.ok();
      let effective_browser = cached_info
        .as_ref()
        .and_then(|ti| ti.config_snapshot.as_ref().map(|cfg| cfg.browser.clone()))
        .unwrap_or(browser_config);
      // Same source as the browser config: the worker's per-project
      // TestInfo, so a hook's assertions default from the project's
      // own `expect` block.
      let expect_config = cached_info
        .as_ref()
        .map_or_else(Arc::default, |ti| Arc::clone(&ti.expect));
      let world = TestWorldData {
        page: None,
        context: None,
        request: None,
        browser,
        browser_name: effective_browser.browser.clone(),
        headless: effective_browser.headless,
        is_mobile: false,
        has_touch: false,
        base_url,
        use_options: ferridriver_test::host::merge_use_options(
          Some(
            &cached_info
              .as_ref()
              .and_then(|ti| ti.config_snapshot.as_ref())
              .and_then(|c| serde_json::to_value(&c.browser.use_options).ok())
              .unwrap_or_else(|| (*config_use).clone()),
          ),
          Some(&spec_use),
        ),
        expect: expect_config,
        locks: Vec::new(),
        info: ferridriver_test::host::world_data(ferridriver_test::host::WorldMeta {
          test_info: &test_info,
          title: "beforeAll/afterAll hook",
          title_path: &test_info.title_path,
          file: &test_info.test_id.file,
          line: 0,
          tags: &[],
          locks: &[],
          expected_status: ExpectedStatus::Pass,
          browser_config: &effective_browser,
          base_url: None,
          use_options: serde_json::Value::Null,
        })
        .info,
      };
      let source_map = Arc::new(ferridriver_script::BundleSourceMap::new(
        Arc::clone(&bundle),
        Arc::clone(&cwd),
      ));
      let bridge = Arc::new(InfoBridge::new(
        Arc::clone(&test_info),
        modifiers,
        Arc::new(session.session().deadline()),
        Arc::clone(&source_map) as _,
        Arc::clone(&cwd),
        Duration::from_secs(30),
        Vec::new(),
      ));
      let limit = test_info.progress.remaining();
      let progress = Arc::clone(&test_info.progress);
      let failed = |e: &ferridriver_script::ScriptError, context| script_failure(&bundle, &source_map, e, context);
      let vm_session = session.session();
      vm_session.start_phase(limit).await.map_err(|e| failed(&e, None))?;
      let ended = ferridriver_script::run_standalone_hook(
        &session.vm_handle(),
        h_idx,
        world,
        Arc::clone(&bridge) as _,
        label.clone(),
      )
      .await;
      vm_session.retire_if_halted(&progress);
      vm_session.start_phase(None).await.map_err(|e| failed(&e, None))?;
      ended.map_err(|e| failed(&e, bridge.take_failure_context()))
    })
  })
}

/// Decide what the open `use` keys of every config layer mean, now
/// that the fixture chains are known — Playwright's `FixturePool`
/// constructor check, which also runs after collection because the
/// pool is what answers it (`common/fixtures.ts:105-111`).
///
/// The keys of every project are checked together with the config's:
/// one plan serves every project, so a key only one project sets still
/// has to be understood here.
fn validate_use_keys(config: &TestConfig, collected: &CollectedTests) -> anyhow::Result<()> {
  let keys = config.open_use_keys();
  if keys.is_empty() {
    return Ok(());
  }
  let chains: Vec<Vec<ferridriver_test::fixture_graph::FixtureSlot>> = (0..collected.fixture_sets.len())
    .map(|set| collected.fixture_slots(set))
    .collect();
  ferridriver_test::fixture_graph::validate_use_keys(keys.into_iter().map(String::as_str), &chains)
    .map_err(|e| anyhow::anyhow!(e))
}

/// Build the [`TestPlan`] for a loaded test source.
///
/// # Errors
///
/// Fails when a registration has no source-mapped location (a bundle
/// without a source map), or when a `use` key names a fixture that was
/// not registered as an option.
pub fn translate_tests(
  source: &TsTestSource,
  config: &TestConfig,
  cwd: &Path,
  sessions: &Arc<crate::SessionPool>,
) -> anyhow::Result<TestPlan> {
  validate_use_keys(config, &source.collected)?;
  let cx = PlanCx {
    source,
    config,
    cwd,
    cwd_arc: Arc::from(cwd),
    // Effective config `use` bag every test starts from.
    config_use: Arc::new(serde_json::to_value(&config.browser.use_options).unwrap_or_else(|_| serde_json::json!({}))),
    sessions: Arc::clone(sessions),
  };
  let mut builder = TestPlanBuilder::new();
  let mut registered = Registered::new(&source.collected, &source.bundle, cwd);
  for test_idx in 0..source.collected.tests.len() {
    let (suite, case) = lower_test(&cx, test_idx, &mut builder, &mut registered)?;
    builder.add_test_in(suite, case);
  }
  for script in &source.scripts {
    let case = lower_script(&cx, script, &mut builder);
    builder.add_test(case);
  }
  lower_hooks(&cx, &mut builder, &mut registered);
  let mut plan = builder.build();
  plan.anchor(&ferridriver_test::identity::root(config));
  Ok(plan)
}
