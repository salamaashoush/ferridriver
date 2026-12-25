//! Playwright `WebKit` browser handle.
//!
//! Owns the spawned `pw_run.sh` child, the [`Connection`], and the root
//! browser [`Session`]. Launch flow mirrors `WKBrowser`:
//!
//! 1. Spawn `pw_run.sh --inspector-pipe [--headless]` with fd 3/4 wired
//!    to a socketpair pair.
//! 2. `Playwright.enable` handshake on the root session.
//! 3. `Playwright.createContext` / `createPage` per page.
//!
//! Clones share an owner that retains the child, transport and downloads
//! directory through startup failures and retryable cleanup.

use super::ConnectionError;
use super::connection::{Connection, Session};
use super::launcher::{LaunchConfig, LaunchError};
use super::page::WebKitPage;
use crate::backend::AnyPage;
use crate::error::{FerriError, Result};
use ferridriver_webkit_proto::{WebKitEvent, playwright};
use std::sync::{Arc, Mutex};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BrowserError {
  #[error("launch: {0}")]
  Launch(#[from] LaunchError),
  #[error("connection: {0}")]
  Connection(#[from] ConnectionError),
  #[error("io: {0}")]
  Io(#[from] std::io::Error),
  #[error("json: {0}")]
  Json(#[from] serde_json::Error),
  #[error("protocol: {0}")]
  Protocol(String),
}

impl From<BrowserError> for FerriError {
  fn from(e: BrowserError) -> Self {
    match e {
      BrowserError::Launch(LaunchError::BinaryNotFound | LaunchError::ExecutableNotFound(_)) => {
        FerriError::not_installed(e.to_string())
      },
      e => FerriError::backend(e.to_string()),
    }
  }
}

/// Playwright `WebKit` browser. Cloneable; clones share the child + connection.
#[derive(Clone)]
pub struct WebKitBrowser {
  inner: Arc<BrowserInner>,
}

struct BrowserInner {
  conn: Arc<Connection>,
  root: Session,
  handle: Arc<crate::backend::piped_owner::PipedOwner<Connection>>,
  /// Pages created through this browser. `pages()` snapshots it; the
  /// PW `WebKit` protocol has no page-list RPC.
  pages: Arc<Mutex<Vec<WebKitPage>>>,
  /// Context every page lands in when the caller passes no explicit
  /// `browserContextId`.
  ///
  /// A persistent profile uses the implicit context (no protocol ID).
  /// An ephemeral launch creates an isolated default context explicitly.
  default_context: Option<Arc<str>>,
  /// The id a kept profile's context has in events. Commands for it name
  /// none.
  profile_context: std::sync::OnceLock<String>,
  /// PW `WebKit` build revision (e.g. `"webkit-playwright/2272"`),
  /// derived from the binary path — a real build identifier, not a
  /// placeholder.
  version: Arc<str>,
  /// Per-context options stash, keyed by `browserContextId`. Populated
  /// by [`WebKitBrowser::new_context_with_options`]; consumed by
  /// [`WebKitPage::attach`] to apply per-page overrides before the
  /// initial document becomes scriptable.
  context_options: Arc<Mutex<rustc_hash::FxHashMap<String, crate::options::BrowserContextOptions>>>,
  /// Directory the browser writes downloads into; download behavior is
  /// per-context on the `WebKit` protocol, so every created context gets
  /// a `Playwright.setDownloadBehavior` pointing here.
  downloads_dir: Arc<std::path::Path>,
  /// Popup announcement subscriptions (see
  /// [`crate::backend::PopupInfo`]) fed by the
  /// `Playwright.pageProxyCreated` listener.
  popup_taps: crate::backend::PopupTaps,
  /// Ownership ledger between `create_page` and the popup listener —
  /// `noopener` windows fire `pageProxyCreated` WITHOUT `openerId`,
  /// exactly like our own `Playwright.createPage` proxies, and the
  /// event can beat the create response (see
  /// [`crate::backend::CreateLedger`]).
  create_ledger: Arc<crate::backend::CreateLedger<ParkedProxy>>,
  /// Popups the listener has seen open and the pump has not yet
  /// registered.
  popups: crate::backend::PopupWatch,
}

/// A `pageProxyCreated` without `openerId` observed while a
/// `Playwright.createPage` was in flight — held until the flush decides
/// whether it is a `noopener` popup.
#[derive(Clone)]
struct ParkedProxy {
  proxy_id: String,
  context_id: Option<String>,
  claim: Arc<crate::backend::PopupClaim>,
}

impl WebKitBrowser {
  /// Resolves once the connection to the browser has ended.
  pub fn closed(&self) -> futures::future::BoxFuture<'static, ()> {
    self.inner.conn.closed()
  }

  /// Spawn a Playwright `WebKit` child and complete `Playwright.enable`.
  ///
  /// # Errors
  ///
  /// Returns an error when locating or spawning the browser or setting up its pipe fails, when the
  /// `Playwright.enable`, `Playwright.createContext` or `Playwright.setDownloadBehavior` command
  /// fails, or when a persistent profile does not open its startup page within 10 seconds or
  /// attaching to it fails.
  pub async fn launch(config: &LaunchConfig) -> std::result::Result<Self, BrowserError> {
    let SpawnedBrowser {
      handle,
      conn,
      downloads_dir,
      version,
    } = spawn_browser_process(config)?;
    let root = conn.browser_session();
    let startup_events = config.user_data_dir.as_ref().map(|_| root.events());
    root.send(&playwright::Enable {}).await?;

    let default_context = if config.user_data_dir.is_some() {
      None
    } else {
      let created = root.send(&playwright::CreateContext::default()).await?;
      Some(Arc::<str>::from(created.browser_context_id))
    };

    let download_path = downloads_dir.to_string_lossy();
    root
      .send(&playwright::SetDownloadBehavior {
        behavior: Some(playwright::Behavior::Allow),
        download_path: Some(&download_path),
        browser_context_id: default_context.as_deref(),
      })
      .await?;

    let pages: Arc<Mutex<Vec<WebKitPage>>> = Arc::new(Mutex::new(Vec::new()));
    let download_events = root.events();

    let (popups, passes) = crate::backend::PopupWatch::with_barrier();
    let browser = WebKitBrowser {
      inner: Arc::new(BrowserInner {
        conn,
        root,
        handle,
        pages,
        default_context,
        profile_context: std::sync::OnceLock::new(),
        version,
        context_options: Arc::new(Mutex::new(rustc_hash::FxHashMap::default())),
        downloads_dir,
        popup_taps: Arc::new(Mutex::new(Vec::new())),
        create_ledger: Arc::new(crate::backend::CreateLedger::default()),
        popups,
      }),
    };
    if let Some(mut events) = startup_events {
      let started = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while let Some(event) = events.recv().await {
          if let Some(WebKitEvent::PlaywrightPageProxyCreated(created)) = event.event() {
            return Some(created);
          }
        }
        None
      })
      .await
      .ok()
      .flatten()
      .ok_or_else(|| BrowserError::Protocol("persistent context did not open a startup page".into()))?;
      let _ = browser.inner.profile_context.set(started.browser_context_id);
      let proxy = browser.inner.conn.page_proxy_session(started.page_proxy_id);
      let page = WebKitPage::attach(&browser, proxy, None, false).await?;
      browser
        .inner
        .pages
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(page);
    }
    let (shutdown, stopping) = tokio::sync::watch::channel(false);
    let downloads = spawn_download_listener(
      &browser.inner.root,
      download_events,
      Arc::clone(&browser.inner.pages),
      Arc::clone(&browser.inner.downloads_dir),
      stopping.clone(),
    );
    let popups = browser.spawn_popup_listener(stopping, passes);
    browser
      .inner
      .handle
      .install_observers(crate::backend::transport_tasks::TransportTasks::new(
        shutdown,
        vec![downloads, popups],
      ));
    Ok(browser)
  }

  pub(crate) fn popup_taps(&self) -> crate::backend::PopupTaps {
    Arc::clone(&self.inner.popup_taps)
  }

  /// Resolves once every popup the browser announced before this call has
  /// been registered. A link that opens a window asks the UI process for a
  /// policy decision first, and only creates the window once the answer is
  /// back in its web process, after the click has returned. So each page's
  /// web process is asked something twice: its first reply comes after the
  /// UI process has read what the link asked, its second after the answer
  /// created the window, which the UI process announces as it does.
  pub(crate) async fn popups_settled(&self) -> crate::error::Result<()> {
    let pages: Vec<WebKitPage> = self
      .inner
      .pages
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone();
    let round_trips = pages.iter().filter(|page| !page.is_closed()).map(|page| async {
      page.web_process_round_trip().await?;
      page.web_process_round_trip().await
    });
    for answer in futures::future::join_all(round_trips).await {
      if let Err(error) = answer {
        tracing::debug!(%error, "a page closed while its popups were being counted");
      }
    }
    self
      .inner
      .root
      .send(&playwright::GetInfo {})
      .await
      .map_err(|error| crate::error::FerriError::backend(error.to_string()))?;
    self.inner.popups.settled().await;
    Ok(())
  }

  /// A page the browser closed, by `window.close()` or otherwise, is
  /// closed here too, as `wkBrowser._onPageProxyDestroyed` closes it: the
  /// page answers nothing again, and its `close` event is what tells the
  /// context.
  fn page_proxy_destroyed(&self, proxy_id: &str) {
    let gone = {
      let mut pages = self
        .inner
        .pages
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      let index = pages.iter().position(|page| page.page_proxy_id() == proxy_id);
      index.map(|index| pages.remove(index))
    };
    if let Some(page) = gone {
      page.dispose_local();
    }
  }

  /// Watch `Playwright.pageProxyCreated` for pages the BROWSER opened.
  /// `openerId` is only set for `window.open()` pages (protocol doc),
  /// so our own `Playwright.createPage` proxies — which fire the same
  /// event without it — are left to the `new_page` flow. Mirrors
  /// `wkBrowser.ts::_onPageProxyCreated`, which resolves the opener
  /// from the same field.
  fn spawn_popup_listener(
    &self,
    mut stopping: tokio::sync::watch::Receiver<bool>,
    mut passes: crate::backend::BarrierPasses,
  ) -> tokio::task::JoinHandle<()> {
    let mut rx = self.inner.root.events();
    let browser = Arc::downgrade(&self.inner);
    let mut flush_rx = self.inner.create_ledger.take_flush_rx();
    tokio::spawn(async move {
      let mut popups = tokio::task::JoinSet::new();
      loop {
        let env = tokio::select! {
          biased;
          _ = stopping.wait_for(|stopping| *stopping) => break,
          result = popups.join_next(), if !popups.is_empty() => {
            if let Some(Err(error)) = result {
              tracing::warn!(%error, "WebKit popup attachment task failed");
            }
            continue;
          },
          flushed = flush_rx.recv() => {
            if flushed.is_none() { break; }
            let Some(inner) = browser.upgrade() else { break };
            let browser = WebKitBrowser { inner };
            for parked in browser.inner.create_ledger.take_unowned_parked() {
              popups.spawn(browser.claim_popup_proxy(parked.proxy_id, parked.context_id, None, parked.claim));
            }
            continue;
          },
          env = rx.recv() => match env { Some(env) => env, None => break },
          // After the events: a barrier pass is answered only once every
          // event queued ahead of it has been handled, which is what lets
          // a caller know each popup announced so far is counted in flight.
          Some(pass) = passes.recv() => {
            if pass.send(()).is_err() {
              tracing::debug!("popup barrier caller went away");
            }
            continue;
          },
        };
        let Some(inner) = browser.upgrade() else { break };
        let browser = WebKitBrowser { inner };
        let created = match env.event() {
          Some(WebKitEvent::PlaywrightPageProxyDestroyed(gone)) => {
            browser.page_proxy_destroyed(&gone.page_proxy_id);
            continue;
          },
          Some(WebKitEvent::PlaywrightPageProxyCreated(created)) => created,
          _ => continue,
        };
        let proxy_id = created.page_proxy_id;
        let opener = created.opener_id;
        let context_id = Some(created.browser_context_id);
        let claim = browser.inner.popups.in_flight.claim();
        if opener.is_none() {
          let parked = ParkedProxy {
            proxy_id: proxy_id.clone(),
            context_id: context_id.clone(),
            claim: Arc::clone(&claim),
          };
          if !browser.inner.create_ledger.try_claim_ownerless(&proxy_id, parked) {
            continue;
          }
        }
        popups.spawn(browser.claim_popup_proxy(proxy_id, context_id, opener, claim));
      }
      popups.abort_all();
      while let Some(result) = popups.join_next().await {
        if let Err(error) = result
          && !error.is_cancelled()
        {
          tracing::warn!(%error, "WebKit popup attachment task failed during close");
        }
      }
    })
  }

  /// Attach one browser-created page proxy as a popup and announce it.
  /// Spawned off the listener loop — attach is a multi-command
  /// round-trip and the loop must keep consuming root events.
  fn claim_popup_proxy(
    &self,
    proxy_id: String,
    context_id: Option<String>,
    opener: Option<String>,
    claim: Arc<crate::backend::PopupClaim>,
  ) -> impl std::future::Future<Output = ()> + Send + 'static {
    let proxy = self.inner.conn.page_proxy_session(proxy_id.clone());
    let attach = WebKitPage::attach(self, proxy, context_id.clone(), true);
    let pages = Arc::clone(&self.inner.pages);
    let taps = Arc::clone(&self.inner.popup_taps);
    // The launch-minted default context is "default" at the state layer,
    // and so is a kept profile's; popups in it carry no context id upward.
    let own = self.inner.default_context.as_deref();
    let own = own.or_else(|| self.inner.profile_context.get().map(String::as_str));
    let browser_context_id = context_id.filter(|id| Some(id.as_str()) != own);
    async move {
      match attach.await {
        Ok(page) => {
          if let Ok(mut pages) = pages.lock() {
            pages.push(page.clone());
          }
          let delivered = crate::backend::push_popup(
            &taps,
            crate::backend::PopupInfo {
              page: AnyPage::WebKit(page.clone()),
              browser_context_id,
              opener_target_id: opener,
              claim,
            },
          );
          if !delivered {
            tracing::debug!("webkit popup {proxy_id} observed with no pump subscribed");
            let _ = page.resume_popup().await;
          }
        },
        Err(e) => {
          tracing::debug!("webkit popup attach failed for {proxy_id}: {e}");
        },
      }
    }
  }

  #[must_use]
  pub fn version(&self) -> String {
    self.inner.version.to_string()
  }

  #[must_use]
  pub fn root(&self) -> &Session {
    &self.inner.root
  }

  #[must_use]
  pub fn connection(&self) -> &Arc<Connection> {
    &self.inner.conn
  }

  /// Create an ephemeral browser context with proxy-only options.
  /// Equivalent to [`Self::new_context_with_options`] with the full
  /// options bag stripped to just the proxy field — kept for state.rs's
  /// legacy `new_context(None)` callsite.
  ///
  async fn create_raw_context(&self, proxy: Option<&crate::options::ProxyConfig>) -> Result<String> {
    // Windows WebKit's curl resolves names locally for `socks5://`;
    // Playwright's `socks5h://` hands them to the proxy (`wkBrowser.ts`).
    let server = proxy.map(|proxy| {
      let server = proxy.server_origin();
      if cfg!(windows) {
        server.replacen("socks5://", "socks5h://", 1)
      } else {
        server
      }
    });
    let bypass = proxy.and_then(crate::options::ProxyConfig::bypass_list);
    let command = playwright::CreateContext {
      proxy_server: server.as_deref(),
      proxy_bypass_list: bypass.as_deref(),
      enable_storage_partitioning: None,
    };
    Ok(self.send(&command).await?.browser_context_id)
  }

  async fn send<C: ferridriver_webkit_proto::Command>(&self, command: &C) -> Result<C::Response> {
    Ok(self.inner.root.send(command).await.map_err(BrowserError::from)?)
  }

  async fn set_download_behavior(&self, context: &str, behavior: playwright::Behavior) -> Result<()> {
    let command = playwright::SetDownloadBehavior {
      behavior: Some(behavior),
      download_path: Some(&self.inner.downloads_dir.to_string_lossy()),
      browser_context_id: Some(context),
    };
    self.send(&command).await.map(|_| ())
  }

  /// # Errors
  ///
  /// Returns an error when the `Playwright.createContext` or `Playwright.setDownloadBehavior`
  /// command fails, or when the `Playwright.createContext` reply carries no context id.
  pub async fn new_context(&self, proxy: Option<&crate::options::ProxyConfig>) -> Result<String> {
    let ctx_id = self.create_raw_context(proxy).await?;
    // Download behavior is per-context on the WebKit protocol
    // (Playwright's WKBrowserContext.initialize sends it for every
    // context) — without it, downloads in a fresh context are denied
    // and terminate as 'cancelled'.
    self.set_download_behavior(&ctx_id, playwright::Behavior::Allow).await?;
    Ok(ctx_id)
  }

  /// Create a context with the full `BrowserContextOptions` bag.
  ///
  /// Sends `Playwright.createContext` for the proxy fields, then
  /// `Playwright.setLanguages` if `locale` is set (mirroring
  /// `WKBrowserContext.initialize`), then stashes the options so
  /// [`Self::new_page`] / [`WebKitPage::attach`] can apply per-page
  /// overrides (userAgent, timezone, JS-disabled, bypassCSP, offline,
  /// permissions, extraHTTPHeaders) on the target session BEFORE the
  /// initial about:blank document becomes scriptable.
  ///
  /// # Errors
  ///
  /// Returns an error when [`Self::new_context`] fails, or when the
  /// `Playwright.setDownloadBehavior` (for `accept_downloads: Some(false)`) or
  /// `Playwright.setIgnoreCertificateErrors` or `Playwright.setLanguages` command fails.
  pub async fn new_context_with_options(
    &self,
    options: Option<&crate::options::BrowserContextOptions>,
  ) -> Result<String> {
    let proxy = options.and_then(|o| o.proxy.as_ref());
    let ctx_id = self.create_raw_context(proxy).await?;
    let behavior = if options.and_then(|o| o.accept_downloads) == Some(false) {
      playwright::Behavior::Deny
    } else {
      playwright::Behavior::Allow
    };
    let certs_fut = async {
      if options.and_then(|o| o.ignore_https_errors) == Some(true) {
        let command = playwright::SetIgnoreCertificateErrors {
          browser_context_id: Some(&ctx_id),
          ignore: true,
        };
        self.send(&command).await?;
      }
      Ok(())
    };
    let langs_fut = async {
      if let Some(locale) = options.and_then(|o| o.locale.clone()) {
        let command = playwright::SetLanguages {
          languages: &[locale],
          browser_context_id: Some(&ctx_id),
        };
        self.send(&command).await?;
      }
      Ok(())
    };
    tokio::try_join!(self.set_download_behavior(&ctx_id, behavior), certs_fut, langs_fut)?;
    if let Some(opts) = options {
      self
        .inner
        .context_options
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(ctx_id.clone(), opts.clone());
    }
    Ok(ctx_id)
  }

  /// Look up stashed [`BrowserContextOptions`] for a context id. Used
  /// by [`WebKitPage::attach`] to apply per-page overrides before the
  /// initial document loads.
  pub(crate) fn context_options_lookup(
    &self,
  ) -> impl Fn(&str) -> Option<crate::options::BrowserContextOptions> + Send + 'static {
    let options = Arc::clone(&self.inner.context_options);
    move |ctx_id| {
      options
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(ctx_id)
        .cloned()
    }
  }

  /// Delete a context. `Playwright.deleteContext`.
  ///
  /// # Errors
  ///
  /// Returns an error when the `Playwright.deleteContext` command fails.
  pub async fn dispose_context(&self, browser_context_id: &str) -> Result<()> {
    self
      .inner
      .context_options
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .remove(browser_context_id);
    self
      .send(&playwright::DeleteContext { browser_context_id })
      .await
      .map(|_| ())
  }

  /// `Playwright.createPage` → returns the registered page-proxy [`Session`].
  /// Falls back to the default context when no explicit one is given.
  ///
  /// # Errors
  ///
  /// Returns an error when the `Playwright.createPage` command fails or its reply carries no page
  /// proxy id.
  pub async fn create_page(&self, browser_context_id: Option<&str>, background: bool) -> Result<Session> {
    // Ledger bracket: `pageProxyCreated` for this proxy can arrive
    // before the response; while the create is in flight the popup
    // listener parks no-opener proxies instead of claiming them.
    self.inner.create_ledger.begin_create();
    let command = playwright::CreatePage {
      background: Some(background),
      browser_context_id: browser_context_id.or(self.inner.default_context.as_deref()),
    };
    let created = self.send(&command).await;
    match created {
      Ok(parsed) => {
        self.inner.create_ledger.end_create(Some(&parsed.page_proxy_id));
        Ok(self.inner.conn.page_proxy_session(parsed.page_proxy_id))
      },
      Err(e) => {
        self.inner.create_ledger.end_create(None);
        Err(e)
      },
    }
  }

  /// List all open pages.
  ///
  /// # Errors
  ///
  /// Never fails; the `Result` matches the other backends' signature.
  pub async fn pages(&self) -> Result<Vec<AnyPage>> {
    tokio::task::yield_now().await;
    Ok(
      self
        .inner
        .pages
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|p| !p.is_closed())
        .cloned()
        .map(AnyPage::WebKit)
        .collect(),
    )
  }

  /// Create a new page, attach it, and optionally navigate.
  ///
  /// # Errors
  ///
  /// Returns an error when [`Self::create_page`] or [`WebKitPage::attach`] fails, when applying
  /// `viewport` fails, or when navigating to `url` fails or does not reach `load` within 30
  /// seconds.
  pub async fn new_page(
    &self,
    url: &str,
    browser_context_id: Option<&str>,
    viewport: Option<&crate::options::ViewportConfig>,
    options: crate::options::NewPageOptions,
  ) -> Result<AnyPage> {
    let proxy = self.create_page(browser_context_id, options.background).await?;
    let resolved_ctx = browser_context_id
      .or(self.inner.default_context.as_deref())
      .map(String::from);
    let page = WebKitPage::attach(self, proxy, resolved_ctx, false).await?;
    if let Some(vp) = viewport {
      page.emulate_viewport(vp).await?;
    }
    if !url.is_empty() && url != "about:blank" {
      page.goto(url, crate::backend::NavLifecycle::Load, 30_000, None).await?;
    }
    self
      .inner
      .pages
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .push(page.clone());
    Ok(AnyPage::WebKit(page))
  }

  /// Issue `Playwright.close` and reap the child.
  ///
  /// # Errors
  ///
  /// Returns an error when a listener or transport task ends with a failure during cleanup, when
  /// waiting for or killing the browser process fails, or when removing the downloads directory
  /// fails.
  pub async fn close(&self) -> Result<()> {
    self.inner.handle.close().await
  }

  pub(crate) fn child_is_running(&self) -> bool {
    self.inner.handle.is_running()
  }

  /// `Playwright.getInfo` — `{ os }`.
  ///
  /// # Errors
  ///
  /// Returns an error when the `Playwright.getInfo` command fails.
  pub async fn info(&self) -> Result<playwright::GetInfoResponse> {
    self.send(&playwright::GetInfo {}).await
  }
}

