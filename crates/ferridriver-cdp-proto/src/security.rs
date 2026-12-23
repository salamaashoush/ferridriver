//! The `Security` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MixedContentType {
  #[serde(rename = "blockable")]
  Blockable,
  #[serde(rename = "optionally-blockable")]
  OptionallyBlockable,
  #[serde(rename = "none")]
  None,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityState {
  #[serde(rename = "unknown")]
  Unknown,
  #[serde(rename = "neutral")]
  Neutral,
  #[serde(rename = "insecure")]
  Insecure,
  #[serde(rename = "secure")]
  Secure,
  #[serde(rename = "info")]
  Info,
  #[serde(rename = "insecure-broken")]
  InsecureBroken,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unlisted,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetIgnoreCertificateErrors {
  pub ignore: bool,
}

impl Command for SetIgnoreCertificateErrors {
  const METHOD: &'static str = "Security.setIgnoreCertificateErrors";
  type Response = EmptyResponse;
}
