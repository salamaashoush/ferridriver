//! Isolated-world closed-shadow HUD bridge, capability authentication,
//! OOPIF injection, DOM node resolution, and RAII session lifecycle.

use std::fmt::Write as _;
use std::sync::Arc;

use ferridriver_cdp_proto::dom::{DescribeNode, GetBoxModel, GetNodeForLocation};
use ferridriver_cdp_proto::page::{
  AddScriptToEvaluateOnNewDocument, CreateIsolatedWorld, RemoveScriptToEvaluateOnNewDocument,
};
use ferridriver_cdp_proto::runtime::{
  AddBinding, BindingCalledEvent, Evaluate, ExecutionContextCreatedEvent, ExecutionContextDestroyedEvent,
  ReleaseObject, RemoveBinding,
};
use ring::rand::{SecureRandom as _, SystemRandom};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};

use super::types::{AnnotateSupport, AnnotationIntent, AnnotationKind, SetupStep, ViewportRect};
use crate::backend::AnyPage;
use crate::backend::cdp::{ANNOTATE_WORLD, CdpPage};
use crate::error::{FerriError, Result};

/// Isolated-world CDP binding name used by the HUD to emit authenticated events.
pub(crate) const ANNOTATE_BINDING: &str = "__fd_annotate_emit__";

/// Standalone minified isolated-world HUD bundle (`dist/annotate-hud.min.js`).
pub(crate) const ANNOTATE_HUD_JS: &str = include_str!("../injected/dist/annotate-hud.min.js");

const MAX_IFRAME_PIERCE_DEPTH: usize = 8;

const WATCHED_EVENTS: &[&str] = &[
  "Runtime.bindingCalled",
  "Runtime.executionContextCreated",
  "Runtime.executionContextDestroyed",
  "Runtime.executionContextsCleared",
];

impl AnnotateSupport {
  /// Atomic pre-flight capability check for live visual annotation on `page`.
  #[must_use]
  pub fn for_page(page: &AnyPage) -> Self {
    match page {
      AnyPage::Cdp(cdp) if !cdp.is_lightpanda() => Self::Full,
      _ => Self::Unsupported,
    }
  }
}

/// Active mode of the isolated-world annotation HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HudMode {
  /// Mode A: blocking human annotation collection ("Send to Agent").
  Collect,
  /// Mode B: persistent background annotation queue ("Queue", `Alt+Shift+A`).
  Enable,
  /// Minimized / inactive (no event interception).
  Idle,
}

impl HudMode {
  #[must_use]
  pub(crate) const fn as_str(self) -> &'static str {
    match self {
      Self::Collect => "collect",
      Self::Enable => "enable",
      Self::Idle => "idle",
    }
  }

  #[must_use]
  pub(crate) const fn is_active(self) -> bool {
    matches!(self, Self::Collect | Self::Enable)
  }
}

/// Raw capture-on-drop pin payload emitted by the isolated-world HUD.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawPinEvent {
  pub pin_id: String,
  pub number: u32,
  #[serde(default)]
  pub kind: AnnotationKind,
  #[serde(default)]
  pub intent: AnnotationIntent,
  #[serde(default)]
  pub note: String,
  #[serde(default)]
  pub client_x: f64,
  #[serde(default)]
  pub client_y: f64,
  #[serde(default)]
  pub rect: ViewportRect,
  #[serde(default)]
  pub tag: String,
  #[serde(default)]
  pub id: Option<String>,
  #[serde(default)]
  pub test_id: Option<String>,
  #[serde(default)]
  pub classes: Vec<String>,
  #[serde(default)]
  pub inner_text: Option<String>,
  #[serde(default)]
  pub selected_text: Option<String>,
  #[serde(default, rename = "outerHTML")]
  pub outer_html: Option<String>,
  #[serde(default)]
  pub is_fixed: bool,
  #[serde(default)]
  pub exact_selector: Option<String>,
  #[serde(default)]
  pub region_children: Vec<String>,
  #[serde(default)]
  pub setup_steps: Vec<SetupStep>,
  #[serde(default)]
  pub is_top_frame: bool,
  #[serde(default)]
  pub tampered: bool,
  #[serde(default)]
  pub created_at_ms: u64,
  /// CDP session ID that originated this pin (for OOPIF resolution).
  #[serde(skip)]
  pub session_id: Option<String>,
  /// Authenticated isolated-world execution context ID that originated this pin.
  #[serde(skip)]
  pub execution_context_id: i64,
}

/// Incremental pin edit or DOM nudge update emitted by the HUD.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawPinUpdate {
  pub pin_id: String,
  #[serde(default)]
  pub intent: AnnotationIntent,
  #[serde(default)]
  pub note: String,
  #[serde(default)]
  pub rect: Option<ViewportRect>,
  #[serde(default)]
  pub tag: Option<String>,
  #[serde(default)]
  pub id: Option<String>,
  #[serde(default)]
  pub test_id: Option<String>,
  #[serde(default)]
  pub classes: Option<Vec<String>>,
  #[serde(default)]
  pub inner_text: Option<String>,
  #[serde(default, rename = "outerHTML")]
  pub outer_html: Option<String>,
  #[serde(default)]
  pub is_fixed: Option<bool>,
  #[serde(default)]
  pub exact_selector: Option<String>,
  #[serde(default)]
  pub tampered: bool,
  #[serde(skip)]
  pub session_id: Option<String>,
  #[serde(skip)]
  pub execution_context_id: i64,
}

