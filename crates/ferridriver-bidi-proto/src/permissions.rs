//! The `permissions` module.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionDescriptor {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub name: String,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum PermissionState {
  #[serde(rename = "granted")]
  Granted,
  #[serde(rename = "denied")]
  Denied,
  #[serde(rename = "prompt")]
  Prompt,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPermission<'a> {
  pub descriptor: PermissionDescriptor,
  pub state: PermissionState,
  pub origin: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub user_context: Option<&'a str>,
}

impl Command for SetPermission<'_> {
  const METHOD: &'static str = "permissions.setPermission";
  type Response = EmptyResponse;
}
