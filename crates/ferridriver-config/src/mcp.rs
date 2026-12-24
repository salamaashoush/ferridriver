//! MCP server configuration types.
//!
//! Loaded from the `[mcp]` table of the unified `ferridriver.toml`.
//! Provides data fields plus pure helper methods. The `McpServerConfig`
//! trait implementation that wires this into the live MCP server lives
//! in `ferridriver-mcp::config` (where the trait is defined).
//!
//! Instance routing (per-instance launch settings and the external
//! args/discover commands) lives in [`crate::browser`] and is shared
//! with `[test.browser]`, so a suite and an MCP session can target the
//! same environment through the same declarations.

use std::collections::BTreeMap;
use std::time::Duration;

use ferridriver::backend::BackendKind;
use ferridriver::options::InstanceOverrides;
use ferridriver::state::ConnectMode;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::browser::ViewportOverride;
use crate::browser::{
  CommandCache, IgnoreDefaultArgsConfig, InstanceConfig, ProxyConfig, RoutingView, instance_overrides_from,
};
use crate::command_spec::CommandSpec;

pub use crate::browser::{DEFAULT_CACHE_TTL, DISCOVER_TCP_TIMEOUT, ws_endpoint_is_live};

/// Default MCP server name returned by `get_info`.
pub const DEFAULT_SERVER_NAME: &str = "ferridriver";

/// Execution sandbox profile for the MCP server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SandboxProfile {
  /// Default local-developer profile: inherits `[scripting.permissions]` and
  /// accepts both relative and absolute `run_script` file paths.
  #[default]
  Standard,
  /// Hardened profile for untrusted or remote MCP clients: jails `run_script`
  /// `path` inside `script_root`, locks down scripting permissions (`read` to
  /// `[script_root, artifacts_root]`, `write` to `[artifacts_root]`, `run:
  /// false`, `allow_env: []`), and enables untrusted page-content framing by
  /// default.
  Strict,
}

impl SandboxProfile {
  /// Canonical wire spelling of the profile.
  #[must_use]
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Standard => "standard",
      Self::Strict => "strict",
    }
  }
}

impl std::fmt::Display for SandboxProfile {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

/// Root MCP-section configuration loaded from a unified
/// `ferridriver.{toml,yaml,json}` file under the `[mcp]` table.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpConfig {
  /// MCP server metadata.
  pub server: ServerConfig,
  /// Browser launch and instance configuration.
  pub browser: BrowserConfig,
  /// Execution sandbox profile (`"standard"` default, or `"strict"`).
  pub sandbox: Option<SandboxProfile>,
  /// Seconds a headless browser this server launched may go unused before it is closed: an hour
  /// by default, `0` for never. One with a window stays open, since somebody may be using it.
  #[serde(alias = "browser_idle_timeout_secs")]
  pub browser_idle_timeout_secs: Option<u64>,
  /// Hide host filesystem paths from MCP server instructions and direct
  /// callers to fetch outputs exclusively via `artifact://` resource URIs.
  #[serde(alias = "remote_artifacts")]
  pub remote_artifacts: Option<bool>,
  /// Wrap untrusted page outputs (`snapshot`, `search_page`, `webmcp_call`)
  /// in `<untrusted-page-content origin="...">...</untrusted-page-content>`
  /// boundary tags. Defaults to `true` under `sandbox = "strict"`, `false`
  /// otherwise.
  #[serde(alias = "frame_untrusted")]
  pub frame_untrusted: Option<bool>,
  /// Require explicit single-use confirmation tokens before invoking a
  /// `WebMCP` tool annotated with `consequential = true`. Defaults to `true`
  /// under `sandbox = "strict"`, `false` otherwise.
  #[serde(alias = "confirm_consequential")]
  pub confirm_consequential: Option<bool>,
  /// When `true`, consequential confirmation challenges never echo
  /// `confirmationToken` back into the LLM's `CallToolResult` (approvals must
  /// be delivered out-of-band). Defaults to `false`.
  #[serde(alias = "confirm_out_of_band_only")]
  pub confirm_out_of_band_only: Option<bool>,
  /// Enable the opt-in interactive `annotate` MCP tool for live visual UI
  /// annotation (`collect`, `enable`, `disable`, `verify`, `clear`).
  pub annotate: Option<bool>,
  /// Explicit annotation surface mode (`disabled`, `local`, `remote`, `hybrid`).
  /// When set, takes precedence over the boolean `annotate` flag and allows
  /// headless + `strict` sandbox cloud sessions to use `remote` annotation.
  #[serde(alias = "annotate_mode")]
  pub annotate_mode: Option<AnnotationMode>,

  // -- runtime fields (not deserialized) --
  /// Cached command outputs (populated at runtime).
  #[serde(skip)]
  command_cache: CommandCache,
  /// Pre-built combined instructions string.
  #[serde(skip)]
  instructions_cache: std::sync::OnceLock<String>,
}

pub use ferridriver::backend::BackendKind as BackendChoice;

/// Surface mode for live visual UI annotation in `ferridriver-mcp`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnnotationMode {
  /// Disabled (minimal 14-tool MCP schema).
  Disabled,
  /// Local headed Chromium in-page HUD + loopback discovery/event bridge.
  #[default]
  Local,
  /// External/remote viewer surface (compatible with headless + `--sandbox strict`
  /// + `--remote-artifacts`; no local GUI launch or `0600` loopback files).
  Remote,
  /// Supports both remote viewer surfaces (when attached) and local headed HUD.
  Hybrid,
}

impl AnnotationMode {
  /// Returns `true` when the `annotate` MCP tool should be advertised.
  #[must_use]
  pub const fn is_enabled(self) -> bool {
    !matches!(self, Self::Disabled)
  }

  /// Returns `true` when external/remote viewer surfaces are permitted.
  #[must_use]
  pub const fn allows_remote(self) -> bool {
    matches!(self, Self::Remote | Self::Hybrid)
  }

  /// Returns `true` when local headed in-page HUD injection is permitted.
  #[must_use]
  pub const fn allows_local_hud(self) -> bool {
    matches!(self, Self::Local | Self::Hybrid)
  }
}

