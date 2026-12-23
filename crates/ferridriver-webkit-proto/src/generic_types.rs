//! The `GenericTypes` domain.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageFormat {
  #[serde(rename = "png")]
  Png,
  #[serde(rename = "jpeg")]
  Jpeg,
  #[serde(rename = "webp")]
  Webp,
  /// One this protocol does not have.
  #[serde(other)]
  Unknown,
}
