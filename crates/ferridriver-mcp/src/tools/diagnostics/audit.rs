use std::fmt::Write as _;
use std::sync::Arc;

use ferridriver::accessibility::{AccessibilityImpact, AccessibilityOptions};
use ferridriver::audit::{AuditCategorySelection, AuditOptions};
use ferridriver::audits::{AuditCategory, PageQualityOptions};
use rmcp::{ErrorData, model::CallToolResult};

use super::{OutputFormat, artifact_rel_path, json_pretty, ok_with_artifact, parse_preset};
use crate::params::DiagnosticsParams;
use crate::server::McpServer;

fn parse_min_impact(raw: Option<&str>) -> Result<Option<AccessibilityImpact>, ErrorData> {
  let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
    return Ok(None);
  };
  AccessibilityImpact::from_str_lossy(s).map(Some).ok_or_else(|| {
    McpServer::err(format!(
      "Invalid min_impact '{s}'. Expected one of: minor, moderate, serious, critical."
    ))
  })
}

fn parse_audit_categories(raw: Option<&[String]>) -> Result<Vec<AuditCategorySelection>, ErrorData> {
  let Some(items) = raw else {
    return Ok(Vec::new());
  };
  let mut out = Vec::with_capacity(items.len());
  for item in items {
    let norm = item.trim().to_ascii_lowercase();
    let cat = match norm.as_str() {
      "performance" | "perf" => AuditCategorySelection::Performance,
      "accessibility" | "a11y" => AuditCategorySelection::Accessibility,
      "best-practices" | "best_practices" | "bestpractices" | "security" => AuditCategorySelection::BestPractices,
      "seo" => AuditCategorySelection::Seo,
      _ => {
        return Err(McpServer::err(format!(
          "Invalid audit category '{item}'. Expected: performance, accessibility, best-practices, seo."
        )));
      },
    };
    if !out.contains(&cat) {
      out.push(cat);
    }
  }
  Ok(out)
}

fn parse_quality_categories(raw: Option<&[String]>) -> Result<Vec<AuditCategory>, ErrorData> {
  let Some(items) = raw else {
    return Ok(Vec::new());
  };
  let mut out = Vec::with_capacity(items.len());
  for item in items {
    let norm = item.trim().to_ascii_lowercase();
    let cat = match norm.as_str() {
      "seo" => AuditCategory::Seo,
      "best-practices" | "best_practices" | "bestpractices" | "security" => AuditCategory::BestPractices,
      _ => {
        return Err(McpServer::err(format!(
          "Invalid page_quality category '{item}'. Expected: seo, best-practices."
        )));
      },
    };
    if !out.contains(&cat) {
      out.push(cat);
    }
  }
  Ok(out)
}

