//! Playwright's permission names, as each engine's protocol spells them
//! (`wkPage.ts::_grantPermissions`, `bidiBrowser.ts::doGrantPermissions`).
//! Chromium's are the backend's own, by the type its protocol has.

use ferridriver_error::{FerriError, Result};

/// What is said of a permission an engine cannot grant.
#[must_use]
pub fn unknown(permission: &str) -> FerriError {
  FerriError::invalid_argument("permissions", format!("Unknown permission: {permission}"))
}

/// `Emulation.grantPermissions` names for Playwright's `WebKit` build.
/// # Errors
///
/// Returns an error if any permission name is unknown or invalid for `WebKit`.
pub fn webkit(permissions: &[String]) -> Result<Vec<&'static str>> {
  permissions
    .iter()
    .map(|permission| match permission.as_str() {
      "geolocation" => Ok("geolocation"),
      "notifications" => Ok("notifications"),
      "clipboard-read" => Ok("clipboard-read"),
      "screen-wake-lock" => Ok("screen-wake-lock"),
      "camera" => Ok("camera"),
      "microphone" => Ok("microphone"),
      other => Err(unknown(other)),
    })
    .collect()
}

/// The names Playwright's Firefox build has for permissions, after
/// `ffBrowser.ts::doGrantPermissions`.
///
/// # Errors
///
/// A permission this engine cannot grant.
pub fn juggler(permissions: &[String]) -> Result<Vec<String>> {
  let mut out = Vec::with_capacity(permissions.len());
  for permission in permissions {
    let mapped: &[&str] = match permission.as_str() {
      "geolocation" => &["geo"],
      "persistent-storage" => &["persistent-storage"],
      "push" => &["push"],
      "notifications" => &["desktop-notification"],
      "screen-wake-lock" => &["screen-wake-lock"],
      "local-network-access" => &["local-network", "loopback-network"],
      other => return Err(unknown(other)),
    };
    out.extend(mapped.iter().map(ToString::to_string));
  }
  Ok(out)
}

/// W3C permission names for `permissions.setPermission`: Playwright's,
/// except the one that names two descriptors.
#[must_use]
pub fn bidi(permissions: &[String]) -> Vec<String> {
  permissions
    .iter()
    .flat_map(|permission| match permission.as_str() {
      "local-network-access" => vec!["local-network".to_string(), "loopback-network".to_string()],
      other => vec![other.to_string()],
    })
    .collect()
}

/// The origin a grant for `url` applies to, as `new URL(url).origin`.
///
/// # Errors
///
/// An unparseable URL.
pub fn origin_of(url: &str) -> Result<String> {
  url::Url::parse(url)
    .map(|url| url.origin().ascii_serialization())
    .map_err(|error| FerriError::invalid_argument("origin", format!("{url}: {error}")))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
  }

  #[test]
  fn each_engine_spells_the_permissions_its_own_way() {
    assert_eq!(
      webkit(&names(&["camera", "geolocation"])).unwrap(),
      ["camera", "geolocation"]
    );
    assert_eq!(
      bidi(&names(&["local-network-access", "geolocation"])),
      ["local-network", "loopback-network", "geolocation"]
    );
  }

  #[test]
  fn an_unknown_permission_is_refused_by_name() {
    assert!(
      webkit(&names(&["teleport"]))
        .unwrap_err()
        .to_string()
        .contains("Unknown permission: teleport")
    );
    assert!(webkit(&names(&["midi"])).is_err(), "WebKit grants fewer than Chromium");
  }

  #[test]
  fn an_origin_drops_the_path() {
    assert_eq!(
      origin_of("https://example.com:8443/a?b").unwrap(),
      "https://example.com:8443"
    );
    assert!(origin_of("not a url").is_err());
  }
}
