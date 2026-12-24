//! Locator handler registry — Playwright's `addLocatorHandler` /
//! `removeLocatorHandler`.
//!
//! A handler watches a locator (typically an overlay/modal). Before every
//! actionability retry the registry checks each handler's locator for
//! visibility; when visible, the handler callback runs (it dismisses the
//! overlay), the registry waits for the locator to become hidden (unless
//! `no_wait_after`), then the original action continues.
//!
//! Unlike Playwright, ferridriver has no client/server split: the handler
//! callback runs in-process. The registry therefore stores the callback
//! directly rather than emitting a `locatorHandlerTriggered` event.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;

use crate::error::Result;
use crate::locator::Locator;
use crate::options::AddLocatorHandlerOptions;

/// Callback invoked when a registered handler's locator becomes visible.
/// Receives a [`Locator`] bound to the handler's selector (matching
/// Playwright's `handler(locator)` signature).
pub type LocatorHandlerFn = Arc<dyn Fn(Locator) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync>;

impl crate::page::Page {
  /// Playwright: `page.addLocatorHandler(locator, handler, options?: {
  /// times?, noWaitAfter? })`. `handler` runs whenever `locator`, an overlay
  /// for one, is visible as something on the page is about to be acted on.
  /// The action goes on once the overlay is hidden.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// page
  ///   .add_locator_handler(page.get_by_text("Subscribe?"), |overlay| async move {
  ///     overlay.get_by_role("button").name("No thanks").click().await
  ///   })
  ///   .times(1)
  ///   .await?;
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// As [`Self::register_locator_handler`].
  #[track_caller]
  pub fn add_locator_handler<Fut: Future<Output = Result<()>> + Send + 'static>(
    &self,
    locator: impl Into<Locator>,
    handler: impl Fn(Locator) -> Fut + Send + Sync + 'static,
  ) -> crate::action::Action<'_, AddLocatorHandlerOptions, crate::disposable::Disposable> {
    let locator = locator.into();
    crate::action::Action::new(move |options| {
      let handler: LocatorHandlerFn = Arc::new(move |overlay| Box::pin(handler(overlay)));
      Box::pin(async move { self.register_locator_handler(&locator, handler, options) })
    })
  }

  /// [`Self::add_locator_handler`] for a handler already shared, as a binding
  /// layer holds one. `times: Some(0)` registers nothing.
  ///
  /// # Errors
  ///
  /// Returns an error if `locator` is not of this page's main frame, or its
  /// selector does not parse.
  pub fn register_locator_handler(
    &self,
    locator: &Locator,
    handler: LocatorHandlerFn,
    options: AddLocatorHandlerOptions,
  ) -> Result<crate::disposable::Disposable> {
    if !locator.frame.is_main_frame() {
      return Err(crate::error::FerriError::protocol(
        "addLocatorHandler",
        "Locator must belong to the main frame of this page",
      ));
    }
    let selector = locator.query_selector()?.into_owned();
    let registered = self.locator_handlers().register(selector, handler, options);
    let page = self.clone();
    Ok(crate::disposable::Disposable::new(move || async move {
      if let Some(uid) = registered {
        page.locator_handlers().remove(uid);
      }
      Ok(())
    }))
  }

  /// Playwright: `page.removeLocatorHandler(locator)`: every handler added
  /// for `locator`.
  pub fn remove_locator_handler(&self, locator: &Locator) {
    // A selector that does not parse was never registered.
    if let Ok(selector) = locator.query_selector() {
      self.locator_handlers().remove_by_selector(&selector);
    }
  }
}

struct LocatorHandlerEntry {
  uid: u64,
  /// Selector used both for the visibility checkpoint and for building the
  /// [`Locator`] passed to the callback.
  selector: String,
  callback: LocatorHandlerFn,
  /// Remaining invocations. `None` means unlimited. `Some(0)` is removed.
  times: Option<u32>,
  /// When true, skip waiting for the locator to become hidden after the
  /// handler runs (Playwright `noWaitAfter`).
  no_wait_after: bool,
}

/// Registry of locator handlers stored on a [`crate::page::Page`].
///
/// `running` guards against re-entrancy: handlers must not fire from inside a
/// handler callback (Playwright's `_locatorHandlerRunningCounter`).
#[derive(Default)]
pub(crate) struct LocatorHandlerRegistry {
  inner: Mutex<RegistryState>,
}

