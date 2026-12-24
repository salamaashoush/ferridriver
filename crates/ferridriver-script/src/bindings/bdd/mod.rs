//! Cucumber step-definition surface for the shared `QuickJS` engine.
//!
//! The same VM that runs `ferridriver run` scripts and MCP `run_script`
//! also loads cucumber-js-shaped `.js` step files. `Given`/`When`/
//! `Then`/`Before`/`After`/`defineParameterType`/... are native Rust
//! functions (no JS glue); registrations land in a Rust `ExtensionRegistry`
//! held as context userdata (the `QuickJS` context is single-threaded, so
//! a `RefCell` is the right interior mutability — no `Arc`/`Mutex`).
//! Step bodies are kept as `Persistent` functions and called back by
//! the Rust `ferridriver-bdd` core. Every body receives the scenario's
//! object as its FIRST positional argument — arrow, classic
//! `function`, async, all the same shape — followed by the
//! cucumber-extracted parameters, an optional `DataTableJs`, and an
//! optional doc-string. That object is also bound as `this`, so
//! `function (world) { this === world }` holds for callers who prefer
//! that style.
//!
//! It is one object per scenario and it is the test's fixture bag:
//! `set_current_test` builds it (browser bindings, config scalars,
//! `testInfo`), this module adds the cucumber World surface and the
//! `setWorldConstructor` instance as its prototype, and
//! `resolve_custom_fixtures` sets up whatever the scenario's steps and
//! hooks destructured — the same graph, `use()` handshake and LIFO
//! teardown a `test()` body gets.
//!
//! No business logic here: matching, outline expansion, tag filtering
//! and hook ordering all stay in the `ferridriver-bdd` core.

mod attachments;
mod collect;
mod data_table;
mod invoke;
mod playwright_bdd;
mod registrars;
mod world;

use rquickjs::class::Class;
use rquickjs::function::{Constructor, Opt, Rest};
use rquickjs::{Ctx, Function, Object, Persistent, Value};

use crate::bindings::registry::{throw_script_error, with_registry};
use crate::error::ScriptError;

pub use attachments::drain_attachments;
use collect::make_define_parameter_type_fn;
pub use collect::{CollectedHook, CollectedParamType, CollectedRegistry, CollectedStep, collect_registry};
pub use data_table::DataTableJs;
pub use invoke::{HookArg, JsArg, PickleStepArg, StepOutcome, invoke_hook, invoke_step};
use playwright_bdd::{
  make_bind_steps_fn, make_create_bdd_fn, make_cucumber_reporter_fn, make_define_bdd_config_fn,
  make_define_bdd_project_fn,
};
pub use registrars::StepKind;
pub(crate) use registrars::{CUCUMBER_HOOKS, STEP_REGISTRARS};
use registrars::{register_hook, register_step};
use world::WORLD_CLASS;
pub use world::{ScenarioSpec, WorkerHookWorld, begin_scenario, end_scenario, set_hook_world, set_worker_hook_world};

/// Seed the VM's default step/hook timeout from `--step-timeout` / `[test].timeout`
/// unless the suite explicitly called `setDefaultTimeout(...)`.
///
/// # Errors
///
/// When the VM has shut down or the BDD registry is not installed in it.
pub async fn set_default_timeout_if_unset(vm: &ferrijs::VmHandle, ms: u64) -> Result<(), ScriptError> {
  crate::vm_with!(vm => |ctx| {
    with_registry(&ctx, |reg| {
      if !reg.default_timeout_explicit {
        reg.default_timeout_ms = ms;
      }
    })
  })
  .await?
}

