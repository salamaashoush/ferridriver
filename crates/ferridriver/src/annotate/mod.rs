//! Live visual UI annotation engine (`ferridriver::annotate`).
//!
//! Provides zero-config, zero-repo-touch visual UI annotation over Chromium CDP:
//! - Isolated-world closed-Shadow-DOM HUD (`"ferridriver:annotate"`) with per-session
//!   randomized tag name, capability nonce, closed-Shadow-DOM piercing via
//!   `DOM.getNodeForLocation`, and unconditional `Accessibility.getFullAXTree` filtering.
//! - Capture-on-drop 3-tier provenance resolution (React 18/19 + RSC, Vue 3, Svelte 4/5,
//!   Astro islands, Web Components, framework-delegated event handlers via
//!   `[[FunctionLocation]]`, CSS rules + design tokens + sibling alignment + WCAG contrast,
//!   and causal failed-network/console correlation).
//! - Single-RTT pure-Rust numbered callout badge & side-by-side `Before | After` PNG
//!   compositing (`image = "0.25"`).
//! - Mode A (blocking `collect` with 3-phase lock-free MCP support & sync `CollectDropGuard`),
//!   Mode B (always-on floating HUD queue), and Mode C (closed-loop visual verification +
//!   test/BDD regression graduation).

pub(crate) mod bridge;
pub mod composite;
pub mod hub;
pub mod location;
pub mod resolver;
pub mod source_map;
pub mod store;
pub mod types;
pub mod verify;

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustc_hash::FxHashMap;
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc, oneshot};

use crate::backend::AnyPage;
use crate::error::{FerriError, Result};
use crate::observed::ObservedFilter;
use crate::page::Page;

use bridge::{AnnotateController, AnnotateHudHandle, CollectDropGuard, HudEvent, HudMode, RawBatchSubmit, RawPinEvent};
use hub::ResolverPool;
pub use hub::{AnnotationHub, ExternalSurfaceGuard, RemoteCollectGuard};
pub use location::inspect_point;
use resolver::collect_causal_context;
pub use store::{
  AnnotationStore, MAX_BATCHES, discovery_descriptor_path, event_descriptor_dir, event_descriptor_path,
  is_loopback_ws_endpoint, read_live_discovery_descriptor, read_live_event_descriptor,
  remove_all_event_descriptors_for_pid, remove_discovery_descriptor, remove_event_descriptor,
  write_discovery_descriptor, write_event_descriptor,
};
pub use types::{
  AnnotateDiscoveryDescriptor, AnnotateEventDescriptor, AnnotateOptions, AnnotateSupport, Annotation, AnnotationAuthor,
  AnnotationBatch, AnnotationBatchState, AnnotationHubEvent, AnnotationIntent, AnnotationKind, BoxModelSummary,
  CausalConsoleError, CausalContext, CausalNetworkFailure, CssProvenance, CssRuleMatch, DesignTokenMatch,
  GeometryDelta, GraduatedCheck, GuardrailReport, HandlerProvenance, OwnerFrame, PinInput, PinPatch, PinTarget,
  PinVerifyResult, PinVerifyStatus, PointInspectResult, SetupStep, SiblingAlignment, SourceProvenance, StagedPinView,
  StyleDelta, VerifyOptions, VerifyReport, ViewportRect,
};
pub use verify::verify_batch;

/// Callback invoked whenever an annotation batch is finalized and pushed into a store.
pub type BatchNotifyFn = Arc<dyn Fn(&AnnotationBatch) + Send + Sync>;

/// Per-page annotation controller state stored on [`Page`].
pub(crate) struct AnnotatePageState {
  /// Currently active Mode B (always-on) HUD handle, if enabled.
  mode_b_handle: Option<AnnotateHudHandle>,
  /// Background worker processing Mode B capture-on-drop and batch queue events.
  mode_b_task: Option<tokio::task::JoinHandle<()>>,
  /// Surface-agnostic annotation hub shared by local HUD, remote viewers, and SDK callers.
  hub: Arc<AnnotationHub>,
}

impl Default for AnnotatePageState {
  fn default() -> Self {
    Self {
      mode_b_handle: None,
      mode_b_task: None,
      hub: Arc::new(AnnotationHub::new(Arc::new(AnnotationStore::new()))),
    }
  }
}

impl AnnotatePageState {
  /// Return the page's surface-agnostic [`AnnotationHub`].
  #[must_use]
  pub(crate) fn hub(&self) -> Arc<AnnotationHub> {
    Arc::clone(&self.hub)
  }

  /// Show a brief non-blocking toast on the active Mode B HUD (if mounted) and broadcast
  /// to any attached external annotation surfaces.
  ///
  /// Verification outcome notifications are promoted into rich two-way `setAgentStatus`
  /// updates on the HUD so badges, the dock status pill, and the Sent drawer update live
  /// without emitting duplicate toasts.
  pub(crate) fn show_toast_if_active(&self, message: &str) {
    if let Some(ref handle) = self.mode_b_handle {
      if let Some(status) = self.build_verify_status_for_toast(message) {
        handle.set_agent_status(status);
      } else {
        handle.show_toast(message);
      }
    }
    self.hub.notify_toast(message);
  }

  fn build_verify_status_for_toast(&self, message: &str) -> Option<serde_json::Value> {
    let passed = if message.starts_with("Verified") {
      true
    } else if message.starts_with("Verification") {
      false
    } else {
      return None;
    };

    let store = self.hub.store();
    let batches = store.list();
    let latest_report = batches
      .iter()
      .filter_map(|batch| batch.last_verification.as_ref())
      .filter(|report| report.passed == passed)
      .max_by_key(|report| report.verified_at_ms);

    if let Some(report) = latest_report {
      return Some(build_verified_agent_status(report));
    }

    Some(serde_json::json!({
      "state": if passed { "verified" } else { "regressed" },
      "passed": passed,
      "summary": message,
      "pins": [],
    }))
  }

