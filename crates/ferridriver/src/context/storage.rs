//! Context cookie jar, `storageState` persistence, and `HttpClient` bridge.

use super::BrowserContext;
use crate::backend::{AnyPage, CookieData};
use crate::error::Result;
use crate::page::Page;

/// Where [`BrowserContext`] reads and writes cookies: the context's live
/// page, or a page of it opened for the purpose and closed after.
struct CookieJar {
  page: AnyPage,
  opened: Option<Page>,
}

impl CookieJar {
  fn page(&self) -> &AnyPage {
    &self.page
  }

  async fn done(self) -> Result<()> {
    match self.opened {
      Some(page) => page.close_impl(None).await,
      None => Ok(()),
    }
  }
}

impl BrowserContext {
  /// Playwright: `browserContext.cookies(urls?)`. All cookies of the
  /// context, or with `urls` set those a request to any of them would carry.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(context: BrowserContext) -> Result<()> {
  /// let all = context.cookies().await?;
  /// let sent = context.cookies().urls(["https://example.com/account"]).await?;
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// Returns an error for a URL that does not parse, or if the context
  /// does not exist or its cookies cannot be read.
  #[track_caller]
  pub fn cookies(&self) -> crate::action::Action<'static, crate::options::CookiesOptions, Vec<CookieData>> {
    let context = self.clone();
    crate::action::Action::new(move |options: crate::options::CookiesOptions| {
      Box::pin(async move { crate::http_client::cookies_for_urls(context.every_cookie().await?, &options.urls) })
    })
  }

  pub(crate) async fn every_cookie(&self) -> Result<Vec<CookieData>> {
    self
      .traced("cookies", serde_json::json!({}), async {
        if let Some((cdp, ctx_id)) = self.cdp_cookie_target(false).await? {
          return cdp.context_cookies(ctx_id.as_deref()).await;
        }
        let Some(jar) = self.cookie_jar(false).await? else {
          return Ok(Vec::new());
        };
        let cookies = jar.page().get_cookies().await;
        let done = jar.done().await;
        cookies.and_then(|cookies| done.map(|()| cookies))
      })
      .await
  }

  /// Export the current storage state of this context: cookies plus a
  /// per-origin snapshot of `localStorage` and, when asked for,
  /// `IndexedDB` and the origin private file system.
  ///
  /// Playwright: `storageState(options?: { path?: string, indexedDB?:
  ///   boolean, opfs?: boolean, credentials?: boolean }): Promise<StorageState>`
  /// (`packages/playwright-core/src/client/browserContext.ts`; server
  /// collection in `server/browserContext.ts`).
  ///
  /// Cookies are read via the existing [`Self::cookies`] surface. Each
  /// live page runs Playwright's `StorageScript.collect` for its origin;
  /// origins with nothing stored are left out. An origin the context
  /// visited that no page is on any more is not collected: upstream
  /// revisits those on a blank page, which this does not do. `opts.path`,
  /// when set, writes the JSON-serialized state (pretty-printed) to disk.
  ///
  /// # Errors
  ///
  /// Returns an error if the context does not exist, cookie retrieval fails,
  /// or (when `path` is set) the file cannot be written.
  #[track_caller]
  pub fn storage_state(
    &self,
  ) -> crate::action::Action<'static, crate::options::StorageStateOptions, crate::options::StorageState> {
    let this = self.clone();
    crate::action::Action::new(move |opts| Box::pin(async move { Box::pin(this.storage_state_impl(Some(opts))).await }))
  }

  pub(crate) async fn storage_state_impl(
    &self,
    opts: Option<crate::options::StorageStateOptions>,
  ) -> Result<crate::options::StorageState> {
    self.ensure_open()?;
    let indexed_db = opts.as_ref().and_then(|o| o.indexed_db).unwrap_or(false);
    let file_system = opts.as_ref().and_then(|o| o.opfs).unwrap_or(false);

    // A context opens lazily, with its first page: one that never had a
    // page has no cookies to read yet, only what it was created with.
    let cookies = if self.is_open().await {
      self.cookies().await?
    } else {
      Vec::new()
    };

    let pages = self.discover_pages().await?;
    let mut origins: Vec<crate::options::OriginState> = Vec::new();
    // Origins whose storage has been read, with or without anything in it.
    let mut read: rustc_hash::FxHashSet<String> = rustc_hash::FxHashSet::default();
    let collect = |page: &Page| {
      crate::selectors::storage_script_call(
        page.inner().kind(),
        &format!(
          "script.collect({{ indexedDB: {indexed_db}, opfs: {file_system} }}).then(storage => ({{ origin: location.origin, ...storage }}))"
        ),
      )
    };
    let parse = |raw: &serde_json::Value| {
      raw
        .as_str()
        .and_then(|s| serde_json::from_str::<crate::options::OriginState>(s).ok())
        .filter(|state| !state.origin.is_empty() && state.origin != "null")
    };

    for page in &pages {
      let raw = match page.inner().evaluate(&collect(page)).await {
        Ok(Some(raw)) => raw,
        // What was asked for and could not be read is an error, as it is
        // upstream once the origin is retried on a blank page. Anything
        // else is a page with no storage to speak of: an opaque origin,
        // or one caught mid-navigation.
        Err(error) if error.to_string().contains("Unable to serialize") => return Err(error),
        Ok(None) | Err(_) => continue,
      };
      let Some(state) = parse(&raw) else { continue };
      if read.insert(state.origin.clone()) && state.has_storage() {
        origins.push(state);
      }
    }

    // Playwright's `visitOrigins`: what the context visited and no live
    // page is on any more (a closed page, a page that navigated away, a
    // cross-origin frame) is read from a page of its own.
    let unread: Vec<String> = self
      .state
      .read()
      .await
      .visited_origins
      .of(&self.key.to_composite())
      .into_iter()
      .filter(|origin| !read.contains(origin))
      .collect();
    if !unread.is_empty() && self.is_open().await {
      let page = self.open_storage_page().await?;
      let visited = async {
        for origin in &unread {
          page.goto_blank_origin(origin).await?;
          let Some(raw) = page.inner().evaluate(&collect(&page)).await? else {
            continue;
          };
          if let Some(state) = parse(&raw).filter(crate::options::OriginState::has_storage) {
            origins.push(state);
          }
        }
        Ok::<(), crate::error::FerriError>(())
      }
      .await;
      let _ = page.close_impl(None).await;
      visited?;
    }

    let credentials = match opts.as_ref().and_then(|o| o.credentials) {
      Some(true) => Some(
        self
          .credentials()
          .get(crate::credentials::CredentialFilter::default())
          .await,
      ),
      _ => None,
    };
    let state = crate::options::StorageState {
      cookies,
      origins,
      credentials,
    };

    if let Some(opts) = opts
      && let Some(path) = opts.path
    {
      let json = serde_json::to_string_pretty(&state)
        .map_err(|e| crate::error::FerriError::Backend(format!("storageState: serialize JSON: {e}")))?;
      if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
      {
        tokio::fs::create_dir_all(parent)
          .await
          .map_err(|e| crate::error::FerriError::io(format!("storageState: mkdir {}", parent.display()), e))?;
      }
      tokio::fs::write(&path, json)
        .await
        .map_err(|e| crate::error::FerriError::io(format!("storageState: write {}", path.display()), e))?;
    }

    Ok(state)
  }

  /// Replace this context's storage state with `state`, clearing existing
  /// cookies and localStorage first. Mirrors Playwright 1.59's
  /// `browserContext.setStorageState(state)` —
  /// `/tmp/playwright/packages/playwright-core/src/client/browserContext.ts`.
  ///
  /// `state` is what [`Self::storage_state`] gave, or the path it was written
  /// to. The cookies are cleared and re-seeded; each origin's localStorage is
  /// cleared on any live page for that origin before the new items are applied.
  ///
  /// # Errors
  ///
  /// Returns an error if the state cannot be read, the context has no page to
  /// act through, or clearing / applying cookies or localStorage fails.
  pub async fn set_storage_state(&self, state: impl Into<crate::options::StorageStateInput>) -> Result<()> {
    self.ensure_open()?;
    let state = &state.into().value()?;
    let was_open = self.is_open().await;
    if was_open {
      // Clear current cookies for the whole context.
      self.clear_cookies().await?;

      // Clear localStorage on every live page (each in its own origin scope).
      let pages = self.discover_pages().await?;
      for page in &pages {
        let _ = page.inner().evaluate("localStorage.clear()").await;
      }
    }

    // A context opens in the browser with its first page when non-empty storage
    // needs a live page or backend context.
    Box::pin(self.restore_storage_state(state, was_open)).await?;
    self.credentials().restore(state_credentials(state)?).await
  }

  /// Write `state` into the context through a page of its own, as
  /// Playwright's `setStorageState` does: cookies, then each origin's
  /// storage from a document of that origin. With `reset`, every origin
  /// the context visited is emptied too, so what `state` holds is all
  /// that remains.
  pub(crate) async fn restore_storage_state(&self, state: &serde_json::Value, reset: bool) -> Result<()> {
    let composite = self.key.to_composite();
    let cookies = parse_storage_cookies(state);
    let entries: Vec<(&str, &serde_json::Value)> = state
      .get("origins")
      .and_then(|v| v.as_array())
      .into_iter()
      .flatten()
      .filter_map(|entry| {
        let origin = entry.get("origin").and_then(|v| v.as_str())?;
        (!origin.is_empty()).then_some((origin, entry))
      })
      .collect();
    let emptied: Vec<String> = if reset {
      let visited = self.state.read().await.visited_origins.of(&composite);
      visited
        .into_iter()
        .filter(|origin| !entries.iter().any(|(restored, _)| restored == origin))
        .collect()
    } else {
      Vec::new()
    };

    // Fast path (Playwright #44461 / #44359): on a brand-new context with no
    // origin storage to restore or clear, avoid spawning and closing a
    // throwaway `open_storage_page()` altogether.
    if entries.is_empty() && emptied.is_empty() {
      if !cookies.is_empty() {
        self.write_cookies_raw(cookies).await?;
      }
      if reset {
        self
          .state
          .read()
          .await
          .visited_origins
          .replace(&composite, std::iter::empty::<String>());
      }
      return Ok(());
    }

    // Ensure the backend context exists before opening a storage page (e.g.
    // `setStorageState` called before the first `newPage`).
    Box::pin(self.ensure_backend_context()).await?;
    let page = self.open_storage_page().await?;
    let restored = async {
      if !cookies.is_empty() {
        self.write_cookies_raw(cookies).await?;
      }
      for origin in &emptied {
        page.restore_origin_storage(origin, None, reset).await?;
      }
      for (origin, entry) in &entries {
        page.restore_origin_storage(origin, Some(entry), reset).await?;
      }
      Ok::<(), crate::error::FerriError>(())
    }
    .await;
    let _ = page.close_impl(None).await;
    restored?;

    self
      .state
      .read()
      .await
      .visited_origins
      .replace(&composite, entries.iter().map(|(origin, _)| (*origin).to_string()));
    Ok(())
  }

  /// A page of this context that nothing else is told about: it is in
  /// no page list, raises no `page` event, and carries none of the
  /// context's routes, scripts or recordings. Playwright's
  /// `newPage(forStorageState)`, for reading and writing storage from a
  /// document of each origin without borrowing a page the caller holds.
  pub(crate) async fn open_storage_page(&self) -> Result<Page> {
    let plan = self.state.read().await.page_open_plan(&self.key)?;
    let page = Box::pin(
      plan
        .browser
        .new_page("about:blank", plan.browser_context_id.as_deref(), None),
    )
    .await?;
    Ok(Page::new(page))
  }

  /// Add cookies to this context.
  ///
  /// # Errors
  ///
  /// Returns an error if the context does not exist or setting cookies fails.
  pub async fn add_cookies(&self, cookies: impl IntoIterator<Item = CookieData>) -> Result<()> {
    let cookies: Vec<CookieData> = cookies.into_iter().collect();
    let count = cookies.len();
    self
      .traced("addCookies", serde_json::json!({ "cookies": count }), async move {
        if cookies.is_empty() {
          return Ok(());
        }
        // Playwright resolves a cookie's `url` here, not in the browser.
        let cookies = cookies
          .into_iter()
          .map(crate::http_client::rewrite_cookie)
          .collect::<Result<Vec<_>>>()?;
        self.write_cookies_raw(cookies).await
      })
      .await
  }

  /// Write pre-validated cookies into the context: one batched `Storage.setCookies`
  /// on CDP (without needing to spawn a storage page), or per-cookie via `cookie_jar`
  /// on other backends.
  async fn write_cookies_raw(&self, cookies: Vec<CookieData>) -> Result<()> {
    if cookies.is_empty() {
      return Ok(());
    }
    if let Some((cdp, ctx_id)) = self.cdp_cookie_target(true).await? {
      return cdp.add_context_cookies(ctx_id.as_deref(), &cookies).await;
    }
    // Before the first page Playwright still sets them, on the browser
    // context itself, so a spec may seed cookies first.
    let Some(jar) = self.cookie_jar(true).await? else {
      return Ok(());
    };
    let mut outcome = Ok(());
    for cookie in cookies {
      outcome = jar.page().set_cookie(cookie).await;
      if outcome.is_err() {
        break;
      }
    }
    outcome.and(jar.done().await)
  }

  /// Resolve a direct CDP browser-level cookie target (`Storage.getCookies` /
  /// `Storage.setCookies` / `Storage.clearCookies`) so cookie operations avoid
  /// opening throwaway pages or paying N sequential per-cookie RTTs.
  async fn cdp_cookie_target(&self, create: bool) -> Result<Option<(crate::backend::cdp::CdpBrowser, Option<String>)>> {
    if create {
      Box::pin(self.ensure_backend_context()).await?;
    }
    let state = self.state.read().await;
    let Ok(plan) = state.page_open_plan(&self.key) else {
      return Ok(None);
    };
    let crate::backend::AnyBrowser::Cdp(cdp) = plan.browser else {
      return Ok(None);
    };
    if &*self.key.context != "default" && plan.browser_context_id.is_none() {
      return Ok(None);
    }
    Ok(Some((cdp, plan.browser_context_id)))
  }

  /// The context-bound HTTP client backing Playwright's
  /// `context.request` / `page.request`
  /// (`/tmp/playwright/packages/playwright-core/src/client/browserContext.ts:76`,
  /// server: `server/fetch.ts::BrowserContextAPIRequestContext`). Shares
  /// this context's cookie jar in both directions: outgoing requests
  /// carry the context's matching cookies, and every `Set-Cookie` in a
  /// response (including redirect hops) lands back in the browser.
  /// `baseURL`, `extraHTTPHeaders`, `userAgent`, and
  /// `ignoreHTTPSErrors` context options are read live per request.
  ///
  /// Each call mints a fresh handle; all state that matters (cookies,
  /// options) lives in the browser/context, so every handle behaves
  /// identically — the Playwright `page.request === context.request`
  /// identity holds semantically, not by object identity.
  #[must_use]
  pub fn request(&self) -> crate::http_client::HttpClient {
    let context = self.clone();
    crate::http_client::HttpClient::context_bound(std::sync::Arc::new(self.clone()))
      .with_context(self.clone())
      .with_live_http_credentials(std::sync::Arc::new(move || {
        let context = context.clone();
        Box::pin(async move {
          let state = context.state.read().await;
          state
            .get_context_options(&context.key.to_composite())
            .and_then(|options| options.http_credentials)
            .unwrap_or_default()
        })
      }))
      .with_live_proxy(std::sync::Arc::new({
        let context = self.clone();
        move || {
          let context = context.clone();
          Box::pin(async move { context.state.read().await.effective_proxy(&context.key.to_composite()) })
        }
      }))
      .with_live_tls(std::sync::Arc::new({
        let context = self.clone();
        move || {
          let context = context.clone();
          Box::pin(async move {
            let state = context.state.read().await;
            let opts = state
              .get_context_options(&context.key.to_composite())
              .unwrap_or_default();
            (opts.client_certificates.unwrap_or_default(), opts.ca_certs)
          })
        }
      }))
      .with_live_navigation_policy(std::sync::Arc::new({
        let context = self.clone();
        move || {
          let context = context.clone();
          Box::pin(async move { context.navigation_policy().await })
        }
      }))
  }

  /// Playwright: `context.clearCookies(options?: { name?, domain?, path?
  /// })`. Without a filter every cookie goes; with one, those matching
  /// all of it. Filters chain as setters, each a string or regex:
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// context.clear_cookies().await?;
  /// context.clear_cookies().name("session").domain("example.com").await?;
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// Returns an error if the context does not exist, a filter's regex
  /// does not compile, or clearing cookies fails.
  #[track_caller]
  pub fn clear_cookies(&self) -> crate::action::Action<'_, crate::backend::ClearCookieOptions, ()> {
    crate::action::Action::new(move |opts| Box::pin(async move { self.clear_cookies_impl(&opts).await }))
  }

  pub(crate) async fn clear_cookies_impl(&self, options: &crate::backend::ClearCookieOptions) -> Result<()> {
    if options.is_empty() {
      self.clear_all_cookies().await
    } else {
      self.clear_cookies_matching(options).await
    }
  }

  async fn clear_all_cookies(&self) -> Result<()> {
    self
      .traced("clearCookies", serde_json::json!({}), async {
        if let Some((cdp, ctx_id)) = self.cdp_cookie_target(false).await? {
          return cdp.clear_context_cookies(ctx_id.as_deref()).await;
        }
        let Some(jar) = self.cookie_jar(false).await? else {
          return Ok(());
        };
        let cleared = jar.page().clear_cookies().await;
        cleared.and(jar.done().await)
      })
      .await
  }

  async fn clear_cookies_matching(&self, options: &crate::backend::ClearCookieOptions) -> Result<()> {
    let filter = options.compile()?;
    let Some(jar) = self.cookie_jar(false).await? else {
      return Ok(());
    };
    let kept = async {
      let page = jar.page();
      let cookies = page.get_cookies().await?;
      page.clear_cookies().await?;
      for c in cookies {
        if !filter.matches(&c) {
          page.set_cookie(c).await?;
        }
      }
      Ok(())
    }
    .await;
    kept.and(jar.done().await)
  }

  /// A page to read and write this context's cookies through: its live
  /// page, or, before it has one, a page of it nothing else sees, when
  /// the context exists in the browser or `create` asks that it does.
  /// Playwright keeps cookies on the browser context, so they are there
  /// before any page.
  async fn cookie_jar(&self, create: bool) -> Result<Option<CookieJar>> {
    let live = {
      let state = self.state.read().await;
      state
        .context(&self.name)
        .ok()
        .and_then(|ctx| ctx.active_page().cloned())
    };
    if let Some(page) = live {
      return Ok(Some(CookieJar { page, opened: None }));
    }
    if create {
      Box::pin(self.ensure_backend_context()).await?;
    } else {
      let made = self
        .state
        .read()
        .await
        .page_open_plan(&self.key)
        .is_ok_and(|plan| plan.browser_context_id.is_some());
      if !made {
        return Ok(None);
      }
    }
    let opened = self.open_storage_page().await?;
    Ok(Some(CookieJar {
      page: opened.inner().clone(),
      opened: Some(opened),
    }))
  }

  /// Delete the cookies called `name`, of every domain or of `.domain(..)`.
  ///
  /// # Errors
  ///
  /// Returns an error if the context does not exist or deleting fails.
  #[track_caller]
  pub fn delete_cookie(
    &self,
    name: impl AsRef<str>,
  ) -> crate::action::Action<'static, crate::options::DeleteCookieOptions, ()> {
    self.delete_cookie_action(name.as_ref())
  }

  #[track_caller]
  fn delete_cookie_action(
    &self,
    name: &str,
  ) -> crate::action::Action<'static, crate::options::DeleteCookieOptions, ()> {
    let (context, name) = (self.clone(), name.to_owned());
    crate::action::Action::new(move |options: crate::options::DeleteCookieOptions| {
      Box::pin(async move {
        let state = context.state.read().await;
        let state = state.context(&context.name)?;
        state.delete_cookie(&name, options.domain.as_deref()).await
      })
    })
  }
}

