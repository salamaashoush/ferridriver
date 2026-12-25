//! The requests of one page, announced the same way whatever protocol told
//! of them: a request is logged and emitted, its response follows, and it
//! ends once, finished or failed.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use arc_swap::ArcSwapOption;
use rustc_hash::FxHashMap;
use tokio::sync::{Notify, RwLock};

use crate::backend::navigation::Navigations;
use crate::error::FerriError;
use crate::events::{EventEmitter, PageEvent};
use crate::network::{MeasuredSizes, Request, RequestInit, Response};
use crate::secret_fill::ScopedSecretStore;

/// A request that has not ended.
#[derive(Clone)]
pub(crate) struct Open {
  pub(crate) request: Request,
  /// When it was sent, in seconds of the browser's own clock where its
  /// protocol tells the end of a request by that clock.
  pub(crate) sent_at: f64,
}

impl Open {
  /// `timestamp`, in milliseconds since the request was sent.
  pub(crate) fn since_sent(&self, timestamp: f64) -> f64 {
    ((timestamp - self.sent_at) * 1_000_000.0).trunc() / 1000.0
  }
}

pub(crate) struct Requests {
  page: Arc<str>,
  navigations: Arc<Navigations>,
  events: EventEmitter,
  secrets: Arc<ArcSwapOption<ScopedSecretStore>>,
  open: Mutex<FxHashMap<String, Open>>,
  /// Those made ahead of what tells of them.
  ahead: Mutex<FxHashMap<String, Request>>,
  announced: Notify,
}

impl Requests {
  /// Those of `page`, by its stable identity.
  pub(crate) fn new(
    page: Arc<str>,
    navigations: Arc<Navigations>,
    events: EventEmitter,
    secrets: Arc<ArcSwapOption<ScopedSecretStore>>,
  ) -> Self {
    Self {
      page,
      navigations,
      events,
      secrets,
      open: Mutex::default(),
      ahead: Mutex::default(),
      announced: Notify::new(),
    }
  }

  fn open(&self) -> MutexGuard<'_, FxHashMap<String, Open>> {
    self.open.lock().unwrap_or_else(PoisonError::into_inner)
  }

  pub(crate) fn get(&self, id: &str) -> Option<Open> {
    self.open().get(id).cloned()
  }

  /// Take the request of `id` out, to end it or to follow its redirect.
  pub(crate) fn take(&self, id: &str) -> Option<Open> {
    self.open().remove(id)
  }

  /// The request of `id` for `url` that a route is to be given, waited for
  /// while nobody has told of it. A `redirected` one goes by the id of the
  /// request before it, maybe for the same address. `None` for one that is
  /// never told of, which is not held up for long.
  pub(crate) async fn to_route(&self, id: &str, url: &str, redirected: bool) -> Option<Request> {
    const TOLD: std::time::Duration = std::time::Duration::from_secs(1);
    let url = crate::network::without_fragment(url.to_owned());
    let is_it = |request: &Request| request.asked_url() == url && !(redirected && request.is_routed());
    tokio::time::timeout(TOLD, self.told(id, is_it)).await.ok()
  }

  async fn told(&self, id: &str, is_it: impl Fn(&Request) -> bool) -> Request {
    loop {
      let announced = self.announced.notified();
      tokio::pin!(announced);
      announced.as_mut().enable();
      if let Some(open) = self.get(id).filter(|open| is_it(&open.request)) {
        return open.request;
      }
      announced.await;
    }
  }

  /// A request is sent. `None` for one that asks nobody for anything: a
  /// `data:` URL carries its own answer, and Playwright tells of none.
  pub(crate) fn begin(&self, init: RequestInit, sent_at: f64) -> Option<Request> {
    if init.url.starts_with("data:") {
      return None;
    }
    let id = init.id.clone();
    let ahead = self.ahead().remove(&id);
    let request = ahead.unwrap_or_else(|| self.make(init));
    let open = Open {
      request: request.clone(),
      sent_at,
    };
    self.open().insert(id, open);
    self.announced.notify_waiters();
    Some(request)
  }

  fn make(&self, mut init: RequestInit) -> Request {
    init.page_guid = Some(self.page.to_string());
    Request::with_secrets(init, Some(Arc::clone(&self.secrets)))
  }

  fn ahead(&self) -> MutexGuard<'_, FxHashMap<String, Request>> {
    self.ahead.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// The request [`Self::begin`] is going to begin, for a route that has to
  /// answer before then. `main` for one of the main frame.
  pub(crate) fn make_ahead(&self, init: RequestInit, main: bool) {
    let id = init.id.clone();
    let request = self.make(init);
    if main {
      request.sent_by_main_frame();
    }
    self.ahead().insert(id, request);
  }

  pub(crate) fn made_ahead(&self, id: &str) -> Option<Request> {
    self.ahead().get(id).cloned()
  }

  /// The request of `id` ended, whether or not it was to begin.
  pub(crate) fn forget_ahead(&self, id: &str) {
    self.ahead().remove(id);
  }

  /// Tell of a request that has begun. `document` names the navigation of the
  /// main frame it is for.
  pub(crate) async fn announce(&self, request: Request, document: Option<&str>, log: &RwLock<Vec<Request>>) {
    if let Some(navigation) = document {
      self.navigations.requested(navigation, request.clone());
    }
    crate::state::push_capped(&mut *log.write().await, request.clone(), crate::state::NETWORK_LOG_CAP);
    self.events.emit(PageEvent::Request(request));
  }

  pub(crate) async fn answered(&self, response: Response) {
    response.request().set_response(&response).await;
    self.events.emit(PageEvent::Response(response));
  }

  /// `request` is complete, `end` milliseconds after its start, or at a time
  /// nobody told when negative.
  pub(crate) async fn finished(&self, request: Request, end: f64, sizes: MeasuredSizes) {
    if let Some(response) = request.existing_response().await {
      request.ended(end);
      request.measured(sizes);
      response.finish_success().await;
    }
    self.events.emit(PageEvent::RequestFinished(request));
  }

  pub(crate) async fn failed(&self, request: Request, end: f64, error: &str) {
    let error = if error.is_empty() { "net::ERR_FAILED" } else { error };
    request.set_failure(error.to_string());
    if let Some(response) = request.existing_response().await {
      request.ended(end);
      response.finish_failure(FerriError::backend(error)).await;
    }
    self.events.emit(PageEvent::RequestFailed(request));
  }

  /// Hide the secrets of the page in `headers`.
  pub(crate) fn scrub(&self, headers: &mut [crate::network::HeaderEntry]) {
    if let Some(store) = self.secrets.load_full() {
      store.scrub_header_entries(headers);
    }
  }
}
