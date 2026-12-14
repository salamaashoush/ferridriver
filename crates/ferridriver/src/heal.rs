//! Runtime deterministic-to-AI self-healing hook for failed locator actions.
//!
//! # Safety invariant
//!
//! Self-healing is strictly restricted to user-interaction locator misses
//! (`click`, `fill`, `hover`, `press`, `check`, `select_option`, …) and is
//! **never** invoked on assertions (`expect.*`, `toBe*`, `toHave*`, …).
//! When no [`HealHook`] is configured on a context or page, locator actions pay
//! a single relaxed atomic load and zero allocations.

use std::fmt;
use std::sync::Arc;

use ferridriver_trace::heal::{is_assertion_action, rank_heal_candidates};
use ferridriver_trace::model::{Action, DomFingerprint, LocatorBundle};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::frame::Frame;

/// Default minimum confidence threshold for [`DeterministicHealHook`].
pub const DEFAULT_MIN_CONFIDENCE: f64 = 0.75;

/// Context handed to [`HealHook::on_locator_failed`] after a locator
/// interaction action fails to resolve an element.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocatorFailureContext {
  /// Original selector string that failed to resolve.
  pub selector: String,
  /// Interaction action name (e.g. `"click"`, `"fill"`, `"hover"`).
  pub action: String,
  /// Current page URL when the action failed.
  pub page_url: String,
  /// Failure message returned by the locator loop.
  pub error_message: String,
  /// Optional previously recorded semantic [`LocatorBundle`] (for example from
  /// a prior passing trace or baseline).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub locator_bundle: Option<LocatorBundle>,
  /// Optional previously recorded [`DomFingerprint`].
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub dom_fingerprint: Option<DomFingerprint>,
  /// Interactive DOM element fingerprints observed on the current frame.
  #[serde(default)]
  pub page_elements: Vec<DomFingerprint>,
}

/// Replacement selector returned by a [`HealHook`] for a single retry attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealResolution {
  /// Replacement selector string usable by `page.locator(...)` /
  /// `frame.locator(...)`.
  pub selector: String,
  /// Confidence score in `[0.0, 1.0]`.
  pub confidence: f64,
  /// Human-readable rationale suitable for trace logs or audit reports.
  pub reason: String,
  /// `true` when produced by deterministic scoring; `false` for AI/LLM hooks.
  pub deterministic: bool,
}

/// Structured audit record captured on [`crate::Page::heal_events`] whenever a
/// runtime [`HealHook`] proposes a replacement selector for a failed locator
/// interaction (suitable for downstream test-repair diffing).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealEvent {
  /// Interaction action name (e.g. `"click"`, `"fill"`).
  pub action: String,
  /// Original failing selector (including any frame-locator prefix).
  pub original_selector: String,
  /// Replacement selector attempted (preserving any frame-locator prefix).
  pub healed_selector: String,
  /// Page URL at the time healing occurred.
  pub page_url: String,
  /// Confidence score in `[0.0, 1.0]` reported by the hook.
  pub confidence: f64,
  /// Human-readable rationale from the hook.
  pub reason: String,
  /// `true` when produced deterministically; `false` for AI/LLM hooks.
  pub deterministic: bool,
  /// `true` if the healed retry succeeded; `false` if it also failed.
  pub succeeded: bool,
}

/// Boxed future returned by [`HealHook::on_locator_failed`].
pub type HealFuture<'a> = BoxFuture<'a, Option<HealResolution>>;

/// Pluggable runtime self-healing hook invoked **only** when a locator
/// interaction misses its target element.
pub trait HealHook: Send + Sync + fmt::Debug {
  /// Suggest a replacement selector for a failed locator interaction, or return
  /// `None` to preserve the original failure.
  fn on_locator_failed(&self, ctx: LocatorFailureContext) -> HealFuture<'_>;
}

/// Returns `true` strictly for user-interaction locator actions that are
/// eligible for self-healing. Always returns `false` for assertions, reads, and
/// waits.
#[must_use]
pub fn is_healable_action(action: &str) -> bool {
  if is_assertion_action(action) {
    return false;
  }
  matches!(
    action,
    "click"
      | "dblclick"
      | "right_click"
      | "tap"
      | "fill"
      | "type"
      | "press"
      | "hover"
      | "focus"
      | "clear"
      | "check"
      | "uncheck"
      | "set_checked"
      | "select_option"
      | "drag_to"
      | "set_input_files"
  )
}