  /// Borrow the current page-attached [`AnnotationStore`].
  #[must_use]
  pub(crate) fn store(&self) -> Arc<AnnotationStore> {
    self.hub.store()
  }

  /// Replace the current page-attached [`AnnotationStore`].
  pub(crate) fn set_store(&self, store: Arc<AnnotationStore>) {
    self.hub.set_store(store);
  }

  /// Whether Mode B (always-on floating HUD) is currently active on this page.
  #[must_use]
  pub(crate) fn is_mode_b_active(&self) -> bool {
    self.mode_b_handle.is_some()
  }

  /// Subscribe to finalized batches and live staged pin count when Mode B or an external
  /// annotation surface is active on this page.
  #[must_use]
  pub(crate) fn subscribe_mode_b(&self) -> Option<(broadcast::Receiver<AnnotationBatch>, Arc<AtomicUsize>)> {
    if self.mode_b_handle.is_some() || self.hub.has_external_surface() {
      Some(self.hub.subscribe_batches())
    } else {
      None
    }
  }

  /// Shut down any active Mode B HUD controller and background worker.
  pub(crate) fn disable_mode_b(&mut self) {
    if let Some(handle) = self.mode_b_handle.take() {
      handle.shutdown();
    }
    if let Some(task) = self.mode_b_task.take() {
      task.abort();
    }
    self.hub.reset_staged_count_if_no_external_surface();
  }
}

/// Cached capture-on-drop provenance + clean PNG captured the instant a pin drops
/// (immune to ephemeral popovers/menus unmounting when the note composer steals focus).
#[derive(Clone)]
struct CapturedPinState {
  annotation: Annotation,
  clean_png: Option<Vec<u8>>,
  viewport: (f64, f64),
  dpr: f64,
}

/// Handle returned by [`begin_collect`] for lock-free 3-phase Mode A collection.
///
/// Phase 1 (`begin_collect`) installs/activates the HUD under any session lock.
/// Phase 2 (`wait_for_submit`) awaits human pins with **zero locks held**, while
/// exposing live [`Self::pin_count`] for MCP `notifications/progress` heartbeats.
/// Dropping this handle early synchronously disarms the HUD via [`CollectDropGuard`].
/// Phase 3 (`finalize_collect`) composites the 1-RTT annotated PNG and persists artifacts.
pub struct CollectSession {
  guard: CollectDropGuard,
  handle: AnnotateHudHandle,
  pin_count: Arc<AtomicUsize>,
  submit_rx: oneshot::Receiver<Result<RawBatchSubmit>>,
  captured: Arc<AsyncMutex<FxHashMap<String, CapturedPinState>>>,
  worker: Option<tokio::task::JoinHandle<()>>,
  options: AnnotateOptions,
  console_error_baseline: usize,
  page_error_baseline: usize,
  started_at_ms: u64,
}

/// Intermediate payload returned by [`CollectSession::wait_for_submit`], consumed by
/// [`finalize_collect`].
pub struct PendingCollectSubmit {
  handle: AnnotateHudHandle,
  raw: RawBatchSubmit,
  captured: FxHashMap<String, CapturedPinState>,
  options: AnnotateOptions,
  console_error_baseline: usize,
  page_error_baseline: usize,
  started_at_ms: u64,
}

impl CollectSession {
  /// Number of pins currently dropped by the human in this session (lock-free atomic read).
  #[must_use]
  pub fn pin_count(&self) -> usize {
    self.pin_count.load(Ordering::Relaxed)
  }

  /// Wait until the human clicks **Send to Agent**, cancels, or hits `options.timeout_ms`.
  ///
  /// # Errors
  ///
  /// Returns a timeout error if the deadline expires, or an error if the user
  /// cancelled or closed the page.
  pub async fn wait_for_submit(mut self) -> Result<PendingCollectSubmit> {
    let timeout = Duration::from_millis(self.options.timeout_ms.max(1_000));
    let waited = tokio::time::timeout(timeout, &mut self.submit_rx).await;

    let raw = match waited {
      Ok(Ok(Ok(submit))) => submit,
      Ok(Ok(Err(err))) => {
        self.abort_worker();
        return Err(err);
      },
      Ok(Err(_)) => {
        self.abort_worker();
        return Err(FerriError::target_closed(Some(
          "annotation session ended before submission".into(),
        )));
      },
      Err(_) => {
        self.abort_worker();
        return Err(FerriError::timeout(
          format!(
            "timed out after {}ms waiting for user visual annotations",
            self.options.timeout_ms
          ),
          self.options.timeout_ms,
        ));
      },
    };

    // Normal submit reached: disarm the drop guard (finalize_collect will cleanly deactivate).
    self.guard.disarm();
    self.abort_worker();

    let captured = {
      let mut map = self.captured.lock().await;
      std::mem::take(&mut *map)
    };

    Ok(PendingCollectSubmit {
      handle: self.handle.clone(),
      raw,
      captured,
      options: self.options.clone(),
      console_error_baseline: self.console_error_baseline,
      page_error_baseline: self.page_error_baseline,
      started_at_ms: self.started_at_ms,
    })
  }

  fn abort_worker(&mut self) {
    if let Some(worker) = self.worker.take() {
      worker.abort();
    }
  }
}

impl Drop for CollectSession {
  fn drop(&mut self) {
    if let Some(worker) = self.worker.take() {
      worker.abort();
    }
    // `self.guard` drops right after and synchronously sends `HudCmd::Deactivate`.
  }
}

