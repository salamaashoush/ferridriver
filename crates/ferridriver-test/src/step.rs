//! What a `test.step` IS: its options, where it says it happened, what
//! its body is allowed to do, and how it ends.
//!
//! All step types and resolution rules come directly from
//! [`ferrijs_test::step`]. Only [`run`] is specialized here so step
//! timeouts race ferridriver's pause-aware clock
//! ([`ferridriver::pause::run_within`]) during `--debug`.

use std::future::Future;
use std::sync::Arc;

pub use ferrijs_test::step::{
  StepBodyError, StepDriver, StepError, StepExpectation, StepFrame, StepFuture, StepOptions, StepOutcome, StepRun,
  StepSpec, StepStarted, boxed_error_stack, resolve_location, stringify_frames, timeout_message,
};

/// Open a step, run its body under the step's rules, and close it.
///
/// Races any `{ timeout }` against [`ferridriver::pause::run_within`] so time
/// spent paused under `--debug` does not consume the step budget.
///
/// # Errors
///
/// As [`ferrijs_test::step::run`].
pub async fn run<T, F>(
  driver: &dyn StepDriver,
  spec: StepSpec,
  body: impl FnOnce(Arc<StepRun>) -> F,
) -> Result<T, StepError>
where
  F: Future<Output = Result<T, StepBodyError>>,
{
  ferrijs_test::step::run_with_timeout(
    driver,
    spec,
    |limit, fut| async move { ferridriver::pause::run_within(limit, fut).await.ok() },
    body,
  )
  .await
}
