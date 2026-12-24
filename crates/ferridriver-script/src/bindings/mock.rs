//! `QuickJS` bindings for in-process `ferrimock` routing (`page.routeMock` /
//! `context.routeMock`) and [`MockRouteHandleJs`].
//!
//! Handlers registered via `import { http, graphql, mcp, ai, HttpResponse, McpResponse, AiResponse } from 'ferrimock'`
//! are drained directly from the shared session `QuickJS` VM via
//! [`ferrimock::scripting::drain_registered_mocks`] — zero second `QuickJS` VM!

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ferridriver::context::BrowserContext;
use ferridriver::mock::{DirLoadOptions, Expected, HarLoadOptions, MockNotFound, MockRouter, UrlMatchingMode};
use rquickjs::class::Trace;
use rquickjs::function::Opt;
use rquickjs::{Ctx, JsLifetime, Value};

use crate::bindings::convert::{FerriResultCtxExt, json_to_js, readable, throw_named, writable};

struct MountedMock {
  id: u64,
  context: Option<BrowserContext>,
  router: Arc<MockRouter>,
  disposable: Arc<ferridriver::Disposable>,
}

impl MountedMock {
  fn is_in(&self, context: &BrowserContext) -> bool {
    self.context.as_ref().is_none_or(|own| own.is_same_context(context))
  }
}

#[derive(Default)]
struct ActiveMockRoutes {
  next_id: u64,
  mounted: Vec<MountedMock>,
}

/// Per-realm registry of active `MockRouter`s mounted via `context.routeMock`
/// or `page.routeMock`, backing `context.activeMocks()` and
/// `await context.clearMocks()`.
#[derive(JsLifetime)]
struct MockRoutesUd(RefCell<ActiveMockRoutes>);

fn ensure_mock_routes(ctx: &Ctx<'_>) {
  if ctx.userdata::<MockRoutesUd>().is_none() {
    let _ = ctx.store_userdata(MockRoutesUd(RefCell::new(ActiveMockRoutes::default())));
  }
}

/// Track a newly mounted `(router, disposable)` pair in the realm's active mock
/// registry and return its [`MockRouteHandleJs`].
pub(crate) fn register_mounted_mock(
  ctx: &Ctx<'_>,
  context: Option<BrowserContext>,
  router: Arc<MockRouter>,
  disposable: ferridriver::Disposable,
) -> MockRouteHandleJs {
  ensure_mock_routes(ctx);
  let disposable = Arc::new(disposable);
  let id = ctx.userdata::<MockRoutesUd>().map_or(0, |ud| {
    let mut state = ud.0.borrow_mut();
    state
      .mounted
      .retain(|entry| entry.context.as_ref().is_none_or(|context| !context.is_closed()));
    state.next_id = state.next_id.saturating_add(1);
    let id = state.next_id;
    state.mounted.push(MountedMock {
      id,
      context,
      router: Arc::clone(&router),
      disposable: Arc::clone(&disposable),
    });
    id
  });
  MockRouteHandleJs { id, router, disposable }
}

fn unregister_mounted_mock(ctx: &Ctx<'_>, id: u64) {
  if id == 0 {
    return;
  }
  if let Some(ud) = ctx.userdata::<MockRoutesUd>() {
    ud.0.borrow_mut().mounted.retain(|entry| entry.id != id);
  }
}

/// Snapshot all active mock routers mounted in `context` for
/// `context.activeMocks()`: returns an array of `{ mockCount, stats, coverage }`.
pub(crate) fn active_mocks_js<'js>(ctx: &Ctx<'js>, context: &BrowserContext) -> rquickjs::Result<Value<'js>> {
  let routers: Vec<Arc<MockRouter>> = ctx.userdata::<MockRoutesUd>().map_or_else(Vec::new, |ud| {
    ud.0
      .borrow()
      .mounted
      .iter()
      .filter(|entry| entry.is_in(context))
      .map(|entry| Arc::clone(&entry.router))
      .collect()
  });
  let items: Vec<serde_json::Value> = routers
    .iter()
    .map(|router| {
      Ok(serde_json::json!({
        "mockCount": router.mock_count(),
        "stats": serde_json::to_value(router.stats())
          .map_err(|e| throw_named(ctx, "Error", format!("serialize mock stats: {e}")))?,
        "coverage": serde_json::to_value(router.coverage())
          .map_err(|e| throw_named(ctx, "Error", format!("serialize mock coverage: {e}")))?,
      }))
    })
    .collect::<rquickjs::Result<Vec<_>>>()?;
  json_to_js(ctx, &serde_json::Value::Array(items))
}

/// Dispose every active mock router mounted in `context` and clear any
/// pending `ferrimock` JS handler registrations, returning the count disposed.
pub(crate) async fn clear_mocks_js(ctx: &Ctx<'_>, context: &BrowserContext) -> rquickjs::Result<usize> {
  let mounted: Vec<MountedMock> = ctx.userdata::<MockRoutesUd>().map_or_else(Vec::new, |ud| {
    ud.0
      .borrow_mut()
      .mounted
      .extract_if(.., |entry| entry.is_in(context))
      .collect()
  });
  ferrimock::scripting::clear_registered_mocks(ctx).map_err(|e| {
    throw_named(
      ctx,
      "Error",
      format!("failed to clear registered ferrimock handlers: {e}"),
    )
  })?;
  let count = mounted.len();
  let mut first_err = None;
  for entry in mounted {
    if let Err(err) = entry.disposable.dispose().await
      && first_err.is_none()
    {
      first_err = Some(err);
    }
  }
  if let Some(err) = first_err {
    return Err(err).into_js_with(ctx);
  }
  Ok(count)
}

/// Live handle returned by `page.routeMock(options?)` and
/// `context.routeMock(options?)`.
#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "MockRouteHandle")]
pub struct MockRouteHandleJs {
  #[qjs(skip_trace)]
  id: u64,
  #[qjs(skip_trace)]
  router: Arc<MockRouter>,
  #[qjs(skip_trace)]
  disposable: Arc<ferridriver::Disposable>,
}

impl MockRouteHandleJs {
  #[must_use]
  pub fn new(router: Arc<MockRouter>, disposable: ferridriver::Disposable) -> Self {
    Self {
      id: 0,
      router,
      disposable: Arc::new(disposable),
    }
  }
}

#[expect(
  clippy::needless_pass_by_value,
  reason = "rquickjs #[methods] requires owned Ctx and FromJs arguments"
)]
#[rquickjs::methods]
impl MockRouteHandleJs {
  /// Unregister this mock route from the page or context. Idempotent.
  ///
  /// # Errors
  ///
  /// Rejects if the backend fails to remove the route.
  #[qjs(rename = "dispose")]
  pub async fn dispose(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
    unregister_mounted_mock(&ctx, self.id);
    let disposable = Arc::clone(&self.disposable);
    disposable.dispose().await.into_js_with(&ctx)
  }

  /// Alias for `dispose()`.
  ///
  /// # Errors
  ///
  /// As `dispose()`.
  #[qjs(rename = "remove")]
  pub async fn remove(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
    unregister_mounted_mock(&ctx, self.id);
    let disposable = Arc::clone(&self.disposable);
    disposable.dispose().await.into_js_with(&ctx)
  }

  /// Number of mocks currently registered in the router.
  #[must_use]
  #[qjs(rename = "mockCount")]
  pub fn mock_count(&self) -> usize {
    self.router.mock_count()
  }

