//! `QuickJS` bindings for ferridriver core types.
//!
//! Wrappers live here (one module per core type) and use `rquickjs`'s own
//! `#[class]` / `#[methods]` proc macros to generate the JS FFI. Each wrapper
//! is a thin delegation to the core type.
//!
//! # Drift-detection
//!
//! Because wrappers are hand-authored, new core methods are invisible until
//! a wrapper is added. The `audit` tests (see `tests/audit.rs`) enumerate
//! every `pub` method on the wrapped core types at build time and assert
//! each has a corresponding wrapper (or is explicitly marked `#[skip]`).
//!
//! # Error mapping
//!
//! `ferridriver::FerriError` is converted to `rquickjs::Error` at every
//! binding boundary via [`convert::ferri_throw`]. The resulting JS exception
//! carries the error message and, where applicable, a `name` matching
//! Playwright's convention (`TimeoutError`, `TargetClosedError`).

pub mod abort;
pub mod android;
pub mod artifacts;
pub mod bdd;
pub mod browser;
pub mod browser_type;
pub mod call_site;
pub mod cdp_session;
pub mod clock;
pub mod console_message;
pub mod context;
pub mod convert;
pub mod coverage;
pub mod credentials;
pub mod debugger;
pub mod define_config;
pub mod dialog;
pub mod disposable;
pub mod download;
pub mod element_handle;
pub mod expect;
pub mod extensions;
pub mod file_chooser;
pub mod frame;
pub mod frame_locator;
pub mod heap;
pub mod http_client;
pub(crate) mod identity;
pub mod js_handle;
pub mod keyboard;
pub(crate) mod listeners;
pub mod locator;
mod macros;
pub mod mock;
pub mod mouse;
pub mod native_modules;
pub mod net_policy;
pub mod network;
pub mod page;
pub mod registry;
pub mod runtime;
pub mod secrets;
pub mod sidecars;
pub mod test;
pub mod test_debug;
pub mod tracing;
pub(crate) mod uncaught;
pub mod video;
pub mod web_error;
pub mod web_mcp;
pub mod web_socket_route;
pub mod web_storage;
pub mod worker;

pub use android::{AndroidDeviceJs, AndroidJs, install_android};
pub use artifacts::ArtifactsJs;
pub use bdd::{
  CollectedHook, CollectedRegistry, CollectedStep, HookArg, JsArg, ScenarioSpec, StepOutcome, begin_scenario,
  collect_registry, drain_attachments, end_scenario, install_bdd, invoke_hook, invoke_step, set_hook_world,
};
pub use browser::BrowserJs;
pub use browser_type::{BrowserTypeJs, install_browser_type};
pub use call_site::CallSite;
pub use console_message::ConsoleMessageJs;
pub use context::BrowserContextJs;
pub use debugger::DebuggerJs;
pub use dialog::DialogJs;
pub use disposable::DisposableJs;
pub use download::DownloadJs;
pub use element_handle::ElementHandleJs;
pub use extensions::{
  CONTRIBUTION_POINTS, ExtensionBinding, ExtensionCommandsJs, FORWARDED_CONTEXT_KEYS, TOOL_CONTEXT_KEYS,
  install_extensions, invoke_tool_by_name, rebuild_tool_bindings,
};
pub use file_chooser::FileChooserJs;
pub use frame::FrameJs;
pub use frame_locator::FrameLocatorJs;
pub use heap::HeapSnapshotJs;
pub use http_client::{HttpClientJs, HttpResponseJs};
pub use js_handle::JSHandleJs;
pub use keyboard::KeyboardJs;
pub use locator::LocatorJs;
pub use mock::MockRouteHandleJs;
pub use mouse::MouseJs;
pub use network::{RequestJs, ResponseJs, RouteJs, WebSocketJs};
pub use page::PageJs;
pub use registry::{CollectedAllow, CollectedTool, ScriptAttachment, tools_len, tools_snapshot};
pub use secrets::SecretsJs;
pub use sidecars::{SidecarJs, SidecarPool, SidecarsJs, install_sidecars, sidecar_pool};
pub use test::{
  CONTEXT_OPTIONS, CollectedAnnotation, CollectedFileConfigure, CollectedFileUse, CollectedFixture, CollectedSuite,
  CollectedTest, CollectedTestHook, CollectedTests, OptionFixtures, TEST_SKIP_SENTINEL, begin_script, begin_test,
  close_test, collect_tests, install_test, open_test, run_script_body, run_standalone_hook, run_test_body,
  run_test_hook, set_up_test_body, teardown_worker_fixtures,
};
pub use test_debug::{PendingAction, TestDebugControl};
pub use video::VideoJs;
pub use web_error::WebErrorJs;
pub use worker::WorkerJs;

