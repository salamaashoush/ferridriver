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

use std::sync::Arc;

use rquickjs::class::{Class, Trace};
use rquickjs::function::{Args, Constructor, Opt, Rest};
use rquickjs::{ArrayBuffer, CatchResultExt, Ctx, Function, JsLifetime, Object, Persistent, TypedArray, Value};

use crate::bindings::convert::throw_named;
use crate::bindings::convert::{serde_from_js, serde_to_js};
use crate::bindings::registry::{
  HookReg, ParamTypeReg, ScriptAttachment, StepReg, as_function, throw_script_error, with_registry,
};
use crate::engine::caught_to_script_error;
use crate::error::ScriptError;
use ferridriver_test::host::TestWorldData;

/// Thrown by `this.skip()`; recognised in [`invoke_step`] and mapped to
/// `StepOutcome::Skipped` (cucumber aborts the step on throw).
const SKIP_SENTINEL: &str = "__ferri_skip__";

/// Cucumber step keyword. `Step` is keyword-agnostic (`defineStep`,
/// `And`, `But`); matching in the core is keyword-agnostic anyway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
  Given,
  When,
  Then,
  Step,
}

/// The step registrars installed as GLOBALS, and the kind each records.
///
/// A const rather than an inline array because `CONTRIBUTION_POINTS`
/// has to name every one of them and a test checks that it does — an
/// entry added here that nobody documented is caught rather than
/// shipped.
pub(crate) const STEP_REGISTRARS: &[(&str, StepKind)] = &[
  ("Given", StepKind::Given),
  ("When", StepKind::When),
  ("Then", StepKind::Then),
  ("defineStep", StepKind::Step),
  ("And", StepKind::Step),
  ("But", StepKind::Step),
];

/// The cucumber hooks installed as globals, in registration order.
pub(crate) const CUCUMBER_HOOKS: &[&str] = &["Before", "After", "BeforeAll", "AfterAll", "BeforeStep", "AfterStep"];

impl StepKind {
  #[must_use]
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Given => "Given",
      Self::When => "When",
      Self::Then => "Then",
      Self::Step => "Step",
    }
  }
}

/// The argument cucumber-js passes to `Before`/`After` hooks. Built by
/// the BDD layer and lowered to a JS object `{ pickle: { name, tags },
/// result: { status, message? } }` in [`invoke_hook`] — enough for the
/// screenshot-on-failure idiom (`After(s => { if (s.result.status ===
/// 'FAILED') this.attach(...) })`).
#[derive(Debug, Clone, Default)]
pub struct HookArg {
  pub name: String,
  /// The feature file the scenario came from, as cucumber-js's `pickle.uri`.
  pub uri: String,
  pub tags: Vec<String>,
  /// Cucumber status: `PENDING` for `Before` (not yet run), `PASSED` /
  /// `FAILED` for `After`.
  pub status: String,
  pub message: Option<String>,
}

/// Read an optional `{ timeout }` (milliseconds) off an options object
/// arg, mirroring cucumber-js `Given(pat, { timeout }, fn)` /
/// `Before({ timeout }, fn)`.
fn timeout_from_opts(args: &[Value<'_>]) -> Option<u64> {
  args.iter().find_map(|v| {
    let o = v.as_object()?;
    if v.as_function().is_some() {
      return None;
    }
    o.get::<_, f64>("timeout")
      .ok()
      .map(crate::bindings::convert::f64_to_u64)
  })
}

/// A cucumber data table, passed to steps as the trailing argument.
#[derive(Trace, JsLifetime)]
#[rquickjs::class(rename = "DataTable")]
pub struct DataTableJs {
  #[qjs(skip_trace)]
  rows: Vec<Vec<String>>,
}

#[rquickjs::methods]
impl DataTableJs {
  /// `new DataTable(rows)`, as cucumber-js builds one from a raw table.
  #[qjs(constructor)]
  #[must_use]
  pub fn new(rows: Vec<Vec<String>>) -> Self {
    Self { rows }
  }

  /// Every row including the header.
  #[qjs(rename = "raw")]
  #[must_use]
  pub fn raw(&self) -> Vec<Vec<String>> {
    self.rows.clone()
  }

  /// All rows except the header.
  #[qjs(rename = "rows")]
  #[must_use]
  pub fn data_rows(&self) -> Vec<Vec<String>> {
    self.rows.iter().skip(1).cloned().collect()
  }

  /// One object per data row keyed by the header row.
  ///
  /// # Errors
  ///
  /// When the table cannot be converted to a JS value.
  #[qjs(rename = "hashes")]
  pub fn hashes<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
  ) -> rquickjs::Result<Value<'js>> {
    let header = self.rows.first().cloned().unwrap_or_default();
    let out: Vec<serde_json::Map<String, serde_json::Value>> = self
      .rows
      .iter()
      .skip(1)
      .map(|row| {
        header
          .iter()
          .zip(row.iter())
          .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
          .collect()
      })
      .collect();
    serde_to_js(&ctx, &out)
  }

  /// First column as keys, second as values.
  ///
  /// # Errors
  ///
  /// When the table cannot be converted to a JS value.
  #[qjs(rename = "rowsHash")]
  pub fn rows_hash<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
  ) -> rquickjs::Result<Value<'js>> {
    let map: serde_json::Map<String, serde_json::Value> = self
      .rows
      .iter()
      .filter(|r| r.len() >= 2)
      .map(|r| (r[0].clone(), serde_json::Value::String(r[1].clone())))
      .collect();
    serde_to_js(&ctx, &map)
  }

  /// Rows and columns swapped.
  ///
  /// # Errors
  ///
  /// When the `DataTable` instance cannot be created.
  #[qjs(rename = "transpose")]
  pub fn transpose<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Class<'js, DataTableJs>> {
    let cols = self.rows.iter().map(Vec::len).max().unwrap_or(0);
    let rows = (0..cols)
      .map(|c| {
        self
          .rows
          .iter()
          .map(|r| r.get(c).cloned().unwrap_or_default())
          .collect()
      })
      .collect();
    Class::instance(ctx, DataTableJs { rows })
  }
}

