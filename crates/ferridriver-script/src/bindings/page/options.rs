//! Option-bag parsers for the `page` binding surface (shared with
//! `context` / `locator` / `frame` where noted).

use ferridriver::options::WaitOptions;
use rquickjs::function::Opt;
use serde::Deserialize;

use crate::bindings::convert::FerriResultCtxExt;
use crate::bindings::convert::serde_from_js;
use crate::bindings::convert::type_error;
use crate::bindings::locator::LocatorJs;

pub(crate) fn parse_wait_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  value: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<WaitOptions> {
  Ok(crate::bindings::convert::parse_opt_bag(ctx, value)?.unwrap_or_default())
}

pub(crate) fn parse_goto_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  value: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<Option<ferridriver::options::GotoOptions>> {
  crate::bindings::convert::parse_opt_bag(ctx, value)
}

/// Parse Playwright's `options?: { timeout?: number }` bag into a
/// millisecond timeout (used by `waitForRequest` / `waitForResponse`).
pub(crate) fn parse_wait_timeout<'js>(
  ctx: &rquickjs::Ctx<'js>,
  options: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<Option<u64>> {
  #[derive(Deserialize, Default)]
  #[serde(rename_all = "camelCase", default)]
  struct JsWaitTimeout {
    timeout: Option<f64>,
  }
  let parsed: JsWaitTimeout = match options.0 {
    Some(v) if !v.is_undefined() && !v.is_null() => serde_from_js(ctx, v)?,
    _ => JsWaitTimeout::default(),
  };
  Ok(parsed.timeout.map(crate::bindings::convert::ms_f64_to_u64))
}

/// Parse the Playwright-shaped `emulateMedia` options bag from a
/// `rquickjs::Value`. Unlike `serde_from_js`, this walks the JS object
/// manually so we can distinguish three states for every field:
///
/// * absent → [`MediaOverride::Unchanged`]
/// * explicit `null` → [`MediaOverride::Disabled`]
/// * string value → [`MediaOverride::Set`]
///
/// serde-based deserialization conflates `undefined` and `null` into a
/// single `Option::None`, which breaks the Playwright null-disables-the-
/// override contract. See `/tmp/playwright/packages/playwright-core/types/types.d.ts:2580`
/// for the `T | null | undefined` shape we're mirroring.
pub(crate) fn parse_emulate_media_field<'js>(
  obj: &rquickjs::Object<'js>,
  key: &str,
) -> rquickjs::Result<ferridriver::options::MediaOverride> {
  use ferridriver::options::MediaOverride;
  if !obj.contains_key(key)? {
    return Ok(MediaOverride::Unchanged);
  }
  let val: rquickjs::Value<'js> = obj.get(key)?;
  if val.is_undefined() {
    Ok(MediaOverride::Unchanged)
  } else if val.is_null() {
    Ok(MediaOverride::Disabled)
  } else if let Some(s) = val.as_string() {
    Ok(MediaOverride::Set(s.to_string()?))
  } else {
    Err(type_error(
      obj.ctx(),
      format!("emulateMedia options: {key}: expected null, undefined, or string"),
    ))
  }
}

pub(crate) fn parse_emulate_media_options<'js>(
  _ctx: &rquickjs::Ctx<'js>,
  value: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<ferridriver::options::EmulateMediaOptions> {
  let Some(v) = value.0.filter(|v| !v.is_undefined() && !v.is_null()) else {
    return Ok(ferridriver::options::EmulateMediaOptions::default());
  };
  let Some(obj) = v.as_object() else {
    return Ok(ferridriver::options::EmulateMediaOptions::default());
  };
  Ok(ferridriver::options::EmulateMediaOptions {
    media: parse_emulate_media_field(obj, "media")?,
    color_scheme: parse_emulate_media_field(obj, "colorScheme")?,
    reduced_motion: parse_emulate_media_field(obj, "reducedMotion")?,
    forced_colors: parse_emulate_media_field(obj, "forcedColors")?,
    contrast: parse_emulate_media_field(obj, "contrast")?,
  })
}

pub(crate) fn parse_drag_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  value: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<Option<ferridriver::options::DragAndDropOptions>> {
  crate::bindings::convert::parse_opt_bag(ctx, value)
}

pub(crate) fn parse_page_close_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  value: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<Option<ferridriver::options::PageCloseOptions>> {
  crate::bindings::convert::parse_opt_bag(ctx, value)
}

/// Read an optional string field from an options bag (absent / non-object
/// / non-string → `None`). Shared by `addScriptTag` / `addStyleTag`.
pub(crate) fn opt_str_field(options: &Opt<rquickjs::Value<'_>>, key: &str) -> rquickjs::Result<Option<String>> {
  let Some(v) = options.0.as_ref() else { return Ok(None) };
  let Some(obj) = v.as_object() else { return Ok(None) };
  let field: rquickjs::Value<'_> = obj.get(key)?;
  match field.as_string() {
    Some(s) => Ok(Some(s.to_string()?)),
    None => Ok(None),
  }
}

