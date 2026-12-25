//! Cucumber expression compiler: converts cucumber expressions to regex with
//! typed parameters.

mod pattern;
mod syntax;

use std::fmt::Write as _;

use ferridriver::FerriError;
use ferridriver::error::Result;

use crate::param_type::ParameterTypeRegistry;
use crate::step::StepParam;
pub use pattern::{Captures, Group, Pattern};
use syntax::{Node, Part, Problem};

fn invalid_expr(reason: impl Into<String>) -> FerriError {
  FerriError::invalid_argument("cucumber-expression", reason)
}

const INTEGER: &str = "-?[0-9]+";
const FLOAT: &str = r"[-+]?(?:[0-9]+(?:\.[0-9]+)?|\.[0-9]+)(?:E[+-]?[0-9]+)?";
const STRING: &str = r#""([^"\\]*(?:\\.[^"\\]*)*)"|'([^'\\]*(?:\\.[^'\\]*)*)'"#;

/// The parameter types every expression has, after Cucumber's
/// `defineDefaultParameterTypes.ts`.
const BUILTIN_PARAM_TYPES: [(&str, &str, ParamType); 11] = [
  ("", ".*", ParamType::Anonymous),
  ("int", INTEGER, ParamType::Int),
  ("float", FLOAT, ParamType::Float),
  ("word", r"[^\s]+", ParamType::Word),
  ("string", STRING, ParamType::String),
  ("double", FLOAT, ParamType::Float),
  ("bigdecimal", FLOAT, ParamType::BigDecimal),
  ("byte", INTEGER, ParamType::Int),
  ("short", INTEGER, ParamType::Int),
  ("long", INTEGER, ParamType::Int),
  ("biginteger", INTEGER, ParamType::BigInt),
];

/// The groups of a regular expression that are of a built-in parameter type,
/// as Cucumber writes them. The integers are the ones it prefers.
const REGEX_PARAM_TYPES: [(&str, ParamType); 6] = [
  (r"-?\d+", ParamType::Int),
  (r"\d+", ParamType::Int),
  (r"[-+]?(?:\d+(?:\.\d+)?|\.\d+)(?:[E][+-]?\d+)?", ParamType::Float),
  (r"[^\s]+", ParamType::Word),
  (
    r#""([^"\\]*(\\.[^"\\]*)*)"|'([^'\\]*(\\.[^'\\]*)*)'"#,
    ParamType::String,
  ),
  (".*", ParamType::Anonymous),
];

/// Whether every expression has a parameter type of this name.
#[must_use]
pub fn is_builtin_param_type(name: &str) -> bool {
  BUILTIN_PARAM_TYPES.iter().any(|(builtin, ..)| *builtin == name)
}

/// Parameter type expected from a cucumber expression capture group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamType {
  String,
  Int,
  Float,
  BigInt,
  BigDecimal,
  Word,
  /// Anonymous capture group.
  Anonymous,
  /// What a regular expression captures, of no type in particular.
  Captured,
  /// Custom parameter type registered via `ParameterTypeRegistry`.
  Custom(std::string::String),
}

impl ParamType {
  /// What an expression calls it, `None` for what a regular expression
  /// captures.
  #[must_use]
  pub fn name(&self) -> Option<&str> {
    match self {
      Self::Custom(name) => Some(name),
      Self::Captured => None,
      known => {
        let builtin = BUILTIN_PARAM_TYPES.iter().find(|(_, _, ty)| ty == known);
        builtin.map(|(name, ..)| *name)
      },
    }
  }
}

/// Where a parameter's value lives in the compiled regex.
///
/// The group of the parameter as a whole, or those within it when its type has
/// some. `{string}` is the built-in case of the latter (index 0 for the
/// double-quoted variant, index 1 for the single-quoted one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamSlot {
  Positional(usize),
  Groups(Vec<usize>),
}

/// A parameter with its type, its place among the parameters, and the capture
/// groups it owns in the compiled regex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamInfo {
  pub ty: ParamType,
  pub id: usize,
  pub slot: ParamSlot,
  /// The group of the whole parameter.
  pub group: usize,
}

