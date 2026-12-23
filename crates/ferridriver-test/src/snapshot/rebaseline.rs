//! New templates for the `toMatchAriaSnapshot(...)` calls that carry
//! theirs in the source, collected while the tests run and written once
//! they are done. Playwright's `runner/rebase.ts`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::config::{TestConfig, UpdateSnapshotsMode, UpdateSourceMethod};

const MATCHER: &str = "toMatchAriaSnapshot";

/// Where a call was written: its line and column, counted from one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenAt {
  pub file: PathBuf,
  pub line: u32,
  pub column: u32,
}

/// The new templates of one file, by line and column.
type Templates = BTreeMap<(u32, u32), String>;

/// By file, then by position, so a test that ran in several projects or
/// attempts suggests one change.
static SUGGESTED: Mutex<BTreeMap<PathBuf, Templates>> = Mutex::new(BTreeMap::new());

/// Suggest `snapshot` as the template of the call at `at`.
pub(super) fn suggest(at: &WrittenAt, snapshot: &str) {
  let mut suggested = SUGGESTED.lock().unwrap_or_else(PoisonError::into_inner);
  suggested
    .entry(at.file.clone())
    .or_default()
    .entry((at.line, at.column))
    .or_insert_with(|| snapshot.to_string());
}

/// How a run writes what its tests suggested.
#[derive(Clone)]
pub(crate) struct Rebaseline {
  method: UpdateSourceMethod,
  enabled: bool,
  patch_file: PathBuf,
}

impl Rebaseline {
  /// Start a run under `config`, forgetting what an earlier one left.
  pub(crate) fn begin(config: &TestConfig) -> Self {
    SUGGESTED.lock().unwrap_or_else(PoisonError::into_inner).clear();
    Self {
      method: config.update_source_method,
      enabled: config.update_snapshots != UpdateSnapshotsMode::None,
      patch_file: config.output_dir.join("rebaselines.patch"),
    }
  }

  /// Write the new templates and say on stderr where they went.
  pub(crate) fn finish(&self) {
    let suggested = std::mem::take(&mut *SUGGESTED.lock().unwrap_or_else(PoisonError::into_inner));
    if !self.enabled || suggested.is_empty() {
      return;
    }
    match self.write(&suggested) {
      Ok(message) => eprint!("{message}"),
      Err(error) => eprintln!("Error: could not write the new baselines: {error}"),
    }
  }

  fn write(&self, suggested: &BTreeMap<PathBuf, Templates>) -> std::io::Result<String> {
    use std::fmt::Write as _;
    let cwd = std::env::current_dir()?;
    let shown = |path: &Path| path.strip_prefix(&cwd).unwrap_or(path).display().to_string();
    let mut message = String::from("\nNew baselines created for:\n\n");
    let mut patches = Vec::new();
    for (file, templates) in suggested {
      let source = std::fs::read_to_string(file)?;
      let updated = rewrite(&source, templates);
      let _ = writeln!(message, "  {}", shown(file));
      match self.method {
        UpdateSourceMethod::Overwrite => std::fs::write(file, updated)?,
        UpdateSourceMethod::ThreeWay => std::fs::write(file, with_conflict_markers(&source, &updated))?,
        UpdateSourceMethod::Patch => {
          let root = git_root(file).unwrap_or(&cwd);
          patches.push(patch(file.strip_prefix(root).unwrap_or(file), &source, &updated));
        },
      }
    }
    if self.method == UpdateSourceMethod::Patch {
      if let Some(folder) = self.patch_file.parent() {
        std::fs::create_dir_all(folder)?;
      }
      std::fs::write(&self.patch_file, patches.join("\n"))?;
      let _ = writeln!(message, "\n  git apply {}", shown(&self.patch_file));
    }
    message.push('\n');
    Ok(message)
  }
}

