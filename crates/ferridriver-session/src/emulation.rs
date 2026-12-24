//! Mid-session runtime emulation (`emulation.set`).
//!
//! Applies partial emulation patches (device presets, viewport, screen, DPR,
//! touch/mobile flags, color scheme, reduced motion, locale, timezone,
//! geolocation, user agent, extra HTTP headers) to open pages and persists
//! context-wide updates so newly opened tabs inherit them.
//!
//! Overrides unsupported by the active browser engine (for example `hasTouch`
//! / `isMobile` on Firefox `BiDi`, or mid-session `timezone` on `WebKit`) are
//! reported transparently in [`EmulationResult::unsupported`] instead of
//! failing the session or aborting the remaining overrides.

use std::sync::Arc;

use ferridriver::backend::AnyPage;
use ferridriver::cdp::emulation::ClearGeolocationOverride;
use ferridriver::options::{
  BrowserContextOptions, EmulateMediaOptions, Geolocation, MediaOverride, ScreenSize, ViewportOption,
};
use ferridriver::{Browser, FerriError, Page};
use rustc_hash::FxHashMap;

use crate::browser_dispatch::page_with_target_id;
use crate::drive::{Outcome, key, open_pages, page, parse};
use crate::protocol::{EmulationPatch, EmulationResult, GeolocationPatch, ScreenPatch, ViewportSize};

/// Engine family inferred from an [`AnyPage`] variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackendKind {
  Chromium,
  Firefox,
  WebKit,
  WebDriver,
}

/// Emulation capability categories queried per [`BackendKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Capability {
  IsMobile,
  HasTouch,
  Media,
  UserAgent,
  Locale,
  Timezone,
  Geolocation,
  ExtraHeaders,
}

impl BackendKind {
  #[must_use]
  pub(crate) fn of(page: &AnyPage) -> Self {
    use ferridriver::backend::BackendKind as Backend;
    match page.kind() {
      Backend::CdpPipe | Backend::CdpWs => Self::Chromium,
      Backend::Juggler | Backend::Bidi => Self::Firefox,
      Backend::WebKit => Self::WebKit,
      Backend::WebDriver => Self::WebDriver,
    }
  }

  #[must_use]
  pub(crate) const fn supports(self, cap: Capability) -> bool {
    match cap {
      Capability::IsMobile | Capability::HasTouch => matches!(self, Self::Chromium | Self::WebKit),
      Capability::Locale => matches!(self, Self::Chromium | Self::Firefox),
      Capability::Timezone => matches!(self, Self::Chromium | Self::Firefox | Self::WebKit),
      Capability::Media | Capability::UserAgent | Capability::Geolocation | Capability::ExtraHeaders => {
        !matches!(self, Self::WebDriver)
      },
    }
  }
}

/// Validated, device-expanded emulation patch ready for execution.
#[derive(Debug, Clone, Default)]
pub(crate) struct ResolvedPatch {
  pub device: Option<String>,
  pub viewport: Option<ViewportSize>,
  pub screen: Option<ScreenSize>,
  pub device_scale_factor: Option<f64>,
  pub is_mobile: Option<bool>,
  pub has_touch: Option<bool>,
  pub user_agent: Option<String>,
  pub color_scheme: MediaOverride,
  pub reduced_motion: MediaOverride,
  pub locale: Option<String>,
  pub timezone: Option<String>,
  pub geolocation: Option<Geolocation>,
  pub clear_geolocation: bool,
  pub extra_http_headers: Option<FxHashMap<String, String>>,
}

fn parse_media_override(field: &str, value: Option<&str>, allowed: &[&str]) -> Outcome<MediaOverride> {
  let Some(raw) = value else {
    return Ok(MediaOverride::Unchanged);
  };
  if raw.is_empty() || raw.eq_ignore_ascii_case("null") {
    return Ok(MediaOverride::Disabled);
  }
  if allowed.iter().any(|candidate| candidate.eq_ignore_ascii_case(raw)) {
    return Ok(MediaOverride::Set(raw.to_ascii_lowercase()));
  }
  Err(format!(
    "invalid {field} '{raw}': expected one of {}",
    allowed.join(", ")
  ))
}

