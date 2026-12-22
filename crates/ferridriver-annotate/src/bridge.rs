//! Isolated-world closed-shadow HUD bridge, capability authentication,
//! OOPIF injection, DOM node resolution, and RAII session lifecycle.

use std::fmt::Write as _;
use std::sync::Arc;

use aws_lc_rs::rand::{SecureRandom as _, SystemRandom};
use ferridriver_cdp_proto::dom::DescribeNode;
use ferridriver_cdp_proto::page::{
  AddScriptToEvaluateOnNewDocument, CreateIsolatedWorld, RemoveScriptToEvaluateOnNewDocument,
};
use ferridriver_cdp_proto::runtime::{
  AddBinding, BindingCalledEvent, Evaluate, ExecutionContextCreatedEvent, ExecutionContextDestroyedEvent,
  ReleaseObject, RemoveBinding,
};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use super::location::{ResolvedPinNode, frame_chain, page_for_pin_session, resolve_via_location};
use super::types::{
  AnnotateSupport, AnnotationIntent, AnnotationKind, PinEdit, SentBatchView, SetupStep, StagedPinView, ViewportRect,
};
use ferridriver::backend::AnyPage;
use ferridriver::backend::cdp::CdpPage;
use ferridriver::error::{FerriError, Result};
use ferridriver::extension::PageOverlay;

use super::overlay::HudOverlay;

/// Isolated-world CDP binding name used by the HUD to emit authenticated events.
pub(crate) const ANNOTATE_BINDING: &str = "__fd_annotate_emit__";

/// Standalone minified isolated-world HUD bundle (`dist/annotate-hud.min.js`).
pub(crate) const ANNOTATE_HUD_JS: &str = include_str!("injected/dist/annotate-hud.min.js");

/// How often the controller looks for iframe renderers that appeared after it started.
const RENDERER_POLL: std::time::Duration = std::time::Duration::from_millis(500);

/// Tool a freshly mounted HUD starts with.
const DEFAULT_TOOL: &str = "element";

const SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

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
  /// Mode B: persistent background annotation HUD ("Send to Agent", `Alt+Shift+A`).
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
  /// Scroll position of the frame when `rect` was measured.
  #[serde(default)]
  pub scroll_x: f64,
  #[serde(default)]
  pub scroll_y: f64,
  /// Document the pin was dropped on. Only the top frame reports it.
  #[serde(default)]
  pub page_url: Option<String>,
  /// How many further elements the note is about. The HUD holds references to them.
  #[serde(default)]
  pub related_count: usize,
  #[serde(default)]
  pub strokes: Vec<Vec<(f64, f64)>>,
  /// CDP session ID that originated this pin (for OOPIF resolution).
  #[serde(skip)]
  pub session_id: Option<String>,
  /// Authenticated isolated-world execution context ID that originated this pin.
  #[serde(skip)]
  pub execution_context_id: i64,
  /// Frame whose HUD dropped this pin. Its coordinates are relative to that frame.
  #[serde(skip)]
  pub frame_id: Option<String>,
}

/// Note, intent, or live-edit change emitted by the HUD. Picking another element re-emits
/// the pin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawPinUpdate {
  pub pin_id: String,
  #[serde(default)]
  pub intent: AnnotationIntent,
  #[serde(default)]
  pub note: String,
  #[serde(default)]
  pub edits: Vec<PinEdit>,
  #[serde(default)]
  pub tampered: bool,
}

/// Submitted batch payload emitted when the user clicks "Send to Agent".
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawBatchSubmit {
  #[serde(default)]
  pub pins: Vec<RawPinEvent>,
  #[serde(default)]
  pub tampered: bool,
}

/// A person's message about a sent pin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawReply {
  pub batch_id: String,
  pub pin_id: String,
  pub text: String,
}

/// Authenticated event delivered from [`AnnotateController`] to the orchestrator.
#[derive(Debug, Clone)]
pub(crate) enum HudEvent {
  /// A pin was dropped, or an existing pin was moved to another element.
  PinDropped(Box<RawPinEvent>),
  PinUpdated(RawPinUpdate),
  PinDeleted {
    pin_id: String,
  },
  BatchSubmitted(RawBatchSubmit),
  BatchCancelled,
  HudToggled {
    active: bool,
  },
  FreezeToggled {
    frozen: bool,
  },
  /// A HUD of another process took over this page.
  Suspended,
  /// The person wrote about a pin sent earlier.
  Replied(RawReply),
  TamperDetected {
    reason: String,
  },
}

