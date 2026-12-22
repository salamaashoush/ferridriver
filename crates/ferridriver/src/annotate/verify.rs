//! Mode C closed-loop visual verification for live UI annotations.
//!
//! After an agent edits source code in response to an [`AnnotationBatch`],
//! [`verify_batch`] settles the page, replays any recorded `Alt`-passthrough
//! [`SetupStep`]s, strictly re-locates each pin (`count == 1`), separates
//! factual geometry/style deltas from invariant regression guardrails,
//! composites a side-by-side `Before | After` PNG, and optionally graduates a
//! runnable regression check (`ferridriver-script` + Gherkin BDD).

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::error::Result;
use crate::locator::Locator;
use crate::observed::ObservedFilter;
use crate::page::Page;

use super::composite;
use super::types::{
  Annotation, AnnotationBatch, GeometryDelta, GraduatedCheck, GuardrailReport, PinTarget, PinVerifyResult,
  PinVerifyStatus, SetupStep, StyleDelta, VerifyOptions, VerifyReport, ViewportRect,
};

/// Mobile viewport dimensions used when [`VerifyOptions::check_mobile_overflow`] is enabled.
const MOBILE_VIEWPORT_WIDTH: i64 = 390;
const MOBILE_VIEWPORT_HEIGHT: i64 = 844;

/// Per-step timeout for best-effort `Alt`-passthrough setup replay.
const SETUP_STEP_TIMEOUT_MS: u64 = 1_500;

/// Page-side settle script: waits for pending `<img>` loads, `document.fonts.ready`,
/// finite running Web Animations, and 3 `requestAnimationFrame` cycles, bounded by
/// `timeoutMs`.
const SETTLE_FOR_VERIFY_JS: &str = r"
(async (timeoutMs) => {
  try {
    const budget = Math.max(100, Number(timeoutMs) || 3000);
    const deadline = Date.now() + budget;
    const remaining = () => Math.max(0, deadline - Date.now());
    const sleep = (ms) => new Promise(resolve => setTimeout(resolve, ms));

    const imgs = Array.from(document.images || []).filter(i => !i.complete);
    if (imgs.length && remaining() > 0) {
      const allImgs = Promise.all(imgs.map(img => new Promise(resolve => {
        if (img.complete) return resolve();
        img.addEventListener('load', resolve, { once: true });
        img.addEventListener('error', resolve, { once: true });
      })));
      await Promise.race([allImgs, sleep(Math.min(remaining(), 1500))]);
    }

    if (document.fonts && document.fonts.ready && remaining() > 0) {
      await Promise.race([document.fonts.ready, sleep(Math.min(remaining(), 500))]);
    }

    if (typeof document.getAnimations === 'function' && remaining() > 0) {
      const finite = document.getAnimations().filter(a => {
        try {
          if (a.playState !== 'running') return false;
          const timing = a.effect && a.effect.getTiming ? a.effect.getTiming() : null;
          return !timing || timing.iterations !== Infinity;
        } catch (_) {
          return false;
        }
      });
      if (finite.length) {
        await Promise.race([
          Promise.allSettled(finite.map(a => a.finished)),
          sleep(Math.min(remaining(), 1000)),
        ]);
      }
    }

    for (let i = 0; i < 3; i++) {
      if (remaining() === 0) break;
      await new Promise(resolve => requestAnimationFrame(() => resolve()));
    }
    await sleep(0);
  } catch (_) {}
})
";

/// Element-level inspection script executed against a uniquely re-located element.
const INSPECT_ELEMENT_JS: &str = r"
(el, styleKeys) => {
  const r = el.getBoundingClientRect();
  const cs = window.getComputedStyle(el);
  const toKebab = (k) => k.replace(/[A-Z]/g, (m) => '-' + m.toLowerCase());
  const computed = [];
  for (const key of (Array.isArray(styleKeys) ? styleKeys : [])) {
    let val = cs.getPropertyValue(toKebab(key));
    if (!val && key in cs) {
      val = String(cs[key] ?? '');
    }
    computed.push([key, (val || '').trim()]);
  }

  const ox = cs.overflowX || '';
  const oy = cs.overflowY || '';
  const clippedX = el.clientWidth > 0 && el.scrollWidth > el.clientWidth + 1 && (ox === 'hidden' || ox === 'clip');
  const clippedY = el.clientHeight > 0 && el.scrollHeight > el.clientHeight + 1 && (oy === 'hidden' || oy === 'clip');

  // Resolve effective background color by walking up ancestors past transparent fills.
  const isTransparent = (c) => {
    if (!c || c === 'transparent') return true;
    const m = c.match(/^rgba\(\s*[\d.]+\s*,\s*[\d.]+\s*,\s*[\d.]+\s*,\s*([\d.]+)\s*\)$/);
    return m ? parseFloat(m[1]) <= 0.01 : false;
  };
  let bg = '';
  let cur = el;
  while (cur) {
    const bgCandidate = window.getComputedStyle(cur).backgroundColor;
    if (!isTransparent(bgCandidate)) {
      bg = bgCandidate;
      break;
    }
    cur = cur.parentElement;
  }
  if (!bg) {
    bg = 'rgb(255, 255, 255)';
  }

  const text = (el.textContent || '').trim();
  const fontSizePx = parseFloat(cs.fontSize) || 16;
  const fontWeightNum = parseInt(cs.fontWeight, 10) || (cs.fontWeight === 'bold' ? 700 : 400);

  return {
    rect: { x: r.x, y: r.y, width: r.width, height: r.height },
    computed,
    clipped: clippedX || clippedY,
    docHorizontalOverflow: document.documentElement.scrollWidth > window.innerWidth + 1,
    fgColor: cs.color || '',
    bgColor: bg,
    hasText: text.length > 0,
    fontSizePx,
    fontWeight: fontWeightNum,
  };
}
";

