//! The shared, context-owned **extension registry**: the single table
//! every contribution kind lands in while a bundled extension module
//! evaluates, plus the native `defineTool` / `tool` contribution point
//! and the MCP-host read-back/dispatch views. Cucumber's contribution
//! surface (`Given`/`When`/`Then`/hooks/param types) lives in
//! [`super::bdd`]; the `tools.<name>` dispatch surface lives in
//! [`super::extensions`]. Both operate on the registry defined here.

use std::cell::RefCell;

use rquickjs::function::Rest;
use rquickjs::{Ctx, Function, JsLifetime, Object, Persistent, Value, function::Constructor};

use crate::bindings::convert::serde_from_js;
use crate::error::ScriptError;

use super::bdd::StepKind;

/// One MCP tool contribution. The handler is kept as a `Persistent`
/// function and called back natively by the `tools.<name>` dispatch in
/// `extensions.rs` — exactly the mechanism BDD steps use, no synthesized
/// JS dispatch.
pub(crate) struct ToolReg {
  pub(crate) name: String,
  pub(crate) title: Option<String>,
  pub(crate) description: Option<String>,
  pub(crate) input_schema: Option<serde_json::Value>,
  /// JSON Schema for the handler's return value. Surfaced as the
  /// promoted tool's `outputSchema` and validated by the MCP layer.
  pub(crate) output_schema: Option<serde_json::Value>,
  /// MCP tool annotations (`readOnlyHint`, `destructiveHint`, ...),
  /// kept opaque here — the MCP layer types and surfaces them.
  pub(crate) annotations: Option<serde_json::Value>,
  pub(crate) expose_as_mcp_tool: bool,
  /// `Arc` so per-call dispatch is a refcount bump, not a deep clone of
  /// the command map / host list on every `tools.<name>()` invocation.
  pub(crate) allowed_commands: std::sync::Arc<std::collections::BTreeMap<String, crate::command_spec::CommandSpec>>,
  /// Effective `allow.net` after the operator ceiling: `None` ⇒
  /// unrestricted, `Some(list)` ⇒ default-deny allow-list (an empty
  /// list denies every host).
  pub(crate) allowed_net: Option<std::sync::Arc<[String]>>,
  pub(crate) declared_net: Vec<String>,
  /// Per-tool handler timeout (ms) from the manifest `timeoutMs`. `None`
  /// ⇒ no independent bound (the session wall-clock still applies).
  /// Enforced natively in `extensions::dispatch_tool`.
  pub(crate) timeout_ms: Option<u64>,
  pub(crate) handler: Persistent<Function<'static>>,
}

/// One Cucumber attachment produced by `this.attach(...)` /
/// `this.log(...)` during a scenario. Drained by the BDD layer into the
/// test result so the messages / HTML / Allure reporters surface it
/// (screenshot- and text-on-failure).
#[derive(Debug, Clone)]
pub struct ScriptAttachment {
  pub media_type: String,
  pub bytes: Vec<u8>,
  pub file_name: Option<String>,
}

/// What steps and hooks attached and nobody has taken yet. The host shares it
/// with the VM, so that it can take what a step attached without asking.
#[derive(Debug, Clone, Default)]
pub struct AttachmentQueue(std::sync::Arc<std::sync::Mutex<Vec<ScriptAttachment>>>);

impl AttachmentQueue {
  pub(crate) fn push(&self, attachment: ScriptAttachment) {
    let mut queue = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    queue.push(attachment);
  }

  #[must_use]
  pub fn take(&self) -> Vec<ScriptAttachment> {
    let mut queue = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    std::mem::take(&mut *queue)
  }
}

/// Rust-side **extension registry**: the single context-owned table that
/// every contribution kind lands in. Cucumber `Given`/`When`/`Then`/
/// hooks/param-types AND MCP `defineTool`/legacy-`exports` tools register
/// here while the user's bundled module evaluates. Hosts read back the
/// kinds they care about (`collect_registry` for BDD, [`tools_snapshot`]
/// for MCP) and dispatch handlers natively ([`invoke_step`], the
/// `tools.<name>` dispatch in `extensions.rs`). No `globalThis.__*`, no
/// synthesized JS.
#[derive(Default)]
pub(crate) struct ExtensionRegistry {
  pub(crate) steps: Vec<StepReg>,
  pub(crate) hooks: Vec<HookReg>,
  pub(crate) param_types: Vec<ParamTypeReg>,
  pub(crate) tools: Vec<ToolReg>,
  /// Attachments queued by the running scenario's `this.attach`/`log`/`link`.
  /// Drained per scenario by the BDD layer; cleared by `begin_scenario`.
  pub(crate) attachments: AttachmentQueue,
  pub(crate) default_timeout_ms: u64,
  /// Set when the suite explicitly called `setDefaultTimeout(...)`, so
  /// config-level `--step-timeout` seeding will not overwrite it.
  pub(crate) default_timeout_explicit: bool,
  /// `setDefinitionFunctionWrapper(fn)` — wraps every step and hook body
  /// (cross-cut: retry/trace/log). Applied in [`invoke_step`] and [`invoke_hook`].
  pub(crate) def_fn_wrapper: Option<Persistent<Function<'static>>>,
  pub(crate) world_ctor: Option<Persistent<Constructor<'static>>>,
  pub(crate) current_world: Option<Persistent<Object<'static>>>,
  /// Per-VM cached `attach`, `log`, `link`, `skip` functions installed on
  /// every scenario's World object (built once per VM rather than per scenario).
  pub(crate) cached_attach: Option<Persistent<Function<'static>>>,
  pub(crate) cached_log: Option<Persistent<Function<'static>>>,
  pub(crate) cached_link: Option<Persistent<Function<'static>>>,
  pub(crate) cached_skip: Option<Persistent<Function<'static>>>,
  /// `defineDefaults(defaults)` payloads, in the order the packages
  /// were loaded. Read by the extraction pass and folded UNDER every
  /// config layer; never consumed by a live session.
  pub(crate) defaults: Vec<serde_json::Value>,
}

