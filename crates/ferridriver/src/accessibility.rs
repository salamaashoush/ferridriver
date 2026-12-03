//! Accessibility auditing, by running axe-core inside the page.
//!
//! Lighthouse's accessibility category is 67 audits, and every one of
//! them is a wrapper that looks up a rule id in what axe-core already
//! decided. Porting the wrappers would port nothing; running the engine
//! they wrap covers all 67 at once and stays current with it, provided
//! it is asked for the rules it hides by default
//! (`LIGHTHOUSE_ENABLED_RULES`).
//!
//! axe-core is not vendored here. It is a third-party artifact under a
//! different licence, fetched to the same cache as the browsers by
//! [`crate::install::BrowserInstaller::install_axe_core`] and pinned to
//! the version Lighthouse bundles so the two can be compared rule for
//! rule.
//!
//! The result shape below is axe's own. Reducing it to a pass/fail
//! count would throw away the part anyone acts on: which element, and
//! why.

use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

use crate::error::{FerriError, Result};

/// Severity tier assigned by axe-core to a failing rule, ordered from least
/// severe (`Minor`) to most severe (`Critical`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccessibilityImpact {
  Minor,
  Moderate,
  Serious,
  Critical,
}

impl AccessibilityImpact {
  /// Parse an axe-core impact string case-insensitively, returning `None` for
  /// unrecognized values.
  #[must_use]
  pub fn from_str_lossy(s: &str) -> Option<Self> {
    match s.trim().to_ascii_lowercase().as_str() {
      "minor" => Some(Self::Minor),
      "moderate" => Some(Self::Moderate),
      "serious" => Some(Self::Serious),
      "critical" => Some(Self::Critical),
      _ => None,
    }
  }

  /// Lowercase axe-core wire name.
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Minor => "minor",
      Self::Moderate => "moderate",
      Self::Serious => "serious",
      Self::Critical => "critical",
    }
  }
}

impl std::fmt::Display for AccessibilityImpact {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

/// What to run, and over what.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityOptions {
  /// Restrict the audit to these CSS selectors. Empty audits the whole
  /// document, which is what axe does by default.
  #[serde(default)]
  pub include: Vec<String>,
  /// Subtrees to leave out, for regions a page does not own.
  #[serde(default)]
  pub exclude: Vec<String>,
  /// Rule tags to run, such as `wcag2a` or `best-practice`. Empty runs
  /// every rule axe has.
  #[serde(default)]
  pub tags: Vec<String>,
  /// Specific axe-core rule IDs to disable (`rules: { [id]: { enabled: false } }`).
  #[serde(default)]
  pub disable_rules: Vec<String>,
  /// Drop violations whose impact is below this minimum threshold.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub min_impact: Option<AccessibilityImpact>,
}

/// One element a rule had something to say about.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityNode {
  /// CSS selectors locating the element, outermost frame first.
  #[serde(default)]
  pub target: Vec<String>,
  #[serde(default)]
  pub html: String,
  /// Why the rule fired here, in axe's words.
  #[serde(default, rename = "failureSummary")]
  pub failure_summary: String,
}

/// One rule's verdict, with the elements behind it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityRule {
  pub id: String,
  /// `minor`, `moderate`, `serious` or `critical`. Absent on rules that
  /// passed, and on some that could not be decided.
  #[serde(default)]
  pub impact: Option<String>,
  #[serde(default)]
  pub help: String,
  #[serde(default, rename = "helpUrl")]
  pub help_url: String,
  /// Which standards the rule belongs to (`wcag2a`, `best-practice`).
  #[serde(default)]
  pub tags: Vec<String>,
  #[serde(default)]
  pub nodes: Vec<AccessibilityNode>,
}

/// What axe found.
///
/// Four outcomes, not two. `incomplete` is the one that matters and the
/// one a pass/fail summary loses: axe reached a question it cannot
/// answer without a human, and reporting that as a pass would be a
/// claim nobody checked.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityReport {
  #[serde(default)]
  pub violations: Vec<AccessibilityRule>,
  #[serde(default)]
  pub passes: Vec<AccessibilityRule>,
  #[serde(default)]
  pub incomplete: Vec<AccessibilityRule>,
  #[serde(default)]
  pub inapplicable: Vec<AccessibilityRule>,
  /// The engine that produced this, so a report carries the version its
  /// verdicts came from.
  #[serde(default)]
  pub engine: String,
}

