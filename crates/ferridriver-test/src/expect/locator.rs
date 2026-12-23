//! Snapshot / screenshot / aria matchers for `Expect<L>` where `L: AsSubject<Locator>`.
//! These stay in the test runner because they need `TestInfo`-keyed snapshot
//! directories, the `image` crate, and the Playwright-bundled aria renderer's
//! YAML output format. Every other locator matcher lives in
//! [`ferridriver_expect`] (single source of truth).

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ferridriver::Locator;
use ferridriver_expect::{AsSubject, CallerLocation, Expect, ExpectContext, MatchError, poll_traced};

use super::ScreenshotMatcherOptions;
use crate::model::TestFailure;

#[derive(Clone, Copy)]
pub(super) struct SnapshotMeta<'a> {
  pub(super) timeout: Duration,
  pub(super) is_not: bool,
  pub(super) is_soft: bool,
  pub(super) message: Option<&'a str>,
  pub(super) location: CallerLocation,
}

impl<'a> SnapshotMeta<'a> {
  pub(super) fn from_expect<T>(expect: &'a Expect<T>) -> Self {
    Self {
      timeout: expect.timeout,
      is_not: expect.is_not,
      is_soft: expect.is_soft,
      message: expect.message.as_deref(),
      location: expect.location,
    }
  }
}

pub(super) fn prefix_custom_message(custom: Option<&str>, message: String) -> String {
  match custom.filter(|m| !m.is_empty()) {
    Some(prefix) => format!("{prefix}\n\n{message}"),
    None => message,
  }
}

pub(super) fn finish_snapshot_result(
  result: Result<(), TestFailure>,
  meta: &SnapshotMeta<'_>,
) -> Result<(), TestFailure> {
  match result {
    Ok(()) => Ok(()),
    Err(mut failure) => {
      failure.message = prefix_custom_message(meta.message, failure.message);
      if failure.stack.is_none() {
        failure.stack = Some(format!("at {}", meta.location));
      }
      if meta.is_soft {
        let mut assertion = ferridriver_expect::AssertionFailure::new(failure.message.clone(), failure.diff.clone())
          .with_location(meta.location)
          .with_soft(true);
        assertion.error_context.clone_from(&failure.error_context);
        if ferridriver_expect::soft::record(&assertion) {
          return Ok(());
        }
      }
      Err(failure)
    },
  }
}

pub(super) fn finalize_poll_result(
  result: Result<(), ferridriver_expect::AssertionFailure>,
  meta: &SnapshotMeta<'_>,
) -> Result<(), TestFailure> {
  match result {
    Ok(()) => Ok(()),
    Err(mut failure) => {
      failure.message = prefix_custom_message(meta.message, failure.message);
      failure = failure.with_location(meta.location).with_soft(meta.is_soft);
      ferridriver_expect::soft::absorb(failure).map_err(Into::into)
    },
  }
}

fn locator_ctx(locator: &Locator, method: &'static str, is_not: bool) -> ExpectContext {
  ExpectContext {
    method,
    subject: locator.to_string(),
    is_not,
    is_soft: false,
  }
}

async fn poll_until_test<F, Fut>(
  locator: &Locator,
  meta: &SnapshotMeta<'_>,
  ctx: ExpectContext,
  check: F,
) -> Result<(), TestFailure>
where
  F: FnMut() -> Fut,
  Fut: Future<Output = Result<(), MatchError>>,
{
  let params = serde_json::json!({
    "selector": locator.selector(),
    "isNot": ctx.is_not,
    "timeout": u64::try_from(meta.timeout.as_millis()).unwrap_or(u64::MAX),
  });
  let result = poll_traced(Some(&**locator.page()), params, meta.timeout, ctx, check).await;
  finalize_poll_result(result, meta)
}

/// Snapshot matchers for `expect(locator)`. Imported via
/// `use ferridriver_test::expect::LocatorSnapshotMatchers;` at the call
/// site so the methods light up alongside the shared web-first
/// matchers from [`ferridriver_expect`].
pub trait LocatorSnapshotMatchers {
  /// Compare the element's text content against a stored `.snap` file.
  fn to_match_snapshot(&self, name: &str) -> impl Future<Output = Result<(), TestFailure>> + Send;

