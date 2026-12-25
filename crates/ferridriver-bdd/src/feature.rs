//! Feature file discovery and Gherkin parsing.

use std::path::PathBuf;
use std::sync::Arc;

use ferridriver::FerriError;
use ferridriver::error::Result;
use ferridriver_test::config::FilePattern;
use ferridriver_test::discovery::FileMatcher;

use crate::gherkin::{self, Child, Comment, Dialect, Feature, Ids, Location, Syntax, Tag};

/// A parsed `.feature` or `.feature.md` file.
#[derive(Debug, Clone)]
pub struct ParsedFeature {
  /// File path.
  pub path: PathBuf,
  pub feature: Feature,
  pub comments: Vec<Comment>,
  pub syntax: Syntax,
  /// The file as it was read, for a report that quotes it.
  pub source: Arc<str>,
  /// The ids that are left, for the scenarios it expands to.
  pub(crate) ids: Ids,
}

/// Where a tag was written.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SourceTag {
  pub name: String,
  pub line: usize,
}

impl From<&Tag> for SourceTag {
  fn from(tag: &Tag) -> Self {
    Self {
      name: tag.name.clone(),
      line: tag.location.line,
    }
  }
}

/// The tags of `children` and all below them.
fn tags_of(children: &[Child]) -> Vec<&Tag> {
  let mut tags = Vec::new();
  for child in children {
    match child {
      Child::Background(_) => {},
      Child::Scenario(scenario) => {
        tags.extend(&scenario.tags);
        tags.extend(scenario.examples.iter().flat_map(|examples| &examples.tags));
      },
      Child::Rule(rule) => {
        tags.extend(&rule.tags);
        tags.extend(tags_of(&rule.children));
      },
    }
  }
  tags
}

impl ParsedFeature {
  /// Read `source`, the file that is `document` in the run. `None` for a file
  /// that has no feature, which Cucumber passes over.
  fn read(
    path: PathBuf,
    source: &str,
    syntax: Syntax,
    language: &'static Dialect,
    document: u32,
  ) -> Result<Option<Self>> {
    let (parsed, ids) = gherkin::parse(source, syntax, language, Ids::of(document)).map_err(|error| {
      let problems = error.problems.iter().map(|problem| {
        let Location { line, column } = problem.location;
        format!("{}:{line}:{column}: {}", path.display(), problem.message)
      });
      FerriError::invalid_argument("feature", problems.collect::<Vec<_>>().join("\n"))
    })?;
    let Some(feature) = parsed.feature else {
      return Ok(None);
    };
    let read = Self {
      path,
      feature,
      comments: parsed.comments,
      syntax,
      source: Arc::from(source),
      ids,
    };
    read.check_conditions()?;
    Ok(Some(read))
  }

  /// Refuse a tag like `@skip(typo)`: with a condition that never holds it
  /// would silently do nothing.
  fn check_conditions(&self) -> Result<()> {
    for tag in self.feature.tags.iter().chain(tags_of(&self.feature.children)) {
      let condition = ["@skip(", "@fixme(", "@fail(", "@slow("]
        .iter()
        .find_map(|kind| tag.name.strip_prefix(kind)?.strip_suffix(')'));
      if let Some(unknown) = condition.and_then(ferridriver_test::worker::unknown_condition) {
        return Err(FerriError::invalid_argument(
          "tag",
          format!(
            "{}:{}: `{}` would never apply, as `{unknown}` is no condition. Conditions name a browser, \
             an operating system, `ci` or `env:NAME`; `!` negates and `+` joins",
            self.path.display(),
            tag.location.line,
            tag.name
          ),
        ));
      }
    }
    Ok(())
  }

  /// The comment on `line`, from its `#` on.
  #[must_use]
  pub fn comment_at(&self, line: usize) -> Option<&str> {
    let at = self
      .comments
      .binary_search_by_key(&line, |comment| comment.location.line);
    at.ok().map(|at| self.comments[at].text.trim())
  }
}

/// A collection of parsed features.
pub struct FeatureSet {
  pub features: Vec<ParsedFeature>,
}