/// Exact 58 weighted accessibility rules from Lighthouse 13.7.0
/// (`core/config/default-config.js`), keyed by axe-core rule ID.
///
/// Non-Lighthouse and zero-weight axe rules (such as
/// `scrollable-region-focusable` and `region`) are intentionally omitted and
/// excluded from the category score denominator.
pub const LIGHTHOUSE_A11Y_WEIGHTS: &[(&str, u32)] = &[
  ("accesskeys", 7),
  ("aria-allowed-attr", 10),
  ("aria-command-name", 7),
  ("aria-conditional-attr", 7),
  ("aria-deprecated-role", 1),
  ("aria-dialog-name", 7),
  ("aria-hidden-body", 10),
  ("aria-hidden-focus", 7),
  ("aria-input-field-name", 7),
  ("aria-meter-name", 7),
  ("aria-progressbar-name", 7),
  ("aria-prohibited-attr", 7),
  ("aria-required-attr", 10),
  ("aria-required-children", 10),
  ("aria-required-parent", 10),
  ("aria-roles", 10),
  ("aria-text", 7),
  ("aria-toggle-field-name", 7),
  ("aria-tooltip-name", 7),
  ("aria-treeitem-name", 7),
  ("aria-valid-attr-value", 10),
  ("aria-valid-attr", 10),
  ("button-name", 10),
  ("bypass", 7),
  ("color-contrast", 7),
  ("definition-list", 7),
  ("dlitem", 7),
  ("document-title", 7),
  ("duplicate-id-aria", 10),
  ("form-field-multiple-labels", 3),
  ("frame-title", 7),
  ("heading-order", 3),
  ("html-has-lang", 7),
  ("html-lang-valid", 7),
  ("html-xml-lang-mismatch", 3),
  ("image-alt", 10),
  ("input-button-name", 10),
  ("input-image-alt", 10),
  ("label", 10),
  ("link-in-text-block", 7),
  ("link-name", 7),
  ("list", 7),
  ("listitem", 7),
  ("meta-refresh", 10),
  ("meta-viewport", 10),
  ("object-alt", 7),
  ("select-name", 10),
  ("skip-link", 3),
  ("tabindex", 7),
  ("target-size", 7),
  ("td-headers-attr", 7),
  ("th-has-data-cells", 7),
  ("valid-lang", 7),
  ("video-caption", 10),
  ("landmark-one-main", 3),
  ("autocomplete-valid", 1),
  ("presentation-role-conflict", 1),
  ("svg-img-alt", 1),
];

/// Look up the Lighthouse 13.7.0 accessibility category weight for an axe-core
/// rule ID, returning `None` for non-Lighthouse or zero-weight rules excluded
/// from Lighthouse's accessibility category score denominator.
#[must_use]
pub fn lighthouse_rule_weight(rule_id: &str) -> Option<u32> {
  LIGHTHOUSE_A11Y_WEIGHTS
    .iter()
    .find_map(|&(id, weight)| (id == rule_id).then_some(weight))
}

impl AccessibilityReport {
  /// Every element that failed a rule, across all violations.
  #[must_use]
  pub fn violation_count(&self) -> usize {
    self.violations.iter().map(|rule| rule.nodes.len()).sum()
  }

  /// Violations ordered worst first, which is the order anyone reading
  /// them wants.
  #[must_use]
  pub fn violations_by_impact(&self) -> Vec<&AccessibilityRule> {
    let mut rules: Vec<&AccessibilityRule> = self.violations.iter().collect();
    rules.sort_by_key(|rule| {
      let rank = match rule.impact.as_deref() {
        Some("critical") => 0,
        Some("serious") => 1,
        Some("moderate") => 2,
        Some("minor") => 3,
        _ => 4,
      };
      (rank, std::cmp::Reverse(rule.nodes.len()))
    });
    rules
  }

  /// Retain only violations whose impact is at least `min_impact`.
  pub fn filter_by_min_impact(&mut self, min_impact: AccessibilityImpact) {
    self.violations.retain(|rule| {
      rule
        .impact
        .as_deref()
        .and_then(AccessibilityImpact::from_str_lossy)
        .is_some_and(|impact| impact >= min_impact)
    });
  }

  /// Apply host-side post-filters from [`AccessibilityOptions`] (currently
  /// [`AccessibilityOptions::min_impact`]).
  pub fn apply_options(&mut self, options: &AccessibilityOptions) {
    if let Some(min_impact) = options.min_impact {
      self.filter_by_min_impact(min_impact);
    }
  }

  /// Weighted 0–100 Lighthouse 13.7.0 accessibility category score:
  /// `round(100 * passed_weight / (passed_weight + failed_weight))`.
  ///
  /// Matches Lighthouse by summing weights exclusively for rules present in
  /// [`LIGHTHOUSE_A11Y_WEIGHTS`], excluding non-Lighthouse axe rules as well as
  /// `incomplete` and `inapplicable` rules from the denominator. If a rule
  /// appears in both `passes` and `violations`, it is counted once as failed.
  /// Returns `None` when neither `passes` nor `violations` contain any
  /// weighted Lighthouse rules.
  #[must_use]
  pub fn lighthouse_score(&self) -> Option<u8> {
    let mut failed_ids = rustc_hash::FxHashSet::default();
    let mut failed_weight: u64 = 0;
    for rule in &self.violations {
      if let Some(weight) = lighthouse_rule_weight(&rule.id)
        && failed_ids.insert(rule.id.as_str())
      {
        failed_weight += u64::from(weight);
      }
    }

    let mut passed_ids = rustc_hash::FxHashSet::default();
    let mut passed_weight: u64 = 0;
    for rule in &self.passes {
      if !failed_ids.contains(rule.id.as_str())
        && let Some(weight) = lighthouse_rule_weight(&rule.id)
        && passed_ids.insert(rule.id.as_str())
      {
        passed_weight += u64::from(weight);
      }
    }

    let total = passed_weight + failed_weight;
    if total == 0 {
      return None;
    }
    let rounded = ((passed_weight * 100) + (total / 2)) / total;
    Some(u8::try_from(rounded.min(100)).unwrap_or(100))
  }