/// Submitted batch payload emitted when the user clicks "Send to Agent" or "Queue".
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawBatchSubmit {
  pub mode: String,
  #[serde(default)]
  pub pins: Vec<RawPinEvent>,
  #[serde(default)]
  pub tampered: bool,
}

/// Authenticated event delivered from [`AnnotateController`] to the orchestrator.
#[derive(Debug, Clone)]
#[expect(
  dead_code,
  reason = "HUD event payloads preserve mode/tampered diagnostics across Mode A/B/C consumers"
)]
pub(crate) enum HudEvent {
  PinDropped(RawPinEvent),
  PinUpdated(RawPinUpdate),
  PinDeleted { pin_id: String, tampered: bool },
  BatchSubmitted(RawBatchSubmit),
  BatchCancelled { mode: String, tampered: bool },
  HudToggled { active: bool, tampered: bool },
  TamperDetected { reason: String },
}

/// Commands sent from [`AnnotateHudHandle`] / [`CollectDropGuard`] to [`AnnotateController`].
#[derive(Debug)]
#[expect(
  dead_code,
  reason = "SetMode and SetCaptureHidden are part of the controller command channel for dynamic mode switching"
)]
pub(crate) enum HudCmd {
  SetMode {
    mode: HudMode,
    prompt: Option<String>,
    reply: Option<oneshot::Sender<Result<()>>>,
  },
  SetCaptureHidden {
    hidden: bool,
    reply: Option<oneshot::Sender<Result<()>>>,
  },
  ShowToast {
    message: String,
  },
  UpdatePinPreview {
    pin_id: String,
    label: String,
    session_id: Option<String>,
  },
  Deactivate,
  Shutdown,
}

/// Resolved CDP target node for a dropped pin (supporting closed Shadow DOM and OOPIFs).
#[derive(Clone)]
#[expect(
  dead_code,
  reason = "page and frame_id carry OOPIF renderer ownership metadata alongside backend_node_id"
)]
pub(crate) struct ResolvedPinNode {
  /// The `CdpPage` (main page or OOPIF renderer page) owning this node.
  pub page: CdpPage,
  /// CDP `DOM.BackendNodeId` for Tier-1/Tier-2/Tier-3 provenance resolution.
  pub backend_node_id: i64,
  /// Frame ID reported by `DOM.getNodeForLocation` or `DOM.describeNode`.
  pub frame_id: Option<String>,
  /// Frame selector chain when piercing through nested iframes.
  pub frame_path: Vec<String>,
}

/// Synchronous RAII guard that disarms the annotation HUD if a Mode A `collect`
/// future is cancelled/dropped abruptly (e.g., biased `ct.cancelled()`).
pub(crate) struct CollectDropGuard {
  cmd_tx: Option<mpsc::UnboundedSender<HudCmd>>,
}

impl CollectDropGuard {
  #[must_use]
  pub(crate) fn new(cmd_tx: mpsc::UnboundedSender<HudCmd>) -> Self {
    Self { cmd_tx: Some(cmd_tx) }
  }

  /// Disarm the guard after normal completion (when keeping Mode B active or
  /// after explicit shutdown).
  pub(crate) fn disarm(&mut self) {
    self.cmd_tx = None;
  }
}

impl Drop for CollectDropGuard {
  fn drop(&mut self) {
    if let Some(tx) = self.cmd_tx.take() {
      let _ = tx.send(HudCmd::Deactivate);
    }
  }
}

/// Cloneable handle to a running detached [`AnnotateController`] for a page.
#[derive(Clone)]
#[expect(
  dead_code,
  reason = "handle retains session tag/nonce metadata and mode-switching control helpers"
)]
pub(crate) struct AnnotateHudHandle {
  tag_name: Arc<str>,
  nonce: Arc<str>,
  cmd_tx: mpsc::UnboundedSender<HudCmd>,
  page: CdpPage,
}

#[expect(
  dead_code,
  reason = "controller handle exposes complete HUD command surface for dynamic mode switching and capture control"
)]
impl AnnotateHudHandle {
  #[must_use]
  pub(crate) fn tag_name(&self) -> &str {
    &self.tag_name
  }

  #[must_use]
  pub(crate) fn nonce(&self) -> &str {
    &self.nonce
  }

  /// Send a raw command to the detached controller task.
  pub(crate) fn send_cmd(&self, cmd: HudCmd) -> Result<()> {
    self
      .cmd_tx
      .send(cmd)
      .map_err(|_| FerriError::target_closed(Some("annotation HUD controller has stopped".into())))
  }

  /// Switch the HUD mode (`collect` / `enable` / `idle`) and wait for completion.
  pub(crate) async fn set_mode(&self, mode: HudMode, prompt: Option<String>) -> Result<()> {
    let (tx, rx) = oneshot::channel();
    self.send_cmd(HudCmd::SetMode {
      mode,
      prompt,
      reply: Some(tx),
    })?;
    rx.await
      .map_err(|_| FerriError::target_closed(Some("annotation HUD controller closed before set_mode replied".into())))?
  }

