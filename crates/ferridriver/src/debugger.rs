//! `BrowserContext.debugger` — architecture-native, zero-overhead-when-idle
//! programmatic stepping debugger (Playwright 1.59).
//!
//! Mirrors Playwright's `Debugger` (`packages/playwright-core/src/client/debugger.ts`
//! and `packages/playwright-core/src/server/debugger.ts`):
//!
//! ```ts
//! interface Debugger extends EventEmitter {
//!   requestPause(): Promise<void>;
//!   resume(): Promise<void>;
//!   next(): Promise<void>;
//!   runTo(location: { file: string; line?: number; column?: number }): Promise<void>;
//!   pausedDetails(): { location: { file: string; line?: number; column?: number }; title: string } | null;
//!   on(event: 'pausedstatechanged', listener: () => void): this;
//! }
//! ```
//!
//! # Zero-overhead hot path
//!
//! Normal runs never arm the debugger. [`ContextDebugger::before_action`] checks a
//! single `AtomicBool` with `Ordering::Relaxed` before touching any lock, channel, or
//! heap allocation, so idle execution pays one relaxed load per instrumented boundary.
//!
//! While parked, an action holds a [`crate::pause::ParkGuard`] on the process
//! [`crate::pause::PauseClock`] so action/test deadlines suspend rather than firing
//! while a caller inspects the page.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{broadcast, watch};

/// Source location for [`ContextDebugger::run_to`] and [`PausedDetails`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebuggerLocation {
  pub file: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub line: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub column: Option<u32>,
}

impl From<crate::trace::StackFrame> for DebuggerLocation {
  fn from(frame: crate::trace::StackFrame) -> Self {
    Self {
      file: frame.file,
      line: Some(frame.line),
      column: Some(frame.column),
    }
  }
}

/// Details of the API action currently parked in [`ContextDebugger::before_action`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PausedDetails {
  pub location: DebuggerLocation,
  pub title: String,
}

/// Callback invoked whenever the debugger transitions between paused and unpaused.
pub type PausedStateCallback = Arc<dyn Fn() + Send + Sync>;

/// Identifier returned by [`ContextDebugger::on_paused_state_changed`] for
/// [`ContextDebugger::off_paused_state_changed`].
pub type DebuggerListenerId = u64;

/// Capacity of the `'pausedstatechanged'` broadcast channel.
const PAUSED_STATE_CHANNEL_CAPACITY: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
enum PauseMode {
  /// Idle — no actions pause (`armed == false`).
  Running,
  /// Pause before the next instrumented action (`requestPause` / `next`).
  PauseOnNext,
  /// Pause before the next action matching `target` (`runTo`).
  RunTo(DebuggerLocation),
  /// Owning context closed; release any parked action and ignore further arming.
  Closed,
}

struct DebuggerState {
  mode: PauseMode,
  paused: Option<PausedDetails>,
  active_pause_id: Option<u64>,
  next_pause_id: u64,
  /// Monotonic release epoch incremented on every release/cancel/close so
  /// waiters on `epoch_tx` never suffer lost wakeups.
  epoch: u64,
}

struct PausedListener {
  id: DebuggerListenerId,
  callback: PausedStateCallback,
  once: bool,
}

struct DebuggerInner {
  /// Fast-path gate checked with `Ordering::Relaxed` before any lock or allocation.
  armed: AtomicBool,
  state: Mutex<DebuggerState>,
  epoch_tx: watch::Sender<u64>,
  paused_state_changed: broadcast::Sender<()>,
  listeners: Mutex<Vec<PausedListener>>,
  next_listener_id: AtomicU64,
}

impl std::fmt::Debug for DebuggerInner {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    f.debug_struct("DebuggerInner")
      .field("armed", &self.armed.load(Ordering::Relaxed))
      .field("mode", &state.mode)
      .field("paused", &state.paused)
      .finish_non_exhaustive()
  }
}

/// Per-`BrowserContext` programmatic debugger (`context.debugger`).
///
/// Cheap to clone: every clone shares one underlying state machine.
#[derive(Clone, Debug)]
pub struct ContextDebugger {
  inner: Arc<DebuggerInner>,
}

