//! `ScriptEngine` + `Session`: ferridriver's realm over the `ferrijs`
//! runtime.
//!
//! [`ScriptEngine::run`] is the one-shot path (fresh VM, library/test
//! convenience). [`Session`] is the persistent path: one runtime reused
//! across many [`Session::execute`] calls so user `globalThis` state
//! survives between executions REPL-style while framework bindings
//! refresh each call. The production MCP server keeps a set of
//! [`Session`]s with a retention policy in
//! [`crate::session_table::SessionTable`].
//!
//! Everything generic about running JavaScript -- the event loop, the
//! limits, the deadline and its backstop, poisoning, the console, the
//! module loader, the standard library, `fetch`, the sandbox -- is the
//! runtime's. What lives here is ferridriver's: the `page` / `context` /
//! `browser` / `request` bindings, the extension registry, the BDD and
//! test surfaces, `vars`, `artifacts`, `commands`, `sidecars`, and the
//! policy the operator's config resolves to.

use std::sync::Arc;
use std::time::Duration;

use ferrijs::rquickjs;
use ferrijs::{ModulePolicy, Permissions, Runtime};
use rquickjs::function::Func;
use rquickjs::{Ctx, Object};

use crate::error::ScriptError;
use crate::result::ScriptResult;
use crate::vars::VarsStore;
use std::path::PathBuf;

use crate::bindings::convert::throw_named;
use crate::output_dir::OutputDir;

pub use ferrijs::RunOptions;
pub use ferrijs::runtime::{DEFAULT_MAX_CONSOLE_BYTES, DEFAULT_MAX_CONSOLE_ENTRIES, DEFAULT_MAX_CONSOLE_ENTRY_BYTES};

/// Default per-script wall-clock timeout (5 minutes).
pub const DEFAULT_TIMEOUT: Duration = ferrijs::limits::DEFAULT_TIMEOUT;

/// Default per-script memory quota (256 MiB).
pub const DEFAULT_MEMORY_LIMIT: usize = ferrijs::limits::DEFAULT_MEMORY_LIMIT;

/// Default per-script JS stack size (1 MiB).
pub const DEFAULT_STACK_SIZE: usize = ferrijs::limits::DEFAULT_STACK_SIZE;

/// Default GC trigger threshold (64 MiB). See
/// [`ferrijs::limits::DEFAULT_GC_THRESHOLD`].
pub const DEFAULT_GC_THRESHOLD: usize = ferrijs::limits::DEFAULT_GC_THRESHOLD;

/// Default cap on concurrently-retained persistent session VMs. When a
/// new session would exceed this, the least-recently-used idle VM is
/// evicted (its `globalThis` state is discarded; a later call rebuilds).
pub const DEFAULT_MAX_SESSION_VMS: usize = 64;

/// Default idle TTL: a session VM untouched this long is reaped on the
/// next `SessionTable::acquire`, independent of cap pressure, so a
/// long-running server does not pin dead sessions' memory indefinitely.
pub const DEFAULT_SESSION_IDLE_TTL: Duration = Duration::from_mins(30);

/// Configuration for the script engine.
#[derive(Debug, Clone)]
pub struct ScriptEngineConfig {
  pub default_timeout: Duration,
  pub default_memory_limit: usize,
  pub default_stack_size: usize,
  /// Cycle-GC trigger threshold in bytes. See [`DEFAULT_GC_THRESHOLD`].
  pub default_gc_threshold: usize,
  pub max_console_entries: usize,
  pub max_console_bytes: usize,
  pub max_console_entry_bytes: usize,
  /// Upper bound on persistent session VMs kept warm at once.
  pub max_session_vms: usize,
  /// Idle TTL for a session VM. `None` disables time-based reaping (only
  /// the `max_session_vms` LRU cap applies).
  pub session_idle_ttl: Option<Duration>,
  /// Declared sidecar processes exposed to scripts as `sidecars.connect(name)`.
  /// Empty ⇒ `sidecars.connect` rejects every name. Connecting is by name only
  /// (no arbitrary spawn from the sandbox).
  pub sidecars: Vec<crate::sidecar::SidecarSpec>,
  /// Where `sidecars.connect` keeps its live transports. `None` gives the
  /// session a pool of its own.
  pub sidecar_pool: Option<crate::bindings::SidecarPool>,
  /// When set, `console.*` calls stream to this sink as they happen and
  /// `ScriptResult.console` stays empty. `None` (the default) keeps the
  /// buffered form every machine consumer reads.
  pub console_sink: Option<Arc<dyn ferrijs::ConsoleSink>>,
  /// Values redacted from everything a run hands back: console entries,
  /// the returned value, and the failure. Redacting at the runtime means
  /// a host cannot forget to do it on one of the three paths.
  pub secrets: ferridriver::response::Secrets,
  /// Origin-scoped secrets available for blind injection via `secrets.fill`
  /// and metadata inspection via `secrets.list`. Every secret in this store
  /// is also automatically registered with the runtime redactor.
  pub scoped_secrets: Arc<ferridriver::secret_fill::ScopedSecretStore>,
  /// Ceiling on the artifacts root, enforced by whichever host owns the
  /// output directory. Carried here so a session published by
  /// `browser.bind()` inherits the ceiling of the VM that bound it.
  pub artifacts_budget: Option<ferridriver::response::OutputBudget>,
  /// Set only for a session published by a paused test: scripts get a
  /// `testDebug` global that inspects the pause and releases it.
  pub test_debug: Option<Arc<dyn crate::bindings::TestDebugControl>>,
  /// Identity this VM's actions are attributed with
  /// ([`ferridriver::trace::CallOrigin::script`]). An action gate reads it
  /// to tell a paused test's own calls from those of the client inspecting
  /// it -- pausing the inspector would leave nobody to resume.
  pub script_id: Option<String>,
  /// Variables the host publishes to the session over the process
  /// environment: into `process.env` where the realm's env grant covers
  /// the name, to every sidecar, and to a command that declares the name.
  /// A test run hands spec code its `baseURL` this way, because writing
  /// the environment of a process whose threads read it is undefined
  /// behaviour.
  pub env: Vec<(String, String)>,
}

impl Default for ScriptEngineConfig {
  fn default() -> Self {
    Self {
      default_timeout: DEFAULT_TIMEOUT,
      default_memory_limit: DEFAULT_MEMORY_LIMIT,
      default_stack_size: DEFAULT_STACK_SIZE,
      default_gc_threshold: DEFAULT_GC_THRESHOLD,
      max_console_entries: DEFAULT_MAX_CONSOLE_ENTRIES,
      max_console_bytes: DEFAULT_MAX_CONSOLE_BYTES,
      max_console_entry_bytes: DEFAULT_MAX_CONSOLE_ENTRY_BYTES,
      max_session_vms: DEFAULT_MAX_SESSION_VMS,
      session_idle_ttl: Some(DEFAULT_SESSION_IDLE_TTL),
      sidecars: Vec::new(),
      sidecar_pool: None,
      console_sink: None,
      secrets: ferridriver::response::Secrets::default(),
      scoped_secrets: Arc::new(ferridriver::secret_fill::ScopedSecretStore::default()),
      artifacts_budget: None,
      test_debug: None,
      script_id: None,
      env: Vec::new(),
    }
  }
}

