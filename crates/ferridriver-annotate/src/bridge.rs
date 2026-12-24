//! The in-page HUD: mounting it in the page's private world, and what it says.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use aws_lc_rs::rand::{SecureRandom as _, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use ferridriver::backend::AnyPage;
use ferridriver::error::{FerriError, Result};
use ferridriver::extension::PageOverlay;
use ferridriver::page::Page;
use ferridriver::private_world::{PrivateMessage, PrivateNode, PrivateWorld};

use super::flow::FlowEdit;
use super::location::PinNode;
use super::overlay::HudOverlay;
use super::types::{
  AnnotateSupport, AnnotationIntent, AnnotationKind, FlowRequest, PinEdit, SentBatchView, StagedPinView, ViewportRect,
};

/// Standalone minified in-page HUD bundle (`dist/annotate-hud.min.js`).
pub(crate) const ANNOTATE_HUD_JS: &str = include_str!("injected/dist/annotate-hud.min.js");

/// Channel of the private world the HUD speaks on.
const CHANNEL: &str = "annotate";

/// How often the controller looks whether its page is still there.
const LIVENESS: Duration = Duration::from_millis(500);

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

impl AnnotateSupport {
  /// Whether `page` can be annotated.
  #[must_use]
  pub fn for_page(page: &AnyPage) -> Self {
    if page
      .as_cdp()
      .is_some_and(ferridriver::backend::cdp::CdpPage::is_lightpanda)
    {
      return Self::Unsupported;
    }
    Self::Full
  }
}

/// Active mode of the annotation HUD.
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

