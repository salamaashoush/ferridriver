//! Rust values to page values and back, by serde.
//!
//! What crosses is what JavaScript has, not only what JSON has: a `NaN`
//! stays one, a [`JSHandle`] is the object it points at, and bytes come out
//! of a typed array.

use std::cell::{Cell, OnceCell, RefCell};
use std::fmt::Write as _;

use rustc_hash::FxHashMap;
use serde::de::{self, DeserializeOwned, IntoDeserializer, Visitor};
use serde::ser::{self, Serialize};

use super::{
  HandleId, PropertyEntry, SerializationContext, SerializedArgument, SerializedValue, SpecialValue, TypedArrayKind,
};
use crate::error::{FerriError, Result};
use crate::js_handle::{JSHandle, JSHandleBacking};

type Error = serde_json::Error;
type Written = std::result::Result<SerializedValue, Error>;

/// The names under which `serde_json` serializes two types of its own,
/// which mean something to its serializer only.
const JSON_NUMBER: &str = "$serde_json::private::Number";
const JSON_RAW: &str = "$serde_json::private::RawValue";

/// The name under which a [`JSHandle`] is serialized.
const HANDLE: &str = "$ferridriver::JSHandle";

thread_local! {
  /// The handle being serialized, for the [`Writer`] to take: serde has no
  /// way to give it one.
  static HANDED: Cell<Option<JSHandle>> = const { Cell::new(None) };
}

/// What a serializer that does not know [`HANDLE`] finds inside.
struct NotAnArgument;

impl Serialize for NotAnArgument {
  fn serialize<S: ser::Serializer>(&self, _: S) -> std::result::Result<S::Ok, S::Error> {
    HANDED.take();
    Err(ser::Error::custom(
      "a JSHandle can only be serialized as the argument of a page function",
    ))
  }
}

/// Passes the object the handle points at, anywhere inside the argument of
/// a page function: `.arg((&handle, 3))`. Serializing it to anything else,
/// `serde_json::json!` included, is an error.
impl Serialize for JSHandle {
  fn serialize<S: ser::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
    HANDED.set(Some(self.clone()));
    serializer.serialize_newtype_struct(HANDLE, &NotAnArgument)
  }
}

/// As the [`JSHandle`] it is.
impl Serialize for crate::element_handle::ElementHandle {
  fn serialize<S: ser::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
    self.as_js_handle().serialize(serializer)
  }
}

/// Build a [`SerializedArgument`] from any [`Serialize`] value, with every
/// [`JSHandle`] and [`ElementHandle`](crate::element_handle::ElementHandle)
/// in it passed as the object it points at.
///
/// # Errors
///
/// [`FerriError::InvalidArgument`] when the value cannot be serialized, and
/// [`FerriError::TargetClosed`] when a handle in it was disposed of.
pub fn argument_from_serde<A: Serialize + ?Sized>(arg: &A) -> Result<SerializedArgument> {
  let mut writer = Writer::default();
  match arg.serialize(&mut writer) {
    Ok(value) => Ok(SerializedArgument {
      value,
      handles: writer.handles,
      functions: Vec::new(),
    }),
    Err(error) => Err(
      writer
        .refused
        .unwrap_or_else(|| FerriError::invalid_argument("arg", error.to_string())),
    ),
  }
}

/// Decode the result of a page function into any `Deserialize` type.
/// `undefined` and `null` are `()` and `None`, and a property that is
/// `undefined` is as good as absent.
///
/// # Errors
///
/// [`FerriError::UnexpectedResult`] when the value does not fit `T`.
pub fn result_to_serde<T: DeserializeOwned>(value: &SerializedValue) -> Result<T> {
  let graph = Graph {
    root: value,
    collections: OnceCell::new(),
    open: RefCell::default(),
  };
  T::deserialize(Reader { value, graph: &graph }).map_err(|error| FerriError::UnexpectedResult {
    value: shown(value),
    expected: unqualified(std::any::type_name::<T>()),
    reason: error.to_string(),
  })
}

