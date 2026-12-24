//! `BrowserType` -- NAPI binding for `ferridriver::BrowserType`.
//!
//! Mirrors Playwright's `BrowserType` interface
//! (`packages/playwright-core/types/types.d.ts`)
//! and the three top-level `chromium` / `firefox` / `webkit`
//! singletons exposed by `import { chromium } from 'playwright'`.

use crate::error::IntoNapi;
use crate::identity::BrowserObject;
use crate::types::{BrowserTypeOptions, ConnectOptions, ConnectOverCdpOptions, LaunchOptions};
use ferridriver::options as core_opts;
use napi::Result;
use napi_derive::napi;

/// Playwright `BrowserType`. Construct via top-level [`chromium`],
/// [`firefox`], or [`webkit`].
#[napi]
pub struct BrowserType {
  inner: ferridriver::BrowserType,
}

impl BrowserType {
  pub(crate) fn wrap(inner: ferridriver::BrowserType) -> Self {
    Self { inner }
  }
}

#[napi]
impl BrowserType {
  /// Playwright `BrowserType.name()` — `"chromium"` / `"firefox"` / `"webkit"`.
  #[napi]
  pub fn name(&self) -> String {
    self.inner.name().to_string()
  }

  /// Playwright `BrowserType.executablePath()` — path to the bundled
  /// browser binary, or `null` if no bundled binary is available on
  /// this platform.
  #[napi]
  pub fn executable_path(&self) -> Option<String> {
    self.inner.executable_path().map(|p| p.to_string_lossy().into_owned())
  }

  /// Playwright `browserType.launch(options?) -> Promise<Browser>`.
  #[napi(ts_return_type = "Promise<Browser>")]
  pub async fn launch(&self, options: Option<LaunchOptions>) -> Result<BrowserObject> {
    let core = lower_launch_options(options.unwrap_or_default());
    let inner = self.inner.launch().options(core).await.into_napi()?;
    Ok(BrowserObject(inner))
  }

  /// Playwright `browserType.connect(wsEndpoint, options?) -> Promise<Browser>`.
  #[napi(ts_return_type = "Promise<Browser>")]
  pub async fn connect(&self, ws_endpoint: String, options: Option<ConnectOptions>) -> Result<BrowserObject> {
    let core = lower_connect_options(options.unwrap_or_default());
    let inner = self.inner.connect(ws_endpoint).options(core).await.into_napi()?;
    Ok(BrowserObject(inner))
  }

  /// Playwright `browserType.connectOverCDP(endpointURL, options?) -> Promise<Browser>`.
  /// Chromium-only.
  #[napi(js_name = "connectOverCDP", ts_return_type = "Promise<Browser>")]
  pub async fn connect_over_cdp(
    &self,
    endpoint_url: String,
    options: Option<ConnectOverCdpOptions>,
  ) -> Result<BrowserObject> {
    let core = lower_connect_over_cdp_options(options.unwrap_or_default());
    let inner = self
      .inner
      .connect_over_cdp(endpoint_url)
      .options(core)
      .await
      .into_napi()?;
    Ok(BrowserObject(inner))
  }

