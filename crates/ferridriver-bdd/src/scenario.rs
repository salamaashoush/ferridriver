//! Scenario execution model: expansion, variable interpolation, results.

use std::path::PathBuf;
use std::time::Duration;

use rustc_hash::FxHashMap;

use crate::data_table::DataTable;
use crate::feature::{ParsedFeature, SourceTag};
use crate::gherkin::{self, Child, Id, Ids, KeywordType, Location, Tag};

/// A concrete scenario ready for execution (after Outline expansion), which
/// Cucumber calls a pickle.
#[derive(Debug, Clone, Default)]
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
  pub id: Id,
  /// The scenario in the file, and the row of its examples.
  pub ast_node_ids: Vec<Id>,
  /// Where the scenario is, or the row.
  pub position: Location,
  /// The name as written, with the values of the row.
  pub pickle_name: String,
  /// The tags in the file, in the order of `tags`.
  pub tag_ids: Vec<Id>,
  pub language: String,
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
  /// The id of the scenario among the run's documents.
  pub pickle_id: String,
  /// Every tag on this scenario, with the line it was written on —
  /// Cucumber's pickle tags: feature, rule, scenario and Examples.
  pub tags: Vec<SourceTag>,
}

/// A step within a scenario, extracted from the Gherkin AST.
#[derive(Debug, Clone, Default)]
pub struct ScenarioStep {
  /// Keyword (Given, When, Then, And, But).
  pub keyword: String,
  /// Step text body (after keyword).
  pub text: String,
  /// What the keyword begins, that of the step before it for an `And`.
  /// `None` where nothing says.
  pub kind: Option<KeywordType>,
  /// Optional data table.
  pub table: Option<DataTable>,
  pub docstring: Option<StepDocString>,
  /// It is written before the doc string.
  pub table_first: bool,
  /// Line number in the feature file.
  pub line: usize,
  pub id: Id,
  /// The step in the file, and the row of the examples.
  pub ast_node_ids: Vec<Id>,
}

/// The doc string of a step.
#[derive(Debug, Clone, Default)]
pub struct StepDocString {
  pub content: String,
  /// What its opening fence calls it, such as `json`.
  pub media_type: Option<String>,
  /// The line of that fence.
  pub line: usize,
}

impl ScenarioStep {
  /// Cucumber's `step.arguments`: a data table as `{rows:[{cells}]}`, a
  /// docstring as `{content, line[, content_type]}`, and an empty list for a bare step.
  #[must_use]
  pub fn cucumber_arguments(&self) -> serde_json::Value {
    let table = self.table.as_ref().map(|table| {
      let rows = table.raw().iter().map(|row| serde_json::json!({ "cells": row }));
      serde_json::json!({ "rows": rows.collect::<Vec<_>>() })
    });
    let docstring = self.docstring.as_ref().map(|docstring| {
      let mut argument = serde_json::json!({ "content": docstring.content, "line": docstring.line });
      if let Some(media_type) = &docstring.media_type {
        argument["content_type"] = serde_json::json!(media_type);
      }
      argument
    });
    let both = if self.table_first {
      [table, docstring]
    } else {
      [docstring, table]
    };
    both.into_iter().flatten().collect()
  }

  /// This step as Cucumber Messages have it in a pickle.
  fn message(&self) -> serde_json::Value {
    let mut step = serde_json::json!({
      "id": self.id,
      "astNodeIds": self.ast_node_ids,
      "text": self.text,
    });
    if let Some(kind) = self.kind {
      step["type"] = serde_json::json!(kind);
    }
    let both = self.table.is_some() && self.docstring.is_some();
    let mut argument = serde_json::Map::new();
    if let Some(docstring) = &self.docstring {
      let mut message = serde_json::json!({ "content": docstring.content });
      if let Some(media_type) = &docstring.media_type {
        message["mediaType"] = serde_json::json!(media_type);
      }
      if both {
        message["argumentIndex"] = serde_json::json!(if self.table_first { 2 } else { 1 });
      }
      argument.insert("docString".into(), message);
    }
    if let Some(table) = &self.table {
      let cell = |value: &String| serde_json::json!({ "value": value });
      let row = |row: &Vec<String>| serde_json::json!({ "cells": row.iter().map(cell).collect::<Vec<_>>() });
      let mut message = serde_json::json!({ "rows": table.raw().iter().map(row).collect::<Vec<_>>() });
      if both {
        message["argumentIndex"] = serde_json::json!(if self.table_first { 1 } else { 2 });
      }
      argument.insert("dataTable".into(), message);
    }
    if !argument.is_empty() {
      step["argument"] = serde_json::Value::Object(argument);
    }
    step
  }
}

