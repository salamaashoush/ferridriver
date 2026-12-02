//! `Expect<T>` builder shared by every consumer (test runner, `QuickJS`
//! binding, plain Rust callers). Targets are subjects of web-first
//! matchers — owned or borrowed `Locator`, `LocatorBuilder<O>`, `Page` /
//! `Arc<Page>`, and `HttpResponse`. Value matchers live on
//! [`crate::ExpectValue`] instead, and polling builders (`ExpectPoll`,
//! `to_pass`) come directly from [`ferrijs_expect::builder`].

use std::sync::Arc;
use std::time::Duration;

pub use ferrijs_expect::builder::{ExpectPoll, ToPassOptions, expect_poll, to_pass, to_pass_with_options};

/// Borrows a matcher subject `T` from an owned value, reference, or smart
/// pointer passed to [`expect`].
///
/// Unlike [`std::borrow::Borrow`], this bridges double indirections such as
/// `&Arc<Page>` and `&LocatorBuilder<O>` so both owned
/// (`expect(page.locator("#out"))`) and borrowed (`expect(&page)`,
/// `expect(&page.locator("#out"))`) call sites compile cleanly.
pub trait AsSubject<T: ?Sized> {
  /// Borrow the underlying subject.
  fn as_subject(&self) -> &T;
}

impl<T: ?Sized, S: AsSubject<T> + ?Sized> AsSubject<T> for &S {
  fn as_subject(&self) -> &T {
    (**self).as_subject()
  }
}

impl<T: ?Sized, S: AsSubject<T> + ?Sized> AsSubject<T> for &mut S {
  fn as_subject(&self) -> &T {
    (**self).as_subject()
  }
}

impl AsSubject<ferridriver::Locator> for ferridriver::Locator {
  fn as_subject(&self) -> &ferridriver::Locator {
    self
  }
}

impl<O> AsSubject<ferridriver::Locator> for ferridriver::LocatorBuilder<O> {
  fn as_subject(&self) -> &ferridriver::Locator {
    self
  }
}

impl AsSubject<ferridriver::Page> for ferridriver::Page {
  fn as_subject(&self) -> &ferridriver::Page {
    self
  }
}

impl AsSubject<ferridriver::Page> for Arc<ferridriver::Page> {
  fn as_subject(&self) -> &ferridriver::Page {
    self
  }
}

impl AsSubject<ferridriver::http_client::HttpResponse> for ferridriver::http_client::HttpResponse {
  fn as_subject(&self) -> &ferridriver::http_client::HttpResponse {
    self
  }
}

impl AsSubject<ferridriver::http_client::HttpResponse> for Arc<ferridriver::http_client::HttpResponse> {
  fn as_subject(&self) -> &ferridriver::http_client::HttpResponse {
    self
  }
}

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
///
/// Accepts either owned subjects (`expect(page.locator("#out"))`,
/// `expect(page.get_by_text("Hello"))`, `expect(resp)`) or borrowed subjects
/// (`expect(&page)`, `expect(&locator)`, `expect(&resp)`).
#[must_use]
#[track_caller]
pub fn expect<T>(subject: T) -> Expect<T> {
  Expect {
    subject,
    timeout: crate::poll::default_expect_timeout(),
    is_not: false,
    is_soft: false,
    message: None,
    location: crate::CallerLocation::from_std(std::panic::Location::caller()),
  }
}

/// Create a pre-configured expect with custom defaults (Playwright's
/// `expect.configure()`).
#[must_use]
#[track_caller]
pub fn expect_configured<T>(subject: T, timeout: Duration) -> Expect<T> {
  Expect {
    subject,
    timeout,
    is_not: false,
    is_soft: false,
    message: None,
    location: crate::CallerLocation::from_std(std::panic::Location::caller()),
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
pub struct Expect<T> {
  pub subject: T,
  pub timeout: Duration,
  pub is_not: bool,
  pub is_soft: bool,
  pub message: Option<String>,
  /// Call site captured by `#[track_caller]` on [`expect`] / [`expect_configured`].
  pub location: crate::CallerLocation,
}

impl<T> Expect<T> {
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

  /// Override the timeout for this assertion (milliseconds or [`Duration`]).
  ///
  /// Matches [`ferridriver::Action::timeout`] so callers can write
  /// `expect(&loc).timeout(2_000)` or `expect(&loc).timeout(Duration::from_secs(2))`.
  #[must_use]
  pub fn timeout(mut self, timeout: impl Into<ferridriver::options::TimeoutMs>) -> Self {
    self.timeout = Duration::from_millis(timeout.into().0);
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

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::time::Duration;

  use ferridriver::http_client::HttpResponse;
  use ferridriver::options::{RoleOptions, TextOptions};
  use ferridriver::{Locator, LocatorBuilder, Page};

  use super::{AsSubject, Expect, expect, expect_configured};

  fn assert_locator_subject<L: AsSubject<Locator>>(_: Expect<L>) {}
  fn assert_page_subject<P: AsSubject<Page>>(_: Expect<P>) {}
  fn assert_response_subject<R: AsSubject<HttpResponse>>(_: Expect<R>) {}

  #[test]
  fn owned_and_borrowed_subjects_satisfy_as_subject() {
    fn check(
      loc: Locator,
      role_builder: LocatorBuilder<RoleOptions>,
      text_builder: LocatorBuilder<TextOptions>,
      page: Arc<Page>,
      resp: HttpResponse,
    ) {
      assert_locator_subject(expect(&loc));
      assert_locator_subject(expect(loc));
      assert_locator_subject(expect(&role_builder));
      assert_locator_subject(expect(role_builder));
      assert_locator_subject(expect(&text_builder));
      assert_locator_subject(expect(text_builder));
      assert_page_subject(expect(&page));
      assert_page_subject(expect(&*page));
      assert_page_subject(expect(page));
      assert_response_subject(expect(&resp));
      assert_response_subject(expect(resp));
    }
    let _ = check;
  }

  #[test]
  fn expect_and_expect_configured_capture_caller_location_and_timeout() {
    let line_expect = line!() + 1;
    let e = expect("subject").timeout(2_000).with_message("custom");
    assert_eq!(e.location.line, line_expect);
    assert!(e.location.file.ends_with("builder.rs"));
    assert_eq!(e.timeout, Duration::from_millis(2_000));
    assert_eq!(e.message.as_deref(), Some("custom"));

    let line_cfg = line!() + 1;
    let cfg = expect_configured("subject", Duration::from_secs(3));
    assert_eq!(cfg.location.line, line_cfg);
    assert_eq!(cfg.timeout, Duration::from_secs(3));
  }
}
