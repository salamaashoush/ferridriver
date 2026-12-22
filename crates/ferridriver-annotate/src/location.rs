//! Pure-CDP viewport hit-testing, OOPIF piercing, and read-only target harvesting
//! for surface-agnostic visual UI annotations.
//!
//! Operates strictly over Chromium CDP (`DOM.getNodeForLocation`, `DOM.getBoxModel`,
//! `DOM.resolveNode`, and read-only `Runtime.callFunctionOn` with `throwOnSideEffect: true`)
//! without activating `Debugger` or requiring an in-page HUD DOM.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use ferridriver_cdp_proto::dom::{DescribeNode, GetBoxModel, GetFrameOwner, GetNodeForLocation, ResolveNode};
use ferridriver_cdp_proto::runtime::ReleaseObject;
use serde::Deserialize;
use serde_json::{Value, json};

use ferridriver::backend::cdp::CdpPage;
use ferridriver::error::Result;
use ferridriver::page::Page;

use super::require_cdp_page;
use super::resolver::quad_to_axis_aligned_rect;
use super::types::{PinTarget, PointInspectResult, ViewportRect};

/// Maximum nested iframe/OOPIF depth pierced during point hit-testing.
const MAX_IFRAME_PIERCE_DEPTH: usize = 8;

/// In-V8 timeout (ms) for the region-children `Runtime.evaluate`.
const REGION_PROBE_TIMEOUT_MS: u64 = 250;

/// Outer Tokio timeout guarding every pure-CDP probe in this module.
const OUTER_CDP_PROBE_TIMEOUT: Duration = Duration::from_millis(500);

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

/// Resolved CDP target node for a dropped pin or hover point (supporting closed Shadow DOM and OOPIFs).
#[derive(Clone)]
pub(crate) struct ResolvedPinNode {
  /// The `CdpPage` (main page or OOPIF renderer page) owning this node.
  pub page: CdpPage,
  /// CDP `DOM.BackendNodeId` for Tier-1/Tier-2/Tier-3 provenance resolution.
  pub backend_node_id: i64,
  /// Frame ID reported by `DOM.getNodeForLocation` or `DOM.describeNode`.
  #[expect(
    dead_code,
    reason = "frame_id preserves CDP frame ownership diagnostics for OOPIF node resolution"
  )]
  pub frame_id: Option<String>,
  /// Frame selector chain when piercing through nested iframes.
  pub frame_path: Vec<String>,
  /// Offset of the `page` session's root viewport in the top-level viewport
  /// ([`FrameChain::session_offset`]). Zero for a same-process iframe.
  pub frame_offset: (f64, f64),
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

