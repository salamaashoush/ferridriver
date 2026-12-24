//! Whether the edits a pin asks for are in the page.

use crate::resolver::parse_css_color;
use crate::types::{EditCheck, PinEdit, PinTarget};

/// [`PinEdit::property`] naming the element's text rather than a CSS property.
pub(super) const TEXT_EDIT: &str = "text";

/// Longest computed value repeated in a report.
pub(super) const MAX_REPORTED_VALUE_CHARS: usize = 200;

/// The captured text, unless capture truncated it.
pub(super) fn complete_text(target: &PinTarget) -> Option<&str> {
  target
    .inner_text
    .as_deref()
    .filter(|text| !text.is_empty() && !text.ends_with('\u{2026}') && text.chars().count() < 200)
}

/// Hold each requested edit against the element's current values, `(own, whole)` per edit. An
/// element that was not found has none.
pub(super) fn check_edits(edits: &[PinEdit], actual: &[(String, String)]) -> Vec<EditCheck> {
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
pub(super) fn same_css_value(property: &str, before: &str, wanted: &str, actual: &str) -> bool {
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