const CHECK_DOC_OVERFLOW_JS: &str = r"() => document.documentElement.scrollWidth > window.innerWidth + 1";
const READ_VIEWPORT_JS: &str = r"() => [window.innerWidth, window.innerHeight]";
const WAIT_ONE_FRAME_JS: &str = r"() => new Promise(resolve => requestAnimationFrame(() => resolve()))";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ElementInspection {
  rect: ViewportRect,
  computed: Vec<(String, String)>,
  clipped: bool,
  doc_horizontal_overflow: bool,
  fg_color: String,
  bg_color: String,
  has_text: bool,
  font_size_px: f64,
  font_weight: u32,
}

enum RelocateOutcome {
  Unique { strategy: &'static str, locator: Locator },
  Ambiguous,
  Removed,
}

/// Run Mode C closed-loop visual verification on `batch` against the live `page`.
///
/// # Errors
///
/// Returns an error if taking the post-edit verification screenshot or writing
/// verification artifacts to `options.artifact_dir` fails.
pub async fn verify_batch(page: &Arc<Page>, batch: &AnnotationBatch, options: &VerifyOptions) -> Result<VerifyReport> {
  // 1. Settle HMR / layout / fonts / finite animations.
  settle_page(page, options.settle_timeout_ms).await;

  let doc_horizontal_overflow = check_doc_horizontal_overflow(page).await;
  let (post_console_errors, post_page_errors) = count_post_settle_errors(page, batch);

  // 2 & 3 & 4. Replay setup steps, strictly re-locate each pin (`count == 1`),
  //    and compute factual deltas + invariant guardrails.
  let mut pin_results = Vec::with_capacity(batch.pins.len());
  let mut last_replayed_setup: Option<&[SetupStep]> = None;

  for pin in &batch.pins {
    if !pin.setup_steps.is_empty() && last_replayed_setup != Some(pin.setup_steps.as_slice()) {
      replay_setup_steps(page, &pin.setup_steps).await;
      last_replayed_setup = Some(pin.setup_steps.as_slice());
    }

    let result = verify_single_pin(
      page,
      pin,
      doc_horizontal_overflow,
      post_console_errors,
      post_page_errors,
    )
    .await;
    pin_results.push(result);
  }

  // Optional mobile viewport overflow check — always restores original viewport.
  let mobile_horizontal_overflow = if options.check_mobile_overflow {
    Some(check_mobile_overflow_with_restore(page, batch).await)
  } else {
    None
  };

  if let Some(mobile_overflow) = mobile_horizontal_overflow {
    for pin_res in &mut pin_results {
      pin_res.guardrails.mobile_horizontal_overflow = Some(mobile_overflow);
      if mobile_overflow {
        pin_res
          .guardrails
          .issues
          .push("Mobile (390x844) horizontal overflow detected".to_string());
        if pin_res.status == PinVerifyStatus::Verified {
          pin_res.status = PinVerifyStatus::Regressed;
        }
      }
    }
  }

  // Aggregate batch-level guardrails.
  let batch_guardrails = build_batch_guardrails(
    &pin_results,
    doc_horizontal_overflow,
    post_console_errors,
    post_page_errors,
    mobile_horizontal_overflow,
  );

  // 5. Capture clean `after` PNG (via `page.screenshot()`, ensuring HUD hiding
  //    and `auto_mask_secrets` password masking) and build `Before | After` diff.
  let verified_at_ms = now_epoch_ms();
  let (before_after_path, before_after_uri) = capture_and_diff_before_after(
    page,
    batch,
    options,
    &mut pin_results,
    batch_guardrails.passed(),
    verified_at_ms,
  )
  .await?;

  let passed = batch_guardrails.passed()
    && pin_results
      .iter()
      .all(|r| r.status == PinVerifyStatus::Verified && r.guardrails.passed());

  // 6. Optional one-click graduation into runnable `ferridriver-script` + BDD.
  let graduated = options.graduate.then(|| generate_graduated_check(batch, &pin_results));

  Ok(VerifyReport {
    batch_id: batch.id.clone(),
    passed,
    verified_at_ms,
    pins: pin_results,
    guardrails: batch_guardrails,
    before_after_path,
    before_after_uri,
    graduated,
  })
}

async fn capture_and_diff_before_after(
  page: &Arc<Page>,
  batch: &AnnotationBatch,
  options: &VerifyOptions,
  pin_results: &mut [PinVerifyResult],
  guardrails_ok: bool,
  verified_at_ms: u64,
) -> Result<(Option<std::path::PathBuf>, Option<String>)> {
  let css_viewport = read_css_viewport(page, batch).await;
  let after_png = page.screenshot().await?;

  let Some(ref before_path) = batch.before_clean_path else {
    return Ok((None, None));
  };
  let Ok(before_png) = tokio::fs::read(before_path).await else {
    return Ok((None, None));
  };

  for (pin, pin_res) in batch.pins.iter().zip(pin_results.iter_mut()) {
    let target_rect = pin_res
      .geometry_delta
      .as_ref()
      .map_or(pin.target.rect, |delta| delta.after);
    if let Ok(pct) = composite::compute_region_pixel_diff(&before_png, &after_png, css_viewport, target_rect) {
      pin_res.pixel_diff_percent = Some(pct);
    }
  }

  let before_union = union_rects(batch.pins.iter().map(|p| p.target.rect));
  let after_union = union_rects(
    pin_results
      .iter()
      .filter_map(|r| r.geometry_delta.as_ref().map(|d| d.after)),
  );

  let header_label = build_diff_header_label(batch, pin_results, guardrails_ok);
  if let Ok(composite_png) = composite::composite_before_after_png(
    &before_png,
    &after_png,
    css_viewport,
    before_union,
    after_union,
    &header_label,
  ) && let Some(ref artifact_dir) = options.artifact_dir
  {
    tokio::fs::create_dir_all(artifact_dir).await?;
    let filename = format!("verify-{verified_at_ms}.png");
    let full_path = artifact_dir.join(&filename);
    tokio::fs::write(&full_path, &composite_png).await?;
    return Ok((Some(full_path), Some(format!("artifact://{filename}"))));
  }

  Ok((None, None))
}

async fn settle_page(page: &Arc<Page>, settle_timeout_ms: u64) {
  let bounded_ms = settle_timeout_ms.max(100);
  if let Ok(arg) = crate::protocol::serializers::argument_from_serde(&bounded_ms) {
    let wall_limit = Duration::from_millis(bounded_ms.saturating_add(500));
    let _ = tokio::time::timeout(wall_limit, page.evaluate(SETTLE_FOR_VERIFY_JS, arg, Some(true))).await;
  }
}

async fn replay_setup_steps(page: &Arc<Page>, steps: &[SetupStep]) {
  let mut replayed_any = false;
  for step in steps {
    match step.action.as_str() {
      "click" => {
        if let Err(err) = page
          .locator(&step.selector)
          .click()
          .timeout(SETUP_STEP_TIMEOUT_MS)
          .await
        {
          tracing::debug!(
            target: "ferridriver::annotate::verify",
            selector = %step.selector,
            error = %err,
            "best-effort setup click step failed during verification"
          );
        }
        replayed_any = true;
      },
      "hover" => {
        if let Err(err) = page
          .locator(&step.selector)
          .hover()
          .timeout(SETUP_STEP_TIMEOUT_MS)
          .await
        {
          tracing::debug!(
            target: "ferridriver::annotate::verify",
            selector = %step.selector,
            error = %err,
            "best-effort setup hover step failed during verification"
          );
        }
        replayed_any = true;
      },
      other => {
        tracing::debug!(
          target: "ferridriver::annotate::verify",
          action = other,
          selector = %step.selector,
          "ignoring unsupported setup step action during verification"
        );
      },
    }
  }
  if replayed_any {
    let _ = page
      .evaluate(
        WAIT_ONE_FRAME_JS,
        crate::protocol::SerializedArgument::default(),
        Some(true),
      )
      .await;
  }
}

async fn verify_single_pin(
  page: &Arc<Page>,
  pin: &Annotation,
  doc_horizontal_overflow: bool,
  post_console_errors: usize,
  post_page_errors: usize,
) -> PinVerifyResult {
  match relocate_pin_strict(page, &pin.target).await {
    RelocateOutcome::Ambiguous => {
      let mut guardrails = base_guardrails(doc_horizontal_overflow, post_console_errors, post_page_errors);
      guardrails
        .issues
        .push("Re-locator matched multiple elements; refused to guess a sibling".to_string());
      PinVerifyResult {
        pin_id: pin.id.clone(),
        number: pin.number,
        status: PinVerifyStatus::Ambiguous,
        matched_by: None,
        geometry_delta: None,
        style_deltas: Vec::new(),
        pixel_diff_percent: None,
        guardrails,
      }
    },
    RelocateOutcome::Removed => PinVerifyResult {
      pin_id: pin.id.clone(),
      number: pin.number,
      status: PinVerifyStatus::Removed,
      matched_by: None,
      geometry_delta: None,
      style_deltas: Vec::new(),
      pixel_diff_percent: None,
      guardrails: base_guardrails(doc_horizontal_overflow, post_console_errors, post_page_errors),
    },
    RelocateOutcome::Unique { strategy, locator } => {
      let before_styles: &[(String, String)] = pin.css.as_ref().map_or(&[], |css| css.computed.as_slice());
      let style_keys: Vec<String> = before_styles.iter().map(|(k, _)| k.clone()).collect();

      let inspection: Option<ElementInspection> = locator.eval_with(INSPECT_ELEMENT_JS, &style_keys).await.ok();
      let Some(info) = inspection else {
        return PinVerifyResult {
          pin_id: pin.id.clone(),
          number: pin.number,
          status: PinVerifyStatus::Removed,
          matched_by: Some(strategy.to_string()),
          geometry_delta: None,
          style_deltas: Vec::new(),
          pixel_diff_percent: None,
          guardrails: base_guardrails(doc_horizontal_overflow, post_console_errors, post_page_errors),
        };
      };

      let geometry_delta = compute_geometry_delta(pin.target.rect, info.rect);
      let style_deltas = compute_style_deltas(before_styles, &info.computed);

      let contrast_ratio = compute_wcag_contrast_ratio(&info.fg_color, &info.bg_color);
      let contrast_failed = is_contrast_failed(info.has_text, contrast_ratio, info.font_size_px, info.font_weight);

      let zero_size = !info.rect.is_non_empty();
      let element_clipped = info.clipped;
      let effective_doc_overflow = doc_horizontal_overflow || info.doc_horizontal_overflow;

      let mut guardrails = GuardrailReport {
        horizontal_overflow: effective_doc_overflow,
        element_clipped,
        zero_size,
        contrast_ratio,
        contrast_failed,
        post_settle_console_errors: post_console_errors,
        post_settle_page_errors: post_page_errors,
        mobile_horizontal_overflow: None,
        issues: Vec::new(),
      };
      populate_guardrail_issues(&mut guardrails);

      let status = if guardrails.passed() {
        PinVerifyStatus::Verified
      } else {
        PinVerifyStatus::Regressed
      };

      PinVerifyResult {
        pin_id: pin.id.clone(),
        number: pin.number,
        status,
        matched_by: Some(strategy.to_string()),
        geometry_delta: Some(geometry_delta),
        style_deltas,
        pixel_diff_percent: None,
        guardrails,
      }
    },
  }
}

/// Strictly re-locate `target` using ranked strategies in order:
/// `exact_selector` -> `test_id` -> `aria` -> `interactive_locator`.
///
/// Only accepts a strategy when `locator.count().await == Ok(1)`.
async fn relocate_pin_strict(page: &Arc<Page>, target: &PinTarget) -> RelocateOutcome {
  let mut candidates: Vec<(&'static str, Locator)> = Vec::with_capacity(4);

  if let Some(ref sel) = target.exact_selector
    && !sel.trim().is_empty()
  {
    candidates.push(("exact_selector", scoped_locator(page, &target.frame_path, sel)));
  }

  if let Some(ref tid) = target.test_id
    && !tid.trim().is_empty()
  {
    let attr_sel = format!("[data-testid=\"{}\"]", escape_css_attr(tid));
    candidates.push(("test_id", scoped_locator(page, &target.frame_path, &attr_sel)));
  }

  if let (Some(role), Some(name)) = (target.role.as_deref(), target.accessible_name.as_deref())
    && !role.trim().is_empty()
    && !name.trim().is_empty()
  {
    candidates.push(("aria", scoped_role_locator(page, &target.frame_path, role, name)));
  }

  if let Some(ref sel) = target.interactive_locator
    && !sel.trim().is_empty()
  {
    candidates.push(("interactive_locator", scoped_locator(page, &target.frame_path, sel)));
  }

  let mut saw_ambiguous = false;
  for (strategy, locator) in candidates {
    match locator.count().await {
      Ok(1) => return RelocateOutcome::Unique { strategy, locator },
      Ok(n) if n > 1 => {
        saw_ambiguous = true;
      },
      Ok(_) | Err(_) => {},
    }
  }

  if saw_ambiguous {
    RelocateOutcome::Ambiguous
  } else {
    RelocateOutcome::Removed
  }
}

fn scoped_locator(page: &Arc<Page>, frame_path: &[String], selector: &str) -> Locator {
  if let Some((first, rest)) = frame_path.split_first() {
    let mut fl = page.frame_locator(first.as_str());
    for next in rest {
      fl = fl.frame_locator(next.as_str());
    }
    fl.locator(selector)
  } else {
    page.locator(selector)
  }
}

fn scoped_role_locator(page: &Arc<Page>, frame_path: &[String], role: &str, name: &str) -> Locator {
  if let Some((first, rest)) = frame_path.split_first() {
    let mut fl = page.frame_locator(first.as_str());
    for next in rest {
      fl = fl.frame_locator(next.as_str());
    }
    fl.get_by_role(role).name(name).exact(true).into_locator()
  } else {
    page.get_by_role(role).name(name).exact(true).into_locator()
  }
}

fn count_post_settle_errors(page: &Arc<Page>, batch: &AnnotationBatch) -> (usize, usize) {
  let console_errors = page
    .console_messages(ObservedFilter::All)
    .iter()
    .filter(|msg| {
      msg.type_str().eq_ignore_ascii_case("error") && !is_ignorable_favicon_error(msg.text(), &msg.location().url)
    })
    .count();
  let page_errors = page.page_errors(ObservedFilter::All).len();
  (
    console_errors.saturating_sub(batch.console_error_baseline),
    page_errors.saturating_sub(batch.page_error_baseline),
  )
}

/// Returns `true` for harmless browser `/favicon.ico` 404 console errors that should
/// not fail Mode C post-settle verification guardrails.
#[must_use]
pub(crate) fn is_ignorable_favicon_error(text: &str, location_url: &str) -> bool {
  let url_lower = location_url.to_ascii_lowercase();
  let text_lower = text.to_ascii_lowercase();
  let is_favicon =
    url_lower.contains("/favicon.ico") || url_lower.ends_with("favicon.ico") || text_lower.contains("favicon.ico");
  if !is_favicon {
    return false;
  }
  text_lower.contains("404") || text_lower.contains("failed to load resource")
}

async fn check_doc_horizontal_overflow(page: &Arc<Page>) -> bool {
  page.eval::<bool>(CHECK_DOC_OVERFLOW_JS).await.unwrap_or(false)
}

async fn read_css_viewport(page: &Arc<Page>, batch: &AnnotationBatch) -> (f64, f64) {
  if let Ok([w, h]) = page.eval::<[f64; 2]>(READ_VIEWPORT_JS).await
    && w.is_finite()
    && h.is_finite()
    && w >= 1.0
    && h >= 1.0
  {
    return (w, h);
  }
  (batch.viewport_width.max(1.0), batch.viewport_height.max(1.0))
}

async fn check_mobile_overflow_with_restore(page: &Arc<Page>, batch: &AnnotationBatch) -> bool {
  let saved_viewport = if let Some(vp) = page.viewport_size() {
    vp
  } else {
    let (w, h) = read_css_viewport(page, batch).await;
    (f64_to_i64_viewport(w, 1280), f64_to_i64_viewport(h, 720))
  };

  if page
    .set_viewport_size(MOBILE_VIEWPORT_WIDTH, MOBILE_VIEWPORT_HEIGHT)
    .await
    .is_err()
  {
    return false;
  }

  let _ = page
    .evaluate(
      WAIT_ONE_FRAME_JS,
      crate::protocol::SerializedArgument::default(),
      Some(true),
    )
    .await;
  let overflow = check_doc_horizontal_overflow(page).await;

  // Always restore the caller's original viewport, even if checks fail.
  let _ = page.set_viewport_size(saved_viewport.0, saved_viewport.1).await;
  let _ = page
    .evaluate(
      WAIT_ONE_FRAME_JS,
      crate::protocol::SerializedArgument::default(),
      Some(true),
    )
    .await;

  overflow
}

#[expect(
  clippy::cast_possible_truncation,
  reason = "viewport dimensions are clamped to [1, 16384] before converting to i64"
)]
fn f64_to_i64_viewport(v: f64, fallback: i64) -> i64 {
  if v.is_finite() && v >= 1.0 {
    v.round().clamp(1.0, 16_384.0) as i64
  } else {
    fallback
  }
}

