//! `QuickJS` bindings for the `expect` API — built directly on
//! [`ferrijs_testjs::expect_api`] for all Jest-style value matchers, live
//! value inspection, asymmetric matchers, `expect.extend`, `mergeExpects`,
//! `expect.poll`, `toThrow`, `toPass`, and `.resolves`/`.rejects`, with
//! ferridriver's browser web-first, snapshot, and `APIResponse` matchers
//! layered onto `Expect.prototype`.

use std::sync::Arc;
use std::time::Duration;

use ferridriver::Page;
use ferridriver::http_client::HttpResponse;
use ferridriver::locator::Locator;
use ferridriver_expect::{AssertionFailure, StringOrRegex};
use ferrijs_testjs::expect_api::{
  CallStack, ExpectConfig, ExpectHost, SnapshotName, SnapshotValue, StepOutcome, StepSpec, ToPassConfig, report,
};
use rquickjs::{Class, Ctx, Object, Value};
use serde_json::Value as JsonValue;

use crate::bindings::convert::{serde_from_js, type_error};
use crate::bindings::http_client::HttpResponseJs;
use crate::bindings::locator::LocatorJs;
use crate::bindings::page::PageJs;

mod matchers;

pub use ferrijs_testjs::expect_api::{ExpectJs, ExpectPollJs, merge_expects};

// ── ExpectHost adapter over ferridriver-test's TestHostBridge ────────

struct BridgeExpectHost(Arc<dyn ferridriver_test::host::TestHostBridge>);

impl ExpectHost for BridgeExpectHost {
  fn record_soft_error(&self, message: String, diff: Option<String>, error_context: Option<String>) {
    self.0.record_soft_error(message, diff, error_context);
  }

  fn errors(&self) -> Vec<String> {
    self.0.errors().into_iter().map(|error| error.message).collect()
  }

  fn open_step_now(&self, spec: StepSpec, nests: bool) -> Option<String> {
    self.0.open_step_now(spec, nests)
  }

  fn close_step_now(&self, step_id: &str, outcome: StepOutcome) {
    self.0.close_step_now(step_id, outcome);
  }

  fn match_value_snapshot(&self, received: SnapshotValue, name: SnapshotName, is_not: bool) -> Result<(), String> {
    let received = match received {
      SnapshotValue::Text(s) => ferridriver_test::snapshot::SnapshotValue::Text(s),
      SnapshotValue::Bytes(b) => ferridriver_test::snapshot::SnapshotValue::Bytes(b),
    };
    self.0.match_value_snapshot(
      received,
      name,
      serde_json::Value::Object(serde_json::Map::new()),
      is_not,
    )
  }
}

/// Publish the running test's resolved `expect` block to `ferrijs-testjs`.
pub(crate) fn set_expect_defaults(ctx: &Ctx<'_>, expect: &ferridriver_config::test::ExpectConfig) {
  let core = Arc::new(ExpectConfig {
    timeout: expect.timeout,
    to_pass: ToPassConfig {
      timeout: expect.to_pass.timeout,
      intervals: expect.to_pass.intervals.clone(),
    },
  });
  ferrijs_testjs::expect_api::set_expect_defaults(ctx, core);
}

/// Install or clear ferridriver's [`TestHostBridge`] as the active [`ExpectHost`].
pub(crate) fn set_expect_bridge(ctx: &Ctx<'_>, bridge: Option<Arc<dyn ferridriver_test::host::TestHostBridge>>) {
  let host = bridge.map(|b| Arc::new(BridgeExpectHost(b)) as Arc<dyn ExpectHost>);
  ferrijs_testjs::expect_api::set_expect_host(ctx, host);
}

