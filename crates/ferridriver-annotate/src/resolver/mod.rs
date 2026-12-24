//! 3-tier framework, CSS, design-token, accessibility, and causal bug provenance resolver.
//!
//! Operates over an owning renderer [`CdpSession`] with lazy ephemeral `Debugger`
//! activation, read-only Main-World probes (`throwOnSideEffect: true`), SSRF-safe
//! [`SourceMapCache`] lookups, Tailwind v4 noise filtering, sibling alignment math,
//! WCAG contrast calculation, and secret-redacted causal error context.

mod ax;
mod causal;
mod color;
mod css_rules;
mod handlers;
mod layout;
mod page_maps;
mod probes;
mod redaction;
mod scripts;
mod stack;
mod tokens;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ferridriver::cdp::debugger::{Resume, SetSkipAllPauses};
use ferridriver::cdp::dom::{GetDocument, ResolveNode};
use ferridriver::cdp::runtime::{
  CallFunctionOn, GetProperties, GetPropertiesResponse, ReleaseObject, ReleaseObjectGroup,
};
use ferridriver::cdp::{CdpEvent, Command, css, debugger, dom};
use ferridriver::cdp_session::{CdpListenerId, CdpSendOptions, CdpSession};
use ferridriver::error::{FerriError, Result};
use ferridriver::navigation_policy::NavigationPolicy;
use ferridriver::page::Page;
use rustc_hash::FxHashMap;

use crate::location::{DOM_LIB_JS, PROBE_LIB_JS};
use crate::source_map::{SourceMapCache, is_data_url};
use crate::types::{CssProvenance, SourceProvenance};

pub use ax::AxNodeInfo;
pub(crate) use ax::aria_role;
pub use causal::{collect_causal_context, is_static_noise_request};
pub use color::{RgbaColor, composite_over, compute_wcag_contrast_ratio, parse_css_color};
use css_rules::{StyleSheetMeta, map_reference, whole};
pub(crate) use layout::{BACKDROP_LIB_JS, LayoutFacts};
pub use layout::{ParentLayoutMeta, compute_sibling_alignment, quad_to_axis_aligned_rect};
pub(crate) use page_maps::PageSourceMaps;
use probes::{FRAMEWORK_LIB_JS, TIER1_META_PROBE_JS, Tier1ProbeOutput, parse_tier1_probe};
pub use redaction::{redact_inline_secrets, redact_url_secrets};
use scripts::{INLINE_MAP_DEFER_THRESHOLD, SOURCE_MAP_BUDGET, ScriptIndex, ScriptMeta};
pub use stack::{RawStackFrame, parse_react_debug_stack, should_ignore_script_url};
pub use tokens::extract_var_references;

/// Components listed above the pinned one.
const MAX_OWNERS: usize = 6;

/// CDP `Debugger.enable` script cache size cap (10 MB).
const DEBUGGER_MAX_SCRIPTS_CACHE_SIZE: f64 = 10_000_000.0;

/// Outer Tokio timeout guarding every Main-World probe and CDP call.
const OUTER_PROBE_TIMEOUT: Duration = Duration::from_millis(600);

/// Object group tag used to release harvested Main-World handles in one call.
const HARVEST_OBJECT_GROUP: &str = "ferridriver-annotate-harvest";

