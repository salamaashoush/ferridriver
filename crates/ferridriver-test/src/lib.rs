//! ferridriver-test -- Rust-based E2E test runner for browser automation.
//!
//! Provides a Playwright Test-compatible API for writing and running browser tests
//! with automatic fixture injection, parallel execution, and rich reporting.
//!
//! # Quick Start (Rust)
//!
//! ```ignore
//! use ferridriver_test::prelude::*;
//!
//! #[ferritest]
//! async fn basic_navigation(page: Arc<Page>) {
//!     page.goto("https://example.com").await?;
//!     expect(&page).to_have_title("Example Domain").await?;
//! }
//!
//! #[ferritest(retries = 2, tag = "smoke")]
//! async fn login_test(page: Arc<Page>) {
//!     page.goto("https://app.example.com/login").await?;
//!     page.locator("#email").fill("user@example.com").await?;
//!     page.locator("#password").fill("password").await?;
//!     page.locator("button[type=submit]").click().await?;
//!     expect(&page).to_have_url("https://app.example.com/dashboard").await?;
//! }
//! ```

/// Result type for `#[fixture]` bodies and other test helpers: a
/// `std::result::Result` whose error is [`TestFailure`].
pub type Result<T> = std::result::Result<T, model::TestFailure>;

// -- Core modules --
pub mod api_steps;
pub mod app;
pub mod commit_info;
pub mod comparator;
pub mod config;
pub mod context;
pub(crate) mod context_pool;
#[cfg(feature = "ui-server")]
pub mod ct;
pub mod debug;
pub mod discovery;
pub mod dispatcher;
pub mod error_context;
pub mod expect;
pub mod fixture;
pub mod git_ignore;
pub mod host;
pub mod identity;
#[cfg(feature = "watch-ui")]
pub mod interactive;
pub mod listing;
pub mod locks;
pub mod logging;
pub mod mocks;
pub mod model;
pub mod reporter;
pub mod retries;
pub mod runner;
pub(crate) mod scratch;
pub mod server;
pub mod shard;
pub mod snapshot;
pub mod step;
#[cfg(feature = "ui-server")]
pub mod test_server;
pub(crate) mod timings;
pub mod tracing;
#[cfg(feature = "watch-ui")]
pub mod tui;
#[cfg(feature = "watch-ui")]
pub mod tui_reporter;
#[cfg(feature = "ui-server")]
pub mod ui_server;
#[cfg(not(feature = "ui-server"))]
pub(crate) mod ui_server {
  pub(crate) fn register_live_trace(test_full_name: &str, composite: &str) {
    crate::ui_wire::register_live_trace(test_full_name, composite);
  }

  pub(crate) fn unregister_live_trace(test_full_name: &str) {
    crate::ui_wire::unregister_live_trace(test_full_name);
  }
}
pub mod ui_wire;
#[cfg(any(feature = "watch-ui", feature = "ui-server"))]
pub mod watch;
pub mod worker;

// -- Shared core modules re-exported from ferrijs-test --
pub use ferrijs_test::{artifacts, exit, fixture_graph, git_info, retry, snapshot_path, snapshot_record};

// -- Re-exports --
pub use app::{AppServer, Harness, HarnessRun, ShutdownSignal};
pub use config::{CliOverrides, ListFormat, ParsedCliArgs, TestConfig, parse_cli_args, parse_common_cli_args};
pub use context::TestContext;
pub use discovery::{
  FixtureRegistration, HookKindTag, HookRegistration as InventoryHookRegistration, SuiteModeRegistration,
  TestRegistration, collect_rust_fixtures,
};
pub use expect::{ToPassOptions, expect, expect_configured, expect_poll, to_pass, to_pass_with_options};
pub use fixture::{Fixture, FixtureDef, FixturePool, FixtureScope};
pub use model::{
  HookDef, HookKind, HookOwner, HookPhase, HookRegistration, HookScope, IntoTestResult, SuiteDef, SuiteMode,
  TestAnnotation, TestCase, TestFailure, TestFixtures, TestFn, TestId, TestInfo, TestModifiers, TestOutcome, TestPlan,
  TestPlanBuilder, TestStatus, TestStep,
};
pub use reporter::{EventBus, EventBusBuilder, Reporter, ReporterDriver, ReporterEvent, ReporterSet, Subscription};
pub use runner::TestRunner;
pub use worker::{SingleTestRun, WarmWorker, Worker};