/// MCP server metadata configuration.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ServerConfig {
  /// Server name for MCP `get_info` (default: "ferridriver").
  pub name: Option<String>,
  /// Full override of server instructions. If set, replaces the default instructions entirely.
  pub instructions: Option<String>,
  /// Additional instructions appended to the default ferridriver instructions.
  /// Ignored if `instructions` is set.
  #[serde(alias = "extra_instructions")]
  pub extra_instructions: Option<String>,
  /// How long to let work an action triggered settle before the snapshot
  /// that follows it, in milliseconds. `0` disables the wait.
  ///
  /// An action returns as soon as the click lands, but what the caller
  /// wants to see is the page the click produced: the fetch it kicked
  /// off, the re-render that followed. Without this the snapshot catches
  /// the page mid-flight and the agent's next decision is made against a
  /// state that no longer exists.
  #[serde(alias = "settle_timeout_ms")]
  pub settle_timeout_ms: Option<u64>,
}

/// Browser launch and per-instance configuration.
///
/// Keys are camelCase on the wire, matching every other section; the
/// `snake_case` spellings this section used to require are accepted as
/// aliases so existing files keep working.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BrowserConfig {
  pub browser: Option<ferridriver::options::BrowserKind>,
  /// Browser backend protocol (`cdp`, `bidi`, `webkit`, `webdriver`, or `cdp-pipe` / `cdp-ws`).
  #[serde(alias = "protocol")]
  pub backend: Option<BackendChoice>,
  /// CDP wire transport (`pipe` or `ws`). Ignored when unset; rejected on non-CDP backends.
  pub transport: Option<ferridriver::options::ChromiumTransport>,
  /// Run browsers in headless mode.
  pub headless: Option<bool>,
  /// Path to the browser executable.
  #[serde(alias = "executable_path")]
  pub executable_path: Option<String>,
  /// Viewport emulated on pages this server opens.
  ///
  /// Falls back to the top-level `[browser].viewport`, then to
  /// Playwright's 1280x720. `null` opts out of viewport emulation
  /// entirely.
  #[serde(default, deserialize_with = "crate::browser::written_viewport")]
  pub viewport: Option<crate::browser::ViewportOverride>,
  /// A device from Playwright's registry, named as `use.device` names it
  /// (`"iPhone 15"`): the pages this server opens get its viewport,
  /// screen, user agent, scale factor and mobile and touch flags. A key
  /// below, or `viewport`, set beside it wins over what the device says.
  pub device: Option<String>,
  /// Device pixel ratio of the pages this server opens.
  pub device_scale_factor: Option<f64>,
  /// Whether those pages lay out as on a phone: the meta viewport tag is
  /// honoured. Firefox has no such mode.
  pub is_mobile: Option<bool>,
  /// Whether those pages get touch events.
  pub has_touch: Option<bool>,
  /// The user agent those pages send and report.
  pub user_agent: Option<String>,
  /// Base browser arguments applied to ALL instances.
  #[serde(alias = "chrome_args")]
  pub chrome_args: Vec<String>,
  /// Profile directory every instance launches with unless it names its
  /// own. Without one, each launch gets a throwaway profile, so logins
  /// do not survive a server restart and an external browser manager
  /// can never find the process again.
  #[serde(alias = "user_data_dir")]
  pub user_data_dir: Option<String>,
  /// Environment variables for every browser process.
  pub env: BTreeMap<String, String>,
  /// Proxy applied to every instance.
  pub proxy: Option<ProxyConfig>,
  /// Built-in switches to drop for every instance.
  #[serde(alias = "ignore_default_args")]
  pub ignore_default_args: Option<IgnoreDefaultArgsConfig>,
  /// Command producing per-instance browser args. A bare string is a
  /// shell line (with `${INSTANCE}` safely quoted); an argv array or a
  /// full spec object avoids the shell entirely and can set `timeoutMs`
  /// / `output`.
  #[serde(alias = "instance_args_command")]
  pub instance_args_command: Option<CommandSpec>,
  /// Command discovering a running browser for an instance. Output: a
  /// `ws(s)://` URL (plain text, a JSON array, or an object with
  /// `wsEndpoint` / `webSocketDebuggerUrl` / `url`).
  #[serde(alias = "instance_discover_command")]
  pub instance_discover_command: Option<CommandSpec>,
  /// Cache TTL in seconds for command outputs (default: 300).
  #[serde(alias = "command_cache_ttl")]
  pub command_cache_ttl: Option<u64>,
  /// Static per-instance overrides (keyed by instance name).
  pub instances: FxHashMap<String, InstanceConfig>,
  /// Defaults for instances not listed in `instances`.
  #[serde(alias = "default_instance")]
  pub default_instance: Option<InstanceConfig>,
  /// Browser navigation egress policy (`[mcp.browser.policy]`), overriding
  /// top-level `[browser.policy]` when set.
  pub policy: Option<crate::navigation::NavigationPolicyConfig>,
  /// The top-level `[browser]` registry, copied in when the document is
  /// resolved so this section can fall back to it. Not a user-writable key
  /// here: it is declared once at the top level.
  #[serde(skip)]
  pub global_browser: Option<crate::browser::BrowserSectionConfig>,
}

impl McpConfig {
  #[must_use]
  pub fn browser_idle_timeout(&self) -> Option<Duration> {
    let secs = self.browser_idle_timeout_secs.unwrap_or(60 * 60);
    (secs > 0).then(|| Duration::from_secs(secs))
  }

  /// The viewport pages opened by this server are emulated with.
  ///
  /// `[mcp.browser].viewport` first, then the top-level
  /// `[browser].viewport`, then Playwright's default. `None` is
  /// returned only for an explicit `viewport: null`, which is the one
  /// way to ask for no emulation at all.
  #[must_use]
  pub fn viewport(&self) -> Option<crate::browser::ViewportConfig> {
    self.written_viewport().map_or_else(
      || Some(crate::browser::ViewportConfig::default()),
      ViewportOverride::size,
    )
  }