fn pattern_of(a: &Value<'_>) -> Result<(String, bool), ScriptError> {
  if let Some(s) = a.as_string() {
    return Ok((s.to_string().map_err(|e| ScriptError::internal(e.to_string()))?, false));
  }
  if let Some(o) = a.as_object()
    && let Ok(src) = o.get::<_, String>("source")
  {
    return Ok((src, true));
  }
  Err(ScriptError::internal(
    "step pattern must be a string or RegExp".to_string(),
  ))
}

fn ctx_of<'js>(args: &[Value<'js>]) -> Result<Ctx<'js>, rquickjs::Error> {
  args
    .first()
    .map(|v| v.ctx().clone())
    .ok_or(rquickjs::Error::MissingArgs { expected: 1, given: 0 })
}

fn register_step(kind: StepKind, args: &[Value<'_>]) -> rquickjs::Result<()> {
  register_step_in(kind, args, None)
}

fn register_step_in(kind: StepKind, args: &[Value<'_>], fixture_set: Option<usize>) -> rquickjs::Result<()> {
  let ctx = ctx_of(args)?;
  let pattern = args
    .first()
    .ok_or_else(|| throw_script_error(&ctx, &ScriptError::internal("step pattern missing".to_string())))?;
  let (pat, is_regex) = pattern_of(pattern).map_err(|e| throw_script_error(&ctx, &e))?;
  // `Given(pattern, fn)` or `Given(pattern, options, fn)`: the body is
  // the last function argument.
  let func = args.iter().skip(1).rev().find_map(as_function).ok_or_else(|| {
    throw_script_error(
      &ctx,
      &ScriptError::internal(format!("step `{pat}` has no function body")),
    )
  })?;
  let timeout_ms = timeout_from_opts(&args[1..]);
  let requested = requested_fixtures(&ctx, &func);
  note_unnamed_fixtures(fixture_set, requested.as_ref(), "step", &pat);
  let arity = declared_arity(&func);
  let saved = Persistent::save(&ctx, func);
  with_registry(&ctx, |reg| {
    reg.steps.push(StepReg {
      kind,
      pattern: pat,
      is_regex,
      func: saved,
      timeout_ms,
      fixture_set,
      requested,
      arity,
    });
  })
  .map_err(|e| throw_script_error(&ctx, &e))
}

/// A body bound to a fixture chain takes its fixtures from the object
/// pattern of its first parameter. A plain identifier there — the
/// classic cucumber `function (world)` style — names nothing, so the
/// chain's fixtures are not set up for it; it still receives the same
/// object, with the scenario's browser bindings, the World surface and
/// every `auto` fixture on it.
///
/// That is supported, not a mistake, so it is a named diagnostic rather
/// than a warning: `RUST_LOG=ferridriver::script=debug` (or `--verbose`)
/// answers "why is my fixture undefined in this step" in one line.
fn note_unnamed_fixtures(fixture_set: Option<usize>, requested: Option<&Vec<String>>, kind: &str, what: &str) {
  if fixture_set.is_none() || requested.is_some() {
    return;
  }
  tracing::debug!(
    target: "ferridriver::script",
    %kind,
    definition = %what,
    "bdd.fixtures.not_destructured: `{what}` takes a plain identifier as its first parameter, so no fixture of \
     the chain it was bound to is set up for it. Write ({{ myFixture }}, …) to name what it needs — page, \
     context, request, browser and the World surface are on that same object either way"
  );
}

fn declared_arity(func: &Function<'_>) -> usize {
  func.get::<_, usize>("length").unwrap_or(0)
}

/// The fixtures a step or hook body names. A parameterless ARROW names
/// none and cannot reach the World. A parameterless classic `function`
/// can, through `this` (`function () { this.page.goto(...) }`, the shape
/// every cucumber-js suite is written in), so what it uses is unknowable
/// rather than nothing.
fn requested_fixtures<'js>(ctx: &Ctx<'js>, func: &Function<'js>) -> Option<Vec<String>> {
  let requested = crate::bindings::test::destructured_keys(ctx, func)?;
  if requested.is_empty() && is_classic_function(func) {
    return None;
  }
  Some(requested)
}

fn is_classic_function(func: &Function<'_>) -> bool {
  let source: Option<String> = func
    .as_object()
    .and_then(|o| o.get::<_, Function<'_>>("toString").ok())
    .and_then(|f| f.call((rquickjs::function::This(func.clone()),)).ok());
  source.is_some_and(|src| {
    let src = src.trim_start();
    let src = src.strip_prefix("async").map_or(src, str::trim_start);
    src.starts_with("function")
  })
}

fn register_hook(kind: &str, args: &[Value<'_>]) -> rquickjs::Result<()> {
  register_hook_in(kind, args, None)
}

fn register_hook_in(kind: &str, args: &[Value<'_>], fixture_set: Option<usize>) -> rquickjs::Result<()> {
  let ctx = ctx_of(args)?;
  let first = args
    .first()
    .ok_or_else(|| throw_script_error(&ctx, &ScriptError::internal(format!("{kind} hook missing"))))?;
  let (tags, func) = if let Some(f) = as_function(first) {
    (None, f)
  } else {
    let tags = if let Some(s) = first.as_string() {
      Some(
        s.to_string()
          .map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?,
      )
    } else if let Some(o) = first.as_object() {
      o.get::<_, String>("tags").ok()
    } else {
      None
    };
    let f = args.iter().skip(1).find_map(as_function).ok_or_else(|| {
      throw_script_error(
        &ctx,
        &ScriptError::internal(format!("{kind} hook has no function body")),
      )
    })?;
    (tags, f)
  };
  let timeout_ms = timeout_from_opts(args);
  // `BeforeAll` / `AfterAll` run without a scenario, so they get the
  // world-shaped object rather than a fixture bag — naming fixtures
  // there resolves nothing, and warning about it would be noise.
  let requested = requested_fixtures(&ctx, &func);
  if !matches!(kind, "BeforeAll" | "AfterAll") {
    note_unnamed_fixtures(fixture_set, requested.as_ref(), "hook", kind);
  }
  let arity = declared_arity(&func);
  let saved = Persistent::save(&ctx, func);
  with_registry(&ctx, |reg| {
    reg.hooks.push(HookReg {
      kind: kind.to_string(),
      tags,
      func: saved,
      timeout_ms,
      fixture_set,
      requested,
      arity,
    });
  })
  .map_err(|e| throw_script_error(&ctx, &e))
}

fn value_bytes(v: &Value<'_>) -> Option<Vec<u8>> {
  if let Ok(ta) = TypedArray::<u8>::from_value(v.clone())
    && let Some(b) = crate::bindings::convert::typed_array_bytes(&ta)
  {
    return Some(b);
  }
  if let Some(obj) = v.as_object()
    && let Some(buf) = ArrayBuffer::from_object(obj.clone())
    && let Some(b) = crate::bindings::convert::array_buffer_bytes(&buf, 0, usize::MAX)
  {
    return Some(b);
  }
  None
}

/// `this.attach(data, mediaType?)` / `this.log(...)` adapter. Mirrors
/// cucumber-js: a string attaches as `text/plain` (override via
/// `mediaType`), a `Uint8Array`/`ArrayBuffer` as
/// `application/octet-stream`, anything else JSON-encoded as
/// `application/json`. `log` joins its args as
/// `text/x.cucumber.log+plain`. Same `Rest`-derived single-`'js`
/// pattern as `register_step`.
fn register_attachment(args: &[Value<'_>], is_log: bool) -> rquickjs::Result<()> {
  let ctx = ctx_of(args)?;
  let media_arg = args.get(1).and_then(Value::as_string).and_then(|s| s.to_string().ok());

  let (bytes, media): (Vec<u8>, String) = if is_log {
    let text = args
      .iter()
      .map(|v| {
        v.as_string()
          .and_then(|s| s.to_string().ok())
          .unwrap_or_else(|| serde_from_js::<serde_json::Value>(&ctx, v.clone()).map_or_default(|j| j.to_string()))
      })
      .collect::<Vec<_>>()
      .join(" ");
    (text.into_bytes(), "text/x.cucumber.log+plain".to_string())
  } else {
    let data = args
      .first()
      .cloned()
      .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    if let Some(s) = data.as_string() {
      let s = s
        .to_string()
        .map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?;
      (s.into_bytes(), media_arg.unwrap_or_else(|| "text/plain".to_string()))
    } else if let Some(b) = value_bytes(&data) {
      (b, media_arg.unwrap_or_else(|| "application/octet-stream".to_string()))
    } else {
      let j: serde_json::Value =
        serde_from_js(&ctx, data).map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?;
      (
        serde_json::to_vec(&j).unwrap_or_default(),
        media_arg.unwrap_or_else(|| "application/json".to_string()),
      )
    }
  };

  with_registry(&ctx, |reg| {
    reg.attachments.push(ScriptAttachment {
      media_type: media,
      bytes,
    });
  })
  .map_err(|e| throw_script_error(&ctx, &e))
}

/// Drain the scenario's queued attachments (and clear the queue). The
/// BDD layer calls this after each scenario and forwards them into the
/// test result so the reporters surface them.
///
/// # Errors
///
/// When the VM has shut down or the BDD registry is not installed in it.
pub async fn drain_attachments(vm: &ferrijs::VmHandle) -> Result<Vec<ScriptAttachment>, ScriptError> {
  crate::vm_with!(vm => |ctx| {
    with_registry(&ctx, |reg| std::mem::take(&mut reg.attachments))
  })
  .await?
}

const WORLD_CLASS: &str = r"(class World {
  constructor(options) {
    const { attach, log, parameters } = options || {};
    if (attach !== undefined) this.attach = attach;
    if (log !== undefined) this.log = log;
    this.parameters = parameters === undefined ? {} : parameters;
  }
})";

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

/// `bindSteps(test)`.
fn make_bind_steps_fn<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Function<'js>> {
  Function::new(
    ctx.clone(),
    |ctx: Ctx<'js>, test: Value<'js>| -> rquickjs::Result<Object<'js>> {
      let Some(set) = crate::bindings::test::fixture_set_of(&ctx, &test) else {
        return Err(throw_script_error(&ctx, &ScriptError::internal(
          "bindSteps() accepts a \"test\" function as its parameter.\nDid you mean to pass the object `test.extend()`            returned?"
            .to_string(),
        )));
      };
      let bound = Object::new(ctx.clone())?;
      for (name, kind) in [
        ("Given", StepKind::Given),
        ("When", StepKind::When),
        ("Then", StepKind::Then),
        ("Step", StepKind::Step),
        ("defineStep", StepKind::Step),
        ("And", StepKind::Step),
        ("But", StepKind::Step),
      ] {
        // Captures the set index and the keyword — plain data, never a
        // JS value.
        let f = Function::new(ctx.clone(), move |args: Rest<Value<'_>>| {
          register_step_in(kind, &args.0, Some(set))
        })?;
        bound.set(name, f)?;
      }
      for hook in CUCUMBER_HOOKS.iter().copied() {
        let f = Function::new(ctx.clone(), move |args: Rest<Value<'_>>| {
          register_hook_in(hook, &args.0, Some(set))
        })?;
        bound.set(hook, f)?;
      }
      Ok(bound)
    },
  )
}

