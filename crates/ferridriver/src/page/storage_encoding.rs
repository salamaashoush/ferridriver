//! Storage states saved before Playwright 1.67 encode `IndexedDB` values as
//! `{ a | o | m | s: [...], id }`. The page reads tagged arrays, whose number
//! is their position (`server/browserContext.ts::upgradeEncodedIndexedDBRecords`).

use rustc_hash::FxHashMap;
use serde_json::Value;

/// `origin`'s entry with every encoded key and value in the current encoding.
pub(super) fn upgraded(mut origin: Value) -> Value {
  let databases = origin.get_mut("indexedDB").and_then(Value::as_array_mut);
  let records = databases
    .into_iter()
    .flatten()
    .filter_map(|database| database.get_mut("stores")?.as_array_mut())
    .flatten()
    .filter_map(|store| store.get_mut("records")?.as_array_mut())
    .flatten();
  for record in records {
    for key in ["keyEncoded", "valueEncoded"] {
      if let Some(encoded) = record.get_mut(key) {
        *encoded = Numbers::default().upgrade(encoded.take());
      }
    }
  }
  origin
}

/// The position each collection got, by the id it had.
#[derive(Default)]
struct Numbers(FxHashMap<u64, usize>);

impl Numbers {
  fn upgrade(&mut self, value: Value) -> Value {
    let Value::Object(mut fields) = value else {
      return value;
    };
    if let Some(id) = fields.get("ref").and_then(Value::as_u64) {
      return serde_json::json!({ "ref": self.0.get(&id).copied().unwrap_or(0) });
    }
    let Some(tag) = ["a", "o", "m", "s"]
      .into_iter()
      .find(|tag| fields.get(*tag).is_some_and(Value::is_array))
    else {
      return Value::Object(fields);
    };
    if let Some(id) = fields.get("id").and_then(Value::as_u64) {
      self.0.insert(id, self.0.len() + 1);
    }
    let Some(Value::Array(items)) = fields.remove(tag) else {
      return Value::Object(fields);
    };
    let mut tagged = vec![Value::from(tag)];
    for mut item in items {
      match tag {
        "a" | "s" => tagged.push(self.upgrade(item)),
        "o" => {
          tagged.push(item["k"].take());
          tagged.push(self.member(&mut item, "v"));
        },
        _ => {
          tagged.push(self.member(&mut item, "k"));
          tagged.push(self.member(&mut item, "v"));
        },
      }
    }
    Value::Array(tagged)
  }

  /// JSON leaves an undefined key or value out.
  fn member(&mut self, entry: &mut Value, name: &str) -> Value {
    match entry.get_mut(name) {
      Some(value) => self.upgrade(value.take()),
      None => serde_json::json!({ "v": "undefined" }),
    }
  }
}

#[cfg(test)]
mod tests {
  use serde_json::{Value, json};

  use super::upgraded;

  fn record(encoded: &Value) -> Value {
    json!({ "indexedDB": [{ "stores": [{ "records": [{ "key": 1, "valueEncoded": encoded }] }] }] })
  }

  #[test]
  fn an_old_encoding_becomes_tagged_arrays() {
    let old = json!({
      "o": [
        { "k": "list", "v": { "a": [1, { "d": "1970-01-01T00:00:00.000Z" }], "id": 2 } },
        { "k": "gone" },
        { "k": "map", "v": { "m": [{ "k": "x", "v": { "s": [true], "id": 8 } }], "id": 7 } },
        { "k": "again", "v": { "ref": 2 } },
        { "k": "self", "v": { "ref": 1 } },
      ],
      "id": 1,
    });
    let new = json!([
      "o",
      "list", ["a", 1, { "d": "1970-01-01T00:00:00.000Z" }],
      "gone", { "v": "undefined" },
      "map", ["m", "x", ["s", true]],
      "again", { "ref": 2 },
      "self", { "ref": 1 },
    ]);
    assert_eq!(upgraded(record(&old)), record(&new));
  }

  #[test]
  fn the_current_encoding_and_an_origin_without_databases_stay() {
    let current = record(&json!(["o", "a", ["a", 1], "b", { "ref": 2 }]));
    assert_eq!(upgraded(current.clone()), current);
    let plain = json!({ "localStorage": [] });
    assert_eq!(upgraded(plain.clone()), plain);
  }
}