use rquickjs::{Ctx, class::Class};
use std::sync::Arc;

/// Register every class prototype scripts can encounter so rquickjs knows how
/// to build instances when a method returns one (e.g. `HttpResponse` from
/// `request.get()` or `Locator` from `page.locator()`).
///
/// Prototype registration is idempotent and session-stable: callers
/// invoke this ONCE at `Session::create`, not per `execute`. The
/// per-call `install_*` helpers below only build the live instance.
///
/// # Errors
///
/// When the engine fails to define a class (an engine exception such as
/// out-of-memory) or to install the abort wrappers.
pub fn define_classes(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
  let g = ctx.globals();
  Class::<PageJs>::define(&g)?;
  Class::<FrameJs>::define(&g)?;
  Class::<LocatorJs>::define(&g)?;
  Class::<BrowserContextJs>::define(&g)?;
  Class::<BrowserJs>::define(&g)?;
  Class::<HttpClientJs>::define(&g)?;
  Class::<HttpResponseJs>::define(&g)?;
  Class::<KeyboardJs>::define(&g)?;
  Class::<MouseJs>::define(&g)?;
  Class::<ArtifactsJs>::define(&g)?;
  Class::<SecretsJs>::define(&g)?;
  Class::<JSHandleJs>::define(&g)?;
  Class::<ElementHandleJs>::define(&g)?;
  // Playwright page-network `Request`/`Response` are NOT globalised
  // (Playwright itself never puts them on globalThis — they are only
  // ever return values; `Class::instance` registers their prototype
  // lazily, so `page.on('response', r => r.status())` still works). The
  // bare `Request`/`Response` globals belong to the WHATWG fetch
  // classes below.
  Class::<RouteJs>::define(&g)?;
  Class::<WebSocketJs>::define(&g)?;
  Class::<DialogJs>::define(&g)?;
  Class::<WorkerJs>::define(&g)?;
  Class::<FileChooserJs>::define(&g)?;
  Class::<DownloadJs>::define(&g)?;
  Class::<DisposableJs>::define(&g)?;
  Class::<MockRouteHandleJs>::define(&g)?;
  Class::<ConsoleMessageJs>::define(&g)?;
  Class::<WebErrorJs>::define(&g)?;
  Class::<VideoJs>::define(&g)?;
  Class::<BrowserTypeJs>::define(&g)?;
  Class::<browser_type::BrowserServerJs>::define(&g)?;
  Class::<FrameLocatorJs>::define(&g)?;
  Class::<HeapSnapshotJs>::define(&g)?;
  Class::<cdp_session::CdpSessionJs>::define(&g)?;
  Class::<DebuggerJs>::define(&g)?;
  Class::<crate::bindings::page::TouchscreenJs>::define(&g)?;
  // `Headers` / `Request` / `Response`, `DOMException`, `Event` /
  // `EventTarget`, `AbortController` / `AbortSignal`, the Streams
  // surface, `Buffer`, `Blob` and `File` are the runtime's, installed
  // when the realm is built.
  abort::install(ctx)
}

/// Install the `page` global when a page is available on the run context.
///
/// `vm` is the session's VM-loop handle — `PageJs` captures a clone so
/// `page.route(matcher, fn)` can dispatch the JS callback back into the
/// VM from a backend route handler (which runs on a separate tokio
/// task, outside the VM event loop).
///
/// Scripts that do not need browser interaction can run with
/// `RunContext.page = None` and simply have no `page` binding.
///
/// # Errors
///
/// When creating the `Page` instance or setting the global fails.
pub fn install_page(ctx: &Ctx<'_>, page: ferridriver::Page, vm: ferrijs::VmHandle) -> rquickjs::Result<()> {
  install_page_on(ctx, &ctx.globals(), page, vm)?;
  crate::bindings::runtime::mirror_global(ctx, "page")
}

/// Install the `page` binding onto an arbitrary target object.
///
/// This is the single implementation; scripting passes `ctx.globals()`
/// (so bare `page.goto(...)` keeps working) and the BDD layer passes a
/// per-scenario World object (so cucumber `this.page` resolves to that
/// scenario's fixtures). One binding, two install targets — no
/// duplicate `PageJs` wiring.
///
/// # Errors
///
/// When creating the `Page` instance or setting it on `target` fails.
pub fn install_page_on<'js>(
  ctx: &Ctx<'js>,
  target: &rquickjs::Object<'js>,
  page: ferridriver::Page,
  vm: ferrijs::VmHandle,
) -> rquickjs::Result<()> {
  let js_page = Class::instance(ctx.clone(), PageJs::new_with_vm(page.clone(), vm))?;
  identity::adopt_page(ctx, &js_page, page);
  target.set("page", js_page)?;
  // Native page-callbacks registry (context userdata): route handlers,
  // exposeFunction callbacks, screencast — all cross-task dispatched.
  // Idempotent; independent of the binding target.
  page::ensure_page_callbacks(ctx);
  Ok(())
}

