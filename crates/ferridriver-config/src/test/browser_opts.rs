//! Browser launch and per-context `use` configuration types.

use super::media::{ScreenshotOption, TraceOption, VideoOption};
use super::project::ReporterConfig;
use crate::browser::{ViewportConfig, ViewportOverride, WrittenViewport, written_viewport_ext};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct BrowserConfig {
  pub browser: String,
  pub backend: String,
  /// CDP wire transport (`pipe` or `ws`).
  pub transport: Option<ferridriver::options::ChromiumTransport>,
  pub channel: Option<String>,
  pub headless: bool,
  /// Whether `headless` was explicitly written in this block (`None` when
  /// omitted, so project merges inherit the parent/CLI setting instead of
  /// overwriting it with `BrowserConfig`'s default).
  pub headless_override: Option<bool>,
  pub executable_path: Option<String>,
  pub args: Vec<String>,
  pub viewport: Option<ViewportOverride>,
  /// True when `viewport = "maximized"` was explicitly written (Playwright #43363).
  pub viewport_maximized: bool,
  pub slow_mo: Option<u64>,
  /// Playwright `launchOptions.firefoxUserPrefs`: `about:config`
  /// preferences for a Firefox launch, ignored by other browsers.
  pub firefox_user_prefs: std::collections::BTreeMap<String, serde_json::Value>,
  /// Playwright `use` block: per-project context defaults.
  pub use_options: ContextConfig,

  // ── Instance routing (shared schema with `[mcp.browser]`) ──
  /// Which named instance this browser launches as. A project may
  /// override it, so one suite can run against several environments.
  ///
  /// Instances give the test runner the environment selection the MCP
  /// server always had: before this, a suite could only hard-code an
  /// environment's flags into `args`.
  pub instance: Option<String>,
  /// A running browser to connect to instead of launching one, from
  /// `--connect` / `--auto-connect`. Wins over `instance`'s connection.
  pub connect: Option<ferridriver::state::ConnectMode>,
  /// Per-instance launch settings, keyed by instance name.
  pub instances: rustc_hash::FxHashMap<String, crate::browser::InstanceConfig>,
  /// Defaults for instances not listed in `instances`.
  pub default_instance: Option<crate::browser::InstanceConfig>,
  /// Command producing per-instance browser args (`${INSTANCE}`).
  pub instance_args_command: Option<crate::command_spec::CommandSpec>,
  /// Command discovering a running browser for an instance.
  pub instance_discover_command: Option<crate::command_spec::CommandSpec>,
  /// Cache TTL in seconds for instance-command output.
  pub command_cache_ttl: Option<u64>,
  /// Runtime cache for the instance commands.
  pub command_cache: std::sync::Arc<crate::browser::CommandCache>,
  /// The top-level `[browser]` registry, copied in when the document is
  /// resolved so this section can fall back to it. Not a user-writable key
  /// here: it is declared once at the top level.
  pub global_browser: Option<crate::browser::BrowserSectionConfig>,
  /// Whether [`Self::normalize`] chose the engine because nobody named
  /// one. The root config is normalized before its projects are merged
  /// from it, and an engine chosen that way must still give way to the
  /// device a project spreads into `use`, as an unset `browser` would.
  pub engine_defaulted: bool,
}

/// Wire representation of [`BrowserConfig`] keeping `headless` optional so
/// deserialization preserves whether a project block explicitly set it.
#[derive(Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct BrowserConfigSerde {
  browser: String,
  #[serde(alias = "protocol")]
  backend: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  transport: Option<ferridriver::options::ChromiumTransport>,
  channel: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  headless: Option<bool>,
  executable_path: Option<String>,
  args: Vec<String>,
  #[serde(
    default,
    deserialize_with = "written_viewport_ext",
    skip_serializing_if = "Option::is_none"
  )]
  viewport: Option<WrittenViewport>,
  slow_mo: Option<u64>,
  #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
  firefox_user_prefs: std::collections::BTreeMap<String, serde_json::Value>,
  #[serde(default, rename = "use")]
  use_options: ContextConfig,
  #[serde(default)]
  instance: Option<String>,
  #[serde(default)]
  instances: rustc_hash::FxHashMap<String, crate::browser::InstanceConfig>,
  #[serde(default, alias = "default_instance")]
  default_instance: Option<crate::browser::InstanceConfig>,
  #[serde(default, alias = "instance_args_command")]
  instance_args_command: Option<crate::command_spec::CommandSpec>,
  #[serde(default, alias = "instance_discover_command")]
  instance_discover_command: Option<crate::command_spec::CommandSpec>,
  #[serde(default, alias = "command_cache_ttl")]
  command_cache_ttl: Option<u64>,
}

impl Default for BrowserConfigSerde {
  fn default() -> Self {
    Self {
      browser: "auto".into(),
      backend: "auto".into(),
      transport: None,
      channel: None,
      headless: None,
      executable_path: None,
      args: Vec::new(),
      viewport: None,
      slow_mo: None,
      firefox_user_prefs: std::collections::BTreeMap::new(),
      use_options: ContextConfig::default(),
      instance: None,
      instances: rustc_hash::FxHashMap::default(),
      default_instance: None,
      instance_args_command: None,
      instance_discover_command: None,
      command_cache_ttl: None,
    }
  }
}