impl ScriptEngineConfig {
  fn limits(&self) -> ferrijs::Limits {
    ferrijs::Limits {
      memory: self.default_memory_limit,
      stack: self.default_stack_size,
      gc_threshold: self.default_gc_threshold,
      timeout: Some(self.default_timeout),
      ..ferrijs::Limits::default()
    }
  }

  fn console(&self) -> ferrijs::ConsoleOptions {
    ferrijs::ConsoleOptions {
      max_entries: self.max_console_entries,
      max_bytes: self.max_console_bytes,
      max_entry_bytes: self.max_console_entry_bytes,
      sink: self.console_sink.clone(),
      ..ferrijs::ConsoleOptions::default()
    }
  }
}

/// The operator's declared secrets (plus any origin-scoped secrets) as the
/// runtime's redactor.
#[derive(Debug)]
struct SecretsRedactor {
  primary: ferridriver::response::Secrets,
  scoped: Arc<ferridriver::secret_fill::ScopedSecretStore>,
}

impl ferrijs::Redactor for SecretsRedactor {
  fn redact<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
    let first = self.primary.redact(text);
    if !self.scoped.has_redactions() {
      return first;
    }
    match first {
      std::borrow::Cow::Borrowed(s) => self.scoped.redact(s),
      std::borrow::Cow::Owned(s) => std::borrow::Cow::Owned(self.scoped.redact(&s).into_owned()),
    }
  }

  fn is_empty(&self) -> bool {
    self.primary.is_empty() && !self.scoped.has_redactions()
  }
}

/// The debugger's parked time, so a run held at a breakpoint is not a
/// run that timed out.
struct PauseClock;

impl ferrijs::PauseClock for PauseClock {
  fn parked_now(&self) -> Duration {
    ferridriver::pause::pause_clock().parked_now()
  }
}

/// Which host is running the extension/registry. Exposed to JS as the
/// native global `ferridriver.host` ("mcp" | "bdd" | "test" | "script") so one
/// extension file can branch its contributions -- e.g. only `tool`
/// under MCP, only `Given/When/Then` under the test runner -- without any
/// runtime cost (a single string set once per session).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExtensionHost {
  /// MCP server (`ferridriver mcp`) -- consumes `tool` registrations.
  Mcp,
  /// BDD test runner (`ferridriver bdd`) -- consumes step/hook defs.
  Bdd,
  /// Playwright-shaped test runner (`ferridriver test`) -- consumes
  /// `test`/`describe` registrations from `@ferridriver/test`.
  Test,
  /// Ad-hoc script (`ferridriver run` / `run_script`).
  #[default]
  Script,
}

impl ExtensionHost {
  /// Every host, in the order a report lists them. Pinned against
  /// `ferridriver_config::extension_manifest::EXTENSION_HOSTS`, which a
  /// manifest's `hosts` filter is validated against -- the two spellings
  /// of the same set must not drift.
  pub const ALL: &'static [Self] = &[Self::Mcp, Self::Bdd, Self::Test, Self::Script];

  #[must_use]
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Mcp => "mcp",
      Self::Bdd => "bdd",
      Self::Test => "test",
      Self::Script => "script",
    }
  }
}

/// Per-call execution context holding session-level state the script reaches
/// via globals (`vars`, `fs`, `artifacts`, and the optional browser bindings
/// `page` / `context` / `request`). A `None` entry skips installation of
/// the matching global so pure-compute scripts don't need the extra
/// infrastructure.
///
/// # Filesystem posture
///
/// A script reaches the filesystem the way Node does: `fs` is the
/// runtime's `node:fs`, and a relative path resolves against the process
/// cwd. `script_root` is where a relative ES module import resolves from,
/// and `artifacts` is where outputs are written by default -- anchors,
/// not boundaries. What confines a script is the realm's permissions
/// ([`ScriptCaps::permissions`]), which the operator's config resolves.
#[derive(Clone)]
pub struct RunContext {
  pub vars: Arc<dyn VarsStore>,
  /// Directory a relative ES module import resolves against.
  pub script_root: PathBuf,
  /// Optional dedicated output directory, exposed to scripts as `artifacts`.
  /// Typically `.ferridriver/artifacts/` alongside `script_root`.
  pub artifacts: Option<Arc<OutputDir>>,
  pub page: Option<ferridriver::Page>,
  pub browser_context: Option<Arc<ferridriver::context::BrowserContext>>,
  pub request: Option<Arc<ferridriver::http_client::HttpClient>>,
  /// Optional root `Browser` handle exposed as the `browser` global.
  pub browser: Option<Arc<ferridriver::Browser>>,
  /// Extension bindings to install on the `tools` global.
  pub extensions: Vec<crate::bindings::ExtensionBinding>,
  /// Which host is driving this session -- surfaced to JS as
  /// `ferridriver.host`. Defaults to [`ExtensionHost::Script`].
  pub host: ExtensionHost,
  /// The realm's policy and the operator's extension ceiling, resolved
  /// from config.
  pub caps: ScriptCaps,
  /// The session key this VM serves (`"<instance>:<context>"`), when the
  /// host has one. Surfaced to scripts and to extension handlers as
  /// `session`, so a tool can tell WHICH environment it is driving
  /// instead of taking that as an argument and silently disagreeing with
  /// the browser it was handed.
  pub session: Option<String>,
}

/// What the operator's config resolves to: the realm's permissions, the
/// command grants, and the extension ceiling. Built by the host
/// (MCP/CLI/BDD) from `ferridriver_config::ScriptingConfig`; the engine
/// only consumes it. Default is a script trusted as much as the host,
/// with an empty `process.env`.
#[derive(Debug, Clone)]
pub struct ScriptCaps {
  /// `process.env` contents -- already filtered to the operator's
  /// allow-list intersected with the real environment. Empty ⇒
  /// `process.env` is an empty object.
  pub env: std::collections::BTreeMap<String, String>,
  /// The names the operator allow-listed (`[scripting].allowEnv`),
  /// before intersecting with the real environment. Kept alongside
  /// [`Self::env`] because "not allow-listed" and "allow-listed but
  /// unset" are different diagnoses for an extension that declares an
  /// environment requirement, and `env` alone cannot tell them apart.
  pub allow_env: Vec<String>,
  /// The realm's grants for everything but `env`. Defaults to
  /// everything: a ferridriver script drives a browser it was handed,
  /// which is authority enough that a filesystem jail on top would be
  /// theatre. An operator narrows it through config.
  pub permissions: Permissions,
  /// First-party command grants exposed as `commands` /
  /// `ferridriver.commands` outside extension handlers.
  pub commands: std::collections::BTreeMap<String, crate::command_spec::CommandSpec>,
  /// Operator ceiling over extension capability manifests
  /// (`[extensions.policy]`). Enforced at tool registration: a tool's
  /// effective grants are its declared `allow` intersected with this.
  /// Default = fully open (manifests keep their declared authority).
  pub extension_policy: ferridriver_config::ExtensionPolicyConfig,
  /// Per-extension settings (`[extensions.settings.<name>]`), keyed by
  /// namespace or full tool name. Surfaced to a handler as `settings`.
  pub extension_settings: std::collections::BTreeMap<String, serde_json::Value>,
}

