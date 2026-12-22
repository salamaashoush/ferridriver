//! Pure, read-only visual annotation inspection backing `inspect(type: "annotations")`,
//! plus shared MCP formatting that separates trusted human notes from untrusted page metadata.

use std::fmt::Write as _;

use ferridriver_annotate::{
  Annotation, AnnotationBatch, AnnotationBatchState, AnnotationIntent, MessageRole, PinStatus,
};
use rmcp::{ErrorData, model::CallToolResult};

use super::paginate;
use crate::params::{DiagFormat, InspectParams};
use crate::server::{McpServer, sess};

const HUMAN_NOTE_CLOSE_PREFIX: &str = "</human-annotation-note";
const MAX_OUTER_HTML_CHARS: usize = 320;
const MAX_TEXT_CHARS: usize = 240;

fn state_label(state: AnnotationBatchState) -> &'static str {
  match state {
    AnnotationBatchState::Pending => "pending",
    AnnotationBatchState::Acknowledged => "acknowledged",
    AnnotationBatchState::Verified => "verified",
    AnnotationBatchState::Dismissed => "dismissed",
  }
}

fn intent_label(intent: AnnotationIntent) -> &'static str {
  match intent {
    AnnotationIntent::Fix => "fix",
    AnnotationIntent::Layout => "layout",
    AnnotationIntent::Copy => "copy",
    AnnotationIntent::Bug => "bug",
    AnnotationIntent::Question => "question",
  }
}

fn neutralize_human_note_close(body: &str) -> String {
  let lower = body.to_ascii_lowercase();
  if !lower.contains(HUMAN_NOTE_CLOSE_PREFIX) {
    return body.to_owned();
  }
  let mut out = String::with_capacity(body.len() + 16);
  let mut cursor = 0;
  let pat_len = HUMAN_NOTE_CLOSE_PREFIX.len();
  while let Some(rel) = lower.get(cursor..).and_then(|s| s.find(HUMAN_NOTE_CLOSE_PREFIX)) {
    let start = cursor + rel;
    if let Some(before) = body.get(cursor..start) {
      out.push_str(before);
    }
    out.push_str("&lt;");
    if let Some(rest_tag) = body.get(start + 1..start + pat_len) {
      out.push_str(rest_tag);
    }
    cursor = start + pat_len;
  }
  if let Some(tail) = body.get(cursor..) {
    out.push_str(tail);
  }
  out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
  let mut out = String::new();
  for (idx, ch) in text.chars().enumerate() {
    if idx >= max_chars {
      out.push('…');
      break;
    }
    if matches!(ch, '\r' | '\n') {
      out.push(' ');
    } else {
      out.push(ch);
    }
  }
  out
}

/// Strip host filesystem paths from an [`AnnotationBatch`] (preserving `artifact://`
/// resource URIs) when `--remote-artifacts` mode is active.
pub(crate) fn strip_host_paths_from_batch(batch: &mut AnnotationBatch) {
  batch.before_clean_path = None;
  batch.annotated_image_path = None;
  for pin in &mut batch.pins {
    pin.before_clean_path = None;
  }
  if let Some(ref mut verification) = batch.last_verification {
    verification.before_after_path = None;
  }
}

fn status_label(status: PinStatus) -> &'static str {
  match status {
    PinStatus::Open => "open",
    PinStatus::Question => "waiting for the person's answer",
    PinStatus::Resolved => "resolved",
    PinStatus::Dismissed => "declined",
  }
}

/// What was said about `pin`. People's messages carry the same boundary as their notes.
fn write_thread(out: &mut String, pin: &Annotation) {
  if pin.thread.is_empty() {
    return;
  }
  let _ = writeln!(out, "Status: {}", status_label(pin.status));
  for message in &pin.thread {
    let text = neutralize_human_note_close(message.text.trim());
    match message.role {
      MessageRole::Agent => {
        let _ = writeln!(out, "- You: {text}");
      },
      MessageRole::Human => {
        let who = message.author.as_ref().map_or_else(String::new, |author| {
          format!(" ({})", truncate_chars(author.name.trim(), 64))
        });
        let new = if message.delivered { "" } else { " [new]" };
        let _ = writeln!(
          out,
          "- Person{who}{new}: <human-annotation-note>{text}</human-annotation-note>"
        );
      },
    }
  }
}

