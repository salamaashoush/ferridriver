//! The settings of a browser context, which its pages are born with, after
//! `ffBrowser.ts::FFBrowserContext`.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::future::BoxFuture;
use rustc_hash::FxHashMap;

use super::Session;
use super::protocol::Command;
use super::protocol::browser::{
  AddBinding, ClearCookies, ColorScheme, Contrast, CookieOptions, CookieOptionsSameSite, DefaultViewport,
  DownloadOptions, DownloadOptionsBehavior, ForcedColors, Geolocation, GetCookies, GrantPermissions, Override,
  ReducedMotion, ResetPermissions, SetBrowserProxyType, SetBypassCSP, SetCacheDisabled, SetColorScheme,
  SetContextProxy, SetContrast, SetCookies, SetDefaultViewport, SetDownloadOptions, SetExtraHTTPHeaders,
  SetForcedColors, SetGeolocationOverride, SetHTTPCredentials, SetIgnoreHTTPSErrors, SetInitScripts,
  SetJavaScriptDisabled, SetLocaleOverride, SetOnlineOverride, SetReducedMotion, SetRequestInterception,
  SetTimezoneOverride, SetTouchOverride, SetUserAgentOverride,
};
use super::protocol::network::{HTTPCredentials, HTTPHeader};
use super::protocol::page::{InitScript, Size, Viewport};
use crate::backend::{CookieData, SameSite};
use crate::error::Result;
use crate::options::{BrowserContextOptions, HttpCredentials, MediaOverride, ProxyConfig, ViewportConfig};
use crate::route::RegisteredRoute;

/// A context of the browser. The one of a persistent profile has no id.
#[derive(Clone)]
pub struct JugglerContext {
  root: Session,
  id: Option<Arc<str>>,
  scope: Arc<Scope>,
}

/// What a context gives every page of it, those it opens by itself
/// included: such a page loads its first document at once, too soon for
/// anything given to it alone.
#[derive(Default)]
struct Scope {
  /// The settings the browser was last given, by command. Every page of
  /// the context asks for them again, and only a change is worth sending.
  settings: Mutex<FxHashMap<String, String>>,
  viewport: Mutex<Option<ViewportConfig>>,
  scripts: tokio::sync::Mutex<Vec<(ScriptKey, String)>>,
  /// Whether the binding behind exposed functions is in place.
  binding: tokio::sync::Mutex<bool>,
  routes: Mutex<Vec<RegisteredRoute>>,
}

/// Which script of a context one is.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ScriptKey {
  /// Puts the exposed function of this name on the page. These run first,
  /// for the others to find them.
  Exposed(String),
  Registered(u64),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn headers(headers: &FxHashMap<String, String>) -> Vec<HTTPHeader> {
  headers
    .iter()
    .map(|(name, value)| HTTPHeader {
      name: name.clone(),
      value: value.clone(),
    })
    .collect()
}

#[expect(
  clippy::cast_precision_loss,
  reason = "no screen is wide enough to leave the integers a double holds"
)]
pub(super) fn size(width: i64, height: i64) -> Size {
  Size {
    width: width as f64,
    height: height as f64,
  }
}

/// What `field` is set to, or `default` when the caller left it alone.
fn media<T>(field: &MediaOverride, default: T, named: impl Fn(&str) -> T) -> Option<T> {
  match field {
    MediaOverride::Unchanged => Some(default),
    MediaOverride::Disabled => None,
    MediaOverride::Set(value) => Some(named(value)),
  }
}

impl JugglerContext {
  #[must_use]
  pub fn new(root: Session, id: Option<&str>) -> Self {
    Self {
      root,
      id: id.map(Into::into),
      scope: Arc::default(),
    }
  }

  #[must_use]
  pub fn id(&self) -> Option<&str> {
    self.id.as_deref()
  }

  async fn send<C: Command>(&self, command: &C) -> Result<C::Response> {
    Ok(self.root.send(command).await?)
  }