impl ParamInfo {
  /// A parameter backed by a single positional capture group.
  #[must_use]
  pub fn positional(ty: ParamType, id: usize, group: usize) -> Self {
    Self {
      ty,
      id,
      slot: ParamSlot::Positional(group),
      group,
    }
  }
}

/// A compiled cucumber expression ready for matching.
#[derive(Debug)]
pub struct CompiledExpression {
  /// The compiled regex.
  pub regex: Pattern,
  /// Expected parameter types in capture group order.
  pub param_types: Vec<ParamType>,
  /// Full parameter info (type + id) in capture group order.
  pub param_infos: Vec<ParamInfo>,
}

impl CompiledExpression {
  fn new(regex: Pattern, param_infos: Vec<ParamInfo>) -> Self {
    Self {
      regex,
      param_types: param_infos.iter().map(|param| param.ty.clone()).collect(),
      param_infos,
    }
  }
}

/// Compile a cucumber expression into a regex with typed parameters,
/// recognising only the built-in parameter types.
///
/// # Errors
///
/// As [`compile_with_custom`].
pub fn compile(expression: &str) -> Result<CompiledExpression> {
  static EMPTY_REGISTRY: std::sync::LazyLock<ParameterTypeRegistry> =
    std::sync::LazyLock::new(ParameterTypeRegistry::new);
  compile_with_custom(expression, &EMPTY_REGISTRY)
}

/// Compile a cucumber expression with a custom parameter type registry.
///
/// # Errors
///
/// When the expression does not parse, names a parameter type neither built in nor in
/// `custom_types`, or expands to a regex that does not compile.
pub fn compile_with_custom(expression: &str, custom_types: &ParameterTypeRegistry) -> Result<CompiledExpression> {
  let mut compiler = Compiler {
    custom_types,
    pattern: "^".to_string(),
    groups: 0,
    param_infos: Vec::new(),
  };
  syntax::parse(expression)
    .and_then(|nodes| compiler.all(&nodes))
    .map_err(|problem| invalid_expr(problem.point_at(expression)))?;
  compiler.pattern.push('$');
  let regex = Pattern::new(&compiler.pattern).map_err(|e| {
    invalid_expr(format!(
      "cucumber expression \"{expression}\" compiled to an invalid regex \"{}\": {e}",
      compiler.pattern
    ))
  })?;
  Ok(CompiledExpression::new(regex, compiler.param_infos))
}

/// Compile the regular expression of a step. What it captures is text.
///
/// # Errors
///
/// When `source` is not a regular expression.
pub fn compile_regex(source: &str) -> Result<CompiledExpression> {
  let regex = regex_pattern(source)?;
  let groups = 1..regex.groups();
  let param_infos = groups.map(|group| ParamInfo::positional(ParamType::Captured, group - 1, group));
  Ok(CompiledExpression::new(regex, param_infos.collect()))
}

/// Compile the regular expression of a step as Cucumber does: each outermost
/// group is an argument, of the parameter type that has the same regular
/// expression, so `(\d+)` is a number.
///
/// # Errors
///
/// When `source` is not a regular expression, or two parameter types have that
/// of a group and neither is preferred.
pub fn compile_typed_regex(source: &str, custom_types: &ParameterTypeRegistry) -> Result<CompiledExpression> {
  let regex = regex_pattern(source)?;
  let mut param_infos = Vec::new();
  for (id, group) in pattern::top_groups(source).into_iter().enumerate() {
    let ty = type_of_group(&group.source, custom_types)?;
    param_infos.push(ParamInfo {
      slot: match (&ty, group.children) {
        (_, children) if children.is_empty() => ParamSlot::Positional(group.index),
        (ParamType::Captured, children) => ParamSlot::Positional(children[0]),
        (_, children) => ParamSlot::Groups(children),
      },
      ty,
      id,
      group: group.index,
    });
  }
  Ok(CompiledExpression::new(regex, param_infos))
}

fn regex_pattern(source: &str) -> Result<Pattern> {
  Pattern::new(source).map_err(|e| FerriError::invalid_argument("regex", format!("invalid regex \"{source}\": {e}")))
}