/// The site a cookie is kept for: its name, or the object Chromium has for
/// it since 129.
pub(crate) fn partition_site(key: &serde_json::Value) -> Option<String> {
  let site = key.get("topLevelSite").unwrap_or(key).as_str()?;
  (!site.is_empty()).then(|| site.to_string())
}

/// Parse cookies from a serialized `StorageState` JSON object.
pub(crate) fn parse_storage_cookies(state: &serde_json::Value) -> Vec<CookieData> {
  let Some(cookies) = state.get("cookies").and_then(|v| v.as_array()) else {
    return Vec::new();
  };
  cookies
    .iter()
    .map(|c| CookieData {
      name: c.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
      value: c.get("value").and_then(|v| v.as_str()).unwrap_or("").to_string(),
      domain: c.get("domain").and_then(|v| v.as_str()).unwrap_or("").to_string(),
      path: c.get("path").and_then(|v| v.as_str()).unwrap_or("/").to_string(),
      secure: c.get("secure").and_then(serde_json::Value::as_bool).unwrap_or(false),
      http_only: c.get("httpOnly").and_then(serde_json::Value::as_bool).unwrap_or(false),
      expires: c.get("expires").and_then(serde_json::Value::as_f64),
      same_site: c
        .get("sameSite")
        .and_then(|v| v.as_str())
        .and_then(|v| v.parse::<crate::backend::SameSite>().ok()),
      url: None,
      partition_key: c.get("partitionKey").and_then(partition_site),
    })
    .collect()
}

