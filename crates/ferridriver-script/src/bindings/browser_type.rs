//! `BrowserTypeJs`: JS wrapper around [`ferridriver::BrowserType`].
//!
//! Exposes `chromium` / `firefox` / `webkit` as globals mirroring
//! Playwright's `import { chromium, firefox, webkit } from 'playwright'`.
//! Each is a browser type and a function that makes one with options,
//! carrying `name()`, `executablePath()`,
//! `launch()`, `connect()`, `connectOverCDP()`, and
//! `launchPersistentContext()`.
//!
//! Playwright reference:
//! `/tmp/playwright/packages/playwright-core/src/client/browserType.ts`.

use std::sync::Arc;

use ferridriver::BrowserType;
use ferridriver::options::{
  self as core_opts, BrowserKind, BrowserTypeOptions, ChromiumTransport, ConnectOptions, ConnectOverCdpOptions,
  IgnoreDefaultArgs, LaunchOptions, LaunchPersistentContextOptions,
};
use rquickjs::function::Opt;
use rquickjs::{Ctx, JsLifetime, Value, class::Class, class::Trace};

use super::browser::BrowserJs;
use super::context::BrowserContextJs;
use crate::bindings::convert::serde_from_js;
use crate::bindings::convert::throw_named;

#[derive(JsLifetime)]
pub(crate) struct BrowserResourcesUd(pub(crate) Arc<ferridriver::BrowserResources>);

fn resources(ctx: &Ctx<'_>) -> rquickjs::Result<Arc<ferridriver::BrowserResources>> {
  ctx
    .userdata::<BrowserResourcesUd>()
    .map(|resources| Arc::clone(&resources.0))
    .ok_or_else(|| throw_named(ctx, "Error", "BrowserType: browser resource owner is unavailable"))
}

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "BrowserType")]
pub struct BrowserTypeJs {
  #[qjs(skip_trace)]
  inner: BrowserType,
}

impl BrowserTypeJs {
  #[must_use]
  pub fn new(inner: BrowserType) -> Self {
    Self { inner }
  }
}

#[rquickjs::methods]
impl BrowserTypeJs {
  /// Playwright `BrowserType.name()`.
  #[qjs(rename = "name")]
  #[must_use]
  pub fn name(&self) -> String {
    self.inner.name().to_string()
  }

  /// Playwright `BrowserType.executablePath()`.
  #[qjs(rename = "executablePath")]
  #[must_use]
  pub fn executable_path(&self) -> crate::bindings::convert::Null<String> {
    crate::bindings::convert::Null(self.inner.executable_path().map(|p| p.to_string_lossy().into_owned()))
  }

  /// Playwright `browserType.launch(options?)`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` for a malformed `options` bag, a
  /// `PermissionDeniedError` when a path it names is outside the realm's grants, or
  /// the core error when the browser cannot be launched.
  #[qjs(rename = "launch")]
  pub async fn launch<'js>(&self, ctx: Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<Value<'js>> {
    let core = match options.0 {
      None => LaunchOptions::default(),
      Some(v) if v.is_undefined() || v.is_null() => LaunchOptions::default(),
      Some(v) => parse_launch_options(&ctx, v)?,
    };
    let inner = resources(&ctx)?
      .launch(self.inner, core)
      .await
      .map_err(|e| crate::bindings::convert::ferri_throw(&ctx, &e))?;
    let wrapper = BrowserJs::new(Arc::new(inner));
    let instance = Class::instance(ctx.clone(), wrapper)?;
    rquickjs::IntoJs::into_js(instance, &ctx)
  }