/// Pure-CDP point inspection at viewport CSS coordinates `(x, y)` for remote or
/// headless annotation surfaces.
///
/// Pierces closed Shadow DOM and OOPIFs (up to 8 levels), skips any mounted local
/// HUD host node, fetches transform-accurate `DOM.getBoxModel` geometry, and runs
/// a read-only `Runtime.callFunctionOn(..., throwOnSideEffect: true)`
/// probe — with zero `Debugger` activation and zero HUD DOM.
///
/// # Errors
///
/// Returns [`ferridriver::FerriError::Unsupported`] on non-Chromium backends or a CDP error
/// if hit-testing fails unexpectedly.
pub async fn inspect_point(page: &Arc<Page>, x: f64, y: f64) -> Result<Option<PointInspectResult>> {
  if !x.is_finite() || !y.is_finite() {
    return Ok(None);
  }
  let cdp = require_cdp_page(page)?;
  let Some(resolved) = resolve_via_location(&cdp, x, y).await? else {
    return Ok(None);
  };

  let box_rect = fetch_border_box(&resolved).await;
  let probe: Option<InspectProbePayload> =
    call_readonly_probe_on_node(&resolved, "inspect", INSPECT_POINT_PROBE_JS).await;

  if let Some(p) = probe {
    let rect = box_rect
      .or_else(|| p.rect.map(|r| offset_rect(r, resolved.frame_offset)))
      .unwrap_or_default();
    return Ok(Some(PointInspectResult {
      tag: p.tag,
      id: p.id,
      test_id: p.test_id,
      exact_selector: p.exact_selector,
      role: p.role,
      accessible_name: p.accessible_name,
      rect,
      is_fixed: p.is_fixed,
      frame_path: resolved.frame_path,
    }));
  }

  // Fallback to DOM.describeNode tag name if Runtime.callFunctionOn could not inspect the node.
  let described = resolved
    .page
    .send_cdp(&DescribeNode {
      backend_node_id: Some(resolved.backend_node_id),
      ..Default::default()
    })
    .await
    .ok();

  let Some(desc) = described else {
    return Ok(None);
  };
  let tag = desc.node.name.to_ascii_lowercase();
  if tag.is_empty() || tag.starts_with('#') {
    return Ok(None);
  }

  Ok(Some(PointInspectResult {
    tag,
    id: find_attr(desc.node.attributes.as_deref(), "id").map(str::to_owned),
    test_id: find_attr(desc.node.attributes.as_deref(), "data-testid").map(str::to_owned),
    exact_selector: None,
    role: find_attr(desc.node.attributes.as_deref(), "role").map(str::to_owned),
    accessible_name: find_attr(desc.node.attributes.as_deref(), "aria-label").map(str::to_owned),
    rect: box_rect.unwrap_or_default(),
    is_fixed: false,
    frame_path: resolved.frame_path,
  }))
}

/// Resolve a viewport CSS coordinate `(x, y)` to its exact CDP `backendNodeId`,
/// piercing closed Shadow DOM, UA Shadow DOM, and nested OOPIF iframes (up to 8 levels),
/// while skipping any active local annotation HUD host element.
///
/// # Errors
///
/// Returns a CDP protocol error only for unexpected transport failures; normal misses
/// return `Ok(None)`.
pub(crate) async fn resolve_via_location(start_page: &CdpPage, x: f64, y: f64) -> Result<Option<ResolvedPinNode>> {
  let mut current_page = start_page.clone();
  let mut cur_x = x;
  let mut cur_y = y;

  for _depth in 0..MAX_IFRAME_PIERCE_DEPTH {
    let (scroll_x, scroll_y) = document_scroll(&current_page).await;
    let Ok(hit) = current_page
      .send_cdp(&GetNodeForLocation {
        x: f64_to_i64_round(cur_x + scroll_x),
        y: f64_to_i64_round(cur_y + scroll_y),
        include_user_agent_shadow_dom: Some(true),
        ignore_pointer_events_none: Some(false),
      })
      .await
    else {
      return Ok(None);
    };

    if hit.backend_node_id <= 0
      || start_page
        .shared
        .extensions()
        .overlay()
        .is_some_and(|hud| hud.host_nodes().contains(&hit.backend_node_id))
    {
      return Ok(None);
    }

    // Check whether hit landed on an OOPIF <iframe> that owns a separate renderer session.
    if let Ok(described) = current_page
      .send_cdp(&DescribeNode {
        backend_node_id: Some(hit.backend_node_id),
        ..Default::default()
      })
      .await
      && described.node.name.eq_ignore_ascii_case("IFRAME")
      && let Some(ref child_frame_id) = described.node.frame_id
      && let Ok(Some(renderer)) = current_page.renderer_for_frame(child_frame_id).await
    {
      if let Some((ox, oy)) = content_origin(&current_page, hit.backend_node_id).await {
        cur_x -= ox;
        cur_y -= oy;
      }
      current_page = *renderer;
      continue;
    }

    let frame_id = (!hit.frame_id.is_empty()).then_some(hit.frame_id);
    let chain = match frame_id.as_deref() {
      Some(id) => match frame_chain(start_page, id).await {
        Some(chain) => chain,
        None => return Ok(None),
      },
      None => FrameChain::default(),
    };
    return Ok(Some(ResolvedPinNode {
      page: current_page,
      backend_node_id: hit.backend_node_id,
      frame_id,
      frame_path: chain.path,
      frame_offset: chain.session_offset,
    }));
  }

  Ok(None)
}