/// `source` with the first argument of each call replaced.
fn rewrite(source: &str, templates: &Templates) -> String {
  let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
  for ((line, column), snapshot) in templates {
    let Some((call, argument)) = find_argument(source, *line, *column) else {
      tracing::warn!(line, column, "no {MATCHER} template to update here");
      continue;
    };
    if edits.iter().any(|(range, _)| *range == argument) {
      continue;
    }
    let line_start = source
      .get(..call)
      .unwrap_or_default()
      .rfind('\n')
      .map_or(0, |newline| newline + 1);
    let indent: String = rest_of(source, line_start)
      .chars()
      .take_while(|c| matches!(c, ' ' | '\t'))
      .collect();
    edits.push((argument, template_literal(snapshot, &indent)));
  }
  edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
  let mut updated = source.to_string();
  for (range, text) in edits {
    updated.replace_range(range, &text);
  }
  updated
}

fn template_literal(snapshot: &str, indent: &str) -> String {
  let escaped = snapshot.replace('\\', "\\\\").replace('`', "\\`").replace("${", "\\${");
  let body: Vec<String> = escaped.lines().map(|line| format!("{indent}  {line}")).collect();
  format!("`\n{}\n{indent}`", body.join("\n"))
}

/// The matcher's name in the call at a position, and the literal it was
/// given. The position is of some part of the call, so the name nearest to
/// it on its line counts, or else the next one below.
fn find_argument(source: &str, line: u32, column: u32) -> Option<(usize, std::ops::Range<usize>)> {
  let line_start = source
    .split_inclusive('\n')
    .take(usize::try_from(line).ok()?.checked_sub(1)?)
    .map(str::len)
    .sum::<usize>();
  let line_end = rest_of(source, line_start)
    .find('\n')
    .map_or(source.len(), |length| line_start + length);
  let at = line_start + usize::try_from(column).ok()?.saturating_sub(1);
  let call = source
    .get(line_start..line_end)?
    .match_indices(MATCHER)
    .map(|(offset, _)| line_start + offset)
    .min_by_key(|start| {
      let end = start + MATCHER.len();
      if at < *start {
        start - at
      } else {
        at.saturating_sub(end)
      }
    })
    .or_else(|| rest_of(source, line_end).find(MATCHER).map(|offset| line_end + offset))?;
  let open = skip_blank(source, call + MATCHER.len());
  let start = skip_blank(source, rest_of(source, open).strip_prefix('(').map(|_| open + 1)?);
  let end = literal_end(source, start)?;
  Some((call, start..end))
}

/// `source` from `at` on; nothing past its end.
fn rest_of(source: &str, at: usize) -> &str {
  source.get(at..).unwrap_or_default()
}

/// Past whitespace and comments from `at`.
fn skip_blank(source: &str, mut at: usize) -> usize {
  loop {
    let rest = rest_of(source, at);
    let blank = rest.len() - rest.trim_start().len();
    at += blank;
    let rest = rest_of(source, at);
    if rest.starts_with("//") {
      at += rest.find('\n').unwrap_or(rest.len());
    } else if rest.starts_with("/*") {
      at += rest.find("*/").map_or(rest.len(), |end| end + 2);
    } else if blank == 0 {
      return at;
    }
  }
}

/// Where the string or template literal that opens at `start` ends.
fn literal_end(source: &str, start: usize) -> Option<usize> {
  let quote = rest_of(source, start)
    .chars()
    .next()
    .filter(|c| matches!(c, '\'' | '"' | '`'))?;
  let mut at = start + 1;
  while let Some(c) = rest_of(source, at).chars().next() {
    at += c.len_utf8();
    if c == '\\' {
      at += rest_of(source, at).chars().next()?.len_utf8();
    } else if c == quote {
      return Some(at);
    } else if quote == '`' && c == '$' && rest_of(source, at).starts_with('{') {
      at = expression_end(source, at + 1)?;
    }
  }
  None
}