/// The parameter type whose regular expression is `source`.
fn type_of_group(source: &str, custom_types: &ParameterTypeRegistry) -> Result<ParamType> {
  let custom: Vec<_> = custom_types.iter().filter(|ty| ty.is_of(source)).collect();
  if let Some(preferred) = custom.iter().find(|ty| ty.prefer_for_regexp_match) {
    return Ok(ParamType::Custom(preferred.name.clone()));
  }
  let builtin = REGEX_PARAM_TYPES.iter().find(|(regex, _)| *regex == source);
  match (builtin, custom.as_slice()) {
    (Some((_, ParamType::Int)), _) | (Some(_), []) => Ok(builtin.map_or(ParamType::Captured, |(_, ty)| ty.clone())),
    (None, []) => Ok(ParamType::Captured),
    (None, [only]) => Ok(ParamType::Custom(only.name.clone())),
    (builtin, several) => {
      let mut names: Vec<String> = several.iter().map(|ty| format!("{{{}}}", ty.name)).collect();
      names.extend(builtin.and_then(|(_, ty)| ty.name()).map(|name| format!("{{{name}}}")));
      names.sort();
      Err(invalid_expr(format!(
        "the group ({source}) matches the parameter types {}: set preferForRegexpMatch on one of them, or use a \
         Cucumber expression",
        names.join(" and ")
      )))
    },
  }
}

/// Writes the regex of an expression, after Cucumber's `CucumberExpression.ts`.
struct Compiler<'r> {
  custom_types: &'r ParameterTypeRegistry,
  pattern: String,
  /// The capture groups so far.
  groups: usize,
  param_infos: Vec<ParamInfo>,
}

impl Compiler<'_> {
  fn all(&mut self, nodes: &[Node]) -> std::result::Result<(), Problem> {
    nodes.iter().try_for_each(|node| self.node(node))
  }

  fn node(&mut self, node: &Node) -> std::result::Result<(), Problem> {
    match &node.part {
      Part::Text(text) => self.pattern += &regex::escape(text),
      Part::Optional(nodes) => {
        check_optional(node, nodes)?;
        self.pattern += "(?:";
        self.all(nodes)?;
        self.pattern += ")?";
      },
      Part::Alternation(alternatives) => {
        for (nodes, span) in alternatives {
          if nodes.is_empty() {
            return Err(Problem::new(
              *span,
              "Alternative may not be empty",
              "If you did not mean to use an alternative you can use '\\/' to escape the '/'",
            ));
          }
          if !has_text(nodes) {
            return Err(Problem::new(
              *span,
              "An alternative may not exclusively contain optionals",
              "If you did not mean to use an optional you can use '\\(' to escape the '('",
            ));
          }
        }
        for (at, (nodes, _)) in alternatives.iter().enumerate() {
          self.pattern += if at == 0 { "(?:" } else { "|" };
          self.all(nodes)?;
        }
        self.pattern.push(')');
      },
      Part::Parameter(name) => self.parameter(name, node)?,
    }
    Ok(())
  }

  fn parameter(&mut self, name: &str, node: &Node) -> std::result::Result<(), Problem> {
    let builtin = BUILTIN_PARAM_TYPES.iter().find(|(builtin, ..)| *builtin == name);
    let (regex, ty) = match (builtin, self.custom_types.find(name)) {
      (Some((_, regex, ty)), _) => (*regex, ty.clone()),
      (None, Some(custom)) => (custom.regex.as_str(), ParamType::Custom(name.to_string())),
      (None, None) => {
        return Err(Problem::new(
          node.span,
          format!("Undefined parameter type '{name}'"),
          format!("Please register a ParameterType for '{name}'"),
        ));
      },
    };
    let within = Pattern::new(regex).map_err(|error| {
      Problem::new(
        node.span,
        format!("The regular expression of '{name}' is not valid: {error}"),
        "Please correct the ParameterType",
      )
    })?;
    let within = within.groups() - 1;
    let whole = self.groups + 1;
    self.groups = whole + within;
    let slot = if within == 0 {
      ParamSlot::Positional(whole)
    } else {
      ParamSlot::Groups((whole + 1..=self.groups).collect())
    };
    let id = self.param_infos.len();
    self.param_infos.push(ParamInfo {
      ty,
      id,
      slot,
      group: whole,
    });
    let _ = write!(self.pattern, "({regex})");
    Ok(())
  }
}

fn has_text(nodes: &[Node]) -> bool {
  nodes.iter().any(|node| matches!(node.part, Part::Text(_)))
}