// Re-export proc macros.
pub use ferridriver_test_macros::{
  after_all, after_each, before_all, before_each, ferritest, ferritest_each, ferritest_suite, fixture,
};

// Re-export crates for proc macro hygiene.
#[doc(hidden)]
pub use ferridriver as __ferridriver;
pub use inventory;

tokio::task_local! {
  static CURRENT_TEST_INFO: std::sync::Arc<model::TestInfo>;
}

pub(crate) async fn with_current_test_info<F: std::future::Future>(
  info: std::sync::Arc<model::TestInfo>,
  fut: F,
) -> F::Output {
  CURRENT_TEST_INFO.scope(info, fut).await
}

/// Returns the active [`TestInfo`] for the currently executing test task, if any.
#[must_use]
pub fn current_test_info() -> Option<std::sync::Arc<model::TestInfo>> {
  CURRENT_TEST_INFO.try_with(std::sync::Arc::clone).ok()
}

/// Run `body` as a named test step recorded on the active test's [`TestInfo`]
/// (surfaced in reporters, HTML reports, and traces).
///
/// When called outside an active test, executes `body` directly without step
/// recording.
///
/// # Errors
///
/// Returns the [`TestFailure`] produced by `body` or by step execution.
pub async fn step<T, E, F, Fut>(title: impl Into<String>, body: F) -> std::result::Result<T, TestFailure>
where
  T: Send + 'static,
  E: Into<TestFailure>,
  F: FnOnce() -> Fut + Send,
  Fut: std::future::Future<Output = std::result::Result<T, E>> + Send,
{
  let title = title.into();
  let info = CURRENT_TEST_INFO.try_with(std::sync::Arc::clone).ok();
  let Some(info) = info else {
    return body().await.map_err(Into::into);
  };
  let spec = step::StepSpec::new(title);
  let failure_slot: std::sync::Arc<std::sync::Mutex<Option<TestFailure>>> =
    std::sync::Arc::new(std::sync::Mutex::new(None));
  let slot = std::sync::Arc::clone(&failure_slot);
  let result = step::run(info.as_ref(), spec, move |_run| async move {
    match body().await {
      Ok(value) => Ok(value),
      Err(err) => {
        let failure: TestFailure = err.into();
        let message = failure.message.clone();
        *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(failure);
        Err(step::StepBodyError::new("Error", message))
      },
    }
  })
  .await;
  match result {
    Ok(value) => Ok(value),
    Err(step_err) => {
      let captured = failure_slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
      if let Some(failure) = captured {
        Err(failure)
      } else {
        Err(TestFailure::msg(step_err.to_string()))
      }
    },
  }
}