  /// Send a setting unless the browser has it so already.
  async fn set<C: Command>(&self, command: &C) -> Result<()> {
    self.set_for(C::METHOD.to_string(), command).await
  }

  /// [`Self::set`] for a command that sets more than one thing, `key`
  /// telling which.
  async fn set_for<C: Command>(&self, key: String, command: &C) -> Result<()> {
    let value = serde_json::to_string(command)?;
    // Noted before the answer: whoever comes meanwhile with another value
    // is behind this one in the pipe.
    if lock(&self.scope.settings).insert(key.clone(), value.clone()).as_ref() == Some(&value) {
      return Ok(());
    }
    let sent = self.send(command).await;
    if sent.is_err() {
      lock(&self.scope.settings).remove(&key);
    }
    sent.map(|_| ())
  }

  /// Give the context the settings of `options`, before it has a page.
  ///
  /// # Errors
  /// When the browser refuses one.
  pub async fn initialize(&self, options: &BrowserContextOptions, downloads: &std::path::Path) -> Result<()> {
    let behavior = if options.accept_downloads == Some(false) {
      DownloadOptionsBehavior::Cancel
    } else {
      DownloadOptionsBehavior::SaveToDisk
    };
    let download_options = SetDownloadOptions {
      browser_context_id: self.id(),
      download_options: Some(DownloadOptions {
        behavior: Some(behavior),
        downloads_dir: Some(downloads.to_string_lossy().into_owned()),
      }),
    };
    let proxied = async {
      match &options.proxy {
        Some(proxy) => self.set_proxy(proxy).await,
        None => Ok(()),
      }
    };
    futures::try_join!(
      async { self.send(&download_options).await.map(|_| ()) },
      proxied,
      self.apply(options)
    )?;
    Ok(())
  }