/// `alloc::vec::Vec<alloc::string::String>` as `Vec<String>`.
fn unqualified(type_name: &str) -> String {
  type_name
    .split_inclusive(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
    .map(|part| part.rsplit_once("::").map_or(part, |(_, name)| name))
    .collect()
}

/// The value as an error shows it, cut where it gets long.
fn shown(value: &SerializedValue) -> String {
  const LONGEST: usize = 200;
  let mut out = String::new();
  if show(value, LONGEST, &mut out).is_err() {
    out.push_str("...");
  }
  if let Some((end, _)) = out.char_indices().nth(LONGEST) {
    out.truncate(end);
    out.push_str("...");
  }
  out
}

fn show(value: &SerializedValue, longest: usize, out: &mut String) -> std::fmt::Result {
  use SerializedValue as V;
  let quoted = |text: &str| serde_json::Value::from(text).to_string();
  // No character is more than four bytes: past this, all is cut off.
  if out.len() > longest * 4 {
    return Ok(());
  }
  match value {
    V::Special(special) => out.push_str(name_of(*special)),
    V::Number(n) => write!(out, "{n}")?,
    V::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
    V::Str(s) => out.push_str(&quoted(s)),
    V::Date(iso) => write!(out, "Date({iso})")?,
    V::Url(url) => write!(out, "URL({url})")?,
    V::BigInt(digits) => write!(out, "{digits}n")?,
    V::Error(error) => write!(out, "{}: {}", error.n, error.m)?,
    V::RegExp(regexp) => write!(out, "/{}/{}", regexp.p, regexp.f)?,
    V::TypedArray(array) => write!(out, "{:?} array of {} bytes", array.k, array.b.len())?,
    V::ArrayBuffer(buffer) => write!(out, "ArrayBuffer of {} bytes", buffer.b.len())?,
    V::Array { items, .. } => {
      out.push('[');
      for (index, item) in items.iter().enumerate() {
        if index > 0 {
          out.push(',');
        }
        show(item, longest, out)?;
      }
      out.push(']');
    },
    V::Object { entries, .. } => {
      out.push('{');
      for (index, entry) in entries.iter().enumerate() {
        if index > 0 {
          out.push(',');
        }
        write!(out, "{}:", quoted(&entry.k))?;
        show(&entry.v, longest, out)?;
      }
      out.push('}');
    },
    V::Handle(_) => out.push_str("JSHandle"),
    V::Reference(_) => out.push_str("[seen above]"),
    V::Function(_) => out.push_str("function"),
  }
  Ok(())
}

fn name_of(special: SpecialValue) -> &'static str {
  match special {
    SpecialValue::Null => "null",
    SpecialValue::Undefined => "undefined",
    SpecialValue::NaN => "NaN",
    SpecialValue::Infinity => "Infinity",
    SpecialValue::NegInfinity => "-Infinity",
    SpecialValue::NegZero => "-0",
  }
}

// ── Writing ─────────────────────────────────────────────────────────────────

/// Writes a value the way `serde_json::to_value` would, into what a page
/// is sent.
#[derive(Default)]
struct Writer {
  ids: SerializationContext,
  handles: Vec<HandleId>,
  /// Why a handle was turned down, which serde's errors cannot carry.
  refused: Option<FerriError>,
}

impl Writer {
  fn handle(&mut self) -> Written {
    let handle = HANDED
      .take()
      .ok_or_else(|| <Error as ser::Error>::custom("no JSHandle was given"))?;
    if handle.is_disposed() {
      let error = crate::js_handle::disposed_error();
      let message = error.to_string();
      self.refused = Some(error);
      return Err(ser::Error::custom(message));
    }
    match handle.backing() {
      JSHandleBacking::Value(value) => Ok(value.clone()),
      JSHandleBacking::Remote(remote) => {
        let index = u32::try_from(self.handles.len()).map_err(ser::Error::custom)?;
        self.handles.push(remote.to_handle_id());
        Ok(SerializedValue::Handle(index))
      },
    }
  }