  /// Playwright `browserType.launchServer(options?)`: Chromium serving its
  /// `DevTools` Protocol, or Firefox its `WebDriver` `BiDi` session, on
  /// `host:port` (loopback and a free port unless given), admitting clients
  /// on `wsPath` and, when set, `token`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` for a malformed `options` bag, a
  /// `PermissionDeniedError` when a path it names is outside the realm's grants, or
  /// the core error when the browser cannot be launched or served.
  #[qjs(rename = "launchServer")]
  pub async fn launch_server<'js>(&self, ctx: Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<Value<'js>> {
    let (launch, serve) = match options.0 {
      Some(v) if !v.is_undefined() && !v.is_null() => {
        let listen: JsServeOptions = serde_from_js(&ctx, v.clone())?;
        (parse_launch_options(&ctx, v)?, listen.into_core())
      },
      _ => (
        LaunchOptions::default(),
        ferridriver::browser_server::ServeOptions::default(),
      ),
    };
    let launcher =
      BrowserType::server_launcher(self.inner.kind()).map_err(|e| crate::bindings::convert::ferri_throw(&ctx, &e))?;
    let browser = resources(&ctx)?
      .launch(launcher, launch)
      .await
      .map_err(|e| crate::bindings::convert::ferri_throw(&ctx, &e))?;
    let server = ferridriver::browser_server::BrowserServer::serve(browser, serve)
      .await
      .map_err(|e| crate::bindings::convert::ferri_throw(&ctx, &e))?;
    let wrapper = BrowserServerJs {
      ws_endpoint: server.ws_endpoint().to_string(),
      inner: Arc::new(tokio::sync::Mutex::new(Some(server))),
    };
    let instance = Class::instance(ctx.clone(), wrapper)?;
    rquickjs::IntoJs::into_js(instance, &ctx)
  }

  /// Playwright `browserType.connect(wsEndpoint, options?)`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` for a malformed `options` bag, or with the core
  /// error when the endpoint cannot be reached.
  #[qjs(rename = "connect")]
  pub async fn connect<'js>(
    &self,
    ctx: Ctx<'js>,
    ws_endpoint: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let core = match options.0 {
      None => ConnectOptions::default(),
      Some(v) if v.is_undefined() || v.is_null() => ConnectOptions::default(),
      Some(v) => parse_connect_options(&ctx, v)?,
    };
    let inner = resources(&ctx)?
      .connect(self.inner, &ws_endpoint, core)
      .await
      .map_err(|e| crate::bindings::convert::ferri_throw(&ctx, &e))?;
    let wrapper = BrowserJs::new(Arc::new(inner));
    let instance = Class::instance(ctx.clone(), wrapper)?;
    rquickjs::IntoJs::into_js(instance, &ctx)
  }

  /// Playwright `browserType.connectOverCDP(endpointURL, options?)`. Chromium-only.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` for a malformed `options` bag, or with the core
  /// error when the endpoint cannot be reached.
  #[qjs(rename = "connectOverCDP")]
  pub async fn connect_over_cdp<'js>(
    &self,
    ctx: Ctx<'js>,
    endpoint_url: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let core = match options.0 {
      None => ConnectOverCdpOptions::default(),
      Some(v) if v.is_undefined() || v.is_null() => ConnectOverCdpOptions::default(),
      Some(v) => parse_connect_over_cdp_options(&ctx, v)?,
    };
    let inner = resources(&ctx)?
      .connect_over_cdp(self.inner, &endpoint_url, core)
      .await
      .map_err(|e| crate::bindings::convert::ferri_throw(&ctx, &e))?;
    let wrapper = BrowserJs::new(Arc::new(inner));
    let instance = Class::instance(ctx.clone(), wrapper)?;
    rquickjs::IntoJs::into_js(instance, &ctx)
  }

  /// Playwright `browserType.launchPersistentContext(userDataDir, options?)`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` for a malformed `options` bag, a
  /// `PermissionDeniedError` when `userDataDir` or another path is outside the
  /// realm's grants, or the core error when the browser cannot be launched.
  #[qjs(rename = "launchPersistentContext")]
  pub async fn launch_persistent_context<'js>(
    &self,
    ctx: Ctx<'js>,
    user_data_dir: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let (launch, context) = match options.0 {
      None => (LaunchOptions::default(), core_opts::BrowserContextOptions::default()),
      Some(v) if v.is_undefined() || v.is_null() => {
        (LaunchOptions::default(), core_opts::BrowserContextOptions::default())
      },
      Some(v) => {
        let launch = parse_launch_options(&ctx, v.clone())?;
        let context = parse_context_options(&ctx, v)?;
        (launch, context)
      },
    };
    let profile = std::path::Path::new(&user_data_dir);
    crate::bindings::convert::readable(&ctx, profile)?;
    crate::bindings::convert::writable(&ctx, profile)?;
    let core = LaunchPersistentContextOptions { launch, context };
    let ctx_ref =
      Box::pin(resources(&ctx)?.launch_persistent_context(self.inner, std::path::Path::new(&user_data_dir), core))
        .await
        .map_err(|e| crate::bindings::convert::ferri_throw(&ctx, &e))?;
    let wrapper = BrowserContextJs::new(Arc::new(ctx_ref));
    let instance = Class::instance(ctx.clone(), wrapper)?;
    rquickjs::IntoJs::into_js(instance, &ctx)
  }
}

