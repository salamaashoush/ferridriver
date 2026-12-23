//! The envelope every message of the `WebKit` protocol comes in. What is
//! inside stays text until someone asks for it by its type.

use ferridriver_webkit_proto::{Event, WebKitEvent};
use serde::Deserialize;
use serde_json::value::RawValue;

/// Top-level message envelope shared by requests, responses and
/// events. Per-target traffic is routed through `pageProxyId`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
  #[serde(default)]
  pub id: Option<i64>,
  #[serde(default)]
  pub method: Option<String>,
  #[serde(default)]
  pub params: Option<Box<RawValue>>,
  #[serde(default)]
  pub result: Option<Box<RawValue>>,
  #[serde(default)]
  pub error: Option<ErrorPayload>,
  #[serde(default)]
  pub page_proxy_id: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct ErrorPayload {
  pub message: String,
  #[serde(default)]
  pub code: Option<i64>,
  #[serde(default)]
  pub data: Option<serde_json::Value>,
}

impl Envelope {
  /// The event of `method`, as text it came with.
  #[must_use]
  pub fn params(&self) -> &str {
    self.params.as_deref().map_or("{}", RawValue::get)
  }

  /// What the envelope tells of, when it is an event this protocol has.
  #[must_use]
  pub fn event(&self) -> Option<WebKitEvent> {
    let method = self.method.as_deref()?;
    match WebKitEvent::parse(method, self.params().as_bytes()) {
      Ok(event) => event,
      Err(error) => {
        tracing::warn!(target: "ferridriver::webkit", method, %error, "an event does not say what the protocol has it say");
        None
      },
    }
  }
}
