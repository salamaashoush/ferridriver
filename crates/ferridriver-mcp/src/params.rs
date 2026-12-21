//! MCP tool parameter types. Each struct maps to one tool's input schema.
//!
//! All tool params include a `session` field via `#[serde(flatten)]` on `SessionParam`.

use serde::Deserialize;

/// Shared session parameter flattened into every tool's input schema.
/// Defines the `instance:context` key format in one place.
#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SessionParam {
  #[schemars(description = "Session key, format '<instance>:<context>' (e.g. 'staging:admin'). \
    The INSTANCE (before ':') selects the browser process and its DNS/proxy/flags; in environment \
    setups it is the environment name (dev|staging|prod) and decides which env's DNS the browser uses. \
    The CONTEXT (after ':') isolates cookies/storage within that browser (use one per user). \
    IMPORTANT: a value with NO ':' is treated as a context on the 'default' instance, NOT as an \
    instance -- so to act on an environment always pass '<env>:<context>' (e.g. 'staging:admin'), \
    never a bare 'staging'. Omit entirely only for the plain 'default:default' session.")]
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
///
/// Promoted extension tools honour `session` (it is stripped before their
/// declared schema is validated, then handed to the handler) but declare their
/// own input schema, so without this the routing key is invisible in
/// `tools/list` -- a caller reading the schema concludes the tool cannot be
/// pointed at a session and hand-rolls the interaction instead. Taken from
/// [`SessionParam`]'s own derive so both surfaces describe it identically.
#[must_use]
pub fn session_property_schema() -> Option<serde_json::Value> {
  let schema = serde_json::to_value(schemars::schema_for!(SessionParam)).ok()?;
  schema.get("properties")?.get("session").cloned()
}

/// How far a navigation should be awaited before the tool returns.
///
/// A closed set rather than a free `String` so the milestones reach the caller
/// through the tool's JSON schema instead of only its prose description.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WaitUntil {
  /// Return as soon as the navigation commits (default).
  #[default]
  Commit,
  /// Wait for the `load` event.
  Load,
  /// Wait for `DOMContentLoaded`.
  DomContentLoaded,
  /// Wait until the network has been idle.
  NetworkIdle,
  /// Do not wait for a lifecycle milestone — an alias for `commit`.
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
  #[schemars(
    description = "Navigation wait: `commit` (default, earliest navigation commit), `load`, `domcontentloaded`, `networkidle`, or `none` (same as commit)."
  )]
  pub wait_until: Option<WaitUntil>,
  #[serde(flatten)]
  pub session: SessionParam,
}

/// Encoding for a captured screenshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
  /// Lossless, the default.
  #[default]
  Png,
  /// Smaller, lossy; honors `quality`.
  #[serde(alias = "jpg")]
  Jpeg,
  /// WebP; honors `quality`.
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
  #[schemars(description = "Image format: 'png' (default, lossless), 'jpeg' (smaller, lossy), or 'webp'.")]
  pub format: Option<ImageFormat>,
  #[schemars(
    description = "Image quality for jpeg/webp. Ignored for png. Default: 80.",
    range(min = 0, max = 100)
  )]
  pub quality: Option<i64>,
  #[schemars(description = "Capture the full scrollable page, not just the viewport. Default: false.")]
  pub full_page: Option<bool>,
  #[schemars(description = "CSS selector to screenshot a specific element instead of the full page.")]
  pub selector: Option<String>,
  #[schemars(
    description = "Milliseconds to wait for `selector` to resolve before failing. Default: the \
    page's action timeout (30000). Lower it when you are probing whether an element exists — a \
    selector that matches nothing otherwise burns the full default before reporting."
  )]
  pub timeout: Option<u64>,
  #[serde(flatten)]
  pub session: SessionParam,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EvaluateParams {
  #[schemars(description = "JS expression.")]
  pub expression: String,
  #[serde(flatten)]
  pub session: SessionParam,
}

