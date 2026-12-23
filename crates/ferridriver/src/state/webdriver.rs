//! Launching the browsers driven over `WebDriver`, and connecting to those
//! others run.

use super::ConnectMode;
use super::launch::EffectiveLaunch;
use crate::backend::bidi::BidiBrowser;
use crate::backend::webdriver::browser::WebDriverBrowser;
use crate::backend::{AnyBrowser, BackendKind};
use crate::error::{FerriError, Result};

pub(super) async fn launch_stock_firefox(eff: &EffectiveLaunch) -> Result<AnyBrowser> {
  eff.reject_ignore_default_args("bidi")?;
  let mut flags = eff.args.clone();
  if eff.headless {
    flags.push("--headless".into());
  }
  // Firefox takes no proxy switch: the proxy is a session capability,
  // so it goes into `session.new` rather than onto the command line.
  let browser = BidiBrowser::launch_with_flags(
    &eff.chromium_path,
    &flags,
    &eff.env,
    eff.user_data_dir.as_deref().map(std::path::Path::new),
    eff.proxy.as_ref(),
    eff.firefox_user_prefs.as_ref(),
  )
  .await?;
  Ok(AnyBrowser::Bidi(browser))
}

pub(super) async fn launch_safari(eff: &EffectiveLaunch) -> Result<AnyBrowser> {
  eff.reject_ignore_default_args("safari")?;
  if eff.headless || eff.user_data_dir.is_some() || !eff.args.is_empty() || eff.proxy.is_some() {
    return Err(FerriError::unsupported(
      "Safari does not support headless mode, custom profiles, browser arguments, or a launch proxy",
    ));
  }
  if eff.backend_kind == BackendKind::WebDriver {
    Ok(AnyBrowser::WebDriver(
      Box::pin(WebDriverBrowser::launch_safari(&eff.env, eff.launch_timeout)).await?,
    ))
  } else {
    Ok(AnyBrowser::Bidi(
      Box::pin(BidiBrowser::launch_safari(&eff.env, eff.launch_timeout)).await?,
    ))
  }
}

/// Ladybird is launched through the `WebDriver` service it ships, which
/// builds the browser's command line itself: there is no channel for
/// browser arguments or a launch proxy.
pub(super) async fn launch_ladybird(eff: &EffectiveLaunch) -> Result<AnyBrowser> {
  eff.reject_ignore_default_args("ladybird")?;
  if !eff.args.is_empty() || eff.proxy.is_some() {
    return Err(FerriError::unsupported(
      "Ladybird's WebDriver service accepts no browser arguments or launch proxy",
    ));
  }
  // `chromium_path` is the resolved executable of whichever browser this is.
  let browser = if eff.chromium_path.is_empty() {
    std::path::PathBuf::from(super::detect_ladybird()?)
  } else {
    std::path::PathBuf::from(&eff.chromium_path)
  };
  let webdriver = crate::backend::webdriver::launcher::ladybird_webdriver(&browser)?;
  let user_data_dir = eff.user_data_dir.as_deref().map(std::path::Path::new);
  if eff.backend_kind == BackendKind::WebDriver {
    Ok(AnyBrowser::WebDriver(
      Box::pin(WebDriverBrowser::launch_ladybird(
        &webdriver,
        eff.headless,
        user_data_dir,
        &eff.env,
        eff.launch_timeout,
      ))
      .await?,
    ))
  } else {
    Ok(AnyBrowser::Bidi(
      Box::pin(BidiBrowser::launch_ladybird(
        &webdriver,
        eff.headless,
        user_data_dir,
        &eff.env,
        eff.launch_timeout,
      ))
      .await?,
    ))
  }
}

async fn connect_classic(mode: &ConnectMode) -> Result<AnyBrowser> {
  let browser = match mode {
    ConnectMode::WebDriver {
      endpoint,
      browser_name,
      capabilities,
      headers,
      timeout,
      ..
    } => {
      WebDriverBrowser::connect(
        endpoint,
        browser_name,
        capabilities.as_ref(),
        headers.as_ref(),
        *timeout,
      )
      .await?
    },
    ConnectMode::ConnectUrl(endpoint) => WebDriverBrowser::connect(endpoint, "safari", None, None, None).await?,
    ConnectMode::ConnectUrlWith { url, headers, timeout } => {
      WebDriverBrowser::connect(url, "safari", None, headers.as_ref(), *timeout).await?
    },
    _ => {
      return Err(FerriError::invalid_argument(
        "endpoint",
        "Classic WebDriver requires an HTTP endpoint",
      ));
    },
  };
  Ok(AnyBrowser::WebDriver(browser))
}

/// Connect to a `WebDriver` server, or to the `BiDi` endpoint of a browser.
/// `None` when `mode` asks for neither.
pub(super) async fn connect(
  mode: &ConnectMode,
  backend_kind: BackendKind,
  headers: Option<&rustc_hash::FxHashMap<String, String>>,
) -> Result<Option<AnyBrowser>> {
  if let ConnectMode::WebDriver {
    endpoint,
    browser_name,
    protocol,
    capabilities,
    headers,
    timeout,
  } = mode
  {
    return Box::pin(crate::backend::webdriver::connect(
      endpoint,
      browser_name,
      capabilities.as_ref(),
      headers.as_ref(),
      *timeout,
      *protocol,
    ))
    .await
    .map(Some);
  }
  if backend_kind == BackendKind::WebDriver {
    return connect_classic(mode).await.map(Some);
  }
  if backend_kind == BackendKind::Bidi {
    let endpoint = match mode {
      ConnectMode::ConnectUrl(endpoint) | ConnectMode::ConnectUrlWith { url: endpoint, .. }
        if endpoint.starts_with("http://") || endpoint.starts_with("https://") =>
      {
        let browser = BidiBrowser::connect_webdriver(endpoint, "firefox", None, headers, None);
        return Ok(Some(AnyBrowser::Bidi(Box::pin(browser).await?)));
      },
      ConnectMode::ConnectUrl(endpoint) | ConnectMode::ConnectUrlWith { url: endpoint, .. } => endpoint,
      _ => return Err(FerriError::unsupported("WebDriver BiDi requires a WebSocket endpoint")),
    };
    let browser = BidiBrowser::connect_with_headers(endpoint, headers);
    return Ok(Some(AnyBrowser::Bidi(Box::pin(browser).await?)));
  }
  Ok(None)
}
