//! Step registry: collects step definitions from inventory + runtime registration.

use std::fmt::Write as _;
use std::sync::OnceLock;

use rustc_hash::FxHashMap;

use crate::expression;
use crate::filter::TagExpression;
use crate::hook::{Hook, HookRegistration, HookRegistry};
use crate::param_type::{CustomParamType, ParameterTypeRegistration, ParameterTypeRegistry};
use crate::step::{MatchError, StepDef, StepHandler, StepLocation, StepMatch, StepParam, StepRegistration};

/// Two-tier acceleration structure for fast step matching:
/// - Tier 1: O(1) exact-literal lookup for parameterless fixed-text expressions.
/// - Tier 2: Single-pass DFA `RegexSet` over all remaining regex/parameterized steps.
struct StepIndex {
  exact: FxHashMap<String, Vec<usize>>,
  regex_set: regex::RegexSet,
  regex_step_indices: Vec<usize>,
  /// The steps no set can hold.
  backtracking: Vec<usize>,
}

impl StepIndex {
  fn build(steps: &[StepDef]) -> Self {
    let mut exact: FxHashMap<String, Vec<usize>> = FxHashMap::default();
    let mut regex_patterns: Vec<&str> = Vec::new();
    let mut regex_step_indices: Vec<usize> = Vec::new();
    let mut backtracking: Vec<usize> = Vec::new();

    for (idx, def) in steps.iter().enumerate() {
      if is_exact_literal_step(def) {
        exact.entry(def.expression.clone()).or_default().push(idx);
      } else if matches!(def.regex, expression::Pattern::Backtracking(_)) {
        backtracking.push(idx);
      } else {
        regex_patterns.push(def.regex.as_str());
        regex_step_indices.push(idx);
      }
    }

    // All patterns are already valid compiled `Regex`es; if `RegexSet::new` ever
    // hits the compiled DFA size limit, fall back to a larger size limit before
    // degrading gracefully to an empty set (checked below).
    let regex_set = regex::RegexSet::new(&regex_patterns).unwrap_or_else(|_| {
      regex::RegexSetBuilder::new(&regex_patterns)
        .size_limit(64 * 1024 * 1024)
        .build()
        .unwrap_or_else(|_| regex::RegexSet::empty())
    });

    Self {
      exact,
      regex_set,
      regex_step_indices,
      backtracking,
    }
  }
}

impl StepIndex {
  /// The steps whose regex may match `text`: all of them where the set was
  /// too large to build.
  fn candidates(&self, text: &str) -> Vec<usize> {
    if self.regex_set.is_empty() {
      return self
        .regex_step_indices
        .iter()
        .chain(&self.backtracking)
        .copied()
        .collect();
    }
    let matches = self.regex_set.matches(text).into_iter();
    matches
      .filter_map(|at| self.regex_step_indices.get(at).copied())
      .chain(self.backtracking.iter().copied())
      .collect()
  }
}

/// Whether `def` matches exclusively the exact string `def.expression` with zero captures.
fn is_exact_literal_step(def: &StepDef) -> bool {
  if !def.param_infos.is_empty() {
    return false;
  }
  let escaped = regex::escape(&def.expression);
  let pattern = def.regex.as_str();
  pattern.len() == escaped.len() + 2
    && pattern.starts_with('^')
    && pattern.ends_with('$')
    && pattern.get(1..pattern.len() - 1) == Some(escaped.as_str())
}

/// Whether `file` registers steps of this crate's library.
fn is_builtin(file: &str) -> bool {
  let source = file!().strip_suffix("registry.rs");
  source
    .and_then(|source| file.strip_prefix(source))
    .is_some_and(|file| file.starts_with("steps"))
}

/// Central registry of step definitions and hooks.
pub struct StepRegistry {
  steps: Vec<StepDef>,
  hooks: HookRegistry,
  param_types: ParameterTypeRegistry,
  index: OnceLock<StepIndex>,
}

impl StepRegistry {
  /// A registry with nothing in it — no built-in steps, no
  /// inventory-collected Rust registrations, no parameter types beyond
  /// cucumber's own.
  ///
  /// The choice belongs to the host, not to this crate: a suite that
  /// brings its whole step library (a third-party BDD package) wants
  /// only what it registered, because a built-in step whose expression
  /// also matches one of its lines is an Ambiguous failure it cannot
  /// fix from its own source.
  #[must_use]
  pub fn empty() -> Self {
    Self {
      steps: Vec::new(),
      hooks: HookRegistry::new(),
      param_types: ParameterTypeRegistry::new(),
      index: OnceLock::new(),
    }
  }

  /// Every step, hook and parameter type registered in Rust.
  #[must_use]
  pub fn build() -> Self {
    Self::with_builtin_steps(true)
  }

