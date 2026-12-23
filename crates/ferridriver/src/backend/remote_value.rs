//! What a protocol says of a value in the page: how it reads in
//! [`ConsoleMessage::text`], as Playwright's `renderPreview` has it
//! (`chromium/crExecutionContext.ts`, `webkit/wkExecutionContext.ts`), and
//! the value itself where it crossed whole.
//!
//! [`ConsoleMessage::text`]: crate::console_message::ConsoleMessage::text

use serde_json::Value;

use crate::protocol::{SerializationContext, SerializedValue, SpecialValue};

/// A number or big integer JSON cannot hold, as the page writes it.
pub(crate) fn unserializable(text: &str) -> Option<SerializedValue> {
  Some(match text {
    "NaN" => SerializedValue::Special(SpecialValue::NaN),
    "Infinity" => SerializedValue::Special(SpecialValue::Infinity),
    "-Infinity" => SerializedValue::Special(SpecialValue::NegInfinity),
    "-0" => SerializedValue::Special(SpecialValue::NegZero),
    other => SerializedValue::BigInt(other.strip_suffix('n')?.to_string()),
  })
}

/// `String(value)` for a JSON primitive.
pub(crate) fn js_string(value: &Value) -> String {
  match value {
    Value::String(text) => text.clone(),
    other => other.to_string(),
  }
}

/// The kinds of a remote object that read in a way of their own.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteKind {
  Node,
  Array,
  Number,
  Undefined,
  Other,
}

/// What a `Runtime.RemoteObject` tells, of CDP or `WebKit`.
#[derive(Clone, Copy)]
pub(crate) struct RemoteTold<'a> {
  pub(crate) kind: RemoteKind,
  pub(crate) value: Option<&'a Value>,
  pub(crate) unserializable: Option<&'a str>,
  pub(crate) description: Option<&'a str>,
}

impl RemoteTold<'_> {
  fn is(self, kind: RemoteKind) -> bool {
    self.kind == kind
  }

  /// The value of anything that is not an object.
  pub(crate) fn value(self) -> SerializedValue {
    // WebKit has `null` for NaN and 0 for -0, and only describes them.
    let special = self
      .unserializable
      .or_else(|| self.description.filter(|_| self.is(RemoteKind::Number)))
      .and_then(unserializable);
    match (special, self.value) {
      (Some(special), _) => special,
      (None, None | Some(Value::Null)) if self.is(RemoteKind::Undefined) => {
        SerializedValue::Special(SpecialValue::Undefined)
      },
      (None, None | Some(Value::Null)) => SerializedValue::Special(SpecialValue::Null),
      (None, Some(value)) => SerializedValue::from_json(value, &mut SerializationContext::default()),
    }
  }

  /// How it reads in a message. `properties` are those of its preview.
  pub(crate) fn preview<'p>(
    self,
    properties: Option<impl Iterator<Item = (&'p str, Option<&'p str>)>>,
  ) -> Option<String> {
    if self.is(RemoteKind::Node) {
      return Some("JSHandle@node".to_string());
    }
    if self.is(RemoteKind::Undefined) {
      return Some("undefined".to_string());
    }
    if self.is(RemoteKind::Number)
      && let Some(number) = self.description
    {
      return Some(number.to_string());
    }
    if let Some(value) = self.value {
      return Some(js_string(value));
    }
    if let Some(value) = self.unserializable {
      return Some(value.to_string());
    }
    match (self.description, properties) {
      (Some("Object"), Some(properties)) => {
        let tokens: Vec<String> = properties
          .map(|(name, value)| format!("{name}: {}", value.unwrap_or("undefined")))
          .collect();
        Some(format!("{{{}}}", tokens.join(", ")))
      },
      (_, Some(properties)) if self.is(RemoteKind::Array) => {
        let entries =
          properties.filter_map(|(name, value)| Some((name.parse().ok()?, value.unwrap_or("undefined").to_string())));
        Some(sparse_array(entries.collect()))
      },
      (description, _) => description.map(str::to_string),
    }
  }
}

/// An array by the places that hold something, with the holes between them.
fn sparse_array(mut entries: Vec<(usize, String)>) -> String {
  entries.sort_by_key(|(index, _)| *index);
  let mut tokens = Vec::with_capacity(entries.len());
  let mut next = 0;
  for (index, value) in entries {
    match index.saturating_sub(next) {
      0 => {},
      1 => tokens.push("empty".to_string()),
      holes => tokens.push(format!("empty x {holes}")),
    }
    tokens.push(value);
    next = index + 1;
  }
  format!("[{}]", tokens.join(", "))
}