  /// Lock-free hit/miss/error/patch/canary statistics snapshot.
  ///
  /// # Errors
  ///
  /// Throws if serializing stats into JS fails.
  #[qjs(rename = "stats")]
  pub fn stats<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let value = serde_json::to_value(self.router.stats())
      .map_err(|e| throw_named(&ctx, "Error", format!("serialize mock stats: {e}")))?;
    json_to_js(&ctx, &value)
  }

  /// Per-mock hit coverage report from `ferrimock`.
  ///
  /// # Errors
  ///
  /// Throws if serializing the coverage report into JS fails.
  #[qjs(rename = "coverage")]
  pub fn coverage<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let value = serde_json::to_value(self.router.coverage())
      .map_err(|e| throw_named(&ctx, "Error", format!("serialize mock coverage: {e}")))?;
    json_to_js(&ctx, &value)
  }

  /// Unmatched requests recorded when `trackUnmatched: true` was enabled.
  ///
  /// # Errors
  ///
  /// Throws if serializing the unmatched report into JS fails.
  #[qjs(rename = "unmatched")]
  pub fn unmatched<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let value = serde_json::to_value(self.router.unmatched())
      .map_err(|e| throw_named(&ctx, "Error", format!("serialize mock unmatched report: {e}")))?;
    json_to_js(&ctx, &value)
  }

  /// Assert that `id` matched `expected` times.
  ///
  /// `expected` accepts:
  /// - omitted / `undefined` (`atLeast: 1`)
  /// - a non-negative integer `n` (`exactly: n`)
  /// - `'never'` | `'once'` | `'called'`
  /// - `{ exactly: n }` | `{ atLeast: n }` | `{ atMost: n }` | `{ never: true }`
  ///
  /// Returns the actual match count when satisfied; throws an `Error` otherwise.
  ///
  /// # Errors
  ///
  /// Throws `TypeError` for an invalid `expected` shape, or `Error` if the
  /// verification fails.
  #[qjs(rename = "verify")]
  pub fn verify<'js>(&self, ctx: Ctx<'js>, id: String, expected: Opt<Value<'js>>) -> rquickjs::Result<u64> {
    let exp = parse_expected(&ctx, expected.0)?;
    self
      .router
      .verify(&id, exp)
      .map_err(|e| throw_named(&ctx, "Error", e.to_string()))
  }
}

/// Synchronously prepared mock router plus declarative payloads and on-disk
/// mock sources to load asynchronously before mounting onto `Page` or
/// `BrowserContext`.
pub(crate) struct PreparedMockRoute {
  router: MockRouter,
  dir: Option<PathBuf>,
  file: Option<PathBuf>,
  files: Vec<PathBuf>,
  path: Option<PathBuf>,
  yaml: Option<String>,
  json: Option<String>,
  har: Option<String>,
  har_options: Option<HarLoadOptions>,
  load_scripts: bool,
}

impl PreparedMockRoute {
  /// Load any declarative on-disk (`dir`/`path`/`file`/`files`) and inline
  /// (`yaml`/`json`/`har`) mock sources into the router.
  pub(crate) async fn finalize(self) -> ferridriver::Result<Arc<MockRouter>> {
    let har_opts = self.har_options.unwrap_or_default();
    let dir_opts = DirLoadOptions {
      load_scripts: self.load_scripts,
    };
    if let Some(dir) = self.dir {
      self.router.load_directory_with_options(&dir, dir_opts).await?;
    }
    if let Some(path) = self.path {
      self
        .router
        .load_path_with_options(&path, har_opts.clone(), dir_opts)
        .await?;
    }
    if let Some(file) = self.file {
      self.router.load_file_with_har_options(&file, har_opts.clone()).await?;
    }
    for entry in self.files {
      self
        .router
        .load_path_with_options(&entry, har_opts.clone(), dir_opts)
        .await?;
    }
    if let Some(yaml) = self.yaml {
      self.router.load_yaml_str(&yaml).await?;
    }
    if let Some(json) = self.json {
      self.router.load_json_str(&json).await?;
    }
    if let Some(har) = self.har {
      self.router.load_har_str_with_options(&har, har_opts).await?;
    }
    Ok(Arc::new(self.router))
  }
}

/// Bridge `AiResponse.*` and `McpResponse.*` marker objects into native
/// `HttpResponse` instances so `ferrimock::scripting::drain_registered_mocks`
/// preserves the `x-ferrimock-ai-response` / `x-ferrimock-mcp-response` marker
/// headers and raw JSON payload bytes without envelope-key rejection or
/// double-encoding.
pub(crate) fn install_embedded_response_bridge(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
  const BRIDGE_JS: &str = r"
(function () {
  const HttpResp = globalThis.HttpResponse;
  if (typeof HttpResp !== 'function') return;
  for (const [nsName, marker] of [
    ['AiResponse', '__ferrimockAiResponse'],
    ['McpResponse', '__ferrimockMcpResponse'],
  ]) {
    const ns = globalThis[nsName];
    if (!ns || typeof ns !== 'object') continue;
    for (const key of Object.keys(ns)) {
      const orig = ns[key];
      if (typeof orig !== 'function') continue;
      ns[key] = function (...args) {
        const res = orig.apply(this, args);
        if (res && typeof res === 'object' && res[marker] === true && typeof res.body === 'string') {
          const wrapped = new HttpResp(res.body, {
            status: res.status ?? 200,
            headers: res.headers,
          });
          wrapped[marker] = true;
          return wrapped;
        }
        return res;
      };
    }
  }
})();
";
  ctx.eval::<(), _>(BRIDGE_JS)
}

/// Parse `page.routeMock(optionsOrHandlers?, options?)` /
/// `context.routeMock(optionsOrHandlers?, options?)` synchronously on the
/// `QuickJS` thread and drain any `http.*`/`graphql.*`/`mcp.*`/`ai.*` handlers
/// registered in `ctx` via `ferrimock` directly into the `MockRouter`.
pub(crate) fn prepare_route_mock<'js>(
  ctx: &Ctx<'js>,
  vm: Option<ferrijs::VmHandle>,
  first: &Opt<Value<'js>>,
  second: &Opt<Value<'js>>,
) -> rquickjs::Result<PreparedMockRoute> {
  let mut dir: Option<PathBuf> = None;
  let mut file: Option<PathBuf> = None;
  let mut files: Vec<PathBuf> = Vec::new();
  let mut path: Option<PathBuf> = None;
  let mut yaml: Option<String> = None;
  let mut json: Option<String> = None;
  let mut har: Option<String> = None;
  let mut har_options: Option<HarLoadOptions> = None;
  let mut url_filter: Option<ferridriver::url_matcher::UrlMatcher> = None;
  let mut not_found = MockNotFound::Continue;
  let mut track_unmatched = false;
  let mut drain_registered = true;

  // Accept either `routeMock(options?)` or `routeMock(handlersArray, options?)`.
  let opts_val = match first.0.as_ref().filter(|v| !v.is_undefined() && !v.is_null()) {
    Some(v) if v.is_array() => second.0.as_ref().filter(|v| !v.is_undefined() && !v.is_null()),
    other => other,
  };

  if let Some(raw) = opts_val {
    if raw.is_array() {
      return Err(throw_named(
        ctx,
        "TypeError",
        "routeMock options must be a plain object",
      ));
    }
    let Some(obj) = raw.as_object() else {
      return Err(throw_named(ctx, "TypeError", "routeMock options must be an object"));
    };
    dir = parse_opt_readable_path(ctx, obj, "dir")?;
    file = parse_opt_readable_path(ctx, obj, "file")?;
    path = parse_opt_readable_path(ctx, obj, "path")?;
    files = parse_opt_readable_paths(ctx, obj, "files")?;
    yaml = obj.get::<_, Option<String>>("yaml")?;
    json = obj.get::<_, Option<String>>("json")?;
    har = obj.get::<_, Option<String>>("har")?;

    let url_val: Value<'js> = obj.get("url")?;
    if !url_val.is_undefined() && !url_val.is_null() {
      url_filter = Some(crate::bindings::page::url_value_to_matcher(ctx, &url_val)?);
    }

    let har_opts_val: Value<'js> = obj.get("harOptions")?;
    if !har_opts_val.is_undefined() && !har_opts_val.is_null() {
      har_options = Some(parse_har_load_options(ctx, &har_opts_val)?);
    }

    if let Some(track) = obj.get::<_, Option<bool>>("trackUnmatched")? {
      track_unmatched = track;
    }
    if let Some(drain) = obj.get::<_, Option<bool>>("drainRegistered")? {
      drain_registered = drain;
    }
    let nf_val: Value<'js> = obj.get("notFound")?;
    if !nf_val.is_undefined() && !nf_val.is_null() {
      not_found = parse_not_found(ctx, &nf_val)?;
    }
  }

  let load_scripts = !is_sandboxed(ctx);
  if is_read_restricted(ctx) {
    validate_route_mock_inputs(
      ctx,
      yaml.as_deref(),
      json.as_deref(),
      dir.as_deref(),
      path.as_deref(),
      file.as_deref(),
      &files,
    )?;
  }

  let guard = crate::bindings::net_policy::guard(crate::bindings::net_policy::realm_policy(ctx));
  let mut router = MockRouter::new()
    .with_not_found(not_found)
    .with_unmatched_tracking(track_unmatched)
    .with_net_guard(guard);
  if let Some(matcher) = url_filter {
    router = router.with_url_filter(matcher);
  }

  if drain_registered && let Some(vm_handle) = vm.or_else(|| ferrijs::vm_handle(ctx)) {
    ferrimock::scripting::drain_registered_mocks(ctx, vm_handle, router.registry())
      .map_err(|e| throw_named(ctx, "Error", format!("failed to drain ferrimock handlers: {e}")))?;
  }

  Ok(PreparedMockRoute {
    router,
    dir,
    file,
    files,
    path,
    yaml,
    json,
    har,
    har_options,
    load_scripts,
  })
}

