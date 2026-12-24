//! Size, spacing and computed styles of an element, and what is behind it.

use ferridriver::cdp::css::CSSComputedStyleProperty;
use ferridriver::private_world::{PrivateNode, PrivateWorld};
use rustc_hash::FxHashMap;
use serde::Deserialize;

use super::color::compute_wcag_contrast_ratio;
use crate::location::probe;
use crate::types::{BoxModelSummary, CssProvenance, CssRuleMatch, DesignTokenMatch, SiblingAlignment, ViewportRect};

/// Key computed styles surfaced in [`CssProvenance::computed`] as `(camelCase, value)`.
const KEY_COMPUTED_STYLES: &[(&str, &str)] = &[
  ("display", "display"),
  ("font-size", "fontSize"),
  ("font-weight", "fontWeight"),
  ("color", "color"),
  ("background-color", "backgroundColor"),
  ("border-radius", "borderRadius"),
  ("padding", "padding"),
  ("margin", "margin"),
  ("gap", "gap"),
  ("position", "position"),
  ("z-index", "zIndex"),
  ("opacity", "opacity"),
  ("line-height", "lineHeight"),
];

/// What [`KEY_COMPUTED_STYLES`] and the box model are made of.
pub(super) const COMPUTED_BY_SCRIPT: &[&str] = &[
  "display",
  "font-size",
  "font-weight",
  "color",
  "background-color",
  "border-radius",
  "border-width",
  "padding",
  "margin",
  "gap",
  "position",
  "z-index",
  "opacity",
  "line-height",
];

/// Compute an axis-aligned [`ViewportRect`] from an 8-element CDP quad `[x1, y1, ..., x4, y4]`.
///
/// Handles CSS `transform: rotate(...)` / `skew(...)` accurately by taking the min/max across
/// all four quad vertices.
#[must_use]
pub fn quad_to_axis_aligned_rect(quad: &[f64]) -> Option<ViewportRect> {
  if quad.len() < 8 {
    return None;
  }
  let mut min_x = f64::INFINITY;
  let mut min_y = f64::INFINITY;
  let mut max_x = f64::NEG_INFINITY;
  let mut max_y = f64::NEG_INFINITY;

  for &[x, y] in quad.as_chunks::<2>().0.iter().take(4) {
    if !x.is_finite() || !y.is_finite() {
      return None;
    }
    min_x = min_x.min(x);
    min_y = min_y.min(y);
    max_x = max_x.max(x);
    max_y = max_y.max(y);
  }

  Some(ViewportRect {
    x: min_x,
    y: min_y,
    width: (max_x - min_x).max(0.0),
    height: (max_y - min_y).max(0.0),
  })
}

/// Parent container CSS layout metadata used by [`compute_sibling_alignment`].
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParentLayoutMeta {
  pub display: Option<String>,
  pub flex_direction: Option<String>,
  pub align_items: Option<String>,
  pub justify_content: Option<String>,
  pub gap: Option<String>,
  pub grid_template_columns: Option<String>,
}

/// Compute sibling alignment geometry (baseline delta, heights, measured inter-sibling gaps).
#[must_use]
pub fn compute_sibling_alignment(
  parent: &ParentLayoutMeta,
  sibling_index: usize,
  sibling_rects: &[ViewportRect],
) -> SiblingAlignment {
  let sibling_count = sibling_rects.len();
  let sibling_heights_px: Vec<f64> = sibling_rects.iter().map(|r| round1(r.height)).collect();

  // Determine whether siblings are laid out horizontally or vertically.
  let is_column = parent
    .flex_direction
    .as_deref()
    .is_some_and(|d| d.starts_with("column"))
    || (sibling_rects.len() >= 2
      && parent
        .display
        .as_deref()
        .is_none_or(|d| !d.contains("flex") && !d.contains("grid"))
      && sibling_rects[1].y >= sibling_rects[0].y + sibling_rects[0].height * 0.5);

  let mut measured_gaps_px = Vec::new();
  if sibling_rects.len() >= 2 {
    for pair in sibling_rects.windows(2) {
      let gap = if is_column {
        pair[1].y - (pair[0].y + pair[0].height)
      } else {
        pair[1].x - (pair[0].x + pair[0].width)
      };
      if gap.is_finite() && gap >= -1.0 {
        measured_gaps_px.push(round1(gap.max(0.0)));
      }
    }
  }

  // Compute vertical center misalignment relative to nearest adjacent sibling.
  let baseline_delta_px = sibling_rects.get(sibling_index).and_then(|el| {
    let neighbor = sibling_index
      .checked_sub(1)
      .and_then(|prev| sibling_rects.get(prev))
      .or_else(|| sibling_rects.get(sibling_index + 1))?;
    let el_center_y = el.y + el.height / 2.0;
    let neighbor_center_y = neighbor.y + neighbor.height / 2.0;
    Some(round2(el_center_y - neighbor_center_y))
  });

  SiblingAlignment {
    parent_display: parent.display.clone(),
    flex_direction: parent.flex_direction.clone(),
    align_items: parent.align_items.clone(),
    justify_content: parent.justify_content.clone(),
    gap: parent.gap.clone().filter(|g| g != "normal" && g != "0px"),
    grid_template_columns: parent.grid_template_columns.clone().filter(|g| g != "none"),
    sibling_index,
    sibling_count,
    baseline_delta_px,
    sibling_heights_px,
    measured_gaps_px,
  }
}