/// Output format for the `snapshot` tool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotFormat {
  /// Compact accessibility tree with `[ref=eN]` handles (default).
  #[default]
  Aria,
  /// Readable Markdown extraction of the page content.
  Markdown,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SnapshotParams {
  #[serde(flatten)]
  pub session: SessionParam,
  #[schemars(description = "Accessibility tree depth limit. -1 or omit for unlimited. 0 = root only.")]
  pub depth: Option<i32>,
  #[schemars(
    description = "Track key for incremental snapshots. When set, subsequent calls with the same key return only changed/new nodes."
  )]
  pub track: Option<String>,
  #[schemars(
    description = "CSS selector or landmark to scope the snapshot to (e.g. 'main', '#checkout-form', 'nav'). \
    Captures only the matching subtree and returns a helpful error if the selector does not match."
  )]
  pub selector: Option<String>,
  #[schemars(
    description = "When true, filter the accessibility snapshot to keep only interactive elements \
    (buttons, links, inputs, tabs, menus, dialogs, etc.) plus the headings and landmarks that \
    contain them. Reduces token usage on content-heavy pages. Default: false."
  )]
  pub interactive_only: Option<bool>,
  #[schemars(
    description = "Maximum characters to return before truncating safely at a UTF-8 char boundary \
    with a footer reporting omitted characters."
  )]
  pub max_chars: Option<usize>,
  #[schemars(
    description = "Output format: 'aria' (default, compact accessibility tree) or 'markdown' \
    (readable Markdown extraction of page content)."
  )]
  pub format: Option<SnapshotFormat>,
  #[schemars(
    description = "Strip visually hidden CSS prompt-injection nodes (display:none, visibility:hidden, \
    opacity:0, font-size:0, zero-area clip/clip-path, extreme negative offsets). Defaults to true \
    (always enforced under strict sandbox mode)."
  )]
  #[serde(default)]
  pub strip_hidden_text: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchPageParams {
  #[schemars(description = "Text or regex pattern to search for in page content.")]
  pub pattern: String,
  #[schemars(description = "Treat pattern as regex. Default: false.")]
  pub regex: Option<bool>,
  #[schemars(description = "Case-sensitive search. Default: false.")]
  pub case_sensitive: Option<bool>,
  #[schemars(description = "Characters of surrounding context per match. Default: 150.")]
  pub context_chars: Option<usize>,
  #[schemars(description = "CSS selector to limit search scope.")]
  pub selector: Option<String>,
  #[schemars(description = "Maximum matches to return. Default: 25.")]
  pub max_results: Option<usize>,
  #[serde(flatten)]
  pub session: SessionParam,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ExtractStructuredParams {
  #[schemars(description = "Optional CSS selector to scope table, markdown, and ARIA extraction \
    (e.g. 'main', 'article', '#pricing').")]
  #[serde(default)]
  pub selector: Option<String>,
  #[schemars(description = "Include parsed `<script type=\"application/ld+json\">` blocks. Default: true.")]
  #[serde(default)]
  pub include_json_ld: Option<bool>,
  #[schemars(description = "Include `<meta>` and OpenGraph (`og:*`) metadata. Default: true.")]
  #[serde(default)]
  pub include_meta: Option<bool>,
  #[schemars(description = "Include extracted HTML `<table>` structures. Default: true.")]
  #[serde(default)]
  pub include_tables: Option<bool>,
  #[schemars(description = "Include clean Markdown body extraction. Default: true.")]
  #[serde(default)]
  pub include_markdown: Option<bool>,
  #[schemars(
    description = "Maximum characters retained in `markdown` (and `ariaSummary` when enabled) \
    before UTF-8-safe truncation. Default: 32768."
  )]
  #[serde(default)]
  pub max_chars: Option<usize>,
  #[schemars(
    description = "Optional lightweight JSON Schema (`type`, `required`, `properties`, `items`) \
    to structurally validate the extracted payload, returning `schemaValid` and `schemaErrors`."
  )]
  #[serde(default)]
  pub schema: Option<serde_json::Value>,
  #[serde(flatten)]
  pub session: SessionParam,
}

/// Output format for the `capture_api` tool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CaptureApiFormat {
  /// Structured JSON `ApiManifest` (default).
  #[default]
  Json,
  /// Deterministic TypeScript Ferridriver `request` replay script.
  Ts,
  /// JSON object containing both `manifest` and `typescript`.
  Both,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct CaptureApiParams {
  #[schemars(description = "Primary first-party origin URL (e.g. 'https://app.example.com'). \
    Defaults to the active page's current origin.")]
  #[serde(default)]
  pub origin: Option<String>,
  #[schemars(description = "Include subdomains sharing the same site as first-party. Default: true.")]
  #[serde(default)]
  pub include_subdomains: Option<bool>,
  #[schemars(description = "Include third-party API hosts (analytics/telemetry remain filtered). Default: false.")]
  #[serde(default)]
  pub allow_third_party: Option<bool>,
  #[schemars(
    description = "Output format: 'json' (default, structured ApiManifest), 'ts' (TypeScript replay script), or 'both'."
  )]
  #[serde(default)]
  pub format: Option<CaptureApiFormat>,
  #[serde(flatten)]
  pub session: SessionParam,
}

