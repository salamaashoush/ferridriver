//! What a page emulates, as the commands that have it do so.

use ferridriver_cdp_proto::browser::PermissionType;
use ferridriver_cdp_proto::emulation::{
  MediaFeature, ScreenOrientation, ScreenOrientationType, SetDeviceMetricsOverride, SetEmulatedMedia,
  SetFocusEmulationEnabled, SetTouchEmulationEnabled,
};

use ferridriver_cdp_proto::target::SetAutoAttach;

use crate::backend::media::{MediaEmulation, MediaFeatures};
use crate::error::Result;
use crate::options::{EmulateMediaOptions, MediaOverride, ViewportConfig, ViewportSize};

/// `navigator.maxTouchPoints` as Playwright has it. Chrome leaves it at 0
/// on some channels when it is not told.
pub(super) const TOUCH: SetTouchEmulationEnabled = SetTouchEmulationEnabled {
  enabled: true,
  max_touch_points: Some(5),
};

/// Every target the browser opens is attached to at once, on a session of
/// its own, and waits until it is told to run.
pub(super) const AUTO_ATTACH: SetAutoAttach = SetAutoAttach {
  auto_attach: true,
  wait_for_debugger_on_start: true,
  flatten: Some(true),
  filter: None,
};

/// Keeps the page believing it is focused for its whole life, as
/// Playwright's `crPage._initialize` does.
pub(super) const FOCUSED: SetFocusEmulationEnabled = SetFocusEmulationEnabled { enabled: true };

/// The metrics of a page of `config`, after Playwright's `_metricsOverride`
/// in `crPage.ts`.
pub(super) fn metrics(config: &ViewportConfig, screen: Option<ViewportSize>) -> SetDeviceMetricsOverride {
  let is_portrait = config.is_mobile && !config.is_landscape && config.width <= config.height;
  let screen_orientation = ScreenOrientation {
    r#type: if is_portrait {
      ScreenOrientationType::PortraitPrimary
    } else {
      ScreenOrientationType::LandscapePrimary
    },
    angle: if config.is_mobile && !is_portrait { 90 } else { 0 },
  };
  // `window.screen` reports the context's `screen` when it has one and
  // the viewport otherwise — Playwright ships both in ONE
  // `setDeviceMetricsOverride` (`chromium/crPage.ts::_updateViewport`),
  // which is why the screen cannot be a command of its own: a second
  // override would replace the width, height, scale factor and mobile
  // flag this one just set.
  let screen = screen.unwrap_or(ViewportSize {
    width: config.width,
    height: config.height,
  });
  SetDeviceMetricsOverride {
    width: config.width,
    height: config.height,
    device_scale_factor: config.device_scale_factor,
    mobile: config.is_mobile,
    screen_width: Some(screen.width),
    screen_height: Some(screen.height),
    screen_orientation: Some(screen_orientation),
    ..SetDeviceMetricsOverride::default()
  }
}

/// The media a page is told it is shown on.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Media {
  media: String,
  features: Vec<MediaFeature>,
}

impl Media {
  /// `Emulation.setEmulatedMedia` replaces the emulation state per call.
  /// Chrome treats a feature listed with an empty value as *still
  /// overridden*, so one is cleared by leaving it out: always including all
  /// four, as Playwright does, breaks `page.emulateMedia({ colorScheme: null })`.
  /// `media` clears with an empty string.
  pub(super) fn of(options: &EmulateMediaOptions) -> Self {
    let features = [
      ("prefers-color-scheme", &options.color_scheme),
      ("prefers-reduced-motion", &options.reduced_motion),
      ("forced-colors", &options.forced_colors),
      ("prefers-contrast", &options.contrast),
    ];
    Self {
      media: match &options.media {
        MediaOverride::Set(media) => media.clone(),
        MediaOverride::Disabled | MediaOverride::Unchanged => String::new(),
      },
      features: features
        .into_iter()
        .filter_map(|(name, told)| match told {
          MediaOverride::Set(value) => Some(MediaFeature {
            name: name.to_string(),
            value: value.clone(),
          }),
          MediaOverride::Disabled | MediaOverride::Unchanged => None,
        })
        .collect(),
    }
  }

