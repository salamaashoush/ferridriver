//! `globalSetup` and `globalTeardown`: modules whose default export runs once,
//! before the first test and after the last. All of a run's hooks share one VM,
//! so a module they both import holds the same state for both, as in
//! Playwright's runner process.
//!
//! Playwright ref: `packages/playwright/src/runner/tasks.ts`
//! (`createGlobalSetupTask`, `createGlobalTeardownTask`).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rquickjs::promise::MaybePromise;
use rquickjs::{CatchResultExt, Function, JsLifetime, Object, Persistent, Value};

use ferridriver_test::config::TestConfig;
use ferridriver_test::model::{SuiteHookFn, TestFailure, TestHooks};

use crate::ExtensionBinding;
use crate::bundle::{
  CompiledBundle, CompiledBundleExt as _, bundle_and_compile_named, compile_bundled_source, eval_bundle_with,
  mark_multi_graph_realm,
};
use crate::engine::{ExtensionHost, RunContext, ScriptCaps, ScriptEngineConfig, Session};
use crate::error::ScriptError;
use crate::sidecar::SidecarSpec;

const RUNNER: &str = include_str!("global_hooks.js");

/// What the realm the hooks run in is given.
pub struct HookRealm {
  pub caps: ScriptCaps,
  pub sidecars: Vec<SidecarSpec>,
  pub extensions: Vec<ExtensionBinding>,
  pub host: ExtensionHost,
}

/// The hooks run in no test, so what they print goes to the terminal.
#[derive(Debug)]
struct Terminal;

impl ferrijs::ConsoleSink for Terminal {
  fn emit(&self, entry: &crate::ConsoleEntry) {
    use std::io::Write as _;
    let line = &entry.message;
    // A closed pipe is not the hook's problem.
    let _ = match entry.level {
      crate::ConsoleLevel::Warn | crate::ConsoleLevel::Error => writeln!(std::io::stderr(), "{line}"),
      _ => writeln!(std::io::stdout(), "{line}"),
    };
  }
}

