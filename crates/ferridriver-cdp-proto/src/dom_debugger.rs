//! The `DOMDebugger` domain.

use serde::{Deserialize, Serialize};

use crate::Command;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventListener {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub r#type: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub use_capture: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub passive: bool,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub once: bool,
  pub script_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub line_number: i64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub column_number: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handler: Option<crate::runtime::RemoteObject>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub original_handler: Option<crate::runtime::RemoteObject>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend_node_id: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetEventListenersResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub listeners: Vec<EventListener>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetEventListeners<'a> {
  pub object_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub depth: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pierce: Option<bool>,
}

impl Command for GetEventListeners<'_> {
  const METHOD: &'static str = "DOMDebugger.getEventListeners";
  type Response = GetEventListenersResponse;
}
