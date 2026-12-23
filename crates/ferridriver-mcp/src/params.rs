//! MCP tool parameter types. Each struct maps to one tool's input schema.
//!
//! All tool params include a `session` field via `#[serde(flatten)]` on `SessionParam`.

use serde::Deserialize;

// Shared session parameter flattened into every tool's input schema.
#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SessionParam {
  #[schemars(
    description = "Session '<instance>:<context>' (default 'default'). Bare name without ':' targets 'default' instance."
  )]
  pub session: Option<String>,
}

impl SessionParam {
  /// Get the session string as `Option<&String>` for backward compat with `sess()`.
  #[must_use]
  pub fn as_opt(&self) -> Option<&String> {
    self.session.as_ref()
  }
}

/// The advertised schema for the `session` property alone.
#[must_use]
pub fn session_property_schema() -> Option<serde_json::Value> {
  let schema = serde_json::to_value(schemars::schema_for!(SessionParam)).ok()?;
  schema.get("properties")?.get("session").cloned()
}

// Navigation lifecycle milestone to await before returning.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WaitUntil {
  #[default]
  Commit,
  Load,
  DomContentLoaded,
  NetworkIdle,
  None,
}

impl From<WaitUntil> for ferridriver::options::LoadState {
  fn from(value: WaitUntil) -> Self {
    match value {
      // `none` promises "don't wait", and commit is the earliest point a
      // navigation can return from.
      WaitUntil::Commit | WaitUntil::None => Self::Commit,
      WaitUntil::Load => Self::Load,
      WaitUntil::DomContentLoaded => Self::DomContentLoaded,
      WaitUntil::NetworkIdle => Self::NetworkIdle,
    }
  }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct NavigateParams {
  #[schemars(description = "Target URL.")]
  pub url: String,
  #[schemars(description = "Wait milestone (default: commit).")]
  pub wait_until: Option<WaitUntil>,
  #[serde(flatten)]
  pub session: SessionParam,
}

// Screenshot image encoding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
  #[default]
  Png,
  #[serde(alias = "jpg")]
  Jpeg,
  Webp,
}

impl ImageFormat {
  /// The MIME type this format is served as.
  #[must_use]
  pub fn mime(self) -> &'static str {
    match self {
      Self::Png => "image/png",
      Self::Jpeg => "image/jpeg",
      Self::Webp => "image/webp",
    }
  }

  /// The file extension to persist a capture under.
  #[must_use]
  pub fn extension(self) -> &'static str {
    match self {
      Self::Png => "png",
      Self::Jpeg => "jpg",
      Self::Webp => "webp",
    }
  }
}

impl From<ImageFormat> for ferridriver::options::ScreenshotFormat {
  fn from(value: ImageFormat) -> Self {
    match value {
      ImageFormat::Png => Self::Png,
      ImageFormat::Jpeg => Self::Jpeg,
      ImageFormat::Webp => Self::Webp,
    }
  }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ScreenshotParams_ {
  #[schemars(description = "Image format (default: png).")]
  pub format: Option<ImageFormat>,
  #[schemars(
    description = "JPEG/WebP quality 0-100 (default: 80; ignored for png).",
    range(min = 0, max = 100)
  )]
  pub quality: Option<i64>,
  #[schemars(description = "Capture full scrollable page (default: false).")]
  pub full_page: Option<bool>,
  #[schemars(description = "CSS selector to screenshot a single element.")]
  pub selector: Option<String>,
  #[schemars(description = "Timeout in ms to wait for `selector` (default: 30000).")]
  pub timeout: Option<u64>,
  #[serde(flatten)]
  pub session: SessionParam,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EvaluateParams {
  #[schemars(description = "JavaScript expression evaluated in page context.")]
  pub expression: String,
  #[serde(flatten)]
  pub session: SessionParam,
}

