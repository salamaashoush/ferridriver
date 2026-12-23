//! Visual annotation of live pages: people pin elements and write notes, agents get each
//! pin's source, styles, and screenshot, and answer on it.
//!
//! Import [`PageAnnotations`] and call its methods on a [`Page`]. A page they are never
//! called on is not touched: no script, no CDP command, no task.
//!
//! It works in every browser that draws, and through ferridriver alone: the HUD, the probes and
//! the elements of pins live in the page's [private world](ferridriver::private_world). Chromium's
//! protocol adds detail to a pin: where event handlers and CSS rules are written.

#![recursion_limit = "256"]

pub(crate) mod bridge;
pub mod composite;
pub mod flow;
mod freeze;
pub mod hub;
pub mod inbox;
pub mod location;
mod overlay;
mod page_ext;
mod persist;
mod recording;
pub mod resolver;
pub mod source_map;
pub mod store;
pub mod types;
pub mod verify;

use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{broadcast, mpsc, watch};

use ferridriver::backend::AnyPage;
use ferridriver::error::{FerriError, Result};
use ferridriver::observed::ObservedFilter;
use ferridriver::page::Page;

use bridge::{AnnotateHudHandle, HudEvent, HudMode, RawPinEvent, start_hud};
use hub::ViewportMetrics;
pub use hub::{AnnotationHub, ExternalSurfaceGuard, MAX_STAGED_PINS, RemoteCollectGuard, sent_pin_view};
pub use inbox::Inbox;
pub use location::inspect_point;
pub use overlay::heed_other_huds;
pub use page_ext::PageAnnotations;
pub use persist::RedactFn;
pub use store::{
  AnnotationStore, AnnotationStoreEvent, MAX_BATCHES, MAX_MESSAGE_CHARS, PinReply, discovery_descriptor_path,
  event_descriptor_dir, event_descriptor_path, is_loopback_ws_endpoint, read_live_discovery_descriptor,
  read_live_event_descriptor, remove_all_event_descriptors_for_pid, remove_discovery_descriptor,
  remove_event_descriptor, sanitize_session_filename, write_discovery_descriptor, write_event_descriptor,
};
pub use types::{
  AnnotateDiscoveryDescriptor, AnnotateEventDescriptor, AnnotateOptions, AnnotateSupport, Annotation, AnnotationAuthor,
  AnnotationBatch, AnnotationBatchState, AnnotationHubEvent, AnnotationIntent, AnnotationKind, BoxModelSummary,
  CausalConsoleError, CausalContext, CausalNetworkFailure, CssProvenance, CssRuleMatch, DesignTokenMatch, EditCheck,
  EditRequest, ElementBaseline, FlowRequest, GeometryDelta, GraduatedCheck, GuardrailKind, GuardrailReport,
  HandlerProvenance, MessageRole, OwnerFrame, PinBaseline, PinEdit, PinInput, PinMessage, PinPatch, PinStatus,
  PinTarget, PinVerifyResult, PinVerifyStatus, PointInspectResult, RelatedElement, SentBatchView, SentPinView,
  SiblingAlignment, SourceProvenance, StagedPinView, StyleDelta, VerifyOptions, VerifyReport, ViewportRect,
};
pub use verify::verify_batch;

/// How often feedback left by other processes is looked for while somebody can see it.
const INBOX_POLL: Duration = Duration::from_millis(500);

/// Something a person sent an agent.
#[derive(Debug, Clone)]
pub enum Feedback {
  Batch(Box<AnnotationBatch>),
  /// A message about a pin of an earlier batch.
  Reply(Box<PinReply>),
}

/// Callback invoked whenever a person sends something.
pub type BatchNotifyFn = Arc<dyn Fn(&Feedback) + Send + Sync>;

/// What the HUD worker does with pins and batches. Shared so that enabling an already
/// mounted HUD changes it in place and keeps the pins on it.
struct HudBinding {
  options: AnnotateOptions,
  on_batch: Option<BatchNotifyFn>,
  /// Mounted only for a running [`CollectSession`], which receives the batch itself.
  temporary: bool,
}

/// A mounted in-page HUD.
struct HudSession {
  handle: AnnotateHudHandle,
  worker: tokio::task::JoinHandle<()>,
  binding: Arc<RwLock<HudBinding>>,
  /// Listener mounting the HUD in tabs opened later, and those tabs.
  new_tabs: Option<(
    ferridriver::context::ContextRef,
    ferridriver::events::ListenerId,
    FollowedTabs,
  )>,
}