  /// Compact, LLM-first markdown summary with Lighthouse score, impact
  /// breakdown, worst-first violations, truncated HTML snippets (≤180 chars),
  /// CSS/shadow-piercing selectors, and failure summaries.
  #[must_use]
  pub fn to_markdown(&self, max_nodes_per_rule: usize) -> String {
    let mut out = String::new();
    match self.lighthouse_score() {
      Some(score) => {
        let _ = writeln!(out, "# Accessibility Report (Lighthouse Score: {score}/100)");
      },
      None => {
        let _ = writeln!(out, "# Accessibility Report (Lighthouse Score: N/A)");
      },
    }
    if !self.engine.is_empty() {
      let _ = writeln!(out, "Engine: {}", self.engine);
    }

    let (mut critical, mut serious, mut moderate, mut minor) = (0usize, 0usize, 0usize, 0usize);
    for rule in &self.violations {
      match rule.impact.as_deref().and_then(AccessibilityImpact::from_str_lossy) {
        Some(AccessibilityImpact::Critical) => critical += 1,
        Some(AccessibilityImpact::Serious) => serious += 1,
        Some(AccessibilityImpact::Moderate) => moderate += 1,
        Some(AccessibilityImpact::Minor) => minor += 1,
        None => {},
      }
    }

    let _ = writeln!(
      out,
      "Summary: {} violation rules ({} nodes), {} passed, {} incomplete, {} inapplicable",
      self.violations.len(),
      self.violation_count(),
      self.passes.len(),
      self.incomplete.len(),
      self.inapplicable.len()
    );
    let _ = writeln!(
      out,
      "Impact: {critical} critical, {serious} serious, {moderate} moderate, {minor} minor"
    );

    if self.violations.is_empty() {
      let _ = writeln!(out, "\nNo accessibility violations found.");
    } else {
      let _ = writeln!(out, "\n## Violations");
      for rule in self.violations_by_impact() {
        let impact = rule.impact.as_deref().unwrap_or("unknown").to_ascii_uppercase();
        let _ = writeln!(
          out,
          "\n### [{impact}] `{}` — {} ({} node{})",
          rule.id,
          rule.help,
          rule.nodes.len(),
          if rule.nodes.len() == 1 { "" } else { "s" }
        );
        if !rule.help_url.is_empty() {
          let _ = writeln!(out, "Docs: {}", rule.help_url);
        }
        let shown = rule.nodes.len().min(max_nodes_per_rule);
        for node in rule.nodes.iter().take(shown) {
          let selector = if node.target.is_empty() {
            "<unknown>".to_string()
          } else {
            node.target.join(" | ")
          };
          let html = compact_snippet(&node.html, 180);
          let summary = compact_snippet(&node.failure_summary, 240);
          let _ = writeln!(out, "- Selector: `{selector}`");
          if !html.is_empty() {
            let _ = writeln!(out, "  HTML: `{html}`");
          }
          if !summary.is_empty() {
            let _ = writeln!(out, "  Fix: {summary}");
          }
        }
        if rule.nodes.len() > shown {
          let remaining = rule.nodes.len() - shown;
          let _ = writeln!(
            out,
            "- ... and {remaining} more node{}",
            if remaining == 1 { "" } else { "s" }
          );
        }
      }
    }

    if !self.incomplete.is_empty() {
      let ids: Vec<&str> = self.incomplete.iter().map(|r| r.id.as_str()).collect();
      let _ = writeln!(out, "\n## Incomplete (Needs Manual Review)\n{}", ids.join(", "));
    }

    out
  }
}

/// Collapse whitespace into single spaces and cap to at most `max_chars`
/// Unicode scalar values, appending `...` when truncated.
fn compact_snippet(s: &str, max_chars: usize) -> String {
  let mut out = String::new();
  let mut count = 0usize;
  let mut prev_ws = false;
  let mut truncated = false;
  for ch in s.trim().chars() {
    let is_ws = ch.is_whitespace();
    if is_ws {
      if prev_ws {
        continue;
      }
      prev_ws = true;
    } else {
      prev_ws = false;
    }
    if count >= max_chars {
      truncated = true;
      break;
    }
    out.push(if is_ws { ' ' } else { ch });
    count += 1;
  }
  if truncated {
    let keep = max_chars.saturating_sub(3);
    let prefix: String = out.chars().take(keep).collect();
    if max_chars >= 3 { format!("{prefix}...") } else { prefix }
  } else {
    out
  }
}

/// Minimal page-side probe to check whether `window.axe` is already loaded,
/// avoiding redundant 560 KB transfers across CDP/WebKit/BiDi.
pub const HAS_AXE_SCRIPT: &str = "() => typeof window.axe !== 'undefined'";

