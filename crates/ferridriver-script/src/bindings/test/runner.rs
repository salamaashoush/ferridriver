//! Fixture validation, setup/teardown lifecycle, and test/hook body
//! invocation.

use std::future::Future;
use std::sync::{Arc, Mutex};

use rquickjs::promise::MaybePromise;
use rquickjs::{CatchResultExt, Ctx, Function, Object, Persistent, Promise, Value};

use ferridriver_test::fixture::FixtureScope;
use ferridriver_test::fixture_graph;
use ferridriver_test::host::{RunTestSpec, TestHostBridge, TestWorldData};

use crate::bindings::registry::throw_script_error;
use crate::engine::caught_to_script_error;
use crate::error::ScriptError;

use super::registry::{
  BASE_FIXTURE_SET, FixtureBox, PendingFixture, TEST_SKIP_SENTINEL, TestRegistry, WorkerFixture,
  fold_pushed_annotations, optional_bridge, truthy, with_test_registry,
};
use super::step::{clear_current_test, enter_test, fixture_slots, se, set_current_test};
use crate::bindings::uncaught::Interrupt;

/// Playwright raises these as load errors, failing every test in the
/// file; ferridriver raises them per function, so only the test that
/// asks for the name fails. Recorded in `docs/playwright-compat.md`.
pub(crate) fn validate_requested_names<'js>(
  ctx: &Ctx<'js>,
  world_obj: &Object<'js>,
  fixture_set: usize,
  functions: &[(String, Vec<String>)],
) -> Result<(), ScriptError> {
  let slots = with_test_registry(ctx, |r| fixture_slots(r, fixture_set))?;
  let is_builtin = |name: &str| {
    ferridriver_test::fixture_graph::BUILTIN_FIXTURES.contains(&name) || world_obj.contains_key(name).unwrap_or(false)
  };
  for (prefix, requested) in functions {
    fixture_graph::validate_requested(&slots, requested, &is_builtin, prefix).map_err(ScriptError::internal)?;
  }
  Ok(())
}

pub(crate) async fn resolve_custom_fixtures<'js>(
  ctx: &Ctx<'js>,
  world_obj: &Object<'js>,
  fixture_set: usize,
  requested: &[String],
  use_options: &serde_json::Value,
  source_label: &str,
) -> Result<(), ScriptError> {
  let slots = with_test_registry(ctx, |r| fixture_slots(r, fixture_set))?;
  if slots.is_empty() {
    return Ok(());
  }
  // A name the runtime already put on the fixtures object IS the base
  // implementation an override shadows (`page`, `context`, `request`,
  // `browser`, the config scalars). That is the only thing separating a
  // legitimate override from a self-reference with nothing under it.
  let is_builtin = |name: &str| world_obj.contains_key(name).unwrap_or(false);
  let ordered = fixture_graph::resolution_order(&slots, requested, &is_builtin).map_err(ScriptError::internal)?;

  for pos in ordered {
    let reg = slots[pos].reg;
    if with_test_registry(ctx, |r| r.current.as_ref().is_some_and(|c| c.resolved.contains(&reg)))? {
      continue;
    }
    resolve_one_fixture(ctx, world_obj, reg, use_options, source_label).await?;
    with_test_registry(ctx, |r| {
      if let Some(current) = r.current.as_mut() {
        current.resolved.push(reg);
      }
    })?;
  }
  Ok(())
}

/// The built-in options a test's chain has fixtures for.
#[derive(Debug, Clone)]
pub struct OptionFixtures {
  pub fixture_set: usize,
  pub names: Vec<String>,
  /// Of those, what the spec's own `test.use` sets: it wins over the
  /// fixture, as a config's `use` does not.
  pub used: Vec<String>,
}

/// Set up what a test's `test.extend` chain says about the built-in
/// options, before the page and context made from them exist, and answer
/// the values by name. The test stays open for [`begin_test`], or for
/// [`close_test`] where it never gets that far.
///
/// # Errors
///
/// When the VM has shut down or a fixture fails to set up; what was set up
/// by then is torn down.
pub async fn open_test(
  vm: &ferrijs::VmHandle,
  options: OptionFixtures,
  source_label: String,
  world: TestWorldData,
  bridge: Arc<dyn TestHostBridge>,
) -> Result<serde_json::Value, ScriptError> {
  let route_vm = vm.clone();
  crate::vm_with!(vm => |ctx| {
    enter_test(&ctx, &route_vm, &world, bridge)?;
    let set_up = async {
      let world_obj = super::step::current_world_object(&ctx)?;
      let OptionFixtures { fixture_set, names, used } = options;
      with_test_registry(&ctx, |r| {
        let kept = fixture_slots(r, fixture_set).into_iter().filter(|slot| used.contains(&slot.name));
        let kept: Vec<usize> = kept.map(|slot| slot.reg).collect();
        if let Some(current) = r.current.as_mut() {
          current.resolved.extend(kept);
        }
      })?;
      resolve_custom_fixtures(&ctx, &world_obj, fixture_set, &names, &world.use_options, &source_label).await?;
      let mut values = serde_json::Map::new();
      for name in names.into_iter().filter(|name| !used.contains(name)) {
        let value: Value<'_> = world_obj.get(name.as_str()).map_err(se)?;
        if !value.is_undefined() {
          let json = crate::bindings::convert::serde_from_js(&ctx, value)
            .map_err(|e| ScriptError::internal(format!("fixture `{name}`: {e}")))?;
          values.insert(name, json);
        }
      }
      Ok(serde_json::Value::Object(values))
    }
    .await;
    if set_up.is_ok() {
      with_test_registry(&ctx, |r| {
        if let Some(current) = r.current.as_mut() {
          current.opened = true;
        }
      })?;
    } else {
      let _ = finish_test(&ctx).await;
    }
    set_up
  })
  .await?
}