/// Assert that `fut` panics, and when `expected` is `Some`, that the panic
/// message contains `expected`.
///
/// Used by `#[ferritest]` functions carrying `#[should_panic]` /
/// `#[should_panic(expected = "...")]`.
///
/// # Errors
///
/// Returns a [`TestFailure`] if `fut` finishes without panicking, or if its
/// panic message does not contain `expected`.
pub async fn assert_should_panic<F>(expected: Option<&'static str>, fut: F) -> std::result::Result<(), TestFailure>
where
  F: std::future::Future<Output = std::result::Result<(), TestFailure>>,
{
  match worker::with_panic_capture(fut).await {
    Ok(Ok(())) => Err(TestFailure::msg("test did not panic as expected")),
    Ok(Err(err)) => Err(TestFailure::msg(format!(
      "test did not panic as expected (returned Err: {err})"
    ))),
    Err((message, _stack)) => {
      if let Some(substr) = expected
        && !message.contains(substr)
      {
        return Err(TestFailure::msg(format!(
          "panic did not contain expected string\n  panic message: {message:?}\n  expected substring: {substr:?}"
        )));
      }
      Ok(())
    },
  }
}

/// Conversion trait for closures passed to `ferridriver_test::main!(|harness| async move { ... })`.
pub trait IntoExitCode {
  /// Convert this return value into a process [`std::process::ExitCode`].
  fn into_exit_code(self) -> std::process::ExitCode;
}

impl IntoExitCode for std::process::ExitCode {
  fn into_exit_code(self) -> std::process::ExitCode {
    self
  }
}

impl IntoExitCode for () {
  fn into_exit_code(self) -> std::process::ExitCode {
    std::process::ExitCode::SUCCESS
  }
}

impl<E: std::fmt::Display> IntoExitCode for std::result::Result<std::process::ExitCode, E> {
  fn into_exit_code(self) -> std::process::ExitCode {
    match self {
      Ok(code) => code,
      Err(err) => {
        eprintln!("harness error: {err}");
        std::process::ExitCode::FAILURE
      },
    }
  }
}

/// Run all `#[ferritest]` tests in this binary.
///
/// Reads config from `ferridriver.config.toml` (auto-discovered),
/// applies CLI args (`-- --headed --backend webkit --workers 1`),
/// and runs all registered tests through the parallel runner.
///
/// Optionally accepts an async setup closure receiving a [`Harness`] builder
/// so the binary can start an in-process [`AppServer`] and seed global
/// fixtures before running tests:
///
/// ```ignore
/// use ferridriver_test::prelude::*;
///
/// #[ferritest]
/// async fn my_test(page: Arc<Page>) {
///     page.goto("/").await?;
/// }
///
/// ferridriver_test::main!();
///
/// // Or with a custom Harness setup closure:
/// ferridriver_test::main!(|harness| async move {
///     let server = AppServer::spawn_tcp(serve_app).await?;
///     let code = harness.base_url(server.base_url()).run().await;
///     server.shutdown().await;
///     Ok::<_, TestFailure>(code)
/// });
/// ```
#[macro_export]
macro_rules! main {
  () => {
    $crate::__default_harness_guard!("ferridriver_test::main!");
    fn main() -> ::std::process::ExitCode {
      $crate::run_harness()
    }
  };
  ($setup:expr) => {
    $crate::__default_harness_guard!("ferridriver_test::main!");
    fn main() -> ::std::process::ExitCode {
      $crate::run_harness_with($setup)
    }
  };
}

/// A `#[test]` that only the default harness compiles, where it stands in
/// for the tests that harness does not see. Without `harness = false` the
/// binary would otherwise report 0 tests and pass.
#[doc(hidden)]
#[macro_export]
macro_rules! __default_harness_guard {
  ($entry:literal) => {
    #[test]
    fn harness_is_not_disabled() -> ::std::result::Result<(), $crate::app::DefaultHarness> {
      ::std::result::Result::Err($crate::app::DefaultHarness::new(
        $entry,
        ::core::file!(),
        ::core::module_path!(),
      ))
    }
  };
}

/// Publish stopped tests as sessions, when this binary links a host that
/// can (`ferridriver-script` registers one).
///
/// Without a publisher the flag is a clear error rather than a silent
/// no-op: a run that quietly ignored `--debug` and finished normally
/// would look like the debugger was broken.
pub(crate) fn install_harness_debug(
  mode: debug::DebugMode,
  overrides: &mut ferridriver_config::test::CliOverrides,
) -> std::result::Result<(), String> {
  let Some(publisher) = debug::debug_publisher() else {
    return Err(
      "--debug needs a session publisher: stopping a test and handing it to a\n\
       debugger means publishing it as a scriptable session, which pulls in the\n\
       scripting engine a harness that never debugs should not pay to build.\n\
       Add it to the dev-dependency:\n\
       \n    ferridriver-script = \"…\"\n"
        .to_string(),
    );
  };
  (publisher.install_default)(mode, overrides).map_err(|e| format!("--debug: {e}"))
}

/// Entry point called by `main!()`. Parses CLI args, loads config,
/// discovers tests, and runs them, and returns the run's exit status
/// for `main` to hand back to the process.
pub fn run_harness() -> std::process::ExitCode {
  run_harness_with(app::Harness::run)
}

/// Entry point called by `main!(|harness| async move { ... })`: `setup` with
/// a harness for the binary's `#[ferritest]` functions.
pub fn run_harness_with<F, Fut, R>(setup: F) -> std::process::ExitCode
where
  F: FnOnce(app::Harness) -> Fut,
  Fut: std::future::Future<Output = R>,
  R: IntoExitCode,
{
  run_harness_on(app::Harness::new(), setup)
}

/// Builds a multi-threaded Tokio runtime, runs `setup` with `harness`, and
/// drains the runtime cleanly before exiting so child browser processes are
/// reaped.
pub fn run_harness_on<F, Fut, R>(harness: app::Harness, setup: F) -> std::process::ExitCode
where
  F: FnOnce(app::Harness) -> Fut,
  Fut: std::future::Future<Output = R>,
  R: IntoExitCode,
{
  logging::init_from_env();

  let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
    Ok(rt) => rt,
    Err(e) => {
      eprintln!("failed to build tokio runtime: {e}");
      return to_exit_code(exit::INFRASTRUCTURE);
    },
  };

  let exit_code = rt.block_on(setup(harness)).into_exit_code();

  // Drain any still-running tasks so that child processes spawned via
  // `tokio::process::Command::kill_on_drop(true)` actually get their `Drop`
  // impls run before the process exits, leaving no browser zombies.
  rt.shutdown_timeout(std::time::Duration::from_secs(5));

  exit_code
}