  /// Hide or reveal the HUD in the isolated world for clean screenshot capture.
  pub(crate) async fn set_capture_hidden(&self, hidden: bool) -> Result<()> {
    let (tx, rx) = oneshot::channel();
    self.send_cmd(HudCmd::SetCaptureHidden {
      hidden,
      reply: Some(tx),
    })?;
    rx.await.map_err(|_| {
      FerriError::target_closed(Some(
        "annotation HUD controller closed before set_capture_hidden replied".into(),
      ))
    })?
  }

  /// Display a brief toast message in the top-frame HUD.
  pub(crate) fn show_toast(&self, message: impl Into<String>) {
    let _ = self.cmd_tx.send(HudCmd::ShowToast {
      message: message.into(),
    });
  }

  /// Update a pin badge's resolved preview label (e.g., `CheckoutButton.tsx:42`).
  pub(crate) fn update_pin_preview(
    &self,
    pin_id: impl Into<String>,
    label: impl Into<String>,
    session_id: Option<String>,
  ) {
    let _ = self.cmd_tx.send(HudCmd::UpdatePinPreview {
      pin_id: pin_id.into(),
      label: label.into(),
      session_id,
    });
  }

  /// Disarm the HUD into `idle` mode asynchronously (non-blocking).
  pub(crate) fn deactivate(&self) {
    let _ = self.cmd_tx.send(HudCmd::Deactivate);
  }

  /// Fully tear down the HUD, remove init scripts and bindings, and stop the controller.
  pub(crate) fn shutdown(&self) {
    let _ = self.cmd_tx.send(HudCmd::Shutdown);
  }

  /// Create a synchronous RAII drop guard for Mode A blocking `collect`.
  #[must_use]
  pub(crate) fn collect_guard(&self) -> CollectDropGuard {
    CollectDropGuard::new(self.cmd_tx.clone())
  }

  /// Resolve a dropped pin to its exact CDP `backendNodeId` (piercing closed
  /// Shadow DOM and recursing into OOPIF renderer sessions).
  pub(crate) async fn resolve_pin_backend_node_id(&self, pin: &RawPinEvent) -> Result<Option<ResolvedPinNode>> {
    resolve_pin_backend_node_id(&self.page, pin).await
  }
}

/// Detached per-page controller managing isolated-world HUD injection,
/// capability authentication, AX-tree host registration, and clean teardown.
pub(crate) struct AnnotateController {
  page: CdpPage,
  tag_name: Arc<str>,
  nonce: Arc<str>,
  mode: HudMode,
  prompt: Option<String>,
  /// Authenticated `(session_id, execution_context_id) -> frame_id` map for
  /// contexts belonging to `"ferridriver:annotate"` on this page or its OOPIFs.
  trusted_contexts: FxHashMap<(Option<String>, i64), String>,
  /// Registered `Page.addScriptToEvaluateOnNewDocument` identifiers per session.
  installed_scripts: Vec<(Option<String>, String)>,
  /// Sessions where `Runtime.addBinding` was installed.
  installed_bindings: Vec<Option<String>>,
  event_tx: mpsc::UnboundedSender<HudEvent>,
  cmd_rx: mpsc::UnboundedReceiver<HudCmd>,
  cdp_rx: mpsc::UnboundedReceiver<Arc<serde_json::Value>>,
}

impl AnnotateController {
  /// Launch and attach an isolated-world annotation HUD controller on `page`.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::Unsupported`] on non-Chromium backends (Lightpanda,
  /// `WebKit`, `BiDi`, Classic `WebDriver`), or a CDP error if initial
  /// isolated-world injection fails.
  pub(crate) async fn start(
    page: CdpPage,
    initial_mode: HudMode,
    prompt: Option<String>,
  ) -> Result<(AnnotateHudHandle, mpsc::UnboundedReceiver<HudEvent>)> {
    if page.is_lightpanda() {
      return Err(FerriError::unsupported(
        "live visual annotation requires Chromium CDP (unsupported on Lightpanda)",
      ));
    }

    let tag_name: Arc<str> = Arc::from(generate_tag_name()?);
    let nonce: Arc<str> = Arc::from(generate_nonce()?);

    // Mark primary session dirty so context recycling never reuses a session
    // that had annotation bindings / init scripts installed.
    if let Some(sid) = page.primary_session_id() {
      page.transport().mark_session_state_dirty(sid);
    }

    // Tap CDP events BEFORE installing scripts/bindings so zero events are missed.
    let cdp_rx = page.transport().tap_event_methods(WATCHED_EVENTS, None);
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();

    let mut controller = Self {
      page: page.clone(),
      tag_name: Arc::clone(&tag_name),
      nonce: Arc::clone(&nonce),
      mode: initial_mode,
      prompt,
      trusted_contexts: FxHashMap::default(),
      installed_scripts: Vec::new(),
      installed_bindings: Vec::new(),
      event_tx,
      cmd_rx,
      cdp_rx,
    };

    controller.install_all_targets().await?;
    page.set_annotate_active(initial_mode.is_active());

    tokio::spawn(async move {
      controller.run_loop().await;
    });

    let handle = AnnotateHudHandle {
      tag_name,
      nonce,
      cmd_tx,
      page,
    };
    Ok((handle, event_rx))
  }

