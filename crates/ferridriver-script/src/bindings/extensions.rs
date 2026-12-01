//! Native extension surface.
//!
//! A extension/extension file is rolldown-bundled to `QuickJS` bytecode
//! once at startup. Loading + evaluating that bytecode in a session runs
//! its top-level `tool(...)` / `defineTool(...)` (and any `Given/When/Then`) calls,
//! registering directly into the shared Rust `ExtensionRegistry`.
//! `tool` is the canonical tool-registration surface — no
//! `globalThis.exports`, no legacy shapes.
//!
//! There is **no synthesized JS and no `globalThis.__*`**: the
//! `tools.<name>` callable is a native Rust closure that restores the
//! handler from the registry, builds `{ args, page, context, request,
//! commands }` with the Object API, applies the handler and returns its
//! promise — the exact mechanism BDD steps use (`invoke_step`). The
//! `commands` binding and the `allow.net` host guard are native Rust
//! (`ExtensionCommandsJs`, `HttpClientJs::with_net`); the allow-list
//! is checked in Rust before any shell/network I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use rquickjs::function::Opt;
use rquickjs::promise::{MaybePromise, Promised};
use rquickjs::{Ctx, Function, IntoJs, JsLifetime, Module, Object, Value, class::Class, class::Trace};

use super::http_client::HttpClientJs;
use super::registry::{throw_script_error, tool_dispatch, tool_names};
use crate::bindings::convert::type_error;
use crate::bindings::convert::{json_to_js, serde_from_js, serde_to_js, throw_named};
use crate::command_spec::CommandSpec;
use crate::engine::SessionProcsUd;
use crate::error::ScriptError;
use crate::session_procs::SessionProcs;

/// One extension file handed to the engine at `install_extensions` time:
/// its precompiled bytecode plus a display name for diagnostics. Tool
/// names + capabilities are read from the manifest the module
/// registers, not carried here.
#[derive(Debug, Clone)]
pub struct ExtensionBinding {
  /// Precompiled `QuickJS` bytecode of the rolldown-bundled module,
  /// produced once at startup by
  /// [`crate::bundle::compile_and_extract_extensions`]. `Module::load`ed
  /// per session — no per-session parse, no source retained.
  pub bytecode: Arc<[u8]>,
  /// Source identity (file path) used only in install-failure logs.
  pub name: String,
  /// The import specifier this file SERVES, when it is a package's
  /// provider. Its module is loaded under that name, and anything that
  /// imports the specifier links to it.
  pub provides: Option<String>,
  /// Maps this extension's bundled frames back to the author's source.
  /// Registered into the VM before the module evaluates, so a throw in
  /// its top level already reports the original `.ts` line. `None`
  /// leaves the frames unmapped rather than mapped through some other
  /// bundle's map.
  pub source_map: Option<crate::bundle::SourceMapper>,
  /// Optional staged multi-file dependency graph produced by the
  /// rolldown-free `oxc` graph compiler.
  pub graph: Option<Arc<ferrijs::modules::ModuleGraph>>,
}

/// The `commands` object a extension handler receives. Holds this tool's
/// declared command set (default-deny — a handler cannot reach a name
/// its manifest did not declare, nor another tool's) plus the session's
/// durable persistent-process registry.
///
/// - `run(name, vars?)` — one-shot: resolve `${vars}` strictly, execute
///   (argv or `sh -c` per the spec), bounded by timeout + output cap,
///   shaped per the declared output mode.
/// - `start(name, vars?)` / `status(name)` / `stop(name)` — persistent:
///   manage a long-running process whose lifetime is the session's.
#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "ExtensionCommands")]
pub struct ExtensionCommandsJs {
  #[qjs(skip_trace)]
  allowed: Arc<BTreeMap<String, CommandSpec>>,
  #[qjs(skip_trace)]
  procs: Option<Arc<SessionProcs>>,
}

impl ExtensionCommandsJs {
  pub(crate) fn new(allowed: Arc<BTreeMap<String, CommandSpec>>, procs: Option<Arc<SessionProcs>>) -> Self {
    Self { allowed, procs }
  }

  /// A real `Error`: the ctx-free conversion error is rendered through
  /// `QuickJS`'s 256-byte format buffer, which cut process diagnostics and
  /// output tails short.
  fn cmd_err(ctx: &Ctx<'_>, verb: &str, msg: impl std::fmt::Display) -> rquickjs::Error {
    throw_named(ctx, "Error", format!("{verb}: {msg}"))
  }

  fn spec(&self, ctx: &Ctx<'_>, verb: &str, name: &str) -> rquickjs::Result<CommandSpec> {
    self.allowed.get(name).cloned().ok_or_else(|| {
      Self::cmd_err(
        ctx,
        verb,
        format!("\"{name}\" is not in the commands allow-list for this tool"),
      )
    })
  }

  fn vars_of<'js>(ctx: &Ctx<'js>, vars: Opt<Value<'js>>) -> rquickjs::Result<BTreeMap<String, serde_json::Value>> {
    match vars.0 {
      Some(v) if !v.is_undefined() && !v.is_null() => serde_from_js(ctx, v),
      _ => Ok(BTreeMap::new()),
    }
  }

  fn registry(&self, ctx: &Ctx<'_>, verb: &str) -> rquickjs::Result<&Arc<SessionProcs>> {
    self
      .procs
      .as_ref()
      .ok_or_else(|| Self::cmd_err(ctx, verb, "persistent commands are unavailable in this context"))
  }
}

