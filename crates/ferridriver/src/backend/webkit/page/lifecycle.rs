//! `WebKit` page engine injection latch, context-liveness watch, and navigation lifecycle signals.

use std::sync::atomic::Ordering;

/// The page's current document: whether `window.__fd` is in it, and
/// which execution contexts went with the documents before it.
///
/// One word holds the document's generation and the engine flag, so an
/// injection that finishes after its document was replaced cannot mark
/// the new document as having the engine.
pub(crate) struct EngineLatch {
  state: std::sync::atomic::AtomicU64,
  /// The newest execution context the live target has announced.
  newest_context: std::sync::atomic::AtomicI64,
  /// The target's generation, and the newest context of the documents
  /// gone from it. A target numbers its contexts from one.
  gone: tokio::sync::watch::Sender<(u64, i64)>,
}

impl Default for EngineLatch {
  fn default() -> Self {
    Self {
      state: std::sync::atomic::AtomicU64::new(0),
      newest_context: std::sync::atomic::AtomicI64::new(0),
      gone: tokio::sync::watch::channel((0, 0)).0,
    }
  }
}

impl EngineLatch {
  /// The current document, when the engine is still to go into it.
  pub(super) fn pending(&self) -> Option<u64> {
    let state = self.state.load(Ordering::Acquire);
    (state & 1 == 0).then_some(state)
  }

  /// Record the injection made for `document`, unless a newer document
  /// has replaced it.
  pub(super) fn injected(&self, document: u64) -> bool {
    self
      .state
      .compare_exchange(document, document | 1, Ordering::AcqRel, Ordering::Acquire)
      .is_ok()
  }

  /// A new document, with nothing injected.
  pub(crate) fn reset(&self) {
    self
      .state
      .update(Ordering::AcqRel, Ordering::Acquire, |state| (state | 1) + 1);
  }

  pub(crate) fn context_created(&self, context: i64) {
    self.newest_context.fetch_max(context, Ordering::AcqRel);
  }

  /// The main frame committed a new document: every context announced
  /// so far went with the old one.
  pub(crate) fn document_replaced(&self) {
    self.reset();
    let through = self.newest_context.load(Ordering::Acquire);
    self.gone.send_modify(|gone| gone.1 = gone.1.max(through));
  }

  /// The page moved to another target.
  pub(super) fn target_replaced(&self) {
    self.reset();
    self.newest_context.store(0, Ordering::Release);
    self.gone.send_modify(|gone| *gone = (gone.0 + 1, 0));
  }

  /// Watch for the document `context` belongs to going away.
  pub(super) fn watch(&self, context: i64) -> ContextWatch {
    let gone = self.gone.subscribe();
    let target = gone.borrow().0;
    ContextWatch { gone, target, context }
  }
}

pub(super) struct ContextWatch {
  gone: tokio::sync::watch::Receiver<(u64, i64)>,
  target: u64,
  context: i64,
}

impl ContextWatch {
  pub(super) fn is_gone(&self) -> bool {
    let (target, through) = *self.gone.borrow();
    target != self.target || self.context <= through
  }

  /// Whether the page is still on the target the context was on.
  pub(super) fn on_live_target(&self) -> bool {
    self.gone.borrow().0 == self.target
  }

  pub(super) async fn gone(&mut self) {
    while !self.is_gone() {
      if self.gone.changed().await.is_err() {
        std::future::pending::<()>().await;
      }
    }
  }
}