  /// Compare the element's screenshot to a baseline PNG (default
  /// options).
  fn to_have_screenshot(&self, name: &str) -> impl Future<Output = Result<(), TestFailure>> + Send;

  /// Playwright `toHaveScreenshot(name, options?)` — full capture
  /// option bag.
  fn to_have_screenshot_with(
    &self,
    name: &str,
    options: ScreenshotMatcherOptions,
  ) -> impl Future<Output = Result<(), TestFailure>> + Send;

  /// Playwright `toMatchAriaSnapshot(yaml)` — compares the live ARIA
  /// tree against the Playwright-style YAML template.
  fn to_match_aria_snapshot(&self, expected_yaml: &str) -> impl Future<Output = Result<(), TestFailure>> + Send;
}

impl<L: AsSubject<Locator> + Sync> LocatorSnapshotMatchers for Expect<L> {
  fn to_match_snapshot(&self, name: &str) -> impl Future<Output = Result<(), TestFailure>> + Send {
    match_snapshot_impl(self.subject.as_subject(), SnapshotMeta::from_expect(self), name)
  }

  fn to_have_screenshot(&self, name: &str) -> impl Future<Output = Result<(), TestFailure>> + Send {
    have_screenshot_impl(
      self.subject.as_subject(),
      SnapshotMeta::from_expect(self),
      name,
      ScreenshotMatcherOptions::default(),
    )
  }

  fn to_have_screenshot_with(
    &self,
    name: &str,
    options: ScreenshotMatcherOptions,
  ) -> impl Future<Output = Result<(), TestFailure>> + Send {
    have_screenshot_impl(
      self.subject.as_subject(),
      SnapshotMeta::from_expect(self),
      name,
      options,
    )
  }

  fn to_match_aria_snapshot(&self, expected_yaml: &str) -> impl Future<Output = Result<(), TestFailure>> + Send {
    match_aria_snapshot_impl(
      self.subject.as_subject(),
      SnapshotMeta::from_expect(self),
      expected_yaml,
    )
  }
}

fn settle_on_test_info(info: &crate::model::TestInfo, judged: crate::snapshot::Judged) -> Result<(), TestFailure> {
  if let Some(message) = info.record_snapshot(judged)? {
    info.add_soft_error(TestFailure {
      message,
      stack: None,
      diff: None,
      screenshot: None,
      error_context: None,
    });
    info.forbid_retry();
  }
  Ok(())
}

async fn match_snapshot_impl(locator: &Locator, meta: SnapshotMeta<'_>, name: &str) -> Result<(), TestFailure> {
  let actual = locator.text_content().await.unwrap_or(None).unwrap_or_default();
  let settled = if let Some(info) = crate::current_test_info() {
    let defaults = &info.expect.to_match_snapshot;
    let comparator = crate::comparator::ImageComparatorOptions {
      threshold: defaults.threshold,
      max_diff_pixels: defaults.max_diff_pixels.map(u64::from),
      max_diff_pixel_ratio: defaults.max_diff_pixel_ratio,
      ..crate::comparator::ImageComparatorOptions::default()
    };
    let judged = crate::snapshot::match_value_snapshot(
      &info,
      &crate::snapshot::SnapshotValue::Text(actual),
      &crate::snapshot_path::SnapshotName::One(name.to_string()),
      &comparator,
      meta.is_not,
    );
    settle_on_test_info(&info, judged)
  } else {
    let snap_dir = std::env::var("SNAPSHOT_DIR")
      .map_or_else(|_| std::path::PathBuf::from("__snapshots__"), std::path::PathBuf::from);
    let mut info = crate::model::TestInfo::new_anonymous();
    info.test_id.name = name.to_string();
    info.title_path = vec![name.to_string()];
    info.output_dir = std::path::PathBuf::from("test-results");
    info.snapshot_dir = snap_dir;
    info.update_snapshots = crate::snapshot::env_update_mode();
    info.expect = crate::expect::current_expect_config();
    info.timeout = meta.timeout;
    crate::snapshot::settle_outside_host(
      crate::snapshot::match_value_snapshot(
        &info,
        &crate::snapshot::SnapshotValue::Text(actual),
        &crate::snapshot_path::SnapshotName::One(name.to_string()),
        &crate::comparator::ImageComparatorOptions::default(),
        meta.is_not,
      )
      .result,
    )
  };
  finish_snapshot_result(settled, &meta)
}

