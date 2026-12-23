//! Short ways to write the values commands carry, and to read those the
//! page answers with.

use crate::network::{Base64Value, BytesValue, Header, StringValue as TextValue};
use crate::script::{
  BooleanValue, ChannelProperties, ChannelValue, EvaluateResult, LocalValue, Number, NumberValue,
  RemoteObjectReference, RemoteValue, SharedReference, StringValue, Target,
};

/// Writes a number without a fraction as a whole one, as JavaScript does.
/// Not every driver takes `3.0` for a pixel.
#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde hands a field over by reference")]
pub(crate) fn number<S: serde::Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
  const WHOLE: f64 = 9_007_199_254_740_992.0;
  let negative_zero = *value == 0.0 && value.is_sign_negative();
  if value.fract() == 0.0 && value.abs() <= WHOLE && !negative_zero {
    #[expect(clippy::cast_possible_truncation, reason = "it has no fraction and is within 2^53")]
    let whole = *value as i64;
    return serializer.serialize_i64(whole);
  }
  serializer.serialize_f64(*value)
}

#[expect(clippy::ref_option, reason = "serde hands a field over by reference")]
pub(crate) fn number_if_any<S: serde::Serializer>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error> {
  match value {
    Some(value) => number(value, serializer),
    None => serializer.serialize_none(),
  }
}

impl Target {
  /// The page's own world in `context`.
  pub fn context(context: impl Into<String>) -> Self {
    Self {
      context: Some(context.into()),
      ..Default::default()
    }
  }

  /// The world named `sandbox` in `context`.
  pub fn sandboxed(context: impl Into<String>, sandbox: impl Into<String>) -> Self {
    Self {
      sandbox: Some(sandbox.into()),
      ..Self::context(context)
    }
  }

  pub fn realm(realm: impl Into<String>) -> Self {
    Self {
      realm: Some(realm.into()),
      ..Default::default()
    }
  }
}

impl From<bool> for LocalValue {
  fn from(value: bool) -> Self {
    Self::Boolean(BooleanValue { value })
  }
}

impl From<f64> for LocalValue {
  fn from(value: f64) -> Self {
    Self::Number(NumberValue {
      value: Number::Number(value),
    })
  }
}

impl From<String> for LocalValue {
  fn from(value: String) -> Self {
    Self::String(StringValue { value })
  }
}

impl From<&str> for LocalValue {
  fn from(value: &str) -> Self {
    value.to_owned().into()
  }
}

impl LocalValue {
  /// The node `shared_id` names, in whatever world the call runs.
  pub fn node(shared_id: impl Into<String>) -> Self {
    Self::SharedReference(SharedReference {
      shared_id: shared_id.into(),
      handle: None,
    })
  }

  /// The object the page keeps under `handle`.
  pub fn object(handle: impl Into<String>) -> Self {
    Self::RemoteObjectReference(RemoteObjectReference {
      handle: handle.into(),
      shared_id: None,
    })
  }
}

impl ChannelValue {
  /// A function that sends what it is called with as a `script.message` of
  /// `channel`.
  pub fn new(channel: impl Into<String>) -> Self {
    Self {
      value: ChannelProperties {
        channel: channel.into(),
        ..Default::default()
      },
    }
  }
}

impl RemoteValue {
  /// What the browser keeps the object under, when it was asked to.
  #[must_use]
  pub fn handle(&self) -> Option<&str> {
    match self {
      Self::Symbol(value) => value.handle.as_deref(),
      Self::Array(value) => value.handle.as_deref(),
      Self::Object(value) => value.handle.as_deref(),
      Self::Function(value) => value.handle.as_deref(),
      Self::Regexp(value) => value.handle.as_deref(),
      Self::Date(value) => value.handle.as_deref(),
      Self::Map(value) => value.handle.as_deref(),
      Self::Set(value) => value.handle.as_deref(),
      Self::Weakmap(value) => value.handle.as_deref(),
      Self::Weakset(value) => value.handle.as_deref(),
      Self::Generator(value) => value.handle.as_deref(),
      Self::Error(value) => value.handle.as_deref(),
      Self::Proxy(value) => value.handle.as_deref(),
      Self::Promise(value) => value.handle.as_deref(),
      Self::Typedarray(value) => value.handle.as_deref(),
      Self::Arraybuffer(value) => value.handle.as_deref(),
      Self::Nodelist(value) => value.handle.as_deref(),
      Self::Htmlcollection(value) => value.handle.as_deref(),
      Self::Node(value) => value.handle.as_deref(),
      Self::Window(value) => value.handle.as_deref(),
      Self::Undefined
      | Self::Null
      | Self::String(_)
      | Self::Number(_)
      | Self::Boolean(_)
      | Self::Bigint(_)
      | Self::Unknown => None,
    }
  }

  /// The name of a node in every world of its document.
  #[must_use]
  pub fn shared_id(&self) -> Option<&str> {
    match self {
      Self::Node(node) => node.shared_id.as_deref(),
      _ => None,
    }
  }

  #[must_use]
  pub fn as_str(&self) -> Option<&str> {
    match self {
      Self::String(text) => Some(&text.value),
      _ => None,
    }
  }
}

impl EvaluateResult {
  /// The value a script came to.
  ///
  /// # Errors
  /// What it threw, in words.
  pub fn into_value(self) -> Result<RemoteValue, String> {
    match self {
      Self::Success(success) => Ok(success.result),
      Self::Exception(exception) => Err(exception.exception_details.text),
      Self::Unknown => Err("the browser says neither what the script came to nor what it threw".to_owned()),
    }
  }
}

impl BytesValue {
  pub fn text(value: impl Into<String>) -> Self {
    Self::String(TextValue { value: value.into() })
  }

  /// Bytes already in base64.
  pub fn base64(value: impl Into<String>) -> Self {
    Self::Base64(Base64Value { value: value.into() })
  }

  /// The value as it was sent, still in base64 if it is that.
  #[must_use]
  pub fn as_sent(&self) -> &str {
    match self {
      Self::String(text) => &text.value,
      Self::Base64(bytes) => &bytes.value,
      Self::Unknown => "",
    }
  }
}

impl Header {
  pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
    Self {
      name: name.into(),
      value: BytesValue::text(value),
    }
  }
}
