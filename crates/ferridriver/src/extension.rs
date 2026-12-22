//! Hooks for features that live in crates built on this one.
//!
//! A page with none costs one atomic load per input or capture.

use std::any::{Any, TypeId};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use futures::future::BoxFuture;
use rustc_hash::{FxHashMap, FxHashSet};

/// Something a feature shows on top of a page, which scripts must neither hit nor see.
pub trait PageOverlay: Send + Sync {
  /// Input is about to be sent to the page.
  fn before_input(&self) -> BoxFuture<'_, ()>;

  /// The page is about to be captured. Calls nest.
  fn before_capture(&self) -> BoxFuture<'_, ()>;

  /// The capture announced by [`Self::before_capture`] is over.
  fn after_capture(&self) -> BoxFuture<'_, ()>;

  /// CDP `backendNodeId`s of the overlay's elements, left out of accessibility snapshots.
  fn host_nodes(&self) -> FxHashSet<i64>;
}

/// What other crates attached to one page. Clones share it, as do all handles of the page.
#[derive(Clone, Default)]
pub struct PageExtensions(Arc<Inner>);

#[derive(Default)]
struct Inner {
  states: Mutex<FxHashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
  has_overlay: AtomicBool,
  overlay: RwLock<Option<Arc<dyn PageOverlay>>>,
}

impl PageExtensions {
  /// The page's `T`, made on first use and dropped with the page. `make` must not use the
  /// page's extensions.
  pub fn get_or_insert_with<T: Send + Sync + 'static>(&self, make: impl FnOnce() -> T) -> Arc<T> {
    let mut states = self.0.states.lock().unwrap_or_else(PoisonError::into_inner);
    let known = states.get(&TypeId::of::<T>()).cloned();
    if let Some(state) = known.and_then(|state| state.downcast().ok()) {
      return state;
    }
    let state = Arc::new(make());
    states.insert(TypeId::of::<T>(), Arc::clone(&state) as Arc<dyn Any + Send + Sync>);
    state
  }

  /// The page's `T`, if anything made one.
  #[must_use]
  pub fn get<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
    let states = self.0.states.lock().unwrap_or_else(PoisonError::into_inner);
    let state = states.get(&TypeId::of::<T>()).cloned();
    drop(states);
    state?.downcast().ok()
  }

  /// Put `overlay` on the page, in place of the one it had.
  pub fn set_overlay(&self, overlay: Arc<dyn PageOverlay>) {
    *self.0.overlay.write().unwrap_or_else(PoisonError::into_inner) = Some(overlay);
    self.0.has_overlay.store(true, Ordering::Release);
  }

  /// Take `overlay` off the page, unless another has replaced it.
  pub fn remove_overlay(&self, overlay: &Arc<dyn PageOverlay>) {
    let mut current = self.0.overlay.write().unwrap_or_else(PoisonError::into_inner);
    if current.as_ref().is_some_and(|current| Arc::ptr_eq(current, overlay)) {
      *current = None;
      self.0.has_overlay.store(false, Ordering::Release);
    }
  }

  /// The page's overlay.
  #[must_use]
  pub fn overlay(&self) -> Option<Arc<dyn PageOverlay>> {
    if !self.0.has_overlay.load(Ordering::Acquire) {
      return None;
    }
    self.0.overlay.read().unwrap_or_else(PoisonError::into_inner).clone()
  }

  pub(crate) async fn before_input(&self) {
    if let Some(overlay) = self.overlay() {
      overlay.before_input().await;
    }
  }

  /// Hide the overlay until [`HiddenOverlay::restore`].
  pub(crate) async fn hide_overlay(&self) -> HiddenOverlay {
    let overlay = self.overlay();
    if let Some(ref overlay) = overlay {
      overlay.before_capture().await;
    }
    HiddenOverlay(overlay)
  }
}

#[must_use = "the overlay stays hidden until restored"]
pub(crate) struct HiddenOverlay(Option<Arc<dyn PageOverlay>>);

impl HiddenOverlay {
  pub(crate) async fn restore(self) {
    if let Some(overlay) = self.0 {
      overlay.after_capture().await;
    }
  }
}

impl std::fmt::Debug for PageExtensions {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("PageExtensions").finish_non_exhaustive()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_page_holds_one_state_per_type() {
    let page = PageExtensions::default();
    assert!(page.get::<Mutex<u32>>().is_none(), "asking makes nothing");
    *page.get_or_insert_with(|| Mutex::new(0_u32)).lock().unwrap() = 7;
    assert_eq!(*page.get::<Mutex<u32>>().unwrap().lock().unwrap(), 7);
    assert!(page.get::<Mutex<String>>().is_none());
    assert!(page.overlay().is_none());
  }

  struct Nothing;

  impl PageOverlay for Nothing {
    fn before_input(&self) -> BoxFuture<'_, ()> {
      Box::pin(async {})
    }
    fn before_capture(&self) -> BoxFuture<'_, ()> {
      Box::pin(async {})
    }
    fn after_capture(&self) -> BoxFuture<'_, ()> {
      Box::pin(async {})
    }
    fn host_nodes(&self) -> FxHashSet<i64> {
      FxHashSet::default()
    }
  }

  #[test]
  fn removing_an_overlay_leaves_its_successor() {
    let page = PageExtensions::default();
    let [old, new]: [Arc<dyn PageOverlay>; 2] = [Arc::new(Nothing), Arc::new(Nothing)];
    page.set_overlay(Arc::clone(&old));
    page.set_overlay(Arc::clone(&new));
    page.remove_overlay(&old);
    assert!(page.overlay().is_some());
    page.remove_overlay(&new);
    assert!(page.overlay().is_none());
  }
}