/// Deterministic [`HealHook`] backed by [`ferridriver_trace::heal::rank_heal_candidates`].
///
/// Optionally carries a lookup map of baseline [`LocatorBundle`]s keyed by
/// original selector so repeated runs can heal drifted CSS/ID selectors without
/// invoking an LLM.
#[derive(Clone)]
pub struct DeterministicHealHook {
  min_confidence: f64,
  bundles: rustc_hash::FxHashMap<String, LocatorBundle>,
  test_id_attribute: String,
}

impl fmt::Debug for DeterministicHealHook {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("DeterministicHealHook")
      .field("min_confidence", &self.min_confidence)
      .field("bundle_count", &self.bundles.len())
      .field("test_id_attribute", &self.test_id_attribute)
      .finish()
  }
}

impl Default for DeterministicHealHook {
  fn default() -> Self {
    Self::new()
  }
}

impl DeterministicHealHook {
  /// Construct a deterministic heal hook with [`DEFAULT_MIN_CONFIDENCE`] (`0.75`).
  #[must_use]
  pub fn new() -> Self {
    Self {
      min_confidence: DEFAULT_MIN_CONFIDENCE,
      bundles: rustc_hash::FxHashMap::default(),
      test_id_attribute: "data-testid".to_owned(),
    }
  }

  /// Override the minimum confidence score in `[0.0, 1.0]` required to emit a
  /// [`HealResolution`]. `NaN` falls back to [`DEFAULT_MIN_CONFIDENCE`].
  #[must_use]
  pub fn with_min_confidence(mut self, min_confidence: f64) -> Self {
    self.min_confidence = if min_confidence.is_nan() {
      DEFAULT_MIN_CONFIDENCE
    } else {
      min_confidence.clamp(0.0, 1.0)
    };
    self
  }

  /// Override the `testIdAttribute` emitted for `TestId` candidates (default `"data-testid"`).
  #[must_use]
  pub fn with_test_id_attribute(mut self, attr: impl Into<String>) -> Self {
    self.test_id_attribute = attr.into();
    self
  }

  /// Seed a baseline [`LocatorBundle`] for `selector`.
  #[must_use]
  pub fn with_bundle(mut self, selector: impl Into<String>, bundle: LocatorBundle) -> Self {
    self.bundles.insert(selector.into(), bundle);
    self
  }

  /// Seed multiple `(selector, LocatorBundle)` baseline entries.
  #[must_use]
  pub fn with_bundles(mut self, bundles: impl IntoIterator<Item = (String, LocatorBundle)>) -> Self {
    self.bundles.extend(bundles);
    self
  }

  /// Synchronously rank and select the top deterministic candidate for `ctx`.
  #[must_use]
  pub fn resolve(&self, ctx: &LocatorFailureContext) -> Option<HealResolution> {
    if !is_healable_action(&ctx.action) || ctx.page_elements.is_empty() {
      return None;
    }

    let bundle = ctx
      .locator_bundle
      .clone()
      .or_else(|| self.bundles.get(&ctx.selector).cloned())
      .or_else(|| infer_bundle_from_selector(&ctx.selector));

    let failed_action = Action {
      class: "Locator".to_owned(),
      method: ctx.action.clone(),
      title: format!("locator.{}", ctx.action),
      params: serde_json::json!({ "selector": ctx.selector }),
      locator_bundle: bundle,
      dom_fingerprint: ctx.dom_fingerprint.clone(),
      ..Action::default()
    };

    let candidates = rank_heal_candidates(&failed_action, &ctx.page_elements);
    let best = candidates
      .into_iter()
      .find(|cand| cand.confidence >= self.min_confidence)?;
    let selector = playwright_locator_to_selector(&best.locator, &self.test_id_attribute).unwrap_or(best.locator);

    Some(HealResolution {
      selector,
      confidence: best.confidence,
      reason: best.reason,
      deterministic: true,
    })
  }
}

impl HealHook for DeterministicHealHook {
  fn on_locator_failed(&self, ctx: LocatorFailureContext) -> HealFuture<'_> {
    let resolved = self.resolve(&ctx);
    Box::pin(async move { resolved })
  }
}