struct SpawnedBrowser {
  version: Arc<str>,
  handle: Arc<crate::backend::piped_owner::PipedOwner<Connection>>,
  conn: Arc<Connection>,
  downloads_dir: Arc<std::path::Path>,
}

fn spawn_browser_process(config: &LaunchConfig) -> std::result::Result<SpawnedBrowser, BrowserError> {
  let downloads = tempfile::Builder::new()
    .prefix("ferridriver-webkit-downloads-")
    .tempdir()?;
  let downloads_dir: Arc<std::path::Path> = Arc::from(downloads.path());
  let binary = config
    .executable_path
    .clone()
    .map_or_else(super::launcher::locate_binary, super::launcher::require_executable)?;
  let (child, transport) = super::launcher::spawn(&binary, config)?;
  let version = Arc::from(format!(
    "webkit-playwright/{}",
    super::launcher::revision_from_path(&binary)
  ));
  let handle = crate::backend::piped_owner::PipedOwner::new(child, downloads);
  let conn = Connection::spawn(transport);
  handle.install_connection(Arc::clone(&conn));
  Ok(SpawnedBrowser {
    version,
    handle,
    conn,
    downloads_dir,
  })
}

/// Spawn a browser-level listener that translates `Playwright.downloadCreated`,
/// `Playwright.downloadFilenameSuggested`, and `Playwright.downloadFinished`
/// into per-page [`crate::download::Download`] handles.
fn spawn_download_listener(
  root: &Session,
  mut rx: tokio::sync::mpsc::UnboundedReceiver<super::protocol::Envelope>,
  pages: Arc<Mutex<Vec<WebKitPage>>>,
  downloads_dir: Arc<std::path::Path>,
  mut stopping: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
  let cancel_session = root.clone();
  tokio::spawn(async move {
    loop {
      let env = tokio::select! {
        biased;
        _ = stopping.wait_for(|stopping| *stopping) => break,
        env = rx.recv() => match env { Some(env) => env, None => break },
      };
      handle_download_event(&env, &pages, &downloads_dir, &cancel_session);
    }
  })
}

