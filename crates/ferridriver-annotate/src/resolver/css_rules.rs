//! The CSS rules that style an element, and where they are written.

use ferridriver::cdp::css::{
  CSSMediaSource, CSSRule, CSSStyle, GetComputedStyleForNode, GetMatchedStylesForNode, GetMatchedStylesForNodeResponse,
  SourceRange, StyleSheetOrigin,
};
use ferridriver::cdp::dom::{DescribeNode, PseudoType, PushNodesByBackendIdsToFrontend};
use rustc_hash::FxHashSet;

use super::causal::float_ms_to_u64;
use super::layout::{LayoutFacts, computed_styles, describe_css};
use super::tokens::{TokenCatalogEntry, build_design_token_matches, extract_var_references, merge_computed_tokens};
use super::{DOCUMENT, ProvenanceResolver, clip};
use crate::source_map::{canonicalize_workspace_source, style_block_line};
use crate::types::{CssProvenance, CssRuleMatch};

/// Longest CSS value or class name passed on. `data:` URLs run to megabytes.
pub(super) const MAX_CSS_TEXT_CHARS: usize = 500;

/// Inherited typography/color CSS properties preserved from `matched.inherited[]`.
const INHERITED_TYPO_PROPS: &[&str] = &[
  "color",
  "font-size",
  "font-family",
  "font-weight",
  "line-height",
  "letter-spacing",
  "text-align",
  "cursor",
];

#[derive(Debug, Clone)]
pub(super) struct StyleSheetMeta {
  pub(super) source_url: String,
  /// First line of an inline `<style>` within its document.
  pub(super) start_line: u32,
  pub(super) source_map_url: Option<String>,
  /// Backend node id of the `<style>` element holding the sheet.
  pub(super) owner_node: Option<i64>,
}
impl ProvenanceResolver {
  // ── Tier 2: CSS, Design Tokens, Box Model & Sibling Alignment Math ───────

  /// Tier-2 CSS cascade, design tokens, box model, sibling alignment math, and WCAG contrast.
  pub(super) async fn resolve_css_provenance(
    &mut self,
    backend_node_id: i64,
    layout: Option<LayoutFacts>,
    resolve_sources: bool,
  ) -> Option<CssProvenance> {
    self.ensure_dom_css_enabled().await.ok()?;

    let mut node_id = self.push_node(backend_node_id).await;
    if node_id.is_none() {
      // A navigation discards the document this session had requested.
      let _ = self.send_bounded(&DOCUMENT).await;
      node_id = self.push_node(backend_node_id).await;
    }

    let node_id = node_id?;

    let matched = self.send_bounded(&GetMatchedStylesForNode { node_id }).await.ok();
    let computed = self.send_bounded(&GetComputedStyleForNode { node_id }).await.ok();
    let computed_map = computed_styles(computed.map_or_default(|computed| computed.computed_style));
    let mut rules = Vec::new();
    let mut token_catalog = Vec::new();
    let mut referenced_vars: Vec<(String, String)> = Vec::new();

    if let Some(matched) = &matched {
      let mut extracted = extract_matched_rules_and_tokens(matched);
      if resolve_sources {
        self.apply_css_source_maps(&mut extracted).await;
      }
      rules = extracted.rules.into_iter().map(|r| r.rule).collect();
      token_catalog = extracted.catalog;
      referenced_vars = extracted.referenced_vars;
    }

    merge_computed_tokens(&computed_map, &mut token_catalog);
    let tokens = build_design_token_matches(&referenced_vars, &computed_map, &token_catalog);

    Some(describe_css(layout, &computed_map, rules, tokens))
  }

  async fn push_node(&self, backend_node_id: i64) -> Option<i64> {
    let push = PushNodesByBackendIdsToFrontend {
      backend_node_ids: &[backend_node_id],
    };
    let pushed = self.send_bounded(&push).await.ok()?;
    pushed.node_ids.first().copied().filter(|&id| id > 0)
  }

