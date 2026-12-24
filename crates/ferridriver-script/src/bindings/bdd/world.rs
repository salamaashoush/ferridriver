//! `this` of steps and hooks, for as long as a scenario lasts.

use std::sync::Arc;

use ferridriver_test::host::TestWorldData;
use rquickjs::function::Rest;
use rquickjs::{Ctx, Function, Object, Persistent, Value};

use super::attachments::{register_attachment, register_link};
use super::invoke::SKIP_SENTINEL;
use crate::bindings::convert::{serde_to_js, throw_named};
use crate::bindings::registry::{ScriptAttachment, with_registry};
use crate::error::ScriptError;

pub(super) const WORLD_CLASS: &str = r"(class World {
  constructor(options) {
    const { attach, log, link, parameters } = options || {};
    if (attach !== undefined) this.attach = attach;
    if (log !== undefined) this.log = log;
    if (link !== undefined) this.link = link;
    this.parameters = parameters === undefined ? {} : parameters;
  }
})";

/// What the BDD host hands the VM to open a scenario: the runner's
/// fixtures and `testInfo` (the same [`TestWorldData`] the Playwright
/// test host builds), the cucumber world parameters, and which
/// `test.extend` chain — plus which names off it — this scenario's
/// steps and hooks resolve from.
pub struct ScenarioSpec {
  pub world: TestWorldData,
  /// Cucumber `--world-parameters` (top-level config / CLI). Exposed as
  /// `this.parameters` and passed to a `setWorldConstructor` ctor as
  /// `{ parameters }`. `Null` ⇒ `{}`.
  pub parameters: serde_json::Value,
  pub fixture_set: usize,
  /// Union of every matched step's and applicable hook's destructured
  /// first-parameter names. Auto fixtures of the chain are added by the
  /// resolver itself.
  pub requested: Vec<String>,
  /// Label errors from JS bodies are attributed to (the bundle name).
  pub source_label: String,
}

/// Build or restore the cached per-VM World methods (`attach`, `log`, `link`,
/// `skip`) so we allocate them ONCE per VM instead of 4 closures per scenario.
fn world_methods<'js>(
  ctx: &Ctx<'js>,
) -> Result<(Function<'js>, Function<'js>, Function<'js>, Function<'js>), ScriptError> {
  let cached = with_registry(ctx, |reg| {
    match (&reg.cached_attach, &reg.cached_log, &reg.cached_link, &reg.cached_skip) {
      (Some(a), Some(l), Some(k), Some(s)) => Some((a.clone(), l.clone(), k.clone(), s.clone())),
      _ => None,
    }
  })?;
  if let Some((a, l, k, s)) = cached {
    let map_err = |e: rquickjs::Error| ScriptError::internal(e.to_string());
    return Ok((
      a.restore(ctx).map_err(map_err)?,
      l.restore(ctx).map_err(map_err)?,
      k.restore(ctx).map_err(map_err)?,
      s.restore(ctx).map_err(map_err)?,
    ));
  }
  let map_err = |e: rquickjs::Error| ScriptError::internal(e.to_string());
  let attach = Function::new(
    ctx.clone(),
    |ctx: Ctx<'js>, args: Rest<Value<'js>>| -> rquickjs::Result<Value<'js>> {
      register_attachment(&ctx, &args.0, false)
    },
  )
  .map_err(map_err)?;
  let log = Function::new(
    ctx.clone(),
    |ctx: Ctx<'js>, args: Rest<Value<'js>>| -> rquickjs::Result<Value<'js>> {
      register_attachment(&ctx, &args.0, true)
    },
  )
  .map_err(map_err)?;
  let link = Function::new(ctx.clone(), |args: Rest<Value<'_>>| register_link(&args.0)).map_err(map_err)?;
  let skip = Function::new(ctx.clone(), |ctx: Ctx<'_>| -> rquickjs::Result<()> {
    Err(throw_named(&ctx, "Error", SKIP_SENTINEL))
  })
  .map_err(map_err)?;
  let saved = (
    Persistent::save(ctx, attach.clone()),
    Persistent::save(ctx, log.clone()),
    Persistent::save(ctx, link.clone()),
    Persistent::save(ctx, skip.clone()),
  );
  with_registry(ctx, |reg| {
    reg.cached_attach = Some(saved.0);
    reg.cached_log = Some(saved.1);
    reg.cached_link = Some(saved.2);
    reg.cached_skip = Some(saved.3);
  })?;
  Ok((attach, log, link, skip))
}