/// Read an optional `{ timeout }` (ms) field from an options bag, clamped
/// to `>= 0`. Shared by `waitForNavigation`.
pub(crate) fn opt_timeout_ms(options: &Opt<rquickjs::Value<'_>>) -> rquickjs::Result<Option<u64>> {
  let Some(v) = options.0.as_ref() else { return Ok(None) };
  let Some(obj) = v.as_object() else { return Ok(None) };
  let field: rquickjs::Value<'_> = obj.get("timeout")?;
  Ok(field.as_number().map(crate::bindings::convert::f64_to_u64))
}

/// `waitForNavigation`'s `{ timeout?, url?, waitUntil? }`, whose `url` is
/// a `string | RegExp` and so cannot come through serde.
pub(crate) fn parse_wait_for_navigation_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  options: &Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<ferridriver::options::WaitForNavigationOptions> {
  let url = match options.0.as_ref().and_then(rquickjs::Value::as_object) {
    Some(bag) => {
      let url: rquickjs::Value<'js> = bag.get("url")?;
      if url.is_undefined() || url.is_null() {
        None
      } else {
        Some(url_value_to_matcher(ctx, &url)?)
      }
    },
    None => None,
  };
  Ok(ferridriver::options::WaitForNavigationOptions {
    timeout: opt_timeout_ms(options)?,
    url,
    wait_until: opt_str_field(options, "waitUntil")?
      .map(|state| state.parse())
      .transpose()
      .into_js_with(ctx)?,
  })
}

/// The `strict` of `$(selector, { strict? })`.
pub(crate) fn opt_strict(options: &Opt<rquickjs::Value<'_>>) -> rquickjs::Result<Option<bool>> {
  let Some(bag) = options.0.as_ref().and_then(rquickjs::Value::as_object) else {
    return Ok(None);
  };
  let strict: rquickjs::Value<'_> = bag.get("strict")?;
  Ok(strict.as_bool())
}

/// Playwright's `TimeoutOptions` of `locator.textContent` and the other reads.
pub(crate) fn timeout_options(
  options: &Opt<rquickjs::Value<'_>>,
) -> rquickjs::Result<ferridriver::options::TimeoutOptions> {
  Ok(ferridriver::options::TimeoutOptions {
    timeout: opt_timeout_ms(options)?,
  })
}

/// `{ strict?, timeout? }` of `page.textContent(selector, options?)` and
/// the other selector reads.
pub(crate) fn selector_read_options(
  options: &Opt<rquickjs::Value<'_>>,
) -> rquickjs::Result<ferridriver::options::SelectorReadOptions> {
  Ok(ferridriver::options::SelectorReadOptions {
    strict: opt_strict(options)?,
    timeout: opt_timeout_ms(options)?,
  })
}

pub(crate) fn parse_unroute_behavior(
  ctx: &rquickjs::Ctx<'_>,
  behavior: &str,
) -> rquickjs::Result<ferridriver::options::UnrouteBehavior> {
  match behavior {
    "default" => Ok(ferridriver::options::UnrouteBehavior::Default),
    "wait" => Ok(ferridriver::options::UnrouteBehavior::Wait),
    "ignoreErrors" => Ok(ferridriver::options::UnrouteBehavior::IgnoreErrors),
    other => Err(type_error(
      ctx,
      format!("unrouteAll options: invalid behavior {other:?} (expected 'wait', 'ignoreErrors', or 'default')"),
    )),
  }
}

/// Extract the `times` field from a `route(url, handler, { times })` options
/// bag. Absent/undefined options or a missing `times` yields `None`
/// (unlimited). Shared by `page.route` and `context.route`.
pub(crate) fn parse_route_times(
  options: &rquickjs::function::Opt<rquickjs::Value<'_>>,
) -> rquickjs::Result<Option<u32>> {
  let Some(v) = options.0.as_ref() else { return Ok(None) };
  if v.is_undefined() || v.is_null() {
    return Ok(None);
  }
  let Some(obj) = v.as_object() else { return Ok(None) };
  let t: rquickjs::Value<'_> = obj.get("times")?;
  if t.is_undefined() || t.is_null() {
    return Ok(None);
  }
  Ok(t.as_number().map(crate::bindings::convert::f64_to_u32))
}

/// Parse the `{ url?, notFound?, update?, updateContent?, updateMode? }`
/// options bag for `routeFromHAR`. Shared by `page.routeFromHAR` and
/// `context.routeFromHAR`. `url` accepts a glob string or `RegExp`.
/// `routeFromHAR` reads the archive, and with `update` writes it.
pub(crate) fn check_har_paths(
  ctx: &rquickjs::Ctx<'_>,
  har: &str,
  options: &ferridriver::har::RouteFromHarOptions,
) -> rquickjs::Result<()> {
  let path = std::path::Path::new(har);
  if options.update {
    crate::bindings::convert::writable(ctx, path)
  } else {
    crate::bindings::convert::readable(ctx, path)
  }
}