/// Complete 3-tier provenance resolution bundle for a single pinned DOM element.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResolvedElementProvenance {
  pub source: Option<SourceProvenance>,
  pub css: Option<CssProvenance>,
  pub ax: AxNodeInfo,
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
  css_listener: Option<CdpListenerId>,
  debugger_listener: Option<CdpListenerId>,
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
      css_listener: None,
      debugger_listener: None,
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
    self.css_listener = Some(self.session.listen(move |event| {
      let mut sheets = sheets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
      match event {
        CdpEvent::CSSStyleSheetAdded(added) => {
          let header = &added.header;
          let meta = StyleSheetMeta {
            source_url: header.source_url.clone(),
            owner_node: header.owner_node,
            start_line: whole(header.start_line),
            source_map_url: map_reference(header.source_map_url.as_deref()).map(str::to_owned),
          };
          sheets.insert(header.style_sheet_id.clone(), meta);
        },
        CdpEvent::CSSStyleSheetRemoved(removed) => {
          sheets.remove(&removed.style_sheet_id);
        },
        _ => {},
      }
    }));

    self.send_bounded(&dom::Enable::default()).await?;
    self.send_bounded(&DOCUMENT).await?;
    self.send_bounded(&css::Enable {}).await?;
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

    // Registered before `Debugger.enable`, so that a paused page can never wedge. Scripts are
    // indexed but for those of `node_modules/` and extensions, up to 4,096 of them, and giant
    // inline source maps are not kept until someone asks.
    let session_for_resume = self.session.clone();
    let resume_tasks = Arc::clone(&self.resume_tasks);
    let scripts = Arc::clone(&self.scripts);
    self.debugger_listener = Some(self.session.listen(move |event| match event {
      CdpEvent::DebuggerPaused(_) => {
        let session = session_for_resume.clone();
        let handle = tokio::spawn(async move {
          let _ = session.execute(&Resume::default()).await;
        });
        let mut guard = resume_tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|h| !h.is_finished());
        guard.push(handle);
      },
      CdpEvent::DebuggerScriptParsed(script) if !should_ignore_script_url(&script.url) => {
        let (source_map_url, deferred_inline_map) = match map_reference(script.source_map_url.as_deref()) {
          Some(map) if is_data_url(map) && map.len() > INLINE_MAP_DEFER_THRESHOLD => (None, true),
          map => (map.map(str::to_owned), false),
        };
        let version = if script.hash.is_empty() {
          &script.script_id
        } else {
          &script.hash
        };
        let meta = ScriptMeta {
          script_id: script.script_id.clone(),
          version_key: format!("{version} {}", script.url),
          url: script.url.clone(),
          source_map_url,
          deferred_inline_map,
        };
        scripts
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .insert(meta);
      },
      _ => {},
    }));

    let enable_res = self
      .send_bounded(&debugger::Enable {
        max_scripts_cache_size: Some(DEBUGGER_MAX_SCRIPTS_CACHE_SIZE),
      })
      .await;
    if let Err(err) = enable_res {
      self.remove_debugger_listener();
      return Err(err);
    }
    let _ = self.send_bounded(&SetSkipAllPauses { skip: true }).await;
    self.session.flush().await;
    self.debugger_enabled = true;
    Ok(())
  }

  /// Ephemerally disable the `Debugger` domain and release its listeners and script index.
  pub async fn disable_debugger(&mut self) {
    if self.debugger_enabled {
      let _ = self.send_bounded(&debugger::Disable {}).await;
      self.debugger_enabled = false;
    }
    self.remove_debugger_listener();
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
      let _ = self.send_bounded(&css::Disable {}).await;
      let _ = self.send_bounded(&dom::Disable {}).await;
      self.dom_css_enabled = false;
    }
    if let Some(id) = self.css_listener.take() {
      self.session.off(id);
    }
  }

  /// Disable domains, remove all listeners, and detach the underlying [`CdpSession`].
  pub async fn close(mut self) {
    self.shutdown_domains().await;
    let _ = self.session.detach().await;
  }

  fn remove_debugger_listener(&mut self) {
    if let Some(id) = self.debugger_listener.take() {
      self.session.off(id);
    }
  }

  async fn send_bounded<C: Command>(&self, command: &C) -> Result<C::Response> {
    let options = CdpSendOptions {
      timeout: Some(OUTER_PROBE_TIMEOUT),
      signal: None,
    };
    self.session.execute_with_options(command, options).await
  }

  async fn release_object(&self, object_id: &str) {
    let _ = self.send_bounded(&ReleaseObject { object_id }).await;
  }

  async fn release_object_group(&self, object_group: &str) {
    let _ = self.send_bounded(&ReleaseObjectGroup { object_group }).await;
  }

  // ── Tier 1: Framework & Event-Handler Provenance ─────────────────────────

  /// Tier-1 framework component, owner stack, Astro island, and event-handler provenance.
  pub async fn resolve_source_provenance(&mut self, backend_node_id: i64) -> Option<SourceProvenance> {
    let resolve = ResolveNode {
      backend_node_id: Some(backend_node_id),
      ..ResolveNode::default()
    };
    let object_id = self.send_bounded(&resolve).await.ok()?.object.object_id?;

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
  ) -> std::result::Result<Option<GetPropertiesResponse>, String> {
    let function = format!("function() {{{DOM_LIB_JS}{PROBE_LIB_JS}{FRAMEWORK_LIB_JS}{body}}}");
    self.call_for_properties(object_id, label, &function, read_only).await
  }

  async fn call_for_properties(
    &self,
    object_id: &str,
    label: &str,
    function: &str,
    read_only: bool,
  ) -> std::result::Result<Option<GetPropertiesResponse>, String> {
    let call = CallFunctionOn {
      object_id: Some(object_id),
      function_declaration: function,
      return_by_value: Some(false),
      throw_on_side_effect: Some(read_only),
      silent: Some(true),
      object_group: Some(HARVEST_OBJECT_GROUP),
      ..CallFunctionOn::default()
    };
    let reply = self.send_bounded(&call).await.map_err(|error| error.to_string())?;
    if let Some(details) = reply.exception_details {
      let reason = details
        .exception
        .and_then(|thrown| thrown.description)
        .unwrap_or(details.text);
      tracing::debug!(target: "ferridriver::annotate", probe = label, read_only, %reason, "page probe failed");
      return Err(reason);
    }
    let Some(harvested) = reply.result.object_id else {
      return Ok(None);
    };
    let properties = GetProperties {
      object_id: &harvested,
      own_properties: Some(true),
      ..GetProperties::default()
    };
    self
      .send_bounded(&properties)
      .await
      .map(Some)
      .map_err(|error| error.to_string())
  }
}

/// The whole document, which `CSS` and `DOM` want to have been asked for before they know a node.
const DOCUMENT: GetDocument = GetDocument {
  depth: Some(0),
  pierce: None,
};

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

#[cfg(test)]
mod tests;
