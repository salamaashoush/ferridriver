//! Mode C closed-loop visual verification for live UI annotations.
//!
//! After an agent edits source code in response to an [`AnnotationBatch`],
//! [`verify_batch`] settles the page, replays any recorded `Alt`-passthrough
//! steps, re-locates each pin and answers three separate questions about it:
//! was it found again, did anything about it change since it was dropped, and did a
//! guardrail regress. It composites a side-by-side `Before | After` PNG, and optionally
//! graduates a runnable regression check (`ferridriver-script` + Gherkin BDD).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use ferridriver::error::{FerriError, Result};
use ferridriver::events::{ListenerId, PageEvent};
use ferridriver::locator::Locator;
use ferridriver::observed::ObservedFilter;
use ferridriver::page::Page;
use ferridriver_codegen::emitter::{CodeEmitter as _, GherkinEmitter, TypeScriptPlainEmitter};

use super::composite;
use super::flow::{self, DifferenceKind, Flow, FlowReplay, FlowStep, Ground};
use super::location::DOM_LIB_JS;
use super::resolver::{BACKDROP_LIB_JS, aria_role, compute_wcag_contrast_ratio, parse_css_color};
use super::types::{
  Annotation, AnnotationBatch, AnnotationIntent, AnnotationKind, EditCheck, ElementBaseline, GeometryDelta,
  GraduatedCheck, GuardrailKind, GuardrailReport, PinBaseline, PinEdit, PinTarget, PinVerifyResult, PinVerifyStatus,
  StyleDelta, VerifyOptions, VerifyReport, ViewportRect,
};

/// Mobile viewport dimensions used when [`VerifyOptions::check_mobile_overflow`] is enabled.
const MOBILE_VIEWPORT_WIDTH: i64 = 390;
const MOBILE_VIEWPORT_HEIGHT: i64 = 844;

/// Interval between looks at a pin that has not changed yet.
const CHANGE_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// How long an element that is meant to go must stay gone, since a hot update may remount it.
const REMOUNT_GRACE: Duration = Duration::from_millis(500);

/// Size and position differences below this are layout rounding.
const GEOMETRY_EPSILON_PX: f64 = 0.5;

/// [`PinEdit::property`] naming the element's text rather than a CSS property.
const TEXT_EDIT: &str = "text";

/// Longest computed value repeated in a report.
const MAX_REPORTED_VALUE_CHARS: usize = 200;

/// Changed-pixel percentage below which a region counts as unchanged.
const PIXEL_CHANGE_MIN_PERCENT: f64 = 0.05;

/// Attributes that carry a test id, in the order pins look for one.
const TEST_ID_ATTRS: [&str; 5] = ["data-testid", "data-test-id", "data-test", "data-cy", "data-qa"];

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
const INSPECT_ELEMENT_JS: &str = r"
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

/// Position of an iframe's own viewport within its parent document.
const FRAME_ORIGIN_JS: &str = r"(el) => {
  const r = el.getBoundingClientRect();
  const cs = getComputedStyle(el);
  return [r.x + el.clientLeft + (parseFloat(cs.paddingLeft) || 0), r.y + el.clientTop + (parseFloat(cs.paddingTop) || 0)];
}";

const CHECK_DOC_OVERFLOW_JS: &str = r"() => document.documentElement.scrollWidth > window.innerWidth + 1";
const READ_PAGE_STATE_JS: &str = r"() => ({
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
struct InspectArg<'a> {
  style_keys: Vec<&'a str>,
  tag: &'a str,
  text: Option<&'a str>,
  edits: Vec<&'a str>,
  positional: bool,
  baseline: Option<InspectBaseline<'a>>,
}

#[derive(Debug, Serialize)]
struct InspectBaseline<'a> {
  identity: u32,
  siblings: &'a [u32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum MatchOutcome {
  Same,
  Moved,
  Gone,
  Ambiguous,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ElementInspection {
  outcome: MatchOutcome,
  rect: ViewportRect,
  offset: (f64, f64),
  identity: u32,
  siblings: Vec<u32>,
  style: u32,
  computed: Vec<(String, String)>,
  /// Current value of each edited property, in the order asked. For `text`, the element's own
  /// text and all of its text.
  edited: Vec<(String, String)>,
  /// What is wrong with how its content fits it.
  layout: Vec<GuardrailKind>,
  hovered: bool,
  doc_horizontal_overflow: bool,
  /// Text color, when the element renders text of its own.
  fg_color: Option<String>,
  backdrop: Option<Vec<String>>,
  text: String,
  font_size_px: f64,
  font_weight: u32,
}

impl ElementInspection {
  fn contrast_ratio(&self) -> Option<f64> {
    compute_wcag_contrast_ratio(self.fg_color.as_deref()?, self.backdrop.as_deref()?)
  }

  fn tripped(&self) -> Vec<GuardrailKind> {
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
struct PageState {
  scroll_x: f64,
  scroll_y: f64,
  viewport_width: f64,
  viewport_height: f64,
  document_origin_ms: f64,
  now: f64,
  horizontal_overflow: bool,
}

impl PageState {
  fn viewport(&self) -> (f64, f64) {
    (self.viewport_width, self.viewport_height)
  }
}

struct Located {
  strategy: &'static str,
  info: ElementInspection,
  /// The inspected rect in top-level viewport coordinates.
  rect: ViewportRect,
}

enum RelocateOutcome {
  Unique(Box<Located>),
  Ambiguous,
  Removed,
  Failed(String),
}

/// The page a pin was dropped on, when the pin records one.
fn pin_page_url(pin: &Annotation) -> Option<&str> {
  pin.page_url.as_deref()
}

/// The clean screenshot a pin's rect refers to.
fn pin_before_png<'a>(pin: &'a Annotation, batch: &'a AnnotationBatch) -> Option<&'a Path> {
  pin.before_clean_path.as_deref().or(batch.before_clean_path.as_deref())
}

/// Whether two URLs name the same document. The fragment only counts when it is a client-side
/// route.
fn same_document_url(a: &str, b: &str) -> bool {
  fn document(url: &str) -> &str {
    match url.split_once('#') {
      Some((base, fragment)) if !fragment.starts_with('/') && !fragment.starts_with('!') => base,
      _ => url,
    }
  }
  document(a) == document(b)
}

/// One element a pin is about, with what it was captured as.
#[derive(Clone, Copy)]
struct Subject<'a> {
  target: &'a PinTarget,
  baseline: Option<&'a PinBaseline>,
  before_styles: &'a [(String, String)],
  edits: &'a [PinEdit],
  /// Whether the request is to change its text, so different text does not mean another element.
  rewords: bool,
}

impl<'a> Subject<'a> {
  fn main(pin: &'a Annotation) -> Self {
    Self {
      target: &pin.target,
      baseline: pin.baseline.as_ref(),
      before_styles: pin.css.as_ref().map_or(&[], |css| css.computed.as_slice()),
      edits: &pin.edits,
      rewords: pin.intent == AnnotationIntent::Copy || pin.edits.iter().any(|edit| edit.property == TEXT_EDIT),
    }
  }

  fn related(pin: &'a Annotation) -> impl Iterator<Item = Self> {
    pin.related.iter().map(|related| Self {
      target: &related.target,
      baseline: related.baseline.as_ref(),
      before_styles: related.css.as_ref().map_or(&[], |css| css.computed.as_slice()),
      edits: &[],
      rewords: pin.intent == AnnotationIntent::Copy,
    })
  }

  fn element(&self) -> Option<&'a ElementBaseline> {
    self.baseline.and_then(|baseline| baseline.element.as_ref())
  }

  /// Guardrails `located` trips now that it did not trip at capture.
  fn newly_tripped(&self, located: &Located) -> Vec<GuardrailKind> {
    let page_overflowed = self.baseline.is_some_and(|before| before.horizontal_overflow);
    let mut tripped = located.info.tripped();
    tripped.retain(|kind| {
      !(self.element().is_some_and(|before| before.tripped.contains(kind))
        || (page_overflowed && *kind == GuardrailKind::HorizontalOverflow))
    });
    tripped
  }
}

/// The page's scroll position and viewport. Retried, because a hot reload may be swapping the
/// document at any moment.
async fn read_page_state(page: &Arc<Page>) -> Result<PageState> {
  let mut attempts = 0;
  loop {
    match page.eval(READ_PAGE_STATE_JS).await {
      Err(_) if attempts < 20 && !page.is_closed() => {
        attempts += 1;
        tokio::time::sleep(CHANGE_POLL_INTERVAL).await;
      },
      result => return result,
    }
  }
}

/// Record what `target` looks like right after its pin was dropped. [`verify_batch`] compares
/// against it, so call this before the page can move on.
pub(crate) async fn capture_pin_baseline(page: &Arc<Page>, target: &PinTarget) -> Option<PinBaseline> {
  let state = read_page_state(page).await.ok()?;
  let subject = Subject {
    target,
    baseline: None,
    before_styles: &[],
    edits: &[],
    rewords: false,
  };
  let element = match relocate(page, &subject).await {
    RelocateOutcome::Unique(located) => {
      let tripped = located.info.tripped();
      Some(ElementBaseline {
        identity: located.info.identity,
        siblings: located.info.siblings,
        style: located.info.style,
        offset_x: located.info.offset.0,
        offset_y: located.info.offset.1,
        width: located.info.rect.width,
        height: located.info.rect.height,
        hovered: located.info.hovered,
        tripped,
      })
    },
    RelocateOutcome::Ambiguous | RelocateOutcome::Removed | RelocateOutcome::Failed(_) => None,
  };
  let mut known_errors: Vec<u32> = document_errors(page).iter().map(|error| error.signature).collect();
  known_errors.sort_unstable();
  known_errors.dedup();
  Some(PinBaseline {
    document_origin_ms: state.document_origin_ms,
    scroll_x: state.scroll_x,
    scroll_y: state.scroll_y,
    viewport_width: state.viewport_width,
    viewport_height: state.viewport_height,
    horizontal_overflow: state.horizontal_overflow,
    known_errors,
    element,
  })
}