/// Install the `expect` global and `mergeExpects`, plus ferridriver's
/// web-first, snapshot, and `APIResponse` matchers on `Expect.prototype`.
///
/// # Errors
///
/// When defining the classes, installing matchers, or mirroring globals fails.
pub fn install_expect(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
  ferrijs_testjs::expect_api::install_expect_core(ctx)?;
  ferrijs_testjs::expect_api::set_subject_subtitle(ctx, locator_subtitle);
  ferrijs_testjs::expect_api::install_prototype_matchers(ctx, |proto| matchers::install_web_matchers(ctx, proto))?;
  crate::bindings::abort::wrap_class::<ExpectJs>(ctx)?;
  // Alias `toThrowError` directly onto `Expect.prototype` after `wrap_class`
  // so it reuses the exact same step- and abort-wrapped `toThrow` function
  // without double-wrapping, and guard `expect.extend` so overriding
  // `toThrowError` stays scoped to the returned derived `expect` (matching
  // all built-ins in `ferrijs-expect::BUILTIN_MATCHER_NAMES`).
  if let Some(proto) = Class::<ExpectJs>::prototype(ctx)? {
    let to_throw: Value<'_> = proto.get("toThrow")?;
    proto.set("toThrowError", to_throw)?;
  }
  ctx.eval::<(), _>(
    r"(() => {
      if (typeof expect !== 'function' || typeof expect.extend !== 'function') return;
      const origExtend = expect.extend;
      expect.extend = function extendWithThrowErrorAlias(matchers) {
        if (!matchers || typeof matchers !== 'object' || !Object.prototype.hasOwnProperty.call(matchers, 'toThrowError')) {
          return origExtend.call(this, matchers);
        }
        const customFn = matchers.toThrowError;
        const rest = Object.assign({}, matchers);
        delete rest.toThrowError;
        const derived = origExtend.call(this, rest);
        if (typeof customFn !== 'function') return derived;
        const wrap = (fn) => {
          const wrapped = function (...args) {
            const inst = fn.apply(this, args);
            if (inst && typeof inst === 'object') {
              Object.defineProperty(inst, 'toThrowError', {
                value: function (...mArgs) {
                  const res = customFn.call({ isNot: false }, args[0], ...mArgs);
                  if (res && typeof res.then === 'function') {
                    return res.then((r) => {
                      if (r && !r.pass) throw new Error(typeof r.message === 'function' ? r.message() : 'toThrowError failed');
                    });
                  }
                  if (res && !res.pass) throw new Error(typeof res.message === 'function' ? res.message() : 'toThrowError failed');
                },
                configurable: true,
                writable: true,
              });
            }
            return inst;
          };
          Object.setPrototypeOf(wrapped, Object.getPrototypeOf(fn));
          for (const k of Object.getOwnPropertyNames(fn)) {
            if (k === 'length' || k === 'name' || k === 'prototype') continue;
            const d = Object.getOwnPropertyDescriptor(fn, k);
            if (d) Object.defineProperty(wrapped, k, d);
          }
          return wrapped;
        };
        return wrap(derived);
      };
    })()",
  )?;
  crate::bindings::runtime::mirror_global(ctx, "expect")?;
  crate::bindings::runtime::mirror_global(ctx, "mergeExpects")?;
  Ok(())
}

fn locator_subtitle(_ctx: &Ctx<'_>, value: &Value<'_>) -> Option<String> {
  Class::<LocatorJs>::from_value(value)
    .ok()
    .map(|c| ferridriver::locator_generator::as_locator_description(c.borrow().inner_ref().selector()))
}

/// Strip leading `QuickJS` synthetic wrapper frames (`eval_script`, `<eval>`,
/// `<input>`) introduced by `abort.rs` and `MATCHER_STEPS` so async matcher
/// failures point straight at the caller's line.
fn strip_synthetic_frames(stack: &str) -> String {
  let kept: Vec<&str> = stack
    .lines()
    .filter(|line| {
      let trimmed = line.trim();
      !trimmed.contains("(eval_script:")
        && !trimmed.starts_with("at eval_script:")
        && !trimmed.contains("(<eval>:")
        && !trimmed.contains("(<input>:")
    })
    .collect();
  if kept.is_empty() {
    stack.to_string()
  } else {
    kept.join("\n")
  }
}

// ── Shared helpers for web-first matchers ────────────────────────────

/// Owned snapshot of an [`ExpectJs`] assertion's state so async web-first
/// matchers never hold a `Class<ExpectJs>` borrow across `.await`.
pub(super) struct WebExpectState {
  pub(super) timeout: Duration,
  pub(super) is_not: bool,
  pub(super) is_soft: bool,
  pub(super) message: Option<String>,
  pub(super) stack: Option<String>,
}