  async fn install_all_targets(&mut self) -> Result<()> {
    let bootstrap = build_bootstrap_script(&self.tag_name, &self.nonce, self.mode, self.prompt.as_deref())?;

    // Main page target (required).
    let main_page = self.page.clone();
    self.install_on_page(&main_page, &bootstrap).await?;

    // Active OOPIF child renderer targets (best-effort per child).
    for renderer in self.page.active_renderer_pages() {
      if let Err(err) = self.install_on_page(&renderer, &bootstrap).await {
        tracing::debug!(%err, "annotation HUD install on OOPIF renderer skipped");
      }
    }
    Ok(())
  }

  async fn install_on_page(&mut self, target_page: &CdpPage, bootstrap: &str) -> Result<()> {
    let sid = target_page.primary_session_id().map(str::to_owned);
    if let Some(ref session_id) = sid {
      target_page.transport().mark_session_state_dirty(session_id);
    }

    target_page
      .send_cdp(&AddBinding {
        name: ANNOTATE_BINDING,
        execution_context_name: Some(ANNOTATE_WORLD),
      })
      .await?;
    self.installed_bindings.push(sid.clone());

    let added = target_page
      .send_cdp(&AddScriptToEvaluateOnNewDocument {
        source: bootstrap,
        world_name: Some(ANNOTATE_WORLD),
        include_command_line_api: None,
        run_immediately: Some(false),
      })
      .await?;
    self.installed_scripts.push((sid.clone(), added.identifier));

    // Inject immediately into the current document's frame(s) on this session.
    let frame_ids = collect_session_frame_ids(target_page).await;
    for fid in frame_ids {
      let world = match target_page
        .send_cdp(&CreateIsolatedWorld {
          frame_id: &fid,
          world_name: Some(ANNOTATE_WORLD),
          grant_univeral_access: Some(true),
        })
        .await
      {
        Ok(world) => world,
        Err(err) => {
          tracing::debug!(frame = %fid, %err, "createIsolatedWorld for annotate skipped");
          continue;
        },
      };
      let ctx_id = world.execution_context_id;
      self.trusted_contexts.insert((sid.clone(), ctx_id), fid.clone());
      self.page.register_annotate_world(sid.as_deref(), &fid, ctx_id);

      let eval = target_page
        .send_cdp(&Evaluate {
          expression: bootstrap,
          context_id: Some(ctx_id),
          return_by_value: Some(true),
          await_promise: Some(false),
          user_gesture: None,
          silent: Some(true),
        })
        .await;
      if let Err(err) = eval {
        tracing::debug!(frame = %fid, %err, "initial annotate HUD evaluation failed");
        continue;
      }

      // Eagerly register host backendNodeId so AX snapshots are shielded immediately.
      register_host_backend_node_id(&self.page, sid.as_deref(), ctx_id).await;
    }

    Ok(())
  }

  async fn run_loop(mut self) {
    loop {
      tokio::select! {
        cmd = self.cmd_rx.recv() => {
          let Some(cmd) = cmd else {
            self.teardown().await;
            break;
          };
          if self.handle_cmd(cmd).await {
            break;
          }
        }
        ev = self.cdp_rx.recv() => {
          let Some(event) = ev else {
            self.page.set_annotate_active(false);
            break;
          };
          self.handle_cdp_event(&event).await;
        }
      }
    }
  }

  async fn handle_cmd(&mut self, cmd: HudCmd) -> bool {
    match cmd {
      HudCmd::SetMode { mode, prompt, reply } => {
        self.mode = mode;
        self.prompt.clone_from(&prompt);
        self.page.set_annotate_active(mode.is_active());
        let mode_lit = serde_json::to_string(mode.as_str()).unwrap_or_else(|_| "\"idle\"".into());
        let prompt_lit = match prompt.as_deref() {
          Some(p) => serde_json::to_string(p).unwrap_or_else(|_| "undefined".into()),
          None => "undefined".to_owned(),
        };
        let expr =
          format!("globalThis.__fdAnnotateCtrl && globalThis.__fdAnnotateCtrl.setMode({mode_lit}, {prompt_lit})");
        self.eval_in_all_worlds(&expr).await;
        if let Some(tx) = reply {
          let _ = tx.send(Ok(()));
        }
        false
      },
      HudCmd::SetCaptureHidden { hidden, reply } => {
        let expr = if hidden {
          "globalThis.__fdAnnotateCtrl && globalThis.__fdAnnotateCtrl.setCaptureHidden(true)"
        } else {
          "globalThis.__fdAnnotateCtrl && globalThis.__fdAnnotateCtrl.setCaptureHidden(false)"
        };
        self.eval_in_all_worlds(expr).await;
        if let Some(tx) = reply {
          let _ = tx.send(Ok(()));
        }
        false
      },
      HudCmd::ShowToast { message } => {
        if let Ok(lit) = serde_json::to_string(&message) {
          let expr = format!("globalThis.__fdAnnotateCtrl && globalThis.__fdAnnotateCtrl.showToast({lit})");
          self.eval_in_all_worlds(&expr).await;
        }
        false
      },
      HudCmd::UpdatePinPreview {
        pin_id,
        label,
        session_id,
      } => {
        if let (Ok(id_lit), Ok(lbl_lit)) = (serde_json::to_string(&pin_id), serde_json::to_string(&label)) {
          let expr =
            format!("globalThis.__fdAnnotateCtrl && globalThis.__fdAnnotateCtrl.updatePinPreview({id_lit}, {lbl_lit})");
          self.eval_in_session_worlds(session_id.as_deref(), &expr).await;
        }
        false
      },
      HudCmd::Deactivate => {
        self.mode = HudMode::Idle;
        self.page.set_annotate_active(false);
        self
          .eval_in_all_worlds("globalThis.__fdAnnotateCtrl && globalThis.__fdAnnotateCtrl.setMode('idle')")
          .await;
        false
      },
      HudCmd::Shutdown => {
        self.teardown().await;
        true
      },
    }
  }

