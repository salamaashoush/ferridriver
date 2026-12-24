//! Scenario execution model: expansion, variable interpolation, results.

use std::path::PathBuf;
use std::time::Duration;

use rustc_hash::FxHashMap;

use crate::feature::{ParsedFeature, SourceTag, extract_tags};

/// A concrete scenario ready for execution (after Outline expansion).
#[derive(Debug, Clone)]
pub struct ScenarioExecution {
  /// Parent feature name.
  pub feature_name: String,
  /// Feature file path.
  pub feature_path: PathBuf,
  /// The scenario's own title: its name, or — for one row of a Scenario
  /// Outline — the row's built title (see `ExamplesTitle`).
  pub name: String,
  /// The suites this scenario sits under, between the feature and its
  /// own title: a `Rule`'s name, and a Scenario Outline's name (which
  /// `playwright-bdd` renders as a `describe` around its rows).
  pub describe_path: Vec<String>,
  /// Merged tags (feature + rule + scenario + example tags).
  pub tags: Vec<String>,
  /// Steps to execute (Background steps prepended).
  pub steps: Vec<ScenarioStep>,
  /// Source location: `file:line`.
  pub location: String,
  /// Example values from Scenario Outline expansion.
  pub example_values: Option<FxHashMap<String, String>>,
  /// What a cucumber-json document needs and the execution model does
  /// not otherwise carry.
  pub source: ScenarioSource,
}

/// The Gherkin facts a report quotes but a run never reads.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScenarioSource {
  pub feature_keyword: String,
  pub feature_name: String,
  pub feature_description: String,
  pub feature_line: usize,
  pub feature_tags: Vec<SourceTag>,
  pub rule_name: Option<String>,
  pub scenario_keyword: String,
  pub scenario_description: String,
  /// Cucumber's `element.line`: the row's line for a Scenario Outline,
  /// the scenario's own otherwise.
  pub scenario_line: usize,
  /// Every tag on this scenario, with the line it was written on —
  /// Cucumber's pickle tags: feature, rule, scenario and Examples.
  pub tags: Vec<SourceTag>,
}

/// A step within a scenario, extracted from the Gherkin AST.
#[derive(Debug, Clone)]
pub struct ScenarioStep {
  /// Keyword (Given, When, Then, And, But).
  pub keyword: String,
  /// Step text body (after keyword).
  pub text: String,
  /// Optional data table.
  pub table: Option<crate::data_table::DataTable>,
  /// Optional doc string.
  pub docstring: Option<String>,
  /// Optional doc string media type (e.g. `json`, `xml`), extracted from the opening fence.
  pub docstring_media_type: Option<String>,
  /// Line number in the feature file.
  pub line: usize,
  /// Line the step's docstring opens on, for a report that quotes it.
  pub docstring_line: usize,
}

impl ScenarioStep {
  /// Cucumber's `step.arguments`: a data table as `{rows:[{cells}]}`, a
  /// docstring as `{content, line[, content_type]}`, and an empty list for a bare step.
  #[must_use]
  pub fn cucumber_arguments(&self) -> serde_json::Value {
    if let Some(table) = &self.table {
      let rows: Vec<serde_json::Value> = table
        .raw()
        .iter()
        .map(|row| serde_json::json!({ "cells": row }))
        .collect();
      return serde_json::json!([{ "rows": rows }]);
    }
    if let Some(docstring) = &self.docstring {
      let mut arg = serde_json::Map::new();
      arg.insert("content".to_string(), serde_json::Value::String(docstring.clone()));
      arg.insert("line".to_string(), serde_json::Value::from(self.docstring_line));
      if let Some(media_type) = &self.docstring_media_type {
        arg.insert(
          "content_type".to_string(),
          serde_json::Value::String(media_type.clone()),
        );
      }
      return serde_json::Value::Array(vec![serde_json::Value::Object(arg)]);
    }
    serde_json::json!([])
  }
}

/// How a Scenario Outline row is titled.
///
/// Ported from `playwright-bdd`'s
/// `src/generate/examplesTitleBuilder.ts`: the first of a
/// `# title-format:` comment above the Examples (or above its first
/// tag), the Examples' own name, the scenario's name — the last two
/// only when they name at least one Examples column — the configured
/// format, and finally `Example #<_index_>`. `_index_` counts rows
/// across EVERY Examples block of the scenario, not within one.
struct ExamplesTitle<'a> {
  parsed: &'a ParsedFeature,
  scenario_name: &'a str,
  configured: Option<&'a str>,
  index: usize,
}

