use crate::params::{
  EvaluateParams, ExtractStructuredParams, ScreenshotParams_, SearchPageParams, SnapshotFormat, SnapshotParams,
};
use crate::server::McpServer;
use base64::Engine;
use ferridriver::options::{AriaSnapshotMode, AriaSnapshotOptions, EvaluateOptions, ScreenshotOptions};
use ferridriver::page::ExtractStructuredOptions;
use rmcp::{
  ErrorData,
  handler::server::wrapper::Parameters,
  model::{CallToolResult, ContentBlock},
  tool, tool_router,
};

/// Timeout for scoped element snapshots (seconds -> ms).
const SCOPED_SNAPSHOT_TIMEOUT_MS: u64 = 5_000;

/// DOM-to-Markdown walker applied to a single matched element when `snapshot`
/// is called with `format: "markdown"` and `selector`.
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

#[tool_router(router = content_router, vis = "pub")]
impl McpServer {
  #[tool(
    name = "snapshot",
    title = "Accessibility Snapshot",
    description = "PRIMARY grounding tool — call this FIRST before deciding on any selectors or actions. \
    Returns the page as an accessibility tree (`format: 'aria'`, default) with every interactable \
    role/name, visible text, and [ref=eN] handles, or readable Markdown (`format: 'markdown'`). \
    Supports `selector` to scope to a landmark/element, `interactive_only: true` to keep only \
    interactive controls and their containing headings/landmarks, `depth` limiting, `max_chars` \
    token-budget truncation, and `track` for incremental diffs. Re-snapshot after any \
    navigate/click/fill/run_script; refs are invalidated by DOM mutations.",
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn snapshot(&self, Parameters(p): Parameters<SnapshotParams>) -> Result<CallToolResult, ErrorData> {
    self
      .on_page(p.session.as_opt(), async |page, s| {
        let format = p.format.unwrap_or_default();
        let selector = p.selector.as_deref().map(str::trim).filter(|sel| !sel.is_empty());
        let url = page.url();

        let (tabs, mut body) = match format {
          SnapshotFormat::Markdown => {
            let (tabs, title, md_res) = tokio::join!(self.tabs_section(&s), page.title(), async {
              if let Some(sel) = selector {
                page
                  .locator(sel)
                  .evaluate(
                    SCOPED_MARKDOWN_JS,
                    ferridriver::protocol::SerializedArgument::default(),
                    Some(true),
                  )
                  .options(EvaluateOptions {
                    timeout: Some(SCOPED_SNAPSHOT_TIMEOUT_MS),
                  })
                  .await
                  .map(|val| val.as_string_lossy())
                  .map_err(|e| Self::err(format!("snapshot selector '{sel}' did not match an element: {e}")))
              } else {
                page.markdown().await.map_err(Self::err)
              }
            });
            let md = md_res?;
            let title = title.unwrap_or_default();
            let heading = match selector {
              Some(sel) => format!("### Markdown (selector: {sel})"),
              None => "### Markdown".to_string(),
            };
            let rendered = format!("### Page\n- URL: {url}\n- Title: {title}\n\n{heading}\n{md}");
            (tabs, rendered)
          },
          SnapshotFormat::Aria => {
            if let Some(sel) = selector {
              let aria_opts = AriaSnapshotOptions {
                mode: Some(AriaSnapshotMode::Ai),
                depth: p.depth.filter(|&d| d >= 0),
                boxes: None,
                timeout: Some(SCOPED_SNAPSHOT_TIMEOUT_MS),
              };
              let (tabs, title, aria_res) = tokio::join!(
                self.tabs_section(&s),
                page.title(),
                page.locator(sel).aria_snapshot().options(aria_opts),
              );
              let aria =
                aria_res.map_err(|e| Self::err(format!("snapshot selector '{sel}' did not match an element: {e}")))?;
              let title = title.unwrap_or_default();
              let rendered =
                format!("### Page\n- URL: {url}\n- Title: {title}\n\n### Snapshot (selector: {sel})\n{aria}");
              (tabs, rendered)
            } else {
              let opts = ferridriver::snapshot::SnapshotOptions {
                depth: p.depth,
                track: p.track,
              };
              let (snap_res, tabs) = tokio::join!(page.snapshot_for_ai().options(opts), self.tabs_section(&s));
              match snap_res {
                Ok(result) => {
                  if let Some(handle) = self.state.ref_map_handle(&s).await {
                    handle.store(std::sync::Arc::new(result.ref_map));
                  } else {
                    let state = self.state.read().await;
                    state.set_ref_map(&s, result.ref_map);
                  }
                  let mut text = result.full;
                  if let Some(inc) = result.incremental {
                    text.push_str("\n### Changes since last snapshot\n");
                    text.push_str(&inc);
                  }
                  (tabs, text)
                },
                Err(e) => return Ok(self.ok_text(format!("[snapshot error: {e}]"))),
              }
            }
          },
        };

        if format == SnapshotFormat::Aria && p.interactive_only.unwrap_or(false) {
          body = filter_interactive_snapshot(&body);
        }

        if let Some(max_chars) = p.max_chars {
          body = truncate_snapshot_output(&body, max_chars);
        }

        let full = format!("{tabs}{body}");
        Ok(self.ok_text(self.maybe_wrap_untrusted(&url, full)))
      })
      .await
  }