/// Wait until `WebKit` has created `file`, which it does right after naming
/// the download. A download cancelled before that is forgotten by the UI
/// process, which then takes the network process's news of the file for an
/// attack and kills it, along with every request of every context.
async fn download_begun(file: &std::path::Path) {
  const LONGEST: std::time::Duration = std::time::Duration::from_secs(2);
  let begun = async {
    while !file.exists() {
      tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
  };
  if tokio::time::timeout(LONGEST, begun).await.is_err() {
    tracing::debug!("cancelling a download whose file never appeared at {}", file.display());
  }
}

fn handle_download_event(
  env: &super::protocol::Envelope,
  pages: &Arc<Mutex<Vec<WebKitPage>>>,
  downloads_dir: &std::path::Path,
  cancel_session: &Session,
) {
  match env.event() {
    Some(WebKitEvent::PlaywrightDownloadCreated(created)) => {
      let (uuid, url) = (created.uuid, created.url);
      let Some(page) = find_page(pages, &created.page_proxy_id) else {
        return;
      };
      page.navigations.given_up();
      let Some(arc_page) = page.page_backref.upgrade() else {
        return;
      };
      // Mirrors Playwright's `wkBrowser.ts::cancelDownload` —
      // `Playwright.cancelDownload {uuid}` on the browser session;
      // the terminal state then arrives via the regular
      // `Playwright.downloadFinished` event with error 'canceled'.
      let cancel_uuid = uuid.clone();
      let file = downloads_dir.join(&uuid);
      let session_for_cancel = cancel_session.clone();
      let canceler: crate::download::DownloadCanceler = std::sync::Arc::new(move || {
        let session = session_for_cancel.clone();
        let uuid = cancel_uuid.clone();
        let file = file.clone();
        Box::pin(async move {
          download_begun(&file).await;
          session
            .send(&playwright::CancelDownload { uuid: &uuid })
            .await
            .map(|_| ())
            .map_err(|e| crate::error::FerriError::Backend(format!("Playwright.cancelDownload: {e}")))
        })
      });
      let download = crate::download::Download::new(
        &arc_page,
        uuid,
        url,
        String::new(),
        downloads_dir.to_path_buf(),
        canceler,
      );
      // Register internally only; do NOT fire `did_open` (which
      // emits the Download event to JS waitForEvent listeners) yet.
      // PW WebKit reports the suggested filename in a SEPARATE
      // `Playwright.downloadFilenameSuggested` event that arrives
      // after `downloadCreated`. Mirrors Playwright's own
      // `server/download.ts::Download` constructor which only fires
      // the Page.Events.Download event once the filename is known.
      page.download_manager.register_pending(&download);
    },
    Some(WebKitEvent::PlaywrightProvisionalLoadFailed(failed)) => {
      // Main-frame provisional load failed (aborted route,
      // interception error, ...). The failing request lives on the
      // provisional target session whose events never reach the
      // committed-target listener, and this event carries its
      // `pageProxyId` inside `params` (browser-session routing) —
      // so the pending `goto` is failed from here. Mirrors
      // `wkPage._onProvisionalLoadFailed`.
      if let Some(page) = find_page(pages, &failed.page_proxy_id) {
        page.navigations.failed(&failed.loader_id, &failed.error);
      }
    },
    Some(WebKitEvent::PlaywrightDownloadFilenameSuggested(named)) => {
      let pages_snapshot: Vec<WebKitPage> = pages.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
      for p in &pages_snapshot {
        if let Some(dl) = p.download_manager.peek_for_guid(&named.uuid) {
          dl.filename_suggested(named.suggested_filename);
          // Now that the filename is known, fire the Download
          // event to JS listeners (Playwright parity — see
          // `server/download.ts::Download._fireDownloadEvent`).
          p.download_manager.fire_download_event(&dl);
          break;
        }
      }
    },
    Some(WebKitEvent::PlaywrightDownloadFinished(finished)) => {
      let uuid = finished.uuid;
      let error = Some(finished.error).filter(|error| !error.is_empty());
      let pages_snapshot: Vec<WebKitPage> = pages.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
      for p in &pages_snapshot {
        if let Some(dl) = p.download_manager.take_for_guid(&uuid) {
          match error.as_deref() {
            None => dl.report_finished(Some(downloads_dir.join(&uuid)), None),
            Some(reason) => p.download_manager.report_canceled(&dl, reason),
          }
          break;
        }
      }
    },
    _ => {},
  }
}

fn find_page(pages: &Arc<Mutex<Vec<WebKitPage>>>, page_proxy_id: &str) -> Option<WebKitPage> {
  pages
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .iter()
    .find(|p| p.page_proxy_id() == page_proxy_id)
    .cloned()
}

#[cfg(test)]
mod ownership_tests {
  use super::*;
  use crate::backend::process::ChildGroup;
  use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

  #[tokio::test]
  async fn last_browser_drop_releases_idle_and_attaching_popup_owners() {
    for popup in [false, true] {
      let downloads = tempfile::tempdir().unwrap();
      let path = downloads.path().to_owned();
      let mut child = tokio::process::Command::from(crate::backend::process::test_sleeper(30))
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
      let mut output = child.stdout.take().unwrap();
      let handle = crate::backend::piped_owner::PipedOwner::new(ChildGroup::unregistered(child), downloads);
      let witness = Arc::downgrade(&handle);
      let (read, mut input) = tokio::io::duplex(4096);
      let (write, wire) = tokio::io::duplex(4096);
      let conn = Connection::spawn(ferridriver_transport::pipe::Transport::new(read, write));
      handle.install_connection(Arc::clone(&conn));
      let (popups, passes) = crate::backend::PopupWatch::with_barrier();
      let browser = WebKitBrowser {
        inner: Arc::new(BrowserInner {
          root: conn.browser_session(),
          conn,
          handle,
          pages: Arc::new(Mutex::new(Vec::new())),
          default_context: None,
          profile_context: std::sync::OnceLock::new(),
          version: Arc::from("webkit-test"),
          context_options: Arc::new(Mutex::new(rustc_hash::FxHashMap::default())),
          downloads_dir: Arc::from(path.as_path()),
          popup_taps: Arc::new(Mutex::new(Vec::new())),
          create_ledger: Arc::new(crate::backend::CreateLedger::default()),
          popups,
        }),
      };
      let (shutdown, stopping) = tokio::sync::watch::channel(false);
      let observer = browser.spawn_popup_listener(stopping, passes);
      browser
        .inner
        .handle
        .install_observers(crate::backend::transport_tasks::TransportTasks::new(
          shutdown,
          vec![observer],
        ));
      if popup {
        for event in [
          serde_json::json!({"method":"Playwright.pageProxyCreated","params":{"browserContextId":"context","pageProxyId":"popup"}}),
          serde_json::json!({"method":"Target.targetCreated","pageProxyId":"popup","params":{"targetInfo":{"targetId":"target","type":"page"}}}),
        ] {
          let mut bytes = serde_json::to_vec(&event).unwrap();
          bytes.push(0);
          input.write_all(&bytes).await.unwrap();
        }
        let mut wire = tokio::io::BufReader::new(wire);
        let mut frame = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(3), wire.read_until(0, &mut frame))
          .await
          .unwrap()
          .unwrap();
        assert!(!frame.is_empty(), "popup must be waiting on a real protocol reply");
        // Keep the peer open while dropping the browser, so EOF cannot do its cleanup for it.
        let retained = browser.clone();
        drop(browser);
        assert!(witness.upgrade().is_some());
        drop(retained);
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
          while witness.upgrade().is_some() {
            tokio::task::yield_now().await;
          }
          // Drain any pipelined attach frames already buffered before the pipe closed,
          // confirming the browser drop closed the writer (EOF rather than hanging).
          wire.read_to_end(&mut Vec::new()).await.unwrap();
        })
        .await
        .unwrap();
      } else {
        drop(browser);
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
          while witness.upgrade().is_some() {
            tokio::task::yield_now().await;
          }
        })
        .await
        .unwrap();
        drop(wire);
      }
      tokio::time::timeout(std::time::Duration::from_secs(3), async {
        assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
        while path.exists() {
          tokio::task::yield_now().await;
        }
      })
      .await
      .unwrap();
    }
  }
}
