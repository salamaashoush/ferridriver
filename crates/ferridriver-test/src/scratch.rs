//! The scratch directories of a run, when several processes write into one
//! output directory.
//!
//! A run sweeps what a killed run left behind, and its own scratch when it
//! is done. Under `cargo nextest` every test is a run of its own, all of
//! them sharing one output directory, and an unconditional sweep deletes
//! the traces another test is still writing. So a run holds a shared lock
//! for as long as it writes, and only a run that finds nobody else holding
//! it sweeps.

use std::fs::File;
use std::path::{Path, PathBuf};

/// This run's claim on its output directory.
pub(crate) struct Scratch {
  output_dir: PathBuf,
  lock: Option<File>,
}

impl Scratch {
  /// Join the runs writing into `output_dir`, which processes sharing the
  /// config `root` find each other through. The first one there
  /// clears what an earlier run left: its scratch directories, or with
  /// `wipe` everything.
  pub(crate) fn enter(root: &Path, output_dir: &Path, wipe: bool) -> Self {
    let output_dir = std::path::absolute(output_dir).unwrap_or_else(|_| output_dir.to_path_buf());
    let name = format!("output:{}", output_dir.display());
    let lock = crate::locks::lock_file(root, &name)
      .inspect_err(|error| tracing::warn!(target: "ferridriver::runner", "scratch directories stay behind: {error}"))
      .ok();
    let scratch = Self { output_dir, lock };
    if scratch.is_alone() {
      if wipe {
        let _ = std::fs::remove_dir_all(&scratch.output_dir);
      } else {
        crate::artifacts::sweep(&scratch.output_dir);
      }
    }
    if let Some(lock) = &scratch.lock
      && let Err(error) = lock.unlock().and_then(|()| lock.lock_shared())
    {
      tracing::warn!(target: "ferridriver::runner", "output directory is not locked: {error}");
    }
    scratch
  }

  /// Whether no other run writes into the output directory. Takes the lock
  /// exclusively when so.
  fn is_alone(&self) -> bool {
    self.lock.as_ref().is_some_and(|lock| lock.try_lock().is_ok())
  }
}

impl Drop for Scratch {
  fn drop(&mut self) {
    let Some(lock) = &self.lock else { return };
    if lock.unlock().is_ok() && self.is_alone() {
      crate::artifacts::sweep(&self.output_dir);
    }
    // Closing the file is not enough: a child process being started holds
    // a copy of it, and the lock with it, until it executes its program.
    if let Err(error) = lock.unlock() {
      tracing::debug!(target: "ferridriver::runner", "output directory stays locked: {error}");
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn only_the_last_run_in_an_output_directory_sweeps_it() {
    let root = tempfile::tempdir().expect("tempdir");
    let out = root.path().join("out");
    let enter = |wipe| Scratch::enter(root.path(), &out, wipe);
    let trace = crate::artifacts::traces_dir(&out, 0).join("live.json");
    let kept = out.join("kept.txt");
    let write = || {
      std::fs::create_dir_all(trace.parent().expect("parent")).expect("mkdir");
      std::fs::write(&trace, "{}").expect("write");
      std::fs::write(&kept, "").expect("write");
    };

    write();
    let first = enter(false);
    assert!(!trace.exists(), "what a killed run left is cleared");
    write();
    let second = enter(true);
    assert!(trace.exists() && kept.exists(), "a run starting clears nothing in use");
    drop(second);
    assert!(trace.exists(), "a run ending clears nothing in use");
    drop(first);
    assert!(
      !trace.exists() && kept.exists(),
      "the last run sweeps, and only scratch"
    );

    drop(enter(true));
    assert!(!kept.exists(), "a lone run may wipe");
  }
}