fn parse_geolocation(patch: GeolocationPatch) -> Outcome<Geolocation> {
  if !patch.latitude.is_finite() || !(-90.0..=90.0).contains(&patch.latitude) {
    return Err(format!("invalid geolocation latitude: {}", patch.latitude));
  }
  if !patch.longitude.is_finite() || !(-180.0..=180.0).contains(&patch.longitude) {
    return Err(format!("invalid geolocation longitude: {}", patch.longitude));
  }
  let accuracy = patch.accuracy.unwrap_or(0.0);
  if !accuracy.is_finite() || accuracy < 0.0 {
    return Err(format!("invalid geolocation accuracy: {accuracy}"));
  }
  Ok(Geolocation {
    latitude: patch.latitude,
    longitude: patch.longitude,
    accuracy,
  })
}

fn non_empty(value: Option<&str>) -> Option<String> {
  value.filter(|s| !s.is_empty()).map(str::to_owned)
}

/// Validate an [`EmulationPatch`] and expand any named Playwright device
/// preset, with explicit patch fields taking precedence over preset defaults.
pub(crate) fn resolve_patch(patch: &EmulationPatch) -> Outcome<ResolvedPatch> {
  let mut resolved = ResolvedPatch::default();

  if let Some(device_name) = non_empty(patch.device.as_deref()) {
    let descriptor =
      ferridriver_types::devices::get(&device_name).ok_or_else(|| format!("unknown device preset '{device_name}'"))?;
    resolved.device = Some(device_name);
    if let (Ok(w), Ok(h)) = (
      u32::try_from(descriptor.viewport.width),
      u32::try_from(descriptor.viewport.height),
    ) {
      resolved.viewport = Some(ViewportSize { width: w, height: h });
    }
    if let Some(screen) = descriptor.screen {
      resolved.screen = Some(ScreenSize {
        width: screen.width,
        height: screen.height,
      });
    }
    resolved.device_scale_factor = Some(descriptor.device_scale_factor);
    resolved.is_mobile = Some(descriptor.is_mobile);
    resolved.has_touch = Some(descriptor.has_touch);
    resolved.user_agent = Some(descriptor.user_agent.to_owned());
  }

  if let Some(vp) = patch.viewport {
    if vp.width == 0 || vp.height == 0 {
      return Err("viewport width and height must be positive".to_owned());
    }
    resolved.viewport = Some(vp);
  }

  if let Some(ScreenPatch {
    width,
    height,
    device_scale_factor,
    is_mobile,
    has_touch,
  }) = patch.screen
  {
    if width == 0 || height == 0 {
      return Err("screen width and height must be positive".to_owned());
    }
    resolved.screen = Some(ScreenSize {
      width: i64::from(width),
      height: i64::from(height),
    });
    if let Some(dsf) = device_scale_factor {
      resolved.device_scale_factor = Some(dsf);
    }
    if let Some(mobile) = is_mobile {
      resolved.is_mobile = Some(mobile);
    }
    if let Some(touch) = has_touch {
      resolved.has_touch = Some(touch);
    }
  }

  if let Some(dsf) = patch.device_scale_factor {
    resolved.device_scale_factor = Some(dsf);
  }
  if let Some(dsf) = resolved.device_scale_factor
    && (!dsf.is_finite() || dsf <= 0.0)
  {
    return Err(format!("deviceScaleFactor must be positive and finite, got {dsf}"));
  }
  if let Some(mobile) = patch.is_mobile {
    resolved.is_mobile = Some(mobile);
  }
  if let Some(touch) = patch.has_touch {
    resolved.has_touch = Some(touch);
  }
  if let Some(ua) = non_empty(patch.user_agent.as_deref()) {
    resolved.user_agent = Some(ua);
  }

  resolved.color_scheme = parse_media_override(
    "colorScheme",
    patch.color_scheme.as_deref(),
    &["light", "dark", "no-preference"],
  )?;
  resolved.reduced_motion = parse_media_override(
    "reducedMotion",
    patch.reduced_motion.as_deref(),
    &["reduce", "no-preference"],
  )?;
  resolved.locale = non_empty(patch.locale.as_deref());
  resolved.timezone = non_empty(patch.timezone.as_deref());

  if patch.clear_geolocation {
    resolved.clear_geolocation = true;
    resolved.geolocation = None;
  } else if let Some(geo) = patch.geolocation {
    resolved.geolocation = Some(parse_geolocation(geo)?);
  }

  if let Some(headers) = &patch.extra_http_headers {
    let mut map = FxHashMap::default();
    map.reserve(headers.len());
    for (k, v) in headers {
      map.insert(k.clone(), v.clone());
    }
    resolved.extra_http_headers = Some(map);
  }

  Ok(resolved)
}

