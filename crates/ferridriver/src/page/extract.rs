//! Structured page extraction (`page.extract_structured`) for schema-driven
//! agents and automated pipelines.
//!
//! Extracts JSON-LD (`<script type="application/ld+json">`), `OpenGraph`
//! metadata, standard `<meta>` tags, HTML tables, and optional clean
//! Markdown + ARIA accessibility summaries in a single ergonomic call.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::{FerriError, Result};
use crate::options::{AriaSnapshotMode, AriaSnapshotOptions, EvaluateOptions};
use crate::snapshot::SnapshotOptions;

use super::Page;

/// Default maximum characters retained in `markdown` and `aria_summary`.
pub const DEFAULT_MAX_TEXT_CHARS: usize = 32_768;
/// Default maximum number of HTML tables extracted per page.
pub const DEFAULT_MAX_TABLES: usize = 25;
/// Default maximum number of data rows extracted per HTML table.
pub const DEFAULT_MAX_TABLE_ROWS: usize = 200;

/// Timeout for scoped element extraction (milliseconds).
const SCOPED_EXTRACT_TIMEOUT_MS: u64 = 5_000;

/// DOM-to-Markdown walker applied to a single matched element when `selector`
/// is supplied to [`Page::extract_structured`].
const SCOPED_MARKDOWN_JS: &str = r"function(el) {
  const clone = el.cloneNode(true);
  clone.querySelectorAll('script,style,noscript,svg,iframe').forEach(n => n.remove());
  function walk(node) {
    if (node.nodeType === 3) return (node.textContent || '').replace(/\s+/g, ' ');
    if (node.nodeType !== 1) return '';
    const tag = node.tagName.toLowerCase();
    const children = [...node.childNodes].map(walk).join('');
    if (/^h[1-6]$/.test(tag)) return '\n' + '#'.repeat(parseInt(tag[1], 10)) + ' ' + children.trim() + '\n';
    if (tag === 'p' || tag === 'div') return '\n' + children.trim() + '\n';
    if (tag === 'br') return '\n';
    if (tag === 'li') return '- ' + children.trim() + '\n';
    if (tag === 'a') return '[' + children.trim() + '](' + (node.getAttribute('href') || '') + ')';
    if (tag === 'strong' || tag === 'b') return '**' + children.trim() + '**';
    if (tag === 'em' || tag === 'i') return '*' + children.trim() + '*';
    if (tag === 'code') return '`' + children.trim() + '`';
    if (tag === 'pre') return '\n```\n' + children.trim() + '\n```\n';
    if (tag === 'img') return '![' + (node.getAttribute('alt') || '') + '](' + (node.getAttribute('src') || '') + ')';
    return children;
  }
  return walk(clone).replace(/\n{3,}/g, '\n\n').trim();
}";

/// Options controlling [`Page::extract_structured`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExtractStructuredOptions {
  /// Optional CSS selector to scope table, markdown, and ARIA extraction
  /// (e.g. `"main"`, `"article"`, `"#pricing"`).
  pub selector: Option<String>,
  /// Include `<script type="application/ld+json">` blocks (default `true`).
  pub include_json_ld: Option<bool>,
  /// Include `<meta>` and `OpenGraph` (`og:*`) metadata (default `true`).
  pub include_meta: Option<bool>,
  /// Include extracted HTML `<table>` structures (default `true`).
  pub include_tables: Option<bool>,
  /// Include clean Markdown body extraction (default `true`).
  pub include_markdown: Option<bool>,
  /// Include compact ARIA accessibility summary (default `true`).
  pub include_aria: Option<bool>,
  /// Maximum character count for `markdown` and `aria_summary`
  /// (default [`DEFAULT_MAX_TEXT_CHARS`]).
  pub max_text_chars: Option<usize>,
  /// Maximum number of HTML tables to extract (default [`DEFAULT_MAX_TABLES`]).
  pub max_tables: Option<usize>,
  /// Maximum number of rows per extracted table (default [`DEFAULT_MAX_TABLE_ROWS`]).
  pub max_table_rows: Option<usize>,
}