/// Run Mode C closed-loop visual verification on `batch` against the live `page`.
///
/// # Errors
///
/// Returns an error if the page cannot be read, if taking the post-edit verification screenshot
/// or writing verification artifacts to `options.artifact_dir` fails, or if a requested mobile
/// overflow check cannot run.
pub async fn verify_batch(page: &Arc<Page>, batch: &AnnotationBatch, options: &VerifyOptions) -> Result<VerifyReport> {
  let initial = read_page_state(page).await?;
  let errors = ErrorWatch::start(page, initial.now);
  let deadline = Instant::now() + Duration::from_millis(options.settle_timeout_ms.max(100));
  settle_page(page, options.settle_timeout_ms).await;
  let verified_at_ms = now_epoch_ms();

  let mut looks: Vec<Option<PinLook>> = Vec::with_capacity(batch.pins.len());
  let mut redone: Option<&[FlowStep]> = None;
  let mut shared_after: Option<Vec<u8>> = None;

  let mut replays: Vec<Option<Result<FlowReplay>>> = Vec::with_capacity(batch.pins.len());
  for pin in &batch.pins {
    if let Some(flow) = pin.flow.as_ref().filter(|_| pin.kind == AnnotationKind::Flow) {
      looks.push(None);
      replays.push(Some(Box::pin(replay_apart(page, flow, options.replay_anywhere)).await));
      continue;
    }
    replays.push(None);
    if pin_page_url(pin).is_some_and(|url| !same_document_url(url, &page.url())) {
      looks.push(None);
      continue;
    }
    let mut document = read_page_state(page).await?.document_origin_ms;
    let steps = pin.flow.as_deref().map(|flow| flow.steps.as_slice());
    if steps.is_some() && redone != steps && is_new_document(pin, document) {
      Box::pin(redo_steps(page, pin, options.replay_anywhere)).await;
      redone = steps;
    }

    let before_path = pin_before_png(pin, batch);
    let before_png = read_png(before_path).await;
    let mut look = Box::pin(watch_pin(
      page,
      pin,
      batch,
      before_png.as_deref(),
      &mut document,
      deadline,
      options.replay_anywhere,
    ))
    .await;
    if let Some(before_png) = before_png {
      let after_png = compare_pixels(page, pin, batch, &before_png, &mut look).await?;
      if before_path == batch.before_clean_path.as_deref() {
        shared_after = Some(after_png);
      }
    }
    looks.push(Some(look));
  }

  // One more round trip, so errors raised while replaying have been delivered.
  let current = read_page_state(page).await?;
  let recent_errors = errors.finish();
  let document_errors = document_errors(page);

  let before_after = compose_before_after(batch, &looks, shared_after, &current).await;
  let mut pin_results: Vec<PinVerifyResult> = batch
    .pins
    .iter()
    .zip(looks)
    .zip(replays)
    .map(|((pin, look), replay)| {
      if let Some(replay) = replay {
        return judge_flow(pin, replay);
      }
      let errors = new_errors(pin, &current, &recent_errors, &document_errors);
      judge_pin(pin, look, &current, errors)
    })
    .collect();

  scroll_to(page, (initial.scroll_x, initial.scroll_y)).await;
  let mobile_horizontal_overflow = if options.check_mobile_overflow {
    let overflow = check_mobile_overflow(page).await?;
    apply_mobile_overflow(&mut pin_results, overflow);
    Some(overflow)
  } else {
    None
  };
  let batch_guardrails = build_batch_guardrails(&pin_results, &current, mobile_horizontal_overflow);
  let passed = batch_guardrails.passed()
    && batch
      .pins
      .iter()
      .zip(&pin_results)
      .all(|(pin, result)| pin_passed(pin, result));

  let saved = match (before_after, &options.artifact_dir) {
    (Some(composite), Some(dir)) => {
      let png = composite.render(&build_diff_header_label(batch, &pin_results, passed))?;
      Some(save_before_after(dir, verified_at_ms, &png).await?)
    },
    _ => None,
  };
  let (before_after_path, before_after_uri) = saved.unzip();

  let graduated = options.graduate.then(|| generate_graduated_check(batch, &pin_results));

  Ok(VerifyReport {
    batch_id: batch.id.clone(),
    passed,
    verified_at_ms,
    pins: pin_results,
    guardrails: batch_guardrails,
    before_after_path,
    before_after_uri,
    graduated,
  })
}

/// Whether the page was loaded again since the pin was dropped.
fn is_new_document(pin: &Annotation, document: f64) -> bool {
  let dropped_in = pin.baseline.as_ref().map(|baseline| baseline.document_origin_ms);
  dropped_in.is_some_and(|dropped_in| (dropped_in - document).abs() > 1.0)
}

/// Compare the page with the screenshot of the drop, if they show the same part of it, and answer
/// the new one.
async fn compare_pixels(
  page: &Arc<Page>,
  pin: &Annotation,
  batch: &AnnotationBatch,
  before_png: &[u8],
  look: &mut PinLook,
) -> Result<Vec<u8>> {
  let after_png = page.screenshot().await?;
  let state = read_page_state(page).await?;
  if same_view(pin.baseline.as_ref(), batch, &state)
    && let Some(frames) = composite::FramePair::decode(before_png, &after_png, state.viewport())?
  {
    look.compare_pixels(pin, &frames);
  }
  Ok(after_png)
}

async fn read_png(path: Option<&Path>) -> Option<Vec<u8>> {
  tokio::fs::read(path?).await.ok()
}

async fn save_before_after(dir: &Path, verified_at_ms: u64, png: &[u8]) -> Result<(PathBuf, String)> {
  tokio::fs::create_dir_all(dir).await?;
  let name = format!("verify-{verified_at_ms}.png");
  let path = dir.join(&name);
  tokio::fs::write(&path, png).await?;
  Ok((path, format!("artifact://{name}")))
}

/// What one element of a pin looked like.
enum ElementCheck {
  Found {
    located: Box<Located>,
    evidence: Evidence,
    pixel_diff: Option<f64>,
    /// Whether pixels within the element's own boxes differ.
    repainted: bool,
  },
  Removed,
  Ambiguous(String),
}

impl ElementCheck {
  fn located(&self) -> Option<&Located> {
    match self {
      Self::Found { located, .. } => Some(located),
      Self::Removed | Self::Ambiguous(_) => None,
    }
  }

  fn changed(&self) -> bool {
    match self {
      Self::Found {
        evidence, repainted, ..
      } => evidence.changed || *repainted,
      Self::Removed => true,
      Self::Ambiguous(_) => false,
    }
  }
}

fn shows_change(percent: f64) -> bool {
  percent >= PIXEL_CHANGE_MIN_PERCENT
}

/// What one look at a pin found, before the errors of the whole run are known.
struct PinLook {
  /// `None` for a region pin, which marks an area rather than an element.
  target: Option<ElementCheck>,
  region_diff: Option<f64>,
  related: Vec<ElementCheck>,
  edits: Vec<EditCheck>,
}

impl PinLook {
  fn elements(&self) -> impl Iterator<Item = &ElementCheck> {
    self.target.iter().chain(&self.related)
  }

  fn rects(&self) -> impl Iterator<Item = ViewportRect> {
    self.elements().filter_map(ElementCheck::located).map(|l| l.rect)
  }

  fn changed(&self) -> bool {
    self.region_diff.is_some_and(shows_change)
      || self.elements().any(ElementCheck::changed)
      || self.edits.iter().any(|edit| edit.met)
  }

  /// Whether the pin shows what its note asks for, so that waiting longer cannot help.
  fn is_answer(&self, pin: &Annotation, asks_for_removal: bool) -> bool {
    if asks_for_removal {
      return self.elements().all(|element| matches!(element, ElementCheck::Removed));
    }
    // An element that turned up without a size is still being rendered.
    let main = self.target.is_some().then(|| Subject::main(pin));
    main
      .into_iter()
      .chain(Subject::related(pin))
      .zip(self.elements())
      .all(|(subject, element)| {
        element
          .located()
          .is_some_and(|located| !subject.newly_tripped(located).contains(&GuardrailKind::ZeroSize))
      })
      && (pin.intent == AnnotationIntent::Question
        || if self.edits.is_empty() {
          self.changed()
        } else {
          self.edits.iter().all(|edit| edit.met)
        })
  }

  fn compare_pixels(&mut self, pin: &Annotation, frames: &composite::FramePair) {
    if pin.kind == AnnotationKind::Region {
      self.region_diff = frames.changed_percent(pin.target.rect, 0.0);
    }
    let related = pin.related.iter().map(|related| related.target.rect);
    for (check, before) in self
      .target
      .iter_mut()
      .map(|check| (check, pin.target.rect))
      .chain(self.related.iter_mut().zip(related))
    {
      if let ElementCheck::Found {
        located,
        pixel_diff,
        repainted,
        ..
      } = check
        && let Some(region) = union_rects([before, located.rect].into_iter())
      {
        *pixel_diff = frames.changed_percent(region, composite::DIFF_PADDING_CSS_PX);
        // The margin may show a neighbour's change, which says nothing about this element.
        *repainted = frames.changed_percent(region, 0.0).is_some_and(shows_change);
      }
    }
  }
}

/// Differences between a re-located element and its capture, other than pixels.
struct Evidence {
  geometry: GeometryDelta,
  styles: Vec<StyleDelta>,
  changed: bool,
}

/// Whether the page shows the same scroll position and viewport an element was captured in, so
/// that viewport coordinates and screenshots line up.
fn same_view(baseline: Option<&PinBaseline>, batch: &AnnotationBatch, state: &PageState) -> bool {
  let close = |a: f64, b: f64| (a - b).abs() <= 1.0;
  match baseline {
    Some(baseline) => {
      close(baseline.viewport_width, state.viewport_width)
        && close(baseline.viewport_height, state.viewport_height)
        && close(baseline.scroll_x, state.scroll_x)
        && close(baseline.scroll_y, state.scroll_y)
    },
    None => close(batch.viewport_width, state.viewport_width) && close(batch.viewport_height, state.viewport_height),
  }
}

/// Look at a pin until it shows what was asked for or `deadline` passes. An edit reaches the page
/// some time after it is saved, possibly by way of a blank page or a partly updated one, so one
/// look right away would judge the wrong version.
async fn watch_pin(
  page: &Arc<Page>,
  pin: &Annotation,
  batch: &AnnotationBatch,
  before_png: Option<&[u8]>,
  document: &mut f64,
  deadline: Instant,
  anywhere: bool,
) -> PinLook {
  let asks_for_removal = asks_for_removal(pin);
  let started = Instant::now();
  let mut answered_at: Option<Instant> = None;
  let mut pointer_synced = false;

  loop {
    let expired = Instant::now() >= deadline;
    let state = prepare_view(page, pin, document, anywhere).await;
    let look = look_at_pin(page, pin, batch, before_png, &state).await;

    if !pointer_synced && let Some(pointer) = hover_mismatch(pin, &look) {
      pointer_synced = true;
      move_pointer(page, pointer).await;
      continue;
    }
    if expired {
      return look;
    }
    if look.is_answer(pin, asks_for_removal) {
      let since = *answered_at.get_or_insert_with(Instant::now);
      let steady = if asks_for_removal {
        since.elapsed() >= REMOUNT_GRACE
      } else {
        // The page was settled right before the first look. Later on, the first sign of the edit
        // may be the middle of a transition.
        started.elapsed() < CHANGE_POLL_INTERVAL || since.elapsed() >= CHANGE_POLL_INTERVAL
      };
      if steady {
        return look;
      }
      settle_page(page, millis_until(deadline)).await;
    } else {
      answered_at = None;
    }
    tokio::time::sleep(CHANGE_POLL_INTERVAL).await;
  }
}

/// Bring back the view the pin was captured in, including its setup steps when the document was
/// replaced since they were last taken in `document`.
async fn prepare_view(page: &Arc<Page>, pin: &Annotation, document: &mut f64, anywhere: bool) -> PageState {
  let Ok(mut state) = read_page_state(page).await else {
    return PageState::default();
  };
  let replaced = (*document - state.document_origin_ms).abs() > 1.0;
  *document = state.document_origin_ms;
  if replaced {
    Box::pin(redo_steps(page, pin, anywhere)).await;
  }
  if let Some(ref baseline) = pin.baseline
    && ((baseline.scroll_x - state.scroll_x).abs() > 1.0 || (baseline.scroll_y - state.scroll_y).abs() > 1.0)
  {
    scroll_to(page, (baseline.scroll_x, baseline.scroll_y)).await;
    state = page.eval(READ_PAGE_STATE_JS).await.unwrap_or(state);
  }
  state
}

