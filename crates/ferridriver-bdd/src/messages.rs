//! What a run says of itself beforehand, as Cucumber Messages: its features,
//! the scenarios made of them, the definitions, and the hooks and steps each
//! scenario consists of. A report adds how those went.

use rustc_hash::FxHashSet;
use serde_json::{Value, json};

use crate::feature::ParsedFeature;
use crate::param_type::CustomParamType;
use crate::registry::StepRegistry;
use crate::scenario::{ScenarioExecution, ScenarioStep};
use crate::snippet::SnippetStyle;
use crate::step::{StepDef, StepLocation};

/// The reports that are made of these, or hand them on.
const READERS: [&str; 4] = ["messages", "ndjson", "cucumber-html", "blob"];

/// Whether a report of this run reads the documents, which are not free.
#[must_use]
pub fn wanted(config: &ferridriver_test::config::TestConfig) -> bool {
  let mut names = config.reporter.iter().map(|reporter| reporter.name.as_str());
  names.any(|name| READERS.contains(&name))
}

/// A hook of a scenario or of the run.
pub struct HookDocument<'a> {
  pub id: String,
  pub kind: &'static str,
  pub name: Option<&'a str>,
  pub tags: Option<String>,
  pub location: Option<(&'a str, u32)>,
}

impl HookDocument<'_> {
  fn message(&self) -> Value {
    let mut hook = json!({ "id": self.id, "type": self.kind });
    if let Some(name) = self.name {
      hook["name"] = json!(name);
    }
    if let Some(tags) = &self.tags {
      hook["tagExpression"] = json!(tags);
    }
    hook["sourceReference"] = match self.location {
      Some((uri, line)) => json!({ "uri": uri, "location": { "line": line } }),
      None => json!({}),
    };
    json!({ "hook": hook })
  }
}

/// The id of a definition, the same wherever it is asked for.
fn definition_id(expression: &str, location: &StepLocation) -> String {
  format!("{location} {expression}")
}

fn definition(def: &StepDef) -> Value {
  let kind = if def.is_regex {
    "REGULAR_EXPRESSION"
  } else {
    "CUCUMBER_EXPRESSION"
  };
  json!({ "stepDefinition": {
    "id": definition_id(&def.expression, &def.location),
    "pattern": { "type": kind, "source": def.expression },
    "sourceReference": { "uri": def.location.file, "location": { "line": def.location.line } },
  } })
}

fn parameter_type(param_type: &CustomParamType) -> Value {
  let whole = std::slice::from_ref(&param_type.regex);
  let regexes = Some(param_type.alternatives.as_slice())
    .filter(|all| !all.is_empty())
    .unwrap_or(whole);
  json!({ "parameterType": {
    "id": format!("parameter-type {}", param_type.name),
    "name": param_type.name,
    "regularExpressions": regexes,
    "preferForRegularExpressionMatch": param_type.prefer_for_regexp_match,
    "useForSnippets": param_type.use_for_snippets,
  } })
}

/// The part of `text` each parameter of `def` took, for a report that sets
/// them off.
fn arguments(def: &StepDef, text: &str) -> Value {
  let Some(captures) = def.regex.captures(text) else {
    return json!([]);
  };
  let argument = |param: &crate::expression::ParamInfo| {
    let mut argument = json!({ "group": { "children": [] } });
    if let Some(name) = param.ty.name() {
      argument["parameterTypeName"] = json!(name);
    }
    if let Some(found) = captures.get(param.group) {
      let start = text
        .get(..found.start())
        .map_or(0, |before| before.encode_utf16().count());
      argument["group"]["start"] = json!(start);
      argument["group"]["value"] = json!(found.as_str());
    }
    argument
  };
  def.param_infos.iter().map(argument).collect()
}

