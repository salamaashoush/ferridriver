//! That a context or a browser was closed, and why.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::error::{FerriError, Result};

/// Shared by every handle of what it is about.
#[derive(Debug, Default)]
pub struct Closing {
  closed: AtomicBool,
  reason: Mutex<Option<String>>,
}

impl Closing {
  /// Mark it closed; `true` for whoever did first.
  pub(crate) fn close(&self) -> bool {
    !self.closed.swap(true, Ordering::SeqCst)
  }

  #[must_use]
  pub fn is_closed(&self) -> bool {
    self.closed.load(Ordering::SeqCst)
  }

  /// Say why it is about to be closed; the first reason stays.
  pub(crate) fn give_reason(&self, reason: &str) {
    self
      .reason
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get_or_insert_with(|| reason.to_owned());
  }

  pub(crate) fn reason(&self) -> Option<String> {
    self.reason.lock().unwrap_or_else(PoisonError::into_inner).clone()
  }

  /// # Errors
  ///
  /// `TargetClosed`, with the reason, once it was closed.
  pub(crate) fn ensure_open(&self) -> Result<()> {
    if self.is_closed() {
      return Err(FerriError::target_closed(self.reason()));
    }
    Ok(())
  }
}