impl<'de> Deserialize<'de> for BrowserConfig {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    let raw = BrowserConfigSerde::deserialize(deserializer)?;
    let (viewport, viewport_maximized) = match raw.viewport {
      Some(w) => {
        let (vp, maximized) = w.into_parts();
        (Some(vp), maximized)
      },
      None => (None, false),
    };
    Ok(Self {
      browser: raw.browser,
      backend: raw.backend,
      transport: raw.transport,
      channel: raw.channel,
      headless: raw.headless.unwrap_or(true),
      headless_override: raw.headless,
      executable_path: raw.executable_path,
      args: raw.args,
      viewport,
      viewport_maximized,
      slow_mo: raw.slow_mo,
      firefox_user_prefs: raw.firefox_user_prefs,
      use_options: raw.use_options,
      instance: raw.instance,
      connect: None,
      instances: raw.instances,
      default_instance: raw.default_instance,
      instance_args_command: raw.instance_args_command,
      instance_discover_command: raw.instance_discover_command,
      command_cache_ttl: raw.command_cache_ttl,
      command_cache: std::sync::Arc::default(),
      global_browser: None,
      engine_defaulted: false,
    })
  }
}

impl Serialize for BrowserConfig {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    let raw = BrowserConfigSerde {
      browser: self.browser.clone(),
      backend: self.backend.clone(),
      transport: self.transport,
      channel: self.channel.clone(),
      headless: self.headless_override.or_else(|| (!self.headless).then_some(false)),
      executable_path: self.executable_path.clone(),
      args: self.args.clone(),
      viewport: WrittenViewport::from_parts(self.viewport.as_ref(), self.viewport_maximized),
      slow_mo: self.slow_mo,
      firefox_user_prefs: self.firefox_user_prefs.clone(),
      use_options: self.use_options.clone(),
      instance: self.instance.clone(),
      instances: self.instances.clone(),
      default_instance: self.default_instance.clone(),
      instance_args_command: self.instance_args_command.clone(),
      instance_discover_command: self.instance_discover_command.clone(),
      command_cache_ttl: self.command_cache_ttl,
    };
    raw.serialize(serializer)
  }
}

/// Pre-seed a `use` block from `device = "<name>"`.
///
/// Only keys the block does not already carry are written, so a `use`
/// key beside the device wins — and where this runs per layer, before
/// the fold, a HIGHER layer's key wins too, by the same rule every other
/// key follows. An unknown device name is left alone: deserialization
/// reports it, where the error can name the file.
pub fn expand_device_keys(block: &mut serde_json::Map<String, serde_json::Value>) {
  use serde_json::Value;

  let Some(name) = block.get("device").and_then(Value::as_str) else {
    return;
  };
  let Some(device) = ferridriver::devices::get(name) else {
    return;
  };

  let size = |s: ferridriver::devices::DeviceSize| {
    let mut m = serde_json::Map::new();
    m.insert("width".to_string(), Value::from(s.width));
    m.insert("height".to_string(), Value::from(s.height));
    Value::Object(m)
  };
  let mut seed: Vec<(&str, Value)> = vec![
    ("userAgent", Value::from(device.user_agent)),
    ("viewport", size(device.viewport)),
    ("isMobile", Value::from(device.is_mobile)),
    ("hasTouch", Value::from(device.has_touch)),
    ("deviceScaleFactor", Value::from(device.device_scale_factor)),
    ("defaultBrowserType", Value::from(device.default_browser_type.as_str())),
  ];
  if let Some(screen) = device.screen {
    seed.push(("screen", size(screen)));
  }
  for (key, value) in seed {
    block.entry(key.to_string()).or_insert(value);
  }
}

/// Pre-seed a `use` block from its `contextOptions`: each key means what
/// it means in `use` itself, which wins where it says the same thing.
pub fn expand_context_options(block: &mut serde_json::Map<String, serde_json::Value>) {
  let Some(options) = block
    .get("contextOptions")
    .and_then(serde_json::Value::as_object)
    .cloned()
  else {
    return;
  };
  for (key, value) in options {
    block.entry(key).or_insert(value);
  }
}

