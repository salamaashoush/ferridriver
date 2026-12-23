//! The frames of a page, the worlds scripts run in, and where each
//! navigation has got to.
//!
//! Everything here follows the page's events as they are read (see
//! [`Session::observe`]), so an answer never finds it out of date: after
//! `Page.navigate` returns, the contexts of the old document may still be
//! here, and a call into one is refused by the browser, never lost.
//!
//! [`Session::observe`]: super::Session::observe

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustc_hash::{FxHashMap, FxHashSet};
use tokio::sync::watch;

use super::protocol::JugglerEvent;
use super::protocol::page::{FiredName, NavigationCommittedEvent};
use crate::backend::{FrameInfo, NavLifecycle};
use crate::error::{FerriError, Result};
use crate::frame_cache::FrameCache;

/// Where a script runs in a frame: the page's own world, whose name is
/// empty, or one of ours, which the page cannot see.
pub type World = str;
pub const MAIN: &World = "";
pub const UTILITY: &World = "__playwright_utility_world__";

/// How many documents back a navigation looks for its own.
const RECENT: usize = 16;

/// What the main frame shows, and what became of its navigations.
#[derive(Debug, Default, Clone)]
struct Progress {
  ready: bool,
  /// Counts main-frame documents.
  documents: u64,
  /// The latest of them, by their navigation and address.
  recent: VecDeque<(String, String)>,
  content_loaded: bool,
  loaded: bool,
  /// Counts moves within a document.
  moves: u64,
  /// Counts requests for a document.
  requests: u64,
  aborted: Vec<(String, String)>,
  /// The request that fetches the main frame's next document, and the
  /// navigation it is for: with it the navigation fails.
  pending: Option<(String, String)>,
}

/// A place in the main frame's history of documents, to wait from.
#[derive(Debug, Clone, Copy)]
pub struct Mark {
  documents: u64,
  moves: u64,
  requests: u64,
  aborted: usize,
}

/// How a navigation nobody knows the id of ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Moved {
  NewDocument,
  WithinDocument,
}

#[derive(Default)]
struct Contexts {
  /// By frame, then by world.
  current: FxHashMap<String, FxHashMap<String, Arc<str>>>,
  /// Those with `window.__fd`.
  with_engine: FxHashSet<Arc<str>>,
}