/// Where a frame sits in the page.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FrameChain {
  /// Iframe selectors from the top document down to the frame. Empty for the main frame.
  pub path: Vec<String>,
  /// Top-left of the frame's own viewport in top-level viewport CSS pixels. Add it to
  /// coordinates the frame's script reports, such as `getBoundingClientRect()`.
  pub offset: (f64, f64),
  /// Top-left of the renderer session hosting the frame. `DOM.getBoxModel` already answers
  /// relative to the session, so this, not `offset`, is what [`ResolvedPinNode::frame_offset`]
  /// holds. The two differ for a same-process iframe.
  pub session_offset: (f64, f64),
}

/// Locate `frame_id` within the page, across same-process and out-of-process iframes.
/// `None` when the frame is gone.
pub(crate) async fn frame_chain(main_page: &CdpPage, frame_id: &str) -> Option<FrameChain> {
  let main_frame = main_page.main_frame_id_or_target().to_owned();
  let mut chain = FrameChain::default();
  if frame_id == main_frame {
    return Some(chain);
  }

  let mut sessions = vec![main_page.clone()];
  sessions.extend(main_page.active_renderer_pages());

  let mut current = frame_id.to_owned();
  let mut measured: Option<Option<String>> = None;
  for _depth in 0..MAX_IFRAME_PIERCE_DEPTH {
    let (host, owner) = frame_owner(&sessions, &current).await?;
    chain.path.insert(0, iframe_selector(host, owner, &current).await?);

    // A box model is relative to its session's root, so only the first iframe met in each
    // session contributes to the offset.
    let session = host.primary_session_id().map(str::to_owned);
    if measured.as_ref() != Some(&session) {
      let (x, y) = content_origin(host, owner).await.unwrap_or_default();
      chain.offset.0 += x;
      chain.offset.1 += y;
      let same_process = !sessions.iter().any(|page| page.main_frame_id_or_target() == current);
      if !(measured.is_none() && same_process) {
        chain.session_offset.0 += x;
        chain.session_offset.1 += y;
      }
      measured = Some(session);
    }

    let parent = parent_frame_id(&sessions, &current)
      .await
      .unwrap_or_else(|| host.main_frame_id_or_target().to_owned());
    if parent == main_frame {
      return Some(chain);
    }
    current = parent;
  }
  None
}

/// The iframe element embedding `frame_id`, with the session whose document holds it.
async fn frame_owner<'a>(sessions: &'a [CdpPage], frame_id: &str) -> Option<(&'a CdpPage, i64)> {
  for page in sessions {
    if let Ok(owner) = page.send_cdp(&GetFrameOwner { frame_id }).await
      && owner.backend_node_id > 0
    {
      return Some((page, owner.backend_node_id));
    }
  }
  None
}

async fn parent_frame_id(sessions: &[CdpPage], frame_id: &str) -> Option<String> {
  for page in sessions {
    let Ok(tree) = page
      .transport()
      .send_command(page.primary_session_id(), "Page.getFrameTree", &json!({}))
      .await
    else {
      continue;
    };
    if let Some(parent) = tree.get("frameTree").and_then(|root| parent_in_tree(root, frame_id)) {
      return Some(parent);
    }
  }
  None
}

fn parent_in_tree(tree: &Value, frame_id: &str) -> Option<String> {
  let frame = tree.get("frame")?;
  if frame.get("id").and_then(Value::as_str) == Some(frame_id) {
    return frame.get("parentId").and_then(Value::as_str).map(str::to_owned);
  }
  tree
    .get("childFrames")
    .and_then(Value::as_array)?
    .iter()
    .find_map(|child| parent_in_tree(child, frame_id))
}