impl<'a> ExamplesTitle<'a> {
  fn new(parsed: &'a ParsedFeature, scenario_name: &'a str, configured: Option<&'a str>) -> Self {
    Self {
      parsed,
      scenario_name,
      configured,
      index: 0,
    }
  }

  fn build_with_template(&mut self, template: &str, headers: &[String], row: &[String]) -> String {
    self.index += 1;
    let mut params: FxHashMap<String, String> = FxHashMap::default();
    params.insert("_index_".to_string(), self.index.to_string());
    for (i, header) in headers.iter().enumerate() {
      if let Some(value) = row.get(i) {
        params.insert(header.clone(), value.clone());
      }
    }
    fill_template(template, &params)
  }

  fn template(&self, examples: &gherkin::Examples, headers: &[String]) -> String {
    if let Some(from_comment) = self.title_comment(examples) {
      return from_comment;
    }
    if let Some(name) = examples.name.as_deref()
      && names_a_column(name, headers)
    {
      return name.to_string();
    }
    if names_a_column(self.scenario_name, headers) {
      return self.scenario_name.to_string();
    }
    if let Some(configured) = self.configured
      && !configured.is_empty()
    {
      return configured.to_string();
    }
    // English uses the singular and no colon; every other language
    // keeps its own Examples keyword.
    if examples.keyword.trim() == "Examples" || examples.keyword.trim() == "Scenarios" {
      "Example #<_index_>".to_string()
    } else {
      format!("{}: #<_index_>", examples.keyword.trim())
    }
  }

  /// The `# title-format:` comment directly above the Examples, or
  /// above its first tag. The one closest to Examples wins.
  fn title_comment(&self, examples: &gherkin::Examples) -> Option<String> {
    const PREFIX: &str = "# title-format:";
    let mut candidates = vec![examples.position.line.saturating_sub(1)];
    // The AST does not place tags, so the run of tag lines above the
    // keyword is walked instead: the comment above the FIRST of them is
    // the second candidate.
    let mut line = examples.position.line.saturating_sub(1);
    while line >= 1
      && let Some(text) = self.parsed.line(line).map(str::trim)
    {
      if text.starts_with('@') {
        candidates.push(line.saturating_sub(1));
      } else if !text.is_empty() && !text.starts_with('#') {
        break;
      }
      line -= 1;
    }
    for candidate in candidates {
      if let Some(comment) = self.parsed.comment_at(candidate)
        && let Some(rest) = comment.strip_prefix(PREFIX)
      {
        return Some(rest.trim().to_string());
      }
    }
    None
  }
}

/// Whether `text` is an Examples title template: it names at least one
/// of the block's columns in `<>`.
fn names_a_column(text: &str, headers: &[String]) -> bool {
  template_params(text)
    .iter()
    .any(|param| headers.iter().any(|header| header == param))
}

/// `playwright-bdd`'s `GherkinTemplate.extractParams`: every `<...>`.
fn template_params(text: &str) -> Vec<&str> {
  if !text.contains('<') {
    return Vec::new();
  }
  let mut params = Vec::new();
  let mut rest = text;
  while let Some((_, after_open)) = rest.split_once('<') {
    let Some((inside, after_close)) = after_open.split_once('>') else {
      break;
    };
    let key = inside.rsplit_once('<').map_or(inside, |(_, inner)| inner);
    if !key.is_empty() {
      params.push(key);
    }
    rest = after_close;
  }
  params
}