/// End the VM's current test: resume its fixtures, last set up first, and
/// clear what it left. Does nothing when no test is open.
///
/// # Errors
///
/// When the VM has shut down or a fixture's teardown fails.
pub async fn close_test(vm: &ferrijs::VmHandle) -> Result<(), ScriptError> {
  crate::vm_with!(vm => |ctx| {
    let Some(has_globals) = with_test_registry(&ctx, |r| r.current.as_ref().map(|current| current.has_globals))? else {
      return Ok(());
    };
    if has_globals {
      clear_script_globals(&ctx);
    }
    fold_pushed_annotations(&ctx);
    finish_test(&ctx).await
  })
  .await?
}

async fn resolve_one_fixture<'js>(
  ctx: &Ctx<'js>,
  world_obj: &Object<'js>,
  reg_idx: usize,
  use_options: &serde_json::Value,
  source_label: &str,
) -> Result<(), ScriptError> {
  enum Plan {
    CachedWorker(Persistent<Value<'static>>),
    Static(Option<Persistent<Value<'static>>>),
    Factory {
      factory: Persistent<Function<'static>>,
      worker_scoped: bool,
    },
  }
  let (name, option, plan, setup) = with_test_registry(ctx, |r| {
    let f = &r.fixtures[reg_idx];
    let plan = if let Some(cached) = r.worker_fixtures.get(&reg_idx) {
      Plan::CachedWorker(cached.value.clone())
    } else if let Some(factory) = &f.factory {
      Plan::Factory {
        factory: factory.clone(),
        worker_scoped: f.scope == FixtureScope::Worker,
      }
    } else {
      Plan::Static(f.static_value.clone())
    };
    (
      f.name.clone(),
      f.option,
      plan,
      FixtureSetup {
        timeout_ms: f.timeout_ms,
        title: f.title.clone(),
        boxed: f.boxed,
      },
    )
  })?;

  // An option fixture named in a `use` bag takes that value whatever
  // its declaration was: Playwright replaces the registration's `fn`
  // with the override, and a value that came out of a config file is
  // never a factory (`common/fixtures.ts:98-101`).
  let override_v = option.then(|| use_options.get(&name)).flatten();

  match (plan, override_v) {
    (Plan::CachedWorker(value), _) => {
      let v = value.restore(ctx).map_err(se)?;
      world_obj.set(name.as_str(), v).map_err(se)?;
      Ok(())
    },
    (_, Some(json)) => {
      let v = crate::bindings::convert::json_to_js(ctx, json).map_err(se)?;
      world_obj.set(name.as_str(), v).map_err(se)?;
      Ok(())
    },
    (Plan::Static(value), None) => {
      let v: Value<'_> = match value {
        Some(saved) => saved.restore(ctx).map_err(se)?,
        None => Value::new_undefined(ctx.clone()),
      };
      world_obj.set(name.as_str(), v).map_err(se)?;
      Ok(())
    },
    (Plan::Factory { factory, worker_scoped }, None) => {
      Box::pin(setup.around(ctx, &name, || {
        run_fixture_factory(ctx, world_obj, reg_idx, &name, factory, worker_scoped, source_label)
      }))
      .await
    },
  }
}

/// What a fixture's step is called: `{ title }` when it has one, the
/// fixture's own name otherwise, quoted inside `Fixture "…"`
/// (`worker/fixtureRunner.ts:48-50`).
pub(super) fn fixture_step_title(title: Option<&str>, name: &str) -> String {
  format!("Fixture \"{}\"", title.unwrap_or(name))
}

/// The `{ timeout, title, box }` half of a fixture's option bag.
struct FixtureSetup {
  timeout_ms: Option<u64>,
  title: Option<String>,
  boxed: Option<FixtureBox>,
}

impl FixtureSetup {
  /// Run a fixture's setup as Playwright runs it: inside a step titled
  /// `Fixture "name"`, under its own timeout.
  ///
  /// `box: 'self'` opens no step — the fixture still runs, it just does
  /// not appear — and `box: true` keeps the step but marks it grouped,
  /// which is what keeps a framework's own fixtures out of the way of a
  /// test's steps (`worker/fixtureRunner.ts:47-53`).
  async fn around<F, Fut>(&self, ctx: &Ctx<'_>, name: &str, body: F) -> Result<(), ScriptError>
  where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), ScriptError>>,
  {
    let run = async {
      match self.timeout_ms {
        Some(ms) if ms > 0 => match tokio::time::timeout(std::time::Duration::from_millis(ms), body()).await {
          Ok(r) => r,
          Err(_) => Err(ScriptError::internal(format!(
            "fixture `{name}` setup timed out after {ms}ms"
          ))),
        },
        _ => body().await,
      }
    };
    if self.boxed == Some(FixtureBox::SelfOnly) {
      return run.await;
    }
    let Some(bridge) = optional_bridge(ctx) else {
      // No test is running (collection, a worker-scope setup outside a
      // test): the fixture still resolves, it just has nothing to
      // attach a step to.
      return run.await;
    };
    let mut spec = ferridriver_test::step::StepSpec::new(fixture_step_title(self.title.as_deref(), name));
    spec.category = ferridriver_test::model::StepCategory::Fixture;
    if self.boxed == Some(FixtureBox::Group) {
      // Upstream marks a boxed fixture's step `group: 'configuration'`
      // for one a user registered (`worker/fixtureRunner.ts:52`).
      // ferridriver has no framework-registered boxed fixture, so that
      // is the only group reachable here.
      spec.metadata = Some(serde_json::json!({ "group": "configuration" }));
    }
    ferridriver_test::step::run(&*bridge, spec, move |_run| async move {
      run
        .await
        .map_err(|e| ferridriver_test::step::StepBodyError::new("Error", e.message))
    })
    .await
    .map_err(|f| ScriptError::internal(f.message()))
  }
}

/// A fixture function's third argument: the running test's `testInfo`
/// for a test-scoped fixture, and for a worker-scoped one the worker's
/// part of it (`workerIndex`, `parallelIndex`, `project`), which every
/// test in the worker shares. `undefined` when no test is running.
fn fixture_info<'js>(ctx: &Ctx<'js>, worker_scoped: bool) -> Result<Value<'js>, ScriptError> {
  let saved = with_test_registry(ctx, |r| r.current.as_ref().map(|c| c.test_info.clone()))?;
  let Some(info) = saved else {
    return Ok(Value::new_undefined(ctx.clone()));
  };
  let info = info.restore(ctx).map_err(se)?;
  if !worker_scoped {
    return Ok(info.into_value());
  }
  let worker = Object::new(ctx.clone()).map_err(se)?;
  for key in ["workerIndex", "parallelIndex", "project", "config"] {
    let value: Value<'js> = info.get(key).map_err(se)?;
    if !value.is_undefined() {
      worker.set(key, value).map_err(se)?;
    }
  }
  Ok(worker.into_value())
}