/// List fields statically known to be unsupported on `backend` so applying
/// them cannot abort sibling overrides that are supported.
#[must_use]
pub(crate) fn unsupported_fields(backend: BackendKind, patch: &ResolvedPatch) -> Vec<String> {
  let mut unsupported = Vec::new();
  if patch.is_mobile.is_some() && !backend.supports(Capability::IsMobile) {
    unsupported.push("isMobile".to_owned());
  }
  if patch.has_touch.is_some() && !backend.supports(Capability::HasTouch) {
    unsupported.push("hasTouch".to_owned());
  }
  if patch.color_scheme.is_specified() && !backend.supports(Capability::Media) {
    unsupported.push("colorScheme".to_owned());
  }
  if patch.reduced_motion.is_specified() && !backend.supports(Capability::Media) {
    unsupported.push("reducedMotion".to_owned());
  }
  if patch.user_agent.is_some() && !backend.supports(Capability::UserAgent) {
    unsupported.push("userAgent".to_owned());
  }
  if patch.locale.is_some() && !backend.supports(Capability::Locale) {
    unsupported.push("locale".to_owned());
  }
  if patch.timezone.is_some() && !backend.supports(Capability::Timezone) {
    unsupported.push("timezone".to_owned());
  }
  if patch.geolocation.is_some() && !backend.supports(Capability::Geolocation) {
    unsupported.push("geolocation".to_owned());
  }
  if patch.clear_geolocation && !backend.supports(Capability::Geolocation) {
    unsupported.push("clearGeolocation".to_owned());
  }
  if patch.extra_http_headers.is_some() && !backend.supports(Capability::ExtraHeaders) {
    unsupported.push("extraHttpHeaders".to_owned());
  }
  unsupported
}

fn push_unique(list: &mut Vec<String>, name: &str) {
  if !list.iter().any(|existing| existing == name) {
    list.push(name.to_owned());
  }
}

fn is_unsupported_error(err: &FerriError) -> bool {
  matches!(err, FerriError::Unsupported(_))
}

/// Apply `emulation.set` overrides to the target page or all open pages of
/// `context`, returning which fields were applied and which are unsupported on
/// the active engine.
pub(crate) async fn set(browser: &Browser, context: &str, args: serde_json::Value) -> Outcome<EmulationResult> {
  let patch: EmulationPatch = parse("emulation.set", args)?;
  let resolved = resolve_patch(&patch)?;
  let composite_key = key(browser, context)?;

  let target_pages: Vec<Arc<Page>> = if let Some(target_id) = patch.page.as_deref() {
    vec![
      page_with_target_id(browser, context, target_id)
        .await
        .map_err(|e| e.to_string())?,
    ]
  } else {
    let (pages, _) = open_pages(browser, &composite_key).await?;
    if pages.is_empty() {
      vec![page(browser, context).await?]
    } else {
      pages
    }
  };

  let Some(first_page) = target_pages.first() else {
    return Ok(EmulationResult::default());
  };
  let backend = BackendKind::of(first_page.inner());
  let mut result = EmulationResult {
    applied: Vec::new(),
    unsupported: unsupported_fields(backend, &resolved),
  };

  let ctx_ref = ferridriver::context::ContextRef::new_async(Arc::clone(browser.state()), composite_key.clone())
    .await
    .with_browser(browser.clone());
  let existing_bag = browser
    .state()
    .read()
    .await
    .get_context_options(&composite_key)
    .unwrap_or_default();

  apply_metrics(
    backend,
    &target_pages,
    first_page,
    &existing_bag,
    &resolved,
    &mut result,
  )
  .await?;
  apply_media(backend, &target_pages, &resolved, &mut result).await?;
  apply_ua_and_locale(backend, &target_pages, &existing_bag, &resolved, &mut result).await?;
  apply_timezone(backend, &target_pages, &resolved, &mut result).await?;
  apply_geolocation(backend, &ctx_ref, &target_pages, &resolved, &mut result).await?;
  apply_headers(backend, &target_pages, &resolved, &mut result).await?;

  if resolved.device.is_some() && !result.applied.is_empty() {
    result.applied.insert(0, "device".to_owned());
  }

  if patch.page.is_none() {
    let state = browser.state().read().await;
    let mut bag = state.get_context_options(&composite_key).unwrap_or_default();
    merge_applied_into_bag(&mut bag, &resolved, &result.applied);
    state.set_context_options(&composite_key, bag);
  }

  Ok(result)
}