pub(crate) fn parse_har_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  options: &rquickjs::function::Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<ferridriver::har::RouteFromHarOptions> {
  let mut out = ferridriver::har::RouteFromHarOptions::default();
  let Some(v) = options.0.as_ref() else { return Ok(out) };
  let Some(obj) = v.as_object() else { return Ok(out) };
  let url: rquickjs::Value<'js> = obj.get("url")?;
  if !url.is_undefined() && !url.is_null() {
    out.url = Some(url_value_to_matcher(ctx, &url)?);
  }
  let nf: rquickjs::Value<'_> = obj.get("notFound")?;
  if let Some(s) = nf.as_string() {
    match s.to_string()?.as_str() {
      "fallback" => out.not_found = ferridriver::har::HarNotFound::Fallback,
      "abort" => out.not_found = ferridriver::har::HarNotFound::Abort,
      other => {
        return Err(type_error(
          ctx,
          format!("routeFromHAR.notFound: invalid notFound {other:?} (expected 'abort' or 'fallback')"),
        ));
      },
    }
  }
  out.update = obj.get::<_, Option<bool>>("update")?.unwrap_or(false);
  out.update_content = match obj.get::<_, Option<String>>("updateContent")?.as_deref() {
    Some("attach") => Some(ferridriver::tracing::HarContentPolicy::Attach),
    Some("embed") => Some(ferridriver::tracing::HarContentPolicy::Embed),
    None => None,
    Some(other) => {
      return Err(type_error(
        ctx,
        format!("routeFromHAR.updateContent: invalid updateContent {other:?} (expected 'attach' or 'embed')"),
      ));
    },
  };
  out.update_mode = match obj.get::<_, Option<String>>("updateMode")?.as_deref() {
    Some("minimal") => Some(ferridriver::tracing::HarMode::Minimal),
    Some("full") => Some(ferridriver::tracing::HarMode::Full),
    None => None,
    Some(other) => {
      return Err(type_error(
        ctx,
        format!("routeFromHAR.updateMode: invalid updateMode {other:?} (expected 'minimal' or 'full')"),
      ));
    },
  };
  Ok(out)
}

/// `page.checkAccessibility(options?)`. A ferridriver extension, so
/// there is no Playwright declaration to mirror; the fields cover
/// axe-core's `context`, `runOnly`, per-rule disables, and host-side
/// minimum impact filtering.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct JsAccessibilityOptions {
  pub include: Option<Vec<String>>,
  pub exclude: Option<Vec<String>>,
  pub tags: Option<Vec<String>>,
  pub disable_rules: Option<Vec<String>>,
  pub min_impact: Option<String>,
}

pub(super) fn parse_accessibility_options_inner(
  ctx: &rquickjs::Ctx<'_>,
  parsed: JsAccessibilityOptions,
) -> rquickjs::Result<ferridriver::accessibility::AccessibilityOptions> {
  let min_impact = match parsed.min_impact {
    Some(ref value) => Some(
      ferridriver::accessibility::AccessibilityImpact::from_str_lossy(value).ok_or_else(|| {
        type_error(
          ctx,
          format!(
            "checkAccessibility options: invalid minImpact {value:?} \
             (expected 'minor', 'moderate', 'serious', or 'critical')"
          ),
        )
      })?,
    ),
    None => None,
  };
  Ok(ferridriver::accessibility::AccessibilityOptions {
    include: parsed.include.unwrap_or_default(),
    exclude: parsed.exclude.unwrap_or_default(),
    tags: parsed.tags.unwrap_or_default(),
    disable_rules: parsed.disable_rules.unwrap_or_default(),
    min_impact,
  })
}

pub(super) fn parse_accessibility_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  options: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<ferridriver::accessibility::AccessibilityOptions> {
  let parsed: JsAccessibilityOptions = match options.into_inner() {
    Some(value) if !value.is_undefined() && !value.is_null() => serde_from_js(ctx, value)?,
    _ => JsAccessibilityOptions::default(),
  };
  parse_accessibility_options_inner(ctx, parsed)
}

/// `page.checkPageQuality(options?)`. Also a ferridriver extension; the
/// ids are Lighthouse's own audit ids.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct JsPageQualityOptions {
  pub only: Option<Vec<String>>,
  pub exclude: Option<Vec<String>>,
  pub categories: Option<Vec<String>>,
  pub include_not_applicable: Option<bool>,
}