  /// Playwright
  /// `browserType.launchPersistentContext(userDataDir, options?) -> Promise<BrowserContext>`.
  /// Returns the persistent default context. Closing it (or the
  /// underlying browser) terminates the launch.
  ///
  /// `options` accepts the union of [`LaunchOptions`] and the
  /// [`crate::context::NapiBrowserContextOptions`] context-options
  /// bag. The `ts_args_type` below forces the generated `.d.ts` to
  /// carry Playwright's exact merged shape.
  #[napi(
    ts_args_type = "userDataDir: string, options?: {
    headless?: boolean;
    executablePath?: string;
    args?: string[];
    channel?: string;
    slowMo?: number;
    timeout?: number;
    downloadsPath?: string;
    tracesDir?: string;
    ignoreDefaultArgs?: boolean | string[];
    proxy?: { server: string; bypass?: string; username?: string; password?: string };
    acceptDownloads?: boolean;
    baseURL?: string;
    bypassCSP?: boolean;
    colorScheme?: 'light' | 'dark' | 'no-preference' | null;
    contrast?: 'no-preference' | 'more' | null;
    deviceScaleFactor?: number;
    extraHTTPHeaders?: Record<string, string>;
    forcedColors?: 'active' | 'none' | null;
    geolocation?: { latitude: number; longitude: number; accuracy?: number };
    hasTouch?: boolean;
    httpCredentials?: { username: string; password: string; origin?: string; send?: 'always' | 'unauthorized' } | Array<{ username: string; password: string; origin?: string; send?: 'always' | 'unauthorized' }>;
    ignoreHTTPSErrors?: boolean;
    isMobile?: boolean;
    javaScriptEnabled?: boolean;
    locale?: string;
    offline?: boolean;
    networkConditions?: 'slow-3g' | 'slow-4g' | 'fast-4g' | { latency?: number; downloadThroughput?: number; uploadThroughput?: number };
    cpuThrottling?: number;
    permissions?: string[];
    proxy?: { server: string; bypass?: string; username?: string; password?: string };
    recordVideo?: { dir: string; size?: { width: number; height: number } };
    reducedMotion?: 'reduce' | 'no-preference' | null;
    screen?: { width: number; height: number };
    serviceWorkers?: 'allow' | 'block';
    strictSelectors?: boolean;
    locateOnlyVisible?: boolean;
    timezoneId?: string;
    userAgent?: string;
    viewport?: { width: number; height: number } | 'maximized';
    disableViewport?: boolean;
  }",
    ts_return_type = "Promise<BrowserContext>"
  )]
  pub async fn launch_persistent_context(
    &self,
    user_data_dir: String,
    options: Option<PersistentContextOptions>,
  ) -> Result<crate::identity::ContextObject> {
    let opts = options.unwrap_or_default();
    let launch = lower_launch_options(opts.launch);
    let context = opts
      .context
      .map(crate::context::NapiBrowserContextOptions::into_core)
      .transpose()?
      .unwrap_or_default();
    let core = core_opts::LaunchPersistentContextOptions { launch, context };
    let ctx = self
      .inner
      .launch_persistent_context(user_data_dir)
      .options(core)
      .await
      .into_napi()?;
    Ok(crate::identity::ContextObject(ctx))
  }

  /// Playwright `browserType.launchServer(options?) -> Promise<BrowserServer>`.
  ///
  /// Serves the browser's own protocol: the Chrome `DevTools` Protocol for
  /// Chromium, which a client dials with `connectOverCDP` or `connect`, and
  /// `WebDriver` `BiDi` for Firefox, which `firefox.connect` dials. `token`, when set,
  /// must come with every client as `Authorization: Bearer <token>` or a
  /// `token` query parameter, which the endpoint URL carries.
  #[napi(ts_args_type = "options?: {
    headless?: boolean;
    executablePath?: string;
    args?: string[];
    channel?: string;
    slowMo?: number;
    timeout?: number;
    downloadsPath?: string;
    tracesDir?: string;
    ignoreDefaultArgs?: boolean | string[];
    proxy?: { server: string; bypass?: string; username?: string; password?: string };
    chromiumSandbox?: boolean;
    host?: string;
    port?: number;
    wsPath?: string;
    token?: string;
  }")]
  pub async fn launch_server(&self, options: Option<LaunchServerOptions>) -> Result<BrowserServer> {
    let opts = options.unwrap_or_default();
    let core = ferridriver::browser_server::LaunchServerOptions {
      launch: lower_launch_options(opts.launch),
      serve: ferridriver::browser_server::ServeOptions {
        host: opts.server.host,
        port: opts.server.port,
        ws_path: opts.server.ws_path,
        token: opts.server.token,
      },
    };
    let server = Box::pin(self.inner.launch_server(core)).await.into_napi()?;
    Ok(BrowserServer {
      ws_endpoint: server.ws_endpoint().to_string(),
      inner: tokio::sync::Mutex::new(Some(server)),
    })
  }
}

/// The server half of `launchServer`'s options bag.
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct ServerListenOptions {
  pub host: Option<String>,
  pub port: Option<u16>,
  pub ws_path: Option<String>,
  pub token: Option<String>,
}