/// Everything that happens in the page, in one evaluate.
///
/// One call and not two, deliberately. A frame-scoped evaluate can land
/// in the utility world, and axe defined by one evaluate is then
/// invisible to the next; running the load and the audit together means
/// they share a world whatever the backend chose. The load tries indirect
/// eval first so axe's UMD wrapper sees global scope and attaches to
/// `window`, then falls back to `Function` and `<script>` element injection
/// (forwarding an existing script `nonce` when present) so pages with
/// `unsafe-eval`-restricted CSP either succeed or report a clear CSP error.
const INJECT_AND_RUN: &str = r"
(async (arg) => {
  if (typeof window.axe === 'undefined') {
    let loadErr = null;
    try {
      (0, eval)(arg.source);
    } catch (e) {
      loadErr = e;
    }
    if (typeof window.axe === 'undefined') {
      try {
        (new Function(arg.source)).call(window);
      } catch (e) {
        loadErr = loadErr || e;
      }
    }
    if (typeof window.axe === 'undefined' && typeof document !== 'undefined') {
      try {
        const script = document.createElement('script');
        const existingNonce = document.querySelector('script[nonce]');
        if (existingNonce && existingNonce.nonce) {
          script.nonce = existingNonce.nonce;
        }
        script.textContent = arg.source;
        const host = document.head || document.documentElement;
        if (host) {
          host.appendChild(script);
          script.remove();
        }
      } catch (e) {
        loadErr = loadErr || e;
      }
    }
    if (typeof window.axe === 'undefined') {
      const detail = loadErr
        ? String(loadErr && loadErr.message ? loadErr.message : loadErr)
        : 'axe-core did not attach to window';
      const isCsp = loadErr && (
        loadErr.name === 'EvalError'
        || /content security policy|unsafe-eval|unsafe-inline/i.test(detail)
      );
      const message = isCsp
        ? 'Content Security Policy (CSP) blocked axe-core injection (' + detail + '). Enable bypassCSP on the browser context or run in an isolated CDP utility world.'
        : 'axe-core failed to load: ' + detail;
      return JSON.stringify({ error: message });
    }
  }
  return await (SCRIPT)(arg.options);
})
";

/// The rules axe will not run unless it is asked to, which Lighthouse
/// asks for.
///
/// Copied from the `rules` map Lighthouse hands `axe.run`
/// (`core/gather/gatherers/accessibility.js`; every id here is one it
/// sets `enabled: true`). Most are on by default and repeating them
/// costs nothing, but five are not, and without this an audit that
/// claims to cover what Lighthouse covers is missing them:
/// `identical-links-same-purpose` and `target-size` ship `enabled:
/// false`, and `label-content-name-mismatch`, `table-fake-caption` and
/// `td-has-header` are tagged `experimental`, which axe's default
/// `tagExclude` drops. A per-rule flag is the only lever that reaches
/// both, since it is consulted before either filter.
///
/// Lighthouse's matching `enabled: false` entries are deliberately NOT
/// mirrored. It narrows axe to the rules its own 67 audits wrap; this
/// reports everything the engine has, so its exclusions would only lose
/// findings.
const LIGHTHOUSE_ENABLED_RULES: &str = concat!(
  "'accesskeys','aria-allowed-role','aria-conditional-attr','aria-deprecated-role',",
  "'aria-dialog-name','aria-prohibited-attr','aria-treeitem-name','aria-text',",
  "'autocomplete-valid','empty-heading','heading-order','html-xml-lang-mismatch',",
  "'identical-links-same-purpose','image-redundant-alt','input-button-name',",
  "'label-content-name-mismatch','landmark-one-main','link-in-text-block','meta-viewport',",
  "'presentation-role-conflict','select-name','skip-link','svg-img-alt','tabindex',",
  "'table-duplicate-name','table-fake-caption','target-size','td-has-header'",
);

/// The call that runs axe once it is on the page.
///
/// `axe.run` resolves to an object far larger than the verdicts: every
/// rule carries its full check tree, and a page of any size produces
/// megabytes of it. This keeps the fields anyone reads and stringifies
/// the result, because a value this size crossing the protocol as a
/// structured object is re-serialised by each backend's own remote-value
/// format on the way.
const RUN_AXE: &str = r"
(async (options) => {
  if (typeof axe === 'undefined') return JSON.stringify({ error: 'axe-core did not load' });
  const context = {};
  if (options.include.length) context.include = options.include.map(s => [s]);
  if (options.exclude.length) context.exclude = options.exclude.map(s => [s]);
  const runOptions = { resultTypes: ['violations', 'incomplete'] };
  // A per-rule flag wins over runOnly, so asking for tags has to mean
  // those tags and nothing else; the extra rules are for the unfiltered
  // run, where 'every rule axe has' is the promise being kept.
  if (options.tags.length) {
    runOptions.runOnly = { type: 'tag', values: options.tags };
  } else {
    runOptions.rules = {};
    for (const id of [ENABLED_RULES]) runOptions.rules[id] = { enabled: true };
  }
  if (Array.isArray(options.disableRules) && options.disableRules.length) {
    runOptions.rules = runOptions.rules || {};
    for (const id of options.disableRules) runOptions.rules[id] = { enabled: false };
  }
  try {
    const result = await axe.run(Object.keys(context).length ? context : document, runOptions);
    const rule = r => ({
      id: r.id, impact: r.impact ?? null, help: r.help ?? '', helpUrl: r.helpUrl ?? '',
      tags: r.tags ?? [],
      nodes: (r.nodes ?? []).map(n => ({
        target: (n.target ?? []).map((t) => Array.isArray(t) ? t.join(' >>> ') : String(t)),
        html: n.html ?? '',
        failureSummary: n.failureSummary ?? '',
      })),
    });
    return JSON.stringify({
      violations: result.violations.map(rule),
      passes: result.passes.map(rule),
      incomplete: result.incomplete.map(rule),
      inapplicable: result.inapplicable.map(rule),
      engine: 'axe-core/' + (result.testEngine?.version ?? 'unknown'),
    });
  } catch (e) {
    // A throw does not survive the trip out of the page: the host sees
    // `Uncaught` and nothing else. Hand the message back as data.
    return JSON.stringify({ error: String(e && e.message ? e.message : e) });
  }
})
";

