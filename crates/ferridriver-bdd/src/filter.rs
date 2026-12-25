//! Tag expression parser and evaluator, grep filtering.

use ferridriver::FerriError;
use ferridriver::error::Result;

use crate::scenario::ScenarioExecution;

fn invalid(reason: impl Into<String>) -> FerriError {
  FerriError::invalid_argument("tag-expression", reason)
}

/// A Cucumber tag expression: tags joined by `and`, `or`, `not` and
/// parentheses, with `\` before a space, a parenthesis or a `\` of a tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagExpression {
  /// Matches every scenario (returned for an empty or whitespace-only expression).
  Always,
  /// Matches a single tag (e.g., `@smoke`).
  Tag(String),
  /// Negation: `not @tag`.
  Not(Box<TagExpression>),
  /// Conjunction: `@a and @b`.
  And(Box<TagExpression>, Box<TagExpression>),
  /// Disjunction: `@a or @b`.
  Or(Box<TagExpression>, Box<TagExpression>),
}

impl TagExpression {
  /// Parse a tag expression, as `@cucumber/tag-expressions` does.
  ///
  /// # Errors
  ///
  /// When `input` is no tag expression, in the words of Cucumber.
  pub fn parse(input: &str) -> Result<Self> {
    read(input).map_err(|problem| {
      invalid(format!(
        "Tag expression \"{input}\" could not be parsed because of syntax error: {problem}"
      ))
    })
  }

  /// Evaluate the expression against a set of tags.
  #[must_use]
  pub fn matches(&self, tags: &[String]) -> bool {
    match self {
      Self::Always => true,
      Self::Tag(t) => tags.iter().any(|tag| tag == t),
      Self::Not(inner) => !inner.matches(tags),
      Self::And(a, b) => a.matches(tags) && b.matches(tags),
      Self::Or(a, b) => a.matches(tags) || b.matches(tags),
    }
  }
}

impl std::fmt::Display for TagExpression {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Always => Ok(()),
      Self::Tag(tag) => {
        for c in tag.chars() {
          if matches!(c, '\\' | '(' | ')') || c.is_whitespace() {
            f.write_str("\\")?;
          }
          write!(f, "{c}")?;
        }
        Ok(())
      },
      // The others have parentheses of their own.
      Self::Not(inner) if matches!(**inner, Self::And(..) | Self::Or(..)) => write!(f, "not {inner}"),
      Self::Not(inner) => write!(f, "not ( {inner} )"),
      Self::And(a, b) => write!(f, "( {a} and {b} )"),
      Self::Or(a, b) => write!(f, "( {a} or {b} )"),
    }
  }
}

/// The words of an expression, with a parenthesis a word of its own.
fn words(input: &str) -> std::result::Result<Vec<String>, String> {
  let mut words = Vec::new();
  let mut word = String::new();
  let mut chars = input.chars();
  while let Some(c) = chars.next() {
    match c {
      // Kept with its `\`, which tells it from a word of the grammar.
      '\\' => match chars.next() {
        Some(escaped) if matches!(escaped, '(' | ')' | '\\') || escaped.is_whitespace() => word.extend(['\\', escaped]),
        Some(other) => return Err(format!("Illegal escape before \"{other}\".")),
        // Cucumber passes over one at the end.
        None => {},
      },
      '(' | ')' => {
        words.extend((!word.is_empty()).then(|| std::mem::take(&mut word)));
        words.push(c.to_string());
      },
      _ if c.is_whitespace() => words.extend((!word.is_empty()).then(|| std::mem::take(&mut word))),
      _ => word.push(c),
    }
  }
  words.extend((!word.is_empty()).then_some(word));
  Ok(words)
}

fn unescaped(word: &str) -> String {
  let mut chars = word.chars();
  let mut text = String::with_capacity(word.len());
  while let Some(c) = chars.next() {
    text.push(if c == '\\' { chars.next().unwrap_or(c) } else { c });
  }
  text
}

fn precedence(operator: &str) -> u8 {
  match operator {
    "or" => 0,
    "and" => 1,
    "not" => 2,
    _ => 3,
  }
}

/// Two stacks, as in Cucumber: what is wrong is told of where it is.
fn read(input: &str) -> std::result::Result<TagExpression, String> {
  let words = words(input)?;
  if words.is_empty() {
    return Ok(TagExpression::Always);
  }
  let mut read: Vec<TagExpression> = Vec::new();
  let mut operators: Vec<String> = Vec::new();
  let mut operand_next = true;
  for word in words {
    let needs_operand = !matches!(word.as_str(), "and" | "or" | ")");
    if needs_operand != operand_next {
      let expected = if operand_next { "operand" } else { "operator" };
      return Err(format!("Expected {expected}."));
    }
    match word.as_str() {
      "not" | "(" => operators.push(word),
      "and" | "or" => {
        while let Some(last) = operators.pop_if(|last| last != "(" && precedence(&word) <= precedence(last)) {
          join(&last, &mut read)?;
        }
        operators.push(word);
        operand_next = true;
      },
      ")" => loop {
        match operators.pop() {
          Some(open) if open == "(" => break,
          Some(operator) => join(&operator, &mut read)?,
          None => return Err("Unmatched ).".to_string()),
        }
      },
      _ => {
        read.push(TagExpression::Tag(unescaped(&word)));
        operand_next = false;
      },
    }
  }
  while let Some(operator) = operators.pop() {
    if operator == "(" {
      return Err("Unmatched (.".to_string());
    }
    join(&operator, &mut read)?;
  }
  read.pop().ok_or_else(|| "Expected operand.".to_string())
}

