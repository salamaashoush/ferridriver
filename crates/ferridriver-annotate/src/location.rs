//! Which element is at a point or under a pin, and what it is, read from the page's private world.

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use ferridriver::error::Result;
use ferridriver::page::Page;
use ferridriver::private_world::{PrivateNode, PrivateWorld};

use super::require_support;
use super::types::{PinTarget, PointInspectResult, ViewportRect};

/// Longest a page may take to answer a probe.
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

/// Maximum intersecting semantic child summaries harvested for a region pin.
const MAX_REGION_CHILDREN: usize = 5;

/// Tree accessors that hold on a `<form>`, whose own properties are shadowed by controls named
/// after them: with `<input name=parentNode>` inside, `form.parentNode` is that input, and a walk
/// up the tree never ends.
pub(crate) const DOM_LIB_JS: &str = r"
  const treeGetter = (name) => {
    const get = Object.getOwnPropertyDescriptor(Node.prototype, name).get;
    return (node) => get.call(node);
  };
  const parentNodeOf = treeGetter('parentNode');
  const parentElementOf = treeGetter('parentElement');
  const firstChildOf = treeGetter('firstChild');
  const nextSiblingOf = treeGetter('nextSibling');
";

/// Helpers shared by every read-only DOM probe, prepended to the probe body after [`DOM_LIB_JS`].
///
/// Much of the DOM is not on V8's side-effect-free list, and calling the rest under
/// `throwOnSideEffect` terminates the whole probe, past any `try`/`catch`: `getRootNode()`,
/// `CSS.escape()`, object spread, `Symbol.prototype.description`, and before Chromium 159 also
/// `closest()`, `matches()`, `getElementById()` and `getPropertyValue()`.
pub(crate) const PROBE_LIB_JS: &str = r#"
  const rootOf = (node) => {
    let cur = node;
    for (let up = parentNodeOf(cur); up; up = parentNodeOf(cur)) cur = up;
    return cur;
  };
  // Text of a node, from the first `limit` characters of a huge subtree rather than all of it.
  const visibleText = (node, limit) => {
    let out = '';
    let cur = firstChildOf(node);
    for (let seen = 0; cur && out.length < 20000 && seen < 20000; seen++) {
      if (cur.nodeType === 3) out += cur.nodeValue.slice(0, 20000);
      if (firstChildOf(cur) && cur.nodeName !== 'SCRIPT' && cur.nodeName !== 'STYLE') {
        cur = firstChildOf(cur);
        continue;
      }
      while (cur !== node && !nextSiblingOf(cur)) cur = parentNodeOf(cur);
      cur = cur === node ? null : nextSiblingOf(cur);
    }
    const raw = out.length < 20000 ? node.innerText || out : out;
    return raw.replace(/\s+/g, ' ').trim().slice(0, limit);
  };
  const escIdent = (raw) => {
    const s = String(raw);
    let out = '';
    for (let i = 0; i < s.length; i++) {
      const c = s.charCodeAt(i);
      const digit = c >= 48 && c <= 57;
      if (c === 0) out += '\uFFFD';
      else if (c < 32 || c === 127 || (digit && (i === 0 || (i === 1 && s[0] === '-')))) out += '\\' + c.toString(16) + ' ';
      else if (s.length === 1 && c === 45) out += '\\-';
      else if (c >= 128 || digit || c === 45 || c === 95 || (c >= 65 && c <= 90) || (c >= 97 && c <= 122)) out += s[i];
      else out += '\\' + s[i];
    }
    return out;
  };
  const escAttr = (raw) => String(raw)
    .replace(/["\\]/g, '\\$&')
    .replace(/[\n\r\f]/g, (ch) => '\\' + ch.charCodeAt(0).toString(16) + ' ');
  const TEST_ID_ATTRS = ['data-testid', 'data-test-id', 'data-test', 'data-cy', 'data-qa'];
  const testIdOf = (node) => {
    if (!node.getAttribute) return null;
    for (const attr of TEST_ID_ATTRS) {
      const v = node.getAttribute(attr);
      if (v && v.trim().length > 0) return { attr, value: v };
    }
    return null;
  };
  const uniqueInRoot = (node, root) => {
    const unique = (sel) => {
      try { return root.querySelectorAll(sel).length === 1; } catch { return false; }
    };
    const usable = (value) => value && value.length <= 256;
    const own = node.getAttribute ? node.getAttribute('id') : null;
    if (usable(own) && unique('#' + escIdent(own))) return '#' + escIdent(own);
    const tid = testIdOf(node);
    if (tid && usable(tid.value)) {
      const sel = '[' + tid.attr + '="' + escAttr(tid.value) + '"]';
      if (unique(sel)) return sel;
    }
    const parts = [];
    let cur = node;
    while (cur && cur.nodeType === 1 && parts.length < 32) {
      let seg = (cur.tagName || '').toLowerCase();
      if (cur !== node) {
        const id = cur.getAttribute('id');
        if (usable(id) && unique('#' + escIdent(id))) {
          parts.unshift('#' + escIdent(id));
          return parts.join(' > ');
        }
      }
      if (parentNodeOf(cur)) {
        let index = 0;
        let count = 0;
        for (let sib = firstChildOf(parentNodeOf(cur)); sib; sib = nextSiblingOf(sib)) {
          if (sib.tagName !== cur.tagName) continue;
          count++;
          if (sib === cur) index = count;
        }
        if (count > 1) seg += ':nth-of-type(' + index + ')';
      }
      parts.unshift(seg);
      const candidate = parts.join(' > ');
      if (unique(candidate)) return candidate;
      cur = parentElementOf(cur);
    }
    return parts.join(' > ');
  };
  const uniqueSelector = (node) => {
    const chain = [];
    let cur = node;
    while (cur && chain.length < 8) {
      const root = rootOf(cur);
      if (!root.querySelectorAll) break;
      chain.unshift(uniqueInRoot(cur, root));
      cur = root.host;
    }
    return chain.length > 0 ? chain.join(' >> ') : null;
  };
"#;

/// Read-only Main-World probe for [`inspect_point`] (`throwOnSideEffect: true`).
const INSPECT_POINT_PROBE_JS: &str = r"
  let el = this;
  if (el && el.nodeType === 3) {
    el = parentElementOf(el);
  }
  if (!el || el.nodeType !== 1) {
    return null;
  }

  const tag = (el.tagName || '').toLowerCase();
  const rawId = typeof el.id === 'string' ? el.id.trim() : '';
  const id = rawId.length > 0 ? rawId : null;

  const testIdHit = testIdOf(el);
  const testId = testIdHit ? testIdHit.value.trim() : null;

  const explicitRole = el.getAttribute ? el.getAttribute('role') : null;
  let role = explicitRole && explicitRole.trim().length > 0 ? explicitRole.trim() : null;
  if (!role) {
    if (tag === 'button') role = 'button';
    else if (tag === 'a' && el.hasAttribute && el.hasAttribute('href')) role = 'link';
    else if (tag === 'textarea') role = 'textbox';
    else if (tag === 'select') role = 'combobox';
    else if (tag === 'img') role = 'img';
    else if (tag === 'nav') role = 'navigation';
    else if (tag === 'main') role = 'main';
    else if (tag === 'form') role = 'form';
    else if (tag === 'dialog') role = 'dialog';
    else if (/^h[1-6]$/.test(tag)) role = 'heading';
    else if (tag === 'input') {
      const t = (el.getAttribute('type') || 'text').toLowerCase();
      if (t === 'checkbox') role = 'checkbox';
      else if (t === 'radio') role = 'radio';
      else if (t === 'submit' || t === 'button' || t === 'reset') role = 'button';
      else if (t === 'search') role = 'searchbox';
      else role = 'textbox';
    }
  }

  const clampText = (s, max) => {
    if (!s) return null;
    const norm = String(s).replace(/\s+/g, ' ').trim();
    if (!norm) return null;
    return norm.length > max ? norm.slice(0, max) : norm;
  };

  let accessibleName = clampText(el.getAttribute ? el.getAttribute('aria-label') : null, 120);
  if (!accessibleName && el.getAttribute) {
    const labelledBy = el.getAttribute('aria-labelledby');
    if (labelledBy) {
      const root = rootOf(el);
      const parts = [];
      for (const refId of labelledBy.trim().split(/\s+/)) {
        const refEl = root.querySelectorAll('#' + escIdent(refId))[0];
        if (refEl) parts.push(visibleText(refEl, 120));
      }
      accessibleName = clampText(parts.join(' '), 120);
    }
  }
  if (!accessibleName && el.getAttribute) {
    accessibleName = clampText(
      el.getAttribute('alt') || el.getAttribute('title') || el.getAttribute('placeholder'),
      120
    );
  }
  if (!accessibleName) {
    accessibleName = visibleText(el, 120) || null;
  }

  const exactSelector = uniqueSelector(el);

  let isFixed = false;
  let anc = el;
  let depth = 0;
  while (anc && anc.nodeType === 1 && depth < 12) {
    try {
      const pos = window.getComputedStyle(anc).position;
      if (pos === 'fixed' || pos === 'sticky') {
        isFixed = true;
        break;
      }
    } catch (_) {
      break;
    }
    anc = parentElementOf(anc);
    depth++;
  }

  const r = el.getBoundingClientRect ? el.getBoundingClientRect() : null;
  const rect = r ? { x: r.x, y: r.y, width: r.width, height: r.height } : null;

  return {
    tag,
    id,
    testId,
    exactSelector,
    role,
    accessibleName,
    isFixed,
    rect,
  };
";

/// Read-only Main-World probe for [`harvest_pin_target_with_classes`] (`throwOnSideEffect: true`).
const HARVEST_PIN_TARGET_JS: &str = r"
  let el = this;
  if (el && el.nodeType === 3) {
    el = parentElementOf(el);
  }
  if (!el || el.nodeType !== 1) {
    return null;
  }

  const clampText = (s, max) => {
    if (!s) return null;
    const norm = String(s).replace(/\s+/g, ' ').trim();
    if (!norm) return null;
    return norm.length > max ? norm.slice(0, max) : norm;
  };

  const tag = (el.tagName || '').toLowerCase();
  const rawId = typeof el.id === 'string' ? el.id.trim() : '';
  const id = rawId.length > 0 ? rawId : null;

  const testIdHit = testIdOf(el);
  const testId = testIdHit ? testIdHit.value.trim() : null;

  const explicitRole = el.getAttribute ? el.getAttribute('role') : null;
  const role = explicitRole && explicitRole.trim().length > 0 ? explicitRole.trim() : null;
  const accessibleName = clampText(
    (el.getAttribute && (el.getAttribute('aria-label') || el.getAttribute('alt') || el.getAttribute('title'))) || null,
    120
  );

  const exactSelector = uniqueSelector(el);

  let isFixed = false;
  let anc = el;
  let depth = 0;
  while (anc && anc.nodeType === 1 && depth < 12) {
    try {
      const pos = window.getComputedStyle(anc).position;
      if (pos === 'fixed' || pos === 'sticky') {
        isFixed = true;
        break;
      }
    } catch (_) {
      break;
    }
    anc = parentElementOf(anc);
    depth++;
  }

  const classes = [];
  if (el.classList && typeof el.classList.length === 'number') {
    for (let i = 0; i < el.classList.length && classes.length < 32; i++) {
      const c = el.classList[i];
      if (c && c.trim()) classes.push(c.trim());
    }
  }

  const innerText = visibleText(el, 500) || null;
  let outerHTML = null;
  try {
    const rawHtml = typeof el.outerHTML === 'string' ? el.outerHTML : null;
    if (rawHtml && rawHtml.length > 0) {
      outerHTML = rawHtml.length > 1200 ? rawHtml.slice(0, 1200) : rawHtml;
    }
  } catch (_) {}

  const r = el.getBoundingClientRect ? el.getBoundingClientRect() : null;
  const rect = r ? { x: r.x, y: r.y, width: r.width, height: r.height } : null;

  return {
    tag,
    id,
    testId,
    exactSelector,
    role,
    accessibleName,
    innerText,
    outerHTML,
    rect,
    isFixed,
    classes,
  };
";

/// The element of a pin. Plain data: it does not keep the page alive.
#[derive(Debug, Clone)]
pub(crate) struct PinNode {
  pub node: PrivateNode,
  /// Selectors of the iframes it is in, from the page's document down.
  pub frame_path: Vec<String>,
  /// Where the viewport of its frame starts in the page's.
  pub frame_offset: (f64, f64),
}

impl PinNode {
  pub(crate) async fn new(world: &PrivateWorld, node: PrivateNode) -> Self {
    let (frame_path, frame_offset) = match node.frame() {
      Some(frame) => frame_place(world, frame).await,
      None => Default::default(),
    };
    Self {
      node,
      frame_path,
      frame_offset,
    }
  }

  /// The same element with its frame scrolled along with the page by `scrolled`.
  pub(crate) fn scrolled(&self, scrolled: (f64, f64)) -> Self {
    let mut node = self.clone();
    if node.node.frame().is_some() {
      node.frame_offset.0 += scrolled.0;
      node.frame_offset.1 += scrolled.1;
    }
    node
  }
}

async fn frame_place(world: &PrivateWorld, frame: &str) -> (Vec<String>, (f64, f64)) {
  let Some(place) = world.place_of(frame).await else {
    return Default::default();
  };
  let select = format!("function() {{ {DOM_LIB_JS}{PROBE_LIB_JS} return uniqueSelector(this); }}");
  let mut path = Vec::with_capacity(place.owners.len());
  for owner in &place.owners {
    let selector = owner.any_element().call_js_fn_value(&select).await.ok().flatten();
    path.push(selector.as_ref().and_then(Value::as_str).unwrap_or("iframe").to_owned());
    let _ = owner.dispose().await;
  }
  (path, place.origin)
}

/// The element at a point of the page's viewport.
pub(crate) async fn resolve_point(page: &Arc<Page>, x: f64, y: f64) -> Result<Option<PinNode>> {
  require_support(page)?;
  let world = PrivateWorld::of(page).await?;
  Ok(match world.node_at(x, y).await? {
    Some(node) => Some(PinNode::new(&world, node).await),
    None => None,
  })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectProbePayload {
  tag: String,
  id: Option<String>,
  test_id: Option<String>,
  exact_selector: Option<String>,
  role: Option<String>,
  accessible_name: Option<String>,
  #[serde(default)]
  is_fixed: bool,
  rect: Option<ViewportRect>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HarvestProbePayload {
  tag: String,
  id: Option<String>,
  test_id: Option<String>,
  exact_selector: Option<String>,
  role: Option<String>,
  accessible_name: Option<String>,
  inner_text: Option<String>,
  #[serde(rename = "outerHTML")]
  outer_html: Option<String>,
  rect: Option<ViewportRect>,
  #[serde(default)]
  is_fixed: bool,
  #[serde(default)]
  classes: Vec<String>,
}

/// Look at the element at a point of the page's viewport, for surfaces outside the page. Sees
/// through iframes and shadow roots, and past an annotation HUD.
///
/// # Errors
///
/// Returns [`ferridriver::FerriError::Unsupported`] for a browser that draws nothing, and the
/// protocol error if the page is gone.
pub async fn inspect_point(page: &Arc<Page>, x: f64, y: f64) -> Result<Option<PointInspectResult>> {
  if !x.is_finite() || !y.is_finite() {
    return Ok(None);
  }
  let Some(resolved) = resolve_point(page, x, y).await? else {
    return Ok(None);
  };

  let world = PrivateWorld::of(page).await?;
  let probe: Option<InspectProbePayload> = probe(&world, &resolved.node, "inspect", INSPECT_POINT_PROBE_JS).await;
  Ok(probe.map(|p| PointInspectResult {
    tag: p.tag,
    id: p.id,
    test_id: p.test_id,
    exact_selector: p.exact_selector,
    role: p.role,
    accessible_name: p.accessible_name,
    rect: p.rect.map_or_default(|rect| offset_rect(rect, resolved.frame_offset)),
    is_fixed: p.is_fixed,
    frame_path: resolved.frame_path,
  }))
}

/// Everything a [`PinTarget`] says about an element, and its classes, for callers that only know
/// where it is.
pub(crate) async fn harvest_pin_target_with_classes(world: &PrivateWorld, node: &PinNode) -> (PinTarget, Vec<String>) {
  let probe: Option<HarvestProbePayload> = probe(world, &node.node, "harvest", HARVEST_PIN_TARGET_JS).await;
  let Some(p) = probe else {
    let target = PinTarget {
      frame_path: node.frame_path.clone(),
      ..PinTarget::default()
    };
    return (target, Vec::new());
  };
  let target = PinTarget {
    interactive_locator: None,
    exact_selector: p.exact_selector,
    frame_path: node.frame_path.clone(),
    tag: p.tag,
    id: p.id,
    test_id: p.test_id,
    role: p.role,
    accessible_name: p.accessible_name,
    states: Vec::new(),
    inner_text: p.inner_text,
    selected_text: None,
    outer_html: p.outer_html,
    rect: p.rect.map_or_default(|rect| offset_rect(rect, node.frame_offset)),
    is_fixed: p.is_fixed,
    region_children: Vec::new(),
  };
  (target, p.classes)
}

/// Bounded read-only JS probe returning up to 5 top intersecting semantic child
/// summaries inside `rect` for remote [`super::types::AnnotationKind::Region`] pins.
pub(crate) async fn harvest_region_children(page: &Arc<Page>, rect: ViewportRect) -> Vec<String> {
  if !rect.is_non_empty()
    || !rect.x.is_finite()
    || !rect.y.is_finite()
    || !rect.width.is_finite()
    || !rect.height.is_finite()
  {
    return Vec::new();
  }
  let Ok(world) = PrivateWorld::of(page).await else {
    return Vec::new();
  };

  let rx = rect.x;
  let ry = rect.y;
  let rw = rect.width;
  let rh = rect.height;
  let limit = MAX_REGION_CHILDREN;

  let expression = format!(
    r"(() => {{
      const rx1 = {rx}, ry1 = {ry}, rx2 = {rx} + {rw}, ry2 = {ry} + {rh};
      const sel = 'button, a[href], input, select, textarea, h1, h2, h3, h4, h5, h6, img, label, [role], [data-testid], p, li, section, article, header, footer, nav';
      const nodes = document.querySelectorAll(sel);
      const hits = [];
      const cap = Math.min(nodes.length, 400);
      for (let i = 0; i < cap; i++) {{
        const el = nodes[i];
        const r = el.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0) continue;
        const ix1 = Math.max(rx1, r.left);
        const iy1 = Math.max(ry1, r.top);
        const ix2 = Math.min(rx2, r.right);
        const iy2 = Math.min(ry2, r.bottom);
        const iw = ix2 - ix1;
        const ih = iy2 - iy1;
        if (iw <= 0 || ih <= 0) continue;
        const overlap = iw * ih;
        const elArea = Math.max(1, r.width * r.height);
        const ratio = overlap / elArea;
        if (ratio < 0.15) continue;
        const tag = (el.tagName || '').toLowerCase();
        const tid = el.getAttribute('data-testid');
        const id = el.id ? '#' + el.id : '';
        const text = (el.getAttribute('aria-label') || el.innerText || el.textContent || '')
          .replace(/\s+/g, ' ').trim().slice(0, 48);
        let summary = tag;
        if (tid) summary += '[data-testid=' + JSON.stringify(tid) + ']';
        else if (id) summary += id;
        if (text) summary += ' ' + JSON.stringify(text);
        const interactive = (tag === 'button' || tag === 'a' || tag === 'input' || tag === 'select' || tag === 'textarea' || el.hasAttribute('role') || !!tid) ? 1 : 0;
        hits.push({{ summary, score: interactive * 1000 + ratio * 100 - Math.log10(elArea + 10) }});
      }}
      hits.sort((a, b) => b.score - a.score);
      const out = [];
      const seen = new Set();
      for (const h of hits) {{
        if (seen.has(h.summary)) continue;
        seen.add(h.summary);
        out.push(h.summary);
        if (out.length >= {limit}) break;
      }}
      return out;
    }})()"
  );

  let answer = tokio::time::timeout(PROBE_TIMEOUT, world.evaluate(None, &expression)).await;
  match answer {
    Ok(Ok(Some(children))) => serde_json::from_value(children).unwrap_or_default(),
    _ => Vec::new(),
  }
}