  async fn handle_cdp_event(&mut self, event: &serde_json::Value) {
    let event_sid = event.get("sessionId").and_then(serde_json::Value::as_str);
    if !self.owns_session(event_sid) {
      return;
    }
    let method = event.get("method").and_then(serde_json::Value::as_str).unwrap_or("");
    let Some(params) = event.get("params") else {
      return;
    };

    match method {
      "Runtime.executionContextCreated" => {
        if let Ok(ev) = ExecutionContextCreatedEvent::deserialize(params)
          && ev.context.name == ANNOTATE_WORLD
        {
          let frame_id = ev.context.aux_data.and_then(|aux| aux.frame_id).unwrap_or_default();
          self
            .trusted_contexts
            .insert((event_sid.map(str::to_owned), ev.context.id), frame_id.clone());
          self.page.register_annotate_world(event_sid, &frame_id, ev.context.id);
        }
      },
      "Runtime.executionContextDestroyed" => {
        if let Ok(ev) = ExecutionContextDestroyedEvent::deserialize(params) {
          self
            .trusted_contexts
            .remove(&(event_sid.map(str::to_owned), ev.execution_context_id));
          self
            .page
            .unregister_annotate_context(event_sid, ev.execution_context_id);
        }
      },
      "Runtime.executionContextsCleared" => {
        self.trusted_contexts.retain(|(sid, _), _| sid.as_deref() != event_sid);
        self.page.clear_annotate_worlds_for_session(event_sid);
      },
      "Runtime.bindingCalled" => {
        if let Ok(ev) = BindingCalledEvent::deserialize(params)
          && ev.name == ANNOTATE_BINDING
        {
          self.handle_binding_called(event_sid, ev).await;
        }
      },
      _ => {},
    }
  }

  async fn handle_binding_called(&mut self, event_sid: Option<&str>, ev: BindingCalledEvent) {
    let Ok(payload) = authenticate_binding_payload(
      &self.trusted_contexts,
      &self.nonce,
      event_sid,
      ev.execution_context_id,
      &ev.payload,
    ) else {
      tracing::warn!(
        session_id = ?event_sid,
        ctx_id = ev.execution_context_id,
        "rejected unauthenticated annotation binding call"
      );
      return;
    };

    let event_type = payload.get("type").and_then(serde_json::Value::as_str).unwrap_or("");
    let tampered = payload
      .get("tampered")
      .and_then(serde_json::Value::as_bool)
      .unwrap_or(false);

    match event_type {
      "hud_mounted" => {
        register_host_backend_node_id(&self.page, event_sid, ev.execution_context_id).await;
      },
      "pin_dropped" => {
        if let Ok(mut pin) = serde_json::from_value::<RawPinEvent>(payload) {
          pin.session_id = event_sid.map(str::to_owned);
          pin.execution_context_id = ev.execution_context_id;
          let _ = self.event_tx.send(HudEvent::PinDropped(pin));
        }
      },
      "pin_updated" => {
        if let Ok(mut update) = serde_json::from_value::<RawPinUpdate>(payload) {
          update.session_id = event_sid.map(str::to_owned);
          update.execution_context_id = ev.execution_context_id;
          let _ = self.event_tx.send(HudEvent::PinUpdated(update));
        }
      },
      "pin_deleted" => {
        if let Some(pin_id) = payload.get("pinId").and_then(serde_json::Value::as_str) {
          let _ = self.event_tx.send(HudEvent::PinDeleted {
            pin_id: pin_id.to_owned(),
            tampered,
          });
        }
      },
      "batch_submit" => {
        if let Ok(mut batch) = serde_json::from_value::<RawBatchSubmit>(payload) {
          for pin in &mut batch.pins {
            if pin.session_id.is_none() {
              pin.session_id = event_sid.map(str::to_owned);
            }
            if pin.execution_context_id == 0 {
              pin.execution_context_id = ev.execution_context_id;
            }
          }
          let _ = self.event_tx.send(HudEvent::BatchSubmitted(batch));
        }
      },
      "batch_cancel" => {
        let mode = payload
          .get("mode")
          .and_then(serde_json::Value::as_str)
          .unwrap_or("collect")
          .to_owned();
        let _ = self.event_tx.send(HudEvent::BatchCancelled { mode, tampered });
      },
      "hud_toggle" => {
        let active = payload
          .get("active")
          .and_then(serde_json::Value::as_bool)
          .unwrap_or(false);
        self.mode = if active { HudMode::Enable } else { HudMode::Idle };
        self.page.set_annotate_active(active);
        let _ = self.event_tx.send(HudEvent::HudToggled { active, tampered });
      },
      "tamper_detected" => {
        let reason = payload
          .get("reason")
          .and_then(serde_json::Value::as_str)
          .unwrap_or("unknown")
          .to_owned();
        let _ = self.event_tx.send(HudEvent::TamperDetected { reason });
      },
      _ => {},
    }
  }

