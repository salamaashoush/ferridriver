//! `Expect<T>` builder shared by every consumer (test runner, `QuickJS`
//! binding, plain Rust callers). Targets are subjects of web-first
//! matchers — `&Locator`, `&Arc<Page>`, `&HttpResponse`. Value matchers
//! live on [`crate::ExpectValue`] instead, and polling builders
//! (`ExpectPoll`, `to_pass`) come directly from [`ferrijs_expect::builder`].

use std::time::Duration;

pub use ferrijs_expect::builder::{ExpectPoll, ToPassOptions, expect_poll, to_pass, to_pass_with_options};

/// Options for `expect(locator).toBeInViewport()`.
#[derive(Debug, Clone, Default)]
pub struct InViewportOptions {
  /// Required intersection ratio in `[0, 1]`. `None` accepts any
  /// non-zero overlap (Playwright default).
  pub ratio: Option<f64>,
}

/// Options for `expect(locator).toBeChecked()`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CheckedOptions {
  /// `false` asserts unchecked.
  pub checked: Option<bool>,
  /// Asserts the mixed state; cannot be combined with `checked`.
  pub indeterminate: Option<bool>,
}

/// Options for `expect(locator).toHaveCSS()`.
#[derive(Debug, Clone, Default)]
pub struct HaveCssOptions {
  /// Pseudo-element to read computed styles from.
  pub pseudo: Option<CssPseudo>,
}

/// Playwright's `pseudo?: 'before' | 'after'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CssPseudo {
  Before,
  After,
}

impl CssPseudo {
  #[must_use]
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Before => "before",
      Self::After => "after",
    }
  }
}

impl std::str::FromStr for CssPseudo {
  type Err = String;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    match s {
      "before" => Ok(Self::Before),
      "after" => Ok(Self::After),
      other => Err(format!("pseudo: expected \"before\" or \"after\", got \"{other}\"")),
    }
  }
}

/// Wrap a subject for auto-retrying assertions.
#[must_use]
pub fn expect<T>(subject: &T) -> Expect<'_, T> {
  Expect {
    subject,
    timeout: crate::poll::default_expect_timeout(),
    is_not: false,
    is_soft: false,
    message: None,
  }
}

/// Create a pre-configured expect with custom defaults (Playwright's
/// `expect.configure()`).
#[must_use]
pub fn expect_configured<T>(subject: &T, timeout: Duration) -> Expect<'_, T> {
  Expect {
    subject,
    timeout,
    is_not: false,
    is_soft: false,
    message: None,
  }
}

/// Auto-retrying assertion builder.
///
/// # Failures
///
/// A web-first matcher returns an [`crate::AssertionFailure`] when its expectation, inverted by
/// [`Expect::not`], still does not hold at the timeout or when the running test's abort signal
/// fires. It fails at once, without retrying, when the page rejects the selector or the expression,
/// the locator matches several elements under strict mode, or the page closes. A failure from an
/// assertion marked [`Expect::soft`] is recorded by the running test's sink and the matcher returns
/// `Ok`.
pub struct Expect<'a, T> {
  pub subject: &'a T,
  pub timeout: Duration,
  pub is_not: bool,
  pub is_soft: bool,
  pub message: Option<String>,
}

impl<T> Expect<'_, T> {
  /// Invert the assertion (Playwright's `.not`).
  #[must_use]
  #[expect(
    clippy::should_implement_trait,
    reason = "Playwright's `.not`: inherent so callers and generated tests chain it without importing `std::ops::Not`"
  )]
  pub fn not(mut self) -> Self {
    self.is_not = !self.is_not;
    self
  }

  /// Override the timeout for this assertion.
  #[must_use]
  pub fn with_timeout(mut self, timeout: Duration) -> Self {
    self.timeout = timeout;
    self
  }

  /// Custom failure-message prefix.
  #[must_use]
  pub fn with_message(mut self, msg: impl Into<String>) -> Self {
    self.message = Some(msg.into());
    self
  }

  /// Mark as soft assertion — error is returned but collected by the
  /// caller rather than thrown.
  #[must_use]
  pub fn soft(mut self) -> Self {
    self.is_soft = true;
    self
  }
}