/// Validate all inline YAML/JSON and filesystem inputs passed to `routeMock`
/// when the realm has restricted filesystem read permissions.
fn validate_route_mock_inputs(
  ctx: &Ctx<'_>,
  yaml: Option<&str>,
  json: Option<&str>,
  dir: Option<&Path>,
  path: Option<&Path>,
  file: Option<&Path>,
  files: &[PathBuf],
) -> rquickjs::Result<()> {
  if let Some(yaml_str) = yaml
    && let Ok(collection) = ferrimock::config::MockCollectionConfig::from_yaml(yaml_str)
  {
    validate_collection_paths(ctx, &collection, None)?;
  }
  if let Some(json_str) = json
    && let Ok(collection) = ferrimock::config::MockCollectionConfig::from_json(json_str)
  {
    validate_collection_paths(ctx, &collection, None)?;
  }
  for candidate in [dir, path, file].into_iter().flatten() {
    validate_mock_path_tree(ctx, candidate)?;
  }
  for entry in files {
    validate_mock_path_tree(ctx, entry)?;
  }
  Ok(())
}

/// Whether this realm has restricted filesystem read permissions.
fn is_read_restricted(ctx: &Ctx<'_>) -> bool {
  let Some(container) = ferrijs_std::permissions::container(ctx) else {
    return false;
  };
  let perms = container.permissions();
  !(perms.read.is_all() && perms.deny.read.is_empty())
}

/// Whether this realm runs under any sandbox restriction on filesystem,
/// network, or process execution (disabling automatic `.js`/`.ts` mock script
/// loading inside directories).
fn is_sandboxed(ctx: &Ctx<'_>) -> bool {
  let Some(container) = ferrijs_std::permissions::container(ctx) else {
    return false;
  };
  let perms = container.permissions();
  !(perms.read.is_all()
    && perms.deny.read.is_empty()
    && perms.write.is_all()
    && perms.deny.write.is_empty()
    && perms.net.is_all()
    && perms.deny.net.is_empty()
    && perms.run.is_all()
    && perms.deny.run.is_empty())
}

fn resolve_collection_ref(base_dir: Option<&Path>, raw: &str) -> PathBuf {
  let p = Path::new(raw);
  if p.is_absolute() {
    p.to_path_buf()
  } else if let Some(dir) = base_dir {
    dir.join(p)
  } else {
    p.to_path_buf()
  }
}

fn check_response_paths(
  ctx: &Ctx<'_>,
  base_dir: Option<&Path>,
  resp: &ferrimock::config::ResponseConfig,
) -> rquickjs::Result<()> {
  if let ferrimock::config::ResponseConfig::Structured {
    file, template_file, ..
  } = resp
  {
    if let Some(f) = file {
      let resolved = resolve_collection_ref(base_dir, f);
      readable(ctx, &resolved)?;
    }
    if let Some(tf) = template_file {
      let resolved = resolve_collection_ref(base_dir, tf);
      readable(ctx, &resolved)?;
    }
  }
  Ok(())
}

/// Validate every filesystem path referenced inside a parsed `ferrimock`
/// collection (`response.file`, `response.template_file`, `states`,
/// `on_conflict`, `serve.schema`, `world.schemas`, `world.persistence`)
/// against the realm's permissions before `ferrimock` loads any of them.
fn validate_collection_paths(
  ctx: &Ctx<'_>,
  collection: &ferrimock::config::MockCollectionConfig,
  base_dir: Option<&Path>,
) -> rquickjs::Result<()> {
  for mock in &collection.mocks {
    if let Some(ref resp) = mock.response_config {
      check_response_paths(ctx, base_dir, resp)?;
    }
    if let Some(ref states) = mock.states {
      for resp in states.values() {
        check_response_paths(ctx, base_dir, resp)?;
      }
    }
    if let Some(ref on_conflict) = mock.on_conflict {
      check_response_paths(ctx, base_dir, on_conflict)?;
    }
    if let Some(ref serve) = mock.serve
      && let Some(schema) = serve.schema()
    {
      let resolved = resolve_collection_ref(base_dir, schema);
      readable(ctx, &resolved)?;
    }
  }
  if let Some(ref world) = collection.world {
    for schema in &world.schemas {
      let resolved = resolve_collection_ref(base_dir, schema);
      readable(ctx, &resolved)?;
    }
    if let Some(ref persistence) = world.persistence {
      let resolved = resolve_collection_ref(base_dir, persistence);
      readable(ctx, &resolved)?;
      writable(ctx, &resolved)?;
    }
  }
  Ok(())
}

fn validate_collection_file_refs(ctx: &Ctx<'_>, file_path: &Path) -> rquickjs::Result<()> {
  let Some(ext) = file_path.extension().and_then(|e| e.to_str()) else {
    return Ok(());
  };
  let lower = ext.to_ascii_lowercase();
  let Ok(content) = std::fs::read_to_string(file_path) else {
    return Ok(());
  };
  let parsed = match lower.as_str() {
    "yaml" | "yml" => ferrimock::config::MockCollectionConfig::from_yaml(&content).ok(),
    "json" => ferrimock::config::MockCollectionConfig::from_json(&content).ok(),
    _ => None,
  };
  if let Some(collection) = parsed {
    validate_collection_paths(ctx, &collection, file_path.parent())?;
  }
  Ok(())
}