impl ScenarioExecution {
  /// This scenario as the `pickle` of Cucumber Messages.
  #[must_use]
  pub fn pickle(&self, uri: &str) -> serde_json::Value {
    let tag = |(name, id): (&String, &Id)| serde_json::json!({ "name": name, "astNodeId": id });
    serde_json::json!({
      "id": self.id,
      "uri": uri,
      "location": self.position,
      "astNodeIds": self.ast_node_ids,
      "name": self.pickle_name,
      "language": self.language,
      "tags": self.tags.iter().zip(&self.tag_ids).map(tag).collect::<Vec<_>>(),
      "steps": self.steps.iter().map(ScenarioStep::message).collect::<Vec<_>>(),
    })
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
    if names_a_column(&examples.name, headers) {
      return examples.name.clone();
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
    let first_tag = examples.tags.first().map(|tag| tag.location.line);
    let mut below = [Some(examples.location.line), first_tag].into_iter().flatten();
    below.find_map(|line| {
      let comment = self.parsed.comment_at(line.checked_sub(1)?)?;
      Some(comment.strip_prefix("# title-format:")?.trim().to_string())
    })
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

/// Expand a parsed feature into concrete scenarios, after Cucumber's
/// `pickles/compile.ts`.
///
/// - Background steps are prepended to every scenario that has steps, a
///   Rule's own Background after the feature's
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
  let mut expansion = Expansion {
    parsed,
    options,
    ids: parsed.ids.clone(),
    scenarios: Vec::new(),
  };
  let around = Around {
    rule: None,
    tags: parsed.feature.tags.iter().collect(),
    background: Vec::new(),
  };
  expansion.children(&parsed.feature.children, around);
  let mut scenarios = expansion.scenarios;
  if let Some(expr) = &options.tag_filter {
    crate::filter::filter_scenarios(&mut scenarios, expr);
  }
  scenarios
}

/// What a scenario takes from the feature and the rule it is in.
#[derive(Clone)]
struct Around<'a> {
  rule: Option<&'a gherkin::Rule>,
  tags: Vec<&'a Tag>,
  background: Vec<&'a gherkin::Step>,
}

struct Expansion<'a> {
  parsed: &'a ParsedFeature,
  options: &'a ExpandOptions,
  ids: Ids,
  scenarios: Vec<ScenarioExecution>,
}

/// One row of the examples, with the columns it has values for.
struct Row<'a> {
  values: FxHashMap<String, String>,
  row: &'a gherkin::TableRow,
}

impl<'a> Expansion<'a> {
  fn children(&mut self, children: &'a [Child], mut around: Around<'a>) {
    for child in children {
      match child {
        Child::Background(background) => around.background.extend(&background.steps),
        Child::Scenario(scenario) if scenario.examples.is_empty() => {
          let describe = around.rule.map(|rule| rule.name.clone()).into_iter().collect();
          let tags: Vec<&Tag> = around.tags.iter().copied().chain(&scenario.tags).collect();
          let expanded = self.scenario(scenario, &around, describe, &tags, scenario.name.clone(), None);
          self.scenarios.push(expanded);
        },
        Child::Scenario(scenario) => self.outline(scenario, &around),
        Child::Rule(rule) => {
          let mut around = around.clone();
          around.rule = Some(rule);
          around.tags.extend(&rule.tags);
          self.children(&rule.children, around);
        },
      }
    }
  }