impl Default for ScriptCaps {
  fn default() -> Self {
    Self {
      env: std::collections::BTreeMap::new(),
      allow_env: Vec::new(),
      permissions: Permissions::all(),
      commands: std::collections::BTreeMap::new(),
      extension_policy: ferridriver_config::ExtensionPolicyConfig::default(),
      extension_settings: std::collections::BTreeMap::new(),
    }
  }
}

impl ScriptCaps {
  /// Attach the operator's per-extension settings.
  #[must_use]
  pub fn with_extension_settings(mut self, settings: std::collections::BTreeMap<String, serde_json::Value>) -> Self {
    self.extension_settings = settings;
    self
  }

  /// Resolve from an operator allow-list: only the named variables, and
  /// only those actually present in the process environment, are
  /// captured. A name not in the environment is silently absent (same
  /// as Node) -- it is never invented. An entry of `*` names them all:
  /// the operator's explicit choice to give scripts the environment Node
  /// gives a program, as a test suite written for Node expects.
  #[must_use]
  pub fn resolve(allow_env: &[String]) -> Self {
    let env = if allows_whole_env(allow_env) {
      std::env::vars().collect()
    } else {
      allow_env
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.clone(), v)))
        .collect()
    };
    Self {
      env,
      allow_env: allow_env.to_vec(),
      ..Self::default()
    }
  }

  /// Resolve from the operator's `[scripting]` section: the env
  /// allow-list, the command grants, and the realm permissions (or
  /// everything, when the section names none).
  #[must_use]
  pub fn from_scripting(cfg: &ferridriver_config::ScriptingConfig) -> Self {
    let mut caps = Self::resolve_with_commands(&cfg.allow_env, cfg.allow.commands.clone());
    if let Some(permissions) = &cfg.permissions {
      caps.permissions = permissions.clone();
    }
    caps
  }

  /// Resolve from env names and a pre-parsed command allow-list.
  #[must_use]
  pub fn resolve_with_commands(
    allow_env: &[String],
    commands: std::collections::BTreeMap<String, crate::command_spec::CommandSpec>,
  ) -> Self {
    let mut caps = Self::resolve(allow_env);
    caps.commands = commands;
    caps
  }

  /// Attach the operator extension-policy ceiling (`[extensions.policy]`).
  #[must_use]
  pub fn with_extension_policy(mut self, policy: ferridriver_config::ExtensionPolicyConfig) -> Self {
    self.extension_policy = policy;
    self
  }

  /// Narrow the realm's grants.
  #[must_use]
  pub fn with_permissions(mut self, permissions: Permissions) -> Self {
    self.permissions = permissions;
    self
  }

  /// The realm's policy: the grants, with `env` reduced to the
  /// allow-list.
  #[must_use]
  pub fn realm_permissions(&self) -> Permissions {
    let mut p = self.permissions.clone();
    p.env = if allows_whole_env(&self.allow_env) {
      ferrijs::permissions::Allow::All
    } else {
      ferrijs::permissions::Allow::Only(self.allow_env.clone())
    };
    p
  }
}

/// Whether `[scripting].allowEnv` names every variable (`"*"`).
#[must_use]
pub fn allows_whole_env(allow_env: &[String]) -> bool {
  allow_env.iter().any(|name| name == "*")
}

/// The session's durable persistent-process registry, stashed as
/// userdata so `tools.<name>` dispatch can hand a tool's `commands`
/// binding the registry without threading it through `RunContext`.
/// Re-installed (same `Arc`) on every VM (re)build by
/// [`crate::session_table::BrowserSession::run`], so a persistent
/// process outlives a VM rebuild but dies with the session record.
#[derive(rquickjs::JsLifetime)]
pub(crate) struct SessionProcsUd(pub(crate) std::sync::Arc<crate::session_procs::SessionProcs>);

/// The session key this VM serves plus the operator's per-extension
/// settings, stashed as userdata so `tools.<name>` dispatch can build a
/// handler's `session` / `settings` without threading them through every
/// call.
#[derive(rquickjs::JsLifetime)]
pub(crate) struct ExtensionEnvUd {
  pub(crate) session: Option<String>,
  pub(crate) settings: std::collections::BTreeMap<String, serde_json::Value>,
}

/// The session's `fetch` backend, stashed as userdata so a tool
/// dispatch can hand its handler an attenuated copy.
#[derive(rquickjs::JsLifetime)]
pub(crate) struct SessionFetchUd(pub(crate) Arc<crate::bindings::net_policy::SessionFetch>);

/// Sandboxed `QuickJS` scripting engine.
pub struct ScriptEngine {
  config: ScriptEngineConfig,
}

impl ScriptEngine {
  #[must_use]
  pub fn new(config: ScriptEngineConfig) -> Self {
    Self { config }
  }

  #[must_use]
  pub fn config(&self) -> &ScriptEngineConfig {
    &self.config
  }

  /// Run a script once in a throwaway VM with bound args. A one-shot
  /// convenience for library consumers and tests that need no
  /// continuity; the persistent MCP path uses
  /// [`crate::session_table::SessionTable`] instead.
  ///
  /// `args` is bound as the `args` global (positional) and never
  /// interpolated into `source` -- preventing prompt injection. No state
  /// survives the call.
  ///
  /// Boxed at the definition for the same reason as [`Session::create`],
  /// which it awaits: the future carries the engine config, and every
  /// caller would otherwise carry it too (`clippy::large_futures`).
  pub fn run<'a>(
    &'a self,
    source: &'a str,
    args: &'a [serde_json::Value],
    options: RunOptions,
    context: RunContext,
  ) -> impl std::future::Future<Output = ScriptResult> + Send + 'a {
    Box::pin(async move {
      let resources = Arc::new(crate::SessionResources::default());
      let mut result = match resources.create(self.config.clone(), &context).await {
        Ok(session) => session.execute(source, args, options, &context).await.result,
        Err(error) => ScriptResult::err(error, 0, Vec::new()),
      };
      if let Err(error) = resources.close().await {
        match &mut result.outcome {
          crate::result::Outcome::Error { error: original } => {
            use std::fmt::Write as _;
            let _ = write!(original.message, "; resource cleanup failed: {}", error.message);
          },
          crate::result::Outcome::Ok { .. } => result.outcome = crate::result::Outcome::Error { error },
        }
      }
      result
    })
  }
}

