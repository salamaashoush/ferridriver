//! ferridriver's bundle front-end over `ferrijs-bundle`: the operator's
//! `[bundler]` options as the bundler's, the session module table as
//! the externals, the disk cache where the operator said, and the
//! extension extraction that runs an extension's bytecode once to learn
//! what it contributes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ferrijs::rquickjs;
use ferrijs_bundle::{BundlerOptions, BytecodeCache};
use rquickjs::CatchResultExt;
use rustc_hash::FxHashMap;

use crate::bindings::convert::type_error;
use crate::error::ScriptError;

pub use ferrijs::source_map::{LazyMap, SourceMapper, resolve_source};
pub use ferrijs_bundle::{BundledSource, is_typescript_path, source_is_es_module};

/// One bundled+tree-shaken graph compiled to `QuickJS` bytecode, plus the
/// source map to translate bundled positions back to source.
pub type CompiledBundle = ferrijs::CompiledModule;

/// Operator-facing bundler options: the `[bundler]` section of the
/// unified config (shim aliases, inline virtual modules, and the module
/// resolution controls) plus the `[test].tsconfig` selection. Applied to
/// EVERY bundle ferridriver produces -- BDD step files, extensions,
/// `ferridriver run` scripts.
#[derive(Debug, Clone)]
pub struct BundlerEnv {
  /// `specifier -> absolute shim file path`. The shim is bundled and
  /// transpiled like any other source (so `.ts` works) and lands in the
  /// source map, which keeps the disk-cache freshness check covering it.
  pub alias: Vec<(String, PathBuf)>,
  /// `specifier -> inline ES-module source` (never touches the fs).
  pub virtual_modules: Vec<(String, String)>,
  /// Extra `exports`/`imports` condition names.
  pub conditions: Vec<String>,
  /// `package.json` fields consulted when no `exports` entry matches.
  pub main_fields: Vec<String>,
  /// `package.json` field paths holding a legacy path-remapping object.
  pub alias_fields: Vec<Vec<String>>,
  /// The tsconfig whose `paths` / `baseUrl` govern resolution. `None`
  /// leaves rolldown's per-module upward discovery in place.
  pub tsconfig: Option<PathBuf>,
  /// See `BundlerConfig::shim_missing_exports`.
  pub shim_missing_exports: bool,
}

impl Default for BundlerEnv {
  fn default() -> Self {
    Self::from_config(&ferridriver_config::BundlerConfig::default(), Path::new(""))
  }
}

impl BundlerEnv {
  /// Build from the unified config section, resolving relative alias
  /// targets against `base` (the config file's directory, or cwd).
  #[must_use]
  pub fn from_config(cfg: &ferridriver_config::BundlerConfig, base: &Path) -> Self {
    let alias = cfg
      .alias
      .iter()
      .map(|(spec, target)| {
        let p = Path::new(target);
        let abs = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
        (spec.clone(), abs)
      })
      .collect();
    let virtual_modules = cfg
      .virtual_modules
      .iter()
      .map(|(k, v)| (k.clone(), v.clone()))
      .collect();
    Self {
      alias,
      virtual_modules,
      conditions: cfg.conditions.clone(),
      main_fields: cfg.main_fields.clone(),
      alias_fields: cfg.alias_fields.clone(),
      tsconfig: None,
      shim_missing_exports: cfg.shim_missing_exports,
    }
  }

  /// Pin the tsconfig governing resolution, resolved against `base` when
  /// relative.
  #[must_use]
  pub fn with_tsconfig(mut self, tsconfig: Option<&str>, base: &Path) -> Self {
    self.tsconfig = tsconfig.map(|t| {
      let p = Path::new(t);
      if p.is_absolute() { p.to_path_buf() } else { base.join(p) }
    });
    self
  }

  /// Stable content fingerprint of everything here, folded into every
  /// bundle cache key so editing a mapping, a virtual module or a
  /// resolution control invalidates cached bytecode.
  #[must_use]
  pub fn fingerprint(&self) -> u64 {
    self.options().fingerprint()
  }

  /// The bundler's own options, with the package-provided specifiers as
  /// externals.
  fn options(&self) -> BundlerOptions {
    let externals = crate::bindings::native_modules::provided_externals();
    let shared_realm = !externals.is_empty() || MULTI_GRAPH_REALM.load(std::sync::atomic::Ordering::Acquire);
    BundlerOptions {
      alias: self.alias.clone(),
      virtual_modules: self.virtual_modules.clone(),
      conditions: self.conditions.clone(),
      main_fields: self.main_fields.clone(),
      alias_fields: self.alias_fields.clone(),
      tsconfig: self.tsconfig.clone(),
      externals,
      shim_missing_exports: self.shim_missing_exports,
      // Keep per-importer export pruning on for single-graph realms (so unused
      // barrel exports are skipped), and turn it off once extensions, providers,
      // or multiple script graphs share a realm: QuickJS links by module name,
      // so the first copy loaded serves every graph.
      prune_unused_exports: !shared_realm,
      external_exports: if self.shim_missing_exports {
        crate::bindings::native_modules::provided_export_names()
      } else {
        Vec::new()
      },
    }
  }
}

/// Set once the host knows multiple compiled graphs (extensions, providers,
/// or test + script bundles) will share a `QuickJS` realm.
static MULTI_GRAPH_REALM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Record that this process links more than one compiled module graph into a
/// single realm, disabling per-graph unused-export pruning.
pub fn mark_multi_graph_realm() {
  MULTI_GRAPH_REALM.store(true, std::sync::atomic::Ordering::Release);
}

/// Process-global bundler environment, installed once by the host (CLI /
/// MCP server) from the loaded config before any bundling happens. A
/// global (rather than a parameter threaded through every bundle entry
/// point) because the config is process-wide and the bundle paths are
/// reached from five call sites across three crates.
static BUNDLER_ENV: std::sync::RwLock<Option<Arc<BundlerEnv>>> = std::sync::RwLock::new(None);

pub fn set_bundler_env(env: BundlerEnv) {
  *BUNDLER_ENV.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(env));
}

pub(crate) fn bundler_env() -> Arc<BundlerEnv> {
  BUNDLER_ENV
    .read()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone()
    .unwrap_or_default()
}

/// Resolve the explicit bytecode cache directory from env overrides:
/// `FERRIDRIVER_CACHE_DIR` takes precedence over `PLAYWRIGHT_TRANSFORM_CACHE_DIR`,
/// and empty values are ignored so they fall through.
fn resolve_cache_dir(
  ferridriver_cache_dir: Option<std::ffi::OsString>,
  playwright_transform_cache_dir: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
  ferridriver_cache_dir
    .filter(|v| !v.is_empty())
    .or_else(|| playwright_transform_cache_dir.filter(|v| !v.is_empty()))
    .map(|dir| PathBuf::from(dir).join("ferridriver"))
}

/// Where compiled bytecode is kept between processes:
/// `$FERRIDRIVER_CACHE_DIR/ferridriver`, else
/// `$PLAYWRIGHT_TRANSFORM_CACHE_DIR/ferridriver`, else the platform user
/// cache under `ferridriver`; nowhere when `FERRIDRIVER_NO_BYTECODE_CACHE`
/// is set.
#[must_use]
pub fn bytecode_cache() -> BytecodeCache {
  static CACHE: std::sync::OnceLock<BytecodeCache> = std::sync::OnceLock::new();
  CACHE
    .get_or_init(|| {
      if std::env::var_os("FERRIDRIVER_NO_BYTECODE_CACHE").is_some() {
        return BytecodeCache::disabled();
      }
      match resolve_cache_dir(
        std::env::var_os("FERRIDRIVER_CACHE_DIR"),
        std::env::var_os("PLAYWRIGHT_TRANSFORM_CACHE_DIR"),
      ) {
        Some(dir) => BytecodeCache::at(dir),
        None => BytecodeCache::for_app("ferridriver"),
      }
    })
    .clone()
}

/// The bundler for this process: the operator's options over the
/// session module table, with the disk cache.
///
/// # Errors
///
/// When the module table cannot be built (an alias naming nothing).
pub fn bundler() -> Result<ferrijs_bundle::Bundler, ScriptError> {
  let registry = crate::bindings::native_modules::registry().map_err(ScriptError::internal)?;
  Ok(ferrijs_bundle::Bundler::new(
    bundler_env().options(),
    registry,
    bytecode_cache(),
  ))
}

