//! Tells the client what people annotated.

use std::sync::Arc;

use ferridriver::Page;
use ferridriver_annotate::PageAnnotations as _;
use rmcp::ErrorData;

use super::safe_ident;
use crate::server::McpServer;

impl McpServer {
  /// Single-line hint appended to snapshot output when a person is waiting for the agent.
  #[must_use]
  pub(crate) fn pending_annotations_hint(&self, context: &str) -> String {
    let pending = self.state.pending_annotations_count(context);
    let replies = self.state.unread_annotation_replies(context);
    let waiting = match (pending, replies) {
      (0, 0) => return String::new(),
      (batches, 0) => format!("{batches} batch(es)"),
      (0, replies) => format!("{replies} repl(ies)"),
      (batches, replies) => format!("{batches} batch(es), {replies} repl(ies)"),
    };
    format!(
      "\n[Pending visual annotations: {waiting} — annotate(action: \"collect\"), inspect(type: \"annotations\") or browser://session/{context}/annotations]"
    )
  }

  /// Build [`ferridriver_annotate::AnnotateOptions`] respecting sandbox posture
  /// and resolved `artifacts_root`.
  pub(crate) fn build_annotate_options(
    &self,
    prompt: Option<String>,
    timeout_ms: u64,
  ) -> ferridriver_annotate::AnnotateOptions {
    let workspace_root = if self.config.strict_sandbox() {
      None
    } else {
      std::env::current_dir().ok()
    };
    let artifact_dir = self.artifacts_dir.as_ref().map(|d| d.root().to_path_buf());
    ferridriver_annotate::AnnotateOptions {
      prompt,
      timeout_ms,
      workspace_root,
      artifact_dir,
      resolve_sources: true,
      include_causal_context: true,
    }
  }

  /// Publish a finalized visual annotation batch across all active notification
  /// channels for `session`:
  /// 1. MCP `notifications/resources/updated` (`browser://session/{session}/annotations`)
  /// 2. Claude Code `notifications/claude/channel` custom notification (to live channel peers)
  /// 3. Loopback HTTP/SSE [`crate::server::EventBridgeHandle`] (if active for `session`)
  pub fn publish_annotation_batch(&self, session: &str, batch: &ferridriver_annotate::AnnotationBatch) {
    let markdown = crate::tools::diagnostics::format_annotation_batch_for_mcp(self, batch);
    self.publish_feedback(session, batch, &markdown, None);
  }

  /// Publish a person's message about a sent pin on the same channels as a batch.
  pub(crate) fn publish_annotation_reply(&self, session: &str, reply: &ferridriver_annotate::PinReply) {
    let Some(batch) = self.annotation_store(session).get(&reply.batch_id) else {
      return;
    };
    let markdown = crate::tools::diagnostics::format_annotation_reply(self, &batch, &reply.pin);
    self.publish_feedback(session, &batch, &markdown, Some(&reply.pin));
  }

  fn publish_feedback(
    &self,
    session: &str,
    batch: &ferridriver_annotate::AnnotationBatch,
    markdown: &str,
    reply: Option<&ferridriver_annotate::Annotation>,
  ) {
    let uri = format!("browser://session/{session}/annotations");
    self.publish_resource_updated(&uri);
    // An agent waiting in `collect` gets it as the answer; pushing it too would have it
    // handled twice.
    if self.annotation_store(session).is_collecting() {
      return;
    }

    let framed_md = self.redact_str(markdown);
    let mut redacted_json = if self.config.remote_artifacts() {
      let mut stripped = batch.clone();
      crate::tools::diagnostics::strip_host_paths_from_batch(&mut stripped);
      serde_json::to_value(&stripped).unwrap_or(serde_json::Value::Null)
    } else {
      serde_json::to_value(batch).unwrap_or(serde_json::Value::Null)
    };
    self.redact_json(&mut redacted_json);

    let claude_peers = self.state.claude_channel_peers();
    if !claude_peers.is_empty()
      && let Ok(handle) = tokio::runtime::Handle::try_current()
    {
      let notification = rmcp::model::ServerNotification::CustomNotification(rmcp::model::CustomNotification::new(
        "notifications/claude/channel",
        Some(serde_json::json!({
          "content": framed_md,
          "meta": {
            "session": safe_ident(session),
            "batch_id": safe_ident(&batch.id),
            "pins": batch.pins.len().to_string(),
            "event": if reply.is_some() { "annotation_reply" } else { "annotation_batch" },
            "pin": reply.map_or_else(String::new, |pin| pin.number.to_string()),
          }
        })),
      ));
      let state = self.state.clone();
      handle.spawn(async move {
        let mut dead_ids = Vec::new();
        for (peer_id, peer) in claude_peers {
          if peer.is_transport_closed() {
            dead_ids.push(peer_id);
            continue;
          }
          if peer.send_notification(notification.clone()).await.is_err() {
            dead_ids.push(peer_id);
          }
        }
        if !dead_ids.is_empty() {
          state.remove_connected_peers(&dead_ids);
        }
      });
    }

    if let Some(bridge) = self.state.get_event_bridge(session) {
      let _ = bridge.publish(
        batch.id.clone(),
        reply.map(|pin| pin.id.clone()),
        framed_md,
        redacted_json,
      );
    }
  }