/// Composes a primary (typically deterministic) [`HealHook`] with a fallback
/// (typically AI/LLM) [`HealHook`].
///
/// The fallback hook is called only when the primary hook returns `None` and
/// [`is_healable_action`] confirms the failure is a user interaction (never an
/// assertion).
#[derive(Debug)]
pub struct ChainedHealHook {
  primary: Arc<dyn HealHook>,
  fallback: Arc<dyn HealHook>,
}

impl ChainedHealHook {
  /// Create a deterministic-to-AI (or general primary-to-fallback) heal chain.
  #[must_use]
  pub fn new(primary: Arc<dyn HealHook>, fallback: Arc<dyn HealHook>) -> Self {
    Self { primary, fallback }
  }
}

impl HealHook for ChainedHealHook {
  fn on_locator_failed(&self, ctx: LocatorFailureContext) -> HealFuture<'_> {
    Box::pin(async move {
      if !is_healable_action(&ctx.action) {
        return None;
      }
      if let Some(res) = self.primary.on_locator_failed(ctx.clone()).await {
        return Some(res);
      }
      self.fallback.on_locator_failed(ctx).await
    })
  }
}

/// Best-effort extraction of semantic hints directly from a failed selector
/// string (e.g. `internal:testid=[data-testid="submit"s]`,
/// `internal:role=button[name="Save"i]`, `[data-testid="submit"]`).
fn infer_bundle_from_selector(selector: &str) -> Option<LocatorBundle> {
  let trimmed = selector.trim();
  if trimmed.is_empty() {
    return None;
  }
  let mut bundle = LocatorBundle {
    css: Some(trimmed.to_owned()),
    ..LocatorBundle::default()
  };
  let mut found_semantic = false;

  if let Some(val) = extract_attr_literal(trimmed, "data-testid")
    .or_else(|| extract_attr_literal(trimmed, "data-test-id"))
    .or_else(|| extract_attr_literal(trimmed, "data-test"))
  {
    bundle.test_id = Some(val);
    found_semantic = true;
  }
  if let Some(val) = extract_attr_literal(trimmed, "aria-label") {
    bundle.label = Some(val.clone());
    bundle.name = Some(val);
    found_semantic = true;
  }
  if let Some(val) = extract_attr_literal(trimmed, "placeholder") {
    bundle.placeholder = Some(val);
    found_semantic = true;
  }
  if let Some(rest) = trimmed.strip_prefix("internal:role=") {
    let role = rest.split_once('[').map_or(rest, |(head, _)| head).trim();
    if !role.is_empty() {
      bundle.role = Some(role.to_owned());
      found_semantic = true;
    }
    if let Some(name) = extract_attr_literal(rest, "name") {
      bundle.name = Some(name);
      found_semantic = true;
    }
  } else if let Some(rest) = trimmed.strip_prefix("internal:label=") {
    if let Some(val) = unquote_internal_literal(rest) {
      bundle.label = Some(val);
      found_semantic = true;
    }
  } else if let Some(rest) = trimmed.strip_prefix("internal:attr=[placeholder=") {
    if let Some(val) = extract_attr_literal(rest, "placeholder").or_else(|| unquote_internal_literal(rest)) {
      bundle.placeholder = Some(val);
      found_semantic = true;
    }
  } else if let Some(rest) = trimmed.strip_prefix("internal:text=")
    && let Some(val) = unquote_internal_literal(rest)
  {
    bundle.text = Some(val);
    found_semantic = true;
  }

  found_semantic.then_some(bundle)
}

