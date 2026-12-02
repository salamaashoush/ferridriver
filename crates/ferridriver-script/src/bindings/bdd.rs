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

use crate::bindings::convert::{serde_from_js, serde_to_js, throw_named};
use crate::bindings::registry::{
  HookReg, ParamTypeReg, ScriptAttachment, StepReg, as_function, function_source, parse_destructured_keys,
  throw_script_error, with_registry,
};
use crate::bindings::test::TEST_SKIP_SENTINEL;
use crate::engine::caught_to_script_error;
use crate::error::ScriptError;
use ferridriver_test::host::TestWorldData;

/// Thrown by `this.skip()`; recognised in [`invoke_step`] and [`invoke_hook`]
/// and mapped to `StepOutcome::Skipped` (cucumber aborts on throw).
const SKIP_SENTINEL: &str = "__ferri_skip__";

fn is_skip_error(message: &str) -> bool {
  message.contains(SKIP_SENTINEL) || message.contains(TEST_SKIP_SENTINEL)
}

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

/// Metadata for the currently executing step passed to `BeforeStep`/`AfterStep` hooks.
#[derive(Debug, Clone, Default)]
pub struct PickleStepArg {
  pub text: String,
  pub keyword: String,
}

/// The argument cucumber-js / `playwright-bdd` passes to `Before`/`After`/
/// `BeforeStep`/`AfterStep` hooks. Built by the BDD layer and lowered to a JS
/// object `{ gherkinDocument, pickle, pickleStep?, testStepId?, result?,
/// willBeRetried?, testCaseStartedId }` in [`invoke_hook`] — enough for the
/// screenshot-on-failure idiom (`After(s => { if (s.result.status ===
/// 'FAILED') this.attach(...) })`) and `playwright-bdd` step hooks.
#[derive(Debug, Clone, Default)]
pub struct HookArg {
  pub name: String,
  /// The feature file the scenario came from, as cucumber-js's `pickle.uri`.
  pub uri: String,
  pub tags: Vec<String>,
  /// Cucumber status: `None` on `Before`/`BeforeStep` (`result` omitted),
  /// `Some("PASSED" | "FAILED" | "SKIPPED" | "PENDING" | "UNDEFINED")` on
  /// `After`/`AfterStep`.
  pub status: Option<String>,
  pub message: Option<String>,
  /// Duration of the step or scenario in nanoseconds (for `result.duration`).
  pub duration_ns: Option<u64>,
  /// Present on `BeforeStep` and `AfterStep`.
  pub pickle_step: Option<PickleStepArg>,
  /// Unique step id on `BeforeStep` and `AfterStep`.
  pub test_step_id: Option<String>,
  /// Whether the scenario will be retried (on `After`).
  pub will_be_retried: bool,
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
    let arr = rquickjs::Array::new(ctx.clone())?;
    let Some(header) = self.rows.first() else {
      return Ok(arr.into_value());
    };
    for (idx, row) in self.rows.iter().skip(1).enumerate() {
      let obj = Object::new(ctx.clone())?;
      for (k, v) in header.iter().zip(row.iter()) {
        obj.set(k.as_str(), v.as_str())?;
      }
      arr.set(idx, obj)?;
    }
    Ok(arr.into_value())
  }

  /// First column as keys, second as values.
  ///
  /// # Errors
  ///
  /// When any row does not have exactly 2 columns, or constructing the JS
  /// object fails.
  #[qjs(rename = "rowsHash")]
  pub fn rows_hash<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
  ) -> rquickjs::Result<Value<'js>> {
    let obj = Object::new(ctx.clone())?;
    for (idx, row) in self.rows.iter().enumerate() {
      if row.len() != 2 {
        return Err(throw_named(
          &ctx,
          "Error",
          format!(
            "rowsHash can only be called on a data table where all rows have exactly 2 columns (row {} has {} columns)",
            idx + 1,
            row.len()
          ),
        ));
      }
      obj.set(row[0].as_str(), row[1].as_str())?;
    }
    Ok(obj.into_value())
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

/// Extract a JS `RegExp`'s `source`, preserving any Rust-regex-supported
/// inline flags (`i`, `m`, `s`) by wrapping as `(?flags:source)`.
fn extract_regexp_pattern(obj: &Object<'_>) -> Option<String> {
  let src = obj.get::<_, String>("source").ok()?;
  let flags = obj.get::<_, String>("flags").ok().unwrap_or_default();
  let mut inline = String::new();
  for ch in flags.chars() {
    if matches!(ch, 'i' | 'm' | 's') && !inline.contains(ch) {
      inline.push(ch);
    }
  }
  if inline.is_empty() {
    Some(src)
  } else {
    Some(format!("(?{inline}:{src})"))
  }
}

fn pattern_of(a: &Value<'_>) -> Result<(String, bool), ScriptError> {
  if let Some(s) = a.as_string() {
    return Ok((s.to_string().map_err(|e| ScriptError::internal(e.to_string()))?, false));
  }
  if let Some(o) = a.as_object()
    && let Some(src) = extract_regexp_pattern(o)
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
  register_step_in(kind, args, None, None)
}

fn capture_call_site(ctx: &Ctx<'_>) -> (Option<String>, u32) {
  match crate::bindings::call_site::capture_frame(ctx) {
    Some((file, line, _col)) if !file.is_empty() => (Some(file), line),
    _ => (None, 0),
  }
}

fn with_world_fixture_requested(requested: Option<Vec<String>>, world_fixture: Option<&str>) -> Option<Vec<String>> {
  let Some(wf) = world_fixture else {
    return requested;
  };
  let mut list = requested.unwrap_or_default();
  if !list.iter().any(|n| n == wf) {
    list.push(wf.to_string());
  }
  Some(list)
}