#[derive(Debug, Clone)]
pub struct ContextConfig {
  /// A name from Playwright's device registry, pre-seeding every key a
  /// descriptor carries. Expanded where the document is folded, so a
  /// `use` key written beside it — in this layer or a higher one — wins
  /// over what the device would have set.
  pub device: Option<String>,
  pub is_mobile: Option<bool>,
  pub has_touch: Option<bool>,
  /// `null` is not "unset": Playwright's `viewport: null` disables the
  /// fixed viewport, so absent and explicitly-null have to stay apart.
  /// Present here it wins over `[test.browser].viewport`, the spelling
  /// that predates the `use` bag.
  pub viewport: Option<ViewportOverride>,
  /// True when `viewport = "maximized"` was explicitly written (Playwright #43363).
  pub viewport_maximized: bool,
  /// The window size the page reports, independent of the viewport.
  /// Absent from Playwright's `DeviceDescriptor` TYPE but present in its
  /// data, and carried by a `...devices[name]` spread.
  pub screen: Option<ViewportConfig>,
  /// Playwright's `use: { browserName }` — the engine this project runs.
  pub browser_name: Option<String>,
  /// Playwright's `use: { headless }` — optional per-project or suite-level
  /// headless override.
  pub headless: Option<bool>,
  /// Playwright's `use: { channel }`; wins over `launchOptions.channel`
  /// and `[test.browser].channel`.
  pub channel: Option<String>,
  pub launch_options: Option<LaunchSettings>,
  pub connect_options: Option<ConnectSettings>,
  /// Playwright spells `baseURL` inside `use`; `[test].baseUrl` is the
  /// older top-level spelling and loses to it.
  pub base_url: Option<String>,
  /// Default timeout for actions (`click`, `fill`, …), in ms.
  pub action_timeout: Option<u64>,
  /// Default timeout for navigations (`goto`, `waitForURL`, …), in ms.
  pub navigation_timeout: Option<u64>,
  /// `mode | { mode, screenshots?, snapshots?, sources?, attachments? }`.
  pub trace: Option<TraceOption>,
  /// `mode | { mode, size? }`.
  pub video: Option<VideoOption>,
  /// `mode | { mode, fullPage?, omitBackground? }`.
  pub screenshot: Option<ScreenshotOption>,
  /// What a device descriptor names. `browserName` overrides it, and it
  /// applies only while the engine is still at its default, mirroring
  /// Playwright's `browserName` defaulting from `defaultBrowserType`.
  pub default_browser_type: Option<String>,
  pub color_scheme: Option<ColorSchemeSetting>,
  pub locale: Option<String>,
  pub device_scale_factor: Option<f64>,
  pub offline: Option<bool>,
  pub java_script_enabled: Option<bool>,
  pub bypass_csp: Option<bool>,
  pub locate_only_visible: Option<bool>,
  pub accept_downloads: Option<bool>,
  pub user_agent: Option<String>,
  pub timezone_id: Option<String>,
  pub geolocation: Option<GeolocationConfig>,
  pub permissions: Vec<String>,
  pub extra_http_headers: BTreeMap<String, String>,
  /// One set of credentials or a list, as Playwright's `httpCredentials`.
  pub http_credentials: Vec<HttpCredentialsConfig>,
  pub ignore_https_errors: Option<bool>,
  /// Custom root CA certificates (inline PEM strings or paths to PEM files) to
  /// trust. On Chromium launches, lowered to
  /// `--ignore-certificate-errors-spki-list=<spki,...>`; also trusted by
  /// `request` / `HttpClient`.
  pub ca_certs: Vec<String>,
  /// Playwright `use.clientCertificates`: per-origin mTLS client certificates.
  pub client_certificates: Vec<ferridriver::options::ClientCertificate>,
  /// A preset (`slow-3g`, `slow-4g`, `fast-4g`) or `{ latency,
  /// downloadThroughput, uploadThroughput }`. Chromium only.
  pub network_conditions: Option<ferridriver::options::NetworkConditions>,
  /// CPU slowdown factor, `4` for four times slower. Chromium only.
  pub cpu_throttling: Option<f64>,
  pub proxy: Option<ProxyConfig>,
  pub service_workers: Option<String>,
  pub storage_state: Option<StorageStateSetting>,
  pub reduced_motion: Option<String>,
  pub forced_colors: Option<String>,
  pub contrast: Option<String>,
  /// Selector-taking page methods throw when a selector matches more than
  /// one element.
  pub strict_selectors: Option<bool>,
  /// What `contextOptions` was written as. Its keys take effect by
  /// [`expand_context_options`]; this is what a test reads back.
  pub context_options: serde_json::Map<String, serde_json::Value>,
  /// Attribute `getByTestId` reads. Playwright's `use.testIdAttribute`;
  /// a comma-separated list matches any of the named attributes.
  /// `None` = `data-testid`.
  pub test_id_attribute: Option<String>,
  /// Every `use` key no field above claims, kept as raw JSON.
  pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ContextConfigSerde {
  device: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  is_mobile: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  has_touch: Option<bool>,
  #[serde(
    default,
    deserialize_with = "written_viewport_ext",
    skip_serializing_if = "Option::is_none"
  )]
  viewport: Option<WrittenViewport>,
  screen: Option<ViewportConfig>,
  browser_name: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  headless: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  channel: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  launch_options: Option<LaunchSettings>,
  #[serde(skip_serializing_if = "Option::is_none")]
  connect_options: Option<ConnectSettings>,
  #[serde(rename = "baseURL", alias = "baseUrl")]
  base_url: Option<String>,
  action_timeout: Option<u64>,
  navigation_timeout: Option<u64>,
  trace: Option<TraceOption>,
  video: Option<VideoOption>,
  screenshot: Option<ScreenshotOption>,
  default_browser_type: Option<String>,
  #[serde(
    default,
    deserialize_with = "written_color_scheme",
    skip_serializing_if = "Option::is_none"
  )]
  color_scheme: Option<ColorSchemeSetting>,
  locale: Option<String>,
  device_scale_factor: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  offline: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  java_script_enabled: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  bypass_csp: Option<bool>,

  #[serde(skip_serializing_if = "Option::is_none")]
  locate_only_visible: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  accept_downloads: Option<bool>,
  user_agent: Option<String>,
  timezone_id: Option<String>,
  geolocation: Option<GeolocationConfig>,
  #[serde(default)]
  permissions: Vec<String>,
  #[serde(default)]
  extra_http_headers: BTreeMap<String, String>,
  #[serde(default, deserialize_with = "one_or_many_credentials")]
  http_credentials: Vec<HttpCredentialsConfig>,
  #[serde(skip_serializing_if = "Option::is_none")]
  ignore_https_errors: Option<bool>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  ca_certs: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  client_certificates: Vec<ferridriver::options::ClientCertificate>,
  network_conditions: Option<ferridriver::options::NetworkConditions>,
  cpu_throttling: Option<f64>,
  proxy: Option<ProxyConfig>,
  service_workers: Option<String>,
  storage_state: Option<StorageStateSetting>,
  reduced_motion: Option<String>,
  forced_colors: Option<String>,
  contrast: Option<String>,
  strict_selectors: Option<bool>,
  #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
  context_options: serde_json::Map<String, serde_json::Value>,
  test_id_attribute: Option<String>,
  #[serde(flatten)]
  extra: BTreeMap<String, serde_json::Value>,
}

