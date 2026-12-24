//! Insights: the judgements drawn from the handler output.
//!
//! Each insight is a pure function over the parsed model, so it is
//! testable against a recorded trace without a browser anywhere near it.

pub mod cache;
pub mod character_set;
pub mod cls_culprits;
pub mod document_latency;
pub mod dom_size;
pub mod duplicated_javascript;
pub mod font_display;
pub mod forced_reflow;
pub mod image_delivery;
pub mod inp_breakdown;
pub mod lcp_breakdown;
pub mod lcp_discovery;
pub mod legacy_javascript;
pub mod modern_http;
pub mod network_dependency_tree;
pub mod polyfills;
pub mod render_blocking;
pub mod slow_css_selector;
pub mod third_parties;
pub mod unused_code;
pub mod viewport;

use std::borrow::Cow;
use std::fmt::Write as _;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
  Pass,
  /// Worth reporting but not a failure on its own.
  Informative,
  Fail,
}

/// One pass/fail condition inside an insight, mirroring `DevTools`'
/// `Checklist` so the rendered output reads the same.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Check {
  pub name: String,
  pub passed: bool,
  pub detail: String,
}

/// A specific offender an insight found, such as a render-blocking
/// stylesheet or a third-party origin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
  pub label: String,
  /// Milliseconds, bytes or count, depending on the insight.
  pub value: f64,
  pub unit: Cow<'static, str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub selector: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub wasted_bytes: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub wasted_ms: Option<f64>,
}

impl Item {
  /// Construct an item with its label, value, and unit.
  #[must_use]
  pub fn new(label: impl Into<String>, value: f64, unit: &'static str) -> Self {
    Self {
      label: label.into(),
      value,
      unit: Cow::Borrowed(unit),
      url: None,
      selector: None,
      wasted_bytes: None,
      wasted_ms: None,
    }
  }

  /// Attach the resource URL responsible for this item.
  #[must_use]
  pub fn with_url(mut self, url: impl Into<String>) -> Self {
    self.url = Some(url.into());
    self
  }

  /// Attach the CSS selector responsible for this item.
  #[must_use]
  pub fn with_selector(mut self, selector: impl Into<String>) -> Self {
    self.selector = Some(selector.into());
    self
  }

  /// Attach estimated wasted transfer bytes for this item.
  #[must_use]
  pub fn with_wasted_bytes(mut self, bytes: f64) -> Self {
    self.wasted_bytes = Some(bytes);
    self
  }

  /// Attach estimated wasted time in milliseconds for this item.
  #[must_use]
  pub fn with_wasted_ms(mut self, ms: f64) -> Self {
    self.wasted_ms = Some(ms);
    self
  }
}

/// Record what each paint would gain if the named requests transferred
/// that many fewer bytes.
///
/// `metricSavingsForWastedBytes` in devtools-frontend, which four
/// insights share. Nothing is recorded when the page had no paint to
/// simulate: upstream leaves `metricSavings` off the model entirely
/// rather than reporting a zero it did not compute.
pub(crate) fn push_byte_savings(
  metrics: &mut Vec<(String, f64)>,
  lantern: Option<&crate::lantern::Context>,
  wasted_by_url: &FxHashMap<&str, f64>,
) {
  let Some(context) = lantern else { return };
  let savings = context.savings_from_wasted_bytes(wasted_by_url);
  metrics.push(("estimatedSavingsFcpMs".into(), savings.fcp_ms));
  metrics.push(("estimatedSavingsLcpMs".into(), savings.lcp_ms));
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Insight {
  pub key: String,
  pub title: String,
  pub description: String,
  pub severity: Severity,
  pub checks: Vec<Check>,
  /// Named scalars the insight computed, for machine consumers.
  pub metrics: Vec<(String, f64)>,
  pub items: Vec<Item>,
}

impl Insight {
  /// Render this insight as crisp Markdown for CLI and MCP output.
  #[must_use]
  pub fn to_markdown(&self, max_items: Option<usize>) -> String {
    let mut out = String::new();
    let badge = match self.severity {
      Severity::Pass => "PASS",
      Severity::Informative => "INFO",
      Severity::Fail => "FAIL",
    };
    let _ = writeln!(out, "### [{badge}] {} (`{}`)", self.title, self.key);
    if !self.description.is_empty() {
      let _ = writeln!(out, "{}", self.description);
    }

    for check in &self.checks {
      let mark = if check.passed { "x" } else { " " };
      let _ = writeln!(out, "- [{mark}] {}", check.detail);
    }

    if !self.metrics.is_empty() {
      let formatted: Vec<String> = self
        .metrics
        .iter()
        .map(|(k, v)| format!("{k}={}", format_metric_value(k, *v)))
        .collect();
      let _ = writeln!(out, "- Metrics: {}", formatted.join(", "));
    }

    if !self.items.is_empty() {
      let limit = max_items.unwrap_or(self.items.len());
      for item in self.items.iter().take(limit) {
        let mut line = format!("- {}: {}", item.label, format_item_value(item.value, &item.unit));
        if let Some(ms) = item.wasted_ms
          && item.unit != "ms"
        {
          let _ = write!(line, " ({ms:.0} ms)");
        }
        let _ = writeln!(out, "{line}");
      }
      if self.items.len() > limit {
        let remaining = self.items.len() - limit;
        let _ = writeln!(out, "- ... and {remaining} more");
      }
    }

    out
  }
}

fn format_metric_value(key: &str, value: f64) -> String {
  if key.ends_with("Bytes") {
    format_bytes(value)
  } else if key.ends_with("Ms") {
    format!("{value:.1} ms")
  } else if (value - value.round()).abs() < 1e-6 {
    format!("{value:.0}")
  } else {
    format!("{value:.4}")
  }
}

fn format_item_value(value: f64, unit: &str) -> String {
  match unit {
    "bytes" => format_bytes(value),
    "ms" => format!("{value:.1} ms"),
    "shift score" => format!("{value:.4} {unit}"),
    _ if (value - value.round()).abs() < 1e-6 => format!("{value:.0} {unit}"),
    _ => format!("{value:.2} {unit}"),
  }
}

pub(crate) fn format_bytes(bytes: f64) -> String {
  if bytes >= 1024.0 * 1024.0 {
    format!("{:.2} MB", bytes / (1024.0 * 1024.0))
  } else if bytes >= 1024.0 {
    format!("{:.1} KB", bytes / 1024.0)
  } else {
    format!("{bytes:.0} B")
  }
}