pub(super) fn parse_page_quality_options_inner(
  ctx: &rquickjs::Ctx<'_>,
  parsed: JsPageQualityOptions,
) -> rquickjs::Result<ferridriver_audits::PageQualityOptions> {
  let defaults = ferridriver_audits::PageQualityOptions::default();
  let mut categories = Vec::new();
  if let Some(raw_categories) = parsed.categories {
    categories.reserve(raw_categories.len());
    for category in raw_categories {
      match category.as_str() {
        "seo" => categories.push(ferridriver_audits::AuditCategory::Seo),
        "best-practices" | "bestPractices" => categories.push(ferridriver_audits::AuditCategory::BestPractices),
        other => {
          return Err(type_error(
            ctx,
            format!("checkPageQuality options: invalid category {other:?} (expected 'seo' or 'best-practices')"),
          ));
        },
      }
    }
  }
  Ok(ferridriver_audits::PageQualityOptions {
    only: parsed.only.unwrap_or_default(),
    exclude: parsed.exclude.unwrap_or_default(),
    categories,
    include_not_applicable: parsed.include_not_applicable.unwrap_or(defaults.include_not_applicable),
  })
}

pub(super) fn parse_page_quality_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  options: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<ferridriver_audits::PageQualityOptions> {
  let parsed: JsPageQualityOptions = match options.into_inner() {
    Some(value) if !value.is_undefined() && !value.is_null() => serde_from_js(ctx, value)?,
    _ => JsPageQualityOptions::default(),
  };
  parse_page_quality_options_inner(ctx, parsed)
}