/// Run one `use()`-handshake factory to its suspension point: call
/// `factory(fixtures, use, info)`, drive it on the VM schedular, and wait
/// until it either calls `use(value)` (setup done, factory parked on
/// the gate promise) or settles without doing so (error).
async fn run_fixture_factory<'js>(
  ctx: &Ctx<'js>,
  world_obj: &Object<'js>,
  reg_idx: usize,
  name: &str,
  factory: Persistent<Function<'static>>,
  worker_scoped: bool,
  source_label: &str,
) -> Result<(), ScriptError> {
  let factory = factory.restore(ctx).map_err(se)?;
  let (setup_tx, mut setup_rx) = tokio::sync::oneshot::channel::<()>();
  let setup_slot: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> = Arc::new(Mutex::new(Some(setup_tx)));

  let use_name = name.to_string();
  let use_fn = Function::new(
    ctx.clone(),
    move |ctx: Ctx<'js>, value: Value<'js>| -> rquickjs::Result<Promise<'js>> {
      let (gate, resolve, _reject) = Promise::new(&ctx)?;
      let resolve_saved = Persistent::save(&ctx, resolve);
      let value_saved = Persistent::save(&ctx, value.clone());
      let world = with_test_registry(&ctx, |r| {
        if worker_scoped {
          r.worker_fixtures.insert(
            reg_idx,
            WorkerFixture {
              name: use_name.clone(),
              value: value_saved,
              gate_resolve: Some(resolve_saved),
              done_rx: None,
            },
          );
        } else if let Some(c) = r.current.as_mut() {
          c.pending.push(PendingFixture {
            name: use_name.clone(),
            gate_resolve: Some(resolve_saved),
            done_rx: None,
          });
        }
        r.current.as_ref().map(|c| c.world.clone())
      })
      .map_err(|e| throw_script_error(&ctx, &e))?;
      if let Some(w) = world {
        let w = w.restore(&ctx)?;
        w.set(use_name.as_str(), value)?;
      }
      let tx = setup_slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
      if let Some(tx) = tx {
        let _ = tx.send(());
      }
      Ok(gate)
    },
  )
  .map_err(se)?;

  let info = fixture_info(ctx, worker_scoped)?;
  let called: rquickjs::Result<MaybePromise<'_>> = factory.call((world_obj.clone(), use_fn, info));
  let mp = called.catch(ctx).map_err(|e| {
    let inner = caught_to_script_error(e, source_label);
    ScriptError::internal(format!("fixture `{name}` setup failed: {}", inner.message))
  })?;
  let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
  let fut = mp.into_future::<Value<'_>>();
  let ctx2 = ctx.clone();
  let label = source_label.to_string();
  ctx.spawn(async move {
    let r = match fut.await.catch(&ctx2) {
      Ok(_) => Ok(()),
      Err(e) => Err(caught_to_script_error(e, &label).message),
    };
    let _ = done_tx.send(r);
  });

  let setup_outcome = tokio::select! {
    setup = &mut setup_rx => setup,
    done = &mut done_rx => {
      return match done {
        Ok(Err(msg)) => Err(ScriptError::internal(format!("fixture `{name}` setup failed: {msg}"))),
        _ => Err(ScriptError::internal(format!(
          "fixture `{name}` factory finished without calling use()"
        ))),
      };
    },
  };
  if setup_outcome.is_err() {
    // The setup channel closed without a send: the factory settled (or
    // was collected) without ever calling `use()` — the completion
    // channel tells which.
    return match done_rx.await {
      Ok(Err(msg)) => Err(ScriptError::internal(format!("fixture `{name}` setup failed: {msg}"))),
      _ => Err(ScriptError::internal(format!(
        "fixture `{name}` factory finished without calling use()"
      ))),
    };
  }

  // Park the completion receiver for teardown.
  with_test_registry(ctx, |r| {
    if worker_scoped {
      if let Some(w) = r.worker_fixtures.get_mut(&reg_idx) {
        w.done_rx = Some(done_rx);
      }
    } else if let Some(c) = r.current.as_mut()
      && let Some(p) = c.pending.iter_mut().rev().find(|p| p.name == name)
    {
      p.done_rx = Some(done_rx);
    }
  })
}

/// Resume suspended test-scoped fixture factories (LIFO) and await
/// their teardown halves. Returns the first teardown error.
pub(crate) async fn teardown_test_fixtures(ctx: &Ctx<'_>) -> Result<(), ScriptError> {
  let mut first_err: Option<ScriptError> = None;
  loop {
    let entry = with_test_registry(ctx, |r| r.current.as_mut().and_then(|c| c.pending.pop()))?;
    let Some(mut entry) = entry else { break };
    if let Some(resolve) = entry.gate_resolve.take() {
      let resolve = resolve.restore(ctx).map_err(se)?;
      let called: rquickjs::Result<()> = resolve.call((Value::new_undefined(ctx.clone()),));
      if let Err(e) = called.catch(ctx) {
        let msg = caught_to_script_error(e, "fixture teardown").message;
        first_err
          .get_or_insert_with(|| ScriptError::internal(format!("fixture `{}` teardown failed: {msg}", entry.name)));
        continue;
      }
    }
    if let Some(done_rx) = entry.done_rx.take()
      && let Ok(Err(msg)) = done_rx.await
    {
      first_err
        .get_or_insert_with(|| ScriptError::internal(format!("fixture `{}` teardown failed: {msg}", entry.name)));
    }
  }
  match first_err {
    Some(e) => Err(e),
    None => Ok(()),
  }
}