/// Single-pass `<key>` template substitution.
///
/// Substitutes every `<key>` present in `params` in one left-to-right scan
/// without rescanning replacement text (preventing non-deterministic cascading
/// substitutions when a column value itself contains `<other>`). Unknown
/// placeholders are preserved verbatim.
fn fill_template(template: &str, params: &FxHashMap<String, String>) -> String {
  if !template.contains('<') || params.is_empty() {
    return template.to_string();
  }
  let mut out = String::with_capacity(template.len());
  let mut rest = template;
  while let Some((before, after_open)) = rest.split_once('<') {
    out.push_str(before);
    let Some((inside, after_close)) = after_open.split_once('>') else {
      out.push('<');
      out.push_str(after_open);
      return out;
    };
    let (prefix_literal, key) = match inside.rsplit_once('<') {
      Some((lit, inner)) => (Some(lit), inner),
      None => (None, inside),
    };
    if let Some(lit) = prefix_literal {
      out.push('<');
      out.push_str(lit);
    }
    if !key.is_empty()
      && let Some(value) = params.get(key)
    {
      out.push_str(value);
    } else {
      out.push('<');
      out.push_str(key);
      out.push('>');
    }
    rest = after_close;
  }
  out.push_str(rest);
  out
}

/// What the expansion needs from the run's configuration.
#[derive(Debug, Clone, Default)]
pub struct ExpandOptions {
  /// `[test].examplesTitleFormat` — `playwright-bdd`'s config-level
  /// fallback title for a Scenario Outline row.
  pub examples_title_format: Option<String>,
  /// The Cucumber tag expression selecting which scenarios run —
  /// `[test].tags`, a project's own `tags`, or `--tags`.
  ///
  /// Applied AFTER expansion, because a tag can come from an Examples
  /// block: an outline whose rows are tagged differently keeps only the
  /// rows the expression selects, which is what cucumber-js does.
  pub tag_filter: Option<crate::filter::TagExpression>,
}

/// Expand a parsed feature into concrete scenarios.
///
/// - Background steps are prepended to every scenario, a Rule's own
///   Background after the feature's
/// - Scenario Outlines are expanded with each Examples row, under a
///   describe named for the outline
/// - Tags are merged (feature + rule + scenario + example)
#[must_use]
pub fn expand_feature(feature: &ParsedFeature) -> Vec<ScenarioExecution> {
  expand_feature_with(feature, &ExpandOptions::default())
}

/// [`expand_feature`] under a run's configuration.
#[must_use]
pub fn expand_feature_with(parsed: &ParsedFeature, options: &ExpandOptions) -> Vec<ScenarioExecution> {
  let feature = &parsed.feature;
  let feature_tags = extract_tags(&feature.tags);
  let feature_tag_refs = parsed.tag_lines(feature.position.line, &feature.tags);

  let background_steps: Vec<ScenarioStep> = feature.background.as_ref().map_or_default(|bg| {
    bg.steps
      .iter()
      .map(|s| gherkin_step_to_scenario_step(parsed, s))
      .collect()
  });

  let mut scenarios = Vec::new();
  let context = ExpandContext {
    parsed,
    options,
    feature_tags: &feature_tags,
    feature_tag_refs: &feature_tag_refs,
    background: &background_steps,
  };
  context.expand_scenarios(&feature.scenarios, None, &mut scenarios);

  for rule in &feature.rules {
    let rule_background: Vec<ScenarioStep> = rule.background.as_ref().map_or_default(|bg| {
      bg.steps
        .iter()
        .map(|s| gherkin_step_to_scenario_step(parsed, s))
        .collect()
    });
    let rule_tags = extract_tags(&rule.tags);
    let rule_tag_refs = parsed.tag_lines(rule.position.line, &rule.tags);
    context.expand_scenarios(
      &rule.scenarios,
      Some(&RuleContext {
        name: &rule.name,
        tags: &rule_tags,
        tag_refs: &rule_tag_refs,
        background: &rule_background,
      }),
      &mut scenarios,
    );
  }

  if let Some(expr) = &options.tag_filter {
    crate::filter::filter_scenarios(&mut scenarios, expr);
  }
  scenarios
}

struct RuleContext<'a> {
  name: &'a str,
  tags: &'a [String],
  tag_refs: &'a [SourceTag],
  background: &'a [ScenarioStep],
}

struct ExpandContext<'a> {
  parsed: &'a ParsedFeature,
  options: &'a ExpandOptions,
  feature_tags: &'a [String],
  feature_tag_refs: &'a [SourceTag],
  background: &'a [ScenarioStep],
}