type FollowedTabs = Arc<Mutex<Vec<Weak<Page>>>>;

impl HudSession {
  fn bind(&self, update: impl FnOnce(&mut HudBinding)) {
    update(&mut self.binding.write().unwrap_or_else(std::sync::PoisonError::into_inner));
  }
}

/// Annotation state of one browser page: the mounted HUD, if any, and the hub every
/// surface stages into.
pub(crate) struct AnnotatePageState {
  hud: Option<HudSession>,
  hub: Arc<AnnotationHub>,
}

impl Default for AnnotatePageState {
  fn default() -> Self {
    Self {
      hud: None,
      hub: Arc::new(AnnotationHub::new(Arc::new(AnnotationStore::new()))),
    }
  }
}

type StoreSource = Arc<dyn Fn() -> Arc<AnnotationStore> + Send + Sync>;

/// Where a page's store comes from once something is annotated on it.
#[derive(Default)]
struct PageStoreSource(Mutex<Option<StoreSource>>);

/// What annotation keeps for `page`, made when first asked for.
pub(crate) fn page_state(page: &Page) -> Arc<tokio::sync::Mutex<AnnotatePageState>> {
  existing_state(page).unwrap_or_else(|| {
    let source = page.extensions().get::<PageStoreSource>().and_then(|source| {
      source
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
    });
    page.extensions().get_or_insert_with(|| {
      let state = AnnotatePageState::default();
      if let Some(source) = source {
        state.hub.set_store(source());
      }
      tokio::sync::Mutex::new(state)
    })
  })
}

/// What annotation keeps for `page`, if it was ever used there.
pub(crate) fn existing_state(page: &Page) -> Option<Arc<tokio::sync::Mutex<AnnotatePageState>>> {
  page.extensions().get()
}

pub(crate) fn set_store_source(page: &Page, source: StoreSource) {
  let known = page.extensions().get_or_insert_with(PageStoreSource::default);
  *known.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(source);
}

impl AnnotatePageState {
  /// Return the page's surface-agnostic [`AnnotationHub`].
  #[must_use]
  pub(crate) fn hub(&self) -> Arc<AnnotationHub> {
    Arc::clone(&self.hub)
  }

  /// Tell the HUD and every attached surface how a verification went.
  pub(crate) fn notify_verified(&self, report: &VerifyReport) {
    if let Some(hud) = self.live_hud() {
      hud.handle.set_agent_status(build_verified_agent_status(report));
    }
    self.hub.notify_batch_verified(report);
  }

  fn live_hud(&self) -> Option<&HudSession> {
    self.hud.as_ref().filter(|hud| hud.handle.is_alive())
  }

  /// Whether the in-page HUD is mounted.
  #[must_use]
  pub(crate) fn is_hud_mounted(&self) -> bool {
    self.live_hud().is_some()
  }

  async fn mount_hud(&mut self, page: &Arc<Page>, mode: HudMode, binding: HudBinding, follow_tabs: bool) -> Result<()> {
    let prompt = binding.options.prompt.clone();
    let (handle, event_rx) = start_hud(page, mode, prompt).await?;
    self.hub.prepare_freeze(page).await;
    Box::pin(self.hub.watch_flows(page)).await;
    self.hub.adopt_drafts(page).await;
    sync_hud(&handle, &self.hub);
    let new_tabs = follow_tabs
      .then(|| follow_new_tabs(page, &binding, &self.hub))
      .flatten();
    let binding = Arc::new(RwLock::new(binding));
    let worker = tokio::spawn(run_hud_worker(
      Arc::clone(page),
      handle.clone(),
      event_rx,
      Arc::clone(&binding),
      Arc::clone(&self.hub),
    ));
    if let AnyPage::Cdp(cdp) = page.inner() {
      cdp.abort_task_on_close(worker.abort_handle());
    }
    self.hud = Some(HudSession {
      handle,
      worker,
      binding,
      new_tabs,
    });
    Ok(())
  }