pub(crate) struct StepReg {
  pub(crate) kind: StepKind,
  pub(crate) pattern: String,
  pub(crate) is_regex: bool,
  pub(crate) func: Persistent<Function<'static>>,
  /// Per-step `{ timeout }` (ms) from `Given(pat, { timeout }, fn)`.
  /// `None` ⇒ the registry default. Enforced in [`invoke_step`].
  pub(crate) timeout_ms: Option<u64>,
  /// The fixture set this step resolves its first parameter from, when
  /// it was registered through `bindSteps(test)` / `createBdd(test)`.
  /// `None` ⇒ the ambient `Given`/`When`/`Then`, which resolve from the base chain.
  pub(crate) fixture_set: Option<usize>,
  /// Optional `playwright-bdd` `createBdd(test, { worldFixture })` fixture name.
  /// When set, `this` is bound to `world[worldFixture]` and cucumber positional
  /// arguments are passed without a leading fixtures object.
  pub(crate) world_fixture: Option<String>,
  /// Fixture names destructured from the body's first parameter.
  /// `None` when that parameter is a plain identifier (the cucumber
  /// World style) or a rest pattern, which names nothing resolvable.
  pub(crate) requested: Option<Vec<String>>,
  /// The body's declared parameter count (`fn.length`), which decides
  /// whether it takes the World first or cucumber-js's bare arguments.
  pub(crate) arity: usize,
  /// Bundled JS call-site file captured at registration time.
  pub(crate) file: Option<String>,
  /// Bundled JS call-site 1-based line captured at registration time.
  pub(crate) line: u32,
}

pub(crate) struct HookReg {
  pub(crate) kind: String,
  pub(crate) name: Option<String>,
  pub(crate) order: Option<i32>,
  pub(crate) tags: Option<String>,
  pub(crate) func: Persistent<Function<'static>>,
  /// Per-hook `{ timeout }` (ms). `None` ⇒ registry default.
  pub(crate) timeout_ms: Option<u64>,
  /// The fixture set a `bindSteps(test)` / `createBdd(test)` hook resolves from.
  pub(crate) fixture_set: Option<usize>,
  /// Optional `playwright-bdd` `createBdd(test, { worldFixture })` fixture name.
  pub(crate) world_fixture: Option<String>,
  /// Fixture names destructured from the body's first parameter (see
  /// [`StepReg::requested`]).
  pub(crate) requested: Option<Vec<String>>,
  /// See [`StepReg::arity`].
  pub(crate) arity: usize,
  /// Bundled JS call-site file captured at registration time.
  pub(crate) file: Option<String>,
  /// Bundled JS call-site 1-based line captured at registration time.
  pub(crate) line: u32,
}

pub(crate) struct ParamTypeReg {
  pub(crate) name: String,
  pub(crate) regexps: Vec<String>,
  pub(crate) use_for_snippets: bool,
  pub(crate) prefer_for_regexp_match: bool,
  /// Optional `transformer` fn from `defineParameterType`. Applied to
  /// the matched text in [`invoke_step`] so the step receives a typed
  /// value (cucumber-js parity).
  pub(crate) transformer: Option<Persistent<Function<'static>>>,
}

/// Operator extension-policy ceiling for this VM, stored as context
/// userdata at `Session::create`. [`register_tool`] intersects every
/// declared manifest with it, so the `ToolReg` a session dispatches
/// from already carries the effective grants. Declared hosts are retained
/// separately so extraction can report permissions removed by the ceiling.
#[derive(JsLifetime)]
pub(crate) struct ExtensionPolicyUd(pub(crate) ferridriver_config::ExtensionPolicyConfig);

/// The effective `allow.net` for a declared list under the operator
/// ceiling. `None` ⇒ unrestricted; `Some` ⇒ default-deny allow-list.
///
/// - no ceiling: declared semantics unchanged (empty = unrestricted).
/// - ceiling + no declaration: the tool gets exactly the ceiling
///   (operator flips undeclared tools to default-deny).
/// - ceiling + declaration: only declared entries the ceiling subsumes
///   survive (an explicit empty result denies every host).
fn effective_net(declared: Vec<String>, ceiling: Option<&[String]>) -> Option<std::sync::Arc<[String]>> {
  match (ceiling, declared.is_empty()) {
    (None, true) => None,
    (None, false) => Some(std::sync::Arc::from(declared)),
    (Some(c), true) => Some(std::sync::Arc::from(c.to_vec())),
    (Some(c), false) => Some(std::sync::Arc::from(
      declared
        .into_iter()
        .filter(|d| net_entry_subsumed(d, c))
        .collect::<Vec<_>>(),
    )),
  }
}

/// Whether one manifest `allow.net` entry lies within the ceiling. An
/// exact host is subsumed when the ceiling would allow it as a request
/// host; a wildcard `*.suffix` only when a ceiling wildcard's domain
/// space contains its whole space (an exact ceiling entry can never
/// subsume a wildcard).
#[must_use]
pub fn net_entry_subsumed(entry: &str, ceiling: &[String]) -> bool {
  if let Some(suffix) = entry.strip_prefix("*.") {
    ceiling.iter().any(|c| {
      c.strip_prefix("*.")
        .is_some_and(|cs| suffix == cs || suffix.ends_with(&format!(".{cs}")))
    })
  } else {
    crate::bindings::net_policy::host_allowed(entry, ceiling)
  }
}