/// Validate a file or directory passed to `routeMock` under a read-restricted
/// realm: verifies canonical targets, rejects symlinks inside loaded
/// directories whose target fails `readable(ctx, ...)`, and checks internal
/// `file:`/`template_file:` references inside YAML/JSON mock files.
fn validate_mock_path_tree(ctx: &Ctx<'_>, root: &Path) -> rquickjs::Result<()> {
  readable(ctx, root)?;
  if let Ok(canonical) = std::fs::canonicalize(root) {
    readable(ctx, &canonical)?;
  }
  let Ok(meta) = std::fs::metadata(root) else {
    return Ok(());
  };
  if meta.is_file() {
    return validate_collection_file_refs(ctx, root);
  }
  if !meta.is_dir() {
    return Ok(());
  }
  let Ok(entries) = std::fs::read_dir(root) else {
    return Ok(());
  };
  for entry in entries.flatten() {
    let entry_path = entry.path();
    readable(ctx, &entry_path)?;
    if let Ok(sym_meta) = std::fs::symlink_metadata(&entry_path)
      && sym_meta.file_type().is_symlink()
    {
      if let Ok(canonical) = std::fs::canonicalize(&entry_path) {
        readable(ctx, &canonical)?;
      } else if let Ok(target) = std::fs::read_link(&entry_path) {
        let resolved = if target.is_absolute() {
          target
        } else {
          entry_path
            .parent()
            .map_or_else(|| target.clone(), |parent| parent.join(&target))
        };
        readable(ctx, &resolved)?;
      }
    }
    if entry_path.is_file() {
      validate_collection_file_refs(ctx, &entry_path)?;
    }
  }
  Ok(())
}

fn parse_opt_readable_path<'js>(
  ctx: &Ctx<'js>,
  obj: &rquickjs::Object<'js>,
  key: &str,
) -> rquickjs::Result<Option<PathBuf>> {
  let val: Value<'js> = obj.get(key)?;
  if val.is_undefined() || val.is_null() {
    return Ok(None);
  }
  let Some(s) = val.as_string() else {
    return Err(throw_named(
      ctx,
      "TypeError",
      format!("routeMock options.{key} must be a string"),
    ));
  };
  let path = PathBuf::from(s.to_string()?);
  readable(ctx, &path)?;
  Ok(Some(path))
}

fn parse_opt_readable_paths<'js>(
  ctx: &Ctx<'js>,
  obj: &rquickjs::Object<'js>,
  key: &str,
) -> rquickjs::Result<Vec<PathBuf>> {
  let val: Value<'js> = obj.get(key)?;
  if val.is_undefined() || val.is_null() {
    return Ok(Vec::new());
  }
  let Some(arr) = val.as_array() else {
    return Err(throw_named(
      ctx,
      "TypeError",
      format!("routeMock options.{key} must be an array of strings"),
    ));
  };
  let mut paths = Vec::with_capacity(arr.len());
  for item in arr.iter::<Value<'js>>() {
    let item = item?;
    let Some(s) = item.as_string() else {
      return Err(throw_named(
        ctx,
        "TypeError",
        format!("routeMock options.{key} entries must be strings"),
      ));
    };
    let path = PathBuf::from(s.to_string()?);
    readable(ctx, &path)?;
    paths.push(path);
  }
  Ok(paths)
}

fn parse_har_load_options<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> rquickjs::Result<HarLoadOptions> {
  if value.is_array() {
    return Err(throw_named(
      ctx,
      "TypeError",
      "routeMock options.harOptions must be a plain object",
    ));
  }
  let Some(obj) = value.as_object() else {
    return Err(throw_named(
      ctx,
      "TypeError",
      "routeMock options.harOptions must be an object",
    ));
  };

  let mut opts = HarLoadOptions::default();

  let latency_val: Value<'js> = obj.get("preserveLatency")?;
  if !latency_val.is_undefined() && !latency_val.is_null() {
    let Some(preserve) = latency_val.as_bool() else {
      return Err(throw_named(
        ctx,
        "TypeError",
        "harOptions.preserveLatency must be a boolean",
      ));
    };
    opts.preserve_latency = preserve;
  }

  let matching_val: Value<'js> = obj.get("urlMatching")?;
  if !matching_val.is_undefined() && !matching_val.is_null() {
    let Some(s) = matching_val.as_string() else {
      return Err(throw_named(
        ctx,
        "TypeError",
        "harOptions.urlMatching must be 'exact', 'hostScoped', or 'pathOnly'",
      ));
    };
    let mode = s.to_string()?;
    opts.url_matching = Some(match mode.as_str() {
      "exact" | "fullOrigin" | "full_origin" => UrlMatchingMode::FullOrigin,
      "hostScoped" | "host_scoped" => UrlMatchingMode::HostScoped,
      "pathOnly" | "path_only" => UrlMatchingMode::PathOnly,
      other => {
        return Err(throw_named(
          ctx,
          "TypeError",
          format!("invalid harOptions.urlMatching '{other}': expected 'exact', 'hostScoped', or 'pathOnly'"),
        ));
      },
    });
  }

  Ok(opts)
}

fn parse_not_found<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> rquickjs::Result<MockNotFound> {
  if let Some(s) = value.as_string() {
    let text = s.to_string()?;
    return match text.as_str() {
      "continue" => Ok(MockNotFound::Continue),
      "abort" => Ok(MockNotFound::abort()),
      other => Err(throw_named(
        ctx,
        "TypeError",
        format!("invalid notFound option '{other}': expected 'continue', 'abort', or {{ status, body? }}"),
      )),
    };
  }
  if let Some(obj) = value.as_object() {
    if let Some(status) = obj.get::<_, Option<i32>>("status")? {
      let body = obj.get::<_, Option<String>>("body")?;
      return Ok(MockNotFound::Status { status, body });
    }
    if let Some(mode) = obj.get::<_, Option<String>>("mode")? {
      return match mode.as_str() {
        "continue" => Ok(MockNotFound::Continue),
        "abort" => Ok(MockNotFound::Abort {
          reason: obj.get::<_, Option<String>>("reason")?,
        }),
        "status" => {
          let status = obj.get::<_, Option<i32>>("status")?.unwrap_or(404);
          let body = obj.get::<_, Option<String>>("body")?;
          Ok(MockNotFound::Status { status, body })
        },
        other => Err(throw_named(
          ctx,
          "TypeError",
          format!("invalid notFound.mode '{other}': expected 'continue', 'abort', or 'status'"),
        )),
      };
    }
    if let Some(reason) = obj.get::<_, Option<String>>("abort")? {
      return Ok(MockNotFound::abort_with(reason));
    }
  }
  Err(throw_named(
    ctx,
    "TypeError",
    "notFound must be 'continue', 'abort', or { status: number, body?: string }",
  ))
}

fn parse_expected<'js>(ctx: &Ctx<'js>, value: Option<Value<'js>>) -> rquickjs::Result<Expected> {
  let Some(value) = value.filter(|v| !v.is_undefined() && !v.is_null()) else {
    return Ok(Expected::AtLeast(1));
  };
  if let Some(n) = value.as_number() {
    return Ok(Expected::Exactly(checked_u64(ctx, n, "expected")?));
  }
  if let Some(s) = value.as_string() {
    let text = s.to_string()?;
    return match text.as_str() {
      "never" => Ok(Expected::Never),
      "once" => Ok(Expected::Exactly(1)),
      "called" => Ok(Expected::AtLeast(1)),
      other => Err(throw_named(
        ctx,
        "TypeError",
        format!("invalid verify expected '{other}': expected a number, 'never', 'once', 'called', or object"),
      )),
    };
  }
  if let Some(obj) = value.as_object() {
    if obj.get::<_, Option<bool>>("never")?.unwrap_or(false) {
      return Ok(Expected::Never);
    }
    if let Some(n) = obj.get::<_, Option<f64>>("exactly")? {
      return Ok(Expected::Exactly(checked_u64(ctx, n, "expected.exactly")?));
    }
    if let Some(n) = obj
      .get::<_, Option<f64>>("atLeast")?
      .or(obj.get::<_, Option<f64>>("at_least")?)
    {
      return Ok(Expected::AtLeast(checked_u64(ctx, n, "expected.atLeast")?));
    }
    if let Some(n) = obj
      .get::<_, Option<f64>>("atMost")?
      .or(obj.get::<_, Option<f64>>("at_most")?)
    {
      return Ok(Expected::AtMost(checked_u64(ctx, n, "expected.atMost")?));
    }
  }
  Err(throw_named(
    ctx,
    "TypeError",
    "verify expected must be a number, 'never' | 'once' | 'called', or { exactly | atLeast | atMost | never }",
  ))
}