async fn look_at_pin(
  page: &Arc<Page>,
  pin: &Annotation,
  batch: &AnnotationBatch,
  before_png: Option<&[u8]>,
  state: &PageState,
) -> PinLook {
  let mut look = PinLook {
    target: None,
    region_diff: None,
    related: Vec::with_capacity(pin.related.len()),
    edits: Vec::new(),
  };
  if pin.kind == AnnotationKind::Region {
    if let Some(before_png) = before_png
      && same_view(pin.baseline.as_ref(), batch, state)
      && let Ok(after_png) = page.screenshot().await
      && let Ok(Some(frames)) = composite::FramePair::decode(before_png, &after_png, state.viewport())
    {
      look.compare_pixels(pin, &frames);
    }
  } else {
    let check = look_at_element(page, &Subject::main(pin), batch, state, asks_for_removal(pin)).await;
    let actual = check.located().map(|located| located.info.edited.as_slice());
    look.edits = check_edits(&pin.edits, actual.unwrap_or_default());
    look.target = Some(check);
  }
  for subject in Subject::related(pin) {
    let check = look_at_element(page, &subject, batch, state, asks_for_removal(pin)).await;
    look.related.push(check);
  }
  look
}

async fn look_at_element(
  page: &Arc<Page>,
  subject: &Subject<'_>,
  batch: &AnnotationBatch,
  state: &PageState,
  hidden_is_removed: bool,
) -> ElementCheck {
  match relocate(page, subject).await {
    RelocateOutcome::Unique(located) if hidden_is_removed && !located.info.rect.is_non_empty() => ElementCheck::Removed,
    RelocateOutcome::Unique(located) => {
      let evidence = compare_element(subject, &located, same_view(subject.baseline, batch, state));
      ElementCheck::Found {
        located,
        evidence,
        pixel_diff: None,
        repainted: false,
      }
    },
    RelocateOutcome::Removed => ElementCheck::Removed,
    RelocateOutcome::Ambiguous => {
      ElementCheck::Ambiguous("could not be told apart from others; refused to guess a sibling".to_string())
    },
    RelocateOutcome::Failed(error) => ElementCheck::Ambiguous(format!("could not be checked: {error}")),
  }
}

enum Pointer {
  Over(ViewportRect),
  Away,
}

/// Where the pointer has to go for the elements to be hovered as they were at capture: over one of
/// them, or away from all. `None` when it already is where it should be.
fn hover_mismatch(pin: &Annotation, look: &PinLook) -> Option<Pointer> {
  let main = (pin.kind != AnnotationKind::Region).then(|| Subject::main(pin));
  let mut away = false;
  for (subject, check) in main.into_iter().chain(Subject::related(pin)).zip(look.elements()) {
    if let (Some(before), Some(located)) = (subject.element(), check.located())
      && before.hovered != located.info.hovered
    {
      if before.hovered {
        return Some(Pointer::Over(located.rect));
      }
      away = true;
    }
  }
  away.then_some(Pointer::Away)
}

fn millis_until(deadline: Instant) -> u64 {
  u64::try_from(deadline.saturating_duration_since(Instant::now()).as_millis()).unwrap_or(u64::MAX)
}

fn compare_element(subject: &Subject<'_>, located: &Located, same_view: bool) -> Evidence {
  let geometry = compute_geometry_delta(subject.target.rect, located.rect);
  let styles = compute_style_deltas(subject.before_styles, &located.info.computed);
  let moved = |deltas: [f64; 4]| deltas.iter().any(|d| d.abs() >= GEOMETRY_EPSILON_PX);
  let info = &located.info;
  let changed = !styles.is_empty()
    || match subject.element() {
      Some(before) => {
        before.identity != info.identity
          || before.style != info.style
          || (same_view
            && moved([
              before.width - info.rect.width,
              before.height - info.rect.height,
              before.offset_x - info.offset.0,
              before.offset_y - info.offset.1,
            ]))
      },
      None => {
        same_view && moved([geometry.dx, geometry.dy, geometry.dw, geometry.dh])
          || complete_text(subject.target).is_some_and(|text| text != info.text)
      },
    };
  Evidence {
    geometry,
    styles,
    changed,
  }
}

/// The captured text, unless capture truncated it.
fn complete_text(target: &PinTarget) -> Option<&str> {
  target
    .inner_text
    .as_deref()
    .filter(|text| !text.is_empty() && !text.ends_with('\u{2026}') && text.chars().count() < 200)
}

/// Hold each requested edit against the element's current values, `(own, whole)` per edit. An
/// element that was not found has none.
fn check_edits(edits: &[PinEdit], actual: &[(String, String)]) -> Vec<EditCheck> {
  edits
    .iter()
    .enumerate()
    .map(|(index, edit)| {
      let (own, whole) = actual
        .get(index)
        .map_or(("", ""), |(own, whole)| (own.as_str(), whole.as_str()));
      let met = index < actual.len()
        && if edit.property == TEXT_EDIT {
          let wanted = edit.after.split_whitespace().collect::<Vec<_>>().join(" ");
          own == wanted || whole == wanted
        } else {
          same_css_value(&edit.property, &edit.before, &edit.after, own)
        };
      EditCheck {
        property: edit.property.clone(),
        wanted: reported_value(&edit.after),
        actual: reported_value(if own.is_empty() { whole } else { own }),
        met,
      }
    })
    .collect()
}

fn reported_value(raw: &str) -> String {
  let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
  match flat.char_indices().nth(MAX_REPORTED_VALUE_CHARS) {
    Some((end, _)) => format!("{}\u{2026}", flat.get(..end).unwrap_or_default()),
    None => flat,
  }
}

/// Whether `actual` is the computed value `wanted`, allowing for how the source may spell it:
/// another unit rounds to a neighbouring pixel, another notation names the same color.
///
/// The slack never covers the distance from `before`: a border going from 0 to 1px is an edit.
fn same_css_value(property: &str, before: &str, wanted: &str, actual: &str) -> bool {
  let (before, wanted, actual) = (before.trim(), wanted.trim(), actual.trim());
  if wanted.eq_ignore_ascii_case(actual) {
    return true;
  }
  let parts = |value: &str| -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut depth = 0_usize;
    for ch in value.chars() {
      match ch {
        '(' => depth += 1,
        ')' => depth = depth.saturating_sub(1),
        _ => {},
      }
      if depth == 0 && (ch.is_whitespace() || ch == ',') {
        parts.push(String::new());
      } else if let Some(last) = parts.last_mut() {
        last.push(ch.to_ascii_lowercase());
      }
    }
    parts.retain(|part| !part.is_empty());
    parts
  };
  let (before, wanted, actual) = (parts(before), parts(wanted), parts(actual));
  wanted.len() == actual.len()
    && wanted.iter().zip(&actual).enumerate().all(|(index, (wanted, actual))| {
      let before = before.get(index).map_or("", String::as_str);
      same_css_component(property, before, wanted, actual)
    })
}

fn same_css_component(property: &str, before: &str, wanted: &str, actual: &str) -> bool {
  if wanted == actual {
    return true;
  }
  let within = |tolerance: f64, distance: fn(&str, &str, &str) -> Option<f64>| {
    distance(property, wanted, actual).is_some_and(|off| {
      off <= tolerance
        && distance(property, before, actual).is_none_or(|from_before| from_before > off || before == wanted)
    })
  };
  within(1.0, |_, a, b| Some((css_px(a)? - css_px(b)?).abs()))
    || within(1.5, |_, a, b| color_distance(a, b))
    || within(0.001, |property, a, b| {
      Some((css_number(property, a)? - css_number(property, b)?).abs())
    })
}

fn css_px(raw: &str) -> Option<f64> {
  raw.strip_suffix("px")?.parse().ok().filter(|v: &f64| v.is_finite())
}

fn css_number(property: &str, raw: &str) -> Option<f64> {
  match raw {
    "normal" if property == "font-weight" => Some(400.0),
    "bold" if property == "font-weight" => Some(700.0),
    _ => raw.parse().ok().filter(|v: &f64| v.is_finite()),
  }
}

/// Largest channel difference on the 0 to 255 scale. Two fully transparent colors are the same.
fn color_distance(a: &str, b: &str) -> Option<f64> {
  let (a, b) = (parse_css_color(a)?, parse_css_color(b)?);
  if a.a <= 0.0 && b.a <= 0.0 {
    return Some(0.0);
  }
  Some(
    [a.r - b.r, a.g - b.g, a.b - b.b, (a.a - b.a) * 255.0]
      .into_iter()
      .fold(0.0, |max, off| max.max(off.abs())),
  )
}

/// Do a flow again in a browser context of its own, so that neither the person's page nor their
/// session is touched.
async fn replay_apart(page: &Arc<Page>, flow: &Flow, anywhere: bool) -> Result<FlowReplay> {
  if !(anywhere || flow.replays_freely()) {
    return Err(FerriError::unsupported(
      "the flow reaches beyond this machine and its network, where doing it again could order, send or delete \
       something, and the person did not allow it",
    ));
  }
  let ground = Ground::prepare(page, flow).await?;
  let replayed = ground.replay(flow).await;
  ground.leave().await;
  replayed
}

/// The verdict on a flow: it was recorded with the problem in it, so going exactly as recorded
/// means the problem is still there.
fn judge_flow(pin: &Annotation, replay: Result<FlowReplay>) -> PinVerifyResult {
  let mut result = unjudged(pin);
  let replay = match replay {
    Ok(replay) => replay,
    Err(error) => {
      result.status = PinVerifyStatus::Ambiguous;
      result
        .guardrails
        .issues
        .push(format!("The flow was not done again: {error}"));
      return result;
    },
  };
  result.relocated = true;
  result.changed = Some(replay.first_difference.is_some());
  result.healthy = replay.new_problems.is_empty();
  let subject = pin.flow.as_ref().map_or(0, |flow| flow.subject());
  let issues = &mut result.guardrails.issues;
  result.status = match replay.first_difference {
    Some(ref difference) if difference.kind == DifferenceKind::Action => {
      issues.push(format!(
        "Step {} could not be done: {}. It was: {}",
        difference.step, difference.now, difference.recorded
      ));
      PinVerifyStatus::Regressed
    },
    Some(ref difference) if difference.kind == DifferenceKind::Url && difference.step < subject => {
      issues.push(format!(
        "Step {} led to {} instead of {}, before the step the flow is about",
        difference.step, difference.now, difference.recorded
      ));
      PinVerifyStatus::Regressed
    },
    _ if !replay.new_problems.is_empty() => {
      issues.push(format!("New problems: {}", replay.new_problems.join("; ")));
      PinVerifyStatus::Regressed
    },
    None => {
      issues.push("It still goes exactly as recorded".to_owned());
      PinVerifyStatus::Unchanged
    },
    Some(_) if !replay.same_problems.is_empty() => {
      issues.push(format!("Still failing: {}", replay.same_problems.join("; ")));
      PinVerifyStatus::Incomplete
    },
    Some(_) => PinVerifyStatus::Verified,
  };
  result.replay = Some(replay);
  result
}

