//! What the crates of the browser protocols have in common: a command that
//! names its method and its answer, whatever protocol it is of.

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;

/// A command, with its method and its answer.
pub trait Command: Serialize {
  const METHOD: &'static str;
  type Response: DeserializeOwned;
}

/// What a browser and its pages tell of by themselves, in one protocol.
pub trait Event: Sized {
  /// The event a notification is. `None` for one this protocol does not
  /// have.
  ///
  /// # Errors
  /// When it does not say what the protocol has it say.
  fn parse(method: &str, params: &[u8]) -> Result<Option<Self>, serde_json::Error>;
}

/// The answer of a command that has nothing to say: `{}`, `null`, or
/// something nobody asked for.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct EmptyResponse;

impl<'de> Deserialize<'de> for EmptyResponse {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    IgnoredAny::deserialize(deserializer).map(|_| Self)
  }
}

/// Reads a value that is there, `null` included: what is left out stands for
/// `undefined`.
///
/// # Errors
/// When what is there is not JSON.
pub fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<serde_json::Value>, D::Error> {
  Deserialize::deserialize(deserializer).map(Some)
}

/// Reads a value a browser may have none of: `null` is its default, as is
/// what is left out.
///
/// # Errors
/// When what is there is something else.
pub fn or_default<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(deserializer: D) -> Result<T, D::Error> {
  Option::deserialize(deserializer).map(Option::unwrap_or_default)
}

/// The name the protocol has for `value`, one of its enums.
#[must_use]
pub fn name_of<T: Serialize>(value: T) -> String {
  match serde_json::to_value(value) {
    Ok(serde_json::Value::String(name)) => name,
    _ => String::new(),
  }
}

/// A command already in words: one of a list of different ones, or one sent
/// often enough to write only once.
#[derive(Debug)]
pub struct Prepared {
  method: &'static str,
  params: Result<Box<RawValue>, serde_json::Error>,
}

impl Prepared {
  #[must_use]
  pub fn new<C: Command>(command: &C) -> Self {
    Self {
      method: C::METHOD,
      params: serde_json::value::to_raw_value(command),
    }
  }

  #[must_use]
  pub fn method(&self) -> &'static str {
    self.method
  }

  /// What the command says.
  ///
  /// # Errors
  /// When it could not be written as JSON.
  pub fn params(&self) -> Result<&RawValue, &serde_json::Error> {
    self.params.as_deref()
  }

  /// The method, and what the command says.
  ///
  /// # Errors
  /// When it could not be written as JSON.
  pub fn into_parts(self) -> Result<(&'static str, Box<RawValue>), serde_json::Error> {
    Ok((self.method, self.params?))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[derive(Serialize)]
  struct Greet<'a> {
    name: &'a str,
  }

  impl Command for Greet<'_> {
    const METHOD: &'static str = "Page.greet";
    type Response = EmptyResponse;
  }

  #[test]
  fn an_empty_answer_may_be_anything() {
    for answer in ["{}", "null", r#"{"ignored":true}"#] {
      assert_eq!(serde_json::from_str::<EmptyResponse>(answer).unwrap(), EmptyResponse);
    }
  }

  #[test]
  fn a_prepared_command_keeps_its_method_and_words() {
    let prepared = Prepared::new(&Greet { name: "sashoush" });
    assert_eq!(prepared.method(), "Page.greet");
    assert_eq!(prepared.params().unwrap().get(), r#"{"name":"sashoush"}"#);
  }
}
