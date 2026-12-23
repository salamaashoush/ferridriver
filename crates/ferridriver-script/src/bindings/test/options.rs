//! Playwright's built-in option fixtures (`PlaywrightTestOptions`): what a
//! test may name as an argument, and what `test.extend` may override.

use rquickjs::object::Accessor;
use rquickjs::{Ctx, Object};

use super::step::se;
use crate::error::ScriptError;

/// Every built-in option a context is made from.
pub const CONTEXT_OPTIONS: &[&str] = &[
  "acceptDownloads",
  "actionTimeout",
  "baseURL",
  "bypassCSP",
  "clientCertificates",
  "colorScheme",
  "contrast",
  "deviceScaleFactor",
  "extraHTTPHeaders",
  "forcedColors",
  "geolocation",
  "hasTouch",
  "httpCredentials",
  "ignoreHTTPSErrors",
  "isMobile",
  "javaScriptEnabled",
  "locale",
  "locateOnlyVisible",
  "navigationTimeout",
  "offline",
  "permissions",
  "proxy",
  "reducedMotion",
  "screen",
  "serviceWorkers",
  "storageState",
  "strictSelectors",
  "testIdAttribute",
  "timezoneId",
  "userAgent",
  "viewport",
];

/// Options of the worker and its browser, which a test only reads.
const READ_OPTIONS: &[&str] = &[
  "channel",
  "connectOptions",
  "contextOptions",
  "defaultBrowserType",
  "launchOptions",
  "screenshot",
  "trace",
  "video",
];

/// Set on the fixtures object from fields of their own.
const SET_ELSEWHERE: &[&str] = &["baseURL", "hasTouch", "isMobile"];

/// What Playwright's fixture is when neither the config nor `test.use` says.
fn default_of(name: &str) -> Option<serde_json::Value> {
  Some(match name {
    "acceptDownloads" | "javaScriptEnabled" => true.into(),
    "actionTimeout" | "navigationTimeout" => 0.into(),
    "contextOptions" | "launchOptions" => serde_json::json!({}),
    "defaultBrowserType" => "chromium".into(),
    "screenshot" | "trace" | "video" => "off".into(),
    "testIdAttribute" => "data-testid".into(),
    "bypassCSP" | "ignoreHTTPSErrors" | "locateOnlyVisible" | "offline" | "strictSelectors" => false.into(),
    "colorScheme" => "light".into(),
    "locale" => "en-US".into(),
    "serviceWorkers" => "allow".into(),
    "viewport" => serde_json::json!({ "width": 1280, "height": 720 }),
    _ => return None,
  })
}

/// Put every option on a fixtures object as `use_options` has it.
pub(crate) fn set_use_options<'js>(
  ctx: &Ctx<'js>,
  obj: &Object<'js>,
  use_options: &serde_json::Value,
) -> Result<(), ScriptError> {
  obj
    .prop(
      "playwright",
      Accessor::new_get(|ctx: Ctx<'js>| crate::bindings::native_modules::playwright_library(&ctx))
        .enumerable()
        .configurable(),
    )
    .map_err(se)?;
  let options = CONTEXT_OPTIONS.iter().filter(|name| !SET_ELSEWHERE.contains(name));
  for name in options.chain(READ_OPTIONS) {
    let written = use_options.get(name);
    // `viewport: null` is a setting; elsewhere the config writes null for unset.
    let value = match written {
      Some(serde_json::Value::Null) if *name != "viewport" => default_of(name),
      Some(value) => Some(value.clone()),
      None => default_of(name),
    };
    match value {
      Some(value) => {
        let value = crate::bindings::convert::json_to_js(ctx, &value).map_err(se)?;
        obj.set(*name, value).map_err(se)?;
      },
      None => obj.set(*name, rquickjs::Undefined).map_err(se)?,
    }
  }
  Ok(())
}
