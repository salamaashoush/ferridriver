//! Playwright's `string | RegExp` options, as a config file writes them.

use serde::{Deserialize, Deserializer, Serialize};

/// One entry of `testMatch` or `testIgnore`: a glob, or a regular expression tried against the
/// file's absolute path.
///
/// A config module writes the expression as a `RegExp`. The formats without one spell it
/// `{ regExp = "log\\.spec\\.ts$", flags = "i" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, expecting = "expected a glob or a regular expression")]
pub enum FilePattern {
  Glob(String),
  RegExp(RegExpPattern),
}

/// A JavaScript regular expression.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegExpPattern {
  #[serde(rename = "regExp")]
  pub source: String,
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub flags: String,
}

impl RegExpPattern {
  /// The expression in this runner's own syntax, its flags inline. `g` and `y` say where a
  /// search resumes and `u` how the source is read, none of which changes whether it matches.
  #[must_use]
  pub fn inline(&self) -> String {
    let flags: String = self.flags.chars().filter(|flag| "ims".contains(*flag)).collect();
    if flags.is_empty() {
      self.source.clone()
    } else {
      format!("(?{flags}:{})", self.source)
    }
  }
}

impl std::fmt::Display for FilePattern {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Glob(glob) => f.write_str(glob),
      Self::RegExp(RegExpPattern { source, flags }) => write!(f, "/{source}/{flags}"),
    }
  }
}

impl From<String> for FilePattern {
  fn from(glob: String) -> Self {
    Self::Glob(glob)
  }
}

impl From<&str> for FilePattern {
  fn from(glob: &str) -> Self {
    Self::Glob(glob.to_owned())
  }
}

impl PartialEq<&str> for FilePattern {
  fn eq(&self, other: &&str) -> bool {
    matches!(self, Self::Glob(glob) if glob == other)
  }
}

#[derive(Deserialize)]
#[serde(untagged, expecting = "expected a glob, a regular expression, or a list of them")]
enum FilePatterns {
  // Before `One`: serde reads a list of two as the two fields of a `RegExpPattern`.
  Many(Vec<FilePattern>),
  One(FilePattern),
}

pub(super) fn file_patterns<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<FilePattern>, D::Error> {
  Ok(optional_file_patterns(deserializer)?.unwrap_or_default())
}

pub(super) fn optional_file_patterns<'de, D: Deserializer<'de>>(
  deserializer: D,
) -> Result<Option<Vec<FilePattern>>, D::Error> {
  Ok(
    Option::<FilePatterns>::deserialize(deserializer)?.map(|patterns| match patterns {
      FilePatterns::One(pattern) => vec![pattern],
      FilePatterns::Many(patterns) => patterns,
    }),
  )
}

#[derive(Deserialize)]
#[serde(untagged, expecting = "expected a regular expression or a list of them")]
enum TitlePatterns {
  Many(Vec<TitlePattern>),
  One(TitlePattern),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TitlePattern {
  Source(String),
  RegExp(RegExpPattern),
}

/// Playwright's `grep` and `grepInvert`, `RegExp | RegExp[]`, as one expression.
pub(super) fn title_pattern<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
  let source = |pattern: &TitlePattern| match pattern {
    TitlePattern::Source(source) => source.clone(),
    TitlePattern::RegExp(pattern) => pattern.inline(),
  };
  Ok(match Option::<TitlePatterns>::deserialize(deserializer)? {
    Some(TitlePatterns::One(pattern)) => Some(source(&pattern)),
    Some(TitlePatterns::Many(patterns)) if patterns.is_empty() => None,
    Some(TitlePatterns::Many(patterns)) => {
      let sources: Vec<String> = patterns
        .iter()
        .map(|pattern| format!("(?:{})", source(pattern)))
        .collect();
      Some(sources.join("|"))
    },
    None => None,
  })
}
