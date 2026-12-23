//! A value in the page, and where in it something happened, as `BiDi` tells
//! of them. After Playwright's `bidi/bidiExecutionContext.ts` and
//! `bidi/bidiDeserializer.ts`.

use std::fmt::Write as _;

use ferridriver_bidi_proto::script::{
  LocalValue, Number, RemoteKey, RemoteValue, ResultOwnership, SpecialNumber, StackTrace,
};
use rustc_hash::FxHashMap;
use serde_json::Value;

use crate::backend::common::u64_to_u32_saturating;
use crate::console_message::ConsoleMessageLocation;
use crate::error::{FerriError, Result};
use crate::js_handle::{EvaluateResult, HandleRemote, JSHandleBacking};
use crate::protocol::{HandleId, PropertyEntry, RegExpValue, SerializationContext, SerializedValue, SpecialValue};

fn number(value: &Number) -> SerializedValue {
  match value {
    Number::Number(number) => SerializedValue::from_f64(*number),
    Number::SpecialNumber(special) => SerializedValue::Special(match special {
      SpecialNumber::NaN => SpecialValue::NaN,
      SpecialNumber::NegativeZero => SpecialValue::NegZero,
      SpecialNumber::Infinity => SpecialValue::Infinity,
      SpecialNumber::NegativeInfinity => SpecialValue::NegInfinity,
      SpecialNumber::Unknown => SpecialValue::Undefined,
    }),
  }
}

/// How a number reads, as `String(number)`.
fn number_text(value: &Number) -> String {
  match value {
    Number::Number(_) => number(value)
      .to_json_like()
      .map_or_else(String::new, |json| json.to_string()),
    Number::SpecialNumber(special) => ferridriver_types::protocol::name_of(special),
  }
}

fn json_list(items: Option<&Vec<RemoteValue>>) -> Value {
  let items = items.into_iter().flatten();
  Value::Array(items.map(|item| json(item).unwrap_or_default()).collect())
}

fn json_entries(entries: Option<&Vec<(RemoteKey, RemoteValue)>>) -> Value {
  let entries = entries.into_iter().flatten();
  Value::Object(
    entries
      .map(|(key, value)| {
        let key = match key {
          RemoteKey::Text(key) => key.clone(),
          RemoteKey::RemoteValue(key) => key.as_str().unwrap_or_default().to_owned(),
        };
        (key, json(value).unwrap_or_default())
      })
      .collect(),
  )
}

/// The value as plain JSON. `None` for one JSON has nothing for.
pub(super) fn json(value: &RemoteValue) -> Option<Value> {
  Some(match value {
    RemoteValue::String(text) => Value::String(text.value.clone()),
    RemoteValue::Number(value) => number(&value.value).to_json_like().unwrap_or_default(),
    RemoteValue::Boolean(flag) => Value::Bool(flag.value),
    RemoteValue::Bigint(number) => Value::String(number.value.clone()),
    RemoteValue::Date(date) => Value::String(date.value.clone()),
    RemoteValue::Regexp(regexp) => Value::String(regexp_text(regexp)),
    RemoteValue::Array(list) => json_list(list.value.as_ref()),
    RemoteValue::Set(list) => json_list(list.value.as_ref()),
    RemoteValue::Nodelist(list) => json_list(list.value.as_ref()),
    RemoteValue::Htmlcollection(list) => json_list(list.value.as_ref()),
    RemoteValue::Object(object) => json_entries(object.value.as_ref()),
    RemoteValue::Map(map) => json_entries(map.value.as_ref()),
    RemoteValue::Node(node) => {
      let mut told = serde_json::Map::new();
      if let Some(id) = &node.shared_id {
        told.insert("sharedId".to_owned(), id.as_str().into());
      }
      if let Some(node) = &node.value {
        told.insert("nodeType".to_owned(), node.node_type.into());
        for (key, value) in [("localName", &node.local_name), ("nodeValue", &node.node_value)] {
          if let Some(value) = value {
            told.insert(key.to_owned(), value.as_str().into());
          }
        }
      }
      Value::Object(told)
    },
    RemoteValue::Window(window) => serde_json::json!({ "context": window.value.context }),
    _ => return None,
  })
}

fn regexp_text(regexp: &ferridriver_bidi_proto::script::RegExpRemoteValue) -> String {
  let flags = regexp.value.flags.as_deref().unwrap_or_default();
  format!("/{}/{flags}", regexp.value.pattern)
}

