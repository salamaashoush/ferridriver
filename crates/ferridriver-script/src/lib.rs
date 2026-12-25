//! ferridriver-script: the `QuickJS` scripting engine.
//!
//! Exposes a `ScriptEngine` that runs user-provided JS against ferridriver's
//! Page/Browser/Context API with:
//!
//! - One-shot isolation via [`ScriptEngine::run`] (fresh VM per call) or
//!   REPL-style continuity via a persistent [`Session`] whose `globalThis`
//!   survives across [`Session::execute`] calls; [`SessionTable`] owns a
//!   set of them with a warm-VM cap, idle TTL, and browser-swap
//!   invalidation.
//! - Bound args (never interpolated into source) to prevent prompt injection.
//! - Wall-clock and memory quotas enforced by the `QuickJS` runtime.
//! - Host globals: Node `fs`, captured `console`, session `vars`.
//! - Module loader rooted at the session's script directory.
//! - A poisoning timeout/OOM discards the session VM so the next
//!   execution transparently gets a fresh one.
//!
//! The runtime underneath is `ferrijs`; this crate is ferridriver's
//! realm over it.
//!
//! Scripting is independent of the BDD step registry — scripts drive the
//! browser through the `page` / `context` / `request` bindings directly.

// The phases of a test are shared with the integration tests, which name
// this crate as one.
#[cfg(test)]
extern crate self as ferridriver_script;

pub mod bindings;
pub mod bundle;
pub mod bytecode_cache;
pub mod command_spec;
pub mod config_module;
pub mod debug_session;
pub mod discover;
pub mod engine;
pub mod error;
pub mod extension_load;
pub mod global_hooks;
pub mod output_dir;
pub mod provided_modules;
pub mod reporter;
pub mod requirements;
pub mod result;
pub mod session_host;
pub mod session_procs;
mod session_resources;
pub mod session_table;
pub mod sidecar;
pub mod vars;

/// The runtime underneath, for a host reaching past this crate's surface.
pub use ferrijs;
pub use ferrijs::rquickjs;
/// The realm's event-loop handle and the macro that submits work to it.
pub use ferrijs::vm_with;

pub use bindings::native_modules::{is_reserved_specifier, module_aliases, native_module_names, set_module_aliases};
pub use bindings::registry::net_entry_subsumed;
pub use bindings::{
  ArtifactsJs, BrowserContextJs, CONTEXT_OPTIONS, CONTRIBUTION_POINTS, CollectedAnnotation, CollectedFileConfigure,
  CollectedFileUse, CollectedFixture, CollectedHook, CollectedRegistry, CollectedStep, CollectedSuite, CollectedTest,
  CollectedTestHook, CollectedTests, ExtensionBinding, ExtensionCommandsJs, FORWARDED_CONTEXT_KEYS, HookArg,
  HttpClientJs, HttpResponseJs, JsArg, KeyboardJs, LocatorJs, MouseJs, OptionFixtures, PageJs, ScenarioSpec,
  ScriptAttachment, StepOutcome, TEST_SKIP_SENTINEL, TOOL_CONTEXT_KEYS, begin_scenario, begin_script, begin_test,
  close_test, collect_registry, collect_tests, drain_attachments, end_scenario, install_extensions, invoke_hook,
  invoke_step, open_test, run_script_body, run_standalone_hook, run_test_body, run_test_hook, set_hook_world,
  set_up_test_body, teardown_worker_fixtures,
};
pub use bundle::{
  BundleSourceMap, BundledSource, CompiledBundle, CompiledBundleExt, CompiledExtension, ExtensionSnapshot,
  HostRegistrations, SourceMapper, bundle_and_compile, bundle_and_compile_confined, bundle_and_compile_named,
  bundle_and_compile_named_confined, bundle_inline_source, bundle_source, compile_and_extract_extensions,
  compile_bundled_source, eval_bundle, is_typescript_path, resolve_source, source_is_es_module,
};
pub use bytecode_cache::{
  BytecodeCacheConfig, BytecodeCacheStats, CachedPayload, ScriptBytecodeCache, ScriptCacheKey, default_runtime_tag,
};
pub use command_spec::{CommandOutput, CommandRun, CommandSpec, ResolvedCommand, ResolvedExec};
pub use discover::{ResolvedExtension, SOURCE_EXTENSIONS, is_source_file, walk_source_files};
pub use engine::{
  Deadline, ExtensionHost, RunContext, RunOptions, ScriptCaps, ScriptEngine, ScriptEngineConfig, Session, SessionRun,
};
pub use error::{ScriptError, ScriptErrorKind};
pub use extension_load::{GatedExtensions, extension_defaults, gate, load_bindings};
pub use ferridriver_config::ExtensionSpec;
pub use ferrijs::modules::ModuleGraph;
pub use ferrijs::{ConsoleCapture, ConsoleSink, VmHandle};
pub use output_dir::OutputDir;
pub use provided_modules::{PackageClaims, ProvidedModule, ProvidedModuleTable};
pub use reporter::{JsReporter, JsReporterFactory, ReporterModule};
pub use requirements::{RequirementEnv, RequirementIssue};
pub use result::{ConsoleEntry, ConsoleLevel, Outcome, ScriptResult, ScriptSuccess};
pub use session_host::{SessionScriptConfig, SessionScriptHost};
pub use session_procs::SessionProcs;
pub use session_resources::SessionResources;
pub use session_table::{BrowserSession, SessionTable};
pub use vars::{InMemoryVars, VarsStore};
