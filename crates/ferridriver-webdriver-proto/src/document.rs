//! What a document holds and runs, and pictures of it.

use serde::Serialize;
use serde_json::Value;

use crate::{Command, EmptyResponse, HttpMethod};

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct GetPageSource {}

impl Command for GetPageSource {
  const HTTP_METHOD: HttpMethod = HttpMethod::Get;
  type Response = String;

  fn path(&self) -> Vec<String> {
    vec!["source".into()]
  }
}

/// A PNG of the viewport, in base64.
#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct TakeScreenshot {}

impl Command for TakeScreenshot {
  const HTTP_METHOD: HttpMethod = HttpMethod::Get;
  type Response = String;

  fn path(&self) -> Vec<String> {
    vec!["screenshot".into()]
  }
}

/// Runs `script` as the body of a function called with `args`.
#[derive(Debug, Clone, Serialize)]
pub struct ExecuteSync<'a> {
  pub script: &'a str,
  pub args: &'a [Value],
}

impl Command for ExecuteSync<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  const RUNS_SCRIPT: bool = true;
  type Response = Value;

  fn path(&self) -> Vec<String> {
    vec!["execute".into(), "sync".into()]
  }
}

/// [`ExecuteSync`], answered with what the script gives its last argument, a
/// callback.
#[derive(Debug, Clone, Serialize)]
pub struct ExecuteAsync<'a> {
  pub script: &'a str,
  pub args: &'a [Value],
}

impl Command for ExecuteAsync<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  const RUNS_SCRIPT: bool = true;
  type Response = Value;

  fn path(&self) -> Vec<String> {
    vec!["execute".into(), "async".into()]
  }
}

/// Sizes in centimetres.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PageSize {
  pub width: f64,
  pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Margin {
  pub top: f64,
  pub bottom: f64,
  pub left: f64,
  pub right: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Orientation {
  Landscape,
  Portrait,
}

/// The page as a PDF, in base64.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintPage<'a> {
  pub page: PageSize,
  pub margin: Margin,
  pub scale: f64,
  pub background: bool,
  pub orientation: Orientation,
  pub page_ranges: &'a [&'a str],
}

impl Command for PrintPage<'_> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = String;

  fn path(&self) -> Vec<String> {
    vec!["print".into()]
  }
}

/// Input as action chains, one per source: `A` is `BiDi`'s
/// `input.SourceActions`, which are the same.
#[derive(Debug, Clone, Serialize)]
pub struct PerformActions<'a, A> {
  pub actions: &'a [A],
}

impl<A: Serialize> Command for PerformActions<'_, A> {
  const HTTP_METHOD: HttpMethod = HttpMethod::Post;
  type Response = EmptyResponse;

  fn path(&self) -> Vec<String> {
    vec!["actions".into()]
  }
}
