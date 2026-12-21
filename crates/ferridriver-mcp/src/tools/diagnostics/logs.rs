use ferridriver::observed::ObservedFilter;
use ferridriver::web_error::WebError;
use rmcp::{ErrorData, model::CallToolResult};

use super::{json_pretty, paginate};
use crate::params::InspectParams;
use crate::server::McpServer;

const NETWORK_DETAIL_MAX_BODY_BYTES: usize = 16 * 1024;
const CONSOLE_MAX_MESSAGE_CHARS: usize = 2_000;

fn cap_console_text(text: &str, max_chars: usize) -> String {
  let total_chars = text.chars().count();
  if total_chars <= max_chars {
    return text.to_owned();
  }
  let cut_byte = text.char_indices().nth(max_chars).map_or(text.len(), |(idx, _)| idx);
  let prefix = text.get(..cut_byte).unwrap_or("");
  let omitted = total_chars - max_chars;
  format!("{prefix}… [truncated {omitted} chars]")
}

fn format_page_error_text(err: &WebError) -> String {
  let details = err.error();
  if details.name.is_empty() {
    details.message.clone()
  } else if details.message.is_empty() {
    details.name.clone()
  } else {
    format!("{}: {}", details.name, details.message)
  }
}

fn resolve_lookup_id(id: Option<&str>, index: Option<usize>) -> Result<String, ErrorData> {
  if let Some(raw) = id.map(str::trim).filter(|s| !s.is_empty()) {
    return Ok(raw.to_string());
  }
  if let Some(idx) = index {
    return Ok(idx.to_string());
  }
  Err(McpServer::err(
    "Provide 'id' (or numeric 'index') to inspect a specific entry.",
  ))
}

enum ConsoleEntryRef {
  Console(usize),
  PageError(usize),
}

impl McpServer {
  /// `inspect(type: "console")`: paginated console messages merged with uncaught `pageerror`s.
  pub(crate) async fn diag_console(&self, p: InspectParams) -> Result<CallToolResult, ErrorData> {
    self
      .on_session(p.session.as_opt(), async |s| {
        let handles = self
          .state
          .log_handles_for(&s)
          .await
          .ok_or_else(|| Self::err(format!("Context '{s}' not found")))?;
        let limit = p.limit.unwrap_or(50);
        let level = p.level.unwrap_or_default();
        let needle = p.filter.as_deref().map(str::to_lowercase);

        let page_errors = match self.existing_page(&s).await {
          Some(page) => page.page_errors(ObservedFilter::All),
          None => Vec::new(),
        };

        // Filter and paginate directly against the read-locked console log without
        // cloning the entire `Vec<ConsoleMessage>` up front.
        let (total, offset, items) = {
          let log = handles.console.read().await;
          let error_base = log.len();
          let mut matched = Vec::new();
          for (idx, msg) in log.iter().enumerate() {
            if !level.accepts(msg.type_str()) {
              continue;
            }
            if needle
              .as_deref()
              .is_some_and(|n| !msg.text().to_lowercase().contains(n))
            {
              continue;
            }
            matched.push(ConsoleEntryRef::Console(idx));
          }
          if level.accepts("pageerror") {
            for (err_idx, err) in page_errors.iter().enumerate() {
              if needle
                .as_deref()
                .is_some_and(|n| !format_page_error_text(err).to_lowercase().contains(n))
              {
                continue;
              }
              matched.push(ConsoleEntryRef::PageError(err_idx));
            }
          }

          let (total, offset, page_refs) = paginate(matched, p.offset, limit);
          let mut items = Vec::with_capacity(page_refs.len());
          for entry in page_refs {
            match entry {
              ConsoleEntryRef::Console(idx) => {
                let msg = &log[idx];
                items.push(serde_json::json!({
                  "id": idx,
                  "type": msg.type_str(),
                  "text": cap_console_text(msg.text(), CONSOLE_MAX_MESSAGE_CHARS),
                  "location": msg.location(),
                  "timestamp": msg.timestamp(),
                }));
              },
              ConsoleEntryRef::PageError(err_idx) => {
                let err = &page_errors[err_idx];
                items.push(serde_json::json!({
                  "id": error_base + err_idx,
                  "type": "pageerror",
                  "text": cap_console_text(&format_page_error_text(err), CONSOLE_MAX_MESSAGE_CHARS),
                  "location": err.location(),
                  "timestamp": 0_u64,
                }));
              },
            }
          }
          (total, offset, items)
        };

        let payload = serde_json::json!({
          "total": total,
          "offset": offset,
          "limit": limit,
          "items": items,
        });
        Ok(self.ok_text(json_pretty(&payload)?))
      })
      .await
  }

