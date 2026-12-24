//! Test annotations, runtime modifiers, outcomes, failures, and attachments.
//!
//! Shared status/annotation/attachment types are re-exported directly from
//! [`ferrijs_test::model`]. `TestOutcome` and `TestFailure` stay here so
//! `TestFailure` can carry browser screenshots and `From<ferridriver::FerriError>`.

use std::fmt;
use std::time::{Duration, SystemTime};

pub use ferrijs_test::model::{
  Attachment, AttachmentBody, ExpectedStatus, TestAnnotation, TestModifiers, TestOutcomeKind, TestStatus, outcome_kind,
};

use super::{TestId, TestStep};

/// Result of a single test attempt.
#[derive(Debug, Clone)]
pub struct TestOutcome {
  pub test_id: TestId,
  pub status: TestStatus,
  pub duration: Duration,
  pub attempt: u32,
  pub max_attempts: u32,
  pub error: Option<TestFailure>,
  /// Every error this attempt produced — the hard failure first, then
  /// the soft-assertion failures. Mirrors Playwright's
  /// `TestResult.errors`; `error` is the first entry.
  pub errors: Vec<TestFailure>,
  pub attachments: Vec<Attachment>,
  /// The snapshot comparisons the attempt made; their images are among
  /// `attachments`.
  pub snapshots: Vec<crate::snapshot_record::SnapshotComparison>,
  pub steps: Vec<TestStep>,
  pub stdout: String,
  pub stderr: String,
  /// Annotations from the test definition + runtime (tags, severity, issues, etc.).
  pub annotations: Vec<TestAnnotation>,
  /// Project/run metadata (from config). Available to reporters for JSON/HTML output.
  pub metadata: serde_json::Value,
  /// Project that ran this attempt. Empty for a single-project run.
  pub project_name: String,
  /// Worker that ran it (Playwright's `TestResult.workerIndex`).
  pub worker_index: u32,
  /// Playwright's `TestResult.parallelIndex` — the worker slot, which a
  /// restarted worker reuses.
  pub parallel_index: u32,
  /// Wall-clock start of this attempt. Reports quote it as ISO-8601.
  pub start_time: SystemTime,
  /// Status this test was declared to end in (`test.fail()` flips it).
  pub expected_status: ExpectedStatus,
  /// Effective timeout for this attempt, after `test.slow()` and
  /// `testInfo.setTimeout()`.
  pub timeout: Duration,
  /// [`super::TestCase::metadata`], carried onto the attempt so a reporter
  /// reads it from the outcome it is handed. Distinct from
  /// [`Self::metadata`], which is the RUN's (from config).
  pub case_metadata: Option<serde_json::Value>,
}

impl Default for TestOutcome {
  fn default() -> Self {
    Self {
      test_id: TestId::default(),
      status: TestStatus::default(),
      duration: Duration::ZERO,
      attempt: 1,
      max_attempts: 1,
      error: None,
      errors: Vec::new(),
      attachments: Vec::new(),
      snapshots: Vec::new(),
      steps: Vec::new(),
      stdout: String::new(),
      stderr: String::new(),
      annotations: Vec::new(),
      metadata: serde_json::Value::Null,
      project_name: String::new(),
      worker_index: 0,
      parallel_index: 0,
      start_time: SystemTime::UNIX_EPOCH,
      expected_status: ExpectedStatus::Pass,
      timeout: Duration::ZERO,
      case_metadata: None,
    }
  }
}

impl TestOutcome {
  /// Milliseconds since the Unix epoch at which this attempt started.
  #[must_use]
  pub fn start_epoch_ms(&self) -> i64 {
    self
      .start_time
      .duration_since(SystemTime::UNIX_EPOCH)
      .ok()
      .and_then(|d| i64::try_from(d.as_millis()).ok())
      .unwrap_or_default()
  }

  /// ISO-8601 rendering of [`Self::start_time`], the form Playwright's
  /// JSON report and `JUnit`'s `timestamp` attribute both use.
  #[must_use]
  pub fn start_iso8601(&self) -> String {
    ferridriver::tracing::epoch_ms_to_iso8601(self.start_epoch_ms())
  }

