use ferridriver_audits::PageAudits as _;
use std::fmt::Write as _;
use std::sync::Arc;

use ferridriver::accessibility::AccessibilityOptions;
use ferridriver_audits::audit::{AuditCategorySelection, AuditOptions};
use ferridriver_audits::{AuditCategory, PageQualityOptions};
use rmcp::{ErrorData, model::CallToolResult};

use super::{artifact_rel_path, json_pretty, ok_with_artifact};
use crate::params::{AuditParams, DiagFormat};
use crate::server::McpServer;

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
  /// `audit(type: "audit")`: unified Lighthouse-style audit across
  /// Performance, Accessibility, Best Practices, SEO, and Security headers.
  pub(crate) async fn diag_audit(&self, p: AuditParams) -> Result<CallToolResult, ErrorData> {
    let format = p.format.unwrap_or_default();
    let preset = p.preset.unwrap_or_default().into();
    let categories = parse_audit_categories(p.categories.as_deref())?;
    let min_impact = p.min_impact.map(Into::into);
    let save = p.save.unwrap_or(false);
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

        // Only serialize pretty JSON when actually needed (`format == Json` or `save == true`),
        // and never serialize twice.
        let json_payload = if format == DiagFormat::Json || save {
          Some(json_pretty(&report)?)
        } else {
          None
        };
        let (save_rel, artifact) = if save {
          let rel = artifact_rel_path("audits", &s, "json");
          let bytes = json_payload.as_deref().unwrap_or("").as_bytes();
          let link = self.persist_artifact(&rel, bytes, "application/json").await;
          (Some(rel), link)
        } else {
          (None, None)
        };

        match format {
          DiagFormat::Json => {
            let body = json_payload.unwrap_or_default();
            Ok(ok_with_artifact(self, body, artifact))
          },
          DiagFormat::Markdown => {
            let mut body = report.to_markdown();
            if let Some(ref rel) = save_rel
              && artifact.is_some()
            {
              let _ = writeln!(body, "\nFull audit JSON: `artifact://{rel}`");
            }
            if report.performance.is_some() {
              let _ = writeln!(
                body,
                "Tip: Call `inspect(type=\"trace_insight\", insight=\"<Key>\")` (or `insight=\"waterfall\"`) to inspect full performance items."
              );
            }
            Ok(ok_with_artifact(self, body, artifact))
          },
        }
      })
      .await
  }

  /// `audit(type: "accessibility")`: axe-core audit with Lighthouse 0–100 score.
  pub(crate) async fn diag_accessibility(&self, p: AuditParams) -> Result<CallToolResult, ErrorData> {
    let format = p.format.unwrap_or_default();
    let min_impact = p.min_impact.map(Into::into);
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

        let json_payload = if format == DiagFormat::Json || save {
          Some(json_pretty(&report)?)
        } else {
          None
        };
        let artifact = if save {
          let rel = artifact_rel_path("audits", &s, "a11y.json");
          let bytes = json_payload.as_deref().unwrap_or("").as_bytes();
          self.persist_artifact(&rel, bytes, "application/json").await
        } else {
          None
        };

        let body = match format {
          DiagFormat::Json => json_payload.unwrap_or_default(),
          DiagFormat::Markdown => report.to_markdown(max_nodes),
        };
        Ok(ok_with_artifact(self, body, artifact))
      })
      .await
  }

  /// `audit(type: "page_quality")`: SEO, Best Practices, and Security header checks.
  pub(crate) async fn diag_page_quality(&self, p: AuditParams) -> Result<CallToolResult, ErrorData> {
    let format = p.format.unwrap_or_default();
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

        let json_payload = if format == DiagFormat::Json || save {
          Some(json_pretty(&report)?)
        } else {
          None
        };
        let artifact = if save {
          let rel = artifact_rel_path("audits", &s, "quality.json");
          let bytes = json_payload.as_deref().unwrap_or("").as_bytes();
          self.persist_artifact(&rel, bytes, "application/json").await
        } else {
          None
        };

        let body = match format {
          DiagFormat::Json => json_payload.unwrap_or_default(),
          DiagFormat::Markdown => report.to_markdown(max_items),
        };
        Ok(ok_with_artifact(self, body, artifact))
      })
      .await
  }
}
