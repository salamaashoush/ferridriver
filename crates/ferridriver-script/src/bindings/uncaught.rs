//! What becomes of a callback's failure when nothing awaits the callback: a
//! route handler, an event listener, a timer.
//!
//! The runtime fails the run in progress with it. A test is no such run, so
//! here it ends the test instead, as Playwright's worker ends one on an
//! `unhandledRejection` or an `uncaughtException`: an `expect()` in a
//! listener counts.

use std::sync::{Arc, Mutex, PoisonError};

use rquickjs::{Ctx, JsLifetime};
use tokio::sync::watch;

use crate::error::ScriptError;

/// What ends the running test early: `test.abort()`, or a failure nothing
/// caught. The first one stands.
pub(crate) type Interrupt = watch::Sender<Option<ScriptError>>;

pub(crate) fn interrupt(test: &Interrupt, error: ScriptError) {
  test.send_if_modified(|first| {
    let is_first = first.is_none();
    if is_first {
      *first = Some(error);
    }
    is_first
  });
}

/// The test running in a realm, for the runtime's uncaught hook.
#[derive(Clone, Default)]
pub(crate) struct RunningTest(Arc<Mutex<Option<Interrupt>>>);

#[derive(JsLifetime)]
pub(crate) struct RunningTestUd(pub(crate) RunningTest);

impl RunningTest {
  pub(crate) fn uncaught(&self, error: ScriptError) {
    if let Some(test) = &*self.0.lock().unwrap_or_else(PoisonError::into_inner) {
      interrupt(test, error);
    } else {
      tracing::warn!(target: "ferridriver::script", "uncaught {}: {}", error.kind, error.message);
    }
  }
}

/// Say which test runs from now on, or that none does.
pub(crate) fn set_running_test(ctx: &Ctx<'_>, test: Option<Interrupt>) {
  if let Some(running) = ctx.userdata::<RunningTestUd>() {
    *running.0.0.lock().unwrap_or_else(PoisonError::into_inner) = test;
  }
}
