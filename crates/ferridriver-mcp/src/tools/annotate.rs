//! Interactive `annotate` MCP tool for live visual UI annotation (`collect`,
//! `enable`, `disable`, `verify`, `clear`).
//!
//! Deliberately kept outside the static 14-tool `McpServer::tool_router()` so
//! strict sandbox / `--no-annotate` sessions keep a 14-tool schema while
//! standard mode advertises 15 tools (static per startup, never mutated mid-session).

use ferridriver_annotate::PageAnnotations as _;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use base64::Engine as _;
use ferridriver::options::BrowserKind;
use ferridriver::state::LaunchInstanceRequest;
use ferridriver_annotate::{
  Annotation, AnnotationBatch, AnnotationBatchState, AnnotationStore, CollectSession, Feedback, MessageRole, PinStatus,
  PinVerifyStatus, VerifyOptions, VerifyReport,
};
use rmcp::{
  ErrorData, RoleServer,
  model::{CallToolResult, ContentBlock, ProgressToken, Resource, Tool, ToolAnnotations},
  service::Peer,
};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::params::SessionParam;
use crate::server::{AnnotationMode, McpServer};
use crate::tools::diagnostics::{format_annotation_batch_for_mcp, format_annotation_reply};

/// Wire name of the interactive annotation tool.
pub const ANNOTATE_TOOL_NAME: &str = "annotate";

/// Inline screenshots returned besides the batch's main one. The rest are links only.
const MAX_EXTRA_IMAGES: usize = 3;

const DEFAULT_COLLECT_TIMEOUT_MS: u64 = 120_000;
const MIN_COLLECT_TIMEOUT_MS: u64 = 5_000;
const MAX_COLLECT_TIMEOUT_MS: u64 = 300_000;
const HEARTBEAT_INTERVAL_SECS_U32: u32 = 5;
const HEARTBEAT_INTERVAL_SECS: u64 = HEARTBEAT_INTERVAL_SECS_U32 as u64;

// Workflow actions supported by the `annotate` tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnnotateAction {
  // Open the HUD and wait for the human to place pins and submit a batch.
  Collect,
  // Enable the always-on toggleable floating HUD (`Alt+Shift+A`) on the active page.
  Enable,
  // Disable the always-on floating HUD on the active page.
  Disable,
  // Run closed-loop verification against a queued batch after code edits.
  Verify,
  // Dismiss one batch (`batch_id`) or clear all queued batches for the session.
  Clear,
  // Tell the person something about a pin.
  Reply,
  // Ask the person about a pin and wait for the answer.
  Ask,
  // Mark a pin done, saying what was changed.
  Resolve,
  // Turn a pin down, saying why.
  Decline,
}

// Input parameters for the interactive `annotate` MCP tool.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AnnotateToolParams {
  #[schemars(description = "Annotation workflow action.")]
  pub action: AnnotateAction,
  #[schemars(description = "Optional web page URL (http/https) to open before collecting/enabling annotations.")]
  #[serde(default)]
  pub url: Option<String>,
  #[schemars(description = "Auto-launch or promote this session to a headed browser when headless (default: true).")]
  #[serde(default)]
  pub launch_headed: Option<bool>,
  #[schemars(description = "Optional banner prompt shown in the HUD during collect/enable.")]
  #[serde(default)]
  pub prompt: Option<String>,
  #[schemars(description = "Pin number or ID for reply/ask/resolve/decline.")]
  #[serde(default)]
  pub pin: Option<String>,
  #[schemars(description = "Text shown to the person on the pin, for reply/ask/resolve/decline.")]
  #[serde(default)]
  pub message: Option<String>,
  #[schemars(description = "Batch ID (default: latest). Clear without one clears all.")]
  #[serde(default)]
  pub batch_id: Option<String>,
  #[schemars(description = "Timeout in ms for collect/ask (5000..=300000, default: 120000).")]
  #[serde(default)]
  pub timeout_ms: Option<u64>,
  #[schemars(description = "For verify: also check 390x844 mobile horizontal overflow.")]
  #[serde(default)]
  pub check_mobile_overflow: Option<bool>,
  #[schemars(description = "For verify: emit runnable ferridriver-script and Gherkin BDD checks.")]
  #[serde(default)]
  pub graduate: Option<bool>,
  #[serde(flatten)]
  pub session: SessionParam,
}

/// Build the MCP [`Tool`] descriptor for the opt-in `annotate` tool.
#[must_use]
pub(crate) fn annotate_tool_definition() -> Tool {
  let schema = rmcp::handler::server::common::schema_for_type::<AnnotateToolParams>();
  Tool::new(
    ANNOTATE_TOOL_NAME,
    "Visual UI feedback from a person on a live page. `collect` waits for pins or replies; `enable`/`disable` \
     toggle the HUD. For each pin: fix it, `verify`, then `resolve` with what changed; `ask` when unclear, \
     `decline` with a reason. Then `collect` again until the person is done. `clear` drops batches.",
    schema,
  )
  .with_title("Live Visual UI Annotation")
  .with_annotations(
    ToolAnnotations::new()
      .read_only(false)
      .destructive(false)
      .idempotent(false)
      .open_world(false),
  )
}

