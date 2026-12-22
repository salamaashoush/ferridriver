//! File watcher for watch mode: detects file changes, classifies them,
//! and sends events through an async channel with debounce.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::FilePattern;
use crate::discovery::FileMatcher;
use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch, DebouncedEventKind, new_debouncer};

/// What kind of file changed.
#[derive(Debug, Clone)]
pub enum ChangeKind {
  /// A test file matching `test_match` globs.
  TestFile(PathBuf),
  /// A source file (any .rs/.ts/.js not matching test globs).
  SourceFile(PathBuf),
  /// A BDD `.feature` file.
  FeatureFile(PathBuf),
  /// A BDD step definition file.
  StepFile(PathBuf),
  /// Config file (`ferridriver.config.toml` or `.json`), or changes the system lost track of:
  /// either way, anything may be different.
  Config,
}

/// Default directories to ignore (checked as path segments, no allocation).
const DEFAULT_IGNORE_SEGMENTS: &[&str] = &["target", "node_modules", ".git", "test-results", "dist", ".next"];

/// Whether a path goes through a directory that is never watched.
fn is_ignored(path: &Path) -> bool {
  path.components().any(
    |c| matches!(c, std::path::Component::Normal(s) if DEFAULT_IGNORE_SEGMENTS.iter().any(|ignored| s == *ignored)),
  )
}

/// File watcher with debounce and change classification.
pub struct FileWatcher {
  rx: async_channel::Receiver<ChangeKind>,
  // Keep the debouncer alive — dropping it stops watching.
  _debouncer: notify_debouncer_mini::Debouncer<notify::RecommendedWatcher>,
}

impl FileWatcher {
  /// Create a new file watcher on the given root directory.
  ///
  /// Changes are classified using `test_match` globs from the config.
  /// Debounce window is 100ms.
  ///
  /// # Errors
  ///
  /// Returns an error if the watcher cannot be created or the path cannot be watched.
  /// Create a new file watcher.
  ///
  /// * `root` — Directory to watch recursively.
  /// * `test_match` — What identifies a test file.
  /// * `test_ignore` — Files whose changes do not matter.
  pub fn new(root: &Path, test_match: &[FilePattern], test_ignore: &[FilePattern]) -> ferridriver::error::Result<Self> {
    use ferridriver::FerriError;
    // Unbounded: the run loop stops draining while a run executes, and a
    // burst past a bounded cap (branch switch, formatter sweep) would
    // silently drop changes — the post-run rerun would miss files.
    // Events are tiny and deduplicated on drain.
    let (tx, rx) = async_channel::unbounded();
    let test_match = FileMatcher::new(test_match);
    let test_ignore = FileMatcher::new(test_ignore);

    let mut debouncer = new_debouncer(Duration::from_millis(100), move |result: DebounceEventResult| {
      let events = match result {
        Ok(DebouncedEventBatch::Events(events)) => events,
        Ok(DebouncedEventBatch::Rescan) => {
          let _ = tx.try_send(ChangeKind::Config);
          return;
        },
        // An error, or a kind of batch this version does not know.
        _ => return,
      };
      for event in events {
        if event.kind != DebouncedEventKind::Any {
          continue;
        }
        let path = &event.path;

        // Skip ignored directories — zero allocation for defaults, linear for extras.
        if is_ignored(path) || test_ignore.matches(path) {
          continue;
        }

        // Early extension filter — skip files that can never be relevant.
        // Only watch source code, test files, features, and config files.
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        match ext {
          "rs" | "ts" | "tsx" | "js" | "jsx" | "mts" | "mjs" | "feature" => {},
          "toml" | "json" => {
            // Only config and manifest files — not arbitrary data files.
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.starts_with("ferridriver")
              && name != "Cargo.toml"
              && !name.starts_with("tsconfig")
              && !name.starts_with("package")
            {
              continue;
            }
          },
          _ => continue,
        }

        let kind = classify_change(path, &test_match);
        let _ = tx.try_send(kind);
      }
    })
    .map_err(|e| FerriError::backend(format!("create file watcher: {e}")))?;

    debouncer
      .watcher()
      .watch(root, notify::RecursiveMode::Recursive)
      .map_err(|e| FerriError::backend(format!("watch {}: {e}", root.display())))?;

    Ok(Self {
      rx,
      _debouncer: debouncer,
    })
  }

  /// Receive the next file change event (async).
  pub async fn recv(&self) -> Option<ChangeKind> {
    self.rx.recv().await.ok()
  }

  /// Non-blocking drain of all pending changes, deduplicated by path.
  #[must_use]
  pub fn drain_deduped(&self) -> Vec<ChangeKind> {
    let mut seen = rustc_hash::FxHashSet::default();
    let mut changes = Vec::new();
    while let Ok(kind) = self.rx.try_recv() {
      let key = match &kind {
        ChangeKind::TestFile(p) | ChangeKind::SourceFile(p) | ChangeKind::FeatureFile(p) | ChangeKind::StepFile(p) => {
          p.clone()
        },
        ChangeKind::Config => std::path::PathBuf::from("__config__"),
      };
      if seen.insert(key) {
        changes.push(kind);
      }
    }
    changes
  }
}

/// Classify a changed file path. Zero-allocation for the common case
/// (extension check + component iteration, no string formatting).
fn classify_change(path: &Path, test_match: &FileMatcher) -> ChangeKind {
  let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");

  // Config files — check filename directly, no allocation.
  if let Some(name) = path.file_name().and_then(|n| n.to_str())
    && (name == "ferridriver.config.toml" || name == "ferridriver.config.json")
  {
    return ChangeKind::Config;
  }

  // Feature files.
  if ext == "feature" {
    return ChangeKind::FeatureFile(path.to_path_buf());
  }

  // Step definition files — check path components, no string search.
  if (ext == "rs" || ext == "ts" || ext == "js")
    && path
      .components()
      .any(|c| matches!(c, std::path::Component::Normal(s) if s == "steps" || s == "step_definitions"))
  {
    return ChangeKind::StepFile(path.to_path_buf());
  }

  if test_match.matches(path) {
    return ChangeKind::TestFile(path.to_path_buf());
  }

  // Everything else is a source file.
  ChangeKind::SourceFile(path.to_path_buf())
}