impl Default for ContextDebugger {
  fn default() -> Self {
    Self::new()
  }
}

impl ContextDebugger {
  /// Create a new idle debugger.
  #[must_use]
  pub fn new() -> Self {
    let (epoch_tx, _) = watch::channel(0u64);
    let (paused_state_changed, _) = broadcast::channel(PAUSED_STATE_CHANNEL_CAPACITY);
    Self {
      inner: Arc::new(DebuggerInner {
        armed: AtomicBool::new(false),
        state: Mutex::new(DebuggerState {
          mode: PauseMode::Running,
          paused: None,
          active_pause_id: None,
          next_pause_id: 1,
          epoch: 0,
        }),
        epoch_tx,
        paused_state_changed,
        listeners: Mutex::new(Vec::new()),
        next_listener_id: AtomicU64::new(1),
      }),
    }
  }

  /// Fast-path probe: `true` only when `request_pause`, `next`, or `run_to`
  /// has armed the debugger.
  #[inline]
  #[must_use]
  pub fn is_armed(&self) -> bool {
    self.inner.armed.load(Ordering::Relaxed)
  }

  /// Arm pause before the next instrumented API action.
  ///
  /// Mirrors Playwright's `debugger.requestPause()`.
  pub fn request_pause(&self) {
    let mut state = self
      .inner
      .state
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.mode == PauseMode::Closed {
      return;
    }
    state.mode = PauseMode::PauseOnNext;
    self.inner.armed.store(true, Ordering::Release);
  }

  /// Clear any active pause/step/`runTo` condition and wake a parked action.
  ///
  /// Mirrors Playwright's `debugger.resume()`.
  pub fn resume(&self) {
    let was_paused = {
      let mut state = self
        .inner
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      if state.mode != PauseMode::Closed {
        state.mode = PauseMode::Running;
      }
      self.inner.armed.store(false, Ordering::Release);
      clear_paused_and_bump(&mut state, &self.inner.epoch_tx)
    };
    if was_paused {
      self.emit_paused_state_changed();
    }
  }

  /// Resume the currently paused action and re-arm pause for the very next action.
  ///
  /// Mirrors Playwright's `debugger.next()`.
  pub fn next(&self) {
    let was_paused = {
      let mut state = self
        .inner
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      if state.mode == PauseMode::Closed {
        return;
      }
      state.mode = PauseMode::PauseOnNext;
      self.inner.armed.store(true, Ordering::Release);
      clear_paused_and_bump(&mut state, &self.inner.epoch_tx)
    };
    if was_paused {
      self.emit_paused_state_changed();
    }
  }

  /// Resume until an action matching `location` (`file`, plus optional `line`
  /// and `column`) is reached, then pause there.
  ///
  /// Mirrors Playwright's `debugger.runTo(location)`.
  pub fn run_to(&self, location: DebuggerLocation) {
    let was_paused = {
      let mut state = self
        .inner
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      if state.mode == PauseMode::Closed {
        return;
      }
      state.mode = PauseMode::RunTo(location);
      self.inner.armed.store(true, Ordering::Release);
      clear_paused_and_bump(&mut state, &self.inner.epoch_tx)
    };
    if was_paused {
      self.emit_paused_state_changed();
    }
  }

  /// Details of the currently paused action, or `None` if running.
  ///
  /// Mirrors Playwright's `debugger.pausedDetails()`.
  #[must_use]
  pub fn paused_details(&self) -> Option<PausedDetails> {
    self
      .inner
      .state
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .paused
      .clone()
  }

  /// Subscribe to `'pausedstatechanged'` transitions (`None <-> Some`).
  #[must_use]
  pub fn subscribe_paused_state_changed(&self) -> broadcast::Receiver<()> {
    self.inner.paused_state_changed.subscribe()
  }

  /// Register a callback fired whenever the paused state transitions
  /// (`None <-> Some`).
  pub fn on_paused_state_changed(&self, callback: PausedStateCallback) -> DebuggerListenerId {
    self.register_listener(callback, false)
  }