/// Raw capture-on-drop pin payload emitted by the in-page HUD.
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
  /// The person's changes to a recorded flow.
  #[serde(default)]
  pub flow: Option<FlowEdit>,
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
  Flow(FlowRequest),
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
  pub(crate) fn sync(&self, staged: &[StagedPinView], sent: &[SentBatchView], frozen: bool, recording: Option<usize>) {
    let _ = self.cmd_tx.send(HudCmd::Sync(
      serde_json::json!({ "staged": staged, "sent": sent, "frozen": frozen, "recording": recording }),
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

/// Runs the HUD of one page: mounts it in every document, hears what the person does, and keeps
/// the HUDs of all frames in the same state.
struct Controller {
  world: PrivateWorld,
  page: Arc<Page>,
  hud: HudBootstrap,
  script: u64,
  overlay: Arc<HudOverlay>,
  mode: HudMode,
  prompt: Option<String>,
  /// Tool selected in the dock, applied to every frame.
  tool: Option<String>,
  /// Last page state, replayed to a document that mounts later.
  state: Option<serde_json::Value>,
  event_tx: mpsc::UnboundedSender<HudEvent>,
}

/// Mount the HUD on `page`.
///
/// # Errors
///
/// Returns the error of a page that takes no scripts.
pub(crate) async fn start_hud(
  page: &Arc<Page>,
  mode: HudMode,
  prompt: Option<String>,
) -> Result<(AnnotateHudHandle, mpsc::UnboundedReceiver<HudEvent>)> {
  let world = PrivateWorld::of(page).await?;
  let hud = HudBootstrap::new(mode, prompt.clone())?;
  let messages = world.listen(CHANNEL);
  let script = world.install(&hud.script()?).await?;
  let mounted = world.evaluate(None, "typeof globalThis.__fdAnnotateCtrl").await?;
  if mounted.as_ref().and_then(serde_json::Value::as_str) != Some("object") {
    return Err(FerriError::backend("the page did not take the annotation HUD"));
  }
  let overlay = Arc::new(HudOverlay::new(page));
  overlay.set_active(mode.is_active());
  page
    .extensions()
    .set_overlay(Arc::clone(&overlay) as Arc<dyn PageOverlay>);

  let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
  let (event_tx, event_rx) = mpsc::unbounded_channel();
  let controller = Controller {
    world,
    page: Arc::clone(page),
    hud,
    script,
    overlay,
    mode,
    prompt,
    tool: None,
    state: None,
    event_tx,
  };
  tokio::spawn(controller.run(cmd_rx, messages));
  Ok((AnnotateHudHandle { cmd_tx }, event_rx))
}

impl Controller {
  async fn run(
    mut self,
    mut commands: mpsc::UnboundedReceiver<HudCmd>,
    mut messages: mpsc::UnboundedReceiver<PrivateMessage>,
  ) {
    let mut liveness = tokio::time::interval(LIVENESS);
    liveness.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
      tokio::select! {
        command = commands.recv() => match command {
          None | Some(HudCmd::Shutdown) => {
            self.teardown().await;
            break;
          },
          Some(command) => self.obey(command).await,
        },
        message = messages.recv() => match message {
          Some(message) => self.hear(&message).await,
          // A HUD mounted later took over.
          None => break,
        },
        _ = liveness.tick() => if self.page.is_closed() {
          break;
        },
      }
    }
    let overlay: Arc<dyn PageOverlay> = self.overlay;
    self.page.extensions().remove_overlay(&overlay);
  }

  async fn call(&self, method: &str, args: &[serde_json::Value], except: Option<&str>) {
    self.world.evaluate_everywhere(&ctrl_call(method, args), except).await;
  }

  async fn show_mode(&self, except: Option<&str>) {
    self.call("setMode", &self.mode_args(), except).await;
  }

  fn mode_args(&self) -> [serde_json::Value; 2] {
    [
      self.mode.as_str().into(),
      self.prompt.clone().unwrap_or_default().into(),
    ]
  }

  async fn obey(&mut self, command: HudCmd) {
    match command {
      HudCmd::SetMode { mode, prompt } => {
        self.mode = mode;
        self.prompt = prompt;
        self.overlay.set_active(mode.is_active());
        self.show_mode(None).await;
      },
      HudCmd::ShowToast { message } => self.call("showToast", &[message.into()], None).await,
      HudCmd::SetAgentStatus(status) => self.call("setAgentStatus", &[status], None).await,
      HudCmd::Sync(state) => {
        self.call("sync", std::slice::from_ref(&state), None).await;
        self.state = Some(state);
      },
      HudCmd::Shutdown => {},
    }
  }

  async fn hear(&mut self, message: &PrivateMessage) {
    let (event, dock) = match read_hud_event(&message.text, self.hud.nonce(), &message.frame) {
      Ok(heard) => heard,
      Err(reason) => {
        tracing::debug!(reason, "rejected an annotation message");
        return;
      },
    };
    if let Some(event) = event {
      let _ = self.event_tx.send(event);
    }
    let from = Some(message.frame.as_str());
    match dock {
      Some(DockEvent::Mounted) => self.restore(&message.frame).await,
      Some(DockEvent::Toggled { active }) => {
        self.mode = if active { HudMode::Enable } else { HudMode::Idle };
        self.overlay.set_active(active);
        self.show_mode(from).await;
        let _ = self.event_tx.send(HudEvent::HudToggled { active });
      },
      Some(DockEvent::ToolChanged(tool)) => {
        self.call("setTool", &[tool.as_str().into()], from).await;
        self.tool = Some(tool);
      },
      Some(DockEvent::HintSeen) => remember_hint_seen(),
      None => {},
    }
  }

  /// Bring a freshly mounted document to the state the rest of the page is in. Only differences
  /// are sent: the person may be using the HUD before this arrives.
  async fn restore(&self, frame: &str) {
    self.overlay.host_mounted(&self.world, frame).await;
    let mut calls = Vec::new();
    if (self.mode, self.prompt.as_deref()) != (self.hud.mode(), self.hud.prompt()) {
      calls.push(ctrl_call("setMode", &self.mode_args()));
    }
    if let Some(ref tool) = self.tool {
      calls.push(ctrl_call("setTool", &[tool.as_str().into()]));
    }
    if let Some(ref state) = self.state {
      calls.push(ctrl_call("sync", std::slice::from_ref(state)));
    }
    if !calls.is_empty()
      && let Err(error) = self.world.evaluate(Some(frame), &calls.join(";\n")).await
    {
      tracing::debug!(%error, "a new document did not take the annotation state");
    }
  }

  async fn teardown(&self) {
    self.overlay.set_active(false);
    self.world.uninstall(self.script).await;
    self.call("destroy", &[], None).await;
  }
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

/// The element the person picked for a pin. The HUD holds a reference to it, which stays right
/// after they walked to a parent, scrolled, or the note composer covered the point.
pub(crate) async fn resolve_pin(page: &Arc<Page>, pin: &RawPinEvent) -> Result<Option<PinNode>> {
  let world = PrivateWorld::of(page).await?;
  let Some(node) = hold_picked(&world, pin, 0).await? else {
    return Ok(None);
  };
  // The HUD cannot see past a closed shadow root.
  let node = if pin.client_x.is_finite() && pin.client_y.is_finite() {
    world.pierce(node, (pin.client_x, pin.client_y)).await?
  } else {
    node
  };
  Ok(Some(PinNode::new(&world, node).await))
}

/// The further elements a pin is about, in the order they were picked.
pub(crate) async fn resolve_related(page: &Arc<Page>, pin: &RawPinEvent) -> Vec<PinNode> {
  let mut nodes = Vec::new();
  let Ok(world) = PrivateWorld::of(page).await else {
    return nodes;
  };
  for index in 1..=pin.related_count.min(super::hub::MAX_RELATED) {
    match hold_picked(&world, pin, index).await {
      Ok(Some(node)) => nodes.push(PinNode::new(&world, node).await),
      Ok(None) => {},
      Err(err) => tracing::debug!(%err, pin_id = %pin.pin_id, index, "related element did not resolve"),
    }
  }
  nodes
}

async fn hold_picked(world: &PrivateWorld, pin: &RawPinEvent, index: usize) -> Result<Option<PrivateNode>> {
  let picked = ctrl_call("takePinTarget", &[pin.pin_id.as_str().into(), index.into()]);
  world.hold(pin.frame_id.as_deref(), &picked).await
}

/// Build a call on the frame's HUD controller, a no-op where none is mounted.
pub(crate) fn ctrl_call(method: &str, args: &[serde_json::Value]) -> String {
  let args = args.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
  format!("globalThis.__fdAnnotateCtrl ? globalThis.__fdAnnotateCtrl.{method}({args}) : null")
}

fn decode_payload<T: serde::de::DeserializeOwned>(event_type: &str, payload: serde_json::Value) -> Option<T> {
  serde_json::from_value(payload)
    .map_err(|err| tracing::warn!(%err, event = %event_type, "malformed annotation HUD event"))
    .ok()
}

/// What concerns the dock in every frame rather than a pin.
pub(crate) enum DockEvent {
  Mounted,
  Toggled { active: bool },
  ToolChanged(String),
  HintSeen,
}

/// Read a message of the HUD of `frame`. The nonce tells it from one the page made up, where the
/// browser has no world of our own to offer.
pub(crate) fn read_hud_event(
  message: &str,
  nonce: &str,
  frame: &str,
) -> std::result::Result<(Option<HudEvent>, Option<DockEvent>), &'static str> {
  let payload: serde_json::Value = serde_json::from_str(message).map_err(|_| "invalid json payload")?;
  let said = payload
    .get("nonce")
    .and_then(serde_json::Value::as_str)
    .ok_or("missing nonce")?;
  if !constant_time_eq(nonce.as_bytes(), said.as_bytes()) {
    return Err("nonce mismatch");
  }
  let event_type = payload
    .get("type")
    .and_then(serde_json::Value::as_str)
    .unwrap_or_default()
    .to_owned();
  let payload = match pin_event(&event_type, payload, frame) {
    Ok(event) => return Ok((event, None)),
    Err(payload) => payload,
  };
  let dock = match event_type.as_str() {
    "hud_mounted" => Some(DockEvent::Mounted),
    "hud_toggle" => Some(DockEvent::Toggled {
      active: payload["active"].as_bool().unwrap_or(false),
    }),
    "tool_changed" => payload["tool"]
      .as_str()
      .map(|tool| DockEvent::ToolChanged(tool.to_owned())),
    "hint_seen" => Some(DockEvent::HintSeen),
    _ => None,
  };
  Ok((None, dock))
}

/// What a HUD says that does not concern the dock, or the payload back when it does.
fn pin_event(
  event_type: &str,
  payload: serde_json::Value,
  frame: &str,
) -> std::result::Result<Option<HudEvent>, serde_json::Value> {
  let place = |pin: &mut RawPinEvent| {
    pin.frame_id = Some(frame.to_owned());
  };
  let text = |key: &str| payload.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
  Ok(match event_type {
    "pin_dropped" => decode_payload::<RawPinEvent>(event_type, payload).map(|mut pin| {
      place(&mut pin);
      HudEvent::PinDropped(Box::new(pin))
    }),
    "pin_updated" => decode_payload(event_type, payload).map(HudEvent::PinUpdated),
    "pin_deleted" => text("pinId").map(|pin_id| HudEvent::PinDeleted { pin_id }),
    "batch_submit" => decode_payload::<RawBatchSubmit>(event_type, payload).map(|mut batch| {
      batch.pins.iter_mut().for_each(place);
      HudEvent::BatchSubmitted(batch)
    }),
    "batch_cancel" => Some(HudEvent::BatchCancelled),
    "freeze_toggle" => Some(HudEvent::FreezeToggled {
      frozen: payload["frozen"].as_bool().unwrap_or(false),
    }),
    "flow" => payload
      .get("action")
      .cloned()
      .and_then(|action| decode_payload(event_type, action))
      .map(HudEvent::Flow),
    "hud_suspended" => Some(HudEvent::Suspended),
    "reply" => decode_payload(event_type, payload).map(HudEvent::Replied),
    "tamper_detected" => Some(HudEvent::TamperDetected {
      reason: text("reason").unwrap_or_else(|| "unknown".to_owned()),
    }),
    _ => return Err(payload),
  })
}

pub(crate) fn remember_hint_seen() {
  if let Some(marker) = hint_marker() {
    let written = marker
      .parent()
      .map_or(Ok(()), std::fs::create_dir_all)
      .and_then(|()| std::fs::write(&marker, []));
    if let Err(err) = written {
      tracing::debug!(%err, "cannot remember that the annotation hint was seen");
    }
  }
}

/// The HUD of one page, as its documents are to start it.
pub(crate) struct HudBootstrap {
  tag_name: String,
  nonce: String,
  mode: HudMode,
  prompt: Option<String>,
  since: u64,
}

impl HudBootstrap {
  pub(crate) fn new(mode: HudMode, prompt: Option<String>) -> Result<Self> {
    Ok(Self {
      tag_name: generate_tag_name()?,
      nonce: generate_nonce()?,
      mode,
      prompt,
      since: super::now_ms(),
    })
  }

  pub(crate) fn nonce(&self) -> &str {
    &self.nonce
  }

  pub(crate) const fn mode(&self) -> HudMode {
    self.mode
  }

  pub(crate) fn prompt(&self) -> Option<&str> {
    self.prompt.as_deref()
  }

  pub(crate) fn script(&self) -> Result<String> {
    build_bootstrap_script(&BootstrapConfig {
      tag_name: &self.tag_name,
      nonce: &self.nonce,
      mode: self.mode.as_str(),
      prompt: self.prompt.as_deref(),
      show_hint: !hint_marker().is_some_and(|path| path.exists()),
      since: self.since,
    })
  }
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
  fn a_message_without_the_nonce_is_refused() {
    let pin = |nonce: &str| format!(r#"{{"nonce":"{nonce}","type":"pin_deleted","pinId":"a"}}"#);
    let (event, dock) = read_hud_event(&pin("abcd1234"), "abcd1234", "frame-1").expect("ours");
    assert!(matches!(event, Some(HudEvent::PinDeleted { .. })) && dock.is_none());
    assert_eq!(
      read_hud_event(&pin("deadbeef"), "abcd1234", "frame-1").err(),
      Some("nonce mismatch")
    );
    assert_eq!(read_hud_event("{}", "abcd1234", "frame-1").err(), Some("missing nonce"));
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