fn register_step_in(
  kind: StepKind,
  args: &[Value<'_>],
  fixture_set: Option<usize>,
  world_fixture: Option<String>,
) -> rquickjs::Result<()> {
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
  let requested = with_world_fixture_requested(requested_fixtures(&func), world_fixture.as_deref());
  if world_fixture.is_none() {
    note_unnamed_fixtures(fixture_set, requested.as_ref(), "step", &pat);
  }
  let arity = declared_arity(&func);
  let (file, line) = capture_call_site(&ctx);
  let saved = Persistent::save(&ctx, func);
  with_registry(&ctx, |reg| {
    reg.steps.push(StepReg {
      kind,
      pattern: pat,
      is_regex,
      func: saved,
      timeout_ms,
      fixture_set,
      world_fixture,
      requested,
      arity,
      file,
      line,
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
///
/// Calls `Function.prototype.toString()` ONCE per registration.
fn requested_fixtures(func: &Function<'_>) -> Option<Vec<String>> {
  let src = function_source(func)?;
  let requested = parse_destructured_keys(&src)?;
  if requested.is_empty() && is_classic_function_source(&src) {
    return None;
  }
  Some(requested)
}

fn is_classic_function_source(src: &str) -> bool {
  let src = src.trim_start();
  let src = src.strip_prefix("async").map_or(src, str::trim_start);
  src.starts_with("function")
}

fn register_hook(kind: &str, args: &[Value<'_>]) -> rquickjs::Result<()> {
  register_hook_in(kind, args, None, None)
}

fn register_hook_in(
  kind: &str,
  args: &[Value<'_>],
  fixture_set: Option<usize>,
  world_fixture: Option<String>,
) -> rquickjs::Result<()> {
  let ctx = ctx_of(args)?;
  let first = args
    .first()
    .ok_or_else(|| throw_script_error(&ctx, &ScriptError::internal(format!("{kind} hook missing"))))?;
  let (tags, name, order, func) = if let Some(f) = as_function(first) {
    (None, None, None, f)
  } else {
    let (tags, name, order) = if let Some(s) = first.as_string() {
      let tag_str = s
        .to_string()
        .map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?;
      (Some(tag_str), None, None)
    } else if let Some(o) = first.as_object() {
      let tags = o
        .get::<_, Value<'_>>("tags")
        .ok()
        .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()));
      let name = o
        .get::<_, Value<'_>>("name")
        .ok()
        .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()));
      let order = o.get::<_, i32>("order").ok();
      (tags, name, order)
    } else {
      (None, None, None)
    };
    let f = args.iter().skip(1).find_map(as_function).ok_or_else(|| {
      throw_script_error(
        &ctx,
        &ScriptError::internal(format!("{kind} hook has no function body")),
      )
    })?;
    (tags, name, order, f)
  };
  let timeout_ms = timeout_from_opts(args);
  let is_worker_hook = matches!(kind, "BeforeAll" | "AfterAll");
  // `BeforeAll` / `AfterAll` run without a scenario, so they get the
  // worker hook world (`browser`, `$workerInfo`) rather than a scenario bag.
  let requested = if is_worker_hook {
    requested_fixtures(&func)
  } else {
    with_world_fixture_requested(requested_fixtures(&func), world_fixture.as_deref())
  };
  if !is_worker_hook && world_fixture.is_none() {
    note_unnamed_fixtures(fixture_set, requested.as_ref(), "hook", kind);
  }
  let arity = declared_arity(&func);
  let (file, line) = capture_call_site(&ctx);
  let saved = Persistent::save(&ctx, func);
  with_registry(&ctx, |reg| {
    reg.hooks.push(HookReg {
      kind: kind.to_string(),
      name,
      order,
      tags,
      func: saved,
      timeout_ms,
      fixture_set,
      world_fixture,
      requested,
      arity,
      file,
      line,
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

fn resolved_promise<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
  let promise_ctor: Object<'js> = ctx.globals().get("Promise")?;
  let resolve: Function<'js> = promise_ctor.get("resolve")?;
  resolve.call((rquickjs::function::This(promise_ctor),))
}

/// `this.attach(data, mediaTypeOrOptions?)` / `this.log(...)` adapter. Mirrors
/// cucumber-js: a string attaches as `text/plain` (override via `mediaType` or
/// `{ mediaType, fileName }`), a `Uint8Array`/`ArrayBuffer` as
/// `application/octet-stream`, anything else JSON-encoded as
/// `application/json`. `log` joins its args as `text/x.cucumber.log+plain`.
/// Queues synchronously so callers that do not `await this.attach(...)` still
/// record the attachment, and returns a resolved `Promise<void>` for `attach`.
fn register_attachment<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], is_log: bool) -> rquickjs::Result<Value<'js>> {
  let (media_arg, file_name): (Option<String>, Option<String>) = if is_log {
    (None, None)
  } else if let Some(opt_val) = args.get(1) {
    if let Some(s) = opt_val.as_string() {
      (s.to_string().ok(), None)
    } else if let Some(o) = opt_val.as_object() {
      let media = o
        .get::<_, Value<'_>>("mediaType")
        .ok()
        .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()));
      let file_name = o
        .get::<_, Value<'_>>("fileName")
        .ok()
        .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()));
      (media, file_name)
    } else {
      (None, None)
    }
  } else {
    (None, None)
  };

  let (bytes, media): (Vec<u8>, String) = if is_log {
    let text = args
      .iter()
      .map(|v| {
        v.as_string()
          .and_then(|s| s.to_string().ok())
          .unwrap_or_else(|| serde_from_js::<serde_json::Value>(ctx, v.clone()).map_or_default(|j| j.to_string()))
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
        .map_err(|e| throw_script_error(ctx, &ScriptError::internal(e.to_string())))?;
      (s.into_bytes(), media_arg.unwrap_or_else(|| "text/plain".to_string()))
    } else if let Some(b) = value_bytes(&data) {
      (b, media_arg.unwrap_or_else(|| "application/octet-stream".to_string()))
    } else {
      let j: serde_json::Value =
        serde_from_js(ctx, data).map_err(|e| throw_script_error(ctx, &ScriptError::internal(e.to_string())))?;
      (
        serde_json::to_vec(&j).unwrap_or_default(),
        media_arg.unwrap_or_else(|| "application/json".to_string()),
      )
    }
  };

  with_registry(ctx, |reg| {
    reg.attachments.push(ScriptAttachment {
      media_type: media,
      bytes,
      file_name,
    });
  })
  .map_err(|e| throw_script_error(ctx, &e))?;

  if is_log {
    Ok(Value::new_undefined(ctx.clone()))
  } else {
    resolved_promise(ctx)
  }
}

/// `this.link(url, title?)` — cucumber-js URI-list attachment (`text/uri-list`).
fn register_link(args: &[Value<'_>]) -> rquickjs::Result<()> {
  let ctx = ctx_of(args)?;
  let url = args
    .first()
    .and_then(Value::as_string)
    .ok_or_else(|| throw_script_error(&ctx, &ScriptError::internal("link() requires a URL string".to_string())))?
    .to_string()
    .map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?;
  let title = args.get(1).and_then(Value::as_string).and_then(|s| s.to_string().ok());
  with_registry(&ctx, |reg| {
    reg.attachments.push(ScriptAttachment {
      media_type: "text/uri-list".to_string(),
      bytes: url.into_bytes(),
      file_name: title,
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

const WORLD_CLASS: &str = r"(class World {
  constructor(options) {
    const { attach, log, link, parameters } = options || {};
    if (attach !== undefined) this.attach = attach;
    if (log !== undefined) this.log = log;
    if (link !== undefined) this.link = link;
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

/// Hook registrars exposed on `bindSteps(test)` and `createBdd(test, options?)`,
/// mapping `playwright-bdd` aliases (`BeforeScenario`, `AfterScenario`,
/// `BeforeWorker`, `AfterWorker`) to their canonical Cucumber hook kinds.
const BOUND_HOOK_REGISTRARS: &[(&str, &str)] = &[
  ("Before", "Before"),
  ("After", "After"),
  ("BeforeAll", "BeforeAll"),
  ("AfterAll", "AfterAll"),
  ("BeforeStep", "BeforeStep"),
  ("AfterStep", "AfterStep"),
  ("BeforeScenario", "Before"),
  ("AfterScenario", "After"),
  ("BeforeWorker", "BeforeAll"),
  ("AfterWorker", "AfterAll"),
];

fn build_bound_bdd<'js>(ctx: &Ctx<'js>, set: usize, world_fixture: Option<&str>) -> rquickjs::Result<Object<'js>> {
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
    let wf = world_fixture.map(str::to_string);
    let f = Function::new(ctx.clone(), move |args: Rest<Value<'_>>| {
      register_step_in(kind, &args.0, Some(set), wf.clone())
    })?;
    bound.set(name, f)?;
  }
  for (export_name, hook_kind) in BOUND_HOOK_REGISTRARS.iter().copied() {
    let wf = world_fixture.map(str::to_string);
    let f = Function::new(ctx.clone(), move |args: Rest<Value<'_>>| {
      register_hook_in(hook_kind, &args.0, Some(set), wf.clone())
    })?;
    bound.set(export_name, f)?;
  }
  Ok(bound)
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
      build_bound_bdd(&ctx, set, None)
    },
  )
}

/// `createBdd(test?, options?)` — drop-in `playwright-bdd` registrar factory.
///
/// Unlike `bindSteps()`, omitting `test` (or passing `undefined`) defaults to
/// the base fixture chain (set 0). Supports `options?.worldFixture` for
/// Cucumber-World-style steps bound to a Playwright fixture.
fn make_create_bdd_fn<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Function<'js>> {
  Function::new(
    ctx.clone(),
    |ctx: Ctx<'js>, test: Opt<Value<'js>>, options: Opt<Value<'js>>| -> rquickjs::Result<Object<'js>> {
      let set = match test.0 {
        None => 0,
        Some(v) if v.is_undefined() || v.is_null() => 0,
        Some(v) => {
          let Some(set) = crate::bindings::test::fixture_set_of(&ctx, &v) else {
            return Err(throw_script_error(
              &ctx,
              &ScriptError::internal(
                "createBdd() accepts an optional \"test\" function as its first parameter.\n\
                 Did you mean to pass the object `test.extend()` returned?"
                  .to_string(),
              ),
            ));
          };
          set
        },
      };
      let world_fixture = options
        .0
        .and_then(|v| v.as_object().cloned())
        .and_then(|o| o.get::<_, Value<'_>>("worldFixture").ok())
        .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()))
        .filter(|s| !s.is_empty());
      build_bound_bdd(&ctx, set, world_fixture.as_deref())
    },
  )
}