/// The cucumber World surface every step object carries, whatever else
/// is on it: `parameters`, `attach`, `log`, `link`, `skip`, and — when the
/// suite called `setWorldConstructor` — that instance as the object's
/// PROTOTYPE, so instance methods resolve through it while a step's own
/// `this.foo = …` lands on the per-scenario object and survives to the
/// next step.
fn install_world_surface<'js>(
  ctx: &Ctx<'js>,
  obj: &Object<'js>,
  parameters: &serde_json::Value,
) -> Result<(), ScriptError> {
  let map_err = |e: rquickjs::Error| ScriptError::internal(e.to_string());
  let ctor = with_registry(ctx, |reg| reg.world_ctor.clone())?;
  let params_val: Value<'js> = if parameters.is_null() {
    Object::new(ctx.clone()).map_err(map_err)?.into_value()
  } else {
    serde_to_js(ctx, parameters).map_err(map_err)?
  };

  // Obtain cached World methods BEFORE constructing a custom World so the
  // constructor receives `{ attach, log, link, parameters }` per cucumber-js.
  let (attach, log, link, skip) = world_methods(ctx)?;

  if let Some(ctor) = ctor {
    let ctor = ctor.restore(ctx).map_err(map_err)?;
    let opts = Object::new(ctx.clone()).map_err(map_err)?;
    opts.set("parameters", params_val.clone()).map_err(map_err)?;
    opts.set("attach", attach.clone()).map_err(map_err)?;
    opts.set("log", log.clone()).map_err(map_err)?;
    opts.set("link", link.clone()).map_err(map_err)?;
    let instance = ctor
      .construct::<_, Object<'js>>((opts,))
      .map_err(|e| ScriptError::internal(format!("World constructor: {e}")))?;
    obj.set_prototype(Some(&instance)).map_err(map_err)?;
  }

  obj.set("parameters", params_val).map_err(map_err)?;
  obj.set("attach", attach).map_err(map_err)?;
  obj.set("log", log).map_err(map_err)?;
  obj.set("link", link).map_err(map_err)?;
  obj.set("skip", skip).map_err(map_err)?;
  Ok(())
}

/// Install `playwright-bdd`'s built-in `$`-prefixed fixtures (`$tags`,
/// `$testInfo`, `$uri`, `$test`, `$step`, `$workerInfo`) onto the scenario's
/// fixture bag before custom fixtures resolve, so both steps and custom
/// fixtures can destructure them.
fn install_bdd_builtin_fixtures<'js>(
  ctx: &Ctx<'js>,
  obj: &Object<'js>,
  world: &TestWorldData,
) -> Result<(), ScriptError> {
  let map_err = |e: rquickjs::Error| ScriptError::internal(e.to_string());
  obj.set("$tags", world.info.tags.as_slice()).map_err(map_err)?;
  let test_info_val: Value<'js> = obj.get("testInfo").map_err(map_err)?;
  obj.set("$testInfo", test_info_val.clone()).map_err(map_err)?;
  obj.set("$uri", world.info.file.as_str()).map_err(map_err)?;

  let fd = crate::bindings::runtime::ensure_ferridriver(ctx).map_err(map_err)?;
  let base_test: Value<'js> = fd.get("test").map_err(map_err)?;
  obj.set("$test", base_test).map_err(map_err)?;

  let step_obj = Object::new(ctx.clone()).map_err(map_err)?;
  step_obj.set("title", "").map_err(map_err)?;
  obj.set("$step", step_obj).map_err(map_err)?;

  let worker_info = Object::new(ctx.clone()).map_err(map_err)?;
  worker_info
    .set("workerIndex", world.info.worker_index)
    .map_err(map_err)?;
  worker_info
    .set("parallelIndex", world.info.parallel_index)
    .map_err(map_err)?;
  if let Some(ti_obj) = test_info_val.as_object() {
    if let Ok(project) = ti_obj.get::<_, Value<'js>>("project") {
      worker_info.set("project", project).map_err(map_err)?;
    }
    if let Ok(config) = ti_obj.get::<_, Value<'js>>("config") {
      worker_info.set("config", config).map_err(map_err)?;
    }
  }
  obj.set("$workerInfo", worker_info).map_err(map_err)?;
  Ok(())
}

/// Update `$step.title` in-place on the scenario world object.
pub(super) fn update_current_step(world_obj: &Object<'_>, title: &str) {
  if let Ok(step_obj) = world_obj.get::<_, Object<'_>>("$step") {
    let _ = step_obj.set("title", title);
  }
}

