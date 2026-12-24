//! Page event emitter, observations, web storage, and wait/expect helpers.

use super::{Page, web_storage_global, web_storage_js_string};
use std::sync::Arc;

use crate::backend::AnyPage;
use crate::error::Result;
use crate::event::{self, EventKey};
use crate::events::{EventEmitter, EventWait, PageEvent};
use crate::frame::Frame;
use tokio::sync::Mutex as AsyncMutex;

crate::events::expect_events!(Page, PageEvent {
  /// [`Self::expect_event`] for the download `action` starts.
  expect_download: Download => crate::download::Download;
  /// [`Self::expect_event`] for the page `action` opens.
  expect_popup: Popup => Page;
  /// [`Self::expect_event`] for the dialog `action` opens, which stays open
  /// until it is accepted or dismissed.
  expect_dialog: Dialog => crate::dialog::Dialog;
  /// [`Self::expect_event`] for what `action` has the page log.
  expect_console: Console => crate::console_message::ConsoleMessage;
  /// [`Self::expect_event`] for the file chooser `action` opens.
  expect_file_chooser: FileChooser => crate::file_chooser::FileChooser;
  /// [`Self::expect_event`] for the request `action` makes.
  expect_request: Request => crate::network::Request;
  /// [`Self::expect_event`] for the response to what `action` requests.
  expect_response: Response => crate::network::Response;
  /// [`Self::expect_event`] for the `WebSocket` `action` opens.
  expect_websocket: WebSocket => crate::network::WebSocket;
  /// [`Self::expect_event`] for the worker `action` starts.
  expect_worker: Worker => crate::worker::Worker;
  /// [`Self::expect_event`] for the error `action` has the page throw.
  expect_page_error: PageError => crate::web_error::WebError;
});

impl Page {
  // ── Events ────────────────────────────────────────────────────────────

  /// Get the event emitter for subscribing to page events.
  #[must_use]
  pub fn events(&self) -> &EventEmitter {
    self.shared.inner.events()
  }