  /// Tags declared on the test, without the leading `@`.
  #[must_use]
  pub fn tags(&self) -> Vec<String> {
    self
      .annotations
      .iter()
      .filter_map(|a| match a {
        TestAnnotation::Tag(tag) => Some(tag.trim_start_matches('@').to_string()),
        _ => None,
      })
      .collect()
  }
}

/// A test failure with diagnostic information.
#[derive(Debug, Clone)]
pub struct TestFailure {
  pub message: String,
  pub stack: Option<String>,
  pub diff: Option<String>,
  /// Screenshot on failure (auto-captured).
  pub screenshot: Option<Vec<u8>>,
  /// The page's accessibility tree where an `expect` failed: Playwright's
  /// `TestInfoError.errorContext`, written into `error-context.md`.
  pub error_context: Option<String>,
}

impl fmt::Display for TestFailure {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}", self.message)?;
    if let Some(diff) = &self.diff {
      write!(f, "\n{diff}")?;
    }
    Ok(())
  }
}

/// The stack frame of `location`, unless it is ferridriver's own: a failure
/// raised on its own behalf (a fixture that timed out, a script that threw)
/// has no line of the suite to show, and one in its sources would be taken
/// for the failing one. The same goes for the standard library, which is
/// the caller in `map_err(TestFailure::msg)`.
#[doc(hidden)]
#[must_use]
pub fn suite_frame(location: ferridriver_expect::CallerLocation) -> Option<String> {
  let parts: Vec<&str> = location.file.split(['/', '\\']).collect();
  let ours = parts
    .windows(2)
    .any(|pair| (pair[0].starts_with("ferridriver-") && pair[1] == "src") || pair == ["library", "core"]);
  (!ours).then(|| format!("at {location}"))
}

/// [`suite_frame`] of the line that called into the caller's function.
#[doc(hidden)]
#[must_use]
#[track_caller]
pub fn caller_frame() -> Option<String> {
  suite_frame(ferridriver_expect::CallerLocation::from_std(
    std::panic::Location::caller(),
  ))
}

impl TestFailure {
  /// A failure carrying only a message, raised at the calling line: what
  /// `throw new Error(message)` is in a Playwright test.
  #[must_use]
  #[track_caller]
  pub fn msg(message: impl fmt::Display) -> Self {
    Self {
      message: message.to_string(),
      stack: caller_frame(),
      diff: None,
      screenshot: None,
      error_context: None,
    }
  }

  /// Point a failure that names no line at the calling one.
  #[track_caller]
  fn located(mut self) -> Self {
    if self.stack.is_none() {
      self.stack = caller_frame();
    }
    self
  }

  /// Wrap a [`ferridriver::FerriError`] with a contextual prefix while
  /// preserving the Playwright-style typed class name. The resulting
  /// message reads `"<prefix>: <Name>: <message>"` for distinguishable
  /// variants and `"<prefix>: <message>"` for unnamed ones, so consumers
  /// that match on `TimeoutError:` still see the marker after the prefix.
  #[must_use]
  #[track_caller]
  pub fn wrap(prefix: impl fmt::Display, err: &ferridriver::FerriError) -> Self {
    Self::msg(format!("{prefix}: {}", err.display_named()))
  }

  /// Prefix the message with `context`, keeping the diff, stack and
  /// captured page state.
  #[must_use]
  pub fn context(mut self, context: impl fmt::Display) -> Self {
    self.message = format!("{context}: {}", self.message);
    self
  }

  /// The typed class name for the variants Playwright distinguishes
  /// (`TimeoutError` / `TargetClosedError`) stays in front of the
  /// message, so the TS bridge can re-hydrate a real class instance from
  /// the `<Name>: <message>` shape, the convention
  /// `ferridriver-node::error::to_napi` uses on the NAPI surface.
  #[track_caller]
  fn from_ferri(err: &ferridriver::FerriError) -> Self {
    Self::msg(err.display_named())
  }