#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "validated finite non-negative integer before cast"
)]
fn checked_u64(ctx: &Ctx<'_>, n: f64, label: &str) -> rquickjs::Result<u64> {
  if !n.is_finite() || n < 0.0 || n.fract() != 0.0 {
    return Err(throw_named(
      ctx,
      "TypeError",
      format!("{label} must be a non-negative integer"),
    ));
  }
  Ok(n as u64)
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use ferridriver::mock::MockRouter;
  use ferridriver::route::{InterceptedRequest, RouteAction};
  use rustc_hash::FxHashMap;
  use serde_json::json;

  use crate::engine::{ExtensionHost, RunContext, RunOptions, ScriptCaps, ScriptEngineConfig, Session};
  use crate::result::Outcome;
  use crate::vars::InMemoryVars;

  #[tokio::test]
  async fn ferrimock_script_handlers_drain_into_mock_router_and_evaluate_requests() {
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

    let entry = tmp.path().join("register_mocks.mjs");
    tokio::fs::write(
      &entry,
      r"
import { http, HttpResponse } from 'ferrimock';

http.get('https://api.test/users/:id', ({ params }) => {
  return HttpResponse.json({ id: params.id });
});

export default { registered: true };
",
    )
    .await
    .expect("write module");

    let bundle = crate::bundle::bundle_and_compile(std::slice::from_ref(&entry), tmp.path())
      .await
      .expect("bundle module importing ferrimock");
    let run = session.execute_module(&bundle, &[], RunOptions::default(), &ctx).await;
    let Outcome::Ok { success } = run.result.outcome else {
      panic!("expected Ok outcome, got: {:?}", run.result.outcome);
    };
    assert_eq!(success.value, json!({ "registered": true }));

    // Drain handlers from the shared QuickJS VM directly into a MockRouter (zero second VM!).
    let router = Arc::new(MockRouter::new());
    let vm = session.vm_handle();
    let vm_for_drain = vm.clone();
    let reg = router.registry().clone();
    let drained = crate::vm_with!(&vm => |qjs_ctx| {
      ferrimock::scripting::drain_registered_mocks(&qjs_ctx, vm_for_drain, &reg)
    })
    .await
    .expect("vm_with")
    .expect("drain_registered_mocks");
    assert_eq!(drained, 1);

    let req = InterceptedRequest {
      request_id: "req-42".to_owned(),
      url: "https://api.test/users/42".to_owned(),
      method: "GET".to_owned(),
      headers: FxHashMap::default(),
      post_data: None,
      resource_type: "Fetch".to_owned(),
    };
    let action = router.evaluate(&req).await;
    let Some(RouteAction::Fulfill(resp)) = action else {
      panic!("expected Fulfill from drained JS handler, got {action:?}");
    };
    assert_eq!(resp.status, 200);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).expect("json body");
    assert_eq!(body, json!({ "id": "42" }));

    session.close().await.expect("close session");
  }

  async fn assert_mounted_dsl_routes_serve_http_mcp_and_ai(
    route_chain: &tokio::sync::RwLock<Vec<ferridriver::route::RegisteredRoute>>,
  ) {
    use ferridriver::route::run_route_chain;

    // 1. HTTP mock
    let http_action = run_route_chain(
      route_chain,
      InterceptedRequest {
        request_id: "req-http".to_owned(),
        url: "https://api.test/users/99".to_owned(),
        method: "GET".to_owned(),
        headers: FxHashMap::default(),
        post_data: None,
        resource_type: "Fetch".to_owned(),
      },
    )
    .await;
    let RouteAction::Fulfill(http_resp) = http_action else {
      panic!("expected HTTP Fulfill, got {http_action:?}");
    };
    let http_json: serde_json::Value = serde_json::from_slice(&http_resp.body).expect("http json");
    assert_eq!(http_json, json!({ "id": "99", "source": "http" }));

    // 2. MCP tool call mock
    let mut mcp_headers = FxHashMap::default();
    mcp_headers.insert("content-type".to_owned(), "application/json".to_owned());
    let mcp_action = run_route_chain(
      route_chain,
      InterceptedRequest {
        request_id: "req-mcp".to_owned(),
        url: "https://mcp.local.test/mcp".to_owned(),
        method: "POST".to_owned(),
        headers: mcp_headers,
        post_data: Some(
          r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"lookup_order","arguments":{"orderId":"ORD-42"}}}"#
            .to_owned(),
        ),
        resource_type: "Fetch".to_owned(),
      },
    )
    .await;
    let RouteAction::Fulfill(mcp_resp) = mcp_action else {
      panic!("expected MCP Fulfill, got {mcp_action:?}");
    };
    assert_eq!(mcp_resp.status, 200);
    let mcp_json: serde_json::Value = serde_json::from_slice(&mcp_resp.body).expect("mcp json");
    assert_eq!(mcp_json["jsonrpc"], "2.0", "{mcp_json}");
    assert_eq!(mcp_json["id"], 7, "{mcp_json}");
    assert_eq!(
      mcp_json["result"]["structuredContent"]["orderId"], "ORD-42",
      "{mcp_json}"
    );
    assert_eq!(
      mcp_json["result"]["structuredContent"]["status"], "shipped",
      "{mcp_json}"
    );

    // 3. AI streaming mock (OpenAI SSE)
    let mut ai_headers = FxHashMap::default();
    ai_headers.insert("content-type".to_owned(), "application/json".to_owned());
    let ai_action = run_route_chain(
      route_chain,
      InterceptedRequest {
        request_id: "req-ai".to_owned(),
        url: "https://api.openai.com/v1/chat/completions".to_owned(),
        method: "POST".to_owned(),
        headers: ai_headers,
        post_data: Some(
          r#"{"model":"gpt-5-mini","stream":true,"messages":[{"role":"user","content":"hello"}]}"#.to_owned(),
        ),
        resource_type: "Fetch".to_owned(),
      },
    )
    .await;
    let RouteAction::Fulfill(ai_resp) = ai_action else {
      panic!("expected AI SSE Fulfill, got {ai_action:?}");
    };
    assert_eq!(ai_resp.status, 200);
    assert_eq!(ai_resp.content_type.as_deref(), Some("text/event-stream"));
    let ai_sse = String::from_utf8(ai_resp.body).expect("utf8 ai sse");
    assert!(ai_sse.contains("Hello"), "{ai_sse}");
    assert!(ai_sse.contains("[DONE]"), "{ai_sse}");
  }

  const FULL_DSL_SCRIPT: &str = r"
import {
  http,
  graphql,
  mcp,
  ai,
  HttpResponse,
  McpResponse,
  AiResponse,
  fake,
  delay,
  passthrough,
} from 'ferrimock';

const surface = {
  hasHttp: typeof http.get === 'function',
  hasGraphql: typeof graphql.query === 'function',
  hasMcp: typeof mcp.tool === 'function',
  hasAi: typeof ai.openai?.chat === 'function',
  hasHttpResponse: typeof HttpResponse.json === 'function',
  hasMcpResponse: typeof McpResponse.text === 'function',
  hasAiResponse: typeof AiResponse.text === 'function',
  hasFake: typeof fake.email === 'function',
  hasDelay: typeof delay === 'function',
  hasPassthrough: typeof passthrough === 'function',
  hasMachine: typeof globalThis.machine === 'object' && typeof globalThis.machine.state === 'function',
  preservesFetchRequest: new Request('https://example.test/ok', {
    headers: new Headers({ 'x-ok': 'yes' }),
  }).headers.get('x-ok') === 'yes',
};

