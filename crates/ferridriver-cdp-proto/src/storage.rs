//! The `Storage` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearDataForOrigin<'a> {
  pub origin: &'a str,
  pub storage_types: &'a str,
}

impl Command for ClearDataForOrigin<'_> {
  const METHOD: &'static str = "Storage.clearDataForOrigin";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCookiesResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub cookies: Vec<crate::network::Cookie>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCookies<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for GetCookies<'_> {
  const METHOD: &'static str = "Storage.getCookies";
  type Response = GetCookiesResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCookies<'a> {
  pub cookies: &'a [crate::network::CookieParam],
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for SetCookies<'_> {
  const METHOD: &'static str = "Storage.setCookies";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearCookies<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for ClearCookies<'_> {
  const METHOD: &'static str = "Storage.clearCookies";
  type Response = EmptyResponse;
}