fn check_optional(optional: &Node, nodes: &[Node]) -> std::result::Result<(), Problem> {
  let first = |is: fn(&Part) -> bool| nodes.iter().find(|node| is(&node.part));
  if let Some(parameter) = first(|part| matches!(part, Part::Parameter(_))) {
    return Err(Problem::new(
      parameter.span,
      "An optional may not contain a parameter type",
      "If you did not mean to use an parameter type you can use '\\{' to escape the '{'",
    ));
  }
  if let Some(within) = first(|part| matches!(part, Part::Optional(_))) {
    return Err(Problem::new(
      within.span,
      "An optional may not contain an other optional",
      "If you did not mean to use an optional type you can use '\\(' to escape the '('. For more complicated \
       expressions consider using a regular expression instead.",
    ));
  }
  if has_text(nodes) {
    return Ok(());
  }
  Err(Problem::new(
    optional.span,
    "An optional must contain some text",
    "If you did not mean to use an optional you can use '\\(' to escape the '('",
  ))
}

/// Extract typed parameters from regex captures using the expected param types.
///
/// Each parameter reads the capture groups `assign_slots` mapped onto it at
/// compile time.
///
/// # Errors
///
/// As [`extract_params_with_custom`].
pub fn extract_params(captures: &Captures<'_>, types: &[ParamType], infos: &[ParamInfo]) -> Result<Vec<StepParam>> {
  extract_params_with_custom(captures, types, infos, None)
}