  /// [`Self::build`], with this crate's own steps only when `builtin`.
  #[must_use]
  pub fn with_builtin_steps(builtin: bool) -> Self {
    let mut registry = Self::empty();

    // Collect custom parameter type registrations from inventory.
    for reg in inventory::iter::<ParameterTypeRegistration> {
      let mut pt = CustomParamType::new(reg.name, reg.regex);
      pt.transformer = reg.transformer_factory.map(|f| f());
      if let Err(e) = registry.param_types.register(pt) {
        tracing::error!("failed to register parameter type \"{}\": {}", reg.name, e);
      }
    }

    // Collect step registrations from #[given], #[when], #[then], #[step] macros.
    for reg in inventory::iter::<StepRegistration> {
      if !builtin && is_builtin(reg.file) {
        continue;
      }
      let location = StepLocation::new(reg.file, reg.line);
      if let Err(e) = registry.push_step(
        reg.kind,
        reg.expression,
        reg.is_regex,
        (reg.handler_factory)(),
        location,
        None,
      ) {
        tracing::error!(
          "failed to compile step \"{}\" at {}:{}: {}",
          reg.expression,
          reg.file,
          reg.line,
          e
        );
      }
    }

    // Collect hook registrations from #[before], #[after] macros.
    for reg in inventory::iter::<HookRegistration> {
      let tag_filter = match reg.tag_filter {
        None => None,
        Some(raw) => match TagExpression::parse(raw) {
          Ok(expr) => Some(expr),
          Err(e) => {
            tracing::error!(
              "skipping hook at {}:{} with invalid tag filter \"{}\": {}",
              reg.file,
              reg.line,
              raw,
              e
            );
            continue;
          },
        },
      };

      registry.hooks.register(Hook {
        point: reg.point,
        tag_filter,
        order: reg.order,
        handler: (reg.handler_factory)(),
        location: StepLocation::new(reg.file, reg.line),
      });
    }

    registry
  }

  fn get_or_build_index(&self) -> &StepIndex {
    self.index.get_or_init(|| StepIndex::build(&self.steps))
  }

  /// Register a step definition at runtime (for NAPI/TS step registration).
  pub fn register_step(&mut self, def: StepDef) {
    self.steps.push(def);
    let _ = self.index.take();
  }

  /// Register a step from an expression string and handler.
  ///
  /// # Errors
  ///
  /// When `expr` is not a valid Cucumber expression.
  pub fn register(
    &mut self,
    kind: crate::step::StepKind,
    expr: &str,
    handler: StepHandler,
    location: StepLocation,
  ) -> ferridriver::error::Result<()> {
    self.push_step(kind, expr, false, handler, location, None)
  }

  /// Register a step from a raw regex pattern (not a Cucumber expression).
  /// All capture groups are extracted as string params.
  ///
  /// # Errors
  ///
  /// When `pattern` is not a valid regex.
  pub fn register_regex(
    &mut self,
    kind: crate::step::StepKind,
    pattern: &str,
    handler: StepHandler,
    location: StepLocation,
  ) -> ferridriver::error::Result<()> {
    self.push_step(kind, pattern, true, handler, location, None)
  }

  /// Register a JS step together with the fixture chain its first
  /// parameter resolves from, so a scenario using it sets up exactly
  /// the fixtures its steps name.
  ///
  /// # Errors
  ///
  /// When `pattern` is not a valid regex or Cucumber expression.
  pub fn register_js(
    &mut self,
    kind: crate::step::StepKind,
    pattern: &str,
    is_regex: bool,
    handler: StepHandler,
    location: StepLocation,
    fixtures: crate::step::StepFixtures,
  ) -> ferridriver::error::Result<()> {
    self.push_step(kind, pattern, is_regex, handler, location, Some(fixtures))
  }

  fn push_step(
    &mut self,
    kind: crate::step::StepKind,
    pattern: &str,
    is_regex: bool,
    handler: StepHandler,
    location: StepLocation,
    fixtures: Option<crate::step::StepFixtures>,
  ) -> ferridriver::error::Result<()> {
    let expression::CompiledExpression {
      regex,
      param_types,
      param_infos,
    } = match (is_regex, &fixtures) {
      (false, _) => expression::compile_with_custom(pattern, &self.param_types)?,
      (true, Some(_)) => expression::compile_typed_regex(pattern, &self.param_types)?,
      // A Rust step says itself what it takes a group as.
      (true, None) => expression::compile_regex(pattern)?,
    };
    self.steps.push(StepDef {
      kind,
      expression: pattern.to_string(),
      is_regex,
      regex,
      param_types,
      param_infos,
      handler,
      location,
      fixtures,
    });
    let _ = self.index.take();
    Ok(())
  }