/// Everything outside the entry files that can change a bundle's output
/// for byte-identical sources: the `[bundler]` shims and resolution
/// controls, the pinned tsconfig, the native module aliases and the
/// package-provided specifiers. Every extension cache key folds this in.
fn bundle_env_fingerprint() -> Result<u64, ScriptError> {
  use std::hash::{Hash, Hasher};
  let mut h = std::collections::hash_map::DefaultHasher::new();
  bundler()?.env_fingerprint().hash(&mut h);
  crate::provided_modules::provided_fingerprint().hash(&mut h);
  Ok(h.finish())
}

/// rolldown-bundle + tree-shake + transpile the entry files (and their
/// `node_modules`/shared imports) into a single ESM module. Exposed for
/// diagnostics/tests; production uses [`bundle_and_compile`].
///
/// # Errors
///
/// When the module table cannot be built (an alias naming nothing) or
/// rolldown fails (a parse error, an import that does not resolve).
pub async fn bundle_source(entry_paths: &[PathBuf], cwd: &Path) -> Result<BundledSource, ScriptError> {
  bundler()?.bundle(entry_paths, cwd).await
}

/// Bundle the step entry files (TypeScript ok; `node_modules` and
/// shared utils resolved + tree-shaken) into one ESM module and compile
/// it to bytecode. Done once, before workers spawn.
///
/// # Errors
///
/// The same as [`bundle_and_compile_named`].
pub async fn bundle_and_compile(entry_paths: &[PathBuf], cwd: &Path) -> Result<CompiledBundle, ScriptError> {
  bundle_and_compile_named(entry_paths, cwd, "ferridriver-bdd-steps.js").await
}

/// [`bundle_and_compile`] with a caller-chosen bundle module name, so
/// error locations and stack frames carry a label matching the host
/// (e.g. `ferridriver-tests.js` for the test runner).
///
/// # Errors
///
/// Everything [`bundle_source`] fails on, plus a module that fails to
/// declare (an import the native loader cannot resolve) or to serialize.
pub async fn bundle_and_compile_named(
  entry_paths: &[PathBuf],
  cwd: &Path,
  module_name: &str,
) -> Result<CompiledBundle, ScriptError> {
  bundler()?.compile(entry_paths, cwd, module_name).await
}

/// Like [`bundle_and_compile`], enforcing that when `confine_root` is
/// `Some(root)`, neither the entry paths nor any transitive local file import
/// in the compiled module graph escapes `root`.
///
/// # Errors
///
/// Everything [`bundle_and_compile`] fails on, plus `PermissionDeniedError`
/// when any entry or transitive local import resolves outside `confine_root`.
pub async fn bundle_and_compile_confined(
  entry_paths: &[PathBuf],
  cwd: &Path,
  confine_root: Option<&Path>,
) -> Result<CompiledBundle, ScriptError> {
  bundle_and_compile_named_confined(entry_paths, cwd, "ferridriver-bdd-steps.js", confine_root).await
}

/// Like [`bundle_and_compile_named`], enforcing `confine_root` across all
/// entry paths and transitive local file imports in the compiled graph.
///
/// # Errors
///
/// Everything [`bundle_and_compile_named`] fails on, plus
/// `PermissionDeniedError` when any entry or transitive import resolves
/// outside `confine_root`.
pub async fn bundle_and_compile_named_confined(
  entry_paths: &[PathBuf],
  cwd: &Path,
  module_name: &str,
  confine_root: Option<&Path>,
) -> Result<CompiledBundle, ScriptError> {
  let canonical_root = confine_root.map(canonicalize_confine_root).transpose()?;
  if let Some(ref root) = canonical_root {
    for entry in entry_paths {
      verify_path_within_root(entry, root)?;
    }
  }
  let bundle = bundle_and_compile_named(entry_paths, cwd, module_name).await?;
  if let Some(ref root) = canonical_root {
    verify_bundle_confined(&bundle, cwd, root)?;
  }
  Ok(bundle)
}

/// Bundle and compile an inline ES module or TypeScript source string to
/// `QuickJS` bytecode (e.g. `import { http, mcp, ai, HttpResponse } from 'ferrimock'`
/// or inline TypeScript passed to `run_script(source: ...)`).
///
/// Uses a zero-I/O fast path when all imports are native/external modules;
/// falls back to the multi-file graph compiler rooted at `cwd` when the inline
/// source imports local files or `node_modules`. When `confine_root` is
/// `Some(root)`, transitive local file imports cannot escape `root`.
///
/// # Errors
///
/// Returns [`ScriptError`] on syntax, TypeScript transform, import resolution,
/// or `PermissionDeniedError` confinement failures.
pub async fn bundle_inline_source(
  source: &str,
  cwd: &Path,
  is_ts: bool,
  confine_root: Option<&Path>,
) -> Result<CompiledBundle, ScriptError> {
  let module_name = if is_ts { "<inline>.ts" } else { "<inline>.mjs" };

  // Fast zero-I/O path: transpile TypeScript (when requested) and declare via
  // the native external resolver without touching disk. Succeeds immediately
  // for all standalone inline scripts and `import ... from 'ferrimock'` /
  // `node:*` scripts.
  let (fast_code, fast_map) = if is_ts {
    let transpiled = ferrijs_bundle::transpile_ts_with_sourcemap(source, module_name)?;
    (transpiled.code, transpiled.source_map_json)
  } else {
    (source.to_string(), None)
  };

  let fast_needs_graph = source.contains("import.meta")
    || source.contains("__dirname")
    || source.contains("__filename")
    || source.contains("require(")
    || source.contains("module.exports")
    || source.contains("exports.");

  if !fast_needs_graph {
    match compile_bundled_source(&fast_code, module_name, fast_map.as_deref()).await {
      Ok(bundle) => return Ok(bundle),
      Err(err) => {
        // Only fall back to the multi-file graph compiler when the inline
        // source actually references imports/exports that might resolve on
        // disk under `cwd`; otherwise propagate the syntax error directly.
        if !source_may_have_local_imports(source) {
          return Err(err);
        }
      },
    }
  }

  let canonical_root = confine_root.map(canonicalize_confine_root).transpose()?;
  if let Some(ref root) = canonical_root {
    verify_path_within_root(cwd, root)?;
  }

  let ext = if is_ts { "ts" } else { "mjs" };
  let temp = TempInlineFile::create_in(cwd, ext, source)?;
  let registry = crate::bindings::native_modules::registry().map_err(ScriptError::internal)?;
  let uncached = ferrijs_bundle::Bundler::new(bundler_env().options(), registry, BytecodeCache::disabled());
  let bundle = uncached
    .compile(std::slice::from_ref(&temp.path), cwd, module_name)
    .await?;
  if let Some(ref root) = canonical_root {
    verify_bundle_confined(&bundle, cwd, root)?;
  }
  Ok(bundle)
}

fn source_may_have_local_imports(source: &str) -> bool {
  source.contains("import") || source.contains("from") || source.contains("require(")
}

fn canonicalize_confine_root(root: &Path) -> Result<PathBuf, ScriptError> {
  std::fs::canonicalize(root)
    .map_err(|e| ScriptError::internal(format!("cannot resolve script confine root '{}': {e}", root.display())))
}

fn verify_path_within_root(path: &Path, canonical_root: &Path) -> Result<(), ScriptError> {
  let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
  if !canonical.starts_with(canonical_root) {
    return Err(ScriptError::named(
      "PermissionDeniedError",
      format!(
        "import '{}' escapes confined script root '{}'",
        canonical.display(),
        canonical_root.display()
      ),
    ));
  }
  Ok(())
}

fn is_synthetic_module_id(id: &str) -> bool {
  id.starts_with("ferrijs-virtual:")
    || id == "__ferrijs_graph_entry__.js"
    || id == "<inline>.ts"
    || id == "<inline>.mjs"
}

fn verify_bundle_confined(bundle: &CompiledBundle, cwd: &Path, canonical_root: &Path) -> Result<(), ScriptError> {
  for src in bundle.source_map.sources() {
    if is_synthetic_module_id(&src) {
      continue;
    }
    let resolved = resolve_source(cwd, &src);
    verify_path_within_root(&resolved, canonical_root)?;
  }
  if let Some(graph) = &bundle.graph {
    for module in &graph.modules {
      if is_synthetic_module_id(&module.id) {
        continue;
      }
      let p = Path::new(&module.id);
      if p.is_absolute() || p.exists() {
        verify_path_within_root(p, canonical_root)?;
      }
    }
  }
  Ok(())
}

