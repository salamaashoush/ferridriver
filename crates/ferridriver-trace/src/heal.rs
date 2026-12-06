//! Deterministic multi-locator healing scorer for failed browser interactions.
//!
//! When an interaction (`click`, `fill`, `press`, `check`, `selectOption`,
//! `hover`, …) fails because a selector drifted, [`rank_heal_candidates`]
//! scores observed [`DomFingerprint`] elements against the action's recorded
//! [`LocatorBundle`] / [`DomFingerprint`] using weighted deterministic signals
//! and emits canonical Playwright locator strings.
//!
//! Safety invariant: assertion calls (`expect.*`, `assert*`, `toHave*`,
//! `toBe*`, `toContain*`, …) are never healed — [`rank_heal_candidates`] always
//! returns an empty list for them.

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::model::{Action, DomFingerprint, LocatorBundle};

/// Minimum confidence required before emitting a candidate.
const MIN_CONFIDENCE: f64 = 0.65;
/// Maximum number of candidates returned per failed action.
const MAX_CANDIDATES: usize = 5;

/// Strategy used to construct a [`HealCandidate`] locator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocatorStrategy {
  TestId,
  RoleAndName,
  Label,
  Placeholder,
  AltText,
  Text,
  CssStable,
}

impl LocatorStrategy {
  /// Deterministic tie-breaker priority (lower is stronger).
  const fn priority(self) -> u8 {
    match self {
      Self::TestId => 0,
      Self::RoleAndName => 1,
      Self::Label => 2,
      Self::Placeholder => 3,
      Self::AltText => 4,
      Self::Text => 5,
      Self::CssStable => 6,
    }
  }
}

/// One deterministically ranked locator suggestion for a failed interaction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealCandidate {
  pub locator: String,
  pub strategy: LocatorStrategy,
  pub confidence: f64,
  pub reason: String,
}

/// Return `true` when `api_name` names an assertion call rather than a user
/// interaction.
///
/// Covers Playwright, Jest/Vitest, and Rust expect spellings (`expect.*`,
/// `Expect.*`, `LocatorAssertions.*`, `PageAssertions.*`, `assert*`, `toHave*`,
/// `toBe*`, `toContain*`, `toEqual`, `toMatch*`, `toThrow*`, `toPass`, and
/// `snake_case` equivalents).
#[must_use]
pub fn is_assertion_action(api_name: &str) -> bool {
  let trimmed = api_name.trim();
  if trimmed.is_empty() {
    return false;
  }

  let lower = trimmed.to_ascii_lowercase();
  if lower.starts_with("expect") || lower.starts_with("assert") || lower.contains("assertions") {
    return true;
  }

  // Inspect each dotted/whitespace/parenthesized segment so both `toHaveText`
  // and `Locator.toHaveText` or `Expect "toBeVisible"` are caught reliably.
  trimmed
    .split(['.', ' ', '(', ')', '"', '\'', ':'])
    .filter(|segment| !segment.is_empty())
    .any(is_assertion_matcher)
}

fn is_assertion_matcher(segment: &str) -> bool {
  if matches!(
    segment,
    "expect" | "Expect" | "assert" | "Assert" | "toEqual" | "toStrictEqual" | "toPass" | "to_equal" | "to_pass"
  ) {
    return true;
  }

  let lower = segment.to_ascii_lowercase();
  if lower.starts_with("assert") || lower.starts_with("expect") {
    return true;
  }

  // CamelCase matchers: `toHave*`, `toBe*`, `toContain*`, `toMatch*`, `toThrow*`.
  let camel_match = segment == "toBe"
    || starts_with_matcher_prefix(segment, "toHave")
    || starts_with_matcher_prefix(segment, "toBe")
    || starts_with_matcher_prefix(segment, "toContain")
    || starts_with_matcher_prefix(segment, "toMatch")
    || starts_with_matcher_prefix(segment, "toThrow");

  // Snake-case matchers from Rust `ferridriver-test` expect calls.
  let snake_match = lower.starts_with("to_have_")
    || lower.starts_with("to_be_")
    || lower.starts_with("to_contain_")
    || lower.starts_with("to_match_")
    || lower.starts_with("to_throw_");

  camel_match || snake_match
}