fn base_guardrails(
  horizontal_overflow: bool,
  post_settle_console_errors: usize,
  post_settle_page_errors: usize,
) -> GuardrailReport {
  let mut guardrails = GuardrailReport {
    horizontal_overflow,
    element_clipped: false,
    zero_size: false,
    contrast_ratio: None,
    contrast_failed: false,
    post_settle_console_errors,
    post_settle_page_errors,
    mobile_horizontal_overflow: None,
    issues: Vec::new(),
  };
  populate_guardrail_issues(&mut guardrails);
  guardrails
}

fn populate_guardrail_issues(guardrails: &mut GuardrailReport) {
  if guardrails.horizontal_overflow {
    guardrails
      .issues
      .push("Document horizontal overflow detected".to_string());
  }
  if guardrails.element_clipped {
    guardrails
      .issues
      .push("Element content is clipped (scroll size exceeds client box)".to_string());
  }
  if guardrails.zero_size {
    guardrails
      .issues
      .push("Element rendered with zero width or height".to_string());
  }
  if guardrails.contrast_failed {
    if let Some(ratio) = guardrails.contrast_ratio {
      guardrails
        .issues
        .push(format!("WCAG contrast ratio {ratio:.2}:1 below AA threshold"));
    } else {
      guardrails.issues.push("WCAG contrast check failed".to_string());
    }
  }
  if guardrails.post_settle_console_errors > 0 {
    guardrails.issues.push(format!(
      "{} new console.error message(s) observed after settle",
      guardrails.post_settle_console_errors
    ));
  }
  if guardrails.post_settle_page_errors > 0 {
    guardrails.issues.push(format!(
      "{} new uncaught page error(s) observed after settle",
      guardrails.post_settle_page_errors
    ));
  }
  if guardrails.mobile_horizontal_overflow == Some(true) {
    guardrails
      .issues
      .push("Mobile (390x844) horizontal overflow detected".to_string());
  }
}