/// Format a person's message about a pin sent earlier.
pub(crate) fn format_annotation_reply(server: &McpServer, batch: &AnnotationBatch, pin: &Annotation) -> String {
  let mut out = String::new();
  let _ = writeln!(out, "# Reply on `{}` #{}", batch.id, pin.number);
  if pin.trusted_human_input {
    let note = neutralize_human_note_close(pin.note.trim());
    let _ = writeln!(
      out,
      "Original note: <human-annotation-note>{note}</human-annotation-note>"
    );
  }
  write_thread(&mut out, pin);
  let target = pin
    .target
    .exact_selector
    .as_deref()
    .map(|selector| format!("Element: `<{}>` `{selector}`", pin.target.tag));
  if let Some(target) = target {
    out.push_str(&server.frame_untrusted_text(&batch.url, &target));
    out.push('\n');
  }
  let _ = writeln!(
    out,
    "Answer with annotate(action: \"reply\" | \"resolve\" | \"ask\" | \"decline\", batch_id: \"{}\", pin: \"{}\", message: \"...\").",
    batch.id, pin.number
  );
  out
}

/// Format an [`AnnotationBatch`] for MCP tool responses with structural separation:
/// verified `trusted_human_input` notes live inside `<human-annotation-note>`,
/// while all page-derived metadata lives inside `<untrusted-page-content origin="...">`.
#[expect(
  clippy::too_many_lines,
  reason = "formats all provenance tiers with strict trusted/untrusted boundary separation"
)]
pub(crate) fn format_annotation_batch_for_mcp(server: &McpServer, batch: &AnnotationBatch) -> String {
  let mut out = String::with_capacity(1024);
  let _ = writeln!(
    out,
    "# Visual Annotations `{}` ({}, {} pin(s))",
    batch.id,
    state_label(batch.state),
    batch.pins.len()
  );
  if let Some(ref uri) = batch.annotated_image_uri {
    let _ = writeln!(out, "- Annotated screenshot: `{uri}`");
  }
  if let Some(ref uri) = batch.before_clean_uri {
    let _ = writeln!(out, "- Clean baseline screenshot: `{uri}`");
  }
  if batch.tampered {
    let _ = writeln!(out, "- WARNING: Main-World DOM tampering was detected during capture.");
  }

  let mut page_header = String::new();
  let _ = writeln!(
    page_header,
    "URL: {}\nTitle: {}\nViewport: {}x{} @ {:.2}x",
    batch.url, batch.title, batch.viewport_width, batch.viewport_height, batch.device_pixel_ratio
  );
  out.push_str(&server.frame_untrusted_text(&batch.url, page_header.trim_end()));
  out.push('\n');

  for pin in &batch.pins {
    if let Some(ref author) = pin.author
      && !author.name.trim().is_empty()
    {
      let _ = writeln!(
        out,
        "\n## #{} [{}] [by {}]",
        pin.number,
        intent_label(pin.intent),
        truncate_chars(author.name.trim(), 64)
      );
    } else {
      let _ = writeln!(out, "\n## #{} [{}]", pin.number, intent_label(pin.intent));
    }
    let trimmed_note = pin.note.trim();
    if pin.trusted_human_input {
      let safe_note = if trimmed_note.is_empty() {
        "(no note)".to_string()
      } else {
        neutralize_human_note_close(trimmed_note)
      };
      let _ = writeln!(out, "<human-annotation-note>{safe_note}</human-annotation-note>");
    }

    write_thread(&mut out, pin);

    let mut page_meta = String::new();
    if !pin.trusted_human_input {
      let _ = writeln!(
        page_meta,
        "- Unverified note: {}",
        if trimmed_note.is_empty() {
          "(no note)"
        } else {
          trimmed_note
        }
      );
    }

    if let Some(ref url) = pin.page_url
      && *url != batch.url
    {
      let _ = writeln!(page_meta, "- Page: {url}");
    }
    if let Some(ref uri) = pin.drop_crop_artifact {
      let _ = writeln!(page_meta, "- Screenshot of this pin: `{uri}`");
    }
    if !pin.edits.is_empty() {
      out.push_str("Requested changes, tried live by the person (computed before -> after):\n");
      for edit in &pin.edits {
        let _ = writeln!(
          page_meta,
          "- Change `{}`: `{}` -> `{}`",
          edit.property,
          truncate_chars(&edit.before, MAX_TEXT_CHARS),
          truncate_chars(&edit.after, MAX_TEXT_CHARS)
        );
      }
      if let Some(ref uri) = pin.proposed_image_uri {
        let _ = writeln!(page_meta, "- Screenshot with the changes applied: `{uri}`");
      }
    }
    if !pin.strokes.is_empty() {
      let _ = writeln!(
        page_meta,
        "- Drawn by hand: see the pin's strokes on the annotated screenshot"
      );
    }
    for (index, related) in pin.related.iter().enumerate() {
      let _ = write!(
        page_meta,
        "- Also about element {}: `<{}>`",
        index + 2,
        related.target.tag
      );
      if let Some(ref selector) = related.target.exact_selector {
        let _ = write!(page_meta, " `{selector}`");
      }
      if let Some(frame) = related.source.as_ref().and_then(|source| source.component.as_ref()) {
        let file = frame.workspace_file.as_ref().or(frame.untrusted_source_url.as_ref());
        let _ = write!(page_meta, " in `<{}>`", frame.component);
        if let Some(file) = file {
          let _ = write!(page_meta, " ({file}:{})", frame.line.unwrap_or_default());
        }
      }
      page_meta.push('\n');
    }
    if let Some(ref src) = pin.source {
      if let Some(ref fw) = src.framework {
        let _ = writeln!(page_meta, "- Framework: {fw}");
      }
      if let Some(ref comp) = src.component {
        let _ = write!(page_meta, "- Component: `<{}>`", comp.component);
        if let Some(ref file) = comp.workspace_file {
          let _ = write!(page_meta, " (`{file}`");
          if let Some(line) = comp.line {
            let _ = write!(page_meta, ":{line}");
          }
          page_meta.push(')');
        } else if let Some(ref url) = comp.untrusted_source_url {
          let _ = write!(page_meta, " (`{url}`");
          if let Some(line) = comp.line {
            let _ = write!(page_meta, ":{line}");
          }
          page_meta.push(')');
        }
        page_meta.push('\n');
      }
      if !src.owner_stack.is_empty() {
        let chain: Vec<String> = src
          .owner_stack
          .iter()
          .take(5)
          .map(
            |frame| match (&frame.workspace_file, &frame.untrusted_source_url, frame.line) {
              (Some(f), _, Some(l)) => format!("{} ({f}:{l})", frame.component),
              (Some(f), _, None) => format!("{} ({f})", frame.component),
              (None, Some(u), Some(l)) => format!("{} ({u}:{l})", frame.component),
              (None, Some(u), None) => format!("{} ({u})", frame.component),
              _ => frame.component.clone(),
            },
          )
          .collect();
        let _ = writeln!(page_meta, "- Owner stack: {}", chain.join(" -> "));
      }
      if !src.handlers.is_empty() {
        for handler in src.handlers.iter().take(4) {
          let loc = match (&handler.workspace_file, &handler.untrusted_source_url, handler.line) {
            (Some(f), _, Some(l)) => format!(" ({f}:{l})"),
            (Some(f), _, None) => format!(" ({f})"),
            (None, Some(u), Some(l)) => format!(" ({u}:{l})"),
            (None, Some(u), None) => format!(" ({u})"),
            _ => String::new(),
          };
          let _ = writeln!(page_meta, "- Handler `{}` [{}]{loc}", handler.event, handler.source);
        }
      }
    }

    let t = &pin.target;
    if let Some(ref loc) = t.interactive_locator {
      let _ = writeln!(page_meta, "- Locator: `{loc}`");
    }
    if let Some(ref sel) = t.exact_selector {
      let _ = writeln!(page_meta, "- Exact selector: `{sel}`");
    }
    if !t.frame_path.is_empty() {
      let _ = writeln!(page_meta, "- Frame path: `{}`", t.frame_path.join(" >> "));
    }
    let _ = writeln!(
      page_meta,
      "- Element: `<{}>` rect=({:.0},{:.0} {:.0}x{:.0})",
      t.tag, t.rect.x, t.rect.y, t.rect.width, t.rect.height
    );
    if let Some(ref role) = t.role {
      match t.accessible_name.as_deref() {
        Some(name) if !name.is_empty() => {
          let _ = writeln!(
            page_meta,
            "- ARIA: role=`{role}` name=\"{}\"",
            truncate_chars(name, MAX_TEXT_CHARS)
          );
        },
        _ => {
          let _ = writeln!(page_meta, "- ARIA: role=`{role}`");
        },
      }
    }
    if let Some(ref selected) = t.selected_text
      && !selected.trim().is_empty()
    {
      let _ = writeln!(
        page_meta,
        "- Selected text: \"{}\"",
        truncate_chars(selected.trim(), MAX_TEXT_CHARS)
      );
    } else if let Some(ref inner) = t.inner_text
      && !inner.trim().is_empty()
    {
      let _ = writeln!(
        page_meta,
        "- Inner text: \"{}\"",
        truncate_chars(inner.trim(), MAX_TEXT_CHARS)
      );
    }
    if let Some(ref html) = t.outer_html
      && !html.trim().is_empty()
    {
      let _ = writeln!(
        page_meta,
        "- Outer HTML: `{}`",
        truncate_chars(html.trim(), MAX_OUTER_HTML_CHARS)
      );
    }

    if let Some(ref css) = pin.css {
      if !css.classes.is_empty() {
        let _ = writeln!(page_meta, "- Classes: `{}`", css.classes.join(" "));
      }
      if !css.computed.is_empty() {
        let summary: Vec<String> = css.computed.iter().take(10).map(|(k, v)| format!("{k}: {v}")).collect();
        let _ = writeln!(page_meta, "- Computed: {}", summary.join("; "));
      }
      if let Some(ratio) = css.contrast_ratio {
        let _ = writeln!(page_meta, "- Contrast ratio: {ratio:.2}:1");
      }
      if !css.tokens.is_empty() {
        let toks: Vec<String> = css
          .tokens
          .iter()
          .take(6)
          .map(|tok| format!("{}={}", tok.name, tok.value))
          .collect();
        let _ = writeln!(page_meta, "- Design tokens: {}", toks.join(", "));
      }
    }

    if let Some(ref causal) = pin.causal {
      for req in causal.failed_requests.iter().take(3) {
        let _ = writeln!(
          page_meta,
          "- Causal network failure: {} {} ({})",
          req.method, req.url, req.status
        );
      }
      for err in causal.console_errors.iter().take(3) {
        let _ = writeln!(
          page_meta,
          "- Causal console {}: {}",
          err.kind,
          truncate_chars(&err.text, MAX_TEXT_CHARS)
        );
      }
    }

    if !pin.setup_steps.is_empty() {
      let steps: Vec<String> = pin
        .setup_steps
        .iter()
        .map(|step| format!("{} `{}`", step.action, step.selector))
        .collect();
      let _ = writeln!(page_meta, "- Setup steps: {}", steps.join(" -> "));
    }

    if !page_meta.is_empty() {
      out.push_str(&server.frame_untrusted_text(&batch.url, page_meta.trim_end()));
      out.push('\n');
    }
  }

  out
}