  async fn apply_css_source_maps(&mut self, extracted: &mut ExtractedCssData) {
    for rule in &mut extracted.rules {
      if let Some(ref sheet_id) = rule.style_sheet_id
        && let Some(line0) = rule.start_line0
      {
        let col0 = rule.start_col0.unwrap_or(0);
        if let Some((ws, untrusted, mapped_line)) = self.resolve_stylesheet_location(sheet_id, line0, col0).await {
          rule.rule.workspace_file = ws;
          rule.rule.untrusted_source_url = Some(untrusted);
          rule.rule.line = mapped_line;
        }
      }
    }
    for tok in &mut extracted.catalog {
      if let Some(ref sheet_id) = tok.style_sheet_id
        && let Some(line0) = tok.start_line0
        && let Some((ws, untrusted, mapped_line)) = self.resolve_stylesheet_location(sheet_id, line0, 0).await
      {
        tok.workspace_file = ws;
        tok.untrusted_source_url = Some(untrusted);
        tok.line = mapped_line;
      }
    }
  }

  async fn resolve_stylesheet_location(
    &mut self,
    style_sheet_id: &str,
    line0: u32,
    col0: u32,
  ) -> Option<(Option<String>, String, Option<u32>)> {
    let meta = {
      let guard = self
        .stylesheets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      guard.get(style_sheet_id).cloned()
    }?;

    if let Some(ref map_url) = meta.source_map_url
      && !self.source_maps.has_key(Some(style_sheet_id), None)
    {
      self.load_source_map(style_sheet_id, &meta.source_url, map_url).await;
    }

    if let Some(mapped) =
      self
        .source_maps
        .lookup_0based(Some(style_sheet_id), None, line0, col0, self.workspace_root.as_deref())
    {
      return Some((mapped.workspace_file, mapped.untrusted_source_url, Some(mapped.line)));
    }

    if let Some(location) = self.vite_style_location(&meta, line0).await {
      return Some(location);
    }
    if meta.source_url.is_empty() {
      return None;
    }
    let line = line0.saturating_add(meta.start_line).saturating_add(1);
    let loc = self.served_location(&meta.source_url, meta.source_map_url.is_some(), line, 1);
    Some((
      loc.workspace_file,
      loc.untrusted_source_url.unwrap_or_default(),
      loc.line,
    ))
  }

  /// Vite injects styles without a URL or, by default, a source map, but labels the element with the
  /// file. Plain CSS keeps its lines on the way, preprocessed files do not.
  async fn vite_style_location(
    &self,
    meta: &StyleSheetMeta,
    line0: u32,
  ) -> Option<(Option<String>, String, Option<u32>)> {
    let describe = DescribeNode {
      backend_node_id: Some(meta.owner_node?),
      ..DescribeNode::default()
    };
    let attributes = self.send_bounded(&describe).await.ok()?.node.attributes?;
    let id = attributes
      .chunks(2)
      .find(|pair| pair.first().is_some_and(|name| name == "data-vite-dev-id"))?
      .get(1)?;
    let (file, url) = canonicalize_workspace_source(id, self.workspace_root.as_deref());
    let line = match id.split_once('?') {
      None => id
        .to_ascii_lowercase()
        .ends_with(".css")
        .then(|| line0.saturating_add(1)),
      Some((_, query)) if query.ends_with("lang.css") => {
        let index = query
          .split('&')
          .find_map(|pair| pair.strip_prefix("index="))
          .and_then(|index| index.parse().ok())
          .unwrap_or(0);
        style_block_line(self.workspace_root.as_deref()?, file.as_deref()?, index, line0)
      },
      Some(_) => None,
    };
    Some((Some(file?), url, line))
  }
}

pub(super) struct PendingCssRule {
  pub(super) rule: CssRuleMatch,
  style_sheet_id: Option<String>,
  start_line0: Option<u32>,
  start_col0: Option<u32>,
}

pub(super) struct ExtractedCssData {
  pub(super) rules: Vec<PendingCssRule>,
  pub(super) catalog: Vec<TokenCatalogEntry>,
  pub(super) referenced_vars: Vec<(String, String)>,
}