fn build_batch_guardrails(
  pins: &[PinVerifyResult],
  doc_horizontal_overflow: bool,
  post_console_errors: usize,
  post_page_errors: usize,
  mobile_horizontal_overflow: Option<bool>,
) -> GuardrailReport {
  let horizontal_overflow = doc_horizontal_overflow || pins.iter().any(|p| p.guardrails.horizontal_overflow);
  let element_clipped = pins.iter().any(|p| p.guardrails.element_clipped);
  let zero_size = pins.iter().any(|p| p.guardrails.zero_size);
  let contrast_failed = pins.iter().any(|p| p.guardrails.contrast_failed);
  let min_contrast = pins
    .iter()
    .filter_map(|p| p.guardrails.contrast_ratio)
    .min_by(f64::total_cmp);

  let mut report = GuardrailReport {
    horizontal_overflow,
    element_clipped,
    zero_size,
    contrast_ratio: min_contrast,
    contrast_failed,
    post_settle_console_errors: post_console_errors,
    post_settle_page_errors: post_page_errors,
    mobile_horizontal_overflow,
    issues: Vec::new(),
  };
  populate_guardrail_issues(&mut report);
  report
}

/// Compute factual bounding-box deltas between `before` and `after`.
///
/// Sizing and position changes are always reported as neutral factual deltas,
/// never treated as automatic regressions.
#[must_use]
pub fn compute_geometry_delta(before: ViewportRect, after: ViewportRect) -> GeometryDelta {
  GeometryDelta {
    before,
    after,
    dx: after.x - before.x,
    dy: after.y - before.y,
    dw: after.width - before.width,
    dh: after.height - before.height,
  }
}