/// The listener half of `launchServer`'s options.
#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JsServeOptions {
  host: Option<String>,
  port: Option<u16>,
  ws_path: Option<String>,
  token: Option<String>,
}

impl JsServeOptions {
  fn into_core(self) -> ferridriver::browser_server::ServeOptions {
    ferridriver::browser_server::ServeOptions {
      host: self.host,
      port: self.port,
      ws_path: self.ws_path,
      token: self.token,
    }
  }
}

/// Playwright `BrowserServer`.
#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "BrowserServer")]
pub struct BrowserServerJs {
  #[qjs(skip_trace)]
  ws_endpoint: String,
  #[qjs(skip_trace)]
  inner: Arc<tokio::sync::Mutex<Option<ferridriver::browser_server::BrowserServer>>>,
}

#[rquickjs::methods]
impl BrowserServerJs {
  /// Playwright `browserServer.wsEndpoint()`.
  #[qjs(rename = "wsEndpoint")]
  #[must_use]
  pub fn ws_endpoint(&self) -> String {
    self.ws_endpoint.clone()
  }

  /// Playwright `browserServer.close()`: stop serving and close the browser.
  ///
  /// # Errors
  ///
  /// Rejects with the core error when the browser does not close cleanly.
  #[qjs(rename = "close")]
  pub async fn close(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
    let server = self.inner.lock().await.take();
    match server {
      Some(server) => server
        .close()
        .await
        .map_err(|e| crate::bindings::convert::ferri_throw(&ctx, &e)),
      None => Ok(()),
    }
  }
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JsLaunchOptions {
  chromium_sandbox: Option<bool>,
  firefox_user_prefs: Option<rustc_hash::FxHashMap<String, serde_json::Value>>,
  headless: Option<bool>,
  executable_path: Option<String>,
  args: Option<Vec<String>>,
  extensions: Option<Vec<String>>,
  channel: Option<String>,
  env: Option<rustc_hash::FxHashMap<String, String>>,
  slow_mo: Option<u64>,
  timeout: Option<u64>,
  downloads_path: Option<String>,
  traces_dir: Option<String>,
  /// `true` drops every bundled switch; a list drops the named ones.
  /// Chromium-only: it is the only launch path with a switch list.
  ignore_default_args: Option<JsIgnoreDefaultArgs>,
  proxy: Option<JsProxyConfig>,
}

/// Playwright's `boolean | string[]`.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum JsIgnoreDefaultArgs {
  All(bool),
  Named(Vec<String>),
}

impl From<JsIgnoreDefaultArgs> for IgnoreDefaultArgs {
  fn from(which: JsIgnoreDefaultArgs) -> Self {
    match which {
      JsIgnoreDefaultArgs::All(true) => Self::All,
      // `false` is "keep them", which is the absence of the option.
      JsIgnoreDefaultArgs::All(false) => Self::Some(Vec::new()),
      JsIgnoreDefaultArgs::Named(names) => Self::Some(names),
    }
  }
}

