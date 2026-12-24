//! How long an operation waits when its caller does not say. Playwright:
//! `packages/playwright-core/src/client/timeoutSettings.ts`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use arc_swap::ArcSwapOption;

/// Playwright's floor when nothing in the chain sets a timeout.
pub(crate) const DEFAULT_TIMEOUT_MS: u64 = 30_000;

const UNSET: u64 = u64::MAX;

/// The defaults set on a page or a context, a page asking its context for
/// what it has none of. 0 is no timeout.
pub(crate) struct TimeoutSettings {
  parent: ArcSwapOption<TimeoutSettings>,
  timeout: AtomicU64,
  navigation: AtomicU64,
}

impl Default for TimeoutSettings {
  fn default() -> Self {
    Self {
      parent: ArcSwapOption::empty(),
      timeout: AtomicU64::new(UNSET),
      navigation: AtomicU64::new(UNSET),
    }
  }
}

fn set(value: &AtomicU64) -> Option<u64> {
  Some(value.load(Ordering::Relaxed)).filter(|ms| *ms != UNSET)
}

impl TimeoutSettings {
  pub(crate) fn inherit(&self, parent: Arc<TimeoutSettings>) {
    self.parent.store(Some(parent));
  }

  pub(crate) fn set_timeout(&self, ms: u64) {
    self.timeout.store(ms.min(UNSET - 1), Ordering::Relaxed);
  }

  pub(crate) fn set_navigation_timeout(&self, ms: u64) {
    self.navigation.store(ms.min(UNSET - 1), Ordering::Relaxed);
  }

  pub(crate) fn timeout(&self) -> u64 {
    set(&self.timeout)
      .or_else(|| self.parent.load().as_ref().map(|parent| parent.timeout()))
      .unwrap_or(DEFAULT_TIMEOUT_MS)
  }

  pub(crate) fn navigation_timeout(&self) -> u64 {
    set(&self.navigation)
      .or_else(|| set(&self.timeout))
      .or_else(|| self.parent.load().as_ref().map(|parent| parent.navigation_timeout()))
      .unwrap_or(DEFAULT_TIMEOUT_MS)
  }
}

/// The settings of the page or context something belongs to, which takes it
/// in after it was made.
#[derive(Default)]
pub(crate) struct OwnerTimeouts(std::sync::OnceLock<Arc<TimeoutSettings>>);

impl OwnerTimeouts {
  pub(crate) fn belongs_to(&self, owner: &Arc<TimeoutSettings>) {
    let _ = self.0.set(Arc::clone(owner));
  }

  pub(crate) fn timeout(&self) -> u64 {
    self.0.get().map_or(DEFAULT_TIMEOUT_MS, |owner| owner.timeout())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_page_asks_its_context_for_what_it_was_not_told() {
    let context = Arc::new(TimeoutSettings::default());
    let page = TimeoutSettings::default();
    assert_eq!((page.timeout(), page.navigation_timeout()), (30_000, 30_000));

    page.inherit(Arc::clone(&context));
    context.set_timeout(5);
    assert_eq!((page.timeout(), page.navigation_timeout()), (5, 5));
    context.set_navigation_timeout(7);
    assert_eq!((page.timeout(), page.navigation_timeout()), (5, 7));
    page.set_timeout(0);
    assert_eq!((page.timeout(), page.navigation_timeout()), (0, 0));
    page.set_navigation_timeout(9);
    assert_eq!((page.timeout(), page.navigation_timeout()), (0, 9));
  }

  #[test]
  fn what_a_page_has_waits_as_long_as_the_page() {
    let page = Arc::new(TimeoutSettings::default());
    let owned = OwnerTimeouts::default();
    assert_eq!(owned.timeout(), 30_000);
    owned.belongs_to(&page);
    page.set_timeout(3);
    assert_eq!(owned.timeout(), 3);
  }
}