/// A failure caught from test code, with the `matcherResult.ariaSnapshot`
/// an `expect` failure carries, which the host needs alongside the
/// message to write `error-context.md`, plus any additional flattened
/// sub-errors when an `AggregateError` (an Error with an `errors` array)
/// was thrown (Playwright 1.61).
struct Thrown {
  error: ScriptError,
  extra_errors: Vec<ScriptError>,
  aria_snapshot: Option<String>,
}

/// Convert one JS value inside an `AggregateError.errors` array into a
/// [`ScriptError`], matching [`caught_to_script_error`]'s formatting.
fn value_to_script_error<'js>(ctx: &Ctx<'js>, value: &Value<'js>, source: &str) -> ScriptError {
  if let Some(ex) = value.clone().into_exception() {
    return caught_to_script_error(rquickjs::CaughtError::Exception(ex), source);
  }
  if let Some(obj) = value.as_object() {
    let name = obj.get::<_, String>("name").ok().filter(|n| !n.is_empty());
    let stack = obj.get::<_, String>("stack").ok().filter(|s| !s.is_empty());
    if let Ok(message) = obj.get::<_, String>("message") {
      return ScriptError {
        kind: crate::error::ScriptErrorKind::Runtime,
        name,
        message,
        stack,
        line: None,
        column: None,
        source_snippet: None,
      };
    }
  }
  if let Some(s) = value.as_string()
    && let Ok(text) = s.to_string()
  {
    return ScriptError::internal(text);
  }
  let text = ctx
    .globals()
    .get::<_, Function<'js>>("String")
    .and_then(|f| f.call::<_, String>((value.clone(),)))
    .unwrap_or_else(|_| format!("{value:?}"));
  ScriptError::internal(text)
}

/// Detect an `AggregateError` (or any `Error` carrying an `errors` array)
/// per Playwright 1.61's flattening rule.
fn aggregate_error_items<'js>(value: &Value<'js>) -> Option<(Object<'js>, rquickjs::Array<'js>)> {
  let obj = value.as_object()?;
  let is_err = value.is_error() || obj.get::<_, String>("name").is_ok_and(|n| n == "AggregateError");
  if !is_err {
    return None;
  }
  let errors_val: Value<'js> = obj.get("errors").ok()?;
  let arr = errors_val.into_array()?;
  Some((obj.clone(), arr))
}

/// Recursively flatten an `AggregateError`'s `errors` array into separate
/// [`ScriptError`] entries, with JS object-identity cycle protection so
/// self-referential or mutually cyclic error graphs terminate cleanly.
fn flatten_js_error<'js>(
  ctx: &Ctx<'js>,
  value: &Value<'js>,
  source: &str,
  seen: &mut Vec<Object<'js>>,
  out: &mut Vec<ScriptError>,
) {
  if let Some((obj, arr)) = aggregate_error_items(value) {
    if seen.contains(&obj) {
      return;
    }
    seen.push(obj);
    let before = out.len();
    for item in arr.iter::<Value<'js>>().flatten() {
      flatten_js_error(ctx, &item, source, seen, out);
    }
    if out.len() > before {
      return;
    }
  }
  out.push(value_to_script_error(ctx, value, source));
}

fn record_thrown_errors(bridge: &Arc<dyn TestHostBridge>, thrown: &Thrown) {
  if thrown.error.message.starts_with(TEST_SKIP_SENTINEL) {
    return;
  }
  bridge.record_error(
    thrown.error.message.clone(),
    thrown.error.stack.clone(),
    None,
    thrown.aria_snapshot.clone(),
  );
  record_extra_errors(bridge, thrown);
}

fn record_extra_errors(bridge: &Arc<dyn TestHostBridge>, thrown: &Thrown) {
  for extra in &thrown.extra_errors {
    bridge.record_error(extra.message.clone(), extra.stack.clone(), None, None);
  }
}

impl Thrown {
  fn caught<'js>(ctx: &Ctx<'js>, caught: rquickjs::CaughtError<'js>, source: &str) -> Self {
    let thrown_val = match &caught {
      rquickjs::CaughtError::Exception(e) => Some(e.as_object().as_value().clone()),
      rquickjs::CaughtError::Value(v) => Some(v.clone()),
      rquickjs::CaughtError::Error(_) => None,
    };
    let aria_snapshot = thrown_val
      .as_ref()
      .and_then(Value::as_object)
      .and_then(|e| e.get::<_, Object<'_>>("matcherResult").ok())
      .and_then(|r| r.get::<_, Option<String>>("ariaSnapshot").ok().flatten());
    if let Some(val) = &thrown_val
      && aggregate_error_items(val).is_some()
    {
      let mut seen = Vec::new();
      let mut flattened = Vec::new();
      flatten_js_error(ctx, val, source, &mut seen, &mut flattened);
      let mut iter = flattened.into_iter();
      if let Some(first) = iter.next() {
        return Self {
          error: first,
          extra_errors: iter.collect(),
          aria_snapshot,
        };
      }
    }
    Self {
      error: caught_to_script_error(caught, source),
      extra_errors: Vec::new(),
      aria_snapshot,
    }
  }
}

impl From<ScriptError> for Thrown {
  fn from(error: ScriptError) -> Self {
    Self {
      error,
      extra_errors: Vec::new(),
      aria_snapshot: None,
    }
  }
}

