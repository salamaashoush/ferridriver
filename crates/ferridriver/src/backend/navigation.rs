//! Where a page's main frame is and what happens to it, as its browser tells:
//! which documents it committed, how far the one shown has loaded, which
//! navigations came to nothing, and the request each document came with.
//!
//! Whoever moves the page takes a [`Mark`] before and waits for what comes
//! after, as `gotoImpl` and `waitForNavigation` do in Playwright's
//! `server/frames.ts`. Navigations go by the browser's own name for them: a
//! loader id, or a navigation id.

use std::collections::VecDeque;

use tokio::sync::watch;

use crate::backend::NavLifecycle;
use crate::error::{FerriError, Result};
use crate::network::{Request, Response};

/// How many of the latest navigations are remembered. A page that moves on by
/// itself may pass several before whoever waits for the first of them looks.
const RECENT: usize = 16;

/// The latest navigations, newest last, each with what there is to say of it.
type Recent<T> = VecDeque<(String, T)>;

fn remember<T>(recent: &mut Recent<T>, navigation: &str, what: T) {
  if recent.len() == RECENT {
    recent.pop_front();
  }
  recent.push_back((navigation.to_string(), what));
}

/// The last `count` entries, oldest first.
fn last<T>(recent: &Recent<T>, count: u64) -> impl Iterator<Item = &(String, T)> {
  let count = usize::try_from(count).unwrap_or(RECENT);
  recent.iter().skip(recent.len().saturating_sub(count))
}

/// A point in the life of a page, to wait for what comes after it. The
/// default is its start.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Mark {
  documents: u64,
  moves: u64,
  started: u64,
  failed: u64,
}

#[derive(Debug)]
struct Document {
  url: String,
  /// Why its navigation failed: it is the browser's page that says so.
  error: Option<String>,
}

#[derive(Debug, Default)]
struct Progress {
  at: Mark,
  documents: Recent<Document>,
  /// Those that started, each with where to.
  started: Recent<String>,
  moves: Recent<()>,
  /// Why each came to nothing.
  failures: Recent<String>,
  content_loaded: bool,
  loaded: bool,
  /// The request for the main frame's next document, and its navigation.
  pending: Option<(String, String)>,
  /// How many had started when one last led somewhere or came to nothing:
  /// as many as ever did, unless the latest is under way.
  settled: u64,
  /// Links clicked that the browser has yet to follow.
  following: u32,
  crashed: bool,
}

#[derive(Default)]
struct Documents {
  /// Somebody tells of the requests and the documents they led to.
  followed: bool,
  requests: Recent<Request>,
  /// The address of each.
  shown: Recent<String>,
}

/// What a navigation turned out to be.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Moved {
  /// Another document, by the name of its navigation.
  NewDocument(String),
  WithinDocument,
}

#[derive(Default)]
pub(crate) struct Navigations {
  progress: watch::Sender<Progress>,
  documents: watch::Sender<Documents>,
}

/// Told by the browser, in the order of the wire.
impl Navigations {
  /// The main frame shows the document of `navigation`.
  pub(crate) fn committed(&self, navigation: &str, url: &str) {
    self.progress.send_modify(|progress| {
      let mut failures = progress.failures.iter().rev();
      let failure = failures.find(|(id, _)| id == navigation && !id.is_empty());
      let document = Document {
        url: url.to_string(),
        error: failure.map(|(_, error)| error.clone()),
      };
      progress.at.documents += 1;
      remember(&mut progress.documents, navigation, document);
      progress.content_loaded = false;
      progress.loaded = false;
      progress.pending = None;
      progress.settled = progress.at.started;
    });
  }

  /// The main frame has another address in the same document. `navigation` is
  /// empty where the browser does not name such a move.
  pub(crate) fn moved_within(&self, navigation: &str) {
    self.progress.send_modify(|progress| {
      progress.at.moves += 1;
      progress.settled = progress.at.started;
      remember(&mut progress.moves, navigation, ());
    });
  }

  /// The document shown is as far as `lifecycle`.
  #[cfg(any(test, feature = "firefox", feature = "webkit"))]
  pub(crate) fn fired(&self, lifecycle: NavLifecycle) {
    self.progress.send_modify(|progress| progress.fired(lifecycle));
  }

