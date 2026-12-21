//! 3-tier framework, CSS, design-token, accessibility, and causal bug provenance resolver.
//!
//! Operates over an owning renderer [`CdpSession`] with lazy ephemeral `Debugger`
//! activation, read-only Main-World probes (`throwOnSideEffect: true`), SSRF-safe
//! [`SourceMapCache`] lookups, Tailwind v4 noise filtering, sibling alignment math,
//! WCAG contrast calculation, and secret-redacted causal error context.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustc_hash::{FxHashMap, FxHashSet};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use crate::annotate::source_map::{
  SourceMapCache, canonicalize_workspace_source, is_already_symbolicated_source, is_data_url, normalize_asset_url,
};
use crate::annotate::types::{
  BoxModelSummary, CausalConsoleError, CausalContext, CausalNetworkFailure, CssProvenance, CssRuleMatch,
  DesignTokenMatch, HandlerProvenance, OwnerFrame, SiblingAlignment, SourceProvenance, ViewportRect,
};
use crate::cdp_session::{CdpListenerId, CdpSendOptions, CdpSession};
use crate::error::{FerriError, Result};
use crate::navigation_policy::NavigationPolicy;
use crate::observed::ObservedFilter;
use crate::page::Page;

/// Maximum number of parsed scripts tracked in the ephemeral script index.
const MAX_INDEXED_SCRIPTS: usize = 4_096;

/// CDP `Debugger.enable` script cache size cap (10 MB).
const DEBUGGER_MAX_SCRIPTS_CACHE_SIZE: u64 = 10_000_000;

/// Inline `data:` source maps larger than this threshold are deferred until queried.
const INLINE_MAP_DEFER_THRESHOLD: usize = 64 * 1024;

/// In-V8 timeout for read-only Main-World probes (`Runtime.callFunctionOn`).
const MAIN_WORLD_PROBE_TIMEOUT_MS: u64 = 250;

/// Outer Tokio timeout guarding every Main-World probe and CDP call.
const OUTER_PROBE_TIMEOUT: Duration = Duration::from_millis(600);

/// Default lookback window for [`collect_causal_context`] (10 seconds).
const DEFAULT_CAUSAL_WINDOW_MS: u64 = 10_000;

/// Maximum depth when unwrapping bound functions via `[[TargetFunction]]`.
const MAX_BOUND_UNWRAP_DEPTH: usize = 8;

/// Maximum causal entries emitted per category.
const MAX_CAUSAL_ITEMS: usize = 20;

/// Maximum design tokens emitted per element.
const MAX_DESIGN_TOKENS: usize = 16;

/// Object group tag used to release harvested Main-World function handles in one call.
const FN_HARVEST_OBJECT_GROUP: &str = "ferridriver-annotate-fns";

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
  /// Axis-aligned bounding box computed from `DOM.getBoxModel` border quad (handles transforms).
  pub border_box: Option<ViewportRect>,
}

#[derive(Debug, Clone)]
struct ScriptMeta {
  script_id: String,
  url: String,
  source_map_url: Option<String>,
  deferred_inline_map: bool,
}

#[derive(Default)]
struct ScriptIndex {
  by_id: FxHashMap<String, ScriptMeta>,
  by_url: FxHashMap<String, String>,
}

impl ScriptIndex {
  fn insert(&mut self, meta: ScriptMeta) {
    if self.by_id.len() >= MAX_INDEXED_SCRIPTS && !self.by_id.contains_key(&meta.script_id) {
      return;
    }
    let norm = normalize_asset_url(&meta.url);
    if !norm.is_empty() {
      self.by_url.insert(norm, meta.script_id.clone());
    }
    self.by_id.insert(meta.script_id.clone(), meta);
  }

  fn get_by_id(&self, script_id: &str) -> Option<ScriptMeta> {
    self.by_id.get(script_id).cloned()
  }

  fn get_by_url(&self, url: &str) -> Option<ScriptMeta> {
    let norm = normalize_asset_url(url);
    let id = self.by_url.get(&norm)?;
    self.by_id.get(id).cloned()
  }

  fn clear(&mut self) {
    self.by_id.clear();
    self.by_url.clear();
  }
}