impl Default for ContextConfigSerde {
  fn default() -> Self {
    Self::from(&ContextConfig::default())
  }
}

impl From<&ContextConfig> for ContextConfigSerde {
  fn from(cfg: &ContextConfig) -> Self {
    Self {
      device: cfg.device.clone(),
      is_mobile: cfg.is_mobile,
      has_touch: cfg.has_touch,
      viewport: WrittenViewport::from_parts(cfg.viewport.as_ref(), cfg.viewport_maximized),
      screen: cfg.screen.clone(),
      browser_name: cfg.browser_name.clone(),
      headless: cfg.headless,
      channel: cfg.channel.clone(),
      launch_options: cfg.launch_options.clone(),
      connect_options: cfg.connect_options.clone(),
      base_url: cfg.base_url.clone(),
      action_timeout: cfg.action_timeout,
      navigation_timeout: cfg.navigation_timeout,
      trace: cfg.trace.clone(),
      video: cfg.video.clone(),
      screenshot: cfg.screenshot.clone(),
      default_browser_type: cfg.default_browser_type.clone(),
      color_scheme: cfg.color_scheme.clone(),
      locale: cfg.locale.clone(),
      device_scale_factor: cfg.device_scale_factor,
      offline: cfg.offline,
      java_script_enabled: cfg.java_script_enabled,
      bypass_csp: cfg.bypass_csp,
      locate_only_visible: cfg.locate_only_visible,
      accept_downloads: cfg.accept_downloads,
      user_agent: cfg.user_agent.clone(),
      timezone_id: cfg.timezone_id.clone(),
      geolocation: cfg.geolocation.clone(),
      permissions: cfg.permissions.clone(),
      extra_http_headers: cfg.extra_http_headers.clone(),
      http_credentials: cfg.http_credentials.clone(),
      ignore_https_errors: cfg.ignore_https_errors,
      ca_certs: cfg.ca_certs.clone(),
      client_certificates: cfg.client_certificates.clone(),
      network_conditions: cfg.network_conditions,
      cpu_throttling: cfg.cpu_throttling,
      proxy: cfg.proxy.clone(),
      service_workers: cfg.service_workers.clone(),
      storage_state: cfg.storage_state.clone(),
      reduced_motion: cfg.reduced_motion.clone(),
      forced_colors: cfg.forced_colors.clone(),
      contrast: cfg.contrast.clone(),
      strict_selectors: cfg.strict_selectors,
      context_options: cfg.context_options.clone(),
      test_id_attribute: cfg.test_id_attribute.clone(),
      extra: cfg.extra.clone(),
    }
  }
}