  /// `inspect(type: "console_detail")`: full detail (including CDP `stackTrace` frames)
  /// for one console or pageerror entry by numeric `id`.
  pub(crate) async fn diag_console_detail(&self, p: InspectParams) -> Result<CallToolResult, ErrorData> {
    let raw_id = resolve_lookup_id(p.id.as_deref(), p.index)?;
    let idx: usize = raw_id.parse().map_err(|_| {
      Self::err(format!(
        "Console entry id '{raw_id}' must be a non-negative integer index."
      ))
    })?;

    self
      .on_session(p.session.as_opt(), async |s| {
        let handles = self
          .state
          .log_handles_for(&s)
          .await
          .ok_or_else(|| Self::err(format!("Context '{s}' not found")))?;

        let (found_msg, console_len) = {
          let log = handles.console.read().await;
          (log.get(idx).cloned(), log.len())
        };

        if let Some(msg) = found_msg {
          let mut detail = msg.to_detail_json();
          if let Some(obj) = detail.as_object_mut() {
            obj.insert("id".to_string(), serde_json::json!(idx));
          }
          return Ok(self.ok_text(json_pretty(&detail)?));
        }

        let page_errors = match self.existing_page(&s).await {
          Some(page) => page.page_errors(ObservedFilter::All),
          None => Vec::new(),
        };
        let err_idx = idx.saturating_sub(console_len);
        if let Some(err) = page_errors.get(err_idx) {
          let details = err.error();
          let payload = serde_json::json!({
            "id": idx,
            "type": "pageerror",
            "name": details.name,
            "message": details.message,
            "text": format_page_error_text(err),
            "stack": details.stack,
            "location": err.location(),
          });
          return Ok(self.ok_text(json_pretty(&payload)?));
        }

        let total = console_len + page_errors.len();
        Err(Self::err(format!(
          "Console entry id {idx} not found (available entries: {total})."
        )))
      })
      .await
  }

  /// `inspect(type: "network")`: paginated HTTP requests with `resource_type`, `filter`, and `summary`.
  pub(crate) async fn diag_network(&self, p: InspectParams) -> Result<CallToolResult, ErrorData> {
    self
      .on_session(p.session.as_opt(), async |s| {
        let handles = self
          .state
          .log_handles_for(&s)
          .await
          .ok_or_else(|| Self::err(format!("Context '{s}' not found")))?;
        let limit = p.limit.unwrap_or(50);
        let needle = p.filter.as_deref().map(str::to_lowercase);
        let rt_filter = p.resource_type.as_deref().map(str::trim).filter(|s| !s.is_empty());

        // Filter & paginate indices first, cloning only the `<= limit` requests on this page.
        let (total, offset, page) = {
          let log = handles.network.read().await;
          let matched_indices: Vec<usize> = log
            .iter()
            .enumerate()
            .filter(|(_, req)| {
              rt_filter.is_none_or(|rt| req.resource_type().eq_ignore_ascii_case(rt))
                && needle.as_deref().is_none_or(|n| req.url().to_lowercase().contains(n))
            })
            .map(|(i, _)| i)
            .collect();
          let (total, offset, page_indices) = paginate(matched_indices, p.offset, limit);
          let page: Vec<_> = page_indices.into_iter().map(|i| log[i].clone()).collect();
          (total, offset, page)
        };

        let summary = p.summary.unwrap_or(false);
        let mut items = Vec::with_capacity(page.len());
        for req in &page {
          if summary {
            items.push(req.to_summary_json().await);
          } else {
            items.push(req.to_diagnostic_json().await);
          }
        }

        let payload = serde_json::json!({
          "total": total,
          "offset": offset,
          "limit": limit,
          "items": items,
        });
        Ok(self.ok_text(json_pretty(&payload)?))
      })
      .await
  }

  /// `inspect(type: "network_detail")`: full request/response headers, timing, security
  /// details, and bounded response body (16 KiB) for one request by `id` or numeric `index`.
  pub(crate) async fn diag_network_detail(&self, p: InspectParams) -> Result<CallToolResult, ErrorData> {
    let lookup = resolve_lookup_id(p.id.as_deref(), p.index)?;

    self
      .on_session(p.session.as_opt(), async |s| {
        let handles = self
          .state
          .log_handles_for(&s)
          .await
          .ok_or_else(|| Self::err(format!("Context '{s}' not found")))?;

        let (req, total) = {
          let log = handles.network.read().await;
          let found = log
            .iter()
            .find(|r| r.id() == lookup)
            .or_else(|| lookup.parse::<usize>().ok().and_then(|idx| log.get(idx)))
            .cloned();
          (found, log.len())
        };

        let Some(req) = req else {
          return Err(Self::err(format!(
            "Network request '{lookup}' not found (total logged requests: {total}). \
             Pass a request 'id' from inspect(type='network', summary=true)."
          )));
        };

        let detail = req.to_detail_json(NETWORK_DETAIL_MAX_BODY_BYTES).await;
        Ok(self.ok_text(json_pretty(&detail)?))
      })
      .await
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn cap_console_text_leaves_short_messages_untouched_and_truncates_utf8_safely() {
    assert_eq!(cap_console_text("hello", 10), "hello");
    assert_eq!(cap_console_text("αβγδε", 5), "αβγδε");
    let capped = cap_console_text("αβγ—🚀日本語", 5);
    assert!(capped.starts_with("αβγ—🚀… [truncated 3 chars]"), "{capped}");
  }
}