/// `defineParameterType({ name, regexp, transformer? })`.
fn make_define_parameter_type_fn<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Function<'js>> {
  Function::new(ctx.clone(), |def: Object<'_>| -> rquickjs::Result<()> {
    let ctx = def.ctx().clone();
    let name: String = def
      .get("name")
      .map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?;
    let rx_val: Value<'_> = def
      .get("regexp")
      .map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?;
    let regexp = if let Some(s) = rx_val.as_string() {
      s.to_string()
        .map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?
    } else if let Some(o) = rx_val.as_object() {
      o.get::<_, String>("source")
        .map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?
    } else {
      return Err(throw_script_error(
        &ctx,
        &ScriptError::internal("parameter type regexp must be string or RegExp".to_string()),
      ));
    };
    let transformer = def
      .get::<_, Value<'_>>("transformer")
      .ok()
      .and_then(|v| v.as_function().cloned())
      .map(|f| Persistent::save(&ctx, f));
    with_registry(&ctx, |reg| {
      reg.param_types.push(ParamTypeReg {
        name,
        regexp,
        transformer,
      });
    })
    .map_err(|e| throw_script_error(&ctx, &e))
  })
}

/// Step metadata read back by the `ferridriver-bdd` core to build its
/// Cucumber-Expression registry. Straight off the Rust registry — no JS
/// round-trip.
#[derive(Debug, Clone)]
pub struct CollectedStep {
  pub kind: String,
  pub pattern: String,
  pub is_regex: bool,
  /// The fixture set a `bindSteps(test)` registration belongs to; the
  /// BDD host resolves this step's first parameter from it.
  pub fixture_set: Option<usize>,
  /// Fixture names the body destructured from its first parameter.
  pub requested: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct CollectedHook {
  pub hook_type: String,
  pub tags: Option<String>,
  pub fixture_set: Option<usize>,
  pub requested: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct CollectedParamType {
  pub name: String,
  pub regexp: String,
}

#[derive(Debug, Clone)]
pub struct CollectedRegistry {
  pub default_timeout_ms: u64,
  pub steps: Vec<CollectedStep>,
  pub hooks: Vec<CollectedHook>,
  pub param_types: Vec<CollectedParamType>,
  /// The `test.extend` chains this VM registered, indexed by fixture
  /// set — the table
  /// [`dominant_fixture_set`](ferridriver_test::fixture_graph::dominant_fixture_set)
  /// picks a scenario's chain from. Fixed once the step bundle has
  /// evaluated, so the host snapshots it here instead of asking the VM
  /// per scenario.
  pub fixture_sets: Vec<Vec<usize>>,
  /// Every fixture registration behind those chains, in registration
  /// order — what [`CollectedRegistry::fixture_slots`] indexes into.
  pub fixtures: Vec<crate::bindings::test::CollectedFixture>,
}

impl CollectedRegistry {
  /// The `test.extend` chain behind a fixture set, in extend order.
  #[must_use]
  pub fn fixture_slots(&self, fixture_set: usize) -> Vec<ferridriver_test::fixture_graph::FixtureSlot> {
    self
      .fixture_sets
      .get(fixture_set)
      .map_or_default(Vec::as_slice)
      .iter()
      .map(|&i| {
        let f = &self.fixtures[i];
        ferridriver_test::fixture_graph::FixtureSlot {
          reg: i,
          name: f.name.clone(),
          deps: f.deps.clone(),
          auto: f.auto,
          scope: f.scope,
          option: f.option,
        }
      })
      .collect()
  }
}

/// Snapshot the registry after the step `.js` files evaluated.
///
/// # Errors
///
/// When the VM has shut down or the BDD or test registry is not installed in it.
pub async fn collect_registry(vm: &ferrijs::VmHandle) -> Result<CollectedRegistry, ScriptError> {
  crate::vm_with!(vm => |ctx| {
    let (fixture_sets, fixtures) = crate::bindings::test::with_test_registry(&ctx, |r| {
      (crate::bindings::test::fixture_set_table(r), crate::bindings::test::fixture_table(r))
    })?;
    with_registry(&ctx, |reg| CollectedRegistry {
      default_timeout_ms: reg.default_timeout_ms,
      fixture_sets,
      fixtures,
      steps: reg
        .steps
        .iter()
        .map(|s| CollectedStep {
          kind: s.kind.as_str().to_string(),
          pattern: s.pattern.clone(),
          is_regex: s.is_regex,
          fixture_set: s.fixture_set,
          requested: s.requested.clone(),
        })
        .collect(),
      hooks: reg
        .hooks
        .iter()
        .map(|h| CollectedHook {
          hook_type: h.kind.clone(),
          tags: h.tags.clone(),
          fixture_set: h.fixture_set,
          requested: h.requested.clone(),
        })
        .collect(),
      param_types: reg
        .param_types
        .iter()
        .map(|p| CollectedParamType {
          name: p.name.clone(),
          regexp: p.regexp.clone(),
        })
        .collect(),
    })
  })
  .await?
}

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

/// The cucumber World surface every step object carries, whatever else
/// is on it: `parameters`, `attach`, `log`, `skip`, and — when the suite
/// called `setWorldConstructor` — that instance as the object's
/// PROTOTYPE, so instance methods resolve through it while a step's own
/// `this.foo = …` lands on the per-scenario object and survives to the
/// next step.
fn install_world_surface<'js>(
  ctx: &Ctx<'js>,
  obj: &Object<'js>,
  parameters: &serde_json::Value,
) -> Result<(), ScriptError> {
  let ctor = with_registry(ctx, |reg| reg.world_ctor.clone())?;
  let params_val: Value<'js> = if parameters.is_null() {
    Object::new(ctx.clone())
      .map_err(|e| ScriptError::internal(e.to_string()))?
      .into_value()
  } else {
    serde_to_js(ctx, parameters).map_err(|e| ScriptError::internal(e.to_string()))?
  };

