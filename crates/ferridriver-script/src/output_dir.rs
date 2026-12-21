//! A rooted output directory: where `artifacts` writes, and the record of
//! what it wrote.
//!
//! This is an ANCHOR, not a boundary. A relative name is resolved against
//! the root, an absolute path is taken as written, and parent directories
//! are created on the way. Nothing here confines a script.
//!
//! The write record is the load-bearing part: an output directory under a
//! size ceiling has to know which files the CURRENT run produced, or the
//! sweep would delete the screenshot a caller is being handed the path to.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::error::ScriptError;

/// Maximum number of recent write entries retained in [`OutputDir`].
/// Bounds memory in long-lived servers while keeping recent write history
/// available for per-run budget sweeps and [`OutputDir::written`].
pub const MAX_WRITTEN_ENTRIES: usize = 4096;

#[derive(Debug, Default)]
struct WrittenLog {
  /// Monotonic counter incremented on every [`OutputDir::resolve_write`] call.
  seq: usize,
  /// Bounded `(seq, path)` ring buffer of recent writes (newest at back).
  entries: VecDeque<(usize, PathBuf)>,
}

/// A directory scripts write into, plus a bounded record of recent paths
/// handed out for writing.
///
/// Cheap to clone — the canonicalised root and a shared handle to the
/// write record. A clone is the same directory, so it is the same record.
#[derive(Debug, Clone)]
pub struct OutputDir {
  root: PathBuf,
  written: std::sync::Arc<std::sync::Mutex<WrittenLog>>,
}

impl OutputDir {
  /// Root the directory at `root`, canonicalising once.
  ///
  /// # Errors
  ///
  /// Returns an error if `root` does not resolve to a directory.
  pub fn new(root: impl AsRef<Path>) -> Result<Self, ScriptError> {
    let root = root.as_ref();
    let canonical = std::fs::canonicalize(root)
      .map_err(|e| ScriptError::internal(format!("{} is not a valid directory: {e}", root.display())))?;
    if !canonical.is_dir() {
      return Err(ScriptError::internal(format!(
        "{} is not a directory",
        canonical.display()
      )));
    }
    Ok(Self {
      root: canonical,
      written: std::sync::Arc::new(std::sync::Mutex::new(WrittenLog::default())),
    })
  }

  /// The directory a relative name resolves against.
  #[must_use]
  pub fn root(&self) -> &Path {
    &self.root
  }

  /// Every path [`Self::resolve_write`] has handed out (bounded to the most
  /// recent [`MAX_WRITTEN_ENTRIES`] writes).
  #[must_use]
  pub fn written(&self) -> BTreeSet<PathBuf> {
    self
      .written
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .entries
      .iter()
      .map(|(_, path)| path.clone())
      .collect()
  }

  /// O(1) monotonic cursor representing the write log position right now.
  /// Pass this value to [`Self::written_since`] or [`Self::drain_written_since`]
  /// after a run to collect only the paths written during that run without
  /// cloning the entire write set before and after.
  #[must_use]
  pub fn written_cursor(&self) -> usize {
    self
      .written
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .seq
  }

  /// Non-destructively collect every path written at or after cursor `since`,
  /// returning `(paths, current_cursor)`. Safe when concurrent runs share the
  /// same [`OutputDir`].
  #[must_use]
  pub fn written_since(&self, since: usize) -> (BTreeSet<PathBuf>, usize) {
    let log = self.written.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let paths = log
      .entries
      .iter()
      .filter(|(seq, _)| *seq >= since)
      .map(|(_, path)| path.clone())
      .collect();
    (paths, log.seq)
  }

  /// Return paths written at or after cursor `since` (in write order) and
  /// remove those drained entries from the log, returning `(paths, current_cursor)`.
  #[must_use]
  pub fn drain_written_since(&self, since: usize) -> (Vec<PathBuf>, usize) {
    let mut log = self.written.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut out = Vec::new();
    let mut kept = VecDeque::with_capacity(log.entries.len());
    while let Some((seq, path)) = log.entries.pop_front() {
      if seq >= since {
        out.push(path);
      } else {
        kept.push_back((seq, path));
      }
    }
    log.entries = kept;
    (out, log.seq)
  }

  /// Drain and return every currently recorded written path.
  #[must_use]
  pub fn take_written(&self) -> BTreeSet<PathBuf> {
    let mut log = self.written.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    log.entries.drain(..).map(|(_, path)| path).collect()
  }

  /// Drop recorded entries whose files no longer exist on disk (e.g. after an
  /// output-budget eviction sweep), returning how many entries were pruned.
  #[must_use]
  pub fn prune_missing(&self) -> usize {
    let mut log = self.written.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let before = log.entries.len();
    log.entries.retain(|(_, path)| path.exists());
    before.saturating_sub(log.entries.len())
  }