/// Record a `defineBddConfig` / `defineBddProject` call on
/// `ferridriver.bdd.__capturedBddConfigs` so `config_module::evaluate` can
/// translate an untouched `playwright.config.ts` into a ferridriver test config.
fn record_captured_bdd_config<'js>(
  ctx: &Ctx<'js>,
  config: Option<&Object<'js>>,
  output_dir: &str,
  project_name: Option<&str>,
) -> rquickjs::Result<()> {
  let g = ctx.globals();
  let Ok(fd) = g.get::<_, Object<'js>>("ferridriver") else {
    return Ok(());
  };
  let Ok(bdd) = fd.get::<_, Object<'js>>("bdd") else {
    return Ok(());
  };
  let list: rquickjs::Array<'js> = match bdd.get::<_, Value<'js>>("__capturedBddConfigs") {
    Ok(v) if v.is_array() => v.into_array().ok_or(rquickjs::Error::Unknown)?,
    _ => {
      let arr = rquickjs::Array::new(ctx.clone())?;
      bdd.set("__capturedBddConfigs", arr.clone())?;
      arr
    },
  };
  let entry = Object::new(ctx.clone())?;
  entry.set("outputDir", output_dir)?;
  if let Some(name) = project_name {
    entry.set("name", name)?;
  }
  if let Some(cfg) = config {
    for key in [
      "features",
      "paths",
      "steps",
      "require",
      "import",
      "featuresRoot",
      "tags",
      "language",
      "examplesTitleFormat",
      "worldParameters",
      "matchKeywords",
      "name",
    ] {
      if let Ok(val) = cfg.get::<_, Value<'js>>(key)
        && !val.is_undefined()
        && !val.is_null()
      {
        entry.set(key, val)?;
      }
    }
  }
  let idx = list.len();
  list.set(idx, entry)?;
  Ok(())
}

/// `defineBddConfig(config)` — returns `config?.outputDir ?? '.features-gen'`
/// for compatibility with `playwright.config.ts`, and records the config so
/// `config_module::evaluate` can wire `features`/`steps` automatically.
fn make_define_bdd_config_fn<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Function<'js>> {
  Function::new(
    ctx.clone(),
    |ctx: Ctx<'js>, config: Opt<Value<'js>>| -> rquickjs::Result<String> {
      let obj = config.0.and_then(|v| v.as_object().cloned());
      let output_dir = obj
        .as_ref()
        .and_then(|o| o.get::<_, Value<'_>>("outputDir").ok())
        .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ".features-gen".to_string());
      record_captured_bdd_config(&ctx, obj.as_ref(), &output_dir, None)?;
      Ok(output_dir)
    },
  )
}

