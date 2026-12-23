mod android;
mod api;
pub mod browser;
mod capabilities;
mod capture;
mod context;
pub mod element;
mod evaluation;
pub(crate) mod launcher;
mod negotiation;
#[cfg(test)]
mod negotiation_tests;
pub mod page;
mod private_world;
pub mod session;

use crate::error::{FerriError, Result};

pub(crate) use crate::backend::http::{http_client, same_origin};
pub(crate) use android::connect_android_chrome;
pub(crate) use negotiation::connect;

pub(crate) fn session_url(endpoint: &str) -> Result<reqwest::Url> {
  let mut url = reqwest::Url::parse(endpoint)
    .map_err(|e| FerriError::invalid_argument("endpoint", format!("invalid WebDriver endpoint: {e}")))?;
  if !matches!(url.scheme(), "http" | "https") {
    return Err(FerriError::invalid_argument(
      "endpoint",
      "WebDriver requires an HTTP or HTTPS endpoint",
    ));
  }
  let mut path = url.path().trim_end_matches('/').to_string();
  if !path.ends_with("/session") {
    path.push_str("/session");
  }
  url.set_path(&path);
  url.set_fragment(None);
  Ok(url)
}