  if let Some(ctor) = ctor {
    let ctor = ctor.restore(ctx).map_err(|e| ScriptError::internal(e.to_string()))?;
    let opts = Object::new(ctx.clone()).map_err(|e| ScriptError::internal(e.to_string()))?;
    opts
      .set("parameters", params_val.clone())
      .map_err(|e| ScriptError::internal(e.to_string()))?;
    let instance = ctor
      .construct::<_, Object<'js>>((opts,))
      .map_err(|e| ScriptError::internal(format!("World constructor: {e}")))?;
    obj
      .set_prototype(Some(&instance))
      .map_err(|e| ScriptError::internal(e.to_string()))?;
  }

  obj
    .set("parameters", params_val)
    .map_err(|e| ScriptError::internal(e.to_string()))?;
  // Native Cucumber `this.attach` / `this.log` — queue into the
  // registry; the BDD layer drains them into the test result.
  let attach = Function::new(ctx.clone(), |args: Rest<Value<'_>>| register_attachment(&args.0, false))
    .map_err(|e| ScriptError::internal(e.to_string()))?;
  let log = Function::new(ctx.clone(), |args: Rest<Value<'_>>| register_attachment(&args.0, true))
    .map_err(|e| ScriptError::internal(e.to_string()))?;
  obj
    .set("attach", attach)
    .map_err(|e| ScriptError::internal(e.to_string()))?;
  obj.set("log", log).map_err(|e| ScriptError::internal(e.to_string()))?;
  // Cucumber `this.skip()` — throws a sentinel the step bridge maps
  // to `Skipped` (cucumber aborts the step as skipped on throw).
  let skip = Function::new(ctx.clone(), |ctx: Ctx<'_>| -> rquickjs::Result<()> {
    Err(throw_named(&ctx, "Error", SKIP_SENTINEL))
  })
  .map_err(|e| ScriptError::internal(e.to_string()))?;
  obj
    .set("skip", skip)
    .map_err(|e| ScriptError::internal(e.to_string()))?;
  Ok(())
}

/// Open a scenario: build the fixtures object the Playwright test host
/// builds (`page`/`context`/`request`/`browser`/`testInfo`/the config
/// scalars), give it the cucumber World surface, then resolve the
/// scenario's custom fixtures onto it through the same `use()`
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
/// order (the teardown half of every `use()`) and drop the per-scenario
/// object. Attachments stay queued for the host to drain into the test
/// result; the next [`begin_scenario`] clears them.
///
/// # Errors
///
/// When the VM has shut down, a registry is missing, or a fixture's
/// teardown fails.
pub async fn end_scenario(vm: &ferrijs::VmHandle) -> Result<(), ScriptError> {
  crate::vm_with!(vm => |ctx| {
    let teardown = crate::bindings::test::teardown_test_fixtures(&ctx).await;
    crate::bindings::test::clear_current_test(&ctx)?;
    with_registry(&ctx, |reg| reg.current_world = None)?;
    teardown
  })
  .await?
}

/// Install the world-shaped object `BeforeAll` / `AfterAll` run against.
/// Those hooks run with no scenario — no page, no fixture bag — so they
/// get the World surface alone (`parameters`, `attach`, `log`, `skip`,
/// and the `setWorldConstructor` instance as prototype).
///
/// # Errors
///
/// When the VM has shut down, the registry is missing, or building the
/// World surface fails.
pub async fn set_hook_world(vm: &ferrijs::VmHandle, parameters: &serde_json::Value) -> Result<(), ScriptError> {
  let parameters = parameters.clone();
  crate::vm_with!(vm => |ctx| {
    let obj = Object::new(ctx.clone()).map_err(|e| ScriptError::internal(e.to_string()))?;
    install_world_surface(&ctx, &obj, &parameters)?;
    let saved = Persistent::save(&ctx, obj);
    with_registry(&ctx, |reg| reg.current_world = Some(saved))
  })
  .await?
}

/// A cucumber-extracted step argument, lowered directly to a JS value
/// (never through `serde_json` — a transitive dep may enable
/// `serde_json/arbitrary_precision`, which would turn numbers into
/// objects).
#[derive(Debug, Clone)]
pub enum JsArg {
  Str(String),
  Int(i64),
  Float(f64),
  /// A custom cucumber-expression parameter. If its parameter type was
  /// defined with a `transformer`, that JS fn runs on `raw` at step
  /// invocation and the result is passed to the step; otherwise `raw`
  /// is passed as a string.
  Custom {
    type_name: String,
    raw: String,
  },
  /// An optional group that did not match, passed as `null` as cucumber-js does.
  Null,
}

/// Outcome of a JS step/hook beyond plain pass (cucumber return
/// protocol: returning the string `'pending'`/`'skipped'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
  Passed,
  Pending,
  Skipped,
}

