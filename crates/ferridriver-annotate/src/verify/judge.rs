//! The verdict on a pin from what was seen of it.

use ferridriver::error::{FerriError, Result};
use ferridriver::page::Page;

use super::guardrails::build_guardrails;
use super::locate::{Subject, pin_page_url};
use super::look::{ElementCheck, PinLook};
use super::probes::PageState;
use crate::flow::{DifferenceKind, Flow, FlowReplay, Ground};
use crate::types::{
  Annotation, AnnotationIntent, GeometryDelta, GuardrailKind, GuardrailReport, PinVerifyResult, PinVerifyStatus,
  StyleDelta, ViewportRect,
};

/// Size and position differences below this are layout rounding.
pub(super) const GEOMETRY_EPSILON_PX: f64 = 0.5;

/// Do a flow again in a browser context of its own, so that neither the person's page nor their
/// session is touched.
pub(super) async fn replay_apart(page: &Page, flow: &Flow, anywhere: bool) -> Result<FlowReplay> {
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
pub(super) fn judge_flow(pin: &Annotation, replay: Result<FlowReplay>) -> PinVerifyResult {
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

pub(super) fn judge_pin(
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

pub(super) fn pin_passed(pin: &Annotation, result: &PinVerifyResult) -> bool {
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
pub(super) fn asks_for_removal(pin: &Annotation) -> bool {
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