/// A source map as it was referred to, unless by nothing.
pub(super) fn map_reference(url: Option<&str>) -> Option<&str> {
  url.map(str::trim).filter(|url| !url.is_empty())
}

/// A position the protocol counts from zero.
pub(super) fn from_zero(at: i64) -> u32 {
  u32::try_from(at.max(0)).unwrap_or(u32::MAX)
}

/// [`from_zero`] for a position it tells as any number.
pub(super) fn whole(at: f64) -> u32 {
  u32::try_from(float_ms_to_u64(at)).unwrap_or(u32::MAX)
}

pub(super) fn extract_matched_rules_and_tokens(matched: &GetMatchedStylesForNodeResponse) -> ExtractedCssData {
  let mut rules = Vec::new();
  let mut catalog = Vec::new();
  let mut referenced_vars = Vec::new();
  let mut directly_declared_typo: FxHashSet<String> = FxHashSet::default();

  // 1. Inline style declarations.
  if let Some(inline_style) = &matched.inline_style {
    let decls = extract_clean_declarations(inline_style, &mut catalog, &mut referenced_vars, None, None);
    for (prop, _) in &decls {
      if INHERITED_TYPO_PROPS.contains(&prop.as_str()) {
        directly_declared_typo.insert(prop.clone());
      }
    }
    if !decls.is_empty() {
      rules.push(PendingCssRule {
        rule: CssRuleMatch {
          selector: "element.style".to_owned(),
          layer: None,
          media: None,
          container_query: None,
          pseudo: None,
          inherited: false,
          workspace_file: None,
          untrusted_source_url: None,
          line: None,
          declarations: decls,
        },
        style_sheet_id: None,
        start_line0: None,
        start_col0: None,
      });
    }
  }

  // 2. Direct matched CSS rules (filter user-agent, filter `--tw-*`, compact `@layer utilities`).
  //    CDP lists them weakest first, the catalog keeps the first definition it is given.
  let mut direct_tokens: Vec<Vec<TokenCatalogEntry>> = Vec::new();
  for entry in matched.matched_css_rules.iter().flatten() {
    if entry.rule.origin == StyleSheetOrigin::UserAgent {
      continue;
    }
    let mut tokens = Vec::new();
    if let Some(pending) = process_css_rule(
      &entry.rule,
      None,
      false,
      None,
      &mut tokens,
      &mut referenced_vars,
      &mut directly_declared_typo,
    ) {
      rules.push(pending);
    }
    direct_tokens.push(tokens);
  }
  for tokens in direct_tokens.into_iter().rev() {
    merge_tokens(&mut catalog, tokens);
  }

  // 3. `::before` and `::after` pseudo-elements.
  let mut pseudo_tokens = Vec::new();
  extract_pseudo_rules(matched, &mut rules, &mut pseudo_tokens, &mut referenced_vars);

  // 4. Inherited rules: walk closest ancestor outward for winning typography/color declarations
  //    AND harvest `:root`/`html` custom properties into the token catalog.
  extract_inherited_rules(
    matched,
    directly_declared_typo,
    &mut rules,
    &mut catalog,
    &mut referenced_vars,
  );
  merge_tokens(&mut catalog, pseudo_tokens);

  ExtractedCssData {
    rules,
    catalog,
    referenced_vars,
  }
}

fn merge_tokens(catalog: &mut Vec<TokenCatalogEntry>, tokens: Vec<TokenCatalogEntry>) {
  for token in tokens {
    if !catalog.iter().any(|c| c.name == token.name) {
      catalog.push(token);
    }
  }
}