/// Match `prefix` followed by an uppercase ASCII letter (or end of string),
/// preventing accidental matches on unrelated words.
fn starts_with_matcher_prefix(segment: &str, prefix: &str) -> bool {
  let Some(rest) = segment.strip_prefix(prefix) else {
    return false;
  };
  rest.chars().next().is_none_or(|c| c.is_ascii_uppercase())
}

/// Deterministically rank candidate Playwright locators for a failed
/// interaction action against elements observed on the failing page.
///
/// # Safety invariant
///
/// If `failed_action` is an assertion (`is_assertion_action`), this function
/// unconditionally returns an empty `Vec`. Assertions must never be weakened or
/// rewritten automatically.
#[must_use]
pub fn rank_heal_candidates(failed_action: &Action, page_elements: &[DomFingerprint]) -> Vec<HealCandidate> {
  if is_action_assertion(failed_action) || page_elements.is_empty() {
    return Vec::new();
  }

  let Some(target) = TargetProfile::from_action(failed_action) else {
    return Vec::new();
  };

  let counts = SnapshotCounts::from_elements(page_elements);
  let mut best_by_locator: FxHashMap<String, HealCandidate> = FxHashMap::default();

  for element in page_elements {
    for candidate in score_element(&target, element, &counts) {
      if candidate.confidence < MIN_CONFIDENCE {
        continue;
      }
      match best_by_locator.get(&candidate.locator) {
        Some(existing) if existing.confidence >= candidate.confidence => {},
        _ => {
          best_by_locator.insert(candidate.locator.clone(), candidate);
        },
      }
    }
  }

  let mut ranked: Vec<HealCandidate> = best_by_locator.into_values().collect();
  ranked.sort_by(|a, b| {
    b.confidence
      .total_cmp(&a.confidence)
      .then_with(|| a.strategy.priority().cmp(&b.strategy.priority()))
      .then_with(|| a.locator.cmp(&b.locator))
  });
  ranked.truncate(MAX_CANDIDATES);
  ranked
}

fn is_action_assertion(action: &Action) -> bool {
  is_assertion_action(&action.api_name())
    || is_assertion_action(&action.class)
    || is_assertion_action(&action.method)
    || is_assertion_action(&action.title)
}

/// Normalized signals extracted from a failed action's [`LocatorBundle`] and
/// optional [`DomFingerprint`].
struct TargetProfile {
  test_id: Option<String>,
  role: Option<String>,
  name: Option<String>,
  label: Option<String>,
  placeholder: Option<String>,
  text: Option<String>,
  tag: Option<String>,
  landmark: Option<String>,
  ancestor_roles: Vec<String>,
}

impl TargetProfile {
  fn from_action(action: &Action) -> Option<Self> {
    let bundle = action.locator_bundle.as_ref();
    let fp = action.dom_fingerprint.as_ref();
    if bundle.is_none() && fp.is_none() {
      return None;
    }

    let pick = |b: Option<&str>, f: Option<&str>| -> Option<String> {
      b.map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| f.map(str::trim).filter(|s| !s.is_empty()))
        .map(ToString::to_string)
    };

    let fp_test_id = fp.and_then(element_test_id);
    let fp_label = fp.and_then(element_label);
    let fp_placeholder = fp.and_then(|e| non_empty_attr(e, "placeholder"));
    let fp_tag = fp.map(|e| e.tag.as_str());