/// Phase 1 of Mode A collection: validate Chromium support, activate the isolated-world HUD,
/// and spawn the capture-on-drop enrichment worker.
///
/// # Errors
///
/// Returns [`FerriError::Unsupported`] on Lightpanda, `WebKit`, `BiDi`, or Classic `WebDriver`,
/// or a CDP error if HUD injection fails.
pub async fn begin_collect(page: &Arc<Page>, options: AnnotateOptions) -> Result<CollectSession> {
  let cdp = require_cdp_page(page)?;
  let (console_error_baseline, page_error_baseline) = capture_error_baselines(page);
  let started_at_ms = now_ms();

  let (handle, event_rx) = AnnotateController::start(cdp, HudMode::Collect, options.prompt.clone()).await?;
  let guard = handle.collect_guard();

  let pin_count = Arc::new(AtomicUsize::new(0));
  let captured: Arc<AsyncMutex<FxHashMap<String, CapturedPinState>>> = Arc::new(AsyncMutex::new(FxHashMap::default()));
  let (submit_tx, submit_rx) = oneshot::channel();

  let worker_page = Arc::clone(page);
  let worker_handle = handle.clone();
  let worker_count = Arc::clone(&pin_count);
  let worker_captured = Arc::clone(&captured);
  let worker_opts = options.clone();

  let worker = tokio::spawn(async move {
    Box::pin(run_collect_event_worker(
      worker_page,
      worker_handle,
      event_rx,
      worker_count,
      worker_captured,
      worker_opts,
      submit_tx,
    ))
    .await;
  });

  Ok(CollectSession {
    guard,
    handle,
    pin_count,
    submit_rx,
    captured,
    worker: Some(worker),
    options,
    console_error_baseline,
    page_error_baseline,
    started_at_ms,
  })
}

/// Phase 3 of Mode A collection: reconcile submitted pins with capture-on-drop provenance,
/// render the 1-RTT Rust-composited `annotated.png`, persist artifacts, and push into `store`.
///
/// # Errors
///
/// Returns an error if the batch is empty or artifact persistence fails.
pub async fn finalize_collect(
  page: &Arc<Page>,
  pending: PendingCollectSubmit,
  store: Option<&AnnotationStore>,
) -> Result<AnnotationBatch> {
  let PendingCollectSubmit {
    handle,
    raw,
    captured,
    options,
    console_error_baseline,
    page_error_baseline,
    started_at_ms,
  } = pending;

  let batch = Box::pin(build_final_batch(
    page,
    &handle,
    raw,
    captured,
    &options,
    store,
    AnnotationBatchState::Pending,
    console_error_baseline,
    page_error_baseline,
    started_at_ms,
  ))
  .await;

  // Always cleanly shut down the one-shot Mode A controller.
  handle.show_toast("Sent to agent");
  handle.shutdown();

  batch
}

/// Mode B: enable the always-on floating annotation HUD on `page` (`Alt+Shift+A` toggle).
///
/// Queued batches are persisted into `store` and broadcast via `on_batch` if supplied.
///
/// # Errors
///
/// Returns [`FerriError::Unsupported`] on non-Chromium backends or a CDP error if injection fails.
pub async fn enable_mode_b(
  page: &Arc<Page>,
  options: AnnotateOptions,
  store: Arc<AnnotationStore>,
  on_batch: Option<BatchNotifyFn>,
) -> Result<()> {
  let cdp = require_cdp_page(page)?;

  let mut state = page.annotate_state.lock().await;
  state.disable_mode_b();
  state.set_store(store);
  let hub = state.hub();

  let (handle, event_rx) = AnnotateController::start(cdp, HudMode::Enable, options.prompt.clone()).await?;

  let worker_page = Arc::clone(page);
  let worker_handle = handle.clone();
  let task = tokio::spawn(async move {
    Box::pin(run_mode_b_worker(
      worker_page,
      worker_handle,
      event_rx,
      options,
      hub,
      on_batch,
    ))
    .await;
  });

  state.mode_b_handle = Some(handle);
  state.mode_b_task = Some(task);
  Ok(())
}

/// Disable an active Mode B annotation HUD on `page`.
pub async fn disable_mode_b(page: &Page) {
  let mut state = page.annotate_state.lock().await;
  state.disable_mode_b();
}

async fn run_collect_event_worker(
  page: Arc<Page>,
  handle: AnnotateHudHandle,
  mut event_rx: mpsc::UnboundedReceiver<HudEvent>,
  pin_count: Arc<AtomicUsize>,
  captured: Arc<AsyncMutex<FxHashMap<String, CapturedPinState>>>,
  options: AnnotateOptions,
  submit_tx: oneshot::Sender<Result<RawBatchSubmit>>,
) {
  let mut resolvers = ResolverPool::new(options.workspace_root.clone());
  let mut submit_tx = Some(submit_tx);

  while let Some(event) = event_rx.recv().await {
    match event {
      HudEvent::PinDropped(raw_pin) => {
        pin_count.fetch_add(1, Ordering::Relaxed);
        let state = Box::pin(capture_pin_on_drop(&page, &handle, &mut resolvers, &raw_pin, &options)).await;
        if let Some(label) = build_preview_label(&state.annotation) {
          handle.update_pin_preview(raw_pin.pin_id.clone(), label, raw_pin.session_id.clone());
        }
        let mut guard = captured.lock().await;
        guard.insert(raw_pin.pin_id, state);
      },
      HudEvent::PinUpdated(update) => {
        let mut guard = captured.lock().await;
        if let Some(existing) = guard.get_mut(&update.pin_id) {
          apply_pin_update(&mut existing.annotation, &update);
        }
      },
      HudEvent::PinDeleted { pin_id, .. } => {
        let mut guard = captured.lock().await;
        if guard.remove(&pin_id).is_some() {
          let _ = pin_count.try_update(Ordering::Relaxed, Ordering::Relaxed, |c| Some(c.saturating_sub(1)));
        }
      },
      HudEvent::BatchSubmitted(submit) => {
        if let Some(tx) = submit_tx.take() {
          let _ = tx.send(Ok(submit));
        }
        break;
      },
      HudEvent::BatchCancelled { .. } => {
        if let Some(tx) = submit_tx.take() {
          let _ = tx.send(Err(FerriError::target_closed(Some(
            "annotation cancelled by user".into(),
          ))));
        }
        break;
      },
      HudEvent::HudToggled { .. } => {},
      HudEvent::TamperDetected { reason } => {
        tracing::warn!(%reason, "Main-World DOM tampering detected on annotation HUD");
      },
    }
  }

  resolvers.close().await;
}