#[rquickjs::methods]
impl ExtensionCommandsJs {
  /// One-shot: run to completion and return the full result (exit code,
  /// stdout, stderr).
  ///
  /// # Errors
  ///
  /// Rejects with an `Error` when `name` is not in the commands allow-list, a variable
  /// does not resolve, persistent commands are unavailable, or the process
  /// cannot run; with a `TypeError` for a malformed `vars`.
  #[qjs(rename = "exec")]
  pub async fn exec<'js>(&self, ctx: Ctx<'js>, name: String, vars: Opt<Value<'js>>) -> rquickjs::Result<Value<'js>> {
    let spec = self.spec(&ctx, "commands.exec", &name)?;
    let vars_map = Self::vars_of(&ctx, vars)?;
    let resolved = spec
      .resolve(&vars_map)
      .map_err(|m| Self::cmd_err(&ctx, "commands.exec", format!("{name}: {m}")))?;
    let registry = self.registry(&ctx, "commands.exec")?;
    let result = Box::pin(registry.exec_oneshot(&resolved))
      .await
      .map_err(|m| Self::cmd_err(&ctx, "commands.exec", format!("{name}: {m}")))?;
    serde_to_js(&ctx, &result)
  }

  /// One-shot: run to completion and return shaped stdout.
  ///
  /// # Errors
  ///
  /// Rejects with an `Error` when `name` is not in the commands allow-list, a variable
  /// does not resolve, persistent commands are unavailable, or the run fails;
  /// with a `TypeError` for a malformed `vars`.
  #[qjs(rename = "run")]
  pub async fn run<'js>(&self, ctx: Ctx<'js>, name: String, vars: Opt<Value<'js>>) -> rquickjs::Result<Value<'js>> {
    let spec = self.spec(&ctx, "commands.run", &name)?;
    let vars_map = Self::vars_of(&ctx, vars)?;
    let resolved = spec
      .resolve(&vars_map)
      .map_err(|m| Self::cmd_err(&ctx, "commands.run", format!("{name}: {m}")))?;
    let registry = self.registry(&ctx, "commands.run")?;
    let value = Box::pin(registry.run_oneshot(&resolved))
      .await
      .map_err(|m| Self::cmd_err(&ctx, "commands.run", format!("{name}: {m}")))?;
    json_to_js(&ctx, &value)
  }

  /// Persistent: start (idempotent if already running). Returns
  /// `{ name, pid }`.
  ///
  /// # Errors
  ///
  /// Throws an `Error` when `name` is not in the commands allow-list, a variable does
  /// not resolve, persistent commands are unavailable, or the process cannot
  /// start; a `TypeError` for a malformed `vars`.
  #[qjs(rename = "start")]
  pub fn start<'js>(&self, ctx: Ctx<'js>, name: String, vars: Opt<Value<'js>>) -> rquickjs::Result<Value<'js>> {
    let spec = self.spec(&ctx, "commands.start", &name)?;
    let vars_map = Self::vars_of(&ctx, vars)?;
    let resolved = spec
      .resolve(&vars_map)
      .map_err(|m| Self::cmd_err(&ctx, "commands.start", format!("{name}: {m}")))?;
    let pid = self
      .registry(&ctx, "commands.start")?
      .start(&name, &resolved)
      .map_err(|m| Self::cmd_err(&ctx, "commands.start", format!("{name}: {m}")))?;
    let obj = Object::new(ctx)?;
    obj.set("name", name)?;
    obj.set("pid", pid)?;
    Ok(obj.into_value())
  }

  /// Persistent, interactive: start with piped stdin. Returns `{ name, pid }`.
  ///
  /// # Errors
  ///
  /// Throws an `Error` when `name` is not in the commands allow-list, a variable does
  /// not resolve, persistent commands are unavailable, or the process cannot
  /// start; a `TypeError` for a malformed `vars`.
  #[qjs(rename = "open")]
  pub fn open<'js>(&self, ctx: Ctx<'js>, name: String, vars: Opt<Value<'js>>) -> rquickjs::Result<Value<'js>> {
    let resolved = self
      .spec(&ctx, "commands.open", &name)?
      .resolve(&Self::vars_of(&ctx, vars)?)
      .map_err(|m| Self::cmd_err(&ctx, "commands.open", m))?;
    let pid = self
      .registry(&ctx, "commands.open")?
      .open(&name, &resolved)
      .map_err(|m| Self::cmd_err(&ctx, "commands.open", m))?;
    let obj = Object::new(ctx)?;
    obj.set("name", name)?;
    obj.set("pid", pid)?;
    Ok(obj.into_value())
  }

  /// Persistent: write `data` to the process's stdin (`undefined` closes it).
  ///
  /// # Errors
  ///
  /// Rejects with an `Error` when persistent commands are unavailable or
  /// the process cannot be written to.
  #[qjs(rename = "write")]
  pub async fn write(&self, ctx: Ctx<'_>, name: String, data: Option<String>) -> rquickjs::Result<()> {
    self
      .registry(&ctx, "commands.write")?
      .write(&name, data)
      .await
      .map_err(|m| Self::cmd_err(&ctx, "commands.write", m))
  }