/// RAII temporary file inside `cwd` for multi-file inline bundling, removed
/// unconditionally on drop.
struct TempInlineFile {
  path: PathBuf,
}

impl TempInlineFile {
  fn create_in(dir: &Path, ext: &str, contents: &str) -> Result<Self, ScriptError> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    for _ in 0..32 {
      let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
      let candidate = dir.join(format!(".ferridriver-inline-{pid}-{seq}.{ext}"));
      match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&candidate)
      {
        Ok(mut file) => {
          if let Err(err) = file.write_all(contents.as_bytes()) {
            let _ = std::fs::remove_file(&candidate);
            return Err(ScriptError::internal(format!(
              "write inline bundle temp file {}: {err}",
              candidate.display()
            )));
          }
          return Ok(Self { path: candidate });
        },
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {},
        Err(err) => {
          return Err(ScriptError::internal(format!(
            "create inline bundle temp file in {}: {err}",
            dir.display()
          )));
        },
      }
    }
    Err(ScriptError::internal(format!(
      "exhausted inline bundle temp file names in {}",
      dir.display()
    )))
  }
}

impl Drop for TempInlineFile {
  fn drop(&mut self) {
    let _ = std::fs::remove_file(&self.path);
  }
}

/// Compile already-bundled ESM `code` to `QuickJS` bytecode.
///
/// Split out of [`bundle_and_compile_named`] because bundling and compiling
/// can happen in different processes: a session client bundles (its working
/// directory is the one relative imports resolve against) and the session host
/// compiles (its `QuickJS` build is the one that will load the bytecode), so
/// bytecode never crosses the wire between differently-built binaries.
///
/// # Errors
///
/// Returns [`ScriptError`] if the module fails to declare (a syntax error, or
/// an import the native loader cannot resolve) or to serialize.
pub async fn compile_bundled_source(
  code: &str,
  module_name: &str,
  source_map_json: Option<&str>,
) -> Result<CompiledBundle, ScriptError> {
  bundler()?.compile_source(code, module_name, source_map_json).await
}

/// Link + evaluate the bundled step module from precompiled bytecode in
/// the given session. Top-level `Given`/`When`/`Then` run here.
///
/// # Errors
///
/// The same as [`eval_bundle_with`].
pub async fn eval_bundle(vm: &ferrijs::VmHandle, bundle: &CompiledBundle) -> Result<(), ScriptError> {
  eval_bundle_with(vm, bundle, |_, _| Ok(())).await
}

/// [`eval_bundle`], plus a look at the evaluated module's namespace.
///
/// A host that consumes a module's EXPORTS rather than its
/// registrations -- a reporter module, whose default export is the
/// class to instantiate -- needs the namespace, which `eval_bundle`
/// drops. `after` runs on the VM loop with the namespace object, right
/// after the module's top level has settled.
///
/// # Errors
///
/// When the VM is gone, the module's top level throws, the tool bindings
/// it registered cannot be rebuilt, or `after` fails.
pub async fn eval_bundle_with<F>(vm: &ferrijs::VmHandle, bundle: &CompiledBundle, after: F) -> Result<(), ScriptError>
where
  F: for<'js> FnOnce(&rquickjs::Ctx<'js>, rquickjs::Object<'js>) -> Result<(), ScriptError> + Send + 'static,
{
  let bytecode = Arc::clone(&bundle.bytecode);
  let graph = bundle.graph.clone();
  let label = bundle.module_name.clone();
  let mapper = bundle.mapper();
  ferrijs::vm_with!(vm => |ctx| {
    if let Some(graph) = &graph {
      ferrijs::modules::stage_graph(&ctx, graph);
    }
    ferrijs::source_map::register_bundle(&ctx, mapper);
    let evaluated = ferrijs::eval_bytecode(&ctx, &bytecode, &label).await?;
    // A bundle's top level may register tools of its own; the callables
    // are built from the registry, so they only exist after a rebuild.
    crate::bindings::rebuild_tool_bindings(&ctx)
      .map_err(|e| ScriptError::internal(format!("rebuild tool bindings: {e}")))?;
    let namespace = match evaluated.namespace().catch(&ctx) {
      Ok(ns) => ns,
      Err(e) => return Err(ScriptError::from_caught(&ctx, e, &label)),
    };
    after(&ctx, namespace)
  })
  .await?
}

/// What a compiled bundle can say about a failure and about its inputs.
pub trait CompiledBundleExt {
  /// Render a [`ScriptError`] with every bundled-output position
  /// translated back to the original `.ts`/`.js` source: the primary
  /// `line:col`, the source snippet, and each stack frame.
  fn format_error(&self, e: &ScriptError) -> String;

  /// Rewrite `<bundle module>:LINE:COL` occurrences in a JS stack to the
  /// original source location via the source map.
  fn remap_stack(&self, stack: &str) -> String;

  /// Remap a `(file, line, col)` frame from either the entry chunk or any
  /// staged dependency module in the bundle's `ModuleGraph` back to its
  /// original source location.
  fn remap_frame(&self, file: &str, line: u32, col: u32) -> Option<(String, u32, u32)>;

  /// Every source file that went into this bundle (entry + transitive
  /// imports), resolved to absolute paths against `cwd`. Read from the
  /// source map's `sources`; synthetic (non-file) sources are skipped.
  fn source_files(&self, cwd: &Path) -> Vec<PathBuf>;
}

impl CompiledBundleExt for CompiledBundle {
  fn format_error(&self, e: &ScriptError) -> String {
    use std::fmt::Write as _;

    let mut m = e.message.clone();
    if let Some(line) = e.line {
      let col = e.column.unwrap_or(1);
      if let Some((src, sl, sc)) = self.remap(line, col) {
        let _ = write!(m, " (at {src}:{sl}:{sc})");
      } else {
        let _ = write!(m, " (at {}:{line}:{col})", self.module_name);
      }
    }
    if let Some(snippet) = &e.source_snippet {
      m.push('\n');
      m.push_str(snippet);
    }
    // QuickJS does not expose `lineNumber` as an own property on a plain
    // `throw new Error(...)`; the location lives in the stack.
    if let Some(stack) = &e.stack {
      let stack = stack.trim_end();
      if !stack.is_empty() {
        m.push('\n');
        m.push_str(&self.remap_stack(stack));
      }
    }
    m
  }

  fn remap_frame(&self, file: &str, line: u32, col: u32) -> Option<(String, u32, u32)> {
    if file.is_empty() || file == self.module_name {
      return self.remap(line, col);
    }
    if let Some(graph) = &self.graph
      && let Some(staged) = graph.get_module(file)
    {
      if staged.source_map.is_some() {
        return SourceMapper::new(staged.id.clone(), staged.source_map.clone()).remap(line, col);
      }
      // Plain `.js`/`.mjs` zero-transform modules have 1:1 coordinates with disk.
      return Some((staged.id.clone(), line, col));
    }
    None
  }

  fn remap_stack(&self, stack: &str) -> String {
    stack
      .split('\n')
      .map(|line| {
        let Some((file, l, c)) = ferrijs::source_map::innermost_frame(line) else {
          return line.to_string();
        };
        match self.remap_frame(&file, l, c) {
          Some((src, sl, sc)) => line.replace(&format!("{file}:{l}:{c}"), &format!("{src}:{sl}:{sc}")),
          None => line.to_string(),
        }
      })
      .collect::<Vec<_>>()
      .join("\n")
  }

  fn source_files(&self, cwd: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = self
      .source_map
      .sources()
      .iter()
      .map(|src| resolve_source(cwd, src))
      .collect();
    if let Some(graph) = &self.graph {
      for m in &graph.modules {
        let p = PathBuf::from(&m.id);
        if p.is_file() && !out.contains(&p) {
          out.push(p);
        }
      }
    }
    out
  }
}

/// A compiled bundle as the runner's [`ferridriver_test::host::SourceMap`]:
/// a position in the code `QuickJS` executed, answered as the file the
/// author wrote, resolved against the directory the bundle was built
/// from.
pub struct BundleSourceMap {
  bundle: Arc<CompiledBundle>,
  cwd: Arc<Path>,
}

impl BundleSourceMap {
  #[must_use]
  pub fn new(bundle: Arc<CompiledBundle>, cwd: Arc<Path>) -> Self {
    Self { bundle, cwd }
  }