async fn run_mode_b_worker(
  page: Arc<Page>,
  handle: AnnotateHudHandle,
  mut event_rx: mpsc::UnboundedReceiver<HudEvent>,
  options: AnnotateOptions,
  hub: Arc<AnnotationHub>,
  on_batch: Option<BatchNotifyFn>,
) {
  while let Some(event) = event_rx.recv().await {
    match event {
      HudEvent::PinDropped(raw_pin) => {
        let view = Box::pin(hub.stage_hud_pin(&page, &handle, &raw_pin, &options)).await;
        if let Some(label) = view.preview_label {
          handle.update_pin_preview(raw_pin.pin_id, label, raw_pin.session_id);
        }
      },
      HudEvent::PinUpdated(update) => {
        let _ = hub.update_hud_pin(&update).await;
      },
      HudEvent::PinDeleted { pin_id, .. } => {
        let _ = hub.delete_pin(&pin_id).await;
      },
      HudEvent::BatchSubmitted(submit) => {
        match Box::pin(hub.submit_hud_batch(&page, &handle, submit, &options, on_batch.as_ref())).await {
          Ok(batch) => {
            handle.set_agent_status(build_sent_agent_status(&batch));
          },
          Err(err) => {
            tracing::warn!(%err, "failed to finalize Mode B annotation batch");
            handle.set_agent_status(serde_json::json!({
              "state": "error",
              "summary": "Failed to send annotations",
            }));
          },
        }
      },
      HudEvent::BatchCancelled { .. } => {
        hub.clear_staged().await;
      },
      HudEvent::HudToggled { active: false, .. } => {
        hub.disable_debuggers().await;
      },
      HudEvent::HudToggled { active: true, .. } => {},
      HudEvent::TamperDetected { reason } => {
        tracing::warn!(%reason, "Main-World DOM tampering detected on Mode B annotation HUD");
      },
    }
  }

  hub.close_resolvers().await;
}

async fn capture_pin_on_drop(
  page: &Arc<Page>,
  handle: &AnnotateHudHandle,
  resolvers: &mut ResolverPool,
  raw: &RawPinEvent,
  options: &AnnotateOptions,
) -> CapturedPinState {
  // Capture clean screenshot immediately on drop (before popover steals focus / dismisses menus).
  let (viewport, dpr) = query_viewport_metrics(page).await;
  let clean_png = page.screenshot().await.ok();

  let mut target = raw_pin_to_target(raw);
  let mut source: Option<SourceProvenance> = None;
  let mut css: Option<CssProvenance> = None;

  if raw.kind != AnnotationKind::Region
    && let Ok(Some(resolved_node)) = handle.resolve_pin_backend_node_id(raw).await
  {
    if !resolved_node.frame_path.is_empty() {
      target.frame_path.clone_from(&resolved_node.frame_path);
    }

    if let Some(prov) = resolvers
      .resolve_for_node(page, &resolved_node, options.resolve_sources)
      .await
    {
      source = prov.source;
      css = prov.css;
      if prov.ax.role.is_some() {
        target.role = prov.ax.role;
      }
      if prov.ax.accessible_name.is_some() {
        target.accessible_name = prov.ax.accessible_name;
      }
      if !prov.ax.states.is_empty() {
        target.states = prov.ax.states;
      }
      if let Some(box_rect) = prov.border_box
        && box_rect.is_non_empty()
        && !target.rect.is_non_empty()
      {
        target.rect = location::offset_rect(box_rect, resolved_node.frame_offset);
      }
    }
  }

  // Merge HUD classes into Tier-2 CSS provenance if needed.
  if !raw.classes.is_empty() {
    let css_entry = css.get_or_insert_with(CssProvenance::default);
    if css_entry.classes.is_empty() {
      css_entry.classes.clone_from(&raw.classes);
    }
  }

  // Build Playwright-grade interactive locator when exact selector or ARIA role/name is available.
  if target.interactive_locator.is_none() {
    target.interactive_locator = synthesize_interactive_locator(&target);
  }

  let causal = if options.include_causal_context {
    let ctx = collect_causal_context(page, 10_000).await;
    if ctx.failed_requests.is_empty() && ctx.console_errors.is_empty() {
      None
    } else {
      Some(ctx)
    }
  } else {
    None
  };

  let annotation = Annotation {
    id: raw.pin_id.clone(),
    number: raw.number,
    kind: raw.kind,
    intent: raw.intent,
    note: raw.note.clone(),
    trusted_human_input: true,
    author: None,
    target,
    source,
    css,
    causal,
    setup_steps: raw.setup_steps.clone(),
    drop_crop_artifact: None,
    created_at_ms: if raw.created_at_ms > 0 {
      raw.created_at_ms
    } else {
      now_ms()
    },
  };

  CapturedPinState {
    annotation,
    clean_png,
    viewport,
    dpr,
  }
}

