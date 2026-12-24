//! Structured error taxonomy for ferridriver's public API.
//!
//! Mirrors Playwright's error shape (`packages/playwright-core/src/client/errors.ts`)
//! so consumers can distinguish classes of failure via [`FerriError::is_timeout_error`]
//! / [`FerriError::is_target_closed_error`] and so NAPI consumers receive an
//! `error.name` that matches Playwright (`"TimeoutError"`, `"TargetClosedError"`).
//!
//! The enum is the single public error type. Internal modules should convert
//! their native errors into a [`FerriError`] variant at the public API boundary.

use thiserror::Error;

/// Every user-facing failure mode in the ferridriver core.
///
/// Any `Display` output of this type is the exact string that flows into
/// `error.message` on the NAPI surface; NAPI consumers use [`FerriError::name`]
/// to dispatch on error class. Keep the message wording aligned with Playwright
/// wherever possible so error-matching tests ported from Playwright keep working.
#[derive(Debug, Error, Clone)]
pub enum FerriError {
  /// Operation did not complete within its deadline. Mirrors Playwright's
  /// `TimeoutError` — message format `"Timeout {timeout_ms}ms exceeded"` with
  /// an optional `"while {operation}"` suffix, then the `Call log:` an
  /// action records while it retries.
  #[error("Timeout {timeout_ms}ms exceeded{}{}", .operation.as_ref().map_or_default(|op| format!(" while {op}")), format_call_log(.call_log))]
  Timeout {
    /// Short phrase describing what was being waited on, e.g. `"navigating to https://..."`.
    operation: Option<String>,
    timeout_ms: u64,
    /// Playwright's `Call log:` lines, in the order the operation logged them.
    call_log: Vec<String>,
  },

  /// Target page, context, browser, or session has been closed. Mirrors
  /// Playwright's `TargetClosedError`.
  #[error("Target page, context or browser has been closed{}", .reason.as_ref().map_or_default(|r| format!(": {r}")))]
  TargetClosed { reason: Option<String> },

  /// Locator resolved to more than one element under strict-mode evaluation.
  /// Playwright raises a plain `Error` with a specific message format; we
  /// surface it as a dedicated variant and mirror the message.
  #[error("strict mode violation: selector {selector:?} resolved to {count} elements")]
  StrictModeViolation { selector: String, count: usize },

  /// Navigation-specific failure (DNS, TLS, `ERR_ABORTED`, etc.).
  #[error("navigation to {url} failed: {message}")]
  Navigation { url: String, message: String },

  /// CDP/BiDi/WebKit protocol error surfaced by the transport layer.
  #[error("protocol error ({method}): {message}")]
  Protocol { method: String, message: String },

  /// Backend-level failure not otherwise classified (launch, connect, pipe
  /// read failure, etc.).
  #[error("backend error: {0}")]
  Backend(String),

  /// Selector string could not be parsed or contains an unknown engine.
  #[error("invalid selector {selector:?}: {reason}")]
  InvalidSelector { selector: String, reason: String },

  /// The selector is valid and matched nothing, which a later attempt
  /// may change: a waiting operation retries it, unlike [`Self::InvalidSelector`].
  #[error("no element found for selector {selector:?}")]
  ElementNotFound { selector: String },

  /// Caller is not connected to any browser target.
  #[error("not connected")]
  NotConnected,

  /// Long-running operation was cancelled by the caller or supervisor.
  #[error("interrupted: {0}")]
  Interrupted(String),

  /// An action's input reached the page, and then the action failed. It is
  /// never tried again: the page may already have acted on the input (a
  /// form submitted), and a second attempt would act on it twice.
  #[error("{action}: the input was sent, then {message}")]
  InputSent { action: String, message: String },

  /// The call's `signal` fired. Mirrors Playwright's `AbortError`:
  /// `message` is the abort reason, or "The operation was aborted" for a
  /// signal that had fired before the call.
  #[error("{message}{}", format_call_log(.call_log))]
  Aborted {
    message: String,
    /// The `AbortSignal::id` that fired.
    signal: u64,
    call_log: Vec<String>,
  },