impl<'de> Deserialize<'de> for ContextConfig {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    let raw = ContextConfigSerde::deserialize(deserializer)?;
    let (viewport, viewport_maximized) = match raw.viewport {
      Some(w) => {
        let (vp, maximized) = w.into_parts();
        (Some(vp), maximized)
      },
      None => (None, false),
    };
    Ok(Self {
      device: raw.device,
      is_mobile: raw.is_mobile,
      has_touch: raw.has_touch,
      viewport,
      viewport_maximized,
      screen: raw.screen,
      browser_name: raw.browser_name,
      headless: raw.headless,
      channel: raw.channel,
      launch_options: raw.launch_options,
      connect_options: raw.connect_options,
      base_url: raw.base_url,
      action_timeout: raw.action_timeout,
      navigation_timeout: raw.navigation_timeout,
      trace: raw.trace,
      video: raw.video,
      screenshot: raw.screenshot,
      default_browser_type: raw.default_browser_type,
      color_scheme: raw.color_scheme,
      locale: raw.locale,
      device_scale_factor: raw.device_scale_factor,
      offline: raw.offline,
      java_script_enabled: raw.java_script_enabled,
      bypass_csp: raw.bypass_csp,
      locate_only_visible: raw.locate_only_visible,
      accept_downloads: raw.accept_downloads,
      user_agent: raw.user_agent,
      timezone_id: raw.timezone_id,
      geolocation: raw.geolocation,
      permissions: raw.permissions,
      extra_http_headers: raw.extra_http_headers,
      http_credentials: raw.http_credentials,
      ignore_https_errors: raw.ignore_https_errors,
      ca_certs: raw.ca_certs,
      client_certificates: raw.client_certificates,
      network_conditions: raw.network_conditions,
      cpu_throttling: raw.cpu_throttling,
      proxy: raw.proxy,
      service_workers: raw.service_workers,
      storage_state: raw.storage_state,
      reduced_motion: raw.reduced_motion,
      forced_colors: raw.forced_colors,
      contrast: raw.contrast,
      strict_selectors: raw.strict_selectors,
      context_options: raw.context_options,
      test_id_attribute: raw.test_id_attribute,
      extra: raw.extra,
    })
  }
}

impl Serialize for ContextConfig {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    ContextConfigSerde::from(self).serialize(serializer)
  }
}

/// Playwright's `use: { launchOptions }`: how the project's browser is
/// started. A key it does not have is an error, since the browser would
/// not be the one asked for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct LaunchSettings {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub headless: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub executable_path: Option<String>,
  /// Added to `[test.browser].args`.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub args: Vec<String>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub extensions: Vec<std::path::PathBuf>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub channel: Option<String>,
  #[serde(skip_serializing_if = "BTreeMap::is_empty")]
  pub env: BTreeMap<String, String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub slow_mo: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timeout: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub downloads_path: Option<std::path::PathBuf>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ignore_default_args: Option<crate::browser::IgnoreDefaultArgsConfig>,
  #[serde(rename = "handleSIGHUP", skip_serializing_if = "Option::is_none")]
  pub handle_sighup: Option<bool>,
  #[serde(rename = "handleSIGINT", skip_serializing_if = "Option::is_none")]
  pub handle_sigint: Option<bool>,
  #[serde(rename = "handleSIGTERM", skip_serializing_if = "Option::is_none")]
  pub handle_sigterm: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub chromium_sandbox: Option<bool>,
  #[serde(skip_serializing_if = "BTreeMap::is_empty")]
  pub firefox_user_prefs: BTreeMap<String, serde_json::Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub proxy: Option<ProxyConfig>,
}

/// Playwright's `use: { connectOptions }`: a running browser to connect
/// to instead of starting one.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectSettings {
  pub ws_endpoint: String,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub headers: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timeout: Option<u64>,
}

/// `storageState: string | { cookies, origins }`: a file written by
/// `context.storageState({ path })`, or the state itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
  untagged,
  expecting = "expected a path or a storage state with `cookies` and `origins`"
)]
pub enum StorageStateSetting {
  Path(String),
  State(serde_json::Map<String, serde_json::Value>),
}

/// A written `use.colorScheme`. `null` asks for no emulation, so the page
/// follows the browser's own appearance; leaving the key out is different
/// again, and gets `light`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColorSchemeSetting {
  Scheme(String),
  Null,
}

impl ContextConfig {
  /// Resolve the configured viewport into the engine's [`ferridriver::options::ViewportOption`].
  #[must_use]
  pub fn viewport_option(&self) -> ferridriver::options::ViewportOption {
    if self.viewport_maximized {
      return ferridriver::options::ViewportOption::Maximized;
    }
    self
      .viewport
      .as_ref()
      .map_or(ferridriver::options::ViewportOption::Default, ViewportOverride::option)
  }

  /// The `colorScheme` a test sees as its fixture value: the one written,
  /// `light` when none is, and `None` for `null`.
  #[must_use]
  pub fn color_scheme_fixture(&self) -> Option<&str> {
    match &self.color_scheme {
      None => Some("light"),
      Some(ColorSchemeSetting::Scheme(scheme)) => Some(scheme),
      Some(ColorSchemeSetting::Null) => None,
    }
  }
}

impl ColorSchemeSetting {
  #[must_use]
  pub fn media_override(&self) -> ferridriver::options::MediaOverride {
    match self {
      Self::Scheme(scheme) => ferridriver::options::MediaOverride::Set(scheme.clone()),
      Self::Null => ferridriver::options::MediaOverride::Disabled,
    }
  }
}

impl<'de> Deserialize<'de> for ColorSchemeSetting {
  fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
    Ok(Option::<String>::deserialize(de)?.map_or(Self::Null, Self::Scheme))
  }
}