  /// Bring the context to what `options` says now. The commands go out
  /// together and are carried out in turn.
  ///
  /// # Errors
  /// When the browser refuses one, as it does a time zone it does not know.
  pub async fn apply(&self, options: &BrowserContextOptions) -> Result<()> {
    let id = self.id();
    let mut settings: Vec<BoxFuture<'_, Result<()>>> = vec![
      Box::pin(self.set_media(options)),
      Box::pin(self.set_viewport(options.resolved_viewport(), options)),
    ];
    if let Some(user_agent) = &options.user_agent {
      settings.push(Box::pin(self.set_user_agent(Some(user_agent))));
    }
    if let Some(bypass) = options.bypass_csp {
      settings.push(Box::pin(async move {
        let command = SetBypassCSP {
          browser_context_id: id,
          bypass_csp: Some(bypass),
        };
        self.set(&command).await
      }));
    }
    if let Some(ignore) = options.ignore_https_errors {
      settings.push(Box::pin(async move {
        let command = SetIgnoreHTTPSErrors {
          browser_context_id: id,
          ignore_https_errors: Some(ignore),
        };
        self.set(&command).await
      }));
    }
    if let Some(enabled) = options.java_script_enabled {
      settings.push(Box::pin(async move {
        let command = SetJavaScriptDisabled {
          browser_context_id: id,
          java_script_disabled: !enabled,
        };
        self.set(&command).await
      }));
    }
    if let Some(locale) = &options.locale {
      settings.push(Box::pin(async move {
        let command = SetLocaleOverride {
          browser_context_id: id,
          locale: Some(locale),
        };
        self.set(&command).await
      }));
    }
    if let Some(timezone) = &options.timezone_id {
      settings.push(Box::pin(async move {
        let command = SetTimezoneOverride {
          browser_context_id: id,
          timezone_id: Some(timezone),
        };
        self.set(&command).await
      }));
    }
    if let Some(headers) = &options.extra_http_headers {
      settings.push(Box::pin(self.set_extra_http_headers(headers)));
    }
    if let Some(credentials) = &options.http_credentials {
      settings.push(Box::pin(self.set_http_credentials(Some(credentials))));
    }
    if options.geolocation.is_some() {
      settings.push(Box::pin(self.set_geolocation(options.geolocation)));
    }
    if let Some(offline) = options.offline {
      settings.push(Box::pin(async move {
        let command = SetOnlineOverride {
          browser_context_id: id,
          r#override: Some(if offline { Override::Offline } else { Override::Online }),
        };
        self.set(&command).await
      }));
    }
    settings.push(Box::pin(self.grant_permissions(options)));
    futures::future::try_join_all(settings).await?;
    Ok(())
  }

  /// # Errors
  /// When the context is gone.
  pub async fn set_geolocation(&self, position: Option<crate::options::Geolocation>) -> Result<()> {
    let command = SetGeolocationOverride {
      browser_context_id: self.id(),
      geolocation: position.map(|at| Geolocation {
        latitude: at.latitude,
        longitude: at.longitude,
        accuracy: Some(at.accuracy),
      }),
    };
    self.set(&command).await
  }

  async fn set_viewport(&self, viewport: Option<ViewportConfig>, options: &BrowserContextOptions) -> Result<()> {
    let Some(viewport) = viewport else { return Ok(()) };
    let default = SetDefaultViewport {
      browser_context_id: self.id(),
      viewport: Some(DefaultViewport::Of(Viewport {
        viewport_size: size(viewport.width, viewport.height),
        device_scale_factor: Some(viewport.device_scale_factor),
        screen_size: options.screen.map(|screen| size(screen.width, screen.height)),
        is_mobile: Some(viewport.is_mobile),
      })),
    };
    let touch = SetTouchOverride {
      browser_context_id: self.id(),
      has_touch: Some(viewport.has_touch),
    };
    let mobile = viewport.is_mobile;
    *lock(&self.scope.viewport) = Some(viewport);
    if !mobile {
      futures::try_join!(self.set(&default), self.set(&touch))?;
      return Ok(());
    }
    // The browser answers once every page has the size, which a document laid
    // out wider than the phone's screen never comes to. A context without
    // pages answers before the next command does.
    let sized = std::pin::pin!(self.set(&default));
    let touched = std::pin::pin!(self.send(&touch));
    match futures::future::select(sized, touched).await {
      futures::future::Either::Left((sized, touched)) => {
        sized?;
        touched.await?;
      },
      futures::future::Either::Right((touched, _)) => {
        touched?;
      },
    }
    Ok(())
  }

  /// The size every page of the context starts with.
  pub(super) fn viewport(&self) -> Option<ViewportConfig> {
    lock(&self.scope.viewport).clone()
  }

  async fn set_media(&self, options: &BrowserContextOptions) -> Result<()> {
    let browser_context_id = self.id();
    let color_scheme = SetColorScheme {
      browser_context_id,
      color_scheme: media(&options.color_scheme, ColorScheme::Light, |value| match value {
        "light" => ColorScheme::Light,
        "dark" => ColorScheme::Dark,
        _ => ColorScheme::NoPreference,
      }),
    };
    let reduced_motion = SetReducedMotion {
      browser_context_id,
      reduced_motion: media(
        &options.reduced_motion,
        ReducedMotion::NoPreference,
        |value| match value {
          "reduce" => ReducedMotion::Reduce,
          _ => ReducedMotion::NoPreference,
        },
      ),
    };
    let forced_colors = SetForcedColors {
      browser_context_id,
      forced_colors: media(&options.forced_colors, ForcedColors::None, |value| match value {
        "active" => ForcedColors::Active,
        _ => ForcedColors::None,
      }),
    };
    let contrast = SetContrast {
      browser_context_id,
      contrast: media(&options.contrast, Contrast::NoPreference, |value| match value {
        "more" => Contrast::More,
        "less" => Contrast::Less,
        "custom" => Contrast::Custom,
        _ => Contrast::NoPreference,
      }),
    };
    // The browser takes `null` in the protocol and then refuses it, so a
    // feature left to the browser is not mentioned.
    futures::try_join!(
      self.set_named(color_scheme.color_scheme.is_some(), &color_scheme),
      self.set_named(reduced_motion.reduced_motion.is_some(), &reduced_motion),
      self.set_named(forced_colors.forced_colors.is_some(), &forced_colors),
      self.set_named(contrast.contrast.is_some(), &contrast)
    )?;
    Ok(())
  }

  async fn set_named<C: Command>(&self, named: bool, command: &C) -> Result<()> {
    if named { self.set(command).await } else { Ok(()) }
  }

  /// # Errors
  /// When the context is gone.
  pub async fn set_user_agent(&self, user_agent: Option<&str>) -> Result<()> {
    let command = SetUserAgentOverride {
      browser_context_id: self.id(),
      user_agent,
    };
    self.set(&command).await
  }

  /// # Errors
  /// When the context is gone.
  pub async fn set_extra_http_headers(&self, extra: &FxHashMap<String, String>) -> Result<()> {
    let command = SetExtraHTTPHeaders {
      browser_context_id: self.id(),
      headers: &headers(extra),
    };
    self.set(&command).await
  }

  /// # Errors
  /// When the context is gone.
  pub async fn set_http_credentials(&self, credentials: Option<&[HttpCredentials]>) -> Result<()> {
    let credentials: Option<Vec<HTTPCredentials>> = credentials.map(|credentials| {
      credentials
        .iter()
        .map(|credentials| HTTPCredentials {
          username: credentials.username.clone(),
          password: credentials.password.clone(),
          origin: credentials.origin.clone(),
        })
        .collect()
    });
    let command = SetHTTPCredentials {
      browser_context_id: self.id(),
      credentials: credentials.as_deref(),
    };
    self.set(&command).await
  }

  /// # Errors
  /// When the proxy has no address, or the context is gone.
  pub async fn set_proxy(&self, proxy: &ProxyConfig) -> Result<()> {
    let Proxy {
      kind,
      host,
      port,
      bypass,
    } = Proxy::of(proxy)?;
    let command = SetContextProxy {
      browser_context_id: self.id(),
      r#type: kind,
      bypass: &bypass,
      host: &host,
      port,
      username: proxy.username.as_deref(),
      password: proxy.password.as_deref(),
    };
    self.set(&command).await
  }

  async fn grant_permissions(&self, options: &BrowserContextOptions) -> Result<()> {
    let everywhere = options.permissions.iter().map(|permissions| ("*", permissions));
    let by_origin = options
      .origin_permissions
      .iter()
      .map(|(origin, permissions)| (origin.as_str(), permissions));
    for (origin, permissions) in everywhere.chain(by_origin) {
      let command = GrantPermissions {
        origin,
        browser_context_id: self.id(),
        permissions: &crate::permissions::juggler(permissions)?,
      };
      self
        .set_for(format!("{} {origin}", GrantPermissions::METHOD), &command)
        .await?;
    }
    Ok(())
  }

  /// # Errors
  /// When the context is gone.
  pub async fn reset_permissions(&self) -> Result<()> {
    lock(&self.scope.settings).retain(|key, _| !key.starts_with(GrantPermissions::METHOD));
    let command = ResetPermissions {
      browser_context_id: self.id(),
    };
    self.send(&command).await.map(|_| ())
  }

  /// Run `source` ahead of the scripts of every document of the context.
  /// Each page of the context may add it again.
  ///
  /// # Errors
  /// When the context is gone.
  pub(super) async fn add_script(&self, key: ScriptKey, source: &str) -> Result<()> {
    let mut scripts = self.scope.scripts.lock().await;
    if scripts.iter().any(|(known, _)| *known == key) {
      return Ok(());
    }
    let place = match &key {
      ScriptKey::Exposed(_) => scripts.partition_point(|(known, _)| matches!(known, ScriptKey::Exposed(_))),
      ScriptKey::Registered(_) => scripts.len(),
    };
    scripts.insert(place, (key, source.to_string()));
    self.send_init_scripts(&scripts).await
  }

  /// # Errors
  /// When the context is gone.
  pub(super) async fn remove_script(&self, key: &ScriptKey) -> Result<()> {
    let mut scripts = self.scope.scripts.lock().await;
    let before = scripts.len();
    scripts.retain(|(known, _)| known != key);
    if scripts.len() == before {
      return Ok(());
    }
    self.send_init_scripts(&scripts).await
  }

  /// Put the binding behind exposed functions, and the script that goes
  /// with it, into every document of the context.
  pub(super) async fn install_binding(&self, name: &str, script: &str) -> Result<()> {
    let mut installed = self.scope.binding.lock().await;
    if !*installed {
      let command = AddBinding {
        browser_context_id: self.id(),
        world_name: None,
        name,
        script,
      };
      self.send(&command).await?;
      *installed = true;
    }
    Ok(())
  }

  pub(super) async fn has_binding(&self) -> bool {
    *self.scope.binding.lock().await
  }

  async fn send_init_scripts(&self, scripts: &[(ScriptKey, String)]) -> Result<()> {
    let scripts: Vec<InitScript> = scripts
      .iter()
      .map(|(_, script)| InitScript {
        script: script.clone(),
        world_name: None,
      })
      .collect();
    let command = SetInitScripts {
      browser_context_id: self.id(),
      scripts: &scripts,
    };
    self.send(&command).await.map(|_| ())
  }

  /// The routes a page of the context starts with.
  pub(super) fn routes(&self) -> Vec<RegisteredRoute> {
    lock(&self.scope.routes).clone()
  }

  /// Have the requests of every page of the context held back while it has
  /// a route.
  pub(super) async fn change_routes(&self, change: impl FnOnce(&mut Vec<RegisteredRoute>)) -> Result<()> {
    let wanted = {
      let mut routes = lock(&self.scope.routes);
      let before = routes.is_empty();
      change(&mut routes);
      (before != routes.is_empty()).then_some(!routes.is_empty())
    };
    let Some(enabled) = wanted else { return Ok(()) };
    let intercept = SetRequestInterception {
      browser_context_id: self.id(),
      enabled,
    };
    let cache = SetCacheDisabled {
      browser_context_id: self.id(),
      cache_disabled: enabled,
    };
    futures::try_join!(self.send(&intercept), self.send(&cache))?;
    Ok(())
  }

  // ── Cookies ──

  /// # Errors
  /// When the context is gone.
  pub async fn cookies(&self) -> Result<Vec<CookieData>> {
    let command = GetCookies {
      browser_context_id: self.id(),
    };
    let answer = self.send(&command).await?;
    Ok(
      answer
        .cookies
        .into_iter()
        .map(|cookie| CookieData {
          name: cookie.name,
          value: cookie.value,
          domain: cookie.domain,
          path: cookie.path,
          secure: cookie.secure,
          http_only: cookie.http_only,
          expires: Some(cookie.expires),
          same_site: Some(match cookie.same_site {
            CookieOptionsSameSite::Strict => SameSite::Strict,
            CookieOptionsSameSite::Lax => SameSite::Lax,
            CookieOptionsSameSite::None => SameSite::None,
          }),
          url: None,
          partition_key: None,
        })
        .collect(),
    )
  }

  /// # Errors
  /// When the browser refuses a cookie.
  pub async fn set_cookies(&self, cookies: &[CookieData]) -> Result<()> {
    let cookies: Vec<CookieOptions> = cookies.iter().map(cookie_options).collect();
    let command = SetCookies {
      browser_context_id: self.id(),
      cookies: &cookies,
    };
    self.send(&command).await.map(|_| ())
  }

  /// # Errors
  /// When the context is gone.
  pub async fn clear_cookies(&self) -> Result<()> {
    let command = ClearCookies {
      browser_context_id: self.id(),
    };
    self.send(&command).await.map(|_| ())
  }

  /// Take one cookie away. The browser can only take all, so the others
  /// are put back.
  ///
  /// # Errors
  /// When the context is gone.
  pub async fn delete_cookie(&self, name: &str, domain: Option<&str>) -> Result<()> {
    let mut cookies = self.cookies().await?;
    let before = cookies.len();
    cookies.retain(|cookie| cookie.name != name || domain.is_some_and(|domain| cookie.domain != domain));
    if cookies.len() == before {
      return Ok(());
    }
    self.clear_cookies().await?;
    self.set_cookies(&cookies).await
  }
}