/// Resume every suspended worker-scoped fixture factory — the glue
/// calls this once per worker session after the run completes.
///
/// # Errors
///
/// When the VM has shut down, the test registry is missing, or a fixture's
/// teardown throws (the first failure is returned once every fixture has
/// been resumed).
pub async fn teardown_worker_fixtures(vm: &ferrijs::VmHandle) -> Result<(), ScriptError> {
  crate::vm_with!(vm => |ctx| {
    let mut first_err: Option<ScriptError> = None;
    loop {
      // Highest registration index first: within an extend chain that is
      // reverse setup order, so an override is torn down before the
      // super it shadows (hash order would be arbitrary).
      let entry = with_test_registry(&ctx, |r| {
        let key = r.worker_fixtures.keys().copied().max();
        key.and_then(|k| r.worker_fixtures.remove(&k))
      })?;
      let Some(mut fixture) = entry else { break };
      let name = fixture.name.clone();
      if let Some(resolve) = fixture.gate_resolve.take() {
        let resolve = resolve.restore(&ctx).map_err(se)?;
        let called: rquickjs::Result<()> = resolve.call((Value::new_undefined(ctx.clone()),));
        if let Err(e) = called.catch(&ctx) {
          let msg = caught_to_script_error(e, "fixture teardown").message;
          first_err.get_or_insert_with(|| ScriptError::internal(format!("fixture `{name}` teardown failed: {msg}")));
          continue;
        }
      }
      if let Some(done_rx) = fixture.done_rx.take()
        && let Ok(Err(msg)) = done_rx.await
      {
        first_err.get_or_insert_with(|| ScriptError::internal(format!("fixture `{name}` teardown failed: {msg}")));
      }
    }
    match first_err {
      Some(e) => Err(e),
      None => Ok(()),
    }
  })
  .await?
}

/// What each function of this test asks for, labelled the way
/// Playwright labels it in the unknown-parameter message
/// (`common/poolBuilder.ts:66-71`: `'Test'` for the body,
/// `hook.type + ' hook'` for each hook).
fn requested_per_function(reg: &TestRegistry, spec: &RunTestSpec) -> Vec<(String, Vec<String>)> {
  let mut out = vec![(
    "Test".to_string(),
    reg.tests[spec.test_idx].requested.clone().unwrap_or_default(),
  )];
  for &h in spec.hooks_before.iter().chain(spec.hooks_after.iter()) {
    let hook = &reg.hooks[h];
    out.push((
      format!("{} hook", hook.kind),
      hook.requested.clone().unwrap_or_default(),
    ));
  }
  for &m in &spec.modifiers {
    let modifier = &reg.modifiers[m];
    out.push((
      format!("{} modifier", modifier.kind),
      modifier.requested.clone().unwrap_or_default(),
    ));
  }
  out
}

/// Make a registered test the VM's current one and apply its suite modifiers,
/// one of which may skip it. A modifier, a hook and the body each set up the
/// fixtures they ask for when their turn comes. The test stays open, whatever comes of it, until [`close_test`].
///
/// # Errors
///
/// When the VM has shut down, `spec.test_idx` is out of range, a fixture
/// fails to set up or a modifier throws, a skip among them.
pub async fn begin_test(
  vm: &ferrijs::VmHandle,
  spec: RunTestSpec,
  world: TestWorldData,
  bridge: Arc<dyn TestHostBridge>,
) -> Result<(), ScriptError> {
  let route_vm = vm.clone();
  crate::vm_with!(vm => |ctx| {
    let test_count = with_test_registry(&ctx, |r| r.tests.len())?;
    if spec.test_idx >= test_count {
      return Err(ScriptError::internal(format!(
        "test index {} out of range ({} registered)",
        spec.test_idx, test_count
      )));
    }
    enter_test(&ctx, &route_vm, &world, bridge)?;
    set_up_current_test(&ctx, &spec).await
  })
  .await?
}

/// Run a `beforeEach` or `afterEach` hook of the VM's current test.
///
/// # Errors
///
/// When the VM has shut down, no test is open or the hook throws.
pub async fn run_test_hook(vm: &ferrijs::VmHandle, hook_idx: usize, source_label: String) -> Result<(), ScriptError> {
  crate::vm_with!(vm => |ctx| {
    let CurrentHandles { world, info, bridge, interrupt } = current_handles(&ctx)?;
    let hook = async {
      let requested = with_test_registry(&ctx, |r| r.hooks.get(hook_idx).and_then(|hook| hook.requested.clone()))?;
      set_up_requested(&ctx, &world, &requested.unwrap_or_default(), &source_label).await?;
      invoke_hook_fn(&ctx, hook_idx, &world, &info, &source_label).await
    };
    race_abort(&interrupt, hook).await.map_err(|thrown| {
      // The runner records the error itself, for the hooks after it.
      record_extra_errors(&bridge, &thrown);
      bridge.set_failure_context(thrown.aria_snapshot);
      thrown.error
    })
  })
  .await?
}

/// Set up what the body of the VM's current test asks for and its hooks have
/// not: a `beforeEach` hook may prepare what one of those fixtures reads.
///
/// # Errors
///
/// When the VM has shut down, no test is open or a fixture fails to set up.
pub async fn set_up_test_body(
  vm: &ferrijs::VmHandle,
  test_idx: usize,
  source_label: String,
) -> Result<(), ScriptError> {
  crate::vm_with!(vm => |ctx| {
    let CurrentHandles { world, interrupt, .. } = current_handles(&ctx)?;
    let requested = with_test_registry(&ctx, |r| r.tests.get(test_idx).and_then(|test| test.requested.clone()))?;
    let set_up = async {
      set_up_requested(&ctx, &world, &requested.unwrap_or_default(), &source_label)
        .await
        .map_err(Thrown::from)
    };
    race_abort(&interrupt, set_up).await.map_err(|thrown| thrown.error)
  })
  .await?
}

/// Set up the fixtures a function of the VM's current test asks for, those
/// that are automatic with the first.
async fn set_up_requested<'js>(
  ctx: &Ctx<'js>,
  world_obj: &Object<'js>,
  requested: &[String],
  source_label: &str,
) -> Result<(), ScriptError> {
  let current = with_test_registry(ctx, |r| {
    let current = r.current.as_ref()?;
    let has_fixtures = r
      .fixture_sets
      .get(current.fixture_set)
      .is_some_and(|set| !set.is_empty());
    has_fixtures.then(|| (current.fixture_set, current.use_options.clone()))
  })?;
  let Some((fixture_set, use_options)) = current else {
    return Ok(());
  };
  resolve_custom_fixtures(ctx, world_obj, fixture_set, requested, &use_options, source_label).await
}