/// Enforce the operator commands ceiling on a tool's declared command
/// map. A violation fails the whole registration (the extension file is
/// skipped and the conflict logged) — a policy conflict is a
/// configuration error, not something to silently narrow.
fn check_commands_ceiling(
  tool: &str,
  commands: &std::collections::BTreeMap<String, crate::command_spec::CommandSpec>,
  ceiling: ferridriver_config::ExtensionCommandsCeiling,
) -> Result<(), ScriptError> {
  use ferridriver_config::ExtensionCommandsCeiling as Ceiling;
  match ceiling {
    Ceiling::Any => Ok(()),
    Ceiling::ArgvOnly => {
      for (name, spec) in commands {
        if matches!(spec.run, crate::command_spec::CommandRun::Shell(_)) {
          return Err(crate::error::policy_error(format!(
            "tool `{tool}`: command `{name}` is a shell-string spec, but the operator policy \
             (`[extensions.policy] commands = \"argvOnly\"`) permits only argv-array specs"
          )));
        }
      }
      Ok(())
    },
    Ceiling::None => {
      if commands.is_empty() {
        Ok(())
      } else {
        Err(crate::error::policy_error(format!(
          "tool `{tool}` declares `allow.commands`, but the operator policy \
           (`[extensions.policy] commands = \"none\"`) forbids command declarations"
        )))
      }
    },
  }
}

/// Context userdata holding the registry. Single-threaded VM ⇒
/// `RefCell`, never `Arc`/`Mutex`.
#[derive(JsLifetime)]
struct RegistryUserData(RefCell<ExtensionRegistry>);

pub(crate) fn with_registry<R>(ctx: &Ctx<'_>, f: impl FnOnce(&mut ExtensionRegistry) -> R) -> Result<R, ScriptError> {
  let ud = ctx
    .userdata::<RegistryUserData>()
    .ok_or_else(|| ScriptError::internal("bdd registry not installed".to_string()))?;
  let mut reg = ud.0.borrow_mut();
  Ok(f(&mut reg))
}

type DeclaredCommands = std::collections::BTreeMap<String, crate::command_spec::CommandSpec>;

/// What a manifest's `allow` asks for. An absent field asks for nothing; one
/// that cannot be read is an error naming the field, since an empty `net`
/// leaves the network unrestricted.
fn declared_authority(manifest: &Object<'_>) -> Result<(DeclaredCommands, Vec<String>), (&'static str, String)> {
  fn field<T: serde::de::DeserializeOwned>(
    of: &Object<'_>,
    key: &str,
    path: &'static str,
  ) -> Result<Option<T>, (&'static str, String)> {
    let value: Value<'_> = of.get(key).map_err(|e| (path, e.to_string()))?;
    if value.is_undefined() || value.is_null() {
      return Ok(None);
    }
    ferrijs_serde::from_value(value)
      .map(Some)
      .map_err(|e| (path, e.to_string()))
  }
  let allow: Value<'_> = manifest.get("allow").map_err(|e| ("allow", e.to_string()))?;
  if allow.is_undefined() || allow.is_null() {
    return Ok(<_>::default());
  }
  let Some(allow) = allow.as_object().filter(|allow| !allow.is_array()) else {
    return Err(("allow", "expected an object".to_owned()));
  };
  // `commands` is the canonical capability name; `exec` is a compatibility
  // alias.
  let commands = match field(allow, "commands", "allow.commands")? {
    Some(commands) => Some(commands),
    None => field(allow, "exec", "allow.exec")?,
  };
  Ok((
    commands.unwrap_or_default(),
    field(allow, "net", "allow.net")?.unwrap_or_default(),
  ))
}

/// Register one MCP tool from a manifest object + handler function.
/// The single tool-registration path, behind the native `tool` /
/// `defineTool` contribution point.
fn register_tool<'js>(ctx: &Ctx<'js>, m: &Object<'js>, handler: Function<'js>) -> Result<(), ScriptError> {
  let name: String = m
    .get("name")
    .map_err(|e| ScriptError::internal(format!("tool manifest missing string `name`: {e}")))?;
  if name.trim().is_empty() {
    return Err(ScriptError::internal(
      "tool: `name` must be a non-empty string".to_string(),
    ));
  }
  let get_str = |key: &str| {
    m.get::<_, Value<'_>>(key)
      .ok()
      .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()))
  };
  let title = get_str("title");
  let description = get_str("description");
  let get_json = |key: &str| -> Result<Option<serde_json::Value>, ScriptError> {
    match m.get::<_, Value<'_>>(key) {
      Ok(v) if !v.is_undefined() && !v.is_null() => {
        Ok(Some(serde_from_js::<serde_json::Value>(ctx, v).map_err(|e| {
          ScriptError::internal(format!("tool `{key}` is not JSON-serialisable: {e}"))
        })?))
      },
      _ => Ok(None),
    }
  };
  let input_schema = get_json("inputSchema")?;
  let output_schema = get_json("outputSchema")?;
  let annotations = get_json("annotations")?;
  let expose_as_mcp_tool = m
    .get::<_, bool>("exposeAsMcpTool")
    .or_else(|_| m.get::<_, bool>("exposeAsTool"))
    .unwrap_or(false);
  let timeout_ms = m
    .get::<_, f64>("timeoutMs")
    .ok()
    .map(crate::bindings::convert::f64_to_u64)
    .filter(|&v| v > 0);

  let (allowed_commands, allowed_net) = declared_authority(m).map_err(|(field, reason)| {
    let _ = ctx.catch();
    ScriptError::internal(format!("tool `{name}`: `{field}` is malformed: {reason}"))
  })?;

  let declared_net = allowed_net.clone();
  let policy = ctx.userdata::<ExtensionPolicyUd>().map(|u| u.0.clone());
  let allowed_net = match &policy {
    Some(p) => effective_net(allowed_net, p.net.as_deref()),
    None => effective_net(allowed_net, None),
  };
  if let Some(p) = &policy {
    check_commands_ceiling(&name, &allowed_commands, p.commands)?;
  }

  let saved = Persistent::save(ctx, handler);
  with_registry(ctx, |reg| {
    if reg.tools.iter().any(|t| t.name == name) {
      return Err(ScriptError::internal(format!(
        "tool: duplicate tool name `{name}` — names must be unique across all loaded extensions"
      )));
    }
    reg.tools.push(ToolReg {
      name,
      title,
      description,
      input_schema,
      output_schema,
      annotations,
      expose_as_mcp_tool,
      allowed_commands: std::sync::Arc::new(allowed_commands),
      allowed_net,
      declared_net,
      timeout_ms,
      handler: saved,
    });
    Ok(())
  })?
}

