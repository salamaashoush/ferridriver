//! Locator retry classification, lazy Playwright call-log formatting, and cold-path trace span setup.

/// The call-log line for a retried attempt, in Playwright's wording:
/// `error:notinviewport` is "element is outside of the viewport",
/// `error:not<state>` is "element is not <state>".
pub(crate) fn action_log_line(msg: &str) -> String {
  // `server/dom.ts::_retryAction`'s lines for `selectOption`'s markers.
  if msg.contains("error:optionsnotfound") {
    return "did not find some options".to_string();
  }
  if msg.contains("error:optionnotenabled") {
    return "option being selected is not enabled".to_string();
  }
  let Some((_, after)) = msg.split_once("error:not") else {
    return msg.strip_prefix("backend error: ").unwrap_or(msg).to_string();
  };
  let state: String = after
    .chars()
    .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
    .collect();
  match state.as_str() {
    "inviewport" => "element is outside of the viewport".to_string(),
    "connected" => "element is not attached to the DOM".to_string(),
    "non-inert" => "element is inert".to_string(),
    _ => format!("element is not {state}"),
  }
}

/// Cold-path trace span setup for [`retry_resolve!`]. Kept out of the macro's
/// inline state machine so locator action futures stay compact when tracing is
/// inactive.
pub(crate) async fn begin_locator_trace(
  page: &crate::page::Page,
  selector: &str,
  op: &str,
  extra: serde_json::Value,
) -> Option<crate::trace::ActionSpan> {
  let composite = page.context().map(crate::context::BrowserContext::composite);
  let mut params = serde_json::json!({ "selector": selector });
  if let (Some(dst), Some(src)) = (params.as_object_mut(), extra.as_object()) {
    for (k, v) in src {
      dst.insert(k.clone(), v.clone());
    }
  }
  let span = crate::trace::begin_action(
    composite.as_deref(),
    "Locator",
    op,
    Some(format!("page@{}", page.backend_page_id())),
    params,
  );
  if span.is_some() {
    crate::trace::open_action(page.snapshot_before(span).await).await
  } else {
    None
  }
}

struct CallLogInner {
  lines: Vec<String>,
  last_line: String,
}

/// Lazy Playwright `Call log:` builder. Allocates nothing and skips
/// `as_locator` selector parsing unless the action actually traces, retries,
/// aborts, or times out.
pub(crate) struct LazyCallLog<'a> {
  selector: &'a str,
  op_name: &'a str,
  attempted: bool,
  inner: Option<Box<CallLogInner>>,
}

impl<'a> LazyCallLog<'a> {
  pub(crate) fn new(selector: &'a str, op_name: &'a str) -> Self {
    Self {
      selector,
      op_name,
      attempted: false,
      inner: None,
    }
  }

  fn ensure_inner(&mut self) -> &mut CallLogInner {
    let selector = self.selector;
    let op_name = self.op_name;
    let attempted = self.attempted;
    self.inner.get_or_insert_with(|| {
      let mut lines = Vec::with_capacity(if attempted { 2 } else { 1 });
      lines.push(format!(
        "waiting for {}",
        crate::locator_generator::as_locator(selector)
      ));
      if attempted {
        lines.push(format!("attempting {op_name} action"));
      }
      Box::new(CallLogInner {
        lines,
        last_line: String::new(),
      })
    })
  }

  pub(crate) fn waiting_line(&mut self) -> &str {
    self.ensure_inner().lines.first().map_or("", String::as_str)
  }

  pub(crate) fn mark_attempted(&mut self) {
    if !self.attempted {
      self.attempted = true;
      if let Some(inner) = self.inner.as_deref_mut()
        && inner.lines.len() == 1
      {
        inner.lines.push(format!("attempting {} action", self.op_name));
      }
    }
  }

  pub(crate) fn record_retry(&mut self, line: &str) -> bool {
    if self
      .inner
      .as_deref()
      .is_some_and(|inner| line == inner.last_line.as_str())
    {
      return false;
    }
    self.attempted = true;
    let op_name = self.op_name;
    let inner = self.ensure_inner();
    inner.lines.push(format!("  {line}"));
    inner.lines.push(format!("retrying {op_name} action"));
    inner.last_line.clear();
    inner.last_line.push_str(line);
    true
  }

  pub(crate) fn push_aborted(&mut self, error: &crate::error::FerriError) {
    self
      .ensure_inner()
      .lines
      .push(format!("operation was aborted: {error}"));
  }

  pub(crate) fn into_vec(mut self) -> Vec<String> {
    let _ = self.ensure_inner();
    self.inner.map_or_else(Vec::new, |inner| inner.lines)
  }
}

/// Whether a failed attempt is tried again, until the action's timeout:
/// where the element cannot take the action yet, and where it or its
/// document went away under the attempt, a framework having mounted it
/// anew. Playwright's loop resolves and retries both.
///
/// Never once the input was sent, and never for what a script threw.
pub(crate) fn retries(error: &crate::error::FerriError) -> bool {
  use crate::backend::refusal::Refusal;
  matches!(error, crate::error::FerriError::NotActionable(_))
    || matches!(Refusal::of(error), Some(Refusal::NoDocument | Refusal::Stale))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::error::FerriError;

  #[test]
  fn an_attempt_is_tried_again_while_the_element_may_still_come_round() {
    for error in [
      FerriError::not_actionable("error:notvisible"),
      FerriError::not_actionable("<div></div> intercepts pointer events"),
      FerriError::detached("Frame was detached"),
      FerriError::protocol("CDP", "No node with given id found"),
      FerriError::protocol("CDP", "Cannot find context with specified id"),
    ] {
      assert!(retries(&error), "{error}");
    }
    for error in [
      FerriError::strict("li", 3),
      FerriError::timeout_plain(30_000),
      FerriError::target_closed(None),
      FerriError::closed("the page is closed"),
      FerriError::evaluation("Error: the user was not found"),
      FerriError::backend("boom"),
      FerriError::InputSent {
        action: "click".into(),
        message: "No node with given id found".into(),
      },
    ] {
      assert!(!retries(&error), "{error}");
    }
  }

  #[test]
  fn action_log_line_formats_non_inert_as_inert() {
    assert_eq!(action_log_line("error:notnon-inert"), "element is inert");
    assert_eq!(action_log_line("error:notvisible"), "element is not visible");
    assert_eq!(
      action_log_line("error:notconnected"),
      "element is not attached to the DOM"
    );
    assert_eq!(
      action_log_line("error:notinviewport"),
      "element is outside of the viewport"
    );
  }
}
