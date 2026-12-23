//! Which failures a test's `retries` cover.

use crate::config::Retries;

/// The retries a test has after an attempt that failed with `errors`.
#[must_use]
pub fn granted(retries: &Retries, errors: &[&str]) -> u32 {
  retries.granted(|condition| {
    regex::Regex::new(&condition.inline())
      .is_ok_and(|condition| errors.iter().any(|message| condition.is_match(message)))
  })
}

/// Refuse a condition this runner cannot match, such as one with a lookahead.
///
/// # Errors
///
/// Returns a message that names the condition and what is wrong with it.
pub fn check(retries: &Retries) -> Result<(), String> {
  for condition in retries.conditions() {
    regex::Regex::new(&condition.inline())
      .map_err(|error| format!("retries: condition /{}/ cannot be used: {error}", condition.source))?;
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::{check, granted};
  use crate::config::Retries;

  fn rules(rules: serde_json::Value) -> Retries {
    serde_json::from_value(rules).expect("valid retries")
  }

  #[test]
  fn the_largest_matching_count_applies() {
    let retries = rules(serde_json::json!([
      { "count": 1 },
      { "count": 3, "condition": { "regExp": "target CRASHED", "flags": "i" } },
    ]));
    assert_eq!(retries.most(), 3);
    assert_eq!(granted(&retries, &["expected 1"]), 1);
    assert_eq!(granted(&retries, &["expected 1", "Target crashed"]), 3);
  }

  #[test]
  fn a_failure_no_rule_covers_is_not_retried() {
    let retries = rules(serde_json::json!([{ "count": 2, "condition": { "regExp": "crash" } }]));
    assert_eq!(granted(&retries, &["expected 1"]), 0);
  }

  #[test]
  fn an_unusable_condition_is_refused() {
    let retries = rules(serde_json::json!([{ "count": 2, "condition": { "regExp": "(?=crash)" } }]));
    assert!(check(&retries).is_err_and(|error| error.contains("(?=crash)")));
  }
}