  #[tool(
    name = "screenshot",
    title = "Screenshot",
    description = "Capture the page (or a single element via `selector`, or the full scrollable page \
    via `full_page`) as a base64-encoded image. USE SPARINGLY — it is much more token-expensive \
    than `snapshot`. Reach for it only when the a11y tree is ambiguous (icons without labels, \
    canvas, complex layout), or when the caller explicitly needs visual verification. The image is \
    also persisted under artifacts_root and returned as a resource link for on-demand re-fetch.",
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn screenshot(&self, Parameters(p): Parameters<ScreenshotParams_>) -> Result<CallToolResult, ErrorData> {
    self
      .on_page(p.session.as_opt(), async |page, s| {
        let format = p.format.unwrap_or_default();
        let mime = format.mime();
        let bytes = if let Some(sel) = &p.selector {
          // Through the locator rather than `screenshot_element`, which takes
          // neither the format nor a timeout: an element capture used to answer
          // PNG bytes under a jpeg mime type, and a selector that matched
          // nothing waited the full default with no way to shorten it.
          page
            .locator(sel)
            .screenshot()
            .options(ferridriver::options::ElementScreenshotOptions {
              format: Some(format.into()),
              timeout: p.timeout,
              ..Default::default()
            })
            .await
            .map_err(Self::err)?
        } else {
          let opts = ScreenshotOptions {
            format: Some(format.into()),
            quality: p.quality,
            full_page: p.full_page,
            ..Default::default()
          };
          page.screenshot().options(opts).await.map_err(Self::err)?
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mut out = vec![ContentBlock::image(b64, mime)];
        // Persist the capture under artifacts_root and hand back a resource
        // link so the caller can re-fetch it on demand (no re-capture, no
        // re-inlining).
        let ext = format.extension();
        let stamp = std::time::SystemTime::now()
          .duration_since(std::time::UNIX_EPOCH)
          .map_or(0, |d| d.as_millis());
        let safe = s.replace([':', '/', '\\'], "_");
        let rel = format!("screenshots/{safe}-{stamp}.{ext}");
        if let Some(link) = self.persist_artifact(&rel, &bytes, mime).await {
          out.push(link);
        }
        Ok(CallToolResult::success(out))
      })
      .await
  }

  #[tool(
    name = "evaluate",
    title = "Evaluate JavaScript",
    description = "Evaluate a single JavaScript expression IN the page (DOM context) and return its \
    JSON-serialized value. Use for quick one-liners: `document.title`, \
    `document.querySelectorAll('.row').length`, feature-detection. For multi-step imperative \
    logic — loops, conditionals, try/catch, chained navigations — use `run_script` instead. \
    The expression runs with the page's globals (`document`, `window`, `fetch`, etc.).",
    annotations(read_only_hint = false, open_world_hint = true)
  )]
  async fn evaluate(&self, Parameters(p): Parameters<EvaluateParams>) -> Result<CallToolResult, ErrorData> {
    self
      .on_page(p.session.as_opt(), async |page, _s| {
        let result = page
          .evaluate(
            p.expression.as_str(),
            ferridriver::protocol::SerializedArgument::default(),
            None,
          )
          .await
          .map_err(Self::err)?;
        let val = result.to_json_like().map_or_else(
          || result.as_string_lossy(),
          |v| serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string()),
        );
        Ok(self.ok_text(val))
      })
      .await
  }

  #[tool(
    name = "search_page",
    title = "Search Page Text",
    description = "Grep the page's rendered text for a pattern (literal or regex), returning matches \
    with surrounding context. Fast and token-cheap; use to locate content without re-reading the \
    whole snapshot. Supports `regex`, `case_sensitive`, and `selector` for scoped search.",
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn search_page(&self, Parameters(p): Parameters<SearchPageParams>) -> Result<CallToolResult, ErrorData> {
    self
      .on_page(p.session.as_opt(), async |page, _s| {
        let opts = ferridriver::actions::SearchOptions {
          pattern: p.pattern.clone(),
          regex: p.regex.unwrap_or(false),
          case_sensitive: p.case_sensitive.unwrap_or(false),
          context_chars: p.context_chars.unwrap_or(150),
          css_scope: p.selector.clone(),
          max_results: p.max_results.unwrap_or(25),
        };
        let result = ferridriver::actions::search_page(page.inner(), &opts)
          .await
          .map_err(Self::err)?;
        let formatted = ferridriver::actions::format_search_results(&result, &p.pattern);
        Ok(self.ok_text(self.maybe_wrap_untrusted(&page.url(), formatted)))
      })
      .await
  }

  #[tool(
    name = "extract_structured",
    title = "Extract Structured Page Data",
    description = "Extract structured machine-readable data from the current page as JSON: \
    JSON-LD (`<script type=\"application/ld+json\">`), OpenGraph (`og:*`) and standard `<meta>` \
    tags, parsed HTML `<table>` headers/rows, and optional clean Markdown. Supports `selector` \
    scoping, per-section toggles (`include_json_ld`, `include_meta`, `include_tables`, \
    `include_markdown`), and `max_chars` UTF-8-safe truncation.",
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn extract_structured(
    &self,
    Parameters(p): Parameters<ExtractStructuredParams>,
  ) -> Result<CallToolResult, ErrorData> {
    self
      .on_page(p.session.as_opt(), async |page, _s| {
        let opts = build_extract_structured_options(&p);
        let extracted = page.extract_structured(opts).await.map_err(Self::err)?;
        let url = extracted.url.clone();
        let json = serde_json::to_string_pretty(&extracted).map_err(Self::err)?;
        Ok(self.ok_text(self.maybe_wrap_untrusted(&url, json)))
      })
      .await
  }
}