fn cookie_options(cookie: &CookieData) -> CookieOptions {
  let given = |text: &str| (!text.is_empty()).then(|| text.to_string());
  CookieOptions {
    name: cookie.name.clone(),
    value: cookie.value.clone(),
    url: cookie.url.clone(),
    domain: given(&cookie.domain),
    path: given(&cookie.path),
    secure: Some(cookie.secure),
    http_only: Some(cookie.http_only),
    same_site: cookie.same_site.map(|same_site| match same_site {
      SameSite::Strict => CookieOptionsSameSite::Strict,
      SameSite::Lax => CookieOptionsSameSite::Lax,
      SameSite::None => CookieOptionsSameSite::None,
    }),
    // A session cookie is one that is not told when it ends.
    expires: cookie.expires.filter(|expires| *expires >= 0.0),
  }
}

/// A proxy as Juggler takes one, after `toJugglerProxyOptions`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Proxy {
  pub(super) kind: SetBrowserProxyType,
  pub(super) host: String,
  pub(super) port: u32,
  pub(super) bypass: Vec<String>,
}

impl Proxy {
  pub(super) fn of(proxy: &ProxyConfig) -> Result<Self> {
    let server = proxy.server_origin();
    let url = url::Url::parse(&server)
      .map_err(|error| crate::FerriError::invalid_argument("proxy", format!("{server}: {error}")))?;
    let kind = match url.scheme() {
      "socks5" => SetBrowserProxyType::Socks,
      "socks4" => SetBrowserProxyType::Socks4,
      "https" => SetBrowserProxyType::Https,
      _ => SetBrowserProxyType::Http,
    };
    let bypass = proxy.bypass.as_deref().unwrap_or_default();
    Ok(Self {
      kind,
      host: url.host_str().unwrap_or_default().to_string(),
      port: url.port_or_known_default().unwrap_or(1080).into(),
      bypass: bypass
        .split(',')
        .map(str::trim)
        .filter(|domain| !domain.is_empty())
        .map(str::to_string)
        .collect(),
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_proxy_is_told_as_playwright_tells_it() {
    let proxy = |server: &str| {
      Proxy::of(&ProxyConfig {
        server: server.into(),
        bypass: Some(".example.com, localhost".into()),
        username: None,
        password: None,
      })
      .expect("proxy")
    };
    let socks = proxy("socks5://127.0.0.1:1234");
    assert_eq!(
      (socks.kind, socks.host.as_str(), socks.port),
      (SetBrowserProxyType::Socks, "127.0.0.1", 1234)
    );
    assert_eq!(socks.bypass, [".example.com", "localhost"]);
    assert_eq!(proxy("http://example.com").port, 80);
    assert_eq!(proxy("https://example.com").port, 443);
  }

  #[test]
  fn a_session_cookie_has_no_end() {
    let cookie = |expires| CookieData {
      name: "a".into(),
      value: "1".into(),
      domain: String::new(),
      path: String::new(),
      secure: false,
      http_only: false,
      expires,
      same_site: None,
      url: Some("https://example.com".into()),
      partition_key: None,
    };
    assert_eq!(cookie_options(&cookie(Some(-1.0))).expires, None);
    let kept = cookie_options(&cookie(Some(5.0)));
    assert_eq!((kept.expires, kept.domain, kept.path), (Some(5.0), None, None));
  }
}