  /// Persistent: the next stdout line.
  ///
  /// # Errors
  ///
  /// Rejects with an `Error` when persistent commands are unavailable, the
  /// read fails, or no line arrives within `timeoutMs` (30s by default).
  #[qjs(rename = "read")]
  pub async fn read(
    &self,
    ctx: Ctx<'_>,
    name: String,
    timeout_ms: Opt<u64>,
  ) -> rquickjs::Result<crate::bindings::convert::Null<String>> {
    let ms = timeout_ms.0.unwrap_or(30_000);
    let line = tokio::time::timeout(
      std::time::Duration::from_millis(ms),
      self.registry(&ctx, "commands.read")?.read(&name),
    )
    .await
    .map_err(|_| Self::cmd_err(&ctx, "commands.read", format!("stdout timed out after {ms}ms")))?
    .map_err(|m| Self::cmd_err(&ctx, "commands.read", m))?;
    Ok(crate::bindings::convert::Null(line))
  }

  /// Persistent: wait until the process's output contains `text`.
  ///
  /// # Errors
  ///
  /// Rejects with an `Error` when persistent commands are unavailable, the
  /// read fails, or `text` does not appear within `timeoutMs` (30s by
  /// default).
  #[qjs(rename = "waitForOutput")]
  pub async fn wait_for_output(
    &self,
    ctx: Ctx<'_>,
    name: String,
    text: String,
    timeout_ms: Opt<u64>,
  ) -> rquickjs::Result<String> {
    let ms = timeout_ms.0.unwrap_or(30_000);
    tokio::time::timeout(
      std::time::Duration::from_millis(ms),
      self
        .registry(&ctx, "commands.waitForOutput")?
        .wait_for_output(&name, &text),
    )
    .await
    .map_err(|_| {
      Self::cmd_err(
        &ctx,
        "commands.waitForOutput",
        format!("process `{name}` did not emit {text:?} within {ms}ms"),
      )
    })?
    .map_err(|m| Self::cmd_err(&ctx, "commands.waitForOutput", m))
  }

  /// Persistent: wait for the process to exit; its exit code.
  ///
  /// # Errors
  ///
  /// Rejects with an `Error` when persistent commands are unavailable, the
  /// wait fails, or the process does not exit within `timeoutMs` (30s by
  /// default).
  #[qjs(rename = "wait")]
  pub async fn wait(&self, ctx: Ctx<'_>, name: String, timeout_ms: Opt<u64>) -> rquickjs::Result<i32> {
    let ms = timeout_ms.0.unwrap_or(30_000);
    tokio::time::timeout(
      std::time::Duration::from_millis(ms),
      self.registry(&ctx, "commands.wait")?.wait(&name),
    )
    .await
    .map_err(|_| {
      Self::cmd_err(
        &ctx,
        "commands.wait",
        format!("process `{name}` did not exit within {ms}ms"),
      )
    })?
    .map_err(|m| Self::cmd_err(&ctx, "commands.wait", m))
  }

  /// Persistent: running?/exit code + the buffered stdout/stderr tail.
  ///
  /// # Errors
  ///
  /// Throws an `Error` when persistent commands are unavailable or the
  /// process is unknown.
  #[qjs(rename = "status")]
  pub fn status<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    name: String,
  ) -> rquickjs::Result<Value<'js>> {
    let value = self
      .registry(&ctx, "commands.status")?
      .status(&name)
      .map_err(|m| Self::cmd_err(&ctx, "commands.status", m))?;
    json_to_js(&ctx, &value)
  }

  /// Persistent: kill the process group.
  ///
  /// # Errors
  ///
  /// Rejects with an `Error` when persistent commands are unavailable or the
  /// process cannot be stopped.
  #[qjs(rename = "stop")]
  pub async fn stop(&self, ctx: Ctx<'_>, name: String) -> rquickjs::Result<()> {
    self
      .registry(&ctx, "commands.stop")?
      .stop(&name)
      .await
      .map_err(|m| Self::cmd_err(&ctx, "commands.stop", m))
  }
}

/// Session capabilities a handler's context takes straight from the VM
/// globals the engine already installed.
pub const FORWARDED_CONTEXT_KEYS: &[&str] = &["vars", "fs", "artifacts", "sidecars", "browser"];

/// Every key `run_tool` puts on a handler's context object.
///
/// This is the canonical list: the `@ferridriver/extension` type
/// declaration is checked against it, and the live probe suite asserts a
/// handler actually receives each one — so a new capability cannot ship
/// with a type that omits it, or a type nothing installs.
pub const TOOL_CONTEXT_KEYS: &[&str] = &[
  "args",
  "page",
  "context",
  "request",
  "fetch",
  "commands",
  "session",
  "settings",
  "log",
  "signal",
  "vars",
  "fs",
  "artifacts",
  "sidecars",
  "browser",
];

/// Every global an extension calls to contribute something.
///
/// The canonical list, in the same sense [`TOOL_CONTEXT_KEYS`] is: a
/// test asserts each name is a real global in a fresh session AND that
/// `docs/extensions.md` documents it. A contribution point nobody can
/// find in the docs may as well not exist, and a documented one nothing
/// installs sends an author chasing a binding that is not there.
pub const CONTRIBUTION_POINTS: &[&str] = &[
  // MCP tools
  "defineTool",
  "tool",
  // Configuration
  "defineDefaults",
  // The Playwright-shaped test surface
  "defineFixtures",
  // Cucumber steps — kept in step with `bdd::STEP_REGISTRARS`
  "Given",
  "When",
  "Then",
  "defineStep",
  "And",
  "But",
  // Cucumber hooks — kept in step with `bdd::CUCUMBER_HOOKS`
  "Before",
  "After",
  "BeforeAll",
  "AfterAll",
  "BeforeStep",
  "AfterStep",
  // Cucumber support
  "defineParameterType",
  "setDefaultTimeout",
  "setDefinitionFunctionWrapper",
  "setWorldConstructor",
  "setParallelCanAssign",
  "bindSteps",
];