pub(crate) fn parse_scoring_preset(
  ctx: &rquickjs::Ctx<'_>,
  preset: Option<&str>,
  caller: &str,
) -> rquickjs::Result<ferridriver_perf::ScoringPreset> {
  match preset {
    None | Some("mobile") => Ok(ferridriver_perf::ScoringPreset::Mobile),
    Some("desktop") => Ok(ferridriver_perf::ScoringPreset::Desktop),
    Some(other) => Err(type_error(
      ctx,
      format!("{caller}: invalid preset {other:?} (expected 'mobile' or 'desktop')"),
    )),
  }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsPerformanceOptions {
  url: Option<String>,
  reload: Option<bool>,
  preset: Option<String>,
  include_coverage: Option<bool>,
  include_selector_stats: Option<bool>,
  save_trace_path: Option<String>,
  settle_frames: Option<u32>,
  categories: Option<Vec<String>>,
}

pub(super) fn parse_performance_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  options: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<ferridriver_audits::audit::PerformanceOptions> {
  let defaults = ferridriver_audits::audit::PerformanceOptions::default();
  let Some(value) = options.into_inner().filter(|v| !v.is_undefined() && !v.is_null()) else {
    return Ok(defaults);
  };
  let parsed: JsPerformanceOptions = serde_from_js(ctx, value)?;
  if let Some(ref path) = parsed.save_trace_path {
    crate::bindings::convert::writable(ctx, std::path::Path::new(path))?;
  }
  let preset = parse_scoring_preset(ctx, parsed.preset.as_deref(), "analyzePerformance options")?;
  Ok(ferridriver_audits::audit::PerformanceOptions {
    url: parsed.url,
    reload: parsed.reload.unwrap_or(defaults.reload),
    preset,
    include_coverage: parsed.include_coverage.unwrap_or(defaults.include_coverage),
    include_selector_stats: parsed.include_selector_stats.unwrap_or(defaults.include_selector_stats),
    save_trace_path: parsed.save_trace_path.map(std::path::PathBuf::from),
    settle_frames: parsed.settle_frames.unwrap_or(defaults.settle_frames),
    categories: parsed.categories,
  })
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsAuditOptions {
  url: Option<String>,
  reload: Option<bool>,
  preset: Option<String>,
  categories: Option<Vec<String>>,
  include_coverage: Option<bool>,
  include_selector_stats: Option<bool>,
  save_trace_path: Option<String>,
  accessibility: Option<JsAccessibilityOptions>,
  page_quality: Option<JsPageQualityOptions>,
  budget: Option<ferridriver_audits::AuditBudget>,
  emulate_viewport: Option<bool>,
}

pub(super) fn parse_audit_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  options: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<ferridriver_audits::audit::AuditOptions> {
  let defaults = ferridriver_audits::audit::AuditOptions::default();
  let Some(value) = options.into_inner().filter(|v| !v.is_undefined() && !v.is_null()) else {
    return Ok(defaults);
  };
  let parsed: JsAuditOptions = serde_from_js(ctx, value)?;
  if let Some(ref path) = parsed.save_trace_path {
    crate::bindings::convert::writable(ctx, std::path::Path::new(path))?;
  }
  let preset = parse_scoring_preset(ctx, parsed.preset.as_deref(), "audit options")?;
  let mut categories = Vec::new();
  if let Some(raw_categories) = parsed.categories {
    categories.reserve(raw_categories.len());
    for category in raw_categories {
      match category.as_str() {
        "performance" => categories.push(ferridriver_audits::audit::AuditCategorySelection::Performance),
        "accessibility" => categories.push(ferridriver_audits::audit::AuditCategorySelection::Accessibility),
        "best-practices" | "bestPractices" => {
          categories.push(ferridriver_audits::audit::AuditCategorySelection::BestPractices);
        },
        "seo" => categories.push(ferridriver_audits::audit::AuditCategorySelection::Seo),
        other => {
          return Err(type_error(
            ctx,
            format!(
              "audit options: invalid category {other:?} \
               (expected 'performance', 'accessibility', 'best-practices', or 'seo')"
            ),
          ));
        },
      }
    }
  }
  let accessibility = match parsed.accessibility {
    Some(a11y) => parse_accessibility_options_inner(ctx, a11y)?,
    None => ferridriver::accessibility::AccessibilityOptions::default(),
  };
  let page_quality = match parsed.page_quality {
    Some(pq) => parse_page_quality_options_inner(ctx, pq)?,
    None => ferridriver_audits::PageQualityOptions::default(),
  };
  Ok(ferridriver_audits::audit::AuditOptions {
    url: parsed.url,
    reload: parsed.reload,
    preset,
    emulate_viewport: parsed.emulate_viewport.unwrap_or(defaults.emulate_viewport),
    categories,
    include_coverage: parsed.include_coverage.unwrap_or(defaults.include_coverage),
    include_selector_stats: parsed.include_selector_stats.unwrap_or(defaults.include_selector_stats),
    save_trace_path: parsed.save_trace_path.map(std::path::PathBuf::from),
    accessibility,
    page_quality,
    budget: parsed.budget,
  })
}

/// `PageScreenshotOptions` surface per
/// `/tmp/playwright/packages/playwright-core/types/types.d.ts:23280`.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsScreenshotOptions {
  animations: Option<ferridriver::options::AnimationsMode>,
  caret: Option<ferridriver::options::CaretMode>,
  clip: Option<JsClipRect>,
  full_page: Option<bool>,
  #[serde(rename = "type")]
  format: Option<ferridriver::options::ScreenshotFormat>,
  // `mask` is NOT decoded here: Playwright takes `Locator[]`, and a
  // `LocatorJs` class instance is not serde-deserialisable. It is read
  // manually from the options object via `parse_mask_locators` before
  // this struct is built.
  #[serde(skip)]
  _mask_placeholder: (),
  mask_color: Option<String>,
  omit_background: Option<bool>,
  path: Option<String>,
  quality: Option<i64>,
  scale: Option<ferridriver::options::ScreenshotScale>,
  style: Option<String>,
  timeout: Option<u64>,
}

#[derive(Debug, Default, Deserialize, Clone, Copy)]
struct JsClipRect {
  x: f64,
  y: f64,
  width: f64,
  height: f64,
}

impl From<JsClipRect> for ferridriver::options::ClipRect {
  fn from(c: JsClipRect) -> Self {
    Self {
      x: c.x,
      y: c.y,
      width: c.width,
      height: c.height,
    }
  }
}

/// Read `mask: Locator[]` from the screenshot options object. Each entry
/// must be a `LocatorJs` class instance (Playwright's `mask?: Locator[]`);
/// the core `Locator` is cloned out so the selector string is extracted
/// Rust-side before backend dispatch.
pub(crate) fn parse_mask_locators<'js>(obj: &rquickjs::Object<'js>) -> rquickjs::Result<Vec<ferridriver::Locator>> {
  let v: rquickjs::Value<'js> = obj.get("mask")?;
  if v.is_undefined() || v.is_null() {
    return Ok(Vec::new());
  }
  let arr = v
    .into_array()
    .ok_or_else(|| type_error(obj.ctx(), "screenshot options: mask: expected an array of Locator"))?;
  let mut out = Vec::with_capacity(arr.len());
  for item in arr.iter::<rquickjs::Value<'js>>() {
    let item = item?;
    if let Ok(class) = rquickjs::Class::<LocatorJs>::from_value(&item) {
      out.push(class.borrow().inner_ref().clone());
    } else {
      return Err(type_error(
        obj.ctx(),
        "screenshot options: mask: each mask entry must be a Locator instance",
      ));
    }
  }
  Ok(out)
}

pub(crate) fn parse_screenshot_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  value: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<ferridriver::options::ScreenshotOptions> {
  match value.0 {
    Some(v) if !v.is_undefined() && !v.is_null() => {
      let mask = match v.as_object() {
        Some(obj) => parse_mask_locators(obj)?,
        None => Vec::new(),
      };
      let js: JsScreenshotOptions = serde_from_js(ctx, v)?;
      if let Some(path) = &js.path {
        crate::bindings::convert::writable(ctx, std::path::Path::new(path))?;
      }
      Ok(ferridriver::options::ScreenshotOptions {
        animations: js.animations,
        caret: js.caret,
        clip: js.clip.map(Into::into),
        full_page: js.full_page,
        format: js.format,
        mask,
        mask_color: js.mask_color,
        omit_background: js.omit_background,
        path: js.path.map(std::path::PathBuf::from),
        quality: js.quality,
        scale: js.scale,
        style: js.style,
        timeout: js.timeout,
        auto_mask_secrets: None,
      })
    },
    _ => Ok(ferridriver::options::ScreenshotOptions::default()),
  }
}

