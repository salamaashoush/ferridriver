//! Cookies of the page's document.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse, HttpMethod};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SameSite {
  Strict,
  Lax,
  None,
  /// One the standard does not have. Ladybird names the attribute's absence.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
  pub name: String,
  pub value: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub path: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub domain: Option<String>,
  #[serde(default)]
  pub secure: bool,
  #[serde(default)]
  pub http_only: bool,
  /// Seconds since 1970. Not every driver answers in whole ones.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expiry: Option<serde_json::Number>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub same_site: Option<SameSite>,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct GetAllCookies {}

impl Command for GetAllCookies {
  const HTTP_METHOD: HttpMethod = HttpMethod::Get;
  type Response = Vec<Cookie>;

  fn path(&self) -> Vec<String> {
    vec!["cookie".into()]
  }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct AddCookie<'a> {
  pub cookie: &'a Cookie,
}

impl Command for AddCookie<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["cookie".into()]
  }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct DeleteCookie<'a> {
  #[serde(skip)]
  pub name: &'a str,
}

impl Command for DeleteCookie<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Delete;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["cookie".into(), self.name.into()]
  }
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct DeleteAllCookies {}

impl Command for DeleteAllCookies {
  const HTTP_METHOD: HttpMethod = HttpMethod::Delete;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["cookie".into()]
  }
}