  fn array(&mut self, len: Option<usize>) -> Elements<'_> {
    Elements {
      id: self.ids.alloc_id(),
      items: Vec::with_capacity(len.unwrap_or(0)),
      variant: None,
      writer: self,
    }
  }

  fn object(&mut self, len: Option<usize>) -> Members<'_> {
    Members {
      id: self.ids.alloc_id(),
      entries: Vec::with_capacity(len.unwrap_or(0)),
      key: String::new(),
      name: "",
      variant: None,
      writer: self,
    }
  }

  /// `{ variant: value }`, how `serde_json` writes an enum that holds
  /// something.
  fn variant(id: u32, variant: &str, value: SerializedValue) -> SerializedValue {
    SerializedValue::Object {
      id,
      entries: vec![PropertyEntry {
        k: variant.to_owned(),
        v: value,
      }],
    }
  }
}

macro_rules! write_number {
  ($($method:ident: $ty:ty),* $(,)?) => {
    $(
      fn $method(self, v: $ty) -> Written {
        self.serialize_f64(f64::from(v))
      }
    )*
  };
}

impl<'w> ser::Serializer for &'w mut Writer {
  type Ok = SerializedValue;
  type Error = Error;
  type SerializeSeq = Elements<'w>;
  type SerializeTuple = Elements<'w>;
  type SerializeTupleStruct = Elements<'w>;
  type SerializeTupleVariant = Elements<'w>;
  type SerializeMap = Members<'w>;
  type SerializeStruct = Members<'w>;
  type SerializeStructVariant = Members<'w>;

  write_number!(
    serialize_i8: i8, serialize_i16: i16, serialize_i32: i32,
    serialize_u8: u8, serialize_u16: u16, serialize_u32: u32,
    serialize_f32: f32,
  );

  fn serialize_i64(self, v: i64) -> Written {
    Ok(SerializedValue::from_json_owned(v.into(), &mut self.ids))
  }

  fn serialize_u64(self, v: u64) -> Written {
    Ok(SerializedValue::from_json_owned(v.into(), &mut self.ids))
  }

  fn serialize_f64(self, v: f64) -> Written {
    Ok(SerializedValue::from_f64(v))
  }

  fn serialize_bool(self, v: bool) -> Written {
    Ok(SerializedValue::Bool(v))
  }

  fn serialize_char(self, v: char) -> Written {
    Ok(SerializedValue::Str(v.to_string()))
  }

  fn serialize_str(self, v: &str) -> Written {
    Ok(SerializedValue::Str(v.to_owned()))
  }

  fn serialize_bytes(self, v: &[u8]) -> Written {
    v.serialize(self)
  }

  fn serialize_none(self) -> Written {
    Ok(SerializedValue::null())
  }

  fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Written {
    value.serialize(self)
  }

  fn serialize_unit(self) -> Written {
    Ok(SerializedValue::null())
  }

  fn serialize_unit_struct(self, _: &'static str) -> Written {
    Ok(SerializedValue::null())
  }

  fn serialize_unit_variant(self, _: &'static str, _: u32, variant: &'static str) -> Written {
    self.serialize_str(variant)
  }

  fn serialize_newtype_struct<T: Serialize + ?Sized>(self, name: &'static str, value: &T) -> Written {
    if name == HANDLE {
      return self.handle();
    }
    value.serialize(self)
  }

  fn serialize_newtype_variant<T: Serialize + ?Sized>(
    self,
    _: &'static str,
    _: u32,
    variant: &'static str,
    value: &T,
  ) -> Written {
    let id = self.ids.alloc_id();
    Ok(Writer::variant(id, variant, value.serialize(self)?))
  }