pub(crate) fn screenshot_format_extension(format: ferridriver::options::ScreenshotFormat) -> &'static str {
  match format {
    ferridriver::options::ScreenshotFormat::Png => ".png",
    ferridriver::options::ScreenshotFormat::Jpeg => ".jpeg",
    ferridriver::options::ScreenshotFormat::Webp => ".webp",
  }
}

pub(crate) fn screenshot_format_from_path(path: &std::path::Path) -> Option<ferridriver::options::ScreenshotFormat> {
  match crate::comparator::ImageFormat::from_path(path)? {
    crate::comparator::ImageFormat::Png => Some(ferridriver::options::ScreenshotFormat::Png),
    crate::comparator::ImageFormat::Jpeg => Some(ferridriver::options::ScreenshotFormat::Jpeg),
    crate::comparator::ImageFormat::Webp => Some(ferridriver::options::ScreenshotFormat::Webp),
  }
}

pub(super) async fn run_screenshot_matcher<F, Fut>(
  meta: SnapshotMeta<'_>,
  name: &str,
  options: ScreenshotMatcherOptions,
  mut capture: F,
) -> Result<(), TestFailure>
where
  F: FnMut(ScreenshotMatcherOptions) -> Fut,
  Fut: Future<Output = Result<Vec<u8>, TestFailure>>,
{
  let settled = if let Some(info) = crate::current_test_info() {
    let mut options = options.with_config_defaults(&info.expect.to_have_screenshot);
    options.ignore |= info.ignore_snapshots;
    let timeout = options.timeout.unwrap_or(meta.timeout);
    let default_ext = options.r#type.map(screenshot_format_extension);
    let snapshot_name = if name.is_empty() {
      crate::snapshot_path::SnapshotName::Anonymous
    } else {
      crate::snapshot_path::SnapshotName::One(name.to_string())
    };
    let resolved = info.resolve_snapshot_paths_with_extension(
      crate::snapshot_path::SnapshotKind::Screenshot,
      &snapshot_name,
      true,
      default_ext,
    );
    if options.r#type.is_none() {
      options.r#type = screenshot_format_from_path(&resolved.absolute_snapshot_path);
    }
    let paths = crate::snapshot::ScreenshotFiles::new(
      resolved.absolute_snapshot_path,
      &info.output_dir.join(&resolved.relative_output_path),
      resolved.relative_output_path.to_string_lossy().into_owned(),
    );
    let judged =
      crate::snapshot::judge_screenshot(&paths, &options, info.update_snapshots, meta.is_not, timeout, || {
        capture(options.clone())
      })
      .await;
    settle_on_test_info(&info, judged)
  } else {
    // What the call did not set comes from `expect.toHaveScreenshot`.
    let mut options = options.with_config_defaults(&crate::expect::current_expect_config().to_have_screenshot);
    let timeout = options.timeout.unwrap_or(meta.timeout);
    let snap_dir = std::env::var("SNAPSHOT_DIR")
      .map_or_else(|_| std::path::PathBuf::from("__snapshots__"), std::path::PathBuf::from);
    let ext = options.r#type.map_or(".png", screenshot_format_extension);
    let paths = crate::snapshot::ScreenshotFiles::beside_with_extension(&snap_dir, name, ext);
    if options.r#type.is_none() {
      options.r#type = screenshot_format_from_path(&paths.baseline);
    }
    crate::snapshot::settle_outside_host(
      crate::snapshot::to_have_screenshot(
        &paths,
        &options,
        crate::snapshot::env_update_mode(),
        meta.is_not,
        timeout,
        || capture(options.clone()),
      )
      .await,
    )
  };
  finish_snapshot_result(settled, &meta)
}