/// Commands sent from [`AnnotateHudHandle`] to [`AnnotateController`].
#[derive(Debug)]
pub(crate) enum HudCmd {
  SetMode { mode: HudMode, prompt: Option<String> },
  ShowToast { message: String },
  SetAgentStatus(serde_json::Value),
  Sync(serde_json::Value),
  Shutdown,
}

/// Cloneable handle to a running detached [`AnnotateController`] for a page.
///
/// Holds no page: it is stored in the page's own shared state.
#[derive(Clone)]
pub(crate) struct AnnotateHudHandle {
  cmd_tx: mpsc::UnboundedSender<HudCmd>,
}

impl AnnotateHudHandle {
  /// Whether the controller still runs. It stops with its page.
  #[must_use]
  pub(crate) fn is_alive(&self) -> bool {
    !self.cmd_tx.is_closed()
  }

  /// Switch the HUD mode in every frame. `None` clears the prompt banner.
  pub(crate) fn set_mode(&self, mode: HudMode, prompt: Option<String>) {
    let _ = self.cmd_tx.send(HudCmd::SetMode { mode, prompt });
  }

  /// Display a brief toast message in the top-frame HUD.
  pub(crate) fn show_toast(&self, message: impl Into<String>) {
    let _ = self.cmd_tx.send(HudCmd::ShowToast {
      message: message.into(),
    });
  }

  /// Push an agent lifecycle status update (`sent`, `working`, `verified`,
  /// `regressed`, `error`) to the HUD.
  pub(crate) fn set_agent_status(&self, payload: serde_json::Value) {
    let _ = self.cmd_tx.send(HudCmd::SetAgentStatus(payload));
  }

  /// Give every frame's HUD the state of the whole page: staged pins, so numbers agree and
  /// the dock counts pins dropped elsewhere, and sent ones with what became of them.
  pub(crate) fn sync(&self, staged: &[StagedPinView], sent: &[SentBatchView], frozen: bool) {
    let _ = self.cmd_tx.send(HudCmd::Sync(
      serde_json::json!({ "staged": staged, "sent": sent, "frozen": frozen }),
    ));
  }

  /// Fully tear down the HUD, remove init scripts and bindings, and stop the controller.
  /// Returns once that is done: a HUD mounted before then would lose its binding to it.
  pub(crate) async fn shutdown(&self) {
    if self.cmd_tx.send(HudCmd::Shutdown).is_ok()
      && tokio::time::timeout(SHUTDOWN_TIMEOUT, self.cmd_tx.closed())
        .await
        .is_err()
    {
      tracing::warn!("annotation HUD did not shut down in time");
    }
  }
}

/// Detached per-page controller managing isolated-world HUD injection,
/// capability authentication, AX-tree host registration, and clean teardown.
pub(crate) struct AnnotateController {
  page: CdpPage,
  tag_name: Arc<str>,
  nonce: Arc<str>,
  /// Isolated world of this HUD alone. Worlds are shared by name between all clients of a
  /// browser, and a second process mounting a HUD must not take over the first one's.
  world: String,
  mode: HudMode,
  prompt: Option<String>,
  /// Mode and prompt the init scripts carry.
  bootstrapped: (HudMode, Option<String>),
  /// When this HUD was started. The newer of two on one page takes the input.
  since: u64,
  /// Tool selected in the dock, applied to every frame.
  tool: String,
  overlay: Arc<HudOverlay>,
  /// Last page state, replayed to a document that mounts later.
  state: Option<serde_json::Value>,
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

    let overlay = Arc::new(HudOverlay::new(Arc::clone(page.transport())));
    let mut controller = Self {
      page: page.clone(),
      overlay: Arc::clone(&overlay),
      tag_name: Arc::clone(&tag_name),
      nonce: Arc::clone(&nonce),
      world: format!("ferridriver:annotate:{tag_name}"),
      mode: initial_mode,
      bootstrapped: (initial_mode, prompt.clone()),
      prompt,
      since: super::now_ms(),
      tool: DEFAULT_TOOL.to_owned(),
      state: None,
      trusted_contexts: FxHashMap::default(),
      installed_scripts: Vec::new(),
      installed_bindings: Vec::new(),
      event_tx,
      cmd_rx,
      cdp_rx,
    };