  /// One-shot variant of [`Self::on_paused_state_changed`].
  pub fn once_paused_state_changed(&self, callback: PausedStateCallback) -> DebuggerListenerId {
    self.register_listener(callback, true)
  }

  /// Have callback `id` called before the others, as Node's
  /// `prependListener` does.
  pub fn bring_to_front(&self, id: DebuggerListenerId) {
    let mut listeners = self
      .inner
      .listeners
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    listeners.sort_by_key(|l| l.id != id);
  }

  /// Remove a previously registered `'pausedstatechanged'` callback.
  pub fn off_paused_state_changed(&self, id: DebuggerListenerId) {
    let mut listeners = self
      .inner
      .listeners
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    listeners.retain(|l| l.id != id);
  }

  fn register_listener(&self, callback: PausedStateCallback, once: bool) -> DebuggerListenerId {
    let id = self.inner.next_listener_id.fetch_add(1, Ordering::Relaxed);
    let mut listeners = self
      .inner
      .listeners
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    listeners.push(PausedListener { id, callback, once });
    id
  }

  /// Async checkpoint called before an instrumented API action runs.
  ///
  /// Returns immediately after one relaxed atomic load when the debugger is
  /// idle. When armed, suspends cleanly until [`Self::resume`], [`Self::next`],
  /// [`Self::run_to`], [`Self::close`], cancellation, or an active
  /// [`crate::abort::AbortSignal`].
  pub async fn before_action(&self, title: &str, location: Option<DebuggerLocation>) {
    if !self.inner.armed.load(Ordering::Relaxed) {
      return;
    }
    self.before_action_slow(title, location).await;
  }

  async fn before_action_slow(&self, title: &str, location: Option<DebuggerLocation>) {
    loop {
      let decision = {
        let mut state = self
          .inner
          .state
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner);

        match &state.mode {
          PauseMode::Running | PauseMode::Closed => CheckpointDecision::Proceed,
          PauseMode::PauseOnNext | PauseMode::RunTo(_) if state.paused.is_some() => {
            // Another action is already parked; wait for its pause epoch to end
            // and re-evaluate the updated mode.
            let epoch = state.epoch;
            let rx = self.inner.epoch_tx.subscribe();
            CheckpointDecision::WaitForOther { epoch, rx }
          },
          PauseMode::RunTo(target) if !matches_location(location.as_ref(), target) => CheckpointDecision::Proceed,
          PauseMode::PauseOnNext | PauseMode::RunTo(_) => {
            let pause_id = state.next_pause_id;
            state.next_pause_id = state.next_pause_id.wrapping_add(1);
            let details = PausedDetails {
              location: location.clone().unwrap_or_else(|| DebuggerLocation {
                file: String::new(),
                line: None,
                column: None,
              }),
              title: title.to_string(),
            };
            state.paused = Some(details);
            state.active_pause_id = Some(pause_id);
            let epoch = state.epoch;
            let rx = self.inner.epoch_tx.subscribe();
            CheckpointDecision::Pause { pause_id, epoch, rx }
          },
        }
      };

      match decision {
        CheckpointDecision::Proceed => return,
        CheckpointDecision::WaitForOther { epoch, mut rx } => {
          if !wait_for_epoch_or_abort(&mut rx, epoch).await {
            return;
          }
        },
        CheckpointDecision::Pause {
          pause_id,
          epoch,
          mut rx,
        } => {
          let guard = PausedGuard {
            inner: Arc::clone(&self.inner),
            pause_id,
            _park: DebuggerParkToken::acquire(),
          };
          self.emit_paused_state_changed();
          let _ = wait_for_epoch_or_abort(&mut rx, epoch).await;
          drop(guard);
          return;
        },
      }
    }
  }

  /// Close this debugger (called when its owning `BrowserContext` closes).
  ///
  /// Permanently disarms the debugger and wakes any parked action so context
  /// teardown can never deadlock.
  pub fn close(&self) {
    let was_paused = {
      let mut state = self
        .inner
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      state.mode = PauseMode::Closed;
      self.inner.armed.store(false, Ordering::Release);
      clear_paused_and_bump(&mut state, &self.inner.epoch_tx)
    };
    if was_paused {
      self.emit_paused_state_changed();
    }
  }

  fn emit_paused_state_changed(&self) {
    emit_paused_state_changed_inner(&self.inner);
  }
}

