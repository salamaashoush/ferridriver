//! What a page is told of settings its context has, and the few it has of
//! its own.

use serde_json::Value;

use super::context::{headers, size};
use super::element::JugglerElement;
use super::page::{JugglerPage, Remote};
use super::protocol::browser::{ColorScheme, Contrast, ForcedColors, ReducedMotion};
use super::protocol::network::SetExtraHTTPHeaders;
use super::protocol::page::{SetEmulatedMedia, SetEmulatedMediaType, SetViewportSize};
use crate::backend::{AnyElement, CookieData};
use crate::error::Result;
use crate::options::{BrowserContextOptions, EmulateMediaOptions, HttpCredentials, MediaOverride, ViewportConfig};

/// The value a field is set to, and nothing for one that has no override.
fn set<T>(field: &MediaOverride, named: impl Fn(&str) -> T) -> Option<T> {
  match field {
    MediaOverride::Set(value) => Some(named(value)),
    MediaOverride::Disabled | MediaOverride::Unchanged => None,
  }
}

impl JugglerPage {
  /// # Errors
  /// When the browser refuses a setting.
  pub async fn apply_context_options(&self, options: &BrowserContextOptions) -> Result<()> {
    if let Some(accept) = options.accept_downloads {
      self.download_manager.set_accept_downloads(accept);
    }
    self.context.apply(options).await
  }

  pub(crate) async fn set_geolocation(&self, position: Option<crate::options::Geolocation>) -> Result<()> {
    self.context.set_geolocation(position).await
  }

  fn own_viewport(&self) -> std::sync::MutexGuard<'_, Option<ViewportConfig>> {
    self.viewport.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  /// The viewport the page was last given, itself or with its context.
  pub(crate) fn viewport_config(&self) -> Option<ViewportConfig> {
    self.own_viewport().clone().or_else(|| self.context.viewport())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn emulate_viewport(&self, viewport: &ViewportConfig) -> Result<()> {
    // Not only a command saved: the blank document a phone's page starts
    // with is laid out wider than asked, and the answer would wait for it.
    if self.own_viewport().is_none() && self.context.viewport().as_ref() == Some(viewport) {
      return Ok(());
    }
    *self.own_viewport() = Some(viewport.clone());
    self
      .send(&SetViewportSize {
        viewport_size: Some(size(viewport.width, viewport.height)),
        device_scale_factor: Some(viewport.device_scale_factor),
        screen_size: None,
        is_mobile: Some(viewport.is_mobile),
      })
      .await?;
    Ok(())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn emulate_media(&self, media: &EmulateMediaOptions) -> Result<()> {
    self
      .send(&SetEmulatedMedia {
        r#type: Some(match &media.media {
          MediaOverride::Set(medium) if medium == "print" => SetEmulatedMediaType::Print,
          MediaOverride::Set(medium) if medium == "screen" => SetEmulatedMediaType::Screen,
          _ => SetEmulatedMediaType::Unset,
        }),
        color_scheme: set(&media.color_scheme, |value| match value {
          "light" => ColorScheme::Light,
          "dark" => ColorScheme::Dark,
          _ => ColorScheme::NoPreference,
        }),
        reduced_motion: set(&media.reduced_motion, |value| match value {
          "reduce" => ReducedMotion::Reduce,
          _ => ReducedMotion::NoPreference,
        }),
        forced_colors: set(&media.forced_colors, |value| match value {
          "active" => ForcedColors::Active,
          _ => ForcedColors::None,
        }),
        contrast: set(&media.contrast, |value| match value {
          "more" => Contrast::More,
          "less" => Contrast::Less,
          "custom" => Contrast::Custom,
          _ => Contrast::NoPreference,
        }),
      })
      .await?;
    Ok(())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn set_extra_http_headers(&self, extra: &rustc_hash::FxHashMap<String, String>) -> Result<()> {
    self
      .send(&SetExtraHTTPHeaders {
        headers: &headers(extra),
      })
      .await?;
    Ok(())
  }

  /// # Errors
  /// When the context is gone.
  pub async fn set_http_credentials(&self, credentials: Option<Vec<HttpCredentials>>) -> Result<()> {
    self.context.set_http_credentials(credentials.as_deref()).await
  }

  /// # Errors
  /// When the context is gone.
  pub async fn reset_permissions(&self) -> Result<()> {
    self.context.reset_permissions().await
  }

  /// # Errors
  /// When the context is gone.
  pub async fn get_cookies(&self) -> Result<Vec<CookieData>> {
    self.context.cookies().await
  }

  /// # Errors
  /// When the browser refuses the cookie.
  pub async fn set_cookie(&self, cookie: CookieData) -> Result<()> {
    self.context.set_cookies(&[cookie]).await
  }

  /// # Errors
  /// When the context is gone.
  pub async fn delete_cookie(&self, name: &str, domain: Option<&str>) -> Result<()> {
    self.context.delete_cookie(name, domain).await
  }

  /// # Errors
  /// When the context is gone.
  pub async fn clear_cookies(&self) -> Result<()> {
    self.context.clear_cookies().await
  }

  /// The element the accessibility tree numbered `node`.
  ///
  /// # Errors
  /// When it is gone.
  pub async fn resolve_backend_node(&self, node: i64, _reference: &str) -> Result<AnyElement> {
    let element = self.find_element(&format!("[data-fdref='{node}']")).await?;
    Ok(AnyElement::Juggler(JugglerElement::new(self.clone(), element)))
  }

  /// Mark the element that holds the frame `child` for the snapshots of a
  /// trace.
  ///
  /// # Errors
  /// When the frame is gone.
  pub async fn mark_snapshot_iframe(&self, child: &str, parent: &str, streamer: &str) -> Result<()> {
    let holder: Remote = self.frame_element(child, parent).await?;
    let mark = format!(
      "function(element) {{ const s = window[{}]; if (s) s.markIframe(element, {}); }}",
      Value::from(streamer),
      Value::from(child)
    );
    let marked = self.call_on(&holder, &mark).await;
    self.release(&holder).await?;
    marked.map(|_| ())
  }
}