#[derive(Debug, Clone)]
struct StyleSheetMeta {
  source_url: String,
  source_map_url: Option<String>,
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
  pub async fn resolve_element(&mut self, backend_node_id: i64, resolve_sources: bool) -> ResolvedElementProvenance {
    let source = if resolve_sources {
      Box::pin(self.resolve_source_provenance(backend_node_id)).await
    } else {
      None
    };
    let (css, border_box) = self.resolve_css_provenance(backend_node_id, resolve_sources).await;
    let ax = self.resolve_ax_info(backend_node_id).await;
    ResolvedElementProvenance {
      source,
      css,
      ax,
      border_box,
    }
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
            source_map_url,
          },
        );
      }),
    );
    self.css_listeners.push(on_sheet);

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
        guard.insert(ScriptMeta {
          script_id: script_id.to_owned(),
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
    let probe_reply = self
      .send_bounded(
        "Runtime.callFunctionOn",
        json!({
          "objectId": object_id,
          "functionDeclaration": TIER1_META_PROBE_JS,
          "returnByValue": true,
          "throwOnSideEffect": true,
          "silent": true,
          "timeout": MAIN_WORLD_PROBE_TIMEOUT_MS,
        }),
      )
      .await
      .ok()?;

    let probe_val = probe_reply.get("result").and_then(|r| r.get("value"))?;
    let probe: Tier1ProbeOutput = serde_json::from_value(probe_val.clone()).ok()?;

    let mut provenance = SourceProvenance {
      framework: probe.framework.clone(),
      component: None,
      owner_stack: Vec::new(),
      island: None,
      handlers: Vec::new(),
    };

    // Map primary component & owner stack frames (React 18/19/RSC, Vue 3, Svelte 4/5, Astro, Angular, Solid, WC).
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

    // Determine whether we need V8 [[FunctionLocation]] resolution for handlers or component fallback.
    let component_missing_loc = provenance
      .component
      .as_ref()
      .is_none_or(|c| c.workspace_file.is_none() && c.untrusted_source_url.is_none());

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

  async fn build_owner_frame(&mut self, raw: &RawOwnerMeta) -> OwnerFrame {
    // 1. Direct file/line/col (React <=18 `_debugSource`, Vue `__file`, Svelte `__svelte_meta`, Astro `data-astro-source-*`).
    if let Some(ref raw_file) = raw.file
      && !raw_file.trim().is_empty()
    {
      let line1 = raw.line.map(|l| l.max(1));
      let col1 = raw.column.map(|c| c.max(1));
      if let (Some(l), Some(c)) = (line1, col1)
        && let Some(mapped) = self.map_url_location_1based(raw_file, l, c).await
      {
        return OwnerFrame {
          component: raw.name.clone(),
          env: raw.env.clone(),
          workspace_file: mapped.workspace_file,
          untrusted_source_url: Some(mapped.untrusted_source_url),
          line: Some(mapped.line),
          column: Some(mapped.column),
        };
      }
      let (workspace_file, untrusted) = canonicalize_workspace_source(raw_file, self.workspace_root.as_deref());
      return OwnerFrame {
        component: raw.name.clone(),
        env: raw.env.clone(),
        workspace_file,
        untrusted_source_url: Some(untrusted),
        line: line1,
        column: col1,
      };
    }

    // 2. React 19 `_debugStack` / RSC `ReactComponentInfo.debugStack` or `.stack` array.
    let mut frames = Vec::new();
    for tuple in &raw.stack_frames {
      if !tuple.url.trim().is_empty() && !is_react_internal_frame(&tuple.name, &tuple.url) {
        frames.push(RawStackFrame {
          function_name: (!tuple.name.is_empty()).then(|| tuple.name.clone()),
          url: tuple.url.clone(),
          line: tuple.line.max(1),
          column: tuple.column.max(1),
        });
      }
    }
    if frames.is_empty()
      && let Some(ref stack_str) = raw.stack_str
    {
      frames = parse_react_debug_stack(stack_str);
    }

    if let Some(top) = frames.first() {
      if let Some(mapped) = self.map_url_location_1based(&top.url, top.line, top.column).await {
        return OwnerFrame {
          component: raw.name.clone(),
          env: raw.env.clone(),
          workspace_file: mapped.workspace_file,
          untrusted_source_url: Some(mapped.untrusted_source_url),
          line: Some(mapped.line),
          column: Some(mapped.column),
        };
      }
      let (workspace_file, untrusted) = canonicalize_workspace_source(&top.url, self.workspace_root.as_deref());
      return OwnerFrame {
        component: raw.name.clone(),
        env: raw.env.clone(),
        workspace_file,
        untrusted_source_url: Some(untrusted),
        line: Some(top.line),
        column: Some(top.column),
      };
    }

    OwnerFrame {
      component: raw.name.clone(),
      env: raw.env.clone(),
      workspace_file: None,
      untrusted_source_url: None,
      line: None,
      column: None,
    }
  }

  async fn resolve_harvested_functions(&mut self, object_id: &str, provenance: &mut SourceProvenance) {
    let Ok(harvest) = self
      .send_bounded(
        "Runtime.callFunctionOn",
        json!({
          "objectId": object_id,
          "functionDeclaration": TIER1_FN_HARVEST_PROBE_JS,
          "returnByValue": false,
          "throwOnSideEffect": true,
          "silent": true,
          "timeout": MAIN_WORLD_PROBE_TIMEOUT_MS,
          "objectGroup": FN_HARVEST_OBJECT_GROUP,
        }),
      )
      .await
    else {
      return;
    };

    let Some(harvest_obj_id) = harvest
      .get("result")
      .and_then(|r| r.get("objectId"))
      .and_then(Value::as_str)
      .map(str::to_owned)
    else {
      return;
    };

    let props_res = self
      .send_bounded(
        "Runtime.getProperties",
        json!({
          "objectId": harvest_obj_id,
          "ownProperties": true,
        }),
      )
      .await;

    if let Ok(props) = props_res {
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

    self.release_object_group(FN_HARVEST_OBJECT_GROUP).await;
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
            function_name: loc.function_name,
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

    if let Some(ref script_meta) = meta {
      self.ensure_script_sourcemap_loaded(script_meta).await;
    }

    let script_url = meta.as_ref().map_or_default(|m| m.url.as_str());
    if let Some(mapped) = self.source_maps.lookup_0based(
      Some(script_id),
      (!script_url.is_empty()).then_some(script_url),
      line0,
      col0,
      self.workspace_root.as_deref(),
    ) {
      return Some(ResolvedFnLocation {
        function_name: mapped.name.or(fallback_name),
        workspace_file: mapped.workspace_file,
        untrusted_source_url: Some(mapped.untrusted_source_url),
        line: Some(mapped.line),
        column: Some(mapped.column),
      });
    }

    if script_url.is_empty() {
      return None;
    }
    let (workspace_file, untrusted) = canonicalize_workspace_source(script_url, self.workspace_root.as_deref());
    Some(ResolvedFnLocation {
      function_name: fallback_name,
      workspace_file,
      untrusted_source_url: Some(untrusted),
      line: Some(line0.saturating_add(1)),
      column: Some(col0.saturating_add(1)),
    })
  }

  async fn map_url_location_1based(
    &mut self,
    asset_url: &str,
    line1: u32,
    col1: u32,
  ) -> Option<crate::annotate::source_map::ResolvedLocation> {
    if is_already_symbolicated_source(asset_url) {
      return None;
    }

    if let Some(hit) =
      self
        .source_maps
        .lookup_1based(None, Some(asset_url), line1, col1, self.workspace_root.as_deref())
    {
      return Some(hit);
    }

    // If Debugger is already enabled and knows this script's sourceMapURL, load it on demand.
    let meta = {
      let guard = self.scripts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
      guard.get_by_url(asset_url)
    };
    if let Some(script_meta) = meta {
      self.ensure_script_sourcemap_loaded(&script_meta).await;
      return self.source_maps.lookup_1based(
        Some(&script_meta.script_id),
        Some(&script_meta.url),
        line1,
        col1,
        self.workspace_root.as_deref(),
      );
    }

    None
  }

  async fn ensure_script_sourcemap_loaded(&mut self, meta: &ScriptMeta) {
    if self.source_maps.has_key(
      Some(&meta.script_id),
      (!meta.url.is_empty()).then_some(meta.url.as_str()),
    ) {
      return;
    }

    if let Some(ref map_url) = meta.source_map_url {
      let _ = self
        .source_maps
        .load_for_asset(Some(&meta.script_id), &meta.url, map_url)
        .await;
      return;
    }

    if meta.deferred_inline_map
      && let Ok(reply) = self
        .send_bounded("Debugger.getScriptSource", json!({ "scriptId": meta.script_id }))
        .await
      && let Some(src) = reply.get("scriptSource").and_then(Value::as_str)
      && let Ok(Some(sm_ref)) = sourcemap::locate_sourcemap_reference_slice(src.as_bytes())
    {
      let url = sm_ref.get_url();
      let _ = self
        .source_maps
        .load_for_asset(Some(&meta.script_id), &meta.url, url)
        .await;
    }
  }

  // ── Tier 2: CSS, Design Tokens, Box Model & Sibling Alignment Math ───────

  /// Tier-2 CSS cascade, design tokens, box model, sibling alignment math, and WCAG contrast.
  pub async fn resolve_css_provenance(
    &mut self,
    backend_node_id: i64,
    resolve_sources: bool,
  ) -> (Option<CssProvenance>, Option<ViewportRect>) {
    if self.ensure_dom_css_enabled().await.is_err() {
      return (None, None);
    }

    let node_id = self
      .send_bounded(
        "DOM.pushNodesByBackendIdsToFrontend",
        json!({ "backendNodeIds": [backend_node_id] }),
      )
      .await
      .ok()
      .and_then(|v| v.get("nodeIds")?.as_array()?.first()?.as_i64());

    let box_model_json = self
      .send_bounded("DOM.getBoxModel", json!({ "backendNodeId": backend_node_id }))
      .await
      .ok();

    let border_box = box_model_json
      .as_ref()
      .and_then(|v| v.get("model"))
      .and_then(|m| m.get("border"))
      .and_then(Value::as_array)
      .and_then(|arr| {
        let coords: Vec<f64> = arr.iter().filter_map(Value::as_f64).collect();
        quad_to_axis_aligned_rect(&coords)
      });

    let Some(node_id) = node_id.filter(|&id| id > 0) else {
      return (None, border_box);
    };

    let matched_json = self
      .send_bounded("CSS.getMatchedStylesForNode", json!({ "nodeId": node_id }))
      .await
      .ok();

    let computed_json = self
      .send_bounded("CSS.getComputedStyleForNode", json!({ "nodeId": node_id }))
      .await
      .ok();

    let layout_probe = self.run_tier2_layout_probe(backend_node_id).await;

    let computed_map = parse_computed_style_map(computed_json.as_ref());
    let computed_pairs: Vec<(String, String)> = KEY_COMPUTED_STYLES
      .iter()
      .filter_map(|&(css_name, camel_name)| {
        computed_map
          .get(css_name)
          .filter(|v| !v.is_empty())
          .map(|v| (camel_name.to_owned(), v.clone()))
      })
      .collect();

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

    merge_root_probe_tokens(layout_probe.as_ref(), &mut token_catalog);
    let tokens = build_design_token_matches(&referenced_vars, &computed_map, &token_catalog);

    let effective_rect = border_box.or_else(|| layout_probe.as_ref().and_then(|p| p.el_rect));
    let box_model = effective_rect.map(|rect| build_box_model_summary(rect, layout_probe.as_ref(), &computed_map));

    let layout = layout_probe.as_ref().and_then(|probe| {
      let parent = probe.parent.as_ref()?;
      (!probe.sibling_rects.is_empty())
        .then(|| compute_sibling_alignment(parent, probe.sibling_index, &probe.sibling_rects))
    });

    let contrast_ratio = layout_probe.as_ref().and_then(|probe| {
      let fg = probe
        .fg_color
        .as_deref()
        .or_else(|| computed_map.get("color").map(String::as_str))?;
      compute_wcag_contrast_ratio(fg, &probe.bg_colors)
    });

    let classes = layout_probe.map_or_default(|p| p.classes);

    let css = CssProvenance {
      classes,
      computed: computed_pairs,
      rules,
      tokens,
      box_model,
      layout,
      contrast_ratio,
    };

    (Some(css), border_box)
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
          rule.rule.line = Some(mapped_line);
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
        tok.line = Some(mapped_line);
      }
    }
  }

  async fn resolve_stylesheet_location(
    &mut self,
    style_sheet_id: &str,
    line0: u32,
    col0: u32,
  ) -> Option<(Option<String>, String, u32)> {
    let meta = {
      let guard = self
        .stylesheets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      guard.get(style_sheet_id).cloned()
    }?;

    if let Some(ref map_url) = meta.source_map_url
      && !self.source_maps.has_key(
        Some(style_sheet_id),
        (!meta.source_url.is_empty()).then_some(meta.source_url.as_str()),
      )
    {
      let _ = self
        .source_maps
        .load_for_asset(Some(style_sheet_id), &meta.source_url, map_url)
        .await;
    }

    if let Some(mapped) = self.source_maps.lookup_0based(
      Some(style_sheet_id),
      (!meta.source_url.is_empty()).then_some(meta.source_url.as_str()),
      line0,
      col0,
      self.workspace_root.as_deref(),
    ) {
      return Some((mapped.workspace_file, mapped.untrusted_source_url, mapped.line));
    }

    if meta.source_url.is_empty() {
      return None;
    }
    let (ws, untrusted) = canonicalize_workspace_source(&meta.source_url, self.workspace_root.as_deref());
    Some((ws, untrusted, line0.saturating_add(1)))
  }

  async fn run_tier2_layout_probe(&self, backend_node_id: i64) -> Option<Tier2LayoutProbeOutput> {
    let resolved = self
      .send_bounded("DOM.resolveNode", json!({ "backendNodeId": backend_node_id }))
      .await
      .ok()?;
    let object_id = resolved
      .get("object")
      .and_then(|o| o.get("objectId"))
      .and_then(Value::as_str)?
      .to_owned();

    let reply = self
      .send_bounded(
        "Runtime.callFunctionOn",
        json!({
          "objectId": object_id,
          "functionDeclaration": TIER2_LAYOUT_PROBE_JS,
          "returnByValue": true,
          "throwOnSideEffect": true,
          "silent": true,
          "timeout": MAIN_WORLD_PROBE_TIMEOUT_MS,
        }),
      )
      .await
      .ok();

    self.release_object(&object_id).await;

    let val = reply?.get("result")?.get("value")?.clone();
    serde_json::from_value(val).ok()
  }

  // ── Tier 3: Accessibility Tree ───────────────────────────────────────────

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
    let start_ms = req.timing().start_time;
    if start_ms > 0.0 && float_ms_to_u64(start_ms) < cutoff_ms {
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
      url: redact_url_secrets(raw_url),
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
    let url = (!loc.url.is_empty()).then(|| redact_url_secrets(&loc.url));
    let line = (loc.line_number > 0).then_some(loc.line_number);
    console_errors.push(CausalConsoleError {
      kind: format!("console.{kind}"),
      text: redact_inline_secrets(msg.text()),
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
    let url = (!loc.url.is_empty()).then(|| redact_url_secrets(&loc.url));
    let line = (loc.line_number > 0).then_some(loc.line_number);
    console_errors.push(CausalConsoleError {
      kind: "pageerror".to_owned(),
      text: redact_inline_secrets(&raw_text),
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

/// Parse a React 19 `_debugStack.stack` string (V8 or Firefox/Safari format), filtering out
/// React internals (`react-stack-top-frame`, `fakeJSXCallSite`, `jsxDEV`, `node_modules/react*`).
#[must_use]
pub fn parse_react_debug_stack(stack: &str) -> Vec<RawStackFrame> {
  let mut frames = Vec::new();
  for raw_line in stack.lines() {
    let line = raw_line.trim();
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
/// `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `transparent`, `white`, `black`).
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
    if let Some(layer) = parse_css_color(layer_css)
      && layer.a > 0.0
    {
      background = composite_over(layer, background);
    }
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
    let value = cat
      .map(|c| c.value.clone())
      .or_else(|| computed_map.get(var_name).cloned())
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
    if let Some(pending) = process_css_rule(
      rule_obj,
      None,
      false,
      None,
      &mut catalog,
      &mut referenced_vars,
      &mut directly_declared_typo,
    ) {
      rules.push(pending);
    }
  }

  // 3. `::before` and `::after` pseudo-elements.
  extract_pseudo_rules(matched, &mut rules, &mut catalog, &mut referenced_vars);

  // 4. Inherited rules: walk closest ancestor outward for winning typography/color declarations
  //    AND harvest `:root`/`html` custom properties into the token catalog.
  extract_inherited_rules(
    matched,
    directly_declared_typo,
    &mut rules,
    &mut catalog,
    &mut referenced_vars,
  );

  ExtractedCssData {
    rules,
    catalog,
    referenced_vars,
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
          value: val.to_owned(),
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
  map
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
    .map(str::trim)
    .filter(|r| !r.is_empty() && !matches!(*r, "none" | "generic" | "RootWebArea"))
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

/// Redact URL userinfo (`user:pass@`), sensitive query parameters, and JWT-like query values.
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
        let key_lower = k.to_ascii_lowercase();
        let sensitive_key = REDACTED_QUERY_KEYS
          .iter()
          .any(|s| key_lower == *s || key_lower.ends_with("_token") || key_lower.ends_with("_secret"));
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

  parsed.into()
}

/// Redact common inline credential tokens (`Bearer ...`, `Basic ...`, `token=...`) in error text.
#[must_use]
pub fn redact_inline_secrets(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  let mut iter = text.split_whitespace();
  let mut first = true;
  while let Some(word) = iter.next() {
    if !first {
      out.push(' ');
    }
    first = false;

    if word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic") {
      out.push_str(word);
      if iter.next().is_some() {
        out.push_str(" [REDACTED]");
      }
      continue;
    }

    if let Some((lhs, _)) = word.split_once('=') {
      let key_lower = lhs.trim_start_matches(['?', '&']).to_ascii_lowercase();
      if REDACTED_QUERY_KEYS.iter().any(|s| key_lower == *s) {
        out.push_str(lhs);
        out.push_str("=[REDACTED]");
        continue;
      }
    }

    if word.starts_with("eyJ") && word.matches('.').count() >= 2 {
      out.push_str("[REDACTED_JWT]");
    } else {
      out.push_str(word);
    }
  }
  out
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
        component: comp_name,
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
        .or_else(|| (!fn_name_hint.is_empty()).then(|| fn_name_hint.to_owned())),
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

fn merge_root_probe_tokens(probe: Option<&Tier2LayoutProbeOutput>, catalog: &mut Vec<TokenCatalogEntry>) {
  let Some(probe) = probe else {
    return;
  };
  for tok in &probe.root_tokens {
    if !catalog.iter().any(|c| c.name == tok.name) {
      catalog.push(TokenCatalogEntry {
        name: tok.name.clone(),
        value: tok.value.clone(),
        workspace_file: None,
        untrusted_source_url: None,
        line: None,
        style_sheet_id: None,
        start_line0: None,
      });
    }
  }
}

fn build_box_model_summary(
  rect: ViewportRect,
  probe: Option<&Tier2LayoutProbeOutput>,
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
  #[serde(default)]
  stack_frames: Vec<RawStackTuple>,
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
struct Tier2LayoutProbeOutput {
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
  #[serde(default)]
  bg_colors: Vec<String>,
  #[serde(default)]
  root_tokens: Vec<RawRootToken>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRootToken {
  name: String,
  value: String,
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

// ── Read-Only Main-World JavaScript Probes (ZERO getters / ZERO JSON.stringify) ──

/// Tier-1 read-only framework & handler-presence probe (`throwOnSideEffect: true`).
const TIER1_META_PROBE_JS: &str = r"function() {
  const el = this;
  if (!el || typeof el !== 'object') return null;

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
  function strVal(v) { return typeof v === 'string' && v.length > 0 ? v : null; }
  function numVal(v) { return typeof v === 'number' && Number.isFinite(v) && v >= 0 ? Math.floor(v) : null; }

  function unwrapReactType(t) {
    let cur = t;
    for (let i = 0; i < 4 && cur; i++) {
      if (typeof cur === 'function') return cur;
      if (typeof cur !== 'object') return null;
      const inner = ownData(cur, 'type') || ownData(cur, 'render');
      if (inner) { cur = inner; continue; }
      const payload = ownData(cur, '_payload');
      const res = payload ? ownData(payload, '_result') : undefined;
      if (res) { cur = res; continue; }
      break;
    }
    return typeof cur === 'function' ? cur : null;
  }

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
    if (!raw) return { stackStr: null, stackFrames: [] };
    if (typeof raw === 'string') return { stackStr: raw, stackFrames: [] };
    if (Array.isArray(raw)) {
      const frames = [];
      for (let i = 0; i < raw.length && frames.length < 16; i++) {
        const item = raw[i];
        if (Array.isArray(item) && item.length >= 3) {
          frames.push({
            name: typeof item[0] === 'string' ? item[0] : '',
            url: typeof item[1] === 'string' ? item[1] : '',
            line: numVal(item[2]) || 1,
            column: numVal(item[3]) || 1,
          });
        }
      }
      return { stackStr: null, stackFrames: frames };
    }
    if (typeof raw === 'object') {
      const direct = strVal(ownData(raw, 'stack'));
      if (direct) return { stackStr: direct, stackFrames: [] };
      try {
        const s = raw.stack;
        if (typeof s === 'string' && s.length > 0) return { stackStr: s, stackFrames: [] };
      } catch {}
    }
    return { stackStr: null, stackFrames: [] };
  }

  function buildReactOwner(node) {
    if (!node || typeof node !== 'object') return null;
    // Detect ReactComponentInfo (RSC) vs FiberNode.
    const env = strVal(ownData(node, 'env'));
    const infoName = strVal(ownData(node, 'name'));
    const fiberType = ownData(node, 'type') || ownData(node, 'elementType');
    const name = infoName || reactName(fiberType);
    const dbgSrc = ownData(node, '_debugSource');
    const file = dbgSrc ? strVal(ownData(dbgSrc, 'fileName')) : null;
    const line = dbgSrc ? numVal(ownData(dbgSrc, 'lineNumber')) : null;
    const column = dbgSrc ? numVal(ownData(dbgSrc, 'columnNumber')) : null;
    const rawStack = ownData(node, '_debugStack') || ownData(node, 'debugStack') || ownData(node, 'stack');
    const st = readDebugStack(rawStack);
    if (!name && !file && !st.stackStr && st.stackFrames.length === 0) return null;
    return {
      name: name || 'Anonymous',
      env: env || null,
      file,
      line,
      column,
      stackStr: st.stackStr,
      stackFrames: st.stackFrames,
    };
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
    const hostIsland = typeof el.closest === 'function' ? el.closest('astro-island') : null;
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
  let hasHandlers = false;
  {
    let cur = el;
    for (let depth = 0; depth <= 4 && cur && !hasHandlers; depth++) {
      const keys = ownKeys(cur);
      for (let i = 0; i < keys.length; i++) {
        const k = keys[i];
        if (k.startsWith('__reactProps$')) {
          const props = ownData(cur, k);
          const pkeys = ownKeys(props);
          for (let j = 0; j < pkeys.length; j++) {
            const pk = pkeys[j];
            if (pk.length > 2 && pk.startsWith('on') && pk[2] >= 'A' && pk[2] <= 'Z' && typeof ownData(props, pk) === 'function') {
              hasHandlers = true; break;
            }
          }
        } else if (k === '_vei') {
          const vei = ownData(cur, k);
          const vkeys = ownKeys(vei);
          for (let j = 0; j < vkeys.length; j++) {
            const inv = ownData(vei, vkeys[j]);
            const v = ownData(inv, 'value');
            if (typeof v === 'function' || (Array.isArray(v) && v.length > 0)) { hasHandlers = true; break; }
          }
        } else if (k.startsWith('__') && k.length > 2 && !k.startsWith('__react') && !k.startsWith('__vue') && !k.startsWith('__svelte') && !k.startsWith('__ng')) {
          const v = ownData(cur, k);
          if (typeof v === 'function' || (Array.isArray(v) && typeof v[0] === 'function')) { hasHandlers = true; break; }
        } else if (k.startsWith('$$') && k.length > 2) {
          if (typeof ownData(cur, k) === 'function') { hasHandlers = true; break; }
        }
      }
      cur = cur.parentElement;
    }
  }

  let framework = null;
  let component = null;
  const owners = [];
  let hasComponentFn = false;

  // 1. React <= 18 & React 19.1+ / RSC
  let fiber = null;
  {
    let cur = el;
    for (let depth = 0; depth <= 4 && cur && !fiber; depth++) {
      const keys = ownKeys(cur);
      for (let i = 0; i < keys.length; i++) {
        if (keys[i].startsWith('__reactFiber$') || keys[i].startsWith('__reactInternalInstance$')) {
          fiber = ownData(cur, keys[i]);
          break;
        }
      }
      cur = cur.parentElement;
    }
  }
  if (fiber && typeof fiber === 'object') {
    framework = 'react';
    const selfMeta = buildReactOwner(fiber);
    const seen = [fiber];

    // Collect composite component fiber (if host fiber, check _debugOwner or walk .return).
    let compFiber = fiber;
    if (typeof ownData(compFiber, 'type') === 'string') {
      let walk = ownData(compFiber, '_debugOwner') || ownData(compFiber, 'return');
      for (let i = 0; i < 8 && walk; i++) {
        if (typeof ownData(walk, 'type') !== 'string' || ownData(walk, 'env')) {
          compFiber = walk;
          break;
        }
        walk = ownData(walk, '_debugOwner') || ownData(walk, 'return');
      }
    }
    if (unwrapReactType(ownData(compFiber, 'type') || ownData(compFiber, 'elementType'))) {
      hasComponentFn = true;
    }

    const compMeta = buildReactOwner(compFiber);
    if (compMeta) {
      // Preserve element-level _debugSource/_debugStack if composite lacks it.
      if (!compMeta.file && selfMeta && selfMeta.file) {
        compMeta.file = selfMeta.file;
        compMeta.line = selfMeta.line;
        compMeta.column = selfMeta.column;
      }
      if (!compMeta.stackStr && compMeta.stackFrames.length === 0 && selfMeta && (selfMeta.stackStr || selfMeta.stackFrames.length > 0)) {
        compMeta.stackStr = selfMeta.stackStr;
        compMeta.stackFrames = selfMeta.stackFrames;
      }
      component = compMeta;
    } else if (selfMeta) {
      component = selfMeta;
    }

    // Walk _debugOwner / RSC .owner chain up to 6 levels.
    let owner = ownData(compFiber, '_debugOwner') || ownData(compFiber, 'owner');
    for (let depth = 0; depth < 6 && owner && typeof owner === 'object'; depth++) {
      if (seen.indexOf(owner) !== -1) break;
      seen.push(owner);
      const om = buildReactOwner(owner);
      if (om) owners.push(om);
      // Inspect heterogeneous _debugInfo[] entries (Server / Edge RSC ReactComponentInfo).
      const dbgInfo = ownData(owner, '_debugInfo');
      if (Array.isArray(dbgInfo)) {
        for (let k = 0; k < dbgInfo.length && owners.length < 8; k++) {
          const entry = dbgInfo[k];
          if (entry && typeof entry === 'object' && strVal(ownData(entry, 'env'))) {
            const im = buildReactOwner(entry);
            if (im) owners.push(im);
          }
        }
      }
      owner = ownData(owner, '_debugOwner') || ownData(owner, 'owner');
    }

    // Also inspect _debugInfo[] on the primary fiber itself.
    const fiberDbgInfo = ownData(fiber, '_debugInfo');
    if (Array.isArray(fiberDbgInfo)) {
      for (let k = 0; k < fiberDbgInfo.length && owners.length < 8; k++) {
        const entry = fiberDbgInfo[k];
        if (entry && typeof entry === 'object' && strVal(ownData(entry, 'env'))) {
          const im = buildReactOwner(entry);
          if (im) owners.push(im);
        }
      }
    }

    return { framework, component, owners, island, hasHandlers, hasComponentFn };
  }

  // 2. Vue 3
  let vueComp = null;
  {
    let cur = el;
    for (let depth = 0; depth <= 4 && cur && !vueComp; depth++) {
      vueComp = ownData(cur, '__vueParentComponent');
      cur = cur.parentElement;
    }
  }
  if (vueComp && typeof vueComp === 'object') {
    framework = 'vue';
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
    return { framework, component, owners, island, hasHandlers, hasComponentFn };
  }

  // 3. Svelte 4 / 5
  let svelteMeta = null;
  {
    let cur = el;
    for (let depth = 0; depth <= 4 && cur && !svelteMeta; depth++) {
      svelteMeta = ownData(cur, '__svelte_meta');
      cur = cur.parentElement;
    }
  }
  if (svelteMeta && typeof svelteMeta === 'object') {
    framework = 'svelte';
    const seen = [];
    let cur = svelteMeta;
    for (let depth = 0; depth <= 6 && cur && typeof cur === 'object'; depth++) {
      if (seen.indexOf(cur) !== -1) break;
      seen.push(cur);
      const loc = ownData(cur, 'loc');
      const file = loc ? strVal(ownData(loc, 'file')) : null;
      const line = loc ? numVal(ownData(loc, 'line')) : null;
      const col = loc ? numVal(ownData(loc, 'char')) : null;
      const baseName = file ? file.split('/').pop() : 'SvelteComponent';
      const frame = { name: baseName || 'SvelteComponent', env: null, file, line: line !== null ? Math.max(1, line) : null, column: col !== null ? Math.max(1, col) : null, stackStr: null, stackFrames: [] };
      if (!component) component = frame; else owners.push(frame);
      cur = ownData(cur, 'parent');
    }
    return { framework, component, owners, island, hasHandlers, hasComponentFn };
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
        return { framework, component, owners, island, hasHandlers, hasComponentFn };
      }
      cur = cur.parentElement;
    }
  }

  // 5. Angular
  try {
    const ng = ownData(window, 'ng');
    const getComp = ownData(ng, 'getComponent');
    if (typeof getComp === 'function') {
      const inst = getComp(el);
      if (inst && typeof inst === 'object') {
        const ctor = ownData(Object.getPrototypeOf(inst), 'constructor');
        const name = strVal(ownData(ctor, 'name')) || 'AngularComponent';
        framework = 'angular';
        component = { name, env: null, file: null, line: null, column: null, stackStr: null, stackFrames: [] };
        hasComponentFn = typeof ctor === 'function';
        return { framework, component, owners, island, hasHandlers, hasComponentFn };
      }
    }
  } catch {}

  // 6. Solid
  let solidOwner = null;
  {
    let cur = el;
    for (let depth = 0; depth <= 4 && cur && !solidOwner; depth++) {
      solidOwner = ownData(cur, '_$owner');
      cur = cur.parentElement;
    }
  }
  if (solidOwner && typeof solidOwner === 'object') {
    framework = 'solid';
    const seen = [];
    let cur = solidOwner;
    for (let depth = 0; depth <= 6 && cur && typeof cur === 'object'; depth++) {
      if (seen.indexOf(cur) !== -1) break;
      seen.push(cur);
      const name = strVal(ownData(cur, 'name')) || 'SolidComponent';
      const fn = ownData(cur, 'fn');
      if (!component && typeof fn === 'function') hasComponentFn = true;
      const frame = { name, env: null, file: null, line: null, column: null, stackStr: null, stackFrames: [] };
      if (!component) component = frame; else owners.push(frame);
      cur = ownData(cur, 'owner');
    }
    return { framework, component, owners, island, hasHandlers, hasComponentFn };
  }

  // 7. Web Components (ShadowRoot.host.constructor or custom element tag)
  try {
    const root = typeof el.getRootNode === 'function' ? el.getRootNode() : null;
    if (root && root.host && root.host.constructor) {
      const ctor = root.host.constructor;
      const name = strVal(ownData(ctor, 'name')) || (root.host.tagName ? root.host.tagName.toLowerCase() : 'CustomElement');
      framework = 'web-component';
      component = { name, env: null, file: null, line: null, column: null, stackStr: null, stackFrames: [] };
      hasComponentFn = typeof ctor === 'function';
      return { framework, component, owners, island, hasHandlers, hasComponentFn };
    }
    if (el.tagName && el.tagName.indexOf('-') !== -1 && el.constructor) {
      const ctor = el.constructor;
      const name = strVal(ownData(ctor, 'name')) || el.tagName.toLowerCase();
      framework = 'web-component';
      component = { name, env: null, file: null, line: null, column: null, stackStr: null, stackFrames: [] };
      hasComponentFn = typeof ctor === 'function';
      return { framework, component, owners, island, hasHandlers, hasComponentFn };
    }
  } catch {}

  if (island || hasHandlers) {
    return { framework: island ? 'astro' : null, component, owners, island, hasHandlers, hasComponentFn };
  }
  return null;
}";

/// Tier-1 read-only function harvester (`returnByValue: false`, `throwOnSideEffect: true`).
/// Returns a flat object `{ m0: "kind\tsource\tevent\tname", f0: fn, ... }` so a single
/// `Runtime.getProperties` call retrieves both metadata and live V8 function `RemoteObject`s.
const TIER1_FN_HARVEST_PROBE_JS: &str = r"function() {
  const el = this;
  const out = {};
  let count = 0;
  const MAX = 16;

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
  function add(kind, source, event, fn) {
    if (count >= MAX || typeof fn !== 'function') return;
    const rawName = ownData(fn, 'name');
    const name = typeof rawName === 'string' ? rawName.replace(/^bound /, '') : '';
    out['m' + count] = kind + '\t' + source + '\t' + event + '\t' + name;
    out['f' + count] = fn;
    count++;
  }

  // 1. Harvest component constructor / fiber.type fallback function.
  {
    let fiber = null;
    let cur = el;
    for (let d = 0; d <= 4 && cur && !fiber; d++) {
      const keys = ownKeys(cur);
      for (let i = 0; i < keys.length; i++) {
        if (keys[i].startsWith('__reactFiber$') || keys[i].startsWith('__reactInternalInstance$')) {
          fiber = ownData(cur, keys[i]); break;
        }
      }
      cur = cur.parentElement;
    }
    if (fiber) {
      let comp = fiber;
      if (typeof ownData(comp, 'type') === 'string') {
        let w = ownData(comp, '_debugOwner') || ownData(comp, 'return');
        for (let i = 0; i < 8 && w; i++) {
          if (typeof ownData(w, 'type') !== 'string') { comp = w; break; }
          w = ownData(w, '_debugOwner') || ownData(w, 'return');
        }
      }
      let t = ownData(comp, 'type') || ownData(comp, 'elementType');
      for (let i = 0; i < 4 && t && typeof t === 'object'; i++) {
        t = ownData(t, 'type') || ownData(t, 'render') || ownData(ownData(t, '_payload'), '_result');
      }
      if (typeof t === 'function') add('component', 'react', '', t);
    }
    try {
      const ng = ownData(window, 'ng');
      const getComp = ownData(ng, 'getComponent');
      if (typeof getComp === 'function') {
        const inst = getComp(el);
        const ctor = inst ? ownData(Object.getPrototypeOf(inst), 'constructor') : null;
        if (typeof ctor === 'function') add('component', 'angular', '', ctor);
      }
    } catch {}
    const solidOwner = ownData(el, '_$owner');
    if (solidOwner) {
      const sfn = ownData(solidOwner, 'fn');
      if (typeof sfn === 'function') add('component', 'solid', '', sfn);
    }
    try {
      const root = typeof el.getRootNode === 'function' ? el.getRootNode() : null;
      if (root && root.host && typeof root.host.constructor === 'function') {
        add('component', 'web-component', '', root.host.constructor);
      } else if (el.tagName && el.tagName.indexOf('-') !== -1 && typeof el.constructor === 'function') {
        add('component', 'web-component', '', el.constructor);
      }
    } catch {}
  }

  // 2. Walk up to 4 ancestors harvesting framework-delegated event handlers.
  let cur = el;
  for (let depth = 0; depth <= 4 && cur && count < MAX; depth++) {
    const keys = ownKeys(cur);
    for (let i = 0; i < keys.length && count < MAX; i++) {
      const k = keys[i];
      if (k.startsWith('__reactProps$')) {
        const props = ownData(cur, k);
        const pkeys = ownKeys(props);
        for (let j = 0; j < pkeys.length && count < MAX; j++) {
          const pk = pkeys[j];
          if (pk.length > 2 && pk.startsWith('on') && pk[2] >= 'A' && pk[2] <= 'Z') {
            const fn = ownData(props, pk);
            if (typeof fn === 'function') add('handler', 'react', pk, fn);
          }
        }
      } else if (k === '_vei') {
        const vei = ownData(cur, k);
        const vkeys = ownKeys(vei);
        for (let j = 0; j < vkeys.length && count < MAX; j++) {
          const vk = vkeys[j];
          const inv = ownData(vei, vk);
          const v = ownData(inv, 'value');
          if (typeof v === 'function') {
            add('handler', 'vue', vk, v);
          } else if (Array.isArray(v)) {
            for (let m = 0; m < v.length && count < MAX; m++) {
              if (typeof v[m] === 'function') add('handler', 'vue', vk, v[m]);
            }
          }
        }
      } else if (k.startsWith('__') && k.length > 2 && !k.startsWith('__react') && !k.startsWith('__vue') && !k.startsWith('__svelte') && !k.startsWith('__ng')) {
        const v = ownData(cur, k);
        const evt = k.slice(2);
        if (typeof v === 'function') add('handler', 'svelte', evt, v);
        else if (Array.isArray(v) && typeof v[0] === 'function') add('handler', 'svelte', evt, v[0]);
      } else if (k.startsWith('$$') && k.length > 2) {
        const v = ownData(cur, k);
        if (typeof v === 'function') add('handler', 'solid', k.slice(2), v);
      }
    }
    cur = cur.parentElement;
  }

  return out;
}";

/// Tier-2 read-only layout, overflow, sibling geometry, contrast stack, and `:root` token probe.
const TIER2_LAYOUT_PROBE_JS: &str = r"function() {
  const el = this;
  if (!el || typeof el !== 'object') return null;

  const classes = el.classList ? Array.from(el.classList).slice(0, 64) : [];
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
  if (el.parentElement) {
    const pcs = getComputedStyle(el.parentElement);
    parent = {
      display: pcs.display || null,
      flexDirection: pcs.flexDirection || null,
      alignItems: pcs.alignItems || null,
      justifyContent: pcs.justifyContent || null,
      gap: pcs.gap || null,
      gridTemplateColumns: pcs.gridTemplateColumns || null,
    };
    const kids = el.parentElement.children;
    for (let i = 0; i < kids.length && siblingRects.length < 32; i++) {
      const kid = kids[i];
      const kr = kid.getBoundingClientRect();
      if (kr.width <= 0 && kr.height <= 0 && kid !== el) continue;
      if (kid === el) siblingIndex = siblingRects.length;
      siblingRects.push({ x: kr.x, y: kr.y, width: kr.width, height: kr.height });
    }
  }

  const fgColor = cs.color || null;
  const bgColors = [];
  let bgNode = el;
  for (let depth = 0; depth < 16 && bgNode; depth++) {
    const bcs = getComputedStyle(bgNode);
    const bg = bcs.backgroundColor;
    if (bg && bg !== 'rgba(0, 0, 0, 0)' && bg !== 'transparent') {
      bgColors.push(bg);
      if (bg.startsWith('rgb(') && bg.indexOf('/') === -1) break;
    }
    bgNode = bgNode.parentElement;
  }

  // Harvest `:root` / `html` custom properties (excluding Tailwind `--tw-*`).
  const rootTokens = [];
  const seenTokens = Object.create(null);
  try {
    const rootStyle = getComputedStyle(document.documentElement);
    const sheets = document.styleSheets;
    for (let s = 0; s < sheets.length && rootTokens.length < 200; s++) {
      let rules;
      try { rules = sheets[s].cssRules; } catch { continue; }
      if (!rules) continue;
      for (let i = 0; i < rules.length && rootTokens.length < 200; i++) {
        const rule = rules[i];
        const sel = rule && rule.selectorText ? rule.selectorText : '';
        if (sel.indexOf(':root') === -1 && sel.indexOf('html') === -1 && sel.indexOf(':host') === -1) continue;
        const style = rule.style;
        if (!style) continue;
        for (let p = 0; p < style.length && rootTokens.length < 200; p++) {
          const prop = style[p];
          if (!prop || !prop.startsWith('--') || prop.startsWith('--tw-') || seenTokens[prop]) continue;
          const val = rootStyle.getPropertyValue(prop).trim() || style.getPropertyValue(prop).trim();
          if (val) {
            seenTokens[prop] = true;
            rootTokens.push({ name: prop, value: val });
          }
        }
      }
    }
  } catch {}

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
    rootTokens,
  };
}";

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
}
