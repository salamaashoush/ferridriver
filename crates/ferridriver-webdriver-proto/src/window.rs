//! Windows and the frames in them.

use serde::{Deserialize, Serialize};

use crate::element::ElementReference;
use crate::{Command, EmptyResponse, HttpMethod};

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct GetWindowHandle {}

impl Command for GetWindowHandle {
  const HTTP_METHOD: HttpMethod = HttpMethod::Get;
  type Response = String;

  fn path(&self) -> Vec<String> {
    vec!["window".into()]
  }
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct GetWindowHandles {}

impl Command for GetWindowHandles {
  const HTTP_METHOD: HttpMethod = HttpMethod::Get;
  type Response = Vec<String>;

  fn path(&self) -> Vec<String> {
    vec!["window".into(), "handles".into()]
  }
}

/// Answers with the windows that are left.
#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct CloseWindow {}

impl Command for CloseWindow {
  const HTTP_METHOD: HttpMethod = HttpMethod::Delete;
  type Response = Vec<String>;

  fn path(&self) -> Vec<String> {
    vec!["window".into()]
  }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct SwitchToWindow<'a> {
  pub handle: &'a str,
}

impl Command for SwitchToWindow<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["window".into()]
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowType {
  Tab,
  Window,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NewWindowResponse {
  pub handle: String,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct NewWindow {
  pub r#type: WindowType,
}

impl Command for NewWindow {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = NewWindowResponse;

  fn path(&self) -> Vec<String> {
    vec!["window".into(), "new".into()]
  }
}

/// Into the frame of an element, or with none back to the page itself.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct SwitchToFrame<'a> {
  pub id: Option<&'a ElementReference>,
}

impl Command for SwitchToFrame<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["frame".into()]
  }
}

/// The size of the whole window, its frame included.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct SetWindowRect {
  pub width: i64,
  pub height: i64,
}

impl Command for SetWindowRect {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["window".into(), "rect".into()]
  }
}