  /// [`Self::fired`] where the browser says of which document: one that was
  /// replaced meanwhile does not count.
  pub(crate) fn fired_in(&self, navigation: &str, lifecycle: NavLifecycle) {
    self.progress.send_if_modified(|progress| {
      let shown = progress.documents.back().is_some_and(|(id, _)| id == navigation);
      if shown {
        progress.fired(lifecycle);
      }
      shown
    });
  }

  /// `navigation` to `url` started, which may yet come to nothing. Both are
  /// empty where the browser only says that one did.
  pub(crate) fn started(&self, navigation: &str, url: &str) {
    self.progress.send_modify(|progress| {
      progress.at.started += 1;
      remember(&mut progress.started, navigation, url.to_string());
    });
  }

  /// The one started last goes on elsewhere, if at all: in another tab, or as
  /// a download. Nothing has failed for whoever asked for it.
  #[cfg(any(feature = "webkit", feature = "webdriver"))]
  pub(crate) fn given_up(&self) {
    self
      .progress
      .send_modify(|progress| progress.settled = progress.at.started);
  }

  /// A link was clicked, which may yet start a navigation.
  #[cfg(any(test, feature = "firefox"))]
  pub(crate) fn follows_link(&self) {
    self.progress.send_modify(|progress| progress.following += 1);
  }

  /// The link of an earlier [`Self::follows_link`] has started whatever it
  /// was going to.
  #[cfg(any(test, feature = "firefox"))]
  pub(crate) fn followed_link(&self) {
    self
      .progress
      .send_modify(|progress| progress.following = progress.following.saturating_sub(1));
  }

  /// [`Self::fired_in`] of the document at `url`, for a browser that may name
  /// it otherwise than when it committed. The name of another document is not
  /// taken for it.
  #[cfg(feature = "webdriver")]
  pub(crate) fn fired_at(&self, navigation: &str, url: &str, lifecycle: NavLifecycle) {
    self.progress.send_if_modified(|progress| {
      let named = progress.documents.iter().rev().position(|(id, _)| id == navigation);
      let shown = progress.documents.back().is_some_and(|(_, document)| match named {
        Some(age) => age == 0,
        None => document.url == url,
      });
      if shown {
        progress.fired(lifecycle);
      }
      shown
    });
  }

  /// `request` now fetches the main frame's next document: without it the
  /// navigation fails.
  pub(crate) fn pending(&self, request: &str, navigation: &str) {
    let pending = Some((request.to_string(), navigation.to_string()));
    self.progress.send_modify(|progress| progress.pending = pending);
  }

  /// The request for the next document says nothing of it any more.
  #[cfg(any(test, feature = "webkit"))]
  pub(crate) fn not_pending(&self) {
    self.progress.send_modify(|progress| progress.pending = None);
  }

  pub(crate) fn request_failed(&self, request: &str, error: &str) {
    self.progress.send_if_modified(|progress| {
      let Some((_, navigation)) = progress.pending.take_if(|(pending, _)| pending == request) else {
        return false;
      };
      progress.failed(&navigation, error);
      true
    });
  }

  /// The document the main frame was waiting for is a download instead.
  #[cfg(feature = "firefox")]
  pub(crate) fn download_starts(&self) {
    self.progress.send_modify(|progress| {
      let navigation = progress.pending.take().map(|(_, navigation)| navigation);
      progress.failed(&navigation.unwrap_or_default(), "Download is starting");
    });
  }

  /// `navigation` ended without a document. An empty name stands for any.
  pub(crate) fn failed(&self, navigation: &str, error: &str) {
    self.progress.send_modify(|progress| progress.failed(navigation, error));
  }

  pub(crate) fn crashed(&self) {
    self.progress.send_modify(|progress| progress.crashed = true);
  }

  /// From now on whoever reads the page's requests tells of each document's
  /// with [`Self::requested`] and [`Self::shown`]. It may lag behind the
  /// reader of the navigations.
  pub(crate) fn follow_requests(&self) {
    self.documents.send_modify(|documents| documents.followed = true);
  }

  /// `request` asks for the main frame's document of `navigation`.
  pub(crate) fn requested(&self, navigation: &str, request: Request) {
    self
      .documents
      .send_modify(|documents| remember(&mut documents.requests, navigation, request));
  }

  /// The document of `navigation` is shown, so every request for it has been
  /// told of.
  pub(crate) fn shown(&self, navigation: &str, url: &str) {
    let address = crate::network::without_fragment(url.to_string());
    self
      .documents
      .send_modify(|documents| remember(&mut documents.shown, navigation, address));
  }
}