  /// Unmount the HUD, here and in the tabs that got it from this one. Staged pins go with
  /// it unless another surface shows them.
  pub(crate) async fn unmount_hud(&mut self, page: &Page) {
    let Some(hud) = self.hud.take() else { return };
    if let Some((context, listener, tabs)) = hud.new_tabs {
      context.off(listener);
      let tabs = std::mem::take(&mut *tabs.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
      for tab in tabs.iter().filter_map(Weak::upgrade) {
        Box::pin(disable_mode_b(&tab)).await;
      }
    }
    hud.worker.abort();
    hud.handle.shutdown().await;
    if !self.hub.has_external_surface() {
      self.hub.forget_flows();
      self.hub.clear_staged().await;
      self.hub.release_page(page).await;
    }
    self.hub.close_resolvers().await;
  }
}

fn sync_hud(handle: &AnnotateHudHandle, hub: &AnnotationHub) {
  handle.sync(
    &hub.staged_views(),
    &hub.sent_views(),
    hub.is_frozen(),
    hub.recorded_steps(),
  );
}

/// Mount the HUD in tabs opened later, so that following a link to a new tab does not leave
/// the person without it.
fn follow_new_tabs(
  page: &Arc<Page>,
  binding: &HudBinding,
  hub: &AnnotationHub,
) -> Option<(
  ferridriver::context::ContextRef,
  ferridriver::events::ListenerId,
  FollowedTabs,
)> {
  let context = page.context()?.clone();
  let tabs = FollowedTabs::default();
  let (options, on_batch, store) = (binding.options.clone(), binding.on_batch.clone(), hub.store());
  let followed = Arc::clone(&tabs);
  let listener = context.on(
    "page",
    Arc::new(move |event| {
      let ferridriver::events::ContextEvent::Page(tab) = event else {
        return;
      };
      followed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(Arc::downgrade(&tab));
      let (options, on_batch, store) = (options.clone(), on_batch.clone(), Arc::clone(&store));
      tokio::spawn(async move {
        if let Err(err) = Box::pin(mount_followed_tab(&tab, options, store, on_batch)).await {
          tracing::debug!(%err, "cannot annotate the new tab");
        }
      });
    }),
  );
  Some((context, listener, tabs))
}

async fn mount_followed_tab(
  tab: &Arc<Page>,
  options: AnnotateOptions,
  store: Arc<AnnotationStore>,
  on_batch: Option<BatchNotifyFn>,
) -> Result<()> {
  let state = page_state(tab);
  let mut state = state.lock().await;
  if state.live_hud().is_some() {
    return Ok(());
  }
  state.hub.set_store(store);
  let binding = HudBinding {
    options,
    on_batch,
    temporary: false,
  };
  state.mount_hud(tab, HudMode::Enable, binding, false).await
}

/// An agent waiting for the person's next batch.
///
/// Created under whatever lock guards the browser session; [`Self::wait_for_submit`]
/// then waits without holding any. Dropping it withdraws the request.
pub struct CollectSession {
  page: Arc<Page>,
  hub: Arc<AnnotationHub>,
  batches: broadcast::Receiver<AnnotationStoreEvent>,
  cancelled: watch::Receiver<u64>,
  request: Option<RemoteCollectGuard>,
  timeout_ms: u64,
  deadline: tokio::time::Instant,
  /// Whether the answer can only come from this page's own HUD.
  needs_page: bool,
}

/// How a [`CollectSession`] ended, deciding what happens to a HUD mounted for it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CollectEnd {
  /// The batch arrived or the person cancelled.
  Answered,
  /// The agent gave up: timeout or a cancelled call.
  Abandoned,
}

impl CollectSession {
  fn new(page: &Arc<Page>, hub: Arc<AnnotationHub>, options: &AnnotateOptions, needs_page: bool) -> Self {
    Self {
      page: Arc::clone(page),
      batches: hub.store().subscribe(),
      cancelled: hub.watch_cancelled(),
      request: Some(hub.begin_remote_collect(options.prompt.clone(), options.timeout_ms)),
      timeout_ms: options.timeout_ms,
      deadline: tokio::time::Instant::now() + Duration::from_millis(options.timeout_ms.max(1_000)),
      needs_page,
      hub,
    }
  }

  /// Number of pins currently staged on this page.
  #[must_use]
  pub fn pin_count(&self) -> Arc<AtomicUsize> {
    self.hub.staged_count()
  }