/// `LocatorScreenshotOptions` / `ElementHandleScreenshotOptions`: the
/// page bag without `clip` and `fullPage`, which an element capture
/// ignores just as upstream's `screenshotElement` does.
pub(crate) fn parse_element_screenshot_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  value: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<ferridriver::options::ElementScreenshotOptions> {
  let page = parse_screenshot_options(ctx, value)?;
  Ok(ferridriver::options::ElementScreenshotOptions {
    animations: page.animations,
    caret: page.caret,
    format: page.format,
    mask: page.mask,
    mask_color: page.mask_color,
    omit_background: page.omit_background,
    path: page.path,
    quality: page.quality,
    scale: page.scale,
    style: page.style,
    timeout: page.timeout,
    auto_mask_secrets: page.auto_mask_secrets,
  })
}

/// `string | number`, a number being CSS pixels.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum JsPdfSize {
  Pixels(f64),
  WithUnit(String),
}

impl JsPdfSize {
  fn into_core(self) -> ferridriver::error::Result<ferridriver::options::PdfSize> {
    match self {
      Self::Pixels(pixels) => Ok(ferridriver::options::PdfSize::Pixels(pixels)),
      Self::WithUnit(text) => ferridriver::options::PdfSize::parse(&text),
    }
  }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct JsPdfMargin {
  top: Option<JsPdfSize>,
  right: Option<JsPdfSize>,
  bottom: Option<JsPdfSize>,
  left: Option<JsPdfSize>,
}

/// Playwright's `PDFOptions`.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsPdfOptions {
  format: Option<String>,
  path: Option<std::path::PathBuf>,
  landscape: Option<bool>,
  print_background: Option<bool>,
  scale: Option<f64>,
  display_header_footer: Option<bool>,
  header_template: Option<String>,
  footer_template: Option<String>,
  page_ranges: Option<String>,
  width: Option<JsPdfSize>,
  height: Option<JsPdfSize>,
  margin: Option<JsPdfMargin>,
  #[serde(rename = "preferCSSPageSize")]
  prefer_css_page_size: Option<bool>,
  outline: Option<bool>,
  tagged: Option<bool>,
}

pub(crate) fn parse_pdf_options<'js>(
  ctx: &rquickjs::Ctx<'js>,
  value: Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<ferridriver::options::PdfOptions> {
  let Some(value) = value.0.filter(|value| !value.is_undefined() && !value.is_null()) else {
    return Ok(ferridriver::options::PdfOptions::default());
  };
  let js: JsPdfOptions = serde_from_js(ctx, value)?;
  if let Some(path) = &js.path {
    crate::bindings::convert::writable(ctx, path)?;
  }
  let size = |size: Option<JsPdfSize>| size.map(JsPdfSize::into_core).transpose().into_js_with(ctx);
  let margin = match js.margin {
    Some(margin) => Some(ferridriver::options::PdfMargin {
      top: size(margin.top)?,
      right: size(margin.right)?,
      bottom: size(margin.bottom)?,
      left: size(margin.left)?,
    }),
    None => None,
  };
  Ok(ferridriver::options::PdfOptions {
    format: js.format,
    path: js.path,
    scale: js.scale,
    display_header_footer: js.display_header_footer,
    header_template: js.header_template,
    footer_template: js.footer_template,
    print_background: js.print_background,
    landscape: js.landscape,
    page_ranges: js.page_ranges,
    width: size(js.width)?,
    height: size(js.height)?,
    margin,
    prefer_css_page_size: js.prefer_css_page_size,
    outline: js.outline,
    tagged: js.tagged,
  })
}

/// Lower a JS `string | RegExp` value into a [`UrlMatcher`]. Mirrors
/// the NAPI `JsRegExpLike` shape — the JS `RegExp`'s `source` and
/// `flags` getters drive `UrlMatcher::regex_from_source`. Plain
/// strings go through `UrlMatcher::glob`.
pub(crate) fn url_value_to_matcher<'js>(
  ctx: &rquickjs::Ctx<'js>,
  value: &rquickjs::Value<'js>,
) -> rquickjs::Result<ferridriver::url_matcher::UrlMatcher> {
  if let Some(s) = value.as_string() {
    let glob = s.to_string()?;
    return ferridriver::url_matcher::UrlMatcher::glob(glob).into_js_with(ctx);
  }
  if let Some(obj) = value.as_object() {
    // RegExp constructor.name === "RegExp" — also has `source` (string)
    // and `flags` (string) getters per ECMAScript spec.
    let source: rquickjs::Result<String> = obj.get("source");
    let flags: rquickjs::Result<String> = obj.get("flags");
    if let (Ok(source), Ok(flags)) = (source, flags) {
      return ferridriver::url_matcher::UrlMatcher::regex_from_source(&source, &flags).into_js_with(ctx);
    }
  }
  Err(type_error(ctx, "url: expected string | RegExp"))
}

