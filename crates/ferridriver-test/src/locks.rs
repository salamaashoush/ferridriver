//! Test locks with Playwright 1.65's built-in `"-exclusive-"` lock.
//!
//! Wraps [`ferrijs_test::locks`] with a global [`tokio::sync::RwLock`] barrier:
//! - Normal tests (with or without named locks) acquire a shared `.read()`
//!   guard on the barrier so they continue running concurrently with each
//!   other (and serialize only on matching named locks).
//! - A test declaring `"-exclusive-"` acquires the exclusive `.write()` guard
//!   on the barrier, waiting for all currently running tests to finish and
//!   preventing any other test from starting until it completes.
//! - Lock ordering is strictly `barrier` first, then named locks in sorted
//!   order, so combining `"-exclusive-"` with named locks cannot deadlock.
//!
//! `cargo nextest` gives every test a process of its own, where neither the
//! barrier nor the table is shared; there the same locks are also taken as
//! file locks under the config root, in the same order.

use std::fs::File;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

pub use ferrijs_test::locks::names;

/// Built-in lock name that runs a test exclusively across all workers.
pub const EXCLUSIVE_LOCK: &str = "-exclusive-";

static GLOBAL_BARRIER: LazyLock<LockBarrier> = LazyLock::new(LockBarrier::new);

enum BarrierGuard {
  Shared { _guard: OwnedRwLockReadGuard<()> },
  Exclusive { _guard: OwnedRwLockWriteGuard<()> },
}

/// The locks held for one piece of work; dropping it releases the named locks
/// first and then the barrier guard.
pub struct Held {
  files: Vec<File>,
  _named: ferrijs_test::locks::Held,
  _barrier: BarrierGuard,
}

impl Drop for Held {
  fn drop(&mut self) {
    // Closing a file is not enough: a child process being started holds a
    // copy of it, and the lock with it, until it executes its program.
    for file in &self.files {
      if let Err(error) = file.unlock() {
        tracing::debug!(target: "ferridriver::runner", "a test lock stays held: {error}");
      }
    }
  }
}

/// Coordinates the global exclusive barrier paired with named locks.
#[derive(Clone, Default)]
pub struct LockBarrier {
  barrier: Arc<RwLock<()>>,
}

impl LockBarrier {
  #[must_use]
  pub fn new() -> Self {
    Self {
      barrier: Arc::new(RwLock::new(())),
    }
  }

  /// Acquire the barrier guard (exclusive if `"-exclusive-"` is requested,
  /// shared otherwise) and then any remaining named locks in deterministic
  /// order.
  pub async fn acquire<'a>(&self, names: impl Iterator<Item = &'a str>) -> Held {
    let mut exclusive = false;
    let mut regular: Vec<&str> = Vec::new();
    for name in names {
      if name == EXCLUSIVE_LOCK {
        exclusive = true;
      } else {
        regular.push(name);
      }
    }
    // Always acquire the barrier BEFORE named locks so an exclusive test that
    // also requests a named lock never forms a lock-order cycle with a normal
    // test holding the shared barrier and that named lock.
    let barrier = if exclusive {
      BarrierGuard::Exclusive {
        _guard: Arc::clone(&self.barrier).write_owned().await,
      }
    } else {
      BarrierGuard::Shared {
        _guard: Arc::clone(&self.barrier).read_owned().await,
      }
    };
    let held_regular = ferrijs_test::locks::acquire(regular.into_iter()).await;
    Held {
      files: Vec::new(),
      _named: held_regular,
      _barrier: barrier,
    }
  }
}

/// Acquire every lock in `names` against the process-wide barrier and named
/// lock table, and under nextest against the run's other processes, through
/// files under `root`.
pub(crate) async fn acquire(names: &[String], root: &Path) -> Held {
  let mut held = GLOBAL_BARRIER.acquire(names.iter().map(String::as_str)).await;
  if under_nextest() {
    match acquire_files(names, root).await {
      Ok(files) => held.files = files,
      Err(error) => {
        tracing::error!(target: "ferridriver::runner", "test locks do not reach other processes: {error}");
      },
    }
  }
  held
}

