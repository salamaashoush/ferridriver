//! Elements of the page, or of a native app.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse, HttpMethod};

/// An element, as an answer names it and a script takes it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ElementReference {
  #[serde(rename = "element-6066-11e4-a52e-4f735466cecf")]
  pub id: String,
}

impl From<String> for ElementReference {
  fn from(id: String) -> Self {
    Self { id }
  }
}

/// Where an element is, in CSS pixels, or in points on a device.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Rect {
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
}

/// `using` names a strategy of the standard, or one of Appium's.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct FindElement<'a> {
  pub using: &'a str,
  pub value: &'a str,
}

impl Command for FindElement<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = ElementReference;

  fn path(&self) -> Vec<String> {
    vec!["element".into()]
  }
}

/// The element that has the focus.
#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct GetActiveElement {}

impl Command for GetActiveElement {
  const HTTP_METHOD: HttpMethod = HttpMethod::Get;
  type Response = ElementReference;

  fn path(&self) -> Vec<String> {
    vec!["element".into(), "active".into()]
  }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct GetRect<'a> {
  #[serde(skip)]
  pub element: &'a ElementReference,
}

impl Command for GetRect<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Get;
  type Response = Rect;

  fn path(&self) -> Vec<String> {
    vec!["element".into(), self.element.id.clone(), "rect".into()]
  }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Click<'a> {
  #[serde(skip)]
  pub element: &'a ElementReference,
}

impl Command for Click<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["element".into(), self.element.id.clone(), "click".into()]
  }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Clear<'a> {
  #[serde(skip)]
  pub element: &'a ElementReference,
}

impl Command for Clear<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["element".into(), self.element.id.clone(), "clear".into()]
  }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct SendKeys<'a> {
  #[serde(skip)]
  pub element: &'a ElementReference,
  pub text: &'a str,
  /// The same text as drivers from before the standard take it.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<&'a [&'a str]>,
}

impl Command for SendKeys<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["element".into(), self.element.id.clone(), "value".into()]
  }
}