#[cfg(test)]
mod contribution_point_tests {
  use super::CONTRIBUTION_POINTS;
  use crate::bindings::bdd::{CUCUMBER_HOOKS, STEP_REGISTRARS};

  /// The two lists the installers loop over cannot drift out of the
  /// documented set, because this fails the moment one grows.
  #[test]
  fn every_step_registrar_and_hook_is_a_contribution_point() {
    let missing: Vec<&str> = STEP_REGISTRARS
      .iter()
      .map(|(name, _)| *name)
      .chain(CUCUMBER_HOOKS.iter().copied())
      .filter(|name| !CONTRIBUTION_POINTS.contains(name))
      .collect();
    assert!(
      missing.is_empty(),
      "installed as globals but absent from CONTRIBUTION_POINTS (so undocumented, and unchecked): {missing:?}"
    );
  }
}

/// Log target every extension event carries, so an operator can filter
/// exactly these (`RUST_LOG=ferridriver::extension=debug`) without
/// turning on the rest of the engine.
const EXTENSION_LOG_TARGET: &str = "ferridriver::extension";

/// Emit one extension event at a runtime-chosen level.
///
/// A `tracing` level is part of the macro call site, so each level needs
/// its own macro invocation. Routing through the macros (rather than
/// printing) is what makes `-v`, `FERRIDRIVER_DEBUG` and `RUST_LOG`
/// apply to extension output exactly as they do to the engine's own.
fn emit_extension_log(level: ExtensionLogLevel, tool: &str, message: &str, fields: Option<&str>) {
  match (level, fields) {
    (ExtensionLogLevel::Error, Some(f)) => {
      tracing::error!(target: EXTENSION_LOG_TARGET, tool, fields = f, "{message}");
    },
    (ExtensionLogLevel::Error, None) => tracing::error!(target: EXTENSION_LOG_TARGET, tool, "{message}"),
    (ExtensionLogLevel::Warn, Some(f)) => {
      tracing::warn!(target: EXTENSION_LOG_TARGET, tool, fields = f, "{message}");
    },
    (ExtensionLogLevel::Warn, None) => tracing::warn!(target: EXTENSION_LOG_TARGET, tool, "{message}"),
    (ExtensionLogLevel::Info, Some(f)) => {
      tracing::info!(target: EXTENSION_LOG_TARGET, tool, fields = f, "{message}");
    },
    (ExtensionLogLevel::Info, None) => tracing::info!(target: EXTENSION_LOG_TARGET, tool, "{message}"),
    (ExtensionLogLevel::Debug, Some(f)) => {
      tracing::debug!(target: EXTENSION_LOG_TARGET, tool, fields = f, "{message}");
    },
    (ExtensionLogLevel::Debug, None) => tracing::debug!(target: EXTENSION_LOG_TARGET, tool, "{message}"),
    (ExtensionLogLevel::Trace, Some(f)) => {
      tracing::trace!(target: EXTENSION_LOG_TARGET, tool, fields = f, "{message}");
    },
    (ExtensionLogLevel::Trace, None) => tracing::trace!(target: EXTENSION_LOG_TARGET, tool, "{message}"),
  }
}

/// Levels `log` exposes, matching `tracing`'s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExtensionLogLevel {
  Error,
  Warn,
  Info,
  Debug,
  Trace,
}

impl ExtensionLogLevel {
  /// Whether a subscriber would record this level for the extension
  /// target. Exposed to JS as `log.enabled(level)` so a handler can skip
  /// building an expensive payload nobody will read.
  fn enabled(self) -> bool {
    match self {
      Self::Error => tracing::event_enabled!(target: EXTENSION_LOG_TARGET, tracing::Level::ERROR),
      Self::Warn => tracing::event_enabled!(target: EXTENSION_LOG_TARGET, tracing::Level::WARN),
      Self::Info => tracing::event_enabled!(target: EXTENSION_LOG_TARGET, tracing::Level::INFO),
      Self::Debug => tracing::event_enabled!(target: EXTENSION_LOG_TARGET, tracing::Level::DEBUG),
      Self::Trace => tracing::event_enabled!(target: EXTENSION_LOG_TARGET, tracing::Level::TRACE),
    }
  }

  fn parse(name: &str) -> Option<Self> {
    match name.to_ascii_lowercase().as_str() {
      "error" => Some(Self::Error),
      "warn" | "warning" => Some(Self::Warn),
      "info" => Some(Self::Info),
      "debug" => Some(Self::Debug),
      "trace" => Some(Self::Trace),
      _ => None,
    }
  }
}