impl ExpandContext<'_> {
  fn source(&self, rule: Option<&RuleContext<'_>>, scenario: &gherkin::Scenario) -> ScenarioSource {
    let feature = &self.parsed.feature;
    ScenarioSource {
      feature_keyword: feature.keyword.clone(),
      feature_name: feature.name.clone(),
      feature_description: description(feature.description.as_deref()),
      feature_line: feature.position.line,
      feature_tags: self.feature_tag_refs.to_vec(),
      rule_name: rule.map(|r| r.name.to_string()),
      scenario_keyword: scenario.keyword.clone(),
      scenario_description: description(scenario.description.as_deref()),
      scenario_line: scenario.position.line,
      tags: Vec::new(),
    }
  }

  fn expand_scenarios(
    &self,
    scenarios: &[gherkin::Scenario],
    rule: Option<&RuleContext<'_>>,
    out: &mut Vec<ScenarioExecution>,
  ) {
    let parsed = self.parsed;
    let feature = &parsed.feature;
    let rule_background = rule.map_or(&[][..], |r| r.background);
    let describe_prefix: Vec<String> = rule.map_or_default(|r| vec![r.name.to_string()]);

    for scenario in scenarios {
      let scenario_tag_refs = parsed.tag_lines(scenario.position.line, &scenario.tags);
      let base_tags: Vec<String> = self
        .feature_tags
        .iter()
        .chain(rule.iter().flat_map(|r| r.tags.iter()))
        .chain(extract_tags(&scenario.tags).iter())
        .cloned()
        .collect();
      let base_tag_refs: Vec<SourceTag> = self
        .feature_tag_refs
        .iter()
        .chain(rule.iter().flat_map(|r| r.tag_refs.iter()))
        .chain(scenario_tag_refs.iter())
        .cloned()
        .collect();

      let mut steps = self.background.to_vec();
      steps.extend_from_slice(rule_background);

      if scenario.examples.is_empty() {
        // Per the Gherkin specification, a Scenario Outline with no Examples
        // blocks produces zero pickles (skip instead of emitting an unexpanded template).
        if is_scenario_outline_keyword(&scenario.keyword) {
          continue;
        }
        let mut steps = steps;
        steps.extend(scenario.steps.iter().map(|s| gherkin_step_to_scenario_step(parsed, s)));
        let mut source = self.source(rule, scenario);
        source.tags = base_tag_refs;
        out.push(ScenarioExecution {
          feature_name: feature.name.clone(),
          feature_path: parsed.path.clone(),
          name: scenario.name.clone(),
          describe_path: describe_prefix.clone(),
          tags: base_tags,
          steps,
          location: format!("{}:{}", parsed.path.display(), scenario.position.line),
          example_values: None,
          source,
        });
        continue;
      }

      // A Scenario Outline is a describe named for the outline, with one
      // test per Examples row (`playwright-bdd`'s `renderScenarioOutline`).
      let mut describe = describe_prefix.clone();
      describe.push(scenario.name.clone());
      let mut titles = ExamplesTitle::new(parsed, &scenario.name, self.options.examples_title_format.as_deref());

      for example in &scenario.examples {
        let Some(table) = &example.table else { continue };
        if table.rows.len() < 2 {
          continue;
        }
        let example_tags = extract_tags(&example.tags);
        let example_tag_refs = parsed.tag_lines(example.position.line, &example.tags);
        let row_lines = parsed.table_row_lines(table.position.line, table.rows.len());
        let headers = &table.rows[0];
        let title_template = titles.template(example, headers);

        for (row_idx, row) in table.rows[1..].iter().enumerate() {
          let mut values: FxHashMap<String, String> = FxHashMap::default();
          for (i, header) in headers.iter().enumerate() {
            if let Some(value) = row.get(i) {
              values.insert(header.clone(), value.clone());
            }
          }

          let mut row_steps = steps.clone();
          row_steps.extend(scenario.steps.iter().map(|s| {
            let mut step = gherkin_step_to_scenario_step(parsed, s);
            substitute_step_placeholders(&mut step, &values);
            step
          }));

          let row_line = row_lines.get(row_idx + 1).copied().unwrap_or(scenario.position.line);
          let mut source = self.source(rule, scenario);
          source.scenario_line = row_line;
          source.tags = base_tag_refs
            .iter()
            .cloned()
            .chain(example_tag_refs.iter().cloned())
            .collect();

          out.push(ScenarioExecution {
            feature_name: feature.name.clone(),
            feature_path: parsed.path.clone(),
            name: titles.build_with_template(&title_template, headers, row),
            describe_path: describe.clone(),
            tags: base_tags.iter().cloned().chain(example_tags.iter().cloned()).collect(),
            steps: row_steps,
            location: format!("{}:{}", parsed.path.display(), row_line),
            example_values: Some(values),
            source,
          });
        }
      }
    }
  }
}

