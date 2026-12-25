//! Step and tag expressions against the test data of Cucumber's own, which is
//! in `tests/cucumber` (<https://github.com/cucumber/cucumber-expressions> and
//! <https://github.com/cucumber/tag-expressions>).

use std::sync::Arc;

use anyhow::{Result, ensure};
use ferridriver_bdd::filter::TagExpression;
use ferridriver_bdd::registry::StepRegistry;
use ferridriver_bdd::step::{MatchError, StepHandler, StepKind, StepLocation, StepParam};
use serde_json::{Value, json};

const EXPRESSIONS: &str = include_str!("cucumber/expressions.json");
const TAGS: &str = include_str!("cucumber/tags.json");

fn report(wrong: &[String]) -> Result<()> {
  ensure!(wrong.is_empty(), "{} cases:\n{}", wrong.len(), wrong.join("\n"));
  Ok(())
}

fn cases(source: &str, kind: &str) -> Result<Vec<Value>> {
  let mut all: Value = serde_json::from_str(source)?;
  Ok(serde_json::from_value(all[kind].take())?)
}

/// The arguments a step of `expression` gets from `text`, `null` where it does
/// not match.
fn arguments(expression: &str, is_regex: bool, text: &str) -> Result<Value> {
  let mut registry = StepRegistry::empty();
  let handler: StepHandler = Arc::new(|_, _, _, _| Box::pin(async { Ok(()) }));
  let location = StepLocation::new("steps.rs", 1);
  if is_regex {
    registry.register_regex(StepKind::Step, expression, handler, location)?;
  } else {
    registry.register(StepKind::Step, expression, handler, location)?;
  }
  let found = match registry.find_match(text) {
    Ok(found) => found,
    Err(MatchError::Undefined { .. }) => return Ok(Value::Null),
    Err(error) => anyhow::bail!("{error}"),
  };
  let argument = |param: StepParam| match param {
    StepParam::Int(number) => json!(number),
    StepParam::Float(number) => json!(number),
    StepParam::Absent => Value::Null,
    other => json!(other.as_string()),
  };
  Ok(found.params.into_iter().map(argument).collect())
}

#[test]
fn a_step_expression_matches_as_in_cucumber() -> Result<()> {
  let mut wrong = Vec::new();
  for (kind, is_regex) in [("cucumber", false), ("regular", true)] {
    for case in cases(EXPRESSIONS, kind)? {
      let (expression, text) = (&case["expression"], &case["text"]);
      let found = arguments(
        expression.as_str().unwrap_or_default(),
        is_regex,
        text.as_str().unwrap_or_default(),
      );
      let right = match (&found, case["exception"].as_str()) {
        (Err(error), Some(expected)) => error.to_string().contains(expected),
        (Ok(found), None) => *found == case["expected_args"],
        _ => false,
      };
      if !right {
        let name = &case["name"];
        let expected = case.get("exception").unwrap_or_else(|| &case["expected_args"]);
        wrong.push(format!(
          "{name}: {expression} on {text}\n  found    {found:?}\n  expected {expected}"
        ));
      }
    }
  }
  report(&wrong)
}

#[test]
fn a_tag_expression_selects_and_fails_as_in_cucumber() -> Result<()> {
  let mut wrong = Vec::new();
  for case in cases(TAGS, "evaluations")? {
    let expression = case["expression"].as_str().unwrap_or_default();
    for test in case["tests"].as_array().into_iter().flatten() {
      let tags: Vec<String> = serde_json::from_value(test["variables"].clone())?;
      let found = TagExpression::parse(expression).map(|parsed| parsed.matches(&tags));
      if found.as_ref().ok() != test["result"].as_bool().as_ref() {
        wrong.push(format!("`{expression}` on {tags:?}: {found:?}"));
      }
    }
  }
  for case in cases(TAGS, "errors")? {
    let expression = case["expression"].as_str().unwrap_or_default();
    let expected = case["error"].as_str().unwrap_or_default();
    let found = TagExpression::parse(expression).map_err(|error| error.to_string());
    if !found.as_ref().is_err_and(|error| error.contains(expected)) {
      wrong.push(format!("`{expression}`\n  found    {found:?}\n  expected {expected}"));
    }
  }
  for case in cases(TAGS, "parsing")? {
    let expression = case["expression"].as_str().unwrap_or_default();
    let found = TagExpression::parse(expression).map(|parsed| parsed.to_string());
    if found.as_ref().ok().map(String::as_str) != case["formatted"].as_str() {
      wrong.push(format!("`{expression}` reads as {found:?}, not {}", case["formatted"]));
    }
  }
  report(&wrong)
}
