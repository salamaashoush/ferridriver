//! `AnyBrowser` — zero-cost enum dispatch across all browser backends.

use std::sync::Arc;

use crate::error::{FerriError, Result};

use super::cdp;
#[cfg(feature = "firefox")]
use super::juggler;
#[cfg(feature = "webkit")]
use super::webkit;
use super::{AnyPage, BackendKind};
#[cfg(feature = "webdriver")]
use super::{bidi, webdriver};

/// Browser instance — enum dispatch across backends.
#[derive(Clone)]
pub enum AnyBrowser {
  Cdp(cdp::CdpBrowser),
  #[cfg(feature = "webkit")]
  WebKit(webkit::WebKitBrowser),
  #[cfg(feature = "firefox")]
  Juggler(juggler::JugglerBrowser),
  #[cfg(feature = "webdriver")]
  Bidi(bidi::BidiBrowser),
  #[cfg(feature = "webdriver")]
  WebDriver(webdriver::browser::WebDriverBrowser),
}

macro_rules! browser_dispatch {
  ($self:expr, $method:ident ( $($arg:expr),* $(,)? )) => {
    match $self {
      Self::Cdp(b) => b.$method($($arg),*).await,
      #[cfg(feature = "webkit")]
      Self::WebKit(b) => b.$method($($arg),*).await,
      #[cfg(feature = "firefox")]
      Self::Juggler(b) => b.$method($($arg),*).await,
      #[cfg(feature = "webdriver")]
      Self::Bidi(b) => b.$method($($arg),*).await,
      #[cfg(feature = "webdriver")]
      Self::WebDriver(b) => b.$method($($arg),*).await,
    }
  };
}

macro_rules! browser_dispatch_sync {
  ($self:expr, $method:ident ( $($arg:expr),* $(,)? )) => {
    match $self {
      Self::Cdp(b) => b.$method($($arg),*),
      #[cfg(feature = "webkit")]
      Self::WebKit(b) => b.$method($($arg),*),
      #[cfg(feature = "firefox")]
      Self::Juggler(b) => b.$method($($arg),*),
      #[cfg(feature = "webdriver")]
      Self::Bidi(b) => b.$method($($arg),*),
      #[cfg(feature = "webdriver")]
      Self::WebDriver(b) => b.$method($($arg),*),
    }
  };
}

impl AnyBrowser {
  pub(crate) fn kind(&self) -> BackendKind {
    match self {
      Self::Cdp(b) => b.backend_kind(),
      #[cfg(feature = "webkit")]
      Self::WebKit(_) => BackendKind::WebKit,
      #[cfg(feature = "firefox")]
      Self::Juggler(_) => BackendKind::Juggler,
      #[cfg(feature = "webdriver")]
      Self::Bidi(_) => BackendKind::Bidi,
      #[cfg(feature = "webdriver")]
      Self::WebDriver(_) => BackendKind::WebDriver,
    }
  }

  pub(crate) fn supports_isolated_contexts(&self) -> bool {
    match self {
      Self::Cdp(browser) => browser.isolated_contexts,
      #[cfg(feature = "webdriver")]
      Self::Bidi(browser) => browser.session.user_contexts,
      #[cfg(feature = "webdriver")]
      Self::WebDriver(_) => false,
      _ => true,
    }
  }

  /// The lock a page holds while it is captured, when this browser
  /// draws only the tab in front. `None` when it draws every tab.
  pub(crate) fn front_tab_turn(&self) -> Option<Arc<tokio::sync::Mutex<()>>> {
    match self {
      Self::Cdp(browser) => browser.front_tab_turn(),
      _ => None,
    }
  }

  /// Have a Chromium on another machine download there and each file
  /// fetched from it. The other backends keep downloads on this machine.
  pub(crate) fn set_remote_downloads(&self, remote: crate::download::RemoteDownloads) {
    if let Self::Cdp(browser) = self {
      browser.set_remote_downloads(remote);
    }
  }

  /// Whether a path on this machine names the same file to the browser.
  /// Chrome on an Android device has a filesystem of its own, and it is
  /// the one browser recognised here as being somewhere else.
  pub(crate) fn shares_host_files(&self) -> bool {
    match self {
      Self::Cdp(browser) => browser.isolated_contexts,
      _ => true,
    }
  }

  /// Resolves once every popup this browser opened before the call has
  /// been registered: listed in its context and announced.
  pub(crate) async fn popups_settled(&self) -> Result<()> {
    browser_dispatch!(self, popups_settled())
  }

