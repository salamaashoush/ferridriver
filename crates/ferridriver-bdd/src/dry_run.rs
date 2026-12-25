//! `--dry-run` and `--list`: match every step against the registry without
//! running any of them.
//!
//! A dry-run scenario is a test like any other, scheduled by the same
//! runner and reported by the same reporters, but its body only reports
//! each step: a matched step as skipped, an undefined one as pending (or a
//! failure under `--strict`), an ambiguous one as a failure. It requests no
//! browser fixture and its feature runs no hooks, so nothing launches.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use ferridriver_test::config::TestConfig;
use ferridriver_test::listing::StepIssue;
use ferridriver_test::model::{
  ExpectedStatus, StepCategory, StepLocation, SuiteScope, TestCase, TestFailure, TestFn, TestId, TestInfo, TestPlan,
  TestSuite,
};

use crate::feature::FeatureSet;
use crate::registry::StepRegistry;
use crate::scenario::{self, ScenarioExecution};
use crate::snippet::SnippetStyle;
use crate::step::MatchError;

/// The undefined and ambiguous steps of every scenario a dry run covers,
/// keyed by the scenario's id before anchoring (see [`issue_key`]).
pub type StepIssues = FxHashMap<TestId, Vec<StepIssue>>;

/// The key a test's issues are filed under: its id without the parts a
/// plan adds later (the anchored path, the `repeatEach` index).
#[must_use]
pub fn issue_key(id: &TestId) -> TestId {
  TestId {
    root_path: None,
    repeat_each_index: 0,
    ..id.clone()
  }
}

/// Every step of `scenario` no definition matches, or several do.
///
/// `interpolate` substitutes the outline row's `$name` values first, as the
/// Rust step executor does before matching; the JS executor matches the
/// text as written. Uses [`SnippetStyle::Rust`] for undefined-step snippets.
#[must_use]
pub fn check_scenario(registry: &StepRegistry, scenario: &ScenarioExecution, interpolate: bool) -> Vec<StepIssue> {
  check_scenario_with_style(registry, scenario, interpolate, SnippetStyle::Rust)
}

/// Like [`check_scenario`], generating undefined-step snippets in the requested
/// [`SnippetStyle`] and resolving `And`/`But`/`*` from the preceding step's keyword.
#[must_use]
pub fn check_scenario_with_style(
  registry: &StepRegistry,
  scenario: &ScenarioExecution,
  interpolate: bool,
  style: SnippetStyle,
) -> Vec<StepIssue> {
  let mut prev_keyword: Option<&str> = None;
  let mut issues = Vec::new();
  for step in &scenario.steps {
    let kw = step.keyword.trim();
    if matches!(kw, "Given" | "When" | "Then") {
      prev_keyword = Some(kw);
    }
    let text = if interpolate {
      substitute(&step.text, scenario.example_values.as_ref())
    } else {
      step.text.clone()
    };
    let (kind, message) = match registry.find_match(&text) {
      Ok(_) => continue,
      Err(MatchError::Undefined { text, suggestions }) => (
        "undefined",
        crate::translate::undefined_step_message_with_style(step, prev_keyword, &text, &suggestions, style),
      ),
      Err(MatchError::Ambiguous {
        text,
        matches,
        expressions,
      }) => (
        "ambiguous",
        crate::translate::ambiguous_step_message(&text, &matches, &expressions),
      ),
      Err(e @ MatchError::ParamParse { .. }) => ("param_parse", e.to_string()),
    };
    issues.push(StepIssue {
      kind: kind.to_string(),
      keyword: step.keyword.clone(),
      text,
      line: step.line,
      message,
    });
  }
  issues
}

/// `$name` replaced by the row's value, the subset of
/// `BrowserWorld::interpolate` a scenario's own data decides.
fn substitute(text: &str, values: Option<&FxHashMap<String, String>>) -> String {
  let Some(values) = values.filter(|v| !v.is_empty()) else {
    return text.to_string();
  };
  let mut out = String::with_capacity(text.len());
  let mut chars = text.chars().peekable();
  while let Some(c) = chars.next() {
    if c != '$' {
      out.push(c);
      continue;
    }
    if chars.peek() == Some(&'$') {
      chars.next();
      out.push('$');
      continue;
    }
    let mut name = String::new();
    while let Some(&next) = chars.peek() {
      if next.is_alphanumeric() || next == '_' {
        name.push(next);
        chars.next();
      } else {
        break;
      }
    }
    if let Some(value) = values.get(&name) {
      out.push_str(value);
    } else {
      out.push('$');
      out.push_str(&name);
    }
  }
  out
}

/// The dry-run plan of `feature_set`: the same suites, ids, annotations
/// and serial modes a run would have, with bodies that only report steps.
/// Uses [`SnippetStyle::Rust`] for undefined-step snippets.
#[must_use]
pub fn translate(
  feature_set: &FeatureSet,
  registry: &StepRegistry,
  config: &TestConfig,
  options: &scenario::ExpandOptions,
  interpolate: bool,
) -> (TestPlan, StepIssues) {
  translate_with_style(feature_set, registry, config, options, interpolate, SnippetStyle::Rust)
}