/// Lower a JS `string | RegExp` value into a Rust
/// [`ferridriver::options::StringOrRegex`] for every `getBy*` matcher
/// and `RoleOptions.name`. Reads `source` / `flags` via the `RegExp`
/// prototype getters (same technique as NAPI's `JsRegExpLike`), so a
/// real JS `RegExp` round-trips without a wire-shape escape.
pub(crate) fn string_or_regex_from_js(
  value: &rquickjs::Value<'_>,
) -> rquickjs::Result<ferridriver::options::StringOrRegex> {
  if let Some(s) = value.as_string() {
    return Ok(ferridriver::options::StringOrRegex::String(s.to_string()?));
  }
  if let Some(obj) = value.as_object() {
    let source: rquickjs::Result<String> = obj.get("source");
    let flags: rquickjs::Result<String> = obj.get("flags");
    if let (Ok(source), Ok(flags)) = (source, flags) {
      return Ok(ferridriver::options::StringOrRegex::Regex { source, flags });
    }
  }
  Err(type_error(value.ctx(), "getBy*: text: expected string | RegExp"))
}

/// Parse `{ exact?: boolean }` options for `getByText` / `getByLabel` / etc.
pub(crate) fn parse_text_options(
  value: rquickjs::function::Opt<rquickjs::Value<'_>>,
) -> ferridriver::options::TextOptions {
  let Some(v) = value.0 else {
    return ferridriver::options::TextOptions::default();
  };
  if v.is_undefined() || v.is_null() {
    return ferridriver::options::TextOptions::default();
  }
  let Some(obj) = v.as_object() else {
    return ferridriver::options::TextOptions::default();
  };
  let exact: Option<bool> = obj.get("exact").ok();
  ferridriver::options::TextOptions { exact }
}