async fn iframe_selector(page: &CdpPage, backend_node_id: i64, frame_id: &str) -> Option<String> {
  let node = ResolvedPinNode {
    page: page.clone(),
    backend_node_id,
    frame_id: None,
    frame_path: Vec::new(),
    frame_offset: (0.0, 0.0),
  };
  if let Some(selector) =
    call_readonly_probe_on_node::<String>(&node, "iframe selector", "return uniqueSelector(this);").await
  {
    return Some(selector);
  }
  let described = page
    .send_cdp(&DescribeNode {
      backend_node_id: Some(backend_node_id),
      ..Default::default()
    })
    .await
    .ok()?;
  Some(iframe_descriptor_from_attrs(
    described.node.attributes.as_deref(),
    frame_id,
  ))
}

async fn content_origin(page: &CdpPage, backend_node_id: i64) -> Option<(f64, f64)> {
  let model = page
    .send_cdp(&GetBoxModel {
      backend_node: Some(backend_node_id),
      ..Default::default()
    })
    .await
    .ok()?
    .model;
  match (model.content.first(), model.content.get(1)) {
    (Some(&x), Some(&y)) if x.is_finite() && y.is_finite() => Some((x, y)),
    _ => None,
  }
}

/// Scroll offset of the session's root document. `DOM.getNodeForLocation` takes document
/// coordinates, while every caller here holds viewport ones.
async fn document_scroll(page: &CdpPage) -> (f64, f64) {
  let reply = page
    .transport()
    .send_command(
      page.primary_session_id(),
      "Runtime.evaluate",
      &json!({
        "expression": "[window.scrollX, window.scrollY]",
        "returnByValue": true,
        "throwOnSideEffect": true,
        "silent": true,
      }),
    )
    .await;
  let read = |index: usize| {
    reply
      .as_ref()
      .ok()
      .and_then(|val| val.get("result")?.get("value")?.get(index)?.as_f64())
      .filter(|v| v.is_finite())
      .unwrap_or(0.0)
  };
  (read(0), read(1))
}

/// Harvest a full [`PinTarget`] purely via CDP on the owning renderer session, for callers that
/// pass only `(x, y)` with no in-page HUD, plus the element's class list for merging into
/// Tier-2 [`super::types::CssProvenance`].
pub(crate) async fn harvest_pin_target_with_classes(node: &ResolvedPinNode) -> (PinTarget, Vec<String>) {
  let box_rect = fetch_border_box(node).await;
  let probe: Option<HarvestProbePayload> = call_readonly_probe_on_node(node, "harvest", HARVEST_PIN_TARGET_JS).await;

  if let Some(p) = probe {
    let rect = box_rect
      .or_else(|| p.rect.map(|r| offset_rect(r, node.frame_offset)))
      .unwrap_or_default();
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
      rect,
      is_fixed: p.is_fixed,
      region_children: Vec::new(),
    };
    return (target, p.classes);
  }

  // Fallback via DOM.describeNode when JS probe is unavailable.
  let mut target = PinTarget {
    frame_path: node.frame_path.clone(),
    rect: box_rect.unwrap_or_default(),
    ..PinTarget::default()
  };
  if let Ok(desc) = node
    .page
    .send_cdp(&DescribeNode {
      backend_node_id: Some(node.backend_node_id),
      ..Default::default()
    })
    .await
  {
    target.tag = desc.node.name.to_ascii_lowercase();
    let attrs = desc.node.attributes.as_deref();
    target.id = find_attr(attrs, "id").map(str::to_owned);
    target.test_id = find_attr(attrs, "data-testid").map(str::to_owned);
    target.role = find_attr(attrs, "role").map(str::to_owned);
    target.accessible_name = find_attr(attrs, "aria-label").map(str::to_owned);
  }
  (target, Vec::new())
}