fn extract_pseudo_rules(
  matched: &GetMatchedStylesForNodeResponse,
  rules: &mut Vec<PendingCssRule>,
  catalog: &mut Vec<TokenCatalogEntry>,
  referenced_vars: &mut Vec<(String, String)>,
) {
  for pseudo_block in matched.pseudo_elements.iter().flatten() {
    let pseudo_label = match pseudo_block.pseudo_type {
      PseudoType::Before => "::before",
      PseudoType::After => "::after",
      _ => continue,
    };
    let mut ignored_typo = FxHashSet::default();
    for entry in &pseudo_block.matches {
      if entry.rule.origin == StyleSheetOrigin::UserAgent {
        continue;
      }
      if let Some(pending) = process_css_rule(
        &entry.rule,
        Some(pseudo_label),
        false,
        None,
        catalog,
        referenced_vars,
        &mut ignored_typo,
      ) {
        rules.push(pending);
      }
    }
  }
}

fn extract_inherited_rules(
  matched: &GetMatchedStylesForNodeResponse,
  mut won_inherited: FxHashSet<String>,
  rules: &mut Vec<PendingCssRule>,
  catalog: &mut Vec<TokenCatalogEntry>,
  referenced_vars: &mut Vec<(String, String)>,
) {
  for ancestor in matched.inherited.iter().flatten() {
    if let Some(inline_style) = &ancestor.inline_style {
      let decls = extract_clean_declarations(inline_style, catalog, referenced_vars, None, None);
      let winning: Vec<(String, String)> = decls
        .into_iter()
        .filter(|(prop, _)| INHERITED_TYPO_PROPS.contains(&prop.as_str()) && won_inherited.insert(prop.clone()))
        .collect();
      if !winning.is_empty() {
        rules.push(PendingCssRule {
          rule: CssRuleMatch {
            selector: "inherited element.style".to_owned(),
            layer: None,
            media: None,
            container_query: None,
            pseudo: None,
            inherited: true,
            workspace_file: None,
            untrusted_source_url: None,
            line: None,
            declarations: winning,
          },
          style_sheet_id: None,
          start_line0: None,
          start_col0: None,
        });
      }
    }

    for entry in ancestor.matched_css_rules.iter().rev() {
      if entry.rule.origin == StyleSheetOrigin::UserAgent {
        continue;
      }
      if let Some(pending) = process_css_rule(
        &entry.rule,
        None,
        true,
        Some(&mut won_inherited),
        catalog,
        referenced_vars,
        &mut FxHashSet::default(),
      ) {
        rules.push(pending);
      }
    }
  }
}

fn process_css_rule(
  rule: &CSSRule,
  pseudo: Option<&str>,
  inherited: bool,
  won_inherited: Option<&mut FxHashSet<String>>,
  catalog: &mut Vec<TokenCatalogEntry>,
  referenced_vars: &mut Vec<(String, String)>,
  directly_declared_typo: &mut FxHashSet<String>,
) -> Option<PendingCssRule> {
  let selector = rule.selector_list.text.trim().to_owned();
  let layer = extract_rule_layers(rule);
  let media = extract_rule_media(rule);
  let container_query = extract_rule_container_queries(rule);
  let style_sheet_id = rule.style_sheet_id.clone();
  let start = rule
    .selector_list
    .selectors
    .first()
    .and_then(|selector| selector.range.as_ref())
    .or(rule.style.range.as_ref());
  let start_line0 = start.map(|range| from_zero(range.start_line));
  let start_col0 = start.map(|range| from_zero(range.start_column));

  let all_decls = extract_clean_declarations(
    &rule.style,
    catalog,
    referenced_vars,
    style_sheet_id.as_deref(),
    start_line0,
  );

  // Compact Tailwind `@layer utilities` rules into classes + computed values instead of
  // emitting dozens of generated single-property utility rules (still record their var() refs above).
  if is_tailwind_utilities_layer(layer.as_deref()) {
    for (prop, _) in &all_decls {
      if !inherited && INHERITED_TYPO_PROPS.contains(&prop.as_str()) {
        directly_declared_typo.insert(prop.clone());
      }
    }
    return None;
  }

  let declarations: Vec<(String, String)> = if inherited {
    let won = won_inherited?;
    all_decls
      .into_iter()
      .filter(|(prop, _)| INHERITED_TYPO_PROPS.contains(&prop.as_str()) && won.insert(prop.clone()))
      .collect()
  } else {
    for (prop, _) in &all_decls {
      if INHERITED_TYPO_PROPS.contains(&prop.as_str()) {
        directly_declared_typo.insert(prop.clone());
      }
    }
    all_decls
  };

  if declarations.is_empty() {
    return None;
  }

  Some(PendingCssRule {
    rule: CssRuleMatch {
      selector,
      layer,
      media,
      container_query,
      pseudo: pseudo.map(str::to_owned),
      inherited,
      workspace_file: None,
      untrusted_source_url: None,
      line: start_line0.map(|l| l.saturating_add(1)),
      declarations,
    },
    style_sheet_id,
    start_line0,
    start_col0,
  })
}