/// Compute factual computed-style deltas for properties captured in `before`.
#[must_use]
pub fn compute_style_deltas(before: &[(String, String)], after: &[(String, String)]) -> Vec<StyleDelta> {
  let mut deltas = Vec::new();
  for (prop, before_val) in before {
    if let Some((_, after_val)) = after.iter().find(|(k, _)| k == prop)
      && before_val != after_val
    {
      deltas.push(StyleDelta {
        property: prop.clone(),
        before: before_val.clone(),
        after: after_val.clone(),
      });
    }
  }
  deltas
}

/// Generate a runnable `ferridriver-script` JS regression check and equivalent
/// Gherkin BDD snippet from an annotation batch and its verification results.
#[must_use]
pub fn generate_graduated_check(batch: &AnnotationBatch, results: &[PinVerifyResult]) -> GraduatedCheck {
  let mut script = String::new();
  let _ = writeln!(script, "// Graduated visual check for annotation batch {}", batch.id);
  let _ = writeln!(script, "const consoleErrors = [];");
  let _ = writeln!(script, "const pageErrors = [];");
  let _ = writeln!(
    script,
    "page.on('console', (msg) => {{ if (msg.type() === 'error') consoleErrors.push(msg.text()); }});"
  );
  let _ = writeln!(script, "page.on('pageerror', (err) => pageErrors.push(String(err)));");
  let _ = writeln!(script, "await page.goto({});", quote_js(&batch.url));

  let mut bdd = String::new();
  let scenario_title = if batch.title.trim().is_empty() {
    batch.url.as_str()
  } else {
    batch.title.as_str()
  };
  let _ = writeln!(
    bdd,
    "Feature: Visual regression checks ({})",
    sanitize_inline(&batch.id)
  );
  let _ = writeln!(
    bdd,
    "  Scenario: Verify annotated UI on {}",
    sanitize_inline(scenario_title)
  );
  let _ = writeln!(bdd, "    Given I navigate to {}", quote_gherkin(&batch.url));

  let mut emitted_setup: Option<&[SetupStep]> = None;

  for pin in &batch.pins {
    let pin_status = results
      .iter()
      .find(|r| r.pin_id == pin.id)
      .map_or(PinVerifyStatus::Verified, |r| r.status);
    let locator = preferred_graduated_locator(&pin.target);
    let note_summary = sanitize_inline(&pin.note);

    let _ = writeln!(script);
    let _ = writeln!(script, "// Pin #{}: {note_summary}", pin.number);

    if !pin.setup_steps.is_empty() && emitted_setup != Some(pin.setup_steps.as_slice()) {
      for step in &pin.setup_steps {
        if step.action == "hover" {
          let _ = writeln!(script, "await page.locator({}).hover();", quote_js(&step.selector));
          let _ = writeln!(bdd, "    When I hover over {}", quote_gherkin(&step.selector));
        } else {
          let _ = writeln!(script, "await page.locator({}).click();", quote_js(&step.selector));
          let _ = writeln!(bdd, "    When I click {}", quote_gherkin(&step.selector));
        }
      }
      emitted_setup = Some(pin.setup_steps.as_slice());
    }

    let pin_var = format!("pin{}", pin.number);
    let _ = writeln!(script, "const {pin_var} = page.locator({});", quote_js(&locator));
    if pin_status == PinVerifyStatus::Removed {
      let _ = writeln!(script, "await expect({pin_var}).not.toBeVisible();");
      let _ = writeln!(bdd, "    Then {} should not be visible", quote_gherkin(&locator));
    } else {
      let _ = writeln!(script, "await expect({pin_var}).toBeVisible();");
      let _ = writeln!(
        script,
        "const {pin_var}Clipped = await {pin_var}.evaluate((el) => {{ const cs = getComputedStyle(el); return (el.clientWidth > 0 && el.scrollWidth > el.clientWidth + 1 && (cs.overflowX === 'hidden' || cs.overflowX === 'clip')) || (el.clientHeight > 0 && el.scrollHeight > el.clientHeight + 1 && (cs.overflowY === 'hidden' || cs.overflowY === 'clip')); }});"
      );
      let _ = writeln!(script, "expect({pin_var}Clipped).toBe(false);");
      let _ = writeln!(bdd, "    Then {} should be visible", quote_gherkin(&locator));
    }
  }

  let _ = writeln!(script);
  let _ = writeln!(
    script,
    "const hasHorizontalOverflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 1);"
  );
  let _ = writeln!(script, "expect(hasHorizontalOverflow).toBe(false);");
  let _ = writeln!(script, "expect(consoleErrors).toHaveLength(0);");
  let _ = writeln!(script, "expect(pageErrors).toHaveLength(0);");

  let _ = writeln!(
    bdd,
    "    # Invariants: zero horizontal overflow and zero console/page errors"
  );

  GraduatedCheck { script, bdd }
}