#[expect(
  clippy::too_many_arguments,
  clippy::too_many_lines,
  reason = "batch finalization stitches submit payload, drop cache, artifact persistence, and store"
)]
async fn build_final_batch(
  page: &Arc<Page>,
  handle: &AnnotateHudHandle,
  raw: RawBatchSubmit,
  mut captured: FxHashMap<String, CapturedPinState>,
  options: &AnnotateOptions,
  store: Option<&AnnotationStore>,
  initial_state: AnnotationBatchState,
  console_error_baseline: usize,
  page_error_baseline: usize,
  started_at_ms: u64,
) -> Result<AnnotationBatch> {
  let batch_id = store.map_or_else(
    || format!("ann_{}", started_at_ms % 100_000),
    AnnotationStore::next_batch_id,
  );

  let (mut viewport, mut dpr) = query_viewport_metrics(page).await;
  let mut best_clean_png: Option<Vec<u8>> = None;
  let mut tampered = raw.tampered;
  let mut pins = Vec::with_capacity(raw.pins.len());

  // Reconcile each submitted pin with its capture-on-drop provenance (or resolve lazily if missed).
  let mut fallback_resolvers = ResolverPool::new(options.workspace_root.clone());
  for (idx, submitted) in raw.pins.into_iter().enumerate() {
    tampered |= submitted.tampered;
    let number = u32::try_from(idx + 1).unwrap_or(u32::MAX);

    let mut pin = if let Some(cap) = captured.remove(&submitted.pin_id) {
      if cap.clean_png.is_some() {
        best_clean_png = cap.clean_png;
        viewport = cap.viewport;
        dpr = cap.dpr;
      }
      let mut ann = cap.annotation;
      ann.number = number;
      ann.intent = submitted.intent;
      ann.note = submitted.note;
      if submitted.rect.is_non_empty() {
        ann.target.rect = submitted.rect;
      }
      ann
    } else {
      let cap = Box::pin(capture_pin_on_drop(
        page,
        handle,
        &mut fallback_resolvers,
        &submitted,
        options,
      ))
      .await;
      if best_clean_png.is_none() && cap.clean_png.is_some() {
        best_clean_png = cap.clean_png;
        viewport = cap.viewport;
        dpr = cap.dpr;
      }
      let mut ann = cap.annotation;
      ann.number = number;
      ann
    };

    if pin.target.interactive_locator.is_none() {
      pin.target.interactive_locator = synthesize_interactive_locator(&pin.target);
    }
    pins.push(pin);
  }

  fallback_resolvers.close().await;

  // Ensure we always have a clean baseline PNG (routed via screenshotter so HUD is hidden and secrets masked).
  let clean_png = match best_clean_png {
    Some(bytes) => Some(bytes),
    None => page.screenshot().await.ok(),
  };

  let mut before_clean_path = None;
  let mut annotated_image_path = None;
  let mut before_clean_uri = None;
  let mut annotated_image_uri = None;

  if let Some(ref clean_bytes) = clean_png {
    let annotated_bytes = composite::composite_annotated_png(clean_bytes, viewport, &pins).ok();

    if let Some(ref root) = options.artifact_dir {
      let batch_dir = root.join("annotations").join(&batch_id);
      if std::fs::create_dir_all(&batch_dir).is_ok() {
        let clean_path = batch_dir.join("before-clean.png");
        if std::fs::write(&clean_path, clean_bytes).is_ok() {
          before_clean_uri = Some(format!("artifact://annotations/{batch_id}/before-clean.png"));
          before_clean_path = Some(clean_path);
        }
        if let Some(ref ann_bytes) = annotated_bytes {
          let ann_path = batch_dir.join("annotated.png");
          if std::fs::write(&ann_path, ann_bytes).is_ok() {
            annotated_image_uri = Some(format!("artifact://annotations/{batch_id}/annotated.png"));
            annotated_image_path = Some(ann_path);
          }
        }
      }
    }
  }

  let url = page.url();
  let title = page.title().await.unwrap_or_default();

  let batch = AnnotationBatch {
    id: batch_id,
    state: initial_state,
    url,
    title,
    viewport_width: viewport.0,
    viewport_height: viewport.1,
    device_pixel_ratio: dpr,
    prompt: options.prompt.clone(),
    pins,
    before_clean_path,
    annotated_image_path,
    before_clean_uri,
    annotated_image_uri,
    tampered,
    created_at_ms: started_at_ms,
    console_error_baseline,
    page_error_baseline,
    last_verification: None,
  };

  if let Some(s) = store {
    s.push_batch(batch.clone());
  }

  Ok(batch)
}