/// Asked by whoever moves the page.
impl Navigations {
  /// Where the main frame is now, to be taken before what moves it.
  pub(crate) fn mark(&self) -> Mark {
    self.progress.borrow().at
  }

  /// Wait until the document of `navigation` to `url`, or one that came after
  /// it, is as far as `lifecycle`: a page may go elsewhere by itself before it
  /// has loaded.
  ///
  /// # Errors
  /// When the navigation came to nothing, or another one came before it.
  pub(crate) async fn reached(
    &self,
    navigation: &str,
    url: &str,
    since: Mark,
    lifecycle: NavLifecycle,
  ) -> Result<Moved> {
    self
      .until(|progress| {
        let navigation = progress.name_of(navigation, url, since);
        let documents = || last(&progress.documents, progress.at.documents - since.documents);
        if documents().any(|(id, _)| id == navigation) {
          return progress
            .seen(lifecycle)
            .then(|| Ok(Moved::NewDocument(navigation.to_string())));
        }
        // The error page of one that failed is in nobody's way.
        let real = documents().filter(|(_, document)| document.error.is_none());
        if let Some((_, Document { url: other, .. })) = real.last() {
          return Some(Err(FerriError::navigation(
            "",
            format!("Navigation to \"{url}\" is interrupted by another navigation to \"{other}\""),
          )));
        }
        if last(&progress.moves, progress.at.moves - since.moves).any(|(id, ())| id == navigation) {
          return Some(Ok(Moved::WithinDocument));
        }
        last(&progress.failures, progress.at.failed - since.failed)
          .find(|(id, _)| id == navigation || id.is_empty())
          .map(|(_, error)| Err(FerriError::navigation(url, error)))
      })
      .await
  }

  /// Wait for a new document that is as far as `lifecycle`.
  ///
  /// # Errors
  /// When a navigation came to nothing.
  pub(crate) async fn replaced(&self, since: Mark, lifecycle: NavLifecycle) -> Result<Moved> {
    self.until(|progress| progress.replaced(since, lifecycle)).await
  }

  /// [`Self::replaced`], or a move within the document.
  ///
  /// # Errors
  /// When a navigation came to nothing.
  pub(crate) async fn moved(&self, since: Mark, lifecycle: NavLifecycle) -> Result<Moved> {
    self
      .until(|progress| {
        progress.replaced(since, lifecycle).or_else(|| {
          let within = progress.at.moves > since.moves && progress.at.documents == since.documents;
          within.then_some(Ok(Moved::WithinDocument))
        })
      })
      .await
  }

  /// The answer the document that `moved` the page came in, past redirects.
  /// One that needed no request, such as a blank one, has none.
  pub(crate) async fn response(&self, moved: Moved) -> Option<Response> {
    let Moved::NewDocument(navigation) = moved else {
      return None;
    };
    let mut request = {
      let mut documents = self.documents.subscribe();
      let documents = documents
        .wait_for(|documents| !documents.followed || documents.address_of(&navigation).is_some())
        .await
        .ok()?;
      documents.request_for(&navigation)?.clone()
    };
    while let Some(next) = request.redirected_to() {
      request = next;
    }
    request.response().await.ok().flatten()
  }

  /// Wait for the navigation started after `since`, if there was one, to lead
  /// somewhere or come to nothing: Playwright's `SignalBarrier`. An input
  /// command is answered after what the page did about it, so by then nothing
  /// more has to be asked to know whether there is something to wait for.
  pub(crate) async fn settled_since(&self, since: Mark) {
    let settled = |now: &Progress| {
      let waits = now.at.started != since.started && now.at.started != now.settled;
      now.crashed || !(waits || now.following > 0)
    };
    if self.progress.subscribe().wait_for(settled).await.is_err() {
      // Only without a sender, which `self` holds.
      std::future::pending::<()>().await;
    }
  }

  /// Wait for a document to commit after `since`, or for the page to crash.
  pub(crate) async fn committed_since(&self, since: Mark) {
    let mut progress = self.progress.subscribe();
    let committed = progress.wait_for(|now| now.crashed || now.at.documents != since.documents);
    if committed.await.is_err() {
      // Only without a sender, which `self` holds.
      std::future::pending::<()>().await;
    }
  }

