//! Interactive `annotate` MCP tool for live visual UI annotation (`collect`,
//! `enable`, `disable`, `verify`, `clear`).
//!
//! Deliberately kept outside the static 14-tool `McpServer::tool_router()` so
//! strict sandbox / `--no-annotate` sessions keep a 14-tool schema while
//! standard mode advertises 15 tools (static per startup, never mutated mid-session).

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine as _;
use ferridriver::annotate::{
  AnnotationBatch, AnnotationBatchState, CollectSession, PinVerifyStatus, RemoteCollectGuard, VerifyOptions,
  VerifyReport,
};
use ferridriver::options::BrowserKind;
use ferridriver::state::LaunchInstanceRequest;
use rmcp::{
  ErrorData, RoleServer,
  model::{CallToolResult, ContentBlock, ProgressToken, Resource, Tool, ToolAnnotations},
  service::Peer,
};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::params::SessionParam;
use crate::server::{AnnotationMode, McpServer, sess};
use crate::tools::diagnostics::format_annotation_batch_for_mcp;

/// Wire name of the interactive annotation tool.
pub const ANNOTATE_TOOL_NAME: &str = "annotate";

const DEFAULT_COLLECT_TIMEOUT_MS: u64 = 120_000;
const MIN_COLLECT_TIMEOUT_MS: u64 = 5_000;
const MAX_COLLECT_TIMEOUT_MS: u64 = 300_000;
const HEARTBEAT_INTERVAL_SECS: u64 = 5;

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
}

// Input parameters for the interactive `annotate` MCP tool.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AnnotateToolParams {
  #[schemars(description = "Annotation workflow action.")]
  pub action: AnnotateAction,
  #[schemars(description = "Optional web page URL (http/https) to open before collecting/enabling annotations.")]
  #[serde(default)]
  pub url: Option<String>,
  #[schemars(description = "Auto-launch or promote this session to headed Chromium when headless (default: true).")]
  #[serde(default)]
  pub launch_headed: Option<bool>,
  #[schemars(description = "Optional banner prompt shown in the HUD during collect/enable.")]
  #[serde(default)]
  pub prompt: Option<String>,
  #[schemars(description = "Batch ID for verify (defaults to latest) or clear (omitting clears all).")]
  #[serde(default)]
  pub batch_id: Option<String>,
  #[schemars(description = "Timeout in ms for collect (5000..=300000, default: 120000).")]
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
    "Interactive live visual UI annotation on Chromium (headed HUD or remote surface): collect human pins (`collect`), \
     toggle floating HUD (`enable`/`disable`), verify edits with Before/After diffs (`verify`), \
     or clear queued batches (`clear`).",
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
    PinVerifyStatus::Removed => "removed",
    PinVerifyStatus::Ambiguous => "ambiguous",
  }
}