  /// Wait until the person sends a batch, cancels, or `options.timeout_ms` passes.
  ///
  /// On a timeout with pins staged the HUD stays mounted, so the person can finish and
  /// send them; the batch is then queued in the page's [`AnnotationStore`].
  ///
  /// # Errors
  ///
  /// Returns a timeout error if the deadline expires, or an error if the person
  /// cancelled or closed the page.
  pub async fn wait_for_submit(mut self) -> Result<AnnotationBatch> {
    loop {
      if let Feedback::Batch(batch) = self.next_feedback(false).await? {
        self.end(CollectEnd::Answered).await;
        return Ok(*batch);
      }
    }
  }

  /// Like [`Self::wait_for_submit`], but a person's message about an earlier pin answers too.
  ///
  /// # Errors
  ///
  /// See [`Self::wait_for_submit`].
  pub async fn wait_for_feedback(mut self) -> Result<Feedback> {
    let feedback = self.next_feedback(true).await?;
    self.end(CollectEnd::Answered).await;
    Ok(feedback)
  }

  async fn next_feedback(&mut self, replies: bool) -> Result<Feedback> {
    let deadline = tokio::time::sleep_until(self.deadline);
    tokio::pin!(deadline);
    let mut page_poll = tokio::time::interval(Duration::from_millis(500));
    loop {
      tokio::select! {
        biased;
        event = self.batches.recv() => {
          let store = self.hub.store();
          let lagged = match event {
            Ok(AnnotationStoreEvent::Submitted(batch)) => match store.claim(Some(&batch.id)) {
              Some(batch) => return Ok(Feedback::Batch(Box::new(batch))),
              None => continue,
            },
            Ok(AnnotationStoreEvent::ThreadChanged { role: MessageRole::Human, .. }) => false,
            Ok(_) => continue,
            Err(broadcast::error::RecvError::Lagged(_)) => true,
            Err(broadcast::error::RecvError::Closed) => return Err(page_gone()),
          };
          if lagged && let Some(batch) = store.claim(None) {
            return Ok(Feedback::Batch(Box::new(batch)));
          }
          if replies && let Some(reply) = store.take_reply() {
            return Ok(Feedback::Reply(Box::new(reply)));
          }
        },
        changed = self.cancelled.changed() => {
          self.end(CollectEnd::Answered).await;
          return Err(FerriError::target_closed(Some(if changed.is_ok() {
            "annotation cancelled by user".into()
          } else {
            "annotation session ended before submission".into()
          })));
        },
        () = &mut deadline => {
          let staged = self.hub.staged_count().load(Ordering::Relaxed);
          self.end(CollectEnd::Abandoned).await;
          let kept = if staged == 0 {
            String::new()
          } else {
            format!(" ({staged} unsent pin(s) kept; the batch is queued once the user sends it)")
          };
          return Err(FerriError::timeout(
            format!("timed out after {}ms waiting for user visual annotations{kept}", self.timeout_ms),
            self.timeout_ms,
          ));
        },
        _ = page_poll.tick() => {
          self.hub.store().collect_inbox();
          if self.needs_page && self.page.is_closed() {
            return Err(page_gone());
          }
        },
      }
    }
  }

  async fn end(&mut self, end: CollectEnd) {
    if let Some(request) = self.request.take() {
      Box::pin(settle_collect(&self.page, request, end)).await;
    }
  }
}

impl Drop for CollectSession {
  fn drop(&mut self) {
    if let Some(request) = self.request.take()
      && let Ok(runtime) = tokio::runtime::Handle::try_current()
    {
      let page = Arc::clone(&self.page);
      runtime.spawn(async move { Box::pin(settle_collect(&page, request, CollectEnd::Abandoned)).await });
    }
  }
}

fn page_gone() -> FerriError {
  FerriError::target_closed(Some("annotation session ended before submission".into()))
}

/// Withdraw `request` and put the HUD back to what it was before, or unmount it.
async fn settle_collect(page: &Page, request: RemoteCollectGuard, end: CollectEnd) {
  let state = page_state(page);
  let mut state = state.lock().await;
  drop(request);
  let store = state.hub.store();
  let (others_waiting, prompt) = store.active_collect();
  let staged = state.hub.staged_count().load(Ordering::Relaxed);
  let Some(hud) = state.live_hud() else { return };

  let (temporary, own_prompt) = {
    let binding = hud.binding.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    (binding.temporary, binding.options.prompt.clone())
  };
  if others_waiting {
    hud.handle.set_mode(HudMode::Collect, prompt);
  } else if !temporary {
    hud.handle.set_mode(HudMode::Enable, own_prompt);
  } else if end == CollectEnd::Abandoned && staged > 0 {
    hud.bind(|binding| binding.temporary = false);
    hud.handle.set_mode(HudMode::Enable, None);
  } else {
    state.unmount_hud(page).await;
  }
}

