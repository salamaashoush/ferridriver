//! Unused JavaScript and CSS code coverage insights.
//!
//! Mirrors Lighthouse v12's `unused-javascript` and `unused-css-rules` audits.
//! Driven by optional CDP coverage data (`Profiler.takePreciseCoverage` /
//! `CSS.takeCoverageDelta`), feeding per-URL wasted transfer bytes into
//! Lantern for FCP/LCP savings estimation.

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::handlers::network::NetworkRequest;
use crate::insights::{Check, Insight, Item, Severity};
use crate::units::count_to_f64;

/// Lighthouse `unused-javascript` reporting threshold: 20 KiB.
const UNUSED_JS_THRESHOLD_BYTES: f64 = 20_480.0;

/// Lighthouse `unused-css-rules` reporting threshold: 2 KiB.
const UNUSED_CSS_THRESHOLD_BYTES: f64 = 2_048.0;

/// Per-URL code coverage summary from V8 / Blink coverage collection.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageEntrySummary {
  pub url: String,
  #[serde(default)]
  pub total_bytes: u64,
  #[serde(default)]
  pub used_bytes: u64,
  #[serde(default)]
  pub unused_bytes: u64,
}

impl CoverageEntrySummary {
  /// Construct a summary from total and used byte counts.
  #[must_use]
  pub fn new(url: impl Into<String>, total_bytes: u64, used_bytes: u64) -> Self {
    let clamped_used = used_bytes.min(total_bytes);
    Self {
      url: url.into(),
      total_bytes,
      used_bytes: clamped_used,
      unused_bytes: total_bytes - clamped_used,
    }
  }

  fn effective_unused(&self) -> u64 {
    if self.unused_bytes > 0 {
      self.unused_bytes
    } else {
      self.total_bytes.saturating_sub(self.used_bytes)
    }
  }
}

/// Optional JavaScript and CSS code coverage collected alongside a trace.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageData {
  #[serde(default)]
  pub js: Vec<CoverageEntrySummary>,
  #[serde(default)]
  pub css: Vec<CoverageEntrySummary>,
}

/// Evaluate unused JavaScript bytes and feed per-URL waste into Lantern.
#[must_use]
pub fn run_unused_js(
  entries: &[CoverageEntrySummary],
  requests: &[NetworkRequest],
  lantern: Option<&crate::lantern::Context>,
) -> Insight {
  run_kind(
    entries,
    requests,
    lantern,
    KindSpec {
      key: "UnusedJavaScript",
      title: "Reduce unused JavaScript",
      description: "Reduce unused JavaScript and defer loading scripts until they are required to decrease bytes \
                    consumed by network activity.",
      check_name: "noUnusedJavaScript",
      noun: "scripts",
      threshold_bytes: UNUSED_JS_THRESHOLD_BYTES,
    },
  )
}

/// Evaluate unused CSS bytes and feed per-URL waste into Lantern.
#[must_use]
pub fn run_unused_css(
  entries: &[CoverageEntrySummary],
  requests: &[NetworkRequest],
  lantern: Option<&crate::lantern::Context>,
) -> Insight {
  run_kind(
    entries,
    requests,
    lantern,
    KindSpec {
      key: "UnusedCSS",
      title: "Reduce unused CSS",
      description: "Reduce unused rules from stylesheets and defer CSS not used for above-the-fold content to \
                    decrease bytes consumed by network activity.",
      check_name: "noUnusedCSS",
      noun: "stylesheets",
      threshold_bytes: UNUSED_CSS_THRESHOLD_BYTES,
    },
  )
}

#[derive(Clone, Copy)]
struct KindSpec {
  key: &'static str,
  title: &'static str,
  description: &'static str,
  check_name: &'static str,
  noun: &'static str,
  threshold_bytes: f64,
}