/// `tool(...)` / `defineTool(...)` argument adapter. Two equivalent
/// native forms: `tool(tool)` where `tool` carries an inline `handler`,
/// or `tool(manifest, handlerFn)`. Uses the same `Rest`-derived
/// single-`'js` pattern `register_step`/`register_hook` use so the
/// `Persistent::save` lifetimes unify. There is no `globalThis.exports`
/// path.
fn register_tool_args(args: &[Value<'_>]) -> rquickjs::Result<()> {
  let ctx = ctx_of(args)?;
  let manifest = args.first().and_then(Value::as_object).ok_or_else(|| {
    throw_script_error(
      &ctx,
      &ScriptError::internal("tool: first arg must be a tool/manifest object".to_string()),
    )
  })?;
  // Handler: an explicit 2nd-arg function wins; otherwise the tool
  // object's own `handler` method.
  let handler = args
    .iter()
    .skip(1)
    .find_map(as_function)
    .or_else(|| {
      manifest
        .get::<_, Value<'_>>("handler")
        .ok()
        .and_then(|v| v.as_function().cloned())
    })
    .ok_or_else(|| {
      throw_script_error(
        &ctx,
        &ScriptError::internal(
          "tool: no handler — pass tool(manifest) with a `handler` method or tool(manifest, fn)".to_string(),
        ),
      )
    })?;
  register_tool(&ctx, manifest, handler).map_err(|e| throw_script_error(&ctx, &e))
}

/// Capability allow-list snapshot. Serialises to the exact JSON the MCP
/// `ToolAllow` deserialises (`commands` + `net`, camelCase) so the
/// loader needs no JS round-trip to recover manifests.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CollectedAllow {
  pub commands: std::collections::BTreeMap<String, crate::command_spec::CommandSpec>,
  pub net: Vec<String>,
}

/// One registered tool's manifest, read straight off the Rust registry.
/// Field layout + `camelCase` match MCP `ToolManifest` so a
/// `serde_json` round-trip reconstructs it without re-running the extension.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectedTool {
  pub name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub title: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub description: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub input_schema: Option<serde_json::Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub output_schema: Option<serde_json::Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub annotations: Option<serde_json::Value>,
  pub allow: CollectedAllow,
  pub expose_as_mcp_tool: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timeout_ms: Option<u64>,
}

/// Snapshot every registered tool manifest, in registration order.
/// Synchronous (`&Ctx`) so the bundle/extraction path can call it inside
/// its own `async_with!` without a second context hop.
///
/// # Errors
///
/// When the extension registry is not installed in `ctx`.
pub fn tools_snapshot(ctx: &Ctx<'_>) -> Result<Vec<CollectedTool>, ScriptError> {
  with_registry(ctx, |reg| {
    reg
      .tools
      .iter()
      .map(|t| CollectedTool {
        name: t.name.clone(),
        title: t.title.clone(),
        description: t.description.clone(),
        input_schema: t.input_schema.clone(),
        output_schema: t.output_schema.clone(),
        annotations: t.annotations.clone(),
        allow: CollectedAllow {
          commands: (*t.allowed_commands).clone(),
          net: t.declared_net.clone(),
        },
        expose_as_mcp_tool: t.expose_as_mcp_tool,
        timeout_ms: t.timeout_ms,
      })
      .collect()
  })
}

/// Number of tools registered so far — lets the loader slice each
/// bundled file's contributions out of the shared registry.
///
/// # Errors
///
/// When the extension registry is not installed in `ctx`.
pub fn tools_len(ctx: &Ctx<'_>) -> Result<usize, ScriptError> {
  with_registry(ctx, |reg| reg.tools.len())
}

/// Where every registry stood before a file evaluated, so what the file
/// added can be sliced off afterwards.
#[derive(Debug, Clone, Copy, Default)]
pub struct RegistryMarks {
  tools: usize,
  steps: usize,
  hooks: usize,
  param_types: usize,
  tests: usize,
  fixtures: usize,
  defaults: usize,
}

/// Snapshot the position of every registry.
///
/// # Errors
///
/// When the extension or test registry is not installed in `ctx`.
pub fn registry_marks(ctx: &Ctx<'_>) -> Result<RegistryMarks, ScriptError> {
  let (tools, steps, hooks, param_types, defaults) = with_registry(ctx, |reg| {
    (
      reg.tools.len(),
      reg.steps.len(),
      reg.hooks.len(),
      reg.param_types.len(),
      reg.defaults.len(),
    )
  })?;
  let (tests, fixtures) = crate::bindings::test::registry_marks(ctx)?;
  Ok(RegistryMarks {
    tools,
    steps,
    hooks,
    param_types,
    tests,
    fixtures,
    defaults,
  })
}

