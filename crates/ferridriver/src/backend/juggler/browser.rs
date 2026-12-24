//! The browser: its contexts, the pages in them, and what the pages open
//! and download, after `ffBrowser.ts::FFBrowser`.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustc_hash::FxHashMap;
use tokio::sync::mpsc::UnboundedReceiver;

use super::context::{JugglerContext, Proxy};
use super::launcher::{LaunchConfig, Launched, launch};
use super::page::JugglerPage;
use super::protocol::JugglerEvent;
use super::protocol::browser::{
  AttachedToTargetEvent, CancelDownload, CreateBrowserContext, DownloadCreatedEvent, DownloadFinishedEvent, NewPage,
  RemoveBrowserContext, SetBrowserProxy,
};
use super::{Connection, Session};
use crate::backend::piped_owner::PipedOwner;
use crate::backend::transport_tasks::TransportTasks;
use crate::backend::{
  AnyPage, BarrierPasses, CreateLedger, NavLifecycle, PopupClaim, PopupInfo, PopupTaps, PopupWatch, push_popup,
};
use crate::download::{Download, DownloadCanceler};
use crate::error::Result;
use crate::options::{BrowserContextOptions, NewPageOptions, ProxyConfig};

/// Cheaply cloneable: every clone is the same browser.
#[derive(Clone)]
pub struct JugglerBrowser(Arc<Inner>);

/// A page the browser opened, until its listener has made a popup of it.
struct Popup {
  page: JugglerPage,
  opener: Option<String>,
  claim: Arc<PopupClaim>,
}

/// Keeps the pages in step with the browser's own list of them, from the
/// reader of the pipe: by the time a command that opens a page is
/// answered, the page is here.
struct Pages {
  root: Session,
  /// The context of pages that name none.
  default_context: Mutex<Option<JugglerContext>>,
  contexts: Mutex<FxHashMap<String, JugglerContext>>,
  open: Mutex<FxHashMap<String, JugglerPage>>,
  /// In the order they were opened in.
  order: Mutex<Vec<String>>,
  ledger: CreateLedger<Popup>,
  watch: PopupWatch,
  popups: tokio::sync::mpsc::UnboundedSender<Popup>,
}

struct Inner {
  pages: Arc<Pages>,
  connection: Arc<Connection>,
  owner: Arc<PipedOwner<Connection>>,
  version: String,
  user_agent: String,
  downloads: Arc<Path>,
  taps: PopupTaps,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Pages {
  fn observe(&self, event: &JugglerEvent) {
    match event {
      JugglerEvent::BrowserAttachedToTarget(event) => self.attached(event),
      JugglerEvent::BrowserDetachedFromTarget(event) => {
        lock(&self.open).remove(&event.target_id);
        lock(&self.order).retain(|id| *id != event.target_id);
      },
      _ => {},
    }
  }

  fn attached(&self, event: &AttachedToTargetEvent) {
    let info = &event.target_info;
    let context = match &info.browser_context_id {
      Some(id) => lock(&self.contexts).get(id).cloned(),
      None => lock(&self.default_context).clone(),
    };
    let context = context.unwrap_or_else(|| JugglerContext::new(self.root.clone(), info.browser_context_id.as_deref()));
    let session = self.root.connection().session(&event.session_id);
    let page = JugglerPage::attach(session, &info.target_id, context);
    lock(&self.open).insert(info.target_id.clone(), page.clone());
    lock(&self.order).push(info.target_id.clone());
    let popup = Popup {
      page,
      opener: info.opener_id.clone(),
      claim: self.watch.in_flight.claim(),
    };
    // One without an opener may be ours: its command is answered next.
    if popup.opener.is_some() {
      let _ = self.popups.send(popup);
    } else if self.ledger.pending() {
      self.ledger.park(&info.target_id, popup);
    } else {
      let _ = self.popups.send(popup);
    }
  }

  fn default_context_id(&self) -> Option<String> {
    lock(&self.default_context).as_ref()?.id().map(str::to_string)
  }

  fn page(&self, target: &str) -> Option<JugglerPage> {
    lock(&self.open).get(target).cloned()
  }

  fn all(&self) -> Vec<JugglerPage> {
    let open = lock(&self.open);
    lock(&self.order)
      .iter()
      .filter_map(|id| open.get(id).cloned())
      .collect()
  }
}

impl JugglerBrowser {
  /// Start Playwright's Firefox.
  ///
  /// # Errors
  /// When there is none, or it does not start.
  pub async fn launch(config: &LaunchConfig, proxy: Option<&ProxyConfig>) -> Result<Self> {
    let (popups, opened) = tokio::sync::mpsc::unbounded_channel();
    let (watch, passes) = PopupWatch::with_barrier();
    let mut pages = None;
    let Launched {
      child,
      connection,
      info,
      folder,
      downloads,
    } = launch(config, |root| {
      let kept = Arc::new(Pages {
        root: root.clone(),
        default_context: Mutex::default(),
        contexts: Mutex::default(),
        open: Mutex::default(),
        order: Mutex::default(),
        ledger: CreateLedger::default(),
        watch,
        popups,
      });
      let follow = Arc::clone(&kept);
      root.observe(Arc::new(move |event| follow.observe(event)));
      pages = Some(kept);
    })
    .await?;
    let pages = pages.ok_or_else(|| crate::FerriError::backend("the browser was not listened to"))?;
    let events = pages.root.events();
    let owner = PipedOwner::new(child, folder);
    owner.install_connection(Arc::clone(&connection));
    let browser = Self(Arc::new(Inner {
      pages,
      connection,
      owner,
      version: info.version,
      user_agent: info.user_agent,
      downloads,
      taps: PopupTaps::default(),
    }));
    if let Some(proxy) = proxy {
      browser.set_proxy(proxy).await?;
    }
    let (shutdown, stopping) = tokio::sync::watch::channel(false);
    let tasks = vec![
      browser.follow_popups(opened, passes, stopping.clone()),
      browser.follow_downloads(events, stopping),
    ];
    browser.0.owner.install_observers(TransportTasks::new(shutdown, tasks));
    // A kept profile has its own context, whose first page is open. A
    // browser without one gets a context to serve for it.
    let context = if config.user_data_dir.is_some() {
      let context = JugglerContext::new(browser.root().clone(), None);
      context
        .initialize(&BrowserContextOptions::default(), &browser.0.downloads)
        .await?;
      context
    } else {
      browser.create_context(&BrowserContextOptions::default()).await?
    };
    *lock(&browser.0.pages.default_context) = Some(context);
    Ok(browser)
  }