fn unjudged(pin: &Annotation) -> PinVerifyResult {
  PinVerifyResult {
    pin_id: pin.id.clone(),
    number: pin.number,
    status: PinVerifyStatus::OtherPage,
    relocated: false,
    changed: None,
    healthy: false,
    matched_by: None,
    geometry_delta: None,
    style_deltas: Vec::new(),
    pixel_diff_percent: None,
    edits: Vec::new(),
    related: Vec::new(),
    replay: None,
    guardrails: GuardrailReport::default(),
  }
}

fn judge_pin(
  pin: &Annotation,
  look: Option<PinLook>,
  state: &PageState,
  (console, page_errors): (usize, usize),
) -> PinVerifyResult {
  let mut result = unjudged(pin);
  let Some(look) = look else {
    result.guardrails.issues.push(format!(
      "Pin was dropped on {}; open that page and verify again",
      pin_page_url(pin).unwrap_or_default()
    ));
    return result;
  };

  let question = pin.intent == AnnotationIntent::Question;
  let changed = look.changed();
  let comparable = look.region_diff.is_some() || look.elements().next().is_some();

  let main = look.target.is_some().then(|| Subject::main(pin));
  let mut tripped = Vec::new();
  let mut regressed = Vec::new();
  let mut contrast_ratio: Option<f64> = None;
  if state.horizontal_overflow {
    tripped.push(GuardrailKind::HorizontalOverflow);
    if !pin.baseline.as_ref().is_some_and(|before| before.horizontal_overflow) {
      regressed.push(GuardrailKind::HorizontalOverflow);
    }
  }
  for (subject, check) in main.into_iter().chain(Subject::related(pin)).zip(look.elements()) {
    if let Some(located) = check.located() {
      tripped.extend(located.info.tripped());
      regressed.extend(subject.newly_tripped(located));
      contrast_ratio = [contrast_ratio, located.info.contrast_ratio()]
        .into_iter()
        .flatten()
        .min_by(f64::total_cmp);
    }
  }
  let mut seen = Vec::new();
  tripped.retain(|kind| {
    !seen.contains(kind) && {
      seen.push(*kind);
      true
    }
  });
  let preexisting = tripped
    .iter()
    .copied()
    .filter(|kind| !regressed.contains(kind))
    .collect();
  result.guardrails = build_guardrails(&tripped, preexisting, contrast_ratio, console, page_errors, None);
  result.healthy = result.guardrails.passed();

  result.related = Subject::related(pin)
    .zip(&look.related)
    .map(|(subject, check)| match check {
      ElementCheck::Removed => PinVerifyStatus::Removed,
      ElementCheck::Ambiguous(_) => PinVerifyStatus::Ambiguous,
      ElementCheck::Found { located, .. } if !subject.newly_tripped(located).is_empty() => PinVerifyStatus::Regressed,
      ElementCheck::Found { .. } if check.changed() || question => PinVerifyStatus::Verified,
      ElementCheck::Found { .. } => PinVerifyStatus::Unchanged,
    })
    .collect();

  let (verdict, issues) = verdict(pin, &look, changed, result.healthy);
  result.status = verdict;
  result.guardrails.issues.extend(issues);
  result.edits = look.edits;

  match look.target {
    Some(ElementCheck::Found {
      located,
      evidence,
      pixel_diff,
      ..
    }) => {
      result.relocated = true;
      result.changed = Some(changed);
      result.matched_by = Some(located.strategy.to_string());
      result.geometry_delta = Some(evidence.geometry);
      result.style_deltas = evidence.styles;
      result.pixel_diff_percent = pixel_diff;
    },
    Some(ElementCheck::Removed) => result.changed = Some(true),
    Some(ElementCheck::Ambiguous(_)) => {},
    None => {
      result.relocated = true;
      result.changed = comparable.then_some(changed);
      result.matched_by = Some("region".to_string());
      result.pixel_diff_percent = look.region_diff;
    },
  }
  result
}

/// Status of the pin as a whole, with what keeps it from being verified.
fn verdict(pin: &Annotation, look: &PinLook, changed: bool, healthy: bool) -> (PinVerifyStatus, Vec<String>) {
  let question = pin.intent == AnnotationIntent::Question;
  let asks_for_removal = asks_for_removal(pin);
  let mut issues = Vec::new();

  let mut ambiguous = false;
  let mut lost = false;
  if let Some(ElementCheck::Ambiguous(reason)) = &look.target {
    ambiguous = true;
    issues.push(format!("The pinned element {reason}"));
  }
  for (index, check) in look.related.iter().enumerate() {
    let tag = pin.related.get(index).map_or("", |related| related.target.tag.as_str());
    let name = format!("Related element {} (<{tag}>)", index + 1);
    match check {
      ElementCheck::Ambiguous(reason) => {
        ambiguous = true;
        issues.push(format!("{name} {reason}"));
      },
      ElementCheck::Removed if !asks_for_removal => {
        lost = true;
        issues.push(format!("{name} is no longer on the page"));
      },
      ElementCheck::Removed | ElementCheck::Found { .. } => {},
    }
  }
  if look.target.is_none() && look.region_diff.is_none() && !question {
    ambiguous = true;
    issues.push("No comparable capture screenshot for this region".to_string());
  }

  let remaining = look.elements().filter(|check| check.located().is_some()).count();
  let still_there = asks_for_removal && remaining > 0;
  if still_there {
    issues.push(format!(
      "{remaining} element(s) the note asks to remove are still on the page"
    ));
  }
  let removed = matches!(look.target, Some(ElementCheck::Removed));
  let mut edits_missing = false;
  for edit in look.edits.iter().filter(|edit| !edit.met && !removed) {
    edits_missing = true;
    issues.push(format!(
      "Edit not made: {} should be {:?} but is {:?}",
      edit.property, edit.wanted, edit.actual
    ));
  }

  let status = if ambiguous {
    PinVerifyStatus::Ambiguous
  } else if removed {
    PinVerifyStatus::Removed
  } else if lost || !healthy {
    PinVerifyStatus::Regressed
  } else if !changed && (!question || edits_missing || still_there) {
    PinVerifyStatus::Unchanged
  } else if edits_missing || still_there {
    PinVerifyStatus::Incomplete
  } else {
    PinVerifyStatus::Verified
  };
  (status, issues)
}

fn pin_passed(pin: &Annotation, result: &PinVerifyResult) -> bool {
  result.healthy
    && match result.status {
      PinVerifyStatus::Verified => true,
      PinVerifyStatus::Removed => {
        asks_for_removal(pin) && result.related.iter().all(|status| *status == PinVerifyStatus::Removed)
      },
      PinVerifyStatus::Unchanged
      | PinVerifyStatus::Incomplete
      | PinVerifyStatus::Regressed
      | PinVerifyStatus::Ambiguous
      | PinVerifyStatus::OtherPage => false,
    }
}

/// Whether the note asks for the pinned element itself to go ("remove this", "delete the Pay
/// button"), as opposed to something about it ("remove the button border"). Every word has to be
/// accounted for, since a wrong yes would pass an element that vanished by accident.
fn asks_for_removal(pin: &Annotation) -> bool {
  const VERBS: &[&str] = &["remove", "delete", "drop"];
  const FILLER: &[&str] = &[
    "please",
    "this",
    "that",
    "it",
    "the",
    "these",
    "those",
    "one",
    "whole",
    "entire",
    "entirely",
    "completely",
    "altogether",
    "from",
    "here",
    "page",
    "element",
    "item",
    "button",
    "link",
    "section",
    "row",
    "column",
    "banner",
    "image",
    "icon",
    "card",
    "text",
    "heading",
    "title",
    "entry",
    "option",
    "field",
    "input",
    "box",
    "block",
    "component",
    "paragraph",
    "label",
    "badge",
    "all",
    "both",
    "and",
    "of",
    "them",
  ];
  let known = |word: &str| FILLER.contains(&word) || word.strip_suffix('s').is_some_and(|one| FILLER.contains(&one));
  let words = |text: &str| -> Vec<String> {
    text
      .split(|c: char| !c.is_alphanumeric())
      .filter(|w| !w.is_empty())
      .map(str::to_lowercase)
      .collect()
  };
  let own_words: Vec<String> = std::iter::once(&pin.target)
    .chain(pin.related.iter().map(|related| &related.target))
    .flat_map(|target| {
      [
        target.inner_text.as_deref(),
        target.accessible_name.as_deref(),
        target.role.as_deref(),
        Some(target.tag.as_str()),
      ]
    })
    .flatten()
    .flat_map(words)
    .collect();
  let note = words(&pin.note);
  let mut rest = note.iter().skip_while(|w| *w == "please");
  rest.next().is_some_and(|verb| VERBS.contains(&verb.as_str()))
    && rest.all(|word| known(word) || own_words.contains(word))
}

struct BeforeAfter {
  before_png: Vec<u8>,
  after_png: Vec<u8>,
  viewport: (f64, f64),
  before: Option<ViewportRect>,
  after: Option<ViewportRect>,
}

impl BeforeAfter {
  fn render(&self, header_label: &str) -> Result<Vec<u8>> {
    composite::composite_before_after_png(
      &self.before_png,
      &self.after_png,
      self.viewport,
      self.before,
      self.after,
      header_label,
    )
  }
}

/// Pair the batch screenshot with the page as it was when its pins were inspected.
async fn compose_before_after(
  batch: &AnnotationBatch,
  looks: &[Option<PinLook>],
  after_png: Option<Vec<u8>>,
  state: &PageState,
) -> Option<BeforeAfter> {
  let before_path = batch.before_clean_path.as_deref()?;
  let before_png = tokio::fs::read(before_path).await.ok()?;
  let shown = || {
    batch
      .pins
      .iter()
      .zip(looks)
      .filter(|(pin, look)| look.is_some() && pin_before_png(pin, batch) == Some(before_path))
  };
  Some(BeforeAfter {
    before_png,
    after_png: after_png?,
    viewport: state.viewport(),
    before: union_rects(shown().flat_map(|(pin, _)| {
      std::iter::once(pin.target.rect).chain(pin.related.iter().map(|related| related.target.rect))
    })),
    after: union_rects(shown().filter_map(|(_, look)| look.as_ref()).flat_map(PinLook::rects)),
  })
}

async fn settle_page(page: &Arc<Page>, settle_timeout_ms: u64) {
  let bounded_ms = settle_timeout_ms.max(100);
  if let Ok(arg) = ferridriver::protocol::serializers::argument_from_serde(&bounded_ms) {
    let wall_limit = Duration::from_millis(bounded_ms.saturating_add(500));
    let _ = tokio::time::timeout(wall_limit, page.evaluate(SETTLE_FOR_VERIFY_JS, arg, Some(true))).await;
  }
}

async fn scroll_to(page: &Arc<Page>, position: (f64, f64)) {
  if let Ok(arg) = ferridriver::protocol::serializers::argument_from_serde(&position)
    && let Err(error) = page.evaluate(SCROLL_TO_JS, arg, Some(true)).await
  {
    tracing::debug!(target: "ferridriver::annotate::verify", %error, "could not restore the capture scroll position");
  }
}