  /// Any other error: its message, then each `source()` underneath it.
  #[track_caller]
  fn from_error(err: &(dyn std::error::Error + 'static)) -> Self {
    let mut message = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
      message.push_str("\n\nCaused by: ");
      message.push_str(&cause.to_string());
      source = cause.source();
    }
    Self::msg(message)
  }
}

/// `?` on any error inside a test, hook or fixture fails it with that
/// error, the way any throw fails a Playwright test. Like `anyhow::Error`,
/// `TestFailure` is therefore not itself a `std::error::Error` (the
/// blanket conversion would otherwise overlap `From<T> for T`), and a
/// message-only failure is [`TestFailure::msg`].
///
/// [`ferridriver::FerriError`] keeps its typed class name and an
/// [`ferridriver_expect::AssertionFailure`] its diff, location and page
/// state.
impl<E> From<E> for TestFailure
where
  E: std::error::Error + Send + Sync + 'static,
{
  #[track_caller]
  fn from(err: E) -> Self {
    let mut slot = Some(err);
    let any: &mut dyn std::any::Any = &mut slot;
    if let Some(ferri) = any
      .downcast_mut::<Option<ferridriver::FerriError>>()
      .and_then(Option::take)
    {
      return Self::from_ferri(&ferri);
    }
    if let Some(assertion) = any
      .downcast_mut::<Option<ferridriver_expect::AssertionFailure>>()
      .and_then(Option::take)
    {
      return crate::expect::value::assertion_failure(assertion).located();
    }
    match slot {
      Some(err) => Self::from_error(&err),
      None => Self::msg(""),
    }
  }
}

/// Convert a `#[ferritest]` body's return value into the runner's uniform
/// `Result<(), TestFailure>`.
///
/// Implemented for `()` and for `Result<(), E>` where `E: fmt::Display + 'static`
/// (covering [`TestFailure`], [`ferridriver::FerriError`],
/// [`ferridriver_expect::AssertionFailure`], [`anyhow::Error`],
/// `Box<dyn std::error::Error>`, `Box<dyn std::error::Error + Send + Sync>`,
/// `String`, `&'static str`, and any standard error type).
pub trait IntoTestResult {
  /// Convert this test return value into a runner result.
  ///
  /// # Errors
  ///
  /// Returns the [`TestFailure`] when the test returned an `Err`.
  fn into_test_result(self) -> std::result::Result<(), TestFailure>;
}

impl IntoTestResult for () {
  fn into_test_result(self) -> std::result::Result<(), TestFailure> {
    Ok(())
  }
}

impl<E: fmt::Display + 'static> IntoTestResult for std::result::Result<(), E> {
  fn into_test_result(self) -> std::result::Result<(), TestFailure> {
    self.map_err(|err| {
      let mut slot = Some(err);
      let any: &mut dyn std::any::Any = &mut slot;
      if let Some(failure) = any.downcast_mut::<Option<TestFailure>>().and_then(Option::take) {
        return failure;
      }
      if let Some(ferri) = any
        .downcast_mut::<Option<ferridriver::FerriError>>()
        .and_then(Option::take)
      {
        return TestFailure::from_ferri(&ferri);
      }
      if let Some(assertion) = any
        .downcast_mut::<Option<ferridriver_expect::AssertionFailure>>()
        .and_then(Option::take)
      {
        return crate::expect::value::assertion_failure(assertion);
      }
      if let Some(anyhow_err) = any.downcast_mut::<Option<anyhow::Error>>().and_then(Option::take) {
        return TestFailure::msg(format!("{anyhow_err:#}"));
      }
      if let Some(boxed) = any
        .downcast_mut::<Option<Box<dyn std::error::Error>>>()
        .and_then(Option::take)
      {
        return TestFailure::from_error(boxed.as_ref());
      }
      if let Some(boxed) = any
        .downcast_mut::<Option<Box<dyn std::error::Error + Send + Sync>>>()
        .and_then(Option::take)
      {
        return TestFailure::from_error(boxed.as_ref());
      }
      match slot {
        Some(err) => TestFailure::msg(err),
        None => TestFailure::msg(""),
      }
    })
  }
}