/// Install the native cucumber + MCP-tool surface and the shared
/// extension registry as context userdata. Idempotent; called once at
/// `Session::create`.
///
/// # Errors
///
/// When the extension registry cannot be installed, or creating a
/// function or setting a global fails.
pub fn install_bdd<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<()> {
  // Shared extension registry + native `defineTool`/`tool` contribution
  // point. `None` back means it was already installed — the cucumber
  // surface below is idempotent to re-set, but keep the early return so
  // repeat calls stay cheap.
  let Some(tool) = crate::bindings::registry::install(ctx, 5000)? else {
    return Ok(());
  };

  let g = ctx.globals();
  let bdd = Object::new(ctx.clone())?;
  Class::<DataTableJs>::define(&g)?;

  for (name, kind) in STEP_REGISTRARS.iter().copied() {
    let f = Function::new(ctx.clone(), move |args: Rest<Value<'_>>| register_step(kind, &args.0))?;
    g.set(name, f.clone())?;
    bdd.set(name, f)?;
  }

  // `bindSteps(test)` — the native primitive behind playwright-bdd's
  // `createBdd(test)`: the returned registrars record which fixture
  // chain a step resolves its first parameter from, so
  // `Given('...', async ({ myFixture }) => …)` works for a suite that
  // built that fixture with `test.extend` / `mergeTests`.
  let bind_steps = make_bind_steps_fn(ctx)?;
  bind_steps.set_name("bindSteps")?;
  g.set("bindSteps", bind_steps.clone())?;
  bdd.set("bindSteps", bind_steps)?;

  // `playwright-bdd` drop-in surface on `ferridriver.bdd` (re-exported by
  // the native `playwright-bdd` module).
  let create_bdd = make_create_bdd_fn(ctx)?;
  create_bdd.set_name("createBdd")?;
  bdd.set("createBdd", create_bdd)?;
  let define_bdd_config = make_define_bdd_config_fn(ctx)?;
  define_bdd_config.set_name("defineBddConfig")?;
  bdd.set("defineBddConfig", define_bdd_config)?;
  let define_bdd_project = make_define_bdd_project_fn(ctx)?;
  define_bdd_project.set_name("defineBddProject")?;
  bdd.set("defineBddProject", define_bdd_project)?;
  let cucumber_reporter = make_cucumber_reporter_fn(ctx)?;
  cucumber_reporter.set_name("cucumberReporter")?;
  bdd.set("cucumberReporter", cucumber_reporter)?;

  for hook in CUCUMBER_HOOKS.iter().copied() {
    let f = Function::new(ctx.clone(), move |args: Rest<Value<'_>>| register_hook(hook, &args.0))?;
    g.set(hook, f.clone())?;
    bdd.set(hook, f)?;
  }

  let define_parameter_type = make_define_parameter_type_fn(ctx)?;
  g.set("defineParameterType", define_parameter_type.clone())?;
  bdd.set("defineParameterType", define_parameter_type)?;

  let set_default_timeout = Function::new(ctx.clone(), |ctx: Ctx<'_>, ms: f64| -> rquickjs::Result<()> {
    with_registry(&ctx, |reg| {
      reg.default_timeout_ms = crate::bindings::convert::f64_to_u64(ms);
      reg.default_timeout_explicit = true;
    })
    .map_err(|e| throw_script_error(&ctx, &e))
  })?;
  g.set("setDefaultTimeout", set_default_timeout.clone())?;
  bdd.set("setDefaultTimeout", set_default_timeout)?;

  let set_definition_function_wrapper = Function::new(ctx.clone(), |w: Function<'_>| -> rquickjs::Result<()> {
    let ctx = w.ctx().clone();
    let saved = Persistent::save(&ctx, w);
    with_registry(&ctx, |reg| reg.def_fn_wrapper = Some(saved)).map_err(|e| throw_script_error(&ctx, &e))
  })?;
  g.set("setDefinitionFunctionWrapper", set_definition_function_wrapper.clone())?;
  bdd.set("setDefinitionFunctionWrapper", set_definition_function_wrapper)?;

  let set_world_constructor = Function::new(ctx.clone(), |c: Constructor<'_>| -> rquickjs::Result<()> {
    let ctx = c.ctx().clone();
    let saved = Persistent::save(&ctx, c);
    with_registry(&ctx, |reg| reg.world_ctor = Some(saved)).map_err(|e| throw_script_error(&ctx, &e))
  })?;
  g.set("setWorldConstructor", set_world_constructor.clone())?;
  bdd.set("setWorldConstructor", set_world_constructor)?;
  // `setParallelCanAssign` is accepted (so cucumber-js suites that call
  // it don't break) but intentionally inert: it governs cucumber-js's
  // own pickle-level parallel scheduler, whereas ferridriver
  // parallelises at the `ferridriver-test` worker level (one VM per
  // worker) with no equivalent per-pickle assignment hook. A real
  // implementation would be a cross-worker scheduler rework with no
  // proportionate value — documented-inert, not a stub claiming to work.
  let set_parallel_can_assign = Function::new(ctx.clone(), |_: Opt<Value<'_>>| {})?;
  g.set("setParallelCanAssign", set_parallel_can_assign.clone())?;
  bdd.set("setParallelCanAssign", set_parallel_can_assign)?;

  // cucumber-js's base World and its Status enum, so a suite's
  // `class CustomWorld extends World` and `Status.FAILED` comparisons
  // load unmodified. A class rather than a native constructor because
  // it is extended from JS.
  let world: Value<'_> = ctx.eval(WORLD_CLASS)?;
  bdd.set("World", world)?;
  let status = Object::new(ctx.clone())?;
  for name in [
    "UNKNOWN",
    "PASSED",
    "SKIPPED",
    "PENDING",
    "UNDEFINED",
    "AMBIGUOUS",
    "FAILED",
  ] {
    status.set(name, name)?;
  }
  bdd.set("Status", status)?;
  let data_table: Value<'_> = g.get("DataTable")?;
  bdd.set("DataTable", data_table)?;

  let fd = crate::bindings::runtime::ensure_ferridriver(ctx)?;
  fd.set("bdd", bdd)?;
  fd.set("tool", tool)?;
  // `defineDefaults` is installed on the globals by the registry; the
  // `ferridriver` object mirrors it so `import { defineDefaults } from
  // 'ferridriver'` resolves like every other contribution point.
  let define_defaults: Value<'js> = ctx.globals().get("defineDefaults")?;
  fd.set("defineDefaults", define_defaults)?;

  Ok(())
}

#[cfg(test)]
mod tests;