impl WebExpectState {
  pub(super) fn from_expect(expect: &ExpectJs, opts: Option<&Object<'_>>, call_stack: &CallStack) -> Self {
    Self {
      timeout: expect.timeout_for_call(opts),
      is_not: expect.is_not(),
      is_soft: expect.is_soft(),
      message: expect.message().map(str::to_string),
      stack: expect
        .stack()
        .map(strip_synthetic_frames)
        .or_else(|| call_stack.as_deref().map(strip_synthetic_frames)),
    }
  }

  pub(super) fn build<'a, T>(&self, subject: &'a T) -> ferridriver_expect::Expect<&'a T> {
    let mut e = ferridriver_expect::expect_configured(subject, self.timeout);
    if self.is_not {
      e = e.not();
    }
    if self.is_soft {
      e = e.soft();
    }
    if let Some(m) = &self.message {
      e = e.with_message(m.clone());
    }
    e
  }

  pub(super) fn fail(&self, ctx: &Ctx<'_>, err: AssertionFailure) -> rquickjs::Result<()> {
    report(ctx, err, self.stack.as_deref())
  }
}

pub(super) fn wrong_receiver(ctx: &Ctx<'_>, expect: &ExpectJs, matcher: &'static str, wanted: &str) -> rquickjs::Error {
  let received = expect.describe_subject(ctx);
  crate::bindings::convert::throw_named(
    ctx,
    "Error",
    format!("{matcher} can be only used with {wanted} object, was called with {received}"),
  )
}

pub(super) fn locator_target(ctx: &Ctx<'_>, expect: &ExpectJs, matcher: &'static str) -> rquickjs::Result<Locator> {
  let val = expect.subject_value(ctx)?;
  if let Ok(class) = Class::<LocatorJs>::from_value(&val) {
    return Ok(class.borrow().inner_ref().clone());
  }
  Err(wrong_receiver(ctx, expect, matcher, "Locator"))
}

pub(super) fn page_target(ctx: &Ctx<'_>, expect: &ExpectJs, matcher: &'static str) -> rquickjs::Result<Page> {
  let val = expect.subject_value(ctx)?;
  if let Ok(class) = Class::<PageJs>::from_value(&val) {
    return Ok(class.borrow().page().clone());
  }
  Err(wrong_receiver(ctx, expect, matcher, "Page"))
}

pub(super) fn api_response_target(
  ctx: &Ctx<'_>,
  expect: &ExpectJs,
  matcher: &'static str,
) -> rquickjs::Result<HttpResponse> {
  let val = expect.subject_value(ctx)?;
  if let Ok(class) = Class::<HttpResponseJs>::from_value(&val) {
    return Ok(class.borrow().inner_clone());
  }
  Err(wrong_receiver(ctx, expect, matcher, "APIResponse"))
}

pub(super) fn snapshot_target(
  ctx: &Ctx<'_>,
  expect: &ExpectJs,
  matcher: &'static str,
) -> rquickjs::Result<ferridriver_test::host::SnapshotTarget> {
  use ferridriver_test::host::SnapshotTarget;
  let val = expect.subject_value(ctx)?;
  if let Ok(class) = Class::<LocatorJs>::from_value(&val) {
    return Ok(SnapshotTarget::Locator(class.borrow().inner_ref().clone()));
  }
  if let Ok(class) = Class::<PageJs>::from_value(&val) {
    return Ok(SnapshotTarget::Page(class.borrow().page().clone()));
  }
  if Class::<HttpResponseJs>::from_value(&val).is_ok() {
    return Err(unsupported_snapshot_subject(ctx, matcher));
  }
  match serde_from_js(ctx, val) {
    Ok(JsonValue::String(s)) => Ok(SnapshotTarget::Value(s)),
    Ok(other) => Ok(SnapshotTarget::Value(other.to_string())),
    Err(_) => Err(unsupported_snapshot_subject(ctx, matcher)),
  }
}

pub(super) fn unsupported_snapshot_subject(ctx: &Ctx<'_>, matcher: &'static str) -> rquickjs::Error {
  type_error(
    ctx,
    format!("expect.{matcher}: snapshot matchers apply to a locator, a page, or a serializable value"),
  )
}