  /// Build host-aware notification delivery guidance for `connect(annotate=true)`
  /// and `annotate(action='enable')`, tailored to the caller's client capabilities
  /// and active subscriptions.
  #[must_use]
  pub(crate) fn notification_guidance(
    &self,
    session: &str,
    peer: Option<&rmcp::service::Peer<rmcp::RoleServer>>,
  ) -> String {
    let info = peer.and_then(rmcp::service::Peer::peer_info);
    self.notification_guidance_for_info(session, info.as_deref())
  }

  /// Pure helper for [`Self::notification_guidance`] accepting an explicit
  /// [`rmcp::model::InitializeRequestParams`] (also used by unit tests).
  #[must_use]
  pub(crate) fn notification_guidance_for_info(
    &self,
    session: &str,
    peer_info: Option<&rmcp::model::InitializeRequestParams>,
  ) -> String {
    let uri = format!("browser://session/{session}/annotations");
    let (is_claude_channel, client_name) = if let Some(info) = peer_info {
      let is_claude = self.annotation_mode().is_enabled() && crate::server::state::is_claude_channel_client(info);
      let name = (!info.client_info.name.trim().is_empty()).then(|| info.client_info.name.clone());
      (is_claude, name)
    } else {
      let is_claude = self.annotation_mode().is_enabled() && self.state.has_claude_channel_peer();
      (is_claude, self.state.connected_client_name())
    };

    if is_claude_channel {
      return format!(
        "Notification delivery: Push active via Claude Code channel (notifications/claude/channel) \
         and resource subscription ({uri}). New batches wake you automatically when submitted — \
         no watcher or blocking wait needed. After editing code, call annotate(action='verify')."
      );
    }

    if self.state.has_active_resource_subscriber(&uri) {
      return format!(
        "Notification delivery: MCP resource subscription active on {uri}. \
         New batches push automatically when submitted."
      );
    }

    let client = client_name.as_deref().unwrap_or("unknown");
    let remote_only = self.annotation_mode() == crate::server::AnnotationMode::Remote || self.config.remote_artifacts();
    if remote_only {
      format!(
        "Notification delivery: Client '{client}' has no active MCP push wakeup. Choose the best remote delivery method your host supports:\n\
         - Native MCP push: enable `notifications/claude/channel`, `resources/subscribe` (`{uri}`), or `subscriptions/listen`.\n\
         - Blocking MCP watch: call `annotate(action='collect', session='{session}')` — waits for remote viewer submissions with progress heartbeats.\n\
         - Manual pull anytime: call `inspect(type='annotations', session='{session}')` or read `{uri}`."
      )
    } else if self.config.strict_sandbox() {
      format!(
        "Notification delivery: Client '{client}' has no active MCP push wakeup. \
         Read queued batches anytime via `inspect(type='annotations', session='{session}')` \
         or `{uri}`."
      )
    } else {
      format!(
        "Notification delivery: Client '{client}' has no active MCP push wakeup. Choose the best watcher your host supports:\n\
         - Background shell watcher (recommended when your host supports async background commands — 0% CPU, wakes you immediately on Submit/Queue): run `ferridriver annotate wait --session {session}` in the background.\n\
         - Blocking MCP watch (for MCP-only hosts without background shell, e.g. Zed): call `annotate(action='collect', session='{session}')` — attaches to this live HUD without resetting pins and unblocks on submit.\n\
         - Manual pull anytime: call `inspect(type='annotations', session='{session}')` or read `{uri}`."
      )
    }
  }