  fn written_viewport(&self) -> Option<&ViewportOverride> {
    self
      .browser
      .viewport
      .as_ref()
      .or_else(|| self.browser.global_browser.as_ref().and_then(|g| g.viewport.as_ref()))
  }

  /// Whether pages on the screen fill a real window rather than have [`Self::viewport`] emulated
  /// in it: when no size is asked for, so that whoever watches can resize it.
  #[must_use]
  pub fn pages_fill_window(&self) -> bool {
    let section = &self.browser;
    matches!(self.written_viewport(), None | Some(ViewportOverride::Window))
      && section.device.is_none()
      && section.device_scale_factor.is_none()
      && section.is_mobile.is_none()
      && section.has_touch.is_none()
  }

  /// The options of the contexts this server opens pages in, when the
  /// section names a device or a context option beside the viewport, which
  /// [`Self::viewport`] carries alone.
  ///
  /// The section's own `viewport` wins over the device's, and the device's
  /// over the top-level `[browser].viewport`.
  ///
  /// # Errors
  ///
  /// Names a device the registry does not have.
  pub fn context_options(&self) -> Result<Option<ferridriver::options::BrowserContextOptions>, String> {
    let section = &self.browser;
    let device = match section.device.as_deref() {
      Some(name) => Some(ferridriver::devices::get(name).ok_or_else(|| {
        format!("unknown device '{name}': name one of Playwright's devices, as `use.device` takes it")
      })?),
      None => None,
    };
    let navigation_policy = self.navigation_policy();
    if device.is_none()
      && section.device_scale_factor.is_none()
      && section.is_mobile.is_none()
      && section.has_touch.is_none()
      && section.user_agent.is_none()
      && navigation_policy.is_none()
      && !matches!(self.written_viewport(), Some(ViewportOverride::Maximized))
    {
      return Ok(None);
    }
    let viewport = match (&section.viewport, device) {
      (Some(written), _) => written.option(),
      (None, Some(device)) => ferridriver::options::ViewportOption::Size {
        width: device.viewport.width,
        height: device.viewport.height,
      },
      (None, None) => match self.written_viewport() {
        Some(written) => written.option(),
        None if section.is_mobile.is_none() && section.device_scale_factor.is_none() && section.has_touch.is_none() => {
          ferridriver::options::ViewportOption::Default
        },
        None => ViewportOverride::Size(crate::browser::ViewportConfig::default()).option(),
      },
    };
    Ok(Some(ferridriver::options::BrowserContextOptions {
      viewport,
      screen: device
        .and_then(|device| device.screen)
        .map(|screen| ferridriver::options::ViewportSize {
          width: screen.width,
          height: screen.height,
        }),
      device_scale_factor: section
        .device_scale_factor
        .or_else(|| device.map(|device| device.device_scale_factor)),
      is_mobile: section.is_mobile.or_else(|| device.map(|device| device.is_mobile)),
      has_touch: section.has_touch.or_else(|| device.map(|device| device.has_touch)),
      user_agent: section
        .user_agent
        .clone()
        .or_else(|| device.map(|device| device.user_agent.to_string())),
      navigation_policy,
      ..Default::default()
    }))
  }

  #[must_use]
  pub fn browser_choices(&self) -> (Option<ferridriver::options::BrowserKind>, Option<BackendKind>) {
    let global = self.browser.global_browser.as_ref();
    let browser = self.browser.browser.or_else(|| global.and_then(|g| g.browser));
    let backend = self.browser.backend.or_else(|| {
      self
        .browser
        .browser
        .is_none()
        .then(|| global.and_then(|g| g.backend))
        .flatten()
    });
    (browser, backend)
  }

  #[must_use]
  pub fn transport(&self) -> Option<ferridriver::options::ChromiumTransport> {
    let global = self.browser.global_browser.as_ref();
    self.browser.transport.or_else(|| {
      self
        .browser
        .browser
        .is_none()
        .then(|| global.and_then(|g| g.transport))
        .flatten()
    })
  }

  /// # Errors
  /// Rejects a browser and protocol combination that cannot run together.
  pub fn browser_selection(&self) -> ferridriver::error::Result<ferridriver::options::BrowserSelection> {
    let (browser, backend) = self.browser_choices();
    ferridriver::options::BrowserSelection::resolve_with_transport(browser, backend, self.transport())
  }

  #[must_use]
  pub fn backend_kind(&self) -> BackendKind {
    let (browser, backend) = self.browser_choices();
    let base = backend.unwrap_or_else(|| {
      browser
        .unwrap_or(ferridriver::options::BrowserKind::Chromium)
        .default_backend()
    });
    base.with_transport(self.transport()).unwrap_or(base)
  }

  /// Whether headless mode is enabled (defaults to true).
  #[must_use]
  pub fn headless(&self) -> bool {
    self
      .browser
      .headless
      .or_else(|| self.browser.global_browser.as_ref().and_then(|g| g.headless))
      .unwrap_or(true)
  }

  /// Cache TTL for command outputs.
  fn cache_ttl(&self) -> Duration {
    self
      .browser
      .command_cache_ttl
      .map_or(DEFAULT_CACHE_TTL, Duration::from_secs)
  }

  /// Base browser args applied to every instance.
  #[must_use]
  pub fn chrome_args(&self) -> Vec<String> {
    self.browser.chrome_args.clone()
  }

  /// The section-wide launch settings, before per-instance overrides.
  ///
  /// `instance` is the name `${INSTANCE}` expands to in the section's own
  /// paths. It must be the instance actually being launched, not a fixed
  /// `"default"`: a section-level `userDataDir = "~/p/${INSTANCE}"` then
  /// resolved to `~/p/default` for every instance, so two instances
  /// launched Chrome against ONE profile directory — which Chrome
  /// refuses, and which loses whichever instance's cookies got there
  /// first.
  ///
  /// # Errors
  ///
  /// Returns an error when the section's browser and backend disagree.
  pub fn base_overrides(&self, instance: &str) -> Result<InstanceOverrides, String> {
    let selection = self.browser_selection().map_err(|error| error.to_string())?;
    instance_overrides_from(
      &InstanceConfig {
        browser: Some(selection.browser),
        args: self.browser.chrome_args.clone(),
        user_data_dir: self.browser.user_data_dir.clone(),
        executable_path: self.browser.executable_path.clone(),
        headless: self
          .browser
          .headless
          .or_else(|| self.browser.global_browser.as_ref().and_then(|g| g.headless)),
        backend: Some(selection.backend),
        env: self.browser.env.clone(),
        proxy: self.browser.proxy.clone(),
        ignore_default_args: self.browser.ignore_default_args.clone(),
        ..Default::default()
      },
      instance,
      self.backend_kind(),
    )
  }