fn preferred_graduated_locator(target: &PinTarget) -> String {
  if let Some(ref loc) = target.interactive_locator
    && !loc.trim().is_empty()
  {
    return loc.clone();
  }
  if let Some(ref sel) = target.exact_selector
    && !sel.trim().is_empty()
  {
    return sel.clone();
  }
  if let Some(ref tid) = target.test_id
    && !tid.trim().is_empty()
  {
    return format!("[data-testid=\"{}\"]", escape_css_attr(tid));
  }
  if !target.tag.trim().is_empty() {
    return target.tag.clone();
  }
  "body".to_string()
}

fn build_diff_header_label(batch: &AnnotationBatch, results: &[PinVerifyResult], guardrails_ok: bool) -> String {
  let status_glyph = if guardrails_ok && results.iter().all(|r| r.status == PinVerifyStatus::Verified) {
    "✓"
  } else {
    "!"
  };
  if let [single] = results
    && let Some(pct) = single.pixel_diff_percent
  {
    return format!("{} | {:.1}% {}", batch.id.to_uppercase(), pct, status_glyph);
  }
  format!(
    "{} | {} PINS {}",
    batch.id.to_uppercase(),
    batch.pins.len(),
    status_glyph
  )
}

fn union_rects(rects: impl Iterator<Item = ViewportRect>) -> Option<ViewportRect> {
  let mut acc: Option<ViewportRect> = None;
  for r in rects {
    if !r.is_non_empty() {
      continue;
    }
    acc = Some(match acc {
      None => r,
      Some(cur) => {
        let x0 = cur.x.min(r.x);
        let y0 = cur.y.min(r.y);
        let x1 = (cur.x + cur.width).max(r.x + r.width);
        let y1 = (cur.y + cur.height).max(r.y + r.height);
        ViewportRect {
          x: x0,
          y: y0,
          width: (x1 - x0).max(0.0),
          height: (y1 - y0).max(0.0),
        }
      },
    });
  }
  acc
}

