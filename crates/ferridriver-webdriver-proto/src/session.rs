//! The session itself: making one, its timeouts, and Appium's contexts.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Command, EmptyResponse, HttpMethod, given};

/// What a session must have, and alternatives tried in order, each merged
/// with it, for what it should have if the browser can give it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
  pub always_match: Value,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub first_match: Vec<Value>,
}

/// The body of `POST /session`, the one command that has no session yet.
#[derive(Debug, Clone, Serialize)]
pub struct NewSession<'a> {
  pub capabilities: &'a Capabilities,
}

/// A driver may leave out what it has to say. What was made then still has
/// to be deleted.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionResponse {
  #[serde(default)]
  pub session_id: Option<String>,
  #[serde(default)]
  pub capabilities: Option<serde_json::Map<String, Value>>,
}

/// Milliseconds a kind of command may take. `None` leaves one as it is, and
/// `Some(None)` takes its limit away.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
  clippy::option_option,
  reason = "what is left out stays as it is, and what is null is reset"
)]
pub struct SetTimeouts {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub script: Option<Option<u64>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub page_load: Option<Option<u64>>,
}

impl SetTimeouts {
  /// The time a script may take, 0 being any.
  #[must_use]
  pub fn script(timeout_ms: u64) -> Self {
    Self {
      script: Some(given(timeout_ms)),
      page_load: None,
    }
  }

  /// The time a page may take to load, 0 being any.
  #[must_use]
  pub fn page_load(timeout_ms: u64) -> Self {
    Self {
      script: None,
      page_load: Some(given(timeout_ms)),
    }
  }
}

impl Command for SetTimeouts {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["timeouts".into()]
  }

  fn timeouts(&self) -> Option<SetTimeouts> {
    Some(*self)
  }
}

/// Appium: speak to a web view, or to the native app.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct SwitchContext<'a> {
  pub name: &'a str,
}

impl Command for SwitchContext<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["context".into()]
  }
}
