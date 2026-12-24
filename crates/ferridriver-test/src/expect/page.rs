//! Snapshot / screenshot / aria matchers for `Expect<P>` where `P: AsSubject<Page>`.
//! The url / title matchers live in [`ferridriver_expect::page`].

use std::future::Future;

use ferridriver::Page;
use ferridriver_expect::{AsSubject, Expect, ExpectContext, MatchError, Matcher, poll_traced};

use super::ScreenshotMatcherOptions;
use super::locator::{
  SnapshotMeta, capture_page_ref_with_options, finalize_poll_result, finish_snapshot_result, run_screenshot_matcher,
};
use crate::model::TestFailure;

fn page_ctx(method: &'static str, is_not: bool) -> ExpectContext {
  ExpectContext {
    method,
    subject: "page".into(),
    is_not,
    is_soft: false,
  }
}

async fn poll_until_test<F, Fut>(
  page: &Page,
  meta: &SnapshotMeta<'_>,
  ctx: ExpectContext,
  check: F,
) -> Result<(), TestFailure>
where
  F: FnMut() -> Fut,
  Fut: Future<Output = Result<(), MatchError>>,
{
  let params = serde_json::json!({
    "isNot": ctx.is_not,
    "timeout": u64::try_from(meta.timeout.as_millis()).unwrap_or(u64::MAX),
  });
  let result = poll_traced(Some(page), params, meta.timeout, ctx, check).await;
  finalize_poll_result(result, meta)
}

/// Snapshot matchers for `expect(page)`. Import via
/// `use ferridriver_test::expect::PageSnapshotMatchers;`.
pub trait PageSnapshotMatchers {
  /// Playwright `toHaveScreenshot(name, options?)`: compare the page's
  /// screenshot to a baseline image. Options chain through
  /// [`super::ScreenshotSetters`].
  fn to_have_screenshot<'a>(&'a self, name: &'a str) -> Matcher<'a, ScreenshotMatcherOptions, TestFailure>;

  /// Playwright `toMatchAriaSnapshot(yaml)`, against the whole page.
  fn to_match_aria_snapshot<'a>(&'a self, expected: &'a str) -> Matcher<'a, (), TestFailure>;
}

impl<P: AsSubject<Page> + Sync> PageSnapshotMatchers for Expect<P> {
  fn to_have_screenshot<'a>(&'a self, name: &'a str) -> Matcher<'a, ScreenshotMatcherOptions, TestFailure> {
    let (page, meta) = (self.subject.as_subject(), SnapshotMeta::from_expect(self));
    Matcher::new(move |options: ScreenshotMatcherOptions, timeout| {
      Box::pin(have_screenshot_impl(page, meta, name, options.within(timeout)))
    })
  }

  fn to_match_aria_snapshot<'a>(&'a self, expected: &'a str) -> Matcher<'a, (), TestFailure> {
    let (page, meta) = (self.subject.as_subject(), SnapshotMeta::from_expect(self));
    Matcher::new(move |(), timeout| Box::pin(match_aria_snapshot_impl(page, meta.within(timeout), expected)))
  }
}

async fn have_screenshot_impl(
  page: &Page,
  meta: SnapshotMeta<'_>,
  name: &str,
  options: ScreenshotMatcherOptions,
) -> Result<(), TestFailure> {
  run_screenshot_matcher(meta, name, options, |opts| async move {
    capture_page_ref_with_options(page, &opts).await
  })
  .await
}

async fn match_aria_snapshot_impl(page: &Page, meta: SnapshotMeta<'_>, expected: &str) -> Result<(), TestFailure> {
  let Some(page_arc) = page.inner().upgrade_page_backref() else {
    return finish_snapshot_result(
      Err(TestFailure::msg("toMatchAriaSnapshot: page handle is no longer live")),
      &meta,
    );
  };
  let is_not = meta.is_not;
  let cfg = crate::expect::current_expect_config();
  let expected = crate::expect::aria_template_with_children(expected, cfg.to_match_aria_snapshot.children.as_deref());

  poll_until_test(page, &meta, page_ctx("toMatchAriaSnapshot", is_not), || {
    let expected = expected.clone();
    let page_arc = std::sync::Arc::clone(&page_arc);
    async move {
      // Page-scoped `to.match.aria` matches against `document.body`
      // (`injectedScript.ts::expect`), through the same template
      // matcher the locator form uses — a plain substring test on the
      // rendered YAML accepted and rejected the wrong things.
      let result = page_arc
        .locator("body")
        .match_aria_snapshot(&expected, is_not)
        .await
        .map_err(|e| MatchError::new("(aria snapshot)", format!("error: {e}")))?;
      if result.matches == is_not {
        Err(MatchError::new(
          format!("{}\n{expected}", if is_not { "not matching" } else { "matching" }),
          result.received,
        ))
      } else {
        Ok(())
      }
    }
  })
  .await
}