// ── Consolidated param types ─────────────────────────────────────────────────

/// What `page` should do to the session's tabs, context, or browser.
///
/// Closed set so the ten actions — and which of them tear a browser down —
/// live in the tool's JSON schema rather than only in its description.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PageAction {
  /// Go back in the active tab's history.
  Back,
  /// Go forward in the active tab's history.
  Forward,
  /// Reload the active tab.
  Reload,
  /// Open a tab, optionally at `url`.
  New,
  /// Close the tab at `page_index`.
  Close,
  /// Switch to the tab at `page_index`; invalidates old refs.
  Select,
  /// List every session and its tabs.
  List,
  /// Close one session's context: its tabs, cookies and storage.
  CloseContext,
  /// Close one browser process and its contexts, leaving other instances up.
  CloseInstance,
  /// Close every browser this server launched.
  CloseBrowser,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PageParams {
  #[schemars(
    description = "Action: back, forward, reload, new, close, select, list, close_context, close_instance, close_browser."
  )]
  pub action: PageAction,
  #[schemars(description = "URL for 'new' action.")]
  pub url: Option<String>,
  #[schemars(description = "Page index for close/select actions.")]
  pub page_index: Option<usize>,
  #[serde(flatten)]
  pub session: SessionParam,
}

/// What `diagnostics` should report.
///
/// A closed set rather than a free `String` so the accepted values live in the
/// tool's JSON schema: with a `String`, omitting the field produced a bare
/// `missing field 'type'` and a wrong value was only caught by a hand-written
/// match, neither of which told the caller what was legal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticsKind {
  /// Console messages (`console.*` + uncaught `pageerror`s) with pagination and filtering.
  Console,
  /// Full detail for one console entry by `id`, including CDP stack frames.
  ConsoleDetail,
  /// HTTP requests seen since load, with optional `resource_type`, `filter`, pagination, and `summary`.
  Network,
  /// Full detail for one HTTP request by `id` (request/response headers, timing, security, bounded body).
  NetworkDetail,
  /// Begin performance tracing (or run a 1-call trace + analysis when `auto_stop: true`).
  TraceStart,
  /// End tracing and report Core Web Vitals, Lighthouse Performance score, Lantern projections, and insights.
  TraceStop,
  /// Drill into one insight key (or `"waterfall"`) from the last cached trace.
  TraceInsight,
  /// Inspect a recorded Playwright/ferridriver `.zip` trace archive offline without launching a browser.
  TraceInspect,
  /// Unified Lighthouse-style audit across Performance, Accessibility, Best Practices, SEO, and Security.
  Audit,
  /// Axe-core accessibility audit with Lighthouse 0-100 Accessibility score and worst-first violations.
  Accessibility,
  /// Lighthouse-compatible SEO, Best Practices, and Security header checks.
  PageQuality,
  /// Capture a compact V8 heap snapshot and return summary stats, top classes, detached DOM, and duplicate strings.
  HeapSummary,
  /// Capture and cache a compact V8 heap baseline for subsequent leak diffing.
  HeapBaseline,
  /// Capture a new compact V8 heap snapshot and diff against baseline (or previous snapshot) to detect leaks.
  HeapDiff,
  /// Query the latest cached V8 heap snapshot (`retaining_paths`, `dominators`, `retainers`, `object`, `duplicate_strings`, `detached_dom`).
  HeapQuery,
  /// Start V8 JS and Blink CSS code coverage tracking (Chromium only).
  CoverageStart,
  /// Stop JS and CSS code coverage tracking and return top unused assets.
  CoverageStop,
}

/// Severity filter for the console feed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ConsoleLevel {
  /// `console.log`.
  Log,
  /// `console.warn`.
  Warn,
  /// `console.error` and uncaught `pageerror` exceptions.
  Error,
  /// `console.info`.
  Info,
  /// `console.debug`.
  Debug,
  /// Every severity (the default).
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

