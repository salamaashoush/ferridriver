//! Finds the element of a pin again.

use ferridriver::locator::Locator;
use ferridriver::page::Page;

use super::edits::{TEXT_EDIT, complete_text};
use super::graduate::quote_js;
use super::probes::{ElementInspection, INSPECT_ELEMENT_JS, InspectArg, InspectBaseline, MatchOutcome};
use crate::location::DOM_LIB_JS;
use crate::resolver::{BACKDROP_LIB_JS, aria_role};
use crate::types::{
  Annotation, AnnotationIntent, ElementBaseline, GuardrailKind, PinBaseline, PinEdit, PinTarget, ViewportRect,
};

/// Attributes that carry a test id, in the order pins look for one.
const TEST_ID_ATTRS: [&str; 5] = ["data-testid", "data-test-id", "data-test", "data-cy", "data-qa"];

/// Position of an iframe's own viewport within its parent document.
const FRAME_ORIGIN_JS: &str = r"(el) => {
  const r = el.getBoundingClientRect();
  const cs = getComputedStyle(el);
  return [r.x + el.clientLeft + (parseFloat(cs.paddingLeft) || 0), r.y + el.clientTop + (parseFloat(cs.paddingTop) || 0)];
}";

pub(super) struct Located {
  pub(super) strategy: &'static str,
  pub(super) info: ElementInspection,
  /// The inspected rect in top-level viewport coordinates.
  pub(super) rect: ViewportRect,
}

pub(super) enum RelocateOutcome {
  Unique(Box<Located>),
  Ambiguous,
  Removed,
  Failed(String),
}

/// The page a pin was dropped on, when the pin records one.
pub(super) fn pin_page_url(pin: &Annotation) -> Option<&str> {
  pin.page_url.as_deref()
}

/// Whether two URLs name the same document. The fragment only counts when it is a client-side
/// route.
pub(super) fn same_document_url(a: &str, b: &str) -> bool {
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
pub(super) struct Subject<'a> {
  pub(super) target: &'a PinTarget,
  pub(super) baseline: Option<&'a PinBaseline>,
  pub(super) before_styles: &'a [(String, String)],
  pub(super) edits: &'a [PinEdit],
  /// Whether the request is to change its text, so different text does not mean another element.
  pub(super) rewords: bool,
}

impl<'a> Subject<'a> {
  pub(super) fn main(pin: &'a Annotation) -> Self {
    Self {
      target: &pin.target,
      baseline: pin.baseline.as_ref(),
      before_styles: pin.css.as_ref().map_or(&[], |css| css.computed.as_slice()),
      edits: &pin.edits,
      rewords: pin.intent == AnnotationIntent::Copy || pin.edits.iter().any(|edit| edit.property == TEXT_EDIT),
    }
  }

  pub(super) fn related(pin: &'a Annotation) -> impl Iterator<Item = Self> {
    pin.related.iter().map(|related| Self {
      target: &related.target,
      baseline: related.baseline.as_ref(),
      before_styles: related.css.as_ref().map_or(&[], |css| css.computed.as_slice()),
      edits: &[],
      rewords: pin.intent == AnnotationIntent::Copy,
    })
  }

  pub(super) fn element(&self) -> Option<&'a ElementBaseline> {
    self.baseline.and_then(|baseline| baseline.element.as_ref())
  }

  /// Guardrails `located` trips now that it did not trip at capture.
  pub(super) fn newly_tripped(&self, located: &Located) -> Vec<GuardrailKind> {
    let page_overflowed = self.baseline.is_some_and(|before| before.horizontal_overflow);
    let mut tripped = located.info.tripped();
    tripped.retain(|kind| {
      !(self.element().is_some_and(|before| before.tripped.contains(kind))
        || (page_overflowed && *kind == GuardrailKind::HorizontalOverflow))
    });
    tripped
  }
}

/// Re-locate `target` using ranked strategies in order: `exact_selector` -> `test_id` -> `aria` ->
/// `interactive_locator`. A strategy counts only when it matches exactly one element and that
/// element is still the pinned one.
pub(super) async fn relocate(page: &Page, subject: &Subject<'_>) -> RelocateOutcome {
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
    let info: ElementInspection = match locator.evaluate(&inspect).arg(&arg).await {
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

pub(super) fn non_blank(value: Option<&str>) -> Option<&str> {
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
pub(super) fn is_positional(selector: &str) -> bool {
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

fn scoped_locator(page: &Page, frame_path: &[String], selector: &str) -> Locator {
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

async fn frame_is_gone(page: &Page, frame_path: &[String]) -> bool {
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
async fn frame_origin(page: &Page, frame_path: &[String]) -> (f64, f64) {
  let mut origin = (0.0, 0.0);
  for (depth, iframe) in frame_path.iter().enumerate() {
    let parents = frame_path.get(..depth).unwrap_or_default();
    let (x, y): (f64, f64) = scoped_locator(page, parents, iframe)
      .evaluate(FRAME_ORIGIN_JS)
      .await
      .unwrap_or_default();
    origin.0 += x;
    origin.1 += y;
  }
  origin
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