  fn serialize_seq(self, len: Option<usize>) -> std::result::Result<Elements<'w>, Error> {
    Ok(self.array(len))
  }

  fn serialize_tuple(self, len: usize) -> std::result::Result<Elements<'w>, Error> {
    Ok(self.array(Some(len)))
  }

  fn serialize_tuple_struct(self, _: &'static str, len: usize) -> std::result::Result<Elements<'w>, Error> {
    Ok(self.array(Some(len)))
  }

  fn serialize_tuple_variant(
    self,
    _: &'static str,
    _: u32,
    variant: &'static str,
    len: usize,
  ) -> std::result::Result<Elements<'w>, Error> {
    let id = self.ids.alloc_id();
    Ok(Elements {
      variant: Some((id, variant)),
      ..self.array(Some(len))
    })
  }

  fn serialize_map(self, len: Option<usize>) -> std::result::Result<Members<'w>, Error> {
    Ok(self.object(len))
  }

  fn serialize_struct(self, name: &'static str, len: usize) -> std::result::Result<Members<'w>, Error> {
    Ok(Members {
      name,
      ..self.object(Some(len))
    })
  }

  fn serialize_struct_variant(
    self,
    _: &'static str,
    _: u32,
    variant: &'static str,
    len: usize,
  ) -> std::result::Result<Members<'w>, Error> {
    let id = self.ids.alloc_id();
    Ok(Members {
      variant: Some((id, variant)),
      ..self.object(Some(len))
    })
  }
}

struct Elements<'w> {
  writer: &'w mut Writer,
  id: u32,
  items: Vec<SerializedValue>,
  variant: Option<(u32, &'static str)>,
}

impl Elements<'_> {
  fn push<T: Serialize + ?Sized>(&mut self, value: &T) -> std::result::Result<(), Error> {
    self.items.push(value.serialize(&mut *self.writer)?);
    Ok(())
  }

  fn finish(self) -> SerializedValue {
    let array = SerializedValue::Array {
      id: self.id,
      items: self.items,
    };
    match self.variant {
      Some((id, variant)) => Writer::variant(id, variant, array),
      None => array,
    }
  }
}

macro_rules! write_items {
  ($($trait:ident::$method:ident),* $(,)?) => {
    $(
      impl ser::$trait for Elements<'_> {
        type Ok = SerializedValue;
        type Error = Error;

        fn $method<T: Serialize + ?Sized>(&mut self, value: &T) -> std::result::Result<(), Error> {
          self.push(value)
        }

        fn end(self) -> Written {
          Ok(self.finish())
        }
      }
    )*
  };
}

write_items!(
  SerializeSeq::serialize_element,
  SerializeTuple::serialize_element,
  SerializeTupleStruct::serialize_field,
  SerializeTupleVariant::serialize_field,
);

struct Members<'w> {
  writer: &'w mut Writer,
  id: u32,
  entries: Vec<PropertyEntry>,
  key: String,
  name: &'static str,
  variant: Option<(u32, &'static str)>,
}

impl Members<'_> {
  fn push<T: Serialize + ?Sized>(&mut self, key: String, value: &T) -> std::result::Result<(), Error> {
    let v = value.serialize(&mut *self.writer)?;
    self.entries.push(PropertyEntry { k: key, v });
    Ok(())
  }

  fn finish(self) -> Written {
    if let (JSON_NUMBER | JSON_RAW, Some(SerializedValue::Str(json))) =
      (self.name, self.entries.first().map(|entry| &entry.v))
    {
      return Ok(SerializedValue::from_json_owned(
        serde_json::from_str(json)?,
        &mut self.writer.ids,
      ));
    }
    let object = SerializedValue::Object {
      id: self.id,
      entries: self.entries,
    };
    Ok(match self.variant {
      Some((id, variant)) => Writer::variant(id, variant, object),
      None => object,
    })
  }
}

impl ser::SerializeMap for Members<'_> {
  type Ok = SerializedValue;
  type Error = Error;

  fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> std::result::Result<(), Error> {
    self.key = match serde_json::to_value(key)? {
      serde_json::Value::String(key) => key,
      key @ (serde_json::Value::Number(_) | serde_json::Value::Bool(_)) => key.to_string(),
      _ => return Err(ser::Error::custom("the keys of a map must be text")),
    };
    Ok(())
  }

  fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> std::result::Result<(), Error> {
    let key = std::mem::take(&mut self.key);
    self.push(key, value)
  }

  fn end(self) -> Written {
    self.finish()
  }
}

