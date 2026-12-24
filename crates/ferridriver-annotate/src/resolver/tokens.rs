//! Design tokens: the custom properties behind a value, or closest to it.

use rustc_hash::{FxHashMap, FxHashSet};

use super::clip;
use super::color::parse_css_color;
use super::css_rules::MAX_CSS_TEXT_CHARS;
use crate::types::DesignTokenMatch;

/// Inherited custom properties considered as token suggestions.
const MAX_INHERITED_TOKENS: usize = 1_000;

/// Maximum design tokens emitted per element.
const MAX_DESIGN_TOKENS: usize = 16;

/// Properties evaluated for nearest `:root` / `@theme` design-token suggestions.
const TOKEN_SUGGEST_PROPS: &[&str] = &[
  "color",
  "background-color",
  "border-color",
  "border-radius",
  "padding",
  "gap",
  "font-size",
];

/// Extract all CSS custom property names (`--*`, excluding Tailwind `--tw-*`) referenced via `var(...)`.
#[must_use]
pub fn extract_var_references(css_value: &str) -> Vec<String> {
  let mut out = Vec::new();
  let mut remaining = css_value;
  while let Some((_, after_var)) = remaining.split_once("var(") {
    let trimmed = after_var.trim_start();
    if trimmed.starts_with("--") {
      let name: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
      if name.len() > 2 && !name.starts_with("--tw-") && !out.contains(&name) {
        out.push(name);
      }
    }
    remaining = after_var;
  }
  out
}

#[derive(Debug, Clone)]
pub(super) struct TokenCatalogEntry {
  pub(super) name: String,
  pub(super) value: String,
  pub(super) workspace_file: Option<String>,
  pub(super) untrusted_source_url: Option<String>,
  pub(super) line: Option<u32>,
  pub(super) style_sheet_id: Option<String>,
  pub(super) start_line0: Option<u32>,
}

pub(super) fn build_design_token_matches(
  referenced_vars: &[(String, String)],
  computed_map: &FxHashMap<String, String>,
  catalog: &[TokenCatalogEntry],
) -> Vec<DesignTokenMatch> {
  let mut out: Vec<DesignTokenMatch> = Vec::new();
  let mut referenced_props: FxHashSet<String> = FxHashSet::default();

  // 1. Directly referenced `var(--*)` custom properties.
  for (prop, var_name) in referenced_vars {
    referenced_props.insert(prop.clone());
    if out
      .iter()
      .any(|t| t.name == *var_name && t.property.as_deref() == Some(prop.as_str()))
    {
      continue;
    }
    let cat = catalog.iter().find(|c| c.name == *var_name);
    let value = computed_map
      .get(var_name)
      .filter(|v| !v.is_empty())
      .cloned()
      .or_else(|| cat.map(|c| c.value.clone()))
      .unwrap_or_default();
    if value.is_empty() {
      continue;
    }
    out.push(DesignTokenMatch {
      name: var_name.clone(),
      value,
      property: Some(prop.clone()),
      suggested: false,
      workspace_file: cat.and_then(|c| c.workspace_file.clone()),
      untrusted_source_url: cat.and_then(|c| c.untrusted_source_url.clone()),
      line: cat.and_then(|c| c.line),
    });
    if out.len() >= MAX_DESIGN_TOKENS {
      return out;
    }
  }

  // 2. Suggest nearest `:root` / `@theme` token for raw literal values on key design properties.
  for &prop in TOKEN_SUGGEST_PROPS {
    if out.len() >= MAX_DESIGN_TOKENS {
      break;
    }
    if referenced_props.contains(prop) {
      continue;
    }
    let Some(raw_val) = computed_map.get(prop) else {
      continue;
    };
    if let Some(suggestion) = suggest_nearest_token(prop, raw_val, catalog)
      && !out
        .iter()
        .any(|t| t.name == suggestion.name && t.property == suggestion.property)
    {
      out.push(suggestion);
    }
  }

  out
}