fn compute_wcag_contrast_ratio(fg: &str, bg: &str) -> Option<f64> {
  let fg_rgb = parse_css_rgb(fg)?;
  let bg_rgb = parse_css_rgb(bg)?;
  let l1 = relative_luminance(fg_rgb);
  let l2 = relative_luminance(bg_rgb);
  let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
  Some((lighter + 0.05) / (darker + 0.05))
}

fn is_contrast_failed(has_text: bool, ratio: Option<f64>, font_size_px: f64, font_weight: u32) -> bool {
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

fn parse_css_rgb(raw: &str) -> Option<(u8, u8, u8)> {
  let trimmed = raw.trim();
  let inner = trimmed
    .strip_prefix("rgba(")
    .or_else(|| trimmed.strip_prefix("rgb("))?
    .strip_suffix(')')?;
  let mut parts = inner
    .split([',', '/'])
    .flat_map(str::split_whitespace)
    .filter(|s| !s.is_empty());
  let r = parse_channel(parts.next()?)?;
  let g = parse_channel(parts.next()?)?;
  let b = parse_channel(parts.next()?)?;
  Some((r, g, b))
}

#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "channel value is clamped to [0.0, 255.0] before truncation"
)]
fn parse_channel(token: &str) -> Option<u8> {
  let val = token.trim().parse::<f64>().ok()?;
  if !val.is_finite() {
    return None;
  }
  Some(val.round().clamp(0.0, 255.0) as u8)
}

fn relative_luminance((r, g, b): (u8, u8, u8)) -> f64 {
  fn linearize(c: u8) -> f64 {
    let s = f64::from(c) / 255.0;
    if s <= 0.03928 {
      s / 12.92
    } else {
      ((s + 0.055) / 1.055).powf(2.4)
    }
  }
  0.2126 * linearize(r) + 0.7152 * linearize(g) + 0.0722 * linearize(b)
}

fn escape_css_attr(raw: &str) -> String {
  let mut out = String::with_capacity(raw.len());
  for ch in raw.chars() {
    match ch {
      '\\' | '"' => {
        out.push('\\');
        out.push(ch);
      },
      _ => out.push(ch),
    }
  }
  out
}

fn quote_js(raw: &str) -> String {
  serde_json::to_string(raw).unwrap_or_else(|_| "\"\"".to_string())
}

fn quote_gherkin(raw: &str) -> String {
  let mut out = String::with_capacity(raw.len() + 2);
  out.push('"');
  for ch in raw.chars() {
    match ch {
      '\\' | '"' => {
        out.push('\\');
        out.push(ch);
      },
      '\n' | '\r' => out.push(' '),
      _ => out.push(ch),
    }
  }
  out.push('"');
  out
}

fn sanitize_inline(raw: &str) -> String {
  raw
    .chars()
    .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
    .collect()
}

