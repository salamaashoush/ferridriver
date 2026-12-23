//! Commands and answers of Classic `WebDriver`, as in
//! <https://www.w3.org/TR/webdriver2/>, and the few of Appium's that driving
//! Safari on a device takes.
//!
//! A command names its HTTP method, its path and what it is answered with.

pub use ferridriver_types::protocol::EmptyResponse;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub mod cookies;
pub mod document;
pub mod element;
pub mod navigation;
pub mod session;
pub mod window;

/// HTTP verb used by a Classic `WebDriver` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
  Get,
  Post,
  Delete,
}

impl HttpMethod {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Get => "GET",
      Self::Post => "POST",
      Self::Delete => "DELETE",
    }
  }
}

/// A command of a session, its path relative to `/session/{id}`.
pub trait Command: Serialize {
  const HTTP_METHOD: HttpMethod;
  /// Whether a session's script timeout is for this command.
  const RUNS_SCRIPT: bool = false;
  /// What the `value` of the answer is.
  type Response: DeserializeOwned;

  /// What names the command, and the element or cookie it is for, as
  /// segments of its path.
  fn path(&self) -> Vec<String>;

  /// The timeouts the command sets, which the session has to know of.
  fn timeouts(&self) -> Option<session::SetTimeouts> {
    None
  }
}

/// What a remote end answers a command it did not carry out with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ErrorResponse {
  #[serde(default)]
  pub error: String,
  #[serde(default)]
  pub message: String,
}

/// A time in milliseconds, 0 being any.
fn given(timeout_ms: u64) -> Option<u64> {
  (timeout_ms != 0).then_some(timeout_ms)
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn told<C: Command>(command: &C) -> (&'static str, String, serde_json::Value) {
    let body = serde_json::to_value(command).unwrap();
    (C::HTTP_METHOD.as_str(), command.path().join("/"), body)
  }

  #[test]
  fn commands_have_the_paths_and_bodies_of_the_standard() {
    let url = "https://example.test/";
    assert_eq!(
      told(&navigation::NavigateTo { url }),
      ("POST", "url".into(), json!({ "url": url }))
    );
    assert_eq!(told(&navigation::GetTitle {}), ("GET", "title".into(), json!({})));
    let element = element::ElementReference::from("e1".to_owned());
    let keys = element::SendKeys {
      element: &element,
      text: "x",
      value: None,
    };
    assert_eq!(told(&keys), ("POST", "element/e1/value".into(), json!({ "text": "x" })));
    assert_eq!(
      told(&window::SwitchToFrame { id: Some(&element) }),
      (
        "POST",
        "frame".into(),
        json!({ "id": { "element-6066-11e4-a52e-4f735466cecf": "e1" } })
      )
    );
    assert_eq!(
      told(&window::SwitchToFrame { id: None }),
      ("POST", "frame".into(), json!({ "id": null }))
    );
    assert_eq!(
      told(&cookies::DeleteCookie { name: "a" }),
      ("DELETE", "cookie/a".into(), json!({}))
    );
  }

  #[test]
  fn a_timeout_is_left_set_or_taken_away() {
    assert_eq!(told(&session::SetTimeouts::script(5)).2, json!({ "script": 5 }));
    assert_eq!(told(&session::SetTimeouts::page_load(0)).2, json!({ "pageLoad": null }));
  }

  #[test]
  fn a_cookie_may_come_with_little_or_strangely() {
    let cookies: Vec<cookies::Cookie> = serde_json::from_value(json!([
      { "name": "a", "value": "1" },
      { "name": "b", "value": "2", "expiry": 1_900_000_000.5, "sameSite": "Default", "httpOnly": true },
    ]))
    .unwrap();
    assert_eq!(cookies[0].path, None);
    assert_eq!(cookies[1].same_site, Some(cookies::SameSite::Unknown));
    assert!(cookies[1].http_only);
  }
}