impl FeatureSet {
  /// Discover the `.feature` and `.feature.md` files the glob patterns match.
  /// A folder stands for all of them below it.
  ///
  /// # Errors
  ///
  /// When a pattern is not a valid glob.
  pub fn discover(patterns: &[String], ignore: &[FilePattern]) -> Result<Vec<PathBuf>> {
    let ignore = FileMatcher::new(ignore);
    let absolute = |path: &PathBuf| std::path::absolute(path).unwrap_or_else(|_| path.clone());
    let mut files = Vec::new();

    for raw_pattern in patterns {
      let pattern = if std::path::Path::new(raw_pattern).is_dir() {
        format!("{}/**/*.feature*", raw_pattern.trim_end_matches('/'))
      } else {
        raw_pattern.clone()
      };

      let entries = glob::glob(&pattern)
        .map_err(|e| FerriError::invalid_argument("pattern", format!("invalid glob pattern \"{pattern}\": {e}")))?;

      for entry in entries {
        match entry {
          Ok(path) => {
            if Syntax::of(&path).is_some() && !ignore.matches(&absolute(&path)) {
              files.push(path);
            }
          },
          Err(e) => {
            tracing::warn!("glob error: {e}");
          },
        }
      }
    }

    files.sort();
    files.dedup();
    Ok(files)
  }

  /// Parse a list of feature files into a `FeatureSet`.
  ///
  /// When `language` is `Some("fr")`, all features default to that language's keywords.
  /// Individual features can still override via `# language: xx` comments.
  ///
  /// # Errors
  ///
  /// As [`Self::parse_with_language`].
  pub fn parse(files: Vec<PathBuf>) -> Result<Self> {
    Self::parse_with_language(files, None)
  }

  /// Parse feature files with an optional default language for i18n keyword support.
  ///
  /// Reads each file once from disk. When more than 4 files are parsed, parsing
  /// runs in parallel across scoped worker threads while preserving deterministic
  /// input path order.
  ///
  /// # Errors
  ///
  /// When `language` names no Gherkin dialect, or a file fails to read or parse.
  pub fn parse_with_language(files: Vec<PathBuf>, language: Option<&str>) -> Result<Self> {
    let language = dialect(language)?;
    let documents: Vec<(u32, PathBuf)> = (0..).zip(files).collect();
    let read = |chunk: &[(u32, PathBuf)]| -> Result<Vec<ParsedFeature>> {
      let read = chunk.iter().map(|(document, path)| {
        let source = std::fs::read_to_string(path)
          .map_err(|e| FerriError::backend(format!("failed to read {}: {e}", path.display())))?;
        let syntax = Syntax::of(path).unwrap_or_default();
        ParsedFeature::read(path.clone(), &source, syntax, language, *document)
      });
      read.filter_map(Result::transpose).collect()
    };
    if documents.len() <= 4 {
      return Ok(Self {
        features: read(&documents)?,
      });
    }

    let workers = std::thread::available_parallelism()
      .map_or(4, std::num::NonZeroUsize::get)
      .min(documents.len());
    let chunks = documents.chunks(documents.len().div_ceil(workers));
    let chunks: Vec<Result<Vec<ParsedFeature>>> = std::thread::scope(|scope| {
      let threads: Vec<_> = chunks.map(|chunk| scope.spawn(|| read(chunk))).collect();
      let joined = threads.into_iter().map(|thread| {
        thread
          .join()
          .unwrap_or_else(|_| Err(FerriError::backend("feature parser thread panicked")))
      });
      joined.collect()
    });
    let mut features = Vec::with_capacity(documents.len());
    for chunk in chunks {
      features.extend(chunk?);
    }
    Ok(Self { features })
  }

  /// Parse inline Gherkin text into a `FeatureSet`.
  ///
  /// # Errors
  ///
  /// When `text` is not valid Gherkin.
  pub fn parse_text(text: &str) -> Result<Self> {
    Self::parse_text_with_language(text, None)
  }

