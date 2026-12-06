//! Cross-frame native `<select>` hit-testing and option selection.
//!
//! Headless browsers render native single-select `<select>` popups outside the
//! page compositor surface, so screencast viewers cannot see them. This module
//! locates a `<select>` element at top-level viewport CSS coordinates `(x, y)`
//! — descending through nested iframes up to [`MAX_FRAME_DEPTH`] levels while
//! translating coordinates across each iframe's border and padding — and
//! selects an option by index with standard DOM `input` and `change` events.
//!
//! Implemented strictly through [`crate::Frame::eval_with`] and
//! [`crate::Frame::child_frames`], so behavior is identical across Chromium
//! (CDP), Firefox (`BiDi`), and `WebKit`.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::{FerriError, Result};
use crate::page::Page;

/// Maximum iframe nesting depth traversed during picker hit-testing.
pub const MAX_FRAME_DEPTH: usize = 8;

/// Tolerance in CSS pixels when matching an iframe DOM rect against a child
/// frame's bounding box (accounts for sub-pixel layout rounding).
const FRAME_MATCH_TOLERANCE_PX: f64 = 1.5;

/// One `<option>` entry inside a native `<select>` dropdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativePickerOption {
  pub label: String,
  pub selected: bool,
  pub disabled: bool,
}

/// Geometry and options of a hit-tested native single-select `<select>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativePicker {
  /// Child-frame indices from the main frame down to the owning iframe.
  /// Empty when the `<select>` lives in the main frame.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub frame_path: Vec<usize>,
  /// Left edge in top-level viewport CSS pixels.
  pub x: f64,
  /// Top edge in top-level viewport CSS pixels.
  pub y: f64,
  /// Element width in CSS pixels.
  pub width: f64,
  /// Element height in CSS pixels.
  pub height: f64,
  /// Options in DOM order.
  pub options: Vec<NativePickerOption>,
}

/// Iframe border-box and content-box offset returned by the in-frame probe.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FrameHit {
  pub left: f64,
  pub top: f64,
  pub offset_x: f64,
  pub offset_y: f64,
}

/// Payload passed to [`PICKER_PROBE_FN`] inside each frame.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeArg {
  x: f64,
  y: f64,
  choice: Option<usize>,
}

/// Result returned by [`PICKER_PROBE_FN`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ProbeResult {
  None,
  Frame {
    left: f64,
    top: f64,
    #[serde(rename = "offsetX")]
    offset_x: f64,
    #[serde(rename = "offsetY")]
    offset_y: f64,
  },
  Picker {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    options: Vec<NativePickerOption>,
  },
  Selected {
    chosen: bool,
  },
}

/// Evaluates inside a single frame: walks open shadow roots at `(x, y)`,
/// reports iframe offsets for descent, or inspects/selects a single-select
/// `<select>` element.
const PICKER_PROBE_FN: &str = r"({ x, y, choice }) => {
  let el = document.elementFromPoint(x, y);
  while (el && el.shadowRoot) {
    const inner = el.shadowRoot.elementFromPoint(x, y);
    if (!inner || inner === el) break;
    el = inner;
  }
  if (!el) return { kind: 'none' };
  if (el instanceof HTMLIFrameElement || el instanceof HTMLFrameElement) {
    const box = el.getBoundingClientRect();
    const style = getComputedStyle(el);
    return {
      kind: 'frame',
      left: box.left,
      top: box.top,
      offsetX: box.left + el.clientLeft + (parseFloat(style.paddingLeft) || 0),
      offsetY: box.top + el.clientTop + (parseFloat(style.paddingTop) || 0),
    };
  }
  if (el instanceof HTMLOptionElement || el instanceof HTMLOptGroupElement) {
    el = el.closest('select');
  } else if (el instanceof Element && !(el instanceof HTMLSelectElement)) {
    el = el.closest('select');
  }
  if (!(el instanceof HTMLSelectElement) || el.disabled || el.multiple || el.size > 1) {
    return { kind: 'none' };
  }
  if (choice !== null && choice !== undefined) {
    const option = el.options[choice];
    const groupDisabled = option && option.parentElement instanceof HTMLOptGroupElement && option.parentElement.disabled;
    if (!option || option.disabled || groupDisabled) {
      return { kind: 'selected', chosen: false };
    }
    el.selectedIndex = choice;
    el.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return { kind: 'selected', chosen: true };
  }
  el.focus();
  const box = el.getBoundingClientRect();
  const options = Array.from(el.options).map((option) => ({
    label: option.label || option.text,
    selected: option.selected,
    disabled: option.disabled || (option.parentElement instanceof HTMLOptGroupElement && option.parentElement.disabled),
  }));
  return {
    kind: 'picker',
    x: box.left,
    y: box.top,
    width: box.width,
    height: box.height,
    options,
  };
}";

