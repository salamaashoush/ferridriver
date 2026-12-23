//! 3-tier framework, CSS, design-token, accessibility, and causal bug provenance resolver.
//!
//! Operates over an owning renderer [`CdpSession`] with lazy ephemeral `Debugger`
//! activation, read-only Main-World probes (`throwOnSideEffect: true`), SSRF-safe
//! [`SourceMapCache`] lookups, Tailwind v4 noise filtering, sibling alignment math,
//! WCAG contrast calculation, and secret-redacted causal error context.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustc_hash::{FxHashMap, FxHashSet};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use crate::location::{DOM_LIB_JS, PROBE_LIB_JS, probe, probe_exception};
use crate::source_map::{
  SourceMapCache, canonicalize_workspace_source, is_data_url, style_block_line, workspace_file_for_asset,
};
use crate::types::{
  BoxModelSummary, CausalConsoleError, CausalContext, CausalNetworkFailure, CssProvenance, CssRuleMatch,
  DesignTokenMatch, HandlerProvenance, OwnerFrame, SiblingAlignment, SourceProvenance, ViewportRect,
};
use ferridriver::cdp_session::{CdpListenerId, CdpSendOptions, CdpSession};
use ferridriver::element_handle::ElementHandle;
use ferridriver::error::{FerriError, Result};
use ferridriver::navigation_policy::NavigationPolicy;
use ferridriver::observed::ObservedFilter;
use ferridriver::page::Page;
use ferridriver::private_world::{PrivateNode, PrivateWorld};

/// Maximum number of parsed scripts tracked in the ephemeral script index.
const MAX_INDEXED_SCRIPTS: usize = 4_096;

/// Versions of one script URL considered when mapping a stack frame.
const MAX_SCRIPT_VERSIONS: usize = 8;

/// Components listed above the pinned one.
const MAX_OWNERS: usize = 6;

/// CDP `Debugger.enable` script cache size cap (10 MB).
const DEBUGGER_MAX_SCRIPTS_CACHE_SIZE: u64 = 10_000_000;

/// Inline `data:` source maps larger than this threshold are deferred until queried.
const INLINE_MAP_DEFER_THRESHOLD: usize = 64 * 1024;

/// Time one element may spend loading source maps, across all of its frames, rules and tokens.
const SOURCE_MAP_BUDGET: Duration = Duration::from_secs(5);

/// Outer Tokio timeout guarding every Main-World probe and CDP call.
const OUTER_PROBE_TIMEOUT: Duration = Duration::from_millis(600);

/// Default lookback window for [`collect_causal_context`] (10 seconds).
const DEFAULT_CAUSAL_WINDOW_MS: u64 = 10_000;

/// Maximum depth when unwrapping bound functions via `[[TargetFunction]]`.
const MAX_BOUND_UNWRAP_DEPTH: usize = 8;

/// Maximum causal entries emitted per category.
const MAX_CAUSAL_ITEMS: usize = 20;

/// Inherited custom properties considered as token suggestions.
const MAX_INHERITED_TOKENS: usize = 1_000;

/// Maximum design tokens emitted per element.
const MAX_DESIGN_TOKENS: usize = 16;

/// Object group tag used to release harvested Main-World handles in one call.
const HARVEST_OBJECT_GROUP: &str = "ferridriver-annotate-harvest";

/// Longest console message or URL attached as causal context.
const MAX_CAUSAL_TEXT_CHARS: usize = 2_000;

/// Longest CSS value or class name passed on. `data:` URLs run to megabytes.
const MAX_CSS_TEXT_CHARS: usize = 500;

/// Longest page-supplied name (component, handler) passed on to an agent.
const MAX_PAGE_NAME_CHARS: usize = 120;

/// Inherited typography/color CSS properties preserved from `matched.inherited[]`.
const INHERITED_TYPO_PROPS: &[&str] = &[
  "color",
  "font-size",
  "font-family",
  "font-weight",
  "line-height",
  "letter-spacing",
  "text-align",
  "cursor",
];

/// Key computed styles surfaced in [`CssProvenance::computed`] as `(camelCase, value)`.
const KEY_COMPUTED_STYLES: &[(&str, &str)] = &[
  ("display", "display"),
  ("font-size", "fontSize"),
  ("font-weight", "fontWeight"),
  ("color", "color"),
  ("background-color", "backgroundColor"),
  ("border-radius", "borderRadius"),
  ("padding", "padding"),
  ("margin", "margin"),
  ("gap", "gap"),
  ("position", "position"),
  ("z-index", "zIndex"),
  ("opacity", "opacity"),
  ("line-height", "lineHeight"),
];

/// What [`KEY_COMPUTED_STYLES`] and the box model are made of.
const COMPUTED_BY_SCRIPT: &[&str] = &[
  "display",
  "font-size",
  "font-weight",
  "color",
  "background-color",
  "border-radius",
  "border-width",
  "padding",
  "margin",
  "gap",
  "position",
  "z-index",
  "opacity",
  "line-height",
];

/// Properties evaluated for nearest `:root` / `@theme` design-token suggestions.
const TOKEN_SUGGEST_PROPS: &[&str] = &[
  "color",
  "background-color",
  "border-color",
  "border-radius",
  "padding",
  "gap",
  "font-size",
];

/// Sensitive query parameter keys redacted in [`collect_causal_context`].
const REDACTED_QUERY_KEYS: &[&str] = &[
  "token",
  "access_token",
  "auth_token",
  "api_key",
  "apikey",
  "auth",
  "secret",
  "client_secret",
  "session_id",
  "sid",
  "key",
  "password",
  "passwd",
  "pwd",
  "jwt",
  "bearer",
  "code",
  "signature",
  "sig",
  "credential",
  "authorization",
];

/// Static asset URL extensions ignored as noise in [`collect_causal_context`].
const STATIC_NOISE_EXTENSIONS: &[&str] = &[
  ".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".ico", ".avif", ".bmp", ".woff", ".woff2", ".ttf", ".otf", ".eot",
  ".css", ".map", ".mp4", ".webm", ".mp3", ".wav", ".ogg",
];

/// Static browser resource types ignored as noise in [`collect_causal_context`].
const STATIC_NOISE_RESOURCE_TYPES: &[&str] = &[
  "image",
  "font",
  "stylesheet",
  "media",
  "manifest",
  "ping",
  "preflight",
  "cspviolationreport",
];

/// Third-party analytics host suffixes filtered from causal network failures.
const ANALYTICS_NOISE_HOSTS: &[&str] = &[
  "google-analytics.com",
  "analytics.google.com",
  "googletagmanager.com",
  "doubleclick.net",
  "segment.io",
  "mixpanel.com",
  "amplitude.com",
  "hotjar.com",
  "fullstory.com",
  "sentry.io",
  "datadoghq.com",
  "clarity.ms",
  "posthog.com",
  "plausible.io",
  "cloudflareinsights.com",
];

/// Accessibility metadata extracted via `Accessibility.getPartialAXTree`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AxNodeInfo {
  pub role: Option<String>,
  pub accessible_name: Option<String>,
  pub states: Vec<String>,
}

/// Complete 3-tier provenance resolution bundle for a single pinned DOM element.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResolvedElementProvenance {
  pub source: Option<SourceProvenance>,
  pub css: Option<CssProvenance>,
  pub ax: AxNodeInfo,
}

#[derive(Debug, Clone)]
struct ScriptMeta {
  script_id: String,
  /// Content hash plus URL. Unlike `script_id`, which each renderer process counts from scratch,
  /// it cannot name two different scripts across navigations.
  version_key: String,
  url: String,
  source_map_url: Option<String>,
  deferred_inline_map: bool,
}

impl ScriptMeta {
  fn declares_map(&self) -> bool {
    self.deferred_inline_map || self.source_map_url.is_some()
  }
}

#[derive(Default)]
struct ScriptIndex {
  by_id: FxHashMap<String, ScriptMeta>,
  /// Scripts per URL as served, oldest first. Hot updates evaluate a module again under the same
  /// URL, while stacks captured earlier keep pointing into the version they ran in.
  by_url: FxHashMap<String, Vec<String>>,
}

impl ScriptIndex {
  fn insert(&mut self, meta: ScriptMeta) {
    if self.by_id.len() >= MAX_INDEXED_SCRIPTS && !self.by_id.contains_key(&meta.script_id) {
      return;
    }
    if !meta.url.is_empty() && !self.by_id.contains_key(&meta.script_id) {
      let versions = self.by_url.entry(meta.url.clone()).or_default();
      versions.push(meta.script_id.clone());
    }
    self.by_id.insert(meta.script_id.clone(), meta);
  }

  fn get_by_id(&self, script_id: &str) -> Option<ScriptMeta> {
    self.by_id.get(script_id).cloned()
  }

  /// The latest versions of the script served as `url`, newest first.
  fn versions_of(&self, url: &str) -> Vec<ScriptMeta> {
    let ids = self.by_url.get(url).map_or(&[][..], Vec::as_slice);
    ids
      .iter()
      .rev()
      .take(MAX_SCRIPT_VERSIONS)
      .filter_map(|id| self.by_id.get(id).cloned())
      .collect()
  }

  fn clear(&mut self) {
    self.by_id.clear();
    self.by_url.clear();
  }
}

#[derive(Debug, Clone)]
struct StyleSheetMeta {
  source_url: String,
  /// First line of an inline `<style>` within its document.
  start_line: u32,
  source_map_url: Option<String>,
  /// Backend node id of the `<style>` element holding the sheet.
  owner_node: Option<i64>,
}

/// 3-tier provenance resolver operating over an owning renderer [`CdpSession`].
///
/// `DOM` and `CSS` domains are enabled lazily on first Tier-2 request; `Debugger`
/// is NEVER enabled upfront and is activated ephemerally ONLY when resolving V8
/// `[[FunctionLocation]]` or uncached script source maps.
pub struct ProvenanceResolver {
  session: CdpSession,
  workspace_root: Option<PathBuf>,
  source_maps: SourceMapCache,
  source_map_deadline: Option<Instant>,
  dom_css_enabled: bool,
  debugger_enabled: bool,
  stylesheets: Arc<Mutex<FxHashMap<String, StyleSheetMeta>>>,
  scripts: Arc<Mutex<ScriptIndex>>,
  css_listeners: Vec<CdpListenerId>,
  debugger_listeners: Vec<CdpListenerId>,
  resume_tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl std::fmt::Debug for ProvenanceResolver {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ProvenanceResolver")
      .field("workspace_root", &self.workspace_root)
      .field("dom_css_enabled", &self.dom_css_enabled)
      .field("debugger_enabled", &self.debugger_enabled)
      .field("source_maps", &self.source_maps)
      .finish_non_exhaustive()
  }
}

impl ProvenanceResolver {
  /// Construct a resolver over an existing renderer [`CdpSession`].
  #[must_use]
  pub fn new(
    session: CdpSession,
    workspace_root: Option<PathBuf>,
    navigation_policy: Option<NavigationPolicy>,
  ) -> Self {
    let mut source_maps = SourceMapCache::new();
    source_maps.set_navigation_policy(navigation_policy);
    Self {
      session,
      workspace_root,
      source_maps,
      source_map_deadline: None,
      dom_css_enabled: false,
      debugger_enabled: false,
      stylesheets: Arc::new(Mutex::new(FxHashMap::default())),
      scripts: Arc::new(Mutex::new(ScriptIndex::default())),
      css_listeners: Vec::new(),
      debugger_listeners: Vec::new(),
      resume_tasks: Arc::new(Mutex::new(Vec::new())),
    }
  }

