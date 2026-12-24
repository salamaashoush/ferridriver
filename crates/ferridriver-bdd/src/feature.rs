//! Feature file discovery and Gherkin parsing.

use std::path::PathBuf;

use ferridriver::FerriError;
use ferridriver::error::Result;
use ferridriver_test::config::FilePattern;
use ferridriver_test::discovery::FileMatcher;

/// A parsed `.feature` file.
pub struct ParsedFeature {
  /// File path.
  pub path: PathBuf,
  /// Parsed Gherkin feature AST.
  pub feature: gherkin::Feature,
  /// The file's own lines, 1-indexed by [`ParsedFeature::line`].
  ///
  /// The `gherkin` crate's AST carries neither comments nor tag
  /// positions, and a table knows only where it starts — so a
  /// `# title-format:` comment, a `tags[].line` in a cucumber-json
  /// document and an Examples ROW's line all have to be read back off
  /// the source.
  lines: Vec<String>,
}

/// Where a tag was written.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SourceTag {
  pub name: String,
  pub line: usize,
}

impl ParsedFeature {
  fn with_source(path: PathBuf, feature: gherkin::Feature, source: &str) -> Self {
    Self {
      path,
      feature,
      lines: source.lines().map(ToString::to_string).collect(),
    }
  }

  /// Refuse a tag like `@skip(typo)`: with a condition that never holds it
  /// would silently do nothing.
  fn check_conditions(&self) -> Result<()> {
    let scenario_tags = |scenario: &'_ gherkin::Scenario| {
      let own = (scenario.position.line, scenario.tags.clone());
      let examples = scenario
        .examples
        .iter()
        .map(|table| (table.position.line, table.tags.clone()));
      std::iter::once(own).chain(examples).collect::<Vec<_>>()
    };
    let mut written = vec![(self.feature.position.line, self.feature.tags.clone())];
    written.extend(self.feature.scenarios.iter().flat_map(scenario_tags));
    for rule in &self.feature.rules {
      written.push((rule.position.line, rule.tags.clone()));
      written.extend(rule.scenarios.iter().flat_map(scenario_tags));
    }
    for tag in written.iter().flat_map(|(line, tags)| self.tag_lines(*line, tags)) {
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
            tag.line,
            tag.name
          ),
        ));
      }
    }
    Ok(())
  }

  /// The file's `line`th line (1-indexed), if it has one.
  #[must_use]
  pub fn line(&self, line: usize) -> Option<&str> {
    line
      .checked_sub(1)
      .and_then(|index| self.lines.get(index))
      .map(String::as_str)
  }

  /// The comment on `line`, without its leading `#`-run trimmed — the
  /// text as `playwright-bdd` reads it, `# title-format: ...` included.
  #[must_use]
  pub fn comment_at(&self, line: usize) -> Option<&str> {
    let text = self.line(line)?.trim();
    text.starts_with('#').then_some(text)
  }

  /// The line each of `tags` was written on, searching upward from the
  /// keyword at `keyword_line` over the contiguous run of tag and
  /// comment lines above it. A tag the run does not mention is left
  /// without a line, which is what Cucumber itself emits for one it
  /// cannot place.
  #[must_use]
  pub fn tag_lines(&self, keyword_line: usize, tags: &[String]) -> Vec<SourceTag> {
    let mut found: rustc_hash::FxHashMap<&str, usize> = rustc_hash::FxHashMap::default();
    let mut line = keyword_line.saturating_sub(1);
    while line >= 1 {
      let Some(text) = self.line(line).map(str::trim) else {
        break;
      };
      if text.is_empty() || text.starts_with('#') {
        line -= 1;
        continue;
      }
      if !text.starts_with('@') {
        break;
      }
      for word in text.split_whitespace() {
        found.entry(word.trim_start_matches('@')).or_insert(line);
      }
      line -= 1;
    }
    tags
      .iter()
      .map(|tag| {
        let bare = tag.trim_start_matches('@');
        SourceTag {
          name: if tag.starts_with('@') {
            tag.clone()
          } else {
            format!("@{tag}")
          },
          line: found.get(bare).copied().unwrap_or_default(),
        }
      })
      .collect()
  }

  /// The line of each row of the table starting at `table_line`. Read
  /// off the source rather than counted, because Gherkin allows a
  /// comment or a blank line between two rows.
  #[must_use]
  pub fn table_row_lines(&self, table_line: usize, rows: usize) -> Vec<usize> {
    let mut lines = Vec::with_capacity(rows);
    let mut line = table_line;
    while lines.len() < rows {
      let Some(text) = self.line(line).map(str::trim) else {
        break;
      };
      if text.starts_with('|') {
        lines.push(line);
      } else if !text.is_empty() && !text.starts_with('#') {
        break;
      }
      line += 1;
    }
    // A table the source cannot account for (an inline feature built by
    // a test) still needs one line per row.
    while lines.len() < rows {
      lines.push(table_line + lines.len());
    }
    lines
  }

  /// Extract a step's doc string from source lines, returning `(content, media_type, opening_line)`.
  ///
  /// The `gherkin` 0.16 crate does not separate a doc string's media type
  /// (e.g. `"""json` or `` ```xml ``) from its body, nor does it record the
  /// fence's line number. Reading the fence directly off the source lines
  /// recovers both cleanly and dedents the body per the Gherkin specification.
  #[must_use]
  pub fn extract_docstring(&self, step_line: usize, fallback: &str) -> (String, Option<String>, usize) {
    let mut line = step_line + 1;
    let (opening_line, fence, indent, media_type) = loop {
      let Some(raw) = self.line(line) else {
        return (fallback.to_string(), None, step_line + 1);
      };
      let trimmed = raw.trim();
      if trimmed.is_empty() || trimmed.starts_with('#') {
        line += 1;
        continue;
      }
      let trimmed_start = raw.trim_start();
      let fence = if trimmed_start.starts_with("\"\"\"") {
        "\"\"\""
      } else if trimmed_start.starts_with("```") {
        "```"
      } else {
        return (fallback.to_string(), None, step_line + 1);
      };
      let indent = raw.chars().take_while(|c| c.is_whitespace()).count();
      let after_fence = trimmed_start.strip_prefix(fence).unwrap_or("").trim();
      let media_type = (!after_fence.is_empty()).then(|| after_fence.to_string());
      break (line, fence, indent, media_type);
    };

    let escaped_fence = if fence == "\"\"\"" { "\\\"\\\"\\\"" } else { "\\`\\`\\`" };
    let mut body_lines = Vec::new();
    let mut cursor = opening_line + 1;
    let mut closed = false;
    while let Some(raw) = self.line(cursor) {
      let trimmed = raw.trim();
      if trimmed == fence {
        closed = true;
        break;
      }
      let dedented = strip_leading_whitespace(raw, indent);
      let unescaped = if dedented.contains(escaped_fence) {
        dedented.replace(escaped_fence, fence)
      } else {
        dedented.to_string()
      };
      body_lines.push(unescaped);
      cursor += 1;
    }

    if !closed {
      return (fallback.to_string(), media_type, opening_line);
    }

    (body_lines.join("\n"), media_type, opening_line)
  }
}