fn run_kind(
  entries: &[CoverageEntrySummary],
  requests: &[NetworkRequest],
  lantern: Option<&crate::lantern::Context>,
  spec: KindSpec,
) -> Insight {
  // Aggregate by URL in case multiple ranges/entries reference the same file.
  let mut by_url: FxHashMap<&str, (u64, u64)> = FxHashMap::default();
  for entry in entries {
    if entry.url.is_empty() {
      continue;
    }
    let acc = by_url.entry(entry.url.as_str()).or_insert((0, 0));
    acc.0 = acc.0.saturating_add(entry.total_bytes);
    acc.1 = acc.1.saturating_add(entry.effective_unused());
  }

  let mut items: Vec<Item> = Vec::new();
  let mut wasted_by_url: FxHashMap<&str, f64> = FxHashMap::default();
  let mut total_wasted = 0.0;

  for (url, (total, unused)) in by_url {
    if unused == 0 {
      continue;
    }
    let unused_f = u64_to_f64(unused);
    let total_f = u64_to_f64(total);
    // Scale uncompressed coverage bytes by the wire compression ratio when
    // the matching network request is present, matching Lighthouse's
    // transfer-byte waste estimate.
    let compression_ratio = requests
      .iter()
      .find(|r| r.url == url && r.decoded_body_length > 0 && r.encoded_data_length > 0)
      .map_or(1.0, |r| {
        (count_to_f64(r.encoded_data_length) / count_to_f64(r.decoded_body_length)).clamp(0.05, 1.0)
      });
    let wasted = (unused_f * compression_ratio).round();
    if wasted < spec.threshold_bytes {
      continue;
    }

    let pct = if total_f > 0.0 {
      (unused_f / total_f * 100.0).clamp(0.0, 100.0)
    } else {
      0.0
    };
    total_wasted += wasted;
    wasted_by_url.insert(url, wasted);

    let mut item = Item::new(format!("{url} ({pct:.0}% unused)"), wasted, "bytes")
      .with_url(url)
      .with_wasted_bytes(wasted);
    if let Some(ctx) = lantern {
      let ms = crate::lantern::wasted_ms_from_bytes(wasted, ctx.network_analysis());
      if ms > 0.0 {
        item = item.with_wasted_ms(ms);
      }
    }
    items.push(item);
  }

  items.sort_by(|a, b| b.value.total_cmp(&a.value).then_with(|| a.label.cmp(&b.label)));
  let passed = items.is_empty();
  let mut metrics = vec![("wastedBytes".into(), total_wasted)];
  crate::insights::push_byte_savings(&mut metrics, lantern, &wasted_by_url);

  Insight {
    key: spec.key.into(),
    title: spec.title.into(),
    description: spec.description.into(),
    severity: if passed { Severity::Pass } else { Severity::Fail },
    checks: vec![Check {
      name: spec.check_name.into(),
      passed,
      detail: if passed {
        format!("No significant unused {} detected", spec.noun)
      } else {
        format!(
          "{} {} have unused code (~{:.0} KB could be saved)",
          items.len(),
          spec.noun,
          total_wasted / 1024.0
        )
      },
    }],
    metrics,
    items,
  }
}

fn u64_to_f64(n: u64) -> f64 {
  count_to_f64(i64::try_from(n).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn unused_js_and_css_apply_lighthouse_thresholds_and_compression_ratio() {
    let requests = vec![
      NetworkRequest {
        url: "https://site.example/bundle.js".into(),
        decoded_body_length: 200_000,
        encoded_data_length: 100_000, // 50% compressed
        ..Default::default()
      },
      NetworkRequest {
        url: "https://site.example/styles.css".into(),
        decoded_body_length: 50_000,
        encoded_data_length: 50_000,
        ..Default::default()
      },
    ];

    let js_entries = vec![
      // 120 KB unused uncompressed -> 60 KB wasted over the wire (> 20 KiB threshold)
      CoverageEntrySummary::new("https://site.example/bundle.js", 200_000, 80_000),
      // 5 KB unused -> below 20 KiB threshold
      CoverageEntrySummary::new("https://site.example/tiny.js", 10_000, 5_000),
    ];
    let js_insight = run_unused_js(&js_entries, &requests, None);
    assert_eq!(js_insight.key, "UnusedJavaScript");
    assert_eq!(js_insight.severity, Severity::Fail);
    assert_eq!(js_insight.items.len(), 1);
    assert_eq!(
      js_insight.items[0].url.as_deref(),
      Some("https://site.example/bundle.js")
    );
    assert!((js_insight.items[0].value - 60_000.0).abs() < 1.0);
    assert_eq!(js_insight.items[0].wasted_bytes, Some(60_000.0));

    let css_entries = vec![
      CoverageEntrySummary::new("https://site.example/styles.css", 50_000, 10_000),
      CoverageEntrySummary::new("https://site.example/tiny.css", 1_500, 500),
    ];
    let css_insight = run_unused_css(&css_entries, &requests, None);
    assert_eq!(css_insight.key, "UnusedCSS");
    assert_eq!(css_insight.severity, Severity::Fail);
    assert_eq!(css_insight.items.len(), 1);
    assert_eq!(
      css_insight.items[0].url.as_deref(),
      Some("https://site.example/styles.css")
    );
    assert!((css_insight.items[0].value - 40_000.0).abs() < 1.0);
  }
}