  /// Create a dedicated renderer [`CdpSession`] for `page` and construct a [`ProvenanceResolver`].
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::Unsupported`] on non-Chromium backends or a protocol error if
  /// attaching a new CDP session fails.
  pub async fn for_page(page: &Page, workspace_root: Option<PathBuf>) -> Result<Self> {
    if page.inner().is_lightpanda() {
      return Err(FerriError::unsupported(
        "visual provenance resolution requires Chromium",
      ));
    }
    let session = page.inner().new_cdp_session().await?;
    let policy = page.navigation_policy().await;
    Ok(Self::new(session, workspace_root, policy))
  }

  /// Borrow the underlying [`CdpSession`].
  #[must_use]
  pub fn session(&self) -> &CdpSession {
    &self.session
  }

  /// Borrow the internal [`SourceMapCache`].
  #[must_use]
  pub fn source_maps(&self) -> &SourceMapCache {
    &self.source_maps
  }

  /// Mutably borrow the internal [`SourceMapCache`].
  pub fn source_maps_mut(&mut self) -> &mut SourceMapCache {
    &mut self.source_maps
  }

  /// Resolve all 3 tiers (Tier-1 source/handlers, Tier-2 CSS/tokens/box/layout, Tier-3 AX)
  /// for a DOM element identified by `backend_node_id`.
  pub(crate) async fn resolve_element(
    &mut self,
    backend_node_id: i64,
    layout: Option<LayoutFacts>,
    resolve_sources: bool,
  ) -> ResolvedElementProvenance {
    self.source_map_deadline = Some(Instant::now() + SOURCE_MAP_BUDGET);
    let source = if resolve_sources {
      Box::pin(self.resolve_source_provenance(backend_node_id)).await
    } else {
      None
    };
    let css = Box::pin(self.resolve_css_provenance(backend_node_id, layout, resolve_sources)).await;
    let ax = self.resolve_ax_info(backend_node_id).await;
    ResolvedElementProvenance { source, css, ax }
  }

  /// Lazily enable `DOM` and `CSS` domains and index active stylesheet headers.
  async fn ensure_dom_css_enabled(&mut self) -> Result<()> {
    if self.dom_css_enabled {
      return Ok(());
    }
    let sheets = Arc::clone(&self.stylesheets);
    let on_sheet = self.session.on(
      "CSS.styleSheetAdded",
      Arc::new(move |params: Value| {
        let Some(header) = params.get("header") else {
          return;
        };
        let Some(id) = header.get("styleSheetId").and_then(Value::as_str) else {
          return;
        };
        let source_url = header
          .get("sourceURL")
          .and_then(Value::as_str)
          .unwrap_or_default()
          .to_owned();
        let source_map_url = header
          .get("sourceMapURL")
          .and_then(Value::as_str)
          .map(str::trim)
          .filter(|s| !s.is_empty())
          .map(str::to_owned);
        let mut guard = sheets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(
          id.to_owned(),
          StyleSheetMeta {
            source_url,
            owner_node: header.get("ownerNode").and_then(Value::as_i64),
            start_line: header
              .get("startLine")
              .and_then(Value::as_u64)
              .and_then(|n| u32::try_from(n).ok())
              .unwrap_or(0),
            source_map_url,
          },
        );
      }),
    );
    self.css_listeners.push(on_sheet);
    let sheets = Arc::clone(&self.stylesheets);
    let on_removed = self.session.on(
      "CSS.styleSheetRemoved",
      Arc::new(move |params: Value| {
        if let Some(id) = params.get("styleSheetId").and_then(Value::as_str) {
          sheets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        }
      }),
    );
    self.css_listeners.push(on_removed);

    let _ = self.send_bounded("DOM.enable", json!({})).await?;
    let _ = self.send_bounded("DOM.getDocument", json!({ "depth": 0 })).await?;
    let _ = self.send_bounded("CSS.enable", json!({})).await?;
    self.session.flush().await;
    self.dom_css_enabled = true;
    Ok(())
  }

  /// Lazily enable the ephemeral `Debugger` domain ONLY when needed for V8 `[[FunctionLocation]]`
  /// or script source-map indexing.
  ///
  /// Always registers the `Debugger.paused` -> `Debugger.resume` safety listener BEFORE
  /// sending `Debugger.enable` + `Debugger.setSkipAllPauses({ skip: true })`.
  async fn ensure_debugger_enabled(&mut self) -> Result<()> {
    if self.debugger_enabled {
      return Ok(());
    }

    // 1. Safety listener MUST be registered BEFORE Debugger.enable so a paused target can never wedge.
    let session_for_resume = self.session.clone();
    let resume_tasks = Arc::clone(&self.resume_tasks);
    let on_paused = self.session.on(
      "Debugger.paused",
      Arc::new(move |_| {
        let sess = session_for_resume.clone();
        let handle = tokio::spawn(async move {
          let _ = sess.send("Debugger.resume", json!({})).await;
        });
        let mut guard = resume_tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|h| !h.is_finished());
        guard.push(handle);
      }),
    );

    // 2. Script index listener (filters node_modules/ & chrome-extension://, caps at 4,096,
    //    and defers storing giant inline data: source maps until queried).
    let scripts = Arc::clone(&self.scripts);
    let on_script = self.session.on(
      "Debugger.scriptParsed",
      Arc::new(move |params: Value| {
        let Some(script_id) = params.get("scriptId").and_then(Value::as_str) else {
          return;
        };
        let url = params.get("url").and_then(Value::as_str).unwrap_or_default();
        if should_ignore_script_url(url) {
          return;
        }
        let raw_map = params
          .get("sourceMapURL")
          .and_then(Value::as_str)
          .map(str::trim)
          .filter(|s| !s.is_empty());

        let (source_map_url, deferred_inline_map) = match raw_map {
          Some(map) if is_data_url(map) && map.len() > INLINE_MAP_DEFER_THRESHOLD => (None, true),
          Some(map) => (Some(map.to_owned()), false),
          None => (None, false),
        };

        let mut guard = scripts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let version = params
          .get("hash")
          .and_then(Value::as_str)
          .filter(|hash| !hash.is_empty())
          .unwrap_or(script_id);
        guard.insert(ScriptMeta {
          script_id: script_id.to_owned(),
          version_key: format!("{version} {url}"),
          url: url.to_owned(),
          source_map_url,
          deferred_inline_map,
        });
      }),
    );

    self.debugger_listeners.push(on_paused);
    self.debugger_listeners.push(on_script);

    let enable_res = self
      .send_bounded(
        "Debugger.enable",
        json!({ "maxScriptsCacheSize": DEBUGGER_MAX_SCRIPTS_CACHE_SIZE }),
      )
      .await;
    if let Err(err) = enable_res {
      self.remove_debugger_listeners();
      return Err(err);
    }
    let _ = self
      .send_bounded("Debugger.setSkipAllPauses", json!({ "skip": true }))
      .await;
    self.session.flush().await;
    self.debugger_enabled = true;
    Ok(())
  }

  /// Ephemerally disable the `Debugger` domain and release its listeners and script index.
  pub async fn disable_debugger(&mut self) {
    if self.debugger_enabled {
      let _ = self.send_bounded("Debugger.disable", json!({})).await;
      self.debugger_enabled = false;
    }
    self.remove_debugger_listeners();
    {
      let mut guard = self.scripts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
      guard.clear();
    }
    let tasks = {
      let mut guard = self
        .resume_tasks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      std::mem::take(&mut *guard)
    };
    for task in tasks {
      let _ = task.await;
    }
  }

  /// Disable all lazily enabled CDP domains and unregister all listeners without detaching.
  pub async fn shutdown_domains(&mut self) {
    self.disable_debugger().await;
    if self.dom_css_enabled {
      let _ = self.send_bounded("CSS.disable", json!({})).await;
      let _ = self.send_bounded("DOM.disable", json!({})).await;
      self.dom_css_enabled = false;
    }
    for id in self.css_listeners.drain(..) {
      self.session.off(id);
    }
  }

  /// Disable domains, remove all listeners, and detach the underlying [`CdpSession`].
  pub async fn close(mut self) {
    self.shutdown_domains().await;
    let _ = self.session.detach().await;
  }

  fn remove_debugger_listeners(&mut self) {
    for id in self.debugger_listeners.drain(..) {
      self.session.off(id);
    }
  }

  async fn send_bounded(&self, method: &str, params: Value) -> Result<Value> {
    let opts = CdpSendOptions {
      timeout: Some(OUTER_PROBE_TIMEOUT),
      signal: None,
    };
    match tokio::time::timeout(
      OUTER_PROBE_TIMEOUT,
      self.session.send_with_options(method, params, opts),
    )
    .await
    {
      Ok(res) => res,
      Err(_) => Err(FerriError::timeout(
        format!("cdpSession.send({method})"),
        u64::try_from(OUTER_PROBE_TIMEOUT.as_millis()).unwrap_or(600),
      )),
    }
  }

  async fn release_object(&self, object_id: &str) {
    let _ = self
      .send_bounded("Runtime.releaseObject", json!({ "objectId": object_id }))
      .await;
  }

  async fn release_object_group(&self, group: &str) {
    let _ = self
      .send_bounded("Runtime.releaseObjectGroup", json!({ "objectGroup": group }))
      .await;
  }

  // ── Tier 1: Framework & Event-Handler Provenance ─────────────────────────

  /// Tier-1 framework component, owner stack, Astro island, and event-handler provenance.
  pub async fn resolve_source_provenance(&mut self, backend_node_id: i64) -> Option<SourceProvenance> {
    let resolved = self
      .send_bounded("DOM.resolveNode", json!({ "backendNodeId": backend_node_id }))
      .await
      .ok()?;
    let object_id = resolved
      .get("object")
      .and_then(|o| o.get("objectId"))
      .and_then(Value::as_str)?
      .to_owned();

    let result = Box::pin(self.resolve_source_for_object(&object_id)).await;
    self.release_object(&object_id).await;
    result
  }

  async fn resolve_source_for_object(&mut self, object_id: &str) -> Option<SourceProvenance> {
    let probe = self.run_tier1_probe(object_id).await?;

    let mut provenance = SourceProvenance {
      framework: probe.framework.clone(),
      component: None,
      owner_stack: Vec::new(),
      island: None,
      handlers: Vec::new(),
    };

    if let Some(comp) = probe.component.as_ref() {
      provenance.component = Some(self.build_owner_frame(comp).await);
    }
    for owner in &probe.owners {
      let frame = self.build_owner_frame(owner).await;
      if provenance.owner_stack.last().is_none_or(|prev| prev != &frame) {
        provenance.owner_stack.push(frame);
      }
    }

    // Astro <astro-island> host composition metadata.
    if let Some(island) = probe.island.as_ref() {
      provenance.island = Some(self.build_owner_frame(island).await);
    }

    if probe.has_angular_context && provenance.component.is_none() {
      let mut components = self.resolve_angular_components(object_id).await.into_iter();
      provenance.component = components.next();
      provenance.owner_stack.extend(components);
    }

    // Determine whether we need V8 [[FunctionLocation]] resolution for handlers or component fallback.
    let component_missing_loc = provenance.component.as_ref().is_none_or(|c| c.line.is_none());

    if probe.has_handlers || (probe.has_component_fn && component_missing_loc) {
      self.resolve_harvested_functions(object_id, &mut provenance).await;
    }

    // DOMDebugger.getEventListeners fallback for native addEventListener handlers.
    self.resolve_dom_event_listeners(object_id, &mut provenance).await;

    let is_empty = provenance.framework.is_none()
      && provenance.component.is_none()
      && provenance.owner_stack.is_empty()
      && provenance.island.is_none()
      && provenance.handlers.is_empty();

    if is_empty { None } else { Some(provenance) }
  }

  /// Run the Tier-1 probe. The page hands back its metadata as JSON plus the live `Error` objects
  /// React 19 keeps creation stacks in: `Error.prototype.stack` is an accessor V8 counts as a side
  /// effect, whereas the `description` of a remote `Error` is the same text with no page code run.
  async fn run_tier1_probe(&self, object_id: &str) -> Option<Tier1ProbeOutput> {
    let mut props = self
      .harvest_object(object_id, "component", TIER1_META_PROBE_JS, true)
      .await;
    if props.is_err() {
      // A proxy among the props ends the probe by running its trap. The component matters more.
      let without_handlers = format!("handlersOf = () => [];{TIER1_META_PROBE_JS}");
      props = self
        .harvest_object(object_id, "component", &without_handlers, true)
        .await;
    }
    if props.is_err() {
      // Then it is the DOM calls this Chromium objects to, see `PROBE_LIB_JS`.
      props = self
        .harvest_object(object_id, "component", TIER1_META_PROBE_JS, false)
        .await;
    }
    self.release_object_group(HARVEST_OBJECT_GROUP).await;
    parse_tier1_probe(&props.ok()??)
  }

  /// Call a probe returning an object and list that object's own properties. `Err` when the probe
  /// was cut short by an exception, such as V8 meeting a side effect under `read_only`.
  async fn harvest_object(
    &self,
    object_id: &str,
    label: &str,
    body: &str,
    read_only: bool,
  ) -> std::result::Result<Option<Value>, String> {
    let function = format!("function() {{{DOM_LIB_JS}{PROBE_LIB_JS}{FRAMEWORK_LIB_JS}{body}}}");
    self.call_for_properties(object_id, label, &function, read_only).await
  }

  async fn call_for_properties(
    &self,
    object_id: &str,
    label: &str,
    function: &str,
    read_only: bool,
  ) -> std::result::Result<Option<Value>, String> {
    let reply = self
      .send_bounded(
        "Runtime.callFunctionOn",
        json!({
          "objectId": object_id,
          "functionDeclaration": function,
          "returnByValue": false,
          "throwOnSideEffect": read_only,
          "silent": true,
          "objectGroup": HARVEST_OBJECT_GROUP,
        }),
      )
      .await
      .map_err(|error| error.to_string())?;
    if let Some(reason) = probe_exception(&reply) {
      tracing::debug!(target: "ferridriver::annotate", probe = label, read_only, %reason, "page probe failed");
      return Err(reason);
    }
    let Some(harvested) = reply.pointer("/result/objectId").and_then(Value::as_str) else {
      return Ok(None);
    };
    self
      .send_bounded(
        "Runtime.getProperties",
        json!({ "objectId": harvested, "ownProperties": true }),
      )
      .await
      .map(Some)
      .map_err(|error| error.to_string())
  }

  /// Ask Angular's own debug API for the component that owns the element and the ones above it. It
  /// patches lookup caches onto the DOM as it goes, so it cannot run under `throwOnSideEffect`.
  async fn resolve_angular_components(&mut self, object_id: &str) -> Vec<OwnerFrame> {
    let mut frames = Vec::new();
    if let Ok(Some(props)) = self
      .call_for_properties(object_id, "angular", ANGULAR_COMPONENTS_JS, false)
      .await
      && self.ensure_debugger_enabled().await.is_ok()
    {
      let (names, constructors) = extract_harvested_entries(&props);
      for index in 0..=MAX_OWNERS {
        let Some(constructor) = constructors.get(&index) else {
          break;
        };
        if let Some(loc) = self.resolve_function_location(constructor).await {
          let name = names.get(&index).map(String::as_str).filter(|name| !name.is_empty());
          frames.push(OwnerFrame {
            component: page_name(name.or(loc.function_name.as_deref()).unwrap_or("AngularComponent")),
            env: None,
            workspace_file: loc.workspace_file,
            untrusted_source_url: loc.untrusted_source_url,
            line: loc.line,
            column: loc.column,
          });
        }
      }
    }
    self.release_object_group(HARVEST_OBJECT_GROUP).await;
    frames
  }

  async fn build_owner_frame(&mut self, raw: &RawOwnerMeta) -> OwnerFrame {
    if let Some(frame) = raw.recorded_position(self.workspace_root.as_deref()) {
      return frame;
    }
    let frames = raw.creation_stack();
    if let Some(top) = frames.first() {
      let loc = self.map_stack_frame(top).await;
      return OwnerFrame {
        component: page_name(&raw.name),
        env: raw.env.clone(),
        workspace_file: loc.workspace_file,
        untrusted_source_url: loc.untrusted_source_url,
        line: loc.line,
        column: loc.column,
      };
    }

    OwnerFrame {
      component: page_name(&raw.name),
      env: raw.env.clone(),
      workspace_file: None,
      untrusted_source_url: None,
      line: None,
      column: None,
    }
  }

  async fn resolve_harvested_functions(&mut self, object_id: &str, provenance: &mut SourceProvenance) {
    let mut harvested = self
      .harvest_object(object_id, "handlers", TIER1_FN_HARVEST_PROBE_JS, true)
      .await;
    if harvested.is_err() {
      harvested = self
        .harvest_object(object_id, "handlers", TIER1_FN_HARVEST_PROBE_JS, false)
        .await;
    }
    if let Ok(Some(props)) = harvested {
      let (meta_by_idx, fn_by_idx) = extract_harvested_entries(&props);
      if !fn_by_idx.is_empty() && self.ensure_debugger_enabled().await.is_ok() {
        let mut indices: Vec<usize> = fn_by_idx.keys().copied().collect();
        indices.sort_unstable();
        for idx in indices {
          if let (Some(meta_raw), Some(fn_oid)) = (meta_by_idx.get(&idx), fn_by_idx.get(&idx))
            && let Some(loc) = self.resolve_function_location(fn_oid).await
          {
            apply_harvested_function_entry(meta_raw, loc, provenance);
          }
        }
      }
    }

    self.release_object_group(HARVEST_OBJECT_GROUP).await;
  }

  async fn resolve_dom_event_listeners(&mut self, object_id: &str, provenance: &mut SourceProvenance) {
    let Ok(reply) = self
      .send_bounded(
        "DOMDebugger.getEventListeners",
        json!({
          "objectId": object_id,
          "depth": 1,
          "pierce": true,
        }),
      )
      .await
    else {
      return;
    };

    let Some(listeners) = reply.get("listeners").and_then(Value::as_array) else {
      return;
    };
    if listeners.is_empty() {
      return;
    }

    let mut need_debugger = false;
    for listener in listeners {
      if listener.get("scriptId").and_then(Value::as_str).is_some() {
        need_debugger = true;
        break;
      }
    }
    if need_debugger {
      let _ = self.ensure_debugger_enabled().await;
    }

    for listener in listeners.iter().take(12) {
      let Some(event_type) = listener.get("type").and_then(Value::as_str) else {
        continue;
      };
      let handler_oid = listener
        .get("handler")
        .and_then(|h| h.get("objectId"))
        .and_then(Value::as_str)
        .map(str::to_owned);

      let resolved = if let Some(ref oid) = handler_oid {
        let loc = self.resolve_function_location(oid).await;
        self.release_object(oid).await;
        loc
      } else {
        None
      };

      let final_loc = if let Some(loc) = resolved {
        Some(loc)
      } else if let (Some(script_id), Some(line0), Some(col0)) = (
        listener.get("scriptId").and_then(Value::as_str),
        listener
          .get("lineNumber")
          .and_then(Value::as_u64)
          .and_then(|n| u32::try_from(n).ok()),
        listener
          .get("columnNumber")
          .and_then(Value::as_u64)
          .and_then(|n| u32::try_from(n).ok()),
      ) {
        self.map_script_location_0based(script_id, line0, col0, None).await
      } else {
        None
      };

      if let Some(loc) = final_loc {
        // Skip noisy framework root event delegates living in node_modules.
        if loc
          .untrusted_source_url
          .as_deref()
          .is_some_and(should_ignore_script_url)
        {
          continue;
        }
        push_unique_handler(
          &mut provenance.handlers,
          HandlerProvenance {
            event: event_type.to_owned(),
            source: "dom".to_owned(),
            function_name: loc.function_name.as_deref().map(page_name),
            workspace_file: loc.workspace_file,
            untrusted_source_url: loc.untrusted_source_url,
            line: loc.line,
            column: loc.column,
          },
        );
      }
    }
  }

  /// Inspect a V8 function `RemoteObject`, recursively unwrapping `[[TargetFunction]]`
  /// for bound functions, reading `[[FunctionLocation]]`, and mapping through [`SourceMapCache`].
  async fn resolve_function_location(&mut self, initial_object_id: &str) -> Option<ResolvedFnLocation> {
    let mut current_id = initial_object_id.to_owned();
    let mut visited: FxHashSet<String> = FxHashSet::default();
    let mut owned_temp_ids: Vec<String> = Vec::new();
    let mut best_name: Option<String> = None;
    let mut found_loc: Option<(String, u32, u32)> = None;

    for _ in 0..MAX_BOUND_UNWRAP_DEPTH {
      if !visited.insert(current_id.clone()) {
        break;
      }
      let Ok(props) = self
        .send_bounded(
          "Runtime.getProperties",
          json!({
            "objectId": current_id,
            "ownProperties": false,
          }),
        )
        .await
      else {
        break;
      };

      let inspected = inspect_function_properties(&props);
      if best_name.is_none() {
        best_name = inspected.fn_name;
      }

      if let Some(target_oid) = inspected.next_target_id {
        owned_temp_ids.push(target_oid.clone());
        current_id = target_oid;
        continue;
      }

      found_loc = inspected.location;
      break;
    }

    for temp_id in owned_temp_ids {
      self.release_object(&temp_id).await;
    }

    let (script_id, line0, col0) = found_loc?;
    self
      .map_script_location_0based(&script_id, line0, col0, best_name)
      .await
  }

  async fn map_script_location_0based(
    &mut self,
    script_id: &str,
    line0: u32,
    col0: u32,
    fallback_name: Option<String>,
  ) -> Option<ResolvedFnLocation> {
    let meta = {
      let guard = self.scripts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
      guard.get_by_id(script_id)
    };

    let meta = meta?;
    self.ensure_script_sourcemap_loaded(&meta).await;

    if let Some(mapped) =
      self
        .source_maps
        .lookup_function_0based(&meta.version_key, line0, col0, self.workspace_root.as_deref())
    {
      return Some(ResolvedFnLocation {
        function_name: mapped.name.or(fallback_name),
        workspace_file: mapped.workspace_file,
        untrusted_source_url: Some(mapped.untrusted_source_url),
        line: Some(mapped.line),
        column: Some(mapped.column),
      });
    }

    if meta.url.is_empty() {
      return None;
    }
    Some(ResolvedFnLocation {
      function_name: fallback_name,
      ..self.served_location(
        &meta.url,
        meta.declares_map(),
        line0.saturating_add(1),
        col0.saturating_add(1),
      )
    })
  }

  /// Map a stack frame to its original source. Stack positions are generated ones even under
  /// `webpack-internal://`, whose URL already reads like a source path.
  async fn map_stack_frame(&mut self, frame: &RawStackFrame) -> ResolvedFnLocation {
    let on_disk = frame.url.starts_with('/') || is_file_url(&frame.url);
    let versions = if on_disk || self.ensure_debugger_enabled().await.is_err() {
      Vec::new()
    } else {
      let guard = self.scripts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
      guard.versions_of(&frame.url)
    };
    for script in &versions {
      self.ensure_script_sourcemap_loaded(script).await;
    }
    let version = self.version_of_frame(&versions, frame).await;
    if let Some(script) = version
      && let Some(mapped) = self.source_maps.lookup_1based(
        Some(&script.version_key),
        None,
        frame.line,
        frame.column,
        self.workspace_root.as_deref(),
      )
    {
      return ResolvedFnLocation {
        function_name: None,
        workspace_file: mapped.workspace_file,
        untrusted_source_url: Some(mapped.untrusted_source_url),
        line: Some(mapped.line),
        column: Some(mapped.column),
      };
    }
    let declares_map = version.is_some_and(ScriptMeta::declares_map);
    self.served_location(&frame.url, declares_map, frame.line, frame.column)
  }

