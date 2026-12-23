//! The `Security` domain.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub protocol: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cipher: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Certificate {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub subject: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub valid_from: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub valid_until: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub dns_names: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ip_addresses: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Security {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub connection: Option<Connection>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub certificate: Option<Certificate>,
}