async fn apply_metrics(
  backend: BackendKind,
  target_pages: &[Arc<Page>],
  first_page: &Arc<Page>,
  existing_bag: &BrowserContextOptions,
  resolved: &ResolvedPatch,
  result: &mut EmulationResult,
) -> Outcome<()> {
  let allow_is_mobile = backend.supports(Capability::IsMobile);
  let allow_has_touch = backend.supports(Capability::HasTouch);
  let has_metrics = resolved.viewport.is_some()
    || resolved.screen.is_some()
    || resolved.device_scale_factor.is_some()
    || (resolved.is_mobile.is_some() && allow_is_mobile)
    || (resolved.has_touch.is_some() && allow_has_touch);
  if !has_metrics {
    return Ok(());
  }

  let viewport_opt = if let Some(vp) = resolved.viewport {
    ViewportOption::Size {
      width: i64::from(vp.width),
      height: i64::from(vp.height),
    }
  } else if let Some((w, h)) = first_page.viewport_size() {
    ViewportOption::Size { width: w, height: h }
  } else {
    existing_bag.viewport.clone()
  };

  let metrics_opts = BrowserContextOptions {
    viewport: viewport_opt,
    screen: resolved.screen.or(existing_bag.screen),
    device_scale_factor: resolved.device_scale_factor.or(existing_bag.device_scale_factor),
    is_mobile: if allow_is_mobile {
      resolved.is_mobile.or(existing_bag.is_mobile)
    } else {
      None
    },
    has_touch: if allow_has_touch {
      resolved.has_touch.or(existing_bag.has_touch)
    } else {
      None
    },
    ..BrowserContextOptions::default()
  };

  let mut metrics_unsupported = false;
  for target in target_pages {
    let apply_res = if metrics_opts.viewport == ViewportOption::Null {
      Box::pin(target.inner().apply_context_options(&metrics_opts)).await
    } else {
      target.apply_context_options(&metrics_opts).await
    };
    if let Err(err) = apply_res {
      if is_unsupported_error(&err) {
        metrics_unsupported = true;
      } else {
        return Err(format!("applying viewport/screen emulation: {err}"));
      }
    }
  }

  let bucket = if metrics_unsupported {
    &mut result.unsupported
  } else {
    &mut result.applied
  };
  if resolved.viewport.is_some() {
    push_unique(bucket, "viewport");
  }
  if resolved.screen.is_some() {
    push_unique(bucket, "screen");
  }
  if resolved.device_scale_factor.is_some() {
    push_unique(bucket, "deviceScaleFactor");
  }
  if resolved.is_mobile.is_some() && allow_is_mobile {
    push_unique(bucket, "isMobile");
  }
  if resolved.has_touch.is_some() && allow_has_touch {
    push_unique(bucket, "hasTouch");
  }
  Ok(())
}

async fn apply_media(
  backend: BackendKind,
  target_pages: &[Arc<Page>],
  resolved: &ResolvedPatch,
  result: &mut EmulationResult,
) -> Outcome<()> {
  if !backend.supports(Capability::Media) {
    return Ok(());
  }
  if resolved.color_scheme.is_specified() {
    let media = EmulateMediaOptions {
      color_scheme: resolved.color_scheme.clone(),
      ..EmulateMediaOptions::default()
    };
    apply_media_field(target_pages, &media, "colorScheme", result).await?;
  }
  if resolved.reduced_motion.is_specified() {
    let media = EmulateMediaOptions {
      reduced_motion: resolved.reduced_motion.clone(),
      ..EmulateMediaOptions::default()
    };
    apply_media_field(target_pages, &media, "reducedMotion", result).await?;
  }
  Ok(())
}