  /// `stack` with every frame in the bundle rewritten to the absolute
  /// path, line and column of the source it came from, which is what a
  /// reporter's location and a code frame are read from.
  #[must_use]
  pub fn resolve_stack(&self, stack: &str) -> String {
    stack
      .split('\n')
      .map(|line| {
        let Some((file, l, c)) = ferrijs::source_map::innermost_frame(line) else {
          return line.to_string();
        };
        match ferridriver_test::host::SourceMap::remap_file(self, &file, l, c) {
          Some((src, sl, sc)) => line.replace(&format!("{file}:{l}:{c}"), &format!("{src}:{sl}:{sc}")),
          None => line.to_string(),
        }
      })
      .collect::<Vec<_>>()
      .join("\n")
  }
}

impl ferridriver_test::host::SourceMap for BundleSourceMap {
  fn remap(&self, line: u32, column: u32) -> Option<(String, u32, u32)> {
    let (src, src_line, src_col) = self.bundle.remap(line, column)?;
    Some((resolve_source(&self.cwd, &src).display().to_string(), src_line, src_col))
  }

  fn remap_file(&self, file: &str, line: u32, column: u32) -> Option<(String, u32, u32)> {
    let (src, src_line, src_col) = self.bundle.remap_frame(file, line, column)?;
    Some((resolve_source(&self.cwd, &src).display().to_string(), src_line, src_col))
  }
}

/// One extension file: rolldown-bundled (TypeScript, extension-local imports,
/// tree-shaking) and compiled to `QuickJS` bytecode, with its manifests
/// extracted straight from the compiled module — no separate throwaway
/// runtime per file.
///
/// The bytecode is pure rolldown output — no appended epilogue, no
/// transfer global. Evaluating it runs the file's top-level
/// `defineTool(...)` calls, registering into the Rust
/// `ExtensionRegistry`. `manifests_json` is read straight off that
/// registry — no JS extraction expression. `index` is the file's
/// position in the returned (file-order, contiguous over successes) vec.
/// What one extension file registered under one host, sliced out of the
/// shared registries by the difference its evaluation made.
///
/// Tools were the only thing extraction ever reported, so a file whose
/// contribution is steps, hooks, parameter types or fixtures showed up
/// as "declares no tools" — indistinguishable from a `defineTool` that
/// never ran.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct HostRegistrations {
  /// Tool manifests, verbatim as the registry serialises them (the
  /// manifest type belongs to the MCP crate, so this stays raw JSON).
  pub tools: Vec<serde_json::Value>,
  /// `"Given a cart with 2 items"` — keyword and expression.
  pub steps: Vec<String>,
  /// `"Before"`, `"AfterAll"`, …
  pub hooks: Vec<String>,
  pub param_types: Vec<String>,
  /// `test(...)` titles.
  pub tests: Vec<String>,
  /// `test.extend` fixture names.
  pub fixtures: Vec<String>,
  /// `defineDefaults(defaults)` payloads, in call order. Folded under
  /// every config layer by the two-pass startup.
  pub defaults: Vec<serde_json::Value>,
  /// Why this host's evaluation failed, when it did. A file is entitled
  /// to throw under one host and work under another — a session
  /// isolates per file per host, so extraction records the throw where
  /// it happened instead of condemning the file everywhere.
  pub error: Option<String>,
  /// The thrown error's `name`, kept beside the message because one
  /// name decides whether the failure may be skipped:
  /// `ExtensionPolicyError` never can. A cache HIT replays the recorded
  /// throw rather than re-evaluating, so the marker has to survive in
  /// the snapshot.
  pub error_name: Option<String>,
}

impl HostRegistrations {
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.tools.is_empty()
      && self.steps.is_empty()
      && self.hooks.is_empty()
      && self.param_types.is_empty()
      && self.tests.is_empty()
      && self.fixtures.is_empty()
      && self.defaults.is_empty()
  }
}

/// One extension file's contribution, per host.
///
/// A file branches on `ferridriver.host`, so what it registers is a
/// function of the host — extracting under one host and reporting that
/// as "the manifest" hid every contribution the other three make.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ExtensionSnapshot {
  pub hosts: std::collections::BTreeMap<String, HostRegistrations>,
}

impl ExtensionSnapshot {
  #[must_use]
  pub fn for_host(&self, host: &str) -> Option<&HostRegistrations> {
    self.hosts.get(host)
  }

  /// The tool manifests this file declares under `host`, as the JSON
  /// array its consumer deserialises.
  #[must_use]
  pub fn tools_json(&self, host: &str) -> String {
    let tools = self.hosts.get(host).map_or_default(|h| h.tools.as_slice());
    serde_json::to_string(tools).unwrap_or_else(|_| "[]".to_string())
  }

  /// The first `[extensions.policy]` refusal any host recorded, as
  /// `(host, message)`. Never skippable, so its consumer fails rather
  /// than dropping the package.
  #[must_use]
  pub fn policy_refusal(&self) -> Option<(&str, &str)> {
    self.hosts.iter().find_map(|(host, registrations)| {
      let message = registrations.error.as_deref()?;
      (registrations.error_name.as_deref() == Some(crate::error::EXTENSION_POLICY_ERROR))
        .then_some((host.as_str(), message))
    })
  }

  /// The config defaults this file contributes under `host`, in call
  /// order.
  #[must_use]
  pub fn defaults_for(&self, host: &str) -> &[serde_json::Value] {
    self.hosts.get(host).map_or_default(|h| h.defaults.as_slice())
  }

  /// Whether the file registered anything at all, under any host.
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.hosts.values().all(HostRegistrations::is_empty)
  }

  /// Why the file failed to evaluate under `host`, if it did.
  #[must_use]
  pub fn host_error(&self, host: &str) -> Option<&str> {
    self.hosts.get(host).and_then(|h| h.error.as_deref())
  }
}

/// Cache payload envelope. The snapshot's shape is going to grow, and a
/// reader that met an older one used to deserialise it as an empty
/// manifest list rather than as the miss it is.
#[derive(serde::Serialize, serde::Deserialize)]
struct AuxEnvelope {
  v: u32,
  snapshot: ExtensionSnapshot,
}

/// Bump on any change to [`ExtensionSnapshot`] that a reader cannot
/// absorb; an entry at another version is a miss.
const AUX_VERSION: u32 = 3;

fn encode_aux(snapshot: &ExtensionSnapshot) -> String {
  serde_json::to_string(&AuxEnvelope {
    v: AUX_VERSION,
    snapshot: snapshot.clone(),
  })
  .unwrap_or_else(|_| String::new())
}

fn decode_aux(aux: Option<&str>) -> Option<ExtensionSnapshot> {
  let envelope: AuxEnvelope = serde_json::from_str(aux?).ok()?;
  (envelope.v == AUX_VERSION).then_some(envelope.snapshot)
}

pub struct CompiledExtension {
  /// The group's first file — what a report names.
  pub path: PathBuf,
  /// Every file bundled into this module. A package's entries share one
  /// bundle, so a helper both of them import is evaluated once.
  pub files: Vec<PathBuf>,
  pub index: usize,
  pub bytecode: Arc<[u8]>,
  /// Optional multi-file dependency graph staged before `bytecode` evaluates
  /// (populated by the rolldown-free `oxc` graph compiler).
  pub graph: Option<Arc<ferrijs::modules::ModuleGraph>>,
  /// The module name baked into `bytecode`, which is what `QuickJS`
  /// labels this extension's stack frames with — the key a session's
  /// source-map registry is looked up by.
  pub module_name: String,
  /// Source-map JSON for that bundle, so a frame from this extension
  /// reports the author's `.ts` line rather than a bundled offset.
  /// `None` when the bundle produced no map.
  pub source_map_json: Option<String>,
  /// Everything the file registered, per host — read straight off the
  /// registries its evaluation changed, never by re-running it.
  pub snapshot: ExtensionSnapshot,
}

impl CompiledExtension {
  /// The tool manifests this file declares under the MCP host, as the
  /// JSON array `ferridriver-mcp` deserialises.
  #[must_use]
  pub fn manifests_json(&self) -> String {
    self.snapshot.tools_json(crate::ExtensionHost::Mcp.as_str())
  }
}

impl CompiledExtension {
  /// The mapper a session registers so this extension's frames report
  /// the author's source. Parsed here rather than carried as a live map,
  /// because the JSON is what both cache tiers store.
  #[must_use]
  pub fn mapper(&self) -> SourceMapper {
    SourceMapper::new(
      self.module_name.clone(),
      LazyMap::from_json(self.source_map_json.as_deref()),
    )
  }
}