/// `defineBddProject(config)` — returns `{ name, testDir }` matching
/// `playwright-bdd`'s project helper, and records the project BDD config.
fn make_define_bdd_project_fn<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Function<'js>> {
  Function::new(
    ctx.clone(),
    |ctx: Ctx<'js>, config: Opt<Value<'js>>| -> rquickjs::Result<Object<'js>> {
      let obj = config.0.and_then(|v| v.as_object().cloned());
      let name = obj
        .as_ref()
        .and_then(|o| o.get::<_, Value<'_>>("name").ok())
        .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()))
        .filter(|s| !s.is_empty());
      let output_dir = obj
        .as_ref()
        .and_then(|o| o.get::<_, Value<'_>>("outputDir").ok())
        .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match &name {
          Some(n) => format!(".features-gen/{n}"),
          None => ".features-gen".to_string(),
        });
      record_captured_bdd_config(&ctx, obj.as_ref(), &output_dir, name.as_deref())?;
      let out = Object::new(ctx.clone())?;
      match name {
        Some(n) => out.set("name", n)?,
        None => out.set("name", Value::new_undefined(ctx))?,
      }
      out.set("testDir", output_dir)?;
      Ok(out)
    },
  )
}

/// `cucumberReporter(type, options?)` — returns `[mappedType, options ?? {}]`.
fn make_cucumber_reporter_fn<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Function<'js>> {
  Function::new(
    ctx.clone(),
    |ctx: Ctx<'js>, kind: String, options: Opt<Value<'js>>| -> rquickjs::Result<rquickjs::Array<'js>> {
      let mapped = match kind.as_str() {
        "json" => "cucumber-json",
        "message" => "messages",
        other => other,
      };
      let opts_val = match options.0 {
        Some(v) if !v.is_undefined() && !v.is_null() => v,
        _ => Object::new(ctx.clone())?.into_value(),
      };
      let tuple = rquickjs::Array::new(ctx)?;
      tuple.set(0, mapped)?;
      tuple.set(1, opts_val)?;
      Ok(tuple)
    },
  )
}

fn extract_param_regexp(ctx: &Ctx<'_>, rx_val: &Value<'_>) -> rquickjs::Result<String> {
  if let Some(s) = rx_val.as_string() {
    return s
      .to_string()
      .map_err(|e| throw_script_error(ctx, &ScriptError::internal(e.to_string())));
  }
  if let Some(arr) = rx_val.as_array() {
    let mut parts = Vec::with_capacity(arr.len());
    for item in arr.iter::<Value<'_>>() {
      let item = item.map_err(|e| throw_script_error(ctx, &ScriptError::internal(e.to_string())))?;
      if let Some(s) = item.as_string() {
        parts.push(
          s.to_string()
            .map_err(|e| throw_script_error(ctx, &ScriptError::internal(e.to_string())))?,
        );
      } else if let Some(o) = item.as_object()
        && let Some(src) = extract_regexp_pattern(o)
      {
        parts.push(src);
      } else {
        return Err(throw_script_error(
          ctx,
          &ScriptError::internal("parameter type regexp array items must be string or RegExp".to_string()),
        ));
      }
    }
    if parts.is_empty() {
      return Err(throw_script_error(
        ctx,
        &ScriptError::internal("parameter type regexp array must not be empty".to_string()),
      ));
    }
    return Ok(parts.join("|"));
  }
  if let Some(o) = rx_val.as_object()
    && let Some(src) = extract_regexp_pattern(o)
  {
    return Ok(src);
  }
  Err(throw_script_error(
    ctx,
    &ScriptError::internal("parameter type regexp must be string, RegExp, or Array<string | RegExp>".to_string()),
  ))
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
    let regexp = extract_param_regexp(&ctx, &rx_val)?;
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
  /// The fixture set a `bindSteps(test)` / `createBdd(test)` registration belongs
  /// to; the BDD host resolves this step's first parameter from it.
  pub fixture_set: Option<usize>,
  /// Fixture names the body destructured from its first parameter.
  pub requested: Option<Vec<String>>,
  /// Bundled JS call-site file captured at registration time.
  pub file: Option<String>,
  /// Bundled JS call-site 1-based line captured at registration time.
  pub line: u32,
}