/// Extract typed parameters from regex captures, with optional custom type registry
/// for applying transformers.
///
/// # Errors
///
/// When an `{int}` or `{float}` capture does not parse as a number.
pub fn extract_params_with_custom(
  captures: &Captures<'_>,
  types: &[ParamType],
  infos: &[ParamInfo],
  custom_types: Option<&ParameterTypeRegistry>,
) -> Result<Vec<StepParam>> {
  let mut params = Vec::with_capacity(types.len());

  for info in infos {
    // Handle `{string}` with quote-aware unescaping: group 0 is double-quoted
    // (`\"` -> `"`), group 1 is single-quoted (`\'` -> `'`).
    if info.ty == ParamType::String {
      let extracted = match &info.slot {
        ParamSlot::Positional(index) => captures.get(*index).map(|m| m.as_str().to_string()),
        ParamSlot::Groups(indices) => {
          if let Some(m) = indices.first().and_then(|&idx| captures.get(idx)) {
            Some(m.as_str().replace("\\\"", "\""))
          } else if let Some(m) = indices.get(1).and_then(|&idx| captures.get(idx)) {
            Some(m.as_str().replace("\\'", "'"))
          } else {
            indices
              .iter()
              .find_map(|&idx| captures.get(idx))
              .map(|m| m.as_str().to_string())
          }
        },
      };
      match extracted {
        Some(s) => params.push(StepParam::String(s)),
        None => params.push(StepParam::Absent),
      }
      continue;
    }

    // Handle custom parameter types, collecting ALL participating capture groups
    // for multi-group regexes (e.g. `([A-Z]{3})-([A-Z]{3})`).
    if let ParamType::Custom(name) = &info.ty {
      let groups: Vec<String> = match &info.slot {
        ParamSlot::Positional(index) => captures.get(*index).map_or_default(|m| vec![m.as_str().to_string()]),
        ParamSlot::Groups(indices) => indices
          .iter()
          .filter_map(|&idx| captures.get(idx).map(|m| m.as_str().to_string()))
          .collect(),
      };
      let Some(first) = groups.first() else {
        params.push(StepParam::Absent);
        continue;
      };
      let param = match custom_types.and_then(|registry| registry.find(name)) {
        Some(custom) => match &custom.transformer {
          Some(transformer) => transformer(first),
          None => StepParam::Custom {
            type_name: name.clone(),
            value: first.clone(),
            groups,
          },
        },
        None => StepParam::Custom {
          type_name: name.clone(),
          value: first.clone(),
          groups,
        },
      };
      params.push(param);
      continue;
    }

    let matched = match &info.slot {
      ParamSlot::Positional(index) => captures.get(*index),
      ParamSlot::Groups(indices) => indices.iter().find_map(|&idx| captures.get(idx)),
    };
    // Only a raw regular expression can leave a group out of a match; every
    // cucumber-expression parameter takes part in it.
    let Some(m) = matched else {
      params.push(StepParam::Absent);
      continue;
    };
    let cap = m.as_str();

    let param = match &info.ty {
      ParamType::Int => {
        let val = cap
          .parse::<i64>()
          .map_err(|e| invalid_expr(format!("failed to parse int param \"{cap}\": {e}")))?;
        StepParam::Int(val)
      },
      ParamType::Float => {
        let val = cap
          .parse::<f64>()
          .map_err(|e| invalid_expr(format!("failed to parse float param \"{cap}\": {e}")))?;
        StepParam::Float(val)
      },
      ParamType::BigInt => StepParam::BigInt(cap.to_string()),
      ParamType::BigDecimal => StepParam::BigDecimal(cap.to_string()),
      ParamType::Word | ParamType::Anonymous | ParamType::Captured => StepParam::Word(cap.to_string()),
      ParamType::String | ParamType::Custom(_) => StepParam::String(cap.to_string()),
    };

    params.push(param);
  }

  Ok(params)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_optional_regex_group_that_did_not_match_is_absent() {
    let regex = Pattern::new(r"^I open link from (seen )?mail with (.*)$").unwrap();
    let infos = vec![
      ParamInfo::positional(ParamType::Word, 0, 1),
      ParamInfo::positional(ParamType::Word, 1, 2),
    ];
    let types = vec![ParamType::Word; 2];
    let extract = |text: &str| extract_params(&regex.captures(text).unwrap(), &types, &infos).unwrap();

    let unseen = extract("I open link from mail with Please Sign");
    assert!(matches!(unseen[0], StepParam::Absent), "{unseen:?}");
    assert!(matches!(&unseen[1], StepParam::Word(s) if s == "Please Sign"));

    let seen = extract("I open link from seen mail with Please Sign");
    assert!(matches!(&seen[0], StepParam::Word(s) if s == "seen "), "{seen:?}");

    let empty = extract("I open link from mail with ");
    assert!(matches!(empty[0], StepParam::Absent), "{empty:?}");
    assert!(
      matches!(&empty[1], StepParam::Word(s) if s.is_empty()),
      "a matched empty capture is an empty string, not Absent: {empty:?}"
    );
  }

  #[test]
  fn compile_simple_string() {
    let expr = compile("I navigate to {string}").unwrap();
    assert!(expr.regex.is_match("I navigate to \"https://example.com\""));
    assert_eq!(expr.param_types, vec![ParamType::String]);
  }

  #[test]
  fn compile_int() {
    let expr = compile("I wait {int} seconds").unwrap();
    assert!(expr.regex.is_match("I wait 5 seconds"));
    assert_eq!(expr.param_types, vec![ParamType::Int]);
  }

  #[test]
  fn compile_optional() {
    let expr = compile("I have {int} item(s)").unwrap();
    assert!(expr.regex.is_match("I have 1 item"));
    assert!(expr.regex.is_match("I have 5 items"));
    assert_eq!(expr.param_types, vec![ParamType::Int]);
  }

  #[test]
  fn compile_multiple_params() {
    let expr = compile("I fill {string} with {string}").unwrap();
    assert!(expr.regex.is_match("I fill \"#input\" with \"hello\""));
    assert_eq!(expr.param_types, vec![ParamType::String, ParamType::String]);
  }

  #[test]
  fn extract_string_param() {
    let expr = compile("I navigate to {string}").unwrap();
    let caps = expr.regex.captures("I navigate to \"https://example.com\"").unwrap();
    let params = extract_params(&caps, &expr.param_types, &expr.param_infos).unwrap();
    assert_eq!(params.len(), 1);
    assert_eq!(params[0], StepParam::String("https://example.com".to_string()));
  }

  #[test]
  fn extract_single_quoted_string_param() {
    let expr = compile("I navigate to {string}").unwrap();
    let caps = expr.regex.captures("I navigate to 'https://example.com'").unwrap();
    let params = extract_params(&caps, &expr.param_types, &expr.param_infos).unwrap();
    assert_eq!(params.len(), 1);
    assert_eq!(params[0], StepParam::String("https://example.com".to_string()));
  }

  #[test]
  fn extract_multiple_string_params() {
    let expr = compile("I fill {string} with {string}").unwrap();
    let caps = expr.regex.captures("I fill \"#input\" with \"hello\"").unwrap();
    let params = extract_params(&caps, &expr.param_types, &expr.param_infos).unwrap();
    assert_eq!(params.len(), 2);
    assert_eq!(params[0], StepParam::String("#input".to_string()));
    assert_eq!(params[1], StepParam::String("hello".to_string()));
  }

  #[test]
  fn extract_int_param() {
    let expr = compile("I wait {int} seconds").unwrap();
    let caps = expr.regex.captures("I wait 5 seconds").unwrap();
    let params = extract_params(&caps, &expr.param_types, &expr.param_infos).unwrap();
    assert_eq!(params.len(), 1);
    assert_eq!(params[0], StepParam::Int(5));
  }

  fn registry(types: &[(&str, &str)]) -> ParameterTypeRegistry {
    let mut reg = ParameterTypeRegistry::new();
    for (name, regex) in types {
      reg
        .register(crate::param_type::CustomParamType::new(*name, *regex))
        .expect("parameter type should register");
    }
    reg
  }

  fn param_of(expr: &CompiledExpression, text: &str) -> Vec<StepParam> {
    let caps = expr.regex.captures(text).expect("step text should match");
    extract_params(&caps, &expr.param_types, &expr.param_infos).expect("params should extract")
  }

  #[test]
  fn custom_type_with_alternation_matches() {
    let reg = registry(&[("color", "red|green|blue")]);
    let expr = compile_with_custom("I pick {color} paint", &reg).unwrap();
    assert!(expr.regex.is_match("I pick green paint"));
    assert!(expr.regex.is_match("I pick red paint"));
    assert!(!expr.regex.is_match("I pick purple paint"));
    assert_eq!(
      param_of(&expr, "I pick green paint"),
      vec![StepParam::Custom {
        type_name: "color".into(),
        value: "green".into(),
        groups: vec!["green".into()],
      }]
    );
  }

  #[test]
  fn custom_type_with_metacharacters_matches() {
    let reg = registry(&[("amount", r"\d+"), ("unit", r"[a-z]{2,4}")]);
    let expr = compile_with_custom("I pay {amount} {unit}", &reg).unwrap();
    assert!(expr.regex.is_match("I pay 42 usd"));
    assert_eq!(
      param_of(&expr, "I pay 42 usd"),
      vec![
        StepParam::Custom {
          type_name: "amount".into(),
          value: "42".into(),
          groups: vec!["42".into()],
        },
        StepParam::Custom {
          type_name: "unit".into(),
          value: "usd".into(),
          groups: vec!["usd".into()],
        },
      ]
    );
  }

  #[test]
  fn custom_type_with_inner_capture_groups_matches() {
    let reg = registry(&[("quoted", "\"([^\"]*)\"|'([^']*)'")]);
    let expr = compile_with_custom("I type {quoted} twice", &reg).unwrap();
    assert!(matches!(expr.param_infos[0].slot, ParamSlot::Groups(ref g) if g.len() == 2));
    assert_eq!(
      param_of(&expr, "I type 'hi' twice"),
      vec![StepParam::Custom {
        type_name: "quoted".into(),
        value: "hi".into(),
        groups: vec!["hi".into()],
      }]
    );
  }

  #[test]
  fn custom_type_with_multiple_participating_capture_groups_collects_all() {
    let reg = registry(&[("flight", r"([A-Z]{3})-([A-Z]{3})")]);
    let expr = compile_with_custom("flight {flight} is delayed", &reg).unwrap();
    assert!(matches!(expr.param_infos[0].slot, ParamSlot::Groups(ref g) if g.len() == 2));
    assert_eq!(
      param_of(&expr, "flight LHR-CDG is delayed"),
      vec![StepParam::Custom {
        type_name: "flight".into(),
        value: "LHR".into(),
        groups: vec!["LHR".into(), "CDG".into()],
      }]
    );
  }

  #[test]
  fn string_param_unescapes_matching_quotes() {
    let expr = compile("I say {string}").unwrap();
    assert_eq!(
      param_of(&expr, r#"I say "hello \"world\"""#),
      vec![StepParam::String(r#"hello "world""#.into())]
    );
    assert_eq!(
      param_of(&expr, r"I say 'it\'s fine'"),
      vec![StepParam::String("it's fine".into())]
    );
    // Single-quoted string preserves `\"` verbatim; double-quoted preserves `\'` verbatim.
    assert_eq!(
      param_of(&expr, r#"I say 'keep \"this\"'"#),
      vec![StepParam::String(r#"keep \"this\""#.into())]
    );
    assert_eq!(
      param_of(&expr, r#"I say "keep \'this\'""#),
      vec![StepParam::String(r"keep \'this\'".into())]
    );
  }

  #[test]
  fn builtin_bigint_and_bigdecimal_params() {
    let expr = compile("balance is {biginteger} with rate {bigdecimal}").unwrap();
    assert_eq!(expr.param_types, vec![ParamType::BigInt, ParamType::BigDecimal]);
    assert_eq!(
      param_of(&expr, "balance is -99999999999999999999999999 with rate 12345.67890"),
      vec![
        StepParam::BigInt("-99999999999999999999999999".into()),
        StepParam::BigDecimal("12345.67890".into()),
      ]
    );
    assert_eq!(
      param_of(&expr, "balance is 42 with rate -7"),
      vec![StepParam::BigInt("42".into()), StepParam::BigDecimal("-7".into())]
    );
  }

  #[test]
  fn custom_type_alongside_builtins_keeps_parameter_order() {
    let reg = registry(&[("color", "red|green|blue")]);
    let expr = compile_with_custom("I paint {string} {color} {int} time(s)", &reg).unwrap();
    assert_eq!(
      param_of(&expr, "I paint \"the door\" blue 3 times"),
      vec![
        StepParam::String("the door".into()),
        StepParam::Custom {
          type_name: "color".into(),
          value: "blue".into(),
          groups: vec!["blue".into()],
        },
        StepParam::Int(3),
      ]
    );
  }

  #[test]
  fn custom_type_transformer_runs_on_the_matched_text() {
    let mut reg = ParameterTypeRegistry::new();
    let mut pt = crate::param_type::CustomParamType::new("amount", r"\d+");
    pt.transformer = Some(std::sync::Arc::new(|s: &str| {
      StepParam::Int(s.parse::<i64>().unwrap_or(-1) * 2)
    }));
    reg.register(pt).unwrap();
    let expr = compile_with_custom("I pay {amount}", &reg).unwrap();
    let caps = expr.regex.captures("I pay 21").unwrap();
    let params = extract_params_with_custom(&caps, &expr.param_types, &expr.param_infos, Some(&reg)).unwrap();
    assert_eq!(params, vec![StepParam::Int(42)]);
  }

  #[test]
  fn builtin_and_duplicate_names_are_rejected_at_registration() {
    let mut reg = ParameterTypeRegistry::new();
    for builtin_name in ["int", "biginteger", "bigdecimal"] {
      let builtin = reg
        .register(crate::param_type::CustomParamType::new(builtin_name, "one|two"))
        .unwrap_err()
        .to_string();
      assert!(builtin.contains("built-in parameter type"), "got: {builtin}");
    }

    reg
      .register(crate::param_type::CustomParamType::new("color", "red|blue"))
      .unwrap();
    let dup = reg
      .register(crate::param_type::CustomParamType::new("color", "green"))
      .unwrap_err()
      .to_string();
    assert!(dup.contains("already a parameter type"), "got: {dup}");
  }

  #[test]
  fn unknown_parameter_type_is_a_compile_error() {
    let err = compile("I pick {color} paint").unwrap_err().to_string();
    assert!(err.contains("Undefined parameter type 'color'"), "got: {err}");
  }

  #[test]
  fn extract_mixed_params() {
    let expr = compile("I fill {string} with {int} items").unwrap();
    let caps = expr.regex.captures("I fill \"cart\" with 3 items").unwrap();
    let params = extract_params(&caps, &expr.param_types, &expr.param_infos).unwrap();
    assert_eq!(params.len(), 2);
    assert_eq!(params[0], StepParam::String("cart".to_string()));
    assert_eq!(params[1], StepParam::Int(3));
  }
}