async fn read_image_block(path: &Path) -> Option<(ContentBlock, u64)> {
  let bytes = tokio::fs::read(path).await.ok()?;
  let size = bytes.len() as u64;
  let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
  Some((ContentBlock::image(b64, "image/png"), size))
}

async fn resource_link_for_artifact(uri: &str, path: Option<&Path>) -> ContentBlock {
  let name = uri.strip_prefix("artifact://").unwrap_or(uri).to_string();
  let mut link = Resource::new(uri.to_string(), name).with_mime_type("image/png");
  if let Some(p) = path
    && let Ok(meta) = tokio::fs::metadata(p).await
  {
    link = link.with_size(meta.len());
  }
  ContentBlock::ResourceLink(link)
}

fn pin_verify_status_label(status: PinVerifyStatus) -> &'static str {
  match status {
    PinVerifyStatus::Verified => "verified",
    PinVerifyStatus::Regressed => "regressed",
    PinVerifyStatus::Incomplete => "incomplete",
    PinVerifyStatus::Removed => "removed",
    PinVerifyStatus::Ambiguous => "ambiguous",
    PinVerifyStatus::Unchanged => "unchanged",
    PinVerifyStatus::OtherPage => "other_page",
  }
}

fn format_verify_report_markdown(report: &VerifyReport) -> String {
  let mut out = String::with_capacity(1024);
  let verdict = if report.passed { "PASSED" } else { "NOT PASSED" };
  let _ = writeln!(out, "# Visual Verification `{}` — {verdict}", report.batch_id);
  if let Some(ref uri) = report.before_after_uri {
    let _ = writeln!(out, "- Before | After composite: `{uri}`");
  }

  let g = &report.guardrails;
  let _ = writeln!(
    out,
    "- Guardrails: horizontal_overflow={}, element_clipped={}, content_spills={}, zero_size={}, contrast_failed={}, post_settle_console_errors={}, post_settle_page_errors={}",
    g.horizontal_overflow,
    g.element_clipped,
    g.content_spills,
    g.zero_size,
    g.contrast_failed,
    g.post_settle_console_errors,
    g.post_settle_page_errors,
  );
  if let Some(mobile) = g.mobile_horizontal_overflow {
    let _ = writeln!(out, "- Mobile (390x844) horizontal overflow: {mobile}");
  }
  for issue in &g.issues {
    let _ = writeln!(out, "- Issue: {issue}");
  }

  for pin in &report.pins {
    let _ = write!(
      out,
      "\n## #{} ({}) — {}",
      pin.number,
      pin.pin_id,
      pin_verify_status_label(pin.status)
    );
    if let Some(ref matched) = pin.matched_by {
      let _ = write!(out, " [matched by `{matched}`]");
    }
    out.push('\n');

    if let Some(ref gd) = pin.geometry_delta {
      let _ = writeln!(
        out,
        "- Geometry delta: dx={:+.1}px, dy={:+.1}px, dw={:+.1}px, dh={:+.1}px (after: {:.0}x{:.0})",
        gd.dx, gd.dy, gd.dw, gd.dh, gd.after.width, gd.after.height
      );
    }
    if let Some(pct) = pin.pixel_diff_percent {
      let _ = writeln!(out, "- Pixel diff: {pct:.2}%");
    }
    for edit in &pin.edits {
      let _ = writeln!(
        out,
        "- Requested `{}`: wanted `{}`, is `{}` ({})",
        edit.property,
        edit.wanted,
        edit.actual,
        if edit.met { "met" } else { "NOT met" }
      );
    }
    for (index, status) in pin.related.iter().enumerate() {
      let _ = writeln!(out, "- Element {}: {}", index + 2, pin_verify_status_label(*status));
    }
    if !pin.style_deltas.is_empty() {
      let deltas: Vec<String> = pin
        .style_deltas
        .iter()
        .take(8)
        .map(|d| format!("{}: `{}` -> `{}`", d.property, d.before, d.after))
        .collect();
      let _ = writeln!(out, "- Style deltas: {}", deltas.join("; "));
    }
    for issue in &pin.guardrails.issues {
      let _ = writeln!(out, "- Pin guardrail issue: {issue}");
    }
  }

  if let Some(ref grad) = report.graduated {
    let _ = writeln!(out, "\n## Graduated Regression Check");
    let _ = writeln!(out, "### Ferridriver Script\n```js\n{}\n```", grad.script.trim());
    let _ = writeln!(out, "### Gherkin BDD\n```gherkin\n{}\n```", grad.bdd.trim());
  }

  out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnnotateSurfaceTarget {
  /// External/remote viewer surface (headless + strict sandbox supported; zero HUD injection).
  Remote,
  /// In-page HUD of a local headed browser + loopback discovery/event bridge.
  Local,
}

/// What a person already sent: new batches first, then messages about earlier ones.
fn waiting_feedback(store: &AnnotationStore) -> Option<Feedback> {
  store.collect_inbox();
  if let Some(batch) = store.claim(None) {
    return Some(Feedback::Batch(Box::new(batch)));
  }
  store.take_reply().map(|reply| Feedback::Reply(Box::new(reply)))
}

impl McpServer {
  async fn resolve_effective_browser_kind(&self, instance_name: &str) -> BrowserKind {
    if let Some(info) = self.state.instance_info(instance_name).await {
      return info.browser_kind;
    }
    if let Ok(ov) = self.config.instance_overrides(instance_name)
      && let Some(kind) = ov.kind
    {
      return kind;
    }
    self.state.default_browser_kind().await
  }

  async fn ensure_drawing_browser(&self, instance_name: &str) -> Result<(), ErrorData> {
    let kind = self.resolve_effective_browser_kind(instance_name).await;
    if kind == BrowserKind::Lightpanda {
      return Err(Self::err(
        "Annotation needs a browser that draws pages, which Lightpanda does not.",
      ));
    }
    Ok(())
  }

  /// Ensure the session is ready for visual annotation according to [`AnnotationMode`]:
  /// 1. Always enforce `navigation_policy` (when `url` is provided) and `instance_health`
  ///    off-thread FIRST (`MCP-06`).
  /// 2. `Remote`: a headless browser IS allowed (works under `--sandbox strict --remote-artifacts
  ///    --frame-untrusted --headless`); never reads loopback discovery files or launches a local
  ///    GUI window; rejects a browser that draws nothing cleanly.
  /// 3. `Hybrid`: uses `Remote` (zero HUD injection) when an external surface is already attached
  ///    on the page; otherwise falls back to `Local` when `!strict_sandbox()`.
  /// 4. `Local`: uses a local headed browser (rejects `strict_sandbox()`, auto-bridges
  ///    loopback `annotate-active.json`, or launches one).
  async fn ensure_ready_for_annotate(
    &self,
    session: &str,
    url: Option<&str>,
    launch_headed: bool,
  ) -> Result<AnnotateSurfaceTarget, ErrorData> {
    if let Some(target_url) = url {
      self.check_navigation_policy(target_url).await?;
    }

    let key = self.state.session_key(session);
    let instance_name = key.instance.to_string();
    self.check_instance_health(&instance_name).await?;

    match self.annotation_mode() {
      AnnotationMode::Disabled => {
        if self.config.strict_sandbox() {
          return Err(Self::err(
            "Interactive visual annotation requires a headed browser or remote annotation mode and is disabled under strict sandbox mode.",
          ));
        }
        return Err(Self::err("Interactive visual annotation is disabled."));
      },
      AnnotationMode::Remote => {
        self.ensure_drawing_browser(&instance_name).await?;
        return Ok(AnnotateSurfaceTarget::Remote);
      },
      AnnotationMode::Hybrid => {
        if let Some(page) = self.existing_page(session).await
          && page.annotation_hub().await.has_external_surface()
        {
          self.ensure_drawing_browser(&instance_name).await?;
          return Ok(AnnotateSurfaceTarget::Remote);
        }
        if self.config.strict_sandbox() {
          return Err(Self::err(
            "Local visual annotation HUD is disabled under strict sandbox mode and no remote annotation surface is attached.",
          ));
        }
      },
      AnnotationMode::Local => {
        if self.config.strict_sandbox() {
          return Err(Self::err(
            "Interactive visual annotation requires a headed browser and is disabled under strict sandbox mode.",
          ));
        }
      },
    }

    let live_info = self.state.instance_info(&instance_name).await;
    if let Some(ref info) = live_info
      && info.alive
      && !info.headless
      && info.browser_kind != BrowserKind::Lightpanda
    {
      return Ok(AnnotateSurfaceTarget::Local);
    }

    if live_info.is_none()
      && let Some(desc) = ferridriver_annotate::read_live_discovery_descriptor()
    {
      match self.state.connect_to_url(&instance_name, &desc.ws_endpoint).await {
        Ok(_) => {
          self.invalidate_instance(&instance_name);
          if let Some(inbox) = desc.inbox.clone() {
            self
              .state
              .read_annotation_inbox(&ferridriver_annotate::Inbox::at(inbox));
          }
          tracing::info!(
            session = %session,
            instance = %instance_name,
            ws_endpoint = %desc.ws_endpoint,
            "auto-bridged annotate session to discovered headed Chromium window"
          );
          return Ok(AnnotateSurfaceTarget::Local);
        },
        Err(err) => {
          return Err(Self::err(format!(
            "Failed to auto-bridge to discovered headed browser at {}: {err}. \
             Run `ferridriver annotate <url>` to launch a fresh headed window, or call \
             `connect(headless: false, annotate: true)`.",
            desc.ws_endpoint
          )));
        },
      }
    }

    if launch_headed {
      let kind = match self.resolve_effective_browser_kind(&instance_name).await {
        BrowserKind::Lightpanda => BrowserKind::Chromium,
        kind => kind,
      };
      let req = LaunchInstanceRequest {
        browser_kind: Some(kind),
        headless: Some(false),
        preserve_state: true,
        ..Default::default()
      };
      let _outcome = self.launch_or_switch_browser(session, req).await?;
      return Ok(AnnotateSurfaceTarget::Local);
    }

    Err(Self::err(
      "Visual annotation requires a headed browser, but this session is headless \
       and `launch_headed` is false. Omit `launch_headed` (defaults to true), call \
       `connect(headless: false)`, or run `ferridriver annotate <url>`.",
    ))
  }

  /// Dispatch the interactive `annotate` tool.
  pub(crate) async fn call_annotate_tool(
    &self,
    p: AnnotateToolParams,
    peer: Peer<RoleServer>,
    progress_token: Option<ProgressToken>,
    ct: CancellationToken,
  ) -> Result<CallToolResult, ErrorData> {
    match p.action {
      AnnotateAction::Collect => Box::pin(self.annotate_collect(p, peer, progress_token, ct)).await,
      AnnotateAction::Enable => Box::pin(self.annotate_enable(p, &peer)).await,
      AnnotateAction::Disable => Box::pin(self.annotate_disable(p)).await,
      AnnotateAction::Verify => Box::pin(self.annotate_verify(p)).await,
      AnnotateAction::Clear => Ok(self.annotate_clear(&p)?),
      AnnotateAction::Reply | AnnotateAction::Resolve | AnnotateAction::Decline => Ok(self.annotate_message(&p)?),
      AnnotateAction::Ask => Box::pin(self.annotate_ask(p, peer, progress_token, ct)).await,
    }
  }

  async fn render_annotation_batch_result(&self, batch: &AnnotationBatch) -> CallToolResult {
    let formatted = format_annotation_batch_for_mcp(self, batch);
    let mut blocks = vec![self.text(formatted)];

    let image_path = batch
      .annotated_image_path
      .as_deref()
      .or(batch.before_clean_path.as_deref());
    if let Some(path) = image_path
      && let Some((img_block, _)) = read_image_block(path).await
    {
      blocks.push(img_block);
    }
    if let Some(ref uri) = batch.annotated_image_uri {
      blocks.push(resource_link_for_artifact(uri, batch.annotated_image_path.as_deref()).await);
    }
    if let Some(ref uri) = batch.before_clean_uri {
      blocks.push(resource_link_for_artifact(uri, batch.before_clean_path.as_deref()).await);
    }
    let proposed = batch.pins.iter().find_map(|pin| pin.proposed_image_uri.as_deref());
    if let Some(uri) = proposed {
      let path = batch
        .before_clean_path
        .as_deref()
        .map(|path| path.with_file_name("proposed.png"));
      if let Some(ref path) = path
        && let Some((img_block, _)) = read_image_block(path).await
      {
        blocks.push(img_block);
      }
      blocks.push(resource_link_for_artifact(uri, path.as_deref()).await);
    }
    // Pins dropped on another page or scroll position have a screenshot of their own.
    let mut shown: Vec<&str> = Vec::new();
    for pin in &batch.pins {
      let Some(uri) = pin.drop_crop_artifact.as_deref().filter(|uri| !shown.contains(uri)) else {
        continue;
      };
      shown.push(uri);
      let path = uri
        .rsplit('/')
        .next()
        .and_then(|name| Some(pin.before_clean_path.as_deref()?.with_file_name(name)));
      if shown.len() <= MAX_EXTRA_IMAGES
        && let Some(ref path) = path
        && let Some((img_block, _)) = read_image_block(path).await
      {
        blocks.push(img_block);
      }
      blocks.push(resource_link_for_artifact(uri, path.as_deref()).await);
    }

    CallToolResult::success(blocks)
  }

  /// Mode A: wait for the person's batch, in this page's HUD or on a remote surface.
  ///
  /// `session_guard` is held only while the request is set up, so waiting for a person
  /// never blocks other tools.
  async fn annotate_collect(
    &self,
    p: AnnotateToolParams,
    peer: Peer<RoleServer>,
    progress_token: Option<ProgressToken>,
    ct: CancellationToken,
  ) -> Result<CallToolResult, ErrorData> {
    let s = self.session_name(p.session.as_opt());
    let timeout_ms = p
      .timeout_ms
      .unwrap_or(DEFAULT_COLLECT_TIMEOUT_MS)
      .clamp(MIN_COLLECT_TIMEOUT_MS, MAX_COLLECT_TIMEOUT_MS);
    let store = self.annotation_store(&s);

    let (waiting, message) = {
      let _guard = self.session_guard(&s).await;
      let target = self
        .ensure_ready_for_annotate(&s, p.url.as_deref(), p.launch_headed.unwrap_or(true))
        .await?;
      let page = Box::pin(self.page(&s)).await?;
      if let Some(ref target_url) = p.url {
        page.goto(target_url).await.map_err(Self::err)?;
      }
      let hub = page.annotation_hub().await;
      hub.set_store(Arc::clone(&store));
      let remote = target == AnnotateSurfaceTarget::Remote || hub.has_external_surface();
      if let Some(feedback) = waiting_feedback(&store) {
        return Ok(self.deliver(&s, feedback).await);
      }

      let opts = self.build_annotate_options(p.prompt, timeout_ms);
      if remote {
        let waiting = page.begin_remote_annotate_collect(&opts).await.map_err(Self::err)?;
        (waiting, "Waiting for remote annotations...")
      } else {
        let waiting = page
          .begin_annotate_collect(opts, Some(self.batch_notifier(&s)))
          .await
          .map_err(Self::err)?;
        (waiting, "Annotation HUD active: waiting for pins and Send to Agent")
      }
    };

    let feedback = Box::pin(self.wait_for_feedback(waiting, message, &peer, progress_token.as_ref(), &ct)).await?;
    Ok(self.deliver(&s, feedback).await)
  }

  async fn deliver(&self, session: &str, feedback: Feedback) -> CallToolResult {
    match feedback {
      Feedback::Batch(batch) => self.deliver_batch(session, *batch).await,
      Feedback::Reply(reply) => {
        self.publish_resource_updated(&format!("browser://session/{session}/annotations"));
        match self.annotation_store(session).get(&reply.batch_id) {
          Some(batch) => self.ok_text(format_annotation_reply(self, &batch, &reply.pin)),
          None => self.ok_text(format!("Reply on `{}`, which was cleared meanwhile.", reply.batch_id)),
        }
      },
    }
  }

  /// The batch an action is about: the one named, else the latest.
  fn annotation_batch(&self, session: &str, batch_id: Option<&str>) -> Result<AnnotationBatch, ErrorData> {
    let store = self.annotation_store(session);
    match batch_id.map(str::trim).filter(|id| !id.is_empty()) {
      Some(id) => store
        .get(id)
        .ok_or_else(|| Self::err(format!("Annotation batch '{id}' not found in session '{session}'."))),
      None => store
        .latest()
        .ok_or_else(|| Self::err(format!("No annotation batches in session '{session}'."))),
    }
  }

  /// Post the agent's message on a pin and return the batch as it is then.
  fn post_agent_message(
    &self,
    p: &AnnotateToolParams,
    status: Option<PinStatus>,
  ) -> Result<(AnnotationBatch, Annotation), ErrorData> {
    let s = &self.session_name(p.session.as_opt());
    let batch = self.annotation_batch(s, p.batch_id.as_deref())?;
    let pin = p
      .pin
      .as_deref()
      .map(str::trim)
      .filter(|pin| !pin.is_empty())
      .ok_or_else(|| Self::err("`pin` is required: the pin's number or ID."))?;
    let message = p
      .message
      .as_deref()
      .map(str::trim)
      .filter(|message| !message.is_empty())
      .ok_or_else(|| Self::err("`message` is required: it is what the person reads on the pin."))?;
    let store = self.annotation_store(s);
    let pin = store
      .post_message(
        &batch.id,
        pin,
        MessageRole::Agent,
        &self.redact_str(message),
        None,
        status,
      )
      .map_err(Self::err)?;
    self.publish_resource_updated(&format!("browser://session/{s}/annotations"));
    Ok((store.get(&batch.id).unwrap_or(batch), pin))
  }

  fn annotate_message(&self, p: &AnnotateToolParams) -> Result<CallToolResult, ErrorData> {
    let (status, done) = match p.action {
      AnnotateAction::Resolve => (Some(PinStatus::Resolved), "Resolved"),
      AnnotateAction::Decline => (Some(PinStatus::Dismissed), "Declined"),
      _ => (None, "Replied on"),
    };
    let (batch, pin) = self.post_agent_message(p, status)?;
    let open: Vec<String> = batch
      .pins
      .iter()
      .filter(|pin| matches!(pin.status, PinStatus::Open | PinStatus::Question))
      .map(|pin| format!("#{}", pin.number))
      .collect();
    let rest = if open.is_empty() {
      "No pins of this batch are open. Call annotate(action: \"collect\") for more feedback.".to_owned()
    } else {
      format!("Still open: {}.", open.join(", "))
    };
    Ok(self.ok_text(format!("{done} `{}` #{}. {rest}", batch.id, pin.number)))
  }

  /// Ask about a pin and wait for the person's answer.
  async fn annotate_ask(
    &self,
    p: AnnotateToolParams,
    peer: Peer<RoleServer>,
    progress_token: Option<ProgressToken>,
    ct: CancellationToken,
  ) -> Result<CallToolResult, ErrorData> {
    let s = self.session_name(p.session.as_opt());
    let store = self.annotation_store(&s);
    // Subscribed before asking, so that a quick answer is not missed.
    let mut events = store.subscribe();
    let (batch, pin) = self.post_agent_message(&p, Some(PinStatus::Question))?;
    let timeout = p
      .timeout_ms
      .unwrap_or(DEFAULT_COLLECT_TIMEOUT_MS)
      .clamp(MIN_COLLECT_TIMEOUT_MS, MAX_COLLECT_TIMEOUT_MS);
    let deadline = tokio::time::sleep(Duration::from_millis(timeout));
    tokio::pin!(deadline);
    let mut heartbeat = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));
    let mut elapsed: u32 = 0;
    loop {
      tokio::select! {
        biased;
        () = ct.cancelled() => return Err(Self::err("annotation question cancelled")),
        event = events.recv() => {
          if matches!(event, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
            return Err(Self::err("the annotation session ended"));
          }
          let answered = store
            .get(&batch.id)
            .and_then(|batch| batch.pins.into_iter().find(|candidate| candidate.id == pin.id))
            .filter(|pin| pin.thread.last().is_some_and(|message| message.role == MessageRole::Human));
          if let Some(answered) = answered {
            store.mark_replies_delivered(&batch.id, &pin.id);
            return Ok(self.ok_text(format_annotation_reply(self, &batch, &answered)));
          }
        },
        () = &mut deadline => {
          return Ok(self.ok_text(format!(
            "Asked on `{}` #{}. No answer yet: go on with other pins. The answer arrives through \
             annotate(action: \"collect\") or as a pending annotation hint.",
            batch.id, pin.number
          )));
        },
        _ = heartbeat.tick() => {
          let message = format!("Waiting for an answer on #{} ({elapsed}s elapsed)...", pin.number);
          Self::emit_progress(&peer, progress_token.as_ref(), f64::from(elapsed), None, &message).await;
          elapsed = elapsed.saturating_add(HEARTBEAT_INTERVAL_SECS_U32);
        },
      }
    }
  }

  async fn deliver_batch(&self, session: &str, mut batch: AnnotationBatch) -> CallToolResult {
    self.annotation_store(session).mark_acknowledged(&batch.id);
    batch.state = AnnotationBatchState::Acknowledged;
    self.publish_resource_updated(&format!("browser://session/{session}/annotations"));
    self.render_annotation_batch_result(&batch).await
  }

  async fn wait_for_feedback(
    &self,
    waiting: CollectSession,
    message: &str,
    peer: &Peer<RoleServer>,
    progress_token: Option<&ProgressToken>,
    ct: &CancellationToken,
  ) -> Result<Feedback, ErrorData> {
    let pin_count = waiting.pin_count();
    Self::emit_progress(peer, progress_token, 0.0, None, message).await;

    let mut heartbeat = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.reset();
    let mut elapsed_secs: u32 = 0;
    // Dropping this future withdraws the request.
    let mut submitted = std::pin::pin!(waiting.wait_for_feedback());
    loop {
      tokio::select! {
        biased;
        () = ct.cancelled() => return Err(Self::err("annotation collect cancelled")),
        feedback = &mut submitted => return feedback.map_err(Self::err),
        _ = heartbeat.tick() => {
          elapsed_secs = elapsed_secs.saturating_add(HEARTBEAT_INTERVAL_SECS_U32);
          let staged = pin_count.load(Ordering::Relaxed);
          // MCP requires progress to increase, which a pin count does not.
          Self::emit_progress(
            peer,
            progress_token,
            f64::from(elapsed_secs),
            None,
            &format!("Waiting for visual annotations ({staged} pin(s) staged, {elapsed_secs}s elapsed)..."),
          )
          .await;
        },
      }
    }
  }

  /// Mode B: enable always-on toggleable HUD (`Alt+Shift+A`) in Local mode, or
  /// attach the session store to the page's [`AnnotationHub`] in Remote mode
  /// without injecting a local HUD or spawning a loopback event bridge.
  async fn annotate_enable(&self, p: AnnotateToolParams, peer: &Peer<RoleServer>) -> Result<CallToolResult, ErrorData> {
    let s = self.session_name(p.session.as_opt());
    let _guard = self.session_guard(&s).await;
    let target = self
      .ensure_ready_for_annotate(&s, p.url.as_deref(), p.launch_headed.unwrap_or(true))
      .await?;
    let page = Box::pin(self.page(&s)).await?;
    if let Some(ref target_url) = p.url {
      page.goto(target_url).await.map_err(Self::err)?;
    }
    if target == AnnotateSurfaceTarget::Remote {
      let hub = page.annotation_hub().await;
      hub.set_store(self.annotation_store(&s));
      let guidance = self.notification_guidance(&s, Some(peer));
      return Ok(self.ok_text(format!(
        "Remote visual annotation enabled for session '{s}' (external viewer surface; no in-page HUD injected). \
         Queued batches publish updates to `browser://session/{s}/annotations` and are readable \
         via `inspect(type: \"annotations\")`.\n\n{guidance}"
      )));
    }
    self.enable_annotate_mode_b(&page, &s, p.prompt).await?;
    let guidance = self.notification_guidance(&s, Some(peer));

    Ok(self.ok_text(format!(
      "Always-on visual annotation HUD enabled for session '{s}'. Toggle with Alt+Shift+A; \
       queued batches publish updates to `browser://session/{s}/annotations` and are readable \
       via `inspect(type: \"annotations\")`.\n\n{guidance}"
    )))
  }

  /// Disable any active Mode B HUD on the session's current page.
  async fn annotate_disable(&self, p: AnnotateToolParams) -> Result<CallToolResult, ErrorData> {
    let s = self.session_name(p.session.as_opt());
    let _guard = self.session_guard(&s).await;
    if let Some(page) = self.existing_page(&s).await {
      page.disable_annotations().await;
    }
    Ok(self.ok_text(format!("Visual annotation HUD disabled for session '{s}'.")))
  }

  /// Mode C: closed-loop verification against a queued batch after code edits.
  async fn annotate_verify(&self, p: AnnotateToolParams) -> Result<CallToolResult, ErrorData> {
    let s = self.session_name(p.session.as_opt());
    let _guard = self.session_guard(&s).await;
    let store = self.annotation_store(&s);
    let batch = self.annotation_batch(&s, p.batch_id.as_deref())?;

    let page = Box::pin(self.page(&s)).await?;
    let verify_opts = VerifyOptions {
      settle_timeout_ms: 3_000,
      check_mobile_overflow: p.check_mobile_overflow.unwrap_or(false),
      // The person allows that on the flow itself.
      replay_anywhere: false,
      graduate: p.graduate.unwrap_or(false),
      artifact_dir: self.artifacts_dir.as_ref().map(|d| d.root().to_path_buf()),
    };

    let report = page.verify_annotations(&batch, &verify_opts).await.map_err(Self::err)?;
    store.mark_verified(&batch.id, report.clone());
    self.publish_resource_updated(&format!("browser://session/{s}/annotations"));

    let rendered = format_verify_report_markdown(&report);
    let mut blocks = vec![self.text(rendered)];
    if let Some(ref path) = report.before_after_path
      && let Some((img_block, _)) = read_image_block(path).await
    {
      blocks.push(img_block);
    }
    if let Some(ref uri) = report.before_after_uri {
      blocks.push(resource_link_for_artifact(uri, report.before_after_path.as_deref()).await);
    }
    Ok(CallToolResult::success(blocks))
  }

  /// Dismiss a single batch (`batch_id`) or clear all batches in the session store.
  fn annotate_clear(&self, p: &AnnotateToolParams) -> Result<CallToolResult, ErrorData> {
    let s = &self.session_name(p.session.as_opt());
    let store = self.annotation_store(s);
    let uri = format!("browser://session/{s}/annotations");
    if let Some(id) = p.batch_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
      if !store.dismiss(id) {
        return Err(Self::err(format!(
          "Annotation batch '{id}' not found in session '{s}'."
        )));
      }
      self.publish_resource_updated(&uri);
      Ok(self.ok_text(format!("Dismissed annotation batch '{id}' in session '{s}'.")))
    } else {
      store.clear();
      self.publish_resource_updated(&uri);
      Ok(self.ok_text(format!("Cleared all visual annotation batches in session '{s}'.")))
    }
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use ferridriver::backend::BackendKind;
  use ferridriver::navigation_policy::NavigationPolicy;
  use ferridriver::state::ConnectMode;
  use serde_json::json;

  use super::*;
  use crate::server::McpServerConfig;

  #[test]
  fn annotate_tool_definition_has_expected_annotations_and_concise_schema() {
    let tool = annotate_tool_definition();
    assert_eq!(tool.name.as_ref(), ANNOTATE_TOOL_NAME);
    assert_eq!(tool.annotations.as_ref().and_then(|a| a.read_only_hint), Some(false));
    assert_eq!(tool.annotations.as_ref().and_then(|a| a.destructive_hint), Some(false));
    assert_eq!(tool.annotations.as_ref().and_then(|a| a.idempotent_hint), Some(false));
    assert_eq!(tool.annotations.as_ref().and_then(|a| a.open_world_hint), Some(false));

    let props = tool
      .input_schema
      .get("properties")
      .and_then(serde_json::Value::as_object)
      .expect("annotate schema properties");
    for field in [
      "action",
      "url",
      "launch_headed",
      "prompt",
      "batch_id",
      "pin",
      "message",
      "timeout_ms",
      "check_mobile_overflow",
      "graduate",
      "session",
    ] {
      assert!(props.contains_key(field), "missing annotate property '{field}'");
    }

    let wire = serde_json::to_string(&tool).expect("serialize annotate tool");
    assert!(wire.len() < 2_600, "annotate tool schema too large: {} B", wire.len());
  }

  #[test]
  fn annotate_params_deserialize_all_actions() -> Result<(), serde_json::Error> {
    for (wire, expected) in [
      ("collect", AnnotateAction::Collect),
      ("enable", AnnotateAction::Enable),
      ("disable", AnnotateAction::Disable),
      ("verify", AnnotateAction::Verify),
      ("clear", AnnotateAction::Clear),
      ("reply", AnnotateAction::Reply),
      ("ask", AnnotateAction::Ask),
      ("resolve", AnnotateAction::Resolve),
      ("decline", AnnotateAction::Decline),
    ] {
      let parsed: AnnotateToolParams = serde_json::from_value(json!({ "action": wire }))?;
      assert_eq!(parsed.action, expected);
      assert!(parsed.url.is_none());
      assert!(parsed.launch_headed.is_none());
    }

    let with_opts: AnnotateToolParams = serde_json::from_value(json!({
      "action": "collect",
      "url": "http://localhost:3000/dashboard",
      "launch_headed": false
    }))?;
    assert_eq!(with_opts.url.as_deref(), Some("http://localhost:3000/dashboard"));
    assert_eq!(with_opts.launch_headed, Some(false));
    Ok(())
  }

  struct StrictAnnotateConfig;
  impl McpServerConfig for StrictAnnotateConfig {
    fn strict_sandbox(&self) -> bool {
      true
    }
  }

  struct HealthBlockedAnnotateConfig {
    policy: Option<NavigationPolicy>,
  }
  impl McpServerConfig for HealthBlockedAnnotateConfig {
    fn navigation_policy(&self) -> Option<NavigationPolicy> {
      self.policy.clone()
    }

    fn instance_health(&self, instance: &str) -> Result<(), String> {
      Err(format!("instance '{instance}' blocked by test health check"))
    }
  }

  struct StrictRemoteAnnotateConfig;
  impl McpServerConfig for StrictRemoteAnnotateConfig {
    fn strict_sandbox(&self) -> bool {
      true
    }

    fn remote_artifacts(&self) -> bool {
      true
    }

    fn annotation_mode(&self) -> AnnotationMode {
      AnnotationMode::Remote
    }
  }

  #[tokio::test]
  async fn ensure_ready_for_annotate_enforces_sandbox_policy_health_and_remote_mode() {
    let strict_server = McpServer::with_options(
      ConnectMode::Launch,
      BackendKind::CdpPipe,
      true,
      Arc::new(StrictAnnotateConfig),
    );
    let strict_err = strict_server
      .ensure_ready_for_annotate("default", None, true)
      .await
      .expect_err("strict sandbox without Remote mode must reject annotate");
    assert!(strict_err.message.contains("strict sandbox"), "{}", strict_err.message);

    // Remote mode under strict sandbox + headless + Chromium succeeds!
    let remote_strict = McpServer::with_options(
      ConnectMode::Launch,
      BackendKind::CdpPipe,
      true,
      Arc::new(StrictRemoteAnnotateConfig),
    );
    let target = remote_strict
      .ensure_ready_for_annotate("default", None, false)
      .await
      .expect("Remote mode must allow headless Chromium under strict sandbox");
    assert_eq!(target, AnnotateSurfaceTarget::Remote);

    // Every browser that draws can be annotated.
    let remote_firefox = McpServer::with_options(
      ConnectMode::Launch,
      BackendKind::Bidi,
      true,
      Arc::new(StrictRemoteAnnotateConfig),
    );
    let target = remote_firefox
      .ensure_ready_for_annotate("default", None, false)
      .await
      .expect("Remote mode must allow Firefox");
    assert_eq!(target, AnnotateSurfaceTarget::Remote);

    let policy_server = McpServer::with_options(
      ConnectMode::Launch,
      BackendKind::CdpPipe,
      true,
      Arc::new(HealthBlockedAnnotateConfig {
        policy: Some(NavigationPolicy {
          allow_navigate: vec!["example.com".to_owned()],
          deny_navigate: Vec::new(),
          block_private_networks: true,
          allow_schemes: vec!["http".to_owned(), "https".to_owned()],
        }),
      }),
    );

    let policy_err = policy_server
      .ensure_ready_for_annotate("default", Some("http://169.254.169.254/meta"), true)
      .await
      .expect_err("blocked URL must fail before health/launch/discovery");
    assert!(
      policy_err.message.contains("blocked by policy"),
      "{}",
      policy_err.message
    );

    let health_err = policy_server
      .ensure_ready_for_annotate("default", Some("https://example.com"), true)
      .await
      .expect_err("instance_health must run before discovery descriptor or launch");
    assert!(
      health_err.message.contains("blocked by test health check"),
      "{}",
      health_err.message
    );
  }
}
