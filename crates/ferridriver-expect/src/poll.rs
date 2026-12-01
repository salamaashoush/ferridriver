//! Browser-aware polling primitives built on [`ferrijs_expect::poll`].
//!
//! Keeps ferridriver's richer [`ferridriver_config::test::ExpectConfig`]
//! (screenshot & ARIA snapshot defaults) synchronized with
//! [`ferrijs_expect::poll`] so value matchers, `expect.poll`, `to_pass`, and
//! web-first matchers all share one timeout and abort scope.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use crate::AssertionFailure;

pub use ferrijs_expect::poll::{
  DEFAULT_EXPECT_TIMEOUT, ExpectContext, MatchError, POLL_INTERVALS, default_expect_timeout, set_default_expect_timeout,
};

tokio::task_local! {
  /// The resolved `expect` block of the test currently running on this task,
  /// including browser-specific screenshot and ARIA snapshot defaults.
  static SCOPED_EXPECT_CONFIG: Arc<ferridriver_config::test::ExpectConfig>;
}

/// Run `fut` with `config` as the `expect` block its assertions default
/// from. Also scopes [`ferrijs_expect::poll::with_expect_config`] so shared
/// `ferrijs-expect` primitives (`default_expect_timeout`, `expect_poll`,
/// `to_pass`) read the same timeout and `toPass` defaults.
pub async fn with_expect_config<F: Future>(config: Arc<ferridriver_config::test::ExpectConfig>, fut: F) -> F::Output {
  let core_cfg = Arc::new(ferrijs_expect::config::ExpectConfig {
    timeout: config.timeout,
    to_pass: ferrijs_expect::config::ToPassConfig {
      timeout: config.to_pass.timeout,
      intervals: config.to_pass.intervals.clone(),
    },
  });
  SCOPED_EXPECT_CONFIG
    .scope(config, ferrijs_expect::poll::with_expect_config(core_cfg, fut))
    .await
}

/// The `expect` block in force on this task, if any. Outside a test
/// (a `run_script` session, a bare `#[tokio::test]`) there is none, and
/// callers fall back to the process-wide default.
#[must_use]
pub fn current_expect_config() -> Option<Arc<ferridriver_config::test::ExpectConfig>> {
  SCOPED_EXPECT_CONFIG.try_with(Arc::clone).ok()
}

/// Poll a condition until it passes or timeout. Delegates to
/// [`ferrijs_expect::poll::poll_until_with`] using ferridriver's task-local
/// abort signal and Playwright's `Locator:` header format.
///
/// # Errors
///
/// Returns an [`AssertionFailure`] built from the last [`MatchError`] when `check` has not passed
/// by `timeout` or the abort signal fired, unless `ctx.is_soft` and the running test's sink records
/// it.
pub async fn poll_until<F, Fut>(timeout: Duration, ctx: ExpectContext, check: F) -> Result<(), AssertionFailure>
where
  F: FnMut() -> Fut,
  Fut: Future<Output = Result<(), MatchError>>,
{
  let signal = ferridriver::abort::current();
  ferrijs_expect::poll::poll_until_with(
    timeout,
    ctx,
    true,
    check,
    move || signal.as_ref().is_some_and(ferridriver::abort::AbortSignal::is_aborted),
    ferridriver::abort::sleep,
  )
  .await
}

/// [`poll_until`] wrapped in a traced `expect.<method>` action span on
/// `page`'s context — the assertion appears in the trace with before /
/// after DOM snapshots, mirroring Playwright's expect tracing. Costs
/// nothing when the context is not being traced.
///
/// # Errors
///
/// As [`poll_until`].
pub async fn poll_traced<F, Fut>(
  page: Option<&ferridriver::Page>,
  params: serde_json::Value,
  timeout: Duration,
  ctx: ExpectContext,
  check: F,
) -> Result<(), AssertionFailure>
where
  F: FnMut() -> Fut,
  Fut: Future<Output = Result<(), MatchError>>,
{
  let span = match page {
    Some(page) => page.begin_expect_trace(ctx.method, params).await,
    None => None,
  };
  let result = ferridriver::trace::within_assertion(poll_until(timeout, ctx, check)).await;
  if let Some(span) = span
    && let Some(page) = page
  {
    page
      .finish_expect_trace(span, result.as_ref().err().map(|e| e.message.clone()))
      .await;
  }
  result
}