fn validate_point(x: f64, y: f64) -> Result<()> {
  if !x.is_finite() || !y.is_finite() {
    return Err(FerriError::invalid_argument(
      "coordinates",
      format!("picker coordinates must be finite numbers, got ({x}, {y})"),
    ));
  }
  Ok(())
}

/// Translate the local hit point and accumulated top-level origin when
/// descending into a child iframe whose content box begins at
/// `(hit.offset_x, hit.offset_y)` in the parent frame's coordinate space.
#[must_use]
pub(crate) fn translate_into_frame(point: (f64, f64), origin: (f64, f64), hit: FrameHit) -> ((f64, f64), (f64, f64)) {
  let next_point = (point.0 - hit.offset_x, point.1 - hit.offset_y);
  let next_origin = (origin.0 + hit.offset_x, origin.1 + hit.offset_y);
  (next_point, next_origin)
}

/// Whether a child frame element's top-level bounding box `(box_x, box_y)`
/// matches the iframe element hit at `(hit.left, hit.top)` relative to `origin`.
#[must_use]
pub(crate) fn frame_box_matches(box_x: f64, box_y: f64, origin: (f64, f64), hit: FrameHit) -> bool {
  (box_x - (origin.0 + hit.left)).abs() <= FRAME_MATCH_TOLERANCE_PX
    && (box_y - (origin.1 + hit.top)).abs() <= FRAME_MATCH_TOLERANCE_PX
}

/// Shift a frame-local picker bounding box into top-level viewport coordinates
/// and attach the traversed frame path.
#[must_use]
pub(crate) fn translate_picker_to_viewport(
  mut picker: NativePicker,
  origin: (f64, f64),
  frame_path: Vec<usize>,
) -> NativePicker {
  picker.x += origin.0;
  picker.y += origin.1;
  picker.frame_path = frame_path;
  picker
}

enum ProbeOutcome {
  Picker(Option<NativePicker>),
  Selected(bool),
}

async fn probe_frames(page: &Arc<Page>, x: f64, y: f64, choice: Option<usize>) -> Result<ProbeOutcome> {
  validate_point(x, y)?;

  let mut frame = page.main_frame();
  let mut point = (x, y);
  let mut origin = (0.0_f64, 0.0_f64);
  let mut frame_path = Vec::new();

  for _ in 0..MAX_FRAME_DEPTH {
    let arg = ProbeArg {
      x: point.0,
      y: point.1,
      choice,
    };
    let result: ProbeResult = frame.eval_with(PICKER_PROBE_FN, &arg).await?;
    match result {
      ProbeResult::None => {
        return Ok(if choice.is_some() {
          ProbeOutcome::Selected(false)
        } else {
          ProbeOutcome::Picker(None)
        });
      },
      ProbeResult::Picker {
        x,
        y,
        width,
        height,
        options,
      } => {
        let picker = translate_picker_to_viewport(
          NativePicker {
            frame_path: Vec::new(),
            x,
            y,
            width,
            height,
            options,
          },
          origin,
          frame_path,
        );
        return Ok(ProbeOutcome::Picker(Some(picker)));
      },
      ProbeResult::Selected { chosen } => {
        return Ok(ProbeOutcome::Selected(chosen));
      },
      ProbeResult::Frame {
        left,
        top,
        offset_x,
        offset_y,
      } => {
        let hit = FrameHit {
          left,
          top,
          offset_x,
          offset_y,
        };
        let mut matched = None;
        for (child_index, child) in frame.child_frames().into_iter().enumerate() {
          let Ok(element) = child.frame_element().await else {
            continue;
          };
          let Ok(Some(bbox)) = element.bounding_box().await else {
            continue;
          };
          if frame_box_matches(bbox.x, bbox.y, origin, hit) {
            matched = Some((child_index, child));
            break;
          }
        }
        let Some((child_index, next_frame)) = matched else {
          return Ok(if choice.is_some() {
            ProbeOutcome::Selected(false)
          } else {
            ProbeOutcome::Picker(None)
          });
        };
        frame_path.push(child_index);
        let (next_point, next_origin) = translate_into_frame(point, origin, hit);
        point = next_point;
        origin = next_origin;
        frame = next_frame;
      },
    }
  }

  Ok(if choice.is_some() {
    ProbeOutcome::Selected(false)
  } else {
    ProbeOutcome::Picker(None)
  })
}