pub(super) fn computed_styles(properties: Vec<CSSComputedStyleProperty>) -> FxHashMap<String, String> {
  let mut map: FxHashMap<String, String> = properties
    .into_iter()
    .map(|property| (property.name, property.value))
    .collect();
  add_computed_shorthands(&mut map);
  map
}

/// CDP reports computed longhands only. Rebuild the shorthands read here, serialized the way
/// `getComputedStyle(el).getPropertyValue(shorthand)` does so the two compare equal.
fn add_computed_shorthands(map: &mut FxHashMap<String, String>) {
  const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
  const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-right", "bottom-left"];
  let four = |names: [String; 4]| -> Option<[String; 4]> {
    let [a, b, c, d] = names.map(|name| map.get(&name).filter(|v| !v.is_empty()).cloned());
    Some([a?, b?, c?, d?])
  };

  let mut shorthands: Vec<(&str, String)> = Vec::new();
  for (shorthand, prefix, suffix) in [
    ("padding", "padding-", ""),
    ("margin", "margin-", ""),
    ("border-width", "border-", "-width"),
    ("border-color", "border-", "-color"),
  ] {
    if let Some(values) = four(SIDES.map(|side| format!("{prefix}{side}{suffix}"))) {
      shorthands.push((shorthand, collapse_sides(&values)));
    }
  }
  if let Some(corners) = four(CORNERS.map(|corner| format!("border-{corner}-radius"))) {
    let radii = |axis: usize| {
      corners.clone().map(|corner| {
        let mut parts = corner.split(' ');
        let horizontal = parts.next().unwrap_or_default().to_owned();
        match parts.next() {
          Some(vertical) if axis == 1 => vertical.to_owned(),
          _ => horizontal,
        }
      })
    };
    let (horizontal, vertical) = (radii(0), radii(1));
    shorthands.push((
      "border-radius",
      if horizontal == vertical {
        collapse_sides(&horizontal)
      } else {
        format!("{} / {}", collapse_sides(&horizontal), collapse_sides(&vertical))
      },
    ));
  }
  if let (Some(row), Some(column)) = (map.get("row-gap"), map.get("column-gap")) {
    shorthands.push((
      "gap",
      if row == column {
        row.clone()
      } else {
        format!("{row} {column}")
      },
    ));
  }
  for (name, value) in shorthands {
    map.entry(name.to_owned()).or_insert(value);
  }
}

fn collapse_sides([top, right, bottom, left]: &[String; 4]) -> String {
  if left != right {
    format!("{top} {right} {bottom} {left}")
  } else if bottom != top {
    format!("{top} {right} {bottom}")
  } else if right != top {
    format!("{top} {right}")
  } else {
    top.clone()
  }
}

