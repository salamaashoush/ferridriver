//! What a feature holds a page in for a while: another viewport, or the hovered look of what the
//! pointer is over.

use super::AnyPage;
use super::cdp::HoverHold;
use crate::error::Result;

/// Elements kept hovered until this is released.
pub struct HeldHover(HoverHold);

impl HeldHover {
  /// Let the elements go back to whether the pointer is over them.
  pub async fn release(self) {
    self.0.release().await;
  }
}

impl AnyPage {
  /// Look at the page with a viewport of `width` x `height` CSS pixels, then give it back its own.
  /// Its scale factor stays, and so does the size the page is on record with.
  ///
  /// # Errors
  ///
  /// [`crate::error::FerriError::Unsupported`] for a page that takes the size of its window, which only Chromium
  /// can go back to. Otherwise the error of resizing the page, or of `look`.
  pub async fn at_viewport<T>(
    &self,
    (width, height): (i64, i64),
    look: impl Future<Output = Result<T>> + Send,
  ) -> Result<T> {
    match self {
      Self::Cdp(page) => {
        page.override_viewport_briefly(width, height).await?;
        let seen = look.await;
        page.restore_viewport_override().await?;
        seen
      },
      #[cfg(any(feature = "firefox", feature = "webkit", feature = "webdriver"))]
      _ => self.at_viewport_and_back((width, height), look).await,
    }
  }

  #[cfg(any(feature = "firefox", feature = "webkit", feature = "webdriver"))]
  async fn at_viewport_and_back<T>(
    &self,
    (width, height): (i64, i64),
    look: impl Future<Output = Result<T>> + Send,
  ) -> Result<T> {
    let Some(own) = self.own_viewport().await? else {
      return Err(crate::error::FerriError::unsupported(
        "a page that takes the size of its window cannot be shown at another for a while: only Chromium can go back",
      ));
    };
    let brief = crate::options::ViewportConfig {
      width,
      height,
      ..own.clone()
    };
    self.emulate_viewport(&brief).await?;
    let seen = look.await;
    self.emulate_viewport(&own).await?;
    seen
  }

  /// The viewport the page was last given, `None` if it takes the size of its window.
  #[cfg(any(feature = "firefox", feature = "webkit", feature = "webdriver"))]
  async fn own_viewport(&self) -> Result<Option<crate::options::ViewportConfig>> {
    match self {
      Self::Cdp(_) => Ok(None),
      #[cfg(feature = "webkit")]
      Self::WebKit(page) => Ok(page.viewport_config()),
      #[cfg(feature = "firefox")]
      Self::Juggler(page) => Ok(page.viewport_config()),
      #[cfg(feature = "webdriver")]
      Self::Bidi(page) => Ok(page.viewport_config()),
      #[cfg(feature = "webdriver")]
      Self::WebDriver(page) => page.viewport_config().await.map(Some),
    }
  }

  /// Keep hovered what the pointer is over now, so that what only shows on `:hover` stays when it
  /// leaves.
  ///
  /// # Errors
  ///
  /// [`crate::error::FerriError::Unsupported`] outside Chromium, and the error of a page that cannot be asked.
  pub async fn hold_hover(&self) -> Result<HeldHover> {
    match self {
      Self::Cdp(page) => page.hold_hover().await.map(HeldHover),
      #[cfg(any(feature = "firefox", feature = "webkit", feature = "webdriver"))]
      _ => Err(super::any_page::chromium_only("keeping an element hovered")),
    }
  }
}