/// How the value reads in [`ConsoleMessage::text`], as Playwright's
/// `renderPreview` has it.
///
/// [`ConsoleMessage::text`]: crate::console_message::ConsoleMessage::text
pub(super) fn preview(value: &RemoteValue) -> String {
  render(value, false)
}

fn render(value: &RemoteValue, nested: bool) -> String {
  let named = match value {
    RemoteValue::Undefined => "undefined",
    RemoteValue::Null => "null",
    RemoteValue::Node(_) => "JSHandle@node",
    RemoteValue::Arraybuffer(_) => "ArrayBuffer",
    RemoteValue::Error(_) => "Error",
    RemoteValue::Function(_) => "Function",
    RemoteValue::Generator(_) => "Generator",
    RemoteValue::Promise(_) => "Promise",
    RemoteValue::Proxy(_) => "Proxy",
    RemoteValue::Symbol(_) => "Symbol()",
    RemoteValue::Typedarray(_) => "TypedArray",
    RemoteValue::Weakmap(_) => "WeakMap",
    RemoteValue::Weakset(_) => "WeakSet",
    RemoteValue::Window(_) => "Window",
    RemoteValue::Unknown => "JSHandle@object",
    RemoteValue::String(text) => return text.value.clone(),
    RemoteValue::Number(value) => return number_text(&value.value),
    RemoteValue::Boolean(flag) => return flag.value.to_string(),
    RemoteValue::Bigint(number) => return format!("{}n", number.value),
    RemoteValue::Date(date) => return date.value.clone(),
    RemoteValue::Regexp(regexp) => return regexp_text(regexp),
    RemoteValue::Array(list) => return render_list(list.value.as_deref(), nested),
    RemoteValue::Nodelist(list) => return render_list(list.value.as_deref(), nested),
    RemoteValue::Htmlcollection(list) => return render_list(list.value.as_deref(), nested),
    RemoteValue::Map(map) => return sized("Map", map.value.as_deref()),
    RemoteValue::Set(set) => return sized("Set", set.value.as_deref()),
    RemoteValue::Object(_) if nested => "Object",
    RemoteValue::Object(object) => {
      let entries = object.value.iter().flatten();
      let tokens: Vec<String> = entries
        .filter_map(|(key, value)| match key {
          RemoteKey::Text(key) => Some(format!("{key}: {}", render(value, true))),
          RemoteKey::RemoteValue(_) => None,
        })
        .collect();
      return format!("{{{}}}", tokens.join(", "));
    },
  };
  named.to_owned()
}

fn sized<T>(name: &str, items: Option<&[T]>) -> String {
  items.map_or_else(|| name.to_owned(), |items| format!("{name}({})", items.len()))
}

fn render_list(items: Option<&[RemoteValue]>, nested: bool) -> String {
  match items {
    Some(items) if !nested => {
      let tokens: Vec<String> = items.iter().map(|item| render(item, true)).collect();
      format!("[{}]", tokens.join(", "))
    },
    items => sized("Array", items),
  }
}

/// The value itself, where it crossed whole.
pub(super) fn value_of(value: &RemoteValue) -> SerializedValue {
  Reader::default().read(value)
}

#[derive(Default)]
struct Reader {
  ids: SerializationContext,
  /// Objects met before, by the id `BiDi` gives what it sends twice.
  seen: FxHashMap<String, u32>,
}

impl Reader {
  /// The id of a collection, or a reference to it if it was read already.
  fn collection(&mut self, internal: Option<&String>) -> std::result::Result<u32, SerializedValue> {
    if let Some(id) = internal.and_then(|internal| self.seen.get(internal)) {
      return Err(SerializedValue::Reference(*id));
    }
    let id = self.ids.alloc_id();
    if let Some(internal) = internal {
      self.seen.insert(internal.clone(), id);
    }
    Ok(id)
  }

  fn list(&mut self, internal: Option<&String>, items: Option<&Vec<RemoteValue>>) -> SerializedValue {
    match self.collection(internal) {
      Ok(id) => SerializedValue::Array {
        id,
        items: items.into_iter().flatten().map(|item| self.read(item)).collect(),
      },
      Err(reference) => reference,
    }
  }

  fn object(&mut self, internal: Option<&String>, entries: Option<&Vec<(RemoteKey, RemoteValue)>>) -> SerializedValue {
    match self.collection(internal) {
      Ok(id) => SerializedValue::Object {
        id,
        entries: entries
          .into_iter()
          .flatten()
          .filter_map(|(key, value)| match key {
            RemoteKey::Text(key) => Some(PropertyEntry {
              k: key.clone(),
              v: self.read(value),
            }),
            RemoteKey::RemoteValue(_) => None,
          })
          .collect(),
      },
      Err(reference) => reference,
    }
  }