  /// Subscribe to browser-created pages (popups). Lossless unbounded
  /// tap — the popup pump must never miss one (a missed CDP popup is a
  /// target parked on `waitForDebuggerOnStart` forever).
  pub(crate) fn tap_popups(&self) -> tokio::sync::mpsc::UnboundedReceiver<super::Opened> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let taps = browser_dispatch_sync!(self, popup_taps());
    taps.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(tx);
    rx
  }

  /// Attach a raw [`crate::cdp_session::CdpSession`] to the browser
  /// target (`Target.attachToBrowserTarget`). Chromium-only, mirroring
  /// Playwright's `browser.newBrowserCDPSession()`.
  ///
  /// # Errors
  ///
  /// Returns [`crate::error::FerriError::Unsupported`] on `WebKit`/`BiDi`, or
  /// the protocol error if the attach fails.
  pub async fn new_browser_cdp_session(&self) -> Result<crate::cdp_session::CdpSession> {
    use crate::cdp_session::CdpSession;
    match self {
      Self::Cdp(b) => CdpSession::attach_to_browser_target(b.transport_arc()).await,
      _ => Err(crate::error::FerriError::unsupported(
        "CDP session is only available on Chromium (CDP backends)",
      )),
    }
  }

  /// List the open pages of this browser's default context. Pages of a
  /// context another client of the same browser created are that client's
  /// and are not listed.
  ///
  /// # Errors
  ///
  /// Returns an error if the backend fails to enumerate targets or pages.
  pub async fn pages(&self) -> Result<Vec<AnyPage>> {
    match self {
      Self::Cdp(b) => Box::pin(b.pages()).await,
      #[cfg(feature = "webkit")]
      Self::WebKit(b) => Box::pin(b.pages()).await,
      #[cfg(feature = "firefox")]
      Self::Juggler(b) => Box::pin(b.pages()).await,
      #[cfg(feature = "webdriver")]
      Self::Bidi(b) => Box::pin(b.pages()).await,
      #[cfg(feature = "webdriver")]
      Self::WebDriver(b) => Ok(b.pages().await?.into_iter().map(AnyPage::WebDriver).collect()),
    }
  }

  /// The `DevTools` WebSocket endpoint of a Chromium driven over one, which a
  /// second CDP client can dial. `None` on every other transport.
  #[must_use]
  pub fn cdp_ws_endpoint(&self) -> Option<&str> {
    match self {
      Self::Cdp(b) => b.ws_endpoint(),
      _ => None,
    }
  }

  /// The `WebDriver` `BiDi` session of a browser driven over one, which a
  /// served browser shares with its clients. `None` on every other
  /// transport.
  #[cfg(feature = "webdriver")]
  pub(crate) fn bidi_session(&self) -> Option<std::sync::Arc<bidi::session::BidiSession>> {
    match self {
      #[cfg(feature = "webdriver")]
      Self::Bidi(b) => Some(std::sync::Arc::clone(&b.session)),
      _ => None,
    }
  }

  /// Whether the browser is still reachable.
  ///
  /// CDP knows from its transport (EOF on the pipe / socket). `BiDi`
  /// and `WebKit` have no equivalent protocol signal, so they answer
  /// from the child process instead: a browser that exited is dead
  /// however it died. A handle that did not launch the process
  /// (`connect`) has nothing to check and reports alive, as before.
  #[must_use]
  pub fn is_alive(&self) -> bool {
    match self {
      Self::Cdp(b) => b.is_alive() && b.child_is_running().unwrap_or(true),
      #[cfg(feature = "webkit")]
      Self::WebKit(b) => b.child_is_running(),
      #[cfg(feature = "firefox")]
      Self::Juggler(b) => b.child_is_running(),
      #[cfg(feature = "webdriver")]
      Self::Bidi(b) => b.child_is_running().unwrap_or(true),
      #[cfg(feature = "webdriver")]
      Self::WebDriver(b) => !b.session.is_closed(),
    }
  }

  /// Resolves once the connection to the browser has ended, by our
  /// close or because the browser went away. A `WebDriver` session is
  /// plain HTTP with no stream to end, so only its own close settles it.
  pub fn closed(&self) -> futures::future::BoxFuture<'static, ()> {
    match self {
      Self::Cdp(b) => b.closed(),
      #[cfg(feature = "webkit")]
      Self::WebKit(b) => b.closed(),
      #[cfg(feature = "firefox")]
      Self::Juggler(b) => b.closed(),
      #[cfg(feature = "webdriver")]
      Self::Bidi(b) => b.closed(),
      #[cfg(feature = "webdriver")]
      Self::WebDriver(_) => Box::pin(std::future::pending()),
    }
  }

  /// Create a new browser context (isolated cookies, storage, cache).
  ///
  /// `options` carries the full `BrowserContextOptions` bag — most
  /// backends only need `proxy`, but webkit applies `locale` (via
  /// `Playwright.setLanguages`) at context-creation time and stashes
  /// the remainder so per-page settings (userAgent, timezone, JS-disabled)
  /// can be sent during `attach()` BEFORE the about:blank document is
  /// live. Mirrors PW's `WKBrowserContext.initialize` flow.
  ///
  /// # Errors
  ///
  /// Forwards the error of the active backend's context creation, and returns
  /// `FerriError::Unsupported` on Classic `WebDriver`, whose session has one context.
  pub async fn new_context(&self, options: Option<&crate::options::BrowserContextOptions>) -> Result<String> {
    if let Some(certs) = options.and_then(|o| o.client_certificates.as_deref())
      && !certs.is_empty()
    {
      for cert in certs {
        cert.validate()?;
      }
      let protocol = match self {
        Self::Cdp(_) => "CDP",
        #[cfg(feature = "webkit")]
        Self::WebKit(_) => "WebKit",
        #[cfg(feature = "firefox")]
        Self::Juggler(_) => "Juggler",
        #[cfg(feature = "webdriver")]
        Self::Bidi(_) => "WebDriver BiDi",
        #[cfg(feature = "webdriver")]
        Self::WebDriver(_) => "Classic WebDriver",
      };
      return Err(FerriError::unsupported(format!(
        "clientCertificates is not natively supported on {protocol} browser contexts \
         (the browser protocol cannot apply per-context mTLS client certificates); \
         use HttpClient / request.newContext() for mTLS requests"
      )));
    }
    let proxy = options.and_then(|o| o.proxy.as_ref());
    match self {
      Self::Cdp(b) => b.new_context(proxy).await,
      #[cfg(feature = "webkit")]
      Self::WebKit(b) => b.new_context_with_options(options).await,
      #[cfg(feature = "firefox")]
      Self::Juggler(b) => Box::pin(b.new_context(options)).await,
      #[cfg(feature = "webdriver")]
      Self::Bidi(b) => {
        b.new_context(proxy, options.is_some_and(|o| o.ignore_https_errors == Some(true)))
          .await
      },
      #[cfg(feature = "webdriver")]
      Self::WebDriver(_) => Err(FerriError::unsupported(
        "A Classic WebDriver session has one browser context; use the session's default context",
      )),
    }
  }

  /// Close a context whose user is done with it, in whichever way lets
  /// the next one start soonest. Chromium empties the context and keeps
  /// it for the next [`Self::new_context`] (`cdp::recycle`); the other
  /// backends have no way to drop what a session installed without
  /// dropping the page, and dispose it.
  ///
  /// # Errors
  ///
  /// Returns an error if the context had to be disposed and that failed.
  pub async fn retire_context(
    &self,
    browser_context_id: &str,
    origins: &[String],
    hints: cdp::RetireHints,
  ) -> Result<()> {
    match self {
      Self::Cdp(b) => Box::pin(b.retire_context(browser_context_id, origins, hints)).await,
      _ => self.dispose_context(browser_context_id).await,
    }
  }

  /// Dispose a browser context.
  ///
  /// # Errors
  ///
  /// Forwards the error of the active backend's `dispose_context`, and returns
  /// `FerriError::Unsupported` on Classic `WebDriver`.
  pub async fn dispose_context(&self, browser_context_id: &str) -> Result<()> {
    match self {
      Self::Cdp(b) => b.dispose_context(browser_context_id).await,
      #[cfg(feature = "webkit")]
      Self::WebKit(b) => b.dispose_context(browser_context_id).await,
      #[cfg(feature = "firefox")]
      Self::Juggler(b) => b.dispose_context(browser_context_id).await,
      #[cfg(feature = "webdriver")]
      Self::Bidi(b) => b.dispose_context(browser_context_id).await,
      #[cfg(feature = "webdriver")]
      Self::WebDriver(_) => Err(FerriError::unsupported(
        "Classic WebDriver cannot dispose a browser context independently of its session",
      )),
    }
  }

  /// Open a new page, optionally in a specific browser context.
  ///
  /// # Errors
  ///
  /// Returns an error if the backend fails to create a new target or navigate to the URL.
  pub async fn new_page(
    &self,
    url: &str,
    browser_context_id: Option<&str>,
    viewport: Option<&crate::options::ViewportConfig>,
  ) -> Result<AnyPage> {
    self
      .new_page_with_options(
        url,
        browser_context_id,
        viewport,
        crate::options::NewPageOptions::default(),
      )
      .await
  }

  /// Open a new page with explicit [`crate::options::NewPageOptions`].
  ///
  /// # Errors
  ///
  /// Returns an error if the backend fails to create a new target or navigate to the URL.
  pub async fn new_page_with_options(
    &self,
    url: &str,
    browser_context_id: Option<&str>,
    viewport: Option<&crate::options::ViewportConfig>,
    options: crate::options::NewPageOptions,
  ) -> Result<AnyPage> {
    match self {
      Self::Cdp(b) => Box::pin(b.new_page_with_options(url, browser_context_id, viewport, options)).await,
      #[cfg(feature = "webkit")]
      Self::WebKit(b) => Box::pin(b.new_page(url, browser_context_id, viewport, options)).await,
      #[cfg(feature = "firefox")]
      Self::Juggler(b) => {
        let page = Box::pin(b.new_page(url, browser_context_id, options)).await?;
        if let Some(viewport) = viewport {
          page.emulate_viewport(viewport).await?;
        }
        Ok(page)
      },
      #[cfg(feature = "webdriver")]
      Self::Bidi(b) => Box::pin(b.new_page_with_options(url, browser_context_id, viewport, options)).await,
      #[cfg(feature = "webdriver")]
      Self::WebDriver(b) => {
        if browser_context_id.is_some() {
          return Err(FerriError::unsupported(
            "Classic WebDriver cannot select an isolated browser context",
          ));
        }
        let page = b.new_page(url).await?;
        if let Some(viewport) = viewport
          && page.supports_window_resize()
        {
          page.emulate_viewport(viewport).await?;
        }
        Ok(AnyPage::WebDriver(page))
      },
    }
  }

  /// Close the browser and all its pages.
  ///
  /// # Errors
  ///
  /// Returns an error if the browser process fails to shut down cleanly.
  pub async fn close(&mut self) -> Result<()> {
    browser_dispatch!(self, close())
  }

  /// Real product version string for the running browser, captured at
  /// handshake/session-open time. Every backend surfaces a genuine value
  /// — no placeholders:
  ///
  /// * `cdp` → CDP `Browser.getVersion().product`
  ///   (e.g. `"HeadlessChrome/120.0.6099.109"`).
  /// * `webkit` → `Op::GetWebKitVersion` IPC → `CFBundleShortVersionString`
  ///   from the running `WebKit.framework` (e.g. `"WebKit/617.1.2 (17618)"`).
  /// * `bidi` → `BiDi` `session.new` response capabilities, formatted as
  ///   `"{browserName}/{browserVersion}"` (e.g. `"firefox/135.0.1"`).
  #[must_use]
  pub fn version(&self) -> String {
    match self {
      Self::Cdp(b) => b.version().to_string(),
      #[cfg(feature = "webkit")]
      Self::WebKit(b) => b.version(),
      #[cfg(feature = "firefox")]
      Self::Juggler(b) => b.version(),
      #[cfg(feature = "webdriver")]
      Self::Bidi(b) => b.version(),
      #[cfg(feature = "webdriver")]
      Self::WebDriver(b) => b.product.clone(),
    }
  }

  /// What a page of the browser calls itself when no context says
  /// otherwise. `None` where the protocol does not report it.
  #[must_use]
  pub fn user_agent(&self) -> Option<String> {
    let reported = |capabilities: &serde_json::Value| {
      let agent = capabilities.get("userAgent").and_then(serde_json::Value::as_str);
      agent.filter(|agent| !agent.is_empty()).map(str::to_string)
    };
    match self {
      Self::Cdp(b) => Some(b.user_agent().to_string()).filter(|agent| !agent.is_empty()),
      #[cfg(feature = "webkit")]
      Self::WebKit(_) => Some(super::webkit::DEFAULT_USER_AGENT.to_string()),
      #[cfg(feature = "firefox")]
      Self::Juggler(b) => Some(b.user_agent().to_string()),
      #[cfg(feature = "webdriver")]
      Self::Bidi(b) => reported(&b.session.capabilities),
      #[cfg(feature = "webdriver")]
      Self::WebDriver(b) => reported(&b.capabilities),
    }
  }
}