/// Accept either a JSON string or an unsigned integer for `DiagnosticsParams::id`
/// so callers can pass `id: "1234.5"`, `id: "3"`, or `id: 3` seamlessly.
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
pub struct DiagnosticsParams {
  #[schemars(
    description = "REQUIRED. One of: console, console_detail, network, network_detail, trace_start, trace_stop, \
                   trace_insight, trace_inspect, audit, accessibility, page_quality, heap_summary, heap_baseline, \
                   heap_diff, heap_query, coverage_start, coverage_stop."
  )]
  pub r#type: DiagnosticsKind,
  #[schemars(description = "Filter level for console: log, warn, error, info, debug, all (default).")]
  #[serde(default)]
  pub level: Option<ConsoleLevel>,
  #[schemars(
    description = "Max entries/items to return. Defaults to 50 for logs, 30 for waterfall, 20 for coverage, 10 for heap, 5 for reports."
  )]
  #[serde(default)]
  pub limit: Option<usize>,
  #[schemars(description = "Pagination offset (0-based) for console, network, or waterfall listings.")]
  #[serde(default)]
  pub offset: Option<usize>,
  #[schemars(
    description = "Case-insensitive substring match. For network, matches the request URL; for console, matches the \
                   message text. Applied before pagination."
  )]
  #[serde(default)]
  pub filter: Option<String>,
  #[schemars(
    description = "For network: case-insensitive resource type filter (e.g. 'fetch', 'xhr', 'script', 'document', 'stylesheet', 'image')."
  )]
  #[serde(default)]
  pub resource_type: Option<String>,
  #[schemars(
    description = "For console_detail / network_detail: entry ID (string request ID or numeric index from console/network listing)."
  )]
  #[schemars(with = "Option<String>")]
  #[serde(default, deserialize_with = "deserialize_opt_string_or_u64")]
  pub id: Option<String>,
  #[schemars(description = "Optional numeric index alias for console_detail / network_detail when `id` is omitted.")]
  #[serde(default)]
  pub index: Option<usize>,
  #[schemars(
    description = "For network: return compact { id, method, status, resourceType, url, failure } per request instead \
                   of full records with request/response headers."
  )]
  #[serde(default)]
  pub summary: Option<bool>,
  #[schemars(
    description = "For trace_start / audit / coverage_start: whether to reload the page during capture. \
                   Defaults to true for trace_start(auto_stop=true) and performance audits."
  )]
  #[serde(default)]
  pub reload: Option<bool>,
  #[schemars(
    description = "For trace_start: when true, runs a complete 1-call performance trace + analysis (reloading by default) and caches the report."
  )]
  #[serde(default)]
  pub auto_stop: Option<bool>,
  #[schemars(
    description = "Lighthouse scoring and Lantern throttling preset for audit / trace: 'mobile' (default) or 'desktop'."
  )]
  #[serde(default)]
  pub preset: Option<String>,
  #[schemars(
    description = "Category selector: for audit ('performance', 'accessibility', 'best-practices', 'seo'); \
                   for page_quality ('seo', 'best-practices'); for trace_start (custom Chrome trace categories)."
  )]
  #[serde(default)]
  pub categories: Option<Vec<String>>,
  #[schemars(
    description = "For audit / trace_start(auto_stop=true): collect V8 JS and Blink CSS coverage for UnusedJavaScript/UnusedCSS insights."
  )]
  #[serde(default)]
  pub include_coverage: Option<bool>,
  #[schemars(
    description = "For audit / trace_start: enable Blink CSS selector statistics for SlowCSSSelector insight."
  )]
  #[serde(default)]
  pub include_selector_stats: Option<bool>,
  #[schemars(
    description = "For trace_start(auto_stop=true) / trace_stop / audit: persist raw trace or report artifact under artifacts_root."
  )]
  #[serde(default)]
  pub save: Option<bool>,
  #[schemars(
    description = "For trace_insight: insight key from the last trace (case-insensitive, e.g. 'RenderBlocking', 'LCPBreakdown', 'UnusedJavaScript') \
                   or 'waterfall' for the network waterfall."
  )]
  #[serde(default)]
  pub insight: Option<String>,
  #[schemars(
    description = "For trace_inspect: path to a recorded trace.zip archive (or loose trace directory) to inspect \
                   offline without launching a browser. Under strict sandbox mode, confined to artifacts_root and script_root."
  )]
  #[serde(default)]
  pub trace_path: Option<String>,
  #[schemars(
    description = "For trace_inspect: when true, list only failed actions alongside errors, failed network requests, \
                   console errors, and deterministic heal candidates. Default: false."
  )]
  #[serde(default)]
  pub errors_only: Option<bool>,
  #[schemars(description = "For accessibility: CSS selectors to restrict the axe-core audit to.")]
  #[serde(default)]
  pub include: Option<Vec<String>>,
  #[schemars(description = "For accessibility (CSS selectors to skip) or page_quality (audit IDs to skip).")]
  #[serde(default)]
  pub exclude: Option<Vec<String>>,
  #[schemars(
    description = "For accessibility: axe-core rule tags to run (e.g. 'wcag2a', 'wcag2aa', 'best-practice')."
  )]
  #[serde(default)]
  pub tags: Option<Vec<String>>,
  #[schemars(description = "For accessibility: specific axe-core rule IDs to disable.")]
  #[serde(default)]
  pub disable_rules: Option<Vec<String>>,
  #[schemars(
    description = "For accessibility: minimum violation impact to report ('minor', 'moderate', 'serious', 'critical')."
  )]
  #[serde(default)]
  pub min_impact: Option<String>,
  #[schemars(description = "For page_quality: restrict to these audit IDs (e.g. ['meta-description', 'csp-xss']).")]
  #[serde(default)]
  pub only: Option<Vec<String>>,
  #[schemars(
    description = "For heap_query: V8 heap object ID (numeric, e.g. from heap_diff sample ID or heap_summary)."
  )]
  #[serde(default)]
  pub node_id: Option<u64>,
  #[schemars(
    description = "For heap_query: 'retaining_paths' | 'dominators' | 'retainers' | 'object' (require node_id), \
                   or 'duplicate_strings' | 'detached_dom' (no node_id needed)."
  )]
  #[serde(default)]
  pub query_mode: Option<String>,
  #[schemars(description = "For heap_query: optional class name regex filter when querying detached DOM or objects.")]
  #[serde(default)]
  pub class_name: Option<String>,
  #[schemars(
    description = "Output format: 'markdown' (default for audit/accessibility/page_quality/trace/heap/coverage) or 'json'."
  )]
  #[serde(default)]
  pub format: Option<String>,
  #[serde(flatten)]
  pub session: SessionParam,
}