/// Move the pointer to match the hover state at capture.
async fn move_pointer(page: &Arc<Page>, pointer: Pointer) {
  let (x, y) = match pointer {
    Pointer::Over(r) => (r.x + r.width / 2.0, r.y + r.height / 2.0),
    Pointer::Away => (0.0, 0.0),
  };
  if let Err(error) = page.move_mouse_smooth(x, y, x, y, 1).await {
    tracing::debug!(target: "ferridriver::annotate::verify", %error, "could not restore the capture pointer position");
  }
}

/// Bring a new document to where a pin was dropped by doing the steps before it again, where that
/// may be done without asking.
async fn redo_steps(page: &Arc<Page>, pin: &Annotation, anywhere: bool) {
  let Some(ref flow) = pin.flow else { return };
  if pin.kind == AnnotationKind::Flow || !(anywhere || flow.replays_freely()) {
    return;
  }
  let kit = super::recording::kit(&flow.id);
  if let Err(error) = flow::redo(page, flow, &kit.secrets).await {
    tracing::debug!(target: "ferridriver::annotate::verify", %error, "cannot get back to where the pin was dropped");
  }
}

/// Re-locate `target` using ranked strategies in order: `exact_selector` -> `test_id` -> `aria` ->
/// `interactive_locator`. A strategy counts only when it matches exactly one element and that
/// element is still the pinned one.
async fn relocate(page: &Arc<Page>, subject: &Subject<'_>) -> RelocateOutcome {
  let target = subject.target;
  let mut candidates: Vec<(&'static str, String)> = Vec::with_capacity(4);
  if let Some(sel) = non_blank(target.exact_selector.as_deref()) {
    candidates.push(("exact_selector", sel.to_owned()));
    // Selectors are made to be unique in the element's own tree, while the engine also looks into
    // open shadow roots, such as those of a framework's dev overlay.
    if !sel.contains(">>") && !names_an_engine(sel) {
      candidates.push(("exact_selector", format!("css:light={sel}")));
    }
  }
  if let Some(selector) = test_id_selector(target) {
    candidates.push(("test_id", selector));
  }
  if let (Some(role), Some(name)) = (
    target.role.as_deref().and_then(aria_role),
    non_blank(target.accessible_name.as_deref()),
  ) {
    candidates.push(("aria", format!("role={role}[name={}]", quote_js(name))));
  }
  if let Some(sel) = non_blank(target.interactive_locator.as_deref())
    && !candidates.iter().any(|(_, known)| known == sel)
  {
    candidates.push(("interactive_locator", sel.to_owned()));
  }

  let inspect = format!("(el, arg) => {{{DOM_LIB_JS}{BACKDROP_LIB_JS}{INSPECT_ELEMENT_JS}}}");
  let mut saw_ambiguous = false;
  let mut failure = None;
  for (strategy, selector) in candidates {
    let locator = scoped_locator(page, &target.frame_path, &selector);
    match locator.count().await {
      Ok(1) => {},
      Ok(0) => continue,
      Ok(_) => {
        saw_ambiguous = true;
        continue;
      },
      Err(error) => {
        failure = Some(error.to_string());
        continue;
      },
    }
    let arg = InspectArg {
      style_keys: subject.before_styles.iter().map(|(key, _)| key.as_str()).collect(),
      tag: target.tag.as_str(),
      text: complete_text(target).filter(|_| !subject.rewords),
      edits: subject.edits.iter().map(|edit| edit.property.as_str()).collect(),
      positional: is_positional(&selector),
      baseline: subject.element().map(|before| InspectBaseline {
        identity: before.identity,
        siblings: &before.siblings,
      }),
    };
    let info: ElementInspection = match locator.eval_with(&inspect, &arg).await {
      Ok(info) => info,
      Err(error) => {
        failure = Some(error.to_string());
        continue;
      },
    };
    let strategy = match info.outcome {
      MatchOutcome::Same => strategy,
      MatchOutcome::Moved => "sibling_content",
      MatchOutcome::Gone => continue,
      MatchOutcome::Ambiguous => {
        saw_ambiguous = true;
        continue;
      },
    };
    let (dx, dy) = frame_origin(page, &target.frame_path).await;
    let rect = ViewportRect {
      x: info.rect.x + dx,
      y: info.rect.y + dy,
      ..info.rect
    };
    return RelocateOutcome::Unique(Box::new(Located { strategy, info, rect }));
  }

  match failure {
    _ if saw_ambiguous => RelocateOutcome::Ambiguous,
    Some(_) if frame_is_gone(page, &target.frame_path).await => RelocateOutcome::Removed,
    Some(error) => RelocateOutcome::Failed(error),
    None => RelocateOutcome::Removed,
  }
}

fn non_blank(value: Option<&str>) -> Option<&str> {
  value.filter(|v| !v.trim().is_empty())
}

/// Whether `selector` starts with an engine prefix, as `role=button` does.
fn names_an_engine(selector: &str) -> bool {
  selector.split_once('=').is_some_and(|(prefix, _)| {
    prefix
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'))
  })
}

/// Whether a selector picks its element by position rather than by an id or attribute of its own.
fn is_positional(selector: &str) -> bool {
  let last = selector.rsplit([' ', '>']).next().unwrap_or(selector);
  !selector.trim_end().ends_with(']') && !last.contains('#')
}

/// The attribute `target.test_id` was read from, judging by the captured markup.
fn test_id_attribute(target: &PinTarget) -> &'static str {
  let Some(value) = target.test_id.as_deref() else {
    return TEST_ID_ATTRS[0];
  };
  let opening_tag = target.outer_html.as_deref().unwrap_or_default();
  let markup = value
    .replace('&', "&amp;")
    .replace('"', "&quot;")
    .replace('\u{a0}', "&nbsp;");
  let named = |attr: &&str| {
    opening_tag.contains(&format!(" {attr}=\"{markup}\""))
      || target
        .exact_selector
        .as_deref()
        .is_some_and(|sel| sel.ends_with(&format!("[{attr}=\"{}\"]", escape_css_attr(value))))
  };
  TEST_ID_ATTRS.into_iter().find(named).unwrap_or(TEST_ID_ATTRS[0])
}

/// CSS selector for the pin's test id, on the attribute it came from.
pub(crate) fn test_id_selector(target: &PinTarget) -> Option<String> {
  let value = non_blank(target.test_id.as_deref())?;
  Some(format!(
    "[{}=\"{}\"]",
    test_id_attribute(target),
    escape_css_attr(value)
  ))
}

fn scoped_locator(page: &Arc<Page>, frame_path: &[String], selector: &str) -> Locator {
  match frame_path.split_first() {
    Some((first, rest)) => rest
      .iter()
      .fold(page.frame_locator(first.as_str()), |frame, next| {
        frame.frame_locator(next)
      })
      .locator(selector),
    None => page.locator(selector),
  }
}

async fn frame_is_gone(page: &Arc<Page>, frame_path: &[String]) -> bool {
  for (depth, iframe) in frame_path.iter().enumerate() {
    let parents = frame_path.get(..depth).unwrap_or_default();
    match scoped_locator(page, parents, iframe).count().await {
      Ok(0) => return true,
      Ok(_) => {},
      Err(_) => return false,
    }
  }
  false
}

/// Offset from coordinates inside the frame at `frame_path` to the top-level viewport.
async fn frame_origin(page: &Arc<Page>, frame_path: &[String]) -> (f64, f64) {
  let mut origin = (0.0, 0.0);
  for (depth, iframe) in frame_path.iter().enumerate() {
    let parents = frame_path.get(..depth).unwrap_or_default();
    let (x, y): (f64, f64) = scoped_locator(page, parents, iframe)
      .eval_with(FRAME_ORIGIN_JS, &())
      .await
      .unwrap_or_default();
    origin.0 += x;
    origin.1 += y;
  }
  origin
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ObservedError {
  uncaught: bool,
  signature: u32,
}

fn observed_error(event: &PageEvent) -> Option<ObservedError> {
  match event {
    PageEvent::Console(msg) => console_error(msg),
    PageEvent::PageError(error) => Some(page_error(error)),
    _ => None,
  }
}

fn console_error(msg: &ferridriver::console_message::ConsoleMessage) -> Option<ObservedError> {
  let counts =
    msg.type_str().eq_ignore_ascii_case("error") && !is_ignorable_favicon_error(msg.text(), &msg.location().url);
  counts.then(|| ObservedError {
    uncaught: false,
    signature: fnv1a(msg.text()),
  })
}

fn page_error(error: &ferridriver::web_error::WebError) -> ObservedError {
  ObservedError {
    uncaught: true,
    signature: fnv1a(&error.error().message),
  }
}

/// 32 bits, so the value survives a round trip through a JavaScript number.
fn fnv1a(text: &str) -> u32 {
  text.bytes().fold(0x811c_9dc5, |hash, byte| {
    (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
  })
}

/// Errors the current document has reported, as far as the page's history still holds them.
fn document_errors(page: &Page) -> Vec<ObservedError> {
  let console = page.console_messages(ObservedFilter::SinceNavigation);
  let uncaught = page.page_errors(ObservedFilter::SinceNavigation);
  console
    .iter()
    .filter_map(console_error)
    .chain(uncaught.iter().map(page_error))
    .collect()
}

/// Collects errors as they happen. The page's own history is capped, so its length cannot tell how
/// many arrived.
struct ErrorWatch<'a> {
  page: &'a Page,
  listeners: [ListenerId; 2],
  seen: Arc<Mutex<Vec<ObservedError>>>,
}

impl<'a> ErrorWatch<'a> {
  /// Watch from `since_ms` on the browser's clock: an error logged just before may still be on its
  /// way here.
  fn start(page: &'a Page, since_ms: f64) -> Self {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let callback = Arc::new(move |event: PageEvent| {
      if let PageEvent::Console(ref msg) = event
        && Duration::from_millis(msg.timestamp()).as_secs_f64() * 1000.0 < since_ms
      {
        return;
      }
      if let Some(error) = observed_error(&event) {
        sink.lock().unwrap_or_else(PoisonError::into_inner).push(error);
      }
    });
    let watch = || {
      let callback = Arc::clone(&callback);
      move |event| callback(event)
    };
    Self {
      page,
      listeners: [page.on("console", watch()), page.on("pageerror", watch())],
      seen,
    }
  }

  fn finish(self) -> Vec<ObservedError> {
    std::mem::take(&mut *self.seen.lock().unwrap_or_else(PoisonError::into_inner))
  }
}

impl Drop for ErrorWatch<'_> {
  fn drop(&mut self) {
    for id in self.listeners {
      self.page.off(id);
    }
  }
}

/// `(console errors, uncaught errors)` to hold against `pin`.
///
/// Errors raised while verifying always count. Older ones count only when the document was loaded
/// after capture: in a document patched in place they may stem from a half-finished edit that a
/// later one fixed, and no event ever retracts them. An error the page already reported at
/// capture is not a regression, except for a bug pin, which asks for it to be gone.
fn new_errors(
  pin: &Annotation,
  state: &PageState,
  recent: &[ObservedError],
  document: &[ObservedError],
) -> (usize, usize) {
  let baseline = pin.baseline.as_ref();
  let reloaded = baseline.is_some_and(|before| (before.document_origin_ms - state.document_origin_ms).abs() > 1.0);
  let known = |error: &&ObservedError| {
    pin.intent != AnnotationIntent::Bug && baseline.is_some_and(|before| before.known_errors.contains(&error.signature))
  };
  let count = |errors: &[ObservedError], uncaught: bool| {
    errors
      .iter()
      .filter(|error| error.uncaught == uncaught && !known(error))
      .count()
  };
  let total = |uncaught: bool| {
    let since_load = if reloaded { count(document, uncaught) } else { 0 };
    count(recent, uncaught).max(since_load)
  };
  (total(false), total(true))
}