/// Whether `keyword` is a Gherkin `Scenario Outline` / `Scenario Template` keyword
/// (including localized i18n keywords).
fn is_scenario_outline_keyword(keyword: &str) -> bool {
  let kw = keyword.trim();
  matches!(
    kw,
    "Scenario Outline"
      | "Scenario Template"
      | "Plan du scénario"
      | "Plan du Scénario"
      | "Szenariogrundriss"
      | "Szenarien"
      | "Esquema del escenario"
      | "Esquema de escenario"
      | "Esquema do Cenário"
      | "Esquema do Cenario"
      | "Delineação do Cenário"
      | "Delineacao do Cenario"
      | "Schema dello scenario"
      | "Scenariovoorbeeld"
      | "Abstract Scenario"
      | "Szablon scenariusza"
      | "Структура сценария"
      | "シナリオアウトライン"
      | "シナリオテンプレート"
      | "テンプレ"
      | "シナリオテンプレ"
      | "场景大纲"
      | "剧本大纲"
      | "場景大綱"
      | "劇本大綱"
      | "시나리오 개요"
      | "مخطط السيناريو"
  )
}

fn description(text: Option<&str>) -> String {
  text.map_or_default(|d| d.trim_end().to_string())
}

fn gherkin_step_to_scenario_step(parsed: &ParsedFeature, step: &gherkin::Step) -> ScenarioStep {
  let (docstring, docstring_media_type, docstring_line) = match &step.docstring {
    Some(raw) => {
      let (content, media_type, line) = parsed.extract_docstring(step.position.line, raw);
      (Some(content), media_type, line)
    },
    None => (None, None, 0),
  };
  ScenarioStep {
    keyword: step.keyword.clone(),
    text: step.value.clone(),
    table: step.table.as_ref().map(crate::feature::table_to_vec),
    docstring,
    docstring_media_type,
    line: step.position.line,
    docstring_line,
  }
}

fn substitute_step_placeholders(step: &mut ScenarioStep, values: &FxHashMap<String, String>) {
  step.text = substitute_placeholders(&step.text, values);
  if let Some(table) = &mut step.table {
    for row in table.iter_mut() {
      for cell in row.iter_mut() {
        *cell = substitute_placeholders(cell, values);
      }
    }
  }
  if let Some(ds) = &mut step.docstring {
    *ds = substitute_placeholders(ds, values);
  }
}

fn substitute_placeholders(text: &str, values: &FxHashMap<String, String>) -> String {
  if !text.contains('<') || values.is_empty() {
    return text.to_string();
  }
  fill_template(text, values)
}

// ── Scenario result types ──

/// Status of a single step execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum StepStatus {
  Passed,
  Failed,
  Skipped,
  Undefined,
  Pending,
}

/// Status of a scenario execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ScenarioStatus {
  Passed,
  Failed,
  Skipped,
  Undefined,
  Pending,
}

/// Result of executing a single step.
#[derive(Debug, Clone, serde::Serialize)]
pub struct StepResult {
  pub keyword: String,
  pub text: String,
  pub status: StepStatus,
  pub duration: Duration,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  #[serde(skip)]
  pub origin: FailureOrigin,
}

/// Where a step failed, beside the text of its error.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FailureOrigin {
  /// A stack frame: the step definition's line, or the step's own in the
  /// feature file.
  pub location: Option<String>,
  /// The page's accessibility tree where an `expect` failed.
  pub error_context: Option<String>,
}

impl FailureOrigin {
  /// The test failure of a scenario that failed here with `message`.
  #[must_use]
  pub fn failure(self, message: String) -> ferridriver_test::TestFailure {
    ferridriver_test::TestFailure {
      message,
      stack: self.location,
      diff: None,
      screenshot: None,
      error_context: self.error_context,
    }
  }
}

