//! Watches a pin until it has changed or its time is up.

use std::path::Path;
use std::time::{Duration, Instant};

use ferridriver::error::Result;
use ferridriver::page::Page;

use super::before_after::union_rects;
use super::edits::{check_edits, complete_text};
use super::judge::{GEOMETRY_EPSILON_PX, asks_for_removal, compute_geometry_delta, compute_style_deltas};
use super::locate::{Located, RelocateOutcome, Subject, relocate};
use super::probes::{PageState, READ_PAGE_STATE_JS, read_page_state, scroll_to, settle_page};
use crate::types::{
  Annotation, AnnotationBatch, AnnotationIntent, AnnotationKind, EditCheck, GeometryDelta, GuardrailKind, PinBaseline,
  StyleDelta, ViewportRect,
};
use crate::{composite, flow};

/// Interval between looks at a pin that has not changed yet.
pub(super) const CHANGE_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// How long an element that is meant to go must stay gone, since a hot update may remount it.
const REMOUNT_GRACE: Duration = Duration::from_millis(500);

/// Changed-pixel percentage below which a region counts as unchanged.
const PIXEL_CHANGE_MIN_PERCENT: f64 = 0.05;

/// The clean screenshot a pin's rect refers to.
pub(super) fn pin_before_png<'a>(pin: &'a Annotation, batch: &'a AnnotationBatch) -> Option<&'a Path> {
  pin.before_clean_path.as_deref().or(batch.before_clean_path.as_deref())
}

/// Whether the page was loaded again since the pin was dropped.
pub(super) fn is_new_document(pin: &Annotation, document: f64) -> bool {
  let dropped_in = pin.baseline.as_ref().map(|baseline| baseline.document_origin_ms);
  dropped_in.is_some_and(|dropped_in| (dropped_in - document).abs() > 1.0)
}

/// Compare the page with the screenshot of the drop, if they show the same part of it, and answer
/// the new one.
pub(super) async fn compare_pixels(
  page: &Page,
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

pub(super) async fn read_png(path: Option<&Path>) -> Option<Vec<u8>> {
  tokio::fs::read(path?).await.ok()
}

/// What one element of a pin looked like.
pub(super) enum ElementCheck {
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
  pub(super) fn located(&self) -> Option<&Located> {
    match self {
      Self::Found { located, .. } => Some(located),
      Self::Removed | Self::Ambiguous(_) => None,
    }
  }

  pub(super) fn changed(&self) -> bool {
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
pub(super) struct PinLook {
  /// `None` for a region pin, which marks an area rather than an element.
  pub(super) target: Option<ElementCheck>,
  pub(super) region_diff: Option<f64>,
  pub(super) related: Vec<ElementCheck>,
  pub(super) edits: Vec<EditCheck>,
}

impl PinLook {
  pub(super) fn elements(&self) -> impl Iterator<Item = &ElementCheck> {
    self.target.iter().chain(&self.related)
  }

  pub(super) fn rects(&self) -> impl Iterator<Item = ViewportRect> {
    self.elements().filter_map(ElementCheck::located).map(|l| l.rect)
  }

  pub(super) fn changed(&self) -> bool {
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
pub(super) struct Evidence {
  pub(super) geometry: GeometryDelta,
  pub(super) styles: Vec<StyleDelta>,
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
pub(super) async fn watch_pin(
  page: &Page,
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
async fn prepare_view(page: &Page, pin: &Annotation, document: &mut f64, anywhere: bool) -> PageState {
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
    state = page.evaluate(READ_PAGE_STATE_JS).await.unwrap_or(state);
  }
  state
}

async fn look_at_pin(
  page: &Page,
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
  page: &Page,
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

/// Move the pointer to match the hover state at capture.
async fn move_pointer(page: &Page, pointer: Pointer) {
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
pub(super) async fn redo_steps(page: &Page, pin: &Annotation, anywhere: bool) {
  let Some(ref flow) = pin.flow else { return };
  if pin.kind == AnnotationKind::Flow || !(anywhere || flow.replays_freely()) {
    return;
  }
  let kit = crate::recording::kit(&flow.id);
  if let Err(error) = flow::redo(page, flow, &kit.secrets).await {
    tracing::debug!(target: "ferridriver::annotate::verify", %error, "cannot get back to where the pin was dropped");
  }
}