/// Returns `true` for harmless browser `/favicon.ico` 404 console errors that should
/// not fail Mode C post-settle verification guardrails.
#[must_use]
pub(crate) fn is_ignorable_favicon_error(text: &str, location_url: &str) -> bool {
  let url_lower = location_url.to_ascii_lowercase();
  let text_lower = text.to_ascii_lowercase();
  let is_favicon =
    url_lower.contains("/favicon.ico") || url_lower.ends_with("favicon.ico") || text_lower.contains("favicon.ico");
  if !is_favicon {
    return false;
  }
  text_lower.contains("404") || text_lower.contains("failed to load resource")
}

/// Load the page at a phone's width and report whether the document overflows, then restore the
/// page's own viewport and scale factor.
async fn check_mobile_overflow(page: &Arc<Page>) -> Result<bool> {
  let own = page.viewport_size();
  if let Some(cdp) = page.inner().as_cdp() {
    cdp
      .override_viewport_briefly(MOBILE_VIEWPORT_WIDTH, MOBILE_VIEWPORT_HEIGHT)
      .await?;
  } else {
    page
      .set_viewport_size(MOBILE_VIEWPORT_WIDTH, MOBILE_VIEWPORT_HEIGHT)
      .await?;
  }
  let overflow = async {
    wait_one_frame(page).await?;
    page.eval::<bool>(CHECK_DOC_OVERFLOW_JS).await
  }
  .await;
  if let Some(cdp) = page.inner().as_cdp() {
    cdp.restore_viewport_override().await?;
  } else if let Some((width, height)) = own {
    page.set_viewport_size(width, height).await?;
  }
  wait_one_frame(page).await?;
  overflow
}

async fn wait_one_frame(page: &Arc<Page>) -> Result<()> {
  page
    .evaluate(
      WAIT_ONE_FRAME_JS,
      ferridriver::protocol::SerializedArgument::default(),
      Some(true),
    )
    .await
    .map(|_| ())
}

fn apply_mobile_overflow(results: &mut [PinVerifyResult], overflow: bool) {
  for result in results.iter_mut().filter(|r| r.status != PinVerifyStatus::OtherPage) {
    result.guardrails.mobile_horizontal_overflow = Some(overflow);
    if overflow {
      result.guardrails.issues.push(MOBILE_OVERFLOW_ISSUE.to_string());
      result.healthy = false;
      if matches!(result.status, PinVerifyStatus::Verified | PinVerifyStatus::Unchanged) {
        result.status = PinVerifyStatus::Regressed;
      }
    }
  }
}

const MOBILE_OVERFLOW_ISSUE: &str = "Mobile (390x844) horizontal overflow detected";

fn build_guardrails(
  tripped: &[GuardrailKind],
  preexisting: Vec<GuardrailKind>,
  contrast_ratio: Option<f64>,
  post_settle_console_errors: usize,
  post_settle_page_errors: usize,
  mobile_horizontal_overflow: Option<bool>,
) -> GuardrailReport {
  let mut issues = Vec::new();
  for kind in tripped.iter().filter(|kind| !preexisting.contains(kind)) {
    issues.push(match kind {
      GuardrailKind::HorizontalOverflow => "Document horizontal overflow detected".to_string(),
      GuardrailKind::ElementClipped => "Element content is clipped (scroll size exceeds client box)".to_string(),
      GuardrailKind::ContentSpills => "Content spills out of the element over what is beside it".to_string(),
      GuardrailKind::ZeroSize => "Element rendered with zero width or height".to_string(),
      GuardrailKind::ContrastFailed => match contrast_ratio {
        Some(ratio) => format!("WCAG contrast ratio {ratio:.2}:1 below AA threshold"),
        None => "WCAG contrast check failed".to_string(),
      },
    });
  }
  if post_settle_console_errors > 0 {
    issues.push(format!(
      "{post_settle_console_errors} new console.error message(s) observed after settle"
    ));
  }
  if post_settle_page_errors > 0 {
    issues.push(format!(
      "{post_settle_page_errors} new uncaught page error(s) observed after settle"
    ));
  }
  if mobile_horizontal_overflow == Some(true) {
    issues.push(MOBILE_OVERFLOW_ISSUE.to_string());
  }
  GuardrailReport {
    horizontal_overflow: tripped.contains(&GuardrailKind::HorizontalOverflow),
    element_clipped: tripped.contains(&GuardrailKind::ElementClipped),
    content_spills: tripped.contains(&GuardrailKind::ContentSpills),
    zero_size: tripped.contains(&GuardrailKind::ZeroSize),
    contrast_ratio,
    contrast_failed: tripped.contains(&GuardrailKind::ContrastFailed),
    post_settle_console_errors,
    post_settle_page_errors,
    mobile_horizontal_overflow,
    preexisting,
    issues,
  }
}

fn build_batch_guardrails(
  pins: &[PinVerifyResult],
  state: &PageState,
  mobile_horizontal_overflow: Option<bool>,
) -> GuardrailReport {
  let judged = || pins.iter().filter(|p| p.status != PinVerifyStatus::OtherPage);
  let trips = |report: &GuardrailReport, kind: GuardrailKind| match kind {
    GuardrailKind::HorizontalOverflow => report.horizontal_overflow,
    GuardrailKind::ElementClipped => report.element_clipped,
    GuardrailKind::ContentSpills => report.content_spills,
    GuardrailKind::ZeroSize => report.zero_size,
    GuardrailKind::ContrastFailed => report.contrast_failed,
  };
  let mut tripped = Vec::new();
  let mut preexisting = Vec::new();
  for kind in [
    GuardrailKind::HorizontalOverflow,
    GuardrailKind::ElementClipped,
    GuardrailKind::ContentSpills,
    GuardrailKind::ZeroSize,
    GuardrailKind::ContrastFailed,
  ] {
    let mut reports = judged().map(|p| &p.guardrails).filter(|g| trips(g, kind)).peekable();
    let page_wide = kind == GuardrailKind::HorizontalOverflow && state.horizontal_overflow;
    if reports.peek().is_none() && !page_wide {
      continue;
    }
    tripped.push(kind);
    if reports.peek().is_some() && reports.all(|g| g.preexisting.contains(&kind)) {
      preexisting.push(kind);
    }
  }
  let min_contrast = judged()
    .filter_map(|p| p.guardrails.contrast_ratio)
    .min_by(f64::total_cmp);
  let most = |count: fn(&GuardrailReport) -> usize| judged().map(|p| count(&p.guardrails)).max().unwrap_or(0);
  build_guardrails(
    &tripped,
    preexisting,
    min_contrast,
    most(|g| g.post_settle_console_errors),
    most(|g| g.post_settle_page_errors),
    mobile_horizontal_overflow,
  )
}

/// Compute factual bounding-box deltas between `before` and `after`.
///
/// Sizing and position changes are always reported as neutral factual deltas,
/// never treated as automatic regressions.
#[must_use]
pub fn compute_geometry_delta(before: ViewportRect, after: ViewportRect) -> GeometryDelta {
  GeometryDelta {
    before,
    after,
    dx: after.x - before.x,
    dy: after.y - before.y,
    dw: after.width - before.width,
    dh: after.height - before.height,
  }
}

/// Compute factual computed-style deltas for properties captured in `before`.
#[must_use]
pub fn compute_style_deltas(before: &[(String, String)], after: &[(String, String)]) -> Vec<StyleDelta> {
  let mut deltas = Vec::new();
  for (prop, before_val) in before {
    if let Some((_, after_val)) = after.iter().find(|(k, _)| k == prop)
      && before_val != after_val
    {
      deltas.push(StyleDelta {
        property: prop.clone(),
        before: before_val.clone(),
        after: after_val.clone(),
      });
    }
  }
  deltas
}

/// Generate a runnable `ferridriver-script` JS regression check and equivalent
/// Gherkin BDD snippet from an annotation batch and its verification results.
#[must_use]
pub fn generate_graduated_check(batch: &AnnotationBatch, results: &[PinVerifyResult]) -> GraduatedCheck {
  let mut script = String::new();
  let _ = writeln!(script, "// Graduated visual check for annotation batch {}", batch.id);
  let _ = writeln!(script, "const consoleErrors = [];");
  let _ = writeln!(script, "const pageErrors = [];");
  let _ = writeln!(
    script,
    "page.on('console', (msg) => {{ if (msg.type() === 'error') consoleErrors.push(msg.text()); }});"
  );
  let _ = writeln!(script, "page.on('pageerror', (err) => pageErrors.push(String(err)));");
  let _ = writeln!(script, "await page.goto({});", quote_js(&batch.url));

  let mut bdd = String::new();
  let scenario_title = if batch.title.trim().is_empty() {
    batch.url.as_str()
  } else {
    batch.title.as_str()
  };
  let _ = writeln!(
    bdd,
    "Feature: Visual regression checks ({})",
    sanitize_inline(&batch.id)
  );
  let _ = writeln!(
    bdd,
    "  Scenario: Verify annotated UI on {}",
    sanitize_inline(scenario_title)
  );
  let _ = writeln!(bdd, "    Given I navigate to {}", quote_gherkin(&batch.url));

  let mut done: Option<&[FlowStep]> = None;

  for pin in &batch.pins {
    let result = results.iter().find(|r| r.pin_id == pin.id);
    let pin_status = result.map_or(PinVerifyStatus::Verified, |r| r.status);
    let note_summary = sanitize_inline(&pin.note);
    let on_page = pin_page_url(pin).is_none_or(|url| same_document_url(url, &batch.url));
    let locator = preferred_graduated_locator(&pin.target).filter(|_| on_page);

    let _ = writeln!(script);
    let _ = writeln!(script, "// Pin #{}: {note_summary}", pin.number);

    let steps = pin.flow.as_deref().map_or(&[][..], |flow| flow.steps.as_slice());
    if !steps.is_empty() && done != Some(steps) {
      let (typescript, gherkin) = (TypeScriptPlainEmitter, GherkinEmitter::new());
      for step in steps {
        script.push_str(&typescript.action(&step.action));
        bdd.push_str(&gherkin.action(&step.action));
      }
      done = Some(steps);
    }

    let Some(locator) = locator else {
      let _ = writeln!(script, "// No element on this page to assert on.");
      continue;
    };
    let pin_var = format!("pin{}", pin.number);
    let _ = write!(script, "const {pin_var} = page");
    for frame in &pin.target.frame_path {
      let _ = write!(script, ".frameLocator({})", quote_js(frame));
    }
    let _ = writeln!(script, ".locator({});", quote_js(&locator));
    let locator = pin.target.frame_path.iter().rfold(locator, |inner, frame| {
      format!("{frame} >> internal:control=enter-frame >> {inner}")
    });
    if pin_status == PinVerifyStatus::Removed && asks_for_removal(pin) {
      let _ = writeln!(script, "await expect({pin_var}).not.toBeVisible();");
      let _ = writeln!(bdd, "    Then {} should not be visible", quote_gherkin(&locator));
    } else {
      let _ = writeln!(script, "await expect({pin_var}).toBeVisible();");
      let _ = writeln!(
        script,
        "const {pin_var}Clipped = await {pin_var}.evaluate((el) => {{ const cs = getComputedStyle(el); return (el.clientWidth > 0 && el.scrollWidth > el.clientWidth + 1 && (cs.overflowX === 'hidden' || cs.overflowX === 'clip')) || (el.clientHeight > 0 && el.scrollHeight > el.clientHeight + 1 && (cs.overflowY === 'hidden' || cs.overflowY === 'clip')); }});"
      );
      let _ = writeln!(script, "expect({pin_var}Clipped).toBe(false);");
      let _ = writeln!(bdd, "    Then {} should be visible", quote_gherkin(&locator));
      let checks = result.map_or(&[][..], |r| r.edits.as_slice());
      for (index, edit) in pin.edits.iter().enumerate() {
        // The browser may spell the value the source produces differently than the one tried live.
        let value = checks
          .get(index)
          .filter(|check| check.met && !check.actual.ends_with('\u{2026}'))
          .map_or(edit.after.as_str(), |check| check.actual.as_str());
        write_edit_assertion(&mut script, &mut bdd, &pin_var, &locator, pin, edit, value);
      }
    }
  }

  let _ = writeln!(script);
  let _ = writeln!(
    script,
    "const hasHorizontalOverflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 1);"
  );
  let _ = writeln!(script, "expect(hasHorizontalOverflow).toBe(false);");
  let _ = writeln!(script, "expect(consoleErrors).toHaveLength(0);");
  let _ = writeln!(script, "expect(pageErrors).toHaveLength(0);");

  let _ = writeln!(
    bdd,
    "    # Invariants: zero horizontal overflow and zero console/page errors"
  );

  GraduatedCheck { script, bdd }
}