  /// The version of a script that `frame` was captured in: the newest one with a JSX call at that
  /// position, as every frame here is one.
  async fn version_of_frame<'a>(&self, versions: &'a [ScriptMeta], frame: &RawStackFrame) -> Option<&'a ScriptMeta> {
    if versions.len() > 1 {
      for script in versions {
        let source = self
          .send_bounded("Debugger.getScriptSource", json!({ "scriptId": script.script_id }))
          .await
          .ok();
        if source
          .as_ref()
          .and_then(|reply| reply.get("scriptSource")?.as_str())
          .is_some_and(|source| calls_jsx_at(source, frame.line, frame.column))
        {
          return Some(script);
        }
      }
    }
    versions.first()
  }

  async fn document_url(&self) -> Option<String> {
    let reply = self
      .send_bounded(
        "Runtime.evaluate",
        json!({
          "expression": "document.URL",
          "returnByValue": true,
          "throwOnSideEffect": true,
          "silent": true,
        }),
      )
      .await
      .ok()?;
    Some(reply.pointer("/result/value")?.as_str()?.to_owned())
  }

  /// A position in a script as served. When the script declares a source map that did not cover
  /// the position, its line belongs to the generated code, so the workspace file goes unnumbered.
  fn served_location(&self, url: &str, declares_map: bool, line: u32, column: u32) -> ResolvedFnLocation {
    let root = self.workspace_root.as_deref();
    let (named, untrusted) = canonicalize_workspace_source(url, root);
    let workspace_file = named.or_else(|| workspace_file_for_asset(url, root));
    let numbered = !(declares_map && workspace_file.is_some());
    ResolvedFnLocation {
      function_name: None,
      workspace_file,
      untrusted_source_url: Some(untrusted),
      line: numbered.then_some(line),
      column: numbered.then_some(column),
    }
  }

  /// Load a source map within what is left of the element's budget.
  async fn load_source_map(&mut self, key: &str, asset_url: &str, map_url: &str) {
    let budget = self
      .source_map_deadline
      .map_or(SOURCE_MAP_BUDGET, |at| at.saturating_duration_since(Instant::now()));
    let load = self.source_maps.load_for_asset(Some(key), asset_url, map_url);
    match tokio::time::timeout(budget, load).await {
      Ok(Ok(())) => {},
      Ok(Err(error)) => tracing::debug!(target: "ferridriver::annotate", asset_url, %error, "source map not loaded"),
      Err(_) => {
        tracing::debug!(target: "ferridriver::annotate", asset_url, "source map budget for this element is spent");
      },
    }
  }

  async fn ensure_script_sourcemap_loaded(&mut self, meta: &ScriptMeta) {
    if self.source_maps.has_key(Some(&meta.version_key), None) {
      return;
    }

    if let Some(ref map_url) = meta.source_map_url {
      // React replays server component stacks through scripts under a made-up URL, whose maps the
      // page's own dev server hands out.
      let owner = if meta.url.starts_with("about://React/") || meta.url.starts_with("rsc://React/") {
        self.document_url().await
      } else {
        None
      };
      let asset_url = owner.as_deref().unwrap_or(&meta.url);
      self.load_source_map(&meta.version_key, asset_url, map_url).await;
      return;
    }

    if meta.deferred_inline_map
      && let Ok(reply) = self
        .send_bounded("Debugger.getScriptSource", json!({ "scriptId": meta.script_id }))
        .await
      && let Some(src) = reply.get("scriptSource").and_then(Value::as_str)
      && let Ok(Some(sm_ref)) = sourcemap::locate_sourcemap_reference_slice(src.as_bytes())
    {
      self
        .load_source_map(&meta.version_key, &meta.url, sm_ref.get_url())
        .await;
    }
  }

  // ── Tier 2: CSS, Design Tokens, Box Model & Sibling Alignment Math ───────

  /// Tier-2 CSS cascade, design tokens, box model, sibling alignment math, and WCAG contrast.
  async fn resolve_css_provenance(
    &mut self,
    backend_node_id: i64,
    layout: Option<LayoutFacts>,
    resolve_sources: bool,
  ) -> Option<CssProvenance> {
    self.ensure_dom_css_enabled().await.ok()?;

    let mut node_id = self.push_node(backend_node_id).await;
    if node_id.is_none() {
      // A navigation discards the document this session had requested.
      let _ = self.send_bounded("DOM.getDocument", json!({ "depth": 0 })).await;
      node_id = self.push_node(backend_node_id).await;
    }

    let node_id = node_id?;

    let matched_json = self
      .send_bounded("CSS.getMatchedStylesForNode", json!({ "nodeId": node_id }))
      .await
      .ok();

    let computed_json = self
      .send_bounded("CSS.getComputedStyleForNode", json!({ "nodeId": node_id }))
      .await
      .ok();

    let computed_map = parse_computed_style_map(computed_json.as_ref());
    let mut rules = Vec::new();
    let mut token_catalog = Vec::new();
    let mut referenced_vars: Vec<(String, String)> = Vec::new();

    if let Some(ref matched) = matched_json {
      let mut extracted = extract_matched_rules_and_tokens(matched);
      if resolve_sources {
        self.apply_css_source_maps(&mut extracted).await;
      }
      rules = extracted.rules.into_iter().map(|r| r.rule).collect();
      token_catalog = extracted.catalog;
      referenced_vars = extracted.referenced_vars;
    }

    merge_computed_tokens(&computed_map, &mut token_catalog);
    let tokens = build_design_token_matches(&referenced_vars, &computed_map, &token_catalog);

    Some(describe_css(layout, &computed_map, rules, tokens))
  }

  async fn push_node(&self, backend_node_id: i64) -> Option<i64> {
    self
      .send_bounded(
        "DOM.pushNodesByBackendIdsToFrontend",
        json!({ "backendNodeIds": [backend_node_id] }),
      )
      .await
      .ok()?
      .get("nodeIds")?
      .as_array()?
      .first()?
      .as_i64()
      .filter(|&id| id > 0)
  }

  async fn apply_css_source_maps(&mut self, extracted: &mut ExtractedCssData) {
    for rule in &mut extracted.rules {
      if let Some(ref sheet_id) = rule.style_sheet_id
        && let Some(line0) = rule.start_line0
      {
        let col0 = rule.start_col0.unwrap_or(0);
        if let Some((ws, untrusted, mapped_line)) = self.resolve_stylesheet_location(sheet_id, line0, col0).await {
          rule.rule.workspace_file = ws;
          rule.rule.untrusted_source_url = Some(untrusted);
          rule.rule.line = mapped_line;
        }
      }
    }
    for tok in &mut extracted.catalog {
      if let Some(ref sheet_id) = tok.style_sheet_id
        && let Some(line0) = tok.start_line0
        && let Some((ws, untrusted, mapped_line)) = self.resolve_stylesheet_location(sheet_id, line0, 0).await
      {
        tok.workspace_file = ws;
        tok.untrusted_source_url = Some(untrusted);
        tok.line = mapped_line;
      }
    }
  }

  async fn resolve_stylesheet_location(
    &mut self,
    style_sheet_id: &str,
    line0: u32,
    col0: u32,
  ) -> Option<(Option<String>, String, Option<u32>)> {
    let meta = {
      let guard = self
        .stylesheets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      guard.get(style_sheet_id).cloned()
    }?;

    if let Some(ref map_url) = meta.source_map_url
      && !self.source_maps.has_key(Some(style_sheet_id), None)
    {
      self.load_source_map(style_sheet_id, &meta.source_url, map_url).await;
    }

    if let Some(mapped) =
      self
        .source_maps
        .lookup_0based(Some(style_sheet_id), None, line0, col0, self.workspace_root.as_deref())
    {
      return Some((mapped.workspace_file, mapped.untrusted_source_url, Some(mapped.line)));
    }

    if let Some(location) = self.vite_style_location(&meta, line0).await {
      return Some(location);
    }
    if meta.source_url.is_empty() {
      return None;
    }
    let line = line0.saturating_add(meta.start_line).saturating_add(1);
    let loc = self.served_location(&meta.source_url, meta.source_map_url.is_some(), line, 1);
    Some((
      loc.workspace_file,
      loc.untrusted_source_url.unwrap_or_default(),
      loc.line,
    ))
  }

  /// Vite injects styles without a URL or, by default, a source map, but labels the element with the
  /// file. Plain CSS keeps its lines on the way, preprocessed files do not.
  async fn vite_style_location(
    &self,
    meta: &StyleSheetMeta,
    line0: u32,
  ) -> Option<(Option<String>, String, Option<u32>)> {
    let reply = self
      .send_bounded("DOM.describeNode", json!({ "backendNodeId": meta.owner_node? }))
      .await
      .ok()?;
    let attributes = reply.pointer("/node/attributes")?.as_array()?;
    let id = attributes
      .chunks(2)
      .find(|pair| pair.first().and_then(Value::as_str) == Some("data-vite-dev-id"))?
      .get(1)?
      .as_str()?;
    let (file, url) = canonicalize_workspace_source(id, self.workspace_root.as_deref());
    let line = match id.split_once('?') {
      None => id
        .to_ascii_lowercase()
        .ends_with(".css")
        .then(|| line0.saturating_add(1)),
      Some((_, query)) if query.ends_with("lang.css") => {
        let index = query
          .split('&')
          .find_map(|pair| pair.strip_prefix("index="))
          .and_then(|index| index.parse().ok())
          .unwrap_or(0);
        style_block_line(self.workspace_root.as_deref()?, file.as_deref()?, index, line0)
      },
      Some(_) => None,
    };
    Some((Some(file?), url, line))
  }

  /// Resolve ARIA `role`, `accessible_name`, and `states` via `Accessibility.getPartialAXTree`.
  pub async fn resolve_ax_info(&self, backend_node_id: i64) -> AxNodeInfo {
    let Ok(reply) = self
      .send_bounded(
        "Accessibility.getPartialAXTree",
        json!({
          "backendNodeId": backend_node_id,
          "fetchRelatives": true,
        }),
      )
      .await
    else {
      return AxNodeInfo::default();
    };

    parse_partial_ax_tree(&reply, backend_node_id)
  }
}

// ── Tier 3: Causal Full-Stack Bug Context ────────────────────────────────────

/// Collect recent failed (`status >= 400` or network failure) XHR/fetch/GraphQL requests
/// and recent `console.error` / `pageerror` entries from the last `window_ms` milliseconds
/// (defaulting to 10s when `window_ms == 0`).
///
/// Query strings, URL userinfo, and inline credentials are strictly redacted, and static
/// asset / analytics noise is filtered out.
pub async fn collect_causal_context(page: &Page, window_ms: u64) -> CausalContext {
  let effective_window = if window_ms == 0 {
    DEFAULT_CAUSAL_WINDOW_MS
  } else {
    window_ms
  };
  let now_ms = current_epoch_ms();
  let cutoff_ms = now_ms.saturating_sub(effective_window);

  // 1. Recent failed API / XHR / fetch / GraphQL requests.
  let mut failed_requests = Vec::new();
  for req in page.requests() {
    let timing = req.timing();
    let ended_ms = timing.start_time + timing.response_end.max(timing.response_start).max(0.0);
    if timing.start_time > 0.0 && float_ms_to_u64(ended_ms) < cutoff_ms {
      continue;
    }

    let raw_url = req.url();
    let res_type = req.resource_type();
    if is_static_noise_request(raw_url, Some(res_type)) {
      continue;
    }

    let failure_text = req.failure();
    let response_status = req
      .existing_response()
      .await
      .and_then(|resp| u16::try_from(resp.status()).ok());

    let is_failed = failure_text.is_some() || response_status.is_some_and(|s| s >= 400);
    if !is_failed {
      continue;
    }

    failed_requests.push(CausalNetworkFailure {
      method: req.method().to_ascii_uppercase(),
      url: clip(&redact_url_secrets(raw_url), MAX_CAUSAL_TEXT_CHARS).into_owned(),
      status: response_status.unwrap_or(0),
      resource_type: (!res_type.is_empty()).then(|| res_type.to_owned()),
      failure_text: failure_text.map(|t| redact_inline_secrets(&t)),
    });
  }

  if failed_requests.len() > MAX_CAUSAL_ITEMS {
    let drain_count = failed_requests.len() - MAX_CAUSAL_ITEMS;
    failed_requests.drain(..drain_count);
  }

  // 2. Recent `console.error` and uncaught `pageerror` entries.
  let mut console_errors = Vec::new();
  for msg in page.console_messages(ObservedFilter::SinceNavigation) {
    let kind = msg.type_str();
    if kind != "error" && kind != "assert" {
      continue;
    }
    let ts = msg.timestamp();
    if ts > 0 && ts < cutoff_ms {
      continue;
    }
    let loc = msg.location();
    let url = (!loc.url.is_empty()).then(|| clip(&redact_url_secrets(&loc.url), MAX_CAUSAL_TEXT_CHARS).into_owned());
    let line = (loc.line_number > 0).then_some(loc.line_number);
    console_errors.push(CausalConsoleError {
      kind: format!("console.{kind}"),
      text: redact_inline_secrets(&clip(msg.text(), MAX_CAUSAL_TEXT_CHARS)),
      url,
      line,
    });
  }

  for err in page.page_errors(ObservedFilter::SinceNavigation) {
    let details = err.error();
    let raw_text = if details.name.is_empty() {
      details.message.clone()
    } else if details.message.is_empty() {
      details.name.clone()
    } else {
      format!("{}: {}", details.name, details.message)
    };
    let loc = err.location();
    let url = (!loc.url.is_empty()).then(|| clip(&redact_url_secrets(&loc.url), MAX_CAUSAL_TEXT_CHARS).into_owned());
    let line = (loc.line_number > 0).then_some(loc.line_number);
    console_errors.push(CausalConsoleError {
      kind: "pageerror".to_owned(),
      text: redact_inline_secrets(&clip(&raw_text, MAX_CAUSAL_TEXT_CHARS)),
      url,
      line,
    });
  }

  if console_errors.len() > MAX_CAUSAL_ITEMS {
    let drain_count = console_errors.len() - MAX_CAUSAL_ITEMS;
    console_errors.drain(..drain_count);
  }

  CausalContext {
    failed_requests,
    console_errors,
  }
}

// ── Pure Rust Parsing, CSS, Token, Layout, Contrast & Redaction Helpers ──────

/// Parsed stack frame from a React 19 `_debugStack.stack` string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawStackFrame {
  pub function_name: Option<String>,
  pub url: String,
  pub line: u32,
  pub column: u32,
}

/// Whether the call at the 1-based position creates a React element. V8 gives the callee's position,
/// or that of the arguments when the callee is parenthesised.
fn calls_jsx_at(source: &str, line: u32, column: u32) -> bool {
  let index = |n: u32| usize::try_from(n).ok().and_then(|n| n.checked_sub(1));
  let Some((line, column)) = index(line).zip(index(column)) else {
    return false;
  };
  let creates_element = |callee: &str| callee.contains("jsx") || callee.contains("createElement");
  let text = source.lines().nth(line).unwrap_or_default();
  let from_callee: String = text
    .chars()
    .skip(column)
    .take_while(|c| *c != '"' && *c != '\'')
    .take(200)
    .collect();
  if let Some((callee, _)) = from_callee.rsplit_once('(')
    && creates_element(callee)
  {
    return true;
  }
  let before: String = text.chars().take(column).collect();
  from_callee.starts_with('(')
    && before
      .trim_end_matches(')')
      .rsplit(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
      .next()
      .is_some_and(creates_element)
}

/// Parse a React 19 `_debugStack.stack` string (V8 or Firefox/Safari format), filtering out
/// React internals (`react-stack-top-frame`, `fakeJSXCallSite`, `jsxDEV`, `node_modules/react*`).
#[must_use]
pub fn parse_react_debug_stack(stack: &str) -> Vec<RawStackFrame> {
  let mut frames = Vec::new();
  for raw_line in stack.lines() {
    let line = raw_line.trim();
    // Below this marker React runs the component; nothing further down created the element.
    if line.contains("react-stack-bottom-frame") || line.contains("react_stack_bottom_frame") {
      break;
    }
    if line.is_empty()
      || line.starts_with("Error:")
      || line.contains("react-stack-top-frame")
      || line.contains("fakeJSXCallSite")
    {
      continue;
    }

    let parsed = parse_v8_stack_line(line).or_else(|| parse_safari_stack_line(line));
    if let Some(frame) = parsed {
      let fn_name = frame.function_name.as_deref().unwrap_or_default();
      if is_react_internal_frame(fn_name, &frame.url) {
        continue;
      }
      frames.push(frame);
    }
  }
  frames
}

fn parse_v8_stack_line(line: &str) -> Option<RawStackFrame> {
  let rest = line.strip_prefix("at ")?.trim();
  let rest = rest.strip_prefix("async ").map_or(rest, str::trim);

  if let Some((fn_part, inside_paren)) = rest.rsplit_once(" (") {
    let loc_part = inside_paren.strip_suffix(')')?;
    let (url, ln, col) = split_url_line_col(loc_part)?;
    let fn_name = fn_part.trim();
    return Some(RawStackFrame {
      function_name: (!fn_name.is_empty()).then(|| fn_name.to_owned()),
      url: url.to_owned(),
      line: ln,
      column: col,
    });
  }

  let (url, ln, col) = split_url_line_col(rest)?;
  Some(RawStackFrame {
    function_name: None,
    url: url.to_owned(),
    line: ln,
    column: col,
  })
}

fn parse_safari_stack_line(line: &str) -> Option<RawStackFrame> {
  let (fn_part, loc_part) = line.split_once('@')?;
  let (url, ln, col) = split_url_line_col(loc_part.trim())?;
  let fn_name = fn_part.trim();
  Some(RawStackFrame {
    function_name: (!fn_name.is_empty()).then(|| fn_name.to_owned()),
    url: url.to_owned(),
    line: ln,
    column: col,
  })
}

fn split_url_line_col(loc: &str) -> Option<(&str, u32, u32)> {
  let (before_col, col_str) = loc.rsplit_once(':')?;
  let col = col_str.parse::<u32>().ok()?;
  let (url, line_str) = before_col.rsplit_once(':')?;
  let line = line_str.parse::<u32>().ok()?;
  if url.is_empty() {
    return None;
  }
  Some((url, line.max(1), col.max(1)))
}

fn is_react_internal_frame(fn_name: &str, url: &str) -> bool {
  let fn_lower = fn_name.to_ascii_lowercase();
  if matches!(
    fn_lower.as_str(),
    "fakejsxcallsite" | "jsxdev" | "jsx" | "jsxs" | "createelement" | "react-stack-top-frame"
  ) || fn_lower.contains("fakejsxcallsite")
    || fn_lower.contains("jsxdev")
  {
    return true;
  }
  let url_lower = url.to_ascii_lowercase();
  url_lower.contains("node_modules/react")
    || url_lower.contains("node_modules/scheduler")
    || url_lower.contains("node_modules/next/dist/compiled/react")
    || url_lower.contains("react-jsx-dev-runtime")
}

/// Returns `true` when a script URL should be excluded from the ephemeral `Debugger` script index.
#[must_use]
pub fn should_ignore_script_url(url: &str) -> bool {
  let lower = url.trim().to_ascii_lowercase();
  lower.contains("node_modules/")
    || lower.contains("node_modules\\")
    || lower.starts_with("chrome-extension://")
    || lower.starts_with("devtools://")
    || lower.starts_with("extensions::")
}

/// Compute an axis-aligned [`ViewportRect`] from an 8-element CDP quad `[x1, y1, ..., x4, y4]`.
///
/// Handles CSS `transform: rotate(...)` / `skew(...)` accurately by taking the min/max across
/// all four quad vertices.
#[must_use]
pub fn quad_to_axis_aligned_rect(quad: &[f64]) -> Option<ViewportRect> {
  if quad.len() < 8 {
    return None;
  }
  let mut min_x = f64::INFINITY;
  let mut min_y = f64::INFINITY;
  let mut max_x = f64::NEG_INFINITY;
  let mut max_y = f64::NEG_INFINITY;

  for &[x, y] in quad.as_chunks::<2>().0.iter().take(4) {
    if !x.is_finite() || !y.is_finite() {
      return None;
    }
    min_x = min_x.min(x);
    min_y = min_y.min(y);
    max_x = max_x.max(x);
    max_y = max_y.max(y);
  }

  Some(ViewportRect {
    x: min_x,
    y: min_y,
    width: (max_x - min_x).max(0.0),
    height: (max_y - min_y).max(0.0),
  })
}

/// RGBA color with RGB channels in `0.0..=255.0` and alpha in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RgbaColor {
  pub r: f64,
  pub g: f64,
  pub b: f64,
  pub a: f64,
}

/// Parse common CSS color literals (`rgb(...)`, `rgba(...)`, space-separated Color 4 `rgb(r g b / a)`,
/// `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `transparent`, `white`, `black`, `oklch(...)`,
/// `oklab(...)`, `color(srgb ...)`). Colors outside sRGB are clipped to it.
#[must_use]
pub fn parse_css_color(raw: &str) -> Option<RgbaColor> {
  let trimmed = raw.trim();
  if trimmed.eq_ignore_ascii_case("transparent") {
    return Some(RgbaColor {
      r: 0.0,
      g: 0.0,
      b: 0.0,
      a: 0.0,
    });
  }
  if trimmed.eq_ignore_ascii_case("white") {
    return Some(RgbaColor {
      r: 255.0,
      g: 255.0,
      b: 255.0,
      a: 1.0,
    });
  }
  if trimmed.eq_ignore_ascii_case("black") {
    return Some(RgbaColor {
      r: 0.0,
      g: 0.0,
      b: 0.0,
      a: 1.0,
    });
  }

  if let Some(hex) = trimmed.strip_prefix('#') {
    return parse_hex_color(hex);
  }

  let lower = trimmed.to_ascii_lowercase();
  if let Some(color) = parse_css_color4(&lower) {
    return Some(color);
  }
  let inner = lower
    .strip_prefix("rgba(")
    .or_else(|| lower.strip_prefix("rgb("))
    .and_then(|s| s.strip_suffix(')'))?;

  if inner.contains(',') {
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if !(3..=4).contains(&parts.len()) {
      return None;
    }
    let r = parse_rgb_channel(parts[0])?;
    let g = parse_rgb_channel(parts[1])?;
    let b = parse_rgb_channel(parts[2])?;
    let a = if let Some(&alpha_str) = parts.get(3) {
      parse_alpha(alpha_str)?
    } else {
      1.0
    };
    return Some(RgbaColor { r, g, b, a });
  }

  // CSS Color 4 space-separated syntax: `rgb(255 128 0 / 50%)`.
  let (rgb_part, alpha_part) = match inner.split_once('/') {
    Some((lhs, rhs)) => (lhs.trim(), Some(rhs.trim())),
    None => (inner.trim(), None),
  };
  let parts: Vec<&str> = rgb_part.split_whitespace().collect();
  if parts.len() != 3 {
    return None;
  }
  let r = parse_rgb_channel(parts[0])?;
  let g = parse_rgb_channel(parts[1])?;
  let b = parse_rgb_channel(parts[2])?;
  let a = match alpha_part {
    Some(alpha_str) => parse_alpha(alpha_str)?,
    None => 1.0,
  };
  Some(RgbaColor { r, g, b, a })
}

/// The CSS Color 4 notations Chromium keeps in computed values instead of converting to `rgb()`.
fn parse_css_color4(lower: &str) -> Option<RgbaColor> {
  let (function, rest) = lower.split_once('(')?;
  let (components, alpha) = match rest.strip_suffix(')')?.split_once('/') {
    Some((components, alpha)) => (components, parse_alpha(alpha.trim())?),
    None => (rest.strip_suffix(')')?, 1.0),
  };
  let mut parts = components.split_whitespace();
  if function == "color" && parts.next()? != "srgb" {
    return None;
  }
  let mut component = |percent_scale: f64| -> Option<f64> {
    let raw = parts.next()?;
    if raw == "none" {
      return Some(0.0);
    }
    match raw.strip_suffix('%') {
      Some(pct) => pct.parse::<f64>().ok().map(|v| v / 100.0 * percent_scale),
      None => raw.trim_end_matches("deg").parse().ok(),
    }
  };
  let [r, g, b] = match function {
    "color" => [component(1.0)?, component(1.0)?, component(1.0)?],
    "oklab" => oklab_to_srgb(component(1.0)?, component(0.4)?, component(0.4)?),
    "oklch" => {
      let (lightness, chroma, hue) = (component(1.0)?, component(0.4)?, component(1.0)?.to_radians());
      oklab_to_srgb(lightness, chroma * hue.cos(), chroma * hue.sin())
    },
    _ => return None,
  };
  let channel = |v: f64| (v * 255.0).clamp(0.0, 255.0);
  Some(RgbaColor {
    r: channel(r),
    g: channel(g),
    b: channel(b),
    a: alpha,
  })
}

