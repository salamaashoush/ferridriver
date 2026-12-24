use ferridriver_webdriver_proto::window::SetWindowRect;

use super::page::WebDriverPage;
use crate::error::{FerriError, Result};
use crate::options::{BrowserContextOptions, ViewportConfig, ViewportOption};

impl WebDriverPage {
  /// # Errors
  ///
  /// Returns `FerriError::Unsupported` for an option Classic `WebDriver` cannot change on an existing
  /// session (such as `locale`, `geolocation` or `userAgent`), for an `ignore_https_errors` that
  /// differs from the negotiated `acceptInsecureCerts`, and for device emulation on mobile Safari.
  /// Otherwise forwards the error from `emulate_viewport`.
  pub async fn apply_context_options(&self, opts: &BrowserContextOptions) -> Result<()> {
    for (requested, name) in [
      (opts.bypass_csp.is_some(), "bypassCSP"),
      (opts.extra_http_headers.is_some(), "extraHTTPHeaders"),
      (opts.geolocation.is_some(), "geolocation"),
      (opts.http_credentials.is_some(), "httpCredentials"),
      (opts.java_script_enabled.is_some(), "javaScriptEnabled"),
      (opts.locale.is_some(), "locale"),
      (opts.offline.is_some(), "offline"),
      (opts.permissions.is_some(), "permissions"),
      (opts.proxy.is_some(), "proxy"),
      (opts.screen.is_some(), "screen"),
      (opts.service_workers.is_some(), "serviceWorkers"),
      (opts.timezone_id.is_some(), "timezoneId"),
      (opts.user_agent.is_some(), "userAgent"),
    ] {
      if requested {
        return Err(FerriError::unsupported(format!(
          "Classic WebDriver cannot change {name} on an existing session"
        )));
      }
    }
    if let Some(ignore) = opts.ignore_https_errors
      && self.capabilities["acceptInsecureCerts"].as_bool() != Some(ignore)
    {
      return Err(FerriError::unsupported(
        "acceptInsecureCerts must be negotiated when creating a WebDriver session",
      ));
    }
    if let Some(viewport) = opts.resolved_viewport() {
      if !self.supports_window_resize() && matches!(opts.viewport, ViewportOption::Default) {
        if opts.device_scale_factor.is_some() || opts.is_mobile.is_some() || opts.has_touch.is_some() {
          return Err(FerriError::unsupported(
            "A mobile Safari session uses its device's native viewport and input capabilities",
          ));
        }
      } else {
        self.emulate_viewport(&viewport).await?;
      }
    }
    Ok(())
  }

  /// The size of the page area, which is all there is to a viewport here.
  pub(crate) async fn viewport_config(&self) -> Result<ViewportConfig> {
    let page: PageArea = self
      .ask("return {width:innerWidth,height:innerHeight};", vec![])
      .await?;
    Ok(ViewportConfig {
      width: page.width,
      height: page.height,
      ..ViewportConfig::default()
    })
  }

  /// # Errors
  ///
  /// Returns `FerriError::Unsupported` when the viewport asks for mobile, touch, landscape or a
  /// device scale factor other than 1, or the session cannot resize windows, and an error when
  /// reading the window chrome size or the `WebDriver` `POST /session/{id}/window/rect` command
  /// fails.
  pub async fn emulate_viewport(&self, viewport: &ViewportConfig) -> Result<()> {
    if viewport.is_mobile
      || viewport.has_touch
      || (viewport.device_scale_factor - 1.0).abs() > f64::EPSILON
      || viewport.is_landscape
    {
      return Err(FerriError::unsupported(
        "Classic WebDriver can resize desktop windows but cannot emulate a device or change pixel density",
      ));
    }
    if !self.supports_window_resize() {
      return Err(FerriError::unsupported(
        "This WebDriver session does not support changing the device's window size",
      ));
    }
    let chrome: Chrome = self
      .ask(
        "return {width:outerWidth-innerWidth,height:outerHeight-innerHeight};",
        vec![],
      )
      .await?;
    self
      .send(&SetWindowRect {
        width: viewport.width + chrome.width,
        height: viewport.height + chrome.height,
      })
      .await
      .map(|_| ())
  }
}

#[derive(serde::Deserialize)]
struct PageArea {
  width: i64,
  height: i64,
}

/// What a window has around its page.
#[derive(serde::Deserialize)]
struct Chrome {
  width: i64,
  height: i64,
}