impl Serialize for ColorSchemeSetting {
  fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
    match self {
      Self::Scheme(scheme) => ser.serialize_str(scheme),
      Self::Null => ser.serialize_none(),
    }
  }
}

/// Keep a written `colorScheme: null` apart from an absent key, which
/// `Option`'s own impl would fold together.
fn written_color_scheme<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<ColorSchemeSetting>, D::Error> {
  ColorSchemeSetting::deserialize(de).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpCredentialsConfig {
  pub username: String,
  pub password: String,
  pub origin: Option<String>,
}

fn one_or_many_credentials<'de, D: serde::Deserializer<'de>>(
  deserializer: D,
) -> Result<Vec<HttpCredentialsConfig>, D::Error> {
  #[derive(Deserialize)]
  #[serde(untagged)]
  enum OneOrMany {
    Many(Vec<HttpCredentialsConfig>),
    One(HttpCredentialsConfig),
  }
  Ok(match Option::<OneOrMany>::deserialize(deserializer)? {
    Some(OneOrMany::Many(list)) => list,
    Some(OneOrMany::One(credentials)) => vec![credentials],
    None => Vec::new(),
  })
}

/// One glob, or a list of them.
pub(super) fn one_or_many_patterns<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
  Ok(optional_patterns(deserializer)?.unwrap_or_default())
}

/// `tag`: one or several, each starting with `@` (Playwright:
/// `common/config.ts`).
pub(super) fn run_tags<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
  let tags = one_or_many_patterns(deserializer)?;
  match tags.iter().find(|tag| !tag.starts_with('@')) {
    Some(tag) => Err(serde::de::Error::custom(format!(
      "Tag must start with \"@\" symbol, got \"{tag}\" instead."
    ))),
    None => Ok(tags),
  }
}

pub(super) fn optional_patterns<'de, D: serde::Deserializer<'de>>(
  deserializer: D,
) -> Result<Option<Vec<String>>, D::Error> {
  #[derive(Deserialize)]
  #[serde(untagged)]
  enum OneOrMany {
    One(String),
    Many(Vec<String>),
  }
  Ok(
    Option::<OneOrMany>::deserialize(deserializer)?.map(|patterns| match patterns {
      OneOrMany::One(pattern) => vec![pattern],
      OneOrMany::Many(patterns) => patterns,
    }),
  )
}

/// Playwright's `webServer`: one server, or a list of them.
pub(super) fn one_or_many_servers<'de, D: serde::Deserializer<'de>>(
  deserializer: D,
) -> Result<Vec<super::WebServerConfig>, D::Error> {
  // By hand rather than untagged, which would hide which field of a server is wrong.
  struct Servers;
  impl<'de> serde::de::Visitor<'de> for Servers {
    type Value = Vec<super::WebServerConfig>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
      f.write_str("a web server or a list of them")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
      Ok(Vec::new())
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, list: A) -> Result<Self::Value, A::Error> {
      Deserialize::deserialize(serde::de::value::SeqAccessDeserializer::new(list))
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, server: A) -> Result<Self::Value, A::Error> {
      Deserialize::deserialize(serde::de::value::MapAccessDeserializer::new(server)).map(|server| vec![server])
    }
  }
  deserializer.deserialize_any(Servers)
}