  /// Register a custom parameter type for Cucumber expressions.
  ///
  /// # Errors
  ///
  /// As [`ParameterTypeRegistry::register`](crate::param_type::ParameterTypeRegistry::register).
  pub fn register_param_type(&mut self, param_type: CustomParamType) -> ferridriver::error::Result<()> {
    self.param_types.register(param_type)
  }

  /// Access the hook registry.
  #[must_use]
  pub fn hooks(&self) -> &HookRegistry {
    &self.hooks
  }

  /// Mutable access to the hook registry.
  pub fn hooks_mut(&mut self) -> &mut HookRegistry {
    &mut self.hooks
  }

  /// Find the matching step definition for a given step text.
  ///
  /// Matching is keyword-agnostic per the Cucumber specification:
  /// a Given step definition can match a When step line and vice versa.
  ///
  /// Uses a two-tier index: O(1) exact-literal lookup for fixed-text steps
  /// and a single-pass DFA `RegexSet` for parameterized/regex steps, running
  /// capture extraction only on matched candidates.
  ///
  /// # Errors
  ///
  /// - [`MatchError::Undefined`] when no definition matches.
  /// - [`MatchError::Ambiguous`] when more than one definition matches.
  /// - [`MatchError::ParamParse`] when a definition matched syntactically but
  ///   parameter conversion failed (e.g., integer overflow).
  pub fn find_match(&self, text: &str) -> Result<StepMatch<'_>, MatchError> {
    let index = self.get_or_build_index();

    let mut matched: Vec<(usize, &StepDef, Vec<StepParam>)> = Vec::new();
    let mut parse_error: Option<(String, String)> = None;

    // Tier 1: O(1) exact-literal lookup.
    if let Some(exact_indices) = index.exact.get(text) {
      for &step_idx in exact_indices {
        if let Some(def) = self.steps.get(step_idx) {
          matched.push((step_idx, def, Vec::new()));
        }
      }
    }

    // Tier 2: Single-pass DFA RegexSet lookup.
    let regex_candidates = index.candidates(text);

    for step_idx in regex_candidates {
      let Some(def) = self.steps.get(step_idx) else {
        continue;
      };
      let Some(captures) = def.regex.captures(text) else {
        continue;
      };
      match expression::extract_params_with_custom(
        &captures,
        &def.param_types,
        &def.param_infos,
        Some(&self.param_types),
      ) {
        Ok(params) => matched.push((step_idx, def, params)),
        Err(err) => {
          if parse_error.is_none() {
            parse_error = Some((def.expression.clone(), err.to_string()));
          }
        },
      }
    }