/// `{ server, bypass?, username?, password? }` -- Playwright's proxy shape.
#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JsProxyConfig {
  server: String,
  bypass: Option<String>,
  username: Option<String>,
  password: Option<String>,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JsConnectOptions {
  headers: Option<rustc_hash::FxHashMap<String, String>>,
  slow_mo: Option<u64>,
  timeout: Option<u64>,
  expose_network: Option<String>,
  capabilities: Option<serde_json::Value>,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JsConnectOverCdpOptions {
  headers: Option<rustc_hash::FxHashMap<String, String>>,
  slow_mo: Option<u64>,
  timeout: Option<u64>,
  artifacts_dir: Option<String>,
  no_defaults: Option<bool>,
  is_local: Option<bool>,
}

fn parse_launch_options<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<LaunchOptions> {
  let parsed: JsLaunchOptions = serde_from_js(ctx, value)?;
  for read in parsed.executable_path.iter().chain(parsed.extensions.iter().flatten()) {
    crate::bindings::convert::readable(ctx, std::path::Path::new(read))?;
  }
  for written in parsed.downloads_path.iter().chain(&parsed.traces_dir) {
    crate::bindings::convert::writable(ctx, std::path::Path::new(written))?;
  }
  Ok(LaunchOptions {
    headless: parsed.headless,
    executable_path: parsed.executable_path,
    args: parsed.args.unwrap_or_default(),
    extensions: parsed
      .extensions
      .unwrap_or_default()
      .into_iter()
      .map(std::path::PathBuf::from)
      .collect(),
    channel: parsed.channel,
    env: parsed.env,
    slow_mo: parsed.slow_mo,
    timeout: parsed.timeout,
    downloads_path: parsed.downloads_path.map(std::path::PathBuf::from),
    ignore_default_args: parsed.ignore_default_args.map(Into::into),
    handle_sighup: None,
    handle_sigint: None,
    handle_sigterm: None,
    chromium_sandbox: parsed.chromium_sandbox,
    firefox_user_prefs: parsed.firefox_user_prefs,
    proxy: parsed.proxy.map(|p| ferridriver::options::ProxyConfig {
      server: p.server,
      bypass: p.bypass,
      username: p.username,
      password: p.password,
    }),
    traces_dir: parsed.traces_dir.map(std::path::PathBuf::from),
  })
}

fn parse_connect_options<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<ConnectOptions> {
  let parsed: JsConnectOptions = serde_from_js(ctx, value)?;
  Ok(ConnectOptions {
    headers: parsed.headers,
    slow_mo: parsed.slow_mo,
    timeout: parsed.timeout,
    expose_network: parsed.expose_network,
    capabilities: parsed.capabilities,
  })
}

fn parse_connect_over_cdp_options<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<ConnectOverCdpOptions> {
  let parsed: JsConnectOverCdpOptions = serde_from_js(ctx, value)?;
  if let Some(ref dir) = parsed.artifacts_dir {
    crate::bindings::convert::writable(ctx, std::path::Path::new(dir))?;
  }
  Ok(ConnectOverCdpOptions {
    headers: parsed.headers,
    slow_mo: parsed.slow_mo,
    timeout: parsed.timeout,
    artifacts_dir: parsed.artifacts_dir.map(std::path::PathBuf::from),
    no_defaults: parsed.no_defaults.unwrap_or(false),
    is_local: parsed.is_local,
  })
}

fn parse_context_options<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<core_opts::BrowserContextOptions> {
  // Re-use the same JS-side schema as `browser.newContext(...)`. The
  // launch-options keys overlap (e.g. `headless`) but serde ignores
  // unknown fields per the `BrowserJs` parser.
  let parsed: super::browser::JsBrowserContextOptions = serde_from_js(ctx, value)?;
  let options = parsed.into_core();
  crate::bindings::convert::check_context_paths(ctx, &options)?;
  Ok(options)
}

fn chromium_factory<'js>(ctx: Ctx<'js>, opts: Opt<Value<'js>>) -> rquickjs::Result<Class<'js, BrowserTypeJs>> {
  let transport = match opts.0 {
    None => None,
    Some(v) if v.is_undefined() || v.is_null() => None,
    Some(v) => {
      #[derive(serde::Deserialize, Default)]
      struct ChromiumOpts {
        transport: Option<String>,
      }
      let parsed: ChromiumOpts = serde_from_js(&ctx, v)?;
      parsed.transport.and_then(|t| match t.as_str() {
        "ws" => Some(ChromiumTransport::Ws),
        "pipe" => Some(ChromiumTransport::Pipe),
        _ => None,
      })
    },
  };
  let bt = BrowserType::chromium_with(&BrowserTypeOptions { transport });
  Class::instance(ctx, BrowserTypeJs::new(bt))
}

fn firefox_factory(ctx: Ctx<'_>) -> rquickjs::Result<Class<'_, BrowserTypeJs>> {
  Class::instance(ctx, BrowserTypeJs::new(BrowserType::of(BrowserKind::Firefox)))
}

fn safari_factory(ctx: Ctx<'_>) -> rquickjs::Result<Class<'_, BrowserTypeJs>> {
  Class::instance(ctx, BrowserTypeJs::new(BrowserType::of(BrowserKind::Safari)))
}

fn ladybird_factory(ctx: Ctx<'_>) -> rquickjs::Result<Class<'_, BrowserTypeJs>> {
  Class::instance(ctx, BrowserTypeJs::new(BrowserType::of(BrowserKind::Ladybird)))
}

fn lightpanda_factory(ctx: Ctx<'_>) -> rquickjs::Result<Class<'_, BrowserTypeJs>> {
  Class::instance(ctx, BrowserTypeJs::new(BrowserType::of(BrowserKind::Lightpanda)))
}

fn webkit_factory(ctx: Ctx<'_>) -> rquickjs::Result<Class<'_, BrowserTypeJs>> {
  Class::instance(ctx, BrowserTypeJs::new(BrowserType::of(BrowserKind::WebKit)))
}

/// Give each factory the methods of the browser type it makes, so
/// `chromium.launch()` works as it is written for Playwright and
/// `chromium({ transport }).launch()` still does.
const CALLABLE_BROWSER_TYPES: &str = "(prototype, factories) => {
  const shared = Object.create(Function.prototype);
  for (const name of Object.getOwnPropertyNames(prototype)) {
    if (name === 'constructor') continue;
    const value = function (...args) { return this()[name](...args); };
    Object.defineProperty(shared, name, { value, configurable: true, writable: true });
  }
  for (const factory of factories) {
    delete factory.name;
    Object.setPrototypeOf(factory, shared);
  }
}";

/// Install the top-level `chromium`, `firefox`, and `webkit` globals.
/// Mirrors Playwright's `import { chromium, firefox, webkit }` exactly:
/// `chromium()` is ALWAYS Chromium, `firefox()` ALWAYS Firefox,
/// `webkit()` ALWAYS `WebKit`. The wire backend is a per-product detail
/// (Chromium pipe vs `chromium({transport:'ws'})`; Firefox speaks
/// `BiDi`) — never a product swap.
///
/// # Errors
///
/// When a global cannot be defined on the context.
pub fn install_browser_type(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
  Class::<BrowserTypeJs>::define(&ctx.globals())?;
  Class::<BrowserServerJs>::define(&ctx.globals())?;

  let factories = [
    ("chromium", rquickjs::Function::new(ctx.clone(), chromium_factory)?),
    ("firefox", rquickjs::Function::new(ctx.clone(), firefox_factory)?),
    ("webkit", rquickjs::Function::new(ctx.clone(), webkit_factory)?),
    ("safari", rquickjs::Function::new(ctx.clone(), safari_factory)?),
    ("ladybird", rquickjs::Function::new(ctx.clone(), ladybird_factory)?),
    ("lightpanda", rquickjs::Function::new(ctx.clone(), lightpanda_factory)?),
  ];
  let callable: rquickjs::Function<'_> = ctx.eval(CALLABLE_BROWSER_TYPES)?;
  callable.call::<_, ()>((
    Class::<BrowserTypeJs>::prototype(ctx)?,
    factories.iter().map(|(_, factory)| factory.clone()).collect::<Vec<_>>(),
  ))?;
  for (name, factory) in factories {
    ctx.globals().set(name, factory)?;
    crate::bindings::runtime::mirror_global(ctx, name)?;
  }

  Ok(())
}