    controller.install_all_targets().await?;
    overlay.set_active(initial_mode.is_active());
    page.shared.extensions().set_overlay(overlay);

    let task = tokio::spawn(async move {
      controller.run_loop().await;
    });
    page.abort_task_on_close(task.abort_handle());

    Ok((AnnotateHudHandle { cmd_tx }, event_rx))
  }

  fn bootstrap(&self) -> Result<String> {
    let (mode, ref prompt) = self.bootstrapped;
    build_bootstrap_script(&BootstrapConfig {
      tag_name: &self.tag_name,
      nonce: &self.nonce,
      mode: mode.as_str(),
      prompt: prompt.as_deref(),
      show_hint: !hint_marker().is_some_and(|path| path.exists()),
      since: self.since,
    })
  }

  /// Install the HUD on out-of-process iframes that appeared since the last look.
  async fn install_new_renderers(&mut self) {
    for renderer in self.page.active_renderer_pages() {
      let sid = renderer.primary_session_id().map(str::to_owned);
      if self.installed_bindings.contains(&sid) {
        continue;
      }
      let installed = match self.bootstrap() {
        Ok(bootstrap) => self.install_on_page(&renderer, &bootstrap).await,
        Err(err) => Err(err),
      };
      if let Err(err) = installed {
        tracing::debug!(%err, "annotation HUD install on new iframe renderer failed");
        // One attempt per renderer: a dying one must not be retried every tick.
        if !self.installed_bindings.contains(&sid) {
          self.installed_bindings.push(sid);
        }
      }
    }
  }

  async fn install_all_targets(&mut self) -> Result<()> {
    let bootstrap = self.bootstrap()?;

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
        execution_context_name: Some(&self.world),
      })
      .await?;
    self.installed_bindings.push(sid.clone());

    let added = target_page
      .send_cdp(&AddScriptToEvaluateOnNewDocument {
        source: bootstrap,
        world_name: Some(&self.world),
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
          world_name: Some(&self.world),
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
      self.overlay.register_world(sid.as_deref(), &fid, ctx_id);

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
      register_host_backend_node_id(&self.page, &self.overlay, sid.as_deref(), ctx_id).await;
    }

    Ok(())
  }

  async fn run_loop(mut self) {
    let mut renderer_poll = tokio::time::interval(RENDERER_POLL);
    renderer_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
      tokio::select! {
        _ = renderer_poll.tick() => self.install_new_renderers().await,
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
            self.overlay.set_active(false);
            break;
          };
          self.handle_cdp_event(&event).await;
        }
      }
    }
  }

  async fn handle_cmd(&mut self, cmd: HudCmd) -> bool {
    match cmd {
      HudCmd::SetMode { mode, prompt } => {
        self.mode = mode;
        self.prompt = prompt;
        self.overlay.set_active(mode.is_active());
        self.eval_in_all_worlds(&self.set_mode_expr()).await;
      },
      HudCmd::ShowToast { message } => {
        self
          .eval_in_all_worlds(&ctrl_call("showToast", &[message.into()]))
          .await;
      },
      HudCmd::SetAgentStatus(payload) => {
        self
          .eval_in_all_worlds(&ctrl_call("setAgentStatus", std::slice::from_ref(&payload)))
          .await;
      },
      HudCmd::Sync(payload) => {
        self
          .eval_in_all_worlds(&ctrl_call("sync", std::slice::from_ref(&payload)))
          .await;
        self.state = Some(payload);
      },
      HudCmd::Shutdown => {
        self.teardown().await;
        return true;
      },
    }
    false
  }

  fn set_mode_expr(&self) -> String {
    ctrl_call(
      "setMode",
      &[
        self.mode.as_str().into(),
        self.prompt.clone().unwrap_or_default().into(),
      ],
    )
  }

  /// Bring a freshly mounted document to the state the rest of the page is in. Only
  /// differences are sent: the person may be using the HUD before this arrives.
  async fn restore_mounted(&self, session_id: Option<&str>, context_id: i64) {
    let mut calls = Vec::new();
    if (self.mode, &self.prompt) != (self.bootstrapped.0, &self.bootstrapped.1) {
      calls.push(self.set_mode_expr());
    }
    if self.tool != DEFAULT_TOOL {
      calls.push(ctrl_call("setTool", &[self.tool.as_str().into()]));
    }
    if let Some(ref state) = self.state {
      calls.push(ctrl_call("sync", std::slice::from_ref(state)));
    }
    if !calls.is_empty() {
      self
        .eval_in_contexts(vec![(session_id.map(str::to_owned), context_id)], &calls.join(";\n"))
        .await;
    }
  }

  fn contexts_except(&self, session_id: Option<&str>, context_id: i64) -> Vec<(Option<String>, i64)> {
    self
      .trusted_contexts
      .keys()
      .filter(|(sid, ctx)| !(sid.as_deref() == session_id && *ctx == context_id))
      .cloned()
      .collect()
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
          && ev.context.name == self.world
        {
          let frame_id = ev.context.aux_data.and_then(|aux| aux.frame_id).unwrap_or_default();
          self
            .trusted_contexts
            .insert((event_sid.map(str::to_owned), ev.context.id), frame_id.clone());
          self.overlay.register_world(event_sid, &frame_id, ev.context.id);
        }
      },
      "Runtime.executionContextDestroyed" => {
        if let Ok(ev) = ExecutionContextDestroyedEvent::deserialize(params) {
          self
            .trusted_contexts
            .remove(&(event_sid.map(str::to_owned), ev.execution_context_id));
          self.overlay.forget_context(event_sid, ev.execution_context_id);
        }
      },
      "Runtime.executionContextsCleared" => {
        self.trusted_contexts.retain(|(sid, _), _| sid.as_deref() != event_sid);
        self.overlay.clear_worlds_of_session(event_sid);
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
      // Another client's HUD on this page calls a binding of the same name.
      tracing::debug!(
        session_id = ?event_sid,
        ctx_id = ev.execution_context_id,
        "rejected unauthenticated annotation binding call"
      );
      return;
    };

    let event_type = payload
      .get("type")
      .and_then(serde_json::Value::as_str)
      .unwrap_or("")
      .to_owned();
    let ctx_id = ev.execution_context_id;
    let frame_id = self
      .trusted_contexts
      .get(&(event_sid.map(str::to_owned), ctx_id))
      .cloned()
      .filter(|id| !id.is_empty());

    match event_type.as_str() {
      "hud_mounted" => {
        register_host_backend_node_id(&self.page, &self.overlay, event_sid, ctx_id).await;
        self.restore_mounted(event_sid, ctx_id).await;
      },
      "pin_dropped" => {
        if let Some(mut pin) = decode_payload::<RawPinEvent>(&event_type, payload) {
          pin.session_id = event_sid.map(str::to_owned);
          pin.execution_context_id = ctx_id;
          pin.frame_id = frame_id;
          let _ = self.event_tx.send(HudEvent::PinDropped(Box::new(pin)));
        }
      },
      "pin_updated" => {
        if let Some(update) = decode_payload::<RawPinUpdate>(&event_type, payload) {
          let _ = self.event_tx.send(HudEvent::PinUpdated(update));
        }
      },
      "pin_deleted" => {
        if let Some(pin_id) = payload.get("pinId").and_then(serde_json::Value::as_str) {
          let _ = self.event_tx.send(HudEvent::PinDeleted {
            pin_id: pin_id.to_owned(),
          });
        }
      },
      "batch_submit" => {
        if let Some(mut batch) = decode_payload::<RawBatchSubmit>(&event_type, payload) {
          for pin in &mut batch.pins {
            pin.session_id = event_sid.map(str::to_owned);
            pin.execution_context_id = ctx_id;
            pin.frame_id.clone_from(&frame_id);
          }
          let _ = self.event_tx.send(HudEvent::BatchSubmitted(batch));
        }
      },
      "batch_cancel" => {
        let _ = self.event_tx.send(HudEvent::BatchCancelled);
      },
      _ => self.handle_dock_event(event_sid, ctx_id, &event_type, payload).await,
    }
  }

  /// Events about the dock itself rather than an unsent pin.
  async fn handle_dock_event(
    &mut self,
    event_sid: Option<&str>,
    ctx_id: i64,
    event_type: &str,
    payload: serde_json::Value,
  ) {
    match event_type {
      "hud_toggle" => {
        let active = payload
          .get("active")
          .and_then(serde_json::Value::as_bool)
          .unwrap_or(false);
        self.mode = if active { HudMode::Enable } else { HudMode::Idle };
        self.overlay.set_active(active);
        self
          .eval_in_contexts(self.contexts_except(event_sid, ctx_id), &self.set_mode_expr())
          .await;
        let _ = self.event_tx.send(HudEvent::HudToggled { active });
      },
      "hint_seen" => {
        if let Some(marker) = hint_marker() {
          let written = marker
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&marker, []));
          if let Err(err) = written {
            tracing::debug!(%err, "cannot remember that the annotation hint was seen");
          }
        }
      },
      "freeze_toggle" => {
        let frozen = payload
          .get("frozen")
          .and_then(serde_json::Value::as_bool)
          .unwrap_or(false);
        let _ = self.event_tx.send(HudEvent::FreezeToggled { frozen });
      },
      "hud_suspended" => {
        let _ = self.event_tx.send(HudEvent::Suspended);
      },
      "reply" => {
        if let Some(reply) = decode_payload::<RawReply>(event_type, payload) {
          let _ = self.event_tx.send(HudEvent::Replied(reply));
        }
      },
      "tool_changed" => {
        if let Some(tool) = payload.get("tool").and_then(serde_json::Value::as_str) {
          tool.clone_into(&mut self.tool);
          self
            .eval_in_contexts(
              self.contexts_except(event_sid, ctx_id),
              &ctrl_call("setTool", &[tool.into()]),
            )
            .await;
        }
      },
      "tamper_detected" => {
        let reason = payload
          .get("reason")
          .and_then(serde_json::Value::as_str)
          .unwrap_or("unknown")
          .to_owned();
        let _ = self.event_tx.send(HudEvent::TamperDetected { reason });
      },
      other => tracing::debug!(event = %other, "ignoring unknown annotation HUD event"),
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
    self
      .eval_in_contexts(self.trusted_contexts.keys().cloned().collect(), expression)
      .await;
  }

  async fn eval_in_contexts(&self, targets: Vec<(Option<String>, i64)>, expression: &str) {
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
    futures::future::join_all(futs).await;
  }

  async fn teardown(&mut self) {
    self.overlay.set_active(false);
    self
      .eval_in_all_worlds("globalThis.__fdAnnotateCtrl && globalThis.__fdAnnotateCtrl.destroy()")
      .await;
    let overlay: Arc<dyn PageOverlay> = Arc::clone(&self.overlay) as Arc<dyn PageOverlay>;
    self.page.shared.extensions().remove_overlay(&overlay);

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
async fn register_host_backend_node_id(
  page: &CdpPage,
  overlay: &HudOverlay,
  session_id: Option<&str>,
  context_id: i64,
) {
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
    overlay.register_host(resp.node.backend_node_id);
  }
}