/// Run the body of the VM's current test. The returned error carries the
/// raw (bundled) stack — the glue remaps it.
///
/// # Errors
///
/// When the VM has shut down, no test is open or the body throws.
pub async fn run_test_body(vm: &ferrijs::VmHandle, test_idx: usize, source_label: String) -> Result<(), ScriptError> {
  crate::vm_with!(vm => |ctx| {
    let CurrentHandles { world, info, bridge, interrupt } = current_handles(&ctx)?;
    let (func, each_arg) = with_test_registry(&ctx, |r| {
      r.tests
        .get(test_idx)
        .map(|t| (t.func.clone(), t.each_arg.clone()))
        .ok_or_else(|| ScriptError::internal(format!("test index {test_idx} out of range")))
    })??;
    invoke_test_body(&ctx, func, each_arg.as_ref(), &world, &info, &source_label, &interrupt)
      .await
      .map_err(|thrown| {
        record_thrown_errors(&bridge, &thrown);
        bridge.set_failure_context(thrown.aria_snapshot);
        thrown.error
      })
  })
  .await?
}

/// The globals a plain script sees for the length of its run: the test's
/// own fixtures, under the names a test body destructures them by.
const SCRIPT_FIXTURES: [&str; 4] = ["page", "context", "browser", "request"];

/// Make a plain script the VM's current test and set up the base chain's
/// fixtures for it (an extension's auto fixtures and overrides included), as
/// [`begin_test`] does for a registered one.
///
/// # Errors
///
/// When the VM has shut down or a fixture fails to set up.
pub async fn begin_script(
  vm: &ferrijs::VmHandle,
  source_label: String,
  world: TestWorldData,
  bridge: Arc<dyn TestHostBridge>,
) -> Result<(), ScriptError> {
  let route_vm = vm.clone();
  crate::vm_with!(vm => |ctx| {
    enter_test(&ctx, &route_vm, &world, bridge)?;
    let CurrentHandles { world: world_obj, interrupt, .. } = current_handles(&ctx)?;
    let requested: Vec<String> = SCRIPT_FIXTURES.iter().map(|name| (*name).to_string()).collect();
    let fixtures = async {
      resolve_custom_fixtures(&ctx, &world_obj, BASE_FIXTURE_SET, &requested, &world.use_options, &source_label)
        .await
        .map_err(Thrown::from)
    };
    race_abort(&interrupt, fixtures).await.map_err(|thrown| thrown.error)
  })
  .await?
}

/// Run a plain script as the body of the VM's current test: its fixtures are
/// put on the global object together with the base `test`, and the script's
/// module evaluates from its own bytecode, so every run starts from a fresh
/// top level and its frames map through its own source map onto the file the
/// user wrote.
///
/// # Errors
///
/// When the VM has shut down, no test is open or the script throws.
pub async fn run_script_body(
  vm: &ferrijs::VmHandle,
  script: Arc<crate::bundle::CompiledBundle>,
) -> Result<(), ScriptError> {
  crate::vm_with!(vm => |ctx| {
    let handles = current_handles(&ctx)?;
    let bridge = Arc::clone(&handles.bridge);
    drive_script(&ctx, &script, handles).await.map_err(|thrown| {
      record_thrown_errors(&bridge, &thrown);
      bridge.set_failure_context(thrown.aria_snapshot);
      thrown.error
    })
  })
  .await?
}

