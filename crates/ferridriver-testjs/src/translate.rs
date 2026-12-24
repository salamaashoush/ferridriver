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
  ExpectedStatus, HookDef, HookKind, SuiteDef, SuiteMode, TestAnnotation, TestCase, TestFailure, TestFn, TestId,
  TestInfo, TestPlan, TestPlanBuilder,
};

use crate::TsTestSource;
use ferridriver_test::host::{InfoBridge, static_annotation_pairs};
use ferridriver_test::host::{RunTestSpec, TestWorldData};

/// Resolved-per-suite chain data (ancestors included).
struct SuiteChain {
  /// `None` for file scope.
  path: Vec<String>,
  mode: Option<SuiteMode>,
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
    mode: None,
    annotations: Vec::new(),
    use_options: None,
    retries: None,
    timeout_ms: None,
  };
  for &i in &idxs {
    let s = &collected.suites[i];
    chain.path.push(s.name.clone());
    if let Some(mode) = &s.mode {
      chain.mode = Some(match mode.as_str() {
        "serial" => SuiteMode::Serial,
        "default" => SuiteMode::Ordered,
        _ => SuiteMode::Parallel,
      });
    }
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

/// The outermost serial scope enclosing `suite`, named as the core names a
/// suite (describe titles joined with ` > `): empty when the whole file is
/// serial, else the path to the first `describe` that made it so. Every
/// describe nested inside shares it, which is what keeps a serial block
/// with nested describes on one worker.
fn serial_scope(collected: &CollectedTests, file_mode: Option<SuiteMode>, suite: Option<usize>) -> Option<String> {
  if file_mode == Some(SuiteMode::Serial) {
    return Some(String::new());
  }
  let mut idxs: Vec<usize> = Vec::new();
  let mut cur = suite;
  while let Some(i) = cur {
    idxs.push(i);
    cur = collected.suites[i].parent;
  }
  idxs.reverse();
  let depth = idxs
    .iter()
    .position(|&i| collected.suites[i].mode.as_deref() == Some("serial"))?;
  Some(
    idxs[..=depth]
      .iter()
      .map(|&i| collected.suites[i].name.as_str())
      .collect::<Vec<_>>()
      .join(" > "),
  )
}

/// Hook indices applying to a test: file-root hooks (same file) then
/// suite-chain hooks outer→inner for `beforeEach`; reversed for
/// `afterEach`.
fn hooks_for(
  collected: &CollectedTests,
  bundle: &CompiledBundle,
  cwd: &Path,
  test_file: &str,
  suite: Option<usize>,
) -> (Vec<usize>, Vec<usize>) {
  // Ancestor chain, outer → inner (None = root scope).
  let mut scopes: Vec<Option<usize>> = vec![None];
  let mut idxs: Vec<usize> = Vec::new();
  let mut cur = suite;
  while let Some(i) = cur {
    idxs.push(i);
    cur = collected.suites[i].parent;
  }
  idxs.reverse();
  scopes.extend(idxs.into_iter().map(Some));

  let mut before: Vec<usize> = Vec::new();
  let mut after: Vec<usize> = Vec::new();
  for scope in &scopes {
    for (h_idx, h) in collected.hooks.iter().enumerate() {
      if h.suite != *scope {
        continue;
      }
      // Root hooks apply per FILE: a top-level beforeEach in a.test.ts
      // must not run for b.test.ts's tests bundled alongside it.
      if scope.is_none() {
        let hook_file = remap_file(bundle, cwd, &h.file, h.line, h.col).map(|(f, _)| f);
        if hook_file.as_deref() != Some(test_file) {
          continue;
        }
      }
      match h.kind.as_str() {
        "beforeEach" => before.push(h_idx),
        "afterEach" => after.push(h_idx),
        _ => {},
      }
    }
  }
  after.reverse(); // inner → outer
  (before, after)
}

/// Suite modifiers that apply to one test, outer scope first — the
/// same ancestor walk [`hooks_for`] does, and with the same per-FILE
/// rule for the root scope: a top-level `test.skip(cb)` in `a.test.ts`
/// must not modify `b.test.ts`'s tests bundled alongside it.
fn modifiers_for(
  collected: &CollectedTests,
  bundle: &CompiledBundle,
  cwd: &Path,
  test_file: &str,
  suite: Option<usize>,
) -> Vec<usize> {
  let mut scopes: Vec<Option<usize>> = vec![None];
  let mut idxs: Vec<usize> = Vec::new();
  let mut cur = suite;
  while let Some(i) = cur {
    idxs.push(i);
    cur = collected.suites[i].parent;
  }
  idxs.reverse();
  scopes.extend(idxs.into_iter().map(Some));

  let mut out: Vec<usize> = Vec::new();
  for scope in &scopes {
    for (m_idx, m) in collected.modifiers.iter().enumerate() {
      if m.suite != *scope {
        continue;
      }
      if scope.is_none() {
        let declared_in = remap_file(bundle, cwd, &m.file, m.line, m.col).map(|(f, _)| f);
        if declared_in.as_deref() != Some(test_file) {
          continue;
        }
      }
      out.push(m_idx);
    }
  }
  out
}

/// File-scope `test.use` bags + `describe.configure` for one file.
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

fn file_scope(collected: &CollectedTests, bundle: &CompiledBundle, cwd: &Path, file: &str) -> FileScope {
  let mut out = FileScope {
    use_options: None,
    mode: None,
    retries: None,
    timeout_ms: None,
    annotations: Vec::new(),
  };
  for a in &collected.file_annotations {
    if remap_file(bundle, cwd, &a.file, a.line, a.col)
      .map(|(f, _)| f)
      .as_deref()
      == Some(file)
    {
      out.annotations.push(a.annotation.clone());
    }
  }
  for u in &collected.file_use {
    if remap_file(bundle, cwd, &u.file, u.line, u.col)
      .map(|(f, _)| f)
      .as_deref()
      == Some(file)
    {
      merge_bag(&mut out.use_options, &u.options);
    }
  }
  for c in &collected.file_configure {
    if remap_file(bundle, cwd, &c.file, c.line, c.col)
      .map(|(f, _)| f)
      .as_deref()
      == Some(file)
    {
      if let Some(mode) = &c.mode {
        out.mode = Some(match mode.as_str() {
          "serial" => SuiteMode::Serial,
          "default" => SuiteMode::Ordered,
          _ => SuiteMode::Parallel,
        });
      }
      if c.retries.is_some() {
        out.retries.clone_from(&c.retries);
      }
      if c.timeout_ms.is_some() {
        out.timeout_ms = c.timeout_ms;
      }
    }
  }
  out
}

/// What a test runs: a body the test bundle registered, or a plain script.
enum TestBody {
  Registered {
    test_idx: usize,
    modifiers: Vec<usize>,
    hooks_before: Vec<usize>,
    hooks_after: Vec<usize>,
  },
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

/// Drops a worker's VM unless its test's run came back without a halt, so
/// the next test gets one rebuilt from the bundle rather than one whose
/// state is whatever the halt left behind.
///
/// It is a guard rather than a check after the run because the runner
/// drops the whole test future when its own timeout fires, and that timer
/// races the VM deadline it mirrors. When the runner wins, nothing after
/// the run executes, and a check there would leave the halted VM in place.
struct PoisonUnlessClean {
  sessions: Arc<crate::SessionPool>,
  worker_index: u32,
  clean: bool,
}

impl Drop for PoisonUnlessClean {
  fn drop(&mut self) {
    if !self.clean {
      self.sessions.poison(self.worker_index);
    }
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

/// Set up the option fixtures in the worker's VM, under the test's own
/// deadline and console, and leave the test open for its body.
fn make_options_fn(p: Arc<TestFnParams>, overridden: OverriddenOptions) -> ferridriver_test::model::OptionsFn {
  let overridden = Arc::new(overridden);
  Arc::new(move |pool| {
    let p = Arc::clone(&p);
    let overridden = Arc::clone(&overridden);
    Box::pin(async move {
      let test_info: Arc<TestInfo> = pool
        .get("test_info")
        .await
        .map_err(|e| TestFailure::wrap("fixture 'test_info' failed", &e))?;
      let session = p
        .sessions
        .get(test_info.worker_index, &pool)
        .await
        .map_err(|e| TestFailure::msg(format!("test session load failed: {e}")))?;
      let modifiers = pool
        .get("__test_modifiers")
        .await
        .map_err(|e| TestFailure::wrap("fixture '__test_modifiers' failed", &e))?;
      let requests: &[String] = if overridden.needs_browser {
        &["browser".to_string()]
      } else {
        &[]
      };
      let world = build_world_data(&pool, &test_info, &p, requests).await?;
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
      let vm = session.vm_handle();
      pool.register_teardown(
        "__option_fixtures",
        Arc::new(()) as _,
        Arc::new(move |_| {
          let vm = vm.clone();
          Box::pin(async move {
            ferridriver_script::close_test(&vm)
              .await
              .map_err(|e| ferridriver::FerriError::backend(e.message))
          })
        }),
      );
      let console = session.capture_console(Arc::clone(&test_info));
      session.session().arm_deadline(test_info.timeout);
      let mut halt = PoisonUnlessClean {
        sessions: Arc::clone(&p.sessions),
        worker_index: test_info.worker_index,
        clean: false,
      };
      let values = ferridriver_script::open_test(
        &session.vm_handle(),
        overridden.fixtures.clone(),
        p.file.to_string(),
        world,
        Arc::clone(&bridge) as _,
      )
      .await;
      halt.clean = !session.session().deadline().force_halted();
      session.session().disarm_deadline();
      drop(halt);
      drop(console);
      bridge.flush().await;
      values.map_err(|e| script_failure(&p.bundle, &source_map, &e, bridge.take_failure_context()))
    })
  })
}

fn make_test_fn(p: Arc<TestFnParams>) -> TestFn {
  Arc::new(move |pool| {
    let p = Arc::clone(&p);
    Box::pin(async move {
      let test_info: Arc<TestInfo> = pool
        .get("test_info")
        .await
        .map_err(|e| TestFailure::wrap("fixture 'test_info' failed", &e))?;

      let session = p
        .sessions
        .get(test_info.worker_index, &pool)
        .await
        .map_err(|e| TestFailure::msg(format!("test session load failed: {e}")))?;

      let modifiers = pool
        .get("__test_modifiers")
        .await
        .map_err(|e| TestFailure::wrap("fixture \'__test_modifiers\' failed", &e))?;

      let world = build_world_data(&pool, &test_info, &p, &p.requests).await?;

      let base_timeout = test_info.timeout;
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
        base_timeout,
        p.static_annotations.to_vec(),
      ));

      // What the body prints is this test's output, from here until the
      // binding drops.
      let console = session.capture_console(Arc::clone(&test_info));
      session.session().arm_deadline(base_timeout);
      let mut halt = PoisonUnlessClean {
        sessions: Arc::clone(&p.sessions),
        worker_index: test_info.worker_index,
        clean: false,
      };
      let result = match &p.body {
        TestBody::Registered {
          test_idx,
          modifiers,
          hooks_before,
          hooks_after,
        } => {
          let spec = RunTestSpec {
            test_idx: *test_idx,
            modifiers: modifiers.clone(),
            hooks_before: hooks_before.clone(),
            hooks_after: hooks_after.clone(),
            source_label: p.file.to_string(),
          };
          ferridriver_script::run_test(&session.vm_handle(), spec, world, Arc::clone(&bridge) as _).await
        },
        TestBody::Script => {
          ferridriver_script::run_script_test(
            &session.vm_handle(),
            Arc::clone(&p.bundle),
            world,
            Arc::clone(&bridge) as _,
          )
          .await
        },
      };
      halt.clean = !session.session().deadline().force_halted();
      session.session().disarm_deadline();
      drop(halt);
      drop(console);
      bridge.flush().await;

      match result {
        Ok(()) => Ok(()),
        Err(e) => Err(script_failure(
          &p.bundle,
          &source_map,
          &e,
          bridge.take_failure_context(),
        )),
      }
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

/// One collected test lowered to a core [`TestCase`], with its suite
/// registered on the builder.
fn lower_test(
  cx: &PlanCx<'_>,
  test_idx: usize,
  builder: &mut TestPlanBuilder,
  registered_suites: &mut Vec<String>,
) -> anyhow::Result<TestCase> {
  let collected = &cx.source.collected;
  let bundle = &cx.source.bundle;
  let test = &collected.tests[test_idx];
  let (file, line) = remap_file(bundle, cx.cwd, &test.file, test.line, test.col)
    .ok_or_else(|| anyhow::anyhow!("test `{}` has no source-mapped location", test.title))?;
  let fscope = file_scope(collected, bundle, cx.cwd, &file);
  let chain = chain_for(collected, test.suite);

  // Suite identity: one core suite per (file, describe path). The id
  // joins the describe titles with `::`, the separator
  // `TestId::title_path` splits on, so a nested `describe` stays its own
  // segment for every consumer of the path — `testInfo.titlePath`, the
  // title path a step continues, the reporter's name, the stable id.
  // The display name keeps ` > `.
  let (suite_id, suite_name, suite_mode) = if chain.path.is_empty() {
    (file.clone(), file.clone(), fscope.mode.unwrap_or_default())
  } else {
    let name = chain.path.join(" > ");
    (
      format!("{file}::{}", chain.path.join("::")),
      name,
      chain.mode.or(fscope.mode).unwrap_or_default(),
    )
  };
  if !registered_suites.contains(&suite_id) {
    registered_suites.push(suite_id.clone());
    builder.add_suite(SuiteDef {
      id: suite_id.clone(),
      name: suite_name,
      file: file.clone(),
      mode: suite_mode,
      serial_scope: (suite_mode == SuiteMode::Serial)
        .then(|| serial_scope(collected, fscope.mode, test.suite))
        .flatten(),
    });
  }

  let meta = resolve_meta(cx, &chain, &fscope, test_idx);
  let (hooks_before, hooks_after) = hooks_for(collected, bundle, cx.cwd, &file, test.suite);
  let modifiers = modifiers_for(collected, bundle, cx.cwd, &file, test.suite);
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
    suite: Some(suite_id),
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
    body: TestBody::Registered {
      test_idx,
      modifiers,
      hooks_before,
      hooks_after,
    },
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

  Ok(TestCase {
    option_fixtures,
    metadata: None,
    id,
    test_fn: make_test_fn(params),
    fixture_requests: requests,
    annotations: meta.annotations,
    timeout: meta.timeout_ms.map(Duration::from_millis),
    retries: meta.retries,
    expected_status: meta.expected_status,
    use_options: meta.use_bag,
  })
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
    mode: SuiteMode::default(),
    serial_scope: None,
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
  let test_fn = make_test_fn(Arc::new(TestFnParams {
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
  }));
  TestCase {
    option_fixtures: None,
    metadata: None,
    id,
    test_fn,
    fixture_requests: requests,
    annotations,
    timeout: None,
    retries: None,
    expected_status: ExpectedStatus::Pass,
    use_options: None,
  }
}

/// Register `beforeAll`/`afterAll` hooks as suite-scoped core hooks
/// running standalone (own fixtures object, no test context).
fn lower_all_hooks(
  source: &TsTestSource,
  config: &TestConfig,
  cwd: &Path,
  cwd_arc: &Arc<Path>,
  sessions: &Arc<crate::SessionPool>,
  builder: &mut TestPlanBuilder,
) {
  let collected = &source.collected;
  let bundle = &source.bundle;
  for (h_idx, h) in collected.hooks.iter().enumerate() {
    let kind = match h.kind.as_str() {
      "beforeAll" | "afterAll" => h.kind.clone(),
      _ => continue,
    };
    let Some((file, _)) = remap_file(bundle, cwd, &h.file, h.line, h.col) else {
      continue;
    };
    // The hook's own `use` layers, exactly as a test in the same scope
    // sees them: the file's `test.use` then its describe chain's. The
    // config and project layers go under them at run time.
    let mut spec_use: Option<serde_json::Value> = file_scope(collected, bundle, cwd, &file).use_options;
    let suite_id = match h.suite {
      Some(sidx) => {
        let chain = chain_for(collected, Some(sidx));
        if let Some(bag) = &chain.use_options {
          merge_bag(&mut spec_use, bag);
        }
        format!("{file}::{}", chain.path.join("::"))
      },
      None => file.clone(),
    };
    let spec_use = Arc::new(spec_use.unwrap_or_else(|| serde_json::json!({})));
    let config_use =
      Arc::new(serde_json::to_value(&config.browser.use_options).unwrap_or_else(|_| serde_json::json!({})));
    let hook_fn = suite_hook_fn(SuiteHookParams {
      hook_idx: h_idx,
      bundle: Arc::clone(bundle),
      cwd: Arc::clone(cwd_arc),
      sessions: Arc::clone(sessions),
      browser_config: config.browser.clone(),
      base_url: config.base_url.clone(),
      label: file,
      spec_use,
      config_use,
    });
    builder.add_hook(HookDef {
      suite_id,
      kind: match kind.as_str() {
        "beforeAll" => HookKind::BeforeAll(hook_fn),
        _ => HookKind::AfterAll(hook_fn),
      },
    });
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
        test_info,
        modifiers,
        Arc::new(session.session().deadline()),
        Arc::clone(&source_map) as _,
        Arc::clone(&cwd),
        Duration::from_secs(30),
        Vec::new(),
      ));
      ferridriver_script::run_standalone_hook(
        &session.vm_handle(),
        h_idx,
        world,
        Arc::clone(&bridge) as _,
        label.clone(),
      )
      .await
      .map_err(|e| script_failure(&bundle, &source_map, &e, bridge.take_failure_context()))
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
  let mut registered_suites: Vec<String> = Vec::new();
  for test_idx in 0..source.collected.tests.len() {
    let case = lower_test(&cx, test_idx, &mut builder, &mut registered_suites)?;
    builder.add_test(case);
  }
  for script in &source.scripts {
    let case = lower_script(&cx, script, &mut builder);
    builder.add_test(case);
  }
  lower_all_hooks(source, config, cwd, &cx.cwd_arc, &cx.sessions, &mut builder);
  let mut plan = builder.build();
  plan.anchor(&ferridriver_test::identity::root(config));
  Ok(plan)
}
