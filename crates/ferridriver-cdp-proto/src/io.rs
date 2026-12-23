//! The `IO` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Close<'a> {
  pub handle: &'a str,
}

impl Command for Close<'_> {
  const METHOD: &'static str = "IO.close";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadResponse {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub base64_encoded: Option<bool>,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub data: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub eof: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Read<'a> {
  pub handle: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub offset: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub size: Option<i64>,
}

impl Command for Read<'_> {
  const METHOD: &'static str = "IO.read";
  type Response = ReadResponse;
}