/// Invoke step `idx` with cucumber-extracted args, the optional data
/// table and doc string, against the current World. A thrown JS error
/// becomes a [`ScriptError`] carrying the `.js` location.
///
/// # Errors
///
/// When the VM has shut down, `idx` is out of range, the step (or a
/// parameter transformer or definition-function wrapper) throws, or the step
/// runs past its timeout. A step that skips itself returns `Skipped`.
pub async fn invoke_step(
  vm: &ferrijs::VmHandle,
  idx: usize,
  params: &[JsArg],
  data_table: Option<&[Vec<String>]>,
  doc_string: Option<&str>,
  source: &str,
) -> Result<StepOutcome, ScriptError> {
  let params = params.to_vec();
  let data_table = data_table.map(<[Vec<String>]>::to_vec);
  let doc_string = doc_string.map(str::to_string);
  let source = source.to_string();

  crate::vm_with!(vm => |ctx| {
    let cucumber_arity = params.len() + usize::from(data_table.is_some()) + usize::from(doc_string.is_some());
    let (func, world, wrapper, timeout_ms, world_first) = with_registry(&ctx, |reg| {
      let step = reg
        .steps
        .get(idx)
        .ok_or_else(|| ScriptError::internal(format!("step index {idx} out of range")))?;
      let t = step.timeout_ms.or(Some(reg.default_timeout_ms)).filter(|&v| v > 0);
      let world_first = step.fixture_set.is_some()
        || (step.arity > 0 && step.requested.is_some())
        || step.arity > cucumber_arity;
      Ok::<_, ScriptError>((step.func.clone(), reg.current_world.clone(), reg.def_fn_wrapper.clone(), t, world_first))
    })??;

    let mut func = func.restore(&ctx).map_err(|e| ScriptError::internal(e.to_string()))?;
    // `setDefinitionFunctionWrapper`: replace the step body with
    // `wrapper(stepFn)` (cucumber-js cross-cut hook).
    if let Some(w) = wrapper {
      let w = w.restore(&ctx).map_err(|e| ScriptError::internal(e.to_string()))?;
      func = w
        .call::<_, Function<'_>>((func.clone(),))
        .catch(&ctx)
        .map_err(|e| caught_to_script_error(e, &source))?;
    }
    let world_obj = match world {
      Some(w) => w.restore(&ctx).map_err(|e| ScriptError::internal(e.to_string()))?,
      None => Object::new(ctx.clone()).map_err(|e| ScriptError::internal(e.to_string()))?,
    };

    // The World is `this` for every body. It is ALSO the first positional
    // argument when the body asks for it: a destructured first parameter
    // (`({ page }, n) =>`), a `bindSteps` registrar, or one declared
    // parameter more than the step captures (`(world, n) =>`). Anything
    // else is a cucumber-js body, `function (n) { this.count = n }`, and
    // receives the captured arguments alone, as cucumber-js passes them.
    let n = usize::from(world_first) + cucumber_arity;
    let mut args = Args::new(ctx.clone(), n);
    args
      .this(world_obj.clone())
      .map_err(|e| ScriptError::internal(e.to_string()))?;
    if world_first {
      args
        .push_arg(world_obj)
        .map_err(|e| ScriptError::internal(e.to_string()))?;
    }
    for p in &params {
      match p {
        JsArg::Str(s) => args.push_arg(s.as_str()).map_err(|e| ScriptError::internal(e.to_string()))?,
        JsArg::Int(i) => args.push_arg(*i).map_err(|e| ScriptError::internal(e.to_string()))?,
        JsArg::Float(f) => args.push_arg(*f).map_err(|e| ScriptError::internal(e.to_string()))?,
        JsArg::Custom { type_name, raw } => push_custom_arg(&ctx, &mut args, type_name, raw, &source).await?,
        JsArg::Null => args
          .push_arg(Value::new_null(ctx.clone()))
          .map_err(|e| ScriptError::internal(e.to_string()))?,
      }
    }
    if let Some(rows) = data_table {
      let dt = Class::instance(ctx.clone(), DataTableJs { rows }).map_err(|e| ScriptError::internal(e.to_string()))?;
      args.push_arg(dt).map_err(|e| ScriptError::internal(e.to_string()))?;
    }
    if let Some(s) = doc_string {
      args.push_arg(s).map_err(|e| ScriptError::internal(e.to_string()))?;
    }

    let called: rquickjs::Result<rquickjs::promise::MaybePromise<'_>> = args.apply(&func);
    let mp = match called.catch(&ctx) {
      Ok(v) => v,
      Err(e) => return Err(caught_to_script_error(e, &source)),
    };
    // Per-step (or registry-default) timeout — JS steps had none before.
    let fut = mp.into_future::<Value<'_>>();
    let awaited = match timeout_ms {
      Some(t) => match ferridriver::pause::run_within(std::time::Duration::from_millis(t), fut).await {
        Ok(r) => r,
        Err(_) => return Err(ScriptError::timeout(t, t)),
      },
      None => fut.await,
    };
    let resolved: Value<'_> = match awaited.catch(&ctx) {
      Ok(v) => v,
      Err(e) => {
        let se = caught_to_script_error(e, &source);
        // `this.skip()` throws the sentinel → cucumber-style Skipped,
        // not a failure.
        if se.message.contains(SKIP_SENTINEL) {
          return Ok(StepOutcome::Skipped);
        }
        return Err(se);
      },
    };
    let marker = resolved.as_string().and_then(|s| s.to_string().ok());
    Ok(match marker.as_deref() {
      Some("pending") => StepOutcome::Pending,
      Some("skipped") => StepOutcome::Skipped,
      _ => StepOutcome::Passed,
    })
  })
  .await?
}