impl McpServer {
  /// `diagnostics(type: "audit")`: unified Lighthouse-style audit across
  /// Performance, Accessibility, Best Practices, SEO, and Security headers.
  pub(crate) async fn diag_audit(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;
    let preset = parse_preset(p.preset.as_deref())?;
    let categories = parse_audit_categories(p.categories.as_deref())?;
    let min_impact = parse_min_impact(p.min_impact.as_deref())?;
    let a11y_only = categories.len() == 1 && categories[0] == AuditCategorySelection::Accessibility;

    let opts = AuditOptions {
      url: None,
      reload: p.reload,
      preset,
      emulate_viewport: true,
      categories,
      include_coverage: p.include_coverage.unwrap_or(false),
      include_selector_stats: p.include_selector_stats.unwrap_or(false),
      save_trace_path: None,
      accessibility: AccessibilityOptions {
        include: p.include.unwrap_or_default(),
        exclude: if a11y_only {
          p.exclude.clone().unwrap_or_default()
        } else {
          Vec::new()
        },
        tags: p.tags.unwrap_or_default(),
        disable_rules: p.disable_rules.unwrap_or_default(),
        min_impact,
      },
      page_quality: PageQualityOptions {
        only: p.only.unwrap_or_default(),
        exclude: if a11y_only {
          Vec::new()
        } else {
          p.exclude.unwrap_or_default()
        },
        categories: Vec::new(),
        include_not_applicable: true,
      },
      budget: None,
    };

    self
      .on_page(p.session.as_opt(), async |page, s| {
        let report = page.audit().options(opts).await.map_err(Self::err)?;
        if let Some(perf) = report.performance.as_ref() {
          self.state.set_last_trace(&s, Arc::new(perf.clone()));
        }

        let json_payload = json_pretty(&report)?;
        let rel = artifact_rel_path("audits", &s, "json");
        let artifact = self
          .persist_artifact(&rel, json_payload.as_bytes(), "application/json")
          .await;

        match format {
          OutputFormat::Json => Ok(ok_with_artifact(self, json_payload, artifact)),
          OutputFormat::Markdown => {
            let mut body = report.to_markdown();
            if artifact.is_some() {
              let _ = writeln!(body, "\nFull audit JSON: `artifact://{rel}`");
            }
            if report.performance.is_some() {
              let _ = writeln!(
                body,
                "Tip: Call `diagnostics(type=\"trace_insight\", insight=\"<Key>\")` (or `insight=\"waterfall\"`) to inspect full performance items."
              );
            }
            Ok(ok_with_artifact(self, body, artifact))
          },
        }
      })
      .await
  }

  /// `diagnostics(type: "accessibility")`: axe-core audit with Lighthouse 0–100 score.
  pub(crate) async fn diag_accessibility(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;
    let min_impact = parse_min_impact(p.min_impact.as_deref())?;
    let max_nodes = p.limit.unwrap_or(5);
    let save = p.save.unwrap_or(false);

    let opts = AccessibilityOptions {
      include: p.include.unwrap_or_default(),
      exclude: p.exclude.unwrap_or_default(),
      tags: p.tags.unwrap_or_default(),
      disable_rules: p.disable_rules.unwrap_or_default(),
      min_impact,
    };

    self
      .on_page(p.session.as_opt(), async |page, s| {
        let report = page.check_accessibility().options(opts).await.map_err(Self::err)?;

        let artifact = if save {
          let json_str = json_pretty(&report)?;
          let rel = artifact_rel_path("audits", &s, "a11y.json");
          self
            .persist_artifact(&rel, json_str.as_bytes(), "application/json")
            .await
        } else {
          None
        };

        let body = match format {
          OutputFormat::Json => json_pretty(&report)?,
          OutputFormat::Markdown => report.to_markdown(max_nodes),
        };
        Ok(ok_with_artifact(self, body, artifact))
      })
      .await
  }

  /// `diagnostics(type: "page_quality")`: SEO, Best Practices, and Security header checks.
  pub(crate) async fn diag_page_quality(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;
    let categories = parse_quality_categories(p.categories.as_deref())?;
    let max_items = p.limit.unwrap_or(5);
    let save = p.save.unwrap_or(false);

    let opts = PageQualityOptions {
      only: p.only.unwrap_or_default(),
      exclude: p.exclude.unwrap_or_default(),
      categories,
      include_not_applicable: true,
    };

    self
      .on_page(p.session.as_opt(), async |page, s| {
        let report = page.check_page_quality().options(opts).await.map_err(Self::err)?;

        let artifact = if save {
          let json_str = json_pretty(&report)?;
          let rel = artifact_rel_path("audits", &s, "quality.json");
          self
            .persist_artifact(&rel, json_str.as_bytes(), "application/json")
            .await
        } else {
          None
        };

        let body = match format {
          OutputFormat::Json => json_pretty(&report)?,
          OutputFormat::Markdown => report.to_markdown(max_items),
        };
        Ok(ok_with_artifact(self, body, artifact))
      })
      .await
  }
}