  async fn until<T>(&self, done: impl Fn(&Progress) -> Option<Result<T>>) -> Result<T> {
    let mut progress = self.progress.subscribe();
    loop {
      let outcome = {
        let progress = progress.borrow_and_update();
        if progress.crashed {
          return Err(FerriError::target_closed(Some("Page crashed".into())));
        }
        done(&progress)
      };
      if let Some(outcome) = outcome {
        return outcome;
      }
      if progress.changed().await.is_err() {
        return Err(FerriError::closed("the page is closed"));
      }
    }
  }
}

impl Documents {
  fn address_of(&self, navigation: &str) -> Option<&str> {
    let mut shown = self.shown.iter().rev();
    let (_, address) = shown.find(|(id, _)| id == navigation)?;
    Some(address)
  }

  /// The request of `navigation`, or the latest for its address by a name no
  /// document came under: the navigation was started over after it was sent.
  fn request_for(&self, navigation: &str) -> Option<&Request> {
    let requests = || self.requests.iter().rev();
    let named = requests().find(|(id, _)| id == navigation);
    let (_, request) = named.or_else(|| {
      let address = self.address_of(navigation)?;
      requests().find(|(id, request)| request.asked_url() == address && self.address_of(id).is_none())
    })?;
    Some(request)
  }
}

impl Progress {
  fn fired(&mut self, lifecycle: NavLifecycle) {
    match lifecycle {
      NavLifecycle::Commit => {},
      NavLifecycle::DomContentLoaded => self.content_loaded = true,
      NavLifecycle::Load => self.loaded = true,
    }
  }

  fn failed(&mut self, navigation: &str, error: &str) {
    let mut documents = self.documents.iter();
    if documents.any(|(id, _)| id == navigation && !id.is_empty()) {
      // It has its document. Only the rest of that is not loaded.
      return;
    }
    let latest = self.started.back().map_or("", |(id, _)| id);
    if navigation.is_empty() || latest.is_empty() || latest == navigation {
      self.settled = self.at.started;
    }
    self.at.failed += 1;
    remember(&mut self.failures, navigation, error.to_string());
  }

  /// The name of the navigation to `url` that a command since `since` answered
  /// with a name for. A browser may start it over under another name, or give
  /// one nothing ever starts under: unless that one has its document, the
  /// latest to start for the same address is meant.
  fn name_of<'a>(&'a self, answered: &'a str, url: &str, since: Mark) -> &'a str {
    let mut committed = last(&self.documents, self.at.documents - since.documents);
    if committed.any(|(id, _)| id == answered) {
      return answered;
    }
    let started = last(&self.started, self.at.started - since.started);
    let meant = started.filter(|(_, to)| to == url).last();
    meant.map_or(answered, |(id, _)| id)
  }

  fn seen(&self, lifecycle: NavLifecycle) -> bool {
    match lifecycle {
      NavLifecycle::Commit => self.at.documents > 0,
      NavLifecycle::DomContentLoaded => self.content_loaded || self.loaded,
      NavLifecycle::Load => self.loaded,
    }
  }

  fn replaced(&self, since: Mark, lifecycle: NavLifecycle) -> Option<Result<Moved>> {
    let new = self.at.documents - since.documents;
    if let Some((navigation, document)) = last(&self.documents, new).next() {
      if let Some(error) = &document.error {
        return Some(Err(FerriError::navigation(&document.url, error)));
      }
      return self.seen(lifecycle).then(|| Ok(Moved::NewDocument(navigation.clone())));
    }
    let failure = last(&self.failures, self.at.failed - since.failed).next();
    failure.map(|(_, error)| Err(FerriError::navigation("", error)))
  }
}

/// `work`, for as long as a navigation may take. 0 waits without a limit.
///
/// # Errors
/// That of `work`, or a timeout that names `what` was waited for.
pub(crate) async fn within<T>(timeout_ms: u64, what: String, work: impl Future<Output = Result<T>>) -> Result<T> {
  tokio::time::timeout_at(crate::backend::deadline_for(timeout_ms), work)
    .await
    .unwrap_or_else(|_| Err(FerriError::timeout(what, timeout_ms)))
}

#[cfg(test)]
mod tests {
  use NavLifecycle::{Commit, DomContentLoaded, Load};
  use futures::{FutureExt as _, poll};

  use super::*;