/// Convert `OKLab` to gamma-encoded sRGB (CSS Color 4 sample matrices).
fn oklab_to_srgb(lightness: f64, green_red: f64, blue_yellow: f64) -> [f64; 3] {
  let long = (lightness + 0.396_337_777_4 * green_red + 0.215_803_757_3 * blue_yellow).powi(3);
  let medium = (lightness - 0.105_561_345_8 * green_red - 0.063_854_172_8 * blue_yellow).powi(3);
  let short = (lightness - 0.089_484_177_5 * green_red - 1.291_485_548_0 * blue_yellow).powi(3);
  [
    4.076_741_662_1 * long - 3.307_711_591_3 * medium + 0.230_969_929_2 * short,
    -1.268_438_004_6 * long + 2.609_757_401_1 * medium - 0.341_319_396_5 * short,
    -0.004_196_086_3 * long - 0.703_418_614_7 * medium + 1.707_614_700_9 * short,
  ]
  .map(|linear| {
    if linear <= 0.003_130_8 {
      linear * 12.92
    } else {
      1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
  })
}

fn parse_hex_color(hex: &str) -> Option<RgbaColor> {
  let bytes = hex.as_bytes();
  let nibble = |b: u8| -> Option<u8> {
    match b {
      b'0'..=b'9' => Some(b - b'0'),
      b'a'..=b'f' => Some(b - b'a' + 10),
      b'A'..=b'F' => Some(b - b'A' + 10),
      _ => None,
    }
  };
  let pair = |a: u8, b: u8| -> Option<f64> { Some(f64::from((nibble(a)? << 4) | nibble(b)?)) };
  let dup = |a: u8| -> Option<f64> {
    let n = nibble(a)?;
    Some(f64::from((n << 4) | n))
  };

  match bytes.len() {
    3 => Some(RgbaColor {
      r: dup(bytes[0])?,
      g: dup(bytes[1])?,
      b: dup(bytes[2])?,
      a: 1.0,
    }),
    4 => Some(RgbaColor {
      r: dup(bytes[0])?,
      g: dup(bytes[1])?,
      b: dup(bytes[2])?,
      a: dup(bytes[3])? / 255.0,
    }),
    6 => Some(RgbaColor {
      r: pair(bytes[0], bytes[1])?,
      g: pair(bytes[2], bytes[3])?,
      b: pair(bytes[4], bytes[5])?,
      a: 1.0,
    }),
    8 => Some(RgbaColor {
      r: pair(bytes[0], bytes[1])?,
      g: pair(bytes[2], bytes[3])?,
      b: pair(bytes[4], bytes[5])?,
      a: pair(bytes[6], bytes[7])? / 255.0,
    }),
    _ => None,
  }
}

fn parse_rgb_channel(s: &str) -> Option<f64> {
  if let Some(pct) = s.strip_suffix('%') {
    let val = pct.trim().parse::<f64>().ok()?;
    return Some((val * 2.55).clamp(0.0, 255.0));
  }
  let val = s.parse::<f64>().ok()?;
  Some(val.clamp(0.0, 255.0))
}

fn parse_alpha(s: &str) -> Option<f64> {
  if let Some(pct) = s.strip_suffix('%') {
    let val = pct.trim().parse::<f64>().ok()?;
    return Some((val / 100.0).clamp(0.0, 1.0));
  }
  let val = s.parse::<f64>().ok()?;
  Some(val.clamp(0.0, 1.0))
}

/// Alpha-composite `fg` over opaque `bg`.
#[must_use]
pub fn composite_over(fg: RgbaColor, bg: RgbaColor) -> RgbaColor {
  let a = fg.a.clamp(0.0, 1.0);
  let inv = 1.0 - a;
  RgbaColor {
    r: fg.r * a + bg.r * inv,
    g: fg.g * a + bg.g * inv,
    b: fg.b * a + bg.b * inv,
    a: 1.0,
  }
}

/// Compute WCAG 2.1 relative-luminance contrast ratio from foreground color and a stack of
/// element-to-ancestor background colors (bottom-most defaults to opaque white).
///
/// `None` when any color is in a notation [`parse_css_color`] does not read: skipping a layer
/// would report the contrast against whatever happens to lie beneath it.
#[must_use]
pub fn compute_wcag_contrast_ratio(fg_css: &str, bg_stack: &[String]) -> Option<f64> {
  let fg_raw = parse_css_color(fg_css)?;

  // Composite background layers from outermost ancestor down to the element itself over white.
  let mut background = RgbaColor {
    r: 255.0,
    g: 255.0,
    b: 255.0,
    a: 1.0,
  };
  for layer_css in bg_stack.iter().rev() {
    background = composite_over(parse_css_color(layer_css)?, background);
  }

  let foreground = composite_over(fg_raw, background);
  let l1 = relative_luminance(foreground);
  let l2 = relative_luminance(background);
  let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
  let ratio = (lighter + 0.05) / (darker + 0.05);
  Some(round2(ratio))
}

fn relative_luminance(c: RgbaColor) -> f64 {
  let lin = |channel: f64| -> f64 {
    let srgb = (channel / 255.0).clamp(0.0, 1.0);
    if srgb <= 0.04045 {
      srgb / 12.92
    } else {
      ((srgb + 0.055) / 1.055).powf(2.4)
    }
  };
  0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// Extract all CSS custom property names (`--*`, excluding Tailwind `--tw-*`) referenced via `var(...)`.
#[must_use]
pub fn extract_var_references(css_value: &str) -> Vec<String> {
  let mut out = Vec::new();
  let mut remaining = css_value;
  while let Some((_, after_var)) = remaining.split_once("var(") {
    let trimmed = after_var.trim_start();
    if trimmed.starts_with("--") {
      let name: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
      if name.len() > 2 && !name.starts_with("--tw-") && !out.contains(&name) {
        out.push(name);
      }
    }
    remaining = after_var;
  }
  out
}

#[derive(Debug, Clone)]
struct TokenCatalogEntry {
  name: String,
  value: String,
  workspace_file: Option<String>,
  untrusted_source_url: Option<String>,
  line: Option<u32>,
  style_sheet_id: Option<String>,
  start_line0: Option<u32>,
}

fn build_design_token_matches(
  referenced_vars: &[(String, String)],
  computed_map: &FxHashMap<String, String>,
  catalog: &[TokenCatalogEntry],
) -> Vec<DesignTokenMatch> {
  let mut out: Vec<DesignTokenMatch> = Vec::new();
  let mut referenced_props: FxHashSet<String> = FxHashSet::default();

  // 1. Directly referenced `var(--*)` custom properties.
  for (prop, var_name) in referenced_vars {
    referenced_props.insert(prop.clone());
    if out
      .iter()
      .any(|t| t.name == *var_name && t.property.as_deref() == Some(prop.as_str()))
    {
      continue;
    }
    let cat = catalog.iter().find(|c| c.name == *var_name);
    let value = computed_map
      .get(var_name)
      .filter(|v| !v.is_empty())
      .cloned()
      .or_else(|| cat.map(|c| c.value.clone()))
      .unwrap_or_default();
    if value.is_empty() {
      continue;
    }
    out.push(DesignTokenMatch {
      name: var_name.clone(),
      value,
      property: Some(prop.clone()),
      suggested: false,
      workspace_file: cat.and_then(|c| c.workspace_file.clone()),
      untrusted_source_url: cat.and_then(|c| c.untrusted_source_url.clone()),
      line: cat.and_then(|c| c.line),
    });
    if out.len() >= MAX_DESIGN_TOKENS {
      return out;
    }
  }

  // 2. Suggest nearest `:root` / `@theme` token for raw literal values on key design properties.
  for &prop in TOKEN_SUGGEST_PROPS {
    if out.len() >= MAX_DESIGN_TOKENS {
      break;
    }
    if referenced_props.contains(prop) {
      continue;
    }
    let Some(raw_val) = computed_map.get(prop) else {
      continue;
    };
    if let Some(suggestion) = suggest_nearest_token(prop, raw_val, catalog)
      && !out
        .iter()
        .any(|t| t.name == suggestion.name && t.property == suggestion.property)
    {
      out.push(suggestion);
    }
  }

  out
}

fn suggest_nearest_token(prop: &str, raw_value: &str, catalog: &[TokenCatalogEntry]) -> Option<DesignTokenMatch> {
  if is_color_property(prop) {
    let target = parse_css_color(raw_value)?;
    if target.a <= 0.01 {
      return None;
    }
    let mut best: Option<(f64, &TokenCatalogEntry)> = None;
    for entry in catalog {
      if entry.name.starts_with("--tw-") {
        continue;
      }
      let Some(cand) = parse_css_color(&entry.value) else {
        continue;
      };
      if (cand.a - target.a).abs() > 0.05 {
        continue;
      }
      let dr = cand.r - target.r;
      let dg = cand.g - target.g;
      let db = cand.b - target.b;
      let dist = (dr * dr + dg * dg + db * db).sqrt();
      if dist <= 24.0 && best.is_none_or(|(best_dist, _)| dist < best_dist) {
        best = Some((dist, entry));
      }
    }
    let (_, matched) = best?;
    return Some(DesignTokenMatch {
      name: matched.name.clone(),
      value: matched.value.clone(),
      property: Some(prop.to_owned()),
      suggested: true,
      workspace_file: matched.workspace_file.clone(),
      untrusted_source_url: matched.untrusted_source_url.clone(),
      line: matched.line,
    });
  }

  // Length-based token suggestion (border-radius, padding, gap, font-size).
  let target_px = parse_css_length_px(raw_value)?;
  if target_px <= 0.0 {
    return None;
  }
  let mut best: Option<(f64, &TokenCatalogEntry)> = None;
  for entry in catalog {
    if entry.name.starts_with("--tw-") || !token_name_matches_length_prop(&entry.name, prop) {
      continue;
    }
    let Some(cand_px) = parse_css_length_px(&entry.value) else {
      continue;
    };
    let delta = (cand_px - target_px).abs();
    if delta <= 2.0 && best.is_none_or(|(best_delta, _)| delta < best_delta) {
      best = Some((delta, entry));
    }
  }
  let (_, matched) = best?;
  Some(DesignTokenMatch {
    name: matched.name.clone(),
    value: matched.value.clone(),
    property: Some(prop.to_owned()),
    suggested: true,
    workspace_file: matched.workspace_file.clone(),
    untrusted_source_url: matched.untrusted_source_url.clone(),
    line: matched.line,
  })
}

fn is_color_property(prop: &str) -> bool {
  matches!(prop, "color" | "background-color" | "border-color")
}

fn token_name_matches_length_prop(token_name: &str, prop: &str) -> bool {
  let lower = token_name.to_ascii_lowercase();
  match prop {
    "border-radius" => lower.contains("radius") || lower.contains("rounded"),
    "font-size" => lower.contains("font-size") || lower.contains("text-"),
    "padding" | "gap" => {
      lower.contains("space") || lower.contains("spacing") || lower.contains("gap") || lower.contains("pad")
    },
    _ => false,
  }
}

fn parse_css_length_px(raw: &str) -> Option<f64> {
  let trimmed = raw.trim();
  if let Some(num) = trimmed.strip_suffix("px") {
    return num.trim().parse::<f64>().ok();
  }
  if let Some(num) = trimmed.strip_suffix("rem") {
    return num.trim().parse::<f64>().ok().map(|v| v * 16.0);
  }
  None
}

/// Parent container CSS layout metadata used by [`compute_sibling_alignment`].
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParentLayoutMeta {
  pub display: Option<String>,
  pub flex_direction: Option<String>,
  pub align_items: Option<String>,
  pub justify_content: Option<String>,
  pub gap: Option<String>,
  pub grid_template_columns: Option<String>,
}

/// Compute sibling alignment geometry (baseline delta, heights, measured inter-sibling gaps).
#[must_use]
pub fn compute_sibling_alignment(
  parent: &ParentLayoutMeta,
  sibling_index: usize,
  sibling_rects: &[ViewportRect],
) -> SiblingAlignment {
  let sibling_count = sibling_rects.len();
  let sibling_heights_px: Vec<f64> = sibling_rects.iter().map(|r| round1(r.height)).collect();

  // Determine whether siblings are laid out horizontally or vertically.
  let is_column = parent
    .flex_direction
    .as_deref()
    .is_some_and(|d| d.starts_with("column"))
    || (sibling_rects.len() >= 2
      && parent
        .display
        .as_deref()
        .is_none_or(|d| !d.contains("flex") && !d.contains("grid"))
      && sibling_rects[1].y >= sibling_rects[0].y + sibling_rects[0].height * 0.5);

  let mut measured_gaps_px = Vec::new();
  if sibling_rects.len() >= 2 {
    for pair in sibling_rects.windows(2) {
      let gap = if is_column {
        pair[1].y - (pair[0].y + pair[0].height)
      } else {
        pair[1].x - (pair[0].x + pair[0].width)
      };
      if gap.is_finite() && gap >= -1.0 {
        measured_gaps_px.push(round1(gap.max(0.0)));
      }
    }
  }

  // Compute vertical center misalignment relative to nearest adjacent sibling.
  let baseline_delta_px = sibling_rects.get(sibling_index).and_then(|el| {
    let neighbor = sibling_index
      .checked_sub(1)
      .and_then(|prev| sibling_rects.get(prev))
      .or_else(|| sibling_rects.get(sibling_index + 1))?;
    let el_center_y = el.y + el.height / 2.0;
    let neighbor_center_y = neighbor.y + neighbor.height / 2.0;
    Some(round2(el_center_y - neighbor_center_y))
  });

  SiblingAlignment {
    parent_display: parent.display.clone(),
    flex_direction: parent.flex_direction.clone(),
    align_items: parent.align_items.clone(),
    justify_content: parent.justify_content.clone(),
    gap: parent.gap.clone().filter(|g| g != "normal" && g != "0px"),
    grid_template_columns: parent.grid_template_columns.clone().filter(|g| g != "none"),
    sibling_index,
    sibling_count,
    baseline_delta_px,
    sibling_heights_px,
    measured_gaps_px,
  }
}

// ── CDP CSS Matched Rules Filtering & Inheritance ────────────────────────────

struct PendingCssRule {
  rule: CssRuleMatch,
  style_sheet_id: Option<String>,
  start_line0: Option<u32>,
  start_col0: Option<u32>,
}

struct ExtractedCssData {
  rules: Vec<PendingCssRule>,
  catalog: Vec<TokenCatalogEntry>,
  referenced_vars: Vec<(String, String)>,
}

fn extract_matched_rules_and_tokens(matched: &Value) -> ExtractedCssData {
  let mut rules = Vec::new();
  let mut catalog = Vec::new();
  let mut referenced_vars = Vec::new();
  let mut directly_declared_typo: FxHashSet<String> = FxHashSet::default();

  // 1. Inline style declarations.
  if let Some(inline_style) = matched.get("inlineStyle") {
    let decls = extract_clean_declarations(inline_style, &mut catalog, &mut referenced_vars, None, None);
    for (prop, _) in &decls {
      if INHERITED_TYPO_PROPS.contains(&prop.as_str()) {
        directly_declared_typo.insert(prop.clone());
      }
    }
    if !decls.is_empty() {
      rules.push(PendingCssRule {
        rule: CssRuleMatch {
          selector: "element.style".to_owned(),
          layer: None,
          media: None,
          container_query: None,
          pseudo: None,
          inherited: false,
          workspace_file: None,
          untrusted_source_url: None,
          line: None,
          declarations: decls,
        },
        style_sheet_id: None,
        start_line0: None,
        start_col0: None,
      });
    }
  }

  // 2. Direct matched CSS rules (filter user-agent, filter `--tw-*`, compact `@layer utilities`).
  //    CDP lists them weakest first, the catalog keeps the first definition it is given.
  let mut direct_tokens: Vec<Vec<TokenCatalogEntry>> = Vec::new();
  for entry in matched
    .get("matchedCSSRules")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
  {
    let Some(rule_obj) = entry.get("rule") else {
      continue;
    };
    if is_user_agent_rule(rule_obj) {
      continue;
    }
    let mut tokens = Vec::new();
    if let Some(pending) = process_css_rule(
      rule_obj,
      None,
      false,
      None,
      &mut tokens,
      &mut referenced_vars,
      &mut directly_declared_typo,
    ) {
      rules.push(pending);
    }
    direct_tokens.push(tokens);
  }
  for tokens in direct_tokens.into_iter().rev() {
    merge_tokens(&mut catalog, tokens);
  }

  // 3. `::before` and `::after` pseudo-elements.
  let mut pseudo_tokens = Vec::new();
  extract_pseudo_rules(matched, &mut rules, &mut pseudo_tokens, &mut referenced_vars);

  // 4. Inherited rules: walk closest ancestor outward for winning typography/color declarations
  //    AND harvest `:root`/`html` custom properties into the token catalog.
  extract_inherited_rules(
    matched,
    directly_declared_typo,
    &mut rules,
    &mut catalog,
    &mut referenced_vars,
  );
  merge_tokens(&mut catalog, pseudo_tokens);

  ExtractedCssData {
    rules,
    catalog,
    referenced_vars,
  }
}

fn merge_tokens(catalog: &mut Vec<TokenCatalogEntry>, tokens: Vec<TokenCatalogEntry>) {
  for token in tokens {
    if !catalog.iter().any(|c| c.name == token.name) {
      catalog.push(token);
    }
  }
}

fn extract_pseudo_rules(
  matched: &Value,
  rules: &mut Vec<PendingCssRule>,
  catalog: &mut Vec<TokenCatalogEntry>,
  referenced_vars: &mut Vec<(String, String)>,
) {
  for pseudo_block in matched
    .get("pseudoElements")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
  {
    let Some(pseudo_type) = pseudo_block.get("pseudoType").and_then(Value::as_str) else {
      continue;
    };
    let pseudo_label = match pseudo_type {
      "before" => "::before",
      "after" => "::after",
      _ => continue,
    };
    let mut ignored_typo = FxHashSet::default();
    for entry in pseudo_block
      .get("matches")
      .and_then(Value::as_array)
      .into_iter()
      .flatten()
    {
      let Some(rule_obj) = entry.get("rule") else {
        continue;
      };
      if is_user_agent_rule(rule_obj) {
        continue;
      }
      if let Some(pending) = process_css_rule(
        rule_obj,
        Some(pseudo_label),
        false,
        None,
        catalog,
        referenced_vars,
        &mut ignored_typo,
      ) {
        rules.push(pending);
      }
    }
  }
}

fn extract_inherited_rules(
  matched: &Value,
  mut won_inherited: FxHashSet<String>,
  rules: &mut Vec<PendingCssRule>,
  catalog: &mut Vec<TokenCatalogEntry>,
  referenced_vars: &mut Vec<(String, String)>,
) {
  for ancestor in matched.get("inherited").and_then(Value::as_array).into_iter().flatten() {
    if let Some(inline_style) = ancestor.get("inlineStyle") {
      let decls = extract_clean_declarations(inline_style, catalog, referenced_vars, None, None);
      let winning: Vec<(String, String)> = decls
        .into_iter()
        .filter(|(prop, _)| INHERITED_TYPO_PROPS.contains(&prop.as_str()) && won_inherited.insert(prop.clone()))
        .collect();
      if !winning.is_empty() {
        rules.push(PendingCssRule {
          rule: CssRuleMatch {
            selector: "inherited element.style".to_owned(),
            layer: None,
            media: None,
            container_query: None,
            pseudo: None,
            inherited: true,
            workspace_file: None,
            untrusted_source_url: None,
            line: None,
            declarations: winning,
          },
          style_sheet_id: None,
          start_line0: None,
          start_col0: None,
        });
      }
    }

    let ancestor_rules = ancestor
      .get("matchedCSSRules")
      .and_then(Value::as_array)
      .map_or_default(Vec::as_slice);

    for entry in ancestor_rules.iter().rev() {
      let Some(rule_obj) = entry.get("rule") else {
        continue;
      };
      if is_user_agent_rule(rule_obj) {
        continue;
      }
      if let Some(pending) = process_css_rule(
        rule_obj,
        None,
        true,
        Some(&mut won_inherited),
        catalog,
        referenced_vars,
        &mut FxHashSet::default(),
      ) {
        rules.push(pending);
      }
    }
  }
}

fn process_css_rule(
  rule_obj: &Value,
  pseudo: Option<&str>,
  inherited: bool,
  won_inherited: Option<&mut FxHashSet<String>>,
  catalog: &mut Vec<TokenCatalogEntry>,
  referenced_vars: &mut Vec<(String, String)>,
  directly_declared_typo: &mut FxHashSet<String>,
) -> Option<PendingCssRule> {
  let selector = rule_obj
    .get("selectorList")
    .and_then(|s| s.get("text"))
    .and_then(Value::as_str)
    .unwrap_or_default()
    .trim()
    .to_owned();

  let layer = extract_rule_layers(rule_obj);
  let media = extract_rule_media(rule_obj);
  let container_query = extract_rule_container_queries(rule_obj);
  let style_sheet_id = rule_obj.get("styleSheetId").and_then(Value::as_str).map(str::to_owned);
  let start_line0 = rule_obj
    .get("selectorList")
    .and_then(|s| s.get("range"))
    .or_else(|| rule_obj.get("style").and_then(|s| s.get("range")))
    .and_then(|r| r.get("startLine"))
    .and_then(Value::as_u64)
    .and_then(|n| u32::try_from(n).ok());
  let start_col0 = rule_obj
    .get("selectorList")
    .and_then(|s| s.get("range"))
    .or_else(|| rule_obj.get("style").and_then(|s| s.get("range")))
    .and_then(|r| r.get("startColumn"))
    .and_then(Value::as_u64)
    .and_then(|n| u32::try_from(n).ok());

  let style_obj = rule_obj.get("style")?;
  let all_decls = extract_clean_declarations(
    style_obj,
    catalog,
    referenced_vars,
    style_sheet_id.as_deref(),
    start_line0,
  );

  // Compact Tailwind `@layer utilities` rules into classes + computed values instead of
  // emitting dozens of generated single-property utility rules (still record their var() refs above).
  if is_tailwind_utilities_layer(layer.as_deref()) {
    for (prop, _) in &all_decls {
      if !inherited && INHERITED_TYPO_PROPS.contains(&prop.as_str()) {
        directly_declared_typo.insert(prop.clone());
      }
    }
    return None;
  }

  let declarations: Vec<(String, String)> = if inherited {
    let won = won_inherited?;
    all_decls
      .into_iter()
      .filter(|(prop, _)| INHERITED_TYPO_PROPS.contains(&prop.as_str()) && won.insert(prop.clone()))
      .collect()
  } else {
    for (prop, _) in &all_decls {
      if INHERITED_TYPO_PROPS.contains(&prop.as_str()) {
        directly_declared_typo.insert(prop.clone());
      }
    }
    all_decls
  };

  if declarations.is_empty() {
    return None;
  }

  Some(PendingCssRule {
    rule: CssRuleMatch {
      selector,
      layer,
      media,
      container_query,
      pseudo: pseudo.map(str::to_owned),
      inherited,
      workspace_file: None,
      untrusted_source_url: None,
      line: start_line0.map(|l| l.saturating_add(1)),
      declarations,
    },
    style_sheet_id,
    start_line0,
    start_col0,
  })
}

fn extract_clean_declarations(
  style_obj: &Value,
  catalog: &mut Vec<TokenCatalogEntry>,
  referenced_vars: &mut Vec<(String, String)>,
  style_sheet_id: Option<&str>,
  rule_line0: Option<u32>,
) -> Vec<(String, String)> {
  let mut decls = Vec::new();
  for prop in style_obj
    .get("cssProperties")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
  {
    if prop.get("disabled").and_then(Value::as_bool) == Some(true) {
      continue;
    }
    if prop.get("parsedOk").and_then(Value::as_bool) == Some(false) {
      continue;
    }
    let Some(name) = prop.get("name").and_then(Value::as_str).map(str::trim) else {
      continue;
    };
    let Some(val) = prop.get("value").and_then(Value::as_str).map(str::trim) else {
      continue;
    };
    if name.is_empty() || val.is_empty() {
      continue;
    }

    // Filter out Tailwind v4 `@property --tw-*` generated noise completely.
    if name.starts_with("--tw-") {
      continue;
    }

    // Collect custom property definitions (`--*`) into the active design-token catalog.
    if name.starts_with("--") {
      let prop_line0 = prop
        .get("range")
        .and_then(|r| r.get("startLine"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .or(rule_line0);
      if !catalog.iter().any(|c| c.name == name) {
        catalog.push(TokenCatalogEntry {
          name: name.to_owned(),
          value: clip(val, MAX_CSS_TEXT_CHARS).into_owned(),
          workspace_file: None,
          untrusted_source_url: None,
          line: prop_line0.map(|l| l.saturating_add(1)),
          style_sheet_id: style_sheet_id.map(str::to_owned),
          start_line0: prop_line0,
        });
      }
      continue;
    }

    // Record any `var(--*)` references in this property value.
    for var_name in extract_var_references(val) {
      referenced_vars.push((name.to_owned(), var_name));
    }

    let important = prop.get("important").and_then(Value::as_bool) == Some(true);
    let val = &*clip(val, MAX_CSS_TEXT_CHARS);
    let formatted_val = if important {
      format!("{val} !important")
    } else {
      val.to_owned()
    };
    decls.push((name.to_owned(), formatted_val));
  }
  decls
}

fn is_user_agent_rule(rule_obj: &Value) -> bool {
  rule_obj
    .get("origin")
    .and_then(Value::as_str)
    .is_some_and(|o| o.eq_ignore_ascii_case("user-agent"))
}

fn is_tailwind_utilities_layer(layer: Option<&str>) -> bool {
  layer.is_some_and(|l| l.split('.').any(|seg| seg.trim().eq_ignore_ascii_case("utilities")))
}

fn extract_rule_layers(rule_obj: &Value) -> Option<String> {
  let names: Vec<&str> = rule_obj
    .get("layers")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
    // CDP lists the innermost layer first.
    .rev()
    .filter_map(|l| l.get("text").and_then(Value::as_str))
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .collect();
  (!names.is_empty()).then(|| names.join("."))
}

fn extract_rule_media(rule_obj: &Value) -> Option<String> {
  let queries: Vec<&str> = rule_obj
    .get("media")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
    .filter(|m| {
      m.get("source")
        .and_then(Value::as_str)
        .is_none_or(|s| s == "mediaRule" || s == "importRule")
    })
    .filter_map(|m| m.get("text").and_then(Value::as_str))
    .map(str::trim)
    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
    .collect();
  (!queries.is_empty()).then(|| queries.join(" and "))
}

fn extract_rule_container_queries(rule_obj: &Value) -> Option<String> {
  let queries: Vec<&str> = rule_obj
    .get("containerQueries")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
    .filter_map(|c| c.get("text").and_then(Value::as_str))
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .collect();
  (!queries.is_empty()).then(|| queries.join(" and "))
}

fn parse_computed_style_map(computed_json: Option<&Value>) -> FxHashMap<String, String> {
  let mut map = FxHashMap::default();
  for entry in computed_json
    .and_then(|v| v.get("computedStyle"))
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
  {
    if let (Some(name), Some(val)) = (
      entry.get("name").and_then(Value::as_str),
      entry.get("value").and_then(Value::as_str),
    ) {
      map.insert(name.to_owned(), val.to_owned());
    }
  }
  add_computed_shorthands(&mut map);
  map
}

/// CDP reports computed longhands only. Rebuild the shorthands read here, serialized the way
/// `getComputedStyle(el).getPropertyValue(shorthand)` does so the two compare equal.
fn add_computed_shorthands(map: &mut FxHashMap<String, String>) {
  const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
  const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-right", "bottom-left"];
  let four = |names: [String; 4]| -> Option<[String; 4]> {
    let [a, b, c, d] = names.map(|name| map.get(&name).filter(|v| !v.is_empty()).cloned());
    Some([a?, b?, c?, d?])
  };

  let mut shorthands: Vec<(&str, String)> = Vec::new();
  for (shorthand, prefix, suffix) in [
    ("padding", "padding-", ""),
    ("margin", "margin-", ""),
    ("border-width", "border-", "-width"),
    ("border-color", "border-", "-color"),
  ] {
    if let Some(values) = four(SIDES.map(|side| format!("{prefix}{side}{suffix}"))) {
      shorthands.push((shorthand, collapse_sides(&values)));
    }
  }
  if let Some(corners) = four(CORNERS.map(|corner| format!("border-{corner}-radius"))) {
    let radii = |axis: usize| {
      corners.clone().map(|corner| {
        let mut parts = corner.split(' ');
        let horizontal = parts.next().unwrap_or_default().to_owned();
        match parts.next() {
          Some(vertical) if axis == 1 => vertical.to_owned(),
          _ => horizontal,
        }
      })
    };
    let (horizontal, vertical) = (radii(0), radii(1));
    shorthands.push((
      "border-radius",
      if horizontal == vertical {
        collapse_sides(&horizontal)
      } else {
        format!("{} / {}", collapse_sides(&horizontal), collapse_sides(&vertical))
      },
    ));
  }
  if let (Some(row), Some(column)) = (map.get("row-gap"), map.get("column-gap")) {
    shorthands.push((
      "gap",
      if row == column {
        row.clone()
      } else {
        format!("{row} {column}")
      },
    ));
  }
  for (name, value) in shorthands {
    map.entry(name.to_owned()).or_insert(value);
  }
}

fn collapse_sides([top, right, bottom, left]: &[String; 4]) -> String {
  if left != right {
    format!("{top} {right} {bottom} {left}")
  } else if bottom != top {
    format!("{top} {right} {bottom}")
  } else if right != top {
    format!("{top} {right}")
  } else {
    top.clone()
  }
}

/// Roles the role selector engine accepts (`validRoles` in `injected/roleUtils.ts`).
const ARIA_ROLES: &[&str] = &[
  "alert",
  "alertdialog",
  "application",
  "article",
  "banner",
  "blockquote",
  "button",
  "caption",
  "cell",
  "checkbox",
  "code",
  "columnheader",
  "combobox",
  "complementary",
  "contentinfo",
  "definition",
  "deletion",
  "dialog",
  "directory",
  "document",
  "emphasis",
  "feed",
  "figure",
  "form",
  "generic",
  "grid",
  "gridcell",
  "group",
  "heading",
  "img",
  "insertion",
  "link",
  "list",
  "listbox",
  "listitem",
  "log",
  "main",
  "mark",
  "marquee",
  "math",
  "meter",
  "menu",
  "menubar",
  "menuitem",
  "menuitemcheckbox",
  "menuitemradio",
  "navigation",
  "none",
  "note",
  "option",
  "paragraph",
  "presentation",
  "progressbar",
  "radio",
  "radiogroup",
  "region",
  "row",
  "rowgroup",
  "rowheader",
  "scrollbar",
  "search",
  "searchbox",
  "separator",
  "slider",
  "spinbutton",
  "status",
  "strong",
  "subscript",
  "superscript",
  "switch",
  "tab",
  "table",
  "tablist",
  "tabpanel",
  "term",
  "textbox",
  "time",
  "timer",
  "toolbar",
  "tooltip",
  "tree",
  "treegrid",
  "treeitem",
];

/// Translate a role from Chromium's accessibility tree to the ARIA role locators use. `None` for
/// Chromium's internal roles (`StaticText`, `LabelText`), which no locator can match.
pub(crate) fn aria_role(raw: &str) -> Option<&'static str> {
  let raw = match raw.trim() {
    "image" => "img",
    other => other,
  };
  ARIA_ROLES.iter().copied().find(|role| *role == raw)
}

/// A page-supplied name made safe to print on one line of an agent's brief.
fn page_name(raw: &str) -> String {
  let flat: String = raw
    .chars()
    .map(|ch| {
      if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
        ' '
      } else {
        ch
      }
    })
    .filter(|ch| *ch != '`')
    .take(MAX_PAGE_NAME_CHARS)
    .collect();
  flat.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Cut `raw` to at most `max` characters, marking the cut.
fn clip(raw: &str, max: usize) -> std::borrow::Cow<'_, str> {
  match raw.char_indices().nth(max) {
    Some((end, _)) => format!("{}\u{2026}", raw.get(..end).unwrap_or_default()).into(),
    None => raw.into(),
  }
}

fn is_file_url(raw: &str) -> bool {
  raw.get(..7).is_some_and(|head| head.eq_ignore_ascii_case("file://"))
}

// ── AX Tree Parsing ──────────────────────────────────────────────────────────

fn parse_partial_ax_tree(reply: &Value, target_backend_node_id: i64) -> AxNodeInfo {
  let Some(nodes) = reply.get("nodes").and_then(Value::as_array) else {
    return AxNodeInfo::default();
  };

  let target_node = nodes
    .iter()
    .find(|n| n.get("backendDOMNodeId").and_then(Value::as_i64) == Some(target_backend_node_id))
    .or_else(|| {
      nodes
        .iter()
        .find(|n| n.get("ignored").and_then(Value::as_bool) != Some(true))
    });

  let Some(node) = target_node else {
    return AxNodeInfo::default();
  };

  let role = node
    .get("role")
    .and_then(|r| r.get("value"))
    .and_then(Value::as_str)
    .and_then(aria_role)
    .filter(|r| !matches!(*r, "none" | "presentation" | "generic"))
    .map(str::to_owned);

  let accessible_name = node
    .get("name")
    .and_then(|n| n.get("value"))
    .and_then(Value::as_str)
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(str::to_owned);

  let mut states = Vec::new();
  for prop in node.get("properties").and_then(Value::as_array).into_iter().flatten() {
    let Some(prop_name) = prop.get("name").and_then(Value::as_str) else {
      continue;
    };
    let Some(prop_val) = prop.get("value").and_then(|v| v.get("value")) else {
      continue;
    };
    match prop_val {
      Value::Bool(true) => states.push(prop_name.to_owned()),
      Value::String(s) if !s.is_empty() && s != "false" => {
        states.push(format!("{prop_name}={s}"));
      },
      Value::Number(n) if matches!(prop_name, "level" | "valuemin" | "valuemax" | "valuenow") => {
        states.push(format!("{prop_name}={n}"));
      },
      _ => {},
    }
  }

  AxNodeInfo {
    role,
    accessible_name,
    states,
  }
}

// ── Secret Redaction & Static Noise Filtering for Causal Context ─────────────

/// Redact URL userinfo (`user:pass@`), sensitive query and fragment parameters, and JWT-like values.
#[must_use]
pub fn redact_url_secrets(raw_url: &str) -> String {
  let trimmed = raw_url.trim();
  let Ok(mut parsed) = Url::parse(trimmed) else {
    return redact_inline_secrets(trimmed);
  };

  let _ = parsed.set_username("");
  let _ = parsed.set_password(None);

  if parsed.query().is_some() {
    let pairs: Vec<(String, String)> = parsed
      .query_pairs()
      .map(|(k, v)| {
        let sensitive_key = is_sensitive_key(&k);
        let jwt_like = v.starts_with("eyJ") && v.matches('.').count() >= 2;
        if sensitive_key || jwt_like {
          (k.into_owned(), "[REDACTED]".to_owned())
        } else {
          (k.into_owned(), v.into_owned())
        }
      })
      .collect();
    let mut serializer = parsed.query_pairs_mut();
    serializer.clear();
    for (k, v) in pairs {
      serializer.append_pair(&k, &v);
    }
  }

  if let Some(fragment) = parsed.fragment() {
    let redacted = redact_inline_secrets(fragment);
    parsed.set_fragment(Some(&redacted));
  }

  parsed.into()
}

/// Redact credentials in free text: `Bearer`/`Basic` tokens, JWTs, URL userinfo, and the values of
/// sensitive keys written as `key=value`, `key: value`, or JSON. Runs of whitespace collapse to one
/// space.
#[must_use]
pub fn redact_inline_secrets(text: &str) -> String {
  let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
  let mut out = String::with_capacity(flat.len());
  let mut rest = flat.as_str();
  while !rest.is_empty() {
    if let Some(after_scheme) = rest.strip_prefix("://") {
      out.push_str("://");
      rest = after_scheme;
      let authority_end = rest
        .find(|c: char| matches!(c, '/' | '?' | '#' | '"' | '\'' | '`') || c.is_whitespace())
        .unwrap_or(rest.len());
      if let Some((authority, _)) = rest.split_at_checked(authority_end)
        && let Some((userinfo, _)) = authority.rsplit_once('@')
      {
        rest = rest.get(userinfo.len() + 1..).unwrap_or_default();
      }
      continue;
    }

    let word_len = rest.find(|c: char| !is_token_char(c)).unwrap_or(rest.len());
    if word_len == 0 {
      let Some(ch) = rest.chars().next() else { break };
      out.push(ch);
      rest = rest.get(ch.len_utf8()..).unwrap_or_default();
      continue;
    }
    let Some((word, after)) = rest.split_at_checked(word_len) else {
      break;
    };
    rest = after;

    if word.starts_with("eyJ") && word.matches('.').count() >= 2 {
      out.push_str("[REDACTED_JWT]");
    } else if is_auth_scheme(word)
      && let Some(credential) = rest.strip_prefix(' ')
    {
      out.push_str(word);
      out.push_str(" [REDACTED]");
      rest = credential.trim_start_matches(|c: char| !is_value_end(c));
    } else {
      out.push_str(word);
      if let Some((separator, value)) = split_sensitive_value(word, rest) {
        out.push_str(separator);
        out.push_str("[REDACTED]");
        rest = skip_secret_value(value, separator);
      }
    }
  }
  out
}

fn is_token_char(c: char) -> bool {
  c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn is_value_end(c: char) -> bool {
  c.is_whitespace()
    || matches!(
      c,
      '&' | ',' | ';' | ')' | '}' | ']' | '"' | '\'' | '`' | '<' | '>' | '#'
    )
}

fn is_auth_scheme(word: &str) -> bool {
  word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic")
}

/// Compare ignoring case and separators, so `apiKey`, `api-key` and `api_key` are one key.
fn is_sensitive_key(raw: &str) -> bool {
  let key: String = raw
    .chars()
    .filter(char::is_ascii_alphanumeric)
    .map(|c| c.to_ascii_lowercase())
    .collect();
  REDACTED_QUERY_KEYS
    .iter()
    .any(|known| known.bytes().filter(|b| *b != b'_').eq(key.bytes()))
    || ["token", "secret", "password", "apikey"]
      .iter()
      .any(|suffix| key.ends_with(suffix))
}

/// When `word` is a sensitive key followed by `=` or `:`, split `rest` into that separator (with
/// any quotes around it) and the value.
fn split_sensitive_value<'a>(word: &str, rest: &'a str) -> Option<(&'a str, &'a str)> {
  if !is_sensitive_key(word) {
    return None;
  }
  let is_quote = |c: char| matches!(c, '"' | '\'' | '`' | '\\');
  let after_key = rest.trim_start_matches(|c| is_quote(c) || c == ' ');
  let after_separator = after_key.strip_prefix(['=', ':'])?;
  // `code: 500` and `key: 3` are ordinary prose; the same words only name a secret in `k=v`.
  if after_key.starts_with(':')
    && matches!(
      word.to_ascii_lowercase().as_str(),
      "code" | "key" | "sid" | "sig" | "auth"
    )
  {
    return None;
  }
  let value = after_separator.trim_start_matches(|c| is_quote(c) || c == ' ');
  if value.is_empty() || value.starts_with(['{', '[', ',', '}']) {
    return None;
  }
  let separator = rest.get(..rest.len() - value.len())?;
  Some((separator, value))
}

fn skip_secret_value<'a>(value: &'a str, separator: &str) -> &'a str {
  if let Some(quote) = separator.chars().last().filter(|c| matches!(c, '"' | '\'' | '`')) {
    return value.find(quote).and_then(|end| value.get(end..)).unwrap_or_default();
  }
  let after = value.trim_start_matches(|c| !is_value_end(c));
  let consumed = value.get(..value.len() - after.len()).unwrap_or_default();
  match after.strip_prefix(' ') {
    Some(credential) if is_auth_scheme(consumed) => credential.trim_start_matches(|c| !is_value_end(c)),
    _ => after,
  }
}

