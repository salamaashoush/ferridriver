//! `AnyElement` — zero-cost enum dispatch across all browser backends.

use crate::error::Result;

use super::cdp;
#[cfg(feature = "firefox")]
use super::juggler;
#[cfg(feature = "webkit")]
use super::webkit;
#[cfg(feature = "webdriver")]
use super::{bidi, webdriver};

/// Element handle — enum dispatch across backends.
pub enum AnyElement {
  Cdp(cdp::CdpElement),
  #[cfg(feature = "webkit")]
  WebKit(webkit::WebKitElement),
  #[cfg(feature = "firefox")]
  Juggler(juggler::JugglerElement),
  #[cfg(feature = "webdriver")]
  Bidi(bidi::BidiElement),
  #[cfg(feature = "webdriver")]
  WebDriver(webdriver::element::WebDriverElement),
}

macro_rules! element_dispatch {
  ($self:expr, $method:ident ( $($arg:expr),* $(,)? )) => {
    match $self {
      AnyElement::Cdp(e) => e.$method($($arg),*).await,
      #[cfg(feature = "webkit")]
      AnyElement::WebKit(e) => e.$method($($arg),*).await,
      #[cfg(feature = "firefox")]
      AnyElement::Juggler(e) => e.$method($($arg),*).await,
      #[cfg(feature = "webdriver")]
      AnyElement::Bidi(e) => e.$method($($arg),*).await,
      #[cfg(feature = "webdriver")]
      AnyElement::WebDriver(e) => e.$method($($arg),*).await,
    }
  };
}

impl AnyElement {
  /// # Errors
  ///
  /// Forwards the error of the active backend's `click`.
  pub async fn click(&self) -> Result<()> {
    element_dispatch!(self, click())
  }

  /// # Errors
  ///
  /// Forwards the error of the active backend's `dblclick`.
  pub async fn dblclick(&self) -> Result<()> {
    element_dispatch!(self, dblclick())
  }

  /// # Errors
  ///
  /// Forwards the error of the active backend's `hover`.
  pub async fn hover(&self) -> Result<()> {
    element_dispatch!(self, hover())
  }

  /// # Errors
  ///
  /// Forwards the error of the active backend's `type_str`.
  pub async fn type_str(&self, text: &str) -> Result<()> {
    element_dispatch!(self, type_str(text))
  }

  /// # Errors
  ///
  /// Forwards the error of the active backend's `call_js_fn`.
  pub async fn call_js_fn(&self, function: &str) -> Result<()> {
    element_dispatch!(self, call_js_fn(function))
  }

  /// # Errors
  ///
  /// Forwards the error of the active backend's `call_js_fn_value`.
  pub async fn call_js_fn_value(&self, function: &str) -> Result<Option<serde_json::Value>> {
    element_dispatch!(self, call_js_fn_value(function))
  }

  /// # Errors
  ///
  /// Forwards the error of the active backend's `scroll_into_view`.
  pub async fn scroll_into_view(&self) -> Result<()> {
    element_dispatch!(self, scroll_into_view())
  }
}
