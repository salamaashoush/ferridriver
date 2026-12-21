//! Opt-in `annotate` MCP tool for live visual UI annotation (`collect`, `enable`,
//! `disable`, `verify`, `clear`).
//!
//! Deliberately NOT part of `McpServer::tool_router()` or `list_browser_tools()`
//! so default headless MCP sessions keep the exact 14-tool schema under 36,000 B.
//! Advertised and routed dynamically by `server/handler.rs` only when
//! `server.annotate_enabled()` is `true` (`--annotate` or `[mcp] annotate = true`).

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use ferridriver::annotate::{AnnotateOptions, PinVerifyStatus, VerifyOptions, VerifyReport};
use rmcp::{
  ErrorData, RoleServer,
  model::{CallToolResult, ContentBlock, ProgressToken, Resource, Tool, ToolAnnotations},
  service::Peer,
};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::params::SessionParam;
use crate::server::{McpServer, sess};
use crate::tools::diagnostics::format_annotation_batch_for_mcp;

/// Wire name of the opt-in interactive annotation tool.
pub const ANNOTATE_TOOL_NAME: &str = "annotate";

const DEFAULT_COLLECT_TIMEOUT_MS: u64 = 120_000;
const MIN_COLLECT_TIMEOUT_MS: u64 = 5_000;
const MAX_COLLECT_TIMEOUT_MS: u64 = 300_000;
const HEARTBEAT_INTERVAL_SECS: u64 = 5;

/// Workflow actions supported by the opt-in `annotate` tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnnotateAction {
  /// Open the HUD and wait for the human to place pins and submit a batch.
  Collect,
  /// Enable the always-on toggleable floating HUD (`Alt+Shift+A`) on the active page.
  Enable,
  /// Disable the always-on floating HUD on the active page.
  Disable,
  /// Run closed-loop verification against a queued batch after code edits.
  Verify,
  /// Dismiss one batch (`batch_id`) or clear all queued batches for the session.
  Clear,
}

/// Input parameters for the opt-in `annotate` MCP tool.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AnnotateToolParams {
  #[schemars(description = "Annotation workflow action.")]
  pub action: AnnotateAction,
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
    "Interactive live visual UI annotation on a headed Chromium page: collect human pins (`collect`), \
     toggle always-on floating HUD (`enable`/`disable`), verify edits with Before/After diffs (`verify`), \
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

impl McpServer {
  /// Ensure the session targets a headed browser window for interactive visual
  /// annotation. If headless (or not yet launched with a headless default),
  /// automatically bridge to a live loopback discovery descriptor written by
  /// `ferridriver annotate <url>` when not under strict sandbox mode.
  async fn ensure_headed_for_annotate(&self, session: &str) -> Result<(), ErrorData> {
    let key = self.state.session_key(session).await;
    let instance_name = key.instance.to_string();

    let is_headless = if let Some(headless) = self.state.instance_is_headless(&instance_name).await {
      headless
    } else {
      let default_headless = self.state.default_is_headless().await;
      self
        .config
        .instance_overrides(&instance_name)
        .ok()
        .and_then(|ov| ov.headless)
        .unwrap_or(default_headless)
    };

    if !is_headless {
      return Ok(());
    }

    if !self.config.strict_sandbox()
      && let Some(desc) = ferridriver::annotate::read_live_discovery_descriptor()
    {
      match self.state.connect_to_url(&instance_name, &desc.ws_endpoint).await {
        Ok(_) => {
          self.invalidate_context(session);
          self.state.clear_diagnostics(session);
          tracing::info!(
            session = %session,
            instance = %instance_name,
            ws_endpoint = %desc.ws_endpoint,
            "auto-bridged annotate session to discovered headed Chromium window"
          );
          return Ok(());
        },
        Err(err) => {
          return Err(Self::err(format!(
            "Failed to auto-bridge to discovered headed browser at {}: {err}. \
             Run `ferridriver annotate <url>` to launch a fresh headed window, or start MCP with `--headed --annotate`.",
            desc.ws_endpoint
          )));
        },
      }
    }

    Err(Self::err(
      "Visual annotation requires a headed Chromium window, but this session is headless. \
       Run `ferridriver annotate <url>` in a terminal (auto-discovered by MCP in standard mode), \
       or start the MCP server with `--headed --annotate`.",
    ))
  }