async fn have_screenshot_impl(
  locator: &Locator,
  meta: SnapshotMeta<'_>,
  name: &str,
  options: ScreenshotMatcherOptions,
) -> Result<(), TestFailure> {
  run_screenshot_matcher(meta, name, options, |opts| async move {
    capture_with_options(locator, &opts).await
  })
  .await
}

async fn match_aria_snapshot_impl(
  locator: &Locator,
  meta: SnapshotMeta<'_>,
  expected_yaml: &str,
) -> Result<(), TestFailure> {
  let is_not = meta.is_not;
  // `expect.toMatchAriaSnapshot.children` applies to every template
  // that does not declare its own `/children`.
  let cfg = crate::expect::current_expect_config();
  let expected_yaml =
    crate::expect::aria_template_with_children(expected_yaml, cfg.to_match_aria_snapshot.children.as_deref());
  let expected_yaml = expected_yaml.as_str();
  poll_until_test(
    locator,
    &meta,
    locator_ctx(locator, "toMatchAriaSnapshot", is_not),
    || {
      let expected_yaml = expected_yaml.to_string();
      async move {
        // Playwright's own matcher, over the parsed template — the
        // expected tree is a SUBSET, so extra siblings/attributes and
        // intervening depth are fine. A hand-rolled line-subsequence
        // comparison rejected every partial template.
        let result = locator
          .match_aria_snapshot(&expected_yaml, is_not)
          .await
          .map_err(|e| MatchError::new(expected_yaml.clone(), e.to_string()))?;
        if result.matches == is_not {
          Err(MatchError::new(
            format!("{}\n{expected_yaml}", if is_not { "not matching" } else { "matching" }),
            result.received,
          ))
        } else {
          Ok(())
        }
      }
    },
  )
  .await
}

// ── Screenshot capture wrapper (§7.17 capture-time options) ─────────────────

/// Capture a locator screenshot honoring the matcher's capture options
/// (animations, caret, masks, clip, style). Public so the JS test
/// runner's bridge reuses the exact capture pipeline.
///
/// # Errors
///
/// Forwards the capture failure, with the option that caused it named.
pub async fn capture_with_options(
  locator: &Locator,
  options: &ScreenshotMatcherOptions,
) -> Result<Vec<u8>, TestFailure> {
  let page = locator.page();
  capture_target(page, Some(locator), options).await
}

/// The same capture for a PAGE subject.
///
/// `expect(page).toHaveScreenshot()` used to call `page.screenshot()`
/// bare, so every capture option — animations, caret, masks, stylePath,
/// clip — was silently dropped on that half of the matcher.
///
/// # Errors
///
/// Forwards the capture failure, with the option that caused it named.
pub async fn capture_page_with_options(
  page: &Arc<ferridriver::Page>,
  options: &ScreenshotMatcherOptions,
) -> Result<Vec<u8>, TestFailure> {
  capture_target(page, None, options).await
}

/// Non-generic capture helper accepting `&Page` directly (used by
/// [`crate::expect::PageSnapshotMatchers`] for any `AsSubject<Page>`).
pub(super) async fn capture_page_ref_with_options(
  page: &ferridriver::Page,
  options: &ScreenshotMatcherOptions,
) -> Result<Vec<u8>, TestFailure> {
  capture_target(page, None, options).await
}