// Output format for the `snapshot` tool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotFormat {
  #[default]
  Aria,
  Markdown,
  Structured,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SnapshotParams {
  #[serde(flatten)]
  pub session: SessionParam,
  #[schemars(description = "ARIA tree depth limit (-1 or omit for unlimited; 0 = root only).")]
  pub depth: Option<i32>,
  #[schemars(description = "Track key for incremental diffs on subsequent calls.")]
  pub track: Option<String>,
  #[schemars(description = "CSS selector to scope the snapshot to a subtree (e.g. 'main', '#form').")]
  pub selector: Option<String>,
  #[schemars(
    description = "Keep only interactive controls plus their containing headings/landmarks (default: false)."
  )]
  pub interactive_only: Option<bool>,
  #[schemars(description = "Max output characters before UTF-8-safe truncation (default: 32000).")]
  pub max_chars: Option<usize>,
  #[schemars(description = "Output format (default: aria).")]
  pub format: Option<SnapshotFormat>,
  #[schemars(
    description = "Strip visually hidden CSS prompt-injection text (default: true; enforced in strict sandbox)."
  )]
  #[serde(default)]
  pub strip_hidden_text: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchPageParams {
  #[schemars(description = "Text or regex pattern to search for.")]
  pub pattern: String,
  #[schemars(description = "Treat pattern as regex (default: false).")]
  pub regex: Option<bool>,
  #[schemars(description = "Case-sensitive search (default: false).")]
  pub case_sensitive: Option<bool>,
  #[schemars(description = "Surrounding context chars per match (default: 150).")]
  pub context_chars: Option<usize>,
  #[schemars(description = "CSS selector to limit search scope.")]
  pub selector: Option<String>,
  #[schemars(description = "Max matches to return (default: 25).")]
  pub max_results: Option<usize>,
  #[serde(flatten)]
  pub session: SessionParam,
}

// Tab, context, and browser lifecycle actions for `page`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PageAction {
  Back,
  Forward,
  Reload,
  New,
  Close,
  Select,
  List,
  Instances,
  Resize,
  CloseContext,
  CloseInstance,
  CloseBrowser,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PageParams {
  #[schemars(description = "Tab or session lifecycle action.")]
  pub action: PageAction,
  #[schemars(description = "URL for 'new' action.")]
  pub url: Option<String>,
  #[schemars(description = "Tab index for 'close' or 'select'.")]
  pub page_index: Option<usize>,
  #[schemars(description = "For 'new': a window of its own, still in the session, rather than a tab.")]
  #[serde(default)]
  pub new_window: bool,
  #[serde(flatten)]
  pub size: SizeParams,
  #[serde(flatten)]
  pub session: SessionParam,
}

// ── Inspect & Audit diagnostic param types ───────────────────────────────────

// Read-only observation modes for `inspect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InspectKind {
  Console,
  ConsoleDetail,
  Network,
  NetworkDetail,
  CaptureApi,
  TraceInsight,
  TraceInspect,
  Annotations,
}

// Active auditing, profiling, heap, and coverage modes for `audit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditKind {
  Audit,
  Accessibility,
  PageQuality,
  TraceStart,
  TraceStop,
  HeapSummary,
  HeapBaseline,
  HeapDiff,
  HeapQuery,
  CoverageStart,
  CoverageStop,
}

// Severity filter for the console feed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ConsoleLevel {
  Log,
  Warn,
  Error,
  Info,
  Debug,
  #[default]
  All,
}

impl ConsoleLevel {
  /// Whether a message of this `console.*` type (or `pageerror`) passes the filter.
  #[must_use]
  pub fn accepts(self, type_str: &str) -> bool {
    match self {
      Self::All => true,
      Self::Log => type_str == "log",
      Self::Warn => matches!(type_str, "warn" | "warning"),
      Self::Error => matches!(type_str, "error" | "pageerror"),
      Self::Info => type_str == "info",
      Self::Debug => type_str == "debug",
    }
  }
}

// Output format for diagnostic reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DiagFormat {
  #[default]
  #[serde(alias = "md")]
  Markdown,
  Json,
}

// Lighthouse scoring and Lantern throttling preset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AuditPreset {
  #[default]
  Mobile,
  Desktop,
}

impl From<AuditPreset> for ferridriver_perf::ScoringPreset {
  fn from(value: AuditPreset) -> Self {
    match value {
      AuditPreset::Mobile => Self::Mobile,
      AuditPreset::Desktop => Self::Desktop,
    }
  }
}