/// `launchServer`'s merged bag split into the launch and the listener,
/// read from the one JS object like [`PersistentContextOptions`].
#[derive(Default)]
pub struct LaunchServerOptions {
  pub launch: LaunchOptions,
  pub server: ServerListenOptions,
}

#[expect(unsafe_code, reason = "napi-rs declares FromNapiValue::from_napi_value unsafe")]
impl napi::bindgen_prelude::FromNapiValue for LaunchServerOptions {
  unsafe fn from_napi_value(env: napi::sys::napi_env, value: napi::sys::napi_value) -> napi::Result<Self> {
    // SAFETY: the `env` and `value` napi-rs handed this conversion, live for
    // the current call; both option sets read their fields from the one bag.
    let launch = unsafe { LaunchOptions::from_napi_value(env, value)? };
    // SAFETY: as above.
    let server = unsafe { ServerListenOptions::from_napi_value(env, value)? };
    Ok(Self { launch, server })
  }
}

/// Playwright `BrowserServer`: a launched browser other processes connect to.
#[napi]
pub struct BrowserServer {
  ws_endpoint: String,
  inner: tokio::sync::Mutex<Option<ferridriver::browser_server::BrowserServer>>,
}

#[napi]
impl BrowserServer {
  /// Playwright `browserServer.wsEndpoint()`.
  #[napi]
  pub fn ws_endpoint(&self) -> String {
    self.ws_endpoint.clone()
  }

  /// Playwright `browserServer.close()`: stop serving and close the browser.
  #[napi]
  pub async fn close(&self) -> Result<()> {
    let server = self.inner.lock().await.take();
    match server {
      Some(server) => server.close().await.into_napi(),
      None => Ok(()),
    }
  }
}

/// Internal helper: split the merged persistent-context options bag
/// into `LaunchOptions` + context options. `napi(object)` cannot
/// nest `Option<NapiBrowserContextOptions>` field inside a flat
/// signature without losing the merged TS shape, so we rebuild the
/// internal split from the `ts_args_type` declaration above by
/// having napi-rs hand the JS object to a single intermediate struct.
#[derive(Default)]
pub struct PersistentContextOptions {
  pub launch: LaunchOptions,
  pub context: Option<crate::context::NapiBrowserContextOptions>,
}

#[expect(unsafe_code, reason = "napi-rs declares FromNapiValue::from_napi_value unsafe")]
impl napi::bindgen_prelude::FromNapiValue for PersistentContextOptions {
  unsafe fn from_napi_value(env: napi::sys::napi_env, value: napi::sys::napi_value) -> napi::Result<Self> {
    // SAFETY: the `env` and `value` napi-rs handed this conversion, live for
    // the current call; both option sets read their fields from the one bag.
    let launch = unsafe { LaunchOptions::from_napi_value(env, value)? };
    // SAFETY: as above.
    let context = unsafe { crate::context::NapiBrowserContextOptions::from_napi_value(env, value)? };
    Ok(Self {
      launch,
      context: Some(context),
    })
  }
}

fn lower_launch_options(opts: LaunchOptions) -> core_opts::LaunchOptions {
  core_opts::LaunchOptions {
    headless: opts.headless,
    executable_path: opts.executable_path,
    args: opts.args.unwrap_or_default(),
    extensions: opts
      .extensions
      .unwrap_or_default()
      .into_iter()
      .map(std::path::PathBuf::from)
      .collect(),
    channel: opts.channel,
    env: opts
      .env
      .map(|env| env.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))).collect()),
    slow_mo: opts.slow_mo.map(u64::from),
    timeout: opts.timeout.map(u64::from),
    downloads_path: opts.downloads_path.map(std::path::PathBuf::from),
    ignore_default_args: opts.ignore_default_args.map(|which| match which {
      napi::Either::A(true) => core_opts::IgnoreDefaultArgs::All,
      // `false` is "keep them", which is the absence of the option.
      napi::Either::A(false) => core_opts::IgnoreDefaultArgs::Some(Vec::new()),
      napi::Either::B(names) => core_opts::IgnoreDefaultArgs::Some(names),
    }),
    handle_sighup: None,
    handle_sigint: None,
    handle_sigterm: None,
    chromium_sandbox: opts.chromium_sandbox,
    firefox_user_prefs: opts.firefox_user_prefs.map(|prefs| prefs.into_iter().collect()),
    proxy: opts.proxy.map(|p| core_opts::ProxyConfig {
      server: p.server,
      bypass: p.bypass,
      username: p.username,
      password: p.password,
    }),
    traces_dir: opts.traces_dir.map(std::path::PathBuf::from),
  }
}

