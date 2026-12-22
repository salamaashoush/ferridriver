//! Hands feedback from one process to another through files.
//!
//! `ferridriver annotate` has the window and the person; the agent talks to an MCP server
//! that may start later, or already runs elsewhere. Whatever is sent in the window waits
//! here until a server of the same project takes it.

use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::persist::DraftPin;
use super::types::AnnotationBatch;
use ferridriver::error::Result;

/// Items left untaken this long are dropped.
const RETENTION: std::time::Duration = std::time::Duration::from_hours(7 * 24);

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum InboxItem {
  Batch { batch: Box<AnnotationBatch> },
  Drafts { drafts: Vec<DraftPin> },
}

/// A directory of items waiting for a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inbox {
  dir: PathBuf,
}

impl Inbox {
  /// The inbox of the project in `workspace`.
  #[must_use]
  pub fn of_workspace(workspace: &Path) -> Self {
    let workspace = std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let mut hasher = rustc_hash::FxHasher::default();
    workspace.hash(&mut hasher);
    Self {
      dir: dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("ferridriver")
        .join("annotation-inbox")
        .join(format!("{:016x}", hasher.finish())),
    }
  }

  /// The inbox kept in `dir`.
  #[must_use]
  pub const fn at(dir: PathBuf) -> Self {
    Self { dir }
  }

  /// Where the items are.
  #[must_use]
  pub fn dir(&self) -> &Path {
    &self.dir
  }

  /// Leave a sent batch for a server.
  ///
  /// # Errors
  ///
  /// Returns an error when the file cannot be written.
  pub fn leave_batch(&self, batch: &AnnotationBatch) -> Result<()> {
    self.leave(&InboxItem::Batch {
      batch: Box::new(batch.clone()),
    })
  }

  pub(crate) fn leave(&self, item: &InboxItem) -> Result<()> {
    let name = format!("{:020}-{}.json", super::now_ms(), super::bridge::generate_nonce()?);
    super::store::atomic_write_0600(&self.dir.join(name), "annotation-inbox", &serde_json::to_vec(item)?)?;
    Ok(())
  }

  /// Whether anything is waiting. A project nobody annotates has no directory to look in.
  #[must_use]
  pub fn has_items(&self) -> bool {
    std::fs::read_dir(&self.dir).is_ok_and(|mut entries| entries.next().is_some())
  }

  /// Take everything waiting, oldest first. An item goes to exactly one taker.
  pub(crate) fn take(&self) -> Vec<InboxItem> {
    let Ok(entries) = std::fs::read_dir(&self.dir) else {
      return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
      .flatten()
      .map(|entry| entry.path())
      .filter(|path| {
        path.extension().is_some_and(|extension| extension == "json")
          && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| !name.starts_with('.'))
      })
      .collect();
    paths.sort();
    paths.into_iter().filter_map(|path| Self::claim(&path)).collect()
  }

  fn claim(path: &Path) -> Option<InboxItem> {
    // Renaming succeeds for one process only.
    let claimed = path.with_extension(format!("taken-{}", std::process::id()));
    std::fs::rename(path, &claimed).ok()?;
    let expired = std::fs::metadata(&claimed)
      .and_then(|meta| meta.modified())
      .ok()
      .and_then(|modified| modified.elapsed().ok())
      .is_some_and(|age| age > RETENTION);
    let item = std::fs::read(&claimed)
      .map_err(|err| err.to_string())
      .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|err| err.to_string()));
    let _ = std::fs::remove_file(&claimed);
    match item {
      Ok(item) if !expired => Some(item),
      Ok(_) => None,
      Err(err) => {
        tracing::warn!(%err, path = %path.display(), "unreadable annotation in the inbox");
        None
      },
    }
  }
}