fn to_exit_code(code: i32) -> std::process::ExitCode {
  u8::try_from(code).map_or(std::process::ExitCode::FAILURE, std::process::ExitCode::from)
}

/// Prelude for convenient imports in test files.
pub mod prelude {
  pub use std::sync::Arc;
  pub use std::time::Duration;

  pub use ferridriver::UrlMatcher;
  pub use ferridriver::event;
  pub use ferridriver::http_client::{HttpClient, HttpResponse};
  pub use ferridriver::options::{
    FilePayload, LoadState, MediaOverride, Modifier, MouseButton, Role, ScreenshotFormat, SelectOptionValue,
    StorageStateInput, StringOrRegex, ViewportConfig, ViewportOption, WaitState,
  };
  pub use ferridriver::route::{FulfillResponse, Route};
  pub use ferridriver::{Browser, ContextRef as BrowserContext, FerriError, Frame, FrameLocator, Locator, Page};
  pub use ferridriver_expect::{CheckedOptions, HaveCssOptions, InViewportOptions, TextMatchOptions};
  pub use serde_json::json;

  pub use crate::app::{AppServer, Harness, ShutdownSignal};
  pub use crate::context::TestContext;
  pub use crate::expect::{
    LocatorSnapshotMatchers, PageSnapshotMatchers, ScreenshotMatcherOptions, expect, expect_configured, expect_poll,
    expect_value, to_pass,
  };
  pub use crate::fixture::{Fixture, FixturePool};
  pub use crate::model::{Context, TestFailure, TestInfo};
  pub use crate::step;
  pub use ferridriver_test_macros::{
    after_all, after_each, before_all, before_each, ferritest, ferritest_each, ferritest_suite, fixture,
  };
}

#[cfg(test)]
mod lib_tests {
  use super::*;

  #[tokio::test]
  async fn assert_should_panic_matches_expected_and_fails_on_non_panic() {
    assert!(
      assert_should_panic(None, async {
        panic!("kaboom");
      })
      .await
      .is_ok()
    );

    assert!(
      assert_should_panic(Some("kaboom"), async {
        panic!("big kaboom happened");
      })
      .await
      .is_ok()
    );

    let mismatch = assert_should_panic(Some("expected-substr"), async {
      panic!("different panic");
    })
    .await
    .expect_err("substring mismatch must fail");
    assert!(mismatch.message.contains("expected-substr"), "{}", mismatch.message);

    let no_panic = assert_should_panic(None, async { Ok(()) })
      .await
      .expect_err("non-panicking test must fail");
    assert_eq!(no_panic.message, "test did not panic as expected");
  }

  #[tokio::test]
  async fn step_records_nested_step_when_inside_test_info_scope() {
    let info = std::sync::Arc::new(model::TestInfo::new_anonymous());
    let val = with_current_test_info(std::sync::Arc::clone(&info), async {
      step("compute answer", || async { Ok::<_, TestFailure>(42_u32) }).await
    })
    .await
    .expect("step succeeds");
    assert_eq!(val, 42);
    {
      let recorded = info.steps.lock().expect("steps");
      assert_eq!(recorded.len(), 1);
      assert_eq!(recorded[0].title, "compute answer");
    }

    // Outside a test scope, step runs the body directly.
    let outside = step("outside", || async { Ok::<_, TestFailure>(7_u32) })
      .await
      .expect("outside step");
    assert_eq!(outside, 7);
  }
}
