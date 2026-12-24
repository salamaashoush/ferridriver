//! Mid-session runtime emulation (`emulation.set`).
//!
//! Applies partial emulation patches (device presets, viewport, screen, DPR,
//! touch/mobile flags, color scheme, reduced motion, locale, timezone,
//! geolocation, user agent, extra HTTP headers) to open pages and persists
//! context-wide updates so newly opened tabs inherit them.
//!
//! What an engine cannot do is known to core alone, which refuses it with
//! [`FerriError::Unsupported`]. Such an override is reported in
//! [`EmulationResult::unsupported`] instead of failing the session or holding
//! back the remaining overrides.

use std::sync::Arc;

use ferridriver::options::{
  BrowserContextOptions, EmulateMediaOptions, Geolocation, MediaOverride, ScreenSize, ViewportOption,
};
use ferridriver::{Browser, FerriError, Page};
use rustc_hash::FxHashMap;

use crate::browser_dispatch::page_with_target_id;
use crate::drive::{Outcome, key, open_pages, page, parse};
use crate::protocol::{EmulationPatch, EmulationResult, GeolocationPatch, ScreenPatch, ViewportSize};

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

impl ResolvedPatch {
  /// The overrides this patch asks for, by the names a result reports.
  fn fields(&self) -> Vec<&'static str> {
    [
      ("viewport", self.viewport.is_some()),
      ("screen", self.screen.is_some()),
      ("deviceScaleFactor", self.device_scale_factor.is_some()),
      ("isMobile", self.is_mobile.is_some()),
      ("hasTouch", self.has_touch.is_some()),
      ("userAgent", self.user_agent.is_some()),
      ("colorScheme", self.color_scheme.is_specified()),
      ("reducedMotion", self.reduced_motion.is_specified()),
      ("locale", self.locale.is_some()),
      ("timezone", self.timezone.is_some()),
      ("geolocation", self.geolocation.is_some()),
      ("clearGeolocation", self.clear_geolocation),
      ("extraHttpHeaders", self.extra_http_headers.is_some()),
    ]
    .into_iter()
    .filter_map(|(name, asked)| asked.then_some(name))
    .collect()
  }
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

  let before = browser
    .state()
    .read()
    .await
    .get_context_options(&composite_key)
    .unwrap_or_default();
  let mut options = before.clone();
  let mut result = EmulationResult::default();

  let asked = resolved.fields();
  let together = with_fields(&options, &resolved, &asked);
  if apply(&target_pages, &together, &resolved, &asked).await.is_ok() {
    options = together;
    result.applied = asked.into_iter().map(str::to_owned).collect();
  } else {
    // Something was refused, and one at a time tells which.
    for field in asked {
      let next = with_fields(&options, &resolved, &[field]);
      match apply(&target_pages, &next, &resolved, &[field]).await {
        Ok(()) => {
          options = next;
          result.applied.push(field.to_owned());
        },
        Err(FerriError::Unsupported(reason)) => {
          tracing::debug!(field, reason, "emulation override is not supported here");
          result.unsupported.push(field.to_owned());
        },
        Err(error) => return Err(format!("applying {field} emulation: {error}")),
      }
    }
  }

  if resolved.device.is_some() && !result.applied.is_empty() {
    result.applied.insert(0, "device".to_owned());
  }

  // Applying options to a page records some of them for its context, which
  // an override of one page is not.
  let kept = if patch.page.is_none() { options } else { before };
  browser.state().read().await.set_context_options(&composite_key, kept);

  Ok(result)
}

/// Bring `pages` to `options`, which has `fields` of `resolved` in it. The
/// context's whole bag is applied each time: a backend takes an option left
/// out as one to put back.
async fn apply(
  pages: &[Arc<Page>],
  options: &BrowserContextOptions,
  resolved: &ResolvedPatch,
  fields: &[&str],
) -> ferridriver::Result<()> {
  let has = |name: &str| fields.contains(&name);
  let sized = ["viewport", "screen", "deviceScaleFactor", "isMobile", "hasTouch"]
    .into_iter()
    .any(has);
  for page in pages {
    let mut options = options.clone();
    if !sized {
      options.viewport = ViewportOption::Null;
    } else if !has("viewport")
      && let Some((width, height)) = page.viewport_size()
    {
      options.viewport = ViewportOption::Size { width, height };
    }
    if options.viewport == ViewportOption::Null {
      Box::pin(page.inner().apply_context_options(&options)).await?;
    } else {
      page.apply_context_options(&options).await?;
    }
    if has("clearGeolocation") {
      page.inner().set_geolocation(None).await?;
    }
    // Over the context's media, so that an `emulateMedia` the page has
    // called before does not outlive the override.
    let mut media = EmulateMediaOptions::default();
    if has("colorScheme") {
      media.color_scheme = resolved.color_scheme.clone();
    }
    if has("reducedMotion") {
      media.reduced_motion = resolved.reduced_motion.clone();
    }
    if !media.is_empty() {
      page.inner().emulate_media(&media).await?;
    }
  }
  Ok(())
}

/// `options` with `fields` of `resolved` set.
fn with_fields(options: &BrowserContextOptions, resolved: &ResolvedPatch, fields: &[&str]) -> BrowserContextOptions {
  let mut options = options.clone();
  for field in fields {
    match *field {
      "viewport" => {
        if let Some(size) = resolved.viewport {
          options.viewport = ViewportOption::Size {
            width: i64::from(size.width),
            height: i64::from(size.height),
          };
        }
      },
      "screen" => options.screen = resolved.screen,
      "deviceScaleFactor" => options.device_scale_factor = resolved.device_scale_factor,
      "isMobile" => options.is_mobile = resolved.is_mobile,
      "hasTouch" => options.has_touch = resolved.has_touch,
      "userAgent" => options.user_agent.clone_from(&resolved.user_agent),
      "colorScheme" => options.color_scheme = resolved.color_scheme.clone(),
      "reducedMotion" => options.reduced_motion = resolved.reduced_motion.clone(),
      "locale" => options.locale.clone_from(&resolved.locale),
      "timezone" => options.timezone_id.clone_from(&resolved.timezone),
      "geolocation" => {
        options.geolocation = resolved.geolocation;
        let granted = options.permissions.get_or_insert_default();
        if !granted.iter().any(|name| name == "geolocation") {
          granted.push("geolocation".to_owned());
        }
      },
      "clearGeolocation" => options.geolocation = None,
      "extraHttpHeaders" => options.extra_http_headers.clone_from(&resolved.extra_http_headers),
      _ => {},
    }
  }
  options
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
  fn only_the_fields_named_are_set() {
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

    assert_eq!(resolved.fields(), ["viewport", "hasTouch", "colorScheme", "locale"]);
    let bag = with_fields(
      &BrowserContextOptions::default(),
      &resolved,
      &["viewport", "colorScheme"],
    );

    assert_eq!(
      bag.viewport,
      ViewportOption::Size {
        width: 1024,
        height: 768
      }
    );
    assert_eq!(bag.color_scheme, MediaOverride::Set("dark".to_owned()));
    assert!(bag.locale.is_none());
    assert!(bag.has_touch.is_none());
  }
}