  fn owns_session(&self, sid: Option<&str>) -> bool {
    if sid == self.page.primary_session_id() {
      return true;
    }
    self
      .page
      .active_renderer_pages()
      .iter()
      .any(|r| r.primary_session_id() == sid)
  }

  async fn eval_in_all_worlds(&self, expression: &str) {
    let targets: Vec<(Option<String>, i64)> = self.trusted_contexts.keys().cloned().collect();
    let transport = self.page.transport();
    let futs = targets.into_iter().map(|(sid, ctx_id)| async move {
      let _ = transport
        .send(
          sid.as_deref(),
          &Evaluate {
            expression,
            context_id: Some(ctx_id),
            return_by_value: Some(true),
            await_promise: Some(false),
            user_gesture: None,
            silent: Some(true),
          },
        )
        .await;
    });
    let _ = futures::future::join_all(futs).await;
  }

  async fn eval_in_session_worlds(&self, session_id: Option<&str>, expression: &str) {
    let targets: Vec<(Option<String>, i64)> = self
      .trusted_contexts
      .keys()
      .filter(|(sid, _)| session_id.is_none() || sid.as_deref() == session_id)
      .cloned()
      .collect();
    let transport = self.page.transport();
    let futs = targets.into_iter().map(|(sid, ctx_id)| async move {
      let _ = transport
        .send(
          sid.as_deref(),
          &Evaluate {
            expression,
            context_id: Some(ctx_id),
            return_by_value: Some(true),
            await_promise: Some(false),
            user_gesture: None,
            silent: Some(true),
          },
        )
        .await;
    });
    let _ = futures::future::join_all(futs).await;
  }

  async fn teardown(&mut self) {
    self.page.set_annotate_active(false);
    self
      .eval_in_all_worlds("globalThis.__fdAnnotateCtrl && globalThis.__fdAnnotateCtrl.destroy()")
      .await;
    self.page.clear_annotate_host_backend_ids();
    self.page.clear_annotate_worlds();

    let transport = self.page.transport();
    for (sid, script_id) in self.installed_scripts.drain(..) {
      let _ = transport
        .send(
          sid.as_deref(),
          &RemoveScriptToEvaluateOnNewDocument { identifier: &script_id },
        )
        .await;
    }
    for sid in self.installed_bindings.drain(..) {
      let _ = transport
        .send(sid.as_deref(), &RemoveBinding { name: ANNOTATE_BINDING })
        .await;
    }
    self.trusted_contexts.clear();
  }
}

/// Authenticate a `Runtime.bindingCalled` payload against BOTH our tracked
/// isolated-world execution context map AND our per-session capability nonce.
fn authenticate_binding_payload(
  trusted_contexts: &FxHashMap<(Option<String>, i64), String>,
  expected_nonce: &str,
  event_sid: Option<&str>,
  execution_context_id: i64,
  raw_payload: &str,
) -> std::result::Result<serde_json::Value, &'static str> {
  let key = (event_sid.map(str::to_owned), execution_context_id);
  if !trusted_contexts.contains_key(&key) {
    return Err("untrusted execution context");
  }
  let parsed: serde_json::Value = serde_json::from_str(raw_payload).map_err(|_| "invalid json payload")?;
  let got_nonce = parsed
    .get("nonce")
    .and_then(serde_json::Value::as_str)
    .ok_or("missing nonce")?;
  if !constant_time_eq(expected_nonce.as_bytes(), got_nonce.as_bytes()) {
    return Err("nonce mismatch");
  }
  Ok(parsed)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
  if a.len() != b.len() {
    return false;
  }
  let mut diff = 0u8;
  for (&lhs, &rhs) in a.iter().zip(b.iter()) {
    diff |= lhs ^ rhs;
  }
  diff == 0
}

/// Look up the HUD host element in `(session_id, context_id)` and register its
/// `backendNodeId` on `page` so AX tree snapshots unconditionally strip it.
async fn register_host_backend_node_id(page: &CdpPage, session_id: Option<&str>, context_id: i64) {
  let transport = page.transport();
  let eval = transport
    .send(
      session_id,
      &Evaluate {
        expression: "globalThis.__fdAnnotateCtrl ? globalThis.__fdAnnotateCtrl.getHostElement() : null",
        context_id: Some(context_id),
        return_by_value: Some(false),
        await_promise: Some(false),
        user_gesture: None,
        silent: Some(true),
      },
    )
    .await;
  let Ok(eval) = eval else {
    return;
  };
  let Some(object_id) = eval.result.object_id else {
    return;
  };

  let described = transport
    .send(
      session_id,
      &DescribeNode {
        object_id: Some(&object_id),
        ..Default::default()
      },
    )
    .await;
  let _ = transport
    .send(session_id, &ReleaseObject { object_id: &object_id })
    .await;

  if let Ok(resp) = described
    && resp.node.backend_node_id > 0
  {
    page.register_annotate_host_backend_id(resp.node.backend_node_id);
  }
}