/// Translate MCP [`ExtractStructuredParams`] into core [`ExtractStructuredOptions`].
#[must_use]
pub(crate) fn build_extract_structured_options(p: &ExtractStructuredParams) -> ExtractStructuredOptions {
  ExtractStructuredOptions {
    selector: p.selector.clone(),
    include_json_ld: p.include_json_ld,
    include_meta: p.include_meta,
    include_tables: p.include_tables,
    include_markdown: p.include_markdown,
    include_aria: Some(false),
    max_text_chars: p.max_chars,
    max_tables: None,
    max_table_rows: None,
  }
}

/// Interactive ARIA roles kept unconditionally under `interactive_only: true`.
const INTERACTIVE_SNAPSHOT_ROLES: &[&str] = &[
  "button",
  "link",
  "textbox",
  "searchbox",
  "combobox",
  "listbox",
  "option",
  "checkbox",
  "radio",
  "switch",
  "tab",
  "menuitem",
  "menuitemcheckbox",
  "menuitemradio",
  "slider",
  "spinbutton",
  "dialog",
  "alertdialog",
  "treeitem",
  "gridcell",
  "scrollbar",
];

/// Heading and landmark roles preserved when they contain an interactive element.
const CONTEXT_SNAPSHOT_ROLES: &[&str] = &[
  "heading",
  "navigation",
  "main",
  "banner",
  "contentinfo",
  "complementary",
  "form",
  "search",
  "region",
  "article",
  "dialog",
  "alertdialog",
  "tablist",
  "tabpanel",
  "toolbar",
  "menu",
  "menubar",
  "listbox",
  "tree",
  "grid",
  "iframe",
];

