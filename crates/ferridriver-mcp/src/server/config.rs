//! Configuration trait and defaults for [`crate::server::McpServer`].

use ferridriver::state::ConnectMode;
pub use ferridriver_config::mcp::AnnotationMode;

/// Trait for customizing the MCP server behavior.
///
/// Implement this to control chrome args, browser instance resolution,
/// server metadata, and pre-dispatch validation. The library stays generic --
/// any domain-specific concepts (environments, auth, etc.) belong in the
/// consumer's own `ServerHandler` wrapper.
pub trait McpServerConfig: Send + Sync + 'static {
  /// Root directory for the scripting artifacts used by `run_script`.
  ///
  /// All `fs` operations inside scripts (`readFile`, `writeFile`, `readdir`,
  /// `exists`) and all dynamic `import(...)` calls are constrained to this
  /// directory — traversal (`..`), absolute paths, and symlink escapes are
  /// rejected. The directory is created at server startup if it does not
  /// exist.
  ///
  /// Default: `./.ferridriver/scripts` relative to cwd. The dotfolder
  /// convention avoids colliding with the common `scripts/` directory most
  /// projects already use for build/CI tooling, and leaves room for sibling
  /// subdirectories (`.ferridriver/artifacts`, `.ferridriver/cache`, ...)
  /// without further namespace pollution.
  fn script_root(&self) -> std::path::PathBuf {
    std::path::PathBuf::from(".ferridriver/scripts")
  }

  /// Root directory for script output artifacts (screenshots, PDFs, traces,
  /// downloaded bodies). Exposed to scripts as the `artifacts` global.
  ///
  /// Kept separate from `script_root` so outputs don't pollute the source
  /// tree. Same artifacts rules apply. The directory is created at server
  /// startup if it does not exist.
  ///
  /// Default: `./.ferridriver/artifacts` relative to cwd.
  fn artifacts_root(&self) -> std::path::PathBuf {
    std::path::PathBuf::from(".ferridriver/artifacts")
  }

  /// Ceiling on the total size of [`Self::artifacts_root`], in bytes.
  ///
  /// A server that stays up for days accumulates screenshots and traces
  /// from calls whose results were read and forgotten. When set, each call
  /// that writes an artifact sweeps the directory back under the ceiling by
  /// deleting least-recently-modified files — never the ones it just wrote.
  ///
  /// Default: no ceiling.
  fn artifacts_max_bytes(&self) -> Option<u64> {
    None
  }

  /// Values that must not reach a caller verbatim, as `name -> value`.
  ///
  /// Every response the server renders — a returned value, a console line, a
  /// page URL, echoed code — has these replaced by `<secret>NAME</secret>`,
  /// and echoed code reads them from the environment instead. A convenience
  /// rather than a security boundary: only declared values are matched.
  ///
  /// Default: none, so nothing is redacted.
  fn secrets(&self) -> ferridriver::response::Secrets {
    ferridriver::response::Secrets::default()
  }

  /// Engine-level defaults (timeout, memory, console limits) for `run_script`.
  fn script_engine_config(&self) -> ferridriver_script::ScriptEngineConfig {
    ferridriver_script::ScriptEngineConfig::default()
  }

  /// Base Chrome arguments applied to ALL browser instances.
  ///
  /// Called once at server construction. Override to inject flags that
  /// apply globally (e.g. shared proxy settings).
  fn chrome_args(&self) -> Vec<String> {
    Vec::new()
  }

  /// Launch settings for a specific browser instance: extra arguments,
  /// profile directory, executable, headless, backend and environment.
  ///
  /// Called before launching a browser for the given instance name,
  /// which comes from the composite session key
  /// `"<instance>:<context>"`. Override to inject per-instance DNS
  /// resolver rules, a persistent profile, or an environment.
  ///
  /// # Errors
  ///
  /// Return `Err` to ABORT the launch (e.g. the instance name maps to no
  /// environment). Launching anyway would put the caller on a browser
  /// that looks configured and is not.
  fn instance_overrides(&self, _instance: &str) -> Result<ferridriver::options::InstanceOverrides, String> {
    Ok(ferridriver::options::InstanceOverrides::default())
  }

  /// Instance names this config defines, so a bare session key that
  /// names one selects that instance instead of being read as a context
  /// on `default`.
  fn instance_names(&self) -> Vec<String> {
    Vec::new()
  }

  /// Section-level launch settings, resolved WITHOUT running any
  /// operator command.
  ///
  /// Read once while the server is being constructed, which is a
  /// synchronous path on the async runtime — [`Self::instance_overrides`]
  /// may shell out for up to its command timeout and would stall the
  /// reactor before the server ever serves.
  fn base_overrides(&self) -> ferridriver::options::InstanceOverrides {
    ferridriver::options::InstanceOverrides::default()
  }

  /// Viewport emulated on the pages this server opens.
  ///
  /// Playwright's default (1280x720) rather than `None`: returning
  /// nothing here means no `Emulation.setDeviceMetricsOverride` at all,
  /// which is Playwright's `viewport: null`. On a persistent profile
  /// that leaves every page at whatever window bounds Chrome restored
  /// from the profile's last run, so one `--window-size` launch pins the
  /// size of every session afterwards. `None` stays reachable through an
  /// explicit `viewport: null`.
  fn default_viewport(&self) -> Option<ferridriver::options::ViewportConfig> {
    Some(ferridriver::options::ViewportConfig::default())
  }

  /// Whether a page on the screen fills a real window of [`Self::default_viewport`] rather than
  /// having that size emulated in it, so whoever watches can resize it.
  fn pages_fill_window(&self) -> bool {
    true
  }

  /// Options of the contexts this server opens pages in (a device's
  /// viewport, user agent, scale factor, mobile and touch flags), beyond
  /// the viewport [`Self::default_viewport`] gives. `None` leaves those
  /// contexts with the browser's own.
  fn default_context_options(&self) -> Option<ferridriver::options::BrowserContextOptions> {
    None
  }

  /// Resolve how to connect to a browser instance by name.
  ///
  /// Called before launching a new browser. If this returns `Some(ConnectMode)`,
  /// ferridriver connects to an existing browser instead of launching a new one.
  ///
  /// Use this to integrate with external browser managers:
  /// - Read a `DevToolsActivePort` file from a known profile directory
  /// - Query a service registry for running browser endpoints
  /// - Connect to a browser launched by another tool with debugging enabled
  ///
  /// The instance name comes from the session key (e.g. `"staging"` from `"staging:admin"`).
  /// Return `None` to fall through to the default behavior (launch a new browser).
  fn resolve_instance(&self, _instance: &str) -> Option<ConnectMode> {
    None
  }

  /// Validate that an instance can be started, before launching a browser.
  ///
  /// Called on the cold-start path with the instance parsed from the session
  /// key. Return `Err(message)` to abort with an actionable error instead of
  /// launching (e.g. the session key resolved to a bogus instance). Default
  /// allows everything.
  ///
  /// # Errors
  ///
  /// Returns `Err` with a user-facing message when `instance` must not be
  /// launched (surfaced as the tool error).
  fn instance_health(&self, _instance: &str) -> Result<(), String> {
    Ok(())
  }

  /// Server name for MCP `get_info`.
  fn server_name(&self) -> &str {
    DEFAULT_SERVER_NAME
  }

  /// Server instructions for MCP `get_info`.
  fn server_instructions(&self) -> &str {
    DEFAULT_INSTRUCTIONS
  }

  /// Milliseconds to let work an action triggered settle before the
  /// snapshot that follows. `0` disables the wait.
  fn settle_timeout_ms(&self) -> u64 {
    DEFAULT_SETTLE_TIMEOUT_MS
  }

  /// Whether the strict MCP sandbox profile is active (`--sandbox strict`).
  ///
  /// When `true`:
  /// - `run_script` `path` rejects paths outside `script_root`, `..`
  ///   components, and symlinks whose canonical target escapes `script_root`.
  /// - Scripting permissions are narrowed to reading `[script_root,
  ///   artifacts_root]`, writing `[artifacts_root]`, `run: false`, and an
  ///   empty `allow_env`.
  ///
  /// Default: `false` (standard mode) for backward compatibility.
  fn strict_sandbox(&self) -> bool {
    false
  }

  /// Whether this server is serving remote clients that cannot access host
  /// filesystem paths directly (`--remote-artifacts`).
  ///
  /// When `true`, server instructions omit host paths for `script_root` and
  /// `artifacts_root` and direct callers to fetch outputs exclusively via
  /// `artifact://` MCP resource URIs.
  ///
  /// Default: `false`.
  fn remote_artifacts(&self) -> bool {
    false
  }

  /// Whether untrusted page outputs (`snapshot`, `search_page`,
  /// `webmcp_call`) are wrapped in
  /// `<untrusted-page-content origin="...">...</untrusted-page-content>`
  /// boundary tags for structural prompt-injection defense.
  ///
  /// Default: mirrors [`Self::strict_sandbox`].
  fn frame_untrusted(&self) -> bool {
    self.strict_sandbox()
  }

  /// Optional browser navigation egress policy (`[browser.policy]` /
  /// `[mcp.browser.policy]`).
  ///
  /// When `Some`, `navigate` and `page(action="new")` validate target URLs
  /// against scheme, allow/deny host patterns, and private-network rules
  /// before the browser touches them.
  ///
  /// Default: `None` (unrestricted).
  fn navigation_policy(&self) -> Option<ferridriver::navigation_policy::NavigationPolicy> {
    None
  }

  /// How long a headless browser launched here may go unused before it is closed.
  fn browser_idle_timeout(&self) -> Option<std::time::Duration> {
    None
  }

  /// Origin-scoped secrets eligible for blind injection via `secrets.fill`
  /// inside `run_script`.
  ///
  /// Default: empty store.
  fn scoped_secrets(&self) -> std::sync::Arc<ferridriver::secret_fill::ScopedSecretStore> {
    std::sync::Arc::new(ferridriver::secret_fill::ScopedSecretStore::default())
  }

  /// Whether `WebMCP` tools annotated `consequential = true` require explicit
  /// confirmation via a single-use HMAC-bound `confirmation_token`.
  ///
  /// Default: mirrors [`Self::strict_sandbox`].
  fn confirm_consequential(&self) -> bool {
    self.strict_sandbox()
  }

  /// When `true`, consequential confirmation challenges never echo
  /// `confirmation_token` back into the LLM's `CallToolResult` (approvals must
  /// be delivered out-of-band).
  ///
  /// Default: `false`.
  fn confirm_out_of_band_only(&self) -> bool {
    false
  }

  /// Whether the interactive `annotate` MCP tool is enabled (`--annotate` /
  /// `--no-annotate` or `[mcp] annotate = true|false`).
  ///
  /// Default: `!self.strict_sandbox()` (enabled in standard mode = 15 tools;
  /// disabled in strict sandbox = 14 tools).
  fn annotate(&self) -> bool {
    !self.strict_sandbox()
  }

  /// Active visual annotation surface mode (`Disabled`, `Local`, `Remote`, or `Hybrid`).
  ///
  /// Default: [`AnnotationMode::Local`] when [`Self::annotate`] is `true`,
  /// otherwise [`AnnotationMode::Disabled`].
  fn annotation_mode(&self) -> AnnotationMode {
    if self.annotate() {
      AnnotationMode::Local
    } else {
      AnnotationMode::Disabled
    }
  }
}