/// Outcome of one [`Session::execute`]: the script result plus whether
/// the VM was left in a state the caller must discard before the next
/// execution. Poisoning means the interpreter was force-halted mid-run
/// (timeout interrupt) or hit an allocation fault -- a plain JS `throw`
/// is NOT poisoning and leaves session state intact.
#[derive(Debug)]
pub struct SessionRun {
  pub result: ScriptResult,
  pub poisoned: bool,
}

impl From<ferrijs::Run<serde_json::Value>> for SessionRun {
  fn from(run: ferrijs::Run<serde_json::Value>) -> Self {
    let poisoned = run.poisoned;
    Self {
      result: run.into_result(),
      poisoned,
    }
  }
}

/// Cloneable handle to a session's interrupt deadline. Held by hosts
/// that re-arm it from outside the session (the test-runner bridge, for
/// `test.slow()` / `testInfo.setTimeout()`).
#[derive(Clone)]
pub struct Deadline(ferrijs::Deadline);

impl Deadline {
  /// Whether the interrupt handler force-halted the interpreter for this
  /// deadline. See [`ferrijs::Deadline::force_halted`].
  #[must_use]
  pub fn force_halted(&self) -> bool {
    self.0.force_halted()
  }
}

impl ferridriver_test::host::DeadlineControl for Deadline {
  fn arm(&self, timeout: Duration) {
    self.0.arm(timeout);
  }

  fn disarm(&self) {
    self.0.disarm();
  }
}

/// Add the host's published variables to `process.env`, each only where
/// the realm's env grant covers its name, as one from the process
/// environment would be. The runtime builds `process.env` from the process
/// environment alone and freezes it, so the object is rebuilt rather than
/// written to.
fn publish_process_env(ctx: &Ctx<'_>, caps: &ScriptCaps, published: &[(String, String)]) -> rquickjs::Result<()> {
  let permissions = caps.realm_permissions();
  publish_process_env_if(ctx, published, |name| permissions.check_env(name).is_ok())
}

fn publish_process_env_if(
  ctx: &Ctx<'_>,
  published: &[(String, String)],
  allowed: impl Fn(&str) -> bool,
) -> rquickjs::Result<()> {
  let granted: Vec<&(String, String)> = published.iter().filter(|(name, _)| allowed(name)).collect();
  if granted.is_empty() {
    return Ok(());
  }
  let process: rquickjs::Object<'_> = ctx.globals().get("process")?;
  let inherited: rquickjs::Object<'_> = process.get("env")?;
  let env = rquickjs::Object::new(ctx.clone())?;
  for name in inherited.keys::<String>() {
    let name = name?;
    let value: rquickjs::Value<'_> = inherited.get(name.as_str())?;
    env.set(name, value)?;
  }
  for (name, value) in granted {
    env.set(name.as_str(), value.as_str())?;
  }
  let freeze: rquickjs::Function<'_> = ctx.globals().get::<_, rquickjs::Object<'_>>("Object")?.get("freeze")?;
  freeze.call::<_, rquickjs::Value<'_>>((env.clone(),))?;
  process.set("env", env)
}

/// Everything ferridriver installs once per realm, as the runtime's
/// extension: userdata the bindings read, the class prototypes, the
/// session-stable globals, the extension registry and every loaded
/// extension's contributions.
struct FerridriverExtension {
  resources: Arc<crate::SessionResources>,
  vars: Arc<dyn VarsStore>,
  artifacts: Option<Arc<OutputDir>>,
  host: ExtensionHost,
  caps: ScriptCaps,
  session: Option<String>,
  extensions: Vec<crate::bindings::ExtensionBinding>,
  sidecars: Vec<crate::sidecar::SidecarSpec>,
  sidecar_pool: Option<crate::bindings::SidecarPool>,
  test_debug: Option<Arc<dyn crate::bindings::TestDebugControl>>,
  script_id: Option<String>,
  fetch: Arc<crate::bindings::net_policy::SessionFetch>,
  env: Arc<crate::session_host::SessionScriptConfig>,
  published_env: Vec<(String, String)>,
  running_test: crate::bindings::uncaught::RunningTest,
}