fn write_edit_assertion(
  script: &mut String,
  bdd: &mut String,
  pin_var: &str,
  locator: &str,
  pin: &Annotation,
  edit: &PinEdit,
  value: &str,
) {
  let locator = quote_gherkin(locator);
  if edit.property != TEXT_EDIT {
    let property = &edit.property;
    let _ = writeln!(
      script,
      "await expect({pin_var}).toHaveCSS({}, {});",
      quote_js(property),
      quote_js(value)
    );
    let _ = writeln!(
      bdd,
      "    And {locator} should have CSS {} with value {}",
      quote_gherkin(property),
      quote_gherkin(value)
    );
    return;
  }
  let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
  // The element's own text is all of it unless it had children contributing more.
  let whole = pin
    .target
    .inner_text
    .as_deref()
    .is_none_or(|text| words(text) == words(&edit.before));
  let (method, step) = if whole {
    ("toHaveText", "should have text")
  } else {
    ("toContainText", "should contain text")
  };
  let _ = writeln!(script, "await expect({pin_var}).{method}({});", quote_js(value));
  let _ = writeln!(bdd, "    And {locator} {step} {}", quote_gherkin(value));
}

fn preferred_graduated_locator(target: &PinTarget) -> Option<String> {
  non_blank(target.interactive_locator.as_deref())
    .or_else(|| non_blank(target.exact_selector.as_deref()))
    .map(str::to_owned)
    .or_else(|| test_id_selector(target))
}

fn build_diff_header_label(batch: &AnnotationBatch, results: &[PinVerifyResult], passed: bool) -> String {
  let status_glyph = if passed { "✓" } else { "!" };
  if let [single] = results
    && let Some(pct) = single.pixel_diff_percent
  {
    return format!("{} | {:.1}% {}", batch.id.to_uppercase(), pct, status_glyph);
  }
  format!(
    "{} | {} PINS {}",
    batch.id.to_uppercase(),
    batch.pins.len(),
    status_glyph
  )
}

fn union_rects(rects: impl Iterator<Item = ViewportRect>) -> Option<ViewportRect> {
  let mut acc: Option<ViewportRect> = None;
  for r in rects {
    if !r.is_non_empty() {
      continue;
    }
    acc = Some(match acc {
      None => r,
      Some(cur) => {
        let x0 = cur.x.min(r.x);
        let y0 = cur.y.min(r.y);
        let x1 = (cur.x + cur.width).max(r.x + r.width);
        let y1 = (cur.y + cur.height).max(r.y + r.height);
        ViewportRect {
          x: x0,
          y: y0,
          width: (x1 - x0).max(0.0),
          height: (y1 - y0).max(0.0),
        }
      },
    });
  }
  acc
}

fn is_contrast_failed(has_text: bool, ratio: Option<f64>, font_size_px: f64, font_weight: u32) -> bool {
  if !has_text {
    return false;
  }
  let Some(ratio) = ratio else {
    return false;
  };
  let is_large = font_size_px >= 24.0 || (font_weight >= 700 && font_size_px >= 18.66);
  let threshold = if is_large { 3.0 } else { 4.5 };
  ratio < threshold
}

fn escape_css_attr(raw: &str) -> String {
  let mut out = String::with_capacity(raw.len());
  for ch in raw.chars() {
    match ch {
      '\\' | '"' => {
        out.push('\\');
        out.push(ch);
      },
      _ => out.push(ch),
    }
  }
  out
}

fn quote_js(raw: &str) -> String {
  serde_json::to_string(raw).unwrap_or_else(|_| "\"\"".to_string())
}

fn quote_gherkin(raw: &str) -> String {
  let mut out = String::with_capacity(raw.len() + 2);
  out.push('"');
  for ch in raw.chars() {
    match ch {
      '\\' | '"' => {
        out.push('\\');
        out.push(ch);
      },
      '\n' | '\r' => out.push(' '),
      _ => out.push(ch),
    }
  }
  out.push('"');
  out
}

fn sanitize_inline(raw: &str) -> String {
  raw
    .chars()
    .map(|ch| match ch {
      '\n' | '\r' | '\u{2028}' | '\u{2029}' => ' ',
      _ => ch,
    })
    .collect()
}

