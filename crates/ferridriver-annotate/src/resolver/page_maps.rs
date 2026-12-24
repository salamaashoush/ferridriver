//! Source maps read through the page, for browsers without a debugger to ask.

use std::path::Path;

use ferridriver::element_handle::ElementHandle;
use ferridriver::navigation_policy::NavigationPolicy;
use ferridriver::page::Page;
use ferridriver::private_world::{PrivateNode, PrivateWorld};
use rustc_hash::FxHashMap;
use serde_json::{Value, json};

use super::ResolvedElementProvenance;
use super::ax::{page_name, read_ax_info};
use super::layout::{COMPUTED_BY_SCRIPT, LayoutFacts, describe_css};
use super::probes::{FRAMEWORK_LIB_JS, RawOwnerMeta, TIER1_META_PROBE_JS, parse_tier1_probe};
use super::scripts::SOURCE_MAP_BUDGET;
use crate::location::{DOM_LIB_JS, PROBE_LIB_JS, probe};
use crate::source_map::{SourceMapCache, canonicalize_workspace_source, workspace_file_for_asset};
use crate::types::{OwnerFrame, SourceProvenance};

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
    page: &Page,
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
    let probe = parse_tier1_probe(&serde_json::from_value(found).ok()?)?;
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