async fn drive_script<'js>(
  ctx: &Ctx<'js>,
  script: &crate::bundle::CompiledBundle,
  handles: CurrentHandles<'js>,
) -> Result<(), Thrown> {
  let CurrentHandles { world, interrupt, .. } = handles;
  with_test_registry(ctx, |r| {
    if let Some(current) = r.current.as_mut() {
      current.has_globals = true;
    }
  })?;
  let globals = ctx.globals();
  for name in SCRIPT_FIXTURES {
    let value: Value<'_> = world.get(name).map_err(se)?;
    globals.set(name, value).map_err(se)?;
  }
  let test = crate::bindings::runtime::ensure_ferridriver(ctx)
    .and_then(|fd| fd.get::<_, Value<'_>>("test"))
    .map_err(se)?;
  globals.set("test", test).map_err(se)?;

  if let Some(graph) = &script.graph {
    ferrijs::modules::stage_graph(ctx, graph);
  }
  crate::bindings::call_site::register_bundle(ctx, script.mapper());
  // SAFETY: `script.bytecode` was produced by `Module::write` by this
  // exact rquickjs/QuickJS build, in this process or restored from the
  // bytecode disk cache whose ABI tag guarantees an ABI-identical
  // toolchain wrote it: the precondition `Module::load` documents. QuickJS
  // creates a new module at every load, so a retry evaluates it afresh.
  #[expect(unsafe_code, reason = "rquickjs declares loading module bytecode unsafe")]
  let declared = unsafe { rquickjs::Module::load(ctx.clone(), &script.bytecode) }
    .catch(ctx)
    .map_err(|e| Thrown::caught(ctx, e, &script.module_name))?;
  let (_, promise) = declared
    .eval()
    .catch(ctx)
    .map_err(|e| Thrown::caught(ctx, e, &script.module_name))?;
  race_abort(&interrupt, async {
    promise
      .into_future::<()>()
      .await
      .catch(ctx)
      .map_err(|e| Thrown::caught(ctx, e, &script.module_name))
  })
  .await
}

/// A later test in the same VM must not find this run's page.
fn clear_script_globals(ctx: &Ctx<'_>) {
  let globals = ctx.globals();
  for name in SCRIPT_FIXTURES.iter().chain(&["test"]) {
    let _ = globals.remove(*name);
  }
}

type InterruptRx = tokio::sync::watch::Receiver<Option<ScriptError>>;

/// What may end the current test early.
fn current_interrupt(ctx: &Ctx<'_>) -> Result<Interrupt, ScriptError> {
  with_test_registry(ctx, |r| {
    r.current
      .as_ref()
      .map(|c| c.interrupt.clone())
      .ok_or_else(|| ScriptError::internal("no current test".to_string()))
  })?
}

fn interruption(rx: &InterruptRx) -> Option<ScriptError> {
  rx.borrow().clone()
}

async fn wait_for_interruption(rx: &mut InterruptRx) -> ScriptError {
  if let Some(error) = interruption(rx) {
    return error;
  }
  while rx.changed().await.is_ok() {
    if let Some(error) = interruption(rx) {
      return error;
    }
  }
  std::future::pending().await
}

/// What interrupted the current test, if anything has.
fn current_interruption(ctx: &Ctx<'_>) -> Option<ScriptError> {
  with_test_registry(ctx, |r| r.current.as_ref().and_then(|c| c.interrupt.borrow().clone()))
    .ok()
    .flatten()
}

/// Run a scenario's step or hook unless the scenario is interrupted. Whoever is
/// told of an interruption first reports it, so it is gone afterwards.
pub(crate) async fn until_interrupted<T>(ctx: &Ctx<'_>, fut: impl Future<Output = T>) -> Result<T, ScriptError> {
  let current = with_test_registry(ctx, |r| r.current.as_ref().map(|c| c.interrupt.clone()))?;
  let Some(interrupt) = current else {
    return Ok(fut.await);
  };
  let mut rx = interrupt.subscribe();
  tokio::select! {
    biased;
    error = wait_for_interruption(&mut rx) => {
      interrupt.send_replace(None);
      Err(error)
    },
    done = fut => Ok(done),
  }
}

/// Tear the current test down and close it. A failure nothing caught that came
/// meanwhile is the teardown's.
pub(crate) async fn finish_test(ctx: &Ctx<'_>) -> Result<(), ScriptError> {
  let teardown = teardown_test_fixtures(ctx).await;
  let late = current_interruption(ctx);
  let _ = clear_current_test(ctx);
  teardown.and_then(|()| late.map_or(Ok(()), Err))
}

/// Race an async test phase against `test.abort(message?)` and failures
/// nothing caught. When `fut` itself threw (e.g. a direct synchronous
/// `test.abort()`), its `Thrown` error is preserved with the JS stack trace;
/// when an unrelated callback (route handler, listener, timer) aborted or
/// failed, or the abort was swallowed by a `try/catch`, that still
/// immediately fails the phase.
///
/// The phase that is told of an interruption reports it, so it is gone for
/// the ones after: a test that aborted still cleans up.
async fn race_abort<T>(interrupt: &Interrupt, fut: impl Future<Output = Result<T, Thrown>>) -> Result<T, Thrown> {
  let mut rx = interrupt.subscribe();
  let ended = tokio::select! {
    biased;
    error = wait_for_interruption(&mut rx) => Err(Thrown::from(error)),
    ended = fut => ended.and_then(|value| interruption(&rx).map_or(Ok(value), |error| Err(Thrown::from(error)))),
  };
  interrupt.send_replace(None);
  ended
}

async fn invoke_test_body<'js>(
  ctx: &Ctx<'js>,
  func: Persistent<Function<'static>>,
  each_arg: Option<&serde_json::Value>,
  world_obj: &Object<'js>,
  info_obj: &Object<'js>,
  source_label: &str,
  interrupt: &Interrupt,
) -> Result<(), Thrown> {
  let func = func.restore(ctx).map_err(se)?;
  let second: Value<'_> = match each_arg {
    Some(row) => crate::bindings::convert::json_to_js(ctx, row).map_err(se)?,
    None => info_obj.clone().into_value(),
  };
  let called: rquickjs::Result<MaybePromise<'_>> = func.call((world_obj.clone(), second));
  let mp = called.catch(ctx).map_err(|e| Thrown::caught(ctx, e, source_label))?;
  race_abort(interrupt, async {
    mp.into_future::<Value<'_>>()
      .await
      .catch(ctx)
      .map(|_| ())
      .map_err(|e| Thrown::caught(ctx, e, source_label))
  })
  .await
}

/// What the functions of the current test are called with.
struct CurrentHandles<'js> {
  world: Object<'js>,
  info: Object<'js>,
  bridge: Arc<dyn TestHostBridge>,
  interrupt: Interrupt,
}

fn current_handles<'js>(ctx: &Ctx<'js>) -> Result<CurrentHandles<'js>, ScriptError> {
  let (world, info, bridge, interrupt) = with_test_registry(ctx, |r| {
    r.current
      .as_ref()
      .map(|c| {
        (
          c.world.clone(),
          c.test_info.clone(),
          Arc::clone(&c.bridge),
          c.interrupt.clone(),
        )
      })
      .ok_or_else(|| ScriptError::internal("no current test".to_string()))
  })??;
  Ok(CurrentHandles {
    world: world.restore(ctx).map_err(se)?,
    info: info.restore(ctx).map_err(se)?,
    bridge,
    interrupt,
  })
}

async fn set_up_current_test(ctx: &Ctx<'_>, spec: &RunTestSpec) -> Result<(), ScriptError> {
  let CurrentHandles {
    world: world_obj,
    info,
    interrupt,
    ..
  } = current_handles(ctx)?;
  let (fixture_set, func, per_function) = with_test_registry(ctx, |r| {
    let t = &r.tests[spec.test_idx];
    if let Some(current) = r.current.as_mut() {
      current.fixture_set = t.fixture_set;
    }
    (t.fixture_set, t.func.clone(), requested_per_function(r, spec))
  })?;
  if let Ok(func) = func.restore(ctx) {
    info.set("fn", func).map_err(se)?;
  }
  validate_requested_names(ctx, &world_obj, fixture_set, &per_function)?;
  let set_up = async {
    // Before the hooks, as Playwright has them (`worker/workerMain.ts`).
    for &modifier in &spec.modifiers {
      let requested = with_test_registry(ctx, |r| r.modifiers[modifier].requested.clone())?;
      set_up_requested(ctx, &world_obj, &requested.unwrap_or_default(), &spec.source_label).await?;
      apply_suite_modifier(ctx, modifier, &world_obj, &info, &spec.source_label).await?;
    }
    Ok(())
  };
  race_abort(&interrupt, set_up).await.map_err(|thrown| thrown.error)
}