/// Resolve a dropped pin to the element the human picked.
///
/// The HUD holds a reference to it, which stays right after the person walked to a
/// parent, scrolled, or the note composer covered the point. Hit testing only refines
/// that when the HUD could not see past a closed shadow root.
pub(crate) async fn resolve_pin_backend_node_id(page: &CdpPage, pin: &RawPinEvent) -> Result<Option<PickedNode>> {
  let start_page = page_for_pin_session(page, pin.session_id.as_deref());
  let picked = resolve_via_pin_target(page, &start_page, pin, 0).await?;

  let hit_test = match &picked {
    None => true,
    Some(PickedNode { closed_shadow, .. }) => *closed_shadow,
  };
  // Hit testing takes top-document coordinates; a child frame reports its own.
  if hit_test
    && pin.is_top_frame
    && pin.client_x.is_finite()
    && pin.client_y.is_finite()
    && let Some(resolved) = resolve_via_location(&start_page, pin.client_x, pin.client_y).await?
  {
    return Ok(Some(PickedNode {
      node: resolved,
      closed_shadow: false,
      rect_offset: (0.0, 0.0),
    }));
  }
  Ok(picked)
}

/// Resolve the further elements a pin is about, in the order they were picked.
pub(crate) async fn resolve_related_nodes(page: &CdpPage, pin: &RawPinEvent) -> Vec<ResolvedPinNode> {
  let start_page = page_for_pin_session(page, pin.session_id.as_deref());
  let mut nodes = Vec::new();
  for index in 1..=pin.related_count.min(super::hub::MAX_RELATED) {
    match resolve_via_pin_target(page, &start_page, pin, index).await {
      Ok(Some(picked)) => nodes.push(picked.node),
      Ok(None) => {},
      Err(err) => tracing::debug!(%err, pin_id = %pin.pin_id, index, "related element did not resolve"),
    }
  }
  nodes
}