/// Resolve a dropped pin to its CDP `backendNodeId`, piercing closed Shadow DOM
/// via `DOM.getNodeForLocation` and recursing into OOPIF renderer sessions, with
/// fallback to `globalThis.__fdAnnotateCtrl.takePinTarget(pinId)` + `DOM.describeNode`.
pub(crate) async fn resolve_pin_backend_node_id(page: &CdpPage, pin: &RawPinEvent) -> Result<Option<ResolvedPinNode>> {
  let start_page = page_for_pin_session(page, pin.session_id.as_deref());

  // Path 1: DOM.getNodeForLocation (pierces closed Shadow DOM & UA Shadow DOM).
  if pin.client_x.is_finite()
    && pin.client_y.is_finite()
    && let Some(resolved) = resolve_via_location(&start_page, pin.client_x, pin.client_y).await?
  {
    return Ok(Some(resolved));
  }

  // Path 2: Fallback via isolated-world bounded pinTargets map + DOM.describeNode.
  resolve_via_pin_target(&start_page, pin).await
}

async fn resolve_via_location(start_page: &CdpPage, x: f64, y: f64) -> Result<Option<ResolvedPinNode>> {
  let mut current_page = start_page.clone();
  let mut cur_x = x;
  let mut cur_y = y;
  let mut frame_path: Vec<String> = Vec::new();

  for _depth in 0..MAX_IFRAME_PIERCE_DEPTH {
    let xi = f64_to_i64_round(cur_x);
    let yi = f64_to_i64_round(cur_y);
    let Ok(hit) = current_page
      .send_cdp(&GetNodeForLocation {
        x: xi,
        y: yi,
        include_user_agent_shadow_dom: Some(true),
        ignore_pointer_events_none: Some(false),
      })
      .await
    else {
      return Ok(None);
    };

    if hit.backend_node_id <= 0 || start_page.is_annotate_host_backend_id(hit.backend_node_id) {
      return Ok(None);
    }

    // Check whether hit landed on an OOPIF <iframe> that owns a separate renderer session.
    if let Ok(described) = current_page
      .send_cdp(&DescribeNode {
        backend_node_id: Some(hit.backend_node_id),
        ..Default::default()
      })
      .await
      && described.node.name.eq_ignore_ascii_case("IFRAME")
      && let Some(ref child_frame_id) = described.node.frame_id
      && let Ok(Some(renderer)) = current_page.renderer_for_frame(child_frame_id).await
    {
      frame_path.push(iframe_descriptor_from_attrs(
        described.node.attributes.as_deref(),
        child_frame_id,
      ));
      if let Ok(box_model) = current_page
        .send_cdp(&GetBoxModel {
          backend_node: Some(hit.backend_node_id),
          ..Default::default()
        })
        .await
        && let (Some(&ox), Some(&oy)) = (box_model.model.content.first(), box_model.model.content.get(1))
      {
        cur_x -= ox;
        cur_y -= oy;
      }
      current_page = *renderer;
      continue;
    }

    let frame_id = (!hit.frame_id.is_empty()).then_some(hit.frame_id);
    return Ok(Some(ResolvedPinNode {
      page: current_page,
      backend_node_id: hit.backend_node_id,
      frame_id,
      frame_path,
    }));
  }

  Ok(None)
}

async fn resolve_via_pin_target(target_page: &CdpPage, pin: &RawPinEvent) -> Result<Option<ResolvedPinNode>> {
  if pin.execution_context_id == 0 {
    return Ok(None);
  }
  let pin_id_lit = serde_json::to_string(&pin.pin_id)?;
  let expr = format!("globalThis.__fdAnnotateCtrl ? globalThis.__fdAnnotateCtrl.takePinTarget({pin_id_lit}) : null");
  let eval = target_page
    .send_cdp(&Evaluate {
      expression: &expr,
      context_id: Some(pin.execution_context_id),
      return_by_value: Some(false),
      await_promise: Some(false),
      user_gesture: None,
      silent: Some(true),
    })
    .await?;

  let Some(object_id) = eval.result.object_id else {
    return Ok(None);
  };

  let described = target_page
    .send_cdp(&DescribeNode {
      object_id: Some(&object_id),
      ..Default::default()
    })
    .await;
  let _ = target_page.send_cdp(&ReleaseObject { object_id: &object_id }).await;

  let resp = described?;
  if resp.node.backend_node_id <= 0 {
    return Ok(None);
  }
  Ok(Some(ResolvedPinNode {
    page: target_page.clone(),
    backend_node_id: resp.node.backend_node_id,
    frame_id: resp.node.frame_id,
    frame_path: Vec::new(),
  }))
}

fn page_for_pin_session(main_page: &CdpPage, session_id: Option<&str>) -> CdpPage {
  if session_id.is_none() || session_id == main_page.primary_session_id() {
    return main_page.clone();
  }
  for renderer in main_page.active_renderer_pages() {
    if renderer.primary_session_id() == session_id {
      return renderer;
    }
  }
  main_page.clone()
}

