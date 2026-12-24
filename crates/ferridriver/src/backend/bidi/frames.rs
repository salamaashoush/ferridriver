//! The frame cache of a `BiDi` page, moved by the transport's reader in
//! wire order. The page listener emits the same changes as page events,
//! but it can lag the reply to a command that caused them (behind a burst
//! of console messages, or a permission grant it awaits), so a `page.url()`
//! read right after an evaluate that ran `history.pushState` would see the
//! old URL.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ferridriver_bidi_proto::BidiEvent;
use rustc_hash::FxHashMap;

use super::transport::{BidiMessage, EventObserver};
use crate::backend::navigation::Navigations;
use crate::backend::{FrameInfo, NavLifecycle};
use crate::frame_cache::FrameCache;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn frame_observer(
  context: Arc<str>,
  cache: Arc<Mutex<FrameCache>>,
  navigations: Arc<Navigations>,
  closed: Arc<AtomicBool>,
) -> EventObserver {
  // Each child frame of the page, at any depth, and the frame it is in.
  let children: Mutex<FxHashMap<String, String>> = Mutex::new(FxHashMap::default());
  Arc::new(move |event: &BidiMessage| {
    if closed.load(Ordering::Acquire) {
      return false;
    }
    let mut children = lock(&children);
    // `None` when the event is about another page's frame; otherwise the
    // frame's parent, `None` for the page's own context.
    let parent_of = |frame: &str| -> Option<Option<String>> {
      if frame == &*context {
        Some(None)
      } else {
        children.get(frame).map(|parent| Some(parent.clone()))
      }
    };
    let move_to = |frame: &str, url: &str| {
      if let Some(parent) = parent_of(frame) {
        lock(&cache).navigated(FrameInfo {
          frame_id: frame.to_owned(),
          parent_frame_id: parent,
          name: String::new(),
          url: url.to_owned(),
        });
      }
    };
    let move_within = |frame: &str, url: &str| {
      if parent_of(frame).is_some() {
        lock(&cache).navigated_within(frame, url);
      }
    };
    if let Some(event) = event.event() {
      main_frame_moved(&context, &navigations, event);
    }
    match event.event() {
      Some(BidiEvent::BrowsingContextContextCreated(created)) => {
        if let Some(parent) = &created.parent
          && (**parent == *context || children.contains_key(parent))
        {
          lock(&cache).attach(FrameInfo {
            frame_id: created.context.clone(),
            parent_frame_id: Some(parent.clone()),
            name: String::new(),
            url: created.url.clone(),
          });
          children.insert(created.context.clone(), parent.clone());
        }
      },
      Some(BidiEvent::BrowsingContextContextDestroyed(gone)) => {
        if *gone.context == *context {
          return false;
        }
        if children.remove(&gone.context).is_some() {
          lock(&cache).detach(&gone.context);
        }
      },
      Some(BidiEvent::BrowsingContextNavigationCommitted(to)) => move_to(&to.context, &to.url),
      Some(BidiEvent::BrowsingContextHistoryUpdated(to)) => move_within(&to.context, &to.url),
      Some(BidiEvent::BrowsingContextFragmentNavigated(to)) => move_within(&to.context, &to.url),
      _ => {},
    }
    true
  })
}