/// Bounded read-only JS probe returning up to 5 top intersecting semantic child
/// summaries inside `rect` for remote [`super::types::AnnotationKind::Region`] pins.
pub(crate) async fn harvest_region_children(page: &Page, rect: ViewportRect) -> Vec<String> {
  if !rect.is_non_empty()
    || !rect.x.is_finite()
    || !rect.y.is_finite()
    || !rect.width.is_finite()
    || !rect.height.is_finite()
  {
    return Vec::new();
  }
  let Ok(cdp) = require_cdp_page(page) else {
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

  let reply = tokio::time::timeout(
    OUTER_CDP_PROBE_TIMEOUT,
    cdp.transport().send_command(
      cdp.primary_session_id(),
      "Runtime.evaluate",
      &json!({
        "expression": expression,
        "returnByValue": true,
        "throwOnSideEffect": true,
        "silent": true,
        "timeout": REGION_PROBE_TIMEOUT_MS,
      }),
    ),
  )
  .await;

  let Ok(Ok(val)) = reply else {
    return Vec::new();
  };
  let Some(items) = val.get("result").and_then(|r| r.get("value")).and_then(Value::as_array) else {
    return Vec::new();
  };

  items
    .iter()
    .filter_map(Value::as_str)
    .take(MAX_REGION_CHILDREN)
    .map(str::to_owned)
    .collect()
}

/// Resolve the [`CdpPage`] corresponding to `session_id` (main page or active OOPIF renderer).
pub(crate) fn page_for_pin_session(main_page: &CdpPage, session_id: Option<&str>) -> CdpPage {
  if session_id.is_none() || session_id == main_page.primary_session_id() {
    return main_page.clone();
  }
  for renderer in main_page.active_renderer_pages() {
    if renderer.primary_session_id() == session_id {
      return renderer;
    }
  }
  main_page.clone()
}

/// Build a compact frame selector descriptor from `DOM.describeNode` flat key/value attributes.
pub(crate) fn iframe_descriptor_from_attrs(attrs: Option<&[String]>, fallback_frame_id: &str) -> String {
  if let Some(id) = find_attr(attrs, "id") {
    return format!("iframe#{}", escape_css_ident(id));
  }
  if let Some(name) = find_attr(attrs, "name") {
    return format!("iframe[name={name:?}]");
  }
  if let Some(src) = find_attr(attrs, "src") {
    return format!("iframe[src={src:?}]");
  }
  format!("iframe[data-frame-id={fallback_frame_id:?}]")
}

/// Serialize `raw` as a CSS identifier (CSSOM `CSS.escape`).
fn escape_css_ident(raw: &str) -> String {
  let mut out = String::with_capacity(raw.len());
  for (i, ch) in raw.chars().enumerate() {
    let leading_digit = ch.is_ascii_digit() && (i == 0 || (i == 1 && raw.starts_with('-')));
    if ch.is_ascii_control() || leading_digit {
      let _ = write!(out, "\\{:x} ", u32::from(ch));
    } else if !ch.is_ascii() || ch.is_ascii_alphanumeric() || ch == '_' || (ch == '-' && raw.len() > 1) {
      out.push(ch);
    } else {
      out.push('\\');
      out.push(ch);
    }
  }
  out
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

/// Border box of `node` right now, in top-level viewport CSS pixels.
pub(crate) async fn fetch_border_box(node: &ResolvedPinNode) -> Option<ViewportRect> {
  let box_model = tokio::time::timeout(
    OUTER_CDP_PROBE_TIMEOUT,
    node.page.send_cdp(&GetBoxModel {
      backend_node: Some(node.backend_node_id),
      ..Default::default()
    }),
  )
  .await
  .ok()?
  .ok()?;

  quad_to_axis_aligned_rect(&box_model.model.border)
    .or_else(|| quad_to_axis_aligned_rect(&box_model.model.content))
    .map(|r| offset_rect(r, node.frame_offset))
}

async fn call_readonly_probe_on_node<T: for<'de> Deserialize<'de>>(
  node: &ResolvedPinNode,
  label: &str,
  body: &str,
) -> Option<T> {
  let resolved = tokio::time::timeout(
    OUTER_CDP_PROBE_TIMEOUT,
    node.page.send_cdp(&ResolveNode {
      backend_node_id: Some(node.backend_node_id),
      ..Default::default()
    }),
  )
  .await
  .ok()?
  .ok()?;

  let object_id = resolved.object.object_id?;
  let transport = node.page.transport();
  let sid = node.page.primary_session_id();

  let mut value = None;
  // Which DOM methods V8 takes for free of side effects differs between Chromium versions. The
  // probes only read, so the guard is a safety net to do without rather than lose the answer.
  for read_only in [true, false] {
    let reply = tokio::time::timeout(
      OUTER_CDP_PROBE_TIMEOUT,
      transport.send_command(
        sid,
        "Runtime.callFunctionOn",
        &json!({
          "objectId": object_id,
          "functionDeclaration": format!("function() {{{DOM_LIB_JS}{PROBE_LIB_JS}{body}}}"),
          "returnByValue": true,
          "throwOnSideEffect": read_only,
          "silent": true,
        }),
      ),
    )
    .await;
    let Ok(Ok(reply)) = reply else { break };
    let Some(reason) = probe_exception(&reply) else {
      value = reply.pointer("/result/value").cloned();
      break;
    };
    tracing::debug!(target: "ferridriver::annotate", probe = label, read_only, %reason, "page probe failed");
  }

  let _ = node.page.send_cdp(&ReleaseObject { object_id: &object_id }).await;
  serde_json::from_value(value.filter(|value| !value.is_null())?).ok()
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

fn find_attr<'a>(attrs: Option<&'a [String]>, key: &str) -> Option<&'a str> {
  let pairs = attrs?;
  pairs
    .chunks(2)
    .find(|pair| pair.first().map(String::as_str) == Some(key))
    .and_then(|pair| pair.get(1).map(String::as_str))
    .filter(|v| !v.is_empty())
}

#[expect(
  clippy::cast_possible_truncation,
  reason = "viewport CSS coordinates are clamped to i32 range before truncating to i64"
)]
fn f64_to_i64_round(v: f64) -> i64 {
  let clamped = v.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX));
  clamped as i64
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn iframe_descriptor_prefers_id_then_name_then_src_then_frame_id() {
    let attrs_id = vec![
      "src".to_owned(),
      "https://embed.example/app".to_owned(),
      "id".to_owned(),
      "checkout-frame".to_owned(),
    ];
    assert_eq!(
      iframe_descriptor_from_attrs(Some(&attrs_id), "frame-1"),
      "iframe#checkout-frame"
    );

    let attrs_name = vec!["name".to_owned(), "payment".to_owned()];
    assert_eq!(
      iframe_descriptor_from_attrs(Some(&attrs_name), "frame-1"),
      "iframe[name=\"payment\"]"
    );

    let attrs_src = vec!["src".to_owned(), "https://embed.example/app".to_owned()];
    assert_eq!(
      iframe_descriptor_from_attrs(Some(&attrs_src), "frame-1"),
      "iframe[src=\"https://embed.example/app\"]"
    );

    assert_eq!(
      iframe_descriptor_from_attrs(None, "frame-9"),
      "iframe[data-frame-id=\"frame-9\"]"
    );
  }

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

  #[test]
  fn iframe_descriptor_escapes_ids_that_are_not_identifiers() {
    for (id, selector) in [
      ("1:low", "iframe#\\31 \\:low"),
      (":r1:", "iframe#\\:r1\\:"),
      ("-2", "iframe#-\\32 "),
      ("caf\u{e9}_a-b", "iframe#caf\u{e9}_a-b"),
    ] {
      let attrs = ["id".to_owned(), id.to_owned()];
      assert_eq!(iframe_descriptor_from_attrs(Some(&attrs), "f"), selector);
    }
  }
}