    let profile = Self {
      test_id: pick(bundle.and_then(|b| b.test_id.as_deref()), fp_test_id),
      role: pick(
        bundle.and_then(|b| b.role.as_deref()),
        fp.and_then(|e| e.aria_role.as_deref()),
      ),
      name: pick(
        bundle.and_then(|b| b.name.as_deref()),
        fp.and_then(|e| e.accessible_name.as_deref()),
      ),
      label: pick(bundle.and_then(|b| b.label.as_deref()), fp_label),
      placeholder: pick(bundle.and_then(|b| b.placeholder.as_deref()), fp_placeholder),
      text: pick(bundle.and_then(|b| b.text.as_deref()), None),
      tag: pick(bundle.and_then(|b| b.tag.as_deref()), fp_tag),
      landmark: pick(
        bundle.and_then(|b| b.landmark.as_deref()),
        fp.and_then(|e| e.ancestor_roles.first().map(String::as_str)),
      ),
      ancestor_roles: fp.map_or_else(Vec::new, |e| e.ancestor_roles.clone()),
    };

    if profile.is_empty() { None } else { Some(profile) }
  }

  fn is_empty(&self) -> bool {
    self.test_id.is_none()
      && self.role.is_none()
      && self.name.is_none()
      && self.label.is_none()
      && self.placeholder.is_none()
      && self.text.is_none()
  }

  fn reference_name(&self) -> Option<&str> {
    self.name.as_deref().or(self.text.as_deref()).or(self.label.as_deref())
  }
}

/// Multiplicity counts across the observed page snapshot so non-unique matches
/// are penalized deterministically.
struct SnapshotCounts {
  test_ids: FxHashMap<String, usize>,
  role_names: FxHashMap<(String, String), usize>,
  labels: FxHashMap<String, usize>,
  placeholders: FxHashMap<String, usize>,
  texts: FxHashMap<String, usize>,
}

impl SnapshotCounts {
  fn from_elements(elements: &[DomFingerprint]) -> Self {
    let mut test_ids = FxHashMap::default();
    let mut role_names = FxHashMap::default();
    let mut labels = FxHashMap::default();
    let mut placeholders = FxHashMap::default();
    let mut texts = FxHashMap::default();

    for el in elements {
      if let Some(tid) = element_test_id(el) {
        *test_ids.entry(tid.to_string()).or_insert(0) += 1;
      }
      if let (Some(role), Some(name)) = (
        non_empty(el.aria_role.as_deref()),
        non_empty(el.accessible_name.as_deref()),
      ) {
        *role_names
          .entry((role.to_ascii_lowercase(), name.to_ascii_lowercase()))
          .or_insert(0) += 1;
      }
      if let Some(label) = element_label(el) {
        *labels.entry(label.to_ascii_lowercase()).or_insert(0) += 1;
      }
      if let Some(ph) = non_empty_attr(el, "placeholder") {
        *placeholders.entry(ph.to_ascii_lowercase()).or_insert(0) += 1;
      }
      if let Some(name) = non_empty(el.accessible_name.as_deref()) {
        *texts.entry(name.to_ascii_lowercase()).or_insert(0) += 1;
      }
    }

    Self {
      test_ids,
      role_names,
      labels,
      placeholders,
      texts,
    }
  }
}

fn score_element(target: &TargetProfile, el: &DomFingerprint, counts: &SnapshotCounts) -> Vec<HealCandidate> {
  let mut out = Vec::new();
  let landmark_match = matches_landmark(target, el);
  let tag_match = target
    .tag
    .as_deref()
    .is_some_and(|t| !el.tag.is_empty() && t.eq_ignore_ascii_case(&el.tag));

  if let Some(candidate) = score_test_id(target, el, counts) {
    out.push(candidate);
  }
  if let Some(candidate) = score_role_and_name(target, el, counts, landmark_match, tag_match) {
    out.push(candidate);
  }
  if let Some(candidate) = score_label(target, el, counts) {
    out.push(candidate);
  }
  if let Some(candidate) = score_placeholder(target, el, counts) {
    out.push(candidate);
  }
  if out.is_empty()
    && let Some(candidate) = score_text_fallback(target, el, counts, landmark_match)
  {
    out.push(candidate);
  }

  out
}