fn extract_clean_declarations(
  style: &CSSStyle,
  catalog: &mut Vec<TokenCatalogEntry>,
  referenced_vars: &mut Vec<(String, String)>,
  style_sheet_id: Option<&str>,
  rule_line0: Option<u32>,
) -> Vec<(String, String)> {
  let mut decls = Vec::new();
  for prop in &style.css_properties {
    if prop.disabled == Some(true) || prop.parsed_ok == Some(false) {
      continue;
    }
    let (name, val) = (prop.name.trim(), prop.value.trim());
    if name.is_empty() || val.is_empty() {
      continue;
    }

    // Filter out Tailwind v4 `@property --tw-*` generated noise completely.
    if name.starts_with("--tw-") {
      continue;
    }

    // Collect custom property definitions (`--*`) into the active design-token catalog.
    if name.starts_with("--") {
      let own_line = prop
        .range
        .as_ref()
        .map(|range: &SourceRange| from_zero(range.start_line));
      let prop_line0 = own_line.or(rule_line0);
      if !catalog.iter().any(|c| c.name == name) {
        catalog.push(TokenCatalogEntry {
          name: name.to_owned(),
          value: clip(val, MAX_CSS_TEXT_CHARS).into_owned(),
          workspace_file: None,
          untrusted_source_url: None,
          line: prop_line0.map(|l| l.saturating_add(1)),
          style_sheet_id: style_sheet_id.map(str::to_owned),
          start_line0: prop_line0,
        });
      }
      continue;
    }

    // Record any `var(--*)` references in this property value.
    for var_name in extract_var_references(val) {
      referenced_vars.push((name.to_owned(), var_name));
    }

    let important = prop.important == Some(true);
    let val = &*clip(val, MAX_CSS_TEXT_CHARS);
    let formatted_val = if important {
      format!("{val} !important")
    } else {
      val.to_owned()
    };
    decls.push((name.to_owned(), formatted_val));
  }
  decls
}

fn is_tailwind_utilities_layer(layer: Option<&str>) -> bool {
  layer.is_some_and(|l| l.split('.').any(|seg| seg.trim().eq_ignore_ascii_case("utilities")))
}

/// The queries that hold, joined, without those that say nothing.
fn joined<'a>(texts: impl Iterator<Item = &'a str>, separator: &str) -> Option<String> {
  let texts: Vec<&str> = texts.map(str::trim).filter(|text| !text.is_empty()).collect();
  (!texts.is_empty()).then(|| texts.join(separator))
}

pub(super) fn extract_rule_layers(rule: &CSSRule) -> Option<String> {
  // CDP lists the innermost layer first.
  let layers = rule.layers.iter().flatten().rev();
  joined(layers.map(|layer| layer.text.as_str()), ".")
}

fn extract_rule_media(rule: &CSSRule) -> Option<String> {
  let of_rule = [CSSMediaSource::MediaRule, CSSMediaSource::ImportRule];
  let queries = rule
    .media
    .iter()
    .flatten()
    .filter(|media| of_rule.contains(&media.source));
  let queries = queries.map(|media| media.text.as_str());
  joined(queries.filter(|text| !text.trim().eq_ignore_ascii_case("all")), " and ")
}

fn extract_rule_container_queries(rule: &CSSRule) -> Option<String> {
  let queries = rule.container_queries.iter().flatten();
  joined(queries.map(|query| query.text.as_str()), " and ")
}
