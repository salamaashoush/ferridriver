//! What a protocol says of a value in the page: how it reads in
//! [`ConsoleMessage::text`], as Playwright's `renderPreview` has it
//! (`chromium/crExecutionContext.ts`, `webkit/wkExecutionContext.ts`,
//! `bidi/bidiExecutionContext.ts`), and the value itself where it crossed
//! whole.
//!
//! [`ConsoleMessage::text`]: crate::console_message::ConsoleMessage::text

use rustc_hash::FxHashMap;
use serde_json::Value;

use crate::protocol::{PropertyEntry, RegExpValue, SerializationContext, SerializedValue, SpecialValue};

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

/// A `WebDriver` `BiDi` `script.RemoteValue`.
pub(crate) fn preview_bidi(remote: &Value) -> String {
  render_bidi(remote, false)
}

fn render_bidi(remote: &Value, nested: bool) -> String {
  let kind = remote.get("type").and_then(Value::as_str).unwrap_or_default();
  let value = remote.get("value");
  let list = value.and_then(Value::as_array);
  let sized = |name: &str| list.map_or_else(|| name.to_string(), |items| format!("{name}({})", items.len()));
  match kind {
    "undefined" | "null" => kind.to_string(),
    "number" | "boolean" | "string" | "date" => value.map_or_default(js_string),
    "bigint" => format!("{}n", value.map_or_default(js_string)),
    "regexp" => {
      let part = |key: &str| {
        value
          .and_then(|v| v.get(key))
          .and_then(Value::as_str)
          .unwrap_or_default()
      };
      format!("/{}/{}", part("pattern"), part("flags"))
    },
    "node" => "JSHandle@node".to_string(),
    "object" if nested => "Object".to_string(),
    "object" => {
      let tokens: Vec<String> = list
        .into_iter()
        .flatten()
        .filter_map(|entry| {
          Some(format!(
            "{}: {}",
            entry.get(0)?.as_str()?,
            render_bidi(entry.get(1)?, true)
          ))
        })
        .collect();
      format!("{{{}}}", tokens.join(", "))
    },
    "array" | "htmlcollection" | "nodelist" => match list {
      Some(items) if !nested => {
        let tokens: Vec<String> = items.iter().map(|item| render_bidi(item, true)).collect();
        format!("[{}]", tokens.join(", "))
      },
      _ => sized("Array"),
    },
    "map" => sized("Map"),
    "set" => sized("Set"),
    "arraybuffer" => "ArrayBuffer".to_string(),
    "error" => "Error".to_string(),
    "function" => "Function".to_string(),
    "generator" => "Generator".to_string(),
    "promise" => "Promise".to_string(),
    "proxy" => "Proxy".to_string(),
    "symbol" => "Symbol()".to_string(),
    "typedarray" => "TypedArray".to_string(),
    "weakmap" => "WeakMap".to_string(),
    "weakset" => "WeakSet".to_string(),
    "window" => "Window".to_string(),
    other => format!("JSHandle@{other}"),
  }
}

/// The value of a `script.RemoteValue`, as Playwright's
/// `bidiDeserializer.ts` reads it.
pub(crate) fn value_of_bidi(remote: &Value) -> SerializedValue {
  BidiReader::default().read(remote)
}

#[derive(Default)]
struct BidiReader {
  ids: SerializationContext,
  /// Objects met before, by the id `BiDi` gives what it sends twice.
  seen: FxHashMap<String, u32>,
}

impl BidiReader {
  /// The id of a collection, or a reference to it if it was read already.
  fn collection(&mut self, remote: &Value) -> Result<u32, SerializedValue> {
    let internal = remote.get("internalId").and_then(Value::as_str);
    if let Some(id) = internal.and_then(|internal| self.seen.get(internal)) {
      return Err(SerializedValue::Reference(*id));
    }
    let id = self.ids.alloc_id();
    if let Some(internal) = internal {
      self.seen.insert(internal.to_string(), id);
    }
    Ok(id)
  }