async fn apply_ua_and_locale(
  backend: BackendKind,
  target_pages: &[Arc<Page>],
  existing_bag: &BrowserContextOptions,
  resolved: &ResolvedPatch,
  result: &mut EmulationResult,
) -> Outcome<()> {
  let allow_user_agent = backend.supports(Capability::UserAgent);
  let allow_locale = backend.supports(Capability::Locale);
  // On Chromium, CDP's `Network.setUserAgentOverride` carries both `userAgent`
  // and `acceptLanguage`, so send them together to avoid clobbering either.
  if backend == BackendKind::Chromium
    && ((resolved.user_agent.is_some() && allow_user_agent) || (resolved.locale.is_some() && allow_locale))
  {
    let opts = BrowserContextOptions {
      viewport: ViewportOption::Null,
      user_agent: resolved.user_agent.clone().or_else(|| existing_bag.user_agent.clone()),
      locale: resolved.locale.clone().or_else(|| existing_bag.locale.clone()),
      ..BrowserContextOptions::default()
    };
    let mut unsupported = false;
    for target in target_pages {
      if let Err(err) = Box::pin(target.inner().apply_context_options(&opts)).await {
        if is_unsupported_error(&err) {
          unsupported = true;
        } else {
          return Err(format!("applying userAgent/locale emulation: {err}"));
        }
      }
    }
    let bucket = if unsupported {
      &mut result.unsupported
    } else {
      &mut result.applied
    };
    if resolved.user_agent.is_some() {
      push_unique(bucket, "userAgent");
    }
    if resolved.locale.is_some() {
      push_unique(bucket, "locale");
    }
    return Ok(());
  }

  if let Some(ua) = &resolved.user_agent
    && allow_user_agent
  {
    let opts = BrowserContextOptions {
      viewport: ViewportOption::Null,
      user_agent: Some(ua.clone()),
      ..BrowserContextOptions::default()
    };
    apply_context_field(target_pages, &opts, "userAgent", result).await?;
  }
  if let Some(locale) = &resolved.locale
    && allow_locale
  {
    let opts = BrowserContextOptions {
      viewport: ViewportOption::Null,
      locale: Some(locale.clone()),
      ..BrowserContextOptions::default()
    };
    apply_context_field(target_pages, &opts, "locale", result).await?;
  }
  Ok(())
}

async fn apply_timezone(
  backend: BackendKind,
  target_pages: &[Arc<Page>],
  resolved: &ResolvedPatch,
  result: &mut EmulationResult,
) -> Outcome<()> {
  if let Some(tz) = &resolved.timezone
    && backend.supports(Capability::Timezone)
  {
    let opts = BrowserContextOptions {
      viewport: ViewportOption::Null,
      timezone_id: Some(tz.clone()),
      ..BrowserContextOptions::default()
    };
    apply_context_field(target_pages, &opts, "timezone", result).await?;
  }
  Ok(())
}

async fn apply_geolocation(
  backend: BackendKind,
  ctx_ref: &ferridriver::context::ContextRef,
  target_pages: &[Arc<Page>],
  resolved: &ResolvedPatch,
  result: &mut EmulationResult,
) -> Outcome<()> {
  if !backend.supports(Capability::Geolocation) {
    return Ok(());
  }
  if resolved.clear_geolocation {
    if backend == BackendKind::Chromium {
      for target in target_pages {
        if let Ok(cdp) = ctx_ref.new_cdp_session(target).await {
          let _ = cdp.execute(&ClearGeolocationOverride {}).await;
          let _ = cdp.detach().await;
        }
      }
      push_unique(&mut result.applied, "clearGeolocation");
    } else {
      match ctx_ref.set_geolocation(None).await {
        Ok(()) => push_unique(&mut result.applied, "clearGeolocation"),
        Err(err) if is_unsupported_error(&err) => push_unique(&mut result.unsupported, "clearGeolocation"),
        Err(err) => return Err(format!("clearing geolocation: {err}")),
      }
    }
  } else if let Some(geo) = resolved.geolocation {
    let _ = ctx_ref.grant_permissions(["geolocation"]).await;
    let opts = BrowserContextOptions {
      viewport: ViewportOption::Null,
      geolocation: Some(geo),
      ..BrowserContextOptions::default()
    };
    apply_context_field(target_pages, &opts, "geolocation", result).await?;
  }
  Ok(())
}