#[async_trait::async_trait]
impl crate::trace::ActionGate for ContextDebugger {
  async fn before_action(&self, action: &crate::trace::ActionInfo) {
    if !self.is_armed() {
      return;
    }
    let location = action.location.clone().map(DebuggerLocation::from);
    self.before_action_slow(&action.title, location).await;
  }
}

enum CheckpointDecision {
  Proceed,
  WaitForOther {
    epoch: u64,
    rx: watch::Receiver<u64>,
  },
  Pause {
    pause_id: u64,
    epoch: u64,
    rx: watch::Receiver<u64>,
  },
}

/// Ref-counted hold on the process [`crate::pause::PauseClock`] so two
/// concurrently parked contexts (or parallel tests) do not overwrite or
/// prematurely end each other's park window.
struct ActiveParks {
  count: usize,
  guard: Option<crate::pause::ParkGuard>,
}

static ACTIVE_PARKS: Mutex<ActiveParks> = Mutex::new(ActiveParks { count: 0, guard: None });

struct DebuggerParkToken;

impl DebuggerParkToken {
  fn acquire() -> Self {
    let mut active = ACTIVE_PARKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if active.count == 0 {
      active.guard = Some(crate::pause::pause_clock().park());
    }
    active.count += 1;
    Self
  }
}

impl Drop for DebuggerParkToken {
  fn drop(&mut self) {
    let mut active = ACTIVE_PARKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    active.count = active.count.saturating_sub(1);
    if active.count == 0 {
      active.guard = None;
    }
  }
}

/// RAII cleanup for a parked action.
///
/// Holds a ref-counted [`DebuggerParkToken`] on the process
/// [`crate::pause::PauseClock`] for the lifetime of the park and ensures
/// that if the awaiting future is cancelled or aborted before
/// `resume`/`next`/`run_to`/`close` ran, `paused` is cleared and
/// `'pausedstatechanged'` is emitted cleanly.
struct PausedGuard {
  inner: Arc<DebuggerInner>,
  pause_id: u64,
  _park: DebuggerParkToken,
}

impl Drop for PausedGuard {
  fn drop(&mut self) {
    let was_active = {
      let mut state = self
        .inner
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      if state.active_pause_id == Some(self.pause_id) {
        clear_paused_and_bump(&mut state, &self.inner.epoch_tx)
      } else {
        false
      }
    };
    if was_active {
      emit_paused_state_changed_inner(&self.inner);
    }
  }
}

fn clear_paused_and_bump(state: &mut DebuggerState, epoch_tx: &watch::Sender<u64>) -> bool {
  let was_paused = state.paused.take().is_some();
  state.active_pause_id = None;
  state.epoch = state.epoch.wrapping_add(1);
  let _ = epoch_tx.send(state.epoch);
  was_paused
}

fn emit_paused_state_changed_inner(inner: &DebuggerInner) {
  let _ = inner.paused_state_changed.send(());
  let callbacks: Vec<PausedStateCallback> = {
    let mut listeners = inner
      .listeners
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let cbs = listeners.iter().map(|l| Arc::clone(&l.callback)).collect();
    listeners.retain(|l| !l.once);
    cbs
  };
  for cb in callbacks {
    cb();
  }
}

/// Wait until `rx` advances past `epoch`, or return `false` if aborted/closed.
async fn wait_for_epoch_or_abort(rx: &mut watch::Receiver<u64>, epoch: u64) -> bool {
  let wait = rx.wait_for(|&current| current != epoch);
  match crate::abort::current() {
    Some(signal) => {
      if signal.is_aborted() {
        return false;
      }
      tokio::select! {
        biased;
        res = wait => res.is_ok(),
        () = signal.aborted() => false,
      }
    },
    None => wait.await.is_ok(),
  }
}