/// Long enough for the fetch a click kicked off to land, short enough
/// that a polling page does not hold the tool open. Playwright's MCP
/// settles on the same number.
pub const DEFAULT_SETTLE_TIMEOUT_MS: u64 = 500;

/// Default server name for MCP `get_info`.
pub const DEFAULT_SERVER_NAME: &str = "ferridriver";

/// Default instructions embedded in the MCP server.
pub const DEFAULT_INSTRUCTIONS: &str = "\
Browser automation via Chrome DevTools Protocol.\n\
\n\
== WORKFLOW ==\n\
1. `navigate` or `connect` to open or attach to a browser session.\n\
2. `snapshot` for a compact accessibility tree (`[ref=eN]` handles, roles, text; use `selector`, \
`depth`, or `interactive_only=true` on large pages), or `search_page` / `screenshot` to inspect.\n\
3. Act with `run_script` (QuickJS JS/TS with `page`, `context`, `browser`, `request`, `args`, \
`vars`, `artifacts`, `secrets`, `tools.*`, and built-in `ferrimock`) for multi-step interactions, \
API calls, mocking, and structured extraction; use `evaluate` for quick in-page DOM reads; use \
`run_bdd` for Gherkin scenarios on the live session.\n\
4. Inspect or audit with `inspect` (read-only console, network, API capture, trace insights/inspection) and \
`audit` (Lighthouse performance, accessibility, page quality, trace recording, V8 heap, and coverage). Discover site \
and extension tools via `webmcp_tools` / `webmcp_call` and `ferridriver_extensions`.\n\
\n\
== SESSION KEYS & TABS ==\n\
Every tool accepts `session` (`'instance:context'`, default `'default'`). Keep one session for a \
task and pass its name on every call: a new name opens a new window. Instance selects the \
browser process/env; context isolates cookies/storage. A call on a session that is not open lists \
the ones that are. `vars` persist per session across \
`run_script` calls.\n\
Refs (`eN`) expire on DOM mutation or navigation — prefer locators (`page.getByRole`, \
`page.locator`) in scripts. Manage tabs, contexts, and browsers with `page` (`list`, `instances`, `select`, \
`new`, `close`, `back`, `forward`, `reload`, `close_context`, `close_instance`, `close_browser`). \
Switch browsers or headed/headless mode, or set `viewport`/`device`, at runtime via `connect`; \
change an open page with `page(action='resize')`, inspect live instances with \
`page(action='instances')`, and use `annotate` for live visual feedback (see `ferridriver://docs/annotate`). \
Newly opened tabs appear under `### Open tabs` and stay unfocused until selected.\n\
\n\
== SAFETY & DOCS ==\n\
Pass caller-controlled data via `run_script` `args`, never interpolated into `source`. Filesystem, \
subprocess, and env access follow the active sandbox profile.\n\
On-demand reference guides (MCP Resources, zero browser launch): `ferridriver://docs/scripting`, \
`ferridriver://docs/ferrimock`, `ferridriver://docs/bdd-steps`, and `ferridriver://docs/annotate`.";

/// Default config for standalone ferridriver (no customization).
pub struct DefaultConfig;
impl McpServerConfig for DefaultConfig {}