/// Inspect the element at top-level CSS viewport coordinates `(x, y)` on
/// `page`, traversing nested iframes up to [`MAX_FRAME_DEPTH`] levels.
///
/// Returns `Ok(Some(picker))` when `(x, y)` hits an enabled single-select
/// `<select>` element (focusing it and returning its options and top-level
/// bounding rect), or `Ok(None)` otherwise.
///
/// # Errors
///
/// Returns [`FerriError::InvalidArgument`] when coordinates are non-finite, or
/// any backend evaluation error while probing frames.
pub async fn hit_test(page: &Arc<Page>, x: f64, y: f64) -> Result<Option<NativePicker>> {
  match probe_frames(page, x, y, None).await? {
    ProbeOutcome::Picker(picker) => Ok(picker),
    ProbeOutcome::Selected(_) => Ok(None),
  }
}

/// Select the option at `index` of the native `<select>` element located at
/// top-level CSS viewport coordinates `(x, y)` on `page`, traversing nested
/// iframes up to [`MAX_FRAME_DEPTH`] levels and dispatching standard DOM
/// `input` and `change` events.
///
/// Returns `Ok(true)` if the option was selected, or `Ok(false)` when `(x, y)`
/// does not hit an enabled single-select `<select>` or `index` refers to a
/// missing/disabled option.
///
/// # Errors
///
/// Returns [`FerriError::InvalidArgument`] when coordinates are non-finite, or
/// any backend evaluation error while probing frames.
pub async fn select_option(page: &Arc<Page>, x: f64, y: f64, index: usize) -> Result<bool> {
  match probe_frames(page, x, y, Some(index)).await? {
    ProbeOutcome::Selected(chosen) => Ok(chosen),
    ProbeOutcome::Picker(_) => Ok(false),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn validates_finite_coordinates() {
    assert!(validate_point(0.0, 0.0).is_ok());
    assert!(validate_point(123.5, 456.25).is_ok());
    assert!(validate_point(f64::NAN, 10.0).is_err());
    assert!(validate_point(10.0, f64::INFINITY).is_err());
    assert!(validate_point(f64::NEG_INFINITY, 0.0).is_err());
  }

  #[test]
  fn translates_coordinates_through_nested_iframe_borders_and_padding() {
    // Click at top-level (250, 180).
    // Outer iframe at (100, 50) with 2px border + 8px padding => content starts at (110, 60).
    let outer = FrameHit {
      left: 100.0,
      top: 50.0,
      offset_x: 110.0,
      offset_y: 60.0,
    };
    let (p1, o1) = translate_into_frame((250.0, 180.0), (0.0, 0.0), outer);
    assert!((p1.0 - 140.0).abs() < f64::EPSILON);
    assert!((p1.1 - 120.0).abs() < f64::EPSILON);
    assert!((o1.0 - 110.0).abs() < f64::EPSILON);
    assert!((o1.1 - 60.0).abs() < f64::EPSILON);

    // Inner iframe at local (40, 30) with 1px border + 4px padding => local content starts at (45, 35).
    let inner = FrameHit {
      left: 40.0,
      top: 30.0,
      offset_x: 45.0,
      offset_y: 35.0,
    };
    let (p2, o2) = translate_into_frame(p1, o1, inner);
    assert!((p2.0 - 95.0).abs() < f64::EPSILON);
    assert!((p2.1 - 85.0).abs() < f64::EPSILON);
    assert!((o2.0 - 155.0).abs() < f64::EPSILON);
    assert!((o2.1 - 95.0).abs() < f64::EPSILON);

    // `<select>` inside inner iframe at local (12, 8) maps to top-level (167, 103).
    let local = NativePicker {
      frame_path: Vec::new(),
      x: 12.0,
      y: 8.0,
      width: 120.0,
      height: 28.0,
      options: vec![
        NativePickerOption {
          label: "Alpha".into(),
          selected: true,
          disabled: false,
        },
        NativePickerOption {
          label: "Beta".into(),
          selected: false,
          disabled: true,
        },
      ],
    };
    let viewport = translate_picker_to_viewport(local, o2, vec![0, 2]);
    assert_eq!(viewport.frame_path, vec![0, 2]);
    assert!((viewport.x - 167.0).abs() < f64::EPSILON);
    assert!((viewport.y - 103.0).abs() < f64::EPSILON);
    assert!((viewport.width - 120.0).abs() < f64::EPSILON);
    assert!((viewport.height - 28.0).abs() < f64::EPSILON);
    assert_eq!(viewport.options.len(), 2);
  }

  #[test]
  fn frame_box_matching_allows_subpixel_rounding_and_rejects_sibling_iframes() {
    let hit = FrameHit {
      left: 40.0,
      top: 30.0,
      offset_x: 45.0,
      offset_y: 35.0,
    };
    let origin = (110.0, 60.0);
    // Exact border-box match at (150, 90)
    assert!(frame_box_matches(150.0, 90.0, origin, hit));
    // Subpixel rounding within tolerance
    assert!(frame_box_matches(150.75, 89.5, origin, hit));
    // Sibling iframe further right or lower
    assert!(!frame_box_matches(160.0, 90.0, origin, hit));
    assert!(!frame_box_matches(150.0, 95.0, origin, hit));
  }

  #[test]
  fn probe_results_deserialize_all_variants() {
    let none: ProbeResult = serde_json::from_value(serde_json::json!({ "kind": "none" })).unwrap();
    assert_eq!(none, ProbeResult::None);

    let frame: ProbeResult = serde_json::from_value(serde_json::json!({
      "kind": "frame",
      "left": 10.0,
      "top": 20.0,
      "offsetX": 14.0,
      "offsetY": 24.0,
    }))
    .unwrap();
    assert_eq!(
      frame,
      ProbeResult::Frame {
        left: 10.0,
        top: 20.0,
        offset_x: 14.0,
        offset_y: 24.0,
      }
    );

    let picker: ProbeResult = serde_json::from_value(serde_json::json!({
      "kind": "picker",
      "x": 5.0,
      "y": 6.0,
      "width": 100.0,
      "height": 24.0,
      "options": [
        { "label": "One", "selected": true, "disabled": false },
        { "label": "Two", "selected": false, "disabled": true },
      ],
    }))
    .unwrap();
    assert!(matches!(picker, ProbeResult::Picker { ref options, .. } if options.len() == 2));

    let selected: ProbeResult =
      serde_json::from_value(serde_json::json!({ "kind": "selected", "chosen": true })).unwrap();
    assert_eq!(selected, ProbeResult::Selected { chosen: true });
  }

  #[test]
  fn native_picker_serializes_top_level_without_empty_frame_path() {
    let picker = NativePicker {
      frame_path: Vec::new(),
      x: 10.0,
      y: 20.0,
      width: 150.0,
      height: 32.0,
      options: vec![NativePickerOption {
        label: "Choice A".into(),
        selected: true,
        disabled: false,
      }],
    };
    let wire = serde_json::to_value(&picker).unwrap();
    assert!(wire.get("framePath").is_none());
    let back: NativePicker = serde_json::from_value(wire).unwrap();
    assert_eq!(back, picker);
  }
}