/// Returns `true` when a failed request URL/resource type is static asset or analytics noise.
#[must_use]
pub fn is_static_noise_request(raw_url: &str, resource_type: Option<&str>) -> bool {
  if let Some(rt) = resource_type {
    let lower = rt.to_ascii_lowercase();
    if STATIC_NOISE_RESOURCE_TYPES.contains(&lower.as_str()) {
      return true;
    }
    if matches!(lower.as_str(), "xhr" | "fetch") {
      // Still drop analytics endpoints even if sent via fetch/XHR.
      return is_analytics_url(raw_url);
    }
  }

  let Ok(parsed) = Url::parse(raw_url.trim()) else {
    return true;
  };
  if !matches!(parsed.scheme(), "http" | "https") {
    return true;
  }
  if is_analytics_url(raw_url) {
    return true;
  }
  let path_lower = parsed.path().to_ascii_lowercase();
  STATIC_NOISE_EXTENSIONS.iter().any(|ext| path_lower.ends_with(ext))
}

fn is_analytics_url(raw_url: &str) -> bool {
  let Ok(parsed) = Url::parse(raw_url.trim()) else {
    return false;
  };
  let Some(host) = parsed.host_str() else {
    return false;
  };
  let host_lower = host.to_ascii_lowercase();
  ANALYTICS_NOISE_HOSTS.iter().any(|suffix| {
    host_lower == *suffix
      || host_lower
        .strip_suffix(suffix)
        .is_some_and(|prefix| prefix.ends_with('.'))
  })
}