/// Past the `}` that closes a template literal's expression.
fn expression_end(source: &str, mut at: usize) -> Option<usize> {
  let mut depth = 1usize;
  while let Some(c) = rest_of(source, at).chars().next() {
    if matches!(c, '\'' | '"' | '`') {
      at = literal_end(source, at)?;
      continue;
    }
    at += c.len_utf8();
    match c {
      '{' => depth += 1,
      '}' => {
        depth -= 1;
        if depth == 0 {
          return Some(at);
        }
      },
      _ => {},
    }
  }
  None
}

fn git_root(file: &Path) -> Option<&Path> {
  file.ancestors().skip(1).find(|folder| folder.join(".git").exists())
}

fn patch(name: &Path, before: &str, after: &str) -> String {
  let name = name.to_string_lossy().replace('\\', "/");
  let hunks = similar::TextDiff::from_lines(before, after)
    .unified_diff()
    .context_radius(3)
    .to_string();
  format!("diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n{hunks}")
}

fn with_conflict_markers(before: &str, after: &str) -> String {
  let diff = similar::TextDiff::from_lines(before, after);
  let mut merged = String::with_capacity(before.len() + after.len());
  for op in diff.ops() {
    let old: String = op.old_range().filter_map(|line| diff.old_slice(line)).collect();
    if op.tag() == similar::DiffTag::Equal {
      merged.push_str(&old);
      continue;
    }
    let new: String = op.new_range().filter_map(|line| diff.new_slice(line)).collect();
    merged.push_str("<<<<<<< HEAD\n");
    merged.push_str(&old);
    merged.push_str("=======\n");
    merged.push_str(&new);
    merged.push_str(">>>>>>> SNAPSHOT\n");
  }
  merged
}

#[cfg(test)]
mod tests {
  use super::*;

  fn at(line: u32, column: u32, snapshot: &str) -> BTreeMap<(u32, u32), String> {
    BTreeMap::from([((line, column), snapshot.to_string())])
  }

  #[test]
  fn a_template_is_replaced_and_indented_as_its_call() {
    let source = "test('a', async () => {\n  await expect(page).toMatchAriaSnapshot(`\n    - old ${ {a: '}'}.a }\n  `, { timeout: 1 });\n});\n";
    let updated = rewrite(source, &at(2, 22, "- list:\n  - text: \"`${x}\\\""));
    assert_eq!(
      updated,
      "test('a', async () => {\n  await expect(page).toMatchAriaSnapshot(`\n    - list:\n      - text: \"\\`\\${x}\\\\\"\n  `, { timeout: 1 });\n});\n"
    );
  }

  #[test]
  fn the_call_is_found_from_any_part_of_it() {
    for source in [
      "await expect(x).toMatchAriaSnapshot('');",
      "await expect(x).toMatchAriaSnapshot( /* none yet */ \"\" );",
      "await expect(x)\n  .toMatchAriaSnapshot(\n    // here\n    '');",
    ] {
      assert!(rewrite(source, &at(1, 7, "- a")).contains("- a\n"), "{source}");
    }
    let two = "f(expect(a).toMatchAriaSnapshot(''), expect(b).toMatchAriaSnapshot(''));";
    assert!(
      rewrite(two, &at(1, 48, "- b"))
        .starts_with("f(expect(a).toMatchAriaSnapshot(''), expect(b).toMatchAriaSnapshot(`")
    );
    let variable = "expect(a).toMatchAriaSnapshot(expected);";
    assert_eq!(rewrite(variable, &at(1, 11, "- a")), variable);
  }

  #[test]
  fn a_change_is_a_patch_or_a_conflict() {
    let (before, after) = ("a\nb\nc\n", "a\nB\nc\n");
    assert_eq!(
      patch(Path::new("e2e/x.spec.ts"), before, after),
      "diff --git a/e2e/x.spec.ts b/e2e/x.spec.ts\n--- a/e2e/x.spec.ts\n+++ b/e2e/x.spec.ts\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n"
    );
    assert_eq!(
      with_conflict_markers(before, after),
      "a\n<<<<<<< HEAD\nb\n=======\nB\n>>>>>>> SNAPSHOT\nc\n"
    );
  }
}