/// Whether `cargo nextest` started this process, for one listing or one
/// test of many.
pub(crate) fn under_nextest() -> bool {
  std::env::var_os("NEXTEST").is_some_and(|value| value == "1")
}

/// The lock file `name` stands for under `root`, created when missing and
/// never removed: a lock on a deleted file excludes nobody.
pub(crate) fn lock_file(root: &Path, name: &str) -> std::io::Result<File> {
  let dir = root.join(".ferridriver").join("locks");
  std::fs::create_dir_all(&dir)?;
  File::options()
    .create(true)
    .truncate(false)
    .write(true)
    .open(dir.join(crate::identity::sha1_hex(name.as_bytes())))
}

async fn acquire_files(names: &[String], root: &Path) -> std::io::Result<Vec<File>> {
  let exclusive = names.iter().any(|name| name == EXCLUSIVE_LOCK);
  let mut others: Vec<&str> = names
    .iter()
    .map(String::as_str)
    .filter(|name| *name != EXCLUSIVE_LOCK)
    .collect();
  others.sort_unstable();
  others.dedup();

  let mut held = Vec::with_capacity(others.len() + 1);
  held.push(wait_for(lock_file(root, EXCLUSIVE_LOCK)?, exclusive).await?);
  for name in others {
    held.push(wait_for(lock_file(root, name)?, true).await?);
  }
  Ok(held)
}

/// Polled, so that dropping the future gives up the wait; a thread blocked
/// in the lock call could not be cancelled.
async fn wait_for(file: File, exclusive: bool) -> std::io::Result<File> {
  loop {
    let attempt = if exclusive {
      file.try_lock()
    } else {
      file.try_lock_shared()
    };
    match attempt {
      Ok(()) => return Ok(file),
      Err(std::fs::TryLockError::WouldBlock) => tokio::time::sleep(Duration::from_millis(25)).await,
      Err(std::fs::TryLockError::Error(error)) => return Err(error),
    }
  }
}

#[cfg(test)]
mod tests {
  use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

  use super::*;

  #[tokio::test]
  async fn file_locks_hold_off_the_same_name_and_the_exclusive_lock() {
    let root = tempfile::tempdir().expect("tempdir");
    let named = |name: &str| vec![name.to_string()];
    let (db, mail, exclusive) = (named("db"), named("mail"), named(EXCLUSIVE_LOCK));

    let first = acquire_files(&db, root.path()).await.expect("free lock");
    let other = acquire_files(&mail, root.path()).await.expect("another name");
    let mut same = Box::pin(acquire_files(&db, root.path()));
    let mut alone = Box::pin(acquire_files(&exclusive, root.path()));
    assert!(futures::poll!(&mut same).is_pending());
    assert!(futures::poll!(&mut alone).is_pending());

    drop(first);
    drop(same.await.expect("released"));
    assert!(futures::poll!(&mut alone).is_pending(), "`mail` still runs");
    drop(other);
    alone.await.expect("nothing else runs");
  }