  pub(super) fn command(&self) -> SetEmulatedMedia<'_> {
    SetEmulatedMedia {
      media: Some(&self.media),
      features: Some(&self.features),
    }
  }
}

impl Default for Media {
  /// What a page nobody told anything is shown on. It goes with the other
  /// commands of a new page, so applying the options of its context costs no
  /// round trip of its own.
  fn default() -> Self {
    let (options, _) = MediaEmulation::default().effective(MediaFeatures::ALL);
    Self::of(&options)
  }
}

/// The permissions Chromium has for Playwright's, after
/// `crBrowser.ts::doGrantPermissions`. `legacy` is what Playwright retries
/// with for a browser that predates the newer local-network names.
pub(super) fn permissions(permissions: &[String], legacy: bool) -> Result<Vec<PermissionType>> {
  use PermissionType as P;
  let mut out = Vec::with_capacity(permissions.len());
  for permission in permissions {
    let mapped: &[P] = match permission.as_str() {
      "geolocation" => &[P::Geolocation],
      "midi" => &[P::Midi],
      "notifications" => &[P::Notifications],
      "camera" => &[P::VideoCapture],
      "microphone" => &[P::AudioCapture],
      "background-sync" => &[P::BackgroundSync],
      "ambient-light-sensor" | "accelerometer" | "gyroscope" | "magnetometer" => &[P::Sensors],
      "clipboard-read" => &[P::ClipboardReadWrite],
      "clipboard-write" => &[P::ClipboardSanitizedWrite],
      "payment-handler" => &[P::PaymentHandler],
      "midi-sysex" => &[P::MidiSysex],
      "storage-access" => &[P::StorageAccess],
      "local-fonts" => &[P::LocalFonts],
      "local-network-access" if legacy => &[P::LocalNetworkAccess],
      "local-network-access" => &[P::LocalNetworkAccess, P::LocalNetwork, P::LoopbackNetwork],
      "screen-wake-lock" => &[P::WakeLockScreen],
      other => return Err(crate::permissions::unknown(other)),
    };
    out.extend_from_slice(mapped);
  }
  Ok(out)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn permissions_have_the_names_of_the_protocol() {
    let named = |names: &[&str], legacy| {
      let names: Vec<String> = names.iter().map(|name| (*name).to_string()).collect();
      permissions(&names, legacy)
    };
    assert_eq!(
      named(&["camera", "clipboard-read", "gyroscope"], false).unwrap(),
      [
        PermissionType::VideoCapture,
        PermissionType::ClipboardReadWrite,
        PermissionType::Sensors
      ]
    );
    assert_eq!(
      named(&["local-network-access"], false).unwrap(),
      [
        PermissionType::LocalNetworkAccess,
        PermissionType::LocalNetwork,
        PermissionType::LoopbackNetwork
      ]
    );
    assert_eq!(
      named(&["local-network-access"], true).unwrap(),
      [PermissionType::LocalNetworkAccess]
    );
    let refused = named(&["teleport"], false).unwrap_err();
    assert!(refused.to_string().contains("Unknown permission: teleport"));
  }

  #[test]
  fn a_page_nobody_told_anything_is_light_and_moves() {
    assert_eq!(
      serde_json::to_value(Media::default().command()).unwrap(),
      serde_json::json!({
        "media": "",
        "features": [
          { "name": "prefers-color-scheme", "value": "light" },
          { "name": "prefers-reduced-motion", "value": "no-preference" },
          { "name": "forced-colors", "value": "none" },
          { "name": "prefers-contrast", "value": "no-preference" },
        ],
      })
    );
  }

  #[test]
  fn only_a_phone_held_upright_is_in_portrait() {
    let told = |is_mobile, width, height| {
      let config = ViewportConfig {
        width,
        height,
        is_mobile,
        ..ViewportConfig::default()
      };
      metrics(&config, None)
        .screen_orientation
        .map(|told| (told.r#type, told.angle))
    };
    assert_eq!(told(true, 390, 844), Some((ScreenOrientationType::PortraitPrimary, 0)));
    assert_eq!(
      told(true, 844, 390),
      Some((ScreenOrientationType::LandscapePrimary, 90))
    );
    assert_eq!(
      told(false, 390, 844),
      Some((ScreenOrientationType::LandscapePrimary, 0))
    );
  }
}