fn extract_harvested_entries(props: &Value) -> (FxHashMap<usize, String>, FxHashMap<usize, String>) {
  let mut meta_by_idx = FxHashMap::default();
  let mut fn_by_idx = FxHashMap::default();
  for prop in props.get("result").and_then(Value::as_array).into_iter().flatten() {
    let Some(name) = prop.get("name").and_then(Value::as_str) else {
      continue;
    };
    if let Some(idx_str) = name.strip_prefix('m')
      && let Ok(idx) = idx_str.parse::<usize>()
      && let Some(val) = prop.get("value").and_then(|v| v.get("value")).and_then(Value::as_str)
    {
      meta_by_idx.insert(idx, val.to_owned());
    } else if let Some(idx_str) = name.strip_prefix('f')
      && let Ok(idx) = idx_str.parse::<usize>()
      && let Some(fn_oid) = prop
        .get("value")
        .and_then(|v| v.get("objectId"))
        .and_then(Value::as_str)
    {
      fn_by_idx.insert(idx, fn_oid.to_owned());
    }
  }
  (meta_by_idx, fn_by_idx)
}

fn apply_harvested_function_entry(meta_raw: &str, loc: ResolvedFnLocation, provenance: &mut SourceProvenance) {
  let mut parts = meta_raw.split('\t');
  let kind = parts.next().unwrap_or_default();
  let source = parts.next().unwrap_or_default();
  let event = parts.next().unwrap_or_default();
  let fn_name_hint = parts.next().unwrap_or_default();

  if kind == "component" {
    if let Some(ref mut known) = provenance.component
      && known.line.is_none()
      && known.workspace_file.is_some()
      && known.workspace_file == loc.workspace_file
    {
      known.line = loc.line;
      known.column = loc.column;
    }
    let needs_fill = provenance
      .component
      .as_ref()
      .is_none_or(|c| c.workspace_file.is_none() && c.untrusted_source_url.is_none());
    if needs_fill {
      let comp_name = provenance
        .component
        .as_ref()
        .map(|c| c.component.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| (!fn_name_hint.is_empty()).then(|| fn_name_hint.to_owned()))
        .or_else(|| loc.function_name.clone())
        .unwrap_or_else(|| "Anonymous".to_owned());
      let env = provenance.component.as_ref().and_then(|c| c.env.clone());
      provenance.component = Some(OwnerFrame {
        component: page_name(&comp_name),
        env,
        workspace_file: loc.workspace_file,
        untrusted_source_url: loc.untrusted_source_url,
        line: loc.line,
        column: loc.column,
      });
    }
  } else if kind == "handler" {
    let handler = HandlerProvenance {
      event: event.to_owned(),
      source: source.to_owned(),
      function_name: loc
        .function_name
        .or_else(|| (!fn_name_hint.is_empty()).then(|| fn_name_hint.to_owned()))
        .map(|name| page_name(&name)),
      workspace_file: loc.workspace_file,
      untrusted_source_url: loc.untrusted_source_url,
      line: loc.line,
      column: loc.column,
    };
    push_unique_handler(&mut provenance.handlers, handler);
  }
}

struct InspectedFnProps {
  fn_name: Option<String>,
  next_target_id: Option<String>,
  location: Option<(String, u32, u32)>,
}

fn inspect_function_properties(props: &Value) -> InspectedFnProps {
  let mut fn_name = None;
  for prop in props.get("result").and_then(Value::as_array).into_iter().flatten() {
    if prop.get("name").and_then(Value::as_str) == Some("name")
      && let Some(n) = prop.get("value").and_then(|v| v.get("value")).and_then(Value::as_str)
    {
      let raw = n.trim();
      let trimmed = raw.strip_prefix("bound ").unwrap_or(raw);
      if !trimmed.is_empty() {
        fn_name = Some(trimmed.to_owned());
        break;
      }
    }
  }

  let mut next_target_id = None;
  let mut location = None;
  for internal in props
    .get("internalProperties")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
  {
    let Some(name) = internal.get("name").and_then(Value::as_str) else {
      continue;
    };
    if name == "[[TargetFunction]]"
      && let Some(target_oid) = internal
        .get("value")
        .and_then(|v| v.get("objectId"))
        .and_then(Value::as_str)
    {
      next_target_id = Some(target_oid.to_owned());
    } else if name == "[[FunctionLocation]]"
      && let Some(val) = internal.get("value").and_then(|v| v.get("value"))
      && let (Some(script_id), Some(line0), Some(col0)) = (
        val.get("scriptId").and_then(Value::as_str),
        val
          .get("lineNumber")
          .and_then(Value::as_u64)
          .and_then(|n| u32::try_from(n).ok()),
        val
          .get("columnNumber")
          .and_then(Value::as_u64)
          .and_then(|n| u32::try_from(n).ok()),
      )
    {
      location = Some((script_id.to_owned(), line0, col0));
    }
  }

  InspectedFnProps {
    fn_name,
    next_target_id,
    location,
  }
}

/// Add the custom properties the element inherits, which the rules matched for it do not all define.
fn merge_computed_tokens(computed: &FxHashMap<String, String>, catalog: &mut Vec<TokenCatalogEntry>) {
  let known: FxHashSet<String> = catalog.iter().map(|token| token.name.clone()).collect();
  let mut inherited: Vec<_> = computed
    .iter()
    .filter(|(name, value)| {
      name.starts_with("--") && !name.starts_with("--tw-") && !value.is_empty() && !known.contains(*name)
    })
    .collect();
  inherited.sort_unstable();
  for (name, value) in inherited.into_iter().take(MAX_INHERITED_TOKENS) {
    catalog.push(TokenCatalogEntry {
      name: name.clone(),
      value: clip(value, MAX_CSS_TEXT_CHARS).into_owned(),
      workspace_file: None,
      untrusted_source_url: None,
      line: None,
      style_sheet_id: None,
      start_line0: None,
    });
  }
}

fn build_box_model_summary(
  rect: ViewportRect,
  probe: Option<&LayoutFacts>,
  computed_map: &FxHashMap<String, String>,
) -> BoxModelSummary {
  let overflow_x = probe.is_some_and(|p| p.overflow_x);
  let overflow_y = probe.is_some_and(|p| p.overflow_y);
  let is_interactive = probe.is_some_and(|p| p.is_interactive);
  let small_touch_target =
    is_interactive && rect.width > 0.0 && rect.height > 0.0 && (rect.width < 44.0 || rect.height < 44.0);
  BoxModelSummary {
    width: round1(rect.width),
    height: round1(rect.height),
    padding: computed_map.get("padding").cloned().filter(|v| v != "0px"),
    margin: computed_map.get("margin").cloned().filter(|v| v != "0px"),
    border: computed_map.get("border-width").cloned().filter(|v| v != "0px"),
    overflow_x,
    overflow_y,
    small_touch_target,
  }
}

// ── Internal Deserialization & Math Helpers ──────────────────────────────────

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tier1ProbeOutput {
  #[serde(default)]
  framework: Option<String>,
  #[serde(default)]
  component: Option<RawOwnerMeta>,
  #[serde(default)]
  owners: Vec<RawOwnerMeta>,
  #[serde(default)]
  island: Option<RawOwnerMeta>,
  #[serde(default)]
  has_handlers: bool,
  #[serde(default)]
  has_component_fn: bool,
  #[serde(default)]
  has_angular_context: bool,
}

/// Put what [`TIER1_META_PROBE_JS`] found in the shape a debugger lists properties in. Stacks read
/// `name@url:1:2` outside V8, which writes `at name (url:1:2)`, and that is what is parsed.
const AS_V8_PROPERTIES_JS: &str = r"
  if (!found) return null;
  const frame = (_, name, at) => name ? '    at ' + name + ' (' + at + ')' : '    at ' + at;
  const stack = value => String(value?.stack ?? value).split('\n')
    .map(line => line.replace(/^\s*([^@\s]*)@(.+:\d+:\d+)$/, frame)).join('\n');
  return { result: Object.keys(found).map(name => ({
    name,
    value: name === 'json' ? { value: found[name] } : { description: 'Error\n' + stack(found[name]) },
  })) };
";

/// The source map a script declares on its last line.
const DECLARED_MAP_JS: &str = r"(async url => {
  const text = await (await fetch(url, { cache: 'force-cache' })).text();
  return text.match(/\/\/[#@]\s*sourceMappingURL=(\S+)\s*$/)?.[1] ?? null;
})";

/// Where components are written, read through the page itself in browsers without a debugger to
/// ask. Frameworks that record source positions, and stacks mapped through the page's source
/// maps, answer as in Chromium. Where an event handler is written only a debugger knows.
#[derive(Default)]
pub(crate) struct PageSourceMaps {
  maps: SourceMapCache,
}

impl PageSourceMaps {
  pub(crate) fn set_policy(&mut self, policy: Option<NavigationPolicy>) {
    self.maps.set_navigation_policy(policy);
  }

  /// Everything about an element that can be told without a debugger.
  pub(crate) async fn resolve(
    &mut self,
    page: &Arc<Page>,
    world: &PrivateWorld,
    node: &PrivateNode,
    root: Option<&Path>,
    resolve_sources: bool,
  ) -> Option<ResolvedElementProvenance> {
    let element = world.element(node).await.ok()?;
    let ax = read_ax_info(page, &element, node.frame()).await;
    let source = if resolve_sources {
      self.resolve_source(world, node, &element, root).await
    } else {
      None
    };
    let _ = element.dispose().await;
    let read = format!(
      "const style = getComputedStyle(this);
       return Object.fromEntries({}.map(name => [name, style.getPropertyValue(name)]));",
      json!(COMPUTED_BY_SCRIPT)
    );
    let computed: FxHashMap<String, String> = probe(world, node, "computed", &read).await.unwrap_or_default();
    let css = describe_css(LayoutFacts::read(world, node).await, &computed, Vec::new(), Vec::new());
    Some(ResolvedElementProvenance {
      source,
      css: Some(css),
      ax,
    })
  }

  async fn resolve_source(
    &mut self,
    world: &PrivateWorld,
    node: &PrivateNode,
    element: &ElementHandle,
    root: Option<&Path>,
  ) -> Option<SourceProvenance> {
    let probe = format!(
      "function() {{
        {DOM_LIB_JS}{PROBE_LIB_JS}{FRAMEWORK_LIB_JS}
        const found = (function() {{ {TIER1_META_PROBE_JS} }}).call(this);
        {AS_V8_PROPERTIES_JS}
      }}"
    );
    let found = element
      .any_element()
      .call_js_fn_value(&probe)
      .await
      .map_err(|error| tracing::debug!(target: "ferridriver::annotate", %error, "component probe failed"))
      .ok()??;
    let probe = parse_tier1_probe(&found)?;
    let mut provenance = SourceProvenance {
      framework: probe.framework.clone(),
      component: None,
      owner_stack: Vec::new(),
      island: None,
      handlers: Vec::new(),
    };
    if let Some(component) = probe.component.as_ref() {
      provenance.component = Some(self.owner_frame(world, node, component, root).await);
    }
    for owner in &probe.owners {
      let frame = self.owner_frame(world, node, owner, root).await;
      if provenance.owner_stack.last() != Some(&frame) {
        provenance.owner_stack.push(frame);
      }
    }
    if let Some(island) = probe.island.as_ref() {
      provenance.island = Some(self.owner_frame(world, node, island, root).await);
    }
    let known = provenance.framework.is_some() || provenance.component.is_some() || !provenance.owner_stack.is_empty();
    known.then_some(provenance)
  }

  async fn owner_frame(
    &mut self,
    world: &PrivateWorld,
    node: &PrivateNode,
    raw: &RawOwnerMeta,
    root: Option<&Path>,
  ) -> OwnerFrame {
    if let Some(frame) = raw.recorded_position(root) {
      return frame;
    }
    let mut frame = OwnerFrame {
      component: page_name(&raw.name),
      env: raw.env.clone(),
      workspace_file: None,
      untrusted_source_url: None,
      line: None,
      column: None,
    };
    let Some(top) = raw.creation_stack().into_iter().next() else {
      return frame;
    };
    self.load(world, node, &top.url).await;
    if let Some(mapped) = self
      .maps
      .lookup_1based(None, Some(&top.url), top.line, top.column, root)
    {
      frame.workspace_file = mapped.workspace_file;
      frame.untrusted_source_url = Some(mapped.untrusted_source_url);
      frame.line = Some(mapped.line);
      frame.column = Some(mapped.column);
    } else {
      let (named, untrusted) = canonicalize_workspace_source(&top.url, root);
      frame.workspace_file = named.or_else(|| workspace_file_for_asset(&top.url, root));
      frame.untrusted_source_url = Some(untrusted);
      frame.line = Some(top.line);
      frame.column = Some(top.column);
    }
    frame
  }

  /// Load the source map of a script the page runs, having the page read the script: it is the
  /// one with the session to.
  async fn load(&mut self, world: &PrivateWorld, node: &PrivateNode, url: &str) {
    if self.maps.has_key(None, Some(url)) || !url.starts_with("http") {
      return;
    }
    let read = format!("{DECLARED_MAP_JS}({})", json!(url));
    let declared = tokio::time::timeout(SOURCE_MAP_BUDGET, world.evaluate(node.frame(), &read)).await;
    if let Ok(Ok(Some(Value::String(map_url)))) = declared
      && let Err(error) = self.maps.load_for_asset(None, url, &map_url).await
    {
      tracing::debug!(target: "ferridriver::annotate", url, %error, "source map not loaded");
    }
  }
}

