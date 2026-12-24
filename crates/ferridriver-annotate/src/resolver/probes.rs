//! What is run in the page to ask its framework about an element, and what comes back.

use std::path::Path;

use ferridriver::cdp::runtime::{GetPropertiesResponse, RemoteObject};
use rustc_hash::FxHashMap;
use serde::Deserialize;

use super::ax::page_name;
use super::stack::{RawStackFrame, is_react_internal_frame, parse_react_debug_stack};
use crate::source_map::canonicalize_workspace_source;
use crate::types::OwnerFrame;

/// What a harvested property holds, by its name.
pub(super) fn harvested(props: &GetPropertiesResponse) -> impl Iterator<Item = (&str, &RemoteObject)> {
  let held = props.result.iter();
  held.filter_map(|property| Some((property.name.as_str(), property.value.as_ref()?)))
}

pub(super) fn text_of(object: &RemoteObject) -> Option<&str> {
  object.value.as_ref()?.as_str()
}

pub(super) fn extract_harvested_entries(
  props: &GetPropertiesResponse,
) -> (FxHashMap<usize, String>, FxHashMap<usize, String>) {
  let mut meta_by_idx = FxHashMap::default();
  let mut fn_by_idx = FxHashMap::default();
  for (name, value) in harvested(props) {
    let index = |prefix: char| name.strip_prefix(prefix)?.parse::<usize>().ok();
    if let (Some(index), Some(meta)) = (index('m'), text_of(value)) {
      meta_by_idx.insert(index, meta.to_owned());
    } else if let (Some(index), Some(function)) = (index('f'), &value.object_id) {
      fn_by_idx.insert(index, function.clone());
    }
  }
  (meta_by_idx, fn_by_idx)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Tier1ProbeOutput {
  #[serde(default)]
  pub(super) framework: Option<String>,
  #[serde(default)]
  pub(super) component: Option<RawOwnerMeta>,
  #[serde(default)]
  pub(super) owners: Vec<RawOwnerMeta>,
  #[serde(default)]
  pub(super) island: Option<RawOwnerMeta>,
  #[serde(default)]
  pub(super) has_handlers: bool,
  #[serde(default)]
  pub(super) has_component_fn: bool,
  #[serde(default)]
  pub(super) has_angular_context: bool,
}

/// Read the `{ json, e0, e1, ... }` object [`TIER1_META_PROBE_JS`] returns, putting the text of
/// each harvested `Error` where the metadata refers to it.
pub(super) fn parse_tier1_probe(props: &GetPropertiesResponse) -> Option<Tier1ProbeOutput> {
  let value_of = |wanted: &str| harvested(props).find_map(|(name, value)| (name == wanted).then_some(value));
  let mut probe: Tier1ProbeOutput = match serde_json::from_str(text_of(value_of("json")?)?) {
    Ok(probe) => probe,
    Err(error) => {
      tracing::debug!(target: "ferridriver::annotate", %error, "component probe answered in an unexpected shape");
      return None;
    },
  };
  for frame in probe.component.iter_mut().chain(&mut probe.owners) {
    if let Some(index) = frame.stack_error {
      frame.stack_str = value_of(&format!("e{index}")).and_then(|error| error.description.clone());
    }
  }
  Some(probe)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RawOwnerMeta {
  #[serde(default)]
  pub(super) name: String,
  #[serde(default)]
  pub(super) env: Option<String>,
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
  pub(super) fn recorded_position(&self, root: Option<&Path>) -> Option<OwnerFrame> {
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
  pub(super) fn creation_stack(&self) -> Vec<RawStackFrame> {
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

/// Helpers for reading framework internals off a DOM node without running a page getter.
pub(super) const FRAMEWORK_LIB_JS: &str = r"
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
pub(super) const TIER1_META_PROBE_JS: &str = r"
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
pub(super) const ANGULAR_COMPONENTS_JS: &str = r"function() {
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
pub(super) const TIER1_FN_HARVEST_PROBE_JS: &str = r"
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
