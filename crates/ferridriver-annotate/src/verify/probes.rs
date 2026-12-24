//! What verification runs in the page, and what comes back.

use std::time::Duration;

use ferridriver::error::Result;
use ferridriver::page::Page;
use serde::{Deserialize, Serialize};

use super::guardrails::is_contrast_failed;
use super::look::CHANGE_POLL_INTERVAL;
use crate::resolver::compute_wcag_contrast_ratio;
use crate::types::{GuardrailKind, ViewportRect};

/// Page-side settle script: waits for pending `<img>` loads, `document.fonts.ready`,
/// finite running Web Animations, and 3 `requestAnimationFrame` cycles, bounded by
/// `timeoutMs`.
const SETTLE_FOR_VERIFY_JS: &str = r"
(async (timeoutMs) => {
  try {
    const budget = Math.max(100, Number(timeoutMs) || 3000);
    const deadline = Date.now() + budget;
    const remaining = () => Math.max(0, deadline - Date.now());
    const sleep = (ms) => new Promise(resolve => setTimeout(resolve, ms));

    const imgs = Array.from(document.images || []).filter(i => !i.complete);
    if (imgs.length && remaining() > 0) {
      const allImgs = Promise.all(imgs.map(img => new Promise(resolve => {
        if (img.complete) return resolve();
        img.addEventListener('load', resolve, { once: true });
        img.addEventListener('error', resolve, { once: true });
      })));
      await Promise.race([allImgs, sleep(Math.min(remaining(), 1500))]);
    }

    if (document.fonts && document.fonts.ready && remaining() > 0) {
      await Promise.race([document.fonts.ready, sleep(Math.min(remaining(), 500))]);
    }

    if (typeof document.getAnimations === 'function' && remaining() > 0) {
      const finite = document.getAnimations().filter(a => {
        try {
          if (a.playState !== 'running') return false;
          const timing = a.effect && a.effect.getTiming ? a.effect.getTiming() : null;
          return !timing || timing.iterations !== Infinity;
        } catch (_) {
          return false;
        }
      });
      if (finite.length) {
        await Promise.race([
          Promise.allSettled(finite.map(a => a.finished)),
          sleep(Math.min(remaining(), 1000)),
        ]);
      }
    }

    for (let i = 0; i < 3; i++) {
      if (remaining() === 0) break;
      await new Promise(resolve => requestAnimationFrame(() => resolve()));
    }
    await sleep(0);
  } catch (_) {}
})
";