fn score_test_id(target: &TargetProfile, el: &DomFingerprint, counts: &SnapshotCounts) -> Option<HealCandidate> {
  let (target_tid, el_tid) = (target.test_id.as_deref()?, element_test_id(el)?);
  if target_tid != el_tid {
    return None;
  }
  let unique = counts.test_ids.get(el_tid).copied().unwrap_or(1) == 1;
  let confidence = if unique { 0.98 } else { 0.78 };
  let reason = if unique {
    format!("exact test_id match ({el_tid})")
  } else {
    format!("exact test_id match ({el_tid}, non-unique)")
  };
  Some(HealCandidate {
    locator: format_get_by_test_id(el_tid),
    strategy: LocatorStrategy::TestId,
    confidence,
    reason,
  })
}

fn score_role_and_name(
  target: &TargetProfile,
  el: &DomFingerprint,
  counts: &SnapshotCounts,
  landmark_match: bool,
  tag_match: bool,
) -> Option<HealCandidate> {
  let target_role = target.role.as_deref()?;
  let target_name = target.reference_name()?;
  let el_role = non_empty(el.aria_role.as_deref())?;
  let el_name = non_empty(el.accessible_name.as_deref())?;
  if !target_role.eq_ignore_ascii_case(el_role) {
    return None;
  }

  let key = (el_role.to_ascii_lowercase(), el_name.to_ascii_lowercase());
  let unique = counts.role_names.get(&key).copied().unwrap_or(1) == 1;

  if target_name.eq_ignore_ascii_case(el_name) {
    let mut confidence = 0.92;
    if landmark_match {
      confidence += 0.02;
    }
    if tag_match {
      confidence += 0.01;
    }
    if !unique {
      confidence -= 0.18;
    }
    let mut reason = format!("exact role ({el_role}) and accessible name match");
    if landmark_match {
      reason.push_str(" in matching landmark");
    }
    if !unique {
      reason.push_str(" (non-unique)");
    }
    return Some(HealCandidate {
      locator: format_get_by_role(el_role, el_name),
      strategy: LocatorStrategy::RoleAndName,
      confidence: round_score(confidence),
      reason,
    });
  }

  let overlap = token_overlap(target_name, el_name);
  if overlap <= 0.0 {
    return None;
  }
  let mut confidence = 0.70 + (0.10 * overlap) + if landmark_match { 0.06 } else { 0.0 };
  if !unique {
    confidence -= 0.12;
  }
  let mut reason = format!(
    "matching role ({el_role}) with {:.0}% accessible name token overlap",
    overlap * 100.0
  );
  if landmark_match {
    reason.push_str(" and matching landmark/ancestors");
  }
  if !unique {
    reason.push_str(" (non-unique)");
  }
  Some(HealCandidate {
    locator: format_get_by_role(el_role, el_name),
    strategy: LocatorStrategy::RoleAndName,
    confidence: round_score(confidence),
    reason,
  })
}

fn score_label(target: &TargetProfile, el: &DomFingerprint, counts: &SnapshotCounts) -> Option<HealCandidate> {
  let target_label = target.label.as_deref()?;
  let el_label = element_label(el).or_else(|| non_empty(el.accessible_name.as_deref()))?;
  if !target_label.eq_ignore_ascii_case(el_label) {
    return None;
  }
  let unique = counts.labels.get(&el_label.to_ascii_lowercase()).copied().unwrap_or(1) <= 1;
  let confidence = if unique { 0.88 } else { 0.72 };
  let reason = if unique {
    "exact label match".to_string()
  } else {
    "exact label match (non-unique)".to_string()
  };
  Some(HealCandidate {
    locator: format_get_by_label(el_label),
    strategy: LocatorStrategy::Label,
    confidence,
    reason,
  })
}