  /// Parse inline Gherkin text with an optional default language.
  ///
  /// # Errors
  ///
  /// When `language` is unsupported or `text` is not valid Gherkin.
  pub fn parse_text_with_language(text: &str, language: Option<&str>) -> Result<Self> {
    let path = PathBuf::from("<inline>");
    let feature = ParsedFeature::read(path, text, Syntax::Classic, dialect(language)?, 0)?;
    Ok(Self {
      features: feature.into_iter().collect(),
    })
  }

  /// Discover and parse `.feature` files with an optional default Gherkin language.
  ///
  /// # Errors
  ///
  /// As [`Self::discover`] and [`Self::parse_with_language`].
  pub fn discover_and_parse_with_language(
    patterns: &[String],
    ignore: &[FilePattern],
    language: Option<&str>,
  ) -> Result<Self> {
    let files = Self::discover(patterns, ignore)?;
    if files.is_empty() {
      tracing::warn!("no .feature files found matching patterns: {patterns:?}");
    }
    Self::parse_with_language(files, language)
  }
}

fn dialect(language: Option<&str>) -> Result<&'static Dialect> {
  let code = language.unwrap_or("en");
  gherkin::dialect(code).ok_or_else(|| FerriError::unsupported(format!("unsupported language \"{code}\"")))
}

#[cfg(test)]
mod tests {
  #[test]
  fn a_tag_with_an_unknown_condition_is_refused_where_it_is_written() {
    let source = |tag: &str| format!("Feature: Pay\n\n  {tag}\n  Scenario: Card\n    Given a card\n");
    for tag in ["@skip(flaky)", "@slow(ci+typo)", "@fixme(!nowhere)", "@fail(env:)"] {
      let error = FeatureSet::parse_text(&source(tag))
        .err()
        .map(|error| error.to_string());
      let error = error.unwrap_or_default();
      assert!(error.contains(&format!("<inline>:3: `{tag}`")), "{tag}: {error}");
    }
    for tag in ["@skip(webkit)", "@slow(!ci+env:SLOW)", "@skip", "@issue(typo)"] {
      assert!(FeatureSet::parse_text(&source(tag)).is_ok(), "{tag}");
    }
  }

  use super::*;

  #[test]
  fn discover_and_parse_with_language_parses_french_features() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bonjour.feature");
    std::fs::write(
      &path,
      "Fonctionnalité: Salutations\n  Scénario: Dire bonjour\n    Soit un utilisateur\n",
    )
    .unwrap();

    let patterns = vec![dir.path().to_string_lossy().into_owned()];
    let set = FeatureSet::discover_and_parse_with_language(&patterns, &[], Some("fr")).unwrap();
    assert_eq!(set.features.len(), 1);
    assert_eq!(set.features[0].feature.name, "Salutations");
    assert_eq!(set.features[0].path, path);
  }

  #[test]
  fn parallel_parse_preserves_deterministic_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut paths = Vec::new();
    for i in 0..8 {
      let path = dir.path().join(format!("f_{i:02}.feature"));
      std::fs::write(
        &path,
        format!("Feature: Feature {i}\n  Scenario: S{i}\n    Given step {i}\n"),
      )
      .unwrap();
      paths.push(path);
    }

    let set = FeatureSet::parse(paths.clone()).unwrap();
    let names: Vec<&str> = set.features.iter().map(|f| f.feature.name.as_str()).collect();
    assert_eq!(
      names,
      vec![
        "Feature 0",
        "Feature 1",
        "Feature 2",
        "Feature 3",
        "Feature 4",
        "Feature 5",
        "Feature 6",
        "Feature 7",
      ]
    );
    for (parsed, expected_path) in set.features.iter().zip(paths.iter()) {
      assert_eq!(&parsed.path, expected_path);
    }
  }

  #[test]
  fn discover_respects_ignore_globs() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("keep.feature"), "Feature: Keep\n").unwrap();
    std::fs::write(dir.path().join("skip.feature"), "Feature: Skip\n").unwrap();

    let patterns = vec![dir.path().to_string_lossy().into_owned()];
    let ignore = [FilePattern::from("**/skip.feature")];
    let found = FeatureSet::discover(&patterns, &ignore).unwrap();
    assert_eq!(found.len(), 1);
    assert!(found[0].ends_with("keep.feature"));
  }
}
