//! Tells what a line is, after `GherkinClassicTokenMatcher.ts` and
//! `GherkinInMarkdownTokenMatcher.ts`.

use std::borrow::Cow;

use super::ast::Location;
use super::dialects::{DIALECTS, Dialect};
use super::grammar::Kind;
use super::line::{Item, Line, Token, is_space};
use super::{Problem, Syntax};

/// The language of `code`.
#[must_use]
pub fn dialect(code: &str) -> Option<&'static Dialect> {
  DIALECTS.iter().find(|dialect| dialect.code == code)
}

/// All languages with keywords of their own.
#[must_use]
pub fn dialects() -> &'static [Dialect] {
  &DIALECTS
}

/// The fence of the doc string the lines are in.
struct Fence<'a> {
  mark: &'a str,
  indent: usize,
}

pub(super) struct Matcher<'a> {
  pub(super) dialect: &'static Dialect,
  syntax: Syntax,
  fence: Option<Fence<'a>>,
  /// Markdown needs no `# Feature:`, so whatever is first stands for one.
  feature_seen: bool,
}

impl<'a> Matcher<'a> {
  pub(super) fn new(dialect: &'static Dialect, syntax: Syntax) -> Self {
    Self {
      dialect,
      syntax,
      fence: None,
      feature_seen: false,
    }
  }

  /// Whether `token` is of `kind`. If so it says what is on the line.
  pub(super) fn is(&mut self, token: &mut Token<'a>, kind: Kind) -> Result<bool, Problem> {
    let Some(line) = token.line else {
      return Ok(kind == Kind::Eof);
    };
    if kind == Kind::Eof {
      return Ok(false);
    }
    match self.syntax {
      Syntax::Classic => self.classic(token, line, kind),
      Syntax::Markdown => Ok(self.markdown(token, line, kind)),
    }
  }