/// Format an [`AnnotationBatch`] into a compact, token-efficient Markdown brief.
///
/// NOTE: For MCP tool/resource responses under `frame_untrusted`, prefer wrapping the
/// page-derived metadata separately from `<human-annotation-note>`.
#[must_use]
#[expect(
  clippy::too_many_lines,
  reason = "formats all 3 provenance tiers, CSS/tokens, and causal context cleanly into Markdown"
)]
pub fn format_batch_markdown(batch: &AnnotationBatch) -> String {
  let mut out = String::with_capacity(1024);
  let _ = writeln!(out, "# Visual Annotations `{}` ({} pin(s))", batch.id, batch.pins.len());
  let _ = writeln!(
    out,
    "- URL: {} ({}x{} @ {:.2}x)",
    batch.url, batch.viewport_width, batch.viewport_height, batch.device_pixel_ratio
  );
  if let Some(ref uri) = batch.annotated_image_uri {
    let _ = writeln!(out, "- Annotated screenshot: `{uri}`");
  }
  if batch.tampered {
    let _ = writeln!(out, "- WARNING: Main-World DOM tampering was detected during capture.");
  }

  for pin in &batch.pins {
    let _ = writeln!(
      out,
      "\n## #{} [{}] {}",
      pin.number,
      intent_label(pin.intent),
      if pin.note.trim().is_empty() {
        "(no note)"
      } else {
        pin.note.trim()
      }
    );

    if let Some(ref src) = pin.source {
      if let Some(ref comp) = src.component {
        let _ = write!(out, "- Component: `<{}>`", comp.component);
        if let Some(ref file) = comp.workspace_file {
          let _ = write!(out, " (`{file}`");
          if let Some(line) = comp.line {
            let _ = write!(out, ":{line}");
          }
          out.push(')');
        } else if let Some(ref url) = comp.untrusted_source_url {
          let _ = write!(out, " (`{url}`");
          if let Some(line) = comp.line {
            let _ = write!(out, ":{line}");
          }
          out.push(')');
        }
        out.push('\n');
      }
      if !src.owner_stack.is_empty() {
        let chain: Vec<String> = src
          .owner_stack
          .iter()
          .map(|f| {
            let loc = f
              .workspace_file
              .as_deref()
              .or(f.untrusted_source_url.as_deref())
              .map(|p| match f.line {
                Some(l) => format!("{p}:{l}"),
                None => p.to_owned(),
              });
            match loc {
              Some(l) => format!("{} ({l})", f.component),
              None => f.component.clone(),
            }
          })
          .collect();
        let _ = writeln!(out, "- Owner stack: {}", chain.join(" <- "));
      }
      for h in &src.handlers {
        let loc = h
          .workspace_file
          .as_deref()
          .or(h.untrusted_source_url.as_deref())
          .unwrap_or("unknown");
        let _ = write!(out, "- Handler: `{} ({})` @ `{loc}`", h.event, h.source);
        if let Some(line) = h.line {
          let _ = write!(out, ":{line}");
        }
        out.push('\n');
      }
    }

    if let Some(ref sel) = pin.target.exact_selector {
      let _ = writeln!(out, "- Exact selector: `{sel}`");
    }
    if let Some(ref loc) = pin.target.interactive_locator
      && pin.target.exact_selector.as_deref() != Some(loc.as_str())
    {
      let _ = writeln!(out, "- Interactive locator: `{loc}`");
    }
    let _ = writeln!(
      out,
      "- Rect: ({:.0}, {:.0}) {:.0}x{:.0}px",
      pin.target.rect.x, pin.target.rect.y, pin.target.rect.width, pin.target.rect.height
    );

    if let Some(ref css) = pin.css {
      if !css.classes.is_empty() {
        let _ = writeln!(out, "- Classes: `{}`", css.classes.join(" "));
      }
      if !css.tokens.is_empty() {
        let tok: Vec<String> = css
          .tokens
          .iter()
          .take(5)
          .map(|t| format!("{}: {}", t.name, t.value))
          .collect();
        let _ = writeln!(out, "- Tokens: {}", tok.join(", "));
      }
      if let Some(ratio) = css.contrast_ratio {
        let _ = writeln!(out, "- Contrast: {ratio:.2}:1");
      }
    }

    if let Some(ref causal) = pin.causal {
      if !causal.failed_requests.is_empty() {
        let _ = writeln!(out, "- Recent failed requests ({}):", causal.failed_requests.len());
        for req in causal.failed_requests.iter().take(3) {
          let _ = writeln!(out, "  - `{} {}` -> {}", req.method, req.url, req.status);
        }
      }
      if !causal.console_errors.is_empty() {
        let _ = writeln!(out, "- Recent console errors ({}):", causal.console_errors.len());
        for err in causal.console_errors.iter().take(3) {
          let _ = writeln!(out, "  - [{}] {}", err.kind, err.text);
        }
      }
    }
  }

  out
}

/// Read an artifact image from disk if present.
#[must_use]
pub fn read_batch_image(path: Option<&Path>) -> Option<Vec<u8>> {
  std::fs::read(path?).ok()
}

pub(crate) fn require_cdp_page(page: &Page) -> Result<crate::backend::cdp::CdpPage> {
  match page.inner() {
    AnyPage::Cdp(cdp) if !cdp.is_lightpanda() => Ok(cdp.clone()),
    AnyPage::Cdp(_) => Err(FerriError::unsupported(
      "live visual annotation requires Chromium CDP (unsupported on Lightpanda)",
    )),
    _ => Err(FerriError::unsupported(
      "live visual annotation requires Chromium CDP for isolated-world HUD and source-map resolution",
    )),
  }
}

pub(crate) fn capture_error_baselines(page: &Page) -> (usize, usize) {
  let console_errors = page
    .console_messages(ObservedFilter::All)
    .into_iter()
    .filter(|m| {
      m.type_str().eq_ignore_ascii_case("error") && !verify::is_ignorable_favicon_error(m.text(), &m.location().url)
    })
    .count();
  let page_errors = page.page_errors(ObservedFilter::All).len();
  (console_errors, page_errors)
}

pub(crate) async fn query_viewport_metrics(page: &Page) -> ((f64, f64), f64) {
  let js =
    "(() => ({ w: window.innerWidth || 1280, h: window.innerHeight || 720, dpr: window.devicePixelRatio || 1 }))()";
  if let Ok(Some(val)) = page.inner.evaluate(js).await {
    let w = val.get("w").and_then(serde_json::Value::as_f64).unwrap_or(1280.0);
    let h = val.get("h").and_then(serde_json::Value::as_f64).unwrap_or(720.0);
    let dpr = val.get("dpr").and_then(serde_json::Value::as_f64).unwrap_or(1.0);
    return ((w.max(1.0), h.max(1.0)), dpr.max(0.5));
  }
  ((1280.0, 720.0), 1.0)
}

pub(crate) fn raw_pin_to_target(raw: &RawPinEvent) -> PinTarget {
  PinTarget {
    interactive_locator: None,
    exact_selector: raw.exact_selector.clone(),
    frame_path: Vec::new(),
    tag: raw.tag.clone(),
    id: raw.id.clone(),
    test_id: raw.test_id.clone(),
    role: None,
    accessible_name: None,
    states: Vec::new(),
    inner_text: raw.inner_text.clone(),
    selected_text: raw.selected_text.clone(),
    outer_html: raw.outer_html.clone(),
    rect: raw.rect,
    is_fixed: raw.is_fixed,
    region_children: raw.region_children.clone(),
  }
}