/// Evaluate one suite modifier with the test's fixtures and apply it.
///
/// Playwright wraps the callback so its result becomes
/// `testInfo._modifier(type, location, [!!result, description])`
/// (`worker/workerMain.ts:545-548`) — the truthy return is the
/// condition, and the description came from the registration. A
/// `skip`/`fixme` therefore aborts the test exactly as the runtime form
/// does, through the sentinel the worker recognises.
async fn apply_suite_modifier<'js>(
  ctx: &Ctx<'js>,
  modifier_idx: usize,
  world_obj: &Object<'js>,
  info_obj: &Object<'js>,
  source_label: &str,
) -> Result<(), ScriptError> {
  let (kind, description, func) = with_test_registry(ctx, |r| {
    r.modifiers
      .get(modifier_idx)
      .map(|m| (m.kind.clone(), m.description.clone(), m.func.clone()))
      .ok_or_else(|| ScriptError::internal(format!("modifier index {modifier_idx} out of range")))
  })??;
  let func = func.restore(ctx).map_err(se)?;
  let called: rquickjs::Result<MaybePromise<'js>> = func.call((world_obj.clone(), info_obj.clone()));
  let mp = called.catch(ctx).map_err(|e| caught_to_script_error(e, source_label))?;
  let result: Value<'js> = mp
    .into_future()
    .await
    .catch(ctx)
    .map_err(|e| caught_to_script_error(e, source_label))?;
  if !truthy(&result) {
    return Ok(());
  }
  let bridge = with_test_registry(ctx, |r| r.current.as_ref().map(|c| Arc::clone(&c.bridge)))?
    .ok_or_else(|| ScriptError::internal("no current test for a suite modifier".to_string()))?;
  bridge.annotate(kind.clone(), description.clone());
  match kind.as_str() {
    "skip" | "fixme" => {
      bridge.set_skip(description.clone());
      Err(ScriptError::internal(format!(
        "{TEST_SKIP_SENTINEL}{}",
        description.unwrap_or_default()
      )))
    },
    "fail" => {
      bridge.set_expected_failure();
      Ok(())
    },
    "slow" => {
      bridge.set_slow();
      Ok(())
    },
    other => Err(ScriptError::internal(format!("unknown suite modifier `{other}`"))),
  }
}

async fn invoke_hook_fn<'js>(
  ctx: &Ctx<'js>,
  hook_idx: usize,
  world_obj: &Object<'js>,
  info_obj: &Object<'js>,
  source_label: &str,
) -> Result<(), Thrown> {
  let func = with_test_registry(ctx, |r| {
    r.hooks
      .get(hook_idx)
      .map(|h| h.func.clone())
      .ok_or_else(|| ScriptError::internal(format!("hook index {hook_idx} out of range")))
  })??;
  let func = func.restore(ctx).map_err(se)?;
  let called: rquickjs::Result<MaybePromise<'_>> = func.call((world_obj.clone(), info_obj.clone()));
  let mp = called.catch(ctx).map_err(|e| Thrown::caught(ctx, e, source_label))?;
  mp.into_future::<Value<'_>>()
    .await
    .catch(ctx)
    .map(|_| ())
    .map_err(|e| Thrown::caught(ctx, e, source_label))
}

/// Execute one `beforeAll`/`afterAll` hook with its own fixtures
/// object and current-test slot (so `test.info()`/steps work inside).
///
/// # Errors
///
/// When the VM has shut down, setting up the hook's fixtures fails, a
/// requested fixture name is unknown, the hook throws, or a fixture's
/// teardown fails.
pub async fn run_standalone_hook(
  vm: &ferrijs::VmHandle,
  hook_idx: usize,
  world: TestWorldData,
  bridge: Arc<dyn TestHostBridge>,
  source_label: String,
) -> Result<(), ScriptError> {
  let route_vm = vm.clone();
  crate::vm_with!(vm => |ctx| {
    set_current_test(&ctx, &route_vm, &world, Arc::clone(&bridge))?;
    let (world_obj, info_obj) = with_test_registry(&ctx, |r| {
      r.current
        .as_ref()
        .map(|c| (c.world.clone(), c.test_info.clone()))
        .ok_or_else(|| ScriptError::internal("no current test".to_string()))
    })??;
    let world_obj = world_obj.restore(&ctx).map_err(se)?;
    let info_obj = info_obj.restore(&ctx).map_err(se)?;

    let (requested, fixture_set, kind) = with_test_registry(&ctx, |r| {
      let hook = r.hooks.get(hook_idx);
      let req = hook.and_then(|h| h.requested.clone()).unwrap_or_default();
      // The chain the hook was registered on, so a `beforeAll` declared
      // on an extended object can ask for that chain's fixtures.
      (
        req,
        hook.map_or(0, |h| h.fixture_set),
        hook.map_or_else(String::new, |h| h.kind.clone()),
      )
    })?;
    validate_requested_names(
      &ctx,
      &world_obj,
      fixture_set,
      &[(format!("{kind} hook"), requested.clone())],
    )?;
    let interrupt = current_interrupt(&ctx)?;
    let result = race_abort(&interrupt, async {
      resolve_custom_fixtures(&ctx, &world_obj, fixture_set, &requested, &world.use_options, &source_label)
        .await
        .map_err(Thrown::from)?;
      invoke_hook_fn(&ctx, hook_idx, &world_obj, &info_obj, &source_label).await
    })
    .await
    .map_err(|thrown| {
      record_thrown_errors(&bridge, &thrown);
      bridge.set_failure_context(thrown.aria_snapshot);
      thrown.error
    });

    fold_pushed_annotations(&ctx);
    let teardown = finish_test(&ctx).await;
    match (result, teardown) {
      (Err(e), _) | (Ok(()), Err(e)) => Err(e),
      (Ok(()), Ok(())) => Ok(()),
    }
  })
  .await?
}