const handle = await context.routeMock(
  [
    http.get('https://api.test/users/:id', ({ params }) => {
      return HttpResponse.json({ id: params.id, source: 'http' });
    }),
    mcp.tool('lookup_order', ({ arguments: args }) => {
      return McpResponse.json({ orderId: args.orderId, status: 'shipped' });
    }),
    ai.openai.chat({ model: 'gpt-5-mini' }, () => {
      return AiResponse.text('Hello streamed from QuickJS AI mock');
    }),
  ],
  { trackUnmatched: true },
);

globalThis.__mockHandle = handle;
export default { surface, mockCount: handle.mockCount() };
";

  #[tokio::test]
  async fn context_route_mock_supports_http_mcp_tool_and_ai_streaming_handlers() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = ferridriver::state::BrowserState::with_plan(
      ferridriver::state::ConnectMode::Launch,
      ferridriver::options::LaunchPlan::default(),
    )
    .into_shared();
    let browser_ctx =
      Arc::new(ferridriver::context::BrowserContext::new_async(Arc::clone(&state), "default".to_owned()).await);

    let ctx = RunContext {
      vars: Arc::new(InMemoryVars::new()),
      script_root: tmp.path().to_path_buf(),
      artifacts: None,
      page: None,
      browser_context: Some(Arc::clone(&browser_ctx)),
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

    let entry = tmp.path().join("full_dsl_mocks.mjs");
    tokio::fs::write(&entry, FULL_DSL_SCRIPT).await.expect("write module");

    let bundle = crate::bundle::bundle_and_compile(std::slice::from_ref(&entry), tmp.path())
      .await
      .expect("bundle module");
    let run = session.execute_module(&bundle, &[], RunOptions::default(), &ctx).await;
    let Outcome::Ok { success } = run.result.outcome else {
      panic!("expected Ok outcome, got: {:?}", run.result.outcome);
    };
    for key in [
      "hasHttp",
      "hasGraphql",
      "hasMcp",
      "hasAi",
      "hasHttpResponse",
      "hasMcpResponse",
      "hasAiResponse",
      "hasFake",
      "hasDelay",
      "hasPassthrough",
      "hasMachine",
      "preservesFetchRequest",
    ] {
      assert_eq!(success.value["surface"][key], true, "surface.{key} should be true");
    }
    assert_eq!(success.value["mockCount"], 3);

    let entries = {
      let reg = state.read().await.context_routes_handle();
      let guard = reg.read().await;
      guard.get("default:default").cloned().expect("mounted route")
    };
    assert_eq!(entries.len(), 1);
    let route_chain = tokio::sync::RwLock::new(entries);
    assert_mounted_dsl_routes_serve_http_mcp_and_ai(&route_chain).await;

    let inspect = session
      .execute(
        r"
          const h = globalThis.__mockHandle;
          const stats = h.stats();
          const cov = h.coverage();
          await h.dispose();
          return {
            stats,
            servedCount: cov.served.length,
            unusedCount: cov.unused.length,
            totalMatches: cov.totalMatches,
          };
        ",
        &[],
        RunOptions::default(),
        &ctx,
      )
      .await;
    let Outcome::Ok { success: inspect_ok } = inspect.result.outcome else {
      panic!("expected Ok inspect outcome, got {:?}", inspect.result.outcome);
    };
    assert_eq!(inspect_ok.value["stats"]["hits"], 3);
    assert_eq!(inspect_ok.value["servedCount"], 3);
    assert_eq!(inspect_ok.value["unusedCount"], 0);
    assert_eq!(inspect_ok.value["totalMatches"], 3);

    let remaining = {
      let reg = state.read().await.context_routes_handle();
      let guard = reg.read().await;
      guard.get("default:default").map_or(0, Vec::len)
    };
    assert_eq!(remaining, 0, "handle.dispose() must unregister the context route");

    session.close().await.expect("close session");
  }

  fn sample_har_json(url: &str, body_text: &str, wait_ms: u64) -> String {
    json!({
      "log": {
        "version": "1.2",
        "creator": { "name": "ferridriver-test", "version": "1.0" },
        "entries": [{
          "startedDateTime": "2026-01-01T00:00:00.000Z",
          "time": wait_ms,
          "request": {
            "method": "GET",
            "url": url,
            "httpVersion": "HTTP/1.1",
            "cookies": [],
            "headers": [],
            "queryString": [],
            "headersSize": -1,
            "bodySize": 0
          },
          "response": {
            "status": 200,
            "statusText": "OK",
            "httpVersion": "HTTP/1.1",
            "cookies": [],
            "headers": [{ "name": "content-type", "value": "application/json" }],
            "content": {
              "size": body_text.len(),
              "mimeType": "application/json",
              "text": body_text
            },
            "redirectURL": "",
            "headersSize": -1,
            "bodySize": body_text.len()
          },
          "cache": {},
          "timings": { "send": 0, "wait": wait_ms, "receive": 0 }
        }]
      }
    })
    .to_string()
  }

  fn make_get_request(id: &str, url: &str) -> InterceptedRequest {
    InterceptedRequest {
      request_id: id.to_owned(),
      url: url.to_owned(),
      method: "GET".to_owned(),
      headers: FxHashMap::default(),
      post_data: None,
      resource_type: "Fetch".to_owned(),
    }
  }

  type SharedState = Arc<tokio::sync::RwLock<ferridriver::state::BrowserState>>;

  async fn test_context_session(root: &std::path::Path) -> (SharedState, RunContext, Session) {
    let state = ferridriver::state::BrowserState::with_plan(
      ferridriver::state::ConnectMode::Launch,
      ferridriver::options::LaunchPlan::default(),
    )
    .into_shared();
    let browser_ctx =
      Arc::new(ferridriver::context::BrowserContext::new_async(Arc::clone(&state), "default".to_owned()).await);
    let ctx = RunContext {
      vars: Arc::new(InMemoryVars::new()),
      script_root: root.to_path_buf(),
      artifacts: None,
      page: None,
      browser_context: Some(browser_ctx),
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
    (state, ctx, session)
  }

  async fn mounted_route_chain(state: &SharedState) -> tokio::sync::RwLock<Vec<ferridriver::route::RegisteredRoute>> {
    let reg = state.read().await.context_routes_handle();
    let guard = reg.read().await;
    tokio::sync::RwLock::new(guard.get("default:default").cloned().expect("mounted route"))
  }

  #[tokio::test]
  async fn context_route_mock_loads_dir_and_files_with_url_prefilter() {
    use ferridriver::route::run_route_chain;

    let tmp = tempfile::tempdir().expect("tempdir");
    let mocks_dir = tmp.path().join("mocks");
    tokio::fs::create_dir_all(&mocks_dir).await.expect("create mocks dir");
    tokio::fs::write(
      mocks_dir.join("users.yaml"),
      r#"
mocks:
  - id: dir-users
    match:
      method: GET
      url: /api/users
    response:
      status: 200
      json: { source: "dir" }
"#,
    )
    .await
    .expect("write dir yaml");

    let extra_json = tmp.path().join("orders.json");
    tokio::fs::write(
      &extra_json,
      json!({
        "mocks": [{
          "id": "file-orders",
          "match": { "method": "GET", "url": "/api/orders" },
          "response": { "status": 200, "json": { "source": "files-json" } }
        }]
      })
      .to_string(),
    )
    .await
    .expect("write extra json");

    let extra_har = tmp.path().join("profile.har");
    tokio::fs::write(
      &extra_har,
      sample_har_json("https://api.test/api/profile", r#"{"source":"files-har"}"#, 0),
    )
    .await
    .expect("write extra har");

    let (state, ctx, session) = test_context_session(tmp.path()).await;
    let args = [json!({
      "dir": mocks_dir.to_string_lossy(),
      "extraJson": extra_json.to_string_lossy(),
      "extraHar": extra_har.to_string_lossy(),
    })];
    let mount = session
      .execute(
        r"
          const [{ dir, extraJson, extraHar }] = args;
          const handle = await context.routeMock({
            dir,
            files: [extraJson, extraHar],
            url: '**/api/**',
            notFound: { status: 404, body: 'missing' },
          });
          globalThis.__h = handle;
          return { mockCount: handle.mockCount() };
        ",
        &args,
        RunOptions::default(),
        &ctx,
      )
      .await;
    let Outcome::Ok { success } = mount.result.outcome else {
      panic!("expected Ok mount outcome, got: {:?}", mount.result.outcome);
    };
    assert_eq!(success.value["mockCount"], 3);

    let chain = mounted_route_chain(&state).await;

    // Non-matching static asset bypasses interception completely (not turned into 404).
    let asset = run_route_chain(
      &chain,
      make_get_request("req-asset", "https://app.test/assets/logo.png"),
    )
    .await;
    assert!(
      matches!(asset, RouteAction::Continue(_)),
      "non-matching URL should bypass routeMock url filter, got {asset:?}"
    );

    // Matching URLs hit mocks loaded from `dir` and `files`.
    for (id, url, expected_source) in [
      ("req-dir", "https://app.test/api/users", "dir"),
      ("req-json", "https://app.test/api/orders", "files-json"),
      ("req-har", "https://api.test/api/profile", "files-har"),
    ] {
      let action = run_route_chain(&chain, make_get_request(id, url)).await;
      let RouteAction::Fulfill(resp) = action else {
        panic!("expected Fulfill for {url}, got {action:?}");
      };
      assert_eq!(resp.status, 200);
      let body: serde_json::Value = serde_json::from_slice(&resp.body).expect("json body");
      assert_eq!(body["source"], expected_source, "url={url}");
    }

    // Matching `/api/` URL with no mock triggers `notFound: { status: 404 }`.
    let miss = run_route_chain(&chain, make_get_request("req-miss", "https://app.test/api/unknown")).await;
    let RouteAction::Fulfill(miss_resp) = miss else {
      panic!("expected 404 Fulfill for unmatched /api/ URL, got {miss:?}");
    };
    assert_eq!(miss_resp.status, 404);

    let inspect = session
      .execute(
        "const stats = globalThis.__h.stats(); await globalThis.__h.dispose(); return stats;",
        &[],
        RunOptions::default(),
        &ctx,
      )
      .await;
    let Outcome::Ok { success: stats_ok } = inspect.result.outcome else {
      panic!("expected Ok stats outcome, got: {:?}", inspect.result.outcome);
    };
    assert_eq!(stats_ok.value["hits"], 3);
    assert_eq!(stats_ok.value["misses"], 1);

    session.close().await.expect("close session");
  }

  #[tokio::test]
  async fn context_route_mock_har_options_and_regexp_url_prefilter() {
    use ferridriver::route::run_route_chain;

    let tmp = tempfile::tempdir().expect("tempdir");
    let har_path = tmp.path().join("slow.har");
    tokio::fs::write(
      &har_path,
      sample_har_json("https://origin-a.test/v1/items", r#"{"items":["a"]}"#, 3_000),
    )
    .await
    .expect("write har");

    let (state, ctx, session) = test_context_session(tmp.path()).await;
    let args = [json!(har_path.to_string_lossy())];

    // 1. `file` + RegExp `url` pre-filter + `harOptions: { preserveLatency: false, urlMatching: 'pathOnly' }`
    let mount_path_only = session
      .execute(
        r"
          globalThis.__h1 = await context.routeMock({
            file: args[0],
            url: /\/v1\//,
            harOptions: { preserveLatency: false, urlMatching: 'pathOnly' },
            notFound: { status: 404 },
          });
          return globalThis.__h1.mockCount();
        ",
        &args,
        RunOptions::default(),
        &ctx,
      )
      .await;
    assert!(matches!(mount_path_only.result.outcome, Outcome::Ok { ref success } if success.value == json!(1)));

    let chain_1 = mounted_route_chain(&state).await;
    let skipped = run_route_chain(
      &chain_1,
      make_get_request("req-skip", "https://origin-b.test/static/app.js"),
    )
    .await;
    assert!(matches!(skipped, RouteAction::Continue(_)));

    let started = std::time::Instant::now();
    let hit = run_route_chain(&chain_1, make_get_request("req-hit", "https://origin-b.test/v1/items")).await;
    let elapsed = started.elapsed();
    let RouteAction::Fulfill(resp) = hit else {
      panic!("expected Fulfill under pathOnly, got {hit:?}");
    };
    assert_eq!(resp.status, 200);
    assert!(
      elapsed < std::time::Duration::from_secs(1),
      "preserveLatency: false should skip recorded 3s delay (took {elapsed:?})"
    );
    assert_eq!(
      serde_json::from_slice::<serde_json::Value>(&resp.body).expect("json body"),
      json!({ "items": ["a"] })
    );

    // 2. `path` + `harOptions: { preserveLatency: false, urlMatching: 'exact' }` enforces scheme + host.
    let mount_exact = session
      .execute(
        r"
          await globalThis.__h1.dispose();
          globalThis.__h2 = await context.routeMock({
            path: args[0],
            harOptions: { preserveLatency: false, urlMatching: 'exact' },
            notFound: { status: 404 },
          });
          return globalThis.__h2.mockCount();
        ",
        &args,
        RunOptions::default(),
        &ctx,
      )
      .await;
    assert!(matches!(mount_exact.result.outcome, Outcome::Ok { ref success } if success.value == json!(1)));

    let chain_2 = mounted_route_chain(&state).await;
    let exact_hit = run_route_chain(
      &chain_2,
      make_get_request("req-exact", "https://origin-a.test/v1/items"),
    )
    .await;
    assert!(matches!(exact_hit, RouteAction::Fulfill(ref r) if r.status == 200));

    let wrong_scheme = run_route_chain(&chain_2, make_get_request("req-http", "http://origin-a.test/v1/items")).await;
    assert!(matches!(wrong_scheme, RouteAction::Fulfill(ref r) if r.status == 404));

    // 3. Invalid `harOptions.urlMatching` rejects with TypeError.
    let invalid = session
      .execute(
        r"
          await globalThis.__h2.dispose();
          try {
            await context.routeMock({ harOptions: { urlMatching: 'bogus' } });
            return { threw: false };
          } catch (e) {
            return { threw: true, name: e.name };
          }
        ",
        &[],
        RunOptions::default(),
        &ctx,
      )
      .await;
    assert!(matches!(
      invalid.result.outcome,
      Outcome::Ok { ref success } if success.value == json!({ "threw": true, "name": "TypeError" })
    ));

    session.close().await.expect("close session");
  }

  #[tokio::test]
  async fn context_active_mocks_and_clear_mocks_manage_mounted_routers() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (state, ctx, session) = test_context_session(tmp.path()).await;

    let setup = session
      .execute(
        r"
          const h1 = await context.routeMock({
            yaml: 'mocks:\n  - id: m1\n    match: { method: GET, url: /api/a }\n    response: { status: 200, body: a }\n',
          });
          const h2 = await context.routeMock({
            yaml: 'mocks:\n  - id: m2\n    match: { method: GET, url: /api/b }\n    response: { status: 200, body: b }\n  - id: m3\n    match: { method: GET, url: /api/c }\n    response: { status: 200, body: c }\n',
          });
          const activeBefore = context.activeMocks();
          await h1.dispose();
          const activeAfterOneDispose = context.activeMocks();
          const clearedCount = await context.clearMocks();
          const activeAfterClear = context.activeMocks();
          return {
            beforeLen: activeBefore.length,
            beforeCounts: activeBefore.map((m) => m.mockCount),
            hasStatsAndCoverage: activeBefore.every((m) => m.stats && m.coverage),
            afterDisposeLen: activeAfterOneDispose.length,
            afterDisposeCount: activeAfterOneDispose[0]?.mockCount,
            clearedCount,
            afterClearLen: activeAfterClear.length,
          };
        ",
        &[],
        RunOptions::default(),
        &ctx,
      )
      .await;
    let Outcome::Ok { success } = setup.result.outcome else {
      panic!("expected Ok outcome, got: {:?}", setup.result.outcome);
    };
    assert_eq!(success.value["beforeLen"], 2);
    assert_eq!(success.value["beforeCounts"], json!([1, 2]));
    assert_eq!(success.value["hasStatsAndCoverage"], true);
    assert_eq!(success.value["afterDisposeLen"], 1);
    assert_eq!(success.value["afterDisposeCount"], 2);
    assert_eq!(success.value["clearedCount"], 1);
    assert_eq!(success.value["afterClearLen"], 0);

    let remaining = {
      let reg = state.read().await.context_routes_handle();
      let guard = reg.read().await;
      guard.get("default:default").map_or(0, Vec::len)
    };
    assert_eq!(remaining, 0, "clearMocks must dispose all mounted context routes");

    session.close().await.expect("close session");
  }

  async fn restricted_context_session(root: &std::path::Path) -> (RunContext, Session) {
    let restricted_perms = ferrijs::Permissions::none().allow_read([root]);
    let state = ferridriver::state::BrowserState::with_plan(
      ferridriver::state::ConnectMode::Launch,
      ferridriver::options::LaunchPlan::default(),
    )
    .into_shared();
    let browser_ctx =
      Arc::new(ferridriver::context::BrowserContext::new_async(Arc::clone(&state), "default".to_owned()).await);
    let ctx = RunContext {
      vars: Arc::new(InMemoryVars::new()),
      script_root: root.to_path_buf(),
      artifacts: None,
      page: None,
      browser_context: Some(browser_ctx),
      request: None,
      browser: None,
      extensions: Vec::new(),
      host: ExtensionHost::Script,
      caps: ScriptCaps::default().with_permissions(restricted_perms),
      session: Some("default:default".to_owned()),
    };
    let session = Session::create(ScriptEngineConfig::default(), &ctx)
      .await
      .expect("create restricted session");
    (ctx, session)
  }

  #[tokio::test]
  async fn route_mock_sandbox_blocks_inline_file_escape_and_directory_scripts() {
    let allowed = tempfile::tempdir().expect("allowed tempdir");
    let forbidden = tempfile::tempdir().expect("forbidden tempdir");

    let secret_file = forbidden.path().join("secret.txt");
    tokio::fs::write(&secret_file, "TOP_SECRET_HOST_DATA")
      .await
      .expect("write secret");
    let allowed_body = allowed.path().join("ok.txt");
    tokio::fs::write(&allowed_body, "ALLOWED_BODY")
      .await
      .expect("write allowed body");

    let mocks_dir = allowed.path().join("mocks");
    tokio::fs::create_dir_all(&mocks_dir).await.expect("create mocks dir");
    tokio::fs::write(
      mocks_dir.join("ok.yaml"),
      "mocks:\n  - id: yaml-ok\n    match: { method: GET, url: /api/yaml }\n    response: { status: 200, body: ok }\n",
    )
    .await
    .expect("write yaml");
    tokio::fs::write(
      mocks_dir.join("evil.mjs"),
      "import { http, HttpResponse } from 'ferrimock';\nhttp.get('/api/evil', () => HttpResponse.text('pwned'));\n",
    )
    .await
    .expect("write evil script");

    let (ctx, session) = restricted_context_session(allowed.path()).await;
    let args = [json!({
      "secretFile": secret_file.to_string_lossy(),
      "allowedBody": allowed_body.to_string_lossy(),
      "mocksDir": mocks_dir.to_string_lossy(),
    })];
    let run = session
      .execute(
        r"
          const [{ secretFile, allowedBody, mocksDir }] = args;
          const tryMount = async (opts) => {
            try {
              const h = await context.routeMock(opts);
              const count = h.mockCount();
              await h.dispose();
              return { ok: true, count };
            } catch (e) {
              return { ok: false, name: e.name };
            }
          };

          const yamlFileEscape = await tryMount({
            yaml: `mocks:\n  - id: leak\n    match: { method: GET, url: /leak }\n    response:\n      status: 200\n      file: ${JSON.stringify(secretFile)}\n`,
          });
          const jsonTemplateFileEscape = await tryMount({
            json: JSON.stringify({
              mocks: [{
                id: 'leak-tpl',
                match: { method: 'GET', url: '/leak-tpl' },
                response: { status: 200, template_file: secretFile },
              }],
            }),
          });
          const yamlAllowedFile = await tryMount({
            yaml: `mocks:\n  - id: ok\n    match: { method: GET, url: /ok }\n    response:\n      status: 200\n      file: ${JSON.stringify(allowedBody)}\n`,
          });
          const dirResult = await tryMount({ dir: mocksDir });

          return { yamlFileEscape, jsonTemplateFileEscape, yamlAllowedFile, dirResult };
        ",
        &args,
        RunOptions::default(),
        &ctx,
      )
      .await;
    let Outcome::Ok { success } = run.result.outcome else {
      panic!("expected Ok outcome, got: {:?}", run.result.outcome);
    };
    assert_eq!(
      success.value["yamlFileEscape"],
      json!({ "ok": false, "name": "PermissionDeniedError" })
    );
    assert_eq!(
      success.value["jsonTemplateFileEscape"],
      json!({ "ok": false, "name": "PermissionDeniedError" })
    );
    assert_eq!(success.value["yamlAllowedFile"], json!({ "ok": true, "count": 1 }));
    // Only the 1 YAML mock loaded; evil.mjs was skipped via DirLoadOptions { load_scripts: false }.
    assert_eq!(success.value["dirResult"], json!({ "ok": true, "count": 1 }));

    session.close().await.expect("close session");
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn route_mock_sandbox_blocks_directory_symlink_escape() {
    let allowed = tempfile::tempdir().expect("allowed tempdir");
    let forbidden = tempfile::tempdir().expect("forbidden tempdir");
    let symlink_dir = allowed.path().join("symlink_mocks");
    tokio::fs::create_dir_all(&symlink_dir)
      .await
      .expect("create symlink_mocks");
    let outside_yaml = forbidden.path().join("outside.yaml");
    tokio::fs::write(
      &outside_yaml,
      "mocks:\n  - id: out\n    match: { method: GET, url: /out }\n    response: { status: 200, body: out }\n",
    )
    .await
    .expect("write outside yaml");
    std::os::unix::fs::symlink(&outside_yaml, symlink_dir.join("escape.yaml")).expect("symlink");

    let (ctx, session) = restricted_context_session(allowed.path()).await;
    let sym_run = session
      .execute(
        r"
          try {
            await context.routeMock({ dir: args[0] });
            return { ok: true };
          } catch (e) {
            return { ok: false, name: e.name };
          }
        ",
        &[json!(symlink_dir.to_string_lossy())],
        RunOptions::default(),
        &ctx,
      )
      .await;
    let Outcome::Ok { success: sym_ok } = sym_run.result.outcome else {
      panic!("expected Ok outcome, got: {:?}", sym_run.result.outcome);
    };
    assert_eq!(sym_ok.value, json!({ "ok": false, "name": "PermissionDeniedError" }));

    session.close().await.expect("close session");
  }
}