  fn root(&self) -> &Session {
    &self.0.pages.root
  }

  async fn set_proxy(&self, proxy: &ProxyConfig) -> Result<()> {
    let Proxy {
      kind,
      host,
      port,
      bypass,
    } = Proxy::of(proxy)?;
    let command = SetBrowserProxy {
      r#type: kind,
      bypass: &bypass,
      host: &host,
      port,
      username: proxy.username.as_deref(),
      password: proxy.password.as_deref(),
    };
    self.root().send(&command).await?;
    Ok(())
  }

  async fn create_context(&self, options: &BrowserContextOptions) -> Result<JugglerContext> {
    let created = self
      .root()
      .send(&CreateBrowserContext {
        remove_on_detach: Some(true),
      })
      .await?;
    let context = JugglerContext::new(self.root().clone(), Some(&created.browser_context_id));
    lock(&self.0.pages.contexts).insert(created.browser_context_id, context.clone());
    context.initialize(options, &self.0.downloads).await?;
    Ok(context)
  }

  /// # Errors
  /// When the browser refuses one of `options`.
  pub async fn new_context(&self, options: Option<&BrowserContextOptions>) -> Result<String> {
    let default = BrowserContextOptions::default();
    let context = self.create_context(options.unwrap_or(&default)).await?;
    Ok(context.id().unwrap_or_default().to_string())
  }

  /// # Errors
  /// When there is no such context.
  pub async fn dispose_context(&self, id: &str) -> Result<()> {
    let command = RemoveBrowserContext { browser_context_id: id };
    self.root().send(&command).await?;
    lock(&self.0.pages.contexts).remove(id);
    Ok(())
  }

  /// # Errors
  /// When the page cannot be opened, or `url` does not load.
  pub async fn new_page(&self, url: &str, context: Option<&str>, options: NewPageOptions) -> Result<AnyPage> {
    let pages = &self.0.pages;
    let default = lock(&pages.default_context).clone();
    let context = context.or_else(|| default.as_ref().and_then(JugglerContext::id));
    pages.ledger.begin_create();
    let created = self
      .root()
      .send(&NewPage {
        browser_context_id: context,
        background: Some(options.background),
      })
      .await;
    pages
      .ledger
      .end_create(created.as_ref().ok().map(|page| page.target_id.as_str()));
    let page = pages
      .page(&created?.target_id)
      .ok_or_else(|| crate::FerriError::target_closed(None))?;
    page.start_telling();
    page.ready().await?;
    if !url.is_empty() && url != "about:blank" {
      page.goto(url, NavLifecycle::Load, 30_000, None).await?;
    }
    Ok(AnyPage::Juggler(page))
  }

  /// # Errors
  /// Never; the signature is that of the other browsers.
  pub async fn pages(&self) -> Result<Vec<AnyPage>> {
    let mut ready = Vec::new();
    for page in self.0.pages.all() {
      page.start_telling();
      if !page.is_closed() && page.ready().await.is_ok() {
        ready.push(AnyPage::Juggler(page));
      }
    }
    Ok(ready)
  }

  #[must_use]
  pub fn version(&self) -> String {
    self.0.version.clone()
  }

  #[must_use]
  pub fn user_agent(&self) -> &str {
    &self.0.user_agent
  }

  /// Resolves once the browser is gone.
  pub fn closed(&self) -> futures::future::BoxFuture<'static, ()> {
    self.0.connection.closed()
  }

  pub(crate) fn child_is_running(&self) -> bool {
    self.0.owner.is_running()
  }