fn now_epoch_ms() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .ok()
    .and_then(|d| u64::try_from(d.as_millis()).ok())
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::types::{AnnotationBatchState, AnnotationIntent, AnnotationKind};
  use ferridriver_codegen::{Action, ClickOptions, RecordedAction};

  fn sample_batch() -> AnnotationBatch {
    AnnotationBatch {
      id: "ann_01".to_string(),
      state: AnnotationBatchState::Pending,
      url: "http://localhost:3000/checkout".to_string(),
      title: "Checkout".to_string(),
      viewport_width: 1280.0,
      viewport_height: 720.0,
      device_pixel_ratio: 2.0,
      prompt: None,
      pins: vec![Annotation {
        id: "pin_1".to_string(),
        number: 1,
        kind: AnnotationKind::Element,
        intent: AnnotationIntent::Layout,
        note: "Increase button padding".to_string(),
        trusted_human_input: true,
        author: None,
        target: PinTarget {
          interactive_locator: Some("button[data-testid=\"pay-now\"]".to_string()),
          exact_selector: Some("#checkout-footer > button.primary".to_string()),
          tag: "button".to_string(),
          test_id: Some("pay-now".to_string()),
          rect: ViewportRect {
            x: 100.0,
            y: 200.0,
            width: 120.0,
            height: 36.0,
          },
          ..PinTarget::default()
        },
        source: None,
        css: None,
        causal: None,
        flow: Some(Box::new(Flow {
          url: "http://localhost:3000/checkout".to_string(),
          steps: vec![FlowStep {
            number: 1,
            action: RecordedAction::on_first_page(Action::Click {
              selector: "#open-summary".to_string(),
              locator: "locator('#open-summary')".to_string(),
              options: ClickOptions::default(),
            }),
            at_ms: 0,
            note: None,
            image_uri: None,
            after: None,
          }],
          ..Flow::default()
        })),
        page_url: None,
        drop_crop_artifact: None,
        before_clean_path: None,
        baseline: None,
        related: Vec::new(),
        edits: Vec::new(),
        proposed_image_uri: None,
        strokes: Vec::new(),
        status: crate::types::PinStatus::Open,
        thread: Vec::new(),
        created_at_ms: 1_700_000_000_000,
      }],
      before_clean_path: None,
      annotated_image_path: None,
      before_clean_uri: None,
      annotated_image_uri: None,
      tampered: false,
      created_at_ms: 1_700_000_000_000,
      console_error_baseline: 0,
      page_error_baseline: 0,
      last_verification: None,
    }
  }

  #[test]
  fn guardrail_report_passed_semantics() {
    let clean = GuardrailReport::default();
    assert!(clean.passed());

    let mut with_overflow = clean.clone();
    with_overflow.horizontal_overflow = true;
    assert!(!with_overflow.passed());

    let mut with_console_err = clean.clone();
    with_console_err.post_settle_console_errors = 1;
    assert!(!with_console_err.passed());

    let mut with_mobile_ok = clean.clone();
    with_mobile_ok.mobile_horizontal_overflow = Some(false);
    assert!(with_mobile_ok.passed());

    let mut with_mobile_fail = clean;
    with_mobile_fail.mobile_horizontal_overflow = Some(true);
    assert!(!with_mobile_fail.passed());
  }

  #[test]
  fn geometry_and_style_deltas_are_factual() {
    let before = ViewportRect {
      x: 10.0,
      y: 20.0,
      width: 100.0,
      height: 40.0,
    };
    let after = ViewportRect {
      x: 14.0,
      y: 18.0,
      width: 124.0,
      height: 48.0,
    };
    let delta = compute_geometry_delta(before, after);
    assert!((delta.dx - 4.0).abs() < f64::EPSILON);
    assert!((delta.dy - (-2.0)).abs() < f64::EPSILON);
    assert!((delta.dw - 24.0).abs() < f64::EPSILON);
    assert!((delta.dh - 8.0).abs() < f64::EPSILON);

    let before_styles = vec![
      ("padding".to_string(), "8px 12px".to_string()),
      ("color".to_string(), "rgb(15, 23, 42)".to_string()),
    ];
    let after_styles = vec![
      ("padding".to_string(), "12px 20px".to_string()),
      ("color".to_string(), "rgb(15, 23, 42)".to_string()),
    ];
    let style_deltas = compute_style_deltas(&before_styles, &after_styles);
    assert_eq!(
      style_deltas,
      vec![StyleDelta {
        property: "padding".to_string(),
        before: "8px 12px".to_string(),
        after: "12px 20px".to_string(),
      }]
    );
  }

  #[test]
  fn wcag_contrast_ratio_calculation() {
    let white = ["rgb(255, 255, 255)".to_string()];
    let black_on_white = compute_wcag_contrast_ratio("rgb(0, 0, 0)", &white);
    assert!(black_on_white.is_some_and(|r| (r - 21.0).abs() < 0.05));
    assert!(!is_contrast_failed(true, black_on_white, 14.0, 400));

    let low = compute_wcag_contrast_ratio("rgb(180, 180, 180)", &white);
    assert!(low.is_some_and(|r| r < 3.0));
    assert!(is_contrast_failed(true, low, 14.0, 400));
    assert!(!is_contrast_failed(false, low, 14.0, 400));
  }

  #[test]
  fn graduated_check_includes_setup_locator_and_invariants() {
    let batch = sample_batch();
    let results = vec![PinVerifyResult {
      pin_id: "pin_1".to_string(),
      number: 1,
      status: PinVerifyStatus::Verified,
      relocated: true,
      changed: Some(true),
      healthy: true,
      matched_by: Some("exact_selector".to_string()),
      geometry_delta: None,
      style_deltas: Vec::new(),
      pixel_diff_percent: Some(8.5),
      edits: Vec::new(),
      related: Vec::new(),
      replay: None,
      guardrails: GuardrailReport::default(),
    }];

    let graduated = generate_graduated_check(&batch, &results);
    assert!(
      graduated
        .script
        .contains("await page.goto(\"http://localhost:3000/checkout\");")
    );
    assert!(
      graduated
        .script
        .contains("await page.locator('#open-summary').click();")
    );
    assert!(
      graduated
        .script
        .contains("page.locator(\"button[data-testid=\\\"pay-now\\\"]\")")
    );
    assert!(graduated.script.contains("await expect(pin1).toBeVisible();"));
    assert!(graduated.script.contains("expect(hasHorizontalOverflow).toBe(false);"));
    assert!(graduated.script.contains("expect(consoleErrors).toHaveLength(0);"));

    assert!(
      graduated
        .bdd
        .contains("Given I navigate to \"http://localhost:3000/checkout\"")
    );
    assert!(graduated.bdd.contains("When I click \"#open-summary\""));
    assert!(
      graduated
        .bdd
        .contains("Then \"button[data-testid=\\\"pay-now\\\"]\" should be visible")
    );
  }

  #[test]
  fn favicon_404_console_errors_are_ignored_while_real_errors_remain() {
    assert!(is_ignorable_favicon_error(
      "Failed to load resource: the server responded with a status of 404 (Not Found)",
      "http://localhost:3000/favicon.ico",
    ));
    assert!(is_ignorable_favicon_error(
      "Failed to load resource: net::ERR_ABORTED",
      "https://example.com/favicon.ico?v=1",
    ));
    assert!(is_ignorable_favicon_error(
      "GET http://localhost:3000/favicon.ico 404 (Not Found)",
      "",
    ));

    // Real 404s on API or page assets must NOT be ignored.
    assert!(!is_ignorable_favicon_error(
      "Failed to load resource: the server responded with a status of 404 (Not Found)",
      "http://localhost:3000/api/checkout",
    ));
    // Non-network JS errors mentioning unrelated scripts must NOT be ignored.
    assert!(!is_ignorable_favicon_error(
      "Uncaught TypeError: Cannot read properties of undefined",
      "http://localhost:3000/app.js",
    ));
  }

  fn pin_noted(note: &str) -> Annotation {
    let mut pin = sample_batch().pins.remove(0);
    pin.note = note.to_string();
    pin.target.inner_text = Some("Pay now".to_string());
    pin
  }

  #[test]
  fn only_a_note_about_the_element_itself_asks_for_removal() {
    for note in [
      "remove this",
      "Delete it.",
      "please remove the Pay button",
      "drop",
      "Remove this entire button",
    ] {
      assert!(asks_for_removal(&pin_noted(note)), "{note}");
    }
    for note in [
      "remove the button border",
      "don't remove this",
      "bigger, then remove it",
      "remove padding",
      "",
    ] {
      assert!(!asks_for_removal(&pin_noted(note)), "{note}");
    }
  }

  #[test]
  fn positional_selectors_are_the_ones_a_sibling_can_take_over() {
    for selector in ["ul > li:nth-of-type(2)", "main > button", "#list > li", "p"] {
      assert!(is_positional(selector), "{selector}");
    }
    for selector in [
      "#pay",
      "main > #pay",
      "[data-testid=\"a > b\"]",
      "role=button[name=\"Pay now\"]",
    ] {
      assert!(!is_positional(selector), "{selector}");
    }
  }

  #[test]
  fn test_id_selector_uses_the_attribute_the_id_came_from() {
    let target = |html: &str| PinTarget {
      test_id: Some("save \"x\"".to_string()),
      outer_html: Some(html.to_string()),
      ..PinTarget::default()
    };
    assert_eq!(
      test_id_selector(&target("<button class=\"b\" data-cy=\"save &quot;x&quot;\">")).as_deref(),
      Some("[data-cy=\"save \\\"x\\\"\"]")
    );
    assert_eq!(
      test_id_selector(&target("")).as_deref(),
      Some("[data-testid=\"save \\\"x\\\"\"]")
    );
  }

  #[test]
  fn documents_differ_by_url_and_client_side_route() {
    assert!(same_document_url("https://a.test/x#top", "https://a.test/x"));
    assert!(!same_document_url("https://a.test/#/cart", "https://a.test/#/home"));
    assert!(!same_document_url("https://a.test/x?id=1", "https://a.test/x?id=2"));
  }

  #[test]
  fn graduated_check_enters_frames_and_never_asserts_an_unwanted_removal() {
    let mut batch = sample_batch();
    batch.pins[0].note = "bigger\u{2028}alert(1)".to_string();
    batch.pins[0].target.frame_path = vec!["#checkout".to_string()];
    let mut region = batch.pins[0].clone();
    region.id = "pin_2".to_string();
    region.number = 2;
    region.kind = AnnotationKind::Region;
    region.target = PinTarget {
      tag: "region".to_string(),
      ..PinTarget::default()
    };
    batch.pins.push(region);
    let removed = PinVerifyResult {
      pin_id: "pin_1".to_string(),
      number: 1,
      status: PinVerifyStatus::Removed,
      relocated: false,
      changed: Some(true),
      healthy: true,
      matched_by: None,
      geometry_delta: None,
      style_deltas: Vec::new(),
      pixel_diff_percent: None,
      edits: Vec::new(),
      related: Vec::new(),
      replay: None,
      guardrails: GuardrailReport::default(),
    };
    let check = generate_graduated_check(&batch, &[removed]);
    assert!(check.script.contains("page.frameLocator(\"#checkout\").locator("));
    assert!(check.script.contains("await expect(pin1).toBeVisible();"));
    assert!(!check.script.contains("pin2 ="));
    assert!(!check.script.contains('\u{2028}'));
    assert!(check.bdd.contains("#checkout >> internal:control=enter-frame >> "));
  }

  #[test]
  fn a_preexisting_problem_passes_until_another_joins_it() {
    let mut report = GuardrailReport {
      contrast_failed: true,
      preexisting: vec![GuardrailKind::ContrastFailed],
      ..GuardrailReport::default()
    };
    assert!(report.passed());
    report.element_clipped = true;
    assert!(!report.passed());
  }

  #[test]
  fn css_values_match_across_notations_but_never_the_old_value() {
    let same = same_css_value;
    assert!(same("padding", "4px 8px", "8px 12px", "8.4px 12px"));
    assert!(!same("padding", "4px 8px", "8px 12px", "8px 12px 8px"));
    assert!(!same("border-top-width", "0px", "1px", "0px"));
    assert!(!same("letter-spacing", "0px", "0.5px", "0.1px"));
    assert!(same(
      "color",
      "rgb(0, 0, 0)",
      "rgb(21, 93, 252)",
      "oklch(0.546 0.245 262.881)"
    ));
    assert!(same("color", "rgb(0, 0, 0)", "#155DFC", "rgb(21, 93, 252)"));
    assert!(!same("color", "rgb(20, 20, 20)", "rgb(21, 21, 21)", "rgb(20, 20, 20)"));
    assert!(same("background-color", "red", "transparent", "rgba(0, 0, 0, 0)"));
    assert!(same("font-weight", "400", "bold", "700"));
    assert!(same("font-weight", "700", "400", "normal"));
    assert!(!same("font-weight", "400", "700", "600"));
    assert!(same("opacity", "1", "0.3", "0.30000001"));
    assert!(same(
      "box-shadow",
      "none",
      "rgb(0, 0, 0) 0px 2px 4px 0px",
      "rgba(0, 0, 0, 1) 0px 2.5px 4px 0px"
    ));
    assert!(same("display", "block", "flex", " Flex "));
    assert!(!same("display", "block", "flex", ""));
  }

  #[test]
  fn unmet_edits_name_wanted_and_actual_without_repeating_page_sized_values() {
    let edits = [
      PinEdit {
        property: "background-image".to_string(),
        before: "none".to_string(),
        after: "url(a.png)".to_string(),
      },
      PinEdit {
        property: "text".to_string(),
        before: "Pay".to_string(),
        after: "Pay\n now".to_string(),
      },
    ];
    let actual = [
      ("u".repeat(1_000_000), String::new()),
      ("now".to_string(), "Pay now".to_string()),
    ];
    let checks = check_edits(&edits, &actual);
    assert!(!checks[0].met && checks[0].actual.chars().count() == MAX_REPORTED_VALUE_CHARS + 1);
    assert!(checks[1].met);
    assert_eq!(checks[1].wanted, "Pay now");
    assert!(check_edits(&edits, &[]).iter().all(|check| !check.met));
  }

  #[test]
  fn graduated_check_asserts_the_edits() {
    let mut batch = sample_batch();
    batch.pins[0].target.inner_text = Some("Pay now".to_string());
    batch.pins[0].edits = vec![
      PinEdit {
        property: "color".to_string(),
        before: "rgb(0, 0, 0)".to_string(),
        after: "rgb(21, 93, 252)".to_string(),
      },
      PinEdit {
        property: "text".to_string(),
        before: "Pay".to_string(),
        after: "Buy".to_string(),
      },
    ];
    let mut check = generate_graduated_check(&batch, &[]);
    assert!(
      check
        .script
        .contains(r#"await expect(pin1).toHaveCSS("color", "rgb(21, 93, 252)");"#)
    );
    assert!(check.script.contains(r#"await expect(pin1).toContainText("Buy");"#));
    assert!(
      check
        .bdd
        .contains(r#"should have CSS "color" with value "rgb(21, 93, 252)""#)
    );

    // The source spells the color its own way, and that is what the check will read.
    let result = PinVerifyResult {
      pin_id: "pin_1".to_string(),
      number: 1,
      status: PinVerifyStatus::Verified,
      relocated: true,
      changed: Some(true),
      healthy: true,
      matched_by: None,
      geometry_delta: None,
      style_deltas: Vec::new(),
      pixel_diff_percent: None,
      edits: vec![EditCheck {
        property: "color".to_string(),
        wanted: "rgb(21, 93, 252)".to_string(),
        actual: "oklch(0.546 0.245 262.881)".to_string(),
        met: true,
      }],
      related: Vec::new(),
      replay: None,
      guardrails: GuardrailReport::default(),
    };
    batch.pins[0].target.inner_text = Some("Pay".to_string());
    check = generate_graduated_check(&batch, &[result]);
    assert!(
      check
        .script
        .contains(r#"toHaveCSS("color", "oklch(0.546 0.245 262.881)")"#)
    );
    assert!(check.script.contains(r#"await expect(pin1).toHaveText("Buy");"#));
  }
}