/// Result of executing an entire scenario.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ScenarioResult {
  pub feature_name: String,
  pub feature_path: String,
  pub scenario_name: String,
  pub status: ScenarioStatus,
  pub steps: Vec<StepResult>,
  pub duration: Duration,
  pub attempt: u32,
  pub tags: Vec<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  /// Of the step that failed the scenario.
  #[serde(skip)]
  pub origin: FailureOrigin,
  #[serde(skip)]
  pub failure_screenshot: Option<Vec<u8>>,
}

impl ScenarioResult {
  /// Whether this scenario should be retried.
  #[must_use]
  pub fn should_retry(&self, max_retries: u32) -> bool {
    self.status == ScenarioStatus::Failed && self.attempt < max_retries
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::feature::FeatureSet;

  #[test]
  fn docstring_extracts_media_type_dedents_cleanly_and_records_line() {
    let source = "\
Feature: DocStrings
  Scenario: JSON and XML payloads
    Given a JSON payload:
      # comment before fence
      \"\"\"json
      {
        \"hello\": \"world\"
      }
      \"\"\"
    When an XML payload:
      ```xml
      <root>
        <item/>
      </root>
      ```
    Then a plain payload:
      \"\"\"
      line one
        indented two
      \"\"\"
";
    let set = FeatureSet::parse_text(source).unwrap();
    let scenarios = expand_feature(&set.features[0]);
    assert_eq!(scenarios.len(), 1);
    let steps = &scenarios[0].steps;
    assert_eq!(steps.len(), 3);

    // JSON docstring
    assert_eq!(steps[0].docstring_media_type.as_deref(), Some("json"));
    assert_eq!(steps[0].docstring.as_deref(), Some("{\n  \"hello\": \"world\"\n}"));
    assert_eq!(steps[0].docstring_line, 5);
    let args = steps[0].cucumber_arguments();
    assert_eq!(args[0]["content_type"], "json");
    assert_eq!(args[0]["line"], 5);
    assert_eq!(args[0]["content"], "{\n  \"hello\": \"world\"\n}");

    // XML docstring with backtick fence
    assert_eq!(steps[1].docstring_media_type.as_deref(), Some("xml"));
    assert_eq!(steps[1].docstring.as_deref(), Some("<root>\n  <item/>\n</root>"));
    assert_eq!(steps[1].docstring_line, 11);
    assert_eq!(steps[1].cucumber_arguments()[0]["content_type"], "xml");

    // Plain docstring has no content_type key
    assert_eq!(steps[2].docstring_media_type, None);
    assert_eq!(steps[2].docstring.as_deref(), Some("line one\n  indented two"));
    assert!(steps[2].cucumber_arguments()[0].get("content_type").is_none());
  }

  #[test]
  fn substitute_placeholders_is_single_pass_and_non_cascading() {
    let mut values = FxHashMap::default();
    values.insert("a".to_string(), "<b>".to_string());
    values.insert("b".to_string(), "EXPLODED".to_string());

    // Regardless of FxHashMap iteration order, <a> must NOT be re-substituted into EXPLODED.
    assert_eq!(
      substitute_placeholders("first=<a> second=<b>", &values),
      "first=<b> second=EXPLODED"
    );
    // Unmatched angle brackets and expressions with '<' before placeholders are preserved.
    assert_eq!(substitute_placeholders("x < y and <a>", &values), "x < y and <b>");
    // Fast path with no '<'
    assert_eq!(substitute_placeholders("plain text", &values), "plain text");
  }

  #[test]
  fn scenario_outline_with_zero_examples_is_skipped() {
    let source = "\
Feature: Empty outline
  Scenario Outline: No examples here
    Given I have <count> items

  Scenario: Concrete scenario
    Given I have 1 item
";
    let set = FeatureSet::parse_text(source).unwrap();
    let scenarios = expand_feature(&set.features[0]);
    assert_eq!(scenarios.len(), 1);
    assert_eq!(scenarios[0].name, "Concrete scenario");
  }

  #[test]
  fn french_scenario_outline_with_zero_examples_is_skipped() {
    let source = "\
Fonctionnalité: Plan vide
  Plan du scénario: Sans table
    Soit <n> pommes

  Scénario: Actif
    Soit 1 pomme
";
    let set = FeatureSet::parse_text_with_language(source, Some("fr")).unwrap();
    let scenarios = expand_feature(&set.features[0]);
    assert_eq!(scenarios.len(), 1);
    assert_eq!(scenarios[0].name, "Actif");
  }
}