/// Open a scenario: build the fixtures object the Playwright test host
/// builds (`page`/`context`/`request`/`browser`/`testInfo`/the config
/// scalars), give it the cucumber World surface and `playwright-bdd` `$`-fixtures,
/// then resolve the scenario's custom fixtures onto it through the same `use()`
/// handshake, worker-scoped cache and LIFO teardown a `test()` gets.
///
/// That one object is both `this` and the first argument of every step
/// and hook in the scenario, so `({ signingRequest, page }, table) => …`
/// destructures and `function (world) { world.page }` still reads.
///
/// # Errors
///
/// When the VM has shut down, a registry is missing, building the World
/// surface fails, or resolving a custom fixture fails.
pub async fn begin_scenario(
  vm: &ferrijs::VmHandle,
  spec: ScenarioSpec,
  bridge: Arc<dyn ferridriver_test::host::TestHostBridge>,
) -> Result<(), ScriptError> {
  let route_vm = vm.clone();
  crate::vm_with!(vm => |ctx| {
    with_registry(&ctx, |reg| {
      reg.current_world = None;
      reg.attachments.clear();
    })?;
    crate::bindings::test::set_current_test(&ctx, &route_vm, &spec.world, bridge)?;
    let obj = crate::bindings::test::current_world_object(&ctx)?;
    install_world_surface(&ctx, &obj, &spec.parameters)?;
    install_bdd_builtin_fixtures(&ctx, &obj, &spec.world)?;
    crate::bindings::test::resolve_custom_fixtures(
      &ctx,
      &obj,
      spec.fixture_set,
      &spec.requested,
      &spec.world.use_options,
      &spec.source_label,
    )
    .await?;
    // The scenario object and the current test's fixtures object are
    // ONE object: `invoke_step` reaches it through the cucumber
    // registry, `test.info()` and `expect.soft` through the test
    // registry, and neither can drift from the other.
    let saved = Persistent::save(&ctx, obj);
    with_registry(&ctx, |reg| reg.current_world = Some(saved))
  })
  .await?
}

/// Close a scenario: resume its test-scoped fixture factories in LIFO
/// order (the teardown half of every `use()`), drop the per-scenario
/// object, and return the scenario's drained attachments in the same VM
/// round-trip.
///
/// # Errors
///
/// When the VM has shut down, a registry is missing, or a fixture's
/// teardown fails.
pub async fn end_scenario(vm: &ferrijs::VmHandle) -> Result<Vec<ScriptAttachment>, ScriptError> {
  crate::vm_with!(vm => |ctx| {
    let teardown = crate::bindings::test::teardown_test_fixtures(&ctx).await;
    crate::bindings::test::clear_current_test(&ctx)?;
    let attachments = with_registry(&ctx, |reg| {
      reg.current_world = None;
      std::mem::take(&mut reg.attachments)
    })?;
    teardown?;
    Ok(attachments)
  })
  .await?
}

/// Optional worker-level context exposed to `BeforeAll`/`AfterAll`/
/// `BeforeWorker`/`AfterWorker` hooks (`browser`, `browserName`, `$workerInfo`).
#[derive(Default)]
pub struct WorkerHookWorld {
  pub browser: Option<Arc<ferridriver::Browser>>,
  pub browser_name: String,
  pub worker_index: u32,
  pub project_name: Option<String>,
}

/// Install the world-shaped object `BeforeAll` / `AfterAll` / `BeforeWorker` /
/// `AfterWorker` run against, including `{ browser?, browserName, $workerInfo }`
/// when available alongside the World surface.
///
/// # Errors
///
/// When the VM has shut down, the registry is missing, or building the
/// World surface fails.
pub async fn set_worker_hook_world(
  vm: &ferrijs::VmHandle,
  parameters: &serde_json::Value,
  worker: WorkerHookWorld,
) -> Result<(), ScriptError> {
  let parameters = parameters.clone();
  crate::vm_with!(vm => |ctx| {
    let map_err = |e: rquickjs::Error| ScriptError::internal(e.to_string());
    let obj = Object::new(ctx.clone()).map_err(map_err)?;
    install_world_surface(&ctx, &obj, &parameters)?;
    if let Some(browser) = worker.browser {
      crate::bindings::install_browser_on(&ctx, &obj, browser).map_err(map_err)?;
    }
    if !worker.browser_name.is_empty() {
      obj.set("browserName", worker.browser_name.as_str()).map_err(map_err)?;
    }
    let worker_info = Object::new(ctx.clone()).map_err(map_err)?;
    worker_info.set("workerIndex", worker.worker_index).map_err(map_err)?;
    worker_info.set("parallelIndex", worker.worker_index).map_err(map_err)?;
    let project = Object::new(ctx.clone()).map_err(map_err)?;
    project
      .set("name", worker.project_name.as_deref().unwrap_or(""))
      .map_err(map_err)?;
    worker_info.set("project", project).map_err(map_err)?;
    worker_info
      .set("config", Object::new(ctx.clone()).map_err(map_err)?)
      .map_err(map_err)?;
    obj.set("$workerInfo", worker_info).map_err(map_err)?;
    let saved = Persistent::save(&ctx, obj);
    with_registry(&ctx, |reg| reg.current_world = Some(saved))
  })
  .await?
}

/// Install the world-shaped object `BeforeAll` / `AfterAll` run against.
/// Convenience wrapper over [`set_worker_hook_world`] with default worker info.
///
/// # Errors
///
/// When the VM has shut down, the registry is missing, or building the
/// World surface fails.
pub async fn set_hook_world(vm: &ferrijs::VmHandle, parameters: &serde_json::Value) -> Result<(), ScriptError> {
  set_worker_hook_world(vm, parameters, WorkerHookWorld::default()).await
}