async fn capture_target(
  page: &ferridriver::Page,
  locator: Option<&Locator>,
  options: &ScreenshotMatcherOptions,
) -> Result<Vec<u8>, TestFailure> {
  use ferridriver::options::{AnimationsMode, CaretMode, ScreenshotScale};

  // Every capture option is lowered onto the SAME options core's
  // `page.screenshot()` takes, rather than re-implemented here. The
  // matcher used to inject its own CSS for animations, caret, style and
  // masks: two implementations of one option, and the weaker one. Its
  // mask was a `background`/`color` rule, so a masked element's children
  // painted straight through it, and `scale` had nowhere to go at all.
  let mut style = String::new();
  for style_path in &options.style_path {
    match std::fs::read_to_string(style_path) {
      Ok(content) => style.push_str(&content),
      Err(e) => {
        return Err(TestFailure {
          message: format!("toHaveScreenshot stylePath {} unreadable: {e}", style_path.display()),
          stack: None,
          diff: None,
          screenshot: None,
          error_context: None,
        });
      },
    }
  }

  // The matcher's own defaults differ from `screenshot()`'s:
  // `animations ?? 'disabled'` and `scale ?? 'css'`
  // (`matchers/toMatchSnapshot.ts`), so a baseline does not depend on the
  // moment an animation was caught or on the device pixel ratio.
  let animations = match options.animations.as_deref() {
    Some("allow") => Some(AnimationsMode::Allow),
    Some("disabled") | None => Some(AnimationsMode::Disabled),
    _ => None,
  };
  // Playwright's default is `hide`; only an explicit `initial` keeps the
  // caret.
  let caret = match options.caret.as_deref() {
    Some("initial") => Some(CaretMode::Initial),
    Some("hide") => Some(CaretMode::Hide),
    _ => None,
  };
  let scale = match options.scale.as_deref() {
    Some("device") => Some(ScreenshotScale::Device),
    Some("css") | None => Some(ScreenshotScale::Css),
    _ => None,
  };

  let mask: Vec<Locator> = if options.mask.is_empty() {
    Vec::new()
  } else {
    let page_arc = page.inner().upgrade_page_backref().ok_or_else(|| TestFailure {
      message: "toHaveScreenshot: page handle is no longer live".to_owned(),
      stack: None,
      diff: None,
      screenshot: None,
      error_context: None,
    })?;
    options.mask.iter().map(|sel| page_arc.locator(sel)).collect()
  };
  let style = (!style.is_empty()).then_some(style);
  let format = options.r#type.unwrap_or_default();
  let shot = if let Some(locator) = locator {
    let opts = ferridriver::options::ElementScreenshotOptions {
      animations,
      caret,
      format: options.r#type,
      mask,
      mask_color: options.mask_color.clone(),
      omit_background: options.omit_background,
      scale,
      style,
      ..Default::default()
    };
    locator.screenshot().options(opts).await
  } else {
    let opts = ferridriver::options::ScreenshotOptions {
      animations,
      caret,
      clip: options.clip.map(|c| ferridriver::options::ClipRect {
        x: c.x,
        y: c.y,
        width: c.width,
        height: c.height,
      }),
      format: options.r#type,
      full_page: options.full_page,
      mask,
      mask_color: options.mask_color.clone(),
      omit_background: options.omit_background,
      scale,
      style,
      ..Default::default()
    };
    page.screenshot().options(opts).await
  };
  let bytes = shot.map_err(|e| TestFailure {
    message: format!("screenshot failed: {e}"),
    stack: None,
    diff: None,
    screenshot: None,
    error_context: None,
  })?;

  match (locator, options.clip) {
    (Some(_), Some(clip)) => crop_image_to_clip(&bytes, &clip, format),
    _ => Ok(bytes),
  }
}