/// Match an action's source location against a [`ContextDebugger::run_to`] target.
///
/// Matches exact file paths or a path-boundary suffix (so `checkout.spec.ts`
/// matches `/workspace/tests/checkout.spec.ts` without matching `out.spec.ts`),
/// plus optional `line` and `column` constraints.
fn matches_location(actual: Option<&DebuggerLocation>, target: &DebuggerLocation) -> bool {
  let Some(actual) = actual else {
    return false;
  };
  let file_matches = actual.file == target.file
    || actual
      .file
      .strip_suffix(&target.file)
      .is_some_and(|parent| parent.ends_with(['/', '\\']));
  if !file_matches {
    return false;
  }
  if let Some(line) = target.line
    && actual.line != Some(line)
  {
    return false;
  }
  if let Some(column) = target.column
    && actual.column != Some(column)
  {
    return false;
  }
  true
}

#[cfg(test)]
mod tests {
  use std::sync::atomic::AtomicUsize;
  use std::time::Duration;

  use super::*;

  fn loc(file: &str, line: u32, col: Option<u32>) -> DebuggerLocation {
    DebuggerLocation {
      file: file.to_string(),
      line: Some(line),
      column: col,
    }
  }

  #[tokio::test]
  async fn idle_fast_path_never_parks_or_emits() {
    let dbg = ContextDebugger::new();
    let mut events = dbg.subscribe_paused_state_changed();
    assert!(!dbg.is_armed());
    assert!(dbg.paused_details().is_none());

    dbg
      .before_action("page.click", Some(loc("app.spec.ts", 10, Some(5))))
      .await;

    assert!(!dbg.is_armed());
    assert!(dbg.paused_details().is_none());
    assert!(events.try_recv().is_err(), "idle action must not emit events");
  }

  #[tokio::test]
  async fn request_pause_next_run_to_resume_and_events() {
    let dbg = ContextDebugger::new();
    let mut events = dbg.subscribe_paused_state_changed();

    // 1. Arm pause before next action.
    dbg.request_pause();
    assert!(dbg.is_armed());
    assert!(dbg.paused_details().is_none());

    let dbg_task = dbg.clone();
    let completed = Arc::new(AtomicUsize::new(0));
    let completed_task = Arc::clone(&completed);

    let runner = tokio::spawn(async move {
      dbg_task
        .before_action("page.goto", Some(loc("/repo/tests/login.spec.ts", 10, Some(3))))
        .await;
      completed_task.store(1, Ordering::SeqCst);

      dbg_task
        .before_action("locator.fill", Some(loc("/repo/tests/login.spec.ts", 14, Some(5))))
        .await;
      completed_task.store(2, Ordering::SeqCst);

      // Should be skipped by run_to(line 25).
      dbg_task
        .before_action("locator.hover", Some(loc("/repo/tests/login.spec.ts", 18, Some(5))))
        .await;
      completed_task.store(3, Ordering::SeqCst);

      // Target of run_to(line 25).
      dbg_task
        .before_action("locator.click", Some(loc("/repo/tests/login.spec.ts", 25, Some(9))))
        .await;
      completed_task.store(4, Ordering::SeqCst);

      // Runs straight through after resume().
      dbg_task
        .before_action("page.title", Some(loc("/repo/tests/login.spec.ts", 30, Some(1))))
        .await;
      completed_task.store(5, Ordering::SeqCst);
    });

    // Wait for first pause (None -> Some).
    tokio::time::timeout(Duration::from_secs(2), events.recv())
      .await
      .expect("pause 1 event")
      .expect("channel open");
    assert_eq!(completed.load(Ordering::SeqCst), 0);
    assert_eq!(
      dbg.paused_details(),
      Some(PausedDetails {
        location: loc("/repo/tests/login.spec.ts", 10, Some(3)),
        title: "page.goto".to_string(),
      })
    );

    // 2. Step with next(): emits Some -> None, runs action 1, then parks on action 2 (None -> Some).
    dbg.next();
    assert!(dbg.paused_details().is_none());
    tokio::time::timeout(Duration::from_secs(2), events.recv())
      .await
      .expect("unpause 1 event")
      .expect("channel open");
    tokio::time::timeout(Duration::from_secs(2), events.recv())
      .await
      .expect("pause 2 event")
      .expect("channel open");
    assert_eq!(completed.load(Ordering::SeqCst), 1);
    assert_eq!(
      dbg.paused_details(),
      Some(PausedDetails {
        location: loc("/repo/tests/login.spec.ts", 14, Some(5)),
        title: "locator.fill".to_string(),
      })
    );

    // 3. runTo(login.spec.ts:25) — skips line 18, pauses at line 25 via path-boundary suffix.
    dbg.run_to(DebuggerLocation {
      file: "login.spec.ts".to_string(),
      line: Some(25),
      column: None,
    });
    assert!(dbg.paused_details().is_none());
    tokio::time::timeout(Duration::from_secs(2), events.recv())
      .await
      .expect("unpause 2 event")
      .expect("channel open");
    tokio::time::timeout(Duration::from_secs(2), events.recv())
      .await
      .expect("pause 3 event")
      .expect("channel open");
    assert_eq!(completed.load(Ordering::SeqCst), 3);
    assert_eq!(
      dbg.paused_details(),
      Some(PausedDetails {
        location: loc("/repo/tests/login.spec.ts", 25, Some(9)),
        title: "locator.click".to_string(),
      })
    );

    // 4. resume() releases action 4 and lets action 5 finish without pausing.
    dbg.resume();
    assert!(!dbg.is_armed());
    assert!(dbg.paused_details().is_none());
    tokio::time::timeout(Duration::from_secs(2), events.recv())
      .await
      .expect("unpause 3 event")
      .expect("channel open");

    tokio::time::timeout(Duration::from_secs(2), runner)
      .await
      .expect("runner finished")
      .expect("no panic");
    assert_eq!(completed.load(Ordering::SeqCst), 5);
    assert!(events.try_recv().is_err(), "no trailing events after resume");
  }