// Minimum axe-core accessibility violation impact level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MinImpact {
  Minor,
  Moderate,
  Serious,
  Critical,
}

impl From<MinImpact> for ferridriver::accessibility::AccessibilityImpact {
  fn from(value: MinImpact) -> Self {
    match value {
      MinImpact::Minor => Self::Minor,
      MinImpact::Moderate => Self::Moderate,
      MinImpact::Serious => Self::Serious,
      MinImpact::Critical => Self::Critical,
    }
  }
}

// Query mode for inspecting a cached V8 heap snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HeapQueryMode {
  #[serde(alias = "retaining-paths")]
  RetainingPaths,
  Dominators,
  Retainers,
  Object,
  #[serde(alias = "duplicate-strings")]
  DuplicateStrings,
  #[serde(alias = "detached-dom")]
  DetachedDom,
}

// Accept either a JSON string or an unsigned integer for `InspectParams::id`
// so callers can pass `id: "1234.5"`, `id: "3"`, or `id: 3` seamlessly.
fn deserialize_opt_string_or_u64<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
  D: serde::Deserializer<'de>,
{
  struct IdVisitor;

  impl<'de> serde::de::Visitor<'de> for IdVisitor {
    type Value = Option<String>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
      formatter.write_str("a string, non-negative integer, or null")
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
      Ok(None)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
      Ok(None)
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
      D: serde::Deserializer<'de>,
    {
      deserializer.deserialize_any(self)
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
      Ok(Some(v.to_string()))
    }

    fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
      Ok(Some(v))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
      Ok(Some(v.to_string()))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
    where
      E: serde::de::Error,
    {
      u64::try_from(v)
        .map(|n| Some(n.to_string()))
        .map_err(|_| E::custom("id must be non-negative"))
    }
  }

  deserializer.deserialize_option(IdVisitor)
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct InspectParams {
  #[serde(rename = "type")]
  #[schemars(description = "Read-only inspection mode.")]
  pub kind: InspectKind,
  #[schemars(description = "Console severity filter (default: all).")]
  #[serde(default)]
  pub level: Option<ConsoleLevel>,
  #[schemars(description = "Case-insensitive substring filter (URL, message, or action text).")]
  #[serde(default)]
  pub filter: Option<String>,
  #[schemars(description = "Network resource type filter (e.g. 'fetch', 'xhr', 'script').")]
  #[serde(default)]
  pub resource_type: Option<String>,
  #[schemars(description = "For network: return compact summary rows without headers.")]
  #[serde(default)]
  pub summary: Option<bool>,
  #[schemars(description = "Max entries to return (default: 50 logs, 30 waterfall/trace).")]
  #[serde(default)]
  pub limit: Option<usize>,
  #[schemars(description = "0-based pagination offset.")]
  #[serde(default)]
  pub offset: Option<usize>,
  #[schemars(description = "Entry ID for console_detail or network_detail.")]
  #[schemars(with = "Option<String>")]
  #[serde(default, deserialize_with = "deserialize_opt_string_or_u64")]
  pub id: Option<String>,
  #[schemars(description = "Numeric index alias for console_detail or network_detail.")]
  #[serde(default)]
  pub index: Option<usize>,
  #[schemars(description = "For trace_insight: insight key (e.g. 'RenderBlocking') or 'waterfall'.")]
  #[serde(default)]
  pub insight: Option<String>,
  #[schemars(description = "For trace_inspect: path to a recorded trace.zip archive or directory.")]
  #[serde(default)]
  pub trace_path: Option<String>,
  #[schemars(description = "For trace_inspect: list only failed actions and errors (default: false).")]
  #[serde(default)]
  pub errors_only: Option<bool>,
  #[schemars(description = "For capture_api: first-party origin URL (defaults to active page origin).")]
  #[serde(default)]
  pub origin: Option<String>,
  #[schemars(description = "For capture_api: treat same-site subdomains as first-party (default: true).")]
  #[serde(default)]
  pub include_subdomains: Option<bool>,
  #[schemars(description = "For capture_api: include third-party API hosts (default: false).")]
  #[serde(default)]
  pub allow_third_party: Option<bool>,
  #[schemars(description = "For capture_api: emit TypeScript replay script (with format='json', returns both).")]
  #[serde(default)]
  pub emit_script: Option<bool>,
  #[schemars(description = "Output format for trace_insight/trace_inspect/capture_api (default: markdown).")]
  #[serde(default)]
  pub format: Option<DiagFormat>,
  #[serde(flatten)]
  pub session: SessionParam,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AuditParams {
  #[serde(rename = "type")]
  #[schemars(description = "Active audit, profiling, heap, or coverage mode.")]
  pub kind: AuditKind,
  #[schemars(description = "Lighthouse/Lantern preset (default: mobile).")]
  #[serde(default)]
  pub preset: Option<AuditPreset>,
  #[schemars(description = "Reload page during capture (default: true for audit and auto_stop traces).")]
  #[serde(default)]
  pub reload: Option<bool>,
  #[schemars(description = "For trace_start: run 1-call trace + analysis and cache the report.")]
  #[serde(default)]
  pub auto_stop: Option<bool>,
  #[schemars(
    description = "Categories for audit ('performance', 'accessibility', 'best-practices', 'seo'), page_quality, or trace_start."
  )]
  #[serde(default)]
  pub categories: Option<Vec<String>>,
  #[schemars(description = "Collect JS/CSS coverage during audit or trace_start(auto_stop=true).")]
  #[serde(default)]
  pub include_coverage: Option<bool>,
  #[schemars(description = "Collect Blink CSS selector stats during audit or trace_start.")]
  #[serde(default)]
  pub include_selector_stats: Option<bool>,
  #[schemars(description = "For accessibility: CSS selectors to restrict axe-core scope.")]
  #[serde(default)]
  pub include: Option<Vec<String>>,
  #[schemars(description = "CSS selectors (accessibility) or audit IDs (page_quality) to exclude.")]
  #[serde(default)]
  pub exclude: Option<Vec<String>>,
  #[schemars(description = "For accessibility: axe-core rule tags (e.g. 'wcag2a', 'wcag2aa').")]
  #[serde(default)]
  pub tags: Option<Vec<String>>,
  #[schemars(description = "For accessibility: axe-core rule IDs to disable.")]
  #[serde(default)]
  pub disable_rules: Option<Vec<String>>,
  #[schemars(description = "For accessibility: minimum violation impact to report.")]
  #[serde(default)]
  pub min_impact: Option<MinImpact>,
  #[schemars(description = "For page_quality: restrict to these audit IDs.")]
  #[serde(default)]
  pub only: Option<Vec<String>>,
  #[schemars(description = "For heap_query: query mode (retaining_paths/dominators/retainers/object need node_id).")]
  #[serde(default)]
  pub query_mode: Option<HeapQueryMode>,
  #[schemars(description = "For heap_query: numeric V8 heap object ID.")]
  #[serde(default)]
  pub node_id: Option<u64>,
  #[schemars(description = "For heap_query: class name regex filter for object or detached_dom queries.")]
  #[serde(default)]
  pub class_name: Option<String>,
  #[schemars(description = "Max items/entries to return (default: 5 reports, 10 heap, 20 coverage).")]
  #[serde(default)]
  pub limit: Option<usize>,
  #[schemars(description = "Output format (default: markdown).")]
  #[serde(default)]
  pub format: Option<DiagFormat>,
  #[schemars(description = "Persist raw trace or JSON report artifact under artifacts_root.")]
  #[serde(default)]
  pub save: Option<bool>,
  #[serde(flatten)]
  pub session: SessionParam,
}

