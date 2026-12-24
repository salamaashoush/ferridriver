//! What a closure given to `on`, `route` and the like may answer with:
//! nothing, or a future, which an async closure and an
//! [`Action`](crate::Action) both are.

use std::future::IntoFuture;

/// What became of a future a handler answered with.
pub trait Outcome {
  /// What went wrong, if anything did.
  fn failure(self) -> Option<String>;
}

impl Outcome for () {
  fn failure(self) -> Option<String> {
    None
  }
}

impl<E: std::fmt::Display> Outcome for std::result::Result<(), E> {
  fn failure(self) -> Option<String> {
    self.err().map(|error| error.to_string())
  }
}

/// A handler that is done when it returns.
#[derive(Debug)]
pub struct Done;

/// A handler that goes on in a task of its own.
#[derive(Debug)]
pub struct Later;

/// The answer of a handler. `M` tells the two kinds apart, and is always
/// inferred.
#[diagnostic::on_unimplemented(
  message = "a handler answers with nothing or with a future, not with `{Self}`",
  label = "this closure answers with `{Self}`",
  note = "end the closure with `;`, or make it `|value| async move {{ .. }}` with `()` or a `Result<(), _>` at its end"
)]
pub trait Reply<M> {
  /// See it through, and tell `done` whether it failed. A failure is logged:
  /// nobody waits for the handler.
  fn finish(self, handler: &'static str, done: impl FnOnce(bool) + Send + 'static);
}

impl Reply<Done> for () {
  fn finish(self, _: &'static str, done: impl FnOnce(bool) + Send + 'static) {
    done(false);
  }
}

impl<F> Reply<Later> for F
where
  F: IntoFuture<Output: Outcome, IntoFuture: Send + 'static>,
{
  fn finish(self, handler: &'static str, done: impl FnOnce(bool) + Send + 'static) {
    let future = self.into_future();
    tokio::spawn(async move {
      let failure = future.await.failure();
      if let Some(failure) = &failure {
        tracing::error!(target: "ferridriver::events", handler, "a handler failed: {failure}");
      }
      done(failure.is_some());
    });
  }
}