/// Build the handler's `log`: callable (info) with one method per level.
///
/// `log(msg)` is the common case; `log.debug(msg)` / `log.error(msg,
/// fields)` cover the rest. Every path goes through `tracing`, so the
/// operator's existing filter controls extension output too — an
/// info-only logger would have made `--verbose` and `RUST_LOG`
/// meaningless for extensions.
fn extension_logger<'js>(ctx: &Ctx<'js>, tool: &str) -> rquickjs::Result<Value<'js>> {
  let level_fn = |level: ExtensionLogLevel| -> rquickjs::Result<Function<'js>> {
    let tool = tool.to_string();
    Function::new(
      ctx.clone(),
      move |inner: Ctx<'js>, message: String, extra: Opt<Value<'js>>| -> rquickjs::Result<()> {
        // Structured fields arrive as one JSON blob: `tracing` field
        // names are static, so a dynamic key set cannot be expanded
        // into individual fields.
        let fields = match extra.0 {
          Some(v) if !v.is_undefined() && !v.is_null() => serde_from_js::<serde_json::Value>(&inner, v)
            .ok()
            .map(|json| json.to_string()),
          _ => None,
        };
        emit_extension_log(level, &tool, &message, fields.as_deref());
        Ok(())
      },
    )
  };

  let base = level_fn(ExtensionLogLevel::Info)?;
  // A JS function IS an object, so the per-level methods hang off the
  // callable itself: `log(msg)` and `log.debug(msg)` are one binding.
  let obj: &Object<'js> = &base;
  for (name, level) in [
    ("error", ExtensionLogLevel::Error),
    ("warn", ExtensionLogLevel::Warn),
    ("info", ExtensionLogLevel::Info),
    ("debug", ExtensionLogLevel::Debug),
    ("trace", ExtensionLogLevel::Trace),
  ] {
    obj.set(name, level_fn(level)?)?;
  }
  obj.set(
    "enabled",
    Function::new(ctx.clone(), |level: String| {
      ExtensionLogLevel::parse(&level).is_some_and(ExtensionLogLevel::enabled)
    })?,
  )?;
  Ok(base.into_value())
}

/// Install loaded extensions: load+evaluate each file's bytecode (which
/// registers its tools into the shared registry, native or legacy
/// shape), then expose every registered tool as a native
/// `tools.<name>` callable.
///
/// Per-file isolation mirrors startup (`load_all`): one extension whose
/// top-level throws is logged and skipped — it must not take down the
/// whole session VM (and with it every `run_script` for the session).
///
/// # Errors
///
/// Throws when the operator policy refuses an extension, a module provider
/// fails to evaluate, a failing extension had already registered items, the
/// registry is missing, or rebuilding the `tools` global fails.
pub async fn install_extensions(ctx: &Ctx<'_>, files: &[ExtensionBinding]) -> rquickjs::Result<()> {
  for file in files {
    if let Some(graph) = &file.graph {
      ferrijs::modules::stage_graph(ctx, graph);
    }
    if let Some(specifier) = &file.provides {
      crate::bindings::native_modules::stage_provider(ctx, specifier, std::sync::Arc::clone(&file.bytecode));
    }
  }
  for file in files {
    let before = crate::bindings::registry::registration_counts(ctx).map_err(|e| throw_script_error(ctx, &e))?;
    if let Err(e) = install_one_extension(ctx, file).await {
      let (detail, refused_by_policy) = match e {
        rquickjs::Error::Exception => {
          // `ctx.catch()` takes the pending exception, so read both
          // facts off the one value.
          let thrown = ctx.catch();
          let refused = crate::bindings::registry::is_policy_refusal(&thrown);
          let detail = thrown.try_into_exception().map_or_else(
            |v| format!("{v:?}"),
            |ex| ex.message().unwrap_or_else(|| "exception".into()),
          );
          (detail, refused)
        },
        other => (other.to_string(), false),
      };
      // An `[extensions.policy]` refusal is never skippable. Skipping
      // would leave the deployment running a package the operator's
      // ceiling denied a part of — quietly, with only a warning line
      // between the operator and authority they withheld.
      if refused_by_policy {
        return Err(throw_script_error(
          ctx,
          &ScriptError::internal(format!(
            "extension.policy.refused: `{}` was refused by the operator policy: {detail}",
            file.name
          )),
        ));
      }
      // A PROVIDER that does not evaluate cannot be skipped: every
      // consumer's `import` of its specifier resolves to a module that
      // is not there, so the session would come up with a specifier
      // that silently answers nothing.
      if let Some(specifier) = &file.provides {
        return Err(throw_script_error(
          ctx,
          &ScriptError::internal(format!(
            "extension.provider.failed: `{}` serves `{specifier}` and failed to evaluate: {detail}. \
           Every module importing `{specifier}` depends on it, so the session cannot start",
            file.name
          )),
        ));
      }
      let after = crate::bindings::registry::registration_counts(ctx).map_err(|e| throw_script_error(ctx, &e))?;
      if after > before {
        // Skipping is only safe while the file left nothing behind.
        // Having registered and THEN thrown, it owns entries every
        // consumer addresses by index — a manifest extracted from a
        // clean run, a plan built from a collection VM — so continuing
        // means running against registrations that no longer line up.
        return Err(throw_script_error(
          ctx,
          &ScriptError::internal(format!(
            "extension.install.partial: `{}` registered {} item(s) and then failed: {detail}. \
           Its registrations are addressed by position, so the session cannot continue without them",
            file.name,
            after - before
          )),
        ));
      }
      tracing::warn!(extension = %file.name, error = %detail, "extension install failed; skipping file");
    }
  }

  rebuild_tool_bindings(ctx)
}

