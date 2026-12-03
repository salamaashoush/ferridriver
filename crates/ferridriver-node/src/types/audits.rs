//! Accessibility, page-tool, page-quality, and trace-analysis NAPI types.

use napi::{Error, Result, Status};
use napi_derive::napi;

/// Options for `page.checkAccessibility`.
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct AccessibilityAuditOptions {
  /// CSS selectors to audit. Omitted or empty audits the whole document.
  pub include: Option<Vec<String>>,
  /// Subtrees to leave out, for regions the page does not own.
  pub exclude: Option<Vec<String>>,
  /// Rule tags to run, such as `wcag2a` or `best-practice`. Omitted or
  /// empty runs every rule axe-core has.
  pub tags: Option<Vec<String>>,
  /// Specific axe-core rule IDs to disable.
  pub disable_rules: Option<Vec<String>>,
  /// Drop violations whose impact is below this minimum severity threshold.
  #[napi(ts_type = "'minor' | 'moderate' | 'serious' | 'critical'")]
  pub min_impact: Option<String>,
}

impl TryFrom<AccessibilityAuditOptions> for ferridriver::accessibility::AccessibilityOptions {
  type Error = Error;

  fn try_from(options: AccessibilityAuditOptions) -> Result<Self> {
    let min_impact = options
      .min_impact
      .as_deref()
      .map(|raw| {
        ferridriver::accessibility::AccessibilityImpact::from_str_lossy(raw).ok_or_else(|| {
          Error::new(
            Status::InvalidArg,
            format!("minImpact must be 'minor', 'moderate', 'serious', or 'critical', got {raw:?}"),
          )
        })
      })
      .transpose()?;

    Ok(Self {
      include: options.include.unwrap_or_default(),
      exclude: options.exclude.unwrap_or_default(),
      tags: options.tags.unwrap_or_default(),
      disable_rules: options.disable_rules.unwrap_or_default(),
      min_impact,
    })
  }
}

/// One element a rule had something to say about.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct AccessibilityNode {
  /// CSS selectors locating the element, outermost frame first.
  pub target: Vec<String>,
  pub html: String,
  /// Why the rule fired here, in axe-core's words.
  pub failure_summary: String,
}

/// One rule's verdict, with the elements behind it.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct AccessibilityRule {
  pub id: String,
  /// `minor`, `moderate`, `serious` or `critical`.
  pub impact: Option<String>,
  pub help: String,
  pub help_url: String,
  /// Which standards the rule belongs to (`wcag2a`, `best-practice`).
  pub tags: Vec<String>,
  pub nodes: Vec<AccessibilityNode>,
}

/// What axe-core found. Four outcomes, not two: `incomplete` is a
/// question axe could not settle without a human, which is not a pass.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct AccessibilityReport {
  pub violations: Vec<AccessibilityRule>,
  pub passes: Vec<AccessibilityRule>,
  pub incomplete: Vec<AccessibilityRule>,
  pub inapplicable: Vec<AccessibilityRule>,
  /// The engine that produced this, e.g. `axe-core/4.12.1`.
  pub engine: String,
  /// Weighted 0–100 Lighthouse accessibility category score, or `undefined`
  /// when no pass/violation rules were evaluated.
  pub lighthouse_score: Option<u32>,
}

impl From<ferridriver::accessibility::AccessibilityNode> for AccessibilityNode {
  fn from(node: ferridriver::accessibility::AccessibilityNode) -> Self {
    Self {
      target: node.target,
      html: node.html,
      failure_summary: node.failure_summary,
    }
  }
}

impl From<ferridriver::accessibility::AccessibilityRule> for AccessibilityRule {
  fn from(rule: ferridriver::accessibility::AccessibilityRule) -> Self {
    Self {
      id: rule.id,
      impact: rule.impact,
      help: rule.help,
      help_url: rule.help_url,
      tags: rule.tags,
      nodes: rule.nodes.into_iter().map(Into::into).collect(),
    }
  }
}