fn is_interactive_role(role: &str) -> bool {
  INTERACTIVE_SNAPSHOT_ROLES.iter().any(|r| r.eq_ignore_ascii_case(role))
}

fn is_context_role(role: &str) -> bool {
  CONTEXT_SNAPSHOT_ROLES.iter().any(|r| r.eq_ignore_ascii_case(role))
}

/// Extract the leading ARIA role token from a rendered snapshot tree line
/// (e.g. `"- button \"Save\" [ref=e4]"` -> `Some("button")`).
fn parse_snapshot_role(trimmed_line: &str) -> Option<&str> {
  let rest = trimmed_line.strip_prefix("- ")?;
  let role = rest
    .split(|c: char| c.is_whitespace() || matches!(c, ':' | '"' | '['))
    .next()?;
  (!role.is_empty()).then_some(role)
}

/// Filter a single rendered accessibility tree block (without `### ` headers)
/// to keep interactive elements plus ancestor headings and landmarks.
fn filter_interactive_tree(lines: &[&str]) -> String {
  use std::fmt::Write as _;

  struct NodeLine<'a> {
    indent: usize,
    trimmed: &'a str,
    role: &'a str,
  }

  let mut nodes: Vec<NodeLine<'_>> = Vec::with_capacity(lines.len());
  for &line in lines {
    let trimmed = line.trim_start_matches(' ');
    if trimmed.is_empty() {
      continue;
    }
    let Some(role) = parse_snapshot_role(trimmed) else {
      continue;
    };
    let indent = line.len().saturating_sub(trimmed.len());
    nodes.push(NodeLine { indent, trimmed, role });
  }

  let mut parents: Vec<Option<usize>> = vec![None; nodes.len()];
  let mut stack: Vec<(usize, usize)> = Vec::new();
  for (idx, node) in nodes.iter().enumerate() {
    while let Some(&(top_indent, _)) = stack.last() {
      if top_indent >= node.indent {
        stack.pop();
      } else {
        break;
      }
    }
    parents[idx] = stack.last().map(|&(_, parent_idx)| parent_idx);
    stack.push((node.indent, idx));
  }

  let mut keep = vec![false; nodes.len()];
  for (idx, node) in nodes.iter().enumerate() {
    if is_interactive_role(node.role) {
      keep[idx] = true;
    }
  }

  for idx in 0..nodes.len() {
    if !keep[idx] {
      continue;
    }
    let mut cur = parents[idx];
    while let Some(ancestor) = cur {
      if is_context_role(nodes[ancestor].role) {
        keep[ancestor] = true;
      }
      cur = parents[ancestor];
    }
  }

  let mut out = String::new();
  for (idx, node) in nodes.iter().enumerate() {
    if !keep[idx] {
      continue;
    }
    let mut depth = 0usize;
    let mut cur = parents[idx];
    while let Some(ancestor) = cur {
      if keep[ancestor] {
        depth += 1;
      }
      cur = parents[ancestor];
    }
    let _ = writeln!(out, "{}{}", "  ".repeat(depth), node.trimmed);
  }

  if out.is_empty() {
    out.push_str("(no interactive elements found)\n");
  }
  out
}

/// Filter a rendered snapshot document to keep only interactive elements and
/// the headings/landmarks that contain them, preserving `### Page` metadata
/// headers verbatim.
#[must_use]
pub(crate) fn filter_interactive_snapshot(snapshot: &str) -> String {
  let lines: Vec<&str> = snapshot.lines().collect();
  let has_headings = lines.iter().any(|l| l.starts_with("### "));
  if !has_headings {
    return filter_interactive_tree(&lines);
  }

  let mut out = String::with_capacity(snapshot.len());
  let mut idx = 0;
  while idx < lines.len() {
    let line = lines[idx];
    if line.starts_with("### ") {
      let is_tree_section = line.starts_with("### Snapshot") || line.starts_with("### Changes since last snapshot");
      out.push_str(line);
      out.push('\n');
      idx += 1;
      let start = idx;
      while idx < lines.len() && !lines[idx].starts_with("### ") {
        idx += 1;
      }
      let section_lines = &lines[start..idx];
      if is_tree_section {
        out.push_str(&filter_interactive_tree(section_lines));
        if idx < lines.len() {
          out.push('\n');
        }
      } else {
        for &sec_line in section_lines {
          out.push_str(sec_line);
          out.push('\n');
        }
      }
    } else {
      out.push_str(line);
      out.push('\n');
      idx += 1;
    }
  }
  out
}