pub(super) fn snapshot_name_and_options<'js>(
  ctx: &Ctx<'js>,
  name_or_options: Option<Value<'js>>,
  options: Option<Value<'js>>,
) -> rquickjs::Result<(ferridriver_test::snapshot_path::SnapshotName, JsonValue)> {
  use ferridriver_test::snapshot_path::SnapshotName;
  let as_name = |value: &Value<'js>| -> rquickjs::Result<Option<SnapshotName>> {
    if let Some(s) = value.as_string() {
      return Ok(Some(SnapshotName::One(s.to_string()?)));
    }
    if let Some(array) = value.as_array() {
      let parts = array.iter::<String>().collect::<rquickjs::Result<Vec<_>>>()?;
      return Ok(Some(SnapshotName::Segments(parts)));
    }
    Ok(None)
  };
  let to_json = |value: Option<Value<'js>>| -> rquickjs::Result<JsonValue> {
    match value {
      Some(v) if !v.is_undefined() && !v.is_null() => serde_from_js(ctx, v),
      _ => Ok(JsonValue::Object(serde_json::Map::new())),
    }
  };
  match name_or_options {
    Some(value) if value.as_string().is_some() || value.as_array().is_some() => {
      let name = as_name(&value)?.unwrap_or(SnapshotName::Anonymous);
      Ok((name, to_json(options)?))
    },
    Some(value) if value.as_object().is_some() => {
      let name = match value.as_object().map(|o| o.get::<_, Value<'js>>("name")).transpose()? {
        Some(n) if !n.is_undefined() => as_name(&n)?.unwrap_or(SnapshotName::Anonymous),
        _ => SnapshotName::Anonymous,
      };
      let mut bag = to_json(Some(value))?;
      if let Some(map) = bag.as_object_mut() {
        map.remove("name");
      }
      Ok((name, bag))
    },
    _ => Ok((SnapshotName::Anonymous, to_json(options)?)),
  }
}

pub(super) fn snapshot_failure(
  ctx: &Ctx<'_>,
  is_soft: bool,
  message: String,
  stack: Option<&str>,
) -> rquickjs::Result<()> {
  report(ctx, AssertionFailure::new(message, None).with_soft(is_soft), stack)
}

pub(super) fn mask_selectors<'js>(obj: &Object<'js>) -> rquickjs::Result<Option<Vec<JsonValue>>> {
  let v: Value<'js> = obj.get("mask")?;
  if v.is_undefined() || v.is_null() {
    return Ok(None);
  }
  let arr = v.into_array().ok_or_else(|| {
    type_error(
      obj.ctx(),
      "toHaveScreenshot options: mask: expected an array of Locator",
    )
  })?;
  let mut out = Vec::with_capacity(arr.len());
  for item in arr.iter::<Value<'js>>() {
    let item = item?;
    if let Some(s) = item.as_string() {
      out.push(JsonValue::String(s.to_string()?));
    } else if let Ok(class) = Class::<LocatorJs>::from_value(&item) {
      out.push(JsonValue::String(class.borrow().inner_ref().selector().to_string()));
    } else {
      return Err(type_error(
        obj.ctx(),
        "toHaveScreenshot options: mask: each mask entry must be a Locator or a selector string",
      ));
    }
  }
  Ok(Some(out))
}

pub(super) fn bool_field(obj: Option<&Object<'_>>, key: &str) -> Option<bool> {
  obj?.get::<_, Value<'_>>(key).ok()?.as_bool()
}

pub(super) fn f64_field(obj: Option<&Object<'_>>, key: &str) -> Option<f64> {
  let v = obj?.get::<_, Value<'_>>(key).ok()?;
  v.as_number().or_else(|| v.as_int().map(f64::from))
}

pub(super) fn is_string_or_regex(value: &Value<'_>) -> bool {
  if value.as_string().is_some() {
    return true;
  }
  value.as_object().is_some_and(|obj| {
    let src = obj.get::<_, Value<'_>>("source").ok();
    let flags = obj.get::<_, Value<'_>>("flags").ok();
    matches!((src, flags), (Some(s), Some(f)) if s.as_string().is_some() && f.as_string().is_some())
  })
}