  #[tokio::test]
  async fn close_wakes_parked_action_and_disarms_permanently() {
    let dbg = ContextDebugger::new();
    let mut events = dbg.subscribe_paused_state_changed();
    dbg.request_pause();

    let dbg_task = dbg.clone();
    let task = tokio::spawn(async move {
      dbg_task.before_action("page.click", None).await;
    });

    tokio::time::timeout(Duration::from_secs(2), events.recv())
      .await
      .expect("paused")
      .expect("channel open");
    assert!(dbg.paused_details().is_some());

    dbg.close();
    assert!(!dbg.is_armed());
    assert!(dbg.paused_details().is_none());

    tokio::time::timeout(Duration::from_secs(2), events.recv())
      .await
      .expect("unpaused on close")
      .expect("channel open");
    tokio::time::timeout(Duration::from_secs(2), task)
      .await
      .expect("parked action woke on close")
      .expect("no panic");

    // Further arming after close is a no-op.
    dbg.request_pause();
    assert!(!dbg.is_armed());
    dbg.before_action("page.goto", None).await;
  }

  #[tokio::test]
  async fn abort_signal_releases_parked_action_cleanly() {
    let dbg = ContextDebugger::new();
    let mut events = dbg.subscribe_paused_state_changed();
    dbg.request_pause();

    let signal = crate::abort::AbortSignal::new();
    let dbg_task = dbg.clone();
    let sig_task = signal.clone();
    let task = tokio::spawn(async move {
      crate::abort::scope(Some(sig_task), dbg_task.before_action("page.fill", None)).await;
    });

    tokio::time::timeout(Duration::from_secs(2), events.recv())
      .await
      .expect("paused")
      .expect("channel open");
    assert!(dbg.paused_details().is_some());

    signal.abort("cancelled");

    tokio::time::timeout(Duration::from_secs(2), task)
      .await
      .expect("aborted action exited")
      .expect("no panic");
    tokio::time::timeout(Duration::from_secs(2), events.recv())
      .await
      .expect("unpaused after abort")
      .expect("channel open");
    assert!(dbg.paused_details().is_none());
  }