  fn read(&mut self, value: &RemoteValue) -> SerializedValue {
    match value {
      RemoteValue::Null => SerializedValue::Special(SpecialValue::Null),
      RemoteValue::String(text) => SerializedValue::Str(text.value.clone()),
      RemoteValue::Boolean(flag) => SerializedValue::Bool(flag.value),
      RemoteValue::Number(value) => number(&value.value),
      RemoteValue::Bigint(number) => SerializedValue::BigInt(number.value.clone()),
      RemoteValue::Date(date) => SerializedValue::Date(date.value.clone()),
      RemoteValue::Regexp(regexp) => SerializedValue::RegExp(RegExpValue {
        p: regexp.value.pattern.clone(),
        f: regexp.value.flags.clone().unwrap_or_default(),
      }),
      RemoteValue::Array(list) => self.list(list.internal_id.as_ref(), list.value.as_ref()),
      RemoteValue::Nodelist(list) => self.list(list.internal_id.as_ref(), list.value.as_ref()),
      RemoteValue::Htmlcollection(list) => self.list(list.internal_id.as_ref(), list.value.as_ref()),
      RemoteValue::Node(_) => SerializedValue::Str("ref: <Node>".to_owned()),
      RemoteValue::Object(object) => self.object(object.internal_id.as_ref(), object.value.as_ref()),
      // Of the others only their being objects crosses.
      RemoteValue::Map(it) => self.object(it.internal_id.as_ref(), None),
      RemoteValue::Set(it) => self.object(it.internal_id.as_ref(), None),
      RemoteValue::Weakmap(it) => self.object(it.internal_id.as_ref(), None),
      RemoteValue::Weakset(it) => self.object(it.internal_id.as_ref(), None),
      RemoteValue::Generator(it) => self.object(it.internal_id.as_ref(), None),
      RemoteValue::Error(it) => self.object(it.internal_id.as_ref(), None),
      RemoteValue::Proxy(it) => self.object(it.internal_id.as_ref(), None),
      RemoteValue::Promise(it) => self.object(it.internal_id.as_ref(), None),
      RemoteValue::Arraybuffer(it) => self.object(it.internal_id.as_ref(), None),
      RemoteValue::Window(it) => self.object(it.internal_id.as_ref(), None),
      RemoteValue::Undefined
      | RemoteValue::Function(_)
      | RemoteValue::Symbol(_)
      | RemoteValue::Typedarray(_)
      | RemoteValue::Unknown => SerializedValue::Special(SpecialValue::Undefined),
    }
  }
}

/// What a `JSHandle` of the value holds: the object where the browser kept
/// it, or the value itself. A node goes by its shared id, and an object by
/// its handle alone, for a handle given as a shared id is "no such node".
pub(super) fn backing(value: &RemoteValue) -> JSHandleBacking {
  match (value.shared_id(), value.handle()) {
    (None, None) => JSHandleBacking::Value(value_of(value)),
    (shared_id, handle) => JSHandleBacking::Remote(HandleRemote::Bidi {
      shared_id: shared_id.unwrap_or_default().to_owned(),
      handle: handle.map(str::to_owned),
    }),
  }
}

/// What the utility script answered with. It sends a value as the JSON of
/// ours, and nothing for `undefined`.
pub(super) fn evaluated(result: &RemoteValue, by_value: bool) -> Result<EvaluateResult> {
  if by_value {
    return Ok(EvaluateResult::Value(crate::worker::decode_evaluation(
      json(result).unwrap_or_default(),
    )?));
  }
  Ok(EvaluateResult::Handle(backing(result), result.shared_id().is_some()))
}

/// Whether the page keeps what a script answers with.
pub(super) fn kept(by_value: bool) -> ResultOwnership {
  if by_value {
    ResultOwnership::None
  } else {
    ResultOwnership::Root
  }
}