/// Attach context to a failure on its way out, as `anyhow::Context`:
///
/// ```ignore
/// let n: u32 = text.parse().context("todo counter")?;
/// let row = rows.first().context("no rows rendered")?;
/// ```
pub trait Context<T> {
  /// Fail with `context` in front of the underlying reason.
  ///
  /// # Errors
  ///
  /// The underlying failure, prefixed.
  #[track_caller]
  fn context(self, context: impl fmt::Display) -> std::result::Result<T, TestFailure>;

  /// [`Self::context`] with the text built only on failure.
  ///
  /// # Errors
  ///
  /// The underlying failure, prefixed.
  #[track_caller]
  fn with_context<C: fmt::Display>(self, context: impl FnOnce() -> C) -> std::result::Result<T, TestFailure>;
}

// Matched rather than mapped: a closure is a caller of its own, and the
// failure would name its line instead of the test's.
impl<T, E> Context<T> for std::result::Result<T, E>
where
  TestFailure: From<E>,
{
  #[track_caller]
  fn context(self, context: impl fmt::Display) -> std::result::Result<T, TestFailure> {
    match self {
      Ok(value) => Ok(value),
      Err(e) => Err(TestFailure::from(e).located().context(context)),
    }
  }

  #[track_caller]
  fn with_context<C: fmt::Display>(self, context: impl FnOnce() -> C) -> std::result::Result<T, TestFailure> {
    match self {
      Ok(value) => Ok(value),
      Err(e) => Err(TestFailure::from(e).located().context(context())),
    }
  }
}

impl<T> Context<T> for Option<T> {
  #[track_caller]
  fn context(self, context: impl fmt::Display) -> std::result::Result<T, TestFailure> {
    match self {
      Some(value) => Ok(value),
      None => Err(TestFailure::msg(context)),
    }
  }

  #[track_caller]
  fn with_context<C: fmt::Display>(self, context: impl FnOnce() -> C) -> std::result::Result<T, TestFailure> {
    match self {
      Some(value) => Ok(value),
      None => Err(TestFailure::msg(context())),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn into_test_result_supports_unit_anyhow_boxed_error_and_strings() {
    assert!(().into_test_result().is_ok());

    let anyhow_err: std::result::Result<(), anyhow::Error> = Err(anyhow::anyhow!("root cause").context("outer layer"));
    let failure = anyhow_err.into_test_result().expect_err("anyhow err");
    assert!(failure.message.contains("outer layer"), "{}", failure.message);
    assert!(failure.message.contains("root cause"), "{}", failure.message);

    let boxed_err: std::result::Result<(), Box<dyn std::error::Error>> =
      Err(Box::new(std::io::Error::other("io failure")));
    let failure = boxed_err.into_test_result().expect_err("boxed err");
    assert!(failure.message.contains("io failure"), "{}", failure.message);

    let str_err: std::result::Result<(), &str> = Err("str failure");
    assert_eq!(str_err.into_test_result().expect_err("str").message, "str failure");

    let string_err: std::result::Result<(), String> = Err("string failure".to_string());
    assert_eq!(
      string_err.into_test_result().expect_err("string").message,
      "string failure"
    );

    let rich = TestFailure {
      message: "assertion failed".into(),
      stack: Some("at tests/e2e.rs:10:5".into()),
      diff: Some("- expected\n+ actual".into()),
      screenshot: None,
      error_context: Some("- button".into()),
    };
    let preserved: std::result::Result<(), TestFailure> = Err(rich);
    let out = preserved.into_test_result().expect_err("preserved");
    assert_eq!(out.stack.as_deref(), Some("at tests/e2e.rs:10:5"));
    assert_eq!(out.diff.as_deref(), Some("- expected\n+ actual"));
    assert_eq!(out.error_context.as_deref(), Some("- button"));
  }
}