/// How a step without a definition could be given one.
fn suggestion(step: &ScenarioStep, previous: Option<&str>, style: SnippetStyle) -> Value {
  let (table, docstring) = (step.table.is_some(), step.docstring.is_some());
  let keyword = step.keyword.trim();
  let code = crate::snippet::generate_snippet_for_style(keyword, previous, &step.text, table, docstring, style);
  let language = match style {
    SnippetStyle::Rust => "rust",
    SnippetStyle::TypeScript | SnippetStyle::PlaywrightBdd => "typescript",
  };
  json!({ "suggestion": {
    "id": format!("{} suggestion", step.id),
    "pickleStepId": step.id,
    "snippets": [{ "language": language, "code": code }],
  } })
}

/// Collects the documents of a plan.
#[derive(Default)]
pub struct Documents(Vec<Value>);

impl Documents {
  pub fn feature(&mut self, feature: &ParsedFeature, scenarios: &[ScenarioExecution]) {
    let uri = feature.path.display().to_string();
    let media_type = match feature.syntax {
      crate::gherkin::Syntax::Classic => "text/x.cucumber.gherkin+plain",
      crate::gherkin::Syntax::Markdown => "text/x.cucumber.gherkin+markdown",
    };
    self
      .0
      .push(json!({ "source": { "data": &*feature.source, "uri": uri, "mediaType": media_type } }));
    self.0.push(json!({ "gherkinDocument": {
      "uri": uri,
      "feature": feature.feature,
      "comments": feature.comments,
    } }));
    let pickles = scenarios
      .iter()
      .map(|scenario| json!({ "pickle": scenario.pickle(&uri) }));
    self.0.extend(pickles);
  }

  /// The definitions of `registry`, of the built-in ones those `scenarios` use.
  pub fn definitions<'a>(&mut self, registry: &StepRegistry, scenarios: impl Iterator<Item = &'a ScenarioExecution>) {
    let steps = scenarios.flat_map(|scenario| &scenario.steps);
    let used: FxHashSet<*const StepDef> = steps
      .flat_map(|step| registry.definitions_of(&step.text))
      .map(std::ptr::from_ref)
      .collect();
    let told = |def: &&StepDef| def.fixtures.is_some() || used.contains(&std::ptr::from_ref(*def));
    self.0.extend(registry.param_types().iter().map(parameter_type));
    self.0.extend(registry.steps().iter().filter(told).map(definition));
  }

  pub fn hooks<'a>(&mut self, hooks: impl Iterator<Item = HookDocument<'a>>) {
    self.0.extend(hooks.map(|hook| hook.message()));
  }

  /// What `scenario` consists of, with the ids of the hooks around it.
  pub fn test_case(
    &mut self,
    scenario: &ScenarioExecution,
    registry: &StepRegistry,
    before: &[String],
    after: &[String],
    snippets: SnippetStyle,
  ) {
    let id = |at: usize| format!("{} step {at}", scenario.id);
    let mut steps: Vec<Value> = Vec::new();
    for hook in before {
      steps.push(json!({ "id": id(steps.len()), "hookId": hook }));
    }
    let mut previous: Option<&str> = None;
    for step in &scenario.steps {
      let matches = registry.definitions_of(&step.text);
      let ids: Vec<String> = matches
        .iter()
        .map(|def| definition_id(&def.expression, &def.location))
        .collect();
      let arguments = matches
        .iter()
        .map(|def| json!({ "stepMatchArguments": arguments(def, &step.text) }));
      if matches.is_empty() {
        self.0.push(suggestion(step, previous, snippets));
      }
      previous = Some(&step.keyword);
      steps.push(json!({
        "id": id(steps.len()),
        "pickleStepId": step.id,
        "stepDefinitionIds": ids,
        "stepMatchArgumentsLists": arguments.collect::<Vec<_>>(),
      }));
    }
    for hook in after {
      steps.push(json!({ "id": id(steps.len()), "hookId": hook }));
    }
    self.0.push(json!({ "testCase": {
      "id": format!("{} case", scenario.id),
      "pickleId": scenario.id,
      "testSteps": steps,
    } }));
  }

  #[must_use]
  pub fn into_messages(self) -> Vec<Value> {
    self.0
  }
}
