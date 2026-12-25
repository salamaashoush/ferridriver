//! The regular expression a step definition matches with.

use regex::Regex;

/// A compiled regular expression. One with lookaround or a backreference, which
/// a JavaScript step may use, runs on an engine that backtracks.
#[derive(Debug, Clone)]
pub enum Pattern {
  Linear(Regex),
  Backtracking(Box<fancy_regex::Regex>),
}

/// What a match captured, by group. Group 0 is the whole match.
#[derive(Debug, Clone)]
pub struct Captures<'t> {
  text: &'t str,
  groups: Vec<Option<std::ops::Range<usize>>>,
}

/// Part of the matched text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Group<'t> {
  text: &'t str,
  start: usize,
}

impl<'t> Group<'t> {
  #[must_use]
  pub const fn as_str(&self) -> &'t str {
    self.text
  }

  /// Where it starts, in bytes.
  #[must_use]
  pub const fn start(&self) -> usize {
    self.start
  }
}

impl<'t> Captures<'t> {
  /// The group at `index`, `None` where it took no part in the match.
  #[must_use]
  pub fn get(&self, index: usize) -> Option<Group<'t>> {
    let range = self.groups.get(index)?.clone()?;
    let start = range.start;
    Some(Group {
      text: self.text.get(range)?,
      start,
    })
  }
}

impl Pattern {
  /// # Errors
  ///
  /// When `source` is not a regular expression to either engine.
  pub fn new(source: &str) -> Result<Self, String> {
    let error = match Regex::new(source) {
      Ok(regex) => return Ok(Self::Linear(regex)),
      Err(error) => error.to_string(),
    };
    match fancy_regex::Regex::new(source) {
      Ok(regex) => Ok(Self::Backtracking(Box::new(regex))),
      Err(_) => Err(error),
    }
  }

  #[must_use]
  pub fn as_str(&self) -> &str {
    match self {
      Self::Linear(regex) => regex.as_str(),
      Self::Backtracking(regex) => regex.as_str(),
    }
  }

  /// How many groups it has, the whole match among them.
  #[must_use]
  pub fn groups(&self) -> usize {
    match self {
      Self::Linear(regex) => regex.captures_len(),
      Self::Backtracking(regex) => regex.captures_len(),
    }
  }

  #[must_use]
  pub fn is_match(&self, text: &str) -> bool {
    match self {
      Self::Linear(regex) => regex.is_match(text),
      Self::Backtracking(regex) => regex.is_match(text).unwrap_or(false),
    }
  }

  #[must_use]
  pub fn captures<'t>(&self, text: &'t str) -> Option<Captures<'t>> {
    let groups = match self {
      Self::Linear(regex) => {
        let captures = regex.captures(text)?;
        captures.iter().map(|group| group.map(|group| group.range())).collect()
      },
      Self::Backtracking(regex) => {
        let captures = regex.captures(text).ok()??;
        captures.iter().map(|group| group.map(|group| group.range())).collect()
      },
    };
    Some(Captures { text, groups })
  }
}

/// A capture group that is not within another, and those directly within it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct TopGroup {
  pub index: usize,
  /// What is between its parentheses.
  pub source: String,
  pub children: Vec<usize>,
}

/// The outermost capture groups of `source`, which are the arguments of a step,
/// after Cucumber's `TreeRegexp.ts`.
pub(super) fn top_groups(source: &str) -> Vec<TopGroup> {
  /// An open parenthesis: where what is in it starts, and its number if it
  /// captures.
  struct Open {
    start: usize,
    group: Option<usize>,
    children: Vec<usize>,
  }

  let mut top = Vec::new();
  let mut stack: Vec<Open> = Vec::new();
  let mut groups = 0;
  let mut escaped = false;
  let mut in_class = false;
  for (at, c) in source.char_indices() {
    match c {
      _ if escaped => {},
      '[' => in_class = true,
      ']' => in_class = false,
      '(' if !in_class => {
        let rest = source.get(at + 1..).unwrap_or_default();
        let named = ["?<", "?P<"].iter().any(|open| rest.starts_with(open));
        let behind = rest.starts_with("?<=") || rest.starts_with("?<!");
        let captures = !rest.starts_with('?') || (named && !behind);
        groups += usize::from(captures);
        stack.push(Open {
          start: at + 1,
          group: captures.then_some(groups),
          children: Vec::new(),
        });
      },
      ')' if !in_class => {
        let Some(open) = stack.pop() else { continue };
        // What a group that does not capture has in it is its parent's.
        let within = open.group.map_or_else(|| open.children.clone(), |group| vec![group]);
        // Unless some parent captures, it is an argument.
        if let Some(index) = open.group {
          top.push(TopGroup {
            index,
            source: source.get(open.start..at).unwrap_or_default().to_string(),
            children: open.children,
          });
        }
        if let Some(parent) = stack.last_mut() {
          parent.children.extend(within);
        }
      },
      _ => {},
    }
    escaped = c == '\\' && !escaped;
  }
  let nested: rustc_hash::FxHashSet<usize> = top.iter().flat_map(|group| group.children.clone()).collect();
  top.retain(|group| !nested.contains(&group.index));
  top.sort_by_key(|group| group.index);
  top
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn only_the_outermost_groups_are_arguments() {
    let of = |source| {
      let groups = top_groups(source).into_iter();
      groups
        .map(|group| (group.index, group.source, group.children))
        .collect::<Vec<_>>()
    };
    let group = |index, source: &str, children: &[usize]| (index, source.to_string(), children.to_vec());
    assert_eq!(of(r"^(\d+) cukes$"), [group(1, r"\d+", &[])]);
    assert_eq!(of("(a(b(c)))(d)"), [group(1, "a(b(c))", &[2]), group(4, "d", &[])]);
    assert_eq!(
      of("(?:a (b))? (?<name>c)"),
      [group(1, "b", &[]), group(2, "?<name>c", &[])]
    );
    assert_eq!(of(r"(?=x)(?<!y)[(](\()"), [group(1, r"\(", &[])]);
  }

  #[test]
  fn lookaround_and_backreferences_match_as_in_javascript() {
    let pattern = Pattern::new(r#"^I (?!never )say (["'])(.*)\1$"#).expect("a pattern");
    assert!(matches!(pattern, Pattern::Backtracking(_)));
    let captures = pattern.captures("I say 'hi'").expect("a match");
    assert_eq!(captures.get(2).map(|group| group.as_str()), Some("hi"));
    assert!(!pattern.is_match("I never say 'hi'"));
  }
}