pub struct Documents {
  frames: Arc<Mutex<FrameCache>>,
  contexts: Mutex<Contexts>,
  /// Counts context changes, for those who wait for one.
  changed: watch::Sender<u64>,
  progress: watch::Sender<Progress>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Documents {
  #[must_use]
  pub fn new(frames: Arc<Mutex<FrameCache>>) -> Self {
    Self {
      frames,
      contexts: Mutex::default(),
      changed: watch::channel(0).0,
      progress: watch::channel(Progress::default()).0,
    }
  }

  #[must_use]
  pub fn main_frame(&self) -> Arc<str> {
    lock(&self.frames).main_frame_id()
  }

  fn is_main(&self, frame: &str) -> bool {
    *self.main_frame() == *frame
  }

  pub fn observe(&self, event: &JugglerEvent) {
    match event {
      JugglerEvent::PageFrameAttached(frame) => lock(&self.frames).attach(FrameInfo {
        frame_id: frame.frame_id.clone(),
        parent_frame_id: frame.parent_frame_id.clone(),
        name: String::new(),
        url: String::new(),
      }),
      JugglerEvent::PageReady => self.progress.send_modify(|progress| progress.ready = true),
      JugglerEvent::PageFrameDetached(frame) => {
        lock(&self.frames).detach(&frame.frame_id);
        lock(&self.contexts).current.remove(&frame.frame_id);
        self.changed.send_modify(|changes| *changes += 1);
      },
      JugglerEvent::PageNavigationCommitted(document) => self.committed(document),
      JugglerEvent::PageSameDocumentNavigation(moved) => {
        lock(&self.frames).navigated_within(&moved.frame_id, &moved.url);
        if self.is_main(&moved.frame_id) {
          self.progress.send_modify(|progress| progress.moves += 1);
        }
      },
      JugglerEvent::PageNavigationAborted(aborted) if self.is_main(&aborted.frame_id) => {
        self.aborted(&aborted.navigation_id, &aborted.error_text);
      },
      JugglerEvent::PageEventFired(fired) if self.is_main(&fired.frame_id) => {
        self.progress.send_modify(|progress| match fired.name {
          FiredName::Load => progress.loaded = true,
          FiredName::DOMContentLoaded => progress.content_loaded = true,
        });
      },
      JugglerEvent::RuntimeExecutionContextCreated(created) => {
        let Some(frame) = &created.aux_data.frame_id else {
          return;
        };
        lock(&self.contexts).current.entry(frame.clone()).or_default().insert(
          created.aux_data.name.clone().unwrap_or_default(),
          created.execution_context_id.as_str().into(),
        );
        self.changed.send_modify(|changes| *changes += 1);
      },
      JugglerEvent::RuntimeExecutionContextDestroyed(destroyed) => {
        let id = destroyed.execution_context_id.as_str();
        let mut contexts = lock(&self.contexts);
        for worlds in contexts.current.values_mut() {
          worlds.retain(|_, context| **context != *id);
        }
        contexts.with_engine.remove(id);
      },
      JugglerEvent::RuntimeExecutionContextsCleared => *lock(&self.contexts) = Contexts::default(),
      _ => {},
    }
  }

  fn committed(&self, document: &NavigationCommittedEvent) {
    {
      let mut frames = lock(&self.frames);
      let parent = frames.parent_id(&document.frame_id).map(|id| id.to_string());
      frames.navigated(FrameInfo {
        frame_id: document.frame_id.clone(),
        parent_frame_id: parent,
        name: document.name.clone(),
        url: document.url.clone(),
      });
    }
    if self.is_main(&document.frame_id) {
      self.progress.send_modify(|progress| {
        progress.documents += 1;
        if progress.recent.len() == RECENT {
          progress.recent.pop_front();
        }
        progress
          .recent
          .push_back((document.navigation_id.clone().unwrap_or_default(), document.url.clone()));
        progress.content_loaded = false;
        progress.loaded = false;
        progress.pending = None;
      });
    }
  }

  /// `request` now fetches the document of `navigation`.
  pub fn requested(&self, request: &str, frame: &str, navigation: &str) {
    if self.is_main(frame) {
      let pending = Some((request.to_string(), navigation.to_string()));
      self.progress.send_modify(|progress| {
        progress.pending = pending;
        progress.requests += 1;
      });
    }
  }

  #[must_use]
  pub fn requested_since(&self, since: Mark) -> bool {
    self.progress.borrow().requests > since.requests
  }

  /// A request failed, which the main frame's next document may have been
  /// waiting for.
  pub fn request_failed(&self, request: &str, error: &str) {
    self.progress.send_if_modified(|progress| {
      let Some((_, navigation)) = progress.pending.take_if(|(pending, _)| pending == request) else {
        return false;
      };
      progress.aborted.push((navigation, error.to_string()));
      true
    });
  }

  /// The document `frame` was waiting for is a download instead.
  pub fn download_starts(&self, frame: &str) {
    if self.is_main(frame) {
      self.progress.send_modify(|progress| {
        let navigation = progress.pending.take().map(|(_, navigation)| navigation);
        progress
          .aborted
          .push((navigation.unwrap_or_default(), "Download is starting".to_string()));
      });
    }
  }

  /// The main frame's navigation `id` ended without a document: the
  /// browser says so, or its request failed.
  pub fn aborted(&self, id: &str, error: &str) {
    self
      .progress
      .send_modify(|progress| progress.aborted.push((id.to_string(), error.to_string())));
  }

  /// The context of `world` in `frame`, the main frame when `None`. A
  /// frame between two documents has none for a moment, which is waited
  /// out.
  ///
  /// # Errors
  /// When the frame is gone, or gets no context within `limit`.
  pub async fn context(&self, frame: Option<&str>, world: &World, limit: std::time::Duration) -> Result<Arc<str>> {
    let frame = frame.map_or_else(|| self.main_frame(), Arc::from);
    let mut changed = self.changed.subscribe();
    let found = tokio::time::timeout(limit, async {
      loop {
        changed.borrow_and_update();
        let context = lock(&self.contexts)
          .current
          .get(&*frame)
          .and_then(|worlds| worlds.get(world))
          .cloned();
        if let Some(context) = context {
          return Ok(context);
        }
        if lock(&self.frames).record(&frame).is_none_or(|record| record.detached) {
          return Err(FerriError::backend("Frame was detached"));
        }
        if changed.changed().await.is_err() {
          return Err(FerriError::backend("the page is closed"));
        }
      }
    });
    found
      .await
      .map_err(|_| FerriError::backend(format!("juggler: no execution context for frame '{frame}'")))?
  }

  /// The frame whose document `context` belongs to, while it is shown.
  #[must_use]
  pub fn frame_of(&self, context: &str) -> Option<String> {
    lock(&self.contexts)
      .current
      .iter()
      .find(|(_, worlds)| worlds.values().any(|id| **id == *context))
      .map(|(frame, _)| frame.clone())
  }

  /// The page's own world in every frame that has one now.
  #[must_use]
  pub fn main_worlds(&self) -> Vec<Arc<str>> {
    let contexts = lock(&self.contexts);
    contexts
      .current
      .values()
      .filter_map(|worlds| worlds.get(MAIN).cloned())
      .collect()
  }

  /// Whether `context` is that of a document still shown.
  #[must_use]
  pub fn is_current(&self, context: &str) -> bool {
    self.frame_of(context).is_some()
  }

  #[must_use]
  pub fn has_engine(&self, context: &str) -> bool {
    lock(&self.contexts).with_engine.contains(context)
  }

  /// `window.__fd` is in `context`, unless it has gone meanwhile.
  pub fn engine_added(&self, context: &Arc<str>) {
    if self.is_current(context) {
      lock(&self.contexts).with_engine.insert(Arc::clone(context));
    }
  }

  pub fn forget_engines(&self) {
    lock(&self.contexts).with_engine.clear();
  }

  /// Wait until the page can be driven: it starts on a blank document of
  /// its own, whose commit would otherwise pass for that of the first
  /// navigation.
  ///
  /// # Errors
  /// When the page closes first.
  pub async fn ready(&self) -> Result<()> {
    self.until(|progress| progress.ready.then_some(Ok(()))).await
  }

  /// Where the main frame is now, to be taken before what moves it.
  #[must_use]
  pub fn mark(&self) -> Mark {
    let progress = self.progress.borrow();
    Mark {
      documents: progress.documents,
      moves: progress.moves,
      requests: progress.requests,
      aborted: progress.aborted.len(),
    }
  }

  /// Wait until the document of `navigation` to `url`, or one that came
  /// after it, is as far as `lifecycle`.
  ///
  /// # Errors
  /// When the navigation was aborted, or another one came before it.
  pub async fn reached(&self, navigation: &str, url: &str, since: Mark, lifecycle: NavLifecycle) -> Result<()> {
    self
      .until(|progress| {
        let new = usize::try_from(progress.documents - since.documents).unwrap_or(RECENT);
        let mut committed = progress.recent.iter().rev().take(new);
        if let Some((_, other)) = progress.recent.back().filter(|_| new > 0) {
          if committed.any(|(id, _)| id == navigation) {
            return progress.seen(lifecycle).then_some(Ok(()));
          }
          return Some(Err(FerriError::backend(format!(
            "Navigation to \"{url}\" is interrupted by another navigation to \"{other}\""
          ))));
        }
        let mut aborted = progress.aborted.iter().skip(since.aborted);
        aborted
          .find(|(id, _)| id == navigation || id.is_empty())
          .map(|(_, error)| Err(FerriError::backend(error.clone())))
      })
      .await
  }

  /// Wait for whatever moves the main frame next, a new document as far
  /// as `lifecycle`.
  ///
  /// # Errors
  /// When the navigation was aborted.
  pub async fn moved(&self, since: Mark, lifecycle: NavLifecycle) -> Result<Moved> {
    self
      .until(|progress| {
        if progress.documents > since.documents {
          return progress.seen(lifecycle).then_some(Ok(Moved::NewDocument));
        }
        if let Some((_, error)) = progress.aborted.get(since.aborted) {
          return Some(Err(FerriError::backend(error.clone())));
        }
        (progress.moves > since.moves).then_some(Ok(Moved::WithinDocument))
      })
      .await
  }

  async fn until<T>(&self, done: impl Fn(&Progress) -> Option<Result<T>>) -> Result<T> {
    let mut progress = self.progress.subscribe();
    loop {
      let outcome = done(&progress.borrow_and_update());
      if let Some(outcome) = outcome {
        return outcome;
      }
      if progress.changed().await.is_err() {
        return Err(FerriError::backend("the page is closed"));
      }
    }
  }
}

impl Progress {
  fn seen(&self, lifecycle: NavLifecycle) -> bool {
    match lifecycle {
      NavLifecycle::Commit => self.documents > 0,
      NavLifecycle::DomContentLoaded => self.content_loaded,
      NavLifecycle::Load => self.loaded,
    }
  }
}

#[cfg(test)]
mod tests {
  use std::time::Duration;