  /// Caller passed an argument that did not pass validation.
  #[error("invalid argument {name:?}: {reason}")]
  InvalidArgument { name: String, reason: String },

  /// An enumerated option was given a value it does not have. `expected`
  /// lists the ones it does, separated by `|`.
  #[error("{option}: expected one of ({expected})")]
  InvalidOption {
    option: &'static str,
    expected: &'static str,
  },

  /// The context's action gate turned an action down.
  #[error("{action} denied by ActionGate: {reason}")]
  ActionDenied { action: String, reason: String },

  /// The context's action gate holds an action until it is approved out of
  /// band. It has not run.
  #[error("{0}")]
  ApprovalRequired(Box<ApprovalRequired>),

  /// Feature requested is valid Playwright API but not yet implemented for
  /// the active backend.
  #[error("unsupported operation: {0}")]
  Unsupported(String),

  /// A resource whose body was explicitly released was read again —
  /// `apiResponse.dispose()` then `text()`/`json()`/`body()`.
  #[error("{0} has been disposed")]
  Disposed(&'static str),

  /// `page.evaluate` / `locator.evaluate` threw inside the page.
  #[error("evaluation error: {0}")]
  Evaluation(String),

  /// What a page function returned does not fit the type it was asked for.
  #[error("the result {value} does not fit {expected}: {reason}")]
  UnexpectedResult {
    /// The value as text, cut where it is long.
    value: String,
    /// The name of the type.
    expected: String,
    reason: String,
  },

  /// Snapshot read/write/compare failure.
  #[error("snapshot error: {0}")]
  Snapshot(String),

  /// Filesystem / non-CDP I/O error. The original `std::io::Error` is
  /// stringified at conversion time so [`FerriError`] stays `Clone`.
  #[error("io error: {0}")]
  Io(String),

  /// JSON (de)serialization error from the protocol layer. Stringified at
  /// conversion time so [`FerriError`] stays `Clone`.
  #[error("json error: {0}")]
  Json(String),
}

impl FerriError {
  /// Matches Playwright's `isTimeoutError(err)` helper.
  #[must_use]
  pub fn is_timeout_error(&self) -> bool {
    matches!(self, Self::Timeout { .. })
  }

  /// Matches Playwright's `TargetClosedError` detection.
  #[must_use]
  pub fn is_target_closed_error(&self) -> bool {
    matches!(self, Self::TargetClosed { .. })
  }

  /// Matches Playwright's strict-mode violation detection.
  #[must_use]
  pub fn is_strict_mode_violation(&self) -> bool {
    matches!(self, Self::StrictModeViolation { .. })
  }

  /// The `name` attribute mirrored on the JS side via NAPI.
  ///
  /// `"TimeoutError"` / `"TargetClosedError"` match Playwright's names exactly;
  /// everything else reports `"FerriError"` so TS consumers can fall back to
  /// message-based matching without colliding with Playwright class names.
  #[must_use]
  pub fn name(&self) -> &'static str {
    match self {
      Self::Timeout { .. } => "TimeoutError",
      Self::TargetClosed { .. } => "TargetClosedError",
      Self::Aborted { .. } => "AbortError",
      _ => "FerriError",
    }
  }

  /// True for variants whose JS-side counterpart is a dedicated class
  /// instance (`TimeoutError`, `TargetClosedError`). Drives the
  /// `"<Name>: <message>"` prefix convention used at every error boundary
  /// (NAPI, `QuickJS`, reporter strings) so the TS bridge can re-hydrate
  /// the typed class from the prefix.
  #[must_use]
  pub fn has_named_prefix(&self) -> bool {
    matches!(
      self,
      Self::Timeout { .. } | Self::TargetClosed { .. } | Self::Aborted { .. }
    )
  }