pub(crate) struct PickedNode {
  pub node: ResolvedPinNode,
  closed_shadow: bool,
  /// Position of the pin's frame in the page's viewport, which its rect is relative to.
  pub rect_offset: (f64, f64),
}

async fn resolve_via_pin_target(
  main_page: &CdpPage,
  target_page: &CdpPage,
  pin: &RawPinEvent,
  index: usize,
) -> Result<Option<PickedNode>> {
  if pin.execution_context_id == 0 {
    return Ok(None);
  }
  let expr = ctrl_call("takePinTarget", &[pin.pin_id.as_str().into(), index.into()]);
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

  let node = described?.node;
  if node.backend_node_id <= 0 {
    return Ok(None);
  }
  let chain = match pin.frame_id.as_deref() {
    Some(frame_id) if !pin.is_top_frame => frame_chain(main_page, frame_id).await,
    _ => None,
  };
  let (frame_path, rect_offset, frame_offset) = chain.map_or((Vec::new(), (0.0, 0.0), (0.0, 0.0)), |chain| {
    (chain.path, chain.offset, chain.session_offset)
  });
  Ok(Some(PickedNode {
    rect_offset,
    closed_shadow: node
      .shadow_roots
      .iter()
      .any(|root| root.shadow_root_type.as_deref() == Some("closed")),
    node: ResolvedPinNode {
      page: target_page.clone(),
      backend_node_id: node.backend_node_id,
      frame_id: pin.frame_id.clone(),
      frame_path,
      frame_offset,
    },
  }))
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

/// Build a call on the frame's HUD controller, a no-op where none is mounted.
fn ctrl_call(method: &str, args: &[serde_json::Value]) -> String {
  let args = args.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
  format!("globalThis.__fdAnnotateCtrl ? globalThis.__fdAnnotateCtrl.{method}({args}) : null")
}

fn decode_payload<T: serde::de::DeserializeOwned>(event_type: &str, payload: serde_json::Value) -> Option<T> {
  serde_json::from_value(payload)
    .map_err(|err| tracing::warn!(%err, event = %event_type, "malformed annotation HUD event"))
    .ok()
}

/// What a mounting HUD is told.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BootstrapConfig<'a> {
  tag_name: &'a str,
  nonce: &'a str,
  mode: &'a str,
  prompt: Option<&'a str>,
  show_hint: bool,
  since: u64,
}