  /// Where `name` points, without touching the filesystem.
  ///
  /// # Errors
  ///
  /// Returns an error only for an empty name.
  pub fn resolve(&self, name: &str) -> Result<PathBuf, ScriptError> {
    if name.is_empty() {
      return Err(ScriptError::internal("empty path"));
    }
    let path = Path::new(name);
    Ok(if path.is_absolute() {
      path.to_path_buf()
    } else {
      self.root.join(path)
    })
  }

  /// Resolve `name` for reading, following it to a real file.
  ///
  /// # Errors
  ///
  /// Returns an error if the path cannot be resolved.
  pub fn resolve_read(&self, name: &str) -> Result<PathBuf, ScriptError> {
    let full = self.resolve(name)?;
    std::fs::canonicalize(&full).map_err(|e| ScriptError::internal(format!("cannot resolve {}: {e}", full.display())))
  }

  /// Resolve `name` for writing, creating parent directories and
  /// recording the target.
  ///
  /// # Errors
  ///
  /// Returns an error if a parent directory cannot be created.
  pub fn resolve_write(&self, name: &str) -> Result<PathBuf, ScriptError> {
    let full = self.resolve(name)?;
    if let Some(parent) = full.parent()
      && !parent.as_os_str().is_empty()
      && !parent.exists()
    {
      std::fs::create_dir_all(parent)
        .map_err(|e| ScriptError::internal(format!("cannot create parent directory: {e}")))?;
    }
    if let Ok(mut log) = self.written.lock() {
      let id = log.seq;
      log.seq = log.seq.saturating_add(1);
      if log.entries.len() >= MAX_WRITTEN_ENTRIES {
        log.entries.pop_front();
      }
      log.entries.push_back((id, full.clone()));
    }
    Ok(full)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn tmp_dir() -> (tempfile::TempDir, OutputDir) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = OutputDir::new(tmp.path()).expect("output dir");
    (tmp, dir)
  }

  #[test]
  fn a_relative_name_is_anchored_at_the_root() {
    let (tmp, dir) = tmp_dir();
    std::fs::write(tmp.path().join("ok.txt"), b"hello").expect("write");
    let resolved = dir.resolve_read("ok.txt").expect("resolve");
    assert!(resolved.starts_with(dir.root()));
    assert_eq!(resolved.file_name().expect("name"), "ok.txt");
  }

  /// The paths the runner hands a spec — `testInfo.outputPath()`,
  /// `testInfo.snapshotPath()`, `download.path()` — are absolute and
  /// frequently outside whatever directory the process started in.
  #[test]
  fn an_absolute_path_outside_the_root_is_taken_as_written() {
    let (_tmp, dir) = tmp_dir();
    let outside = tempfile::tempdir().expect("tempdir");
    let write = outside.path().join("nested").join("out.txt");
    assert_eq!(dir.resolve_write(write.to_str().expect("utf8")).expect("write"), write);
    assert!(write.parent().expect("parent").is_dir(), "parents are created");
  }

  #[test]
  fn resolve_write_records_the_target_for_the_sweep() {
    let (tmp, dir) = tmp_dir();
    let resolved = dir.resolve_write("nested/deep/new.txt").expect("resolve");
    assert!(tmp.path().join("nested/deep").is_dir());
    assert!(dir.written().contains(&resolved));
  }

  #[test]
  fn an_empty_name_is_still_a_mistake() {
    let (_tmp, dir) = tmp_dir();
    assert!(dir.resolve("").is_err());
  }

  #[test]
  fn cursor_and_drain_helpers_track_incremental_writes_and_bound_growth() {
    let (_tmp, dir) = tmp_dir();
    let p1 = dir.resolve_write("a.txt").expect("a");
    let cursor = dir.written_cursor();
    let p2 = dir.resolve_write("b.txt").expect("b");
    let p3 = dir.resolve_write("c.txt").expect("c");

    let (since, next) = dir.written_since(cursor);
    assert_eq!(next, 3);
    assert!(!since.contains(&p1));
    assert!(since.contains(&p2));
    assert!(since.contains(&p3));

    let (drained, after_drain) = dir.drain_written_since(cursor);
    assert_eq!(drained, vec![p2, p3]);
    assert_eq!(after_drain, 3);
    assert_eq!(dir.written(), BTreeSet::from([p1.clone()]));

    let taken = dir.take_written();
    assert_eq!(taken, BTreeSet::from([p1]));
    assert!(dir.written().is_empty());

    // Bound growth beyond MAX_WRITTEN_ENTRIES.
    for i in 0..(MAX_WRITTEN_ENTRIES + 50) {
      let _ = dir.resolve_write(&format!("item-{i}.txt")).expect("write");
    }
    assert!(dir.written().len() <= MAX_WRITTEN_ENTRIES);
  }
}