/// Push a custom parameter, through its parameter type's JS `transformer`
/// when it has one. This happens here, in the live ctx at step invocation,
/// the same place cucumber-js transforms; no transformer passes the raw
/// string.
async fn push_custom_arg<'js>(
  ctx: &Ctx<'js>,
  args: &mut Args<'js>,
  type_name: &str,
  raw: &str,
  source: &str,
) -> Result<(), ScriptError> {
  let tx = with_registry(ctx, |reg| {
    reg
      .param_types
      .iter()
      .find(|pt| pt.name == type_name)
      .and_then(|pt| pt.transformer.clone())
  })?;
  match tx {
    Some(saved) => {
      let f = saved.restore(ctx).map_err(|e| ScriptError::internal(e.to_string()))?;
      let call: rquickjs::Result<rquickjs::promise::MaybePromise<'_>> = f.call((raw,));
      let mp = call.catch(ctx).map_err(|e| caught_to_script_error(e, source))?;
      let v: Value<'_> = mp
        .into_future::<Value<'_>>()
        .await
        .catch(ctx)
        .map_err(|e| caught_to_script_error(e, source))?;
      args.push_arg(v).map_err(|e| ScriptError::internal(e.to_string()))
    },
    None => args.push_arg(raw).map_err(|e| ScriptError::internal(e.to_string())),
  }
}