/// Read the `{ json, e0, e1, ... }` object [`TIER1_META_PROBE_JS`] returns, putting the text of
/// each harvested `Error` where the metadata refers to it.
fn parse_tier1_probe(props: &Value) -> Option<Tier1ProbeOutput> {
  let entries = props.get("result")?.as_array()?;
  let value_of = |name: &str| {
    entries
      .iter()
      .find(|prop| prop.get("name").and_then(Value::as_str) == Some(name))
      .and_then(|prop| prop.get("value"))
  };
  let mut probe: Tier1ProbeOutput = match serde_json::from_str(value_of("json")?.get("value")?.as_str()?) {
    Ok(probe) => probe,
    Err(error) => {
      tracing::debug!(target: "ferridriver::annotate", %error, "component probe answered in an unexpected shape");
      return None;
    },
  };
  for frame in probe.component.iter_mut().chain(&mut probe.owners) {
    if let Some(index) = frame.stack_error {
      frame.stack_str = value_of(&format!("e{index}"))
        .and_then(|error| error.get("description"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    }
  }
  Some(probe)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawOwnerMeta {
  #[serde(default)]
  name: String,
  #[serde(default)]
  env: Option<String>,
  #[serde(default)]
  file: Option<String>,
  #[serde(default)]
  line: Option<u32>,
  #[serde(default)]
  column: Option<u32>,
  #[serde(default)]
  stack_str: Option<String>,
  /// Index of the harvested `Error` holding the stack.
  #[serde(default)]
  stack_error: Option<usize>,
  #[serde(default)]
  stack_frames: Vec<RawStackTuple>,
}

impl RawOwnerMeta {
  /// The position the framework itself recorded: React up to 18, Vue, Svelte, Astro.
  fn recorded_position(&self, root: Option<&Path>) -> Option<OwnerFrame> {
    let file = self.file.as_deref().filter(|file| !file.trim().is_empty())?;
    let (workspace_file, untrusted) = canonicalize_workspace_source(file, root);
    Some(OwnerFrame {
      component: page_name(&self.name),
      env: self.env.clone(),
      workspace_file,
      untrusted_source_url: Some(untrusted),
      line: self.line.map(|line| line.max(1)),
      column: self.column.map(|column| column.max(1)),
    })
  }

  /// The stack React 19 keeps of where an element was created, without React's own frames.
  fn creation_stack(&self) -> Vec<RawStackFrame> {
    let frames: Vec<RawStackFrame> = self
      .stack_frames
      .iter()
      .filter(|tuple| !tuple.url.trim().is_empty() && !is_react_internal_frame(&tuple.name, &tuple.url))
      .map(|tuple| RawStackFrame {
        function_name: (!tuple.name.is_empty()).then(|| tuple.name.clone()),
        url: tuple.url.clone(),
        line: tuple.line.max(1),
        column: tuple.column.max(1),
      })
      .collect();
    if frames.is_empty() {
      return self.stack_str.as_deref().map_or_default(parse_react_debug_stack);
    }
    frames
  }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStackTuple {
  #[serde(default)]
  name: String,
  #[serde(default)]
  url: String,
  #[serde(default)]
  line: u32,
  #[serde(default)]
  column: u32,
}

struct ResolvedFnLocation {
  function_name: Option<String>,
  workspace_file: Option<String>,
  untrusted_source_url: Option<String>,
  line: Option<u32>,
  column: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LayoutFacts {
  #[serde(default)]
  classes: Vec<String>,
  #[serde(default)]
  overflow_x: bool,
  #[serde(default)]
  overflow_y: bool,
  #[serde(default)]
  is_interactive: bool,
  #[serde(default)]
  el_rect: Option<ViewportRect>,
  #[serde(default)]
  parent: Option<ParentLayoutMeta>,
  #[serde(default)]
  sibling_index: usize,
  #[serde(default)]
  sibling_rects: Vec<ViewportRect>,
  #[serde(default)]
  fg_color: Option<String>,
  /// `None` when an image or gradient paints part of the backdrop.
  #[serde(default)]
  bg_colors: Option<Vec<String>>,
}

impl LayoutFacts {
  pub(crate) async fn read(world: &PrivateWorld, node: &PrivateNode) -> Option<Self> {
    probe(
      world,
      node,
      "layout",
      &format!("{BACKDROP_LIB_JS}{TIER2_LAYOUT_PROBE_JS}"),
    )
    .await
  }
}

/// What a pin says of its element's styles, whoever read them.
fn describe_css(
  layout: Option<LayoutFacts>,
  computed: &FxHashMap<String, String>,
  rules: Vec<CssRuleMatch>,
  tokens: Vec<DesignTokenMatch>,
) -> CssProvenance {
  let own = KEY_COMPUTED_STYLES.iter().filter_map(|&(css_name, camel_name)| {
    let value = computed.get(css_name).filter(|value| !value.is_empty())?;
    Some((camel_name.to_owned(), value.clone()))
  });
  let facts = layout.as_ref();
  let alignment = facts.and_then(|facts| {
    let parent = facts.parent.as_ref()?;
    (!facts.sibling_rects.is_empty())
      .then(|| compute_sibling_alignment(parent, facts.sibling_index, &facts.sibling_rects))
  });
  let contrast_ratio = facts.and_then(|facts| {
    let fg = facts.fg_color.as_ref().or_else(|| computed.get("color"))?;
    compute_wcag_contrast_ratio(fg, facts.bg_colors.as_deref()?)
  });
  CssProvenance {
    computed: own.collect(),
    rules,
    tokens,
    box_model: facts
      .and_then(|facts| facts.el_rect)
      .map(|rect| build_box_model_summary(rect, facts, computed)),
    layout: alignment,
    contrast_ratio,
    classes: layout.map_or_default(|facts| facts.classes),
  }
}

/// Role, accessible name and states by the engine locators use.
async fn read_ax_info(page: &Arc<Page>, element: &ElementHandle, frame: Option<&str>) -> AxNodeInfo {
  #[derive(Deserialize)]
  struct Read {
    role: Option<String>,
    name: Option<String>,
    states: Vec<String>,
  }
  const READ_JS: &str = "function() {
    const states = [];
    for (const name of ['expanded', 'selected', 'pressed', 'checked', 'current', 'invalid', 'busy']) {
      const value = this.getAttribute('aria-' + name);
      if (value === 'true') states.push(name);
      else if (value && value !== 'false') states.push(name + '=' + value);
    }
    if (this.checked === true && !states.includes('checked')) states.push('checked');
    if (window.__fd.getAriaDisabled(this)) states.push('disabled');
    if (this.required === true) states.push('required');
    if (this === document.activeElement) states.push('focused');
    return { role: window.__fd.getAriaRole(this), name: window.__fd.getAccessibleName(this, false), states };
  }";
  let engine = match frame {
    // Evaluating anything that names the engine puts it in the frame.
    Some(frame) => page
      .inner()
      .evaluate_in_frame("typeof window.__fd", frame)
      .await
      .map(|_| ()),
    None => page.inner().ensure_engine_injected().await,
  };
  let read = match engine {
    Ok(()) => element.any_element().call_js_fn_value(READ_JS).await,
    Err(error) => Err(error),
  };
  let read = read
    .map_err(|error| tracing::debug!(target: "ferridriver::annotate", %error, "cannot read the element's role"))
    .ok()
    .flatten()
    .and_then(|read| serde_json::from_value::<Read>(read).ok());
  let Some(read) = read else {
    return AxNodeInfo::default();
  };
  AxNodeInfo {
    role: read
      .role
      .as_deref()
      .and_then(aria_role)
      .filter(|role| !matches!(*role, "none" | "presentation" | "generic"))
      .map(str::to_owned),
    accessible_name: read
      .name
      .map(|name| name.trim().to_owned())
      .filter(|name| !name.is_empty()),
    states: read.states,
  }
}

fn push_unique_handler(handlers: &mut Vec<HandlerProvenance>, candidate: HandlerProvenance) {
  let exists = handlers.iter().any(|h| {
    h.event == candidate.event
      && h.source == candidate.source
      && h.workspace_file == candidate.workspace_file
      && h.untrusted_source_url == candidate.untrusted_source_url
      && h.line == candidate.line
      && h.column == candidate.column
  });
  if !exists {
    handlers.push(candidate);
  }
}

fn current_epoch_ms() -> u64 {
  let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
  u64::try_from(dur.as_millis()).unwrap_or(u64::MAX)
}

#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "non-negative epoch millisecond timestamps fit safely in u64 after clamping"
)]
fn float_ms_to_u64(ms: f64) -> u64 {
  if !ms.is_finite() || ms <= 0.0 {
    return 0;
  }
  ms.trunc() as u64
}

fn round1(v: f64) -> f64 {
  (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
  (v * 100.0).round() / 100.0
}

// ── Read-Only Main-World JavaScript Probes ───────────────────────────────────

/// Helpers for reading framework internals off a DOM node without running a page getter.
const FRAMEWORK_LIB_JS: &str = r"
  function ownData(obj, key) {
    if (!obj || (typeof obj !== 'object' && typeof obj !== 'function')) return undefined;
    try {
      const desc = Object.getOwnPropertyDescriptor(obj, key);
      return desc && ('value' in desc) ? desc.value : undefined;
    } catch { return undefined; }
  }
  function ownKeys(obj) {
    if (!obj || (typeof obj !== 'object' && typeof obj !== 'function')) return [];
    try { return Object.getOwnPropertyNames(obj); } catch { return []; }
  }
  // Vue and Svelte key their handler records by a module-private Symbol.
  function ownSymbolData(obj, label) {
    for (const symbol of Object.getOwnPropertySymbols(obj)) {
      if (String(symbol) === 'Symbol(' + label + ')') return ownData(obj, symbol);
    }
    return undefined;
  }
  // Framework-delegated handlers of one node as [source, event, function].
  function handlersOf(node) {
    const found = [];
    const add = (source, event, fn) => { if (typeof fn === 'function') found.push([source, event, fn]); };
    const addAll = (source, event, value) => {
      if (Array.isArray(value)) for (const fn of value) add(source, event, fn);
      else add(source, event, value);
    };
    for (const k of ownKeys(node)) {
      if (k.startsWith('__reactProps$')) {
        const props = ownData(node, k);
        for (const pk of ownKeys(props)) {
          if (/^on[A-Z]/.test(pk)) add('react', pk, ownData(props, pk));
        }
      } else if (/^__[a-z]+$/.test(k) && !k.startsWith('__vue') && !k.startsWith('__svelte') && !k.startsWith('__ng')) {
        const v = ownData(node, k);
        add('svelte', k.slice(2), Array.isArray(v) ? v[0] : v);
      } else if (k.startsWith('$$') && !k.endsWith('Data')) {
        add('solid', k.slice(2), ownData(node, k));
      }
    }
    const invokers = ownData(node, '_vei') || ownSymbolData(node, '_vei');
    for (const k of ownKeys(invokers)) addAll('vue', k, ownData(ownData(invokers, k), 'value'));
    const delegated = ownSymbolData(node, 'events');
    for (const k of ownKeys(delegated)) {
      const v = ownData(delegated, k);
      add('svelte', k, Array.isArray(v) ? v[0] : v);
    }
    return found;
  }
  function nearestFiber(el) {
    for (let cur = el, depth = 0; cur && depth <= 4; cur = parentElementOf(cur), depth++) {
      for (const k of ownKeys(cur)) {
        if (k.startsWith('__reactFiber$') || k.startsWith('__reactInternalInstance$')) return ownData(cur, k);
      }
    }
    return null;
  }
  // The component whose JSX created this fiber: `_debugOwner` in development, otherwise the
  // closest composite ancestor.
  function reactOwner(fiber) {
    const owner = ownData(fiber, '_debugOwner') || ownData(fiber, 'owner');
    if (owner) return owner;
    if (ownData(fiber, '_debugOwner') === null || typeof ownData(fiber, 'type') !== 'string') return null;
    for (let cur = ownData(fiber, 'return'), depth = 0; cur && depth < 16; cur = ownData(cur, 'return'), depth++) {
      if (reactComponentFn(cur)) return cur;
    }
    return null;
  }
  function reactComponentFn(fiber) {
    let t = ownData(fiber, 'type') || ownData(fiber, 'elementType');
    for (let i = 0; i < 4 && t && typeof t === 'object'; i++) {
      t = ownData(t, 'type') || ownData(t, 'render') || ownData(ownData(t, '_payload'), '_result');
    }
    return typeof t === 'function' ? t : null;
  }
  // The instance whose template contains the node.
  function vueInstance(el) {
    for (let cur = el, depth = 0; cur && depth <= 4; cur = parentElementOf(cur), depth++) {
      const instance = ownData(cur, '__vueParentComponent');
      if (instance) return instance;
    }
    return null;
  }
  // Constructor of the custom element the node is, or lives in the shadow tree of.
  function customElementOf(el) {
    const host = rootOf(el).host || (el.tagName && el.tagName.indexOf('-') !== -1 ? el : null);
    if (!host) return null;
    const ctor = host.constructor;
    const registered = typeof ctor === 'function' && ctor !== HTMLElement;
    return { tag: host.tagName.toLowerCase(), ctor: registered ? ctor : null };
  }
";

/// Tier-1 read-only framework & handler-presence probe (`throwOnSideEffect: true`). Returns
/// `{ json, e0, e1, ... }`, see [`ProvenanceResolver::run_tier1_probe`].
const TIER1_META_PROBE_JS: &str = r"
  const el = this;
  if (!el || typeof el !== 'object') return null;

  const errors = [];
  const done = (meta) => {
    const out = { json: JSON.stringify(meta) };
    for (let i = 0; i < errors.length; i++) out['e' + i] = errors[i];
    return out;
  };

  function strVal(v) { return typeof v === 'string' && v.length > 0 ? v : null; }
  function numVal(v) { return typeof v === 'number' && Number.isFinite(v) && v >= 0 ? Math.floor(v) : null; }

  function reactName(t) {
    if (typeof t === 'string') return t;
    let cur = t;
    for (let i = 0; i < 4 && cur; i++) {
      const dn = strVal(ownData(cur, 'displayName'));
      if (dn) return dn;
      const nm = strVal(ownData(cur, 'name'));
      if (nm) return nm;
      if (typeof cur === 'object') {
        cur = ownData(cur, 'type') || ownData(cur, 'render') || ownData(ownData(cur, '_payload'), '_result');
      } else {
        break;
      }
    }
    return '';
  }

  function readDebugStack(raw) {
    if (typeof raw === 'string') return { stackStr: raw };
    if (Array.isArray(raw)) {
      const stackFrames = [];
      for (let i = 0; i < raw.length && stackFrames.length < 16; i++) {
        const item = raw[i];
        if (Array.isArray(item) && item.length >= 3) {
          stackFrames.push({
            name: typeof item[0] === 'string' ? item[0] : '',
            url: typeof item[1] === 'string' ? item[1] : '',
            line: numVal(item[2]) || 1,
            column: numVal(item[3]) || 1,
          });
        }
      }
      return { stackFrames };
    }
    if (raw && typeof raw === 'object') {
      const direct = strVal(ownData(raw, 'stack'));
      if (direct) return { stackStr: direct };
      errors.push(raw);
      return { stackError: errors.length - 1 };
    }
    return {};
  }

  // Where the JSX creating this fiber (or server component) is written.
  function creationSite(node) {
    const dbgSrc = ownData(node, '_debugSource');
    const site = readDebugStack(ownData(node, '_debugStack') || ownData(node, 'debugStack') || ownData(node, 'stack'));
    site.file = strVal(ownData(dbgSrc, 'fileName'));
    site.line = numVal(ownData(dbgSrc, 'lineNumber'));
    site.column = numVal(ownData(dbgSrc, 'columnNumber'));
    return site;
  }

  function reactFrame(owner, site) {
    site.name = strVal(ownData(owner, 'name')) || reactName(ownData(owner, 'type') || ownData(owner, 'elementType')) || 'Anonymous';
    site.env = strVal(ownData(owner, 'env'));
    return site;
  }

  function parseAstroLoc(locAttr) {
    if (typeof locAttr !== 'string') return { line: null, column: null };
    const idx = locAttr.indexOf(':');
    if (idx < 0) return { line: numVal(Number(locAttr)), column: null };
    const l = Number(locAttr.slice(0, idx));
    const c = Number(locAttr.slice(idx + 1));
    return { line: numVal(l), column: numVal(c) };
  }

  // Always check nearest <astro-island> host composition.
  let island = null;
  try {
    let hostIsland = el;
    while (hostIsland && hostIsland.nodeName !== 'ASTRO-ISLAND') hostIsland = parentElementOf(hostIsland);
    if (hostIsland) {
      const compUrl = hostIsland.getAttribute('component-url');
      const compExport = hostIsland.getAttribute('component-export') || 'default';
      const srcFile = hostIsland.getAttribute('data-astro-source-file') || compUrl;
      const loc = parseAstroLoc(hostIsland.getAttribute('data-astro-source-loc'));
      const clientDir = hostIsland.getAttribute('client');
      island = {
        name: compExport === 'default' ? 'astro-island' : compExport,
        env: clientDir ? 'client:' + clientDir : 'Island',
        file: srcFile || null,
        line: loc.line,
        column: loc.column,
        stackStr: null,
        stackFrames: [],
      };
    }
  } catch {}

  // Check for framework-delegated event handlers up to 4 ancestors.
  const handlerSources = [];
  for (let cur = el, depth = 0; cur && depth <= 4; cur = parentElementOf(cur), depth++) {
    for (const [source] of handlersOf(cur)) handlerSources.push(source);
  }
  const hasHandlers = handlerSources.length > 0;

  let framework = null;
  let component = null;
  const owners = [];
  let hasComponentFn = false;

  // 1. React <= 18 & React 19.1+ / RSC. A creation site lies in the source of the owner, so each
  //    frame pairs a component with the site of what it rendered: the element itself first, then
  //    the call site of each component on the way up.
  const fiber = nearestFiber(el);
  if (fiber && typeof fiber === 'object') {
    framework = 'react';
    const seen = [fiber];
    let rendered = fiber;
    let owner = reactOwner(fiber);
    hasComponentFn = !!reactComponentFn(owner);
    if (owner) {
      while (owner && typeof owner === 'object' && owners.length < 6 && seen.indexOf(owner) === -1) {
        seen.push(owner);
        const frame = reactFrame(owner, creationSite(rendered));
        if (!component) component = frame; else owners.push(frame);
        rendered = owner;
        owner = reactOwner(owner);
      }
    } else {
      component = reactFrame(fiber, creationSite(fiber));
    }

    // Server components that produced this subtree without being its JSX owner.
    for (const node of seen.slice()) {
      const info = ownData(node, '_debugInfo');
      if (!Array.isArray(info)) continue;
      for (const entry of info) {
        if (owners.length >= 8) break;
        if (seen.indexOf(entry) !== -1 || !strVal(ownData(entry, 'env')) || !strVal(ownData(entry, 'name'))) continue;
        seen.push(entry);
        owners.push(reactFrame(entry, {}));
      }
    }

    return done({ framework, component, owners, island, hasHandlers, hasComponentFn });
  }

  // 2. Vue 3
  const vueComp = vueInstance(el);
  if (vueComp && typeof vueComp === 'object') {
    framework = 'vue';
    // A single file component records no line; its compiled template does through its source map.
    hasComponentFn = typeof ownData(ownData(vueComp, 'type'), 'render') === 'function';
    const seen = [];
    let cur = vueComp;
    for (let depth = 0; depth <= 6 && cur && typeof cur === 'object'; depth++) {
      if (seen.indexOf(cur) !== -1) break;
      seen.push(cur);
      const t = ownData(cur, 'type');
      const name = strVal(ownData(t, '__name')) || strVal(ownData(t, 'name')) || 'VueComponent';
      const file = strVal(ownData(t, '__file'));
      const frame = { name, env: null, file, line: null, column: null, stackStr: null, stackFrames: [] };
      if (!component) component = frame; else owners.push(frame);
      const vnode = ownData(cur, 'vnode');
      const slotCtx = ownData(vnode, 'ctx');
      cur = (slotCtx && slotCtx !== cur) ? slotCtx : ownData(cur, 'parent');
    }
    return done({ framework, component, owners, island, hasHandlers, hasComponentFn });
  }

  // 3. Svelte 4 / 5
  let svelteMeta = null;
  {
    let cur = el;
    for (let depth = 0; depth <= 4 && cur && !svelteMeta; depth++) {
      svelteMeta = ownData(cur, '__svelte_meta');
      cur = parentElementOf(cur);
    }
  }
  if (svelteMeta && typeof svelteMeta === 'object') {
    framework = 'svelte';
    const frameAt = (file, line, column) => ({
      name: (file && file.split('/').pop()) || 'SvelteComponent', file, line, column,
    });
    const loc = ownData(svelteMeta, 'loc');
    const line = numVal(ownData(loc, 'line'));
    const column = numVal(ownData(loc, 'column'));
    // Svelte 4 counts lines from 0 and is the version that also records a character offset.
    const lineBase = numVal(ownData(loc, 'char')) === null ? 0 : 1;
    component = frameAt(
      strVal(ownData(loc, 'file')),
      line === null ? null : line + lineBase,
      column === null ? null : column + 1,
    );
    // Svelte 5 links the blocks and components being rendered; a component's entry is its call site.
    let entry = ownData(svelteMeta, 'parent');
    for (let depth = 0; depth < 32 && owners.length < 6 && entry; depth++) {
      if (ownData(entry, 'type') === 'component') {
        const col = numVal(ownData(entry, 'column'));
        owners.push(frameAt(strVal(ownData(entry, 'file')), numVal(ownData(entry, 'line')), col === null ? null : col + 1));
      }
      entry = ownData(entry, 'parent');
    }
    return done({ framework, component, owners, island, hasHandlers, hasComponentFn });
  }

  // 4. Astro
  {
    let cur = el;
    for (let depth = 0; depth <= 4 && cur; depth++) {
      const astroFile = cur.getAttribute ? cur.getAttribute('data-astro-source-file') : null;
      if (astroFile) {
        framework = 'astro';
        const loc = parseAstroLoc(cur.getAttribute('data-astro-source-loc'));
        const baseName = astroFile.split('/').pop() || 'AstroComponent';
        component = { name: baseName, env: 'Server', file: astroFile, line: loc.line, column: loc.column, stackStr: null, stackFrames: [] };
        return done({ framework, component, owners, island, hasHandlers, hasComponentFn });
      }
      cur = parentElementOf(cur);
    }
  }

  // 5. Angular. Its debug API writes caches onto the DOM, so it is asked separately.
  if (typeof ownData(ownData(window, 'ng'), 'getComponent') === 'function') {
    for (let cur = el, depth = 0; cur && depth <= 16; cur = parentElementOf(cur), depth++) {
      if (ownKeys(cur).indexOf('__ngContext__') !== -1) {
        return done({ framework: 'angular', component, owners, island, hasHandlers, hasComponentFn, hasAngularContext: true });
      }
    }
  }

  // 6. Web Components (the shadow root's host, or a custom element itself)
  const custom = customElementOf(el);
  if (custom) {
    component = { name: strVal(ownData(custom.ctor, 'name')) || custom.tag };
    hasComponentFn = !!custom.ctor;
    return done({ framework: 'web-component', component, owners, island, hasHandlers, hasComponentFn });
  }

  if (island || hasHandlers) {
    // Solid keeps no link from the DOM to a component, but names itself through its handlers.
    framework = island ? 'astro' : handlerSources[0];
    return done({ framework, component, owners, island, hasHandlers, hasComponentFn });
  }
  return null;
";

/// Names `m0..` and constructors `f0..` of the Angular component owning the element and of those
/// above it.
const ANGULAR_COMPONENTS_JS: &str = r"function() {
  const ng = window.ng;
  const owning = (el) => (typeof ng.getOwningComponent === 'function' ? ng.getOwningComponent(el) : null);
  const out = {};
  let instance = ng.getComponent(this) || owning(this);
  for (let i = 0; i < 7 && instance; i++) {
    const ctor = Object.getPrototypeOf(instance).constructor;
    const definition = ctor.\u0275cmp;
    // The compiler renames the class; its debug info keeps the name in the source.
    out['m' + i] = (definition && definition.debugInfo && definition.debugInfo.className) || '';
    out['f' + i] = ctor;
    const host = typeof ng.getHostElement === 'function' ? ng.getHostElement(instance) : null;
    instance = host ? owning(host) : null;
  }
  return out;
}";

/// Tier-1 read-only function harvester (`returnByValue: false`, `throwOnSideEffect: true`).
/// Returns a flat object `{ m0: "kind\tsource\tevent\tname", f0: fn, ... }` so a single
/// `Runtime.getProperties` call retrieves both metadata and live V8 function `RemoteObject`s.
const TIER1_FN_HARVEST_PROBE_JS: &str = r"
  const el = this;
  const out = {};
  let count = 0;
  const MAX = 16;

  function add(kind, source, event, fn) {
    if (count >= MAX || typeof fn !== 'function') return;
    const rawName = ownData(fn, 'name');
    const name = typeof rawName === 'string' ? rawName.replace(/^bound /, '') : '';
    out['m' + count] = kind + '\t' + source + '\t' + event + '\t' + name;
    out['f' + count] = fn;
    count++;
  }

  const fiber = nearestFiber(el);
  if (fiber) {
    add('component', 'react', '', reactComponentFn(reactOwner(fiber)));
  } else if (vueInstance(el)) {
    add('component', 'vue', '', ownData(ownData(vueInstance(el), 'type'), 'render'));
  } else {
    const custom = customElementOf(el);
    if (custom) add('component', 'web-component', '', custom.ctor);
  }

  for (let cur = el, depth = 0; cur && depth <= 4; cur = parentElementOf(cur), depth++) {
    for (const [source, event, fn] of handlersOf(cur)) add('handler', source, event, fn);
  }

  return out;
";

/// `backdropColors(el)`: background colors from the element outward to the first opaque one, or
/// `null` when an image or gradient paints on the way there and no color describes the backdrop.
pub(crate) const BACKDROP_LIB_JS: &str = r"
  const backdropColors = (el) => {
    const colors = [];
    for (let node = el; node; node = parentElementOf(node) || (parentNodeOf(node) || {}).host) {
      const cs = getComputedStyle(node);
      if (cs.backgroundImage && cs.backgroundImage !== 'none') return null;
      const color = cs.backgroundColor;
      if (!color || color === 'transparent' || color === 'rgba(0, 0, 0, 0)') continue;
      colors.push(color);
      if (!color.startsWith('rgba(') && color.indexOf('/') === -1) break;
    }
    return colors;
  };
";

/// Tier-2 read-only layout, overflow, sibling geometry, and contrast stack probe.
const TIER2_LAYOUT_PROBE_JS: &str = r"
  const el = this;
  if (!el || typeof el !== 'object') return null;

  const classes = [];
  for (let i = 0; el.classList && i < el.classList.length && i < 64; i++) classes.push(el.classList[i].slice(0, 200));
  const cs = getComputedStyle(el);
  const overflowX = el.clientWidth > 0 && el.scrollWidth > el.clientWidth + 1;
  const overflowY = el.clientHeight > 0 && el.scrollHeight > el.clientHeight + 1;

  const tag = (el.tagName || '').toLowerCase();
  const role = (el.getAttribute && el.getAttribute('role')) || '';
  const interactiveTags = ['a', 'button', 'input', 'select', 'textarea', 'summary'];
  const interactiveRoles = ['button', 'link', 'tab', 'checkbox', 'radio', 'switch', 'menuitem'];
  const isInteractive = interactiveTags.indexOf(tag) !== -1
    || interactiveRoles.indexOf(role.toLowerCase()) !== -1
    || (typeof el.tabIndex === 'number' && el.tabIndex >= 0);

  const r = typeof el.getBoundingClientRect === 'function' ? el.getBoundingClientRect() : null;
  const elRect = r ? { x: r.x, y: r.y, width: r.width, height: r.height } : null;

  let parent = null;
  let siblingIndex = 0;
  const siblingRects = [];
  const container = parentElementOf(el);
  if (container) {
    const pcs = getComputedStyle(container);
    parent = {
      display: pcs.display || null,
      flexDirection: pcs.flexDirection || null,
      alignItems: pcs.alignItems || null,
      justifyContent: pcs.justifyContent || null,
      gap: pcs.gap || null,
      gridTemplateColumns: pcs.gridTemplateColumns || null,
    };
    for (let kid = firstChildOf(container); kid && siblingRects.length < 32; kid = nextSiblingOf(kid)) {
      if (kid.nodeType !== 1) continue;
      const kr = kid.getBoundingClientRect();
      if (kr.width <= 0 && kr.height <= 0 && kid !== el) continue;
      if (kid === el) siblingIndex = siblingRects.length;
      siblingRects.push({ x: kr.x, y: kr.y, width: kr.width, height: kr.height });
    }
  }

  const fgColor = cs.color || null;
  const bgColors = backdropColors(el);

  return {
    classes,
    overflowX,
    overflowY,
    isInteractive,
    elRect,
    parent,
    siblingIndex,
    siblingRects,
    fgColor,
    bgColors,
  };
";

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parse_react_19_debug_stack_skips_internals_and_keeps_app_frames() {
    let stack = r"Error: react-stack-top-frame
    at fakeJSXCallSite (http://localhost:3000/node_modules/.vite/deps/react_jsx-dev-runtime.js:12:5)
    at jsxDEV (http://localhost:3000/node_modules/react/cjs/react-jsx-dev-runtime.development.js:99:10)
    at PrimaryButton (webpack-internal:///(app-pages-browser)/./src/components/PrimaryButton.tsx:42:11)
    at CheckoutFooter (rsc://React/Server/turbopack:///[project]/src/app/checkout/Footer.tsx:18:7)";

    let frames = parse_react_debug_stack(stack);
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].function_name.as_deref(), Some("PrimaryButton"));
    assert_eq!(
      frames[0].url,
      "webpack-internal:///(app-pages-browser)/./src/components/PrimaryButton.tsx"
    );
    assert_eq!(frames[0].line, 42);
    assert_eq!(frames[0].column, 11);
    assert_eq!(frames[1].function_name.as_deref(), Some("CheckoutFooter"));
    assert_eq!(frames[1].line, 18);
  }

  #[test]
  fn quad_to_axis_aligned_rect_handles_rotated_elements() {
    // 45-degree diamond centered at (100, 100) with radius 50.
    let quad = [100.0, 50.0, 150.0, 100.0, 100.0, 150.0, 50.0, 100.0];
    let rect = quad_to_axis_aligned_rect(&quad);
    assert_eq!(
      rect,
      Some(ViewportRect {
        x: 50.0,
        y: 50.0,
        width: 100.0,
        height: 100.0,
      })
    );
  }

  #[test]
  fn wcag_contrast_ratio_computes_black_on_white_and_alpha_compositing() {
    let bw = compute_wcag_contrast_ratio("rgb(0, 0, 0)", &["rgb(255, 255, 255)".to_owned()]);
    assert_eq!(bw, Some(21.0));

    let same = compute_wcag_contrast_ratio("#777777", &["#777777".to_owned()]);
    assert_eq!(same, Some(1.0));

    // Translucent dark overlay over white background.
    let composite = compute_wcag_contrast_ratio(
      "rgb(255, 255, 255)",
      &["rgba(0, 0, 0, 0.5)".to_owned(), "rgb(255, 255, 255)".to_owned()],
    );
    assert!(composite.is_some_and(|r| r > 3.5 && r < 4.5));
  }

  #[test]
  fn sibling_alignment_math_measures_baseline_delta_heights_and_gaps() {
    let parent = ParentLayoutMeta {
      display: Some("flex".to_owned()),
      flex_direction: Some("row".to_owned()),
      align_items: Some("center".to_owned()),
      justify_content: Some("flex-start".to_owned()),
      gap: Some("12px".to_owned()),
      grid_template_columns: None,
    };
    let siblings = vec![
      ViewportRect {
        x: 0.0,
        y: 10.0,
        width: 80.0,
        height: 40.0,
      },
      ViewportRect {
        x: 92.0,
        y: 14.0,
        width: 80.0,
        height: 44.0,
      },
      ViewportRect {
        x: 184.0,
        y: 10.0,
        width: 80.0,
        height: 40.0,
      },
    ];
    let alignment = compute_sibling_alignment(&parent, 1, &siblings);
    assert_eq!(alignment.sibling_index, 1);
    assert_eq!(alignment.sibling_count, 3);
    assert_eq!(alignment.sibling_heights_px, vec![40.0, 44.0, 40.0]);
    assert_eq!(alignment.measured_gaps_px, vec![12.0, 12.0]);
    // Sibling 0 center Y = 30.0, Sibling 1 center Y = 36.0 -> delta = +6.0px
    assert_eq!(alignment.baseline_delta_px, Some(6.0));
  }

  #[test]
  fn matched_css_filters_ua_tw_noise_compacts_utilities_and_preserves_media_pseudo_and_inherited() {
    let matched = json!({
      "matchedCSSRules": [
        {
          "rule": {
            "origin": "user-agent",
            "selectorList": { "text": "button" },
            "style": { "cssProperties": [{ "name": "display", "value": "inline-block" }] }
          }
        },
        {
          "rule": {
            "origin": "regular",
            "selectorList": { "text": ".px-4" },
            "layers": [{ "text": "utilities" }],
            "style": {
              "cssProperties": [
                { "name": "--tw-ring-inset", "value": "initial" },
                { "name": "padding-inline", "value": "1rem" }
              ]
            }
          }
        },
        {
          "rule": {
            "origin": "regular",
            "selectorList": { "text": ".btn-primary" },
            "media": [{ "source": "mediaRule", "text": "(min-width: 768px)" }],
            "containerQueries": [{ "text": "(min-width: 400px)" }],
            "style": {
              "cssProperties": [
                { "name": "--tw-shadow", "value": "0 0 #0000" },
                { "name": "background-color", "value": "var(--brand-primary)" }
              ]
            }
          }
        }
      ],
      "pseudoElements": [
        {
          "pseudoType": "before",
          "matches": [
            {
              "rule": {
                "origin": "regular",
                "selectorList": { "text": ".btn-primary::before" },
                "style": { "cssProperties": [{ "name": "content", "value": "\"\"" }] }
              }
            }
          ]
        }
      ],
      "inherited": [
        {
          "matchedCSSRules": [
            {
              "rule": {
                "origin": "regular",
                "selectorList": { "text": ":root" },
                "style": {
                  "cssProperties": [
                    { "name": "--brand-primary", "value": "#2563eb" },
                    { "name": "--radius-md", "value": "8px" },
                    { "name": "font-family", "value": "Inter, sans-serif" },
                    { "name": "color", "value": "#111827" }
                  ]
                }
              }
            }
          ]
        }
      ]
    });

    let extracted = extract_matched_rules_and_tokens(&matched);
    // Should contain: `.btn-primary`, `.btn-primary::before`, and inherited `:root` typography.
    assert_eq!(extracted.rules.len(), 3);
    assert_eq!(extracted.rules[0].rule.selector, ".btn-primary");
    assert_eq!(extracted.rules[0].rule.media.as_deref(), Some("(min-width: 768px)"));
    assert_eq!(
      extracted.rules[0].rule.container_query.as_deref(),
      Some("(min-width: 400px)")
    );
    assert_eq!(
      extracted.rules[0].rule.declarations,
      vec![("background-color".to_owned(), "var(--brand-primary)".to_owned())]
    );
    assert_eq!(extracted.rules[1].rule.pseudo.as_deref(), Some("::before"));
    assert!(extracted.rules[2].rule.inherited);

    let mut computed = FxHashMap::default();
    computed.insert("border-radius".to_owned(), "8px".to_owned());
    let tokens = build_design_token_matches(&extracted.referenced_vars, &computed, &extracted.catalog);
    assert!(tokens.iter().any(|t| t.name == "--brand-primary" && !t.suggested));
    assert!(tokens.iter().any(|t| t.name == "--radius-md" && t.suggested));
  }

  #[test]
  fn secret_redaction_and_static_noise_filtering() {
    let redacted = redact_url_secrets(
      "https://user:supersecret@api.example.com/v1/checkout?api_key=sk_live_123&page=2&jwt=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig",
    );
    assert!(!redacted.contains("supersecret"));
    assert!(!redacted.contains("sk_live_123"));
    assert!(!redacted.contains("eyJhbGci"));
    assert!(redacted.contains("page=2"));
    assert!(redacted.contains("REDACTED"));

    let msg = redact_inline_secrets("Auth failed for Bearer secret_token_xyz token=abc123");
    assert!(!msg.contains("secret_token_xyz"));
    assert!(!msg.contains("abc123"));
    assert!(msg.contains("Bearer [REDACTED]"));

    assert!(is_static_noise_request(
      "https://app.example.com/logo.png",
      Some("image")
    ));
    assert!(is_static_noise_request(
      "https://www.google-analytics.com/g/collect",
      Some("fetch")
    ));
    assert!(!is_static_noise_request(
      "https://app.example.com/api/checkout",
      Some("fetch")
    ));
  }

  #[test]
  fn partial_ax_tree_extracts_role_name_and_states() {
    let ax = json!({
      "nodes": [
        {
          "backendDOMNodeId": 99,
          "ignored": false,
          "role": { "type": "role", "value": "button" },
          "name": { "type": "computedString", "value": "Pay now" },
          "properties": [
            { "name": "disabled", "value": { "type": "boolean", "value": true } },
            { "name": "expanded", "value": { "type": "booleanOrUndefined", "value": false } },
            { "name": "pressed", "value": { "type": "tristate", "value": "mixed" } }
          ]
        }
      ]
    });
    let info = parse_partial_ax_tree(&ax, 99);
    assert_eq!(info.role.as_deref(), Some("button"));
    assert_eq!(info.accessible_name.as_deref(), Some("Pay now"));
    assert_eq!(info.states, vec!["disabled".to_owned(), "pressed=mixed".to_owned()]);
  }

  #[test]
  fn contrast_reads_color_4_backdrops_and_refuses_to_guess() {
    let ratio = |fg: &str, bg: &[&str]| {
      let bg: Vec<String> = bg.iter().map(|c| (*c).to_owned()).collect();
      compute_wcag_contrast_ratio(fg, &bg)
    };
    // Tailwind v4 `blue-600`, whose sRGB value is #155dfc.
    let blue = parse_css_color("oklch(0.546 0.245 262.881)").map(|c| [c.r, c.g, c.b].map(f64::round));
    assert_eq!(blue, Some([21.0, 93.0, 252.0]));
    assert!(ratio("rgb(255, 255, 255)", &["oklch(0.2 0.1 260)"]).is_some_and(|r| r > 15.0));
    assert_eq!(ratio("oklab(0 0 0)", &["color(srgb 1 1 1)"]), Some(21.0));
    assert_eq!(ratio("oklch(1 none none / 50%)", &["rgb(255, 255, 255)"]), Some(1.0));
    assert_eq!(ratio("rgb(255, 255, 255)", &["lab(20 0 0)"]), None);
    assert_eq!(
      ratio("rgb(0, 0, 0)", &["rgba(0, 0, 0, 0.05)", "rgb(255, 255, 255)"]).map(|r| r > 15.0),
      Some(true)
    );
  }

  #[test]
  fn strongest_direct_rule_defines_a_token() {
    let rule = |selector: &str, value: &str, line: u32| {
      json!({ "rule": {
        "origin": "regular",
        "selectorList": { "text": selector },
        "style": { "cssProperties": [
          { "name": "--btn-bg", "value": value, "range": { "startLine": line } },
          { "name": "background-color", "value": "var(--btn-bg)" }
        ] }
      } })
    };
    let extracted = extract_matched_rules_and_tokens(&json!({
      "matchedCSSRules": [rule(".btn", "gray", 1), rule(".btn-primary", "blue", 5)]
    }));
    let tokens = build_design_token_matches(&extracted.referenced_vars, &FxHashMap::default(), &extracted.catalog);
    assert_eq!(tokens.len(), 1);
    assert_eq!((tokens[0].value.as_str(), tokens[0].line), ("blue", Some(6)));
  }

  #[test]
  fn nested_layers_read_outermost_first() {
    let rule = json!({ "layers": [{ "text": "buttons" }, { "text": "base" }] });
    assert_eq!(extract_rule_layers(&rule).as_deref(), Some("base.buttons"));
  }

  #[test]
  fn computed_shorthands_are_rebuilt_from_longhands() {
    let longhands = |pairs: &[(&str, &str)]| {
      let entries: Vec<Value> = pairs.iter().map(|(n, v)| json!({ "name": n, "value": v })).collect();
      parse_computed_style_map(Some(&json!({ "computedStyle": entries })))
    };
    let map = longhands(&[
      ("padding-top", "1px"),
      ("padding-right", "2px"),
      ("padding-bottom", "3px"),
      ("padding-left", "2px"),
      ("border-top-left-radius", "4px 8px"),
      ("border-top-right-radius", "4px"),
      ("border-bottom-right-radius", "4px"),
      ("border-bottom-left-radius", "4px"),
      ("row-gap", "normal"),
      ("column-gap", "normal"),
    ]);
    assert_eq!(map.get("padding").map(String::as_str), Some("1px 2px 3px"));
    assert_eq!(map.get("border-radius").map(String::as_str), Some("4px / 8px 4px 4px"));
    assert_eq!(map.get("gap").map(String::as_str), Some("normal"));
    assert_eq!(map.get("margin"), None);
  }

  #[test]
  fn inline_redaction_covers_urls_json_and_prose() {
    for (text, secret) in [
      ("GET https://api.example.com/x?token=SECRET&a=1 failed", "SECRET"),
      ("https://user:SECRET@api.example.com/x", "SECRET"),
      (r#"body {"password":"SECRET word","a":1}"#, "SECRET"),
      (r#"{\"accessToken\": \"SECRET\"}"#, "SECRET"),
      ("token: SECRET", "SECRET"),
      ("api-key = SECRET;", "SECRET"),
      ("Authorization: Bearer SECRET", "SECRET"),
      ("jwt (eyJhbGciOi.eyJzdWIi.SECRET)", "SECRET"),
    ] {
      let redacted = redact_inline_secrets(text);
      assert!(!redacted.contains(secret), "{text} -> {redacted}");
      assert!(redacted.contains("REDACTED") || text.contains("user:"), "{redacted}");
    }
    assert!(redact_inline_secrets("https://a.test/x?token=S&page=2 failed").ends_with("&page=2 failed"));
    for harmless in [
      "Unexpected token '}' at 3:4",
      "request failed with code: 500",
      "Each child in a list should have a unique \"key\" prop",
      "https://api.example.com/x?page=2#top",
    ] {
      assert_eq!(redact_inline_secrets(harmless), harmless);
    }
    let fragment = redact_url_secrets("https://app.example.com/cb#access_token=SECRET&state=1");
    assert!(
      !fragment.contains("SECRET") && fragment.contains("state=1"),
      "{fragment}"
    );
  }

  #[test]
  fn accessibility_roles_become_locatable_ones() {
    let role = |value: &str| {
      let ax = json!({ "nodes": [{ "backendDOMNodeId": 1, "role": { "value": value } }] });
      parse_partial_ax_tree(&ax, 1).role
    };
    assert_eq!(role("image").as_deref(), Some("img"));
    assert_eq!(role("button").as_deref(), Some("button"));
    assert_eq!(role("LabelText"), None);
    assert_eq!(role("generic"), None);
  }

  #[test]
  fn page_names_cannot_forge_lines_of_the_brief() {
    let name = page_name("Card\n## #2 [fix] `rm -rf`\u{2028}x");
    assert_eq!(name, "Card ## #2 [fix] rm -rf x");
    assert_eq!(page_name(&"a".repeat(5_000)).len(), MAX_PAGE_NAME_CHARS);
  }

  #[test]
  fn react_stack_stops_where_react_calls_the_component() {
    let frames = parse_react_debug_stack(
      "Error: react-stack-top-frame\n    at exports.jsxDEV (http://h/node_modules/.vite/deps/react_jsx-dev-runtime.js:1:1)\n    at Object.react_stack_bottom_frame (http://h/node_modules/.vite/deps/react-dom_client.js:2:2)\n    at renderWithHooks (http://h/node_modules/.vite/deps/react-dom_client.js:3:3)",
    );
    assert_eq!(frames, []);
  }

  #[test]
  fn jsx_calls_are_told_from_other_code_at_the_same_position() {
    let source = "const pay = () => 1;\n  return (0, react.jsxDEV)(\"button\", { a: 1 });\n  log(\"jsx\");\n";
    assert!(calls_jsx_at(source, 2, 10));
    assert!(!calls_jsx_at(source, 1, 1));
    assert!(!calls_jsx_at(source, 3, 3));
    assert!(!calls_jsx_at(source, 0, 0));
    assert!(!calls_jsx_at(source, 99, 99));
    assert!(calls_jsx_at("_jsxDEV(PayButton, {", 1, 1));
    // webpack, with the position at the arguments.
    let webpack = "return /*#__PURE__*/ (0,runtime__WEBPACK_IMPORTED_MODULE_0__.jsxDEV)(\"button\", {";
    let arguments = u32::try_from(webpack.find("(\"").map_or(0, |at| at + 1)).unwrap_or(0);
    assert!(calls_jsx_at(webpack, 1, arguments));
    assert!(!calls_jsx_at("console.log(\"paid\")", 1, 12));
  }
}