  use super::*;
  use serde_json::{Value, json};

  const SOON: Duration = Duration::from_millis(50);

  fn page() -> Documents {
    let documents = Documents::new(Arc::new(Mutex::new(FrameCache::new(""))));
    tell(&documents, "Page.frameAttached", &json!({ "frameId": "main" }));
    context(&documents, "main", "", "id-1");
    documents
  }

  fn tell(documents: &Documents, method: &str, params: &Value) {
    let event = <JugglerEvent as ferridriver_juggler_proto::Event>::parse(method, params.to_string().as_bytes());
    documents.observe(&event.expect("understood").expect("known"));
  }

  fn context(documents: &Documents, frame: &str, world: &str, id: &str) {
    tell(
      documents,
      "Runtime.executionContextCreated",
      &json!({ "executionContextId": id, "auxData": { "frameId": frame, "name": world } }),
    );
  }

  fn commit(documents: &Documents, frame: &str, navigation: &str) {
    tell(
      documents,
      "Page.navigationCommitted",
      &json!({ "frameId": frame, "navigationId": navigation, "url": "https://example.com/", "name": "" }),
    );
  }

  fn fired(documents: &Documents, frame: &str, name: &str) {
    tell(documents, "Page.eventFired", &json!({ "frameId": frame, "name": name }));
  }

