//! Faults that fail a pin whatever it asked for.

use ferridriver::error::Result;
use ferridriver::page::Page;

use super::probes::{PageState, wait_one_frame};
use crate::types::{GuardrailKind, GuardrailReport, PinVerifyResult, PinVerifyStatus};

/// Mobile viewport dimensions used when [`VerifyOptions::check_mobile_overflow`] is enabled.
const MOBILE_VIEWPORT_WIDTH: i64 = 390;
const MOBILE_VIEWPORT_HEIGHT: i64 = 844;

const CHECK_DOC_OVERFLOW_JS: &str = r"() => document.documentElement.scrollWidth > window.innerWidth + 1";

/// Load the page at a phone's width and report whether the document overflows, then restore the
/// page's own viewport and scale factor.
pub(super) async fn check_mobile_overflow(page: &Page) -> Result<bool> {
  let overflow = page
    .inner()
    .at_viewport((MOBILE_VIEWPORT_WIDTH, MOBILE_VIEWPORT_HEIGHT), async {
      wait_one_frame(page).await?;
      page.evaluate::<bool>(CHECK_DOC_OVERFLOW_JS).await
    })
    .await;
  wait_one_frame(page).await?;
  overflow
}

pub(super) fn apply_mobile_overflow(results: &mut [PinVerifyResult], overflow: bool) {
  for result in results.iter_mut().filter(|r| r.status != PinVerifyStatus::OtherPage) {
    result.guardrails.mobile_horizontal_overflow = Some(overflow);
    if overflow {
      result.guardrails.issues.push(MOBILE_OVERFLOW_ISSUE.to_string());
      result.healthy = false;
      if matches!(result.status, PinVerifyStatus::Verified | PinVerifyStatus::Unchanged) {
        result.status = PinVerifyStatus::Regressed;
      }
    }
  }
}

const MOBILE_OVERFLOW_ISSUE: &str = "Mobile (390x844) horizontal overflow detected";

pub(super) fn build_guardrails(
  tripped: &[GuardrailKind],
  preexisting: Vec<GuardrailKind>,
  contrast_ratio: Option<f64>,
  post_settle_console_errors: usize,
  post_settle_page_errors: usize,
  mobile_horizontal_overflow: Option<bool>,
) -> GuardrailReport {
  let mut issues = Vec::new();
  for kind in tripped.iter().filter(|kind| !preexisting.contains(kind)) {
    issues.push(match kind {
      GuardrailKind::HorizontalOverflow => "Document horizontal overflow detected".to_string(),
      GuardrailKind::ElementClipped => "Element content is clipped (scroll size exceeds client box)".to_string(),
      GuardrailKind::ContentSpills => "Content spills out of the element over what is beside it".to_string(),
      GuardrailKind::ZeroSize => "Element rendered with zero width or height".to_string(),
      GuardrailKind::ContrastFailed => match contrast_ratio {
        Some(ratio) => format!("WCAG contrast ratio {ratio:.2}:1 below AA threshold"),
        None => "WCAG contrast check failed".to_string(),
      },
    });
  }
  if post_settle_console_errors > 0 {
    issues.push(format!(
      "{post_settle_console_errors} new console.error message(s) observed after settle"
    ));
  }
  if post_settle_page_errors > 0 {
    issues.push(format!(
      "{post_settle_page_errors} new uncaught page error(s) observed after settle"
    ));
  }
  if mobile_horizontal_overflow == Some(true) {
    issues.push(MOBILE_OVERFLOW_ISSUE.to_string());
  }
  GuardrailReport {
    horizontal_overflow: tripped.contains(&GuardrailKind::HorizontalOverflow),
    element_clipped: tripped.contains(&GuardrailKind::ElementClipped),
    content_spills: tripped.contains(&GuardrailKind::ContentSpills),
    zero_size: tripped.contains(&GuardrailKind::ZeroSize),
    contrast_ratio,
    contrast_failed: tripped.contains(&GuardrailKind::ContrastFailed),
    post_settle_console_errors,
    post_settle_page_errors,
    mobile_horizontal_overflow,
    preexisting,
    issues,
  }
}

pub(super) fn build_batch_guardrails(
  pins: &[PinVerifyResult],
  state: &PageState,
  mobile_horizontal_overflow: Option<bool>,
) -> GuardrailReport {
  let judged = || pins.iter().filter(|p| p.status != PinVerifyStatus::OtherPage);
  let trips = |report: &GuardrailReport, kind: GuardrailKind| match kind {
    GuardrailKind::HorizontalOverflow => report.horizontal_overflow,
    GuardrailKind::ElementClipped => report.element_clipped,
    GuardrailKind::ContentSpills => report.content_spills,
    GuardrailKind::ZeroSize => report.zero_size,
    GuardrailKind::ContrastFailed => report.contrast_failed,
  };
  let mut tripped = Vec::new();
  let mut preexisting = Vec::new();
  for kind in [
    GuardrailKind::HorizontalOverflow,
    GuardrailKind::ElementClipped,
    GuardrailKind::ContentSpills,
    GuardrailKind::ZeroSize,
    GuardrailKind::ContrastFailed,
  ] {
    let mut reports = judged().map(|p| &p.guardrails).filter(|g| trips(g, kind)).peekable();
    let page_wide = kind == GuardrailKind::HorizontalOverflow && state.horizontal_overflow;
    if reports.peek().is_none() && !page_wide {
      continue;
    }
    tripped.push(kind);
    if reports.peek().is_some() && reports.all(|g| g.preexisting.contains(&kind)) {
      preexisting.push(kind);
    }
  }
  let min_contrast = judged()
    .filter_map(|p| p.guardrails.contrast_ratio)
    .min_by(f64::total_cmp);
  let most = |count: fn(&GuardrailReport) -> usize| judged().map(|p| count(&p.guardrails)).max().unwrap_or(0);
  build_guardrails(
    &tripped,
    preexisting,
    min_contrast,
    most(|g| g.post_settle_console_errors),
    most(|g| g.post_settle_page_errors),
    mobile_horizontal_overflow,
  )
}

pub(super) fn is_contrast_failed(has_text: bool, ratio: Option<f64>, font_size_px: f64, font_weight: u32) -> bool {
  if !has_text {
    return false;
  }
  let Some(ratio) = ratio else {
    return false;
  };
  let is_large = font_size_px >= 24.0 || (font_weight >= 700 && font_size_px >= 18.66);
  let threshold = if is_large { 3.0 } else { 4.5 };
  ratio < threshold
}