fn crop_image_to_clip(
  bytes: &[u8],
  clip: &super::ScreenshotClip,
  format: ferridriver::options::ScreenshotFormat,
) -> Result<Vec<u8>, TestFailure> {
  use image::GenericImageView;
  use num_traits::ToPrimitive as _;

  let image_format = match format {
    ferridriver::options::ScreenshotFormat::Png => image::ImageFormat::Png,
    ferridriver::options::ScreenshotFormat::Jpeg => image::ImageFormat::Jpeg,
    ferridriver::options::ScreenshotFormat::Webp => image::ImageFormat::WebP,
  };
  let img = image::load_from_memory_with_format(bytes, image_format)
    .or_else(|_| image::load_from_memory(bytes))
    .map_err(|e| TestFailure {
      message: format!("toHaveScreenshot clip: failed to decode capture: {e}"),
      stack: None,
      diff: None,
      screenshot: None,
      error_context: None,
    })?;
  let (img_w, img_h) = img.dimensions();
  let clamp = |value: f64, limit: u32| value.max(0.0).min(f64::from(limit)).to_u32().unwrap_or(0);
  let x = clamp(clip.x, img_w);
  let y = clamp(clip.y, img_h);
  let w = clamp(clip.width, img_w.saturating_sub(x));
  let h = clamp(clip.height, img_h.saturating_sub(y));
  if w == 0 || h == 0 {
    return Err(TestFailure {
      message: format!(
        "toHaveScreenshot clip: empty rect after clamping (x={x} y={y} w={w} h={h}) against {img_w}x{img_h} capture"
      ),
      stack: None,
      diff: None,
      screenshot: None,
      error_context: None,
    });
  }
  let cropped = img.crop_imm(x, y, w, h);
  let mut out = Vec::new();
  let encoded = match image_format {
    image::ImageFormat::Jpeg => cropped
      .to_rgb8()
      .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Jpeg),
    other => cropped.write_to(&mut std::io::Cursor::new(&mut out), other),
  };
  encoded.map_err(|e| TestFailure {
    message: format!("toHaveScreenshot clip: re-encode failed: {e}"),
    stack: None,
    diff: None,
    screenshot: None,
    error_context: None,
  })?;
  Ok(out)
}

#[cfg(test)]
mod snapshot_info_tests {
  use super::*;

