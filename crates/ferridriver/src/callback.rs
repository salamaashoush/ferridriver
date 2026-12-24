//! A caller's callbacks run on tasks of ours, between a request and its
//! answer or an event and its next listener. A panic in one is reported by
//! the panic hook as ever, and ends there: what the task does for everybody
//! else goes on.

use std::panic::{AssertUnwindSafe, catch_unwind};

use futures::FutureExt as _;

/// What `callback` answers, or `None` when it panicked.
pub(crate) fn contained<T>(callback: impl FnOnce() -> T) -> Option<T> {
  catch_unwind(AssertUnwindSafe(callback)).ok()
}

/// [`contained`] for a callback that answers with a future.
pub(crate) async fn contained_async<F: Future>(callback: impl FnOnce() -> F) -> Option<F::Output> {
  AssertUnwindSafe(async { callback().await }).catch_unwind().await.ok()
}