/// Everything registered since `marks`, which for one file evaluated in
/// a shared context is exactly that file's contribution.
///
/// Tools used to be the only registry sliced, so an extension that
/// contributes steps, hooks, parameter types or fixtures reported an
/// empty manifest — the same answer as a `defineTool` that never ran.
///
/// # Errors
///
/// When the extension or test registry is not installed in `ctx`.
pub fn registrations_since(
  ctx: &Ctx<'_>,
  marks: RegistryMarks,
) -> Result<crate::bundle::HostRegistrations, ScriptError> {
  let tools = tools_snapshot(ctx)?
    .get(marks.tools..)
    .unwrap_or_default()
    .iter()
    .map(|t| serde_json::to_value(t).unwrap_or(serde_json::Value::Null))
    .collect();
  let (steps, hooks, param_types, defaults) = with_registry(ctx, |reg| {
    (
      reg
        .steps
        .get(marks.steps..)
        .unwrap_or_default()
        .iter()
        .map(|s| format!("{} {}", s.kind.as_str(), s.pattern))
        .collect::<Vec<_>>(),
      reg
        .hooks
        .get(marks.hooks..)
        .unwrap_or_default()
        .iter()
        .map(|h| h.kind.clone())
        .collect::<Vec<_>>(),
      reg
        .param_types
        .get(marks.param_types..)
        .unwrap_or_default()
        .iter()
        .map(|p| p.name.clone())
        .collect::<Vec<_>>(),
      reg.defaults.get(marks.defaults..).unwrap_or_default().to_vec(),
    )
  })?;
  let (tests, fixtures) = crate::bindings::test::registrations_since(ctx, marks.tests, marks.fixtures)?;
  Ok(crate::bundle::HostRegistrations {
    tools,
    steps,
    hooks,
    param_types,
    tests,
    fixtures,
    defaults,
    error: None,
    error_name: None,
  })
}

/// How many POSITIONAL registrations this VM holds: tools, steps, hooks
/// and parameter types, plus the test-surface fixtures and tests.
///
/// Every consumer indexes into these by position — a tool callable is
/// an index, a step handler is an index, a fixture set is a list of
/// indices. A file that registered some of them and then threw leaves
/// the VM holding entries nobody can address, so the count before and
/// after an install is what says whether skipping it is safe.
///
/// # Errors
///
/// When the extension or test registry is not installed in `ctx`.
pub fn registration_counts(ctx: &Ctx<'_>) -> Result<usize, ScriptError> {
  let own = with_registry(ctx, |reg| {
    reg.tools.len() + reg.steps.len() + reg.hooks.len() + reg.param_types.len()
  })?;
  Ok(own + crate::bindings::test::registration_count(ctx)?)
}

/// The ordered tool names — drives building the native `tools.<name>`
/// surface.
///
/// # Errors
///
/// When the extension registry is not installed in `ctx`.
pub fn tool_names(ctx: &Ctx<'_>) -> Result<Vec<String>, ScriptError> {
  with_registry(ctx, |reg| reg.tools.iter().map(|t| t.name.clone()).collect())
}

/// A tool's restored handler + its capability allow-lists, looked up by
/// registration index. Used by the native `tools.<name>` dispatch in
/// `extensions.rs` — the analogue of `invoke_step`'s registry lookup.
pub(crate) struct ToolDispatch<'js> {
  /// Manifest name, for settings lookup and log attribution.
  pub name: String,
  pub handler: Function<'js>,
  pub allowed_commands: std::sync::Arc<std::collections::BTreeMap<String, crate::command_spec::CommandSpec>>,
  /// Effective net policy (`None` = unrestricted, `Some` = default-deny
  /// allow-list, possibly empty = deny all).
  pub allowed_net: Option<std::sync::Arc<[String]>>,
  pub timeout_ms: Option<u64>,
}

/// Registration index of the tool named `name`, if that tool was
/// registered in THIS session (a file that failed session install has
/// no entry even when the startup manifest advertises it).
pub(crate) fn tool_index_by_name(ctx: &Ctx<'_>, name: &str) -> Result<Option<usize>, ScriptError> {
  with_registry(ctx, |reg| reg.tools.iter().position(|t| t.name == name))
}

pub(crate) fn tool_dispatch<'js>(ctx: &Ctx<'js>, idx: usize) -> Result<ToolDispatch<'js>, ScriptError> {
  let (name, saved, allowed_commands, allowed_net, timeout_ms) = with_registry(ctx, |reg| {
    reg
      .tools
      .get(idx)
      .map(|t| {
        (
          t.name.clone(),
          t.handler.clone(),
          std::sync::Arc::clone(&t.allowed_commands),
          t.allowed_net.clone(),
          t.timeout_ms,
        )
      })
      .ok_or_else(|| ScriptError::internal(format!("tool index {idx} out of range")))
  })??;
  let handler = saved.restore(ctx).map_err(|e| ScriptError::internal(e.to_string()))?;
  Ok(ToolDispatch {
    name,
    handler,
    allowed_commands,
    allowed_net,
    timeout_ms,
  })
}

/// `defineDefaults(defaults)` — an extension package contributing
/// config defaults.
///
/// The payload lands UNDER every config layer: a config file, an
/// environment override and a CLI flag all still win. It is read by the
/// extraction pass — a session never consumes it, which is why calling
/// it once the extensions are installed is a mistake worth naming
/// rather than a silent no-op.
///
/// Nothing is validated here. The shape belongs to
/// `ferridriver-config`, which checks the payload against the one
/// schema every layer is checked against and refuses a key an extension
/// may not set.
fn define_defaults<'js>(
  #[expect(
    clippy::needless_pass_by_value,
    reason = "rquickjs hands a native function its `Ctx` by value"
  )]
  ctx: Ctx<'js>,
  defaults: Value<'js>,
) -> rquickjs::Result<()> {
  let permitted = ctx.userdata::<ExtensionPolicyUd>().is_none_or(|p| p.0.config_defaults);
  if !permitted {
    return Err(throw_script_error(
      &ctx,
      &crate::error::policy_error(
        "defineDefaults() is refused by the operator policy (`[extensions.policy] configDefaults = \
         false`), which forbids packages from contributing configuration defaults",
      ),
    ));
  }
  if crate::bindings::test::base_is_sealed(&ctx) {
    return Err(throw_script_error(
      &ctx,
      &ScriptError::internal(
        "defineDefaults() can only be called while an extension is loading. Configuration is \
         resolved before the first session exists, so a contribution made now would change \
         nothing that has already been read.",
      ),
    ));
  }
  let payload: serde_json::Value = serde_from_js(&ctx, defaults)?;
  if !payload.is_object() {
    return Err(throw_script_error(
      &ctx,
      &ScriptError::internal(format!(
        "defineDefaults() takes a configuration object, like the one `ferridriver.toml` holds \
         (`{{ test: {{ testIdAttribute: 'data-qa' }} }}`), not {}",
        type_word(&payload)
      )),
    ));
  }
  with_registry(&ctx, |reg| reg.defaults.push(payload)).map_err(|e| throw_script_error(&ctx, &e))
}