#[derive(Debug, Clone)]
pub struct CollectedHook {
  pub hook_type: String,
  pub name: Option<String>,
  pub order: Option<i32>,
  pub tags: Option<String>,
  pub fixture_set: Option<usize>,
  pub requested: Option<Vec<String>>,
  pub file: Option<String>,
  pub line: u32,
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
          file: s.file.clone(),
          line: s.line,
        })
        .collect(),
      hooks: reg
        .hooks
        .iter()
        .map(|h| CollectedHook {
          hook_type: h.kind.clone(),
          name: h.name.clone(),
          order: h.order,
          tags: h.tags.clone(),
          fixture_set: h.fixture_set,
          requested: h.requested.clone(),
          file: h.file.clone(),
          line: h.line,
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
fn update_current_step(world_obj: &Object<'_>, title: &str) {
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
  /// defined with a `transformer`, that JS fn runs with `this = world` and
  /// all captured `groups` at step invocation and the result is passed to the
  /// step; otherwise the first group is passed as a string.
  Custom {
    type_name: String,
    groups: Vec<String>,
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

/// Execute a step or hook call with optional timeout, skip-sentinel handling,
/// and `'pending'`/`'skipped'` return-value decoding.
async fn await_definition_call<'js>(
  ctx: &Ctx<'js>,
  func: &Function<'js>,
  args: Args<'js>,
  timeout_ms: Option<u64>,
  source: &str,
) -> Result<StepOutcome, ScriptError> {
  let called: rquickjs::Result<rquickjs::promise::MaybePromise<'js>> = args.apply(func);
  let mp = match called.catch(ctx) {
    Ok(v) => v,
    Err(e) => {
      let se = caught_to_script_error(e, source);
      if is_skip_error(&se.message) {
        return Ok(StepOutcome::Skipped);
      }
      return Err(se);
    },
  };
  let fut = mp.into_future::<Value<'js>>();
  let awaited = match timeout_ms {
    Some(t) => match ferridriver::pause::run_within(std::time::Duration::from_millis(t), fut).await {
      Ok(r) => r,
      Err(_) => return Err(ScriptError::timeout(t, t)),
    },
    None => fut.await,
  };
  let resolved: Value<'js> = match awaited.catch(ctx) {
    Ok(v) => v,
    Err(e) => {
      let se = caught_to_script_error(e, source);
      if is_skip_error(&se.message) {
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
}

/// Apply `setDefinitionFunctionWrapper` to `func` when installed.
fn apply_definition_wrapper<'js>(
  ctx: &Ctx<'js>,
  func: Function<'js>,
  wrapper: Option<Persistent<Function<'static>>>,
  source: &str,
) -> Result<Function<'js>, ScriptError> {
  let Some(w) = wrapper else {
    return Ok(func);
  };
  let w = w.restore(ctx).map_err(|e| ScriptError::internal(e.to_string()))?;
  w.call::<_, Function<'js>>((func,))
    .catch(ctx)
    .map_err(|e| caught_to_script_error(e, source))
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
  params: Vec<JsArg>,
  data_table: Option<Vec<Vec<String>>>,
  doc_string: Option<String>,
  step_title: Option<String>,
  source: String,
) -> Result<StepOutcome, ScriptError> {
  crate::vm_with!(vm => |ctx| {
    let cucumber_arity = params.len() + usize::from(data_table.is_some()) + usize::from(doc_string.is_some());
    let (func, world, wrapper, timeout_ms, world_first, world_fixture) = with_registry(&ctx, |reg| {
      let step = reg
        .steps
        .get(idx)
        .ok_or_else(|| ScriptError::internal(format!("step index {idx} out of range")))?;
      let t = step.timeout_ms.or(Some(reg.default_timeout_ms)).filter(|&v| v > 0);
      let world_first = if step.world_fixture.is_some() {
        false
      } else {
        step.fixture_set.is_some() || (step.arity > 0 && step.requested.is_some()) || step.arity > cucumber_arity
      };
      Ok::<_, ScriptError>((
        step.func.clone(),
        reg.current_world.clone(),
        reg.def_fn_wrapper.clone(),
        t,
        world_first,
        step.world_fixture.clone(),
      ))
    })??;

    let map_err = |e: rquickjs::Error| ScriptError::internal(e.to_string());
    let func = apply_definition_wrapper(&ctx, func.restore(&ctx).map_err(map_err)?, wrapper, &source)?;
    let world_obj = match world {
      Some(w) => w.restore(&ctx).map_err(map_err)?,
      None => Object::new(ctx.clone()).map_err(map_err)?,
    };
    if let Some(title) = step_title.as_deref() {
      update_current_step(&world_obj, title);
    }

    let this_val: Value<'_> = match world_fixture.as_deref() {
      Some(wf) => match world_obj.get::<_, Value<'_>>(wf) {
        Ok(v) if !v.is_undefined() => v,
        _ => world_obj.clone().into_value(),
      },
      None => world_obj.clone().into_value(),
    };

    let n = usize::from(world_first) + cucumber_arity;
    let mut args = Args::new(ctx.clone(), n);
    args.this(this_val).map_err(map_err)?;
    if world_first {
      args.push_arg(world_obj.clone()).map_err(map_err)?;
    }
    for p in &params {
      match p {
        JsArg::Str(s) => args.push_arg(s.as_str()).map_err(map_err)?,
        JsArg::Int(i) => args.push_arg(*i).map_err(map_err)?,
        JsArg::Float(f) => args.push_arg(*f).map_err(map_err)?,
        JsArg::Custom { type_name, groups } => {
          push_custom_arg(&ctx, &world_obj, &mut args, type_name, groups, &source).await?;
        },
        JsArg::Null => args.push_arg(Value::new_null(ctx.clone())).map_err(map_err)?,
      }
    }
    if let Some(rows) = data_table {
      let dt = Class::instance(ctx.clone(), DataTableJs { rows }).map_err(map_err)?;
      args.push_arg(dt).map_err(map_err)?;
    }
    if let Some(s) = doc_string {
      args.push_arg(s).map_err(map_err)?;
    }

    await_definition_call(&ctx, &func, args, timeout_ms, &source).await
  })
  .await?
}

/// Push a custom parameter, through its parameter type's JS `transformer`
/// when it has one, binding `this = world_obj` and forwarding ALL captured
/// regex groups. Without a transformer, passes the first group as a string.
async fn push_custom_arg<'js>(
  ctx: &Ctx<'js>,
  world_obj: &Object<'js>,
  args: &mut Args<'js>,
  type_name: &str,
  groups: &[String],
  source: &str,
) -> Result<(), ScriptError> {
  let tx = with_registry(ctx, |reg| {
    reg
      .param_types
      .iter()
      .find(|pt| pt.name == type_name)
      .and_then(|pt| pt.transformer.clone())
  })?;
  if let Some(saved) = tx {
    let f = saved.restore(ctx).map_err(|e| ScriptError::internal(e.to_string()))?;
    let mut call_args = Args::new(ctx.clone(), groups.len());
    call_args
      .this(world_obj.clone())
      .map_err(|e| ScriptError::internal(e.to_string()))?;
    for g in groups {
      call_args
        .push_arg(g.as_str())
        .map_err(|e| ScriptError::internal(e.to_string()))?;
    }
    let call: rquickjs::Result<rquickjs::promise::MaybePromise<'_>> = call_args.apply(&f);
    let mp = call.catch(ctx).map_err(|e| caught_to_script_error(e, source))?;
    let v: Value<'_> = mp
      .into_future::<Value<'_>>()
      .await
      .catch(ctx)
      .map_err(|e| caught_to_script_error(e, source))?;
    args.push_arg(v).map_err(|e| ScriptError::internal(e.to_string()))
  } else {
    let raw = groups.first().map_or("", String::as_str);
    args.push_arg(raw).map_err(|e| ScriptError::internal(e.to_string()))
  }
}

/// cucumber-js / `playwright-bdd` hook parameter:
/// `{ gherkinDocument, pickle, pickleStep?, testStepId?, result?, willBeRetried?, testCaseStartedId }`.
/// Omits `result` on `Before` / `BeforeStep` (when `a.status` is `None`).
fn hook_param<'js>(ctx: &Ctx<'js>, a: HookArg) -> rquickjs::Result<Object<'js>> {
  let param = Object::new(ctx.clone())?;
  let doc = Object::new(ctx.clone())?;
  doc.set("uri", a.uri.as_str())?;
  param.set("gherkinDocument", doc)?;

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
  param.set("pickle", pickle)?;
  param.set("testCaseStartedId", "")?;

  if let Some(ps) = a.pickle_step {
    let step_obj = Object::new(ctx.clone())?;
    let step_id = a.test_step_id.as_deref().unwrap_or("");
    step_obj.set("id", step_id)?;
    step_obj.set("text", ps.text)?;
    step_obj.set("keyword", ps.keyword)?;
    step_obj.set("astNodeIds", rquickjs::Array::new(ctx.clone())?)?;
    param.set("pickleStep", step_obj)?;
  }
  if let Some(step_id) = a.test_step_id {
    param.set("testStepId", step_id)?;
  }
  if let Some(status) = a.status {
    let result = Object::new(ctx.clone())?;
    result.set("status", status)?;
    if let Some(m) = a.message {
      result.set("message", m)?;
    }
    if let Some(ns) = a.duration_ns {
      let dur = Object::new(ctx.clone())?;
      dur.set("seconds", ns / 1_000_000_000)?;
      dur.set("nanos", ns % 1_000_000_000)?;
      result.set("duration", dur)?;
    }
    param.set("result", result)?;
    param.set("willBeRetried", a.will_be_retried)?;
  }
  Ok(param)
}

