use std::collections::BTreeMap;
use std::fmt::Write as _;

use ferridriver::coverage::{CssCoverageEntry, JsCoverageEntry};
use ferridriver::options::LoadState;
use rmcp::{ErrorData, model::CallToolResult};
use serde::Serialize;

use super::{OutputFormat, format_bytes_u64, json_pretty, sanitize_cell, usize_to_f64};
use crate::params::DiagnosticsParams;
use crate::server::McpServer;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AssetCoverage {
  kind: &'static str,
  url: String,
  total_bytes: usize,
  used_bytes: usize,
  unused_bytes: usize,
  unused_pct: f64,
}

#[derive(Debug, Default)]
struct CoverageTotals {
  js_total: usize,
  js_unused: usize,
  css_total: usize,
  css_unused: usize,
}

fn summarize_coverage(
  js_entries: &[JsCoverageEntry],
  css_entries: &[CssCoverageEntry],
) -> (CoverageTotals, Vec<AssetCoverage>) {
  let mut totals = CoverageTotals::default();
  let mut by_key: BTreeMap<(&'static str, String), (usize, usize)> = BTreeMap::new();

  for entry in js_entries {
    let total = entry.total_bytes();
    let unused = entry.unused_bytes();
    if total == 0 {
      continue;
    }
    totals.js_total = totals.js_total.saturating_add(total);
    totals.js_unused = totals.js_unused.saturating_add(unused);
    let url = if entry.url.is_empty() {
      "(inline)".to_string()
    } else {
      entry.url.clone()
    };
    let slot = by_key.entry(("js", url)).or_insert((0, 0));
    slot.0 = slot.0.saturating_add(total);
    slot.1 = slot.1.saturating_add(unused);
  }

  for entry in css_entries {
    let total = entry.total_bytes();
    let unused = entry.unused_bytes();
    if total == 0 {
      continue;
    }
    totals.css_total = totals.css_total.saturating_add(total);
    totals.css_unused = totals.css_unused.saturating_add(unused);
    let url = if entry.url.is_empty() {
      "(inline)".to_string()
    } else {
      entry.url.clone()
    };
    let slot = by_key.entry(("css", url)).or_insert((0, 0));
    slot.0 = slot.0.saturating_add(total);
    slot.1 = slot.1.saturating_add(unused);
  }

  let mut assets: Vec<AssetCoverage> = by_key
    .into_iter()
    .map(|((kind, url), (total_bytes, unused_bytes))| {
      let used_bytes = total_bytes.saturating_sub(unused_bytes);
      let unused_pct = if total_bytes == 0 {
        0.0
      } else {
        (usize_to_f64(unused_bytes) / usize_to_f64(total_bytes)) * 100.0
      };
      AssetCoverage {
        kind,
        url,
        total_bytes,
        used_bytes,
        unused_bytes,
        unused_pct,
      }
    })
    .collect();

  assets.sort_by(|a, b| {
    b.unused_bytes
      .cmp(&a.unused_bytes)
      .then_with(|| b.total_bytes.cmp(&a.total_bytes))
      .then_with(|| a.url.cmp(&b.url))
  });

  (totals, assets)
}

fn pct(part: usize, total: usize) -> f64 {
  if total == 0 {
    0.0
  } else {
    (usize_to_f64(part) / usize_to_f64(total)) * 100.0
  }
}

fn render_coverage_markdown(totals: &CoverageTotals, assets: &[AssetCoverage], total_assets: usize) -> String {
  let mut out = String::from("# JS & CSS Coverage Report\n\n");
  let _ = writeln!(
    out,
    "- **JavaScript:** {} unused of {} ({:.1}% unused)",
    format_bytes_u64(u64::try_from(totals.js_unused).unwrap_or(u64::MAX)),
    format_bytes_u64(u64::try_from(totals.js_total).unwrap_or(u64::MAX)),
    pct(totals.js_unused, totals.js_total)
  );
  let _ = writeln!(
    out,
    "- **CSS:** {} unused of {} ({:.1}% unused)",
    format_bytes_u64(u64::try_from(totals.css_unused).unwrap_or(u64::MAX)),
    format_bytes_u64(u64::try_from(totals.css_total).unwrap_or(u64::MAX)),
    pct(totals.css_unused, totals.css_total)
  );
  let _ = writeln!(out, "- **Assets shown:** {} of {total_assets}\n", assets.len());

  if assets.is_empty() {
    out.push_str(
      "_No coverage entries captured. Call `diagnostics(type=\"coverage_start\")` before navigating or interacting._\n",
    );
    return out;
  }

  out.push_str("| Type | Unused | Total | Unused % | URL |\n");
  out.push_str("| --- | ---: | ---: | ---: | --- |\n");
  for asset in assets {
    let _ = writeln!(
      out,
      "| {} | {} | {} | {:.1}% | `{}` |",
      asset.kind,
      format_bytes_u64(u64::try_from(asset.unused_bytes).unwrap_or(u64::MAX)),
      format_bytes_u64(u64::try_from(asset.total_bytes).unwrap_or(u64::MAX)),
      asset.unused_pct,
      sanitize_cell(&asset.url, 96)
    );
  }
  out
}

impl McpServer {
  /// `diagnostics(type: "coverage_start")`: start JS + CSS coverage tracking.
  pub(crate) async fn diag_coverage_start(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let should_reload = p.reload.unwrap_or(false);

    self
      .on_page(p.session.as_opt(), async |page, _s| {
        let coverage = page.coverage();
        coverage
          .start_js_coverage()
          .reset_on_navigation(true)
          .await
          .map_err(Self::err)?;
        if let Err(err) = coverage.start_css_coverage().reset_on_navigation(true).await {
          let _ = coverage.stop_js_coverage().await;
          return Err(Self::err(err));
        }

        if should_reload {
          page.reload().wait_until(LoadState::Load).await.map_err(Self::err)?;
          Ok(self.ok_text(
            "JS and CSS coverage started and page reloaded. Interact if needed, then call diagnostics(type='coverage_stop').",
          ))
        } else {
          Ok(self.ok_text(
            "JS and CSS coverage started. Navigate or interact, then call diagnostics(type='coverage_stop').",
          ))
        }
      })
      .await
  }

  /// `diagnostics(type: "coverage_stop")`: stop JS + CSS coverage and return top unused assets.
  pub(crate) async fn diag_coverage_stop(&self, p: DiagnosticsParams) -> Result<CallToolResult, ErrorData> {
    let format = OutputFormat::parse(p.format.as_deref())?;
    let limit = p.limit.unwrap_or(20);

    self
      .on_page(p.session.as_opt(), async |page, _s| {
        let coverage = page.coverage();
        let js_entries = coverage.stop_js_coverage().await.map_err(Self::err)?;
        let css_entries = coverage.stop_css_coverage().await.map_err(Self::err)?;
        let (totals, mut assets) = summarize_coverage(&js_entries, &css_entries);
        let total_assets = assets.len();
        assets.truncate(limit);

        let body = match format {
          OutputFormat::Json => json_pretty(&serde_json::json!({
            "totalJsBytes": totals.js_total,
            "unusedJsBytes": totals.js_unused,
            "totalCssBytes": totals.css_total,
            "unusedCssBytes": totals.css_unused,
            "totalAssets": total_assets,
            "items": assets,
          }))?,
          OutputFormat::Markdown => render_coverage_markdown(&totals, &assets, total_assets),
        };
        Ok(self.ok_text(body))
      })
      .await
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferridriver::coverage::CoverageRange;
  use serde_json::json;

  #[test]
  fn summarize_coverage_ranks_by_unused_bytes_and_renders_table() {
    let js = vec![JsCoverageEntry {
      url: "https://site.example/app.js".into(),
      script_id: "1".into(),
      source: Some("a".repeat(1000)),
      functions: vec![json!({
        "functionName": "",
        "ranges": [
          { "startOffset": 0, "endOffset": 1000, "count": 1 },
          { "startOffset": 200, "endOffset": 1000, "count": 0 }
        ]
      })],
    }];
    let css = vec![CssCoverageEntry {
      url: "https://site.example/site.css".into(),
      text: Some("b".repeat(500)),
      ranges: vec![CoverageRange { start: 0, end: 100 }],
    }];

    let (totals, assets) = summarize_coverage(&js, &css);
    assert_eq!(totals.js_total, 1000);
    assert_eq!(totals.js_unused, 800);
    assert_eq!(totals.css_total, 500);
    assert_eq!(totals.css_unused, 400);
    assert_eq!(assets.len(), 2);
    assert_eq!(assets[0].kind, "js");
    assert_eq!(assets[0].unused_bytes, 800);
    assert!((assets[0].unused_pct - 80.0).abs() < 0.01);

    let md = render_coverage_markdown(&totals, &assets, 2);
    assert!(md.contains("JS & CSS Coverage Report"));
    assert!(md.contains("https://site.example/app.js"));
    assert!(md.contains("80.0%"));
  }
}
