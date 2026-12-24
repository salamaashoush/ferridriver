//! The frames of a page, the worlds scripts run in, and its navigations.
//!
//! Everything here follows the page's events as they are read (see
//! [`Session::observe`]), so an answer never finds it out of date: after
//! `Page.navigate` returns, the contexts of the old document may still be
//! here, and a call into one is refused by the browser, never lost.
//!
//! [`Session::observe`]: super::Session::observe

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustc_hash::{FxHashMap, FxHashSet};
use tokio::sync::watch;

use super::protocol::JugglerEvent;
use super::protocol::page::{FiredName, LinkClickedPhase, NavigationCommittedEvent};
use crate::backend::navigation::Navigations;
use crate::backend::{FrameInfo, NavLifecycle};
use crate::error::{FerriError, Result};
use crate::frame_cache::FrameCache;

/// Where a script runs in a frame: the page's own world, whose name is
/// empty, or one of ours, which the page cannot see.
pub type World = str;
pub const MAIN: &World = "";
pub const UTILITY: &World = "__playwright_utility_world__";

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
  ready: watch::Sender<bool>,
  pub(super) navigations: Arc<Navigations>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Documents {
  #[must_use]
  pub fn new(frames: Arc<Mutex<FrameCache>>) -> Self {
    let navigations = Arc::new(Navigations::default());
    navigations.follow_requests();
    Self {
      frames,
      contexts: Mutex::default(),
      changed: watch::channel(0).0,
      ready: watch::channel(false).0,
      navigations,
    }
  }

  #[must_use]
  pub fn main_frame(&self) -> Arc<str> {
    lock(&self.frames).main_frame_id()
  }

  pub(super) fn is_main(&self, frame: &str) -> bool {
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
      JugglerEvent::PageReady => self.ready.send_modify(|ready| *ready = true),
      JugglerEvent::PageFrameDetached(frame) => {
        lock(&self.frames).detach(&frame.frame_id);
        lock(&self.contexts).current.remove(&frame.frame_id);
        self.changed.send_modify(|changes| *changes += 1);
      },
      JugglerEvent::PageLinkClicked(clicked) => match clicked.phase {
        LinkClickedPhase::Before => self.navigations.follows_link(),
        LinkClickedPhase::After => self.navigations.followed_link(),
      },
      JugglerEvent::PageNavigationStarted(started) if self.is_main(&started.frame_id) => {
        self.navigations.started(&started.navigation_id, "");
      },
      JugglerEvent::PageNavigationCommitted(document) => self.committed(document),
      JugglerEvent::PageSameDocumentNavigation(moved) => {
        lock(&self.frames).navigated_within(&moved.frame_id, &moved.url);
        if self.is_main(&moved.frame_id) {
          self.navigations.moved_within("");
        }
      },
      JugglerEvent::PageCrashed => self.navigations.crashed(),
      JugglerEvent::PageNavigationAborted(aborted) if self.is_main(&aborted.frame_id) => {
        self.navigations.failed(&aborted.navigation_id, &aborted.error_text);
      },
      JugglerEvent::PageEventFired(fired) if self.is_main(&fired.frame_id) => {
        self.navigations.fired(match fired.name {
          FiredName::Load => NavLifecycle::Load,
          FiredName::DOMContentLoaded => NavLifecycle::DomContentLoaded,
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
      let navigation = document.navigation_id.as_deref().unwrap_or_default();
      self.navigations.committed(navigation, &document.url);
    }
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
          return Err(FerriError::detached("Frame was detached"));
        }
        if changed.changed().await.is_err() {
          return Err(FerriError::closed("the page is closed"));
        }
      }
    });
    found
      .await
      .map_err(|_| FerriError::detached(format!("juggler: no execution context for frame '{frame}'")))?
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
    let mut ready = self.ready.subscribe();
    let ready = ready.wait_for(|ready| *ready).await;
    ready.map(|_| ()).map_err(|_| FerriError::closed("the page is closed"))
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
}
