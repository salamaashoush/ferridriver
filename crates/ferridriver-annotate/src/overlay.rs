//! The mounted HUD as core sees it: something to get out of the way of input and captures.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use ferridriver::backend::cdp::transport::CdpTransport;
use ferridriver::extension::PageOverlay;
use ferridriver_cdp_proto::runtime::Evaluate;
use futures::future::BoxFuture;
use rustc_hash::{FxHashMap, FxHashSet};

use super::now_ms;

/// How long the HUD lets input through after a script or an agent sent some.
const YIELD_MS: u64 = 900;
/// Input that follows within this time needs no further notice.
const YIELD_REFRESH_MS: u64 = 300;

/// A HUD world: the CDP session and frame it is in.
type World = (Option<String>, String);

pub(crate) struct HudOverlay {
  transport: Arc<CdpTransport>,
  worlds: RwLock<FxHashMap<World, i64>>,
  /// `backendNodeId`s of the HUD's host elements.
  hosts: RwLock<FxHashSet<i64>>,
  active: AtomicBool,
  hide_depth: AtomicUsize,
  /// When the HUD was last told to let input through, in Unix milliseconds.
  yielded_ms: AtomicU64,
}

impl HudOverlay {
  pub(crate) fn new(transport: Arc<CdpTransport>) -> Self {
    Self {
      transport,
      worlds: RwLock::default(),
      hosts: RwLock::default(),
      active: AtomicBool::new(false),
      hide_depth: AtomicUsize::new(0),
      yielded_ms: AtomicU64::new(0),
    }
  }

  pub(crate) fn set_active(&self, active: bool) {
    self.active.store(active, Ordering::Release);
  }

  pub(crate) fn register_host(&self, backend_node_id: i64) {
    if backend_node_id > 0 {
      write(&self.hosts).insert(backend_node_id);
    }
  }

  pub(crate) fn register_world(&self, session_id: Option<&str>, frame_id: &str, context_id: i64) {
    write(&self.worlds).insert((session_id.map(str::to_owned), frame_id.to_owned()), context_id);
  }

  pub(crate) fn forget_context(&self, session_id: Option<&str>, context_id: i64) {
    write(&self.worlds).retain(|(session, _), context| session.as_deref() != session_id || *context != context_id);
  }

  pub(crate) fn clear_worlds_of_session(&self, session_id: Option<&str>) {
    write(&self.worlds).retain(|(session, _), _| session.as_deref() != session_id);
  }

  async fn call(&self, method: &str) {
    let expression = format!("globalThis.__fdAnnotateCtrl && globalThis.__fdAnnotateCtrl.{method}");
    let worlds: Vec<(Option<String>, i64)> = read(&self.worlds)
      .iter()
      .map(|((session, _), context)| (session.clone(), *context))
      .collect();
    let calls = worlds.iter().map(|(session, context_id)| {
      let evaluate = Evaluate {
        expression: &expression,
        context_id: Some(*context_id),
        return_by_value: Some(true),
        await_promise: Some(false),
        user_gesture: None,
        silent: Some(true),
      };
      async move {
        // A document that went away took its HUD with it.
        let _ = self.transport.send(session.as_deref(), &evaluate).await;
      }
    });
    futures::future::join_all(calls).await;
  }
}

impl PageOverlay for HudOverlay {
  /// The HUD turns a person's clicks into pins. Input sent over CDP is a script's or an
  /// agent's, arrives just as trusted, and is meant for the page.
  fn before_input(&self) -> BoxFuture<'_, ()> {
    Box::pin(async move {
      let now = now_ms();
      if !self.active.load(Ordering::Acquire)
        || now.saturating_sub(self.yielded_ms.load(Ordering::Acquire)) < YIELD_REFRESH_MS
      {
        return;
      }
      self.call(&format!("yieldInput({YIELD_MS})")).await;
      self.yielded_ms.store(now, Ordering::Release);
    })
  }

  fn before_capture(&self) -> BoxFuture<'_, ()> {
    Box::pin(async move {
      if self.hide_depth.fetch_add(1, Ordering::AcqRel) == 0 {
        self.call("setCaptureHidden(true)").await;
      }
    })
  }

  fn after_capture(&self) -> BoxFuture<'_, ()> {
    Box::pin(async move {
      if self.hide_depth.fetch_sub(1, Ordering::AcqRel) == 1 {
        self.call("setCaptureHidden(false)").await;
      }
    })
  }

  fn host_nodes(&self) -> FxHashSet<i64> {
    read(&self.hosts).clone()
  }
}

fn read<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
  lock.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
  lock.write().unwrap_or_else(std::sync::PoisonError::into_inner)
}