/// Strip up to `max_chars` leading whitespace characters from `line`.
fn strip_leading_whitespace(line: &str, max_chars: usize) -> &str {
  let mut remaining = line;
  let mut stripped = 0;
  while stripped < max_chars {
    let mut chars = remaining.chars();
    match chars.next() {
      Some(c) if c.is_whitespace() => {
        remaining = chars.as_str();
        stripped += 1;
      },
      _ => break,
    }
  }
  remaining
}

/// A collection of parsed features.
pub struct FeatureSet {
  pub features: Vec<ParsedFeature>,
}

impl FeatureSet {
  /// Discover `.feature` files matching the given glob patterns.
  ///
  /// If a pattern is a directory path (no glob chars, exists as dir), it is
  /// automatically expanded to `<dir>/**/*.feature` so users can pass bare
  /// directory paths like `tests/features/` or `tests/features`.
  ///
  /// # Errors
  ///
  /// When a pattern is not a valid glob.
  pub fn discover(patterns: &[String], ignore: &[FilePattern]) -> Result<Vec<PathBuf>> {
    let ignore = FileMatcher::new(ignore);
    let absolute = |path: &PathBuf| std::path::absolute(path).unwrap_or_else(|_| path.clone());
    let mut files = Vec::new();

    for raw_pattern in patterns {
      // If the pattern is a directory, expand to recursive glob.
      let pattern = if std::path::Path::new(raw_pattern).is_dir() {
        let trimmed = raw_pattern.trim_end_matches('/');
        format!("{trimmed}/**/*.feature")
      } else {
        raw_pattern.clone()
      };

      let entries = glob::glob(&pattern)
        .map_err(|e| FerriError::invalid_argument("pattern", format!("invalid glob pattern \"{pattern}\": {e}")))?;

      for entry in entries {
        match entry {
          Ok(path) => {
            if path.extension().and_then(|e| e.to_str()) == Some("feature") && !ignore.matches(&absolute(&path)) {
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
    if let Some(lang) = language {
      gherkin::GherkinEnv::new(lang)
        .map_err(|e| FerriError::unsupported(format!("unsupported language \"{lang}\": {e}")))?;
    }

    if files.len() <= 4 {
      let mut features = Vec::with_capacity(files.len());
      for path in files {
        features.push(parse_one_file(path, language)?);
      }
      return Ok(Self { features });
    }

    let workers = std::thread::available_parallelism()
      .map_or(4, std::num::NonZeroUsize::get)
      .min(files.len());
    let chunk_size = files.len().div_ceil(workers);

    let chunk_results: Vec<Result<Vec<ParsedFeature>>> = std::thread::scope(|scope| {
      let mut handles = Vec::with_capacity(workers);
      for chunk in files.chunks(chunk_size) {
        handles.push(scope.spawn(move || {
          let mut parsed = Vec::with_capacity(chunk.len());
          for path in chunk {
            parsed.push(parse_one_file(path.clone(), language)?);
          }
          Ok(parsed)
        }));
      }
      handles
        .into_iter()
        .map(|h| {
          h.join()
            .unwrap_or_else(|_| Err(FerriError::backend("feature parser thread panicked")))
        })
        .collect()
    });

    let mut features = Vec::with_capacity(files.len());
    for chunk in chunk_results {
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
    let env = build_gherkin_env(language)?;
    let feature = gherkin::Feature::parse(text, env)
      .map_err(|e| FerriError::backend(format!("failed to parse Gherkin text: {e}")))?;
    let parsed = ParsedFeature::with_source(PathBuf::from("<inline>"), feature, text);
    parsed.check_conditions()?;
    Ok(Self { features: vec![parsed] })
  }

  /// Discover and parse in one step.
  ///
  /// # Errors
  ///
  /// As [`Self::discover`] and [`Self::parse`].
  pub fn discover_and_parse(patterns: &[String], ignore: &[FilePattern]) -> Result<Self> {
    Self::discover_and_parse_with_language(patterns, ignore, None)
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

fn build_gherkin_env(language: Option<&str>) -> Result<gherkin::GherkinEnv> {
  if let Some(lang) = language {
    gherkin::GherkinEnv::new(lang).map_err(|e| FerriError::unsupported(format!("unsupported language \"{lang}\": {e}")))
  } else {
    Ok(gherkin::GherkinEnv::default())
  }
}

fn parse_one_file(path: PathBuf, language: Option<&str>) -> Result<ParsedFeature> {
  let source = std::fs::read_to_string(&path)
    .map_err(|e| FerriError::backend(format!("failed to read {}: {e}", path.display())))?;
  let env = build_gherkin_env(language)?;
  let mut feature = gherkin::Feature::parse(&source, env)
    .map_err(|e| FerriError::backend(format!("failed to parse {}: {e}", path.display())))?;
  feature.path = Some(path.clone());
  let parsed = ParsedFeature::with_source(path, feature, &source);
  parsed.check_conditions()?;
  Ok(parsed)
}

/// Extract tags from a Gherkin feature/scenario as `@tag` strings.
#[must_use]
pub fn extract_tags(tags: &[String]) -> Vec<String> {
  tags
    .iter()
    .map(|t| if t.starts_with('@') { t.clone() } else { format!("@{t}") })
    .collect()
}

/// Convert a `gherkin::Table` into a `DataTable`.
#[must_use]
pub fn table_to_vec(table: &gherkin::Table) -> crate::data_table::DataTable {
  crate::data_table::DataTable::new(table.rows.clone())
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
    assert_eq!(set.features[0].feature.path.as_deref(), Some(path.as_path()));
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
      assert_eq!(parsed.feature.path.as_deref(), Some(expected_path.as_path()));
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