/// Build a non-mutating view object whose prototype is `world_obj` and whose
/// own properties carry the hook parameter's fields (`pickle`, `result`,
/// `pickleStep`, `testStepId`, `willBeRetried`, `gherkinDocument`,
/// `testCaseStartedId`). This satisfies both destructuring
/// `({ page, pickle, pickleStep, result })` and 1-arg cucumber-js hooks
/// WITHOUT polluting `world_obj` across hooks/steps.
fn make_hook_view<'js>(ctx: &Ctx<'js>, world_obj: &Object<'js>, param: &Object<'js>) -> rquickjs::Result<Object<'js>> {
  let view = Object::new(ctx.clone())?;
  view.set_prototype(Some(world_obj))?;
  for key in [
    "gherkinDocument",
    "pickle",
    "pickleStep",
    "testStepId",
    "result",
    "willBeRetried",
    "testCaseStartedId",
  ] {
    if param.contains_key(key)? {
      let v: Value<'js> = param.get(key)?;
      view.set(key, v)?;
    }
  }
  Ok(view)
}

/// Invoke hook `idx`. Same bridge as [`invoke_step`], including
/// `setDefinitionFunctionWrapper`, `worldFixture`, non-mutating hook views,
/// and skip/pending outcome recognition.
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
    let (func, world, wrapper, timeout_ms, world_first, has_requested, world_fixture, is_worker_hook) =
      with_registry(&ctx, |reg| {
        let hook = reg
          .hooks
          .get(idx)
          .ok_or_else(|| ScriptError::internal(format!("hook index {idx} out of range")))?;
        let t = hook.timeout_ms.or(Some(reg.default_timeout_ms)).filter(|&v| v > 0);
        let is_worker = matches!(hook.kind.as_str(), "BeforeAll" | "AfterAll");
        let world_first = if hook.world_fixture.is_some() && !is_worker {
          false
        } else {
          hook.fixture_set.is_some() || (hook.arity > 0 && hook.requested.is_some()) || hook.arity >= 2
        };
        Ok::<_, ScriptError>((
          hook.func.clone(),
          reg.current_world.clone(),
          reg.def_fn_wrapper.clone(),
          t,
          world_first,
          hook.requested.is_some(),
          hook.world_fixture.clone(),
          is_worker,
        ))
      })??;
    let map_err = |e: rquickjs::Error| ScriptError::internal(e.to_string());
    let func = apply_definition_wrapper(&ctx, func.restore(&ctx).map_err(map_err)?, wrapper, &source)?;
    let world_obj = match world {
      Some(w) => w.restore(&ctx).map_err(map_err)?,
      None => Object::new(ctx.clone()).map_err(map_err)?,
    };
    if let Some(ps) = arg.as_ref().and_then(|a| a.pickle_step.as_ref()) {
      update_current_step(&world_obj, &ps.text);
    }

    let param = match arg {
      Some(a) => Some(hook_param(&ctx, a).map_err(map_err)?),
      None => None,
    };

    let args = if world_fixture.is_some() && !is_worker_hook {
      let wf = world_fixture.as_deref().unwrap_or("");
      let this_val: Value<'_> = match world_obj.get::<_, Value<'_>>(wf) {
        Ok(v) if !v.is_undefined() => v,
        _ => world_obj.clone().into_value(),
      };
      let mut a = Args::new(ctx.clone(), usize::from(param.is_some()));
      a.this(this_val).map_err(map_err)?;
      if let Some(p) = param {
        a.push_arg(p).map_err(map_err)?;
      }
      a
    } else if world_first {
      let mut a = Args::new(ctx.clone(), 1 + usize::from(param.is_some()));
      a.this(world_obj.clone()).map_err(map_err)?;
      match &param {
        Some(p) if has_requested => {
          let view = make_hook_view(&ctx, &world_obj, p).map_err(map_err)?;
          a.push_arg(view).map_err(map_err)?;
        },
        _ => a.push_arg(world_obj).map_err(map_err)?,
      }
      if let Some(p) = param {
        a.push_arg(p).map_err(map_err)?;
      }
      a
    } else {
      let mut a = Args::new(ctx.clone(), 1);
      a.this(world_obj.clone()).map_err(map_err)?;
      match param {
        Some(p) => {
          let view = make_hook_view(&ctx, &world_obj, &p).map_err(map_err)?;
          a.push_arg(view).map_err(map_err)?;
        },
        None => a.push_arg(world_obj).map_err(map_err)?,
      }
      a
    };

    await_definition_call(&ctx, &func, args, timeout_ms, &source).await
  })
  .await?
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::time::Duration;

  use ferridriver_test::host::{InfoBridge, TestInfoData, TestWorldData};
  use ferridriver_test::model::{TestInfo, TestModifiers};

  use super::*;
  use crate::engine::{ExtensionHost, RunContext, ScriptEngineConfig, Session};

  async fn bdd_session_from_source(source: &str) -> (Session, Arc<crate::bundle::CompiledBundle>) {
    let bundle = Arc::new(
      crate::bundle::compile_bundled_source(source, "steps.ts", None)
        .await
        .expect("compile steps"),
    );
    let ctx = RunContext {
      vars: Arc::new(crate::vars::InMemoryVars::new()),
      script_root: std::path::PathBuf::from("."),
      artifacts: None,
      page: None,
      browser_context: None,
      request: None,
      browser: None,
      extensions: Vec::new(),
      host: ExtensionHost::Bdd,
      caps: crate::engine::ScriptCaps::default(),
      session: None,
    };
    let session = Session::create(ScriptEngineConfig::default(), &ctx)
      .await
      .expect("create session");
    crate::bundle::eval_bundle(&session.vm_handle(), &bundle)
      .await
      .expect("eval steps");
    (session, bundle)
  }

  fn dummy_bridge(session: &Session, bundle: &Arc<crate::bundle::CompiledBundle>) -> Arc<InfoBridge> {
    let cwd = Arc::new(std::path::PathBuf::from("."));
    Arc::new(InfoBridge::new(
      Arc::new(TestInfo::new_anonymous()),
      Arc::new(TestModifiers::default()),
      Arc::new(session.deadline()),
      Arc::new(crate::bundle::BundleSourceMap::new(
        Arc::clone(bundle),
        Arc::from(cwd.as_path()),
      )),
      Arc::from(cwd.as_path()),
      Duration::from_secs(30),
      Vec::new(),
    ))
  }

  const PLAYWRIGHT_BDD_TEST_SRC: &str = r"
      import { createBdd, DataTable, defineBddConfig, cucumberReporter } from 'playwright-bdd';
      import { test } from '@ferridriver/test';

      const out1 = defineBddConfig({});
      const out2 = defineBddConfig({ outputDir: 'custom-gen' });
      const repJson = cucumberReporter('json', { outputFile: 'out.json' });
      const repMsg = cucumberReporter('message');
      const repHtml = cucumberReporter('html', { outputFile: 'r.html' });

      const base = createBdd();
      base.Given('config check', async function ({ $tags, $uri, $step, $testInfo, $test, $workerInfo }) {
        this.attach(JSON.stringify({
          out1, out2, repJson, repMsg, repHtml,
          hasAliases: typeof base.BeforeScenario === 'function'
            && typeof base.AfterScenario === 'function'
            && typeof base.BeforeWorker === 'function'
            && typeof base.AfterWorker === 'function',
          hasDataTable: typeof DataTable === 'function',
          tags: $tags,
          uri: $uri,
          stepTitle: $step.title,
          sameTestInfo: $testInfo === this.testInfo,
          hasTest: typeof $test === 'function',
          workerIndex: $workerInfo.workerIndex,
        }), 'application/json');
      });

      const custom = test.extend({
        myWorld: async ({}, use) => {
          await use({ prefix: 'W:', seen: [] });
        },
      });
      const worldBdd = createBdd(custom, { worldFixture: 'myWorld' });
      worldBdd.When('world step {int}', function (n) {
        this.seen.push(this.prefix + n);
        return this.seen.join(',');
      });
      worldBdd.Then('verify world', function () {
        if (this.seen[0] !== 'W:7') throw new Error('unexpected: ' + JSON.stringify(this.seen));
      });
    ";

  #[tokio::test]
  async fn playwright_bdd_native_module_exports_and_create_bdd_defaults() {
    let (session, bundle) = bdd_session_from_source(PLAYWRIGHT_BDD_TEST_SRC).await;
    let vm = session.vm_handle();
    let reg = collect_registry(&vm).await.unwrap();
    assert_eq!(reg.steps.len(), 3);
    assert_eq!(reg.steps[0].fixture_set, Some(0));
    assert!(reg.steps[0].line > 0, "call-site line must be captured");

    let world = TestWorldData {
      info: TestInfoData {
        title: "my scenario".into(),
        file: "features/demo.feature".into(),
        tags: vec!["@smoke".into()],
        worker_index: 3,
        parallel_index: 1,
        ..TestInfoData::default()
      },
      ..TestWorldData::default()
    };

    begin_scenario(
      &vm,
      ScenarioSpec {
        world,
        parameters: serde_json::Value::Null,
        fixture_set: reg.steps[1].fixture_set.unwrap(),
        requested: vec![
          "$tags".into(),
          "$uri".into(),
          "$step".into(),
          "$testInfo".into(),
          "$test".into(),
          "$workerInfo".into(),
          "myWorld".into(),
        ],
        source_label: bundle.module_name.clone(),
      },
      dummy_bridge(&session, &bundle),
    )
    .await
    .unwrap();

    invoke_step(
      &vm,
      0,
      vec![],
      None,
      None,
      Some("config check".into()),
      bundle.module_name.clone(),
    )
    .await
    .unwrap();
    invoke_step(
      &vm,
      1,
      vec![JsArg::Int(7)],
      None,
      None,
      Some("world step 7".into()),
      bundle.module_name.clone(),
    )
    .await
    .unwrap();
    invoke_step(
      &vm,
      2,
      vec![],
      None,
      None,
      Some("verify world".into()),
      bundle.module_name.clone(),
    )
    .await
    .unwrap();

    let atts = end_scenario(&vm).await.unwrap();
    assert_eq!(atts.len(), 1);
    let payload: serde_json::Value = serde_json::from_slice(&atts[0].bytes).unwrap();
    assert_eq!(payload["out1"], ".features-gen");
    assert_eq!(payload["out2"], "custom-gen");
    assert_eq!(payload["repJson"][0], "cucumber-json");
    assert_eq!(payload["repMsg"][0], "messages");
    assert_eq!(payload["repHtml"][0], "html");
    assert_eq!(payload["hasAliases"], true);
    assert_eq!(payload["hasDataTable"], true);
    assert_eq!(payload["tags"], serde_json::json!(["@smoke"]));
    assert_eq!(payload["uri"], "features/demo.feature");
    assert_eq!(payload["stepTitle"], "config check");
    assert_eq!(payload["sameTestInfo"], true);
    assert_eq!(payload["hasTest"], true);
    assert_eq!(payload["workerIndex"], 3);
  }

  const CUCUMBER_PARITY_TEST_SRC: &str = r"
      import {
        Given, Before, After, BeforeStep, defineParameterType,
        setWorldConstructor, setDefinitionFunctionWrapper, World, DataTable,
      } from '@cucumber/cucumber';

      class CustomWorld extends World {
        constructor(options) {
          super(options);
          this.hadAttachInCtor = typeof options.attach === 'function';
          this.hadLinkInCtor = typeof options.link === 'function';
          this.factor = options.parameters.factor || 1;
        }
      }
      setWorldConstructor(CustomWorld);

      defineParameterType({
        name: 'coord',
        regexp: [/(\d+),(\d+)/i, /(\d+):(\d+)/],
        transformer(x, y) {
          return { x: Number(x) * this.factor, y: Number(y) * this.factor };
        },
      });

      setDefinitionFunctionWrapper((fn) => {
        return async function (...args) {
          this.wrappedCount = (this.wrappedCount || 0) + 1;
          return await fn.apply(this, args);
        };
      });

      Before({ name: 'setup-hook', order: -5 }, async function (info) {
        if ('result' in info) throw new Error('Before must omit result');
        if (this.pickle !== undefined) throw new Error('world must not be polluted with pickle');
      });

      BeforeStep({ name: 'step-hook', order: 1 }, async function ({ pickleStep, testStepId, $step }) {
        this.lastStepHook = `${pickleStep.keyword}${pickleStep.text}|${testStepId}|${$step.title}`;
      });

      After({ name: 'teardown-hook', order: 2 }, async function (info) {
        if (info.result.status !== 'PASSED') throw new Error('expected PASSED');
        if (this.result !== undefined) throw new Error('world must not be polluted with result');
      });

      Given(/^case insensitive$/i, async function (coord, table) {
        const p = this.attach('payload', { mediaType: 'text/plain', fileName: 'note.txt' });
        if (!p || typeof p.then !== 'function') throw new Error('attach must return a Promise');
        await p;
        this.link('https://example.com', 'docs');
        const bad = new DataTable([['a', 'b', 'c']]);
        let threw = false;
        try { bad.rowsHash(); } catch (e) { threw = e.message.includes('exactly 2 columns'); }
        if (!threw) throw new Error('rowsHash should throw on 3-column row');
        const rh = table.rowsHash();
        this.attach(JSON.stringify({
          coord,
          rh,
          hadAttachInCtor: this.hadAttachInCtor,
          hadLinkInCtor: this.hadLinkInCtor,
          wrappedCount: this.wrappedCount,
          lastStepHook: this.lastStepHook,
        }), 'application/json');
      });
    ";

  #[tokio::test]
  async fn cucumber_parity_regexp_flags_param_types_world_attach_link_and_datatable() {
    let (session, bundle) = bdd_session_from_source(CUCUMBER_PARITY_TEST_SRC).await;
    let vm = session.vm_handle();
    let reg = collect_registry(&vm).await.unwrap();
    assert_eq!(reg.steps[0].pattern, "(?i:^case insensitive$)");
    assert_eq!(reg.param_types[0].regexp, r"(?i:(\d+),(\d+))|(\d+):(\d+)");
    assert_eq!(reg.hooks[0].name.as_deref(), Some("setup-hook"));
    assert_eq!(reg.hooks[0].order, Some(-5));
    assert_eq!(reg.hooks[1].name.as_deref(), Some("step-hook"));
    assert_eq!(reg.hooks[1].order, Some(1));

    begin_scenario(
      &vm,
      ScenarioSpec {
        world: TestWorldData::default(),
        parameters: serde_json::json!({ "factor": 10 }),
        fixture_set: 0,
        requested: vec![],
        source_label: bundle.module_name.clone(),
      },
      dummy_bridge(&session, &bundle),
    )
    .await
    .unwrap();

    let before_arg = HookArg {
      name: "s".into(),
      uri: "a.feature".into(),
      ..HookArg::default()
    };
    assert_eq!(
      invoke_hook(&vm, 0, Some(&before_arg), &bundle.module_name)
        .await
        .unwrap(),
      StepOutcome::Passed
    );

    let before_step_arg = HookArg {
      name: "s".into(),
      uri: "a.feature".into(),
      pickle_step: Some(PickleStepArg {
        text: "case insensitive".into(),
        keyword: "Given ".into(),
      }),
      test_step_id: Some("step-0".into()),
      ..HookArg::default()
    };
    assert_eq!(
      invoke_hook(&vm, 1, Some(&before_step_arg), &bundle.module_name)
        .await
        .unwrap(),
      StepOutcome::Passed
    );

    let outcome = invoke_step(
      &vm,
      0,
      vec![JsArg::Custom {
        type_name: "coord".into(),
        groups: vec!["2".into(), "3".into()],
      }],
      Some(vec![vec!["k".into(), "v".into()]]),
      None,
      Some("case insensitive".into()),
      bundle.module_name.clone(),
    )
    .await
    .unwrap();
    assert_eq!(outcome, StepOutcome::Passed);

    let after_arg = HookArg {
      name: "s".into(),
      uri: "a.feature".into(),
      status: Some("PASSED".into()),
      duration_ns: Some(1_500_000_000),
      ..HookArg::default()
    };
    assert_eq!(
      invoke_hook(&vm, 2, Some(&after_arg), &bundle.module_name)
        .await
        .unwrap(),
      StepOutcome::Passed
    );

    let atts = end_scenario(&vm).await.unwrap();
    assert_eq!(atts.len(), 3);
    assert_eq!(atts[0].file_name.as_deref(), Some("note.txt"));
    assert_eq!(atts[1].media_type, "text/uri-list");
    assert_eq!(atts[1].file_name.as_deref(), Some("docs"));
    assert_eq!(atts[1].bytes, b"https://example.com");
    let payload: serde_json::Value = serde_json::from_slice(&atts[2].bytes).unwrap();
    assert_eq!(payload["coord"], serde_json::json!({ "x": 20, "y": 30 }));
    assert_eq!(payload["rh"], serde_json::json!({ "k": "v" }));
    assert_eq!(payload["hadAttachInCtor"], true);
    assert_eq!(payload["hadLinkInCtor"], true);
    assert_eq!(payload["wrappedCount"], 3);
    assert_eq!(
      payload["lastStepHook"],
      "Given case insensitive|step-0|case insensitive"
    );
  }

  #[tokio::test]
  async fn skip_and_timeout_seeding_work_in_sync_async_steps_and_hooks() {
    let src = r"
      import { Given, Before, setDefaultTimeout } from '@cucumber/cucumber';
      Before(function () { this.skip(); });
      Given('sync test skip', function ({ testInfo }) { testInfo.skip(true, 'nope'); });
      Given('hook pending', function () { return 'pending'; });
    ";
    let (session, bundle) = bdd_session_from_source(src).await;
    let vm = session.vm_handle();
    set_default_timeout_if_unset(&vm, 12345).await.unwrap();
    assert_eq!(collect_registry(&vm).await.unwrap().default_timeout_ms, 12345);

    begin_scenario(
      &vm,
      ScenarioSpec {
        world: TestWorldData::default(),
        parameters: serde_json::Value::Null,
        fixture_set: 0,
        requested: vec![],
        source_label: bundle.module_name.clone(),
      },
      dummy_bridge(&session, &bundle),
    )
    .await
    .unwrap();

    assert_eq!(
      invoke_hook(&vm, 0, None, &bundle.module_name).await.unwrap(),
      StepOutcome::Skipped
    );
    assert_eq!(
      invoke_step(&vm, 0, vec![], None, None, None, bundle.module_name.clone())
        .await
        .unwrap(),
      StepOutcome::Skipped
    );
    assert_eq!(
      invoke_step(&vm, 1, vec![], None, None, None, bundle.module_name.clone())
        .await
        .unwrap(),
      StepOutcome::Pending
    );
    let _ = end_scenario(&vm).await.unwrap();
  }
}