  fn tiny_png() -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
    let mut out = Vec::new();
    img
      .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
      .expect("encode png");
    out
  }

  fn test_meta() -> SnapshotMeta<'static> {
    SnapshotMeta {
      timeout: Duration::from_secs(2),
      is_not: false,
      is_soft: false,
      message: None,
      location: CallerLocation::from_std(std::panic::Location::caller()),
    }
  }

  #[tokio::test]
  async fn screenshot_matcher_uses_active_test_info_snapshot_dir_and_records_comparison() {
    let dir = tempfile::tempdir().expect("tempdir");
    let snap_dir = dir.path().join("snaps");
    let out_dir = dir.path().join("out");

    let mut info = crate::model::TestInfo::new_anonymous();
    info.test_id.file = "example.rs".into();
    info.test_id.name = "hero_snapshot".into();
    info.title_path = vec!["hero_snapshot".into()];
    info.snapshot_dir = snap_dir.clone();
    info.output_dir = out_dir;
    info.update_snapshots = crate::config::UpdateSnapshotsMode::All;
    let info = Arc::new(info);

    let png = tiny_png();
    let capture_png = png.clone();
    crate::with_current_test_info(Arc::clone(&info), async move {
      run_screenshot_matcher(
        test_meta(),
        "hero.png",
        ScreenshotMatcherOptions::default(),
        move |_| {
          let bytes = capture_png.clone();
          async move { Ok(bytes) }
        },
      )
      .await
    })
    .await
    .expect("first write succeeds under UpdateSnapshotsMode::All");

    let recorded = info.snapshots.lock().expect("snapshots lock");
    assert_eq!(recorded.len(), 1);
    let baseline = std::path::PathBuf::from(&recorded[0].snapshot_path);
    assert!(
      baseline.starts_with(&snap_dir),
      "expected baseline {} under {}",
      baseline.display(),
      snap_dir.display()
    );
    assert!(
      baseline.exists(),
      "baseline should be written to {}",
      baseline.display()
    );
  }

  #[tokio::test]
  async fn screenshot_matcher_respects_active_test_info_ignore_snapshots() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut info = crate::model::TestInfo::new_anonymous();
    info.snapshot_dir = dir.path().join("snaps");
    info.output_dir = dir.path().join("out");
    info.update_snapshots = crate::config::UpdateSnapshotsMode::None;
    info.ignore_snapshots = true;
    let info = Arc::new(info);

    crate::with_current_test_info(Arc::clone(&info), async {
      run_screenshot_matcher(
        test_meta(),
        "ignored.png",
        ScreenshotMatcherOptions::default(),
        |_| async { Err(TestFailure::msg("capture should not run when ignored")) },
      )
      .await
    })
    .await
    .expect("ignore_snapshots should short-circuit before capture");
  }

  #[tokio::test]
  async fn unnamed_screenshot_defaults_to_webp_when_type_is_webp() {
    let dir = tempfile::tempdir().expect("tempdir");
    let snap_dir = dir.path().join("snaps");
    let out_dir = dir.path().join("out");

    let mut info = crate::model::TestInfo::new_anonymous();
    info.test_id.file = "example.rs".into();
    info.test_id.name = "webp_hero".into();
    info.title_path = vec!["webp_hero".into()];
    info.snapshot_dir = snap_dir.clone();
    info.output_dir = out_dir;
    info.update_snapshots = crate::config::UpdateSnapshotsMode::All;
    let info = Arc::new(info);

    let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([20, 40, 60, 255]));
    let mut webp = Vec::new();
    img
      .write_to(&mut std::io::Cursor::new(&mut webp), image::ImageFormat::WebP)
      .expect("encode webp");

    let capture_webp = webp.clone();
    let seen_format = Arc::new(std::sync::Mutex::new(None));
    let seen_format_clone = Arc::clone(&seen_format);
    crate::with_current_test_info(Arc::clone(&info), async move {
      run_screenshot_matcher(
        test_meta(),
        "",
        ScreenshotMatcherOptions {
          r#type: Some(ferridriver::options::ScreenshotFormat::Webp),
          ..ScreenshotMatcherOptions::default()
        },
        move |opts| {
          *seen_format_clone.lock().expect("lock") = opts.r#type;
          let bytes = capture_webp.clone();
          async move { Ok(bytes) }
        },
      )
      .await
    })
    .await
    .expect("webp write succeeds");

    assert_eq!(
      *seen_format.lock().expect("lock"),
      Some(ferridriver::options::ScreenshotFormat::Webp)
    );
    let recorded = info.snapshots.lock().expect("snapshots lock");
    assert_eq!(recorded.len(), 1);
    assert!(
      std::path::Path::new(&recorded[0].snapshot_path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("webp")),
      "expected .webp baseline path, got {}",
      recorded[0].snapshot_path
    );
  }

  #[test]
  fn crop_image_to_clip_reencodes_in_requested_format() {
    let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 200, 30, 255]));
    let clip = super::super::ScreenshotClip {
      x: 1.0,
      y: 1.0,
      width: 4.0,
      height: 3.0,
    };

    for (fmt, img_fmt, magic) in [
      (
        ferridriver::options::ScreenshotFormat::Png,
        image::ImageFormat::Png,
        &[137u8, 80, 78, 71][..],
      ),
      (
        ferridriver::options::ScreenshotFormat::Jpeg,
        image::ImageFormat::Jpeg,
        &[255u8, 216][..],
      ),
      (
        ferridriver::options::ScreenshotFormat::Webp,
        image::ImageFormat::WebP,
        b"RIFF",
      ),
    ] {
      let mut encoded = Vec::new();
      if img_fmt == image::ImageFormat::Jpeg {
        image::DynamicImage::ImageRgba8(img.clone())
          .to_rgb8()
          .write_to(&mut std::io::Cursor::new(&mut encoded), img_fmt)
          .expect("encode");
      } else {
        img
          .write_to(&mut std::io::Cursor::new(&mut encoded), img_fmt)
          .expect("encode");
      }
      let cropped = crop_image_to_clip(&encoded, &clip, fmt).expect("crop");
      assert!(cropped.starts_with(magic), "format {fmt:?} magic mismatch");
      let decoded = image::load_from_memory_with_format(&cropped, img_fmt).expect("decode cropped");
      assert_eq!(decoded.width(), 4);
      assert_eq!(decoded.height(), 3);
    }
  }
}