/// Element-level inspection script executed against a re-located element.
///
/// `outcome` says whether the match is the pinned element. A positional selector
/// (`li:nth-of-type(2)`) keeps matching after its element is deleted or moved, so the match is
/// checked against the content its siblings had at capture.
pub(super) const INSPECT_ELEMENT_JS: &str = r"
  const norm = (s) => String(s || '').replace(/\s+/g, ' ').trim();
  const hash = (s) => {
    let h = 0x811c9dc5;
    for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 0x01000193);
    return h >>> 0;
  };
  // Normalised text, reading no more of a huge subtree than `limit` asks for.
  const textOf = (root, limit) => {
    let out = '';
    let node = firstChildOf(root);
    for (let seen = 0; node && out.length < limit && seen < 20000; seen++) {
      if (node.nodeType === 3) out += node.nodeValue.slice(0, limit);
      if (firstChildOf(node) && node.nodeName !== 'SCRIPT' && node.nodeName !== 'STYLE') {
        node = firstChildOf(node);
        continue;
      }
      while (node !== root && !nextSiblingOf(node)) node = parentNodeOf(node);
      node = node === root ? null : nextSiblingOf(node);
    }
    return norm(out.slice(0, limit));
  };
  const authored = ['href', 'src', 'srcset', 'alt', 'title', 'placeholder', 'type', 'name', 'value', 'aria-label', 'role'];
  const identity = (node) => hash([
    textOf(node, 1000),
    ...authored.map((a) => (node.getAttribute(a) || '').slice(0, 1000)),
  ].join('\u0001'));

  const MAX_PEERS = 5000;
  const COMPLETE_PEERS = 200;
  const peersOf = (node) => {
    const peers = [];
    const parent = parentNodeOf(node);
    for (let n = parent ? firstChildOf(parent) : node; n; n = parent && nextSiblingOf(n)) {
      if (n.tagName === node.tagName) peers.push(n);
      if (peers.length > MAX_PEERS) return [node];
    }
    return peers;
  };
  let outcome = 'same';
  if (!el.isConnected) {
    // Replaced between finding it and looking at it.
    outcome = 'gone';
  } else if (arg.tag && el.tagName.toLowerCase() !== arg.tag && arg.positional) {
    outcome = 'gone';
  } else if (arg.positional && arg.baseline && arg.baseline.siblings.length > 0) {
    const before = arg.baseline.siblings;
    const own = arg.baseline.identity;
    const peers = peersOf(el);
    const now = peers.map(identity);
    const twins = before.filter((h) => h === own).length;
    const hits = now.filter((h) => h === own).length;
    if (identity(el) === own) {
      if (twins > 1 && before.length <= COMPLETE_PEERS && now.length < before.length) outcome = 'ambiguous';
    } else if (hits === 1 && twins === 1) {
      el = peers[now.indexOf(own)];
      outcome = 'moved';
    } else if (hits > 1) {
      outcome = 'ambiguous';
    } else if (before.indexOf(identity(el)) !== -1) {
      outcome = 'gone';
    }
  } else if (arg.positional && !arg.baseline && arg.text) {
    const text = norm(arg.text);
    const now = textOf(el, 4000);
    if (now !== text && (now.length >= 4000 || norm(el.innerText) !== text)) outcome = 'ambiguous';
  }

  const r = el.getBoundingClientRect();
  const cs = window.getComputedStyle(el);
  const toKebab = (k) => k.replace(/[A-Z]/g, (m) => '-' + m.toLowerCase());
  const computed = [];
  for (const key of arg.styleKeys) {
    let val = cs.getPropertyValue(toKebab(key));
    if (!val && key in cs) {
      val = String(cs[key] ?? '');
    }
    computed.push([key, (val || '').trim()]);
  }
  const styled = [
    'display', 'position', 'visibility', 'opacity', 'z-index', 'overflow-x', 'overflow-y', 'cursor',
    'color', 'background-color', 'background-image', 'box-shadow', 'text-shadow', 'filter', 'object-fit',
    'font-family', 'font-size', 'font-weight', 'font-style', 'line-height', 'letter-spacing', 'text-align',
    'text-decoration-line', 'text-transform', 'white-space', 'text-overflow',
    'flex-direction', 'flex-wrap', 'align-items', 'align-self', 'justify-content', 'row-gap', 'column-gap',
    'padding-top', 'padding-right', 'padding-bottom', 'padding-left', 'margin-top', 'margin-bottom',
    ...['top', 'right', 'bottom', 'left'].flatMap((s) => ['width', 'style', 'color'].map((p) => 'border-' + s + '-' + p)),
    'border-top-left-radius', 'border-top-right-radius', 'border-bottom-right-radius', 'border-bottom-left-radius',
    'outline-style', 'outline-width', 'outline-color',
  ];
  const longText = textOf(el, 50000);
  const edited = arg.edits.map((property) => {
    if (property !== 'text') {
      const value = cs.getPropertyValue(property).trim();
      return [value, value];
    }
    const own = [];
    for (let n = firstChildOf(el); n; n = nextSiblingOf(n)) if (n.nodeType === 3) own.push(n.nodeValue);
    return [norm(own.join(' ')), longText];
  });

  const ox = cs.overflowX || '';
  const oy = cs.overflowY || '';
  const clippedX = el.clientWidth > 0 && el.scrollWidth > el.clientWidth + 1 && (ox === 'hidden' || ox === 'clip');
  const clippedY = el.clientHeight > 0 && el.scrollHeight > el.clientHeight + 1 && (oy === 'hidden' || oy === 'clip');

  // Content laid out past the element's box and over what is beside it. What is positioned is
  // meant to float over things: menus, badges, tooltips.
  const boxes = (node) => [node, parentElementOf(node)].filter(Boolean)
    .flatMap((n) => [n.previousElementSibling, n.nextElementSibling]).filter(Boolean)
    .map((n) => n.getBoundingClientRect());
  const beside = boxes(el);
  const spills = oy !== 'hidden' && oy !== 'clip' && oy !== 'auto' && oy !== 'scroll'
    && [...el.querySelectorAll('*')].slice(0, 400).some((node) => {
      const b = node.getBoundingClientRect();
      if (b.width < 1 || b.height < 1) return false;
      if (b.bottom <= r.bottom + 4 && b.right <= r.right + 4 && b.top >= r.top - 4 && b.left >= r.left - 4) return false;
      for (let n = node; n && n !== el; n = parentElementOf(n)) {
        const s = getComputedStyle(n);
        if (s.position === 'absolute' || s.position === 'fixed' || s.visibility === 'hidden' || s.opacity === '0') return false;
      }
      return beside.some((o) => Math.min(b.right, o.right) - Math.max(b.left, o.left) > 4
        && Math.min(b.bottom, o.bottom) - Math.max(b.top, o.top) > 4);
    });

  const parent = parentElementOf(el);
  const pr = parent ? parent.getBoundingClientRect() : { x: 0, y: 0 };
  // The colors of a container say nothing about the text its descendants render.
  let ownText = false;
  for (let n = firstChildOf(el); n && !ownText; n = nextSiblingOf(n)) {
    ownText = n.nodeType === 3 && /\S/.test(n.nodeValue);
  }

  // All siblings, or in a long list the ones around the element.
  const peers = peersOf(el);
  const at = Math.max(0, peers.indexOf(el) - COMPLETE_PEERS / 2);
  const nearby = peers.length <= COMPLETE_PEERS ? peers : peers.slice(at, at + COMPLETE_PEERS + 1);

  return {
    outcome,
    rect: { x: r.x, y: r.y, width: r.width, height: r.height },
    offset: [r.x - pr.x + (parent ? parent.scrollLeft : 0), r.y - pr.y + (parent ? parent.scrollTop : 0)],
    identity: identity(el),
    siblings: nearby.map(identity),
    // Text past what `identity` reads rides along here.
    style: hash(styled.map((p) => cs.getPropertyValue(p)).join('\u0001') + longText),
    edited,
    computed,
    layout: [(clippedX || clippedY) && 'element_clipped', spills && 'content_spills'].filter(Boolean),
    hovered: el.matches(':hover'),
    docHorizontalOverflow: document.documentElement.scrollWidth > window.innerWidth + 1,
    fgColor: ownText ? cs.color : null,
    backdrop: backdropColors(el),
    text: (longText.length > 4000 ? longText : norm(el.innerText || el.textContent)).slice(0, 2000),
    fontSizePx: parseFloat(cs.fontSize) || 16,
    fontWeight: parseInt(cs.fontWeight, 10) || (cs.fontWeight === 'bold' ? 700 : 400),
  };
