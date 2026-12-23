//! The `Heap` domain.

use serde::Serialize;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectGarbage {}

impl Command for CollectGarbage {
  const METHOD: &'static str = "Heap.collectGarbage";
  type Response = EmptyResponse;
}