/// The `WebAuthn` credentials of a storage state, none when it has no
/// `credentials` key.
pub(super) fn state_credentials(state: &serde_json::Value) -> Result<Vec<crate::credentials::VirtualCredential>> {
  match state.get("credentials") {
    None | Some(serde_json::Value::Null) => Ok(Vec::new()),
    Some(list) => <Vec<crate::credentials::VirtualCredential> as serde::Deserialize>::deserialize(list)
      .map_err(|e| crate::error::FerriError::invalid_argument("storageState", format!("credentials: {e}"))),
  }
}

/// The browser side of the context-bound HTTP client
/// ([`BrowserContext::request`]): cookie reads/writes go through the
/// context's cookie surface, defaults come live from the stored context
/// options (so `setExtraHTTPHeaders` after client creation is visible,
/// matching Playwright's per-request `_defaultOptions()` read).
impl crate::http_client::ContextBridge for BrowserContext {
  fn defaults(&self) -> crate::http_client::BridgeFuture<'_, crate::http_client::ContextDefaults> {
    Box::pin(async move {
      let (opts, browser_agent) = {
        let state = self.state.read().await;
        let opts = state.get_context_options(&self.key.to_composite()).unwrap_or_default();
        let browser = state.instance_browser(&self.key.instance);
        (opts, browser.and_then(crate::backend::AnyBrowser::user_agent))
      };
      Ok::<_, crate::http_client::FetchError>(crate::http_client::ContextDefaults {
        base_url: opts.base_url,
        extra_http_headers: opts
          .extra_http_headers
          .map_or_default(|headers| headers.into_iter().collect()),
        user_agent: opts.user_agent.or(browser_agent),
        ignore_https_errors: opts.ignore_https_errors.unwrap_or(false),
      })
    })
  }

  fn cookies(&self) -> crate::http_client::BridgeFuture<'_, Vec<CookieData>> {
    Box::pin(async move {
      match BrowserContext::cookies(self).await {
        Ok(cookies) => Ok(cookies),
        // A context materializes in BrowserState on its first page open;
        // until then (`browser.newContext()` + immediate `context.request`)
        // its cookie jar is simply empty.
        Err(crate::error::FerriError::InvalidArgument { .. }) => Ok(Vec::new()),
        Err(e) => Err(crate::http_client::FetchError::Bridge(e.to_string())),
      }
    })
  }

  fn add_cookies(&self, cookies: Vec<CookieData>) -> crate::http_client::BridgeFuture<'_, ()> {
    Box::pin(async move {
      BrowserContext::add_cookies(self, cookies)
        .await
        .map_err(|e| crate::http_client::FetchError::Bridge(e.to_string()))
    })
  }
}

#[cfg(test)]
mod storage_tests {
  use super::parse_storage_cookies;

  #[test]
  fn parse_storage_cookies_handles_empty_and_populated_states() {
    assert_eq!(
      parse_storage_cookies(&serde_json::json!({})),
      [] as [crate::backend::CookieData; 0]
    );
    assert_eq!(
      parse_storage_cookies(&serde_json::json!({ "cookies": [], "origins": [] })),
      [] as [crate::backend::CookieData; 0]
    );

    let parsed = parse_storage_cookies(&serde_json::json!({
      "cookies": [{
        "name": "sid",
        "value": "abc",
        "domain": "example.com",
        "path": "/app",
        "secure": true,
        "httpOnly": true,
        "expires": 123_456.0,
        "sameSite": "Strict"
      }]
    }));
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].name, "sid");
    assert_eq!(parsed[0].value, "abc");
    assert_eq!(parsed[0].domain, "example.com");
    assert_eq!(parsed[0].path, "/app");
    assert!(parsed[0].secure);
    assert!(parsed[0].http_only);
    assert_eq!(parsed[0].expires, Some(123_456.0));
    assert_eq!(parsed[0].same_site, Some(crate::backend::SameSite::Strict));
  }
}