/// File whose presence says that somebody has used the HUD on this machine.
fn hint_marker() -> Option<std::path::PathBuf> {
  Some(dirs::cache_dir()?.join("ferridriver").join("annotate-hint-seen"))
}

fn build_bootstrap_script(config: &BootstrapConfig<'_>) -> Result<String> {
  let config_json = serde_json::to_string(config)?;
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
    let script = build_bootstrap_script(&BootstrapConfig {
      tag_name: "x-fd-0123456789ab",
      nonce: "00112233",
      mode: HudMode::Collect.as_str(),
      prompt: Some("Check spacing"),
      show_hint: false,
      since: 1,
    })
    .expect("bootstrap");
    assert!(script.starts_with("globalThis.__fdAnnotateConfig="));
    assert!(script.contains("\"tagName\":\"x-fd-0123456789ab\""));
    assert!(script.contains("\"nonce\":\"00112233\""));
    assert!(script.contains("\"mode\":\"collect\""));
    assert!(script.contains("Check spacing"));
    assert_ne!(ANNOTATE_HUD_JS, "");
    assert!(ANNOTATE_HUD_JS.contains("setAgentStatus"));
  }

  #[test]
  fn ctrl_call_quotes_page_text() {
    let call = ctrl_call("showToast", &["say \"over\"\n".into()]);
    assert!(call.contains(r#"showToast("say \"over\"\n")"#), "{call}");
  }
}