impl ser::SerializeStruct for Members<'_> {
  type Ok = SerializedValue;
  type Error = Error;

  fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> std::result::Result<(), Error> {
    self.push(key.to_owned(), value)
  }

  fn end(self) -> Written {
    self.finish()
  }
}

impl ser::SerializeStructVariant for Members<'_> {
  type Ok = SerializedValue;
  type Error = Error;

  fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> std::result::Result<(), Error> {
    self.push(key.to_owned(), value)
  }

  fn end(self) -> Written {
    self.finish()
  }
}

// ── Reading ─────────────────────────────────────────────────────────────────

/// The value read from, for what refers back to a part of it.
struct Graph<'v> {
  root: &'v SerializedValue,
  collections: OnceCell<FxHashMap<u32, &'v SerializedValue>>,
  /// The collections around the one being read.
  open: RefCell<Vec<u32>>,
}

impl<'v> Graph<'v> {
  fn collection(&self, id: u32) -> std::result::Result<&'v SerializedValue, Error> {
    if self.open.borrow().contains(&id) {
      return Err(de::Error::custom("the value contains itself"));
    }
    self
      .collections
      .get_or_init(|| {
        let mut found = FxHashMap::default();
        let mut left = vec![self.root];
        while let Some(value) = left.pop() {
          match value {
            SerializedValue::Array { id, items } => {
              found.insert(*id, value);
              left.extend(items);
            },
            SerializedValue::Object { id, entries } => {
              found.insert(*id, value);
              left.extend(entries.iter().map(|entry| &entry.v));
            },
            _ => {},
          }
        }
        found
      })
      .get(&id)
      .copied()
      .ok_or_else(|| de::Error::custom(format!("a reference to {id}, which is not there")))
  }
}

#[derive(Clone, Copy)]
struct Reader<'g, 'v> {
  value: &'v SerializedValue,
  graph: &'g Graph<'v>,
}

impl<'v> Reader<'_, 'v> {
  fn at(self, value: &'v SerializedValue) -> Self {
    Self { value, ..self }
  }

  /// The value itself, for one that refers to a collection seen before.
  fn resolved(self) -> std::result::Result<Self, Error> {
    match self.value {
      SerializedValue::Reference(id) => Ok(self.at(self.graph.collection(*id)?)),
      _ => Ok(self),
    }
  }

  fn inside<T>(self, id: u32, read: impl FnOnce() -> std::result::Result<T, Error>) -> std::result::Result<T, Error> {
    self.graph.open.borrow_mut().push(id);
    let read = read();
    self.graph.open.borrow_mut().pop();
    read
  }

  fn no_equivalent<T>(self) -> std::result::Result<T, Error> {
    Err(de::Error::custom(format!(
      "{} has no equivalent in JSON",
      shown(self.value)
    )))
  }
}

macro_rules! read_integer {
  ($($method:ident => $visit:ident),* $(,)?) => {
    $(
      fn $method<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
        match self.value {
          SerializedValue::BigInt(digits) => visitor.$visit(digits.parse().map_err(de::Error::custom)?),
          _ => self.deserialize_any(visitor),
        }
      }
    )*
  };
}

impl<'de> de::Deserializer<'de> for Reader<'_, '_> {
  type Error = Error;