/// One in-process cache entry: the compiled bytecode, its manifests, and
/// the transitive input set the bundle was built from (with that set's
/// content fingerprint).
///
/// The inputs are what make the entry safe to reuse. Keying on the ENTRY
/// file's own bytes alone served stale bytecode the moment an imported
/// helper changed — the entry's bytes were identical, so a reload
/// (`ferridriver_extensions action: "reload"`, `ext dev --watch`) kept
/// handing out code compiled from the old helper.
struct CachedExtension {
  bytecode: Arc<[u8]>,
  graph: Option<Arc<ferrijs::modules::ModuleGraph>>,
  snapshot: ExtensionSnapshot,
  module_name: String,
  source_map_json: Option<String>,
  inputs: Vec<PathBuf>,
  inputs_fingerprint: u64,
}

/// Process-scoped content-hash cache: `hash(canonical path + bytes)` ->
/// [`CachedExtension`]. A extension file whose whole transitive input set
/// is unchanged skips rolldown + compile entirely on any later
/// `compile_and_extract_extensions` call (reload, the same file discovered
/// under two roots, a repeated host setup). Bounded by the number
/// of distinct extension files a process ever loads (tiny) so no eviction
/// is needed.
///
/// This is the hot in-process tier; `compile_and_extract_extensions` also
/// consults the cross-process disk tier (the disk cache),
/// whose ABI tag (`QuickJS` version, arch, endianness, pointer width) +
/// transitive input hashes are what keep the `unsafe Module::load`
/// paths sound for bytecode another process wrote.
type ExtensionCache = std::sync::Mutex<rustc_hash::FxHashMap<u64, CachedExtension>>;
static EXTENSION_BYTECODE_CACHE: std::sync::OnceLock<ExtensionCache> = std::sync::OnceLock::new();

fn extension_cache() -> &'static ExtensionCache {
  EXTENSION_BYTECODE_CACHE.get_or_init(|| std::sync::Mutex::new(rustc_hash::FxHashMap::default()))
}

/// Record a compile in the in-process tier together with the input set
/// its freshness depends on. An unreadable input means "cannot vouch for
/// this" — the entry is simply not cached rather than cached as stale.
fn remember_extension(
  key: u64,
  bytecode: &Arc<[u8]>,
  graph: Option<Arc<ferrijs::modules::ModuleGraph>>,
  snapshot: &ExtensionSnapshot,
  module_name: &str,
  source_map_json: Option<&str>,
  inputs: Vec<PathBuf>,
) {
  let Some(fingerprint) = ferrijs_bundle::cache::inputs_fingerprint(&inputs) else {
    return;
  };
  if let Ok(mut cache) = extension_cache().lock() {
    cache.insert(
      key,
      CachedExtension {
        bytecode: Arc::clone(bytecode),
        graph,
        snapshot: snapshot.clone(),
        module_name: module_name.to_string(),
        source_map_json: source_map_json.map(str::to_string),
        inputs,
        inputs_fingerprint: fingerprint,
      },
    );
  }
}

/// Cache key: the file's canonical path (rolldown resolution + relative
/// imports depend on it) plus its byte content, plus
/// [`bundle_env_fingerprint`] (a shim/alias edit changes the output for
/// the same input bytes). `SipHash` via the std default hasher — adequate
/// for an in-process content cache, no dep.
fn cache_key(group: &[PathBuf], bytes: &[u8], shims_fp: u64) -> u64 {
  use std::hash::{Hash, Hasher};
  let mut h = std::collections::hash_map::DefaultHasher::new();
  for path in group {
    std::fs::canonicalize(path)
      .unwrap_or_else(|_| path.clone())
      .hash(&mut h);
  }
  bytes.hash(&mut h);
  shims_fp.hash(&mut h);
  h.finish()
}

/// Every file of a group, concatenated, as the content half of its
/// cache key.
fn group_bytes(group: &[PathBuf]) -> Result<Vec<u8>, ScriptError> {
  let mut out = Vec::new();
  for path in group {
    let bytes = std::fs::read(path).map_err(|e| ScriptError::internal(format!("read {}: {e}", path.display())))?;
    out.extend_from_slice(&bytes);
  }
  Ok(out)
}

/// The directory a group bundles from: its first entry's.
fn group_cwd(group: &[PathBuf]) -> PathBuf {
  group
    .first()
    .and_then(|p| p.parent())
    .unwrap_or_else(|| Path::new("."))
    .to_path_buf()
}

/// A module name derived from the file's own identity rather than its
/// position in the batch.
///
/// Two bytecode modules can share a name — `QuickJS` creates a module at
/// `Module::load` and never looks one up by name — but the SOURCE MAP
/// registry keys on it (`call_site::register_bundle` keeps one mapper
/// per name), and every load path compiles whatever is cold in ITS
/// batch, so two extensions routinely reach one VM having been compiled
/// apart. Under a position-derived name they collide there, and the
/// second one's frames are mapped through the first one's map.
fn extension_module_name(group: &[PathBuf]) -> String {
  use std::hash::{Hash, Hasher};
  // A provider is loaded under the SPECIFIER it serves, so an importer
  // links straight to it: QuickJS looks a module up by the name the
  // resolver returned, and that name is already in `loaded_modules`.
  // No facade, no re-export list, and exactly one instance per run.
  if let [only] = group
    && let Some(specifier) = crate::provided_modules::provider_module_name(only)
  {
    return specifier;
  }
  let mut h = std::collections::hash_map::DefaultHasher::new();
  for path in group {
    std::fs::canonicalize(path)
      .unwrap_or_else(|_| path.clone())
      .hash(&mut h);
  }
  format!("ferri_extension_{:016x}.js", h.finish())
}

/// Cache namespace for one extension file. A provider's bytecode is
/// compiled under a different module name from a plain entry's, and the
/// name is baked into the bytecode, so the two must not share a slot.
fn extension_cache_kind(group: &[PathBuf]) -> String {
  match group {
    [only] => crate::provided_modules::provider_module_name(only)
      .map_or_else(|| "extension".to_string(), |s| format!("extension:provide:{s}")),
    _ => "extension".to_string(),
  }
}

/// Bundle + compile + extract every extension file. The expensive
/// per-file rolldown bundles run concurrently; bytecode compile +
/// extraction share ONE throwaway runtime for the whole batch (the
/// pre-migration path spun one full engine per file for extraction
/// *and* one per file for bytecode). Unchanged files are served from
/// the process content-hash cache with no bundle and no compile.
///
/// Per-file failures (bundle, compile, or extraction) are returned
/// rather than aborting the batch. Output preserves input file order;
/// surviving `CompiledExtension`s carry contiguous `index` values.
pub async fn compile_and_extract_extensions(
  groups: &[Vec<PathBuf>],
  policy: &ferridriver_config::ExtensionPolicyConfig,
) -> (Vec<CompiledExtension>, Vec<(PathBuf, ScriptError)>) {
  if !groups.is_empty() {
    mark_multi_graph_realm();
  }
  let shims_fp = match bundle_env_fingerprint() {
    Ok(fp) => fp,
    Err(e) => {
      return (
        Vec::new(),
        groups
          .iter()
          .map(|g| (g.first().cloned().unwrap_or_default(), e.clone()))
          .collect(),
      );
    },
  };
  let mut slots: Vec<Slot> = groups.iter().map(|group| lookup_slot(group, shims_fp)).collect();

  let miss_idx: Vec<usize> = slots
    .iter()
    .enumerate()
    .filter_map(|(i, s)| matches!(s, Slot::Miss { .. }).then_some(i))
    .collect();
  let bundled = bundle_misses(groups, &miss_idx, &mut slots).await;

  // One throwaway runtime/context compiles + extracts every missed file.
  // Native resolver/loader for the same reason as `bundle_and_compile`:
  // declare-time resolution of the external native specifiers.
  //
  // With nothing missed there is nothing to read back, so no file has to
  // evaluate at all — the whole batch's manifests came from a cache.
  // Nothing to extract: every file's manifests came from a cache, and no
  // file needs a context to be read back in.
  if !miss_idx.is_empty() {
    match extraction_hosts(policy).await {
      Ok(contexts) => {
        // Compile every missed file ONCE, in a context of its own.
        //
        // `Module::declare` parses and resolves — so a consumer of a
        // package-provided specifier resolves it HERE, against the
        // loader's stub, before any provider has evaluated. Doing that
        // in a host context would leave the stub registered under the
        // specifier's name, and the entries would link to it instead of
        // to the provider that evaluates in the pass below.
        let Ok(compiler) = bundler() else {
          for s in &mut slots {
            if matches!(s, Slot::Miss { .. }) {
              *s = Slot::Failed(ScriptError::internal("extension compile context".to_string()));
            }
          }
          return finish(slots, groups);
        };
        let emitted = compile_misses(&compiler, groups, &miss_idx, &bundled, &mut slots).await;
        let snapshots = extract_per_host(&contexts, groups, &miss_idx, &slots, &emitted).await;
        persist_misses(groups, &miss_idx, &mut slots, &emitted, snapshots, &bundled);
      },
      Err(err) => {
        for s in &mut slots {
          if matches!(s, Slot::Miss { .. }) {
            *s = Slot::Failed(err.clone());
          }
        }
      },
    }
  }

  finish(slots, groups)
}