  /// Instance names this config defines, for session-key resolution and
  /// diagnostics.
  #[must_use]
  pub fn instance_names(&self) -> Vec<String> {
    self.routing().declared_names().into_iter().map(str::to_owned).collect()
  }

  fn routing(&self) -> RoutingView<'_> {
    RoutingView {
      browser: self.browser.browser,
      global: self.browser.global_browser.as_ref(),
      instances: &self.browser.instances,
      default_instance: self.browser.default_instance.as_ref(),
      args_command: self.browser.instance_args_command.as_ref(),
      discover_command: self.browser.instance_discover_command.as_ref(),
      cache: &self.command_cache,
      cache_ttl: self.cache_ttl(),
      backend: self.backend_kind(),
    }
  }

  /// # Errors
  /// Rejects invalid or unknown instance names before applying caller overrides.
  pub fn instance_settings(&self, instance: &str) -> Result<InstanceConfig, String> {
    crate::browser::validate_instance_name(instance)?;
    let routing = self.routing();
    routing.reject_unknown_instance(instance)?;
    Ok(routing.config_for(instance).cloned().unwrap_or_default())
  }

  /// Every launch setting for `instance`: section defaults, the
  /// instance's own overrides, then whatever the args command adds.
  ///
  /// # Errors
  ///
  /// Returns an error when the instance name is unusable or its args
  /// command hard-fails. The launch is
  /// aborted rather than started against an unconfigured environment.
  pub fn instance_overrides(&self, instance: &str) -> Result<InstanceOverrides, String> {
    let mut merged = self.base_overrides(instance)?;
    let per_instance = self.routing().overrides_for(instance)?;
    // The section's proxy was lowered for the section's browser; an
    // instance running another engine spells the switch its own way.
    let section_backend = merged.backend;
    let instance_backend = per_instance.backend.or_else(|| {
      per_instance
        .kind
        .map(ferridriver::options::BrowserKind::default_backend)
    });
    if let (Some(proxy), Some(from), Some(to)) = (&self.browser.proxy, section_backend, instance_backend)
      && from != to
      && per_instance.launched_proxy.is_none()
    {
      let lowered = crate::browser::proxy_launch_flags(&proxy.server, proxy.bypass.as_deref(), from);
      merged.args.retain(|arg| !lowered.contains(arg));
      merged.args.extend(crate::browser::proxy_launch_flags(
        &proxy.server,
        proxy.bypass.as_deref(),
        to,
      ));
    }

    merged.kind = per_instance
      .kind
      .or_else(|| merged.kind.filter(|_| per_instance.backend.is_none()));
    merged.args.extend(per_instance.args);
    if per_instance.user_data_dir.is_some() {
      merged.user_data_dir = per_instance.user_data_dir;
    }
    if per_instance.executable_path.is_some() {
      merged.executable_path = per_instance.executable_path;
    }
    if per_instance.headless.is_some() {
      merged.headless = per_instance.headless;
    }
    if per_instance.backend.is_some() {
      merged.backend = per_instance.backend;
    }
    if per_instance.ignore_default_args.is_some() {
      merged.ignore_default_args = per_instance.ignore_default_args;
    }
    if per_instance.launched_proxy.is_some() {
      merged.launched_proxy = per_instance.launched_proxy;
    }
    merged.env.extend(per_instance.env);
    Ok(merged)
  }

  /// Check that an instance can be started, before a browser is
  /// launched for it.
  ///
  /// # Errors
  ///
  /// Returns an actionable message when the name is not a usable
  /// instance.
  pub fn instance_health(&self, instance: &str) -> Result<(), String> {
    self.routing().health(instance)
  }

  /// Resolve a `ConnectMode` for `instance`: static `connect_url`, then
  /// profile discovery, then the discover command.
  #[must_use]
  pub fn resolve_instance(&self, instance: &str) -> Option<ConnectMode> {
    self.routing().resolve_connect(instance)
  }

  /// MCP server display name from config or the default.
  #[must_use]
  pub fn server_name(&self) -> &str {
    self.server.name.as_deref().unwrap_or(DEFAULT_SERVER_NAME)
  }

  /// Active sandbox profile (`standard` by default).
  #[must_use]
  pub fn sandbox_profile(&self) -> SandboxProfile {
    self.sandbox.unwrap_or_default()
  }

  /// Whether the strict MCP sandbox profile is active.
  #[must_use]
  pub fn strict_sandbox(&self) -> bool {
    self.sandbox_profile() == SandboxProfile::Strict
  }

  /// Whether remote-artifacts mode is active (host paths omitted from
  /// server instructions).
  #[must_use]
  pub fn remote_artifacts(&self) -> bool {
    self.remote_artifacts.unwrap_or(false)
  }

  /// Whether untrusted page outputs are wrapped in
  /// `<untrusted-page-content>` tags. Defaults to `true` when strict
  /// sandbox is active.
  #[must_use]
  pub fn frame_untrusted(&self) -> bool {
    self.frame_untrusted.unwrap_or_else(|| self.strict_sandbox())
  }

  /// Whether `WebMCP` tools annotated `consequential = true` require explicit
  /// single-use confirmation before execution. Defaults to `true` when strict
  /// sandbox is active.
  #[must_use]
  pub fn confirm_consequential(&self) -> bool {
    self.confirm_consequential.unwrap_or_else(|| self.strict_sandbox())
  }

  /// Whether consequential confirmation challenges omit `confirmationToken`
  /// from tool results so approvals must occur out-of-band.
  #[must_use]
  pub fn confirm_out_of_band_only(&self) -> bool {
    self.confirm_out_of_band_only.unwrap_or(false)
  }

  /// Effective browser navigation egress policy (`[mcp.browser.policy]`
  /// overriding `[browser.policy]`), or `None` when no policy is configured.
  #[must_use]
  pub fn navigation_policy(&self) -> Option<ferridriver::navigation_policy::NavigationPolicy> {
    self
      .browser
      .policy
      .as_ref()
      .or_else(|| self.browser.global_browser.as_ref().and_then(|g| g.policy.as_ref()))
      .map(crate::navigation::NavigationPolicyConfig::to_policy)
  }

  /// Resolve final server instructions, blending defaults with
  /// config-provided overrides or extras.
  pub fn server_instructions<'a>(&'a self, defaults: &str) -> &'a str {
    self.instructions_cache.get_or_init(|| {
      if let Some(ref full) = self.server.instructions {
        return full.clone();
      }
      match &self.server.extra_instructions {
        Some(extra) => format!("{defaults}\n\n{extra}"),
        None => defaults.to_string(),
      }
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const TEST_DEFAULTS: &str = "Browser automation via the Model Context Protocol.";

  /// See `browser::tests::port_guard`: ephemeral-port reuse across
  /// parallel tests makes a "this port is dead" assertion flaky.
  static PORT_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

  fn port_guard() -> std::sync::MutexGuard<'static, ()> {
    PORT_GUARD.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  fn spec(json: &str) -> CommandSpec {
    serde_json::from_str(json).expect("spec")
  }

  #[test]
  fn section_browser_replaces_global_protocol_but_explicit_conflicts_fail() {
    use ferridriver::options::BrowserKind;
    let mut config = McpConfig::default();
    config.browser.global_browser = Some(crate::browser::BrowserSectionConfig {
      browser: Some(BrowserKind::Chromium),
      backend: Some(BackendKind::CdpPipe),
      ..Default::default()
    });
    config.browser.browser = Some(BrowserKind::Firefox);
    let selection = config.browser_selection().unwrap();
    assert_eq!(selection.browser, BrowserKind::Firefox);
    assert_eq!(selection.backend, BackendKind::Juggler);
    let overrides = config.base_overrides("default").unwrap();
    assert_eq!(overrides.kind, Some(BrowserKind::Firefox));
    assert_eq!(overrides.backend, Some(BackendKind::Juggler));
    config.browser.backend = Some(BackendKind::CdpPipe);
    assert!(config.browser_selection().is_err());
    assert!(config.base_overrides("default").is_err());
  }

  /// A section proxy reaches an instance on another engine in that
  /// engine's own switch: `WebKit` refuses Chromium's `--proxy-server`.
  #[test]
  fn a_section_proxy_is_lowered_for_the_instance_s_engine() {
    use ferridriver::options::BrowserKind;
    let mut config = McpConfig::default();
    config.browser.proxy = Some(crate::browser::ProxyConfig {
      server: "http://127.0.0.1:3128".to_string(),
      bypass: None,
      username: Some("acme".to_string()),
      password: Some("secret".to_string()),
    });
    let mut instance = config.instance_settings("webkit").unwrap();
    instance.browser = Some(BrowserKind::WebKit);
    config.browser.instances.insert("webkit".to_string(), instance);
    let overrides = config.instance_overrides("webkit").unwrap();
    assert!(
      overrides.args.iter().all(|arg| !arg.starts_with("--proxy-server")),
      "{:?}",
      overrides.args
    );
    assert!(
      overrides.args.contains(&"--proxy=http://127.0.0.1:3128".to_string()),
      "{:?}",
      overrides.args
    );
    assert!(overrides.launched_proxy.is_some());
  }

  #[test]
  fn default_config_has_sane_defaults() {
    let config = McpConfig::default();
    assert_eq!(config.server_name(), "ferridriver");
    assert_eq!(config.server_instructions(TEST_DEFAULTS), TEST_DEFAULTS);
    assert_eq!(config.chrome_args(), [] as [String; 0]);
    assert_eq!(
      config.instance_overrides("dev").expect("overrides").args,
      [] as [String; 0]
    );
    assert!(config.resolve_instance("dev").is_none());
    assert_eq!(config.backend_kind(), BackendKind::CdpPipe);
    assert!(config.headless());
  }

  #[test]
  fn instance_protocol_replaces_an_inherited_browser_product() {
    use ferridriver::options::{BrowserKind, BrowserSelection};
    for (backend, browser) in [
      (BackendKind::Bidi, BrowserKind::Firefox),
      (BackendKind::WebKit, BrowserKind::WebKit),
    ] {
      let mut config = McpConfig::default();
      config.browser.browser = Some(BrowserKind::Chromium);
      config.browser.instances.insert(
        "target".into(),
        InstanceConfig {
          backend: Some(backend),
          ..Default::default()
        },
      );
      let overrides = config.instance_overrides("target").unwrap();
      let selected = BrowserSelection::resolve(overrides.kind, overrides.backend).unwrap();
      assert_eq!(selected.browser, browser);
      assert_eq!(selected.backend, backend);
    }
  }

  #[test]
  fn selecting_a_desktop_browser_preserves_the_callers_headless_default() {
    use ferridriver::options::BrowserKind;
    for browser in [BrowserKind::Chromium, BrowserKind::Firefox, BrowserKind::WebKit] {
      let mut config = McpConfig::default();
      config.browser.browser = Some(browser);
      assert_eq!(config.base_overrides("default").unwrap().headless, None);
      config.browser.headless = Some(true);
      assert_eq!(config.base_overrides("default").unwrap().headless, Some(true));
      config.browser.headless = Some(false);
      assert_eq!(config.base_overrides("default").unwrap().headless, Some(false));
    }
  }

  #[test]
  fn instructions_override() {
    let mut config = McpConfig::default();
    config.server.instructions = Some("Custom only".into());
    config.server.extra_instructions = Some("Should be ignored".into());
    assert_eq!(config.server_instructions(TEST_DEFAULTS), "Custom only");
  }

  #[test]
  fn extra_instructions_appended() {
    let mut config = McpConfig::default();
    config.server.extra_instructions = Some("Extra context here.".into());
    let instructions = config.server_instructions(TEST_DEFAULTS);
    assert!(instructions.starts_with(TEST_DEFAULTS));
    assert!(instructions.ends_with("Extra context here."));
  }

  #[test]
  fn backend_parsing() {
    let mut config = McpConfig::default();
    assert_eq!(config.backend_kind(), BackendKind::CdpPipe);
    config.browser.backend = Some(BackendChoice::CdpWs);
    assert_eq!(config.backend_kind(), BackendKind::CdpWs);
    config.browser.backend = Some(BackendChoice::Bidi);
    assert_eq!(config.backend_kind(), BackendKind::Bidi);
  }

  #[test]
  fn webkit_backend_is_selectable_on_every_platform() {
    let mut config = McpConfig::default();
    config.browser.backend = Some(BackendChoice::WebKit);
    // Playwright's WebKit build is cross-platform; the old macOS-only
    // arm turned this into a silent cdp-pipe run on Linux.
    assert_eq!(config.backend_kind(), BackendKind::WebKit);
  }

  #[test]
  fn unknown_backend_is_rejected_not_defaulted() {
    let err = BackendChoice::parse("chrom-pipe").expect_err("must reject");
    let msg = err.to_string();
    assert!(msg.contains("chrom-pipe"), "names the bad value: {msg}");
    assert!(msg.contains("cdp-pipe"), "lists valid values: {msg}");
  }

  #[test]
  fn websocket_legacy_name_deserializes_to_the_canonical_name() {
    let backend: BackendChoice = serde_json::from_str("\"cdp-raw\"").unwrap();
    assert_eq!(backend, BackendChoice::CdpWs);
    assert_eq!(serde_json::to_string(&backend).unwrap(), "\"cdp-ws\"");
  }

  #[test]
  fn protocol_and_transport_config_keys_resolve_cleanly() {
    let config: McpConfig = serde_json::from_value(serde_json::json!({
      "browser": { "protocol": "cdp", "transport": "ws" }
    }))
    .unwrap();
    assert_eq!(config.backend_kind(), BackendKind::CdpWs);
    assert_eq!(config.browser_selection().unwrap().backend, BackendKind::CdpWs);

    let bad: McpConfig = serde_json::from_value(serde_json::json!({
      "browser": { "browser": "firefox", "protocol": "bidi", "transport": "ws" }
    }))
    .unwrap();
    assert!(bad.browser_selection().is_err());
  }

  #[test]
  fn safari_instance_selects_its_driver_and_remote_protocol() {
    let config: McpConfig = serde_json::from_value(serde_json::json!({
      "browser": { "instances": {
        "safari": { "browser": "safari" },
        "remote-safari": { "browser": "safari", "connectUrl": "http://127.0.0.1:4444" }
      }}
    }))
    .unwrap();
    let launch = config.instance_overrides("safari").unwrap();
    assert_eq!(launch.kind, Some(ferridriver::options::BrowserKind::Safari));
    assert_eq!(launch.backend, Some(BackendKind::WebDriver));
    assert_eq!(launch.headless, Some(false));
    let Some(ConnectMode::WebDriver { browser_name, .. }) = config.resolve_instance("remote-safari") else {
      panic!("expected WebDriver negotiation");
    };
    assert_eq!(browser_name, "safari");
  }

  #[test]
  fn backend_wire_spellings_round_trip() {
    for name in BackendChoice::ALL {
      let parsed = BackendChoice::parse(name).expect("parse");
      assert_eq!(parsed.as_str(), *name);
      let json = serde_json::to_string(&parsed).expect("serialize");
      assert_eq!(json, format!("\"{name}\""), "serde spelling must match parse");
    }
  }

  #[test]
  fn section_defaults_flow_into_every_instance() {
    let mut config = McpConfig::default();
    config.browser.chrome_args = vec!["--base".into()];
    config.browser.user_data_dir = Some("/profiles/shared".into());
    config.browser.executable_path = Some("/bin/chrome".into());
    config.browser.headless = Some(true);
    config.browser.env.insert("SHARED".into(), "1".into());

    let o = config.instance_overrides("anything").expect("overrides");
    assert_eq!(o.args, ["--base"]);
    assert_eq!(o.user_data_dir.as_deref(), Some("/profiles/shared"));
    assert_eq!(o.executable_path.as_deref(), Some("/bin/chrome"));
    assert_eq!(o.headless, Some(true));
    assert_eq!(o.env.get("SHARED").map(String::as_str), Some("1"));
  }

  #[test]
  fn instance_overrides_beat_section_defaults() {
    let mut config = McpConfig::default();
    config.browser.chrome_args = vec!["--base".into()];
    config.browser.headless = Some(true);
    config.browser.user_data_dir = Some("/profiles/shared".into());
    config.browser.instances.insert(
      "staging".into(),
      InstanceConfig {
        args: vec!["--staging".into()],
        headless: Some(false),
        user_data_dir: Some("/profiles/${INSTANCE}".into()),
        backend: Some(BackendChoice::CdpWs),
        env: BTreeMap::from([("APP_ENV".to_string(), "staging".to_string())]),
        ..Default::default()
      },
    );

    let o = config.instance_overrides("staging").expect("overrides");
    assert_eq!(o.args, ["--base", "--staging"], "section args come first");
    assert_eq!(o.headless, Some(false));
    assert_eq!(o.user_data_dir.as_deref(), Some("/profiles/staging"));
    assert_eq!(o.backend, Some(BackendKind::CdpWs));
    assert_eq!(o.env.get("APP_ENV").map(String::as_str), Some("staging"));
  }

  #[test]
  fn default_instance_applies_to_unlisted_names() {
    let mut config = McpConfig::default();
    config.browser.default_instance = Some(InstanceConfig {
      args: vec!["--default-flag".into()],
      ..Default::default()
    });
    assert_eq!(
      config.instance_overrides("whatever").expect("overrides").args,
      ["--default-flag"]
    );
  }

  #[test]
  fn args_command_output_is_appended() {
    let mut config = McpConfig::default();
    config.browser.chrome_args = vec!["--base".into()];
    config.browser.instance_args_command = Some(spec(r#""echo --user-agent=Bot-${INSTANCE}""#));
    let o = config.instance_overrides("staging").expect("overrides");
    assert_eq!(o.args, ["--base", "--user-agent=Bot-staging"]);
  }

  #[test]
  fn args_command_failure_aborts_instead_of_launching_unconfigured() {
    let mut config = McpConfig::default();
    config.browser.instance_args_command = Some(spec(if cfg!(windows) {
      r#""echo bad 1>&2 & exit 2""#
    } else {
      r#""echo bad >&2; exit 2""#
    }));
    // Previously a warn-only path: the browser launched with no
    // environment mapping and the caller never knew.
    assert!(config.instance_overrides("default").is_err());
    let err = config.instance_health("default").expect_err("must fail");
    assert!(err.contains("<env>:<context>"), "{err}");
  }

  #[test]
  fn instance_name_from_a_session_key_cannot_inject_a_command() {
    let mut config = McpConfig::default();
    config.browser.instance_args_command = Some(spec(r#""echo --env ${INSTANCE}""#));
    // The name arrives from a caller-supplied session key.
    let err = config
      .instance_overrides("staging; touch /tmp/ferridriver-pwned")
      .expect_err("must reject");
    assert!(err.contains("only letters"), "{err}");
    assert!(
      !std::path::Path::new("/tmp/ferridriver-pwned").exists(),
      "command must not have run"
    );
  }

  #[test]
  fn instance_names_are_reported_sorted() {
    let mut config = McpConfig::default();
    config
      .browser
      .instances
      .insert("staging".into(), InstanceConfig::default());
    config.browser.instances.insert("dev".into(), InstanceConfig::default());
    assert_eq!(config.instance_names(), ["dev", "staging"]);
  }

  #[test]
  fn instances_of_the_top_level_registry_are_named_too() {
    let mut config = McpConfig::default();
    let mut global = crate::browser::BrowserSectionConfig::default();
    global.instances.insert("staging".into(), InstanceConfig::default());
    config.browser.global_browser = Some(global);
    config.browser.instances.insert("dev".into(), InstanceConfig::default());
    assert_eq!(config.instance_names(), ["dev", "staging"]);
  }

  #[test]
  fn static_connect_url_is_returned() {
    let mut config = McpConfig::default();
    config.browser.instances.insert(
      "remote".into(),
      InstanceConfig {
        connect_url: Some("ws://192.168.1.50:9222/devtools/browser/abc".into()),
        ..Default::default()
      },
    );
    assert!(matches!(
      config.resolve_instance("remote"),
      Some(ConnectMode::ConnectUrl(url)) if url.contains("192.168.1.50")
    ));
  }

  #[test]
  fn discover_command_returns_a_live_endpoint() {
    let _net = port_guard();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let mut config = McpConfig::default();
    config.browser.instance_discover_command =
      Some(spec(&format!(r#""echo ws://127.0.0.1:{port}/devtools/browser/abc""#)));
    assert!(matches!(
      config.resolve_instance("any"),
      Some(ConnectMode::ConnectUrl(url)) if url == format!("ws://127.0.0.1:{port}/devtools/browser/abc")
    ));
  }

  #[test]
  fn discover_command_rejects_a_dead_endpoint() {
    let _net = port_guard();
    let (_reservation, port) = crate::test_support::dead_endpoint().expect("reserve dead endpoint");
    let mut config = McpConfig::default();
    config.browser.instance_discover_command = Some(spec(&format!(r#""echo ws://127.0.0.1:{port}/x""#)));
    assert!(config.resolve_instance("any").is_none());
  }

  #[test]
  fn discover_command_ignores_non_ws_output() {
    let mut config = McpConfig::default();
    config.browser.instance_discover_command = Some(spec(r#""echo not-a-ws-url""#));
    assert!(config.resolve_instance("dev").is_none());
  }

  #[test]
  fn discover_command_failure_returns_none() {
    let mut config = McpConfig::default();
    config.browser.instance_discover_command = Some(spec(r#""false""#));
    assert!(config.resolve_instance("dev").is_none());
  }

  #[test]
  fn command_cache_ttl_respects_config() {
    let mut config = McpConfig::default();
    config.browser.command_cache_ttl = Some(60);
    assert_eq!(config.cache_ttl(), Duration::from_mins(1));
    config.browser.command_cache_ttl = None;
    assert_eq!(config.cache_ttl(), DEFAULT_CACHE_TTL);
  }

  #[test]
  fn resolution_uses_the_instance_not_the_composite_key() {
    let mut config = McpConfig::default();
    config.browser.instances.insert(
      "staging".into(),
      InstanceConfig {
        connect_url: Some("ws://staging-browser:9222".into()),
        args: vec!["--staging-flag".into()],
        ..Default::default()
      },
    );
    assert!(config.resolve_instance("staging").is_some());
    // A composite key is not an instance name (and `:` is not even a
    // legal character in one).
    assert!(config.resolve_instance("staging:admin").is_none());
    assert!(config.instance_overrides("staging:admin").is_err());
  }

  /// A config that says nothing about the viewport gets Playwright's,
  /// not "no viewport at all".
  ///
  /// The difference is invisible on a throwaway profile and decisive on
  /// a persistent one: with no emulation the page inherits the window
  /// Chrome restored from the profile's last run, so whatever size that
  /// browser was left at silently becomes every session's viewport.
  #[test]
  fn an_unwritten_viewport_is_playwrights_default() {
    let config = McpConfig::default();
    let viewport = config.viewport().expect("a default viewport");
    assert_eq!((viewport.width, viewport.height), (1280, 720));
  }

  #[test]
  fn the_top_level_browser_section_supplies_the_viewport() {
    let mut config = McpConfig::default();
    config.browser.global_browser = Some(crate::browser::BrowserSectionConfig {
      viewport: Some(crate::browser::ViewportOverride::Size(crate::browser::ViewportConfig {
        width: 1600,
        height: 900,
      })),
      ..Default::default()
    });
    let viewport = config.viewport().expect("the section's viewport");
    assert_eq!((viewport.width, viewport.height), (1600, 900));
  }

  #[test]
  fn the_mcp_section_wins_over_the_top_level_one() {
    let mut config = McpConfig::default();
    config.browser.global_browser = Some(crate::browser::BrowserSectionConfig {
      viewport: Some(crate::browser::ViewportOverride::Size(crate::browser::ViewportConfig {
        width: 1600,
        height: 900,
      })),
      ..Default::default()
    });
    config.browser.viewport = Some(crate::browser::ViewportOverride::Size(crate::browser::ViewportConfig {
      width: 800,
      height: 600,
    }));
    let viewport = config.viewport().expect("the mcp section's viewport");
    assert_eq!((viewport.width, viewport.height), (800, 600));
  }

  /// `viewport: null` is the one way to ask for no emulation, and it has
  /// to survive at either spelling — absent and explicitly-null are
  /// different answers.
  #[test]
  fn an_explicit_null_viewport_disables_emulation() {
    let mut config = McpConfig::default();
    config.browser.viewport = Some(crate::browser::ViewportOverride::Disabled);
    assert!(config.viewport().is_none());

    let mut config = McpConfig::default();
    config.browser.global_browser = Some(crate::browser::BrowserSectionConfig {
      viewport: Some(crate::browser::ViewportOverride::Disabled),
      ..Default::default()
    });
    assert!(config.viewport().is_none());
  }

  #[test]
  fn a_device_seeds_the_context_and_the_keys_beside_it_win() {
    let config: McpConfig = serde_json::from_value(serde_json::json!({
      "browser": { "device": "iPhone 15", "userAgent": "sashoush-agent" },
    }))
    .expect("parse");
    let device = ferridriver::devices::get("iPhone 15").expect("a vendored device");
    let options = config.context_options().expect("a known device").expect("options");
    assert_eq!(
      options.viewport,
      ferridriver::options::ViewportOption::Size {
        width: device.viewport.width,
        height: device.viewport.height,
      }
    );
    assert_eq!(options.device_scale_factor, Some(device.device_scale_factor));
    assert_eq!(options.is_mobile, Some(true));
    assert_eq!(options.has_touch, Some(true));
    assert_eq!(options.user_agent.as_deref(), Some("sashoush-agent"));
    assert_eq!(
      options.screen.map(|s| (s.width, s.height)),
      device.screen.map(|s| (s.width, s.height))
    );

    let mut sized = config;
    sized.browser.viewport = Some(crate::browser::ViewportOverride::Size(crate::browser::ViewportConfig {
      width: 500,
      height: 400,
    }));
    let options = sized.context_options().expect("known").expect("options");
    assert_eq!(
      options.viewport,
      ferridriver::options::ViewportOption::Size {
        width: 500,
        height: 400
      }
    );
  }

  #[test]
  fn context_options_alone_keep_the_section_viewport_and_a_bare_viewport_needs_none() {
    assert!(
      McpConfig::default()
        .context_options()
        .expect("nothing to resolve")
        .is_none()
    );
    let config: McpConfig =
      serde_json::from_value(serde_json::json!({ "browser": { "isMobile": true, "hasTouch": true } })).expect("parse");
    let options = config.context_options().expect("no device").expect("options");
    assert_eq!(
      options.viewport,
      ferridriver::options::ViewportOption::Size {
        width: 1280,
        height: 720
      }
    );
    assert_eq!((options.is_mobile, options.has_touch), (Some(true), Some(true)));
    assert_eq!(options.user_agent, None);
  }

  #[test]
  fn an_unknown_device_is_refused_by_name() {
    let config: McpConfig =
      serde_json::from_value(serde_json::json!({ "browser": { "device": "Nokia 3310" } })).expect("parse");
    assert!(config.context_options().unwrap_err().contains("'Nokia 3310'"));
  }

  #[test]
  fn a_written_null_viewport_parses_as_disabled_not_absent() {
    let config: McpConfig = serde_json::from_str(r#"{"browser": {"viewport": null}}"#).expect("parse");
    assert!(
      matches!(
        config.browser.viewport,
        Some(crate::browser::ViewportOverride::Disabled)
      ),
      "null must reach the field, not collapse into None"
    );
    assert!(config.viewport().is_none());
  }

  #[test]
  fn sandbox_remote_artifacts_and_untrusted_framing_defaults_and_overrides() {
    let default_cfg = McpConfig::default();
    assert_eq!(default_cfg.sandbox_profile(), SandboxProfile::Standard);
    assert!(!default_cfg.strict_sandbox());
    assert!(!default_cfg.remote_artifacts());
    assert!(!default_cfg.frame_untrusted());

    let strict_cfg: McpConfig = serde_json::from_value(serde_json::json!({
      "sandbox": "strict",
      "remoteArtifacts": true
    }))
    .expect("parse strict");
    assert_eq!(strict_cfg.sandbox_profile(), SandboxProfile::Strict);
    assert!(strict_cfg.strict_sandbox());
    assert!(strict_cfg.remote_artifacts());
    assert!(strict_cfg.frame_untrusted(), "strict enables framing by default");

    let strict_no_frame: McpConfig = serde_json::from_value(serde_json::json!({
      "sandbox": "strict",
      "frameUntrusted": false
    }))
    .expect("parse strict with framing disabled");
    assert!(strict_no_frame.strict_sandbox());
    assert!(!strict_no_frame.frame_untrusted());

    let snake_aliases: McpConfig = serde_json::from_value(serde_json::json!({
      "remote_artifacts": true,
      "frame_untrusted": true
    }))
    .expect("parse snake_case aliases");
    assert!(!snake_aliases.strict_sandbox());
    assert!(snake_aliases.remote_artifacts());
    assert!(snake_aliases.frame_untrusted());
  }
}
