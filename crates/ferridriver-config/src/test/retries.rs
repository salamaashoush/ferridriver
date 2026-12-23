//! How often a failed test runs again.

use serde::{Deserialize, Serialize};

use super::RegExpPattern;

/// `retries` as Playwright declares it: `number | { count: number, condition?: RegExp }[]`.
///
/// In TOML a list reads
/// `[{ count = 1 }, { count = 3, condition = { regExp = "Target crashed" } }]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
  untagged,
  expecting = "expected a number of retries or a list of { count, condition } rules"
)]
pub enum Retries {
  Count(u32),
  Rules(Vec<RetryRule>),
}

/// Retries granted to an attempt whose errors match `condition`, or to any
/// failed attempt without one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryRule {
  pub count: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub condition: Option<RegExpPattern>,
}

impl Default for Retries {
  fn default() -> Self {
    Self::Count(0)
  }
}

impl From<u32> for Retries {
  fn from(count: u32) -> Self {
    Self::Count(count)
  }
}

impl Retries {
  /// The most retries any failure can get.
  #[must_use]
  pub fn most(&self) -> u32 {
    self.granted(|_| true)
  }

  /// The retries of the most generous rule whose condition `matches`.
  pub fn granted(&self, matches: impl Fn(&RegExpPattern) -> bool) -> u32 {
    match self {
      Self::Count(count) => *count,
      Self::Rules(rules) => rules
        .iter()
        .filter(|rule| rule.condition.as_ref().is_none_or(&matches))
        .map(|rule| rule.count)
        .max()
        .unwrap_or(0),
    }
  }

  pub fn conditions(&self) -> impl Iterator<Item = &RegExpPattern> {
    let rules: &[RetryRule] = match self {
      Self::Count(_) => &[],
      Self::Rules(rules) => rules,
    };
    rules.iter().filter_map(|rule| rule.condition.as_ref())
  }
}