  #[tokio::test]
  async fn normal_tests_run_in_parallel_while_exclusive_never_overlaps() {
    let barrier = LockBarrier::new();
    let active = Arc::new(AtomicUsize::new(0));
    let max_normal_parallel = Arc::new(AtomicUsize::new(0));
    let overlap_detected = Arc::new(AtomicBool::new(false));
    let exclusive_active = Arc::new(AtomicBool::new(false));

    let mut handles = Vec::new();

    // Launch several concurrent normal tests (some with distinct locks, some with none).
    for i in 0..4usize {
      let barrier = barrier.clone();
      let active = Arc::clone(&active);
      let max_normal_parallel = Arc::clone(&max_normal_parallel);
      let overlap_detected = Arc::clone(&overlap_detected);
      let exclusive_active = Arc::clone(&exclusive_active);
      handles.push(tokio::spawn(async move {
        let lock_name = if i % 2 == 0 {
          Some(format!("exclusive-test-distinct-{i}"))
        } else {
          None
        };
        let _held = barrier.acquire(lock_name.as_deref().into_iter()).await;
        if exclusive_active.load(Ordering::SeqCst) {
          overlap_detected.store(true, Ordering::SeqCst);
        }
        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
        max_normal_parallel.fetch_max(now, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(30)).await;
        if exclusive_active.load(Ordering::SeqCst) {
          overlap_detected.store(true, Ordering::SeqCst);
        }
        active.fetch_sub(1, Ordering::SeqCst);
      }));
    }

    // Launch an exclusive test while normal tests are in flight.
    tokio::time::sleep(Duration::from_millis(5)).await;
    {
      let barrier = barrier.clone();
      let active = Arc::clone(&active);
      let overlap_detected = Arc::clone(&overlap_detected);
      let exclusive_active = Arc::clone(&exclusive_active);
      handles.push(tokio::spawn(async move {
        let _held = barrier.acquire(std::iter::once(EXCLUSIVE_LOCK)).await;
        exclusive_active.store(true, Ordering::SeqCst);
        if active.fetch_add(1, Ordering::SeqCst) != 0 {
          overlap_detected.store(true, Ordering::SeqCst);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        if active.load(Ordering::SeqCst) != 1 {
          overlap_detected.store(true, Ordering::SeqCst);
        }
        active.fetch_sub(1, Ordering::SeqCst);
        exclusive_active.store(false, Ordering::SeqCst);
      }));
    }

    // Launch more normal tests queued behind the exclusive test.
    tokio::time::sleep(Duration::from_millis(5)).await;
    for _ in 0..3 {
      let barrier = barrier.clone();
      let active = Arc::clone(&active);
      let overlap_detected = Arc::clone(&overlap_detected);
      let exclusive_active = Arc::clone(&exclusive_active);
      handles.push(tokio::spawn(async move {
        let _held = barrier.acquire(std::iter::empty()).await;
        if exclusive_active.load(Ordering::SeqCst) {
          overlap_detected.store(true, Ordering::SeqCst);
        }
        active.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(10)).await;
        if exclusive_active.load(Ordering::SeqCst) {
          overlap_detected.store(true, Ordering::SeqCst);
        }
        active.fetch_sub(1, Ordering::SeqCst);
      }));
    }

    for handle in handles {
      handle.await.expect("task join");
    }

    assert!(
      !overlap_detected.load(Ordering::SeqCst),
      "exclusive test must never overlap with any other test"
    );
    assert!(
      max_normal_parallel.load(Ordering::SeqCst) >= 2,
      "normal tests must still execute concurrently (observed max={})",
      max_normal_parallel.load(Ordering::SeqCst)
    );
  }

  #[tokio::test]
  async fn exclusive_combined_with_named_locks_does_not_deadlock() {
    let barrier = LockBarrier::new();
    let active = Arc::new(AtomicUsize::new(0));
    let overlap = Arc::new(AtomicBool::new(false));

    let b1 = barrier.clone();
    let a1 = Arc::clone(&active);
    let t1 = tokio::spawn(async move {
      let _held = b1.acquire(["deadlock-check-db"].into_iter()).await;
      a1.fetch_add(1, Ordering::SeqCst);
      tokio::time::sleep(Duration::from_millis(20)).await;
      a1.fetch_sub(1, Ordering::SeqCst);
    });

    tokio::time::sleep(Duration::from_millis(5)).await;

    let b2 = barrier.clone();
    let a2 = Arc::clone(&active);
    let ov2 = Arc::clone(&overlap);
    let t2 = tokio::spawn(async move {
      let _held = b2.acquire([EXCLUSIVE_LOCK, "deadlock-check-db"].into_iter()).await;
      if a2.fetch_add(1, Ordering::SeqCst) != 0 {
        ov2.store(true, Ordering::SeqCst);
      }
      tokio::time::sleep(Duration::from_millis(15)).await;
      a2.fetch_sub(1, Ordering::SeqCst);
    });

    tokio::time::timeout(Duration::from_secs(2), async {
      t1.await.expect("t1");
      t2.await.expect("t2");
    })
    .await
    .expect("must complete without deadlock");

    assert!(!overlap.load(Ordering::SeqCst));
  }
}