fn now_epoch_ms() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .ok()
    .and_then(|d| u64::try_from(d.as_millis()).ok())
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::annotate::types::{AnnotationBatchState, AnnotationIntent, AnnotationKind};

  fn sample_batch() -> AnnotationBatch {
    AnnotationBatch {
      id: "ann_01".to_string(),
      state: AnnotationBatchState::Pending,
      url: "http://localhost:3000/checkout".to_string(),
      title: "Checkout".to_string(),
      viewport_width: 1280.0,
      viewport_height: 720.0,
      device_pixel_ratio: 2.0,
      prompt: None,
      pins: vec![Annotation {
        id: "pin_1".to_string(),
        number: 1,
        kind: AnnotationKind::Element,
        intent: AnnotationIntent::Layout,
        note: "Increase button padding".to_string(),
        trusted_human_input: true,
        author: None,
        target: PinTarget {
          interactive_locator: Some("button[data-testid=\"pay-now\"]".to_string()),
          exact_selector: Some("#checkout-footer > button.primary".to_string()),
          tag: "button".to_string(),
          test_id: Some("pay-now".to_string()),
          rect: ViewportRect {
            x: 100.0,
            y: 200.0,
            width: 120.0,
            height: 36.0,
          },
          ..PinTarget::default()
        },
        source: None,
        css: None,
        causal: None,
        setup_steps: vec![SetupStep {
          action: "click".to_string(),
          selector: "#open-summary".to_string(),
          label: Some("Open summary".to_string()),
        }],
        drop_crop_artifact: None,
        created_at_ms: 1_700_000_000_000,
      }],
      before_clean_path: None,
      annotated_image_path: None,
      before_clean_uri: None,
      annotated_image_uri: None,
      tampered: false,
      created_at_ms: 1_700_000_000_000,
      console_error_baseline: 0,
      page_error_baseline: 0,
      last_verification: None,
    }
  }

  #[test]
  fn guardrail_report_passed_semantics() {
    let clean = GuardrailReport::default();
    assert!(clean.passed());

    let mut with_overflow = clean.clone();
    with_overflow.horizontal_overflow = true;
    assert!(!with_overflow.passed());

    let mut with_console_err = clean.clone();
    with_console_err.post_settle_console_errors = 1;
    assert!(!with_console_err.passed());

    let mut with_mobile_ok = clean.clone();
    with_mobile_ok.mobile_horizontal_overflow = Some(false);
    assert!(with_mobile_ok.passed());

    let mut with_mobile_fail = clean;
    with_mobile_fail.mobile_horizontal_overflow = Some(true);
    assert!(!with_mobile_fail.passed());
  }

  #[test]
  fn geometry_and_style_deltas_are_factual() {
    let before = ViewportRect {
      x: 10.0,
      y: 20.0,
      width: 100.0,
      height: 40.0,
    };
    let after = ViewportRect {
      x: 14.0,
      y: 18.0,
      width: 124.0,
      height: 48.0,
    };
    let delta = compute_geometry_delta(before, after);
    assert!((delta.dx - 4.0).abs() < f64::EPSILON);
    assert!((delta.dy - (-2.0)).abs() < f64::EPSILON);
    assert!((delta.dw - 24.0).abs() < f64::EPSILON);
    assert!((delta.dh - 8.0).abs() < f64::EPSILON);

    let before_styles = vec![
      ("padding".to_string(), "8px 12px".to_string()),
      ("color".to_string(), "rgb(15, 23, 42)".to_string()),
    ];
    let after_styles = vec![
      ("padding".to_string(), "12px 20px".to_string()),
      ("color".to_string(), "rgb(15, 23, 42)".to_string()),
    ];
    let style_deltas = compute_style_deltas(&before_styles, &after_styles);
    assert_eq!(
      style_deltas,
      vec![StyleDelta {
        property: "padding".to_string(),
        before: "8px 12px".to_string(),
        after: "12px 20px".to_string(),
      }]
    );
  }

  #[test]
  fn wcag_contrast_ratio_calculation() {
    let black_on_white = compute_wcag_contrast_ratio("rgb(0, 0, 0)", "rgb(255, 255, 255)");
    assert!(black_on_white.is_some_and(|r| (r - 21.0).abs() < 0.05));
    assert!(!is_contrast_failed(true, black_on_white, 14.0, 400));

    let low = compute_wcag_contrast_ratio("rgb(180, 180, 180)", "rgb(255, 255, 255)");
    assert!(low.is_some_and(|r| r < 3.0));
    assert!(is_contrast_failed(true, low, 14.0, 400));
    assert!(!is_contrast_failed(false, low, 14.0, 400));
  }

  #[test]
  fn graduated_check_includes_setup_locator_and_invariants() {
    let batch = sample_batch();
    let results = vec![PinVerifyResult {
      pin_id: "pin_1".to_string(),
      number: 1,
      status: PinVerifyStatus::Verified,
      matched_by: Some("exact_selector".to_string()),
      geometry_delta: None,
      style_deltas: Vec::new(),
      pixel_diff_percent: Some(8.5),
      guardrails: GuardrailReport::default(),
    }];

    let graduated = generate_graduated_check(&batch, &results);
    assert!(
      graduated
        .script
        .contains("await page.goto(\"http://localhost:3000/checkout\");")
    );
    assert!(
      graduated
        .script
        .contains("await page.locator(\"#open-summary\").click();")
    );
    assert!(
      graduated
        .script
        .contains("page.locator(\"button[data-testid=\\\"pay-now\\\"]\")")
    );
    assert!(graduated.script.contains("await expect(pin1).toBeVisible();"));
    assert!(graduated.script.contains("expect(hasHorizontalOverflow).toBe(false);"));
    assert!(graduated.script.contains("expect(consoleErrors).toHaveLength(0);"));

    assert!(
      graduated
        .bdd
        .contains("Given I navigate to \"http://localhost:3000/checkout\"")
    );
    assert!(graduated.bdd.contains("When I click \"#open-summary\""));
    assert!(
      graduated
        .bdd
        .contains("Then \"button[data-testid=\\\"pay-now\\\"]\" should be visible")
    );
  }

  #[test]
  fn favicon_404_console_errors_are_ignored_while_real_errors_remain() {
    assert!(is_ignorable_favicon_error(
      "Failed to load resource: the server responded with a status of 404 (Not Found)",
      "http://localhost:3000/favicon.ico",
    ));
    assert!(is_ignorable_favicon_error(
      "Failed to load resource: net::ERR_ABORTED",
      "https://example.com/favicon.ico?v=1",
    ));
    assert!(is_ignorable_favicon_error(
      "GET http://localhost:3000/favicon.ico 404 (Not Found)",
      "",
    ));

    // Real 404s on API or page assets must NOT be ignored.
    assert!(!is_ignorable_favicon_error(
      "Failed to load resource: the server responded with a status of 404 (Not Found)",
      "http://localhost:3000/api/checkout",
    ));
    // Non-network JS errors mentioning unrelated scripts must NOT be ignored.
    assert!(!is_ignorable_favicon_error(
      "Uncaught TypeError: Cannot read properties of undefined",
      "http://localhost:3000/app.js",
    ));
  }
}