fn type_word(value: &serde_json::Value) -> &'static str {
  match value {
    serde_json::Value::Null => "null",
    serde_json::Value::Bool(_) => "a boolean",
    serde_json::Value::Number(_) => "a number",
    serde_json::Value::String(_) => "a string",
    serde_json::Value::Array(_) => "an array",
    serde_json::Value::Object(_) => "an object",
  }
}

/// Install the registry userdata (idempotent) and the native `tool` /
/// `defineTool` contribution point, returning the contribution
/// function so the caller can mirror it (`ferridriver.tool`).
pub(crate) fn install<'js>(ctx: &Ctx<'js>, default_timeout_ms: u64) -> rquickjs::Result<Option<Function<'js>>> {
  if ctx.userdata::<RegistryUserData>().is_some() {
    return Ok(None);
  }
  let _ = ctx.store_userdata(RegistryUserData(RefCell::new(ExtensionRegistry {
    default_timeout_ms,
    ..ExtensionRegistry::default()
  })));
  let tool = Function::new(ctx.clone(), |args: Rest<Value<'_>>| register_tool_args(&args.0))?;
  let g = ctx.globals();
  g.set("defineTool", tool.clone())?;
  g.set("tool", tool.clone())?;
  let defaults = Function::new(ctx.clone(), define_defaults)?;
  defaults.set_name("defineDefaults")?;
  g.set("defineDefaults", defaults)?;
  Ok(Some(tool))
}

/// Throw `e` as a real JS `Error` carrying its own `name` and whole message.
///
/// A refusal by `[extensions.policy]` has to stay recognisable all the
/// way out to `install_extensions`, which decides whether a failing
/// extension may be skipped — so every path that can raise one throws
/// through here.
pub(crate) fn throw_script_error(ctx: &Ctx<'_>, e: &ScriptError) -> rquickjs::Error {
  crate::bindings::convert::throw_named(ctx, e.name.as_deref().unwrap_or("Error"), e.message.clone())
}

/// Whether a caught JS value is an operator-ceiling refusal.
pub(crate) fn is_policy_refusal(value: &Value<'_>) -> bool {
  value
    .as_object()
    .and_then(|o| o.get::<_, Option<String>>("name").ok().flatten())
    .is_some_and(|name| name == crate::error::EXTENSION_POLICY_ERROR)
}

pub(crate) fn as_function<'js>(v: &Value<'js>) -> Option<Function<'js>> {
  v.as_function().cloned()
}

fn ctx_of<'js>(args: &[Value<'js>]) -> Result<Ctx<'js>, rquickjs::Error> {
  args
    .first()
    .map(|v| v.ctx().clone())
    .ok_or(rquickjs::Error::MissingArgs { expected: 1, given: 0 })
}

/// Source text of a JS function (`Function.prototype.toString`).
pub(crate) fn function_source(func: &Function<'_>) -> Option<String> {
  let to_string: Function<'_> = func.as_object()?.get("toString").ok()?;
  to_string
    .call::<_, String>((rquickjs::function::This(func.clone()),))
    .ok()
}

/// Balanced-brace, string- and comment-aware parser for the destructured keys
/// of a JS function's first parameter.
///
/// Returns:
/// - `Some(vec![])` when the function is provably parameterless (`() => {}`,
///   `function () {}`).
/// - `Some(keys)` when the first parameter is an object destructuring pattern
///   with statically known property names (even with nested destructuring,
///   object/array/string default values, or inline comments).
/// - `None` when the first parameter is not an object pattern, contains a rest
///   element (`...rest`) or computed key (`[k]`), or the source is malformed.
#[must_use]
pub(crate) fn parse_destructured_keys(src: &str) -> Option<Vec<String>> {
  let bytes = src.as_bytes();
  let mut i = skip_ws_and_comments(bytes, 0);

  // Optional `async` prefix.
  if let Some(next) = match_keyword(bytes, i, b"async") {
    i = skip_ws_and_comments(bytes, next);
  }

  // Optional `function [*] [name]` header, or concise method `name(...)`.
  if let Some(next) = match_keyword(bytes, i, b"function") {
    i = skip_ws_and_comments(bytes, next);
    if bytes.get(i) == Some(&b'*') {
      i = skip_ws_and_comments(bytes, i + 1);
    }
    if bytes.get(i).is_some_and(|&b| is_ident_start(b)) {
      i = skip_ident(bytes, i);
      i = skip_ws_and_comments(bytes, i);
    }
  } else if bytes.get(i).is_some_and(|&b| is_ident_start(b)) {
    // Either a single-arg arrow (`world => ...`, which must return `None`) or
    // a concise method shorthand (`method({ page }) {}`, which has `(` next).
    let after_ident = skip_ws_and_comments(bytes, skip_ident(bytes, i));
    if bytes.get(after_ident) == Some(&b'(') {
      i = after_ident;
    } else {
      return None;
    }
  }

  // Expect `(` starting the parameter list.
  if bytes.get(i) != Some(&b'(') {
    return None;
  }
  i = skip_ws_and_comments(bytes, i + 1);

  // `()` — provably parameterless.
  if bytes.get(i) == Some(&b')') {
    return Some(Vec::new());
  }

  // First parameter must start with `{`.
  if bytes.get(i) != Some(&b'{') {
    return None;
  }
  i += 1;

  let mut keys = Vec::new();
  loop {
    i = skip_ws_and_comments(bytes, i);
    match bytes.get(i).copied() {
      None => return None,
      Some(b'}') => return Some(keys),
      Some(b',') => {
        // Empty element / trailing comma.
        i += 1;
        continue;
      },
      Some(b'.') if bytes.get(i..i + 3) == Some(b"...") => {
        // Rest element makes the destructured key set unknowable.
        return None;
      },
      Some(b'[') => {
        // Computed property name `[expr]: target` is dynamic/unknowable.
        return None;
      },
      Some(_) => {},
    }

    // Parse property key (string literal or identifier).
    let (key, next_i) = parse_property_key(src, bytes, i)?;
    i = skip_ws_and_comments(bytes, next_i);

    // After the key we expect one of `,`, `}`, `:`, or `=`.
    match bytes.get(i).copied() {
      Some(b',') => {
        keys.push(key);
        i += 1;
      },
      Some(b'}') => {
        keys.push(key);
        return Some(keys);
      },
      Some(b':' | b'=') => {
        keys.push(key);
        i = skip_entry_tail(bytes, i + 1)?;
        if bytes.get(i) == Some(&b',') {
          i += 1;
        }
      },
      _ => return None,
    }
  }
}