pub(super) fn text_match_options(obj: Option<&Object<'_>>) -> ferridriver_expect::TextMatchOptions {
  ferridriver_expect::TextMatchOptions {
    ignore_case: bool_field(obj, "ignoreCase").unwrap_or(false),
    use_inner_text: bool_field(obj, "useInnerText").unwrap_or(false),
  }
}

pub(super) fn parse_string_or_regex_array<'js>(
  ctx: &Ctx<'js>,
  value: &Value<'js>,
) -> rquickjs::Result<Option<Vec<StringOrRegex>>> {
  let Some(arr) = value.as_array() else {
    return Ok(None);
  };
  let mut out = Vec::with_capacity(arr.len());
  for item in arr.iter::<Value<'js>>() {
    out.push(ferrijs_testjs::expect_api::parse_string_or_regex(ctx, &item?)?);
  }
  Ok(Some(out))
}

pub(super) use ferrijs_testjs::expect_api::{
  opts_obj as web_opts_obj, parse_string_or_regex as web_parse_string_or_regex, u64_field as web_u64_field,
};

#[cfg(test)]
mod tests {
  #[test]
  fn prototype_matchers_match_core_builtin_list() {
    let rt = rquickjs::Runtime::new().expect("runtime");
    let ctx = rquickjs::Context::full(&rt).expect("context");
    ctx.with(|ctx| {
      crate::bindings::runtime::ensure_ferridriver(&ctx).expect("install runtime");
      super::install_expect(&ctx).expect("install expect");
      let shipped: Vec<String> = ctx
        .eval(
          "(() => { const proto = Object.getPrototypeOf(expect(1)); \
           return Object.getOwnPropertyNames(proto).filter(n => n.startsWith('to')).sort(); })()",
        )
        .expect("eval shipped matchers");
      let mut expected: Vec<String> = ferridriver_expect::BUILTIN_MATCHER_NAMES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
      if !expected.iter().any(|name| name == "toThrowError") {
        expected.push("toThrowError".to_string());
        expected.sort();
      }
      assert_eq!(shipped, expected);
    });
  }

  #[tokio::test]
  async fn to_throw_error_aliases_to_throw_including_not() {
    let dir = tempfile::tempdir().expect("tempdir");
    let run_ctx = crate::engine::RunContext {
      vars: std::sync::Arc::new(crate::vars::InMemoryVars::new()),
      script_root: dir.path().to_path_buf(),
      artifacts: None,
      page: None,
      browser_context: None,
      request: None,
      browser: None,
      extensions: Vec::new(),
      host: crate::engine::ExtensionHost::Test,
      caps: crate::engine::ScriptCaps::default(),
      session: None,
    };
    let session = crate::engine::Session::create(crate::engine::ScriptEngineConfig::default(), &run_ctx)
      .await
      .expect("create session");
    let run = session
      .execute(
        r"
const e = expect(() => {});
if (e.toThrowError !== e.toThrow) throw new Error('expected exact alias');

await expect(() => { throw new Error('boom'); }).toThrowError();
await expect(() => { throw new Error('boom'); }).toThrowError('boom');
await expect(() => { throw new Error('boom'); }).toThrowError(/bo+m/);
await expect(() => { throw new TypeError('bad type'); }).toThrowError(TypeError);
await expect(async () => { throw new Error('async boom'); }).toThrowError('async boom');

await expect(() => 'ok').not.toThrowError();
await expect(() => { throw new Error('alpha'); }).not.toThrowError('beta');

let threwOnNoThrow = false;
try {
  await expect(() => 'ok').toThrowError();
} catch {
  threwOnNoThrow = true;
}
if (!threwOnNoThrow) throw new Error('expected toThrowError to fail when fn does not throw');

let threwOnNegatedMatch = false;
try {
  await expect(() => { throw new Error('boom'); }).not.toThrowError('boom');
} catch {
  threwOnNegatedMatch = true;
}
if (!threwOnNegatedMatch) throw new Error('expected not.toThrowError to fail when matching error is thrown');

return true;
",
        &[],
        crate::engine::RunOptions::default(),
        &run_ctx,
      )
      .await;
    match run.result.outcome {
      crate::result::Outcome::Ok { success } => assert_eq!(success.value, serde_json::json!(true)),
      crate::result::Outcome::Error { error } => panic!("toThrowError checks failed: {error}"),
    }
  }
}