#[derive(JsLifetime)]
struct RunnerExports(Persistent<Object<'static>>);

#[derive(JsLifetime)]
struct HookModule(RefCell<Option<Persistent<Value<'static>>>>);

struct HookFile {
  path: String,
  bundle: CompiledBundle,
}

struct GlobalHooks {
  runner: CompiledBundle,
  files: Vec<HookFile>,
  cwd: PathBuf,
  realm: HookRealm,
  /// The `FullConfig` each hook is called with.
  config: serde_json::Value,
  session: tokio::sync::Mutex<Option<Session>>,
}

#[derive(Clone, Copy)]
enum Call {
  SetUp(usize),
  UndoSetUp(usize),
  TearDown(usize),
}

/// The hooks `config` names, ready for a runner.
///
/// # Errors
///
/// Fails when a file does not exist or the hooks do not bundle.
pub async fn load(config: &TestConfig, cwd: &Path, realm: HookRealm) -> Result<TestHooks, ScriptError> {
  let setups = config.global_setup.len();
  let files: Vec<PathBuf> = config
    .global_setup
    .iter()
    .chain(&config.global_teardown)
    .map(|file| cwd.join(file))
    .collect();
  if files.is_empty() {
    return Ok(TestHooks::default());
  }
  // Modules two of the hooks import are linked once for both.
  mark_multi_graph_realm();
  let mut compiled = Vec::with_capacity(files.len());
  for (index, file) in files.iter().enumerate() {
    let path = file.to_string_lossy().into_owned();
    if !file.is_file() {
      let key = if index < setups {
        "globalSetup"
      } else {
        "globalTeardown"
      };
      return Err(ScriptError::internal(format!("{key}: {path} does not exist")));
    }
    let name = format!("ferridriver-global-hook-{index}.js");
    compiled.push(HookFile {
      path,
      bundle: bundle_and_compile_named(std::slice::from_ref(file), cwd, &name).await?,
    });
  }

  let hooks = Arc::new(GlobalHooks {
    runner: compile_bundled_source(RUNNER, "ferridriver-global-hooks.js", None).await?,
    files: compiled,
    cwd: cwd.to_path_buf(),
    realm,
    config: ferridriver_test::reporter::api::full_config(config),
    session: tokio::sync::Mutex::default(),
  });
  let step = |call: Call| -> SuiteHookFn {
    let hooks = Arc::clone(&hooks);
    Arc::new(move |_| {
      let hooks = Arc::clone(&hooks);
      Box::pin(async move { hooks.run(call).await })
    })
  };
  let close: SuiteHookFn = {
    let hooks = Arc::clone(&hooks);
    Arc::new(move |_| {
      let hooks = Arc::clone(&hooks);
      Box::pin(async move { hooks.close().await })
    })
  };
  Ok(TestHooks {
    global_setup_fns: (0..setups).map(|index| step(Call::SetUp(index))).collect(),
    global_teardown_fns: (0..setups)
      .rev()
      .map(|index| step(Call::UndoSetUp(index)))
      .chain((setups..files.len()).map(|index| step(Call::TearDown(index))))
      .chain(std::iter::once(close))
      .collect(),
  })
}

impl GlobalHooks {
  async fn run(&self, call: Call) -> Result<(), TestFailure> {
    self.call(call).await.map_err(|error| {
      let (Call::SetUp(index) | Call::UndoSetUp(index) | Call::TearDown(index)) = call;
      let bundle = &self.files[index].bundle;
      let stack = error
        .stack
        .as_deref()
        .filter(|stack| !stack.trim().is_empty())
        .map(|stack| bundle.remap_stack(stack));
      TestFailure {
        message: if stack.is_some() {
          error.message
        } else {
          bundle.format_error(&error)
        },
        stack,
        diff: None,
        screenshot: None,
        error_context: None,
      }
    })
  }

  async fn call(&self, call: Call) -> Result<(), ScriptError> {
    let mut session = self.session.lock().await;
    let live = match session.take() {
      Some(live) => session.insert(live),
      None => session.insert(self.start().await?),
    };
    let vm = live.vm_handle();
    let (name, index, loads) = match call {
      Call::SetUp(index) => ("setUp", index, true),
      Call::UndoSetUp(index) => ("undoSetUp", index, false),
      Call::TearDown(index) => ("tearDown", index, true),
    };
    let file = &self.files[index];
    if loads {
      eval_bundle_with(&vm, &file.bundle, |ctx, exports| {
        let exported: Value<'_> = exports
          .get("default")
          .map_err(|error| ScriptError::internal(error.to_string()))?;
        let held = ctx
          .userdata::<HookModule>()
          .ok_or_else(|| ScriptError::internal("global hooks are not loaded"))?;
        *held.0.borrow_mut() = Some(Persistent::save(ctx, exported));
        Ok(())
      })
      .await?;
    }
    let config = self.config.clone();
    let path = file.path.clone();
    let changed = crate::vm_with!(vm => |ctx| {
      let thrown = |error| crate::engine::caught_to_script_error(error, name);
      let runner = ctx
        .userdata::<RunnerExports>()
        .map(|held| held.0.clone())
        .ok_or_else(|| ScriptError::internal("global hooks are not loaded"))?;
      let runner = runner.restore(&ctx).catch(&ctx).map_err(thrown)?;
      let exported = ctx.userdata::<HookModule>().and_then(|held| held.0.borrow_mut().take());
      let exported = match exported {
        Some(exported) => exported.restore(&ctx).catch(&ctx).map_err(thrown)?,
        None => Value::new_undefined(ctx.clone()),
      };
      let config = crate::bindings::convert::json_to_js(&ctx, &config).catch(&ctx).map_err(thrown)?;
      let hook: Function<'_> = runner.get(name).catch(&ctx).map_err(thrown)?;
      let called: MaybePromise<'_> = hook.call((index, path, exported, config)).catch(&ctx).map_err(thrown)?;
      let answer: Value<'_> = called.into_future().await.catch(&ctx).map_err(thrown)?;
      Ok::<_, ScriptError>(answer.as_string().and_then(|text| text.to_string().ok()))
    })
    .await??;
    if let Some(changed) = changed {
      let changed: Vec<(String, String)> =
        serde_json::from_str(&changed).map_err(|error| ScriptError::internal(format!("process.env: {error}")))?;
      ferridriver_test::config::publish_suite_env(changed);
    }
    Ok(())
  }

  async fn start(&self) -> Result<Session, ScriptError> {
    let context = RunContext {
      vars: Arc::new(crate::vars::InMemoryVars::new()),
      script_root: self.cwd.clone(),
      artifacts: None,
      page: None,
      browser_context: None,
      request: None,
      browser: None,
      extensions: self.realm.extensions.clone(),
      host: self.realm.host,
      caps: self.realm.caps.clone(),
      session: None,
    };
    let engine = ScriptEngineConfig {
      sidecars: self.realm.sidecars.clone(),
      console_sink: Some(Arc::new(Terminal)),
      env: ferridriver_test::config::run_env(),
      ..ScriptEngineConfig::default()
    };
    let session = Session::create(engine, &context).await?;
    eval_bundle_with(&session.vm_handle(), &self.runner, |ctx, exports| {
      ctx
        .store_userdata(RunnerExports(Persistent::save(ctx, exports)))
        .map_err(|error| ScriptError::internal(error.to_string()))?;
      ctx
        .store_userdata(HookModule(RefCell::default()))
        .map_err(|error| ScriptError::internal(error.to_string()))?;
      Ok(())
    })
    .await?;
    Ok(session)
  }

  /// End the VM and what it started, so a next run begins with a new one.
  async fn close(&self) -> Result<(), TestFailure> {
    let Some(session) = self.session.lock().await.take() else {
      return Ok(());
    };
    session
      .close()
      .await
      .map_err(|error| TestFailure::msg(format!("closing the global hooks: {}", error.message)))
  }
}

/// `caps`, with every variable a `globalSetup` put in `process.env` readable:
/// the suite made them, so they are none of the host's to protect.
#[must_use]
pub fn caps_with_suite_env(caps: ScriptCaps) -> ScriptCaps {
  let names = ferridriver_test::config::suite_env().into_iter().map(|(name, _)| name);
  caps_reading(caps, names)
}

/// `caps`, with the variables `names` readable: ones a run was given for its
/// tests to read.
#[must_use]
pub fn caps_reading(mut caps: ScriptCaps, names: impl IntoIterator<Item = String>) -> ScriptCaps {
  for name in names {
    if !crate::engine::allows_whole_env(&caps.allow_env) && !caps.allow_env.contains(&name) {
      caps.allow_env.push(name);
    }
  }
  caps
}
