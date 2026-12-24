//! The mounted HUD as core sees it: something to get out of the way of input and captures.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use ferridriver::backend::AnyPage;
use ferridriver::extension::PageOverlay;
use ferridriver::page::Page;
use ferridriver::private_world::PrivateWorld;
use futures::future::BoxFuture;
use rustc_hash::{FxHashMap, FxHashSet};

use super::now_ms;

/// How long the HUD lets input through after a script or an agent sent some.
const YIELD_MS: u64 = 900;
/// Input that follows within this time needs no further notice.
const YIELD_REFRESH_MS: u64 = 300;

pub(crate) struct HudOverlay {
  /// Weak: the page holds the overlay.
  page: ferridriver::page::WeakPage,
  /// `backendNodeId`s of the HUD's host elements, by frame.
  hosts: RwLock<FxHashMap<String, i64>>,
  active: AtomicBool,
  hide_depth: AtomicUsize,
  /// When the HUD was last told to let input through, in Unix milliseconds.
  yielded_ms: AtomicU64,
}

impl HudOverlay {
  pub(crate) fn new(page: &Page) -> Self {
    Self {
      page: page.downgrade(),
      hosts: RwLock::default(),
      active: AtomicBool::new(false),
      hide_depth: AtomicUsize::new(0),
      yielded_ms: AtomicU64::new(0),
    }
  }

  pub(crate) fn set_active(&self, active: bool) {
    self.active.store(active, Ordering::Release);
  }

  /// Note the HUD of a frame, for snapshots that are not taken by a script to leave it out.
  pub(crate) async fn host_mounted(&self, world: &PrivateWorld, frame: &str) {
    let host = "globalThis.__fdAnnotateCtrl?.getHostElement()";
    if let Ok(Some(host)) = world.hold(Some(frame), host).await
      && let Ok(Some(id)) = world.backend_node_id(&host).await
    {
      let mut hosts = self.hosts.write().unwrap_or_else(PoisonError::into_inner);
      hosts.insert(frame.to_owned(), id);
    }
  }

  async fn call(&self, method: &str) {
    if let Some(page) = self.page.upgrade()
      && let Ok(world) = PrivateWorld::of(&page).await
    {
      let call = format!("globalThis.__fdAnnotateCtrl && globalThis.__fdAnnotateCtrl.{method}");
      world.evaluate_everywhere(&call, None).await;
    }
  }
}

impl PageOverlay for HudOverlay {
  /// The HUD turns a person's clicks into pins. Input ferridriver sends is a script's
  /// or an agent's, arrives just as trusted, and is meant for the page.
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
    let hosts = self.hosts.read().unwrap_or_else(PoisonError::into_inner);
    hosts.values().copied().collect()
  }
}

/// Keep the HUD another process may have on `page` out of the way of this one's input and
/// pictures, as `ferridriver annotate` has one on the window an MCP server attaches to. It costs a
/// round trip per picture and per burst of input, so call it only for a browser this process did
/// not launch. Calling it again costs nothing.
pub fn heed_other_huds(page: &AnyPage) {
  ForeignHud::heed(page);
}

/// The HUD another process may have on the page, as `ferridriver annotate` has on the window an
/// MCP server attaches to. It is told through an attribute of the document what this process's
/// own HUD is told directly.
pub(crate) struct ForeignHud {
  page: AnyPage,
  hide_depth: AtomicUsize,
  yielded_ms: AtomicU64,
}

impl ForeignHud {
  /// Heed other processes' HUDs on `page`, unless this process has one there.
  fn heed(page: &AnyPage) {
    let extensions = page.shared().extensions();
    if extensions.overlay().is_none() {
      extensions.set_overlay(Arc::new(Self {
        page: page.clone(),
        hide_depth: AtomicUsize::new(0),
        yielded_ms: AtomicU64::new(0),
      }));
    }
  }

  async fn tell(&self, statement: &str) {
    let expression = format!(
      "(() => {{
        const tell = (doc) => {{
          const root = doc.documentElement;
          if (doc.querySelector('[data-fd-internal]')) {{ {statement} }}
          for (const frame of doc.querySelectorAll('iframe')) if (frame.contentDocument) tell(frame.contentDocument);
        }};
        tell(document);
      }})()"
    );
    let _ = self.page.evaluate(&expression).await;
  }
}

impl PageOverlay for ForeignHud {
  fn before_input(&self) -> BoxFuture<'_, ()> {
    Box::pin(async move {
      let now = now_ms();
      if now.saturating_sub(self.yielded_ms.load(Ordering::Acquire)) < YIELD_REFRESH_MS {
        return;
      }
      self
        .tell(&format!("root.setAttribute('data-fd-yield', '{now}:{YIELD_MS}');"))
        .await;
      self.yielded_ms.store(now, Ordering::Release);
    })
  }

  fn before_capture(&self) -> BoxFuture<'_, ()> {
    Box::pin(async move {
      if self.hide_depth.fetch_add(1, Ordering::AcqRel) == 0 {
        self.tell("root.setAttribute('data-fd-capture', '');").await;
      }
    })
  }

  fn after_capture(&self) -> BoxFuture<'_, ()> {
    Box::pin(async move {
      if self.hide_depth.fetch_sub(1, Ordering::AcqRel) == 1 {
        self.tell("root.removeAttribute('data-fd-capture');").await;
      }
    })
  }

  fn host_nodes(&self) -> FxHashSet<i64> {
    FxHashSet::default()
  }
}