/// cucumber-js's hook parameter: `{ pickle: { name, uri, tags }, result:
/// { status, message? } }`.
fn hook_param<'js>(ctx: &Ctx<'js>, a: HookArg) -> rquickjs::Result<Object<'js>> {
  let param = Object::new(ctx.clone())?;
  let pickle = Object::new(ctx.clone())?;
  pickle.set("name", a.name)?;
  pickle.set("uri", a.uri)?;
  let tags = rquickjs::Array::new(ctx.clone())?;
  for (i, t) in a.tags.iter().enumerate() {
    let to = Object::new(ctx.clone())?;
    to.set("name", t.clone())?;
    tags.set(i, to)?;
  }
  pickle.set("tags", tags)?;
  let result = Object::new(ctx.clone())?;
  result.set("status", a.status)?;
  if let Some(m) = a.message {
    result.set("message", m)?;
  }
  param.set("pickle", pickle)?;
  param.set("result", result)?;
  Ok(param)
}

/// Invoke hook `idx`. Same bridge as [`invoke_step`].
///
/// # Errors
///
/// When the VM has shut down, `idx` is out of range, the hook throws, or
/// it runs past its timeout.
pub async fn invoke_hook(
  vm: &ferrijs::VmHandle,
  idx: usize,
  arg: Option<&HookArg>,
  source: &str,
) -> Result<StepOutcome, ScriptError> {
  let source = source.to_string();
  let arg = arg.cloned();
  crate::vm_with!(vm => |ctx| {
    let (func, world, timeout_ms, world_first) = with_registry(&ctx, |reg| {
      let hook = reg
        .hooks
        .get(idx)
        .ok_or_else(|| ScriptError::internal(format!("hook index {idx} out of range")))?;
      let t = hook.timeout_ms.or(Some(reg.default_timeout_ms)).filter(|&v| v > 0);
      let world_first = hook.fixture_set.is_some() || (hook.arity > 0 && hook.requested.is_some()) || hook.arity >= 2;
      Ok::<_, ScriptError>((hook.func.clone(), reg.current_world.clone(), t, world_first))
    })??;
    let func = func.restore(&ctx).map_err(|e| ScriptError::internal(e.to_string()))?;
    let world_obj = match world {
      Some(w) => w.restore(&ctx).map_err(|e| ScriptError::internal(e.to_string()))?,
      None => Object::new(ctx.clone()).map_err(|e| ScriptError::internal(e.to_string()))?,
    };
    // Hooks: the World is `this`. A body that takes it first (a
    // destructured parameter, a `bindSteps` hook, or `(world, info)`)
    // gets the cucumber hook parameter second. A single plain parameter
    // is either ferridriver's `(world) =>` or cucumber-js's
    // `function (testCase)`; it receives the World with the hook
    // parameter's fields on it, which satisfies both readings.
    let param = match arg {
      Some(a) => Some(hook_param(&ctx, a).map_err(|e| ScriptError::internal(e.to_string()))?),
      None => None,
    };
    let mut args = Args::new(ctx.clone(), 1 + usize::from(world_first && param.is_some()));
    args
      .this(world_obj.clone())
      .map_err(|e| ScriptError::internal(e.to_string()))?;
    if world_first {
      args
        .push_arg(world_obj)
        .map_err(|e| ScriptError::internal(e.to_string()))?;
      if let Some(param) = param {
        args.push_arg(param).map_err(|e| ScriptError::internal(e.to_string()))?;
      }
    } else {
      if let Some(param) = &param {
        for key in ["pickle", "result"] {
          let v: Value<'_> = param.get(key).map_err(|e| ScriptError::internal(e.to_string()))?;
          world_obj
            .prop(key, rquickjs::object::Property::from(v).writable().configurable())
            .map_err(|e| ScriptError::internal(e.to_string()))?;
        }
      }
      args
        .push_arg(world_obj)
        .map_err(|e| ScriptError::internal(e.to_string()))?;
    }
    let called: rquickjs::Result<rquickjs::promise::MaybePromise<'_>> = args.apply(&func);
    let mp = match called.catch(&ctx) {
      Ok(v) => v,
      Err(e) => return Err(caught_to_script_error(e, &source)),
    };
    let fut = mp.into_future::<Value<'_>>();
    let awaited = match timeout_ms {
      Some(t) => match ferridriver::pause::run_within(std::time::Duration::from_millis(t), fut).await {
        Ok(r) => r,
        Err(_) => return Err(ScriptError::timeout(t, t)),
      },
      None => fut.await,
    };
    if let Err(e) = awaited.catch(&ctx) {
      return Err(caught_to_script_error(e, &source));
    }
    Ok(StepOutcome::Passed)
  })
  .await?
}