fn score_placeholder(target: &TargetProfile, el: &DomFingerprint, counts: &SnapshotCounts) -> Option<HealCandidate> {
  let target_ph = target.placeholder.as_deref()?;
  let el_ph = non_empty_attr(el, "placeholder")?;
  if !target_ph.eq_ignore_ascii_case(el_ph) {
    return None;
  }
  let unique = counts
    .placeholders
    .get(&el_ph.to_ascii_lowercase())
    .copied()
    .unwrap_or(1)
    == 1;
  let confidence = if unique { 0.88 } else { 0.72 };
  let reason = if unique {
    "exact placeholder match".to_string()
  } else {
    "exact placeholder match (non-unique)".to_string()
  };
  Some(HealCandidate {
    locator: format_get_by_placeholder(el_ph),
    strategy: LocatorStrategy::Placeholder,
    confidence,
    reason,
  })
}

fn score_text_fallback(
  target: &TargetProfile,
  el: &DomFingerprint,
  counts: &SnapshotCounts,
  landmark_match: bool,
) -> Option<HealCandidate> {
  let target_text = target.text.as_deref().or(target.name.as_deref())?;
  let el_name = non_empty(el.accessible_name.as_deref())?;
  if !target_text.eq_ignore_ascii_case(el_name) {
    return None;
  }
  let unique = counts.texts.get(&el_name.to_ascii_lowercase()).copied().unwrap_or(1) == 1;
  let mut confidence = 0.76 + if landmark_match { 0.06 } else { 0.0 };
  if !unique {
    confidence -= 0.15;
  }
  let (locator, strategy) = if let Some(role) = non_empty(el.aria_role.as_deref()) {
    (format_get_by_role(role, el_name), LocatorStrategy::RoleAndName)
  } else {
    (format_get_by_text(el_name), LocatorStrategy::Text)
  };
  let mut reason = "exact accessible text match".to_string();
  if landmark_match {
    reason.push_str(" in matching landmark");
  }
  if !unique {
    reason.push_str(" (non-unique)");
  }
  Some(HealCandidate {
    locator,
    strategy,
    confidence: round_score(confidence),
    reason,
  })
}

fn matches_landmark(target: &TargetProfile, el: &DomFingerprint) -> bool {
  if let Some(landmark) = target.landmark.as_deref()
    && el.ancestor_roles.iter().any(|r| r.eq_ignore_ascii_case(landmark))
  {
    return true;
  }
  if !target.ancestor_roles.is_empty() && !el.ancestor_roles.is_empty() {
    return target
      .ancestor_roles
      .iter()
      .any(|tr| el.ancestor_roles.iter().any(|er| er.eq_ignore_ascii_case(tr)));
  }
  false
}

/// Jaccard token similarity over lowercase alphanumeric word tokens.
fn token_overlap(a: &str, b: &str) -> f64 {
  let set_a: FxHashSet<String> = tokenize(a);
  let set_b: FxHashSet<String> = tokenize(b);
  if set_a.is_empty() || set_b.is_empty() {
    return 0.0;
  }
  let shared = set_a.intersection(&set_b).count();
  let union = set_a.union(&set_b).count();
  if union == 0 {
    return 0.0;
  }
  usize_to_f64(shared) / usize_to_f64(union)
}

fn tokenize(text: &str) -> FxHashSet<String> {
  text
    .split(|c: char| !c.is_alphanumeric())
    .filter(|tok| !tok.is_empty())
    .map(str::to_ascii_lowercase)
    .collect()
}

fn usize_to_f64(value: usize) -> f64 {
  f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

fn round_score(score: f64) -> f64 {
  (score.clamp(0.0, 1.0) * 1000.0).round() / 1000.0
}

fn non_empty(value: Option<&str>) -> Option<&str> {
  value.map(str::trim).filter(|s| !s.is_empty())
}

fn non_empty_attr<'a>(el: &'a DomFingerprint, key: &str) -> Option<&'a str> {
  el.attributes
    .get(key)
    .map(String::as_str)
    .map(str::trim)
    .filter(|s| !s.is_empty())
}

fn element_test_id(el: &DomFingerprint) -> Option<&str> {
  non_empty_attr(el, "data-testid")
    .or_else(|| non_empty_attr(el, "data-test-id"))
    .or_else(|| non_empty_attr(el, "data-test"))
}