impl From<ferridriver::accessibility::AccessibilityReport> for AccessibilityReport {
  fn from(report: ferridriver::accessibility::AccessibilityReport) -> Self {
    let lighthouse_score = report.lighthouse_score().map(u32::from);
    let rules = |list: Vec<ferridriver::accessibility::AccessibilityRule>| -> Vec<AccessibilityRule> {
      list.into_iter().map(Into::into).collect()
    };
    Self {
      violations: rules(report.violations),
      passes: rules(report.passes),
      incomplete: rules(report.incomplete),
      inapplicable: rules(report.inapplicable),
      engine: report.engine,
      lighthouse_score,
    }
  }
}

/// One group of tools a page announced about itself.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct PageToolGroup {
  pub name: String,
  pub description: Option<String>,
  pub tools: Vec<PageTool>,
}

/// One callable the page exposes.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct PageTool {
  pub name: String,
  pub description: String,
  /// The JSON schema its input has to satisfy, as the page wrote it.
  #[napi(ts_type = "Record<string, unknown>")]
  pub input_schema: serde_json::Value,
  #[napi(ts_type = "Record<string, unknown>")]
  pub annotations: Option<serde_json::Value>,
}

impl From<ferridriver::page_tools::PageToolGroup> for PageToolGroup {
  fn from(group: ferridriver::page_tools::PageToolGroup) -> Self {
    Self {
      name: group.name,
      description: group.description,
      tools: group
        .tools
        .into_iter()
        .map(|tool| PageTool {
          name: tool.name,
          description: tool.description,
          input_schema: tool.input_schema,
          annotations: tool.annotations,
        })
        .collect(),
    }
  }
}

/// Options for `page.checkPageQuality`.
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct PageQualityOptions {
  /// Lighthouse audit ids to run, e.g. `meta-description`. Omitted or
  /// empty runs every audit matching `categories` and not listed in `exclude`.
  pub only: Option<Vec<String>>,
  /// Lighthouse audit ids to skip.
  pub exclude: Option<Vec<String>>,
  /// Restrict to specific Lighthouse categories (`seo` or `best-practices`).
  /// Omitted or empty includes all categories.
  #[napi(ts_type = "Array<'seo' | 'best-practices'>")]
  pub categories: Option<Vec<String>>,
  /// Whether to keep `not-applicable` audits in the report. Defaults to `true`.
  pub include_not_applicable: Option<bool>,
}

impl TryFrom<PageQualityOptions> for ferridriver::audits::PageQualityOptions {
  type Error = Error;

  fn try_from(options: PageQualityOptions) -> Result<Self> {
    let categories = options
      .categories
      .unwrap_or_default()
      .into_iter()
      .map(|raw| match raw.trim().to_ascii_lowercase().as_str() {
        "seo" => Ok(ferridriver::audits::AuditCategory::Seo),
        "best-practices" | "best_practices" | "bestpractices" => Ok(ferridriver::audits::AuditCategory::BestPractices),
        _ => Err(Error::new(
          Status::InvalidArg,
          format!("categories entries must be 'seo' or 'best-practices', got {raw:?}"),
        )),
      })
      .collect::<Result<Vec<_>>>()?;

    Ok(Self {
      only: options.only.unwrap_or_default(),
      exclude: options.exclude.unwrap_or_default(),
      categories,
      include_not_applicable: options.include_not_applicable.unwrap_or(true),
    })
  }
}

/// One element an audit objected to.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct PageAuditItem {
  /// A CSS selector locating the element.
  pub selector: String,
  /// The element's opening tag, truncated.
  pub snippet: String,
  /// Whatever the audit has to say about this element: the offending
  /// link text, the two aspect ratios, the size it should have been.
  pub detail: String,
}

/// One audit's verdict.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct PageAuditResult {
  /// Lighthouse's own audit id, e.g. `image-aspect-ratio`.
  pub id: String,
  /// `seo` or `best-practices`.
  pub category: String,
  /// Lighthouse's title for the state this audit is in.
  pub title: String,
  pub passed: bool,
  /// Why it failed, where the audit has more to say than its title.
  pub explanation: Option<String>,
  /// The elements behind a failure, which is the part anyone acts on.
  pub items: Vec<PageAuditItem>,
  /// Normalized Lighthouse score (`0.0..=1.0`), or absent for informative /
  /// not-applicable audits.
  pub score: Option<f64>,
  /// How Lighthouse scores and displays this audit (`binary`, `informative`,
  /// or `not-applicable`).
  #[napi(ts_type = "'binary' | 'informative' | 'not-applicable'")]
  pub score_display_mode: String,
  /// Lighthouse category weight for weighted category scoring.
  pub weight: u32,
  /// Documentation URL explaining how to resolve failures.
  pub help_url: Option<String>,
}