/// Install the `context` global (cookies, storage, permissions, route, etc.).
///
/// # Errors
///
/// When creating the `BrowserContext` instance or setting the global fails.
pub fn install_browser_context(ctx: &Ctx<'_>, bcx: Arc<ferridriver::context::BrowserContext>) -> rquickjs::Result<()> {
  install_browser_context_on(ctx, &ctx.globals(), bcx)?;
  crate::bindings::runtime::mirror_global(ctx, "context")
}

/// `context` binding onto an arbitrary target (see [`install_page_on`]).
///
/// # Errors
///
/// When creating the `BrowserContext` instance or setting it on `target` fails.
pub fn install_browser_context_on<'js>(
  ctx: &Ctx<'js>,
  target: &rquickjs::Object<'js>,
  bcx: Arc<ferridriver::context::BrowserContext>,
) -> rquickjs::Result<()> {
  let js_bcx = crate::bindings::identity::context_object(ctx, Arc::unwrap_or_clone(bcx))?;
  target.set("context", js_bcx)?;
  Ok(())
}

/// Install the `browser` global — exposes `browser.newContext(options?)`
/// so scripts can construct fresh contexts with the full Playwright
/// [`ferridriver::options::BrowserContextOptions`] bag.
///
/// # Errors
///
/// When creating the `Browser` instance or setting the global fails.
pub fn install_browser(ctx: &Ctx<'_>, browser: Arc<ferridriver::Browser>) -> rquickjs::Result<()> {
  install_browser_on(ctx, &ctx.globals(), browser)?;
  crate::bindings::runtime::mirror_global(ctx, "browser")
}

/// `browser` binding onto an arbitrary target (see [`install_page_on`]).
///
/// # Errors
///
/// When creating the `Browser` instance or setting it on `target` fails.
pub fn install_browser_on<'js>(
  ctx: &Ctx<'js>,
  target: &rquickjs::Object<'js>,
  browser: Arc<ferridriver::Browser>,
) -> rquickjs::Result<()> {
  let js_browser = crate::bindings::identity::replace_browser(ctx, Arc::unwrap_or_clone(browser))?;
  target.set("browser", js_browser)?;
  Ok(())
}

/// Install the `request` global (runner-side HTTP via `HttpClient`).
///
/// # Errors
///
/// When creating the `APIRequestContext` instance or setting the global fails.
pub fn install_request(ctx: &Ctx<'_>, req: Arc<ferridriver::http_client::HttpClient>) -> rquickjs::Result<()> {
  install_request_on(ctx, &ctx.globals(), req)?;
  crate::bindings::runtime::mirror_global(ctx, "request")
}

/// `request` binding onto an arbitrary target (see [`install_page_on`]).
///
/// # Errors
///
/// When creating the `APIRequestContext` instance or setting it on `target` fails.
pub fn install_request_on<'js>(
  ctx: &Ctx<'js>,
  target: &rquickjs::Object<'js>,
  req: Arc<ferridriver::http_client::HttpClient>,
) -> rquickjs::Result<()> {
  let js_req = Class::instance(ctx.clone(), HttpClientJs::new(req))?;
  target.set("request", js_req)?;
  Ok(())
}

/// Install the `artifacts` global — a dedicated sandboxed directory for
/// script outputs (screenshots, PDFs, traces, downloaded bodies).
///
/// # Errors
///
/// When creating the `Artifacts` instance or setting the global fails.
pub fn install_artifacts(ctx: &Ctx<'_>, sandbox: Arc<crate::output_dir::OutputDir>) -> rquickjs::Result<()> {
  let js_art = Class::instance(ctx.clone(), ArtifactsJs::new(sandbox))?;
  ctx.globals().set("artifacts", js_art)?;
  crate::bindings::runtime::mirror_global(ctx, "artifacts")?;
  Ok(())
}

/// Install the `secrets` global — blind origin-scoped secret injection
/// (`secrets.fill(selector, name)` and `secrets.list()`).
///
/// # Errors
///
/// When creating the `Secrets` instance or setting the global fails.
pub fn install_secrets(
  ctx: &Ctx<'_>,
  store: Arc<ferridriver::secret_fill::ScopedSecretStore>,
  page: Option<ferridriver::Page>,
) -> rquickjs::Result<()> {
  let js_secrets = Class::instance(ctx.clone(), SecretsJs::new(store, page))?;
  ctx.globals().set("secrets", js_secrets)?;
  crate::bindings::runtime::mirror_global(ctx, "secrets")?;
  Ok(())
}