/// Mode A: ask the person for a batch, mounting the HUD if it is not up yet.
///
/// `on_batch` hears about batches sent after the returned session timed out.
///
/// # Errors
///
/// Returns [`FerriError::Unsupported`] on Lightpanda, `WebKit`, `BiDi`, or Classic `WebDriver`,
/// or a CDP error if HUD injection fails.
pub async fn begin_collect(
  page: &Arc<Page>,
  options: AnnotateOptions,
  on_batch: Option<BatchNotifyFn>,
) -> Result<CollectSession> {
  require_support(page)?;
  let state = page_state(page);
  let mut state = state.lock().await;
  let session = CollectSession::new(page, state.hub(), &options, true);
  if state.live_hud().is_none() {
    let binding = HudBinding {
      options: AnnotateOptions {
        prompt: None,
        ..options.clone()
      },
      on_batch,
      temporary: true,
    };
    state.mount_hud(page, HudMode::Collect, binding, false).await?;
  }
  if let Some(hud) = state.live_hud() {
    hud.handle.set_mode(HudMode::Collect, options.prompt);
  }
  Ok(session)
}

/// Mode A without an in-page HUD: ask the people on attached surfaces for a batch. Any
/// page sharing this page's store can answer.
///
/// # Errors
///
/// Returns [`FerriError::Unsupported`] for a browser that draws nothing.
pub async fn begin_remote_collect(page: &Arc<Page>, options: &AnnotateOptions) -> Result<CollectSession> {
  require_support(page)?;
  let hub = page.annotation_hub().await;
  Ok(CollectSession::new(page, hub, options, false))
}

/// Mode B: mount the always-on floating annotation HUD on `page` (`Alt+Shift+A` toggle).
///
/// Queued batches are persisted into `store` and handed to `on_batch` if supplied. When
/// the HUD is mounted already it is updated in place and its pins stay.
///
/// # Errors
///
/// Returns [`FerriError::Unsupported`] for a browser that draws nothing or the protocol error if the page takes no scripts.
pub async fn enable_mode_b(
  page: &Arc<Page>,
  options: AnnotateOptions,
  store: Arc<AnnotationStore>,
  on_batch: Option<BatchNotifyFn>,
) -> Result<()> {
  require_support(page)?;
  let state = page_state(page);
  let mut state = state.lock().await;
  state.hub.set_store(store);
  let binding = HudBinding {
    options,
    on_batch,
    temporary: false,
  };
  if let Some(hud) = state.live_hud() {
    let prompt = binding.options.prompt.clone();
    hud.bind(|current| *current = binding);
    hud.handle.set_mode(HudMode::Enable, prompt);
    return Ok(());
  }
  state.mount_hud(page, HudMode::Enable, binding, true).await
}

/// Unmount the annotation HUD from `page`.
pub async fn disable_mode_b(page: &Page) {
  if let Some(state) = existing_state(page) {
    state.lock().await.unmount_hud(page).await;
  }
}