  fn read(&mut self, remote: &Value) -> SerializedValue {
    let value = remote.get("value");
    let text = value.and_then(Value::as_str);
    let list = value.and_then(Value::as_array).into_iter().flatten();
    match remote.get("type").and_then(Value::as_str).unwrap_or_default() {
      "null" => SerializedValue::Special(SpecialValue::Null),
      "string" => SerializedValue::Str(text.unwrap_or_default().to_string()),
      "boolean" => SerializedValue::Bool(value.and_then(Value::as_bool).unwrap_or_default()),
      "number" => match text.and_then(unserializable) {
        Some(special) => special,
        None => SerializedValue::from_f64(value.and_then(Value::as_f64).unwrap_or_default()),
      },
      "bigint" => SerializedValue::BigInt(text.unwrap_or_default().to_string()),
      "date" => SerializedValue::Date(text.unwrap_or_default().to_string()),
      "regexp" => {
        let part = |key: &str| {
          value
            .and_then(|v| v.get(key))
            .and_then(Value::as_str)
            .unwrap_or_default()
        };
        SerializedValue::RegExp(RegExpValue {
          p: part("pattern").to_string(),
          f: part("flags").to_string(),
        })
      },
      "array" | "htmlcollection" | "nodelist" => match self.collection(remote) {
        Ok(id) => SerializedValue::Array {
          id,
          items: list.map(|item| self.read(item)).collect(),
        },
        Err(reference) => reference,
      },
      "node" => SerializedValue::Str("ref: <Node>".to_string()),
      "" | "undefined" | "function" | "symbol" | "typedarray" => SerializedValue::Special(SpecialValue::Undefined),
      kind => match self.collection(remote) {
        Ok(id) => SerializedValue::Object {
          id,
          // Of a map only its being one crosses.
          entries: list
            .filter(|_| kind == "object")
            .filter_map(|entry| {
              Some(PropertyEntry {
                k: entry.get(0)?.as_str()?.to_string(),
                v: self.read(entry.get(1)?),
              })
            })
            .collect(),
        },
        Err(reference) => reference,
      },
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn bidi_values_read_as_playwright_prints_them() {
    let inner = json!({"type": "object", "value": [["b", {"type": "number", "value": 2}]]});
    for (value, expected) in [
      (
        json!({"type": "object", "value": [["a", {"type": "string", "value": "x"}], ["o", inner]]}),
        "{a: x, o: Object}",
      ),
      (
        json!({"type": "array", "value": [{"type": "null"}, {"type": "array", "value": []}]}),
        "[null, Array(0)]",
      ),
      (json!({"type": "bigint", "value": "5"}), "5n"),
      (json!({"type": "number", "value": "NaN"}), "NaN"),
      (
        json!({"type": "regexp", "value": {"pattern": "x", "flags": "g"}}),
        "/x/g",
      ),
      (
        json!({"type": "map", "value": [[{"type": "null"}, {"type": "null"}]]}),
        "Map(1)",
      ),
      (json!({"type": "set"}), "Set"),
    ] {
      assert_eq!(preview_bidi(&value), expected, "{value}");
    }
  }

  #[test]
  fn bidi_values_are_read_back_as_what_they_were() {
    let shared = json!({"type": "object", "internalId": "x", "value": [["n", {"type": "number", "value": 1}]]});
    let read = value_of_bidi(&json!({"type": "array", "value": [
      shared, {"type": "object", "internalId": "x"}, {"type": "number", "value": "-0"}, {"type": "date", "value": "1970-01-01T00:00:00.000Z"},
    ]}));
    let SerializedValue::Array { items, .. } = read else {
      panic!("an array");
    };
    let SerializedValue::Object { id, entries } = &items[0] else {
      panic!("an object");
    };
    assert_eq!(entries[0].k, "n");
    assert!(matches!(&items[1], SerializedValue::Reference(same) if same == id));
    assert!(matches!(items[2], SerializedValue::Special(SpecialValue::NegZero)));
    assert!(matches!(&items[3], SerializedValue::Date(_)));
  }
}
