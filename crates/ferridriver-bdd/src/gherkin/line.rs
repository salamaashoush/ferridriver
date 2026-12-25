//! One line of a feature file.

use super::ast::Location;

/// What JavaScript's `\s` is, which Cucumber's parsers go by.
pub(super) fn is_space(c: char) -> bool {
  (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// Something written on a line, by the column it starts at.
#[derive(Debug, Clone)]
pub(super) struct Item {
  pub(super) column: usize,
  pub(super) text: String,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Line<'a> {
  pub(super) text: &'a str,
  /// `text` from its first character that is no space.
  pub(super) trimmed: &'a str,
  /// The characters before that.
  pub(super) indent: usize,
}

impl<'a> Line<'a> {
  pub(super) fn new(text: &'a str) -> Self {
    let trimmed = text.trim_start_matches(is_space);
    let indent = text.chars().take_while(|c| is_space(*c)).count();
    Self { text, trimmed, indent }
  }

  pub(super) fn is_empty(&self) -> bool {
    self.trimmed.is_empty()
  }

  /// The line without `indent` characters, or without all of its indent when
  /// it has fewer.
  pub(super) fn without_indent(&self, indent: usize) -> &'a str {
    if indent > self.indent {
      return self.trimmed;
    }
    let mut rest = self.text.chars();
    rest.by_ref().take(indent).for_each(drop);
    rest.as_str()
  }

  /// The cells between the pipes of a table row.
  pub(super) fn cells(&self) -> Vec<Item> {
    let around = |c: char| matches!(c, ' ' | '\t' | '\u{b}' | '\u{c}' | '\r' | '\u{85}' | '\u{a0}');
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut in_table = false;
    let mut start = 1;
    let mut chars = self.trimmed.chars().enumerate();
    while let Some((at, c)) = chars.next() {
      match c {
        '|' => {
          if in_table {
            let text = cell.trim_start_matches(around);
            let column = self.indent + start + cell.chars().count() - text.chars().count();
            let text = text.trim_end_matches(around).to_string();
            cells.push(Item { column, text });
          }
          in_table = true;
          cell.clear();
          start = at + 2;
        },
        '\\' => match chars.next() {
          Some((_, 'n')) => cell.push('\n'),
          Some((_, escaped @ ('|' | '\\'))) => cell.push(escaped),
          Some((_, other)) => cell.extend(['\\', other]),
          None => cell.push('\\'),
        },
        _ => cell.push(c),
      }
    }
    cells
  }
}

/// A line that has been recognised, and what it says.
#[derive(Debug, Clone)]
pub(super) struct Token<'a> {
  /// `None` past the last line.
  pub(super) line: Option<Line<'a>>,
  pub(super) location: Location,
  pub(super) keyword: &'a str,
  pub(super) keyword_type: super::KeywordType,
  pub(super) text: std::borrow::Cow<'a, str>,
  pub(super) items: Vec<Item>,
}

impl<'a> Token<'a> {
  pub(super) fn new(line: Option<Line<'a>>, number: usize) -> Self {
    Self {
      line,
      location: Location {
        line: number,
        column: 0,
      },
      keyword: "",
      keyword_type: super::KeywordType::Unknown,
      text: std::borrow::Cow::Borrowed(""),
      items: Vec::new(),
    }
  }
}