/// Give `operator` what was read last.
fn join(operator: &str, read: &mut Vec<TagExpression>) -> std::result::Result<(), String> {
  let mut operand = || read.pop().map(Box::new).ok_or_else(|| "Expected operand.".to_string());
  let last = operand()?;
  let joined = match operator {
    "not" => TagExpression::Not(last),
    "and" => TagExpression::And(operand()?, last),
    _ => TagExpression::Or(operand()?, last),
  };
  read.push(joined);
  Ok(())
}

// ── Scenario filtering ──

/// Filter scenarios by tag expression.
pub fn filter_scenarios(scenarios: &mut Vec<ScenarioExecution>, expr: &TagExpression) {
  scenarios.retain(|s| expr.matches(&s.tags));
}

/// Filter scenarios by grep pattern (scenario name match).
pub fn filter_by_grep(scenarios: &mut Vec<ScenarioExecution>, pattern: &str, invert: bool) {
  // Case-insensitive regex. If pattern is invalid regex, fall back to
  // case-insensitive substring match (user typed plain text, not regex).
  let re = regex::RegexBuilder::new(pattern).case_insensitive(true).build().ok();
  let pattern_lower = pattern.to_lowercase();

  scenarios.retain(|s| {
    let matches = if let Some(ref r) = re {
      r.is_match(&s.name)
    } else {
      s.name.to_lowercase().contains(&pattern_lower)
    };
    if invert { !matches } else { matches }
  });
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parse_single_tag() {
    let expr = TagExpression::parse("@smoke").unwrap();
    assert!(expr.matches(&["@smoke".to_string()]));
    assert!(!expr.matches(&["@wip".to_string()]));
  }

  #[test]
  fn parse_not() {
    let expr = TagExpression::parse("not @wip").unwrap();
    assert!(!expr.matches(&["@wip".to_string()]));
    assert!(expr.matches(&["@smoke".to_string()]));
    assert!(expr.matches(&[]));
  }

  #[test]
  fn parse_and() {
    let expr = TagExpression::parse("@smoke and @fast").unwrap();
    assert!(expr.matches(&["@smoke".to_string(), "@fast".to_string()]));
    assert!(!expr.matches(&["@smoke".to_string()]));
  }

  #[test]
  fn parse_or() {
    let expr = TagExpression::parse("@smoke or @fast").unwrap();
    assert!(expr.matches(&["@smoke".to_string()]));
    assert!(expr.matches(&["@fast".to_string()]));
    assert!(!expr.matches(&["@slow".to_string()]));
  }

  #[test]
  fn parse_complex() {
    let expr = TagExpression::parse("(@smoke or @regression) and not @wip").unwrap();
    assert!(expr.matches(&["@smoke".to_string()]));
    assert!(!expr.matches(&["@smoke".to_string(), "@wip".to_string()]));
    assert!(expr.matches(&["@regression".to_string()]));
    assert!(!expr.matches(&["@other".to_string()]));
  }

  #[test]
  fn parse_empty_and_whitespace_matches_everything() {
    let empty = TagExpression::parse("").unwrap();
    assert_eq!(empty, TagExpression::Always);
    assert!(empty.matches(&[]));
    assert!(empty.matches(&["@anything".to_string()]));

    let ws = TagExpression::parse("   \t\n  ").unwrap();
    assert_eq!(ws, TagExpression::Always);
    assert!(ws.matches(&[]));
  }

  #[test]
  fn parse_cucumber_special_tag_characters() {
    for tag in [
      "@retries:2",
      "@mode:serial",
      "@env:staging",
      "@v1.2",
      "@team/auth",
      "@jira#123",
    ] {
      let expr = TagExpression::parse(tag).unwrap();
      assert!(expr.matches(&[tag.to_string()]), "failed to match {tag}");
      assert!(!expr.matches(&["@other".to_string()]));
    }

    let combined = TagExpression::parse("(@retries:2 or @env:staging) and not @team/auth").unwrap();
    assert!(combined.matches(&["@retries:2".to_string()]));
    assert!(!combined.matches(&["@retries:2".to_string(), "@team/auth".to_string()]));
  }

  #[test]
  fn parse_escaped_tag_characters() {
    let expr = TagExpression::parse(r"@use\(locale=de-DE\) and @a\ b and @path\\x").unwrap();
    assert!(expr.matches(&[
      "@use(locale=de-DE)".to_string(),
      "@a b".to_string(),
      r"@path\x".to_string(),
    ]));
    assert!(!expr.matches(&["@use(locale=de-DE)".to_string()]));

    let dangling = TagExpression::parse(r"@dangling\").unwrap();
    assert!(dangling.matches(&["@dangling".to_string()]));
  }
}