/// Feed HUD events into the hub and mirror hub and store changes back to the HUD.
async fn run_hud_worker(
  page: Arc<Page>,
  handle: AnnotateHudHandle,
  mut hud_events: mpsc::UnboundedReceiver<HudEvent>,
  binding: Arc<RwLock<HudBinding>>,
  hub: Arc<AnnotationHub>,
) {
  let mut changes = hub.subscribe_events();
  let mut store_events = hub.store().subscribe();
  let mut inbox_poll = tokio::time::interval(INBOX_POLL);
  inbox_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tokio::select! {
      biased;
      event = hud_events.recv() => {
        let Some(event) = event else { break };
        let (options, on_batch) = {
          let binding = binding.read().unwrap_or_else(std::sync::PoisonError::into_inner);
          (binding.options.clone(), binding.on_batch.clone().filter(|_| !binding.temporary))
        };
        Box::pin(handle_hud_event(&page, &handle, &hub, event, &options, on_batch.as_ref())).await;
      },
      event = changes.recv() => match event {
        Ok(
          AnnotationHubEvent::BatchFinalized { .. }
          | AnnotationHubEvent::PinStaged { .. }
          | AnnotationHubEvent::PinUpdated { .. }
          | AnnotationHubEvent::Snapshot { .. },
        )
        | Err(broadcast::error::RecvError::Lagged(_)) => {
          // One sync covers everything queued behind this event.
          while !matches!(
            changes.try_recv(),
            Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed)
          ) {}
          sync_hud(&handle, &hub);
        },
        Ok(_) => {},
        Err(broadcast::error::RecvError::Closed) => break,
      },
      event = store_events.recv() => match event {
        Ok(AnnotationStoreEvent::CollectChanged) => {},
        Ok(AnnotationStoreEvent::DraftsArrived) => hub.adopt_drafts(&page).await,
        // Another page or an agent changed what this page's surfaces show.
        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => hub.broadcast_snapshot(),
        // The hub moved to another store.
        Err(broadcast::error::RecvError::Closed) => store_events = hub.store().subscribe(),
      },
      () = hub.steps_changed() => hub.broadcast_snapshot(),
      _ = inbox_poll.tick() => hub.store().collect_inbox(),
    }
  }
}

/// Do what a surface asks of the flow recorder, and see in the background whether a flow it
/// yields goes wrong again by itself.
pub(crate) async fn record_flow(
  page: &Arc<Page>,
  hub: &Arc<AnnotationHub>,
  request: FlowRequest,
  options: &AnnotateOptions,
) -> Result<Option<StagedPinView>> {
  let staged = Box::pin(hub.record_flow(page, request, options)).await?;
  if let Some(ref flow) = staged {
    let (page, hub, pin_id) = (Arc::clone(page), Arc::clone(hub), flow.pin_id.clone());
    tokio::spawn(async move { hub.prove_flow(&page, &pin_id).await });
  }
  Ok(staged)
}