fn element_label(el: &DomFingerprint) -> Option<&str> {
  non_empty_attr(el, "aria-label").or_else(|| non_empty_attr(el, "label"))
}

/// Escape a string for a single-quoted JavaScript/TypeScript locator literal.
fn js_single_quoted(value: &str) -> String {
  let mut out = String::with_capacity(value.len() + 2);
  out.push('\'');
  for ch in value.chars() {
    match ch {
      '\\' => out.push_str("\\\\"),
      '\'' => out.push_str("\\'"),
      '\n' => out.push_str("\\n"),
      '\r' => out.push_str("\\r"),
      other => out.push(other),
    }
  }
  out.push('\'');
  out
}

fn format_get_by_test_id(test_id: &str) -> String {
  format!("getByTestId({})", js_single_quoted(test_id))
}

fn format_get_by_role(role: &str, name: &str) -> String {
  format!(
    "getByRole({}, {{ name: {} }})",
    js_single_quoted(role),
    js_single_quoted(name)
  )
}

fn format_get_by_label(label: &str) -> String {
  format!("getByLabel({})", js_single_quoted(label))
}

fn format_get_by_placeholder(placeholder: &str) -> String {
  format!("getByPlaceholder({})", js_single_quoted(placeholder))
}

fn format_get_by_text(text: &str) -> String {
  format!("getByText({})", js_single_quoted(text))
}

/// Helper to build a [`LocatorBundle`] with only semantic fields populated in
/// tests and external callers.
#[must_use]
pub fn bundle_from_fingerprint(fp: &DomFingerprint, css: Option<String>) -> LocatorBundle {
  LocatorBundle {
    role: fp.aria_role.clone(),
    name: fp.accessible_name.clone(),
    label: element_label(fp).map(ToString::to_string),
    test_id: element_test_id(fp).map(ToString::to_string),
    placeholder: non_empty_attr(fp, "placeholder").map(ToString::to_string),
    text: fp.accessible_name.clone(),
    css,
    tag: (!fp.tag.is_empty()).then(|| fp.tag.clone()),
    landmark: fp.ancestor_roles.first().cloned(),
  }
}

#[cfg(test)]
mod tests {
  use std::collections::BTreeMap;

  use super::*;

  fn fp_with(
    tag: &str,
    role: Option<&str>,
    name: Option<&str>,
    attrs: &[(&str, &str)],
    ancestors: &[&str],
    sibling_index: Option<u32>,
  ) -> DomFingerprint {
    let mut attributes = BTreeMap::new();
    for (k, v) in attrs {
      attributes.insert((*k).to_string(), (*v).to_string());
    }
    DomFingerprint {
      aria_role: role.map(ToString::to_string),
      accessible_name: name.map(ToString::to_string),
      tag: tag.to_string(),
      attributes,
      ancestor_roles: ancestors.iter().map(|s| (*s).to_string()).collect(),
      sibling_index,
    }
  }

  #[test]
  fn is_assertion_action_strictly_identifies_assertions() {
    for assertion in [
      "expect.toHaveText",
      "Expect.toBeVisible",
      "expect(locator).toContainText",
      "Expect \"toHaveTitle\"",
      "assert.strictEqual",
      "assertEquals",
      "LocatorAssertions.toBeEnabled",
      "PageAssertions.toHaveURL",
      "toHaveCount",
      "toBe",
      "toBeHidden",
      "toContainText",
      "toEqual",
      "toMatchAriaSnapshot",
      "to_have_text",
      "to_be_visible",
    ] {
      assert!(
        is_assertion_action(assertion),
        "expected assertion to be detected: {assertion}"
      );
    }

    for interaction in [
      "Locator.click",
      "Page.fill",
      "Frame.press",
      "Locator.check",
      "Locator.selectOption",
      "Locator.hover",
      "Page.goto",
      "click",
      "fill",
      "dblclick",
    ] {
      assert!(
        !is_assertion_action(interaction),
        "interaction must not be classified as assertion: {interaction}"
      );
    }
  }

