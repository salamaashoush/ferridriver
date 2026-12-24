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

  /// The request of `id`, waited for while nobody has told of it.
  pub(crate) async fn told(&self, id: &str) -> Request {
    loop {
      let announced = self.announced.notified();
      tokio::pin!(announced);
      announced.as_mut().enable();
      if let Some(open) = self.get(id) {
        return open.request;
      }
      announced.await;
    }
  }

  /// A request is sent. `None` for one that asks nobody for anything: a
  /// `data:` URL carries its own answer, and Playwright tells of none.
  pub(crate) fn begin(&self, mut init: RequestInit, sent_at: f64) -> Option<Request> {
    if init.url.starts_with("data:") {
      return None;
    }
    if let Some(store) = self.secrets.load_full() {
      store.scrub_headers(&mut init.headers);
    }
    init.page_guid = Some(self.page.to_string());
    let id = init.id.clone();
    let request = Request::new(init);
    let open = Open {
      request: request.clone(),
      sent_at,
    };
    self.open().insert(id, open);
    self.announced.notify_waiters();
    Some(request)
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