  #[tokio::test(start_paused = true)]
  async fn a_frame_between_two_documents_is_waited_for() {
    let page = Arc::new(page());
    assert_eq!(&*page.context(None, MAIN, SOON).await.expect("first"), "id-1");
    page.engine_added(&"id-1".into());
    assert!(page.has_engine("id-1"));

    tell(
      &page,
      "Runtime.executionContextDestroyed",
      &json!({ "executionContextId": "id-1" }),
    );
    assert!(!page.has_engine("id-1") && !page.is_current("id-1"));
    page.engine_added(&"id-1".into());
    assert!(
      !page.has_engine("id-1"),
      "an injection that ends too late does not count"
    );

    let waiting = Arc::clone(&page);
    let next = tokio::spawn(async move { waiting.context(None, MAIN, SOON).await });
    tokio::task::yield_now().await;
    context(&page, "main", UTILITY, "id-2");
    context(&page, "main", "", "id-3");
    assert_eq!(&*next.await.expect("join").expect("second"), "id-3");
    assert_eq!(&*page.context(None, UTILITY, SOON).await.expect("utility"), "id-2");
    assert!(page.context(None, "another", SOON).await.is_err());
  }

  #[tokio::test]
  async fn a_detached_frame_has_no_world() {
    let page = page();
    tell(
      &page,
      "Page.frameAttached",
      &json!({ "frameId": "child", "parentFrameId": "main" }),
    );
    context(&page, "child", "", "id-2");
    assert!(page.context(Some("child"), MAIN, SOON).await.is_ok());
    tell(&page, "Page.frameDetached", &json!({ "frameId": "child" }));
    let error = page.context(Some("child"), MAIN, SOON).await.expect_err("gone");
    assert!(error.to_string().contains("Frame was detached"), "{error}");
  }