  #[test]
  fn renamed_css_id_heals_with_high_confidence_to_test_id_and_role() {
    let failed_action = Action {
      call_id: "call@4".to_string(),
      class: "Locator".to_string(),
      method: "click".to_string(),
      title: "locator.click".to_string(),
      params: serde_json::json!({ "selector": "#old-checkout-btn" }),
      locator_bundle: Some(LocatorBundle {
        role: Some("button".to_string()),
        name: Some("Complete Purchase".to_string()),
        test_id: Some("checkout-submit".to_string()),
        css: Some("#old-checkout-btn".to_string()),
        tag: Some("button".to_string()),
        landmark: Some("main".to_string()),
        ..LocatorBundle::default()
      }),
      ..Action::default()
    };

    let page_elements = vec![
      fp_with(
        "button",
        Some("button"),
        Some("Cancel"),
        &[("id", "cancel-btn")],
        &["main"],
        Some(0),
      ),
      fp_with(
        "button",
        Some("button"),
        Some("Complete Purchase"),
        &[("id", "new-checkout-btn-v2"), ("data-testid", "checkout-submit")],
        &["main", "form"],
        Some(1),
      ),
    ];

    let candidates = rank_heal_candidates(&failed_action, &page_elements);
    assert!(
      candidates.len() >= 2,
      "expected test_id + role candidates: {candidates:?}"
    );
    assert_eq!(candidates[0].locator, "getByTestId('checkout-submit')");
    assert_eq!(candidates[0].strategy, LocatorStrategy::TestId);
    assert!(candidates[0].confidence >= 0.95, "got {}", candidates[0].confidence);

    assert_eq!(
      candidates[1].locator,
      "getByRole('button', { name: 'Complete Purchase' })"
    );
    assert_eq!(candidates[1].strategy, LocatorStrategy::RoleAndName);
    assert!(candidates[1].confidence >= 0.90, "got {}", candidates[1].confidence);
  }

  #[test]
  fn renamed_css_without_test_id_heals_to_role_and_label() {
    let failed_action = Action {
      class: "Locator".to_string(),
      method: "fill".to_string(),
      title: "locator.fill".to_string(),
      params: serde_json::json!({ "selector": "#email-v1" }),
      locator_bundle: Some(LocatorBundle {
        role: Some("textbox".to_string()),
        name: Some("Work Email".to_string()),
        label: Some("Work Email".to_string()),
        placeholder: Some("you@company.com".to_string()),
        css: Some("#email-v1".to_string()),
        tag: Some("input".to_string()),
        landmark: Some("form".to_string()),
        ..LocatorBundle::default()
      }),
      ..Action::default()
    };

    let page_elements = vec![fp_with(
      "input",
      Some("textbox"),
      Some("Work Email"),
      &[
        ("id", "email-v2"),
        ("aria-label", "Work Email"),
        ("placeholder", "you@company.com"),
      ],
      &["form", "main"],
      Some(0),
    )];

    let candidates = rank_heal_candidates(&failed_action, &page_elements);
    assert!(
      candidates.len() >= 3,
      "expected role + label + placeholder: {candidates:?}"
    );
    assert_eq!(candidates[0].locator, "getByRole('textbox', { name: 'Work Email' })");
    assert!(candidates[0].confidence >= 0.92, "got {}", candidates[0].confidence);
    assert!(candidates.iter().any(|c| c.locator == "getByLabel('Work Email')"));
    assert!(
      candidates
        .iter()
        .any(|c| c.locator == "getByPlaceholder('you@company.com')")
    );
  }