async fn apply_headers(
  backend: BackendKind,
  target_pages: &[Arc<Page>],
  resolved: &ResolvedPatch,
  result: &mut EmulationResult,
) -> Outcome<()> {
  let Some(headers) = &resolved.extra_http_headers else {
    return Ok(());
  };
  if !backend.supports(Capability::ExtraHeaders) {
    return Ok(());
  }
  let mut unsupported = false;
  for target in target_pages {
    if let Err(err) = target.inner().set_extra_http_headers(headers).await {
      if is_unsupported_error(&err) {
        unsupported = true;
      } else {
        return Err(format!("applying extraHttpHeaders: {err}"));
      }
    }
  }
  if unsupported {
    push_unique(&mut result.unsupported, "extraHttpHeaders");
  } else {
    push_unique(&mut result.applied, "extraHttpHeaders");
  }
  Ok(())
}

async fn apply_media_field(
  pages: &[Arc<Page>],
  media: &EmulateMediaOptions,
  field: &str,
  result: &mut EmulationResult,
) -> Outcome<()> {
  let mut unsupported = false;
  for target in pages {
    if let Err(err) = target.inner().emulate_media(media).await {
      if is_unsupported_error(&err) {
        unsupported = true;
      } else {
        return Err(format!("applying {field} emulation: {err}"));
      }
    }
  }
  if unsupported {
    push_unique(&mut result.unsupported, field);
  } else {
    push_unique(&mut result.applied, field);
  }
  Ok(())
}

async fn apply_context_field(
  pages: &[Arc<Page>],
  opts: &BrowserContextOptions,
  field: &str,
  result: &mut EmulationResult,
) -> Outcome<()> {
  let mut unsupported = false;
  for target in pages {
    if let Err(err) = Box::pin(target.inner().apply_context_options(opts)).await {
      if is_unsupported_error(&err) {
        unsupported = true;
      } else {
        return Err(format!("applying {field} emulation: {err}"));
      }
    }
  }
  if unsupported {
    push_unique(&mut result.unsupported, field);
  } else {
    push_unique(&mut result.applied, field);
  }
  Ok(())
}