fn iframe_descriptor_from_attrs(attrs: Option<&[String]>, fallback_frame_id: &str) -> String {
  if let Some(pairs) = attrs {
    let find = |key: &str| {
      pairs
        .chunks(2)
        .find(|pair| pair.first().map(String::as_str) == Some(key))
        .and_then(|pair| pair.get(1).map(String::as_str))
        .filter(|v| !v.is_empty())
    };
    if let Some(id) = find("id") {
      return format!("iframe#{id}");
    }
    if let Some(name) = find("name") {
      return format!("iframe[name={name:?}]");
    }
    if let Some(src) = find("src") {
      return format!("iframe[src={src:?}]");
    }
  }
  format!("iframe[data-frame-id={fallback_frame_id:?}]")
}

async fn collect_session_frame_ids(target_page: &CdpPage) -> Vec<String> {
  let mut ids = vec![target_page.main_frame_id_or_target().to_owned()];
  if let Ok(frames) = target_page.get_frame_tree().await {
    for f in frames {
      if !f.frame_id.is_empty() && !ids.contains(&f.frame_id) {
        ids.push(f.frame_id);
      }
    }
  }
  ids
}

fn build_bootstrap_script(tag_name: &str, nonce: &str, mode: HudMode, prompt: Option<&str>) -> Result<String> {
  let config_json = serde_json::to_string(&serde_json::json!({
    "tagName": tag_name,
    "nonce": nonce,
    "mode": mode.as_str(),
    "prompt": prompt,
  }))?;
  let mut script = String::with_capacity(config_json.len() + ANNOTATE_HUD_JS.len() + 64);
  script.push_str("globalThis.__fdAnnotateConfig=");
  script.push_str(&config_json);
  script.push_str(";\n");
  script.push_str(ANNOTATE_HUD_JS);
  Ok(script)
}

fn generate_random_hex(byte_len: usize) -> Result<String> {
  let rng = SystemRandom::new();
  let mut bytes = vec![0u8; byte_len];
  rng
    .fill(&mut bytes)
    .map_err(|_| FerriError::backend("failed to generate cryptographic random bytes for annotation session"))?;
  let mut out = String::with_capacity(byte_len * 2);
  for b in bytes {
    let _ = write!(out, "{b:02x}");
  }
  Ok(out)
}

/// Generate a randomized custom-element tag name `x-fd-<12-hex>`.
pub(crate) fn generate_tag_name() -> Result<String> {
  let hex = generate_random_hex(6)?;
  Ok(format!("x-fd-{hex}"))
}

/// Generate a 128-bit hex capability nonce (`<32-hex>`).
pub(crate) fn generate_nonce() -> Result<String> {
  generate_random_hex(16)
}

#[expect(
  clippy::cast_possible_truncation,
  reason = "viewport CSS coordinates are clamped to i32 range before truncating to i64"
)]
fn f64_to_i64_round(v: f64) -> i64 {
  let clamped = v.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX));
  clamped as i64
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn tag_name_and_nonce_have_expected_format() {
    let tag1 = generate_tag_name().expect("tag1");
    let tag2 = generate_tag_name().expect("tag2");
    assert!(tag1.starts_with("x-fd-"));
    assert_eq!(tag1.len(), 5 + 12);
    assert_ne!(tag1, tag2);

    let nonce1 = generate_nonce().expect("nonce1");
    let nonce2 = generate_nonce().expect("nonce2");
    assert_eq!(nonce1.len(), 32);
    assert!(nonce1.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(nonce1, nonce2);
  }

  #[test]
  fn collect_drop_guard_sends_deactivate_on_drop_and_skips_when_disarmed() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    {
      let _guard = CollectDropGuard::new(tx.clone());
    }
    assert!(matches!(rx.try_recv(), Ok(HudCmd::Deactivate)));

    {
      let mut guard = CollectDropGuard::new(tx);
      guard.disarm();
    }
    assert!(rx.try_recv().is_err());
  }

  #[test]
  fn authenticate_binding_requires_both_trusted_context_and_nonce() {
    let mut trusted = FxHashMap::default();
    trusted.insert((Some("sid-1".to_owned()), 7), "frame-1".to_owned());

    let valid_payload = r#"{"nonce":"abcd1234","type":"pin_dropped"}"#;
    assert!(authenticate_binding_payload(&trusted, "abcd1234", Some("sid-1"), 7, valid_payload).is_ok());

    // Wrong execution context ID (e.g., Main World spoof attempt).
    assert!(authenticate_binding_payload(&trusted, "abcd1234", Some("sid-1"), 99, valid_payload).is_err());

    // Wrong session ID.
    assert!(authenticate_binding_payload(&trusted, "abcd1234", Some("sid-2"), 7, valid_payload).is_err());

    // Wrong nonce.
    let bad_nonce = r#"{"nonce":"deadbeef","type":"pin_dropped"}"#;
    assert!(authenticate_binding_payload(&trusted, "abcd1234", Some("sid-1"), 7, bad_nonce).is_err());
  }

  #[test]
  fn bootstrap_script_embeds_config_and_hud_bundle() {
    let script = build_bootstrap_script("x-fd-0123456789ab", "00112233", HudMode::Collect, Some("Check spacing"))
      .expect("bootstrap");
    assert!(script.starts_with("globalThis.__fdAnnotateConfig="));
    assert!(script.contains("\"tagName\":\"x-fd-0123456789ab\""));
    assert!(script.contains("\"nonce\":\"00112233\""));
    assert!(script.contains("\"mode\":\"collect\""));
    assert!(script.contains("Check spacing"));
    assert_ne!(ANNOTATE_HUD_JS, "");
  }
}