  #[tokio::test(start_paused = true)]
  async fn a_navigation_ends_with_its_own_document() {
    let page = page();
    commit(&page, "main", "nav-1");
    fired(&page, "main", "load");
    let since = page.mark();
    let mut loaded = Box::pin(page.reached("nav-2", "https://example.com/", since, NavLifecycle::Load));
    assert!(
      futures::poll!(&mut loaded).is_pending(),
      "the old document's load does not count"
    );
    fired(&page, "child", "load");
    commit(&page, "main", "nav-2");
    assert!(futures::poll!(&mut loaded).is_pending());
    fired(&page, "main", "load");
    loaded.await.expect("loaded");
  }

  #[tokio::test]
  async fn an_aborted_navigation_says_why() {
    let page = page();
    let since = page.mark();
    page.aborted("nav-9", "of another");
    page.aborted("nav-1", "NS_BINDING_ABORTED");
    let error = page
      .reached("nav-1", "https://example.com/", since, NavLifecycle::Load)
      .await
      .expect_err("aborted");
    assert!(error.to_string().contains("NS_BINDING_ABORTED"), "{error}");
    let since = page.mark();
    tell(
      &page,
      "Page.sameDocumentNavigation",
      &json!({ "frameId": "main", "url": "https://example.com/#a" }),
    );
    assert_eq!(
      page.moved(since, NavLifecycle::Load).await.expect("moved"),
      Moved::WithinDocument
    );
  }

  #[tokio::test]
  async fn a_navigation_fails_with_the_request_for_its_document() {
    let page = page();
    let since = page.mark();
    page.requested("r-1", "main", "nav-1");
    page.request_failed("r-9", "NS_ERROR_OF_AN_IMAGE");
    page.requested("r-2", "main", "nav-1");
    page.request_failed("r-1", "NS_ERROR_BEFORE_THE_REDIRECT");
    page.request_failed("r-2", "NS_ERROR_CONNECTION_REFUSED");
    let error = page
      .reached("nav-1", "https://example.com/", since, NavLifecycle::Load)
      .await
      .expect_err("failed");
    assert!(error.to_string().contains("CONNECTION_REFUSED"), "{error}");
  }

  #[tokio::test]
  async fn a_navigation_that_another_overtook_says_so() {
    let page = page();
    let since = page.mark();
    commit(&page, "main", "nav-2");
    let wait = |navigation| page.reached(navigation, "https://example.com/slow", since, NavLifecycle::Load);
    let error = wait("nav-1").await.expect_err("overtaken").to_string();
    assert!(
      error.contains("slow\" is interrupted by another navigation to \"https://example.com/\""),
      "{error}"
    );
    commit(&page, "main", "nav-3");
    fired(&page, "main", "load");
    wait("nav-2")
      .await
      .expect("one that came later is where the page is now");
  }
}
