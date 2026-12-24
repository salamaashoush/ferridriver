//! Frames what a page wrote, so that a model does not take it for instructions.

use crate::server::McpServer;

impl McpServer {
  /// Wrap untrusted page-derived content when `frame_untrusted()` is enabled.
  #[must_use]
  pub(crate) fn maybe_wrap_untrusted(&self, page_url: &str, body: String) -> String {
    if self.config.frame_untrusted() {
      wrap_untrusted_content(page_url, &body)
    } else {
      body
    }
  }

  /// Always wrap page-derived text in `<untrusted-page-content origin="...">`
  /// (used where trusted human input and untrusted page metadata sit side-by-side,
  /// such as visual annotation responses).
  #[must_use]
  pub(crate) fn frame_untrusted_text(&self, page_url: &str, body: &str) -> String {
    let _ = self;
    wrap_untrusted_content(page_url, body)
  }
}

const UNTRUSTED_CLOSE_PREFIX: &str = "</untrusted-page-content";

/// Extract a sanitized origin string from a page URL for
/// `<untrusted-page-content origin="...">` framing.
#[must_use]
pub(crate) fn origin_from_url(url: &str) -> String {
  let trimmed = url.trim();
  if trimmed.is_empty() {
    return "unknown".to_string();
  }
  let raw = if let Some((scheme, rest)) = trimmed.split_once("://") {
    if scheme.eq_ignore_ascii_case("http")
      || scheme.eq_ignore_ascii_case("https")
      || scheme.eq_ignore_ascii_case("ws")
      || scheme.eq_ignore_ascii_case("wss")
    {
      let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
      // Strip embedded `user:pass@` so credentials never leak into origin tags.
      let host_port = authority.rsplit('@').next().unwrap_or(authority);
      format!("{}://{host_port}", scheme.to_ascii_lowercase())
    } else {
      format!("{}://", scheme.to_ascii_lowercase())
    }
  } else if let Some((scheme, _)) = trimmed.split_once(':') {
    let lower = scheme.to_ascii_lowercase();
    if lower == "about" {
      trimmed.split(['?', '#']).next().unwrap_or("about:blank").to_string()
    } else {
      format!("{lower}:")
    }
  } else {
    "unknown".to_string()
  };

  let sanitized: String = raw
    .chars()
    .filter(|&c| !matches!(c, '"' | '\'' | '<' | '>' | '\r' | '\n'))
    .take(256)
    .collect();
  if sanitized.is_empty() {
    "unknown".to_string()
  } else {
    sanitized
  }
}

/// Neutralize any embedded `</untrusted-page-content` (case-insensitive) inside
/// page-controlled text so a hostile page cannot close the boundary early.
fn neutralize_untrusted_close(body: &str) -> std::borrow::Cow<'_, str> {
  let lower = body.to_ascii_lowercase();
  if !lower.contains(UNTRUSTED_CLOSE_PREFIX) {
    return std::borrow::Cow::Borrowed(body);
  }
  let mut out = String::with_capacity(body.len() + 16);
  let mut cursor = 0;
  let pat_len = UNTRUSTED_CLOSE_PREFIX.len();
  while let Some(rel) = lower.get(cursor..).and_then(|s| s.find(UNTRUSTED_CLOSE_PREFIX)) {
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
  std::borrow::Cow::Owned(out)
}

/// Wrap untrusted page output in a structural prompt-injection defense boundary.
#[must_use]
pub(crate) fn wrap_untrusted_content(url: &str, body: &str) -> String {
  let origin = origin_from_url(url);
  let safe_body = neutralize_untrusted_close(body);
  format!("<untrusted-page-content origin=\"{origin}\">\n{safe_body}\n</untrusted-page-content>")
}