fn apply_pin_update(ann: &mut Annotation, update: &bridge::RawPinUpdate) {
  ann.intent = update.intent;
  ann.note.clone_from(&update.note);
  if let Some(rect) = update.rect
    && rect.is_non_empty()
  {
    ann.target.rect = rect;
  }
  if let Some(ref tag) = update.tag {
    ann.target.tag.clone_from(tag);
  }
  if update.id.is_some() {
    ann.target.id.clone_from(&update.id);
  }
  if update.test_id.is_some() {
    ann.target.test_id.clone_from(&update.test_id);
  }
  if update.inner_text.is_some() {
    ann.target.inner_text.clone_from(&update.inner_text);
  }
  if update.outer_html.is_some() {
    ann.target.outer_html.clone_from(&update.outer_html);
  }
  if let Some(is_fixed) = update.is_fixed {
    ann.target.is_fixed = is_fixed;
  }
  if update.exact_selector.is_some() {
    ann.target.exact_selector.clone_from(&update.exact_selector);
  }
}

pub(crate) fn build_preview_label(ann: &Annotation) -> Option<String> {
  if let Some(ref src) = ann.source {
    let preferred = src.owner_stack.first().or(src.component.as_ref());
    if let Some(frame) = preferred {
      if let Some(ref file) = frame.workspace_file {
        let base = file.rsplit('/').next().unwrap_or(file);
        return Some(match frame.line {
          Some(line) => format!("<{}> {base}:{line}", frame.component),
          None => format!("<{}> {base}", frame.component),
        });
      }
      return Some(format!("<{}>", frame.component));
    }
  }
  ann.target.exact_selector.clone()
}

pub(crate) fn synthesize_interactive_locator(target: &PinTarget) -> Option<String> {
  if let Some(ref tid) = target.test_id
    && !tid.is_empty()
  {
    return Some(format!("[data-testid={tid:?}]"));
  }
  if let (Some(role), Some(name)) = (target.role.as_deref(), target.accessible_name.as_deref())
    && !role.is_empty()
    && !name.is_empty()
    && name.len() <= 80
  {
    return Some(format!("role={role}[name={name:?}]"));
  }
  target.exact_selector.clone()
}

const fn intent_label(intent: AnnotationIntent) -> &'static str {
  match intent {
    AnnotationIntent::Fix => "fix",
    AnnotationIntent::Layout => "layout",
    AnnotationIntent::Copy => "copy",
    AnnotationIntent::Bug => "bug",
    AnnotationIntent::Question => "question",
  }
}

const fn pin_verify_status_label(status: PinVerifyStatus) -> &'static str {
  match status {
    PinVerifyStatus::Verified => "verified",
    PinVerifyStatus::Regressed => "regressed",
    PinVerifyStatus::Removed => "removed",
    PinVerifyStatus::Ambiguous => "ambiguous",
  }
}

fn build_sent_agent_status(batch: &AnnotationBatch) -> serde_json::Value {
  let pins: Vec<serde_json::Value> = batch
    .pins
    .iter()
    .map(|pin| {
      serde_json::json!({
        "pinId": pin.id,
        "number": pin.number,
        "intent": intent_label(pin.intent),
        "note": pin.note,
        "label": build_preview_label(pin),
        "status": "sent",
      })
    })
    .collect();
  let count = batch.pins.len();
  let suffix = if count == 1 { "" } else { "s" };
  serde_json::json!({
    "state": "sent",
    "batchId": batch.id,
    "pinCount": count,
    "summary": format!("Sent {} ({count} pin{suffix}) — Agent working…", batch.id),
    "pins": pins,
  })
}

fn format_pin_delta_summary(pin: &PinVerifyResult) -> String {
  let mut parts: Vec<String> = Vec::new();
  if let Some(ref geo) = pin.geometry_delta {
    if geo.dx.abs() >= 1.0 || geo.dy.abs() >= 1.0 {
      parts.push(format!("pos ({:+.0}, {:+.0})", geo.dx, geo.dy));
    }
    if geo.dw.abs() >= 1.0 || geo.dh.abs() >= 1.0 {
      parts.push(format!("size ({:+.0}x{:+.0})", geo.dw, geo.dh));
    }
  }
  for delta in pin.style_deltas.iter().take(2) {
    parts.push(format!("{}: {} -> {}", delta.property, delta.before, delta.after));
  }
  if let Some(pct) = pin.pixel_diff_percent
    && pct > 0.05
  {
    parts.push(format!("{pct:.1}% px"));
  }
  if parts.is_empty() && !pin.guardrails.issues.is_empty() {
    return pin.guardrails.issues.join(" · ");
  }
  parts.join(" · ")
}

fn build_verified_agent_status(report: &VerifyReport) -> serde_json::Value {
  let pins: Vec<serde_json::Value> = report
    .pins
    .iter()
    .map(|pin| {
      let delta_summary = format_pin_delta_summary(pin);
      serde_json::json!({
        "pinId": pin.pin_id,
        "number": pin.number,
        "status": pin_verify_status_label(pin.status),
        "deltaSummary": delta_summary,
        "issues": pin.guardrails.issues,
      })
    })
    .collect();

  let total = report.pins.len();
  let verified = report
    .pins
    .iter()
    .filter(|p| p.status == PinVerifyStatus::Verified)
    .count();
  let regressed = report
    .pins
    .iter()
    .filter(|p| p.status == PinVerifyStatus::Regressed)
    .count();

  let summary = if report.passed {
    if total > 0 {
      format!("Verified {} ({verified}/{total} passed)", report.batch_id)
    } else {
      format!("Verified {}", report.batch_id)
    }
  } else if regressed > 0 {
    let suffix = if regressed == 1 { "" } else { "s" };
    format!("Regressions in {} ({regressed} pin{suffix} regressed)", report.batch_id)
  } else {
    format!("Verification found regressions in {}", report.batch_id)
  };

  serde_json::json!({
    "state": if report.passed { "verified" } else { "regressed" },
    "batchId": report.batch_id,
    "passed": report.passed,
    "summary": summary,
    "pins": pins,
  })
}