/// Where one group's compiled form comes from: a cache hit (bytecode +
/// manifests), a cache miss it must bundle, or an early failure. A miss
/// carries both the in-memory content key and the disk-cache key so the
/// compile step can populate both tiers.
fn lookup_slot(group: &[PathBuf], shims_fp: u64) -> Slot {
  let b = match group_bytes(group) {
    Ok(b) => b,
    Err(e) => return Slot::Failed(e),
  };
  let inmem_key = cache_key(group, &b, shims_fp);
  let cached = extension_cache().lock().ok().and_then(|c| {
    let hit = c.get(&inmem_key)?;
    // Same question the disk tier asks: did ANY input change?
    if ferrijs_bundle::cache::inputs_fingerprint(&hit.inputs) != Some(hit.inputs_fingerprint) {
      return None;
    }
    Some(Loaded {
      bytecode: Arc::clone(&hit.bytecode),
      graph: hit.graph.clone(),
      snapshot: hit.snapshot.clone(),
      module_name: hit.module_name.clone(),
      source_map_json: hit.source_map_json.clone(),
    })
  });
  // A group bundles from its first entry's directory: a
  // package's entries live together, and a loose file is its own
  // group.
  let ext_cwd = group_cwd(group);
  let disk_key = ferrijs_bundle::cache::entry_key(&extension_cache_kind(group), group, &ext_cwd, shims_fp);
  match cached {
    // 1. In-memory (same process).
    Some(hit) => Slot::Hit(hit),
    // 2. Disk (cross-process), transitively validated. Promote into
    //    the in-memory tier so later same-process loads stay hot.
    // An entry whose payload this build cannot read is a MISS,
    // not an empty snapshot.
    None => match bytecode_cache().load(disk_key).and_then(|e| {
      let snapshot = decode_aux(e.aux.as_deref())?;
      Some((e.bytecode, e.module_name, e.source_map_json, e.inputs, snapshot))
    }) {
      Some((payload, module_name, source_map_json, inputs, snapshot)) => {
        let decoded = ferrijs::CompiledModule::decode_payload(
          &payload,
          module_name.clone(),
          LazyMap::from_json(source_map_json.as_deref()),
          Some(ext_cwd),
        );
        let bc = decoded.bytecode;
        let graph = decoded.graph;
        // The map and the module name come back with the entry:
        // dropping them here is what made a cache hit report
        // bundled offsets where a cold compile reported the
        // author's `.ts` line.
        //
        // Reuse the input set the disk manifest recorded rather
        // than re-deriving it; it is what that bytecode's freshness
        // was just validated against.
        remember_extension(
          inmem_key,
          &bc,
          graph.clone(),
          &snapshot,
          &module_name,
          source_map_json.as_deref(),
          inputs,
        );
        Slot::Hit(Loaded {
          bytecode: bc,
          graph,
          snapshot,
          module_name,
          source_map_json,
        })
      },
      // 3. Cold: bundle + compile below.
      None => Slot::Miss { inmem_key, disk_key },
    },
  }
}

/// What rolldown produced for each missed position: the code, its source
/// map for stack traces, and the module graph for the caches' transitive
/// input set. Absent = the bundle failed.
#[derive(Default)]
struct Bundled {
  code: FxHashMap<usize, String>,
  map: FxHashMap<usize, Option<String>>,
  modules: FxHashMap<usize, Vec<PathBuf>>,
}

/// Bundle every cache-miss file concurrently (independent rolldown
/// graphs; this is the dominant cold-start cost). A failed bundle turns
/// its slot into a failure.
async fn bundle_misses(groups: &[Vec<PathBuf>], miss_idx: &[usize], slots: &mut [Slot]) -> Bundled {
  let results = futures::future::join_all(miss_idx.iter().map(|&i| {
    let group = groups[i].clone();
    async move {
      let cwd = group_cwd(&group);
      // One graph per GROUP: a package's entries share their helpers,
      // and bundling them apart would inline a shared helper into each
      // and give one module two states.
      (i, Box::pin(bundle_source(&group, &cwd)).await)
    }
  }))
  .await;

  let mut bundled = Bundled::default();
  for (i, res) in results {
    match res {
      Ok(b) => {
        bundled.code.insert(i, b.code);
        bundled.map.insert(i, b.source_map_json);
        let mut modules = b.modules;
        modules.extend(b.config_inputs);
        bundled.modules.insert(i, modules);
      },
      Err(e) => slots[i] = Slot::Failed(e),
    }
  }
  bundled
}

type EmittedExtension = (Arc<[u8]>, Option<Arc<ferrijs::modules::ModuleGraph>>);
type StagedProvider = (String, Arc<[u8]>, Option<Arc<ferrijs::modules::ModuleGraph>>);

/// Compile every bundled miss to bytecode. A failed compile turns its slot
/// into a failure.
async fn compile_misses(
  compiler: &ferrijs_bundle::Bundler,
  groups: &[Vec<PathBuf>],
  miss_idx: &[usize],
  bundled: &Bundled,
  slots: &mut [Slot],
) -> FxHashMap<usize, EmittedExtension> {
  let mut emitted: FxHashMap<usize, EmittedExtension> = FxHashMap::default();
  for &i in miss_idx {
    let Some(code) = bundled.code.get(&i) else { continue };
    let module_name = extension_module_name(&groups[i]);
    match compiler.compile_source(code, &module_name, None).await {
      Ok(module) => {
        emitted.insert(i, (module.bytecode, module.graph));
      },
      Err(e) => slots[i] = Slot::Failed(e),
    }
  }
  emitted
}

/// What every missed file registers under each host.
///
/// One pass per host, executed concurrently across the four independent host
/// runtimes. What a file registers is a function of `ferridriver.host` — an
/// extension that only calls `defineTool` under `mcp` and `Given` under `bdd`
/// reported, under a single-host extraction, exactly half of itself.
async fn extract_per_host(
  contexts: &[(crate::ExtensionHost, ferrijs::Runtime)],
  groups: &[Vec<PathBuf>],
  miss_idx: &[usize],
  slots: &[Slot],
  emitted: &FxHashMap<usize, EmittedExtension>,
) -> FxHashMap<usize, ExtensionSnapshot> {
  let last_miss = miss_idx.last().copied().unwrap_or(0);
  let per_host_results = futures::future::join_all(contexts.iter().map(|(host, rt)| async move {
    let providers: Vec<StagedProvider> = (0..=last_miss)
      .filter_map(|i| {
        let (bytecode, graph, label) = match &slots[i] {
          Slot::Hit(hit) => (Arc::clone(&hit.bytecode), hit.graph.clone(), hit.module_name.clone()),
          Slot::Miss { .. } => {
            let (bc, g) = emitted.get(&i)?;
            (Arc::clone(bc), g.clone(), extension_module_name(&groups[i]))
          },
          Slot::Failed(_) => return None,
        };
        crate::provided_modules::is_provided_specifier(&label).then_some((label, bytecode, graph))
      })
      .collect();
    if let Err(e) = stage_providers(rt, providers).await {
      tracing::warn!(target: "ferridriver::extensions", host = host.as_str(), error = %e.message, "extension.extract.stage_failed");
    }
    let mut host_entries: Vec<(usize, HostRegistrations)> = Vec::new();
    for i in 0..=last_miss {
      let (bytecode, graph, label, is_miss) = match &slots[i] {
        Slot::Hit(hit) => (Arc::clone(&hit.bytecode), hit.graph.clone(), hit.module_name.clone(), false),
        Slot::Miss { .. } => match emitted.get(&i) {
          Some((bc, g)) => (Arc::clone(bc), g.clone(), extension_module_name(&groups[i]), true),
          None => continue,
        },
        Slot::Failed(_) => continue,
      };
      match eval_and_slice(rt, &bytecode, graph, &label).await {
        Ok(registrations) => {
          if is_miss {
            host_entries.push((i, registrations));
          }
        },
        Err(e) => {
          tracing::warn!(
            target: "ferridriver::extensions",
            path = %group_label(&groups[i]),
            host = host.as_str(),
            error = %e.message,
            "extension.extract.host_failed: the file threw under this host"
          );
          if is_miss {
            host_entries.push((
              i,
              HostRegistrations {
                error: Some(e.message),
                error_name: e.name,
                ..HostRegistrations::default()
              },
            ));
          }
        },
      }
    }
    (host.as_str().to_string(), host_entries)
  }))
  .await;

  let mut snapshots: FxHashMap<usize, ExtensionSnapshot> = FxHashMap::default();
  for (host_name, entries) in per_host_results {
    for (i, registrations) in entries {
      snapshots
        .entry(i)
        .or_default()
        .hosts
        .insert(host_name.clone(), registrations);
    }
  }
  snapshots
}