// Installed Chrome channel for auto-discovery.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ChromeChannel {
  #[default]
  Stable,
  Beta,
  Canary,
  Chromium,
}

impl ChromeChannel {
  /// The channel name the browser launcher expects.
  #[must_use]
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Stable => "stable",
      Self::Beta => "beta",
      Self::Canary => "canary",
      Self::Chromium => "chromium",
    }
  }
}

// Browser engine choice for runtime launch/switch via `connect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum BrowserChoice {
  Chromium,
  Firefox,
  Webkit,
  Lightpanda,
}

impl From<BrowserChoice> for ferridriver::options::BrowserKind {
  fn from(value: BrowserChoice) -> Self {
    match value {
      BrowserChoice::Chromium => Self::Chromium,
      BrowserChoice::Firefox => Self::Firefox,
      BrowserChoice::Webkit => Self::WebKit,
      BrowserChoice::Lightpanda => Self::Lightpanda,
    }
  }
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ConnectParams {
  #[schemars(
    description = "External Chrome DevTools debugger URL (ws:// or http://host:port/json/version). Use `open_url` for web pages."
  )]
  #[serde(default)]
  pub url: Option<String>,
  #[schemars(description = "Auto-discover a running Chrome via DevToolsActivePort (ignored if url is set).")]
  #[serde(default)]
  pub auto_discover: Option<bool>,
  #[schemars(description = "Chrome channel for auto-discovery (default: stable).")]
  #[serde(default)]
  pub channel: Option<ChromeChannel>,
  #[schemars(description = "Custom Chrome user data directory for auto-discovery.")]
  #[serde(default)]
  pub user_data_dir: Option<String>,
  #[schemars(description = "Browser engine to launch or switch to (default: keep current engine, or chromium).")]
  #[serde(default)]
  pub browser: Option<BrowserChoice>,
  #[schemars(
    description = "Launch headless (true) or visible headed window (false). Omit to keep current mode (or false when annotate: true)."
  )]
  #[serde(default)]
  pub headless: Option<bool>,
  #[schemars(
    description = "Web page URL (http/https) to open after launching/switching/attaching. Do not pass a CDP debugger URL."
  )]
  #[serde(default)]
  pub open_url: Option<String>,
  #[schemars(
    description = "Carry cookies, localStorage, and current URL across a browser/mode switch (default: true)."
  )]
  #[serde(default)]
  pub preserve_state: Option<bool>,
  #[schemars(
    description = "Enable the toggleable visual annotation HUD (Alt+Shift+A) on headed Chromium (default: false)."
  )]
  #[serde(default)]
  pub annotate: Option<bool>,
  #[serde(flatten)]
  pub size: SizeParams,
  #[serde(flatten)]
  pub session: SessionParam,
}