/// Rebuild the `tools` global from the registry as it stands now.
///
/// The callables are indices into the registry, so anything registered
/// AFTER the extensions were installed — a `defineTool` at the top level
/// of a step bundle or a spec bundle, which evaluate later in the same
/// VM — has a registry entry but no callable until this runs again.
/// Cheap (one closure per tool) and idempotent, so every bundle
/// evaluation ends with it.
///
/// # Errors
///
/// When the registry is missing, or creating a callable or setting a
/// global fails.
pub fn rebuild_tool_bindings(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
  let names = tool_names(ctx).map_err(|e| throw_script_error(ctx, &e))?;
  let tools_obj = Object::new(ctx.clone())?;
  let mut created_global_roots = BTreeSet::new();
  for (idx, name) in names.into_iter().enumerate() {
    // The closure forwards into a generic fn so `Ctx`/`Value`/return
    // share one `'js` (an inline closure with `<'_>` would give each its
    // own lifetime and `Function::call`'s result could not be returned).
    let f = Function::new(ctx.clone(), move |ctx, call_args| dispatch_tool(ctx, idx, call_args))?;
    tools_obj.set(name.as_str(), f.clone())?;
    install_tool_namespace(ctx, &tools_obj, &name, f, &mut created_global_roots)?;
  }
  ctx.globals().set("tools", tools_obj)?;
  crate::bindings::runtime::mirror_global(ctx, "tools")?;
  Ok(())
}

/// Load + fully evaluate one extension module, including its top-level
/// `await` (the extraction pass awaits the eval promise the same way —
/// `compile_extract_one` — so a tool registered after an async setup
/// step is visible here too, not only in the manifest).
async fn install_one_extension(ctx: &Ctx<'_>, file: &ExtensionBinding) -> rquickjs::Result<()> {
  // Before the load: a top-level throw is reported through the same
  // registry, and the module evaluates as part of `eval()` below.
  if let Some(mapper) = file.source_map.clone() {
    crate::bindings::call_site::register_bundle(ctx, mapper);
  }
  if let Some(specifier) = &file.provides
    && crate::bindings::native_modules::take_staged_provider(ctx, specifier).is_none()
  {
    // An earlier provider imported this one, which loaded and evaluated
    // it then; loading the bytecode again would make a second instance.
    let namespace: Object<'_> = Module::import(ctx, specifier.as_str())?.into_future().await?;
    crate::bindings::native_modules::remember_provided_namespace(ctx, specifier, &namespace);
    return Ok(());
  }
  // SAFETY: `file.bytecode` was produced by `Module::write` by this
  // exact rquickjs/QuickJS build with native endianness — either in
  // this process (`compile_and_extract_extensions`) or restored from the
  // bytecode disk cache, whose ABI tag (QuickJS version, arch,
  // endianness, pointer width) plus transitive input hashes guarantee
  // an ABI-identical toolchain wrote it. That satisfies the
  // same-interpreter precondition `Module::load` documents.
  #[expect(unsafe_code, reason = "rquickjs declares loading module bytecode unsafe")]
  let module = unsafe { Module::load(ctx.clone(), &file.bytecode) }?;
  // Evaluating the module runs its top-level `tool(...)` /
  // `Given(...)` calls, registering directly into the extension
  // registry. No `globalThis.exports`, no post-eval ingest.
  let (evaluated, promise) = module.eval()?;
  promise.into_future::<()>().await?;
  // A provider's namespace is what `require('<specifier>')` hands back:
  // `require` is synchronous and cannot await a dynamic import, so the
  // object is remembered here, where the module has just finished
  // evaluating.
  if let Some(specifier) = &file.provides
    && let Ok(namespace) = evaluated.namespace()
  {
    crate::bindings::native_modules::remember_provided_namespace(ctx, specifier, &namespace);
  }
  Ok(())
}

fn install_tool_namespace<'js>(
  ctx: &Ctx<'js>,
  tools_obj: &Object<'js>,
  name: &str,
  f: Function<'js>,
  created_global_roots: &mut BTreeSet<String>,
) -> rquickjs::Result<()> {
  let parts: Vec<&str> = name.split('.').collect();
  if parts.len() < 2 || parts.iter().any(|p| !is_js_identifier(p)) {
    return Ok(());
  }

  set_nested(ctx, tools_obj, &parts, f.clone().into_value())?;

  let globals = ctx.globals();
  let root_name = parts[0];
  if globals.contains_key(root_name)? {
    if created_global_roots.contains(root_name)
      && let Ok(root) = globals.get::<_, Object<'js>>(root_name)
    {
      set_nested(ctx, &root, &parts[1..], f)?;
    }
    return Ok(());
  }

  let root = Object::new(ctx.clone())?;
  globals.set(root_name, root.clone())?;
  created_global_roots.insert(root_name.to_string());
  set_nested(ctx, &root, &parts[1..], f)
}

fn set_nested<'js, V>(ctx: &Ctx<'js>, root: &Object<'js>, parts: &[&str], value: V) -> rquickjs::Result<()>
where
  V: IntoJs<'js>,
{
  let Some((last, ancestors)) = parts.split_last() else {
    return Ok(());
  };

  let mut current = root.clone();
  for part in ancestors {
    let next = if let Ok(obj) = current.get::<_, Object<'js>>(*part) {
      obj
    } else {
      let obj = Object::new(ctx.clone())?;
      current.set(*part, obj.clone())?;
      obj
    };
    current = next;
  }
  current.set(*last, value)
}

fn is_js_identifier(part: &str) -> bool {
  let mut chars = part.chars();
  let Some(first) = chars.next() else {
    return false;
  };
  if !(first == '_' || first == '$' || first.is_ascii_alphabetic()) {
    return false;
  }
  chars.all(|c| c == '_' || c == '$' || c.is_ascii_alphanumeric())
}