pub(crate) fn now_ms() -> u64 {
  let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
  u64::try_from(dur.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn annotate_page_state_hub_subscribe_tracks_external_surface_and_disable() {
    let mut state = AnnotatePageState::default();
    assert!(state.subscribe_mode_b().is_none());

    let hub = state.hub();
    let (guard, _snap, _event_rx) = hub.attach_surface();
    assert!(state.subscribe_mode_b().is_some());

    if let Some((_rx, pin_count)) = state.subscribe_mode_b() {
      pin_count.store(2, Ordering::Relaxed);
      // Disabling local Mode B does not reset staged count while an external surface is attached.
      state.disable_mode_b();
      assert_eq!(pin_count.load(Ordering::Relaxed), 2);
    }

    drop(guard);
    assert!(state.subscribe_mode_b().is_none());
    state.disable_mode_b();
    assert_eq!(hub.staged_count().load(Ordering::Relaxed), 0);
  }

  fn sample_batch(id: &str) -> AnnotationBatch {
    AnnotationBatch {
      id: id.to_owned(),
      state: AnnotationBatchState::Pending,
      url: "https://example.com".to_owned(),
      title: "Example".to_owned(),
      viewport_width: 1280.0,
      viewport_height: 720.0,
      device_pixel_ratio: 2.0,
      prompt: None,
      pins: vec![Annotation {
        id: "pin_1".to_owned(),
        number: 1,
        kind: AnnotationKind::Element,
        intent: AnnotationIntent::Layout,
        note: "Increase padding".to_owned(),
        trusted_human_input: true,
        author: None,
        target: PinTarget {
          tag: "button".to_owned(),
          exact_selector: Some("#checkout-btn".to_owned()),
          rect: ViewportRect {
            x: 10.0,
            y: 20.0,
            width: 120.0,
            height: 36.0,
          },
          ..PinTarget::default()
        },
        source: None,
        css: None,
        causal: None,
        setup_steps: Vec::new(),
        drop_crop_artifact: None,
        created_at_ms: 1_000,
      }],
      before_clean_path: None,
      annotated_image_path: None,
      before_clean_uri: None,
      annotated_image_uri: None,
      tampered: false,
      created_at_ms: 1_000,
      console_error_baseline: 0,
      page_error_baseline: 0,
      last_verification: None,
    }
  }

  #[test]
  fn build_sent_agent_status_emits_expected_two_way_payload() {
    let batch = sample_batch("ann_07");
    let val = build_sent_agent_status(&batch);
    assert_eq!(val.get("state").and_then(serde_json::Value::as_str), Some("sent"));
    assert_eq!(val.get("batchId").and_then(serde_json::Value::as_str), Some("ann_07"));
    assert_eq!(val.get("pinCount").and_then(serde_json::Value::as_u64), Some(1));
    assert!(
      val
        .get("summary")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| s.contains("ann_07") && s.contains("Agent working"))
    );
    let pins = val.get("pins").and_then(serde_json::Value::as_array);
    assert_eq!(pins.map(Vec::len), Some(1));
  }

  #[test]
  fn build_verified_agent_status_and_toast_promotion_handle_pass_and_regress() {
    let state = AnnotatePageState::default();
    let batch = sample_batch("ann_09");
    state.store().push_batch(batch);

    let pass_report = VerifyReport {
      batch_id: "ann_09".to_owned(),
      passed: true,
      verified_at_ms: 2_000,
      pins: vec![PinVerifyResult {
        pin_id: "pin_1".to_owned(),
        number: 1,
        status: PinVerifyStatus::Verified,
        matched_by: Some("exact_selector".to_owned()),
        geometry_delta: Some(GeometryDelta {
          before: ViewportRect {
            x: 10.0,
            y: 20.0,
            width: 120.0,
            height: 36.0,
          },
          after: ViewportRect {
            x: 10.0,
            y: 20.0,
            width: 132.0,
            height: 44.0,
          },
          dx: 0.0,
          dy: 0.0,
          dw: 12.0,
          dh: 8.0,
        }),
        style_deltas: vec![StyleDelta {
          property: "padding".to_owned(),
          before: "6px 12px".to_owned(),
          after: "10px 16px".to_owned(),
        }],
        pixel_diff_percent: Some(14.5),
        guardrails: GuardrailReport::default(),
      }],
      guardrails: GuardrailReport::default(),
      before_after_path: None,
      before_after_uri: None,
      graduated: None,
    };
    state.store().mark_verified("ann_09", pass_report);

    let promoted = state.build_verify_status_for_toast("Verified ✓ — Click to annotate again");
    assert!(promoted.is_some());
    if let Some(val) = promoted {
      assert_eq!(val.get("state").and_then(serde_json::Value::as_str), Some("verified"));
      assert_eq!(val.get("passed").and_then(serde_json::Value::as_bool), Some(true));
      assert_eq!(val.get("batchId").and_then(serde_json::Value::as_str), Some("ann_09"));
      let delta = val
        .pointer("/pins/0/deltaSummary")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
      assert!(delta.contains("size (+12x+8)"));
      assert!(delta.contains("padding: 6px 12px -> 10px 16px"));
      assert!(delta.contains("14.5% px"));
    }

    // Regressed toast falls back cleanly when no regressed report is in store yet.
    let regressed_fallback = state.build_verify_status_for_toast("Verification found regressions");
    assert!(regressed_fallback.is_some());
    if let Some(val) = regressed_fallback {
      assert_eq!(val.get("state").and_then(serde_json::Value::as_str), Some("regressed"));
      assert_eq!(val.get("passed").and_then(serde_json::Value::as_bool), Some(false));
    }

    // Regular non-verification toast is NOT intercepted.
    assert!(state.build_verify_status_for_toast("Copied Markdown").is_none());
  }
}