  /// A Scenario Outline is a describe named for the outline, with one
  /// test per Examples row (`playwright-bdd`'s `renderScenarioOutline`).
  fn outline(&mut self, scenario: &'a gherkin::Scenario, around: &Around<'a>) {
    let rule = around.rule.map(|rule| rule.name.clone());
    let describe: Vec<String> = rule.into_iter().chain([scenario.name.clone()]).collect();
    let mut titles = ExamplesTitle::new(
      self.parsed,
      &scenario.name,
      self.options.examples_title_format.as_deref(),
    );
    for examples in &scenario.examples {
      let Some(header) = &examples.table_header else {
        continue;
      };
      let headers: Vec<String> = header.values().map(str::to_string).collect();
      let template = titles.template(examples, &headers);
      let tags: Vec<&Tag> = around
        .tags
        .iter()
        .copied()
        .chain(&scenario.tags)
        .chain(&examples.tags)
        .collect();
      for row in &examples.table_body {
        let cells: Vec<String> = row.values().map(str::to_string).collect();
        let title = titles.build_with_template(&template, &headers, &cells);
        let row = Row {
          // From the right, so that the first of two columns of a name stands.
          values: headers.iter().cloned().zip(cells).rev().collect(),
          row,
        };
        let expanded = self.scenario(scenario, around, describe.clone(), &tags, title, Some(row));
        self.scenarios.push(expanded);
      }
    }
  }

  fn scenario(
    &mut self,
    scenario: &gherkin::Scenario,
    around: &Around<'_>,
    describe_path: Vec<String>,
    tags: &[&Tag],
    name: String,
    row: Option<Row<'_>>,
  ) -> ScenarioExecution {
    let background = if scenario.steps.is_empty() {
      &[][..]
    } else {
      &around.background
    };
    let mut kind = None;
    let mut steps: Vec<ScenarioStep> = Vec::with_capacity(background.len() + scenario.steps.len());
    // A background knows nothing of the examples.
    steps.extend(background.iter().map(|step| self.step(step, None, &mut kind)));
    steps.extend(
      scenario
        .steps
        .iter()
        .map(|step| self.step(step, row.as_ref(), &mut kind)),
    );

    let id = self.ids.take();
    let feature = &self.parsed.feature;
    let position = row.as_ref().map_or(scenario.location, |row| row.row.location);
    let source = ScenarioSource {
      feature_keyword: feature.keyword.clone(),
      feature_name: feature.name.clone(),
      feature_description: feature.description.clone(),
      feature_line: feature.location.line,
      feature_tags: feature.tags.iter().map(SourceTag::from).collect(),
      rule_name: around.rule.map(|rule| rule.name.clone()),
      scenario_keyword: scenario.keyword.clone(),
      scenario_description: scenario.description.clone(),
      scenario_line: position.line,
      pickle_id: id.to_string(),
      tags: tags.iter().copied().map(SourceTag::from).collect(),
    };
    ScenarioExecution {
      feature_name: feature.name.clone(),
      feature_path: self.parsed.path.clone(),
      name,
      describe_path,
      tags: tags.iter().map(|tag| tag.name.clone()).collect(),
      steps,
      location: format!("{}:{}", self.parsed.path.display(), position.line),
      source,
      id,
      ast_node_ids: std::iter::once(scenario.id)
        .chain(row.as_ref().map(|row| row.row.id))
        .collect(),
      position,
      pickle_name: match &row {
        Some(row) => substitute_placeholders(&scenario.name, &row.values),
        None => scenario.name.clone(),
      },
      tag_ids: tags.iter().map(|tag| tag.id).collect(),
      language: feature.language.clone(),
      example_values: row.map(|row| row.values),
    }
  }