/// Parse the `getByRole` options bag. `{ name?: string | RegExp,
/// exact?, checked?, disabled?, expanded?, level?, pressed?,
/// selected?, includeHidden? }`. Mirrors Playwright's `ByRoleOptions`.
pub(crate) fn parse_role_options<'js>(
  value: rquickjs::function::Opt<rquickjs::Value<'js>>,
) -> rquickjs::Result<ferridriver::options::RoleOptions> {
  let Some(v) = value.0 else {
    return Ok(ferridriver::options::RoleOptions::default());
  };
  if v.is_undefined() || v.is_null() {
    return Ok(ferridriver::options::RoleOptions::default());
  }
  let Some(obj) = v.as_object() else {
    return Ok(ferridriver::options::RoleOptions::default());
  };
  let name_val: Option<rquickjs::Value<'js>> = obj.get("name").ok();
  let name = match name_val {
    Some(val) if !val.is_undefined() && !val.is_null() => Some(string_or_regex_from_js(&val)?),
    _ => None,
  };
  let description_val: Option<rquickjs::Value<'js>> = obj.get("description").ok();
  let description = match description_val {
    Some(val) if !val.is_undefined() && !val.is_null() => Some(string_or_regex_from_js(&val)?),
    _ => None,
  };
  let exact: Option<bool> = obj.get("exact").ok();
  let checked: Option<bool> = obj.get("checked").ok();
  let disabled: Option<bool> = obj.get("disabled").ok();
  let expanded: Option<bool> = obj.get("expanded").ok();
  let level: Option<i32> = obj.get("level").ok();
  let pressed: Option<bool> = obj.get("pressed").ok();
  let selected: Option<bool> = obj.get("selected").ok();
  let include_hidden: Option<bool> = obj.get("includeHidden").ok();
  Ok(ferridriver::options::RoleOptions {
    name,
    description,
    exact,
    checked,
    disabled,
    expanded,
    level,
    pressed,
    selected,
    include_hidden,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferridriver::accessibility::{AccessibilityImpact, AccessibilityReport, AccessibilityRule};
  use ferridriver_audits::AuditCategory;
  use ferridriver_audits::audit::AuditCategorySelection;
  use ferridriver_perf::ScoringPreset;

  #[test]
  fn parse_accessibility_and_page_quality_options() {
    let rt = rquickjs::Runtime::new().expect("runtime");
    let ctx = rquickjs::Context::full(&rt).expect("context");
    ctx.with(|ctx| {
      let val: rquickjs::Value<'_> = ctx
        .eval(
          "({ include: ['#main'], exclude: ['.ads'], tags: ['wcag2a'], disableRules: ['color-contrast'], minImpact: 'serious' })",
        )
        .expect("eval a11y");
      let a11y = parse_accessibility_options(&ctx, Opt(Some(val))).expect("parse a11y");
      assert_eq!(a11y.include, vec!["#main"]);
      assert_eq!(a11y.exclude, vec![".ads"]);
      assert_eq!(a11y.tags, vec!["wcag2a"]);
      assert_eq!(a11y.disable_rules, vec!["color-contrast"]);
      assert_eq!(a11y.min_impact, Some(AccessibilityImpact::Serious));

      let bad: rquickjs::Value<'_> = ctx.eval("({ minImpact: 'severe' })").expect("eval bad a11y");
      assert!(parse_accessibility_options(&ctx, Opt(Some(bad))).is_err());
      let _ = ctx.catch();

      let pq_val: rquickjs::Value<'_> = ctx
        .eval(
          "({ only: ['meta-description'], exclude: ['robots-txt'], categories: ['seo', 'best-practices'], includeNotApplicable: false })",
        )
        .expect("eval pq");
      let pq = parse_page_quality_options(&ctx, Opt(Some(pq_val))).expect("parse pq");
      assert_eq!(pq.only, vec!["meta-description"]);
      assert_eq!(pq.exclude, vec!["robots-txt"]);
      assert_eq!(pq.categories, vec![AuditCategory::Seo, AuditCategory::BestPractices]);
      assert!(!pq.include_not_applicable);

      let pq_default = parse_page_quality_options(&ctx, Opt(None)).expect("parse default pq");
      assert!(pq_default.include_not_applicable);

      let bad_pq: rquickjs::Value<'_> = ctx.eval("({ categories: ['unknown'] })").expect("eval bad pq");
      assert!(parse_page_quality_options(&ctx, Opt(Some(bad_pq))).is_err());
      let _ = ctx.catch();
    });
  }

  #[test]
  fn parse_performance_and_audit_options_and_accessibility_score_wire_shape() {
    let rt = rquickjs::Runtime::new().expect("runtime");
    let ctx = rquickjs::Context::full(&rt).expect("context");
    ctx.with(|ctx| {
      let perf_val: rquickjs::Value<'_> = ctx
        .eval(
          "({ url: 'https://example.com', reload: true, preset: 'desktop', includeCoverage: true, includeSelectorStats: true, settleFrames: 4, categories: ['devtools.timeline'] })",
        )
        .expect("eval perf");
      let perf = parse_performance_options(&ctx, Opt(Some(perf_val))).expect("parse perf");
      assert_eq!(perf.url.as_deref(), Some("https://example.com"));
      assert!(perf.reload);
      assert_eq!(perf.preset, ScoringPreset::Desktop);
      assert!(perf.include_coverage);
      assert!(perf.include_selector_stats);
      assert_eq!(perf.settle_frames, 4);
      assert_eq!(perf.categories, Some(vec!["devtools.timeline".to_string()]));

      let audit_val: rquickjs::Value<'_> = ctx
        .eval(
          r"({
            url: 'https://example.com',
            reload: false,
            preset: 'desktop',
            categories: ['performance', 'accessibility', 'best-practices', 'seo'],
            includeCoverage: true,
            includeSelectorStats: true,
            accessibility: { disableRules: ['region'], minImpact: 'moderate' },
            pageQuality: { exclude: ['robots-txt'], includeNotApplicable: false },
            budget: { minPerformance: 85, maxLcpMs: 2500, maxCls: 0.1, maxA11yViolations: 0 }
          })",
        )
        .expect("eval audit");
      let audit = parse_audit_options(&ctx, Opt(Some(audit_val))).expect("parse audit");
      assert_eq!(audit.url.as_deref(), Some("https://example.com"));
      assert_eq!(audit.reload, Some(false));
      assert_eq!(audit.preset, ScoringPreset::Desktop);
      assert_eq!(
        audit.categories,
        vec![
          AuditCategorySelection::Performance,
          AuditCategorySelection::Accessibility,
          AuditCategorySelection::BestPractices,
          AuditCategorySelection::Seo,
        ]
      );
      assert_eq!(audit.accessibility.disable_rules, vec!["region"]);
      assert_eq!(audit.accessibility.min_impact, Some(AccessibilityImpact::Moderate));
      assert_eq!(audit.page_quality.exclude, vec!["robots-txt"]);
      assert!(!audit.page_quality.include_not_applicable);
      let budget = audit.budget.expect("budget");
      assert_eq!(budget.min_performance, Some(85));
      assert_eq!(budget.max_lcp_ms, Some(2500.0));
      assert_eq!(budget.max_cls, Some(0.1));
      assert_eq!(budget.max_a11y_violations, Some(0));

      let report = AccessibilityReport {
        passes: vec![AccessibilityRule {
          id: "document-title".into(),
          impact: None,
          help: "Document has title".into(),
          help_url: String::new(),
          tags: Vec::new(),
          nodes: Vec::new(),
        }],
        engine: "axe-core/4.12.0".into(),
        ..Default::default()
      };
      let js_val = crate::bindings::convert::serde_to_js(
        &ctx,
        &crate::bindings::page::capture::JsAccessibilityReport::from(&report),
      )
      .expect("serialize report");
      let obj = js_val.into_object().expect("report object");
      let score: Option<u8> = obj.get("lighthouseScore").expect("lighthouseScore");
      assert_eq!(score, Some(100));
    });
  }
}