fn extract_attr_literal(input: &str, attr_name: &str) -> Option<String> {
  let needle = format!("{attr_name}=");
  let mut search_from = 0usize;
  while let Some(rel) = input.get(search_from..)?.find(&needle) {
    let start = search_from + rel;
    let boundary_ok = if start == 0 {
      true
    } else {
      input
        .get(..start)
        .and_then(|s| s.chars().next_back())
        .is_some_and(|ch| !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_')
    };
    let after_start = start + needle.len();
    if boundary_ok && let Some(val) = unquote_internal_literal(input.get(after_start..)?.trim_start()) {
      return Some(val);
    }
    search_from = after_start;
  }
  None
}

fn unquote_internal_literal(input: &str) -> Option<String> {
  let mut chars = input.chars();
  let first = chars.next()?;
  if first != '"' && first != '\'' {
    return None;
  }
  let mut out = String::new();
  let mut escaped = false;
  for ch in chars {
    if escaped {
      out.push(ch);
      escaped = false;
      continue;
    }
    if ch == '\\' {
      escaped = true;
      continue;
    }
    if ch == first {
      return (!out.is_empty()).then_some(out);
    }
    out.push(ch);
  }
  None
}

/// Convert a canonical Playwright locator string emitted by
/// [`ferridriver_trace::heal::rank_heal_candidates`] (e.g.
/// `getByTestId('checkout-submit')`,
/// `getByRole('button', { name: 'Complete Purchase' })`,
/// `getByLabel('Work Email')`) into a ferridriver internal selector string
/// accepted directly by `frame.locator(...)`.
#[must_use]
pub fn playwright_locator_to_selector(locator_expr: &str, test_id_attr: &str) -> Option<String> {
  let expr = locator_expr.trim();
  if let Some(inner) = expr.strip_prefix("getByTestId(").and_then(|s| s.strip_suffix(')')) {
    let val = parse_js_string(inner.trim())?;
    let escaped = escape_selector_double_quoted(&val);
    return Some(format!("internal:testid=[{test_id_attr}=\"{escaped}\"s]"));
  }
  if let Some(inner) = expr.strip_prefix("getByRole(").and_then(|s| s.strip_suffix(')')) {
    let (role_part, rest) = split_top_level_comma(inner);
    let role = parse_js_string(role_part.trim())?;
    if let Some(opts) = rest
      && let Some((_, after_name)) = opts.split_once("name:")
      && let Some(name) = parse_js_string_prefix(after_name.trim_start())
    {
      let escaped = escape_selector_double_quoted(&name);
      return Some(format!("internal:role={role}[name=\"{escaped}\"i]"));
    }
    return Some(format!("internal:role={role}"));
  }
  if let Some(inner) = expr.strip_prefix("getByLabel(").and_then(|s| s.strip_suffix(')')) {
    let val = parse_js_string(inner.trim())?;
    let escaped = escape_selector_double_quoted(&val);
    return Some(format!("internal:label=\"{escaped}\"i"));
  }
  if let Some(inner) = expr.strip_prefix("getByPlaceholder(").and_then(|s| s.strip_suffix(')')) {
    let val = parse_js_string(inner.trim())?;
    let escaped = escape_selector_double_quoted(&val);
    return Some(format!("internal:attr=[placeholder=\"{escaped}\"i]"));
  }
  if let Some(inner) = expr.strip_prefix("getByText(").and_then(|s| s.strip_suffix(')')) {
    let val = parse_js_string(inner.trim())?;
    let escaped = escape_selector_double_quoted(&val);
    return Some(format!("internal:text=\"{escaped}\"i"));
  }
  None
}

fn escape_selector_double_quoted(value: &str) -> String {
  let mut out = String::with_capacity(value.len());
  for ch in value.chars() {
    match ch {
      '\\' => out.push_str("\\\\"),
      '"' => out.push_str("\\\""),
      '\n' => out.push_str("\\n"),
      '\r' => out.push_str("\\r"),
      other => out.push(other),
    }
  }
  out
}

fn split_top_level_comma(input: &str) -> (&str, Option<&str>) {
  let mut in_quote: Option<char> = None;
  let mut escaped = false;
  for (idx, ch) in input.char_indices() {
    if escaped {
      escaped = false;
      continue;
    }
    if let Some(q) = in_quote {
      if ch == '\\' {
        escaped = true;
      } else if ch == q {
        in_quote = None;
      }
      continue;
    }
    if ch == '\'' || ch == '"' {
      in_quote = Some(ch);
    } else if ch == ','
      && let (Some(head), Some(tail)) = (input.get(..idx), input.get(idx + 1..))
    {
      return (head, Some(tail));
    }
  }
  (input, None)
}

fn parse_js_string(input: &str) -> Option<String> {
  parse_js_string_prefix(input)
}

fn parse_js_string_prefix(input: &str) -> Option<String> {
  let mut chars = input.chars();
  let quote = chars.next()?;
  if quote != '\'' && quote != '"' {
    return None;
  }
  let mut out = String::new();
  let mut escaped = false;
  for ch in chars {
    if escaped {
      match ch {
        'n' => out.push('\n'),
        'r' => out.push('\r'),
        't' => out.push('\t'),
        other => out.push(other),
      }
      escaped = false;
      continue;
    }
    if ch == '\\' {
      escaped = true;
      continue;
    }
    if ch == quote {
      return Some(out);
    }
    out.push(ch);
  }
  None
}

/// Compact DOM evaluation script that collects up to 200 visible interactive
/// element [`DomFingerprint`]s from the current frame for runtime healing.
const COLLECT_FINGERPRINTS_JS: &str = r#"(() => {
  const MAX = 200;
  const LANDMARKS = new Set(['MAIN', 'NAV', 'FORM', 'HEADER', 'FOOTER', 'ASIDE', 'SECTION', 'DIALOG']);
  const ATTR_NAMES = ['id', 'name', 'type', 'role', 'aria-label', 'placeholder', 'title', 'alt', 'data-testid', 'data-test-id', 'data-test', 'href'];
  const IMPLICIT_ROLE = (el) => {
    const explicit = el.getAttribute('role');
    if (explicit) return explicit.trim().toLowerCase();
    const tag = el.tagName;
    if (tag === 'BUTTON') return 'button';
    if (tag === 'A' && el.hasAttribute('href')) return 'link';
    if (tag === 'TEXTAREA') return 'textbox';
    if (tag === 'SELECT') return 'combobox';
    if (tag === 'INPUT') {
      const t = (el.type || 'text').toLowerCase();
      if (t === 'button' || t === 'submit' || t === 'reset') return 'button';
      if (t === 'checkbox') return 'checkbox';
      if (t === 'radio') return 'radio';
      if (t === 'search') return 'searchbox';
      return 'textbox';
    }
    return null;
  };
  const ACC_NAME = (el) => {
    const aria = el.getAttribute('aria-label');
    if (aria && aria.trim()) return aria.trim();
    if (el.id) {
      const lbl = document.querySelector(`label[for="${CSS.escape(el.id)}"]`);
      if (lbl && lbl.textContent && lbl.textContent.trim()) return lbl.textContent.trim();
    }
    const parentLabel = el.closest('label');
    if (parentLabel && parentLabel.textContent && parentLabel.textContent.trim()) {
      return parentLabel.textContent.trim().slice(0, 120);
    }
    const val = (el.tagName === 'INPUT' && (el.type === 'submit' || el.type === 'button')) ? el.value : '';
    if (val && val.trim()) return val.trim();
    const txt = (el.innerText || el.textContent || '').trim().replace(/\s+/g, ' ');
    if (txt) return txt.slice(0, 120);
    const title = el.getAttribute('title') || el.getAttribute('placeholder') || el.getAttribute('alt');
    return title && title.trim() ? title.trim() : null;
  };
  const nodes = document.querySelectorAll('a[href],button,input,textarea,select,[role],[data-testid],[data-test-id],[data-test],[tabindex]');
  const out = [];
  for (const el of nodes) {
    if (out.length >= MAX) break;
    const rect = el.getBoundingClientRect();
    if (rect.width === 0 && rect.height === 0) continue;
    const style = window.getComputedStyle(el);
    if (style && (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse' || parseFloat(style.opacity) === 0)) continue;
    const attributes = {};
    for (const attr of ATTR_NAMES) {
      const v = el.getAttribute(attr);
      if (v !== null && v.trim() !== '') attributes[attr] = v.trim();
    }
    const ancestorRoles = [];
    let cur = el.parentElement;
    while (cur && ancestorRoles.length < 4) {
      const r = cur.getAttribute('role');
      if (r && r.trim()) ancestorRoles.push(r.trim().toLowerCase());
      else if (LANDMARKS.has(cur.tagName)) ancestorRoles.push(cur.tagName.toLowerCase());
      cur = cur.parentElement;
    }
    let siblingIndex = 0;
    if (el.parentElement) {
      for (const sib of el.parentElement.children) {
        if (sib === el) break;
        if (sib.tagName === el.tagName) siblingIndex++;
      }
    }
    out.push({
      ariaRole: IMPLICIT_ROLE(el),
      accessibleName: ACC_NAME(el),
      tag: el.tagName.toLowerCase(),
      attributes,
      ancestorRoles,
      siblingIndex
    });
  }
  return JSON.stringify(out);
})()"#;

/// Collect live interactive [`DomFingerprint`]s from `frame` for runtime
/// self-healing. Returns an empty vector on evaluation errors so healing never
/// masks the underlying locator error.
pub(crate) async fn collect_frame_fingerprints(frame: &Frame) -> Vec<DomFingerprint> {
  let inner = frame.page_arc().inner();
  let evaluated = if frame.is_main_frame() {
    inner.evaluate(COLLECT_FINGERPRINTS_JS).await
  } else {
    inner.evaluate_in_frame(COLLECT_FINGERPRINTS_JS, frame.id()).await
  };
  let Ok(Some(val)) = evaluated else {
    return Vec::new();
  };
  match val {
    serde_json::Value::String(raw) => serde_json::from_str(&raw).unwrap_or_default(),
    other => serde_json::from_value(other).unwrap_or_default(),
  }
}

#[cfg(test)]
mod tests {
  use std::collections::BTreeMap;
  use std::sync::atomic::{AtomicUsize, Ordering};

  use super::*;

  fn fp(
    tag: &str,
    role: Option<&str>,
    name: Option<&str>,
    attrs: &[(&str, &str)],
    ancestors: &[&str],
  ) -> DomFingerprint {
    let mut attributes = BTreeMap::new();
    for (k, v) in attrs {
      attributes.insert((*k).to_owned(), (*v).to_owned());
    }
    DomFingerprint {
      aria_role: role.map(ToString::to_string),
      accessible_name: name.map(ToString::to_string),
      tag: tag.to_owned(),
      attributes,
      ancestor_roles: ancestors.iter().map(|s| (*s).to_owned()).collect(),
      sibling_index: Some(0),
    }
  }

  #[tokio::test]
  async fn deterministic_heal_hook_heals_action_miss_and_never_heals_assertions() {
    let hook = DeterministicHealHook::new().with_bundle(
      "#old-submit",
      LocatorBundle {
        role: Some("button".to_owned()),
        name: Some("Complete Purchase".to_owned()),
        test_id: Some("checkout-submit".to_owned()),
        css: Some("#old-submit".to_owned()),
        tag: Some("button".to_owned()),
        landmark: Some("form".to_owned()),
        ..LocatorBundle::default()
      },
    );

    let elements = vec![fp(
      "button",
      Some("button"),
      Some("Complete Purchase"),
      &[("id", "new-submit"), ("data-testid", "checkout-submit")],
      &["form", "main"],
    )];

    // Interaction action heals cleanly to an executable ferridriver selector.
    let click_ctx = LocatorFailureContext {
      selector: "#old-submit".to_owned(),
      action: "click".to_owned(),
      page_url: "https://shop.example.com/checkout".to_owned(),
      error_message: "timeout waiting for #old-submit".to_owned(),
      locator_bundle: None,
      dom_fingerprint: None,
      page_elements: elements.clone(),
    };
    let resolved = hook
      .on_locator_failed(click_ctx)
      .await
      .expect("deterministic heal should resolve");
    assert!(resolved.deterministic);
    assert!(resolved.confidence >= 0.95);
    assert_eq!(resolved.selector, r#"internal:testid=[data-testid="checkout-submit"s]"#);

    // Assertions MUST NEVER be healed.
    for assertion_action in ["toBeVisible", "expect.toHaveText", "to_have_count", "assertVisible"] {
      let assertion_ctx = LocatorFailureContext {
        selector: "#old-submit".to_owned(),
        action: assertion_action.to_owned(),
        page_url: "https://shop.example.com/checkout".to_owned(),
        error_message: "assertion failed".to_owned(),
        locator_bundle: None,
        dom_fingerprint: None,
        page_elements: elements.clone(),
      };
      assert!(
        hook.on_locator_failed(assertion_ctx).await.is_none(),
        "assertion action {assertion_action} must never be healed"
      );
    }
  }

  #[derive(Debug)]
  struct MockAiHook {
    calls: AtomicUsize,
  }

  impl HealHook for MockAiHook {
    fn on_locator_failed(&self, _ctx: LocatorFailureContext) -> HealFuture<'_> {
      self.calls.fetch_add(1, Ordering::SeqCst);
      Box::pin(async move {
        Some(HealResolution {
          selector: r#"internal:role=button[name="Pay Now"i]"#.to_owned(),
          confidence: 0.88,
          reason: "AI semantic fallback".to_owned(),
          deterministic: false,
        })
      })
    }
  }

  #[tokio::test]
  async fn chained_heal_hook_falls_back_to_ai_only_when_deterministic_misses_and_never_on_assertions() {
    let primary = Arc::new(DeterministicHealHook::new());
    let ai = Arc::new(MockAiHook {
      calls: AtomicUsize::new(0),
    });
    let chain = ChainedHealHook::new(primary, Arc::clone(&ai) as Arc<dyn HealHook>);

    // Assertion never reaches AI fallback either.
    let assertion_ctx = LocatorFailureContext {
      selector: "#missing".to_owned(),
      action: "toHaveText".to_owned(),
      page_url: "https://example.com".to_owned(),
      error_message: "expected text".to_owned(),
      locator_bundle: None,
      dom_fingerprint: None,
      page_elements: Vec::new(),
    };
    assert!(chain.on_locator_failed(assertion_ctx).await.is_none());
    assert_eq!(ai.calls.load(Ordering::SeqCst), 0);

    // Interaction miss with no deterministic match falls back to AI hook.
    let click_ctx = LocatorFailureContext {
      selector: "#completely-renamed".to_owned(),
      action: "click".to_owned(),
      page_url: "https://example.com".to_owned(),
      error_message: "timeout".to_owned(),
      locator_bundle: None,
      dom_fingerprint: None,
      page_elements: Vec::new(),
    };
    let resolved = chain
      .on_locator_failed(click_ctx)
      .await
      .expect("AI fallback should resolve");
    assert!(!resolved.deterministic);
    assert_eq!(resolved.selector, r#"internal:role=button[name="Pay Now"i]"#);
    assert_eq!(ai.calls.load(Ordering::SeqCst), 1);
  }

  #[test]
  fn playwright_locator_to_selector_converts_all_strategies() {
    assert_eq!(
      playwright_locator_to_selector("getByTestId('save-btn')", "data-testid").as_deref(),
      Some(r#"internal:testid=[data-testid="save-btn"s]"#)
    );
    assert_eq!(
      playwright_locator_to_selector("getByRole('button', { name: 'Sign In' })", "data-testid").as_deref(),
      Some(r#"internal:role=button[name="Sign In"i]"#)
    );
    assert_eq!(
      playwright_locator_to_selector("getByLabel('Work Email')", "data-testid").as_deref(),
      Some(r#"internal:label="Work Email"i"#)
    );
    assert_eq!(
      playwright_locator_to_selector("getByPlaceholder('you@company.com')", "data-testid").as_deref(),
      Some(r#"internal:attr=[placeholder="you@company.com"i]"#)
    );
    assert_eq!(
      playwright_locator_to_selector("getByText('Continue')", "data-testid").as_deref(),
      Some(r#"internal:text="Continue"i"#)
    );
  }

  #[test]
  fn with_min_confidence_handles_nan_and_attr_boundaries_and_assertions_excluded() {
    let hook = DeterministicHealHook::new().with_min_confidence(f64::NAN);
    assert!((hook.min_confidence - DEFAULT_MIN_CONFIDENCE).abs() < f64::EPSILON);

    // Attribute boundary: `name=` must NOT match `class-name=` or `username=`.
    assert_eq!(extract_attr_literal(r#"[class-name="foo"]"#, "name"), None);
    assert_eq!(extract_attr_literal(r#"[username="alice"]"#, "name"), None);
    assert_eq!(
      extract_attr_literal(r#"[class-name="foo"][name="Save"]"#, "name").as_deref(),
      Some("Save")
    );

    // All healable interaction actions are eligible; assertions are strictly excluded.
    for action in [
      "click",
      "dblclick",
      "right_click",
      "tap",
      "fill",
      "type",
      "press",
      "hover",
      "focus",
      "clear",
      "check",
      "uncheck",
      "set_checked",
      "select_option",
      "drag_to",
      "set_input_files",
    ] {
      assert!(is_healable_action(action), "expected {action} to be healable");
    }
    for assertion in ["toBeVisible", "toHaveText", "toContainText", "expect", "isVisible"] {
      assert!(!is_healable_action(assertion), "assertion {assertion} must never heal");
    }

    // COLLECT_FINGERPRINTS_JS filters hidden visibility and zero opacity elements.
    assert!(COLLECT_FINGERPRINTS_JS.contains("visibility === 'hidden'"));
    assert!(COLLECT_FINGERPRINTS_JS.contains("parseFloat(style.opacity) === 0"));
  }
}
