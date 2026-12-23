//! The `Heap` domain.

use serde::Serialize;

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gc {}

impl Command for Gc {
  const METHOD: &'static str = "Heap.gc";
  type Response = EmptyResponse;
}