/// One extracted HTML `<table>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedTable {
  /// Optional `<caption>` text.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub caption: Option<String>,
  /// Column headers extracted from `<thead>` or a leading header row.
  #[serde(default)]
  pub headers: Vec<String>,
  /// Body rows as vectors of normalized cell text.
  #[serde(default)]
  pub rows: Vec<Vec<String>>,
  /// `true` when additional rows were omitted due to `max_table_rows`.
  #[serde(default)]
  pub truncated: bool,
}

/// Structured page representation returned by [`Page::extract_structured`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StructuredExtraction {
  /// Current page URL.
  pub url: String,
  /// Document `<title>`.
  pub title: String,
  /// Optional `<link rel="canonical" href="...">` URL.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub canonical_url: Option<String>,
  /// Optional `<html lang="...">` language tag.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub lang: Option<String>,
  /// Parsed `<script type="application/ld+json">` objects (top-level arrays
  /// are flattened into individual JSON values).
  #[serde(default)]
  pub json_ld: Vec<serde_json::Value>,
  /// `OpenGraph` metadata (`og:*` properties).
  #[serde(default)]
  pub open_graph: BTreeMap<String, String>,
  /// Standard `<meta name="...">` metadata (description, author, twitter:*, …).
  #[serde(default)]
  pub meta: BTreeMap<String, String>,
  /// Extracted HTML tables.
  #[serde(default)]
  pub tables: Vec<ExtractedTable>,
  /// Clean Markdown summary of the page content.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub markdown: Option<String>,
  /// Compact ARIA accessibility snapshot summary.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub aria_summary: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawDomExtraction {
  selector_not_found: bool,
  title: String,
  canonical_url: Option<String>,
  lang: Option<String>,
  json_ld_raw: Vec<String>,
  open_graph: BTreeMap<String, String>,
  meta: BTreeMap<String, String>,
  tables: Vec<ExtractedTable>,
}

