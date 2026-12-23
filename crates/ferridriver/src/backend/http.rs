//! HTTP to a browser or its driver, and what tells their addresses apart.

use crate::error::{FerriError, Result};

pub(crate) fn http_client(headers: Option<&rustc_hash::FxHashMap<String, String>>) -> Result<reqwest::Client> {
  let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
  let mut request_headers = reqwest::header::HeaderMap::new();
  // HTTP/1.1 keeps a connection open by default, but a server that only
  // keeps it open when asked (Ladybird's) leaves the pooled connection
  // unanswered after its first response.
  request_headers.insert(
    reqwest::header::CONNECTION,
    reqwest::header::HeaderValue::from_static("keep-alive"),
  );
  if let Some(headers) = headers {
    for (name, value) in headers {
      let name = reqwest::header::HeaderName::try_from(name)
        .map_err(|e| FerriError::invalid_argument("headers", format!("invalid header name '{name}': {e}")))?;
      let value = reqwest::header::HeaderValue::try_from(value)
        .map_err(|e| FerriError::invalid_argument("headers", format!("invalid value for '{name}': {e}")))?;
      request_headers.insert(name, value);
    }
  }
  client
    .default_headers(request_headers)
    .build()
    .map_err(|e| FerriError::backend(format!("HTTP client setup failed: {e}")))
}

pub(crate) fn same_origin(endpoint: &str, websocket: &str) -> bool {
  let (Ok(endpoint), Ok(mut websocket)) = (reqwest::Url::parse(endpoint), reqwest::Url::parse(websocket)) else {
    return false;
  };
  let scheme = match websocket.scheme() {
    "ws" => "http",
    "wss" => "https",
    _ => return false,
  };
  if websocket.set_scheme(scheme).is_err() {
    return false;
  }
  endpoint.origin() == websocket.origin()
}