/// Tell `navigations` what `event` says of the page's own context.
fn main_frame_moved(context: &str, navigations: &Navigations, event: &BidiEvent) {
  let name = |navigation: &Option<String>| navigation.clone().unwrap_or_default();
  match event {
    BidiEvent::BrowsingContextNavigationStarted(to) if to.context == context => {
      navigations.started(&name(&to.navigation), &to.url);
    },
    BidiEvent::BrowsingContextNavigationCommitted(to) if to.context == context => {
      navigations.committed(&name(&to.navigation), &to.url);
    },
    BidiEvent::BrowsingContextDomContentLoaded(of) if of.context == context => {
      navigations.fired_at(&name(&of.navigation), &of.url, NavLifecycle::DomContentLoaded);
    },
    BidiEvent::BrowsingContextLoad(of) if of.context == context => {
      navigations.fired_at(&name(&of.navigation), &of.url, NavLifecycle::Load);
    },
    BidiEvent::BrowsingContextFragmentNavigated(to) if to.context == context => {
      navigations.moved_within(&name(&to.navigation));
    },
    BidiEvent::BrowsingContextHistoryUpdated(to) if to.context == context => navigations.moved_within(""),
    // Firefox says no more of a navigation whose answer brings no document.
    BidiEvent::NetworkFetchError(failed)
      if failed.context.as_deref() == Some(context) && failed.navigation.is_some() =>
    {
      navigations.given_up();
    },
    BidiEvent::NetworkResponseCompleted(answer)
      if answer.context.as_deref() == Some(context)
        && answer.navigation.is_some()
        && matches!(answer.response.status, 204 | 205) =>
    {
      navigations.given_up();
    },
    BidiEvent::BrowsingContextDownloadWillBegin(begins) if begins.context == context => navigations.given_up(),
    BidiEvent::BrowsingContextNavigationAborted(ended) if ended.context == context => {
      navigations.failed(&name(&ended.navigation), "Navigation aborted");
    },
    BidiEvent::BrowsingContextNavigationFailed(ended) if ended.context == context => {
      navigations.failed(&name(&ended.navigation), "Navigation failed");
    },
    _ => {},
  }
}

/// Whether a top-level context's first navigation has started, and whether
/// it has settled: committed, failed, been aborted, or the context closed.
/// A popup opened for a URL starts on an empty document and navigates; one
/// opened for nothing or `about:blank` stays on that document and starts
/// no navigation at all.
#[derive(Default)]
pub(crate) struct FirstNavigation {
  started: AtomicBool,
  settled: AtomicBool,
  notify: tokio::sync::Notify,
}

impl FirstNavigation {
  pub(crate) fn is_settled(&self) -> bool {
    self.settled.load(Ordering::Acquire)
  }

  /// Resolves once the navigation that has started settles, or at once
  /// when none has started.
  pub(crate) async fn settled_if_started(&self) {
    loop {
      let notified = self.notify.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if self.is_settled() || !self.started.load(Ordering::Acquire) {
        return;
      }
      notified.await;
    }
  }

  fn settle(&self) {
    self.settled.store(true, Ordering::Release);
    self.notify.notify_waiters();
  }
}

/// Top-level contexts whose first navigation has not settled, by id.
pub(crate) type FirstNavigations = Arc<Mutex<FxHashMap<String, Arc<FirstNavigation>>>>;

/// Track the first navigation of every top-level context in wire order, so
/// that whatever the reply to a command says, the events sent before it
/// are already counted here.
pub(super) fn first_navigation_observer(navigations: FirstNavigations) -> EventObserver {
  Arc::new(move |event: &BidiMessage| {
    let settle = |context: &str| {
      let ended = lock(&navigations).remove(context);
      if let Some(navigation) = ended {
        navigation.settle();
      }
    };
    match event.event() {
      Some(BidiEvent::BrowsingContextContextCreated(created)) if created.parent.is_none() => {
        lock(&navigations).insert(created.context.clone(), Arc::default());
      },
      Some(BidiEvent::BrowsingContextNavigationStarted(started)) => {
        if let Some(navigation) = lock(&navigations).get(&started.context) {
          navigation.started.store(true, Ordering::Release);
        }
      },
      Some(BidiEvent::BrowsingContextContextDestroyed(gone)) => settle(&gone.context),
      Some(
        BidiEvent::BrowsingContextNavigationCommitted(ended)
        | BidiEvent::BrowsingContextNavigationFailed(ended)
        | BidiEvent::BrowsingContextNavigationAborted(ended),
      ) => settle(&ended.context),
      _ => {},
    }
    true
  })
}