/// Truncate snapshot output cleanly at a UTF-8 char boundary, appending a
/// footer that reports the omitted char count and suggests narrowing options.
#[must_use]
pub(crate) fn truncate_snapshot_output(text: &str, max_chars: usize) -> String {
  let total_chars = text.chars().count();
  if total_chars <= max_chars {
    return text.to_string();
  }
  let cut_byte = text.char_indices().nth(max_chars).map_or(text.len(), |(idx, _)| idx);
  let prefix = text.get(..cut_byte).unwrap_or("");
  let omitted = total_chars - max_chars;
  format!(
    "{prefix}\n\n... [truncated: {omitted} chars omitted (limit: {max_chars}). \
     Narrow the snapshot with `selector`, `depth`, or `interactive_only: true`.]"
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn snapshot_params_deserialize_legacy_and_extended_fields() -> Result<(), serde_json::Error> {
    let legacy: SnapshotParams = serde_json::from_value(json!({ "depth": 3, "track": "nav" }))?;
    assert_eq!(legacy.depth, Some(3));
    assert_eq!(legacy.track.as_deref(), Some("nav"));
    assert!(legacy.selector.is_none());
    assert!(legacy.interactive_only.is_none());
    assert!(legacy.max_chars.is_none());
    assert!(legacy.format.is_none());

    let extended: SnapshotParams = serde_json::from_value(json!({
      "selector": "main",
      "interactive_only": true,
      "max_chars": 2000,
      "format": "markdown"
    }))?;
    assert_eq!(extended.selector.as_deref(), Some("main"));
    assert_eq!(extended.interactive_only, Some(true));
    assert_eq!(extended.max_chars, Some(2000));
    assert_eq!(extended.format, Some(SnapshotFormat::Markdown));

    let aria: SnapshotParams = serde_json::from_value(json!({ "format": "aria" }))?;
    assert_eq!(aria.format, Some(SnapshotFormat::Aria));
    Ok(())
  }

  #[test]
  fn interactive_only_keeps_controls_and_containing_landmarks_and_headings() {
    let snapshot = "\
### Page
- URL: https://example.com
- Title: Demo

### Snapshot
- banner [ref=e1]
  - heading \"Brand\" [ref=e2]
  - navigation \"Top\" [ref=e3]
    - list [ref=e4]
      - listitem [ref=e5]
        - link \"Docs\" [ref=e6] [url=https://example.com/docs]
- main [ref=e7]
  - heading \"Article\" [ref=e8]
    - link \"Read more\" [ref=e9]
  - paragraph \"Long static prose that burns tokens\" [ref=e10]
  - form \"Sign in\" [ref=e11]
    - textbox \"Email\" [ref=e12]
    - checkbox \"Remember me\" [ref=e13]
    - button \"Submit\" [ref=e14]
  - dialog \"Confirm\" [ref=e15]
    - button \"OK\" [ref=e16]
- contentinfo [ref=e17]
  - paragraph \"Copyright 2026\" [ref=e18]
";

    let filtered = filter_interactive_snapshot(snapshot);
    assert!(filtered.contains("### Page\n- URL: https://example.com\n- Title: Demo"));
    assert!(filtered.contains("- banner [ref=e1]"));
    assert!(filtered.contains("  - navigation \"Top\" [ref=e3]"));
    assert!(filtered.contains("    - link \"Docs\" [ref=e6]"));
    assert!(filtered.contains("- main [ref=e7]"));
    assert!(filtered.contains("  - heading \"Article\" [ref=e8]"));
    assert!(filtered.contains("    - link \"Read more\" [ref=e9]"));
    assert!(filtered.contains("  - form \"Sign in\" [ref=e11]"));
    assert!(filtered.contains("    - textbox \"Email\" [ref=e12]"));
    assert!(filtered.contains("    - checkbox \"Remember me\" [ref=e13]"));
    assert!(filtered.contains("    - button \"Submit\" [ref=e14]"));
    assert!(filtered.contains("  - dialog \"Confirm\" [ref=e15]"));
    assert!(filtered.contains("    - button \"OK\" [ref=e16]"));

    // Non-interactive prose, empty landmarks, and headings without interactive children are dropped.
    assert!(!filtered.contains("Long static prose"), "{filtered}");
    assert!(!filtered.contains("Copyright 2026"), "{filtered}");
    assert!(!filtered.contains("contentinfo"), "{filtered}");
    assert!(!filtered.contains("heading \"Brand\""), "{filtered}");
    assert!(!filtered.contains("- list "), "{filtered}");
    assert!(!filtered.contains("- listitem "), "{filtered}");
  }

  #[test]
  fn interactive_only_reports_when_no_controls_exist() {
    let snapshot = "- main [ref=e1]\n  - paragraph \"Just text\" [ref=e2]\n";
    let filtered = filter_interactive_snapshot(snapshot);
    assert!(filtered.contains("(no interactive elements found)"), "{filtered}");
  }

  #[test]
  fn truncate_snapshot_output_is_utf8_safe_and_includes_guidance_footer() {
    let short = "hello 世界";
    assert_eq!(truncate_snapshot_output(short, 8), short);
    assert_eq!(truncate_snapshot_output(short, 100), short);

    // Multi-byte UTF-8 characters (CJK + em-dash + emoji) must never panic or split codepoints.
    let multibyte = "αβγ—🚀日本語テスト";
    let truncated = truncate_snapshot_output(multibyte, 5);
    assert!(truncated.starts_with("αβγ—🚀\n\n... [truncated: 6 chars omitted (limit: 5)."));
    assert!(truncated.contains("`selector`"));
    assert!(truncated.contains("`depth`"));
    assert!(truncated.contains("`interactive_only: true`"));

    // Zero budget also works cleanly without panic.
    let zero = truncate_snapshot_output("abcdef", 0);
    assert!(zero.contains("6 chars omitted (limit: 0)"));
  }

  #[test]
  fn extract_structured_params_deserialize_and_map_options() -> Result<(), serde_json::Error> {
    let empty: ExtractStructuredParams = serde_json::from_value(json!({}))?;
    let default_opts = build_extract_structured_options(&empty);
    assert!(default_opts.selector.is_none());
    assert!(default_opts.include_json_ld.is_none());
    assert!(default_opts.include_meta.is_none());
    assert!(default_opts.include_tables.is_none());
    assert!(default_opts.include_markdown.is_none());
    assert_eq!(default_opts.include_aria, Some(false));
    assert!(default_opts.max_text_chars.is_none());

    let full: ExtractStructuredParams = serde_json::from_value(json!({
      "selector": "main#product",
      "include_json_ld": true,
      "include_meta": false,
      "include_tables": true,
      "include_markdown": false,
      "max_chars": 4096,
      "session": "staging:buyer"
    }))?;
    assert_eq!(full.session.session.as_deref(), Some("staging:buyer"));
    let opts = build_extract_structured_options(&full);
    assert_eq!(opts.selector.as_deref(), Some("main#product"));
    assert_eq!(opts.include_json_ld, Some(true));
    assert_eq!(opts.include_meta, Some(false));
    assert_eq!(opts.include_tables, Some(true));
    assert_eq!(opts.include_markdown, Some(false));
    assert_eq!(opts.include_aria, Some(false));
    assert_eq!(opts.max_text_chars, Some(4096));
    Ok(())
  }

  #[test]
  fn tool_router_exposes_extract_structured_with_expected_schema() {
    let router = McpServer::tool_router();
    let tool = router
      .get("extract_structured")
      .expect("extract_structured tool registered");
    assert_eq!(tool.name.as_ref(), "extract_structured");
    assert_eq!(tool.annotations.as_ref().and_then(|a| a.read_only_hint), Some(true));
    let props = tool
      .input_schema
      .get("properties")
      .and_then(serde_json::Value::as_object)
      .expect("input schema properties");
    for field in [
      "selector",
      "include_json_ld",
      "include_meta",
      "include_tables",
      "include_markdown",
      "max_chars",
      "session",
    ] {
      assert!(props.contains_key(field), "missing schema property '{field}'");
    }
  }
}
