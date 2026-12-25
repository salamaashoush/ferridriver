//! The registered steps, hooks and parameter types, for the runner.

use rquickjs::{Ctx, Function, Object, Persistent, Value};

use super::registrars::extract_regexp_pattern;
use crate::bindings::registry::{ParamTypeReg, throw_script_error, with_registry};
use crate::error::ScriptError;

fn extract_param_regexp(ctx: &Ctx<'_>, rx_val: &Value<'_>) -> rquickjs::Result<Vec<String>> {
  if let Some(s) = rx_val.as_string() {
    return s
      .to_string()
      .map(|s| vec![s])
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
    return Ok(parts);
  }
  if let Some(o) = rx_val.as_object()
    && let Some(src) = extract_regexp_pattern(o)
  {
    return Ok(vec![src]);
  }
  Err(throw_script_error(
    ctx,
    &ScriptError::internal("parameter type regexp must be string, RegExp, or Array<string | RegExp>".to_string()),
  ))
}

/// `defineParameterType({ name, regexp, transformer? })`.
pub(super) fn make_define_parameter_type_fn<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Function<'js>> {
  Function::new(ctx.clone(), |def: Object<'_>| -> rquickjs::Result<()> {
    let ctx = def.ctx().clone();
    let name: String = def
      .get("name")
      .map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?;
    let rx_val: Value<'_> = def
      .get("regexp")
      .map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?;
    let regexps = extract_param_regexp(&ctx, &rx_val)?;
    let flag = |name: &str| def.get::<_, Option<bool>>(name).ok().flatten();
    let use_for_snippets = flag("useForSnippets").unwrap_or(true);
    let prefer_for_regexp_match = flag("preferForRegexpMatch").unwrap_or(false);
    let transformer = def
      .get::<_, Value<'_>>("transformer")
      .ok()
      .and_then(|v| v.as_function().cloned())
      .map(|f| Persistent::save(&ctx, f));
    with_registry(&ctx, |reg| {
      reg.param_types.push(ParamTypeReg {
        name,
        regexps,
        use_for_snippets,
        prefer_for_regexp_match,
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
  pub regexps: Vec<String>,
  pub use_for_snippets: bool,
  pub prefer_for_regexp_match: bool,
}

#[derive(Debug, Clone)]
pub struct CollectedRegistry {
  pub default_timeout_ms: u64,
  pub steps: Vec<CollectedStep>,
  pub hooks: Vec<CollectedHook>,
  pub param_types: Vec<CollectedParamType>,
  /// Where what steps and hooks attach is taken from.
  pub attachments: crate::bindings::registry::AttachmentQueue,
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
      attachments: reg.attachments.clone(),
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
          regexps: p.regexps.clone(),
          use_for_snippets: p.use_for_snippets,
          prefer_for_regexp_match: p.prefer_for_regexp_match,
        })
        .collect(),
    })
  })
  .await?
}