fn suggest_nearest_token(prop: &str, raw_value: &str, catalog: &[TokenCatalogEntry]) -> Option<DesignTokenMatch> {
  if is_color_property(prop) {
    let target = parse_css_color(raw_value)?;
    if target.a <= 0.01 {
      return None;
    }
    let mut best: Option<(f64, &TokenCatalogEntry)> = None;
    for entry in catalog {
      if entry.name.starts_with("--tw-") {
        continue;
      }
      let Some(cand) = parse_css_color(&entry.value) else {
        continue;
      };
      if (cand.a - target.a).abs() > 0.05 {
        continue;
      }
      let dr = cand.r - target.r;
      let dg = cand.g - target.g;
      let db = cand.b - target.b;
      let dist = (dr * dr + dg * dg + db * db).sqrt();
      if dist <= 24.0 && best.is_none_or(|(best_dist, _)| dist < best_dist) {
        best = Some((dist, entry));
      }
    }
    let (_, matched) = best?;
    return Some(DesignTokenMatch {
      name: matched.name.clone(),
      value: matched.value.clone(),
      property: Some(prop.to_owned()),
      suggested: true,
      workspace_file: matched.workspace_file.clone(),
      untrusted_source_url: matched.untrusted_source_url.clone(),
      line: matched.line,
    });
  }

  // Length-based token suggestion (border-radius, padding, gap, font-size).
  let target_px = parse_css_length_px(raw_value)?;
  if target_px <= 0.0 {
    return None;
  }
  let mut best: Option<(f64, &TokenCatalogEntry)> = None;
  for entry in catalog {
    if entry.name.starts_with("--tw-") || !token_name_matches_length_prop(&entry.name, prop) {
      continue;
    }
    let Some(cand_px) = parse_css_length_px(&entry.value) else {
      continue;
    };
    let delta = (cand_px - target_px).abs();
    if delta <= 2.0 && best.is_none_or(|(best_delta, _)| delta < best_delta) {
      best = Some((delta, entry));
    }
  }
  let (_, matched) = best?;
  Some(DesignTokenMatch {
    name: matched.name.clone(),
    value: matched.value.clone(),
    property: Some(prop.to_owned()),
    suggested: true,
    workspace_file: matched.workspace_file.clone(),
    untrusted_source_url: matched.untrusted_source_url.clone(),
    line: matched.line,
  })
}

fn is_color_property(prop: &str) -> bool {
  matches!(prop, "color" | "background-color" | "border-color")
}

fn token_name_matches_length_prop(token_name: &str, prop: &str) -> bool {
  let lower = token_name.to_ascii_lowercase();
  match prop {
    "border-radius" => lower.contains("radius") || lower.contains("rounded"),
    "font-size" => lower.contains("font-size") || lower.contains("text-"),
    "padding" | "gap" => {
      lower.contains("space") || lower.contains("spacing") || lower.contains("gap") || lower.contains("pad")
    },
    _ => false,
  }
}

fn parse_css_length_px(raw: &str) -> Option<f64> {
  let trimmed = raw.trim();
  if let Some(num) = trimmed.strip_suffix("px") {
    return num.trim().parse::<f64>().ok();
  }
  if let Some(num) = trimmed.strip_suffix("rem") {
    return num.trim().parse::<f64>().ok().map(|v| v * 16.0);
  }
  None
}

/// Add the custom properties the element inherits, which the rules matched for it do not all define.
pub(super) fn merge_computed_tokens(computed: &FxHashMap<String, String>, catalog: &mut Vec<TokenCatalogEntry>) {
  let known: FxHashSet<String> = catalog.iter().map(|token| token.name.clone()).collect();
  let mut inherited: Vec<_> = computed
    .iter()
    .filter(|(name, value)| {
      name.starts_with("--") && !name.starts_with("--tw-") && !value.is_empty() && !known.contains(*name)
    })
    .collect();
  inherited.sort_unstable();
  for (name, value) in inherited.into_iter().take(MAX_INHERITED_TOKENS) {
    catalog.push(TokenCatalogEntry {
      name: name.clone(),
      value: clip(value, MAX_CSS_TEXT_CHARS).into_owned(),
      workspace_file: None,
      untrusted_source_url: None,
      line: None,
      style_sheet_id: None,
      start_line0: None,
    });
  }
}