  /// Render the error message with the Playwright-style class prefix
  /// for distinguishable variants, plain `Display` output otherwise.
  /// Single source of truth — every boundary helper (`to_napi`,
  /// `TestFailure::from`/`wrap`) routes through this.
  #[must_use]
  pub fn display_named(&self) -> String {
    if self.has_named_prefix() {
      format!("{}: {self}", self.name())
    } else {
      self.to_string()
    }
  }

  /// Builder for [`FerriError::Timeout`] with an operation description.
  #[must_use]
  pub fn timeout(operation: impl Into<String>, timeout_ms: u64) -> Self {
    Self::Timeout {
      operation: Some(operation.into()),
      timeout_ms,
      call_log: Vec::new(),
    }
  }

  /// Builder for [`FerriError::Timeout`] with no operation description.
  #[must_use]
  pub fn timeout_plain(timeout_ms: u64) -> Self {
    Self::Timeout {
      operation: None,
      timeout_ms,
      call_log: Vec::new(),
    }
  }

  /// Attaches an operation's call log to a timeout or abort; other
  /// errors pass through.
  #[must_use]
  pub fn with_call_log(mut self, log: Vec<String>) -> Self {
    if let Self::Timeout { call_log, .. } | Self::Aborted { call_log, .. } = &mut self {
      *call_log = log;
    }
    self
  }

  /// Builder for [`FerriError::StrictModeViolation`].
  #[must_use]
  pub fn strict(selector: impl Into<String>, count: usize) -> Self {
    Self::StrictModeViolation {
      selector: selector.into(),
      count,
    }
  }

  /// Builder for [`FerriError::TargetClosed`] with optional reason.
  #[must_use]
  pub fn target_closed(reason: Option<String>) -> Self {
    Self::TargetClosed { reason }
  }

  /// Builder for [`FerriError::Protocol`].
  #[must_use]
  pub fn protocol(method: impl Into<String>, message: impl Into<String>) -> Self {
    Self::Protocol {
      method: method.into(),
      message: message.into(),
    }
  }

  /// Builder for [`FerriError::InvalidArgument`].
  #[must_use]
  pub fn invalid_argument(name: impl Into<String>, reason: impl Into<String>) -> Self {
    Self::InvalidArgument {
      name: name.into(),
      reason: reason.into(),
    }
  }

  /// Builder for [`FerriError::InvalidSelector`].
  #[must_use]
  pub fn invalid_selector(selector: impl Into<String>, reason: impl Into<String>) -> Self {
    Self::InvalidSelector {
      selector: selector.into(),
      reason: reason.into(),
    }
  }

  /// Builder for [`FerriError::ElementNotFound`].
  #[must_use]
  pub fn element_not_found(selector: impl Into<String>) -> Self {
    Self::ElementNotFound {
      selector: selector.into(),
    }
  }

  /// Builder for [`FerriError::Evaluation`].
  #[must_use]
  pub fn evaluation(message: impl Into<String>) -> Self {
    Self::Evaluation(message.into())
  }

  /// Builder for [`FerriError::Backend`].
  #[must_use]
  pub fn backend(message: impl Into<String>) -> Self {
    Self::Backend(message.into())
  }

  /// Builder for [`FerriError::Unsupported`].
  #[must_use]
  pub fn unsupported(reason: impl Into<String>) -> Self {
    Self::Unsupported(reason.into())
  }

  /// Builder for [`FerriError::Interrupted`].
  #[must_use]
  pub fn interrupted(reason: impl Into<String>) -> Self {
    Self::Interrupted(reason.into())
  }

  /// Builder for [`FerriError::Navigation`].
  #[must_use]
  pub fn navigation(url: impl Into<String>, message: impl Into<String>) -> Self {
    Self::Navigation {
      url: url.into(),
      message: message.into(),
    }
  }

  /// Builder for [`FerriError::Snapshot`].
  #[must_use]
  pub fn snapshot(message: impl Into<String>) -> Self {
    Self::Snapshot(message.into())
  }

  /// True for any [`FerriError::Unsupported`] variant.
  #[must_use]
  pub fn is_unsupported(&self) -> bool {
    matches!(self, Self::Unsupported(_))
  }
}

