//! Calls the definition of a step or hook.

use rquickjs::class::Class;
use rquickjs::function::Args;
use rquickjs::{CatchResultExt, Ctx, Function, Object, Persistent, Value};

use super::data_table::DataTableJs;
use super::world::update_current_step;
use crate::bindings::registry::with_registry;
use crate::bindings::test::TEST_SKIP_SENTINEL;
use crate::engine::caught_to_script_error;
use crate::error::ScriptError;

/// Thrown by `this.skip()`; recognised in [`invoke_step`] and [`invoke_hook`]
/// and mapped to `StepOutcome::Skipped` (cucumber aborts on throw).
pub(super) const SKIP_SENTINEL: &str = "__ferri_skip__";

fn is_skip_error(message: &str) -> bool {
  message.contains(SKIP_SENTINEL) || message.contains(TEST_SKIP_SENTINEL)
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

/// What is written under a step.
#[derive(Debug, Clone)]
pub enum BlockArg {
  Table(Vec<Vec<String>>),
  DocString(String),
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
  /// The digits of a `BigInt`.
  BigInt(String),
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
  let fut = crate::bindings::test::until_interrupted(ctx, mp.into_future::<Value<'js>>());
  let awaited = match timeout_ms {
    Some(t) => match ferridriver::pause::run_within(std::time::Duration::from_millis(t), fut).await {
      Ok(r) => r?,
      Err(_) => return Err(ScriptError::timeout(t, t)),
    },
    None => fut.await?,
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
  blocks: Vec<BlockArg>,
  step_title: Option<String>,
  source: String,
) -> Result<StepOutcome, ScriptError> {
  crate::vm_with!(vm => |ctx| {
    let cucumber_arity = params.len() + blocks.len();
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
        JsArg::BigInt(digits) => {
          let big: Function<'_> = ctx.globals().get("BigInt").map_err(map_err)?;
          let big: Value<'_> = big.call((digits.as_str(),)).map_err(map_err)?;
          args.push_arg(big).map_err(map_err)?;
        },
        JsArg::Custom { type_name, groups } => {
          push_custom_arg(&ctx, &world_obj, &mut args, type_name, groups, &source).await?;
        },
        JsArg::Null => args.push_arg(Value::new_null(ctx.clone())).map_err(map_err)?,
      }
    }
    for block in blocks {
      match block {
        BlockArg::Table(rows) => {
          let table = Class::instance(ctx.clone(), DataTableJs { rows }).map_err(map_err)?;
          args.push_arg(table).map_err(map_err)?;
        },
        BlockArg::DocString(text) => args.push_arg(text).map_err(map_err)?,
      }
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
