//! The `DOM` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveNodeResponse {
  pub object: crate::runtime::RemoteObject,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveNode<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frame_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub execution_context_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub object_group: Option<&'a str>,
}

impl Command for ResolveNode<'_> {
  const METHOD: &'static str = "DOM.resolveNode";
  type Response = ResolveNodeResponse;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DescribeNodeResponse {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub content_frame_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub owner_frame_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DescribeNode<'a> {
  pub object_id: &'a str,
}

impl Command for DescribeNode<'_> {
  const METHOD: &'static str = "DOM.describeNode";
  type Response = DescribeNodeResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollIntoViewIfNeeded<'a> {
  pub object_id: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub rect: Option<Rect>,
}

impl Command for ScrollIntoViewIfNeeded<'_> {
  const METHOD: &'static str = "DOM.scrollIntoViewIfNeeded";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetContentQuadsResponse {
  pub quads: Vec<Vec<f64>>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetContentQuads<'a> {
  pub object_id: &'a str,
}

impl Command for GetContentQuads<'_> {
  const METHOD: &'static str = "DOM.getContentQuads";
  type Response = GetContentQuadsResponse;
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetInputFiles<'a> {
  pub object_id: &'a str,
  pub paths: &'a [String],
}

impl Command for SetInputFiles<'_> {
  const METHOD: &'static str = "DOM.setInputFiles";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RGBAColor {
  pub r: f64,
  pub g: f64,
  pub b: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub a: Option<f64>,
}