impl ferrijs::Extension for FerridriverExtension {
  fn name(&self) -> &'static str {
    "ferridriver"
  }

  fn modules(&self, registry: &mut ferrijs::ModuleRegistry) -> Result<(), String> {
    crate::bindings::native_modules::register(registry)
  }

  fn loaders(&self) -> Vec<(ferrijs::modules::BoxResolver, ferrijs::modules::BoxLoader)> {
    crate::bindings::native_modules::provided_loaders()
  }

  fn require_hook(&self) -> Option<Arc<dyn ferrijs::RequireHook>> {
    Some(Arc::new(crate::bindings::native_modules::FerridriverRequire))
  }

  fn install_async<'js>(
    &self,
    ctx: Ctx<'js>,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = rquickjs::Result<()>> + 'js>> {
    let vars = Arc::clone(&self.vars);
    let artifacts = self.artifacts.clone();
    let host = self.host;
    let caps = self.caps.clone();
    let session = self.session.clone();
    let extensions = self.extensions.clone();
    let sidecars = self.sidecars.clone();
    let sidecar_pool = self.sidecar_pool.clone();
    let test_debug = self.test_debug.clone();
    let script_id = self.script_id.clone();
    let fetch = Arc::clone(&self.fetch);
    let env = Arc::clone(&self.env);
    let published_env = self.published_env.clone();
    let running_test = self.running_test.clone();
    let browser_resources = Arc::clone(&self.resources.browsers);
    let procs = Arc::clone(&self.resources.procs);
    Box::pin(async move {
      let _ = ctx.store_userdata(crate::bindings::browser_type::BrowserResourcesUd(browser_resources));
      crate::bindings::mock::install_embedded_response_bridge(&ctx)?;
      if let Some(id) = &script_id {
        crate::bindings::call_site::set_script_id(&ctx, id);
      }
      // The operator extension-policy ceiling. Must precede
      // `install_extensions`: `defineTool` reads it to clamp each
      // manifest's `allow` down to the effective grants.
      let _ = ctx.store_userdata(crate::bindings::registry::ExtensionPolicyUd(
        caps.extension_policy.clone(),
      ));
      // Session identity + per-extension settings for tool dispatch.
      let _ = ctx.store_userdata(ExtensionEnvUd {
        session: session.clone(),
        settings: caps.extension_settings.clone(),
      });
      let _ = ctx.store_userdata(SessionFetchUd(fetch));
      let _ = ctx.store_userdata(crate::bindings::uncaught::RunningTestUd(running_test));
      // The scripting environment itself, so `browser.bind()` can publish a
      // session that runs scripts with the SAME sandboxes, caps and
      // extensions this VM has -- a bound browser nobody can script is not a
      // session, it is a registry entry.
      let _ = ctx.store_userdata(crate::session_host::ScriptEnvUd(env));
      // Native route-handler registry (context userdata): session-once
      // so `page.route` works on ANY page (script-launched
      // `context.newPage()`, not just the MCP-prebound one whose
      // `install_page` also creates it).
      crate::bindings::page::ensure_page_callbacks(&ctx);

      // `testDebug`, only for a session a paused test published. Absent
      // otherwise, so a script can feature-detect the pause rather than
      // calling into a control that would have nothing to release.
      if let Some(control) = test_debug {
        crate::bindings::test_debug::install(&ctx, control)?;
      }

      // Session-stable bindings: install ONCE, not per `execute`. Class
      // prototypes are idempotent; `vars`/`artifacts`/`browser_type`
      // back onto Arcs that never change for a session's lifetime. Only
      // per-call-variant handles (page/context/request/browser/args)
      // refresh in `execute`.
      crate::bindings::define_classes(&ctx)?;
      install_vars(&ctx, vars)?;
      publish_process_env(&ctx, &caps, &published_env)?;
      crate::bindings::runtime::mirror_global(&ctx, "fs")?;
      crate::bindings::runtime::mirror_global(&ctx, "process")?;
      let _ = ctx.store_userdata(SessionProcsUd(Arc::clone(&procs)));
      install_commands(&ctx, &caps, Some(procs))?;
      if let Some(artifacts) = artifacts {
        crate::bindings::install_artifacts(&ctx, artifacts)?;
      }
      crate::bindings::install_browser_type(&ctx)?;
      crate::bindings::install_android(&ctx)?;

      // expect() global (Jest value matchers, Playwright web-first
      // matchers, asymmetric matchers, expect.poll).
      crate::bindings::expect::install_expect(&ctx)?;

      // The unified extension registry (userdata) + native contribution
      // points (`Given`/`When`/`Then`/`defineTool`/...). Must precede
      // `install_extensions`: evaluating an extension's bytecode registers
      // its tools/steps through this native surface.
      crate::bindings::install_bdd(&ctx)?;

      // Playwright-shaped `test`/`describe` registration surface. Every
      // host gets it: an extension or a step file that builds a fixture
      // chain with `test.extend` / `mergeTests` must be able to do so
      // wherever it is loaded. Only `ferridriver test` CONSUMES what
      // registering leaves behind.
      crate::bindings::test::install_test(&ctx)?;

      // `sidecars.connect(name)` -- declared external processes driven over
      // fd 3/4. Connect is by declared name only; no arbitrary spawn.
      crate::bindings::install_sidecars(&ctx, &sidecars, sidecar_pool)?;

      crate::bindings::runtime::install_host(&ctx, host.as_str())?;
      crate::bindings::runtime::install_totp(&ctx)?;
      crate::bindings::runtime::install_analyze_trace(&ctx)?;

      crate::bindings::install_extensions(&ctx, &extensions).await?;
      // Every extension has now contributed. `defineFixtures` appends to
      // the base fixture chain in place, and every `test.extend` from
      // here on COPIES that chain -- so the base has to stop moving
      // before the first bundle links against it.
      crate::bindings::test::seal_base_fixtures(&ctx).map_err(|e| throw_named(&ctx, "Error", e.message))?;
      Ok(())
    })
  }
}

/// A persistent runtime reused across many script executions for one
/// logical session.
///
/// User state on `globalThis` survives across [`execute`] calls
/// REPL-style; a script's own top-level declarations are scoped to that
/// run. Framework bindings (`page`, `context`, `request`, `browser`,
/// `console`, `args`) are reinstalled every call so they always reflect
/// current session state. Extension bindings are installed once at
/// creation.
///
/// [`execute`]: Session::execute
pub struct Session {
  resources: Arc<crate::SessionResources>,
  rt: Runtime,
  config: ScriptEngineConfig,
  default_request: Arc<ferridriver::http_client::HttpClient>,
  fetch: Arc<crate::bindings::net_policy::SessionFetch>,
}