fn build_dom_extract_js(
  selector: Option<&str>,
  include_json_ld: bool,
  include_meta: bool,
  include_tables: bool,
  max_tables: usize,
  max_table_rows: usize,
) -> String {
  let selector_json = selector.map_or_else(
    || "null".to_owned(),
    |sel| serde_json::to_string(sel).unwrap_or_else(|_| "null".to_owned()),
  );
  format!(
    r#"(() => {{
  const SELECTOR = {selector_json};
  const INCLUDE_JSON_LD = {include_json_ld};
  const INCLUDE_META = {include_meta};
  const INCLUDE_TABLES = {include_tables};
  const MAX_TABLES = {max_tables};
  const MAX_ROWS = {max_table_rows};
  const norm = (s) => (s || '').replace(/\s+/g, ' ').trim();

  let root = document;
  if (SELECTOR !== null) {{
    root = document.querySelector(SELECTOR);
    if (!root) {{
      return JSON.stringify({{ selectorNotFound: true }});
    }}
  }}

  const title = norm(document.title || '');
  const canonicalEl = document.querySelector('link[rel="canonical"]');
  const canonicalUrl = canonicalEl ? (canonicalEl.getAttribute('href') || '').trim() || null : null;
  const langRaw = (document.documentElement && document.documentElement.getAttribute('lang')) || '';
  const lang = langRaw.trim() || null;

  const jsonLdRaw = [];
  if (INCLUDE_JSON_LD) {{
    let scripts = Array.from(root.querySelectorAll('script[type="application/ld+json"]'));
    if (scripts.length === 0 && root !== document) {{
      scripts = Array.from(document.querySelectorAll('script[type="application/ld+json"]'));
    }}
    for (const script of scripts) {{
      const text = (script.textContent || '').trim();
      if (text) jsonLdRaw.push(text);
    }}
  }}

  const openGraph = {{}};
  const meta = {{}};
  if (INCLUDE_META) {{
    for (const el of document.querySelectorAll('meta[content]')) {{
      const content = (el.getAttribute('content') || '').trim();
      if (!content) continue;
      const prop = (el.getAttribute('property') || '').trim();
      const name = (el.getAttribute('name') || '').trim();
      if (prop && prop.toLowerCase().startsWith('og:')) {{
        if (!(prop in openGraph)) openGraph[prop] = content;
      }} else if (name && name.toLowerCase().startsWith('og:')) {{
        if (!(name in openGraph)) openGraph[name] = content;
      }} else if (name) {{
        if (!(name in meta)) meta[name] = content;
      }} else if (prop) {{
        if (!(prop in meta)) meta[prop] = content;
      }}
    }}
  }}

  const tables = [];
  if (INCLUDE_TABLES) {{
    const tableEls = [];
    if (root !== document && root.tagName && root.tagName.toLowerCase() === 'table') {{
      tableEls.push(root);
    }}
    for (const t of root.querySelectorAll('table')) {{
      tableEls.push(t);
    }}
    for (const table of tableEls) {{
      if (tables.length >= MAX_TABLES) break;
      const captionEl = table.querySelector(':scope > caption');
      const caption = captionEl ? norm(captionEl.textContent) || null : null;
      const allRows = Array.from(table.querySelectorAll('tr'));
      if (allRows.length === 0) continue;

      let headers = [];
      let bodyRows = [];
      const theadRows = Array.from(table.querySelectorAll(':scope > thead > tr'));
      if (theadRows.length > 0) {{
        const headerRow = theadRows[theadRows.length - 1];
        headers = Array.from(headerRow.querySelectorAll('th,td')).map(c => norm(c.innerText || c.textContent));
        bodyRows = allRows.filter(r => !theadRows.includes(r));
      }} else {{
        const firstCells = Array.from(allRows[0].querySelectorAll(':scope > th'));
        if (firstCells.length > 0 && allRows[0].querySelectorAll(':scope > td').length === 0) {{
          headers = firstCells.map(c => norm(c.innerText || c.textContent));
          bodyRows = allRows.slice(1);
        }} else {{
          bodyRows = allRows;
        }}
      }}

      const truncated = bodyRows.length > MAX_ROWS;
      const rows = bodyRows.slice(0, MAX_ROWS).map(r =>
        Array.from(r.querySelectorAll(':scope > th, :scope > td')).map(c => norm(c.innerText || c.textContent))
      ).filter(r => r.some(cell => cell.length > 0));

      if (headers.length > 0 || rows.length > 0) {{
        tables.push({{ caption, headers, rows, truncated }});
      }}
    }}
  }}

  return JSON.stringify({{ selectorNotFound: false, title, canonicalUrl, lang, jsonLdRaw, openGraph, meta, tables }});
}})()"#
  )
}

/// Parse the raw JSON string produced by the DOM extraction snippet into a
/// [`StructuredExtraction`] (pure helper for unit testing and reuse).
#[cfg(test)]
pub(crate) fn parse_structured_dom_payload(
  url: String,
  raw_json: &str,
  markdown: Option<String>,
  aria_summary: Option<String>,
  max_text_chars: usize,
) -> StructuredExtraction {
  let parsed: RawDomExtraction = serde_json::from_str(raw_json).unwrap_or_default();
  parse_raw_dom_extraction(url, parsed, markdown, aria_summary, max_text_chars)
}