/// Persist what the passes found, in both cache tiers, and turn each
/// missed slot into a hit, or into a failure when the file threw under
/// every host.
fn persist_misses(
  groups: &[Vec<PathBuf>],
  miss_idx: &[usize],
  slots: &mut [Slot],
  emitted: &FxHashMap<usize, EmittedExtension>,
  mut snapshots: FxHashMap<usize, ExtensionSnapshot>,
  bundled: &Bundled,
) {
  for &i in miss_idx {
    let Slot::Miss { inmem_key, disk_key } = slots[i] else {
      continue;
    };
    let Some((bytecode, graph)) = emitted.get(&i) else {
      continue;
    };
    let snapshot = snapshots.remove(&i).unwrap_or_default();
    if !snapshot.hosts.is_empty() && snapshot.hosts.values().all(|h| h.error.is_some()) {
      let (first, name) = snapshot
        .hosts
        .values()
        .find_map(|h| h.error.clone().map(|message| (message, h.error_name.clone())))
        .unwrap_or_else(|| ("extension failed under every host".to_string(), None));
      slots[i] = Slot::Failed(if name.as_deref() == Some(crate::error::EXTENSION_POLICY_ERROR) {
        crate::error::policy_error(first)
      } else {
        ScriptError::internal(first)
      });
      continue;
    }
    let module_name = extension_module_name(&groups[i]);
    let map = bundled.map.get(&i).cloned().flatten();
    let modules = bundled.modules.get(&i).cloned().unwrap_or_default();
    let inputs = ferrijs_bundle::cache::input_set(&groups[i], &modules);
    let aux = encode_aux(&snapshot);
    let mut compiled = ferrijs::CompiledModule::single(
      module_name.clone(),
      Arc::clone(bytecode),
      LazyMap::from_json(map.as_deref()),
      Some(group_cwd(&groups[i])),
    );
    if let Some(g) = graph {
      compiled = compiled.with_graph(Arc::clone(g));
    }
    let payload = compiled.encode_payload();
    bytecode_cache().store(disk_key, &payload, &module_name, map.as_deref(), Some(&aux), &inputs);
    remember_extension(
      inmem_key,
      bytecode,
      graph.clone(),
      &snapshot,
      &module_name,
      map.as_deref(),
      inputs,
    );
    slots[i] = Slot::Hit(Loaded {
      bytecode: Arc::clone(bytecode),
      graph: graph.clone(),
      snapshot,
      module_name,
      source_map_json: map,
    });
  }
}

/// What a position ended up with. `Hit` carries everything a caller
/// needs to install the file AND map its frames — the module name and
/// source map travel with the bytecode through both cache tiers,
/// because a cached extension's stack traces have to read the same as
/// a freshly compiled one's.
struct Loaded {
  bytecode: Arc<[u8]>,
  graph: Option<Arc<ferrijs::modules::ModuleGraph>>,
  snapshot: ExtensionSnapshot,
  module_name: String,
  source_map_json: Option<String>,
}
enum Slot {
  Hit(Loaded),
  Miss { inmem_key: u64, disk_key: u64 },
  Failed(ScriptError),
}

/// A group's files as one label, for a diagnostic that must name what
/// failed without printing a paragraph.
fn group_label(group: &[PathBuf]) -> String {
  match group {
    [only] => only.display().to_string(),
    many => many
      .iter()
      .map(|p| p.display().to_string())
      .collect::<Vec<_>>()
      .join(", "),
  }
}

/// Turn the per-position outcomes into the batch's result.
fn finish(slots: Vec<Slot>, groups: &[Vec<PathBuf>]) -> (Vec<CompiledExtension>, Vec<(PathBuf, ScriptError)>) {
  let mut survivors: Vec<CompiledExtension> = Vec::new();
  let mut failures: Vec<(PathBuf, ScriptError)> = Vec::new();
  for (i, slot) in slots.into_iter().enumerate() {
    match slot {
      Slot::Hit(hit) => survivors.push(CompiledExtension {
        path: groups[i].first().cloned().unwrap_or_default(),
        files: groups[i].clone(),
        index: survivors.len(),
        bytecode: hit.bytecode,
        graph: hit.graph,
        module_name: hit.module_name,
        source_map_json: hit.source_map_json,
        snapshot: hit.snapshot,
      }),
      Slot::Failed(e) => failures.push((groups[i].first().cloned().unwrap_or_default(), e)),
      // A Miss with no compiled output never reached Hit/Failed only if
      // its bundle was dropped — already recorded as Failed above; this
      // arm is unreachable but keeps the match total without a panic.
      Slot::Miss { .. } => failures.push((
        groups[i].first().cloned().unwrap_or_default(),
        ScriptError::internal("extension compile produced no output".to_string()),
      )),
    }
  }
  (survivors, failures)
}

/// What an extraction realm installs beyond the runtime's own surface:
/// the registry and every contribution point, the class prototypes,
/// the `expect` and `test` surfaces, `ferridriver.host`, and the
/// operator ceiling. The per-session bindings (vars, artifacts,
/// commands, page, request) are absent: those are per-session by
/// definition and top-level extension code must not depend on them.
///
/// The operator ceiling is installed for the same reason: `defineTool`
/// clamps `allow.*` at REGISTRATION time, so an extraction that carries
/// no ceiling accepts a package the session then refuses.
///
/// `fetch` is present but refusing: a module-scope request would put a
/// network call inside `ferridriver ext check` and make the pass depend
/// on a live host. The function still has to be THERE, because
/// `typeof fetch === 'function'` is how a library picks between the
/// native client and a bundled polyfill.
struct ExtractionExtension {
  policy: ferridriver_config::ExtensionPolicyConfig,
  host: crate::ExtensionHost,
}

impl ferrijs::Extension for ExtractionExtension {
  fn name(&self) -> &'static str {
    "ferridriver-extraction"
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

  fn install(&self, ctx: &rquickjs::Ctx<'_>) -> rquickjs::Result<()> {
    crate::bindings::install_bdd(ctx)?;
    crate::bindings::define_classes(ctx)?;
    crate::bindings::runtime::mirror_global(ctx, "process")?;
    let refusing = rquickjs::Function::new(ctx.clone(), |ctx: rquickjs::Ctx<'_>| -> rquickjs::Result<()> {
      Err(type_error(
        &ctx,
        "fetch: no HTTP during extension extraction: move the call into a handler or a hook, \
         where the session's client and its `allow.net` grant exist",
      ))
    })?;
    ctx.globals().set("fetch", refusing)?;
    crate::bindings::expect::install_expect(ctx)?;
    crate::bindings::test::install_test(ctx)?;
    // The host this realm extracts for: an extension branches on
    // `ferridriver.host`, so each host needs its own realm to register
    // what that host would have seen.
    crate::bindings::runtime::install_host(ctx, self.host.as_str())?;
    crate::bindings::runtime::install_totp(ctx)?;
    crate::bindings::runtime::install_analyze_trace(ctx)?;
    let _ = ctx.store_userdata(crate::bindings::registry::ExtensionPolicyUd(self.policy.clone()));
    Ok(())
  }
}

/// One extraction realm per host.
///
/// A realm, not just a context: `store_userdata` is keyed on the
/// RUNTIME, and the registries every contribution point writes into are
/// userdata. Four contexts on one runtime would share one registry, so
/// the per-host slices would be each other's.
async fn extraction_hosts(
  policy: &ferridriver_config::ExtensionPolicyConfig,
) -> Result<Vec<(crate::ExtensionHost, ferrijs::Runtime)>, ScriptError> {
  use crate::ExtensionHost as H;
  futures::future::try_join_all([H::Mcp, H::Bdd, H::Test, H::Script].into_iter().map(|host| {
    let policy = policy.clone();
    async move {
      let rt = ferrijs::Runtime::builder()
        .permissions(ferrijs::Permissions::none())
        .without_fetch()
        .extension(ExtractionExtension { policy, host })
        .build()
        .await?;
      Ok::<_, ScriptError>((host, rt))
    }
  }))
  .await
}