  /// Callback publishing batches a person sends while no `collect` call waits for them.
  pub(crate) fn batch_notifier(&self, session: &str) -> ferridriver_annotate::BatchNotifyFn {
    let server = self.clone();
    let session = session.to_string();
    Arc::new(move |feedback| match feedback {
      ferridriver_annotate::Feedback::Batch(batch) => server.publish_annotation_batch(&session, batch),
      ferridriver_annotate::Feedback::Reply(reply) => server.publish_annotation_reply(&session, reply),
    })
  }

  /// Enable the Mode B always-on toggleable visual annotation HUD (`Alt+Shift+A`)
  /// on `page`, wired to `session`'s shared [`ferridriver_annotate::AnnotationStore`],
  /// loopback event bridge, Claude Code channel push, and MCP resource update
  /// notifications (`browser://session/{session}/annotations`).
  pub(crate) async fn enable_annotate_mode_b(
    &self,
    page: &Page,
    session: &str,
    prompt: Option<String>,
  ) -> Result<(), ErrorData> {
    const DEFAULT_MODE_B_TIMEOUT_MS: u64 = 120_000;
    let opts = self.build_annotate_options(prompt, DEFAULT_MODE_B_TIMEOUT_MS);
    let store = self.annotation_store(session);
    let _ = self.ensure_event_bridge(session).await;
    page
      .enable_annotations(opts, Some(store), Some(self.batch_notifier(session)))
      .await
      .map_err(Self::err)
  }

  /// Opens the store of `context` when called: a page nobody annotates must not cost one.
  pub(super) fn annotation_store_source(
    &self,
    context: &str,
  ) -> Arc<dyn Fn() -> Arc<ferridriver_annotate::AnnotationStore> + Send + Sync> {
    let (state, context) = (self.state.clone(), context.to_owned());
    Arc::new(move || state.annotation_store(&context))
  }

  /// Check whether any cached `Page` wrapper belonging to `instance` currently
  /// has an active visual annotation HUD, without launching a browser.
  pub(crate) async fn is_instance_annotating(&self, instance: &str) -> bool {
    let known = self.state.known_instances().await;
    let pages: Vec<Page> = {
      let cache = self
        .page_wrappers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      cache
        .iter()
        .filter(|(k, _)| ferridriver::state::SessionKey::parse_with(k, &known).instance.as_ref() == instance)
        .map(|(_, p)| p.clone())
        .collect()
    };
    for page in pages {
      if page.is_annotating().await {
        return true;
      }
    }
    false
  }

  /// Check whether a cached `Page` wrapper for `context` currently has an active
  /// visual annotation HUD, without launching a browser.
  pub(crate) async fn is_context_annotating(&self, name: &str, instance: &str, ctx_name: &str) -> bool {
    let composite = format!("{instance}:{ctx_name}");
    let pages: Vec<Page> = {
      let cache = self
        .page_wrappers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      let mut out = Vec::new();
      if let Some(p) = cache.get(name) {
        out.push(p.clone());
      }
      if composite != name
        && let Some(p) = cache.get(&composite)
      {
        out.push(p.clone());
      }
      out
    };
    for page in pages {
      if page.is_annotating().await {
        return true;
      }
    }
    false
  }

  /// Keep the HUD of `ferridriver annotate` out of what this server does in a browser it attached
  /// to. A script may use any page of the session, not only the active one.
  pub(super) async fn heed_other_huds(&self, context: &str) {
    let instance = self.state.session_key(context).await.instance.to_string();
    if self.state.instance_is_launched(&instance).await {
      return;
    }
    let pages = self.state.write().await.open_pages(context).map(|(pages, _)| pages);
    for page in pages.iter().flatten() {
      ferridriver_annotate::heed_other_huds(page);
    }
  }
}
