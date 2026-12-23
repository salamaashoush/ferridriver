//! Snapshot / screenshot / aria matchers for `Expect<P>` where `P: AsSubject<Page>`.
//! The url / title matchers live in [`ferridriver_expect::page`].

use std::future::Future;

use ferridriver::Page;
use ferridriver_expect::{AsSubject, Expect, ExpectContext, MatchError, poll_traced};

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
  fn to_have_screenshot(&self, name: &str) -> impl Future<Output = Result<(), TestFailure>> + Send;
  /// Playwright `toHaveScreenshot(name, options?)` with the full capture
  /// option bag.
  fn to_have_screenshot_with(
    &self,
    name: &str,
    options: crate::expect::ScreenshotMatcherOptions,
  ) -> impl Future<Output = Result<(), TestFailure>> + Send;
  fn to_match_aria_snapshot(&self, expected: &str) -> impl Future<Output = Result<(), TestFailure>> + Send;
}

impl<P: AsSubject<Page> + Sync> PageSnapshotMatchers for Expect<P> {
  fn to_have_screenshot(&self, name: &str) -> impl Future<Output = Result<(), TestFailure>> + Send {
    have_screenshot_impl(
      self.subject.as_subject(),
      SnapshotMeta::from_expect(self),
      name,
      crate::expect::ScreenshotMatcherOptions::default(),
    )
  }

  fn to_have_screenshot_with(
    &self,
    name: &str,
    options: crate::expect::ScreenshotMatcherOptions,
  ) -> impl Future<Output = Result<(), TestFailure>> + Send {
    have_screenshot_impl(
      self.subject.as_subject(),
      SnapshotMeta::from_expect(self),
      name,
      options,
    )
  }

  fn to_match_aria_snapshot(&self, expected: &str) -> impl Future<Output = Result<(), TestFailure>> + Send {
    match_aria_snapshot_impl(self.subject.as_subject(), SnapshotMeta::from_expect(self), expected)
  }
}

async fn have_screenshot_impl(
  page: &Page,
  meta: SnapshotMeta<'_>,
  name: &str,
  options: crate::expect::ScreenshotMatcherOptions,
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