  /// Call `listener` with what each `event` brings. It must not block; an
  /// async one runs as a task of its own. Returns an id for [`Self::off`].
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// page.on(event::Response, |response| println!("{} {}", response.status(), response.url()));
  /// page.on(event::Dialog, |dialog| async move { dialog.accept().await });
  /// # Ok(())
  /// # }
  /// ```
  pub fn on<K: EventKey<PageEvent>, R: crate::handler::Reply<M>, M>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> R + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.lazy_enable_for_event(event.name());
    self.shared.inner.events().on(event, listener)
  }

  /// [`Self::on`], for the next `event` alone.
  pub fn once<K: EventKey<PageEvent>, R: crate::handler::Reply<M>, M>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> R + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.lazy_enable_for_event(event.name());
    self.shared.inner.events().once(event, listener)
  }

  /// Have the browser report file choosers or downloads, which it does only
  /// once told. Sent without waiting for the answer, as Playwright's
  /// `_updateFileChooserInterception(false)` (`crPage.ts:199`): a listener
  /// has nobody to tell of a failure.
  fn lazy_enable_for_event(&self, event_name: &str) {
    if let Some(reporting) = self.reporting(event_name) {
      self.shared.inner.events().spawn(async move {
        let _ = reporting.await;
      });
    }
  }

  /// What has the browser report `event_name`, if that takes anything. Doing
  /// it again costs nothing.
  fn reporting(&self, event_name: &str) -> Option<impl std::future::Future<Output = Result<()>> + Send + use<>> {
    let choosers = match event_name {
      "filechooser" => true,
      "download" => false,
      _ => return None,
    };
    let inner: AnyPage = self.shared.inner.clone();
    Some(async move {
      if choosers {
        inner.enable_file_chooser_intercept().await
      } else {
        inner.enable_download_behavior().await
      }
    })
  }

  /// Playwright: `page.coverage`. Chromium only, as in Playwright.
  #[must_use]
  pub fn coverage(&self) -> crate::coverage::Coverage {
    crate::coverage::Coverage::new(self.clone())
  }

  pub(crate) fn coverage_state(&self) -> &AsyncMutex<crate::coverage::CoverageState> {
    &self.shared.coverage_state
  }

  /// Playwright: `page.workers(): Worker[]`. The dedicated workers the
  /// page has running, in the order they started. Classic `WebDriver`
  /// reports none.
  #[must_use]
  pub fn workers(&self) -> Vec<crate::worker::Worker> {
    match self.shared.inner.observed().lock() {
      Ok(g) => g.workers(),
      Err(poisoned) => poisoned.into_inner().workers(),
    }
  }

  /// Playwright: `page.requests(): Promise<Request[]>`. The last 100
  /// requests the page issued, oldest first; navigation does not reset it.
  #[must_use]
  pub fn requests(&self) -> Vec<crate::network::Request> {
    match self.shared.inner.observed().lock() {
      Ok(g) => g.requests(),
      Err(poisoned) => poisoned.into_inner().requests(),
    }
  }

  /// Console messages retained for this page (cap 200, like
  /// Playwright). Playwright: `page.consoleMessages(options?: { filter?:
  /// 'all' | 'since-navigation' }): Promise<ConsoleMessage[]>` — the
  /// default filter only returns messages logged after the last
  /// main-frame navigation.
  #[must_use]
  pub fn console_messages(
    &self,
    filter: crate::observed::ObservedFilter,
  ) -> Vec<crate::console_message::ConsoleMessage> {
    match self.shared.inner.observed().lock() {
      Ok(g) => g.console_messages(filter),
      Err(poisoned) => poisoned.into_inner().console_messages(filter),
    }
  }

  /// Drop the retained console-message history.
  /// Playwright: `page.clearConsoleMessages(): Promise<void>`.
  pub fn clear_console_messages(&self) {
    match self.shared.inner.observed().lock() {
      Ok(mut g) => g.clear_console(),
      Err(poisoned) => poisoned.into_inner().clear_console(),
    }
  }

  /// Uncaught page exceptions retained for this page (cap 200).
  /// Playwright: `page.pageErrors(options?: { filter?: 'all' |
  /// 'since-navigation' }): Promise<Error[]>`.
  #[must_use]
  pub fn page_errors(&self, filter: crate::observed::ObservedFilter) -> Vec<crate::web_error::WebError> {
    match self.shared.inner.observed().lock() {
      Ok(g) => g.page_errors(filter),
      Err(poisoned) => poisoned.into_inner().page_errors(filter),
    }
  }

  /// Drop the retained page-error history.
  /// Playwright: `page.clearPageErrors(): Promise<void>`.
  pub fn clear_page_errors(&self) {
    match self.shared.inner.observed().lock() {
      Ok(mut g) => g.clear_errors(),
      Err(poisoned) => poisoned.into_inner().clear_errors(),
    }
  }

  /// Read every entry of the page's `localStorage` / `sessionStorage`
  /// for the current origin. Playwright: `webStorage.items()`
  /// (`server/page.ts::webStorageItems`) — evaluated against the live
  /// storage object on the main frame.
  ///
  /// # Errors
  ///
  /// Page-side exception or protocol failure (e.g. storage access
  /// denied on an opaque origin).
  pub async fn web_storage_items(
    &self,
    kind: crate::options::WebStorageKind,
  ) -> Result<Vec<crate::options::NameValue>> {
    let storage = web_storage_global(kind);
    let expr = format!(
      "(() => {{ const result = []; for (let i = 0; i < {storage}.length; i++) {{ const name = {storage}.key(i); if (name !== null) result.push({{ name, value: {storage}.getItem(name) ?? '' }}); }} return result; }})()"
    );
    let value = self
      .evaluate_serialized(&expr, crate::protocol::SerializedArgument::default(), Some(false))
      .await?;
    let json = value.to_json_like().unwrap_or(serde_json::Value::Array(Vec::new()));
    Ok(serde_json::from_value(json).unwrap_or_default())
  }

  /// Read a single entry; `None` when the key is absent. Playwright:
  /// `webStorage.getItem(name)`.
  ///
  /// # Errors
  ///
  /// Page-side exception or protocol failure.
  pub async fn web_storage_get_item(
    &self,
    kind: crate::options::WebStorageKind,
    name: impl AsRef<str>,
  ) -> Result<Option<String>> {
    self.web_storage_get_item_named(kind, name.as_ref()).await
  }

  async fn web_storage_get_item_named(
    &self,
    kind: crate::options::WebStorageKind,
    name: &str,
  ) -> Result<Option<String>> {
    let storage = web_storage_global(kind);
    let expr = format!("{storage}.getItem({})", web_storage_js_string(name));
    let value = self
      .evaluate_serialized(&expr, crate::protocol::SerializedArgument::default(), Some(false))
      .await?;
    Ok(match value.to_json_like() {
      Some(serde_json::Value::String(s)) => Some(s),
      _ => None,
    })
  }

  /// Write a single entry. Playwright: `webStorage.setItem(name, value)`.
  ///
  /// # Errors
  ///
  /// Page-side exception (e.g. quota exceeded) or protocol failure.
  pub async fn web_storage_set_item(
    &self,
    kind: crate::options::WebStorageKind,
    name: impl AsRef<str>,
    value: impl AsRef<str>,
  ) -> Result<()> {
    self
      .web_storage_set_item_named(kind, name.as_ref(), value.as_ref())
      .await
  }

  async fn web_storage_set_item_named(
    &self,
    kind: crate::options::WebStorageKind,
    name: &str,
    value: &str,
  ) -> Result<()> {
    let storage = web_storage_global(kind);
    let expr = format!(
      "{storage}.setItem({}, {})",
      web_storage_js_string(name),
      web_storage_js_string(value)
    );
    self
      .evaluate_serialized(&expr, crate::protocol::SerializedArgument::default(), Some(false))
      .await?;
    Ok(())
  }

  /// Remove a single entry. Playwright: `webStorage.removeItem(name)`.
  ///
  /// # Errors
  ///
  /// Page-side exception or protocol failure.
  pub async fn web_storage_remove_item(
    &self,
    kind: crate::options::WebStorageKind,
    name: impl AsRef<str>,
  ) -> Result<()> {
    self.web_storage_remove_item_named(kind, name.as_ref()).await
  }

  async fn web_storage_remove_item_named(&self, kind: crate::options::WebStorageKind, name: &str) -> Result<()> {
    let storage = web_storage_global(kind);
    let expr = format!("{storage}.removeItem({})", web_storage_js_string(name));
    self
      .evaluate_serialized(&expr, crate::protocol::SerializedArgument::default(), Some(false))
      .await?;
    Ok(())
  }

  /// Clear all entries for the current origin. Playwright:
  /// `webStorage.clear()`.
  ///
  /// # Errors
  ///
  /// Page-side exception or protocol failure.
  pub async fn web_storage_clear(&self, kind: crate::options::WebStorageKind) -> Result<()> {
    let storage = web_storage_global(kind);
    let expr = format!("{storage}.clear()");
    self
      .evaluate_serialized(&expr, crate::protocol::SerializedArgument::default(), Some(false))
      .await?;
    Ok(())
  }

  /// Force a garbage-collection pass in the page's JS engine.
  /// Playwright: `page.requestGC(): Promise<void>`. Supported on every
  /// CDP backend (`HeapProfiler.collectGarbage`) and `WebKit`
  /// (`Heap.gc`); on `BiDi` it requires a Firefox build exposing
  /// `TestUtils.gc()` and returns `FerriError::Unsupported` otherwise
  /// (Playwright's `BiDi` backend throws the same way).
  ///
  /// # Errors
  ///
  /// Returns an error if the underlying protocol call fails or the
  /// backend cannot trigger a collection.
  pub async fn request_gc(&self) -> Result<()> {
    self.shared.inner.request_gc().await
  }

  /// Remove an event listener by ID.
  pub fn off(&self, id: crate::events::ListenerId) {
    self.shared.inner.events().off(id);
  }

  /// Remove all event listeners.
  pub fn remove_all_listeners(&self) {
    self.shared.inner.events().remove_all_listeners();
  }

  /// Remove every listener registered for `event_name` (Playwright's
  /// `page.removeAllListeners(type)` with a type argument).
  pub fn remove_listeners_named(&self, event_name: &str) {
    self.shared.inner.events().remove_listeners_named(event_name);
  }

  /// Node's `prependListener`: run before every listener already
  /// attached to `event_name`.
  pub fn prepend_listener<K: EventKey<PageEvent>, R: crate::handler::Reply<M>, M>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> R + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.lazy_enable_for_event(event.name());
    self.shared.inner.events().prepend(event, listener)
  }

  /// Node's `prependOnceListener`.
  pub fn prepend_once_listener<K: EventKey<PageEvent>, R: crate::handler::Reply<M>, M>(
    &self,
    event: K,
    listener: impl Fn(K::Payload) -> R + Send + Sync + 'static,
  ) -> crate::events::ListenerId {
    self.lazy_enable_for_event(event.name());
    self.shared.inner.events().prepend_once(event, listener)
  }

  /// Node's `listenerCount(type)`.
  #[must_use]
  pub fn listener_count(&self, event_name: &str) -> usize {
    self.shared.inner.events().listener_count(event_name)
  }

  /// Node's `eventNames()` — every event with a listener attached.
  #[must_use]
  pub fn event_names(&self) -> Vec<String> {
    self.shared.inner.events().event_names()
  }

  /// The listener ids registered for `event_name`, in dispatch order.
  /// A binding layer maps them back to the callbacks it persisted.
  #[must_use]
  pub fn listener_ids_named(&self, event_name: &str) -> Vec<crate::events::ListenerId> {
    self.shared.inner.events().listener_ids_named(event_name)
  }

  /// Node's `setMaxListeners(n)`; `0` disables the leak warning.
  pub fn set_max_listeners(&self, max: usize) {
    self.shared.inner.events().set_max_listeners(max);
  }

  /// Node's `getMaxListeners()`.
  #[must_use]
  pub fn max_listeners(&self) -> usize {
    self.shared.inner.events().max_listeners()
  }

  /// Live [`Frame`] handle for a backend frame id. Used by the binding
  /// layers to lift `frameattached` / `framenavigated` / `framedetached`
  /// event payloads into the `Frame` object Playwright hands to
  /// listeners.
  #[must_use]
  pub fn frame_for_id(&self, frame_id: &str) -> Frame {
    Frame::new(self.clone(), Arc::from(frame_id))
  }

  /// Stable identity of the underlying backend page — equal for every
  /// wrapper minted over the same browser page, distinct across pages.
  /// Used by binding layers for per-page bookkeeping (e.g. releasing a
  /// page's persisted event listeners when it closes).
  #[must_use]
  pub fn backend_page_id(&self) -> usize {
    self.shared.inner.identity()
  }

  /// Wait for the next `event`, for the page's default timeout unless told
  /// otherwise. Listens from this call, so what the caller triggers before
  /// awaiting is not missed.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// let download = page.wait_for_event(event::Download).timeout(5_000);
  /// page.click("#export").await?;
  /// download.await?.save_as("report.csv").await?;
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// A dialog that opens is the wait's: it stays open until accepted or
  /// dismissed. Waiting for anything but a page's end fails when the page
  /// closes or crashes.
  pub fn wait_for_event<K: EventKey<PageEvent>>(&self, event: K) -> EventWait<PageEvent, K::Payload> {
    // Sent now, so that the browser reports what the caller triggers before
    // awaiting, and awaited with the wait, for a browser that cannot.
    self.lazy_enable_for_event(event.name());
    let reporting = self.reporting(event.name());
    let ends_open = event.name() != "close";
    let wait = self.shared.inner.events().wait_for_event(event, self.default_timeout());
    if ends_open && self.is_closed() {
      return wait.settled(Err(self.shared.inner.shared().closed_error()));
    }
    match reporting {
      Some(reporting) => wait.once_ready(reporting),
      None => wait,
    }
  }

  /// Playwright: `page.waitForRequest(urlOrPredicate)`. Wait for a request
  /// to a URL (a glob, a `Regex` or a [`UrlMatcher`](crate::UrlMatcher)), or
  /// one a closure takes. Listens from this call, so what the caller triggers
  /// before awaiting is not missed.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(page: Page) -> Result<()> {
  /// let saved = page.wait_for_request(|request: &Request| request.method() == "POST");
  /// page.click("#save").await?;
  /// println!("{}", saved.await?.url());
  /// # Ok(())
  /// # }
  /// ```
  pub fn wait_for_request(
    &self,
    wanted: impl Into<Wanted<crate::network::Request>>,
  ) -> EventWait<PageEvent, crate::network::Request> {
    self.wait_for_event(event::Request).matching(wanted.into().0)
  }

  /// [`Self::wait_for_request`] for a response.
  pub fn wait_for_response(
    &self,
    wanted: impl Into<Wanted<crate::network::Response>>,
  ) -> EventWait<PageEvent, crate::network::Response> {
    self.wait_for_event(event::Response).matching(wanted.into().0)
  }
}

/// Which request or response to wait for: by its URL, or by a closure that
/// looks at it.
pub struct Wanted<T>(Box<dyn Fn(&T) -> bool + Send + Sync>);

impl<T> std::fmt::Debug for Wanted<T> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Wanted").finish_non_exhaustive()
  }
}

impl<T, F: Fn(&T) -> bool + Send + Sync + 'static> From<F> for Wanted<T> {
  fn from(wanted: F) -> Self {
    Self(Box::new(wanted))
  }
}

macro_rules! wanted_by_url {
  ($($of:ty: $($url:ty),+;)+) => {
    $($(
      impl From<$url> for Wanted<$of> {
        fn from(url: $url) -> Self {
          let matcher = crate::url_matcher::UrlMatcher::from(url);
          Self(Box::new(move |told| matcher.matches(told.url())))
        }
      }
    )+)+
  };
}

wanted_by_url! {
  crate::network::Request: &str, String, &String, regex::Regex, crate::url_matcher::UrlMatcher;
  crate::network::Response: &str, String, &String, regex::Regex, crate::url_matcher::UrlMatcher;
}