/// Playwright's `reporter`: one reporter's name, or a list of entries.
pub(super) fn one_or_many_reporters<'de, D: serde::Deserializer<'de>>(
  deserializer: D,
) -> Result<Vec<ReporterConfig>, D::Error> {
  #[derive(Deserialize)]
  #[serde(untagged)]
  enum OneOrMany {
    One(String),
    Many(Vec<ReporterConfig>),
  }
  Ok(match Option::<OneOrMany>::deserialize(deserializer)? {
    Some(OneOrMany::One(name)) => vec![ReporterConfig {
      name,
      options: BTreeMap::new(),
    }],
    Some(OneOrMany::Many(reporters)) => reporters,
    None => Vec::new(),
  })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProxyConfig {
  pub server: String,
  pub bypass: Option<String>,
  pub username: Option<String>,
  pub password: Option<String>,
}

impl ProxyConfig {
  /// The engine's proxy settings, credentials included.
  #[must_use]
  pub fn to_engine(&self) -> ferridriver::options::ProxyConfig {
    ferridriver::options::ProxyConfig {
      server: self.server.clone(),
      bypass: self.bypass.clone(),
      username: self.username.clone(),
      password: self.password.clone(),
    }
  }
}

impl Default for ContextConfig {
  fn default() -> Self {
    Self {
      device: None,
      is_mobile: None,
      has_touch: None,
      viewport: None,
      viewport_maximized: false,
      screen: None,
      browser_name: None,
      headless: None,
      channel: None,
      launch_options: None,
      connect_options: None,
      default_browser_type: None,
      base_url: None,
      action_timeout: None,
      navigation_timeout: None,
      trace: None,
      video: None,
      screenshot: None,
      test_id_attribute: None,
      color_scheme: None,
      locale: None,
      device_scale_factor: None,
      offline: None,
      java_script_enabled: None,
      bypass_csp: None,
      locate_only_visible: None,
      accept_downloads: None,
      user_agent: None,
      timezone_id: None,
      geolocation: None,
      permissions: Vec::new(),
      extra_http_headers: BTreeMap::new(),
      http_credentials: Vec::new(),
      ignore_https_errors: None,
      ca_certs: Vec::new(),
      client_certificates: Vec::new(),
      network_conditions: None,
      cpu_throttling: None,
      proxy: None,
      service_workers: None,
      storage_state: None,
      reduced_motion: None,
      forced_colors: None,
      contrast: None,
      strict_selectors: None,
      context_options: serde_json::Map::new(),
      extra: BTreeMap::new(),
    }
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeolocationConfig {
  pub latitude: f64,
  pub longitude: f64,
  pub accuracy: Option<f64>,
}

impl BrowserConfig {
  /// Resolve the effective viewport (`use.viewport` winning over `browser.viewport`)
  /// into the engine's [`ferridriver::options::ViewportOption`].
  #[must_use]
  pub fn viewport_option(&self) -> ferridriver::options::ViewportOption {
    if self.use_options.viewport.is_some() || self.use_options.viewport_maximized {
      return self.use_options.viewport_option();
    }
    if self.viewport_maximized {
      return ferridriver::options::ViewportOption::Maximized;
    }
    self
      .viewport
      .as_ref()
      .map_or(ferridriver::options::ViewportOption::Default, ViewportOverride::option)
  }

  /// Take the engine from the `use` bag.
  ///
  /// Playwright makes `browserName` an option fixture that defaults from
  /// the `defaultBrowserType` a device descriptor carries, so an
  /// explicit `browserName` always wins while a descriptor only decides
  /// the engine nobody else named. "Nobody else named" is the default
  /// pair — `chromium` over `cdp-pipe` — the same reading a project
  /// browser block already gets.
  pub fn apply_use_engine(&mut self) {
    let unnamed = self.browser == "auto" || self.engine_defaulted;
    if let Some(ref name) = self.use_options.browser_name {
      let changed = self.browser != *name;
      self.browser.clone_from(name);
      self.engine_defaulted = false;
      if changed && (self.backend != "auto" || self.transport.is_some()) && self.resolve_kinds().is_err() {
        // The inherited backend/transport belonged to a different browser
        // (for instance a normalized root `chromium`/`cdp-pipe`); let the
        // project's `use.browserName` resolve its own default backend.
        "auto".clone_into(&mut self.backend);
        self.transport = None;
      }
    } else if let Some(ref name) = self.use_options.default_browser_type
      && unnamed
    {
      self.browser.clone_from(name);
      if self.engine_defaulted {
        // The backend was filled in alongside the default engine; the
        // device's engine picks its own.
        "auto".clone_into(&mut self.backend);
        self.transport = None;
      }
    }
  }

  /// Normalize browser↔backend consistency after all overrides are applied.
  ///
  /// Ensures `browser` and `backend` agree -- like Playwright where `browserName`
  /// is the single source of truth and the protocol is implicit.
  ///
  /// Rules:
  /// - `backend = "bidi"` implies `browser = "firefox"` (`BiDi` is Firefox-only)
  /// - `browser = "firefox"` implies `backend = "bidi"` (Firefox only speaks `BiDi`)
  /// - `browser = "webkit"` implies `backend = "webkit"`
  /// - Everything else defaults to `browser = "chromium"`, `backend = "cdp-pipe"`
  pub fn normalize(&mut self) {
    if self.browser == "auto" && self.backend == "auto" {
      self.engine_defaulted = true;
    }
    if let Ok((backend, browser)) = self.resolve_kinds() {
      backend.name().clone_into(&mut self.backend);
      browser.name().clone_into(&mut self.browser);
    }
  }

  /// Every accepted `browser` spelling.
  pub const BROWSERS: &'static [&'static str] = &["chromium", "firefox", "webkit", "safari"];

  /// Reject an unknown `browser` or `backend` spelling.
  ///
  /// # Errors
  ///
  /// Returns an error naming the bad value and the valid ones. Without
  /// this, a typo fell through every `match` to Chromium over
  /// `cdp-pipe` and the run looked successful on the wrong engine.
  pub fn validate(&self) -> anyhow::Result<()> {
    self.resolve_kinds()?;
    Ok(())
  }

  /// Instance-routing view over this section, so `[test.browser]` and
  /// `[mcp.browser]` resolve instances through one implementation.
  ///
  /// # Errors
  /// Rejects incompatible browser and protocol choices.
  pub fn routing(&self) -> ferridriver::error::Result<crate::browser::RoutingView<'_>> {
    Ok(crate::browser::RoutingView {
      browser: Some(self.resolve_kinds()?.1),
      global: self.global_browser.as_ref(),
      instances: &self.instances,
      default_instance: self.default_instance.as_ref(),
      args_command: self.instance_args_command.as_ref(),
      discover_command: self.instance_discover_command.as_ref(),
      cache: &self.command_cache,
      cache_ttl: self
        .command_cache_ttl
        .map_or(crate::browser::DEFAULT_CACHE_TTL, std::time::Duration::from_secs),
      backend: self.resolve_kinds()?.0,
    })
  }

  /// Launch overrides for the instance this config selects, or the
  /// section defaults when it names none.
  ///
  /// # Errors
  ///
  /// Propagates an unusable instance name or a failing args command,
  /// which must abort the run rather than silently launch a browser
  /// against the wrong environment.
  pub fn instance_overrides(&self) -> Result<ferridriver::options::InstanceOverrides, String> {
    let Some(instance) = self.instance.as_deref() else {
      return Ok(ferridriver::options::InstanceOverrides::default());
    };
    let routing = self.routing().map_err(|error| error.to_string())?;
    routing.health(instance)?;
    routing.overrides_for(instance)
  }

  /// What `launch()` is given for this browser: `launchOptions`, with what
  /// `use` and this section say directly over it.
  #[must_use]
  pub fn launch_options(&self) -> ferridriver::options::LaunchOptions {
    let used = self.use_options.launch_options.clone().unwrap_or_default();
    let mut prefs = self.firefox_user_prefs.clone();
    prefs.extend(used.firefox_user_prefs);
    ferridriver::options::LaunchOptions {
      headless: Some(self.headless),
      executable_path: self.executable_path.clone(),
      args: self.args.iter().cloned().chain(used.args).collect(),
      extensions: used.extensions,
      channel: self.channel.clone(),
      env: (!used.env.is_empty()).then(|| used.env.into_iter().collect()),
      slow_mo: self.slow_mo,
      timeout: used.timeout,
      downloads_path: used.downloads_path,
      ignore_default_args: used
        .ignore_default_args
        .as_ref()
        .and_then(crate::browser::IgnoreDefaultArgsConfig::lower),
      handle_sighup: used.handle_sighup,
      handle_sigint: used.handle_sigint,
      handle_sigterm: used.handle_sigterm,
      chromium_sandbox: used.chromium_sandbox,
      firefox_user_prefs: (!prefs.is_empty()).then(|| prefs.into_iter().collect()),
      proxy: used.proxy.as_ref().map(ProxyConfig::to_engine),
      traces_dir: None,
    }
  }

  /// How to reach the selected instance, when it is already running.
  ///
  /// # Errors
  /// Rejects incompatible browser and protocol choices.
  pub fn resolve_instance(&self) -> ferridriver::error::Result<Option<ferridriver::state::ConnectMode>> {
    if let Some(connect) = &self.connect {
      return Ok(Some(connect.clone()));
    }
    let Some(instance) = self.instance.as_deref() else {
      return Ok(self.use_options.connect_options.as_ref().map(|connect| {
        ferridriver::state::ConnectMode::ConnectUrlWith {
          url: connect.ws_endpoint.clone(),
          headers: (!connect.headers.is_empty()).then(|| connect.headers.clone().into_iter().collect()),
          timeout: connect.timeout,
        }
      }));
    };
    Ok(self.routing()?.resolve_connect(instance))
  }

  /// The engine-level backend and browser this config selects.
  ///
  /// The single mapping every host reads: the test runner previously
  /// carried two independent copies of this `match` (`runner.rs` and
  /// `fixture.rs`), each silently defaulting an unrecognised value to
  /// Chromium over `cdp-pipe`.
  ///
  /// # Errors
  /// Rejects unknown names and incompatible browser and protocol choices.
  pub fn resolve_kinds(
    &self,
  ) -> ferridriver::error::Result<(ferridriver::backend::BackendKind, ferridriver::options::BrowserKind)> {
    let browser = (self.browser != "auto").then(|| self.browser.parse()).transpose()?;
    let backend = (self.backend != "auto")
      .then(|| ferridriver::backend::BackendKind::parse(&self.backend))
      .transpose()?;
    let selection = ferridriver::options::BrowserSelection::resolve_with_transport(browser, backend, self.transport)?
      .for_channel(self.launch_options().channel.as_deref());
    Ok((selection.backend, selection.browser))
  }
}

impl Default for BrowserConfig {
  fn default() -> Self {
    Self {
      browser: "auto".into(),
      backend: "auto".into(),
      transport: None,
      channel: None,
      global_browser: None,
      // Headless unless asked, as Playwright runs: `--headed` (or
      // `headless = false`) opens windows to watch a run.
      headless: true,
      headless_override: None,
      executable_path: None,
      args: Vec::new(),
      viewport: None,
      viewport_maximized: false,
      slow_mo: None,
      firefox_user_prefs: std::collections::BTreeMap::new(),
      use_options: ContextConfig::default(),
      instance: None,
      connect: None,
      instances: rustc_hash::FxHashMap::default(),
      default_instance: None,
      instance_args_command: None,
      instance_discover_command: None,
      command_cache_ttl: None,
      command_cache: std::sync::Arc::default(),
      engine_defaulted: false,
    }
  }
}