/// Aggregate 0–100 Lighthouse category scores computed from page-quality audits.
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct PageQualityScores {
  pub seo: Option<u32>,
  pub best_practices: Option<u32>,
  /// Advisory 0–100 score across the five security header checks.
  pub security: Option<u32>,
}

/// Counts of audits by verdict bucket.
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct PageQualitySummary {
  pub passed: u32,
  pub failed: u32,
  pub informative: u32,
  pub not_applicable: u32,
}

/// What the live-page Lighthouse audits concluded, including category scores
/// and summary counts.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct PageQualityReport {
  pub url: String,
  pub audits: Vec<PageAuditResult>,
  pub scores: PageQualityScores,
  pub summary: PageQualitySummary,
}

impl From<ferridriver::audits::AuditItem> for PageAuditItem {
  fn from(item: ferridriver::audits::AuditItem) -> Self {
    Self {
      selector: item.selector,
      snippet: item.snippet,
      detail: item.detail,
    }
  }
}

impl From<ferridriver::audits::AuditResult> for PageAuditResult {
  fn from(audit: ferridriver::audits::AuditResult) -> Self {
    Self {
      id: audit.id,
      category: match audit.category {
        ferridriver::audits::AuditCategory::Seo => "seo".into(),
        ferridriver::audits::AuditCategory::BestPractices => "best-practices".into(),
      },
      title: audit.title,
      passed: audit.passed,
      explanation: audit.explanation,
      items: audit.items.into_iter().map(Into::into).collect(),
      score: audit.score,
      score_display_mode: match audit.score_display_mode {
        ferridriver::audits::ScoreDisplayMode::Binary => "binary".into(),
        ferridriver::audits::ScoreDisplayMode::Informative => "informative".into(),
        ferridriver::audits::ScoreDisplayMode::NotApplicable => "not-applicable".into(),
      },
      weight: audit.weight,
      help_url: audit.help_url,
    }
  }
}

impl PageQualityReport {
  pub(crate) fn from_core(report: ferridriver::audits::PageQualityReport, url: String) -> Self {
    let to_u32 = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    Self {
      url,
      audits: report.audits.into_iter().map(Into::into).collect(),
      scores: PageQualityScores {
        seo: report.scores.seo.map(u32::from),
        best_practices: report.scores.best_practices.map(u32::from),
        security: report.scores.security.map(u32::from),
      },
      summary: PageQualitySummary {
        passed: to_u32(report.summary.passed),
        failed: to_u32(report.summary.failed),
        informative: to_u32(report.summary.informative),
        not_applicable: to_u32(report.summary.not_applicable),
      },
    }
  }
}

impl From<ferridriver::audits::PageQualityReport> for PageQualityReport {
  fn from(report: ferridriver::audits::PageQualityReport) -> Self {
    Self::from_core(report, String::new())
  }
}