  fn step(&mut self, step: &gherkin::Step, row: Option<&Row<'_>>, kind: &mut Option<KeywordType>) -> ScenarioStep {
    if step.keyword_type != KeywordType::Conjunction {
      *kind = Some(step.keyword_type);
    }
    let table = step.data_table.as_ref().map(|table| {
      let rows = table.rows.iter().map(|row| row.values().map(str::to_string).collect());
      DataTable::new(rows.collect())
    });
    let docstring = step.doc_string.as_ref().map(|docstring| StepDocString {
      content: docstring.content.clone(),
      media_type: docstring.media_type.clone(),
      line: docstring.location.line,
    });
    let table_line = step.data_table.as_ref().map(|table| table.location.line);
    let mut expanded = ScenarioStep {
      keyword: step.keyword.clone(),
      text: step.text.clone(),
      kind: Some(kind.unwrap_or(KeywordType::Unknown)),
      table_first: table_line.is_some_and(|line| docstring.as_ref().is_none_or(|docstring| line < docstring.line)),
      table,
      docstring,
      line: step.location.line,
      id: self.ids.take(),
      ast_node_ids: std::iter::once(step.id).chain(row.map(|row| row.row.id)).collect(),
    };
    if let Some(row) = row {
      substitute_step_placeholders(&mut expanded, &row.values);
    }
    expanded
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
  if let Some(docstring) = &mut step.docstring {
    docstring.content = substitute_placeholders(&docstring.content, values);
    if let Some(media_type) = &mut docstring.media_type {
      *media_type = substitute_placeholders(media_type, values);
    }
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
  /// More than one definition matches it.
  Ambiguous,
  Pending,
}

impl StepStatus {
  /// What Cucumber Messages call it.
  #[must_use]
  pub const fn message(self) -> &'static str {
    match self {
      Self::Passed => "PASSED",
      Self::Failed => "FAILED",
      Self::Skipped => "SKIPPED",
      Self::Undefined => "UNDEFINED",
      Self::Ambiguous => "AMBIGUOUS",
      Self::Pending => "PENDING",
    }
  }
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
    assert_eq!(steps[0].docstring.as_ref().unwrap().media_type.as_deref(), Some("json"));
    assert_eq!(
      steps[0].docstring.as_ref().unwrap().content,
      "{\n  \"hello\": \"world\"\n}"
    );
    assert_eq!(steps[0].docstring.as_ref().unwrap().line, 5);
    let args = steps[0].cucumber_arguments();
    assert_eq!(args[0]["content_type"], "json");
    assert_eq!(args[0]["line"], 5);
    assert_eq!(args[0]["content"], "{\n  \"hello\": \"world\"\n}");

    // XML docstring with backtick fence
    assert_eq!(steps[1].docstring.as_ref().unwrap().media_type.as_deref(), Some("xml"));
    assert_eq!(
      steps[1].docstring.as_ref().unwrap().content,
      "<root>\n  <item/>\n</root>"
    );
    assert_eq!(steps[1].docstring.as_ref().unwrap().line, 11);
    assert_eq!(steps[1].cucumber_arguments()[0]["content_type"], "xml");

    // Plain docstring has no content_type key
    assert_eq!(steps[2].docstring.as_ref().unwrap().media_type, None);
    assert_eq!(steps[2].docstring.as_ref().unwrap().content, "line one\n  indented two");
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
  fn an_outline_without_examples_is_a_scenario_as_it_is_written() {
    // As in Cucumber, which runs it: its steps then fail for the
    // placeholders, where leaving it out would hide it.
    let source = "\
Feature: Empty outline
  Scenario Outline: No examples here
    Given I have <count> items

  Scenario Outline: Nor here
    Given I have <count> items
    Examples:
";
    let set = FeatureSet::parse_text(source).unwrap();
    let scenarios = expand_feature(&set.features[0]);
    assert_eq!(scenarios.len(), 1);
    assert_eq!(scenarios[0].steps[0].text, "I have <count> items");
  }
}
