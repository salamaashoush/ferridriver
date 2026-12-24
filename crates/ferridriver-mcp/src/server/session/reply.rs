//! What a tool answers with: text, snapshots and the list of tabs.

use std::sync::Arc;

use ferridriver::Page;
use rmcp::ErrorData;
use rmcp::model::{CallToolResult, ContentBlock};

use crate::server::McpServer;

/// Default character ceiling for automatic post-action snapshots (`snap()` /
/// `action_ok`) so large SPAs do not dump 30K–50K tokens on `navigate` or
/// `page` calls.
pub(crate) const DEFAULT_AUTO_SNAP_MAX_CHARS: usize = 24_000;
impl McpServer {
  /// Build snapshot text and store `ref_map` for the context.
  /// Uses a 5-second timeout to avoid hanging on unresponsive pages.
  /// Stores the `ref_map` via wait-free `ArcSwap` — never drops updates.
  pub async fn snap(&self, page: &Page, context: &str) -> String {
    let snap_fut = page.snapshot_for_ai().options(ferridriver::snapshot::SnapshotOptions {
      strip_hidden_text: true,
      ..ferridriver::snapshot::SnapshotOptions::default()
    });
    match tokio::time::timeout(std::time::Duration::from_secs(5), snap_fut).await {
      Ok(Ok(result)) => {
        // Wait-free store via cached ArcSwap handle
        if let Some(handle) = self.state.ref_map_handle(context).await {
          handle.store(Arc::new(result.ref_map));
        } else {
          // Fallback: read-lock state to store (context may not be cached yet)
          let state = self.state.read().await;
          state.set_ref_map(context, result.ref_map);
        }
        let capped = cap_auto_snapshot(&result.full, DEFAULT_AUTO_SNAP_MAX_CHARS);
        self.maybe_wrap_untrusted(&page.url(), capped)
      },
      Ok(Err(e)) => format!("\n[snapshot error: {e}]"),
      Err(_) => "\n[snapshot timed out — page may be unresponsive or have a very large DOM]".to_string(),
    }
  }

  /// Action result: description + auto-snapshot.
  ///
  /// Runs the independent post-action reads (`tabs_section`, `snap`,
  /// `webmcp_section`) concurrently after settling to avoid 3 serial
  /// browser round-trips per MCP action.
  ///
  /// # Errors
  ///
  /// Returns an `ErrorData` if snapshot acquisition fails critically
  /// (soft failures produce inline error text instead).
  pub async fn action_ok(&self, page: &Page, context: &str, msg: &str) -> Result<CallToolResult, ErrorData> {
    self.settle(page).await;
    let (tabs, snap, tools) = tokio::join!(
      self.tabs_section(context),
      self.snap(page, context),
      self.webmcp_section(page),
    );
    let hint = self.pending_annotations_hint(context);
    Ok(self.ok_text(format!("{msg}\n\n{tabs}{snap}{tools}{hint}")))
  }

  /// The open tabs of `context`, unless there is exactly one (returns `None`
  /// without issuing `url`/`title` RPCs).
  pub(crate) async fn open_tabs_if_not_single(&self, context: &str) -> Option<Vec<ferridriver::response::TabState>> {
    ferridriver::response::TabState::capture_if_not_single(&self.state.state_arc(), context).await
  }

  /// The sessions beside this one, if any, then `### Open tabs` and a blank line, ahead of a snapshot, as Playwright
  /// MCP lists the tabs beside every snapshot; empty when there is exactly
  /// one tab.
  pub(crate) async fn tabs_section(&self, context: &str) -> String {
    let sessions = self.sessions_section(context).await;
    let Some(tabs) = self.open_tabs_if_not_single(context).await else {
      return sessions;
    };
    let mut response = ferridriver::response::Response::new().with_secrets(self.secrets.clone());
    response.tabs(&tabs);
    let rendered = response.render();
    if rendered.is_empty() {
      sessions
    } else {
      format!("{sessions}{rendered}\n")
    }
  }

