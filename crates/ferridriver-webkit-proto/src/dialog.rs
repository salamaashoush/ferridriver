//! The `Dialog` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavascriptDialogOpeningEvent {
  pub r#type: String,
  pub message: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub default_prompt: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {}

impl Command for Enable {
  const METHOD: &'static str = "Dialog.enable";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandleJavaScriptDialog<'a> {
  pub accept: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub prompt_text: Option<&'a str>,
}

impl Command for HandleJavaScriptDialog<'_> {
  const METHOD: &'static str = "Dialog.handleJavaScriptDialog";
  type Response = EmptyResponse;
}