/// Turn what the page returned into a report.
///
/// # Errors
///
/// [`FerriError::Backend`] when axe reported a failure of its own, or
/// when the payload is not the shape this asked for.
pub fn parse_report(payload: &str) -> Result<AccessibilityReport> {
  #[derive(Deserialize)]
  struct Envelope {
    #[serde(default)]
    error: Option<String>,
  }
  let envelope: Envelope =
    serde_json::from_str(payload).map_err(|e| FerriError::backend(format!("axe-core returned no result: {e}")))?;
  if let Some(error) = envelope.error {
    return Err(FerriError::backend(format!("axe-core failed: {error}")));
  }
  serde_json::from_str(payload).map_err(|e| FerriError::backend(format!("axe-core result was unreadable: {e}")))
}

/// Parse an axe-core JSON payload and apply host-side filters from `options`
/// (such as [`AccessibilityOptions::min_impact`]).
///
/// # Errors
///
/// Same as [`parse_report`].
pub fn parse_report_with_options(payload: &str, options: &AccessibilityOptions) -> Result<AccessibilityReport> {
  let mut report = parse_report(payload)?;
  report.apply_options(options);
  Ok(report)
}

/// The expression that runs an already-injected `window.axe`, avoiding
/// transmitting the 560 KB bundle again.
#[must_use]
pub fn run_existing_axe_source() -> String {
  RUN_AXE.replace("ENABLED_RULES", LIGHTHOUSE_ENABLED_RULES)
}

/// The single expression that loads axe and runs it.
#[must_use]
pub fn inject_and_run_source() -> String {
  INJECT_AND_RUN.replace("SCRIPT", &run_existing_axe_source())
}

/// What the page-side call needs, as one argument.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuditArgument<'a> {
  pub source: &'a str,
  pub options: AuditOptions,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuditOptions {
  pub include: Vec<String>,
  pub exclude: Vec<String>,
  pub tags: Vec<String>,
  #[serde(default)]
  pub disable_rules: Vec<String>,
}

impl From<AccessibilityOptions> for AuditOptions {
  fn from(options: AccessibilityOptions) -> Self {
    Self {
      include: options.include,
      exclude: options.exclude,
      tags: options.tags,
      disable_rules: options.disable_rules,
    }
  }
}

static AXE_SOURCE_CACHE: OnceLock<Arc<str>> = OnceLock::new();

/// Read the installed `axe.min.js` asynchronously via `tokio::fs` and cache it
/// process-wide in an [`OnceLock`].
///
/// Calling this repeatedly avoids blocking a Tokio worker thread on disk I/O
/// and avoids re-allocating the ~560 KB source string on every audit.
///
/// # Errors
///
/// [`FerriError::Unsupported`] when `axe-core` has not been installed yet.
pub async fn load_axe_source_cached() -> Result<Arc<str>> {
  if let Some(cached) = AXE_SOURCE_CACHE.get() {
    return Ok(Arc::clone(cached));
  }
  let path = crate::install::BrowserInstaller::new().axe_core_path();
  let source = tokio::fs::read_to_string(&path).await.map_err(|e| {
    FerriError::unsupported(format!(
      "axe-core is not installed ({e}). Run `ferridriver install axe` to fetch it into {}",
      path.display()
    ))
  })?;
  let arc: Arc<str> = Arc::from(source);
  let _ = AXE_SOURCE_CACHE.set(Arc::clone(&arc));
  Ok(AXE_SOURCE_CACHE.get().map_or(arc, Arc::clone))
}

/// Run axe-core in the page's isolated utility world when the backend supports
/// it (e.g. CDP), bypassing strict page CSP and avoiding redundant 560 KB
/// transfers once `window.axe` is already present in that world.
///
/// Returns `None` on backends without a direct utility-world evaluation path
/// (Classic `WebDriver`), signalling callers to fall back to `Page::evaluate`.
///
/// # Errors
///
/// [`FerriError::Unsupported`] when `axe-core` is not installed, or
/// [`FerriError::Backend`] when injection or execution fails.
pub async fn run_in_utility_world(
  page: &crate::backend::AnyPage,
  options: AccessibilityOptions,
) -> Option<Result<AccessibilityReport>> {
  let has_axe = match page.evaluate_in_utility(None, &format!("({HAS_AXE_SCRIPT})()")).await? {
    Ok(Some(serde_json::Value::Bool(present))) => present,
    Ok(_) => false,
    Err(err) => return Some(Err(err)),
  };

  if !has_axe {
    let source = match load_axe_source_cached().await {
      Ok(source) => source,
      Err(err) => return Some(Err(err)),
    };
    let inject_expr = format!("{source}\n;typeof window.axe !== 'undefined'");
    if let Some(Err(err)) = page.evaluate_in_utility(None, &inject_expr).await {
      return Some(Err(err));
    }
  }

  let min_impact = options.min_impact;
  let audit_opts = AuditOptions::from(options);
  let opts_json = match serde_json::to_string(&audit_opts) {
    Ok(json) => json,
    Err(err) => return Some(Err(FerriError::from(err))),
  };
  let expr = format!("({})({opts_json})", run_existing_axe_source());
  let value = match page.evaluate_in_utility(None, &expr).await? {
    Ok(value) => value,
    Err(err) => return Some(Err(err)),
  };
  let Some(payload) = value.as_ref().and_then(serde_json::Value::as_str) else {
    return Some(Err(FerriError::backend("axe-core returned a non-string result")));
  };
  let mut report = match parse_report(payload) {
    Ok(report) => report,
    Err(err) => return Some(Err(err)),
  };
  if let Some(min) = min_impact {
    report.filter_by_min_impact(min);
  }
  Some(Ok(report))
}