fn format_verify_report_markdown(report: &VerifyReport) -> String {
  let mut out = String::with_capacity(1024);
  let verdict = if report.passed {
    "PASSED"
  } else {
    "REGRESSIONS DETECTED"
  };
  let _ = writeln!(out, "# Visual Verification `{}` — {verdict}", report.batch_id);
  if let Some(ref uri) = report.before_after_uri {
    let _ = writeln!(out, "- Before | After composite: `{uri}`");
  }

  let g = &report.guardrails;
  let _ = writeln!(
    out,
    "- Guardrails: horizontal_overflow={}, element_clipped={}, zero_size={}, contrast_failed={}, post_settle_console_errors={}, post_settle_page_errors={}",
    g.horizontal_overflow,
    g.element_clipped,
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
  /// Local headed Chromium in-page HUD + loopback discovery/event bridge.
  Local,
}

enum CollectPhase1 {
  ImmediateBatch(Box<AnnotationBatch>),
  RemoteWait {
    rx: tokio::sync::broadcast::Receiver<AnnotationBatch>,
    pin_count: Arc<AtomicUsize>,
    collect_guard: RemoteCollectGuard,
  },
  AttachModeB {
    rx: tokio::sync::broadcast::Receiver<AnnotationBatch>,
    pin_count: Arc<AtomicUsize>,
  },
  StartModeA {
    page: Arc<ferridriver::Page>,
    collect_session: Box<CollectSession>,
  },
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

  async fn ensure_chromium_for_remote(&self, instance_name: &str) -> Result<(), ErrorData> {
    let kind = self.resolve_effective_browser_kind(instance_name).await;
    if kind != BrowserKind::Chromium {
      return Err(Self::err(format!(
        "Remote visual annotation requires Chromium, not {}.",
        kind.name()
      )));
    }
    Ok(())
  }

  /// Ensure the session is ready for visual annotation according to [`AnnotationMode`]:
  /// 1. Always enforce `navigation_policy` (when `url` is provided) and `instance_health`
  ///    off-thread FIRST (`MCP-06`).
  /// 2. `Remote`: headless Chromium IS allowed (works under `--sandbox strict --remote-artifacts
  ///    --frame-untrusted --headless`); never reads loopback discovery files or launches a local
  ///    GUI window; rejects non-Chromium backends cleanly.
  /// 3. `Hybrid`: uses `Remote` (zero HUD injection) when an external surface is already attached
  ///    on the page; otherwise falls back to `Local` when `!strict_sandbox()`.
  /// 4. `Local`: preserves local headed Chromium behavior (rejects `strict_sandbox()`, auto-bridges
  ///    loopback `annotate-active.json`, or launches/promotes headed Chromium).
  async fn ensure_ready_for_annotate(
    &self,
    session: &str,
    url: Option<&str>,
    launch_headed: bool,
  ) -> Result<AnnotateSurfaceTarget, ErrorData> {
    if let Some(target_url) = url {
      self.check_navigation_policy(target_url).await?;
    }

    let key = self.state.session_key(session).await;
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
        self.ensure_chromium_for_remote(&instance_name).await?;
        return Ok(AnnotateSurfaceTarget::Remote);
      },
      AnnotationMode::Hybrid => {
        if let Some(page) = self.existing_page(session).await
          && page.annotation_hub().await.has_external_surface()
        {
          self.ensure_chromium_for_remote(&instance_name).await?;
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
      && info.browser_kind == BrowserKind::Chromium
    {
      return Ok(AnnotateSurfaceTarget::Local);
    }

    if live_info.is_none()
      && let Some(desc) = ferridriver::annotate::read_live_discovery_descriptor()
    {
      match self.state.connect_to_url(&instance_name, &desc.ws_endpoint).await {
        Ok(_) => {
          self.invalidate_instance(&instance_name).await;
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
             `connect(browser: \"chromium\", headless: false, annotate: true)`.",
            desc.ws_endpoint
          )));
        },
      }
    }

    if launch_headed {
      let req = LaunchInstanceRequest {
        browser_kind: Some(BrowserKind::Chromium),
        headless: Some(false),
        preserve_state: true,
        ..Default::default()
      };
      let _outcome = self.launch_or_switch_browser(session, req).await?;
      return Ok(AnnotateSurfaceTarget::Local);
    }

    Err(Self::err(
      "Visual annotation requires a headed Chromium window, but this session is headless (or non-Chromium) \
       and `launch_headed` is false. Omit `launch_headed` (defaults to true), call \
       `connect(browser: \"chromium\", headless: false)`, or run `ferridriver annotate <url>`.",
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

    CallToolResult::success(blocks)
  }

  /// Wait for the next submitted batch from a hub broadcast receiver (either an
  /// active Mode B HUD or a remote viewer surface) with zero session locks held.
  ///
  /// When `_collect_guard` is `Some`, dropping this future on submit, timeout, or
  /// cancellation synchronously emits [`ferridriver::annotate::AnnotationHubEvent::CollectEnded`].
  #[expect(
    clippy::too_many_arguments,
    reason = "shares lock-free broadcast wait + progress heartbeat logic across Mode B and Remote collect"
  )]
  async fn wait_hub_batch_collect(
    &self,
    session: &str,
    mut rx: tokio::sync::broadcast::Receiver<AnnotationBatch>,
    pin_count: Arc<AtomicUsize>,
    _collect_guard: Option<RemoteCollectGuard>,
    initial_progress_msg: &str,
    timeout_ms: u64,
    peer: &Peer<RoleServer>,
    progress_token: Option<&ProgressToken>,
    ct: &CancellationToken,
  ) -> Result<CallToolResult, ErrorData> {
    let initial_pins = pin_count.load(Ordering::Relaxed);
    Self::emit_progress(
      peer,
      progress_token,
      f64::from(u32::try_from(initial_pins).unwrap_or(u32::MAX)),
      None,
      initial_progress_msg,
    )
    .await;

    let mut deadline = std::pin::pin!(tokio::time::sleep(Duration::from_millis(timeout_ms)));
    let mut heartbeat = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.reset();
    let mut ticks: u64 = 0;

    let mut batch = loop {
      tokio::select! {
        biased;
        () = ct.cancelled() => {
          return Err(Self::err("annotation collect cancelled"));
        },
        () = &mut deadline => {
          return Err(Self::err(format!(
            "timed out after {timeout_ms}ms waiting for visual annotations"
          )));
        },
        recv = rx.recv() => match recv {
          Ok(batch) => break batch,
          Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
            if let Some(pending_batch) = self.annotation_store(session).latest_pending() {
              break pending_batch;
            }
          },
          Err(tokio::sync::broadcast::error::RecvError::Closed) => {
            return Err(Self::err("annotation surface closed before a batch was submitted"));
          },
        },
        _ = heartbeat.tick() => {
          ticks = ticks.saturating_add(1);
          let staged = pin_count.load(Ordering::Relaxed);
          let elapsed_secs = ticks.saturating_mul(HEARTBEAT_INTERVAL_SECS);
          let msg = format!("Waiting for visual annotations ({staged} pin(s) staged, {elapsed_secs}s elapsed)...");
          Self::emit_progress(
            peer,
            progress_token,
            f64::from(u32::try_from(staged).unwrap_or(u32::MAX)),
            None,
            &msg,
          )
          .await;
        },
      }
    };

    let store = self.annotation_store(session);
    store.mark_acknowledged(&batch.id);
    batch.state = AnnotationBatchState::Acknowledged;
    self.publish_resource_updated(&format!("browser://session/{session}/annotations"));

    Ok(self.render_annotation_batch_result(&batch).await)
  }

  /// Mode A, seamless Mode B attach, and Remote hub collect: 3-phase lock-free
  /// collection so waiting for human input NEVER blocks other MCP tools or holds
  /// `session_guard`.
  async fn annotate_collect(
    &self,
    p: AnnotateToolParams,
    peer: Peer<RoleServer>,
    progress_token: Option<ProgressToken>,
    ct: CancellationToken,
  ) -> Result<CallToolResult, ErrorData> {
    let s = sess(p.session.as_opt()).to_string();
    let timeout_ms = p
      .timeout_ms
      .unwrap_or(DEFAULT_COLLECT_TIMEOUT_MS)
      .clamp(MIN_COLLECT_TIMEOUT_MS, MAX_COLLECT_TIMEOUT_MS);

    // Phase 1 (briefly holds session_guard): ensure session readiness, resolve page,
    // optionally navigate, then choose Remote wait, Mode B attach, or Mode A HUD.
    let phase1 = {
      let _guard = self.session_guard(&s).await;
      let target = self
        .ensure_ready_for_annotate(&s, p.url.as_deref(), p.launch_headed.unwrap_or(true))
        .await?;
      let page = Box::pin(self.page(&s)).await?;
      if let Some(ref target_url) = p.url {
        page.goto(target_url).await.map_err(Self::err)?;
      }
      let hub = page.annotation_hub().await;
      if target == AnnotateSurfaceTarget::Remote || hub.has_external_surface() {
        let store = self.annotation_store(&s);
        hub.set_store(Arc::clone(&store));
        let (rx, pin_count) = hub.subscribe_batches();
        if let Some(mut batch) = store.latest_pending() {
          store.mark_acknowledged(&batch.id);
          batch.state = AnnotationBatchState::Acknowledged;
          self.publish_resource_updated(&format!("browser://session/{s}/annotations"));
          CollectPhase1::ImmediateBatch(Box::new(batch))
        } else {
          let collect_guard = hub.begin_remote_collect(p.prompt.clone(), timeout_ms);
          CollectPhase1::RemoteWait {
            rx,
            pin_count,
            collect_guard,
          }
        }
      } else if let Some((rx, pin_count)) = page.subscribe_annotation_batches().await {
        let store = self.annotation_store(&s);
        if let Some(mut batch) = store.latest_pending() {
          store.mark_acknowledged(&batch.id);
          batch.state = AnnotationBatchState::Acknowledged;
          self.publish_resource_updated(&format!("browser://session/{s}/annotations"));
          CollectPhase1::ImmediateBatch(Box::new(batch))
        } else {
          CollectPhase1::AttachModeB { rx, pin_count }
        }
      } else {
        let opts = self.build_annotate_options(p.prompt.clone(), timeout_ms);
        let collect_session = page.begin_annotate_collect(opts).await.map_err(Self::err)?;
        CollectPhase1::StartModeA {
          page,
          collect_session: Box::new(collect_session),
        }
      }
    };
    // `session_guard` is dropped here before Phase 2!

    match phase1 {
      CollectPhase1::ImmediateBatch(batch) => Ok(self.render_annotation_batch_result(&batch).await),
      CollectPhase1::RemoteWait {
        rx,
        pin_count,
        collect_guard,
      } => {
        Box::pin(self.wait_hub_batch_collect(
          &s,
          rx,
          pin_count,
          Some(collect_guard),
          "Waiting for remote annotations...",
          timeout_ms,
          &peer,
          progress_token.as_ref(),
          &ct,
        ))
        .await
      },
      CollectPhase1::AttachModeB { rx, pin_count } => {
        Box::pin(self.wait_hub_batch_collect(
          &s,
          rx,
          pin_count,
          None,
          "Attached to live annotation HUD — waiting for human pins and Queue/Submit",
          timeout_ms,
          &peer,
          progress_token.as_ref(),
          &ct,
        ))
        .await
      },
      CollectPhase1::StartModeA { page, collect_session } => {
        Box::pin(self.wait_mode_a_collect(&s, page, *collect_session, &peer, progress_token.as_ref(), &ct)).await
      },
    }
  }

  /// Phase 2 (ZERO locks held) + Phase 3 (finalize) for one-shot Mode A collection.
  async fn wait_mode_a_collect(
    &self,
    session: &str,
    page: Arc<ferridriver::Page>,
    collect_session: CollectSession,
    peer: &Peer<RoleServer>,
    progress_token: Option<&ProgressToken>,
    ct: &CancellationToken,
  ) -> Result<CallToolResult, ErrorData> {
    let initial_pins = collect_session.pin_count();
    Self::emit_progress(
      peer,
      progress_token,
      f64::from(u32::try_from(initial_pins).unwrap_or(u32::MAX)),
      None,
      "Annotation HUD active — waiting for human pins and Send to Agent",
    )
    .await;

    let mut wait_fut = std::pin::pin!(collect_session.wait_for_submit());
    let mut heartbeat = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.reset();
    let mut ticks: u64 = 0;

    let pending = loop {
      tokio::select! {
        biased;
        () = ct.cancelled() => {
          // Dropping `wait_fut` synchronously runs `CollectSession::drop` -> `CollectDropGuard`,
          // which immediately disarms the HUD in Chrome.
          return Err(Self::err("annotation collect cancelled"));
        },
        res = &mut wait_fut => {
          break res.map_err(Self::err)?;
        },
        _ = heartbeat.tick() => {
          ticks = ticks.saturating_add(1);
          let elapsed_secs = ticks.saturating_mul(HEARTBEAT_INTERVAL_SECS);
          let msg = format!("Waiting for visual annotations ({elapsed_secs}s elapsed)...");
          Self::emit_progress(
            peer,
            progress_token,
            f64::from(u32::try_from(ticks).unwrap_or(u32::MAX)),
            None,
            &msg,
          )
          .await;
        },
      }
    };

    // Phase 3 (briefly re-acquires session_guard): composite 1-RTT annotated PNG, store, notify.
    let batch = {
      let _guard = self.session_guard(session).await;
      let store = self.annotation_store(session);
      page
        .finalize_annotate_collect(pending, Some(&store))
        .await
        .map_err(Self::err)?
    };

    let resource_uri = format!("browser://session/{session}/annotations");
    self.publish_resource_updated(&resource_uri);

    Ok(self.render_annotation_batch_result(&batch).await)
  }

  /// Mode B: enable always-on toggleable HUD (`Alt+Shift+A`) in Local mode, or
  /// attach the session store to the page's [`AnnotationHub`] in Remote mode
  /// without injecting a local HUD or spawning a loopback event bridge.
  async fn annotate_enable(&self, p: AnnotateToolParams, peer: &Peer<RoleServer>) -> Result<CallToolResult, ErrorData> {
    let s = sess(p.session.as_opt()).to_string();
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
    let s = sess(p.session.as_opt()).to_string();
    let _guard = self.session_guard(&s).await;
    if let Some(page) = self.existing_page(&s).await {
      page.disable_annotations().await;
    }
    Ok(self.ok_text(format!("Visual annotation HUD disabled for session '{s}'.")))
  }

  /// Mode C: closed-loop verification against a queued batch after code edits.
  async fn annotate_verify(&self, p: AnnotateToolParams) -> Result<CallToolResult, ErrorData> {
    let s = sess(p.session.as_opt()).to_string();
    let _guard = self.session_guard(&s).await;
    let store = self.annotation_store(&s);
    let batch = if let Some(id) = p.batch_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
      store
        .get(id)
        .ok_or_else(|| Self::err(format!("Annotation batch '{id}' not found in session '{s}'.")))?
    } else {
      store
        .latest()
        .ok_or_else(|| Self::err(format!("No annotation batches queued in session '{s}' to verify.")))?
    };

    let page = Box::pin(self.page(&s)).await?;
    let verify_opts = VerifyOptions {
      settle_timeout_ms: 3_000,
      check_mobile_overflow: p.check_mobile_overflow.unwrap_or(false),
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
    let s = sess(p.session.as_opt());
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

    // Remote mode rejects non-Chromium backends cleanly.
    let remote_firefox = McpServer::with_options(
      ConnectMode::Launch,
      BackendKind::Bidi,
      true,
      Arc::new(StrictRemoteAnnotateConfig),
    );
    let ff_err = remote_firefox
      .ensure_ready_for_annotate("default", None, false)
      .await
      .expect_err("Remote mode must reject non-Chromium backends");
    assert!(ff_err.message.contains("Chromium"), "{}", ff_err.message);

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