/// The arguments of the utility script's wrapper, its handles last.
pub(super) fn utility_arguments(
  is_function: Option<bool>,
  returns_value: bool,
  source: &str,
  args: &[SerializedValue],
  handles: &[HandleId],
) -> Result<Vec<LocalValue>> {
  let count = u32::try_from(args.len()).map_err(|_| FerriError::invalid_argument("arg", "too many arguments"))?;
  let mut arguments = vec![
    is_function.map_or(LocalValue::Undefined, LocalValue::from),
    returns_value.into(),
    source.into(),
    f64::from(count).into(),
    serde_json::to_string(args)?.into(),
  ];
  for handle in handles {
    arguments.push(match handle {
      // What the page keeps can be anything. A shared id is only ever a
      // node's.
      HandleId::Bidi {
        handle: Some(handle), ..
      } => LocalValue::object(handle),
      HandleId::Bidi { shared_id, .. } if !shared_id.is_empty() => LocalValue::node(shared_id),
      _ => {
        return Err(FerriError::invalid_argument(
          "handles",
          "a handle belongs to its own realm and cannot be passed to another",
        ));
      },
    });
  }
  Ok(arguments)
}

/// Where the innermost frame of `stack` is, or the start of nowhere, as
/// `bidiPage.ts` has it.
pub(super) fn location(stack: Option<&StackTrace>) -> ConsoleMessageLocation {
  match stack.and_then(|stack| stack.call_frames.first()) {
    Some(frame) => ConsoleMessageLocation {
      url: frame.url.clone(),
      line_number: u64_to_u32_saturating(frame.line_number),
      column_number: u64_to_u32_saturating(frame.column_number),
    },
    None => ConsoleMessageLocation {
      url: String::new(),
      line_number: 1,
      column_number: 1,
    },
  }
}

/// The `error.stack` of an error reported as `text`: its places count from
/// one, where `BiDi` counts from zero.
pub(super) fn error_stack(text: &str, stack: Option<&StackTrace>) -> String {
  let mut out = text.to_owned();
  for frame in stack.into_iter().flat_map(|stack| &stack.call_frames) {
    let (url, line, column) = (&frame.url, frame.line_number + 1, frame.column_number + 1);
    let _ = if frame.function_name.is_empty() {
      write!(out, "\n    at {url}:{line}:{column}")
    } else {
      write!(out, "\n    at {} ({url}:{line}:{column})", frame.function_name)
    };
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn told(value: Value) -> RemoteValue {
    serde_json::from_value(value).unwrap()
  }

  #[test]
  fn values_read_as_playwright_prints_them() {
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
      (json!({"type": "number", "value": 1.5}), "1.5"),
      (json!({"type": "number", "value": 3}), "3"),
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
      assert_eq!(preview(&told(value.clone())), expected, "{value}");
    }
  }

  #[test]
  fn values_are_read_back_as_what_they_were() {
    let shared = json!({"type": "object", "internalId": "x", "value": [["n", {"type": "number", "value": 1}]]});
    let read = value_of(&told(json!({"type": "array", "value": [
      shared, {"type": "object", "internalId": "x"}, {"type": "number", "value": "-0"}, {"type": "date", "value": "1970-01-01T00:00:00.000Z"},
    ]})));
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

  #[test]
  fn json_keeps_whole_numbers_whole() {
    let value = told(json!({"type": "object", "value": [
      ["n", {"type": "number", "value": 1}], ["f", {"type": "function"}],
      ["m", {"type": "map", "value": [[{"type": "string", "value": "k"}, {"type": "boolean", "value": true}]]}],
    ]}));
    assert_eq!(json(&value), Some(json!({ "n": 1, "f": null, "m": { "k": true } })));
    assert_eq!(json(&RemoteValue::Undefined), None);
  }

  #[test]
  fn a_handle_is_what_the_browser_kept_or_the_value() {
    let object = told(json!({"type": "object", "handle": "h1"}));
    assert!(matches!(
      backing(&object),
      JSHandleBacking::Remote(HandleRemote::Bidi { shared_id, handle })
        if shared_id.is_empty() && handle.as_deref() == Some("h1")
    ));
    let text = told(json!({"type": "string", "value": "x"}));
    assert!(matches!(backing(&text), JSHandleBacking::Value(SerializedValue::Str(value)) if value == "x"));
  }

  #[test]
  fn a_stack_counts_from_one() {
    let stack: StackTrace = serde_json::from_value(json!({"callFrames": [
      {"url": "a.js", "lineNumber": 1, "columnNumber": 2, "functionName": "f"},
      {"url": "a.js", "lineNumber": 9, "columnNumber": 0, "functionName": ""},
    ]}))
    .unwrap();
    assert_eq!(
      error_stack("Error: no", Some(&stack)),
      "Error: no\n    at f (a.js:2:3)\n    at a.js:10:1"
    );
    assert_eq!(location(None).line_number, 1);
  }
}