/// Read the installed axe-core, or say how to get it.
///
/// # Errors
///
/// [`FerriError::Unsupported`] when it has not been installed, because
/// this is a missing prerequisite rather than a failure of the page.
pub fn load_axe_source(path: &std::path::Path) -> Result<String> {
  std::fs::read_to_string(path).map_err(|e| {
    FerriError::unsupported(format!(
      "axe-core is not installed ({e}). Run `ferridriver install axe` to fetch it into {}",
      path.display()
    ))
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  fn make_rule(id: &str, impact: Option<&str>, nodes: usize) -> AccessibilityRule {
    AccessibilityRule {
      id: id.into(),
      impact: impact.map(str::to_string),
      help: format!("Help for {id}"),
      help_url: format!("https://dequeuniversity.com/rules/axe/4.12/{id}"),
      tags: Vec::new(),
      nodes: vec![
        AccessibilityNode {
          target: vec!["html".into()],
          html: "<div>example</div>".into(),
          failure_summary: "Fix the element".into(),
        };
        nodes
      ],
    }
  }

  #[test]
  fn an_error_from_the_page_becomes_a_typed_error_not_a_report() {
    let error = parse_report(r#"{"error":"axe-core did not load"}"#).unwrap_err();
    assert!(error.to_string().contains("did not load"), "{error}");
  }

  #[test]
  fn violations_are_ordered_worst_first_then_by_how_many_elements_failed() {
    let report = AccessibilityReport {
      violations: vec![
        make_rule("minor-one", Some("minor"), 9),
        make_rule("critical-one", Some("critical"), 1),
        make_rule("serious-few", Some("serious"), 1),
        make_rule("serious-many", Some("serious"), 4),
      ],
      ..Default::default()
    };
    let order: Vec<&str> = report.violations_by_impact().iter().map(|r| r.id.as_str()).collect();
    assert_eq!(order, ["critical-one", "serious-many", "serious-few", "minor-one"]);
    assert_eq!(report.violation_count(), 15);
  }

  #[test]
  fn a_real_axe_payload_keeps_the_element_and_the_reason() {
    let payload = r#"{
      "violations": [{
        "id": "image-alt", "impact": "critical", "help": "Images must have alternate text",
        "helpUrl": "https://dequeuniversity.com/rules/axe/4.12/image-alt", "tags": ["wcag2a"],
        "nodes": [{"target": ["body > img.thumb"], "html": "<img class=\"thumb\">",
                   "failureSummary": "Fix any of the following: Element has no alt attribute"}]
      }],
      "passes": [], "incomplete": [], "inapplicable": [],
      "engine": "axe-core/4.12.1"
    }"#;
    let report = parse_report(payload).unwrap();
    assert_eq!(report.engine, "axe-core/4.12.1");
    let violation = &report.violations[0];
    assert_eq!(violation.id, "image-alt");
    assert_eq!(violation.nodes[0].target, ["body > img.thumb"]);
    assert!(violation.nodes[0].failure_summary.contains("no alt attribute"));
  }

  #[test]
  fn lighthouse_weights_have_no_duplicates() {
    assert_eq!(LIGHTHOUSE_A11Y_WEIGHTS.len(), 58);
    let mut seen = rustc_hash::FxHashSet::default();
    for &(id, weight) in LIGHTHOUSE_A11Y_WEIGHTS {
      assert!(weight > 0, "rule {id} must have positive weight");
      assert!(seen.insert(id), "duplicate rule id in LIGHTHOUSE_A11Y_WEIGHTS: {id}");
    }
    // Weight 10
    assert_eq!(lighthouse_rule_weight("image-alt"), Some(10));
    assert_eq!(lighthouse_rule_weight("duplicate-id-aria"), Some(10));
    assert_eq!(lighthouse_rule_weight("meta-refresh"), Some(10));
    assert_eq!(lighthouse_rule_weight("select-name"), Some(10));
    assert_eq!(lighthouse_rule_weight("video-caption"), Some(10));
    // Weight 7
    assert_eq!(lighthouse_rule_weight("color-contrast"), Some(7));
    assert_eq!(lighthouse_rule_weight("document-title"), Some(7));
    assert_eq!(lighthouse_rule_weight("link-name"), Some(7));
    assert_eq!(lighthouse_rule_weight("link-in-text-block"), Some(7));
    // Weight 3
    assert_eq!(lighthouse_rule_weight("heading-order"), Some(3));
    assert_eq!(lighthouse_rule_weight("landmark-one-main"), Some(3));
    assert_eq!(lighthouse_rule_weight("skip-link"), Some(3));
    // Weight 1
    assert_eq!(lighthouse_rule_weight("aria-deprecated-role"), Some(1));
    assert_eq!(lighthouse_rule_weight("autocomplete-valid"), Some(1));
    assert_eq!(lighthouse_rule_weight("presentation-role-conflict"), Some(1));
    assert_eq!(lighthouse_rule_weight("svg-img-alt"), Some(1));
    // Non-Lighthouse / zero-weight axe rules return None
    assert_eq!(lighthouse_rule_weight("scrollable-region-focusable"), None);
    assert_eq!(lighthouse_rule_weight("region"), None);
    assert_eq!(lighthouse_rule_weight("some-custom-rule"), None);
  }

  #[test]
  fn lighthouse_score_computes_exact_weighted_percentage_excluding_incomplete_and_inapplicable() {
    // Empty report has no applicable/decidable rules.
    assert_eq!(AccessibilityReport::default().lighthouse_score(), None);

    // Only incomplete & inapplicable rules still yield None.
    let undecided = AccessibilityReport {
      incomplete: vec![make_rule("color-contrast", Some("serious"), 1)],
      inapplicable: vec![make_rule("image-alt", None, 0)],
      ..Default::default()
    };
    assert_eq!(undecided.lighthouse_score(), None);

    // Non-Lighthouse axe rules alone do not contribute to the denominator.
    let non_lighthouse_only = AccessibilityReport {
      passes: vec![make_rule("region", None, 1)],
      violations: vec![make_rule("scrollable-region-focusable", Some("serious"), 1)],
      ..Default::default()
    };
    assert_eq!(non_lighthouse_only.lighthouse_score(), None);

    // Passes: image-alt (10) + color-contrast (7) = 17 (custom-pass excluded)
    // Violations: document-title (7) + heading-order (3) = 10 (scrollable-region-focusable excluded)
    // Incomplete & inapplicable must be excluded from denominator!
    // Score: round(100 * 17 / (17 + 10)) = round(1700 / 27) = round(62.9629...) = 63.
    let mixed = AccessibilityReport {
      passes: vec![
        make_rule("image-alt", None, 1),
        make_rule("color-contrast", None, 1),
        make_rule("custom-pass", None, 1),
      ],
      violations: vec![
        make_rule("document-title", Some("serious"), 1),
        make_rule("heading-order", Some("moderate"), 1),
        make_rule("scrollable-region-focusable", Some("serious"), 2),
      ],
      incomplete: vec![make_rule("button-name", Some("critical"), 2)],
      inapplicable: vec![make_rule("video-caption", None, 0)],
      engine: "axe-core/4.12.1".into(),
    };
    assert_eq!(mixed.lighthouse_score(), Some(63));

    // All pass => 100.
    let perfect = AccessibilityReport {
      passes: vec![make_rule("image-alt", None, 1)],
      ..Default::default()
    };
    assert_eq!(perfect.lighthouse_score(), Some(100));

    // All fail => 0.
    let zero = AccessibilityReport {
      violations: vec![make_rule("image-alt", Some("critical"), 1)],
      ..Default::default()
    };
    assert_eq!(zero.lighthouse_score(), Some(0));

    // Halfway rounding check: passed=1 (autocomplete-valid), failed=7 (color-contrast) => 100/8 = 12.5 => 13.
    let half_up = AccessibilityReport {
      passes: vec![make_rule("autocomplete-valid", None, 1)],
      violations: vec![make_rule("color-contrast", Some("serious"), 1)],
      ..Default::default()
    };
    assert_eq!(half_up.lighthouse_score(), Some(13));
  }

  #[test]
  fn lighthouse_13_7_conformance_mobile_96_and_desktop_93() {
    let mobile_passing_ids = [
      "aria-allowed-attr",
      "aria-conditional-attr",
      "aria-deprecated-role",
      "aria-hidden-body",
      "aria-hidden-focus",
      "aria-prohibited-attr",
      "aria-required-attr",
      "aria-roles",
      "aria-valid-attr",
      "aria-valid-attr-value",
      "button-name",
      "bypass",
      "document-title",
      "duplicate-id-aria",
      "heading-order",
      "html-has-lang",
      "html-lang-valid",
      "image-alt",
      "landmark-one-main",
      "link-in-text-block",
      "link-name",
      "list",
      "listitem",
      "meta-viewport",
    ];
    assert_eq!(mobile_passing_ids.len(), 24);

    // Real Lighthouse 13.7.0 Mobile run: 24 passing (weight 184) + 1 failing
    // `color-contrast` (weight 7) + non-Lighthouse `scrollable-region-focusable`
    // violation (excluded) => round(100 * 184 / 191) = 96.
    let mobile = AccessibilityReport {
      passes: mobile_passing_ids.iter().map(|id| make_rule(id, None, 1)).collect(),
      violations: vec![
        make_rule("color-contrast", Some("serious"), 2),
        make_rule("scrollable-region-focusable", Some("serious"), 1),
        make_rule("region", Some("moderate"), 3),
      ],
      incomplete: vec![make_rule("target-size", Some("serious"), 1)],
      inapplicable: vec![make_rule("video-caption", None, 0)],
      engine: "axe-core/4.12.1".into(),
    };
    assert_eq!(mobile.lighthouse_score(), Some(96));

    // Real Lighthouse 13.7.0 Desktop run: 23 passing (weight 177) + failing
    // `color-contrast` (7) + failing `link-name` (7) => round(100 * 177 / 191) = 93.
    let desktop_passing: Vec<AccessibilityRule> = mobile_passing_ids
      .iter()
      .filter(|&&id| id != "link-name")
      .map(|id| make_rule(id, None, 1))
      .collect();
    assert_eq!(desktop_passing.len(), 23);

    let desktop = AccessibilityReport {
      passes: desktop_passing,
      violations: vec![
        make_rule("color-contrast", Some("serious"), 2),
        make_rule("link-name", Some("serious"), 1),
      ],
      engine: "axe-core/4.12.1".into(),
      ..Default::default()
    };
    assert_eq!(desktop.lighthouse_score(), Some(93));
  }

  #[test]
  fn lighthouse_score_counts_rule_in_both_passes_and_violations_as_failed_once() {
    // If axe reports the same rule in both `passes` and `violations` (or repeats
    // a rule ID), it must count once as failed and never be added to `passed_weight`.
    // Passed: document-title (7). Failed: image-alt (10).
    // Score: round(100 * 7 / 17) = 41 (NOT 17 / 27 = 63).
    let report = AccessibilityReport {
      passes: vec![
        make_rule("image-alt", None, 2),
        make_rule("document-title", None, 1),
        make_rule("document-title", None, 1),
      ],
      violations: vec![
        make_rule("image-alt", Some("critical"), 1),
        make_rule("image-alt", Some("critical"), 1),
      ],
      ..Default::default()
    };
    assert_eq!(report.lighthouse_score(), Some(41));
  }

  #[test]
  fn min_impact_filtering_drops_lower_severity_violations() {
    assert_eq!(
      AccessibilityImpact::from_str_lossy("SERIOUS"),
      Some(AccessibilityImpact::Serious)
    );
    assert_eq!(AccessibilityImpact::from_str_lossy("unknown"), None);
    assert!(AccessibilityImpact::Minor < AccessibilityImpact::Moderate);
    assert!(AccessibilityImpact::Moderate < AccessibilityImpact::Serious);
    assert!(AccessibilityImpact::Serious < AccessibilityImpact::Critical);

    let mut report = AccessibilityReport {
      violations: vec![
        make_rule("minor-rule", Some("minor"), 1),
        make_rule("moderate-rule", Some("moderate"), 1),
        make_rule("serious-rule", Some("serious"), 1),
        make_rule("critical-rule", Some("critical"), 1),
        make_rule("no-impact-rule", None, 1),
      ],
      ..Default::default()
    };

    let opts = AccessibilityOptions {
      min_impact: Some(AccessibilityImpact::Serious),
      ..Default::default()
    };
    report.apply_options(&opts);
    let ids: Vec<&str> = report.violations.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["serious-rule", "critical-rule"]);
  }

  #[test]
  fn markdown_renders_score_impact_order_truncated_html_and_shadow_targets() {
    let long_html = format!("<div class=\"card\">{}</div>", "x".repeat(250));
    let mut critical = make_rule("image-alt", Some("critical"), 2);
    critical.nodes[0].target = vec!["#shadow-host >>> img.thumb".into()];
    critical.nodes[0].html = long_html;
    critical.nodes[0].failure_summary = "Element has no alt attribute".into();

    let report = AccessibilityReport {
      passes: vec![make_rule("document-title", None, 1)],
      violations: vec![make_rule("heading-order", Some("moderate"), 1), critical],
      incomplete: vec![make_rule("color-contrast", Some("serious"), 1)],
      inapplicable: Vec::new(),
      engine: "axe-core/4.12.1".into(),
    };

    let md = report.to_markdown(1);
    assert!(md.contains("Lighthouse Score: 35/100"), "{md}");
    assert!(md.contains("1 critical, 0 serious, 1 moderate, 0 minor"), "{md}");
    // Worst-first: critical before moderate.
    let crit_pos = md.find("[CRITICAL] `image-alt`").unwrap();
    let mod_pos = md.find("[MODERATE] `heading-order`").unwrap();
    assert!(crit_pos < mod_pos, "expected critical before moderate:\n{md}");
    assert!(md.contains("#shadow-host >>> img.thumb"), "{md}");
    assert!(md.contains("... and 1 more node"), "{md}");
    // Truncated HTML line stays <= 180 chars inside backticks.
    let html_line = md.lines().find(|l| l.trim_start().starts_with("HTML: `")).unwrap();
    let snippet = html_line.trim().trim_start_matches("HTML: `").trim_end_matches('`');
    assert!(snippet.chars().count() <= 180, "snippet too long: {}", snippet.len());
    assert!(snippet.ends_with("..."), "expected ellipsis: {snippet}");
    assert!(
      md.contains("## Incomplete (Needs Manual Review)\ncolor-contrast"),
      "{md}"
    );
  }

  #[test]
  fn generated_scripts_include_shadow_join_disable_rules_and_csp_fallback() {
    let run = run_existing_axe_source();
    assert!(run.contains("Array.isArray(t) ? t.join(' >>> ') : String(t)"));
    assert!(run.contains("options.disableRules"));

    let full = inject_and_run_source();
    assert!(full.contains("document.createElement('script')"));
    assert!(full.contains("Content Security Policy (CSP)"));
    assert!(HAS_AXE_SCRIPT.contains("window.axe"));
  }
}