fn is_ident_start(b: u8) -> bool {
  b.is_ascii_alphabetic() || b == b'_' || b == b'$' || b >= 0x80
}

fn is_ident_continue(b: u8) -> bool {
  is_ident_start(b) || b.is_ascii_digit()
}

fn skip_ident(bytes: &[u8], mut i: usize) -> usize {
  while bytes.get(i).is_some_and(|&b| is_ident_continue(b)) {
    i += 1;
  }
  i
}

fn match_keyword(bytes: &[u8], i: usize, kw: &[u8]) -> Option<usize> {
  let end = i + kw.len();
  if bytes.get(i..end) != Some(kw) {
    return None;
  }
  if bytes.get(end).is_some_and(|&b| is_ident_continue(b)) {
    return None;
  }
  Some(end)
}

fn skip_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
  loop {
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
      i += 1;
    }
    if bytes.get(i..i + 2) == Some(b"//") {
      i += 2;
      while let Some(&b) = bytes.get(i) {
        i += 1;
        if b == b'\n' {
          break;
        }
      }
      continue;
    }
    if bytes.get(i..i + 2) == Some(b"/*") {
      i += 2;
      let mut closed = false;
      while i + 1 < bytes.len() {
        if bytes.get(i..i + 2) == Some(b"*/") {
          i += 2;
          closed = true;
          break;
        }
        i += 1;
      }
      if !closed {
        return bytes.len();
      }
      continue;
    }
    return i;
  }
}

fn skip_quoted(bytes: &[u8], quote: u8, mut i: usize) -> Option<usize> {
  // `i` points right after the opening quote.
  while let Some(&b) = bytes.get(i) {
    if b == b'\\' {
      i += 2;
      continue;
    }
    if b == quote {
      return Some(i + 1);
    }
    i += 1;
  }
  None
}

fn skip_template(bytes: &[u8], mut i: usize) -> Option<usize> {
  // `i` points right after the opening backtick.
  while let Some(&b) = bytes.get(i) {
    if b == b'\\' {
      i += 2;
      continue;
    }
    if b == b'`' {
      return Some(i + 1);
    }
    if b == b'$' && bytes.get(i + 1) == Some(&b'{') {
      i = skip_balanced_braces(bytes, i + 2)?;
      continue;
    }
    i += 1;
  }
  None
}

fn skip_balanced_braces(bytes: &[u8], mut i: usize) -> Option<usize> {
  let mut depth: usize = 1;
  while i < bytes.len() {
    i = skip_ws_and_comments(bytes, i);
    let b = *bytes.get(i)?;
    match b {
      b'\'' | b'"' => i = skip_quoted(bytes, b, i + 1)?,
      b'`' => i = skip_template(bytes, i + 1)?,
      b'{' => {
        depth += 1;
        i += 1;
      },
      b'}' => {
        depth -= 1;
        i += 1;
        if depth == 0 {
          return Some(i);
        }
      },
      _ => i += 1,
    }
  }
  None
}

fn parse_property_key(src: &str, bytes: &[u8], i: usize) -> Option<(String, usize)> {
  match bytes.get(i).copied()? {
    q @ (b'\'' | b'"') => {
      let end = skip_quoted(bytes, q, i + 1)?;
      let raw = src.get(i + 1..end - 1)?;
      // Unescape basic backslash escapes inside quoted property names.
      let mut unescaped = String::with_capacity(raw.len());
      let mut chars = raw.chars();
      while let Some(c) = chars.next() {
        if c == '\\' {
          if let Some(next) = chars.next() {
            unescaped.push(next);
          }
        } else {
          unescaped.push(c);
        }
      }
      (!unescaped.is_empty()).then_some((unescaped, end))
    },
    b if is_ident_start(b) => {
      let end = skip_ident(bytes, i);
      let key = src.get(i..end)?;
      (!key.is_empty()).then_some((key.to_string(), end))
    },
    _ => None,
  }
}