/// Load + evaluate one extension's bytecode in a host realm and slice
/// off everything it registered.
///
/// The evaluation matters even for a file whose registrations are
/// already cached: the files after it must see the world a session
/// would have given them.
/// Stage every provider in an extraction realm, as a session does, so a
/// provider importing another links against it rather than a stub.
async fn stage_providers(rt: &ferrijs::Runtime, providers: Vec<StagedProvider>) -> Result<(), ScriptError> {
  ferrijs::vm_with!(rt.handle() => |ctx| {
    for (specifier, bytecode, graph) in providers {
      if let Some(g) = &graph {
        ferrijs::modules::stage_graph(&ctx, g);
      }
      crate::bindings::native_modules::stage_provider(&ctx, &specifier, bytecode);
    }
    Ok::<(), ScriptError>(())
  })
  .await?
}

async fn eval_and_slice(
  rt: &ferrijs::Runtime,
  bytecode: &[u8],
  graph: Option<Arc<ferrijs::modules::ModuleGraph>>,
  label: &str,
) -> Result<HostRegistrations, ScriptError> {
  let bytecode = bytecode.to_vec();
  let label = label.to_string();
  let cfg_default = crate::engine::ScriptEngineConfig::default();
  ferrijs::vm_with!(rt.handle() => |ctx| {
    if let Some(g) = &graph {
      ferrijs::modules::stage_graph(&ctx, g);
    }
    // Fresh capture per file: whatever the extension's top level logs
    // is forwarded to tracing under the module label after eval.
    let console = std::sync::Arc::new(ferrijs::ConsoleCapture::new(
      cfg_default.max_console_entries,
      cfg_default.max_console_bytes,
      cfg_default.max_console_entry_bytes,
    ));
    ferrijs::console_fmt::install_console(&ctx, Arc::clone(&console))
      .map_err(|e| ScriptError::internal(format!("install console: {e}")))?;

    // A provider an earlier file imported has loaded and evaluated
    // already; evaluating its bytecode again would make a second instance.
    if crate::provided_modules::is_provided_specifier(&label)
      && crate::bindings::native_modules::take_staged_provider(&ctx, &label).is_none()
    {
      return Ok(HostRegistrations::default());
    }
    let marks = crate::bindings::registry::registry_marks(&ctx)?;
    let evaled = ferrijs::eval_bytecode(&ctx, &bytecode, &label).await;
    for entry in console.drain() {
      tracing::info!(target: "ferridriver::extensions", extension = %label, "{}", entry.message);
    }
    evaled?;
    crate::bindings::registry::registrations_since(&ctx, marks)
  })
  .await?
}

#[cfg(test)]
mod tests {
  use std::ffi::OsString;
  use std::path::PathBuf;

  use super::resolve_cache_dir;

  #[test]
  fn bytecode_cache_prefers_ferridriver_then_playwright_transform_cache_dir() {
    assert_eq!(
      resolve_cache_dir(Some(OsString::from("/fd-cache")), Some(OsString::from("/pw-cache"))),
      Some(PathBuf::from("/fd-cache/ferridriver"))
    );
    assert_eq!(
      resolve_cache_dir(None, Some(OsString::from("/pw-cache"))),
      Some(PathBuf::from("/pw-cache/ferridriver"))
    );
    assert_eq!(
      resolve_cache_dir(Some(OsString::new()), Some(OsString::from("/pw-cache"))),
      Some(PathBuf::from("/pw-cache/ferridriver"))
    );
    assert_eq!(resolve_cache_dir(None, None), None);
    assert_eq!(resolve_cache_dir(Some(OsString::new()), Some(OsString::new())), None);
  }

  #[tokio::test]
  async fn bundle_inline_source_supports_ferrimock_esm_and_inline_typescript() {
    use crate::engine::{ExtensionHost, RunContext, RunOptions, ScriptCaps, ScriptEngineConfig, Session};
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
    let session = Session::create(ScriptEngineConfig::default(), &ctx)
      .await
      .expect("create session");

    // 1. Inline ESM importing ferrimock (zero-I/O fast path).
    let esm_bundle = super::bundle_inline_source(
      r"
        import { http, mcp, ai, HttpResponse } from 'ferrimock';
        export default {
          hasHttp: typeof http.get === 'function',
          hasMcp: typeof mcp.tool === 'function',
          hasAi: typeof ai.openai?.chat === 'function',
          hasResp: typeof HttpResponse.json === 'function',
        };
      ",
      tmp.path(),
      false,
      Some(tmp.path()),
    )
    .await
    .expect("bundle inline ferrimock ESM");
    let run_esm = session
      .execute_module(&esm_bundle, &[], RunOptions::default(), &ctx)
      .await;
    let Outcome::Ok { success } = run_esm.result.outcome else {
      panic!("expected Ok outcome, got {:?}", run_esm.result.outcome);
    };
    assert_eq!(
      success.value,
      serde_json::json!({ "hasHttp": true, "hasMcp": true, "hasAi": true, "hasResp": true })
    );

    // 2. Inline TypeScript with type annotations + ferrimock import.
    let ts_bundle = super::bundle_inline_source(
      r"
        import { http, HttpResponse } from 'ferrimock';
        interface Item { id: number; name: string }
        const item: Item = { id: 7, name: 'Ada' };
        export default { item, hasGet: typeof http.get === 'function', hasJson: typeof HttpResponse.json === 'function' };
      ",
      tmp.path(),
      true,
      Some(tmp.path()),
    )
    .await
    .expect("bundle inline TypeScript");
    let run_ts = session
      .execute_module(&ts_bundle, &[], RunOptions::default(), &ctx)
      .await;
    let Outcome::Ok { success: ts_ok } = run_ts.result.outcome else {
      panic!("expected Ok TS outcome, got {:?}", run_ts.result.outcome);
    };
    assert_eq!(
      ts_ok.value,
      serde_json::json!({ "item": { "id": 7, "name": "Ada" }, "hasGet": true, "hasJson": true })
    );

    session.close().await.expect("close session");
  }

  #[tokio::test]
  async fn bundle_confined_allows_in_root_imports_and_blocks_escapes() {
    let parent = tempfile::tempdir().expect("parent tempdir");
    let root = parent.path().join("scripts");
    tokio::fs::create_dir_all(&root).await.expect("create root");

    let helper_inside = root.join("helper.ts");
    tokio::fs::write(&helper_inside, "export const value: number = 42;\n")
      .await
      .expect("write inside helper");

    let secret_outside = parent.path().join("outside.ts");
    tokio::fs::write(&secret_outside, "export const secret: string = 'nope';\n")
      .await
      .expect("write outside helper");

    let good_entry = root.join("good.ts");
    tokio::fs::write(
      &good_entry,
      "import { value } from './helper.ts';\nexport default value;\n",
    )
    .await
    .expect("write good entry");

    let escape_entry = root.join("escape.ts");
    tokio::fs::write(
      &escape_entry,
      "import { secret } from '../outside.ts';\nexport default secret;\n",
    )
    .await
    .expect("write escape entry");

    // In-root local import succeeds for both file and inline bundling.
    super::bundle_and_compile_confined(std::slice::from_ref(&good_entry), &root, Some(&root))
      .await
      .expect("in-root file import must succeed");
    super::bundle_inline_source(
      "import { value } from './helper.ts';\nexport default value;\n",
      &root,
      true,
      Some(&root),
    )
    .await
    .expect("in-root inline import must succeed");

    // Transitive `../outside.ts` escape is rejected with PermissionDeniedError.
    let err_file = super::bundle_and_compile_confined(std::slice::from_ref(&escape_entry), &root, Some(&root))
      .await
      .expect_err("escape file import must fail");
    assert_eq!(err_file.name.as_deref(), Some("PermissionDeniedError"));

    let err_inline = super::bundle_inline_source(
      "import { secret } from '../outside.ts';\nexport default secret;\n",
      &root,
      true,
      Some(&root),
    )
    .await
    .expect_err("escape inline import must fail");
    assert_eq!(err_inline.name.as_deref(), Some("PermissionDeniedError"));
  }
}
