//! Keeps an [`AnnotationStore`](super::store::AnnotationStore) on disk, so feedback a
//! person has written outlives the process that collected it.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Weak};

use serde::{Deserialize, Serialize};

use super::types::{Annotation, AnnotationBatch};

/// Format written today. A file of another version is set aside, not guessed at.
const VERSION: u32 = 1;

/// Feedback older than this is not brought back.
const RETENTION_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Rewrites what is about to be written, to take secrets out.
pub type RedactFn = Arc<dyn Fn(&mut serde_json::Value) + Send + Sync>;

/// An unsent pin with what is needed to go on editing and send it later.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftPin {
  pub annotation: Annotation,
  pub viewport: (f64, f64),
  pub dpr: f64,
  pub scroll: (f64, f64),
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub png: Option<PathBuf>,
}

/// What one store keeps between processes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedState {
  version: u32,
  pub next_seq: u64,
  #[serde(default)]
  pub batches: Vec<AnnotationBatch>,
  #[serde(default)]
  pub drafts: Vec<DraftPin>,
}

/// Source of the state to write. Implemented by the store's shared part.
pub(crate) trait Saved: Send + Sync {
  fn saved_state(&self) -> SavedState;
}

/// The file behind a store, written by a thread of its own.
///
/// Holds an exclusive lock for as long as it lives: two servers started in one project
/// would otherwise overwrite each other's feedback.
#[derive(Debug)]
pub(crate) struct Persistence {
  dir: PathBuf,
  changed: Option<mpsc::Sender<()>>,
  writer: Option<std::thread::JoinHandle<()>>,
  lock: File,
}

impl Persistence {
  /// Take over the file at `path` and return what it held, or `None` when another live
  /// process owns it.
  pub(crate) fn open(path: &Path, now_ms: u64) -> std::io::Result<Option<(PendingPersistence, SavedState)>> {
    let dir = path
      .parent()
      .ok_or_else(|| std::io::Error::other("annotation state path has no parent directory"))?
      .to_path_buf();
    std::fs::create_dir_all(&dir)?;
    let lock = File::options()
      .create(true)
      .truncate(false)
      .write(true)
      .open(path.with_extension("lock"))?;
    match lock.try_lock() {
      Ok(()) => {},
      Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
      Err(std::fs::TryLockError::Error(err)) => return Err(err),
    }
    let state = load(path, now_ms)?;
    Ok(Some((
      PendingPersistence {
        path: path.to_path_buf(),
        dir,
        lock,
      },
      state,
    )))
  }

  /// What a child process holds between fork and exec.
  #[cfg(test)]
  pub(crate) fn lock_copy(&self) -> File {
    self.lock.try_clone().unwrap()
  }

  /// Directory for files the saved state refers to.
  pub(crate) fn dir(&self) -> &Path {
    &self.dir
  }

  /// Have the current state written soon. Changes made meanwhile share one write.
  pub(crate) fn mark_changed(&self) {
    if let Some(ref changed) = self.changed {
      let _ = changed.send(());
    }
  }

  /// Write what is outstanding and stop.
  pub(crate) fn finish(&mut self) {
    self.changed = None;
    if let Some(writer) = self.writer.take()
      && writer.join().is_err()
    {
      tracing::error!("annotation state writer panicked");
    }
    // Closing the file is not enough: a process being spawned right now holds a copy of
    // it, and with it the lock.
    if let Err(err) = self.lock.unlock() {
      tracing::debug!(%err, "cannot unlock the annotation state");
    }
  }
}

/// A [`Persistence`] whose state has been read but that does not write yet.
pub(crate) struct PendingPersistence {
  path: PathBuf,
  dir: PathBuf,
  lock: File,
}

impl PendingPersistence {
  pub(crate) fn start(self, source: Weak<dyn Saved>, redact: Option<RedactFn>) -> std::io::Result<Persistence> {
    let (changed, wakeups) = mpsc::channel::<()>();
    let path = self.path;
    let writer = std::thread::Builder::new()
      .name("annotation-state".to_owned())
      .spawn(move || {
        while wakeups.recv().is_ok() {
          while wakeups.try_recv().is_ok() {}
          let Some(source) = source.upgrade() else { return };
          let state = source.saved_state();
          drop(source);
          if let Err(err) = save(&path, state, redact.as_ref()) {
            tracing::warn!(%err, path = %path.display(), "cannot save annotation state");
          }
        }
      })?;
    Ok(Persistence {
      dir: self.dir,
      changed: Some(changed),
      writer: Some(writer),
      lock: self.lock,
    })
  }
}

fn save(path: &Path, mut state: SavedState, redact: Option<&RedactFn>) -> ferridriver::error::Result<()> {
  state.version = VERSION;
  let mut value = serde_json::to_value(state)?;
  if let Some(redact) = redact {
    redact(&mut value);
  }
  super::store::atomic_write_0600(path, "annotation-state", &serde_json::to_vec(&value)?)?;
  Ok(())
}

fn load(path: &Path, now_ms: u64) -> std::io::Result<SavedState> {
  let bytes = match std::fs::read(path) {
    Ok(bytes) => bytes,
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(SavedState::default()),
    Err(err) => return Err(err),
  };
  let mut state = match serde_json::from_slice::<SavedState>(&bytes) {
    Ok(state) if state.version == VERSION => state,
    other => {
      let aside = path.with_extension(format!("unreadable-{now_ms}.json"));
      tracing::warn!(
        problem = %other.map_or_else(|err| err.to_string(), |state| format!("version {}", state.version)),
        kept_as = %aside.display(),
        "cannot read saved annotations"
      );
      std::fs::rename(path, aside)?;
      return Ok(SavedState::default());
    },
  };
  let oldest = now_ms.saturating_sub(RETENTION_MS);
  state.batches.retain(|batch| batch.created_at_ms >= oldest);
  state.drafts.retain(|draft| draft.annotation.created_at_ms >= oldest);
  Ok(state)
}