#[derive(Default)]
struct RegistryState {
  handlers: Vec<LocatorHandlerEntry>,
  next_uid: u64,
  running: bool,
}

impl LocatorHandlerRegistry {
  /// Register a handler for `selector`. Returns the assigned uid. A `times`
  /// of `Some(0)` registers nothing and returns `None`.
  pub(crate) fn register(
    &self,
    selector: String,
    callback: LocatorHandlerFn,
    options: AddLocatorHandlerOptions,
  ) -> Option<u64> {
    let AddLocatorHandlerOptions { times, no_wait_after } = options;
    if times == Some(0) {
      return None;
    }
    let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    state.next_uid += 1;
    let uid = state.next_uid;
    state.handlers.push(LocatorHandlerEntry {
      uid,
      selector,
      callback,
      times,
      no_wait_after: no_wait_after == Some(true),
    });
    Some(uid)
  }

  /// Remove every handler whose selector equals `selector` (Playwright's
  /// `removeLocatorHandler(locator)` compares by locator equality, which for
  /// our purposes is selector-string equality).
  pub(crate) fn remove_by_selector(&self, selector: &str) {
    let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    state.handlers.retain(|h| h.selector != selector);
  }

  fn remove(&self, uid: u64) {
    let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    state.handlers.retain(|handler| handler.uid != uid);
  }

  fn is_empty(&self) -> bool {
    self
      .inner
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .handlers
      .is_empty()
  }
}

/// Run the locator-handler checkpoint for `page` before an actionability
/// attempt. Mirrors Playwright's `_performLocatorHandlersCheckpoint`:
///
/// 1. Skip entirely if a handler is already running (re-entrancy guard).
/// 2. For each handler, if its locator is visible, invoke the callback.
/// 3. Decrement `times`; auto-remove when it hits zero.
/// 4. Unless `no_wait_after`, wait for the locator to become hidden.
///
/// Errors from individual handlers/visibility checks are swallowed so the
/// outer action retry loop continues — exactly as Playwright keeps polling.
pub(crate) async fn perform_checkpoint(page: &crate::page::Page) {
  let registry = page.locator_handlers();
  if registry.is_empty() {
    return;
  }
  {
    let mut state = registry.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.running {
      return;
    }
    state.running = true;
  }
  let _running = Running(registry);

  // Snapshot the (uid, selector, callback, no_wait_after) tuples so we don't
  // hold the lock across awaits.
  let snapshot: Vec<(u64, String, LocatorHandlerFn, bool)> = {
    let state = registry.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    state
      .handlers
      .iter()
      .map(|h| (h.uid, h.selector.clone(), Arc::clone(&h.callback), h.no_wait_after))
      .collect()
  };

  for (uid, selector, callback, no_wait_after) in snapshot {
    let locator = page.locator(&selector);
    let visible = locator.is_visible().await.unwrap_or(false);
    if !visible {
      continue;
    }

    // Decrement before running so a callback that triggers another checkpoint
    // (guarded by `running`) sees the updated count once we return.
    let should_run = {
      let mut state = registry.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
      match state.handlers.iter_mut().find(|h| h.uid == uid) {
        Some(entry) => match entry.times {
          Some(0) => false,
          Some(ref mut n) => {
            *n -= 1;
            true
          },
          None => true,
        },
        None => false,
      }
    };
    if !should_run {
      continue;
    }

    let _ = callback(locator.clone()).await;

    let remove = {
      let state = registry.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
      state
        .handlers
        .iter()
        .find(|h| h.uid == uid)
        .is_some_and(|h| h.times == Some(0))
    };
    if remove {
      let mut state = registry.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
      state.handlers.retain(|h| h.uid != uid);
    }

    if !no_wait_after {
      // Best-effort wait for the overlay to disappear so the original action
      // doesn't immediately re-trip the handler.
      let _ = wait_hidden(&locator).await;
    }
  }
}

/// Lets the next checkpoint run the handlers again once this one is over,
/// also when the action it is part of was given up.
struct Running<'a>(&'a LocatorHandlerRegistry);

impl Drop for Running<'_> {
  fn drop(&mut self) {
    let mut state = self.0.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    state.running = false;
  }
}

/// Poll until the locator is no longer visible, capped at 30s.
async fn wait_hidden(locator: &Locator) -> Result<()> {
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
  loop {
    if !locator.is_visible().await.unwrap_or(false) {
      return Ok(());
    }
    if std::time::Instant::now() >= deadline {
      return Ok(());
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
  }
}