/// What an action gate holds back, for whoever is to approve it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{action} requires out-of-band approval (approvalId={approval_id}): {reason}")]
pub struct ApprovalRequired {
  pub action: String,
  /// The origin the action would have acted on.
  pub origin: String,
  /// The host's own name for the request.
  pub approval_id: String,
  pub reason: String,
}

fn format_call_log(lines: &[String]) -> String {
  if lines.is_empty() {
    return String::new();
  }
  let mut out = String::from("\nCall log:");
  for line in lines {
    out.push_str("\n  - ");
    out.push_str(line);
  }
  out
}

impl From<std::io::Error> for FerriError {
  fn from(e: std::io::Error) -> Self {
    Self::Io(e.to_string())
  }
}

impl From<serde_json::Error> for FerriError {
  fn from(e: serde_json::Error) -> Self {
    Self::Json(e.to_string())
  }
}

/// Unrouted string errors (subprocess stderr, third-party libraries surfacing
/// `String` errors via `?`) land in [`FerriError::Backend`]. This conversion
/// is permanent — it routes raw strings to a typed variant rather than
/// keeping an `Other`-shaped escape hatch. Modules that can classify their
/// errors (timeouts, protocol failures, unsupported features) build the
/// matching variant explicitly. The `"unsupported:"` prefix is recognised
/// and upgraded to [`FerriError::Unsupported`] so legacy backend code that
/// emitted that sentinel keeps producing the right typed variant.
impl From<String> for FerriError {
  fn from(s: String) -> Self {
    if let Some(reason) = s.strip_prefix("unsupported:") {
      return Self::Unsupported(reason.trim().to_string());
    }
    Self::Backend(s)
  }
}

impl From<&str> for FerriError {
  fn from(s: &str) -> Self {
    if let Some(reason) = s.strip_prefix("unsupported:") {
      return Self::Unsupported(reason.trim().to_string());
    }
    Self::Backend(s.to_string())
  }
}