impl Session {
  /// Build the persistent VM: runtime, resource limits, sandbox-rooted
  /// module loader, context, and one-time extension install. The module
  /// loader is bound to `context.script_root` for the VM's lifetime, so a
  /// session must always be driven with the same `script_root`.
  ///
  /// Boxed at the definition: the future carries the whole engine
  /// config, and every caller that awaits it would otherwise carry it
  /// too (`clippy::large_futures`). One allocation next to building a
  /// `QuickJS` runtime is noise.
  pub fn create(
    config: ScriptEngineConfig,
    context: &RunContext,
  ) -> impl std::future::Future<Output = Result<Self, ScriptError>> + Send + '_ {
    Box::pin(async move {
      let resources = Arc::new(crate::SessionResources::default());
      match resources.create(config, context).await {
        Ok(session) => Ok(session),
        Err(mut error) => {
          if let Err(cleanup) = resources.close().await {
            use std::fmt::Write as _;
            let _ = write!(error.message, "; resource cleanup failed: {}", cleanup.message);
          }
          Err(error)
        },
      }
    })
  }

  pub(crate) fn create_with_resources(
    config: ScriptEngineConfig,
    context: &RunContext,
    resources: Arc<crate::SessionResources>,
  ) -> impl std::future::Future<Output = Result<Self, ScriptError>> + Send + '_ {
    Box::pin(async move {
      let default_request = Arc::new(ferridriver::http_client::HttpClient::new(
        ferridriver::http_client::HttpClientOptions::default(),
      ));
      let fetch = Arc::new(crate::bindings::net_policy::SessionFetch::new(
        context.request.clone().unwrap_or_else(|| Arc::clone(&default_request)),
      ));
      // Snapshot for the `browser.bind()` script host. The engine config
      // goes without its console sink: that sink belongs to THIS process's
      // stdout, and a session host routes each run's output to whichever
      // client asked for it.
      let env = Arc::new(crate::session_host::SessionScriptConfig {
        script_root: context.script_root.clone(),
        artifacts: context.artifacts.clone(),
        caps: context.caps.clone(),
        extensions: context.extensions.clone(),
        engine: ScriptEngineConfig {
          console_sink: None,
          ..config.clone()
        },
      });
      let running_test = crate::bindings::uncaught::RunningTest::default();
      let extension = FerridriverExtension {
        resources: Arc::clone(&resources),
        vars: Arc::clone(&context.vars),
        artifacts: context.artifacts.clone(),
        host: context.host,
        caps: context.caps.clone(),
        session: context.session.clone(),
        extensions: context.extensions.clone(),
        sidecars: config
          .sidecars
          .iter()
          .map(|spec| crate::sidecar::SidecarSpec {
            env: config.env.iter().chain(&spec.env).cloned().collect(),
            ..spec.clone()
          })
          .collect(),
        sidecar_pool: config.sidecar_pool.clone(),
        test_debug: config.test_debug.clone(),
        script_id: config.script_id.clone(),
        fetch: Arc::clone(&fetch),
        env,
        published_env: config.env.clone(),
        running_test: running_test.clone(),
      };
      resources.procs.publish_env(&config.env);
      let script_root = context.script_root.clone();
      let builder = Runtime::builder()
        .limits(config.limits())
        .console(config.console())
        .modules(ModulePolicy::new(&script_root))
        .process(ferrijs::ProcessOptions {
          cwd: Some(script_root.to_string_lossy().into_owned()),
          argv: vec!["script".to_string()],
          ..ferrijs::ProcessOptions::default()
        })
        .identity(ferrijs::Identity::new("ferridriver", env!("CARGO_PKG_VERSION")))
        .permissions(context.caps.realm_permissions())
        .pause_clock(Arc::new(PauseClock))
        .fs_global(true)
        .on_uncaught(move |error| running_test.uncaught(error))
        .fetch(Arc::clone(&fetch) as Arc<dyn ferrijs::fetch::FetchBackend>)
        .extension(ferrimock::scripting::FerrimockExtension)
        .extension(extension)
        .redactor(Arc::new(SecretsRedactor {
          primary: config.secrets.clone(),
          scoped: Arc::clone(&config.scoped_secrets),
        }));
      let rt = builder.build().await?;
      Ok(Self {
        resources,
        rt,
        config,
        default_request,
        fetch,
      })
    })
  }

  #[must_use]
  pub fn browser_resources(&self) -> Arc<ferridriver::BrowserResources> {
    Arc::clone(&self.resources.browsers)
  }

  #[must_use]
  pub fn resources(&self) -> Arc<crate::SessionResources> {
    Arc::clone(&self.resources)
  }

  /// Publish additional host environment variables into an already-created
  /// session (`process.env` where the realm's env grant permits, plus child
  /// processes spawned by the session). Used when a test worker reuses the
  /// collection VM after `webServer` startup publishes `FERRIDRIVER_BASE_URL`.
  ///
  /// # Errors
  ///
  /// Returns an error if the VM is closed or updating `process.env` throws.
  pub async fn publish_env(&self, published: &[(String, String)]) -> Result<(), ScriptError> {
    if published.is_empty() {
      return Ok(());
    }
    self.resources.procs.publish_env(published);
    let published = published.to_vec();
    let vm = self.rt.handle();
    crate::vm_with!(&vm => |ctx| {
      let Some(permissions) = ferrijs::std::permissions::container(&ctx) else {
        return Ok::<(), ScriptError>(());
      };
      publish_process_env_if(&ctx, &published, |name| permissions.check_env(name).is_ok())
        .map_err(|e| caught_to_script_error(rquickjs::CaughtError::from_error(&ctx, e), "publish_env"))
    })
    .await?
  }

  /// Close the session's browsers, then stop its processes.
  ///
  /// # Errors
  ///
  /// When closing a browser or stopping a process fails.
  pub async fn close(&self) -> Result<(), ScriptError> {
    self.resources.close().await
  }

  /// Give what runs next in the VM until `limit` from now, or for as long as
  /// it takes. Set from inside the VM, once what ran before has let go of it:
  /// from outside it would give a loop that is about to be halted more time.
  ///
  /// # Errors
  ///
  /// When the VM has shut down.
  pub async fn start_phase(&self, limit: Option<Duration>) -> Result<(), ScriptError> {
    let deadline = self.rt.deadline();
    let begin = move |_: &Ctx<'_>| match limit {
      Some(limit) => deadline.arm(limit),
      None => deadline.disarm(),
    };
    self.vm_handle().with_sync(begin).await
  }

  /// How a phase on the budget of `progress`'s test ended. One the VM was
  /// halted in never does: the budget, which the halt goes by, runs out for
  /// the runner now, and it is the one to say so.
  pub async fn settle<T>(&self, progress: &ferridriver_test::model::AttemptProgress, ended: T) -> T {
    /// How far the VM's clock and the runner's may be apart.
    const APART: Duration = Duration::from_millis(50);
    // The VM stays marked as halted, so an earlier phase may have done it.
    let over = progress.remaining().is_some_and(|left| left < APART);
    if self.retire_if_halted(progress) && over {
      return std::future::pending().await;
    }
    ended
  }

  /// Keep a VM that was halted, wherever it happened to be, from running
  /// another test. Answers whether it was.
  pub fn retire_if_halted(&self, progress: &ferridriver_test::model::AttemptProgress) -> bool {
    let halted = self.rt.deadline().force_halted();
    if halted || self.poisoned() {
      progress.retire_worker();
    }
    halted
  }

  /// A cloneable handle to the same deadline [`Self::start_phase`]
  /// drives, for a host that re-arms from somewhere the session itself
  /// cannot be held (`testInfo.setTimeout()` reaching in from a bridge
  /// the runner owns).
  #[must_use]
  pub fn deadline(&self) -> Deadline {
    Deadline(self.rt.deadline())
  }

  /// The session's VM-loop handle. The BDD core clones this to drive
  /// registered JS step functions back over the async bridge (same
  /// mechanism as `page.route` cross-task dispatch).
  #[must_use]
  pub fn vm_handle(&self) -> ferrijs::VmHandle {
    self.rt.handle()
  }

  /// The runtime underneath, for a host that needs the realm's own
  /// surface (its container, its registry).
  #[must_use]
  pub fn runtime(&self) -> &Runtime {
    &self.rt
  }

  /// Whether a run left the heap untrustworthy.
  #[must_use]
  pub fn poisoned(&self) -> bool {
    self.rt.poisoned()
  }

  /// Per-call framework globals (`page`, `context`, ...).
  fn globals_install(&self, context: &RunContext) -> GlobalsInstall {
    GlobalsInstall {
      page: context.page.clone(),
      browser_context: context.browser_context.clone(),
      request: context.request.clone(),
      default_request: Arc::clone(&self.default_request),
      browser: context.browser.clone(),
      scoped_secrets: Arc::clone(&self.config.scoped_secrets),
      vm: self.rt.handle(),
      fetch: Arc::clone(&self.fetch),
    }
  }

  /// Execute one script against the persistent VM. Framework globals are
  /// refreshed from `context` first; user `globalThis` state from prior
  /// executions is preserved.
  ///
  /// The source is wrapped in an async IIFE, so top-level `return <value>`
  /// surfaces as the run result. For ES-module sources (TypeScript,
  /// `import`/`export`) bundle them first and use [`Self::execute_module`].
  pub async fn execute(
    &self,
    source: &str,
    args: &[serde_json::Value],
    options: RunOptions,
    context: &RunContext,
  ) -> SessionRun {
    if let Err(error) = self.resources.ensure_open() {
      return SessionRun {
        result: ScriptResult::err(error, 0, Vec::new()),
        poisoned: self.poisoned(),
      };
    }
    let install = self.globals_install(context);
    let source = source.to_string();
    let args = args.to_vec();
    let run = self.rt.run(
      options,
      Box::new(move |ctx| {
        Box::pin(async move {
          install_call_globals(&ctx, install)?;
          ferrijs::script_body(&ctx, &source, &args).await
        })
      }),
    );
    let run = match self.resources.run_until_closed(run).await {
      Ok(run) => run,
      Err(error) => {
        return SessionRun {
          result: ScriptResult::err(error, 0, Vec::new()),
          poisoned: self.poisoned(),
        };
      },
    };
    self.finish(run)
  }

  /// Execute a precompiled bundled ES module against the persistent VM --
  /// the TypeScript / `import` / `export` path. Framework globals
  /// (`args`, `page`, `console`, ...) are installed exactly as for
  /// [`Self::execute`]; top-level `await` is native to the module.
  ///
  /// A module cannot use top-level `return`, so the run's result value is
  /// the module's `default` export (`null` when it has none). Error
  /// locations are remapped through the bundle's source map back to the
  /// original `.ts`/`.js` position.
  pub async fn execute_module(
    &self,
    bundle: &crate::bundle::CompiledBundle,
    args: &[serde_json::Value],
    options: RunOptions,
    context: &RunContext,
  ) -> SessionRun {
    if let Err(error) = self.resources.ensure_open() {
      return SessionRun {
        result: ScriptResult::err(error, 0, Vec::new()),
        poisoned: self.poisoned(),
      };
    }
    let install = self.globals_install(context);
    let bytecode = Arc::clone(&bundle.bytecode);
    let graph = bundle.graph.clone();
    let mapper = bundle.mapper();
    let args = args.to_vec();
    let run = self.rt.run(
      options,
      Box::new(move |ctx| {
        Box::pin(async move {
          install_call_globals(&ctx, install)?;
          if let Some(graph) = &graph {
            ferrijs::modules::stage_graph(&ctx, graph);
          }
          let value = ferrijs::module_body(&ctx, &bytecode, mapper, &args).await?;
          // A module that registered a tool at its top level has no
          // callable until the bindings are rebuilt.
          crate::bindings::rebuild_tool_bindings(&ctx)
            .map_err(|e| ScriptError::internal(format!("rebuild tool bindings: {e}")))?;
          Ok(value)
        })
      }),
    );
    let run = match self.resources.run_until_closed(run).await {
      Ok(run) => run,
      Err(error) => {
        return SessionRun {
          result: ScriptResult::err(error, 0, Vec::new()),
          poisoned: self.poisoned(),
        };
      },
    };
    let run = match run.result {
      Err(mut e) => {
        if let Some(line) = e.line
          && let Some((src, sl, sc)) = bundle.remap(line, e.column.unwrap_or(1))
        {
          e.message = format!("{} (at {src}:{sl}:{sc})", e.message);
        }
        ferrijs::Run { result: Err(e), ..run }
      },
      ok => ferrijs::Run { result: ok, ..run },
    };
    self.finish(run)
  }

  /// Invoke a registered extension tool by manifest name against the
  /// persistent VM -- the native path behind the MCP `invoke_extension_tool` /
  /// promoted-tool routes. Framework globals are refreshed exactly as
  /// for [`Self::execute`], but nothing is compiled: dispatch goes
  /// straight through the same body the `tools.<name>` binding uses, so
  /// capability wrappers and `timeoutMs` apply identically. `tool_args`
  /// becomes the handler's `args` value; the run's result is the
  /// handler's resolved return value.
  pub async fn execute_tool(
    &self,
    name: &str,
    tool_args: serde_json::Value,
    options: RunOptions,
    context: &RunContext,
  ) -> SessionRun {
    if let Err(error) = self.resources.ensure_open() {
      return SessionRun {
        result: ScriptResult::err(error, 0, Vec::new()),
        poisoned: self.poisoned(),
      };
    }
    let install = self.globals_install(context);
    let name = name.to_string();
    let run = self.rt.run(
      options,
      Box::new(move |ctx| {
        Box::pin(async move {
          install_call_globals(&ctx, install)?;
          crate::bindings::invoke_tool_by_name(&ctx, &name, &tool_args).await
        })
      }),
    );
    let run = match self.resources.run_until_closed(run).await {
      Ok(run) => run,
      Err(error) => {
        return SessionRun {
          result: ScriptResult::err(error, 0, Vec::new()),
          poisoned: self.poisoned(),
        };
      },
    };
    self.finish(run)
  }

  fn finish(&self, mut run: ferrijs::Run<serde_json::Value>) -> SessionRun {
    if let Ok(value) = &mut run.result {
      self.rt.redact_value(value);
    }
    let _ = &self.config;
    run.into()
  }
}