/// Native `tools.<name>(args)` body: restore the tool's handler from
/// the registry, build `{ args, page, context, request, commands,
/// signal }` via the Object API (per-tool `commands` allow-list +
/// optional net-guarded `request`, both Rust-enforced; `signal` is a
/// standard `AbortSignal` fired on timeout), apply the handler and
/// await its result. When the manifest declared `timeoutMs`, the handler is raced
/// against that bound natively (same mechanism `invoke_step` uses) so
/// every caller — promoted MCP tool, `invoke_extension_tool`, or another
/// extension calling `tools.<name>` — is covered, not just the MCP
/// entry point. Returns a JS promise; the caller `await`s it. No
/// synthesized JS.
fn dispatch_tool<'js>(
  ctx: Ctx<'js>,
  idx: usize,
  call_args: Opt<Value<'js>>,
) -> Promised<impl std::future::Future<Output = rquickjs::Result<Value<'js>>> + 'js> {
  Promised::from(run_tool(ctx, idx, call_args.0))
}

/// Shared tool-invocation body behind both entry points: the JS-visible
/// `tools.<name>` callable ([`dispatch_tool`]) and the host-side native
/// invoke ([`invoke_tool_by_name`], which backs the MCP `invoke_extension_tool`
/// path without synthesizing a script).
async fn run_tool<'js>(ctx: Ctx<'js>, idx: usize, call_args: Option<Value<'js>>) -> rquickjs::Result<Value<'js>> {
  let d = tool_dispatch(&ctx, idx).map_err(|e| throw_script_error(&ctx, &e))?;

  let arg = Object::new(ctx.clone())?;
  let undef = Value::new_undefined(ctx.clone());
  arg.set("args", call_args.unwrap_or_else(|| undef.clone()))?;

  let g = ctx.globals();
  arg.set("page", g.get::<_, Value<'js>>("page").unwrap_or_else(|_| undef.clone()))?;
  arg.set(
    "context",
    g.get::<_, Value<'js>>("context").unwrap_or_else(|_| undef.clone()),
  )?;

  // Session-scoped capabilities the VM already installed as globals.
  // A handler used to get a strict subset of what a plain `run_script`
  // could reach, which forced extension authors into workarounds: no
  // `vars` meant module-level mutable state that silently vanished when
  // the session VM was reaped, and no `sidecars` meant a fresh process
  // spawn per call for work a long-lived helper already served.
  for name in FORWARDED_CONTEXT_KEYS {
    if let Ok(value) = g.get::<_, Value<'js>>(*name) {
      arg.set(*name, value)?;
    }
  }

  set_session_and_settings(&ctx, &arg, &d.name, &undef)?;

  // `log`: diagnostics attributed to the tool, so an extension does not
  // have to choose between `console.log` (captured per call, invisible
  // to the operator) and nothing.
  arg.set("log", extension_logger(&ctx, &d.name)?)?;

  // The tool's EFFECTIVE `allow.net` (declared manifest intersected
  // with the operator ceiling at registration; `None` ⇒ the realm's
  // policy alone, `Some` ⇒ default-deny against the list on top of it,
  // an empty list denies every host). It attenuates the two HTTP
  // capabilities handed to the handler, `ctx.request` and `ctx.fetch`:
  // both are the session's own client, refusing every host outside the
  // list on every hop. The globals the handler can also reach answer
  // to the realm's policy, which is the session's; a tool that must be
  // confined below the session runs in a session of its own.
  let net_policy: Option<Arc<[String]>> = d.allowed_net.clone();

  set_net_capabilities(&ctx, &arg, &g, net_policy.as_deref(), &undef)?;

  let procs = ctx.userdata::<SessionProcsUd>().map(|u| Arc::clone(&u.0));
  let commands = Class::instance(ctx.clone(), ExtensionCommandsJs::new(d.allowed_commands, procs))?;
  arg.set("commands", commands)?;

  // Cooperative cancellation: every handler gets a standard
  // `AbortSignal` that fires when its `timeoutMs` bound expires. The
  // timeout race below drops the handler's Rust future, but the JS
  // continuation keeps running on the VM — without the signal it would
  // be zombie work with no way to notice. Handlers pass it to
  // `fetch`/listeners exactly like any web `AbortSignal`.
  let signal = ferrijs::fetch::abort::fresh_instance(&ctx)?;
  arg.set("signal", signal.clone())?;

  // The same `allow.net` must also bind the global `fetch` and the
  // global `request` (facades over the same core). Both read the
  // active policy from VM userdata; `bracket_net` swaps the cell
  // around every poll of THIS handler's future so the list in effect
  // is whichever tool's continuation is running — correct under
  // nesting (a tool calling `tools.other`) and concurrent
  // interleaving (`Promise.all([tools.a(), tools.b()])`).

  let handler = d.handler;
  let timeout_ms = d.timeout_ms;
  let abort_ctx = ctx.clone();
  let inner = async move {
    let mp: MaybePromise<'js> = handler.call((arg,))?;
    let fut = mp.into_future::<Value<'js>>();
    match timeout_ms {
      Some(t) => {
        if let Ok(r) = tokio::time::timeout(Duration::from_millis(t), fut).await {
          r
        } else {
          let msg = format!("tool timed out after {t}ms");
          // Fire the handler's `ctx.signal` so its still-running JS
          // continuation (and any in-flight `fetch` holding the signal)
          // can stop instead of running on as zombie work.
          let _ = ferrijs::fetch::abort::abort_native(
            &signal,
            &abort_ctx,
            ferrijs::std::exceptions::DOMExceptionName::TimeoutError,
            &msg,
          );
          Err(throw_named(&ctx, "Error", msg))
        }
      },
      None => fut.await,
    }
  };
  inner.await
}