fn build_box_model_summary(
  rect: ViewportRect,
  probe: Option<&LayoutFacts>,
  computed_map: &FxHashMap<String, String>,
) -> BoxModelSummary {
  let overflow_x = probe.is_some_and(|p| p.overflow_x);
  let overflow_y = probe.is_some_and(|p| p.overflow_y);
  let is_interactive = probe.is_some_and(|p| p.is_interactive);
  let small_touch_target =
    is_interactive && rect.width > 0.0 && rect.height > 0.0 && (rect.width < 44.0 || rect.height < 44.0);
  BoxModelSummary {
    width: round1(rect.width),
    height: round1(rect.height),
    padding: computed_map.get("padding").cloned().filter(|v| v != "0px"),
    margin: computed_map.get("margin").cloned().filter(|v| v != "0px"),
    border: computed_map.get("border-width").cloned().filter(|v| v != "0px"),
    overflow_x,
    overflow_y,
    small_touch_target,
  }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LayoutFacts {
  #[serde(default)]
  classes: Vec<String>,
  #[serde(default)]
  overflow_x: bool,
  #[serde(default)]
  overflow_y: bool,
  #[serde(default)]
  is_interactive: bool,
  #[serde(default)]
  el_rect: Option<ViewportRect>,
  #[serde(default)]
  parent: Option<ParentLayoutMeta>,
  #[serde(default)]
  sibling_index: usize,
  #[serde(default)]
  sibling_rects: Vec<ViewportRect>,
  #[serde(default)]
  fg_color: Option<String>,
  /// `None` when an image or gradient paints part of the backdrop.
  #[serde(default)]
  bg_colors: Option<Vec<String>>,
}

impl LayoutFacts {
  pub(crate) async fn read(world: &PrivateWorld, node: &PrivateNode) -> Option<Self> {
    probe(
      world,
      node,
      "layout",
      &format!("{BACKDROP_LIB_JS}{TIER2_LAYOUT_PROBE_JS}"),
    )
    .await
  }
}

/// What a pin says of its element's styles, whoever read them.
pub(super) fn describe_css(
  layout: Option<LayoutFacts>,
  computed: &FxHashMap<String, String>,
  rules: Vec<CssRuleMatch>,
  tokens: Vec<DesignTokenMatch>,
) -> CssProvenance {
  let own = KEY_COMPUTED_STYLES.iter().filter_map(|&(css_name, camel_name)| {
    let value = computed.get(css_name).filter(|value| !value.is_empty())?;
    Some((camel_name.to_owned(), value.clone()))
  });
  let facts = layout.as_ref();
  let alignment = facts.and_then(|facts| {
    let parent = facts.parent.as_ref()?;
    (!facts.sibling_rects.is_empty())
      .then(|| compute_sibling_alignment(parent, facts.sibling_index, &facts.sibling_rects))
  });
  let contrast_ratio = facts.and_then(|facts| {
    let fg = facts.fg_color.as_ref().or_else(|| computed.get("color"))?;
    compute_wcag_contrast_ratio(fg, facts.bg_colors.as_deref()?)
  });
  CssProvenance {
    computed: own.collect(),
    rules,
    tokens,
    box_model: facts
      .and_then(|facts| facts.el_rect)
      .map(|rect| build_box_model_summary(rect, facts, computed)),
    layout: alignment,
    contrast_ratio,
    classes: layout.map_or_default(|facts| facts.classes),
  }
}

fn round1(v: f64) -> f64 {
  (v * 10.0).round() / 10.0
}

pub(super) fn round2(v: f64) -> f64 {
  (v * 100.0).round() / 100.0
}

/// `backdropColors(el)`: background colors from the element outward to the first opaque one, or
/// `null` when an image or gradient paints on the way there and no color describes the backdrop.
pub(crate) const BACKDROP_LIB_JS: &str = r"
  const backdropColors = (el) => {
    const colors = [];
    for (let node = el; node; node = parentElementOf(node) || (parentNodeOf(node) || {}).host) {
      const cs = getComputedStyle(node);
      if (cs.backgroundImage && cs.backgroundImage !== 'none') return null;
      const color = cs.backgroundColor;
      if (!color || color === 'transparent' || color === 'rgba(0, 0, 0, 0)') continue;
      colors.push(color);
      if (!color.startsWith('rgba(') && color.indexOf('/') === -1) break;
    }
    return colors;
  };
";

/// Tier-2 read-only layout, overflow, sibling geometry, and contrast stack probe.
const TIER2_LAYOUT_PROBE_JS: &str = r"
  const el = this;
  if (!el || typeof el !== 'object') return null;

  const classes = [];
  for (let i = 0; el.classList && i < el.classList.length && i < 64; i++) classes.push(el.classList[i].slice(0, 200));
  const cs = getComputedStyle(el);
  const overflowX = el.clientWidth > 0 && el.scrollWidth > el.clientWidth + 1;
  const overflowY = el.clientHeight > 0 && el.scrollHeight > el.clientHeight + 1;

  const tag = (el.tagName || '').toLowerCase();
  const role = (el.getAttribute && el.getAttribute('role')) || '';
  const interactiveTags = ['a', 'button', 'input', 'select', 'textarea', 'summary'];
  const interactiveRoles = ['button', 'link', 'tab', 'checkbox', 'radio', 'switch', 'menuitem'];
  const isInteractive = interactiveTags.indexOf(tag) !== -1
    || interactiveRoles.indexOf(role.toLowerCase()) !== -1
    || (typeof el.tabIndex === 'number' && el.tabIndex >= 0);

  const r = typeof el.getBoundingClientRect === 'function' ? el.getBoundingClientRect() : null;
  const elRect = r ? { x: r.x, y: r.y, width: r.width, height: r.height } : null;

  let parent = null;
  let siblingIndex = 0;
  const siblingRects = [];
  const container = parentElementOf(el);
  if (container) {
    const pcs = getComputedStyle(container);
    parent = {
      display: pcs.display || null,
      flexDirection: pcs.flexDirection || null,
      alignItems: pcs.alignItems || null,
      justifyContent: pcs.justifyContent || null,
      gap: pcs.gap || null,
      gridTemplateColumns: pcs.gridTemplateColumns || null,
    };
    for (let kid = firstChildOf(container); kid && siblingRects.length < 32; kid = nextSiblingOf(kid)) {
      if (kid.nodeType !== 1) continue;
      const kr = kid.getBoundingClientRect();
      if (kr.width <= 0 && kr.height <= 0 && kid !== el) continue;
      if (kid === el) siblingIndex = siblingRects.length;
      siblingRects.push({ x: kr.x, y: kr.y, width: kr.width, height: kr.height });
    }
  }

  const fgColor = cs.color || null;
  const bgColors = backdropColors(el);

  return {
    classes,
    overflowX,
    overflowY,
    isInteractive,
    elRect,
    parent,
    siblingIndex,
    siblingRects,
    fgColor,
    bgColors,
  };
";