/// Offset a frame-local [`ViewportRect`] into top-level viewport coordinates.
#[must_use]
pub(crate) fn offset_rect(rect: ViewportRect, offset: (f64, f64)) -> ViewportRect {
  ViewportRect {
    x: rect.x + offset.0,
    y: rect.y + offset.1,
    width: rect.width,
    height: rect.height,
  }
}

/// Border box of the element right now, in the page's viewport.
pub(crate) async fn fetch_border_box(world: &PrivateWorld, node: &PinNode) -> Option<ViewportRect> {
  let body = "const r = this.getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height };";
  let rect = probe(world, &node.node, "box", body).await?;
  Some(offset_rect(rect, node.frame_offset))
}

/// Run the body of a probe on an element, with the libraries probes are written against.
pub(crate) async fn probe<T: DeserializeOwned>(
  world: &PrivateWorld,
  node: &PrivateNode,
  label: &str,
  body: &str,
) -> Option<T> {
  let function = format!("function() {{{DOM_LIB_JS}{PROBE_LIB_JS}{body}}}");
  match tokio::time::timeout(PROBE_TIMEOUT, world.call(node, &function, &[])).await {
    Ok(Ok(answer)) => serde_json::from_value(answer.filter(|value| !value.is_null())?).ok(),
    Ok(Err(error)) => {
      tracing::debug!(target: "ferridriver::annotate", probe = label, %error, "page probe failed");
      None
    },
    Err(_) => None,
  }
}

/// The exception a `Runtime.callFunctionOn` reply carries, if any.
pub(crate) fn probe_exception(reply: &Value) -> Option<String> {
  let details = reply.get("exceptionDetails")?;
  Some(
    details
      .pointer("/exception/description")
      .or_else(|| details.get("text"))
      .and_then(Value::as_str)
      .unwrap_or("unknown exception")
      .to_owned(),
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn offset_rect_translates_frame_coordinates() {
    let local = ViewportRect {
      x: 12.0,
      y: 24.0,
      width: 80.0,
      height: 30.0,
    };
    let shifted = offset_rect(local, (100.0, 200.0));
    assert_eq!(
      shifted,
      ViewportRect {
        x: 112.0,
        y: 224.0,
        width: 80.0,
        height: 30.0,
      }
    );
  }
}