  #[test]
  fn fuzzy_token_overlap_scores_in_expected_band() {
    let failed_action = Action {
      class: "Locator".to_string(),
      method: "click".to_string(),
      locator_bundle: Some(LocatorBundle {
        role: Some("button".to_string()),
        name: Some("Save Account Settings".to_string()),
        landmark: Some("main".to_string()),
        ..LocatorBundle::default()
      }),
      ..Action::default()
    };

    let page_elements = vec![fp_with(
      "button",
      Some("button"),
      Some("Save Settings"),
      &[],
      &["main"],
      Some(0),
    )];

    let candidates = rank_heal_candidates(&failed_action, &page_elements);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].locator, "getByRole('button', { name: 'Save Settings' })");
    assert!(
      (0.70..=0.86).contains(&candidates[0].confidence),
      "expected 0.70..=0.86, got {}",
      candidates[0].confidence
    );
  }

  #[test]
  fn assertion_failures_always_return_zero_candidates() {
    let page_elements = vec![fp_with(
      "button",
      Some("button"),
      Some("Complete Purchase"),
      &[("data-testid", "checkout-submit")],
      &["main"],
      Some(0),
    )];

    for (class, method, title) in [
      ("Expect", "toHaveText", "Expect \"toHaveText\""),
      ("LocatorAssertions", "toBeVisible", "expect.toBeVisible"),
      ("", "toContainText", "expect(locator).toContainText"),
      ("Assert", "equal", "assert.equal"),
    ] {
      let failed_assertion = Action {
        class: class.to_string(),
        method: method.to_string(),
        title: title.to_string(),
        locator_bundle: Some(LocatorBundle {
          role: Some("button".to_string()),
          name: Some("Complete Purchase".to_string()),
          test_id: Some("checkout-submit".to_string()),
          ..LocatorBundle::default()
        }),
        ..Action::default()
      };
      let candidates = rank_heal_candidates(&failed_assertion, &page_elements);
      assert!(
        candidates.is_empty(),
        "assertion ({class}, {method}, {title}) must never produce heal candidates: {candidates:?}"
      );
    }
  }

  #[test]
  fn legacy_trace_action_json_without_locator_bundle_deserializes_cleanly() {
    let legacy_json = r##"{
      "callId": "call@2",
      "parentId": "call@1",
      "class": "Locator",
      "method": "click",
      "title": "locator.click",
      "params": { "selector": "#go" },
      "pageId": "page@1",
      "startTime": 70.0,
      "endTime": 1070.0,
      "error": { "name": "TimeoutError", "message": "Timeout 1000ms exceeded" },
      "attachments": [],
      "logs": ["waiting for locator('#go')"],
      "stack": [],
      "point": [12.0, 34.0]
    }"##;

    let action: Action = serde_json::from_str(legacy_json).expect("legacy action must deserialize");
    assert_eq!(action.call_id, "call@2");
    assert_eq!(action.api_name(), "Locator.click");
    assert!(action.locator_bundle.is_none());
    assert!(action.dom_fingerprint.is_none());

    // Round-trip skips absent optional fields so legacy output shape is preserved.
    let reserialized = serde_json::to_string(&action).expect("serialize");
    assert!(!reserialized.contains("locatorBundle"));
    assert!(!reserialized.contains("domFingerprint"));
  }

  #[test]
  fn candidates_are_capped_at_five_and_sorted_descending() {
    let failed_action = Action {
      class: "Locator".to_string(),
      method: "click".to_string(),
      locator_bundle: Some(LocatorBundle {
        role: Some("button".to_string()),
        name: Some("Submit Order Now".to_string()),
        landmark: Some("main".to_string()),
        ..LocatorBundle::default()
      }),
      ..Action::default()
    };

    let page_elements: Vec<DomFingerprint> = [
      "Submit Order Now",
      "Submit Order",
      "Submit Now",
      "Order Now",
      "Submit",
      "Order",
      "Now",
    ]
    .iter()
    .enumerate()
    .map(|(i, label)| {
      fp_with(
        "button",
        Some("button"),
        Some(label),
        &[],
        &["main"],
        u32::try_from(i).ok(),
      )
    })
    .collect();

    let candidates = rank_heal_candidates(&failed_action, &page_elements);
    assert_eq!(candidates.len(), 5);
    for pair in candidates.windows(2) {
      assert!(
        pair[0].confidence >= pair[1].confidence,
        "candidates must be sorted descending: {candidates:?}"
      );
    }
  }
}