  /// # Errors
  /// When the process cannot be ended or its folder removed.
  pub async fn close(&self) -> Result<()> {
    self.0.owner.close().await
  }

  // ── Popups ──

  pub(crate) fn popup_taps(&self) -> PopupTaps {
    Arc::clone(&self.0.taps)
  }

  /// Resolves once every popup opened before this call is registered. A
  /// page tells the browser's process of a window it opens before it
  /// answers anything asked of it later.
  pub(crate) async fn popups_settled(&self) -> Result<()> {
    let asked = self.0.pages.all();
    let round_trips = asked.iter().map(|page| page.evaluate("0"));
    for answer in futures::future::join_all(round_trips).await {
      if let Err(error) = answer {
        tracing::debug!(%error, "a page closed while its popups were being counted");
      }
    }
    self.0.pages.watch.settled().await;
    Ok(())
  }

  fn follow_popups(
    &self,
    mut opened: UnboundedReceiver<Popup>,
    mut passes: BarrierPasses,
    mut stopping: tokio::sync::watch::Receiver<bool>,
  ) -> tokio::task::JoinHandle<()> {
    let taps = Arc::clone(&self.0.taps);
    let pages = Arc::downgrade(&self.0.pages);
    let mut unclaimed = self.0.pages.ledger.take_flush_rx();
    tokio::spawn(async move {
      loop {
        tokio::select! {
          biased;
          _ = stopping.wait_for(|stopping| *stopping) => return,
          popup = opened.recv() => match popup {
            Some(popup) => {
              let Some(pages) = pages.upgrade() else { return };
              announce(&taps, pages.default_context_id().as_deref(), popup);
            },
            None => return,
          },
          Some(()) = unclaimed.recv() => {
            let Some(pages) = pages.upgrade() else { return };
            for popup in pages.ledger.take_unowned_parked() {
              announce(&taps, pages.default_context_id().as_deref(), popup);
            }
          },
          Some(pass) = passes.recv() => {
            let _ = pass.send(());
          },
        }
      }
    })
  }

  // ── Downloads ──

  fn follow_downloads(
    &self,
    mut events: UnboundedReceiver<JugglerEvent>,
    mut stopping: tokio::sync::watch::Receiver<bool>,
  ) -> tokio::task::JoinHandle<()> {
    let pages = Arc::downgrade(&self.0.pages);
    let folder = Arc::clone(&self.0.downloads);
    tokio::spawn(async move {
      loop {
        let event = tokio::select! {
          biased;
          _ = stopping.wait_for(|stopping| *stopping) => return,
          event = events.recv() => event,
        };
        let (Some(event), Some(pages)) = (event, pages.upgrade()) else {
          return;
        };
        match event {
          JugglerEvent::BrowserDownloadCreated(event) => pages.download_created(event, &folder),
          JugglerEvent::BrowserDownloadFinished(event) => pages.download_finished(&event, &folder),
          _ => {},
        }
      }
    })
  }
}

fn announce(taps: &PopupTaps, default_context: Option<&str>, popup: Popup) {
  // The context that serves for the browser's own goes by no id outside.
  let context = popup.page.context().id().filter(|id| Some(*id) != default_context);
  let info = PopupInfo {
    browser_context_id: context.map(str::to_string),
    page: AnyPage::Juggler(popup.page),
    opener_target_id: popup.opener,
    claim: popup.claim,
  };
  if !push_popup(taps, info) {
    tracing::debug!("a page was opened with nobody to hear of it");
  }
}

impl Pages {
  fn download_created(&self, event: DownloadCreatedEvent, folder: &Path) {
    let Some(page) = self.page(&event.page_target_id) else {
      return;
    };
    // What the page set out for has turned into the download.
    if page.documents.is_main(&event.frame_id) {
      page.documents.navigations.download_starts();
    }
    let Some(shown_on) = page.page_backref.upgrade() else {
      return;
    };
    let (root, id): (_, Arc<str>) = (self.root.clone(), event.uuid.as_str().into());
    let canceler: DownloadCanceler = Arc::new(move || {
      let (root, id) = (root.clone(), Arc::clone(&id));
      Box::pin(async move {
        root.send(&CancelDownload { uuid: Some(&id) }).await?;
        Ok(())
      })
    });
    let download = Download::new(
      &shown_on,
      event.uuid,
      event.url,
      event.suggested_file_name,
      folder.to_path_buf(),
      canceler,
    );
    page.download_manager.did_open(&download);
  }

  fn download_finished(&self, event: &DownloadFinishedEvent, folder: &Path) {
    for page in self.all() {
      let Some(download) = page.download_manager.take_for_guid(&event.uuid) else {
        continue;
      };
      let error = match (&event.error, event.canceled) {
        (_, Some(true)) => Some("canceled"),
        (Some(error), _) if !error.is_empty() => Some(error.as_str()),
        _ => None,
      };
      match error {
        None => download.report_finished(Some(folder.join(&event.uuid)), None),
        Some(reason) => page.download_manager.report_canceled(&download, reason),
      }
      return;
    }
  }
}