  fn build_annotate_options(&self, prompt: Option<String>, timeout_ms: u64) -> AnnotateOptions {
    let workspace_root = if self.config.strict_sandbox() {
      None
    } else {
      std::env::current_dir().ok()
    };
    let artifact_dir = self.artifacts_dir.as_ref().map(|d| d.root().to_path_buf());
    AnnotateOptions {
      prompt,
      timeout_ms,
      workspace_root,
      artifact_dir,
      resolve_sources: true,
      include_causal_context: true,
    }
  }

  /// Dispatch the opt-in `annotate` tool.
  pub(crate) async fn call_annotate_tool(
    &self,
    p: AnnotateToolParams,
    peer: Peer<RoleServer>,
    progress_token: Option<ProgressToken>,
    ct: CancellationToken,
  ) -> Result<CallToolResult, ErrorData> {
    match p.action {
      AnnotateAction::Collect => Box::pin(self.annotate_collect(p, peer, progress_token, ct)).await,
      AnnotateAction::Enable => Box::pin(self.annotate_enable(p)).await,
      AnnotateAction::Disable => Box::pin(self.annotate_disable(p)).await,
      AnnotateAction::Verify => Box::pin(self.annotate_verify(p)).await,
      AnnotateAction::Clear => Ok(self.annotate_clear(&p)?),
    }
  }

  /// Mode A: 3-phase lock-free collection so waiting for human input NEVER
  /// blocks other MCP tools or holds `session_guard`.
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

    // Phase 1 (briefly holds session_guard): ensure headed/bridge, resolve page, activate HUD.
    let (page, collect_session) = {
      let _guard = self.session_guard(&s).await;
      self.ensure_headed_for_annotate(&s).await?;
      let page = Box::pin(self.page(&s)).await?;
      let opts = self.build_annotate_options(p.prompt.clone(), timeout_ms);
      let collect_session = page.begin_annotate_collect(opts).await.map_err(Self::err)?;
      (page, collect_session)
    };
    // `session_guard` is dropped here before Phase 2!

    // Phase 2 (ZERO locks held): await human submit with 5s progress heartbeats.
    let initial_pins = collect_session.pin_count();
    Self::emit_progress(
      &peer,
      progress_token.as_ref(),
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
            &peer,
            progress_token.as_ref(),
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
      let _guard = self.session_guard(&s).await;
      let store = self.annotation_store(&s);
      page
        .finalize_annotate_collect(pending, Some(&store))
        .await
        .map_err(Self::err)?
    };

    let resource_uri = format!("browser://session/{s}/annotations");
    self.publish_resource_updated(&resource_uri);

    let formatted = format_annotation_batch_for_mcp(self, &batch);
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

    Ok(CallToolResult::success(blocks))
  }

  /// Mode B: enable always-on toggleable HUD (`Alt+Shift+A`) wired to session store + update notifications.
  async fn annotate_enable(&self, p: AnnotateToolParams) -> Result<CallToolResult, ErrorData> {
    let s = sess(p.session.as_opt()).to_string();
    let _guard = self.session_guard(&s).await;
    self.ensure_headed_for_annotate(&s).await?;
    let page = Box::pin(self.page(&s)).await?;
    let opts = self.build_annotate_options(p.prompt, DEFAULT_COLLECT_TIMEOUT_MS);
    let store = self.annotation_store(&s);
    let state = self.state.clone();
    let resource_uri = format!("browser://session/{s}/annotations");
    let on_batch: ferridriver::annotate::BatchNotifyFn = Arc::new(move |_batch| {
      state.publish_resource_updated(&resource_uri);
    });
    page
      .enable_annotations(opts, Some(store), Some(on_batch))
      .await
      .map_err(Self::err)?;

    Ok(self.ok_text(format!(
      "Always-on visual annotation HUD enabled for session '{s}'. Toggle with Alt+Shift+A; \
       queued batches publish updates to `browser://session/{s}/annotations` and are readable \
       via `inspect(type: \"annotations\")`."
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
  use super::*;
  use serde_json::json;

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
    assert!(wire.len() < 2_400, "annotate tool schema too large: {} B", wire.len());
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
    }
    Ok(())
  }
}