async fn handle_hud_event(
  page: &Arc<Page>,
  handle: &AnnotateHudHandle,
  hub: &Arc<AnnotationHub>,
  event: HudEvent,
  options: &AnnotateOptions,
  on_batch: Option<&BatchNotifyFn>,
) {
  match event {
    HudEvent::PinDropped(raw) => {
      if let Err(err) = hub.stage_hud_pin(page, &raw, options).await {
        tracing::warn!(%err, "failed to stage annotation pin");
        handle.show_toast(err.to_string());
      }
    },
    HudEvent::PinUpdated(update) => hub.update_hud_pin(update).await,
    HudEvent::PinDeleted { pin_id } => {
      hub.delete_pin(&pin_id).await;
    },
    HudEvent::BatchSubmitted(submit) => match hub.submit_hud_batch(page, submit, options, on_batch).await {
      Ok(batch) => {
        sync_hud(handle, hub);
        handle.set_agent_status(build_sent_agent_status(&batch));
      },
      Err(err) => {
        tracing::warn!(%err, "failed to finalize annotation batch");
        handle.set_agent_status(serde_json::json!({
          "state": "error",
          "summary": format!("Sending failed: {err}"),
        }));
      },
    },
    HudEvent::BatchCancelled => hub.cancel().await,
    HudEvent::Flow(request) => {
      if let Err(err) = Box::pin(record_flow(page, hub, request, options)).await {
        tracing::debug!(%err, "the flow recorder did not do as asked");
        handle.show_toast(err.to_string());
      }
    },
    HudEvent::HudToggled { active: false } => hub.disable_debuggers().await,
    HudEvent::HudToggled { active: true } => hub.refresh_freeze(page, false).await,
    HudEvent::FreezeToggled { frozen } => {
      if let Err(err) = hub.set_frozen(page, frozen, false).await {
        handle.show_toast(format!("Cannot freeze the page: {err}"));
      }
    },
    HudEvent::Suspended => hub.hand_over_drafts().await,
    HudEvent::Replied(reply) => match hub.reply(&reply.batch_id, &reply.pin_id, &reply.text, None) {
      Ok(reply) => {
        if let Some(notify) = on_batch {
          notify(&Feedback::Reply(Box::new(reply)));
        }
      },
      Err(err) => handle.show_toast(err.to_string()),
    },
    HudEvent::TamperDetected { reason } => {
      tracing::warn!(%reason, "Main-World DOM tampering detected on annotation HUD");
    },
  }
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

    if let Some(ref flow) = pin.flow {
      write_flow(&mut out, flow, pin);
    }
    if pin.kind == AnnotationKind::Flow {
      continue;
    }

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

    if let Some(ref url) = pin.page_url
      && *url != batch.url
    {
      let _ = writeln!(out, "- Page: {url}");
    }
    if let Some(ref uri) = pin.drop_crop_artifact {
      let _ = writeln!(out, "- Screenshot of this pin: `{uri}`");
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

/// The steps of a flow, one line each, with what went wrong in them.
pub fn write_flow(out: &mut String, flow: &flow::Flow, pin: &Annotation) {
  let own = pin.kind == AnnotationKind::Flow;
  let _ = writeln!(
    out,
    "- {} {}:",
    if own {
      "Steps, starting at"
    } else {
      "Done before the pin, on"
    },
    flow.url
  );
  if flow.dropped_steps > 0 {
    let _ = writeln!(out, "  - ({} earlier steps were not kept)", flow.dropped_steps);
  }
  for step in &flow.steps {
    let _ = writeln!(out, "  {}. {} `{}`", step.number, step.label(), step.selector());
    if let Some(ref note) = step.note {
      let _ = writeln!(out, "     - NOTE: {}", note.trim());
    }
    let Some(ref after) = step.after else { continue };
    for problem in flow::problems(after) {
      let _ = writeln!(out, "     - Failed: {problem}");
    }
    if own {
      if !after.changes.is_empty() {
        let _ = writeln!(out, "     - Page: {}", after.changes.join("; "));
      }
      if let Some(ref uri) = step.image_uri {
        let _ = writeln!(out, "     - Picture: `{uri}`");
      }
    }
  }
  if !own {
    return;
  }
  match flow.proof {
    Some(ref proof) if proof.happens_again && proof.enough.is_empty() => {
      let _ = writeln!(out, "- Done again right after recording, it went wrong the same way.");
    },
    Some(ref proof) if proof.happens_again => {
      let steps: Vec<String> = proof.enough.iter().map(u32::to_string).collect();
      let _ = writeln!(
        out,
        "- Done again right after recording, it went wrong the same way. Steps {} are enough for that.",
        steps.join(", ")
      );
    },
    Some(ref proof) => {
      let at = proof.first_difference.as_ref().map_or_else(String::new, |difference| {
        format!(" It went differently at step {}.", difference.step)
      });
      let _ = writeln!(
        out,
        "- Done again right after recording, it did NOT happen: it may depend on timing or data.{at}"
      );
    },
    None => {},
  }
  if !flow.secrets.is_empty() {
    let _ = writeln!(
      out,
      "- Secrets typed, by the environment variable the code reads: {}",
      flow.secrets.join(", ")
    );
  }
  if flow.has_start_state {
    let _ = writeln!(
      out,
      "- The browser's state at the start (sign-in, storage) is kept on the machine it was recorded on, and used when the flow is checked."
    );
  }
  let title = if pin.note.trim().is_empty() {
    "recorded flow"
  } else {
    pin.note.trim()
  };
  let _ = writeln!(out, "- As a test:\n\n```ts\n{}\n```", flow.code(title).trim_end());
}

/// Read an artifact image from disk if present.
#[must_use]
pub fn read_batch_image(path: Option<&Path>) -> Option<Vec<u8>> {
  std::fs::read(path?).ok()
}

/// Refuse a page nobody could annotate.
pub(crate) fn require_support(page: &Page) -> Result<()> {
  match AnnotateSupport::for_page(page.inner()) {
    AnnotateSupport::Unsupported => Err(FerriError::unsupported(
      "this browser draws nothing, so its pages cannot be annotated",
    )),
    AnnotateSupport::Full => Ok(()),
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

pub(crate) async fn query_viewport_metrics(page: &Page) -> ViewportMetrics {
  let js = "[window.innerWidth, window.innerHeight, window.devicePixelRatio, window.scrollX, window.scrollY]";
  let Ok(Some(value)) = page.inner().evaluate(js).await else {
    return ViewportMetrics::default();
  };
  let read = |idx: usize| {
    value
      .get(idx)
      .and_then(serde_json::Value::as_f64)
      .filter(|v| v.is_finite())
  };
  let fallback = ViewportMetrics::default();
  let positive = |idx: usize, fallback: f64| read(idx).filter(|v| *v > 0.0).unwrap_or(fallback);
  ViewportMetrics {
    size: (positive(0, fallback.size.0), positive(1, fallback.size.1)),
    dpr: positive(2, fallback.dpr),
    scroll: (read(3).unwrap_or(0.0), read(4).unwrap_or(0.0)),
  }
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
  if let Some(selector) = verify::test_id_selector(target) {
    return Some(selector);
  }
  if let (Some(role), Some(name)) = (
    target.role.as_deref().and_then(resolver::aria_role),
    target.accessible_name.as_deref(),
  ) && !matches!(role, "none" | "presentation" | "generic")
    && !name.is_empty()
    && name.len() <= 80
  {
    return Some(format!("role={role}[name={}]", serde_json::Value::from(name)));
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

fn build_sent_agent_status(batch: &AnnotationBatch) -> serde_json::Value {
  let count = batch.pins.len();
  let suffix = if count == 1 { "" } else { "s" };
  serde_json::json!({
    "state": "sent",
    "summary": format!("Sent {} ({count} pin{suffix})", batch.id),
  })
}

fn format_pin_delta_summary(pin: &PinVerifyResult) -> String {
  // What is wrong matters more than what moved.
  if matches!(pin.status, PinVerifyStatus::Incomplete | PinVerifyStatus::Regressed) && !pin.guardrails.issues.is_empty()
  {
    return pin.guardrails.issues.join(" · ");
  }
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
  let total = report.pins.len();
  let verified = report
    .pins
    .iter()
    .filter(|p| p.status == PinVerifyStatus::Verified)
    .count();
  let summary = if report.passed {
    if total > 0 {
      format!("Verified {} ({verified}/{total} passed)", report.batch_id)
    } else {
      format!("Verified {}", report.batch_id)
    }
  } else {
    let counts = hub::verify_status_counts(report);
    if counts.is_empty() {
      format!("Verification of {} failed", report.batch_id)
    } else {
      format!("{}: {}", report.batch_id, counts.join(", "))
    }
  };

  serde_json::json!({
    "state": if report.passed { "verified" } else { "regressed" },
    "summary": summary,
  })
}

pub(crate) fn now_ms() -> u64 {
  let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
  u64::try_from(dur.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
  use super::*;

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
        flow: None,
        page_url: None,
        drop_crop_artifact: None,
        baseline: None,
        related: Vec::new(),
        edits: Vec::new(),
        proposed_image_uri: None,
        strokes: Vec::new(),
        status: PinStatus::default(),
        thread: Vec::new(),
        before_clean_path: None,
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
  fn sent_status_names_the_batch_and_its_size() {
    let val = build_sent_agent_status(&sample_batch("ann_07"));
    assert_eq!(val["state"], "sent");
    assert_eq!(val["summary"], "Sent ann_07 (1 pin)");
  }

  #[test]
  fn verification_outcome_reaches_status_and_pins() {
    let pass_report = VerifyReport {
      batch_id: "ann_09".to_owned(),
      passed: true,
      verified_at_ms: 2_000,
      pins: vec![PinVerifyResult {
        pin_id: "pin_1".to_owned(),
        number: 1,
        status: PinVerifyStatus::Verified,
        relocated: true,
        changed: Some(true),
        healthy: true,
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
        edits: Vec::new(),
        related: Vec::new(),
        replay: None,
        guardrails: GuardrailReport::default(),
      }],
      guardrails: GuardrailReport::default(),
      before_after_path: None,
      before_after_uri: None,
      graduated: None,
    };
    let val = build_verified_agent_status(&pass_report);
    assert_eq!(val["state"], "verified");
    assert_eq!(val["summary"], "Verified ann_09 (1/1 passed)");
    let view = sent_pin_view(&sample_batch("ann_09").pins[0], Some(&pass_report));
    assert_eq!(view.verified, Some(PinVerifyStatus::Verified));
    let delta = view.verified_detail.unwrap_or_default();
    assert!(delta.contains("size (+12x+8)"), "{delta}");
    assert!(delta.contains("padding: 6px 12px -> 10px 16px"), "{delta}");
    assert!(delta.contains("14.5% px"), "{delta}");

    let failed = build_verified_agent_status(&VerifyReport {
      passed: false,
      ..pass_report
    });
    assert_eq!(
      failed.get("state").and_then(serde_json::Value::as_str),
      Some("regressed")
    );
  }
}