";
pub(super) const READ_PAGE_STATE_JS: &str = r"() => ({
  scrollX: window.scrollX,
  scrollY: window.scrollY,
  viewportWidth: window.innerWidth,
  viewportHeight: window.innerHeight,
  documentOriginMs: performance.timeOrigin,
  now: Date.now(),
  horizontalOverflow: document.documentElement.scrollWidth > window.innerWidth + 1,
})";
const SCROLL_TO_JS: &str = r"([x, y]) => new Promise((resolve) => {
  window.scrollTo({ left: x, top: y, behavior: 'instant' });
  requestAnimationFrame(() => resolve());
})";
const WAIT_ONE_FRAME_JS: &str = r"() => new Promise(resolve => requestAnimationFrame(() => resolve()))";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InspectArg<'a> {
  pub(super) style_keys: Vec<&'a str>,
  pub(super) tag: &'a str,
  pub(super) text: Option<&'a str>,
  pub(super) edits: Vec<&'a str>,
  pub(super) positional: bool,
  pub(super) baseline: Option<InspectBaseline<'a>>,
}

#[derive(Debug, Serialize)]
pub(super) struct InspectBaseline<'a> {
  pub(super) identity: u32,
  pub(super) siblings: &'a [u32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum MatchOutcome {
  Same,
  Moved,
  Gone,
  Ambiguous,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ElementInspection {
  pub(super) outcome: MatchOutcome,
  pub(super) rect: ViewportRect,
  pub(super) offset: (f64, f64),
  pub(super) identity: u32,
  pub(super) siblings: Vec<u32>,
  pub(super) style: u32,
  pub(super) computed: Vec<(String, String)>,
  /// Current value of each edited property, in the order asked. For `text`, the element's own
  /// text and all of its text.
  pub(super) edited: Vec<(String, String)>,
  /// What is wrong with how its content fits it.
  layout: Vec<GuardrailKind>,
  pub(super) hovered: bool,
  doc_horizontal_overflow: bool,
  /// Text color, when the element renders text of its own.
  fg_color: Option<String>,
  backdrop: Option<Vec<String>>,
  pub(super) text: String,
  font_size_px: f64,
  font_weight: u32,
}