/// The size of a session's page, for the tools that open or resize one.
#[derive(Debug, Default, Clone, Deserialize, schemars::JsonSchema)]
pub struct SizeParams {
  #[schemars(
    description = "Page size: 'WIDTHxHEIGHT', 'phone', 'tablet', 'laptop', 'desktop', 'window' (a real window the page fills) or 'maximized'."
  )]
  #[serde(default)]
  pub viewport: Option<String>,
  #[schemars(description = "Playwright device to emulate, such as 'iPhone 15'.")]
  #[serde(default)]
  pub device: Option<String>,
}

// Routing target for `webmcp_call`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
pub enum WebMcpSource {
  #[serde(rename = "webmcp")]
  WebMcp,
  #[serde(rename = "devtools_3p", alias = "devtools-3p")]
  DevTools3p,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WebMcpToolsParams {
  #[schemars(description = "Timeout in ms (default: page default timeout).")]
  pub timeout: Option<u64>,
  #[serde(flatten)]
  pub session: SessionParam,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WebMcpCallParams {
  #[schemars(description = "Tool name from `webmcp_tools`.")]
  pub name: String,
  #[schemars(description = "JSON object matching the tool's input schema (default: {}).")]
  pub input: Option<serde_json::Map<String, serde_json::Value>>,
  #[schemars(description = "Frame name or URL when multiple frames register the same WebMCP tool.")]
  pub frame: Option<String>,
  #[schemars(description = "Force tool source (omit to try webmcp then devtools_3p).")]
  #[serde(default)]
  pub source: Option<WebMcpSource>,
  #[schemars(description = "Timeout in ms (default: page timeout; 0 = unlimited).")]
  pub timeout: Option<u64>,
  #[schemars(description = "Single-use confirmation token from a prior `confirmation_required` challenge.")]
  #[serde(default)]
  pub confirmation_token: Option<String>,
  #[serde(flatten)]
  pub session: SessionParam,
}
