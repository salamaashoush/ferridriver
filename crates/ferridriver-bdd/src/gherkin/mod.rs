//! Reads Gherkin as Cucumber does. `grammar.rs` and `dialects.rs` are written
//! from Cucumber's own by `scripts/gherkin.py`, and `tests/gherkin.rs` holds
//! this to its test data.

mod ast;
mod dialects;
#[rustfmt::skip]
mod grammar;
mod line;
mod matcher;
mod parser;

pub use ast::{
  Background, Child, Comment, DataTable, DocString, Document, Examples, Feature, Id, Ids, KeywordType, Location, Rule,
  Scenario, Step, TableCell, TableRow, Tag,
};
pub use dialects::Dialect;
pub use matcher::{dialect, dialects};

/// How a file is written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Syntax {
  /// `.feature`
  #[default]
  Classic,
  /// `.feature.md`: headings, lists and tables, with prose between them.
  Markdown,
}

impl Syntax {
  /// The one the name of a file asks for, `None` for no feature file.
  #[must_use]
  pub fn of(path: &std::path::Path) -> Option<Self> {
    let name = path.file_name()?.to_str()?;
    if name.ends_with(".feature.md") {
      Some(Self::Markdown)
    } else {
      name.ends_with(".feature").then_some(Self::Classic)
    }
  }
}

/// Something wrong with a file, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
  pub location: Location,
  pub message: String,
}

impl Problem {
  fn at(message: impl Into<String>, location: Location) -> Self {
    Self {
      location,
      message: message.into(),
    }
  }

  fn language(code: &str, location: Location) -> Self {
    Self::at(format!("Language not supported: {code}"), location)
  }

  fn unexpected(token: &line::Token<'_>, expected: &str) -> Self {
    let Some(line) = token.line else {
      return Self::at(format!("unexpected end of file, expected: {expected}"), token.location);
    };
    let found = line.trimmed.trim_end_matches(line::is_space);
    let location = Location {
      line: token.location.line,
      column: line.indent + 1,
    };
    Self::at(format!("expected: {expected}, got '{found}'"), location)
  }
}

impl std::fmt::Display for Problem {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let Location { line, column } = self.location;
    write!(f, "({line}:{column}): {}", self.message)
  }
}

/// Everything found wrong with a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
  pub problems: Vec<Problem>,
}

impl std::fmt::Display for ParseError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    for (at, problem) in self.problems.iter().enumerate() {
      let separator = if at == 0 { "" } else { "\n" };
      write!(f, "{separator}{problem}")?;
    }
    Ok(())
  }
}

impl std::error::Error for ParseError {}

/// Read `source`, whose keywords are those of `language` unless it names
/// another. The ids that are left are for what is made of the document.
///
/// # Errors
///
/// With all that is wrong with the file.
pub fn parse(
  source: &str,
  syntax: Syntax,
  language: &'static Dialect,
  ids: Ids,
) -> Result<(Document, Ids), ParseError> {
  parser::Parser::new(source, matcher::Matcher::new(language, syntax), ids).run()
}