/// Analyze a saved Chrome performance trace JSON string offline using
/// `ferridriver-perf` and return the structured performance report.
///
/// `preset` may be `'mobile'` (default) or `'desktop'`.
///
/// # Errors
///
/// Returns `InvalidArg` when `preset` is unrecognized or `json` is not a valid
/// Chrome performance trace, or a generic error if report serialization fails.
#[napi]
pub fn analyze_trace(json: String, preset: Option<String>) -> Result<serde_json::Value> {
  let scoring_preset = match preset {
    None => ferridriver::ferridriver_perf::ScoringPreset::Mobile,
    Some(raw) => match raw.trim() {
      "" => ferridriver::ferridriver_perf::ScoringPreset::Mobile,
      p if p.eq_ignore_ascii_case("mobile") => ferridriver::ferridriver_perf::ScoringPreset::Mobile,
      p if p.eq_ignore_ascii_case("desktop") => ferridriver::ferridriver_perf::ScoringPreset::Desktop,
      other => {
        return Err(Error::new(
          Status::InvalidArg,
          format!("preset must be 'mobile' or 'desktop', got {other:?}"),
        ));
      },
    },
  };
  let opts = ferridriver::ferridriver_perf::AnalyzeOptions {
    preset: scoring_preset,
    coverage: None,
    ..Default::default()
  };
  let bytes = json.into_bytes();
  let report = ferridriver::ferridriver_perf::analyze_json_with_options(&bytes, &opts)
    .map_err(|e| Error::new(Status::InvalidArg, format!("failed to analyze trace: {e}")))?;
  serde_json::to_value(&report).map_err(|e| Error::from_reason(format!("failed to serialize performance report: {e}")))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn accessibility_options_wires_disable_rules_and_validates_min_impact() {
    let opts = AccessibilityAuditOptions {
      include: Some(vec!["main".into()]),
      exclude: Some(vec!["footer".into()]),
      tags: Some(vec!["wcag2a".into()]),
      disable_rules: Some(vec!["color-contrast".into()]),
      min_impact: Some("Serious".into()),
    };
    let core: ferridriver::accessibility::AccessibilityOptions = opts.try_into().unwrap();
    assert_eq!(core.include, vec!["main"]);
    assert_eq!(core.exclude, vec!["footer"]);
    assert_eq!(core.tags, vec!["wcag2a"]);
    assert_eq!(core.disable_rules, vec!["color-contrast"]);
    assert_eq!(
      core.min_impact,
      Some(ferridriver::accessibility::AccessibilityImpact::Serious)
    );

    let bad = AccessibilityAuditOptions {
      min_impact: Some("catastrophic".into()),
      ..Default::default()
    };
    let err = ferridriver::accessibility::AccessibilityOptions::try_from(bad).unwrap_err();
    assert_eq!(err.status, Status::InvalidArg);
  }

  #[test]
  fn page_quality_options_and_report_wire_all_fields() {
    let opts = PageQualityOptions {
      only: Some(vec!["document-title".into()]),
      exclude: Some(vec!["robots-txt".into()]),
      categories: Some(vec!["seo".into(), "best-practices".into()]),
      include_not_applicable: Some(false),
    };
    let core: ferridriver::audits::PageQualityOptions = opts.try_into().unwrap();
    assert_eq!(core.only, vec!["document-title"]);
    assert_eq!(core.exclude, vec!["robots-txt"]);
    assert_eq!(
      core.categories,
      vec![
        ferridriver::audits::AuditCategory::Seo,
        ferridriver::audits::AuditCategory::BestPractices,
      ]
    );
    assert!(!core.include_not_applicable);

    let bad = PageQualityOptions {
      categories: Some(vec!["unknown".into()]),
      ..Default::default()
    };
    let err = ferridriver::audits::PageQualityOptions::try_from(bad).unwrap_err();
    assert_eq!(err.status, Status::InvalidArg);

    let core_report = ferridriver::audits::run_with_options(
      &ferridriver::audits::Artifacts {
        url: "https://example.com".into(),
        document_title: "Example".into(),
        ..Default::default()
      },
      &ferridriver::audits::PageQualityOptions::default(),
    );
    let napi_report = PageQualityReport::from_core(core_report, "https://example.com".into());
    assert_eq!(napi_report.url, "https://example.com");
    assert!(napi_report.scores.seo.is_some());
    assert!(napi_report.summary.passed > 0);
    let title_audit = napi_report.audits.iter().find(|a| a.id == "document-title").unwrap();
    assert_eq!(title_audit.score, Some(1.0));
    assert_eq!(title_audit.score_display_mode, "binary");
    assert!(title_audit.weight >= 1);
    assert!(title_audit.help_url.is_some());
  }

  #[test]
  fn analyze_trace_validates_preset_and_parses_trace() {
    let err = analyze_trace("[]".into(), Some("tablet".into())).unwrap_err();
    assert_eq!(err.status, Status::InvalidArg);

    let report = analyze_trace("[]".into(), Some("desktop".into())).unwrap();
    assert!(report.is_object());
    assert_eq!(report["event_count"], 0);
  }
}