/// Skip the value / renamed target / default expression of a top-level
/// destructuring entry until the matching top-level `,` or closing `}`.
fn skip_entry_tail(bytes: &[u8], mut i: usize) -> Option<usize> {
  let mut brace_depth: usize = 0;
  let mut bracket_depth: usize = 0;
  let mut paren_depth: usize = 0;
  while i < bytes.len() {
    i = skip_ws_and_comments(bytes, i);
    let b = *bytes.get(i)?;
    match b {
      b'\'' | b'"' => i = skip_quoted(bytes, b, i + 1)?,
      b'`' => i = skip_template(bytes, i + 1)?,
      b'{' => {
        brace_depth += 1;
        i += 1;
      },
      b'}' => {
        if brace_depth == 0 && bracket_depth == 0 && paren_depth == 0 {
          return Some(i);
        }
        brace_depth = brace_depth.saturating_sub(1);
        i += 1;
      },
      b'[' => {
        bracket_depth += 1;
        i += 1;
      },
      b']' => {
        bracket_depth = bracket_depth.saturating_sub(1);
        i += 1;
      },
      b'(' => {
        paren_depth += 1;
        i += 1;
      },
      b')' => {
        paren_depth = paren_depth.saturating_sub(1);
        i += 1;
      },
      b',' if brace_depth == 0 && bracket_depth == 0 && paren_depth == 0 => {
        return Some(i);
      },
      _ => i += 1,
    }
  }
  None
}

#[cfg(test)]
mod tests {
  use super::{effective_net, net_entry_subsumed, parse_destructured_keys};

  fn v(items: &[&str]) -> Vec<String> {
    items.iter().map(ToString::to_string).collect()
  }

  #[test]
  fn no_ceiling_keeps_declared_semantics() {
    assert_eq!(effective_net(Vec::new(), None), None);
    let e = effective_net(v(&["api.acme.com"]), None).expect("declared list");
    assert_eq!(&*e, ["api.acme.com".to_string()].as_slice());
  }

  #[test]
  fn ceiling_flips_undeclared_tools_to_the_ceiling() {
    let e = effective_net(Vec::new(), Some(&v(&["*.acme.com"]))).expect("ceiling");
    assert_eq!(&*e, ["*.acme.com".to_string()].as_slice());
  }

  #[test]
  fn ceiling_intersects_declared_entries() {
    let e = effective_net(
      v(&["api.acme.com", "evil.example", "*.acme.com"]),
      Some(&v(&["*.acme.com"])),
    )
    .expect("intersection");
    assert_eq!(&*e, v(&["api.acme.com", "*.acme.com"]).as_slice());
  }

  #[test]
  fn empty_ceiling_denies_everything() {
    let e = effective_net(Vec::new(), Some(&[])).expect("deny-all");
    assert!(e.is_empty());
    let e = effective_net(v(&["api.acme.com"]), Some(&[])).expect("deny-all");
    assert!(e.is_empty());
  }

  #[test]
  fn subsumption_covers_exact_wildcard_and_apex() {
    let ceiling = v(&["*.acme.com", "localhost"]);
    assert!(net_entry_subsumed("api.acme.com", &ceiling));
    assert!(net_entry_subsumed("acme.com", &ceiling), "wildcard covers the apex");
    assert!(net_entry_subsumed("localhost", &ceiling));
    assert!(net_entry_subsumed("*.acme.com", &ceiling), "equal wildcard");
    assert!(net_entry_subsumed("*.api.acme.com", &ceiling), "narrower wildcard");
    assert!(!net_entry_subsumed("evil.example", &ceiling));
    assert!(!net_entry_subsumed("*.com", &ceiling), "wider wildcard must not pass");
    assert!(
      !net_entry_subsumed("*.localhost", &v(&["localhost"])),
      "an exact ceiling entry never subsumes a wildcard"
    );
    assert!(
      !net_entry_subsumed("evilacme.com", &v(&["*.acme.com"])),
      "suffix match must be label-aligned"
    );
  }

  #[test]
  fn parse_destructured_keys_handles_nested_defaults_strings_and_comments() {
    assert_eq!(parse_destructured_keys("() => {}"), Some(Vec::new()));
    assert_eq!(parse_destructured_keys("async () => {}"), Some(Vec::new()));
    assert_eq!(parse_destructured_keys("function () {}"), Some(Vec::new()));
    assert_eq!(parse_destructured_keys("async function named() {}"), Some(Vec::new()));
    assert_eq!(parse_destructured_keys("world => world.page"), None);
    assert_eq!(parse_destructured_keys("async world => world.page"), None);
    assert_eq!(parse_destructured_keys("(world, n) => {}"), None);
    assert_eq!(parse_destructured_keys("({ page, ...rest }) => {}"), None);
    assert_eq!(parse_destructured_keys("({ [dynamicKey]: v }) => {}"), None);

    assert_eq!(
      parse_destructured_keys("async ({ page, ctx: { user, role = 'a,b' } }) => {}"),
      Some(v(&["page", "ctx"]))
    );
    assert_eq!(
      parse_destructured_keys("({ opts = { a: 1, b: { c: 2 } }, sep = ',', page }) => {}"),
      Some(v(&["opts", "sep", "page"]))
    );
    assert_eq!(
      parse_destructured_keys("({ tpl = `a,${foo(1, 2)},b`, arr = [1, 2], request }) => {}"),
      Some(v(&["tpl", "arr", "request"]))
    );
    assert_eq!(
      parse_destructured_keys("({ /* leading, comma */ page, // line comment\n $tags, $testInfo, $step }) => {}"),
      Some(v(&["page", "$tags", "$testInfo", "$step"]))
    );
    assert_eq!(
      parse_destructured_keys("async function named({ request, testInfo: info } = {}) {}"),
      Some(v(&["request", "testInfo"]))
    );
    assert_eq!(
      parse_destructured_keys("({ 'kebab-key': val, \"quoted\": q, }) => {}"),
      Some(v(&["kebab-key", "quoted"]))
    );
    assert_eq!(
      parse_destructured_keys("method({ page, api }) {}"),
      Some(v(&["page", "api"]))
    );
  }
}
