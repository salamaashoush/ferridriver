//! `QuickJS` bindings for in-process `ferrimock` routing (`page.routeMock` /
//! `context.routeMock`) and [`MockRouteHandleJs`].
//!
//! Handlers registered via `import { http, graphql, mcp, ai, HttpResponse, McpResponse, AiResponse } from 'ferrimock'`
//! are drained directly from the shared session `QuickJS` VM via
//! [`ferrimock::scripting::drain_registered_mocks`] — zero second `QuickJS` VM!

mod mounted;
mod options;
mod paths;

use std::path::PathBuf;
use std::sync::Arc;

use ferridriver::mock::{DirLoadOptions, HarLoadOptions, MockNotFound, MockRouter};
use rquickjs::class::Trace;
use rquickjs::function::Opt;
use rquickjs::{Ctx, JsLifetime, Value};

use crate::bindings::convert::{FerriResultCtxExt, json_to_js, throw_named};

use mounted::unregister_mounted_mock;
pub(crate) use mounted::{active_mocks_js, clear_mocks_js, register_mounted_mock};
use options::{
  parse_expected, parse_har_load_options, parse_not_found, parse_opt_readable_path, parse_opt_readable_paths,
};
use paths::{is_read_restricted, is_sandboxed, validate_route_mock_inputs};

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

#[cfg(test)]
mod tests;