fn merge_applied_into_bag(bag: &mut BrowserContextOptions, resolved: &ResolvedPatch, applied: &[String]) {
  let has = |name: &str| applied.iter().any(|item| item == name);
  if has("viewport")
    && let Some(vp) = resolved.viewport
  {
    bag.viewport = ViewportOption::Size {
      width: i64::from(vp.width),
      height: i64::from(vp.height),
    };
  }
  if has("screen") && resolved.screen.is_some() {
    bag.screen = resolved.screen;
  }
  if has("deviceScaleFactor") && resolved.device_scale_factor.is_some() {
    bag.device_scale_factor = resolved.device_scale_factor;
  }
  if has("isMobile") && resolved.is_mobile.is_some() {
    bag.is_mobile = resolved.is_mobile;
  }
  if has("hasTouch") && resolved.has_touch.is_some() {
    bag.has_touch = resolved.has_touch;
  }
  if has("userAgent") && resolved.user_agent.is_some() {
    bag.user_agent.clone_from(&resolved.user_agent);
  }
  if has("colorScheme") && resolved.color_scheme.is_specified() {
    bag.color_scheme = resolved.color_scheme.clone();
  }
  if has("reducedMotion") && resolved.reduced_motion.is_specified() {
    bag.reduced_motion = resolved.reduced_motion.clone();
  }
  if has("locale") && resolved.locale.is_some() {
    bag.locale.clone_from(&resolved.locale);
  }
  if has("timezone") && resolved.timezone.is_some() {
    bag.timezone_id.clone_from(&resolved.timezone);
  }
  if has("clearGeolocation") {
    bag.geolocation = None;
  } else if has("geolocation") && resolved.geolocation.is_some() {
    bag.geolocation = resolved.geolocation;
  }
  if has("extraHttpHeaders") && resolved.extra_http_headers.is_some() {
    bag.extra_http_headers.clone_from(&resolved.extra_http_headers);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn device_preset_expands_and_explicit_fields_override_it() {
    let patch = EmulationPatch {
      device: Some("iPhone 15".to_owned()),
      viewport: Some(ViewportSize {
        width: 400,
        height: 800,
      }),
      color_scheme: Some("dark".to_owned()),
      reduced_motion: Some("reduce".to_owned()),
      ..EmulationPatch::default()
    };
    let resolved = resolve_patch(&patch).unwrap();
    assert_eq!(resolved.device.as_deref(), Some("iPhone 15"));
    assert_eq!(
      resolved.viewport,
      Some(ViewportSize {
        width: 400,
        height: 800
      })
    );
    assert!(resolved.user_agent.as_deref().unwrap().contains("iPhone"));
    assert_eq!(resolved.is_mobile, Some(true));
    assert_eq!(resolved.has_touch, Some(true));
    assert_eq!(resolved.color_scheme, MediaOverride::Set("dark".to_owned()));
    assert_eq!(resolved.reduced_motion, MediaOverride::Set("reduce".to_owned()));
  }

  #[test]
  fn rejects_unknown_device_and_invalid_values() {
    assert!(
      resolve_patch(&EmulationPatch {
        device: Some("NoSuchPhone 99".to_owned()),
        ..EmulationPatch::default()
      })
      .is_err()
    );

    assert!(
      resolve_patch(&EmulationPatch {
        color_scheme: Some("sepia".to_owned()),
        ..EmulationPatch::default()
      })
      .is_err()
    );

    assert!(
      resolve_patch(&EmulationPatch {
        reduced_motion: Some("fast".to_owned()),
        ..EmulationPatch::default()
      })
      .is_err()
    );

    assert!(
      resolve_patch(&EmulationPatch {
        geolocation: Some(GeolocationPatch {
          latitude: 95.0,
          longitude: 0.0,
          accuracy: None,
        }),
        ..EmulationPatch::default()
      })
      .is_err()
    );

    assert!(
      resolve_patch(&EmulationPatch {
        viewport: Some(ViewportSize { width: 0, height: 720 }),
        ..EmulationPatch::default()
      })
      .is_err()
    );
  }

  #[test]
  fn capability_classification_reports_unsupported_fields_per_engine() {
    let resolved = resolve_patch(&EmulationPatch {
      device: Some("iPhone 15".to_owned()),
      locale: Some("de-DE".to_owned()),
      timezone: Some("Europe/Berlin".to_owned()),
      color_scheme: Some("dark".to_owned()),
      ..EmulationPatch::default()
    })
    .unwrap();

    // Chromium supports everything in this patch.
    assert_eq!(
      unsupported_fields(BackendKind::Chromium, &resolved),
      Vec::<String>::new()
    );

    // Firefox BiDi reports isMobile and hasTouch as unsupported while allowing locale/timezone/colorScheme.
    assert_eq!(
      unsupported_fields(BackendKind::Firefox, &resolved),
      vec!["isMobile", "hasTouch"]
    );
    assert!(
      BackendKind::Firefox.supports(Capability::Locale)
        && BackendKind::Firefox.supports(Capability::Timezone)
        && BackendKind::Firefox.supports(Capability::Media)
    );

    // WebKit reports mid-session locale as unsupported while allowing mobile/touch/media.
    assert_eq!(unsupported_fields(BackendKind::WebKit, &resolved), vec!["locale"]);
    assert!(
      BackendKind::WebKit.supports(Capability::IsMobile)
        && BackendKind::WebKit.supports(Capability::HasTouch)
        && BackendKind::WebKit.supports(Capability::Media)
    );
  }

  #[test]
  fn merge_applied_into_bag_updates_only_applied_fields() {
    let resolved = resolve_patch(&EmulationPatch {
      viewport: Some(ViewportSize {
        width: 1024,
        height: 768,
      }),
      color_scheme: Some("dark".to_owned()),
      locale: Some("ja-JP".to_owned()),
      has_touch: Some(true),
      ..EmulationPatch::default()
    })
    .unwrap();

    let mut bag = BrowserContextOptions::default();
    let applied = vec!["viewport".to_owned(), "colorScheme".to_owned()];
    merge_applied_into_bag(&mut bag, &resolved, &applied);

    assert_eq!(
      bag.viewport,
      ViewportOption::Size {
        width: 1024,
        height: 768
      }
    );
    assert_eq!(bag.color_scheme, MediaOverride::Set("dark".to_owned()));
    // Unapplied fields must not pollute the bag.
    assert!(bag.locale.is_none());
    assert!(bag.has_touch.is_none());
  }
}