impl ElementInspection {
  pub(super) fn contrast_ratio(&self) -> Option<f64> {
    compute_wcag_contrast_ratio(self.fg_color.as_deref()?, self.backdrop.as_deref()?)
  }

  pub(super) fn tripped(&self) -> Vec<GuardrailKind> {
    let contrast_failed = is_contrast_failed(
      self.fg_color.is_some(),
      self.contrast_ratio(),
      self.font_size_px,
      self.font_weight,
    );
    [
      (self.doc_horizontal_overflow, GuardrailKind::HorizontalOverflow),
      (!self.rect.is_non_empty(), GuardrailKind::ZeroSize),
      (contrast_failed, GuardrailKind::ContrastFailed),
    ]
    .into_iter()
    .filter_map(|(tripped, kind)| tripped.then_some(kind))
    .chain(self.layout.iter().copied())
    .collect()
  }
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PageState {
  pub(super) scroll_x: f64,
  pub(super) scroll_y: f64,
  pub(super) viewport_width: f64,
  pub(super) viewport_height: f64,
  pub(super) document_origin_ms: f64,
  pub(super) now: f64,
  pub(super) horizontal_overflow: bool,
}

impl PageState {
  pub(super) fn viewport(&self) -> (f64, f64) {
    (self.viewport_width, self.viewport_height)
  }
}

/// The page's scroll position and viewport. Retried, because a hot reload may be swapping the
/// document at any moment.
pub(super) async fn read_page_state(page: &Page) -> Result<PageState> {
  let mut attempts = 0;
  loop {
    match page.evaluate(READ_PAGE_STATE_JS).await {
      Err(_) if attempts < 20 && !page.is_closed() => {
        attempts += 1;
        tokio::time::sleep(CHANGE_POLL_INTERVAL).await;
      },
      result => return result,
    }
  }
}

pub(super) async fn settle_page(page: &Page, settle_timeout_ms: u64) {
  let bounded_ms = settle_timeout_ms.max(100);
  if let Ok(arg) = ferridriver::protocol::serializers::argument_from_serde(&bounded_ms) {
    let wall_limit = Duration::from_millis(bounded_ms.saturating_add(500));
    let _ = tokio::time::timeout(
      wall_limit,
      page.evaluate_serialized(SETTLE_FOR_VERIFY_JS, arg, Some(true)),
    )
    .await;
  }
}

pub(super) async fn scroll_to(page: &Page, position: (f64, f64)) {
  if let Ok(arg) = ferridriver::protocol::serializers::argument_from_serde(&position)
    && let Err(error) = page.evaluate_serialized(SCROLL_TO_JS, arg, Some(true)).await
  {
    tracing::debug!(target: "ferridriver::annotate::verify", %error, "could not restore the capture scroll position");
  }
}

pub(super) async fn wait_one_frame(page: &Page) -> Result<()> {
  page
    .evaluate_serialized(
      WAIT_ONE_FRAME_JS,
      ferridriver::protocol::SerializedArgument::default(),
      Some(true),
    )
    .await
    .map(|_| ())
}