  /// `()` asks for nothing, so whatever there is will do.
  fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    visitor.visit_unit()
  }

  fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    use SerializedValue as S;
    let this = self.resolved()?;
    match this.value {
      S::Special(SpecialValue::Null | SpecialValue::Undefined) => visitor.visit_unit(),
      S::Special(SpecialValue::NegZero) => visitor.visit_f64(-0.0),
      S::Bool(b) => visitor.visit_bool(*b),
      S::Str(s) => visitor.visit_str(s),
      S::Number(n) => match this.value.to_json_like().and_then(|number| number.as_i64()) {
        Some(whole) => visitor.visit_i64(whole),
        None => visitor.visit_f64(*n),
      },
      S::Array { id, items } => this.inside(*id, || {
        let mut left = de::value::SeqDeserializer::new(items.iter().map(|item| this.at(item)));
        let read = visitor.visit_seq(&mut left)?;
        left.end()?;
        Ok(read)
      }),
      S::Object { id, entries } => this.inside(*id, || {
        let mut left = de::value::MapDeserializer::new(
          entries
            .iter()
            .filter(|entry| entry.v != S::undefined())
            .map(|entry| (Key(&entry.k), this.at(&entry.v))),
        );
        let read = visitor.visit_map(&mut left)?;
        left.end()?;
        Ok(read)
      }),
      _ => this.no_equivalent(),
    }
  }

  read_integer!(
    deserialize_i64 => visit_i64,
    deserialize_u64 => visit_u64,
    deserialize_i128 => visit_i128,
    deserialize_u128 => visit_u128,
  );

  fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    self.deserialize_f64(visitor)
  }

  fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    match self.value {
      SerializedValue::Special(SpecialValue::NaN) => visitor.visit_f64(f64::NAN),
      SerializedValue::Special(SpecialValue::Infinity) => visitor.visit_f64(f64::INFINITY),
      SerializedValue::Special(SpecialValue::NegInfinity) => visitor.visit_f64(f64::NEG_INFINITY),
      _ => self.deserialize_any(visitor),
    }
  }

  fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    match self.value {
      SerializedValue::Date(text) | SerializedValue::Url(text) | SerializedValue::BigInt(text) => {
        visitor.visit_str(text)
      },
      _ => self.deserialize_any(visitor),
    }
  }

  fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    self.deserialize_str(visitor)
  }

  fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    match bytes(self.value) {
      Some(bytes) => visitor.visit_bytes(bytes),
      None => self.deserialize_any(visitor),
    }
  }

  fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    self.deserialize_bytes(visitor)
  }

  fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    match bytes(self.value) {
      Some(bytes) => visitor.visit_seq(de::value::SeqDeserializer::new(bytes.iter().copied())),
      None => self.deserialize_any(visitor),
    }
  }

  fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    match self.value {
      SerializedValue::Special(SpecialValue::Null | SpecialValue::Undefined) => visitor.visit_none(),
      _ => visitor.visit_some(self),
    }
  }

  fn deserialize_newtype_struct<V: Visitor<'de>>(
    self,
    _: &'static str,
    visitor: V,
  ) -> std::result::Result<V::Value, Error> {
    visitor.visit_newtype_struct(self)
  }

  fn deserialize_enum<V: Visitor<'de>>(
    self,
    name: &'static str,
    variants: &'static [&'static str],
    visitor: V,
  ) -> std::result::Result<V::Value, Error> {
    <serde_json::Value as de::Deserialize>::deserialize(self)?.deserialize_enum(name, variants, visitor)
  }

  fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    visitor.visit_unit()
  }

  serde::forward_to_deserialize_any! {
    bool i8 i16 i32 u8 u16 u32 char unit_struct tuple tuple_struct map struct identifier
  }
}

impl IntoDeserializer<'_, Error> for Reader<'_, '_> {
  type Deserializer = Self;

  fn into_deserializer(self) -> Self {
    self
  }
}

fn bytes(value: &SerializedValue) -> Option<&[u8]> {
  match value {
    SerializedValue::ArrayBuffer(buffer) => Some(&buffer.b),
    SerializedValue::TypedArray(array) if matches!(array.k, TypedArrayKind::U8 | TypedArrayKind::U8Clamped) => {
      Some(&array.b)
    },
    _ => None,
  }
}

/// The name of a property, which a map keyed by numbers reads as one.
struct Key<'v>(&'v str);

macro_rules! read_key {
  ($($method:ident => $visit:ident),* $(,)?) => {
    $(
      fn $method<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
        match self.0.parse() {
          Ok(number) => visitor.$visit(number),
          Err(_) => visitor.visit_str(self.0),
        }
      }
    )*
  };
}

