//! From a place in a script the browser runs to the source it was built from.

use std::time::{Duration, Instant};

use ferridriver::cdp::debugger::GetScriptSource;
use ferridriver::cdp::runtime::Evaluate;
use rustc_hash::FxHashMap;

use super::handlers::ResolvedFnLocation;
use super::stack::{RawStackFrame, calls_jsx_at};
use super::{ProvenanceResolver, is_file_url};
use crate::source_map::{canonicalize_workspace_source, workspace_file_for_asset};

/// Maximum number of parsed scripts tracked in the ephemeral script index.
const MAX_INDEXED_SCRIPTS: usize = 4_096;

/// Versions of one script URL considered when mapping a stack frame.
const MAX_SCRIPT_VERSIONS: usize = 8;

/// Inline `data:` source maps larger than this threshold are deferred until queried.
pub(super) const INLINE_MAP_DEFER_THRESHOLD: usize = 64 * 1024;

/// Time one element may spend loading source maps, across all of its frames, rules and tokens.
pub(super) const SOURCE_MAP_BUDGET: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub(super) struct ScriptMeta {
  pub(super) script_id: String,
  /// Content hash plus URL. Unlike `script_id`, which each renderer process counts from scratch,
  /// it cannot name two different scripts across navigations.
  pub(super) version_key: String,
  pub(super) url: String,
  pub(super) source_map_url: Option<String>,
  pub(super) deferred_inline_map: bool,
}

impl ScriptMeta {
  fn declares_map(&self) -> bool {
    self.deferred_inline_map || self.source_map_url.is_some()
  }
}

#[derive(Default)]
pub(super) struct ScriptIndex {
  by_id: FxHashMap<String, ScriptMeta>,
  /// Scripts per URL as served, oldest first. Hot updates evaluate a module again under the same
  /// URL, while stacks captured earlier keep pointing into the version they ran in.
  by_url: FxHashMap<String, Vec<String>>,
}

impl ScriptIndex {
  pub(super) fn insert(&mut self, meta: ScriptMeta) {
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

  pub(super) fn clear(&mut self) {
    self.by_id.clear();
    self.by_url.clear();
  }
}
impl ProvenanceResolver {
  pub(super) async fn map_script_location_0based(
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
  pub(super) async fn map_stack_frame(&mut self, frame: &RawStackFrame) -> ResolvedFnLocation {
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
        let source = GetScriptSource {
          script_id: &script.script_id,
        };
        if let Ok(reply) = self.send_bounded(&source).await
          && calls_jsx_at(&reply.script_source, frame.line, frame.column)
        {
          return Some(script);
        }
      }
    }
    versions.first()
  }

  async fn document_url(&self) -> Option<String> {
    let evaluate = Evaluate {
      expression: "document.URL",
      return_by_value: Some(true),
      throw_on_side_effect: Some(true),
      silent: Some(true),
      ..Evaluate::default()
    };
    let url = self.send_bounded(&evaluate).await.ok()?.result.value?;
    url.as_str().map(str::to_owned)
  }

  /// A position in a script as served. When the script declares a source map that did not cover
  /// the position, its line belongs to the generated code, so the workspace file goes unnumbered.
  pub(super) fn served_location(&self, url: &str, declares_map: bool, line: u32, column: u32) -> ResolvedFnLocation {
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
  pub(super) async fn load_source_map(&mut self, key: &str, asset_url: &str, map_url: &str) {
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
      && let Ok(script) = self
        .send_bounded(&GetScriptSource {
          script_id: &meta.script_id,
        })
        .await
      && let Ok(Some(sm_ref)) = sourcemap::locate_sourcemap_reference_slice(script.script_source.as_bytes())
    {
      self
        .load_source_map(&meta.version_key, &meta.url, sm_ref.get_url())
        .await;
    }
  }
}