  fn titles(&self, kind: Kind) -> [&'static [&'static str]; 2] {
    let dialect = self.dialect;
    match kind {
      Kind::FeatureLine => [dialect.feature, &[]],
      Kind::RuleLine => [dialect.rule, &[]],
      Kind::BackgroundLine => [dialect.background, &[]],
      Kind::ScenarioLine => [dialect.scenario, dialect.scenario_outline],
      Kind::ExamplesLine => [dialect.examples, &[]],
      _ => [&[], &[]],
    }
  }

  // ---- `.feature` ----

  fn classic(&mut self, token: &mut Token<'a>, line: Line<'a>, kind: Kind) -> Result<bool, Problem> {
    let trimmed = line.trimmed;
    let mut column = line.indent + 1;
    let found = match kind {
      Kind::Eof => false,
      Kind::Empty => {
        column = 1;
        line.is_empty()
      },
      Kind::Comment => {
        column = 1;
        token.text = Cow::Borrowed(line.text);
        trimmed.starts_with('#')
      },
      Kind::TagLine => {
        if trimmed.starts_with('@') {
          token.items = tags(line, token.location.line)?;
        }
        trimmed.starts_with('@')
      },
      Kind::TableRow => {
        if trimmed.starts_with('|') {
          token.items = line.cells();
        }
        trimmed.starts_with('|')
      },
      Kind::Language => match language(trimmed) {
        Some(code) => {
          let location = Location {
            line: token.location.line,
            column,
          };
          self.dialect = dialect(code).ok_or_else(|| Problem::language(code, location))?;
          true
        },
        None => false,
      },
      Kind::DocStringSeparator => self.classic_fence(token, line),
      Kind::StepLine => {
        let mut steps = self.dialect.steps.iter();
        let step =
          steps.find_map(|(keyword, keyword_type)| Some((keyword, keyword_type, trimmed.strip_prefix(keyword)?)));
        step.is_some_and(|(keyword, keyword_type, text)| {
          token.keyword = keyword;
          token.keyword_type = *keyword_type;
          token.text = Cow::Borrowed(text.trim_matches(is_space));
          true
        })
      },
      Kind::Other => {
        column = 1;
        token.text = self.classic_other(line);
        true
      },
      _ => {
        let mut keywords = self.titles(kind).into_iter().flatten();
        let title = keywords.find_map(|keyword| Some((keyword, trimmed.strip_prefix(keyword)?.strip_prefix(':')?)));
        title.is_some_and(|(keyword, name)| {
          token.keyword = keyword;
          token.text = Cow::Borrowed(name.trim_matches(is_space));
          true
        })
      },
    };
    if found {
      token.location.column = column;
    }
    Ok(found)
  }

  fn classic_fence(&mut self, token: &mut Token<'a>, line: Line<'a>) -> bool {
    if let Some(fence) = &self.fence {
      let closes = line.trimmed.starts_with(fence.mark);
      if closes {
        token.keyword = fence.mark;
        token.text = Cow::Borrowed("");
        self.fence = None;
      }
      return closes;
    }
    let opens = ["\"\"\"", "```"]
      .into_iter()
      .find_map(|mark| Some((mark, line.trimmed.strip_prefix(mark)?)));
    opens.is_some_and(|(mark, media_type)| {
      token.keyword = mark;
      token.text = Cow::Borrowed(media_type.trim_matches(is_space));
      self.fence = Some(Fence {
        mark,
        indent: line.indent,
      });
      true
    })
  }

  fn classic_other(&self, line: Line<'a>) -> Cow<'a, str> {
    let Some(fence) = &self.fence else {
      return Cow::Borrowed(line.text);
    };
    let text = line.without_indent(fence.indent);
    let escaped = if fence.mark == "```" {
      "\\`\\`\\`"
    } else {
      "\\\"\\\"\\\""
    };
    if text.contains(escaped) {
      Cow::Owned(text.replacen(escaped, fence.mark, 1))
    } else {
      Cow::Borrowed(text)
    }
  }

  // ---- `.feature.md` ----

  fn markdown(&mut self, token: &mut Token<'a>, line: Line<'a>, kind: Kind) -> bool {
    let trimmed = line.trimmed;
    let mut column = line.indent + 1;
    let found = match kind {
      // A file of Markdown says its language nowhere.
      Kind::Eof | Kind::Language => false,
      Kind::Empty => line.is_empty() || !self.markdown_means_something(token, line),
      Kind::Comment => trimmed.starts_with('|') && is_table_rule(&line.cells()),
      Kind::TagLine => {
        let tags = markdown_tags(line);
        let found = !tags.is_empty();
        if found {
          token.items = tags;
        }
        found
      },
      Kind::TableRow => {
        let cells = if (2..=5).contains(&line.indent) && trimmed.starts_with('|') {
          line.cells()
        } else {
          Vec::new()
        };
        let found = !cells.is_empty() && !is_table_rule(&cells);
        if found {
          token.items = cells;
        }
        found
      },
      Kind::DocStringSeparator => self.markdown_fence(token, line),
      Kind::Other => {
        column = 1;
        let indent = self.fence.as_ref().map_or(0, |fence| fence.indent);
        token.text = Cow::Borrowed(line.without_indent(indent));
        true
      },
      Kind::StepLine => match bullet(trimmed) {
        Some((mark, rest)) => {
          let mut steps = self.dialect.steps.iter().filter(|(keyword, _)| *keyword != "* ");
          let step =
            steps.find_map(|(keyword, keyword_type)| Some((keyword, keyword_type, rest.strip_prefix(keyword)?)));
          step.is_some_and(|(keyword, keyword_type, text)| {
            token.keyword = keyword;
            token.keyword_type = *keyword_type;
            token.text = Cow::Borrowed(text.trim_matches(is_space));
            column += mark;
            true
          })
        },
        None => false,
      },
      _ => {
        if kind == Kind::FeatureLine && self.feature_seen {
          return false;
        }
        let title = heading(trimmed).and_then(|(mark, rest)| {
          let mut keywords = self.titles(kind).into_iter().flatten();
          keywords.find_map(|keyword| Some((mark, *keyword, rest.strip_prefix(keyword)?.strip_prefix(':')?)))
        });
        if let Some((mark, keyword, name)) = title {
          token.keyword = keyword;
          token.text = Cow::Borrowed(name.trim_matches(is_space));
          column += mark;
        } else if kind == Kind::FeatureLine {
          token.text = Cow::Borrowed(trimmed);
        }
        let found = title.is_some() || kind == Kind::FeatureLine;
        self.feature_seen |= kind == Kind::FeatureLine;
        found
      },
    };
    if found {
      token.location.column = column;
    }
    found
  }

  /// Whether `line` is anything but prose. A fence is not opened by asking.
  fn markdown_means_something(&mut self, token: &Token<'a>, line: Line<'a>) -> bool {
    if self.fence.is_some() || fence_of(line.trimmed).is_some() {
      return true;
    }
    let mut token = token.clone();
    [
      Kind::TagLine,
      Kind::FeatureLine,
      Kind::ScenarioLine,
      Kind::BackgroundLine,
      Kind::ExamplesLine,
      Kind::RuleLine,
      Kind::TableRow,
      Kind::Comment,
      Kind::StepLine,
    ]
    .into_iter()
    .any(|kind| self.markdown(&mut token, line, kind))
  }

  fn markdown_fence(&mut self, token: &mut Token<'a>, line: Line<'a>) -> bool {
    if let Some(fence) = &self.fence {
      let closes = line.trimmed == fence.mark;
      if closes {
        token.keyword = fence.mark;
        token.text = Cow::Borrowed("");
        self.fence = None;
      }
      return closes;
    }
    let Some((mark, media_type)) = fence_of(line.trimmed) else {
      return false;
    };
    token.keyword = mark;
    token.text = Cow::Borrowed(media_type);
    self.fence = Some(Fence {
      mark,
      indent: line.indent,
    });
    true
  }
}