  /// Wait until the tabs `context`'s browser has opened so far are listed,
  /// so a report built next names the page the caller's next call acts on:
  /// a click that opens a tab returns before the tab joins its context.
  /// A tab still loading when the navigation timeout runs out is left for
  /// a later call to find, rather than failing what the caller asked for.
  pub(crate) async fn opened_tabs_settled(&self, context: &str) {
    let Ok(page) = Box::pin(self.page(context)).await else {
      return;
    };
    let within = std::time::Duration::from_millis(page.default_navigation_timeout());
    let ctx_ref = ferridriver::context::BrowserContext::new_async(self.state.state_arc(), context.to_owned()).await;
    if let Err(error) = ctx_ref.opened_pages_settled(within).await {
      tracing::debug!(%error, "tabs the call opened are not all listed yet");
    }
  }

  /// Redact all declared and scoped secret values (including dynamic TOTP codes) from a string.
  pub(crate) fn redact_str(&self, input: &str) -> String {
    let first = self.secrets.redact(input);
    if self.scoped_secrets.has_redactions() {
      self.scoped_secrets.redact(&first).into_owned()
    } else {
      first.into_owned()
    }
  }

  /// Redact all declared and scoped secret values (including dynamic TOTP codes) in a JSON document.
  pub(crate) fn redact_json(&self, value: &mut serde_json::Value) {
    self.secrets.redact_json(value);
    self.scoped_secrets.redact_json(value);
  }

  /// A text content block with declared secrets redacted.
  ///
  /// Tools build their replies through this rather than `ContentBlock::text`
  /// directly: redaction that covers only some replies is not redaction, and
  /// a page's own text (an evaluated value, a snapshot, a search hit) is a
  /// routine place for a credential to surface.
  pub(crate) fn text(&self, body: impl Into<String>) -> ContentBlock {
    let raw = body.into();
    ContentBlock::text(self.redact_str(&raw))
  }

  /// A success reply carrying one redacted text block.
  pub(crate) fn ok_text(&self, body: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![self.text(body)])
  }

  /// Emit an MCP progress notification for the in-flight tool call (SEP-2575).
  ///
  /// `token` is the caller's `_meta.progressToken`; a `None` (client did not
  /// opt into progress) or a transport hiccup is silently ignored — progress
  /// is strictly best-effort and never fails the tool. `progress`/`total`
  /// use the same units the tool documents; `message` is a short human note.
  pub(crate) async fn emit_progress(
    peer: &rmcp::service::Peer<rmcp::RoleServer>,
    token: Option<&rmcp::model::ProgressToken>,
    progress: f64,
    total: Option<f64>,
    message: &str,
  ) {
    let Some(token) = token else { return };
    let mut param = rmcp::model::ProgressNotificationParam::new(token.clone(), progress).with_message(message);
    if let Some(total) = total {
      param = param.with_total(total);
    }
    let _ = peer.notify_progress(param).await;
  }
}

/// The first `max_chars` characters of `text` and how many follow, unless it
/// is no longer than that.
pub(crate) fn cut(text: &str, max_chars: usize) -> Option<(&str, usize)> {
  let (end, _) = text.char_indices().nth(max_chars)?;
  let (kept, rest) = text.split_at(end);
  Some((kept, rest.chars().count()))
}

/// Truncate an auto-snapshot cleanly at a UTF-8 char boundary, appending a
/// concise footer directing the caller to `snapshot(selector=..., interactive_only=true)`.
#[must_use]
pub(super) fn cap_auto_snapshot(text: &str, max_chars: usize) -> String {
  let Some((prefix, omitted)) = cut(text, max_chars) else {
    return text.to_string();
  };
  format!(
    "{prefix}\n\n... [auto-snapshot truncated: {omitted} chars omitted (limit: {max_chars}). \
     Use `snapshot(selector=..., interactive_only=true)` to inspect specific regions.]"
  )
}