    match matched.len() {
      0 => {
        if let Some((expression, message)) = parse_error {
          tracing::debug!(
            target: "ferridriver::bdd::step",
            text,
            expression,
            message,
            "step parameter parse error"
          );
          Err(MatchError::ParamParse {
            step_text: text.to_string(),
            expression,
            message,
          })
        } else {
          tracing::debug!(target: "ferridriver::bdd::step", text, "step UNDEFINED — no match");
          Err(MatchError::Undefined {
            text: text.to_string(),
            suggestions: self.suggest(text),
          })
        }
      },
      1 => {
        let Some((_, def, params)) = matched.into_iter().next() else {
          return Err(MatchError::Undefined {
            text: text.to_string(),
            suggestions: self.suggest(text),
          });
        };
        tracing::debug!(target: "ferridriver::bdd::step", text, expression = def.expression, "step matched");
        Ok(StepMatch { def, params })
      },
      _ => {
        matched.sort_by_key(|(idx, _, _)| *idx);
        tracing::warn!(target: "ferridriver::bdd::step", text, count = matched.len(), "step AMBIGUOUS");
        Err(MatchError::Ambiguous {
          text: text.to_string(),
          matches: matched.iter().map(|(_, def, _)| def.location.clone()).collect(),
          expressions: matched.iter().map(|(_, def, _)| def.expression.clone()).collect(),
        })
      },
    }
  }

  /// Every definition `text` matches, in the order they were registered.
  #[must_use]
  pub fn definitions_of(&self, text: &str) -> Vec<&StepDef> {
    let index = self.get_or_build_index();
    let mut found = index.candidates(text);
    found.retain(|at| self.steps[*at].regex.is_match(text));
    found.extend(index.exact.get(text).into_iter().flatten());
    found.sort_unstable();
    found.iter().map(|at| &self.steps[*at]).collect()
  }

  #[must_use]
  pub fn param_types(&self) -> &ParameterTypeRegistry {
    &self.param_types
  }

  /// List all registered step definitions.
  #[must_use]
  pub fn steps(&self) -> &[StepDef] {
    &self.steps
  }

  /// Generate suggestions for an undefined step (simple substring matching).
  fn suggest(&self, text: &str) -> Vec<String> {
    let text_lower = text.to_lowercase();
    let words: Vec<&str> = text_lower.split_whitespace().collect();

    let mut scored: Vec<(usize, &str)> = self
      .steps
      .iter()
      .map(|def| {
        let expr_lower = def.expression.to_lowercase();
        let score = words.iter().filter(|w| expr_lower.contains(**w)).count();
        (score, def.expression.as_str())
      })
      .filter(|(score, _)| *score > 0)
      .collect();

    scored.sort_by_key(|&(score, _)| std::cmp::Reverse(score));
    scored.truncate(5);
    scored.into_iter().map(|(_, expr)| expr.to_string()).collect()
  }

  /// Generate a markdown reference of all step definitions grouped by kind.
  #[must_use]
  pub fn reference(&self) -> String {
    let mut output = String::from("# Step Reference\n\n");

    for kind in &[
      crate::step::StepKind::Given,
      crate::step::StepKind::When,
      crate::step::StepKind::Then,
      crate::step::StepKind::Step,
    ] {
      let steps: Vec<&StepDef> = self.steps.iter().filter(|s| s.kind == *kind).collect();
      if steps.is_empty() {
        continue;
      }

      let _ = write!(output, "## {kind}\n\n");
      for step in steps {
        let _ = writeln!(output, "- `{}`", step.expression);
      }
      output.push('\n');
    }

    output
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use super::*;
  use crate::step::StepKind;

  fn noop_handler() -> StepHandler {
    Arc::new(|_, _, _, _| Box::pin(async { Ok(()) }))
  }

  #[test]
  fn two_tier_index_matches_exact_and_parameterized_steps() {
    let mut reg = StepRegistry::empty();
    reg
      .register(
        StepKind::Given,
        "the user is logged in",
        noop_handler(),
        StepLocation::new("a.rs", 1),
      )
      .unwrap();
    reg
      .register(
        StepKind::When,
        "I add {int} item(s) to cart",
        noop_handler(),
        StepLocation::new("a.rs", 2),
      )
      .unwrap();
    reg
      .register_regex(
        StepKind::Then,
        r"^status code is (\d+)$",
        noop_handler(),
        StepLocation::new("a.rs", 3),
      )
      .unwrap();

    // Verify tier placement.
    let index = reg.get_or_build_index();
    assert!(index.exact.contains_key("the user is logged in"));
    assert_eq!(index.regex_step_indices.len(), 2);

    let m1 = reg.find_match("the user is logged in").unwrap();
    assert_eq!(m1.def.expression, "the user is logged in");
    assert_eq!(m1.params, [] as [StepParam; 0]);

    let m2 = reg.find_match("I add 5 items to cart").unwrap();
    assert_eq!(m2.params, vec![StepParam::Int(5)]);

    let m3 = reg.find_match("status code is 200").unwrap();
    assert_eq!(m3.params, vec![StepParam::Word("200".into())]);
  }

  #[test]
  fn index_invalidates_when_new_steps_are_registered() {
    let mut reg = StepRegistry::empty();
    reg
      .register(
        StepKind::Given,
        "step one",
        noop_handler(),
        StepLocation::new("a.rs", 1),
      )
      .unwrap();
    assert!(reg.find_match("step one").is_ok());
    assert!(matches!(reg.find_match("step two"), Err(MatchError::Undefined { .. })));

    reg
      .register(
        StepKind::Given,
        "step two",
        noop_handler(),
        StepLocation::new("a.rs", 2),
      )
      .unwrap();
    assert!(reg.find_match("step two").is_ok());
  }

  #[test]
  fn detects_ambiguity_across_exact_and_regex_tiers() {
    let mut reg = StepRegistry::empty();
    reg
      .register(
        StepKind::Given,
        "I click submit",
        noop_handler(),
        StepLocation::new("a.rs", 1),
      )
      .unwrap();
    reg
      .register(
        StepKind::When,
        "I click {word}",
        noop_handler(),
        StepLocation::new("a.rs", 2),
      )
      .unwrap();

    let err = reg.find_match("I click submit").err().expect("must be ambiguous");
    match err {
      MatchError::Ambiguous { expressions, .. } => {
        assert_eq!(expressions, vec!["I click submit", "I click {word}"]);
      },
      other => panic!("expected Ambiguous, got {other:?}"),
    }
  }

  #[test]
  fn propagates_param_parse_error_instead_of_undefined() {
    let mut reg = StepRegistry::empty();
    reg
      .register(
        StepKind::Given,
        "I have {int} items",
        noop_handler(),
        StepLocation::new("a.rs", 1),
      )
      .unwrap();

    // Overflows i64::MAX — matches `{int}` regex `-?\d+` but fails `i64::parse`.
    let err = reg
      .find_match("I have 9999999999999999999999999999 items")
      .err()
      .expect("must fail with ParamParse");
    assert!(
      matches!(err, MatchError::ParamParse { ref expression, .. } if expression == "I have {int} items"),
      "expected ParamParse, got {err:?}"
    );
  }
}