  #[tokio::test]
  async fn callback_listeners_support_on_once_and_off() {
    let dbg = ContextDebugger::new();
    let on_count = Arc::new(AtomicUsize::new(0));
    let once_count = Arc::new(AtomicUsize::new(0));
    let off_count = Arc::new(AtomicUsize::new(0));

    let on_c = Arc::clone(&on_count);
    let _on_id = dbg.on_paused_state_changed(Arc::new(move || {
      on_c.fetch_add(1, Ordering::SeqCst);
    }));
    let once_c = Arc::clone(&once_count);
    let _once_id = dbg.once_paused_state_changed(Arc::new(move || {
      once_c.fetch_add(1, Ordering::SeqCst);
    }));
    let off_c = Arc::clone(&off_count);
    let off_id = dbg.on_paused_state_changed(Arc::new(move || {
      off_c.fetch_add(1, Ordering::SeqCst);
    }));
    dbg.off_paused_state_changed(off_id);

    let mut events = dbg.subscribe_paused_state_changed();
    dbg.request_pause();
    let dbg_task = dbg.clone();
    let task = tokio::spawn(async move {
      dbg_task.before_action("page.click", None).await;
    });
    events.recv().await.unwrap();
    dbg.resume();
    events.recv().await.unwrap();
    task.await.unwrap();

    assert_eq!(on_count.load(Ordering::SeqCst), 2, "pause + unpause");
    assert_eq!(once_count.load(Ordering::SeqCst), 1, "once fires strictly once");
    assert_eq!(off_count.load(Ordering::SeqCst), 0, "removed listener never fires");
  }

  #[test]
  fn location_matching_enforces_path_boundary_and_optional_coords() {
    let actual = loc("/workspace/tests/checkout.spec.ts", 42, Some(7));

    assert!(matches_location(
      Some(&actual),
      &DebuggerLocation {
        file: "/workspace/tests/checkout.spec.ts".to_string(),
        line: Some(42),
        column: Some(7),
      }
    ));
    assert!(matches_location(
      Some(&actual),
      &DebuggerLocation {
        file: "checkout.spec.ts".to_string(),
        line: Some(42),
        column: None,
      }
    ));
    assert!(matches_location(
      Some(&actual),
      &DebuggerLocation {
        file: "tests/checkout.spec.ts".to_string(),
        line: None,
        column: None,
      }
    ));
    assert!(
      !matches_location(
        Some(&actual),
        &DebuggerLocation {
          file: "out.spec.ts".to_string(),
          line: Some(42),
          column: None,
        }
      ),
      "suffix without path boundary must not match"
    );
    assert!(!matches_location(
      Some(&actual),
      &DebuggerLocation {
        file: "checkout.spec.ts".to_string(),
        line: Some(43),
        column: None,
      }
    ));
    assert!(!matches_location(
      Some(&actual),
      &DebuggerLocation {
        file: "checkout.spec.ts".to_string(),
        line: Some(42),
        column: Some(8),
      }
    ));
    assert!(!matches_location(
      None,
      &DebuggerLocation {
        file: "checkout.spec.ts".to_string(),
        line: None,
        column: None,
      }
    ));
  }

  #[tokio::test]
  async fn parked_action_suspends_pause_clock_deadline() {
    let dbg = ContextDebugger::new();
    let mut events = dbg.subscribe_paused_state_changed();
    dbg.request_pause();

    let dbg_resumer = dbg.clone();
    tokio::spawn(async move {
      let _ = events.recv().await;
      tokio::time::sleep(Duration::from_millis(90)).await;
      dbg_resumer.resume();
    });

    // Deadline (40ms) is shorter than the 90ms park, so this only succeeds
    // because `before_action` parks `crate::pause::pause_clock()`.
    let res = crate::pause::run_within(Duration::from_millis(40), dbg.before_action("page.click", None)).await;
    assert!(res.is_ok(), "parked debugger action must not burn deadline budget");
  }
}