/// A caught JS failure as a [`ScriptError`], with a snippet of `source`
/// when the failure carries a line.
#[must_use]
pub(crate) fn caught_to_script_error(caught: rquickjs::CaughtError<'_>, source: &str) -> ScriptError {
  ScriptError::from_caught_unmapped(caught, source, 0)
}

pub(crate) use ferrijs::value::value_to_json;

fn install_vars(ctx: &Ctx<'_>, vars: Arc<dyn VarsStore>) -> rquickjs::Result<()> {
  let obj = Object::new(ctx.clone())?;

  {
    let v = Arc::clone(&vars);
    obj.set("get", Func::from(move |name: String| v.get(&name)))?;
  }
  {
    let v = Arc::clone(&vars);
    obj.set(
      "set",
      Func::from(move |name: String, value: String| {
        v.set(&name, value);
      }),
    )?;
  }
  {
    let v = Arc::clone(&vars);
    obj.set("has", Func::from(move |name: String| v.has(&name)))?;
  }
  {
    let v = Arc::clone(&vars);
    obj.set(
      "delete",
      Func::from(move |name: String| {
        v.delete(&name);
      }),
    )?;
  }
  obj.set("keys", Func::from(move || vars.keys()))?;

  ctx.globals().set("vars", obj)?;
  crate::bindings::runtime::mirror_global(ctx, "vars")?;
  Ok(())
}

fn install_commands(
  ctx: &Ctx<'_>,
  caps: &ScriptCaps,
  procs: Option<Arc<crate::session_procs::SessionProcs>>,
) -> rquickjs::Result<()> {
  let commands = rquickjs::class::Class::instance(
    ctx.clone(),
    crate::bindings::ExtensionCommandsJs::new(Arc::new(caps.commands.clone()), procs),
  )?;
  ctx.globals().set("commands", commands)?;
  crate::bindings::runtime::mirror_global(ctx, "commands")?;
  Ok(())
}