/// Convenience alias. Every new public API function should return this.
pub type Result<T> = std::result::Result<T, FerriError>;

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn timeout_message_matches_playwright_shape() {
    let err = FerriError::timeout("navigating to https://example.com", 30_000);
    assert_eq!(
      err.to_string(),
      "Timeout 30000ms exceeded while navigating to https://example.com"
    );
    assert_eq!(err.name(), "TimeoutError");
    assert!(err.is_timeout_error());
    assert!(!err.is_target_closed_error());
  }

  #[test]
  fn timeout_message_carries_the_call_log() {
    let err = FerriError::timeout("click", 2000).with_call_log(vec![
      "waiting for locator('button')".into(),
      "  element is outside of the viewport".into(),
    ]);
    assert_eq!(
      err.to_string(),
      "Timeout 2000ms exceeded while click\nCall log:\n  - waiting for locator('button')\n  -   element is outside of the viewport"
    );
    assert_eq!(
      FerriError::backend("x").with_call_log(vec!["y".into()]).to_string(),
      "backend error: x"
    );
  }

  #[test]
  fn timeout_without_operation_omits_while_clause() {
    let err = FerriError::timeout_plain(5_000);
    assert_eq!(err.to_string(), "Timeout 5000ms exceeded");
  }

  #[test]
  fn target_closed_with_reason() {
    let err = FerriError::target_closed(Some("browser crashed".into()));
    assert_eq!(
      err.to_string(),
      "Target page, context or browser has been closed: browser crashed"
    );
    assert_eq!(err.name(), "TargetClosedError");
    assert!(err.is_target_closed_error());
  }

  #[test]
  fn target_closed_without_reason() {
    let err = FerriError::target_closed(None);
    assert_eq!(err.to_string(), "Target page, context or browser has been closed");
  }

  #[test]
  fn strict_mode_violation_reports_selector_and_count() {
    let err = FerriError::strict("button.primary", 3);
    assert_eq!(
      err.to_string(),
      r#"strict mode violation: selector "button.primary" resolved to 3 elements"#
    );
    assert_eq!(err.name(), "FerriError");
    assert!(err.is_strict_mode_violation());
  }

  #[test]
  fn name_dispatch_covers_all_named_variants() {
    assert_eq!(FerriError::timeout_plain(1).name(), "TimeoutError");
    assert_eq!(FerriError::target_closed(None).name(), "TargetClosedError");
    assert_eq!(FerriError::Backend("x".into()).name(), "FerriError");
    assert_eq!(FerriError::NotConnected.name(), "FerriError");
  }

  #[test]
  fn from_string_routes_to_backend_variant() {
    let from_string: FerriError = String::from("legacy").into();
    let from_str: FerriError = "legacy".into();
    assert!(matches!(from_string, FerriError::Backend(ref s) if s == "legacy"));
    assert!(matches!(from_str, FerriError::Backend(ref s) if s == "legacy"));
  }

  #[test]
  fn from_string_unsupported_prefix_routes_to_unsupported_variant() {
    let err: FerriError = String::from("unsupported: pdf on webkit").into();
    assert!(matches!(err, FerriError::Unsupported(ref s) if s == "pdf on webkit"));
  }

  #[test]
  fn ferri_error_is_clone() {
    let err = FerriError::backend("oops");
    let cloned = err.clone();
    assert_eq!(err.to_string(), cloned.to_string());
  }

  #[test]
  fn io_and_json_errors_convert_via_question_mark() {
    fn io_fail() -> Result<()> {
      let _: std::fs::File = std::fs::File::open("/definitely/does/not/exist/ferri-test")?;
      Ok(())
    }
    fn json_fail() -> Result<()> {
      let _: serde_json::Value = serde_json::from_str("{")?;
      Ok(())
    }
    assert!(matches!(io_fail().unwrap_err(), FerriError::Io(_)));
    assert!(matches!(json_fail().unwrap_err(), FerriError::Json(_)));
  }

  #[test]
  fn navigation_error_formats_url_and_message() {
    let err = FerriError::Navigation {
      url: "https://example.com".into(),
      message: "net::ERR_NAME_NOT_RESOLVED".into(),
    };
    assert_eq!(
      err.to_string(),
      "navigation to https://example.com failed: net::ERR_NAME_NOT_RESOLVED"
    );
  }

  #[test]
  fn protocol_error_formats_method() {
    let err = FerriError::protocol("Page.navigate", "session detached");
    assert_eq!(err.to_string(), "protocol error (Page.navigate): session detached");
  }

  #[test]
  fn invalid_argument_quotes_name() {
    let err = FerriError::invalid_argument("timeout", "must be non-negative");
    assert_eq!(err.to_string(), r#"invalid argument "timeout": must be non-negative"#);
  }

  #[test]
  fn invalid_selector_quotes_selector() {
    let err = FerriError::invalid_selector("???", "unknown engine");
    assert_eq!(err.to_string(), r#"invalid selector "???": unknown engine"#);
  }

  #[test]
  fn display_named_prepends_class_for_distinguishable_variants() {
    assert_eq!(
      FerriError::timeout("navigating", 30_000).display_named(),
      "TimeoutError: Timeout 30000ms exceeded while navigating"
    );
    assert_eq!(
      FerriError::target_closed(Some("crashed".into())).display_named(),
      "TargetClosedError: Target page, context or browser has been closed: crashed"
    );
  }

  #[test]
  fn display_named_passes_unnamed_through_verbatim() {
    assert_eq!(
      FerriError::backend("launch failed").display_named(),
      "backend error: launch failed"
    );
    assert_eq!(
      FerriError::strict("button", 3).display_named(),
      r#"strict mode violation: selector "button" resolved to 3 elements"#
    );
  }

  #[test]
  fn has_named_prefix_matches_name() {
    assert!(FerriError::timeout_plain(1).has_named_prefix());
    assert!(FerriError::target_closed(None).has_named_prefix());
    assert!(!FerriError::backend("x").has_named_prefix());
    assert!(!FerriError::strict("s", 2).has_named_prefix());
  }
}