  const URL: &str = "https://example.com/";

  fn page() -> Navigations {
    let page = Navigations::default();
    page.committed("first", URL);
    page.fired(Load);
    page
  }

  fn new(navigation: &str) -> Moved {
    Moved::NewDocument(navigation.into())
  }

  #[tokio::test]
  async fn a_navigation_ends_with_its_own_document() {
    let page = page();
    let since = page.mark();
    let mut loaded = Box::pin(page.reached("next", URL, since, Load));
    page.fired_in("first", Load);
    page.fired(Load);
    assert!(
      poll!(&mut loaded).is_pending(),
      "the old document's load does not count"
    );
    page.committed("next", URL);
    page.fired_in("first", Load);
    assert!(poll!(&mut loaded).is_pending());
    assert_eq!(
      page.reached("next", URL, since, Commit).await.expect("shown"),
      new("next")
    );
    page.fired_in("next", Load);
    assert_eq!(loaded.await.expect("loaded"), new("next"));
  }

  #[tokio::test]
  async fn an_action_waits_for_the_navigation_it_started_alone() {
    let page = page();
    page.started("before", URL);
    let since = page.mark();
    let waits = || page.settled_since(since).now_or_never().is_none();
    assert!(!waits(), "one started before");

    page.started("first", URL);
    assert!(waits());
    page.failed("before", "too late");
    assert!(waits(), "another one failed");
    page.committed("first", URL);
    assert!(!waits());

    page.started("second", URL);
    assert!(waits());
    page.failed("second", "no answer");
    assert!(!waits());

    page.follows_link();
    assert!(waits());
    page.started("", "");
    page.followed_link();
    assert!(waits());
    page.moved_within("");
    assert!(!waits());

    page.started("last", URL);
    assert!(waits());
    page.crashed();
    assert!(!waits());
  }

  #[tokio::test]
  async fn a_page_that_goes_elsewhere_by_itself_is_followed() {
    let page = page();
    let since = page.mark();
    page.committed("next", URL);
    page.failed("next", "the rest of it is not loaded");
    page.committed("by script", "https://example.com/elsewhere");
    let mut loaded = Box::pin(page.reached("next", URL, since, DomContentLoaded));
    let mut reloaded = Box::pin(page.replaced(since, Load));
    assert!(poll!(&mut loaded).is_pending() && poll!(&mut reloaded).is_pending());
    page.fired(DomContentLoaded);
    assert_eq!(loaded.await.expect("loaded"), new("next"));
    page.fired(Load);
    assert_eq!(reloaded.await.expect("loaded"), new("next"));
  }

  /// Firefox, over `WebDriver BiDi`, answers so when a page is left while it
  /// loads.
  #[cfg(feature = "webdriver")]
  #[tokio::test]
  async fn a_navigation_started_under_another_name_is_the_one_asked_for() {
    let page = Navigations::default();
    page.started("first", URL);
    page.committed("first", URL);
    let since = page.mark();
    page.failed("first", "left while it loads");
    page.fired_at("made up", URL, DomContentLoaded);
    assert!(
      page
        .reached("first", URL, Mark::default(), DomContentLoaded)
        .await
        .is_ok()
    );

    let next = "https://example.com/next";
    let mut loaded = Box::pin(page.reached("made up", next, since, Load));
    assert!(poll!(&mut loaded).is_pending(), "nothing has started");
    page.started("made up", next);
    page.started("next", next);
    page.committed("next", next);
    page.fired_at("first", next, Load);
    page.fired_at("another", URL, Load);
    assert!(poll!(&mut loaded).is_pending());
    page.fired_at("next", next, Load);
    assert_eq!(loaded.await.expect("loaded"), new("next"));
  }

  #[tokio::test]
  async fn a_navigation_that_another_overtook_says_so() {
    let page = page();
    let since = page.mark();
    page.committed("other", "https://example.com/other");
    let error = page.reached("next", URL, since, Load).await.expect_err("overtaken");
    assert!(
      error
        .to_string()
        .contains("to \"https://example.com/\" is interrupted by another navigation to \"https://example.com/other\""),
      "{error}"
    );
  }