/// Like [`translate`], using the requested [`SnippetStyle`] for undefined-step snippets.
#[must_use]
pub fn translate_with_style(
  feature_set: &FeatureSet,
  registry: &StepRegistry,
  config: &TestConfig,
  options: &scenario::ExpandOptions,
  interpolate: bool,
  style: SnippetStyle,
) -> (TestPlan, StepIssues) {
  let mut suites = Vec::new();
  let mut issues = StepIssues::default();
  for feature in &feature_set.features {
    let scenarios = scenario::expand_feature_with(feature, options);
    if scenarios.is_empty() {
      continue;
    }
    let mode = crate::translate::suite_mode_from_tags(scenarios.iter().flat_map(|s| s.tags.iter().map(String::as_str)));
    let mut tests = Vec::with_capacity(scenarios.len());
    for scenario in scenarios {
      let id = crate::translate::scenario_id(&scenario, crate::translate::scenario_line(&scenario));
      let found = check_scenario_with_style(registry, &scenario, interpolate, style);
      if !found.is_empty() {
        issues.insert(issue_key(&id), found.clone());
      }
      tests.push(TestCase {
        option_fixtures: None,
        annotations: crate::translate::scenario_annotations(&scenario),
        use_options: crate::translate::scenario_use_options(&scenario),
        metadata: serde_json::to_value(&scenario.source).ok(),
        timeout: crate::translate::scenario_timeout(&scenario),
        retries: crate::translate::scenario_retries(&scenario).map(Into::into),
        id,
        prepare: None,
        test_fn: dry_run_fn(Arc::new(scenario), Arc::from(found), config.strict),
        fixture_requests: vec!["test_info".to_string()],
        expected_status: ExpectedStatus::Pass,
      });
    }
    suites.push(TestSuite {
      name: feature.feature.name.clone(),
      file: feature.path.display().to_string(),
      tests,
      annotations: Vec::new(),
      scope: Arc::new(SuiteScope {
        key: feature.path.display().to_string(),
        label: feature.feature.name.clone(),
        mode,
        ..SuiteScope::default()
      }),
    });
  }
  let total_tests = suites.iter().map(|s| s.tests.len()).sum();
  (
    TestPlan {
      documents: std::sync::Arc::default(),
      repetitions_expanded: false,
      suites,
      total_tests,
      shard: None,
      fully_parallel: config.fully_parallel,
    },
    issues,
  )
}

/// A body that reports `scenario`'s steps and runs none: matched steps as
/// skipped, the first problem as pending (undefined, not strict) or a
/// failure, and every step after a failure as skipped.
fn dry_run_fn(scenario: Arc<ScenarioExecution>, issues: Arc<[StepIssue]>, strict: bool) -> TestFn {
  Arc::new(move |pool| {
    let scenario = Arc::clone(&scenario);
    let issues = Arc::clone(&issues);
    Box::pin(async move {
      let test_info: Arc<TestInfo> = pool
        .get("test_info")
        .await
        .map_err(|e| TestFailure::wrap("fixture 'test_info' failed", &e))?;
      let feature_path = scenario.feature_path.display().to_string();
      let mut failure: Option<String> = None;
      for step in &scenario.steps {
        let title = format!("{}{}", step.keyword, step.text);
        let location = StepLocation::new(feature_path.clone(), u32::try_from(step.line).unwrap_or(0));
        let mut handle = test_info
          .begin_step_at(&title, StepCategory::TestStep, Some(location))
          .await;
        handle.metadata = Some(serde_json::json!({
          "bdd_keyword": step.keyword.trim(),
          "bdd_text": step.text,
          "bdd_line": step.line,
          "bdd_dry_run": true,
        }));
        let issue = issues.iter().find(|issue| issue.line == step.line);
        match issue {
          _ if failure.is_some() => handle.skip(Some("skipped due to previous failure".into())),
          Some(issue) if issue.kind == "undefined" && !strict => handle.pending(Some(issue.message.clone())),
          Some(issue) => {
            handle.end(Some(issue.message.clone()));
            failure = Some(issue.message.clone());
          },
          None => handle.skip(None),
        }
      }
      match failure {
        Some(message) => Err(TestFailure::msg(message)),
        None => Ok(()),
      }
    })
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn row_values_replace_their_names_only() {
    let values: FxHashMap<String, String> = [("user".to_string(), "sashoush".to_string())].into_iter().collect();
    assert_eq!(
      substitute("$user signs in with $password and $$5", Some(&values)),
      "sashoush signs in with $password and $5"
    );
    assert_eq!(substitute("$user", None), "$user");
  }

  #[test]
  fn dry_run_respects_snippet_style_prev_keyword_and_special_tags() {
    let source = "\
@mode:serial
Feature: Special
  @retries:3 @timeout:5000
  Scenario: Missing steps
    When I click \"submit\"
    And I see 2 items
";
    let set = FeatureSet::parse_text(source).unwrap();
    let reg = StepRegistry::empty();
    let cfg = TestConfig::default();
    let (plan, issues) = translate_with_style(
      &set,
      &reg,
      &cfg,
      &scenario::ExpandOptions::default(),
      false,
      SnippetStyle::TypeScript,
    );
    assert_eq!(plan.suites.len(), 1);
    assert_eq!(
      plan.suites[0].scope.mode,
      Some(ferridriver_test::model::SuiteMode::Serial)
    );
    assert_eq!(plan.suites[0].tests[0].retries, Some(3.into()));
    assert_eq!(plan.suites[0].tests[0].timeout, Some(std::time::Duration::from_secs(5)));

    let found = issues.values().next().unwrap();
    assert_eq!(found.len(), 2);
    assert!(
      found[0]
        .message
        .contains("When('I click {string}', async function (arg0: string)")
    );
    assert!(
      found[1]
        .message
        .contains("When('I see {int} items', async function (arg0: number)")
    );
  }
}