/// Which installed Chrome an auto-discovering `connect` should look for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ChromeChannel {
  /// Google Chrome (the default).
  #[default]
  Stable,
  /// Google Chrome Beta.
  Beta,
  /// Google Chrome Canary.
  Canary,
  /// Chromium.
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

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ConnectParams {
  #[schemars(
    description = "WebSocket URL (ws://...) or HTTP debugger URL (http://...) to connect to a running Chrome instance. Omit for auto-discovery."
  )]
  pub url: Option<String>,
  #[schemars(
    description = "Auto-discover a running Chrome instance by reading DevToolsActivePort file. Ignored if url is provided."
  )]
  pub auto_discover: Option<bool>,
  #[schemars(
    description = "Chrome channel for auto-discovery: 'stable' (default), 'beta', 'canary', 'chromium'. 'stable' also falls back to a Chromium profile when Chrome is not the running browser."
  )]
  pub channel: Option<ChromeChannel>,
  #[schemars(description = "Custom Chrome user data directory for auto-discovery.")]
  pub user_data_dir: Option<String>,
  #[serde(flatten)]
  pub session: SessionParam,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WebMcpToolsParams {
  #[schemars(description = "Milliseconds to wait for the page to answer. Default: the page's default timeout.")]
  pub timeout: Option<u64>,
  #[serde(flatten)]
  pub session: SessionParam,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WebMcpCallParams {
  #[schemars(description = "Tool name, as `webmcp_tools` lists it.")]
  pub name: String,
  #[schemars(description = "Tool input: a JSON object matching the tool's input schema. Default: {}.")]
  pub input: Option<serde_json::Map<String, serde_json::Value>>,
  #[schemars(
    description = "Name or URL of the frame that registers the tool, from `webmcp_tools`. Needed only when several frames register the same name (WebMCP tools only)."
  )]
  pub frame: Option<String>,
  #[schemars(
    description = "Tool source: 'webmcp' or 'devtools_3p'. Omit to try WebMCP first and fall back to 3P developer tools."
  )]
  #[serde(default)]
  pub source: Option<String>,
  #[schemars(
    description = "Milliseconds before the call is canceled in the page. Default: the page's default timeout; 0 waits without limit."
  )]
  pub timeout: Option<u64>,
  #[schemars(
    description = "Single-use confirmation token returned by a prior `confirmation_required` challenge \
    when calling a WebMCP tool annotated `consequential: true`."
  )]
  #[serde(default)]
  pub confirmation_token: Option<String>,
  #[serde(flatten)]
  pub session: SessionParam,
}