/// The code in `# language: code`.
fn language(line: &str) -> Option<&str> {
  let rest = line.strip_prefix('#')?.trim_start_matches(is_space);
  let rest = rest.strip_prefix("language")?.trim_start_matches(is_space);
  let code = rest.strip_prefix(':')?.trim_matches(is_space);
  let is_code = |c: char| c.is_ascii_alphabetic() || c == '-' || c == '_';
  (!code.is_empty() && code.chars().all(is_code)).then_some(code)
}

/// The tags before a comment.
fn tags(line: Line<'_>, number: usize) -> Result<Vec<Item>, Problem> {
  let mut before = '\0';
  let comment = line.trimmed.split_once(|c| {
    let found = c == '#' && is_space(before);
    before = c;
    found
  });
  let text = comment.map_or(line.trimmed, |(text, _)| text);
  let mut column = line.indent + 1;
  let mut tags = Vec::new();
  for tag in text.split('@') {
    let name = tag.trim_end_matches(is_space);
    if name.is_empty() {
      continue;
    }
    if name.contains(is_space) {
      let location = Location { line: number, column };
      return Err(Problem::at("A tag may not contain whitespace", location));
    }
    tags.push(Item {
      column,
      text: format!("@{name}"),
    });
    column += tag.chars().count() + 1;
  }
  Ok(tags)
}

/// The tags of Markdown, each in backticks.
fn markdown_tags(line: Line<'_>) -> Vec<Item> {
  let mut tags = Vec::new();
  let mut rest = line.trimmed;
  let mut read = line.indent;
  while let Some((before, after)) = rest.split_once("`@") {
    let Some((name, after)) = after.split_once('`') else {
      break;
    };
    let start = read + before.chars().count();
    if !name.is_empty() {
      tags.push(Item {
        column: start + 2,
        text: format!("@{name}"),
      });
    }
    read = start + name.chars().count() + 3;
    rest = after;
  }
  tags
}

/// Whether the cells are the line under the head of a Markdown table.
fn is_table_rule(cells: &[Item]) -> bool {
  cells.iter().any(|cell| {
    let dashes = cell.text.strip_prefix(':').unwrap_or(&cell.text);
    let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
    !dashes.is_empty() && dashes.bytes().all(|b| b == b'-')
  })
}

/// The backticks a line begins with, if they open a doc string, and the rest.
fn fence_of(line: &str) -> Option<(&str, &str)> {
  let length = line.bytes().take_while(|b| *b == b'`').count();
  (length >= 3).then(|| line.split_at_checked(length)).flatten()
}

/// What follows the mark of a list item, and the length of that mark.
fn bullet(line: &str) -> Option<(usize, &str)> {
  let rest = line.strip_prefix(['*', '+', '-'])?;
  let spaces = rest.chars().take_while(|c| is_space(*c)).count();
  Some((1 + spaces, rest.trim_start_matches(is_space)))
}

/// What follows the mark of a heading, and the length of that mark.
fn heading(line: &str) -> Option<(usize, &str)> {
  let rest = line.trim_start_matches('#');
  let level = line.len() - rest.len();
  let text = rest.strip_prefix(is_space)?;
  (1..=6).contains(&level).then_some((level + 1, text))
}