/// Everything `install_call_globals` needs. Bundled into a struct so the
/// helper stays under the clippy arity limit as the binding surface grows.
struct GlobalsInstall {
  page: Option<ferridriver::Page>,
  browser_context: Option<Arc<ferridriver::context::BrowserContext>>,
  request: Option<Arc<ferridriver::http_client::HttpClient>>,
  default_request: Arc<ferridriver::http_client::HttpClient>,
  browser: Option<Arc<ferridriver::Browser>>,
  scoped_secrets: Arc<ferridriver::secret_fill::ScopedSecretStore>,
  /// VM-loop handle -- passed to `install_page` so `page.route`
  /// callbacks can dispatch back into JS from a separate tokio task.
  vm: ferrijs::VmHandle,
  fetch: Arc<crate::bindings::net_policy::SessionFetch>,
}

/// Reinstall ONLY the per-call-variant globals: whichever of `page` /
/// `context` / `request` / `browser` the run context carries (their
/// backend handles are re-resolved every call), and the client `fetch`
/// sends through. `vars` / `fs` / `artifacts` / `browser_type` / class
/// prototypes are session-stable and installed once at creation;
/// `args` and `console` are the runtime's, refreshed by the run bracket.
fn install_call_globals(ctx: &Ctx<'_>, inst: GlobalsInstall) -> Result<(), ScriptError> {
  let fail = |e: rquickjs::Error| ScriptError::internal(format!("failed to install globals: {e}"));
  let secrets_page = inst.page.clone();
  if let Some(page) = inst.page {
    crate::bindings::install_page(ctx, page, inst.vm.clone()).map_err(fail)?;
  }
  crate::bindings::install_secrets(ctx, inst.scoped_secrets, secrets_page).map_err(fail)?;
  if let Some(bcx) = inst.browser_context {
    crate::bindings::install_browser_context(ctx, bcx).map_err(fail)?;
  }
  if let Some(browser) = inst.browser {
    crate::bindings::install_browser(ctx, browser).map_err(fail)?;
  }
  match inst.request {
    Some(req) => {
      inst.fetch.set_client(Arc::clone(&req));
      crate::bindings::install_request(ctx, req).map_err(fail)?;
    },
    // `fetch` is always present; with no session HTTP context it uses a
    // session-stable default one (no shared cookies). Same net posture
    // as the `request` binding when absent.
    None => inst.fetch.set_client(inst.default_request),
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::{ScriptCaps, allows_whole_env};

  #[test]
  fn an_allow_env_star_exposes_the_whole_environment() {
    let caps = ScriptCaps::resolve(&["*".to_owned()]);
    assert!(allows_whole_env(&caps.allow_env));
    // Every variable, under the name the OS keeps it by (Windows keeps
    // `Path`, not `PATH`).
    assert_eq!(caps.env, std::env::vars().collect::<std::collections::BTreeMap<_, _>>());
    assert!(caps.realm_permissions().env.is_all());

    let listed = ScriptCaps::resolve(&["PATH".to_owned()]);
    assert_eq!(listed.env.len(), 1);
    assert_eq!(listed.realm_permissions().env.entries(), ["PATH".to_owned()]);
  }

  #[tokio::test]
  async fn ferrimock_extension_coexists_with_fetch_globals_in_script_vm() {
    use super::{ExtensionHost, RunContext, RunOptions, ScriptCaps, ScriptEngine, ScriptEngineConfig};
    use crate::result::Outcome;
    use crate::vars::InMemoryVars;
    use std::sync::Arc;

    let tmp = tempfile::tempdir().expect("tempdir");
    let ctx = RunContext {
      vars: Arc::new(InMemoryVars::new()),
      script_root: tmp.path().to_path_buf(),
      artifacts: None,
      page: None,
      browser_context: None,
      request: None,
      browser: None,
      extensions: Vec::new(),
      host: ExtensionHost::Script,
      caps: ScriptCaps::default(),
      session: Some("default:default".to_owned()),
    };

    let engine = ScriptEngine::new(ScriptEngineConfig::default());
    let out = engine
      .run(
        r"
          const { http, HttpResponse, fake } = await import('ferrimock');
          const email = fake.email();
          const req = new Request('https://example.test/ping', { headers: new Headers({ 'x-test': '1' }) });
          return {
            hasHttpGet: typeof http.get === 'function',
            hasHttpResponseJson: typeof HttpResponse.json === 'function',
            emailHasAt: typeof email === 'string' && email.includes('@'),
            reqUrl: req.url,
            headerVal: req.headers.get('x-test'),
          };
        ",
        &[],
        RunOptions::default(),
        ctx,
      )
      .await;
    let Outcome::Ok { success } = out.outcome else {
      panic!("expected Outcome::Ok, got {:?}", out.outcome);
    };
    let val = success.value;
    assert_eq!(val["hasHttpGet"], true);
    assert_eq!(val["hasHttpResponseJson"], true);
    assert_eq!(val["emailHasAt"], true);
    assert_eq!(val["reqUrl"], "https://example.test/ping");
    assert_eq!(val["headerVal"], "1");
  }

  #[tokio::test]
  async fn ephemeral_only_secrets_are_redacted_even_without_static_secrets() {
    use super::{ExtensionHost, RunContext, RunOptions, ScriptCaps, ScriptEngineConfig, Session};
    use crate::result::Outcome;
    use crate::vars::InMemoryVars;
    use std::sync::Arc;

    let tmp = tempfile::tempdir().expect("tempdir");
    let scoped = Arc::new(ferridriver::secret_fill::ScopedSecretStore::new());
    let config = ScriptEngineConfig {
      scoped_secrets: Arc::clone(&scoped),
      ..ScriptEngineConfig::default()
    };
    let ctx = RunContext {
      vars: Arc::new(InMemoryVars::new()),
      script_root: tmp.path().to_path_buf(),
      artifacts: None,
      page: None,
      browser_context: None,
      request: None,
      browser: None,
      extensions: Vec::new(),
      host: ExtensionHost::Script,
      caps: ScriptCaps::default(),
      session: Some("default:default".to_owned()),
    };

    // Session starts with ZERO static secrets and ZERO ephemeral redactions.
    let session = Session::create(config, &ctx).await.expect("create session");

    // Register an ephemeral TOTP code AFTER session creation.
    scoped.register_ephemeral_redaction("login_totp", "938471");

    let run = session
      .execute(
        r"
          console.log('totp=' + '938471');
          return { leaked: 'code is 938471' };
        ",
        &[],
        RunOptions::default(),
        &ctx,
      )
      .await;
    let Outcome::Ok { success } = run.result.outcome else {
      panic!("expected Outcome::Ok, got {:?}", run.result.outcome);
    };
    assert_eq!(
      success.value["leaked"].as_str(),
      Some("code is <secret>login_totp</secret>")
    );
    assert!(
      run
        .result
        .console
        .iter()
        .any(|e| e.message.contains("<secret>login_totp</secret>") && !e.message.contains("938471")),
      "console entries must redact ephemeral secret: {:?}",
      run.result.console
    );

    session.close().await.expect("close session");
  }
}