fn lower_connect_options(opts: ConnectOptions) -> core_opts::ConnectOptions {
  core_opts::ConnectOptions {
    headers: opts.headers.map(|h| h.into_iter().collect()),
    slow_mo: opts.slow_mo.map(u64::from),
    timeout: opts.timeout.map(u64::from),
    expose_network: opts.expose_network,
    capabilities: opts.capabilities,
  }
}

fn lower_connect_over_cdp_options(opts: ConnectOverCdpOptions) -> core_opts::ConnectOverCdpOptions {
  core_opts::ConnectOverCdpOptions {
    headers: opts.headers.map(|h| h.into_iter().collect()),
    slow_mo: opts.slow_mo.map(u64::from),
    timeout: opts.timeout.map(u64::from),
    artifacts_dir: opts.artifacts_dir.map(std::path::PathBuf::from),
    no_defaults: opts.no_defaults.unwrap_or(false),
    is_local: opts.is_local,
  }
}

/// Top-level Playwright `chromium` accessor.
///
/// `chromium()` returns a Chromium `BrowserType` configured with the
/// CDP-pipe transport. Pass `{ transport: 'ws' }` to drive CDP over
/// WebSocket (`CdpWs` backend) — a ferridriver extension over
/// Playwright's pipe-only `chromium`.
#[napi(ts_args_type = "options?: { transport?: 'pipe' | 'ws' }")]
#[must_use]
pub fn chromium(options: Option<BrowserTypeOptions>) -> BrowserType {
  let transport = options.and_then(|o| o.transport).and_then(|t| match t.as_str() {
    "ws" => Some(core_opts::ChromiumTransport::Ws),
    "pipe" => Some(core_opts::ChromiumTransport::Pipe),
    _ => None,
  });
  BrowserType::wrap(ferridriver::BrowserType::chromium_with(
    &core_opts::BrowserTypeOptions { transport },
  ))
}

/// Top-level Playwright `firefox` accessor.
#[napi]
#[must_use]
pub fn firefox() -> BrowserType {
  BrowserType::wrap(ferridriver::BrowserType::firefox())
}

/// Top-level Playwright `webkit` accessor. Drives Playwright's
/// cross-platform `WebKit` build via `pw_run.sh`, so `launch()` works on
/// Unix (Linux + macOS); on unsupported platforms (Windows) it returns
/// a typed error.
#[napi]
#[must_use]
pub fn webkit() -> BrowserType {
  BrowserType::wrap(ferridriver::BrowserType::webkit())
}

#[napi]
#[must_use]
pub fn safari() -> BrowserType {
  BrowserType::wrap(ferridriver::BrowserType::safari())
}

#[napi]
#[must_use]
pub fn ladybird() -> BrowserType {
  BrowserType::wrap(ferridriver::BrowserType::ladybird())
}

#[napi]
#[must_use]
pub fn lightpanda() -> BrowserType {
  BrowserType::wrap(ferridriver::BrowserType::lightpanda())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn lower_connect_over_cdp_options_wires_artifacts_dir_and_no_defaults() {
    let default = lower_connect_over_cdp_options(ConnectOverCdpOptions::default());
    assert!(default.artifacts_dir.is_none());
    assert!(!default.no_defaults);
    assert!(default.is_local.is_none());

    let custom = lower_connect_over_cdp_options(ConnectOverCdpOptions {
      headers: None,
      slow_mo: Some(25),
      timeout: Some(5000),
      artifacts_dir: Some("/tmp/pw-artifacts".into()),
      no_defaults: Some(true),
      is_local: Some(true),
    });
    assert_eq!(custom.slow_mo, Some(25));
    assert_eq!(custom.timeout, Some(5000));
    assert_eq!(
      custom.artifacts_dir,
      Some(std::path::PathBuf::from("/tmp/pw-artifacts"))
    );
    assert!(custom.no_defaults);
    assert_eq!(custom.is_local, Some(true));
  }
}