  #[tokio::test]
  async fn the_error_page_of_a_failed_navigation_is_in_nobodys_way() {
    let page = page();
    let since = page.mark();
    page.pending("request", "dead");
    page.request_failed("request", "refused");
    let next = page.mark();
    page.committed("dead", "chrome-error://chromewebdata/");
    page.fired(Load);
    let error = page.replaced(since, Load).await.expect_err("refused");
    assert!(error.to_string().contains("refused"), "{error}");
    let mut loaded = Box::pin(page.reached("next", URL, next, Commit));
    assert!(poll!(&mut loaded).is_pending());
    page.committed("next", URL);
    loaded.await.expect("shown");
  }

  #[tokio::test]
  async fn a_navigation_that_came_to_nothing_says_why() {
    let page = page();
    page.failed("next", "before it was asked for");
    let since = page.mark();
    page.failed("of another", "not ours");
    assert!(page.reached("next", URL, since, Load).now_or_never().is_none());
    page.failed("next", "aborted");
    let error = page.reached("next", URL, since, Load).await.expect_err("aborted");
    assert!(error.to_string().contains("aborted"), "{error}");

    let since = page.mark();
    page.moved_within("jump");
    assert_eq!(page.moved(since, Load).await.expect("moved"), Moved::WithinDocument);
    assert_eq!(
      page.reached("jump", URL, since, Load).await.expect("moved"),
      Moved::WithinDocument
    );
    assert!(page.replaced(since, Load).now_or_never().is_none());
  }

  #[tokio::test]
  async fn a_navigation_fails_with_the_request_for_its_document() {
    let page = page();
    let since = page.mark();
    page.pending("one", "next");
    page.request_failed("an image", "not ours");
    page.pending("two", "next");
    page.request_failed("one", "of a request that was redirected");
    page.request_failed("two", "refused");
    let error = page.reached("next", URL, since, Load).await.expect_err("failed");
    assert!(error.to_string().contains("refused"), "{error}");

    let since = page.mark();
    page.pending("three", "next");
    page.not_pending();
    page.request_failed("three", "taken over by another process");
    assert!(page.replaced(since, Load).now_or_never().is_none());
    page.crashed();
    assert!(matches!(
      page.replaced(since, Load).await,
      Err(FerriError::TargetClosed { .. })
    ));
  }

  fn request(url: &str, redirected_from: Option<Request>) -> Request {
    Request::new(crate::network::RequestInit {
      id: "reused".into(),
      url: url.into(),
      method: "GET".into(),
      resource_type: crate::network::ResourceType::Document,
      is_navigation_request: true,
      post_data: None,
      headers: crate::network::Headers::default(),
      frame_id: None,
      page_guid: None,
      redirected_from,
      timing: None,
      raw_headers_fn: None,
    })
  }

  async fn answer(request: &Request, status: i64) {
    let response = Response::new(crate::network::ResponseInit {
      request: request.clone(),
      url: request.url().into(),
      status,
      status_text: String::new(),
      from_service_worker: false,
      http_version: None,
      headers: crate::network::Headers::default(),
      remote_addr: None,
      security_details: None,
      body_fn: None,
      raw_headers_fn: None,
    });
    request.set_response(&response).await;
  }

  #[tokio::test]
  async fn a_document_has_the_answer_to_its_last_redirect() {
    let page = page();
    assert!(page.response(new("next")).await.is_none(), "nobody reads the requests");
    page.follow_requests();
    let first = request("https://example.com/a", None);
    page.requested("next", first.clone());
    let mut response = Box::pin(page.response(new("next")));
    answer(&first, 302).await;
    assert!(
      poll!(&mut response).is_pending(),
      "more may be told of until it is shown"
    );
    let last = request("https://example.com/b", Some(first));
    page.requested("next", last.clone());
    page.requested("by script", request("https://example.com/c", None));
    page.shown("next", "https://example.com/b");
    page.shown("by script", "https://example.com/c");
    assert!(poll!(&mut response).is_pending());
    answer(&last, 200).await;
    assert_eq!(response.await.expect("answered").url(), "https://example.com/b");

    page.shown("blank", "about:blank");
    assert!(page.response(new("blank")).await.is_none());

    page.shown("back", "https://example.com/b#restored");
    assert!(page.response(new("back")).await.is_none(), "that was another visit");
    let renamed = request("https://example.com/b", None);
    answer(&renamed, 200).await;
    page.requested("given up", renamed);
    assert!(page.response(new("back")).await.is_some());
    assert!(page.response(Moved::WithinDocument).await.is_none());
  }
}