impl McpServer {
  /// `inspect(type: "annotations")`: 100% pure, read-only inspection of queued
  /// visual annotation batches for `session` with ZERO browser launch and ZERO
  /// state mutation (`MCP-06` idempotency).
  pub(crate) fn diag_annotations(&self, p: &InspectParams) -> Result<CallToolResult, ErrorData> {
    let s = sess(p.session.as_opt());
    let store = self.annotation_store(s);
    let pending_count = store.pending_count();

    let batches = if let Some(id) = p.id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
      match store.get(id) {
        Some(batch) => vec![batch],
        None => {
          return Err(Self::err(format!(
            "Annotation batch '{id}' not found in session '{s}'."
          )));
        },
      }
    } else {
      store.list()
    };

    let limit = p.limit.unwrap_or(10);
    let (total, offset, mut page) = paginate(batches, p.offset, limit);

    if p.format == Some(DiagFormat::Json) {
      if self.config.remote_artifacts() {
        for batch in &mut page {
          strip_host_paths_from_batch(batch);
        }
      }
      let mut payload = serde_json::json!({
        "session": s,
        "pendingCount": pending_count,
        "total": total,
        "offset": offset,
        "batches": page,
      });
      self.redact_json(&mut payload);
      let rendered = serde_json::to_string_pretty(&payload).map_err(Self::err)?;
      return Ok(self.ok_text(rendered));
    }

    if page.is_empty() {
      return Ok(self.ok_text(format!(
        "No visual annotations queued in session '{s}' (pending: {pending_count})."
      )));
    }

    let mut out = format!(
      "Session `{s}` visual annotations: showing {} of {total} batch(es) (offset {offset}, pending: {pending_count}).\n\n",
      page.len()
    );
    for batch in &page {
      out.push_str(&format_annotation_batch_for_mcp(self, batch));
      out.push('\n');
    }
    Ok(self.ok_text(out))
  }
}