impl<'de> de::Deserializer<'de> for Key<'_> {
  type Error = Error;

  fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    visitor.visit_str(self.0)
  }

  read_key!(
    deserialize_i8 => visit_i8, deserialize_i16 => visit_i16, deserialize_i32 => visit_i32,
    deserialize_i64 => visit_i64, deserialize_i128 => visit_i128,
    deserialize_u8 => visit_u8, deserialize_u16 => visit_u16, deserialize_u32 => visit_u32,
    deserialize_u64 => visit_u64, deserialize_u128 => visit_u128,
  );

  fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
    visitor.visit_some(self)
  }

  fn deserialize_newtype_struct<V: Visitor<'de>>(
    self,
    _: &'static str,
    visitor: V,
  ) -> std::result::Result<V::Value, Error> {
    visitor.visit_newtype_struct(self)
  }

  fn deserialize_enum<V: Visitor<'de>>(
    self,
    name: &'static str,
    variants: &'static [&'static str],
    visitor: V,
  ) -> std::result::Result<V::Value, Error> {
    let key: de::value::StrDeserializer<'_, Error> = self.0.into_deserializer();
    key.deserialize_enum(name, variants, visitor)
  }

  serde::forward_to_deserialize_any! {
    bool f32 f64 char str string bytes byte_buf unit unit_struct seq tuple tuple_struct map struct identifier
    ignored_any
  }
}

impl IntoDeserializer<'_, Error> for Key<'_> {
  type Deserializer = Self;

  fn into_deserializer(self) -> Self {
    self
  }
}

#[cfg(test)]
mod tests {
  use std::collections::BTreeMap;

  use serde::{Deserialize, Serialize};
  use serde_json::json;

  use super::*;
  use crate::protocol::ErrorValue;

  fn from_wire(wire: serde_json::Value) -> SerializedValue {
    serde_json::from_value(wire).unwrap()
  }

  /// What `T` is asked for and refused with.
  fn refused<T: DeserializeOwned + std::fmt::Debug>(value: &SerializedValue) -> String {
    result_to_serde::<T>(value).unwrap_err().to_string()
  }

  #[derive(Serialize)]
  enum Shape {
    Unit,
    Newtype(u8),
    Tuple(u8, u8),
    Struct { side: u8 },
  }

