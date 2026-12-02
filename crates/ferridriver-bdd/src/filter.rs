//! Tag expression parser and evaluator, grep filtering.
//!
//! Supports: `@tag`, `not @tag`, `@a and @b`, `@a or @b`, `(@a or @b) and not @c`.

use ferridriver::FerriError;
use ferridriver::error::Result;

use crate::scenario::ScenarioExecution;

fn invalid(reason: impl Into<String>) -> FerriError {
  FerriError::invalid_argument("tag-expression", reason)
}

/// AST for tag filter expressions.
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
  /// Parse a tag expression string.
  ///
  /// Empty or whitespace-only input produces [`TagExpression::Always`].
  /// Tag names accept any non-whitespace character except unescaped `(` and `)`,
  /// with `\` escaping `(`, `)`, space, or `\` (matching `@cucumber/tag-expressions`).
  ///
  /// Grammar:
  /// ```text
  /// expr     = "" | or_expr
  /// or_expr  = and_expr ("or" and_expr)*
  /// and_expr = not_expr ("and" not_expr)*
  /// not_expr = "not" not_expr | atom
  /// atom     = "@" TAG_CHARS | "(" expr ")"
  /// ```
  ///
  /// # Errors
  ///
  /// When `input` does not follow the grammar above.
  pub fn parse(input: &str) -> Result<Self> {
    let tokens = tokenize(input)?;
    if tokens.is_empty() {
      return Ok(Self::Always);
    }
    let mut pos = 0;
    let result = parse_or(&tokens, &mut pos)?;
    if pos < tokens.len() {
      return Err(invalid(format!("unexpected token: {:?}", tokens[pos])));
    }
    Ok(result)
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

// ── Tokenizer ──

#[derive(Debug, Clone, PartialEq)]
enum Token {
  Tag(String),
  And,
  Or,
  Not,
  LParen,
  RParen,
}

fn tokenize(input: &str) -> Result<Vec<Token>> {
  let mut tokens = Vec::new();
  let mut chars = input.chars().peekable();

  while let Some(&c) = chars.peek() {
    match c {
      c if c.is_whitespace() => {
        chars.next();
      },
      '(' => {
        tokens.push(Token::LParen);
        chars.next();
      },
      ')' => {
        tokens.push(Token::RParen);
        chars.next();
      },
      '@' => {
        chars.next();
        let mut name = String::new();
        while let Some(&nc) = chars.peek() {
          if nc == '\\' {
            chars.next();
            let Some(escaped) = chars.next() else {
              return Err(invalid("trailing backslash in tag name"));
            };
            name.push(escaped);
          } else if nc.is_whitespace() || nc == '(' || nc == ')' {
            break;
          } else {
            name.push(nc);
            chars.next();
          }
        }
        if name.is_empty() {
          return Err(invalid("expected tag name after '@'"));
        }
        tokens.push(Token::Tag(format!("@{name}")));
      },
      _ => {
        let mut word = String::new();
        while let Some(&nc) = chars.peek() {
          if nc.is_whitespace() || nc == '(' || nc == ')' {
            break;
          }
          word.push(nc);
          chars.next();
        }
        match word.as_str() {
          "and" => tokens.push(Token::And),
          "or" => tokens.push(Token::Or),
          "not" => tokens.push(Token::Not),
          "" => return Err(invalid(format!("unexpected character: '{c}'"))),
          _ => return Err(invalid(format!("unexpected word: '{word}'"))),
        }
      },
    }
  }

  Ok(tokens)
}

// ── Recursive descent parser ──

fn parse_or(tokens: &[Token], pos: &mut usize) -> Result<TagExpression> {
  let mut left = parse_and(tokens, pos)?;
  while *pos < tokens.len() && tokens[*pos] == Token::Or {
    *pos += 1;
    let right = parse_and(tokens, pos)?;
    left = TagExpression::Or(Box::new(left), Box::new(right));
  }
  Ok(left)
}

fn parse_and(tokens: &[Token], pos: &mut usize) -> Result<TagExpression> {
  let mut left = parse_not(tokens, pos)?;
  while *pos < tokens.len() && tokens[*pos] == Token::And {
    *pos += 1;
    let right = parse_not(tokens, pos)?;
    left = TagExpression::And(Box::new(left), Box::new(right));
  }
  Ok(left)
}

fn parse_not(tokens: &[Token], pos: &mut usize) -> Result<TagExpression> {
  if *pos < tokens.len() && tokens[*pos] == Token::Not {
    *pos += 1;
    let inner = parse_not(tokens, pos)?;
    return Ok(TagExpression::Not(Box::new(inner)));
  }
  parse_atom(tokens, pos)
}

fn parse_atom(tokens: &[Token], pos: &mut usize) -> Result<TagExpression> {
  if *pos >= tokens.len() {
    return Err(invalid("unexpected end of expression"));
  }

  match &tokens[*pos] {
    Token::Tag(name) => {
      let result = TagExpression::Tag(name.clone());
      *pos += 1;
      Ok(result)
    },
    Token::LParen => {
      *pos += 1;
      let inner = parse_or(tokens, pos)?;
      if *pos >= tokens.len() || tokens[*pos] != Token::RParen {
        return Err(invalid("expected closing ')'"));
      }
      *pos += 1;
      Ok(inner)
    },
    other => Err(invalid(format!("unexpected token: {other:?}"))),
  }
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

    assert!(TagExpression::parse(r"@dangling\").is_err());
  }
}