/// Action performed by the `mock` MCP tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MockToolAction {
  /// Load declarative `ferrimock` YAML mocks (REST, GraphQL, WebSocket, AI/LLM, MCP, SSE) onto the session context.
  LoadYaml,
  /// Load declarative `ferrimock` JSON mocks onto the session context.
  LoadJson,
  /// Load host-scoped HAR 1.2 replay mocks onto the session context.
  LoadHar,
  /// Load declarative `ferrimock` mocks from a directory or single file (`.yaml`, `.yml`, `.json`, `.har`, `.har.gz`, `.har.zip`, `.graphql`, `.gql`).
  LoadPath,
  /// Clear and unmount the active mock router on the session context.
  Clear,
  /// Return hit/miss/error/patch/canary statistics for the session mock router.
  Stats,
  /// Return per-mock hit coverage from `ferrimock`.
  Coverage,
  /// Return unmatched requests recorded when `track_unmatched: true`.
  Unmatched,
  /// Assert that `mock_id` matched the expected number of times.
  Verify,
}

/// Fallback behavior when no mock matches a browser request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MockNotFoundMode {
  /// Fall through to the real network / next route handler (default).
  Continue,
  /// Abort unmatched requests with a network error.
  Abort,
  /// Fulfill unmatched requests with an HTTP status code (see `not_found_status`).
  Status,
}

/// Assertion mode for `mock(action='verify')`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MockVerifyMode {
  /// Matched exactly `count` times.
  Exactly,
  /// Matched at least `count` times.
  AtLeast,
  /// Matched at most `count` times.
  AtMost,
  /// Never matched (0 times).
  Never,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MockParams {
  #[schemars(
    description = "Mock action: 'load_path', 'load_yaml', 'load_json', 'load_har', 'clear', 'stats', 'coverage', 'unmatched', or 'verify'."
  )]
  pub action: MockToolAction,
  #[schemars(
    description = "For load_path: path to a ferrimock directory (e.g. './mocks') or single file (.yaml, .yml, .json, .har, .har.gz, .har.zip, .graphql, .gql)."
  )]
  #[serde(default)]
  pub path: Option<String>,
  #[schemars(description = "For load_yaml: declarative ferrimock YAML string (REST, GraphQL, ws:, ai:, mcp:, sse:).")]
  #[serde(default)]
  pub yaml: Option<String>,
  #[schemars(description = "For load_json: declarative ferrimock JSON string.")]
  #[serde(default)]
  pub json: Option<String>,
  #[schemars(description = "For load_har: HAR 1.2 JSON string replayed with host-scoped matching.")]
  #[serde(default)]
  pub har: Option<String>,
  #[schemars(
    description = "For load_*: optional URL glob pre-filter (e.g. '**/api/**') applied at the browser interception layer so non-matching traffic bypasses interception."
  )]
  #[serde(default)]
  pub url: Option<String>,
  #[schemars(
    description = "For load_har / load_path (HAR files): replay recorded HAR entry latencies as delays (default: true)."
  )]
  #[serde(default)]
  pub preserve_latency: Option<bool>,
  #[schemars(description = "Fallback when no mock matches: 'continue' (default), 'abort', or 'status'.")]
  #[serde(default)]
  pub not_found: Option<MockNotFoundMode>,
  #[schemars(description = "HTTP status code used when not_found='status' (default: 404).")]
  #[serde(default)]
  pub not_found_status: Option<i32>,
  #[schemars(description = "Optional plain-text response body used when not_found='status'.")]
  #[serde(default)]
  pub not_found_body: Option<String>,
  #[schemars(description = "Optional CDP abort error reason used when not_found='abort' (default: 'failed').")]
  #[serde(default)]
  pub not_found_reason: Option<String>,
  #[schemars(description = "Enable or disable recording unmatched requests for `action='unmatched'`.")]
  #[serde(default)]
  pub track_unmatched: Option<bool>,
  #[schemars(description = "For load_*: when true, replace any existing mocks on this session instead of appending.")]
  #[serde(default)]
  pub replace: Option<bool>,
  #[schemars(description = "For verify: mock ID to assert hit count on.")]
  #[serde(default)]
  pub mock_id: Option<String>,
  #[schemars(description = "For verify: assertion mode ('exactly', 'at_least', 'at_most', 'never').")]
  #[serde(default)]
  pub expected: Option<MockVerifyMode>,
  #[schemars(description = "For verify: expected hit count for 'exactly', 'at_least', or 'at_most'.")]
  #[serde(default)]
  pub count: Option<u64>,
  #[serde(flatten)]
  pub session: SessionParam,
}