  #[test]
  fn an_argument_is_what_its_json_is() {
    #[derive(Serialize)]
    struct Nested<'a> {
      text: &'a str,
      whole: i64,
      float: f64,
      none: Option<u8>,
      some: Option<char>,
      unit: (),
      pair: (u8, bool),
      shapes: Vec<Shape>,
      keyed: BTreeMap<u32, &'a str>,
      value: serde_json::Value,
    }
    let nested = Nested {
      text: "hi",
      whole: -3,
      float: 1.5,
      none: None,
      some: Some('x'),
      unit: (),
      pair: (1, true),
      shapes: vec![
        Shape::Unit,
        Shape::Newtype(1),
        Shape::Tuple(1, 2),
        Shape::Struct { side: 4 },
      ],
      keyed: BTreeMap::from([(7, "seven")]),
      value: json!({ "a": [1, 2.5, null, "s"] }),
    };
    let argument = argument_from_serde(&nested).unwrap();
    assert_eq!(
      argument.value.to_json_like().unwrap(),
      serde_json::to_value(&nested).unwrap()
    );
    assert_eq!(argument.handles, []);
  }

  #[test]
  fn an_argument_keeps_the_numbers_json_has_not() {
    let argument = argument_from_serde(&(f64::NAN, f64::INFINITY, -0.0_f64)).unwrap();
    assert_eq!(
      serde_json::to_value(&argument.value).unwrap(),
      json!(["a", { "v": "NaN" }, { "v": "Infinity" }, { "v": "-0" }])
    );
  }

  #[test]
  fn a_result_reads_as_what_was_asked_for() {
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Item {
      full_name: String,
      count: Option<u32>,
      tags: Vec<String>,
      kind: Kind,
    }
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Kind {
      Big,
      Sized { width: u8 },
    }
    let value = from_wire(json!([
      "a",
      ["o", "fullName", "one", "count", { "v": "undefined" }, "tags", ["a", "x"], "kind", "big"],
      ["o", "fullName", "two", "count", 2, "tags", ["a"], "kind", ["o", "sized", ["o", "width", 3]]],
    ]));
    assert_eq!(
      result_to_serde::<Vec<Item>>(&value).unwrap(),
      [
        Item {
          full_name: "one".into(),
          count: None,
          tags: vec!["x".into()],
          kind: Kind::Big
        },
        Item {
          full_name: "two".into(),
          count: Some(2),
          tags: vec![],
          kind: Kind::Sized { width: 3 }
        },
      ]
    );
    assert_eq!(
      result_to_serde::<BTreeMap<u32, bool>>(&from_wire(json!(["o", "4", true]))).unwrap(),
      BTreeMap::from([(4, true)])
    );
  }

  #[test]
  fn nothing_is_unit_and_none() {
    for nothing in [SerializedValue::undefined(), SerializedValue::null()] {
      result_to_serde::<()>(&nothing).unwrap();
      assert_eq!(result_to_serde::<Option<u8>>(&nothing).unwrap(), None);
      assert_eq!(
        result_to_serde::<serde_json::Value>(&nothing).unwrap(),
        serde_json::Value::Null
      );
    }
  }

  #[test]
  fn a_result_keeps_what_json_has_not() {
    assert!(
      result_to_serde::<f64>(&SerializedValue::from_f64(f64::NAN))
        .unwrap()
        .is_nan()
    );
    assert!(
      result_to_serde::<f64>(&SerializedValue::from_f64(-0.0))
        .unwrap()
        .is_sign_negative()
    );
    assert_eq!(
      result_to_serde::<u64>(&SerializedValue::bigint("18446744073709551615")).unwrap(),
      u64::MAX
    );
    assert_eq!(
      result_to_serde::<Vec<u8>>(&SerializedValue::typed_array(vec![1, 255], TypedArrayKind::U8)).unwrap(),
      [1, 255]
    );
    assert_eq!(
      result_to_serde::<String>(&SerializedValue::date("2024-01-01T00:00:00.000Z")).unwrap(),
      "2024-01-01T00:00:00.000Z"
    );
  }

  #[test]
  fn an_object_met_twice_is_read_twice_and_one_inside_itself_is_refused() {
    let twice = from_wire(json!(["o", "list", ["a", ["o", "n", 1]], "first", { "ref": 3 }]));
    assert_eq!(
      result_to_serde::<serde_json::Value>(&twice).unwrap(),
      json!({ "list": [{ "n": 1 }], "first": { "n": 1 } })
    );
    let cycle = from_wire(json!(["o", "me", { "ref": 1 }]));
    assert_eq!(
      refused::<serde_json::Value>(&cycle),
      r#"the result {"me":[seen above]} does not fit Value: the value contains itself"#
    );
  }

  #[test]
  fn a_result_of_another_type_is_shown_with_the_type() {
    assert_eq!(
      refused::<u32>(&SerializedValue::string("twelve")),
      r#"the result "twelve" does not fit u32: invalid type: string "twelve", expected u32"#
    );
    assert_eq!(
      refused::<Vec<Option<String>>>(&SerializedValue::number(4.0)),
      "the result 4 does not fit Vec<Option<String>>: invalid type: integer `4`, expected a sequence"
    );
    assert!(result_to_serde::<()>(&SerializedValue::boolean(true)).is_ok());
    let error = SerializedValue::Error(ErrorValue {
      m: "no".into(),
      n: "TypeError".into(),
      s: String::new(),
    });
    assert_eq!(
      refused::<String>(&error),
      "the result TypeError: no does not fit String: TypeError: no has no equivalent in JSON"
    );
  }

  #[test]
  fn a_long_value_is_cut() {
    let long = SerializedValue::string("é".repeat(1000));
    assert_eq!(shown(&long), format!("\"{}...", "é".repeat(199)));
    let many = SerializedValue::array(1, vec![SerializedValue::string("four"); 10_000]);
    assert_eq!(shown(&many).chars().count(), 203);
  }
}