/// The handler context's `session` and `settings`.
fn set_session_and_settings<'js>(
  ctx: &Ctx<'js>,
  arg: &Object<'js>,
  name: &str,
  undef: &Value<'js>,
) -> rquickjs::Result<()> {
  // Copy what the handler context needs out of userdata and DROP the
  // guard before anything awaits. `Ctx::userdata` hands back a borrow
  // guard; holding one across the handler's execution blocks any nested
  // `store_userdata` for the whole call (the net-policy bracket does
  // exactly that), which deadlocks instead of failing.
  let (session_key, settings_json) = {
    let env = ctx.userdata::<crate::engine::ExtensionEnvUd>();
    match env.as_ref() {
      Some(e) => {
        let namespace = name.split('.').next().unwrap_or(name);
        let settings = e.settings.get(name).or_else(|| e.settings.get(namespace)).cloned();
        (e.session.clone(), settings)
      },
      None => (None, None),
    }
  };

  // `session`: which browser session (and therefore which environment)
  // this handler is driving. Without it a tool had to take the
  // environment as an argument, and an argument that disagreed with the
  // session key silently drove the wrong environment.
  //
  // The host hands over an already-resolved `<instance>:<context>` key, so
  // splitting it needs no knowledge of which instance names that host's
  // config defines.
  let session_value = match session_key {
    Some(key) => {
      let parsed = ferridriver::state::SessionKey::parse(&key);
      let obj = Object::new(ctx.clone())?;
      obj.set("key", key.as_str())?;
      obj.set("instance", &*parsed.instance)?;
      obj.set("context", &*parsed.context)?;
      obj.into_value()
    },
    None => undef.clone(),
  };
  arg.set("session", session_value)?;

  // `settings`: the operator's `[extensions.settings.<name>]` block for
  // this tool. A tool-specific entry wins over its namespace's entry, so
  // `acme.login` can be tuned without splitting the `acme` block.
  let settings_value = match &settings_json {
    Some(value) => json_to_js(ctx, value)?,
    None => Object::new(ctx.clone())?.into_value(),
  };
  arg.set("settings", settings_value)?;
  Ok(())
}

/// The handler context's `request` and `fetch`, attenuated to `net_policy`.
fn set_net_capabilities<'js>(
  ctx: &Ctx<'js>,
  arg: &Object<'js>,
  g: &Object<'js>,
  net_policy: Option<&[String]>,
  undef: &Value<'js>,
) -> rquickjs::Result<()> {
  let req_val: Value<'js> = g.get("request").unwrap_or_else(|_| undef.clone());
  let request_out: Value<'js> = match net_policy {
    Some(net) => match Class::<HttpClientJs>::from_value(&req_val) {
      Ok(cls) => {
        let inner = cls.borrow().inner_arc();
        let guarded =
          HttpClientJs::with_net(inner, net).map_err(|m| type_error(ctx, format!("extensions.allow.net: {m}")))?;
        Class::instance(ctx.clone(), guarded)?.into_js(ctx)?
      },
      Err(_) => req_val,
    },
    None => req_val,
  };
  arg.set("request", request_out)?;

  let fetch_out: Value<'js> = match (net_policy, ctx.userdata::<crate::engine::SessionFetchUd>()) {
    (Some(net), Some(session_fetch)) => {
      let declared = ferrijs::Permissions::none()
        .allow_net(net)
        .map_err(|m| type_error(ctx, format!("extensions.allow.net: {m}")))?;
      let backend: Arc<dyn ferrijs::fetch::FetchBackend> = Arc::new(session_fetch.0.attenuated(Arc::new(declared)));
      ferrijs::fetch::function(ctx, backend)?.into_value()
    },
    _ => g.get("fetch").unwrap_or_else(|_| undef.clone()),
  };
  arg.set("fetch", fetch_out)?;
  Ok(())
}

/// Host-side native invocation of a registered tool by manifest name —
/// what the MCP server's `invoke_extension_tool` / promoted-tool routes call.
/// Skips the script pipeline entirely (no synthesized one-liner, no
/// compile): the exact `run_tool` body behind `tools.<name>` runs, so
/// capability wrappers, `timeoutMs`, and the net-policy bracket apply
/// identically for every caller.
///
/// # Errors
///
/// When no tool `name` is installed, the registry is missing, `args`
/// cannot be converted, or the handler throws or times out.
pub async fn invoke_tool_by_name(
  ctx: &Ctx<'_>,
  name: &str,
  args: &serde_json::Value,
) -> Result<serde_json::Value, ScriptError> {
  let Some(idx) = crate::bindings::registry::tool_index_by_name(ctx, name)? else {
    return Err(ScriptError::internal(format!(
      "tool `{name}` is not installed in this session (its extension file may have failed to load — check the server log)"
    )));
  };
  let arg = json_to_js(ctx, args).map_err(|e| convert_caught(ctx, e, name))?;
  let value = run_tool(ctx.clone(), idx, Some(arg))
    .await
    .map_err(|e| convert_caught(ctx, e, name))?;
  Ok(crate::engine::value_to_json(ctx, value).unwrap_or(serde_json::Value::Null))
}

fn convert_caught(ctx: &Ctx<'_>, e: rquickjs::Error, name: &str) -> ScriptError {
  crate::engine::caught_to_script_error(rquickjs::CaughtError::from_error(ctx, e), name)
}
