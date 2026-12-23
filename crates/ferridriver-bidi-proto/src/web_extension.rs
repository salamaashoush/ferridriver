//! The `webExtension` module.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallResult {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub extension: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionArchivePath {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionBase64Encoded {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionPath {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ExtensionData {
  #[serde(rename = "archivePath")]
  ArchivePath(ExtensionArchivePath),
  #[serde(rename = "base64")]
  Base64(ExtensionBase64Encoded),
  #[serde(rename = "path")]
  Path(ExtensionPath),
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Install {
  pub extension_data: ExtensionData,
}

impl Command for Install {
  const METHOD: &'static str = "webExtension.install";
  type Response = InstallResult;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Uninstall<'a> {
  pub extension: &'a str,
}

impl Command for Uninstall<'_> {
  const METHOD: &'static str = "webExtension.uninstall";
  type Response = EmptyResponse;
}