fn parse_raw_dom_extraction(
  url: String,
  parsed: RawDomExtraction,
  markdown: Option<String>,
  aria_summary: Option<String>,
  max_text_chars: usize,
) -> StructuredExtraction {
  let mut json_ld = Vec::new();
  for block in parsed.json_ld_raw {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&block) {
      match val {
        serde_json::Value::Array(items) => json_ld.extend(items),
        other => json_ld.push(other),
      }
    }
  }
  StructuredExtraction {
    url,
    title: parsed.title,
    canonical_url: parsed.canonical_url,
    lang: parsed.lang,
    json_ld,
    open_graph: parsed.open_graph,
    meta: parsed.meta,
    tables: parsed.tables,
    markdown: markdown.map(|m| truncate_chars(m, max_text_chars)),
    aria_summary: aria_summary.map(|a| truncate_chars(a, max_text_chars)),
  }
}

/// Truncate `text` to at most `max_chars` Unicode scalar values without
/// splitting a multi-byte UTF-8 character.
#[must_use]
pub(crate) fn truncate_chars(text: String, max_chars: usize) -> String {
  if max_chars == 0 {
    return String::new();
  }
  if text.chars().nth(max_chars).is_some() {
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n...[truncated]");
    out
  } else {
    text
  }
}

impl Page {
  /// Extract structured page data (JSON-LD, `OpenGraph`, `<meta>` tags, HTML
  /// tables, and optional clean Markdown + ARIA accessibility summary) for
  /// schema-driven agent workflows.
  ///
  /// # Errors
  ///
  /// Returns an error if `options.selector` matches no element or the core DOM
  /// metadata extraction fails.
  pub async fn extract_structured(self: &Arc<Self>, options: ExtractStructuredOptions) -> Result<StructuredExtraction> {
    let selector = options.selector.as_deref().map(str::trim).filter(|sel| !sel.is_empty());
    let include_json_ld = options.include_json_ld.unwrap_or(true);
    let include_meta = options.include_meta.unwrap_or(true);
    let include_tables = options.include_tables.unwrap_or(true);
    let include_markdown = options.include_markdown.unwrap_or(true);
    let include_aria = options.include_aria.unwrap_or(true);
    let max_text_chars = options.max_text_chars.unwrap_or(DEFAULT_MAX_TEXT_CHARS);
    let max_tables = options.max_tables.unwrap_or(DEFAULT_MAX_TABLES);
    let max_table_rows = options.max_table_rows.unwrap_or(DEFAULT_MAX_TABLE_ROWS);

    let dom_js = build_dom_extract_js(
      selector,
      include_json_ld,
      include_meta,
      include_tables,
      max_tables,
      max_table_rows,
    );
    let dom_fut = self.inner.evaluate(&dom_js);
    let md_fut = async {
      if !include_markdown {
        return None;
      }
      if let Some(sel) = selector {
        self
          .locator(sel)
          .evaluate(
            SCOPED_MARKDOWN_JS,
            crate::protocol::SerializedArgument::default(),
            Some(true),
          )
          .options(EvaluateOptions {
            timeout: Some(SCOPED_EXTRACT_TIMEOUT_MS),
          })
          .await
          .ok()
          .map(|v| v.as_string_lossy())
      } else {
        self.markdown().await.ok()
      }
    };
    let aria_fut = async {
      if !include_aria {
        return None;
      }
      if let Some(sel) = selector {
        self
          .locator(sel)
          .aria_snapshot()
          .options(AriaSnapshotOptions {
            mode: Some(AriaSnapshotMode::Ai),
            depth: None,
            boxes: None,
            timeout: Some(SCOPED_EXTRACT_TIMEOUT_MS),
          })
          .await
          .ok()
      } else {
        self
          .snapshot_for_ai_impl(SnapshotOptions::default())
          .await
          .ok()
          .map(|s| s.full)
      }
    };

    let (dom_res, markdown, aria_summary) = tokio::join!(dom_fut, md_fut, aria_fut);
    let dom_val = dom_res?;
    let raw_json = match dom_val {
      Some(serde_json::Value::String(s)) => s,
      Some(other) => other.to_string(),
      None => "{}".to_owned(),
    };
    let parsed: RawDomExtraction = serde_json::from_str(&raw_json).unwrap_or_default();
    if parsed.selector_not_found
      && let Some(sel) = selector
    {
      return Err(FerriError::invalid_argument(
        "extract_structured",
        format!("selector '{sel}' did not match any element"),
      ));
    }

    Ok(parse_raw_dom_extraction(
      self.url(),
      parsed,
      markdown,
      aria_summary,
      max_text_chars,
    ))
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn parse_structured_dom_payload_extracts_json_ld_og_meta_tables_and_truncates() {
    let raw = json!({
      "title": "Acme Pro Widget",
      "canonicalUrl": "https://shop.example.com/widgets/pro",
      "lang": "en",
      "jsonLdRaw": [
        r#"{"@context":"https://schema.org","@type":"Product","name":"Acme Pro Widget"}"#,
        r#"[{"@type":"BreadcrumbList","itemListElement":[]}]"#,
        "not-valid-json{{"
      ],
      "openGraph": {
        "og:title": "Acme Pro Widget",
        "og:type": "product"
      },
      "meta": {
        "description": "High-speed widget",
        "twitter:card": "summary_large_image"
      },
      "tables": [
        {
          "caption": "Specs",
          "headers": ["Spec", "Value"],
          "rows": [["Weight", "120g"], ["Rating", "5/5"]],
          "truncated": false
        }
      ]
    })
    .to_string();

    let extracted = parse_structured_dom_payload(
      "https://shop.example.com/widgets/pro".to_owned(),
      &raw,
      Some("# Acme Pro Widget\nGreat product — café".to_owned()),
      Some("- heading \"Acme Pro Widget\"".to_owned()),
      16,
    );

    assert_eq!(extracted.url, "https://shop.example.com/widgets/pro");
    assert_eq!(extracted.title, "Acme Pro Widget");
    assert_eq!(
      extracted.canonical_url.as_deref(),
      Some("https://shop.example.com/widgets/pro")
    );
    assert_eq!(extracted.lang.as_deref(), Some("en"));
    // Invalid JSON-LD block skipped; array block flattened.
    assert_eq!(extracted.json_ld.len(), 2);
    assert_eq!(extracted.json_ld[0]["@type"], "Product");
    assert_eq!(extracted.json_ld[1]["@type"], "BreadcrumbList");
    assert_eq!(
      extracted.open_graph.get("og:title").map(String::as_str),
      Some("Acme Pro Widget")
    );
    assert_eq!(
      extracted.meta.get("description").map(String::as_str),
      Some("High-speed widget")
    );
    assert_eq!(extracted.tables.len(), 1);
    assert_eq!(extracted.tables[0].caption.as_deref(), Some("Specs"));
    assert_eq!(extracted.tables[0].headers, vec!["Spec", "Value"]);
    assert_eq!(extracted.tables[0].rows.len(), 2);

    let md = extracted.markdown.expect("markdown present");
    assert!(md.ends_with("\n...[truncated]"), "{md}");
    assert!(md.starts_with("# Acme Pro Widge"), "{md}");
  }

  #[test]
  fn truncate_chars_handles_multibyte_utf8_cleanly() {
    let text = "hello 🌍 world".to_owned();
    let truncated = truncate_chars(text, 7);
    assert_eq!(truncated, "hello 🌍\n...[truncated]");
  }

  #[test]
  fn build_dom_extract_js_embeds_selector_and_include_flags() {
    let js = build_dom_extract_js(Some("main#pricing"), false, true, false, 10, 50);
    assert!(js.contains(r#"const SELECTOR = "main#pricing";"#), "{js}");
    assert!(js.contains("const INCLUDE_JSON_LD = false;"), "{js}");
    assert!(js.contains("const INCLUDE_META = true;"), "{js}");
    assert!(js.contains("const INCLUDE_TABLES = false;"), "{js}");
    assert!(js.contains("const MAX_TABLES = 10;"), "{js}");
    assert!(js.contains("const MAX_ROWS = 50;"), "{js}");
  }
}
