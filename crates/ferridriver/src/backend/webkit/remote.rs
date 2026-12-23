//! A value in the page as `WebKit` tells of it.

use std::sync::Arc;

use ferridriver_webkit_proto::runtime::{CallArgument, ObjectSubtype, ObjectType, PropertyPreview, RemoteObject};
use serde_json::Value;

use crate::error::{FerriError, Result};
use crate::js_handle::{EvaluateResult, HandleRemote, JSHandleBacking};
use crate::protocol::{SerializationContext, SerializedValue, SpecialValue};

/// What a script ended with, or the error it threw.
pub(super) fn outcome(result: RemoteObject, thrown: Option<bool>) -> Result<RemoteObject> {
  if thrown != Some(true) {
    return Ok(result);
  }
  let said = result.description.or(match result.value {
    Some(Value::String(text)) => Some(text),
    _ => None,
  });
  Err(FerriError::evaluation(
    said.unwrap_or_else(|| "evaluation threw".to_string()),
  ))
}

/// What the utility script answered with. It sends a value as the JSON of
/// ours, and nothing for `undefined`.
pub(super) fn evaluated(result: &RemoteObject, by_value: bool) -> Result<EvaluateResult> {
  if by_value {
    return Ok(EvaluateResult::Value(crate::worker::decode_evaluation(
      result.value.clone().unwrap_or_default(),
    )?));
  }
  Ok(EvaluateResult::Handle(backing(result), is_node(result)))
}

pub(super) fn by_value(value: impl Into<Value>) -> CallArgument {
  CallArgument {
    value: Some(value.into()),
    object_id: None,
  }
}

pub(super) fn by_id(object: &str) -> CallArgument {
  CallArgument {
    value: None,
    object_id: Some(object.to_string()),
  }
}

/// The arguments of the utility script's wrapper, ahead of any handles.
pub(super) fn utility_arguments(
  is_function: Option<bool>,
  returns_value: bool,
  source: &str,
  args: &[SerializedValue],
) -> Result<Vec<CallArgument>> {
  Ok(vec![
    by_value(is_function),
    by_value(returns_value),
    by_value(source),
    by_value(args.len()),
    by_value(serde_json::to_string(args)?),
  ])
}

/// Whether this is a node of the document.
pub(super) fn is_node(object: &RemoteObject) -> bool {
  object.subtype == Some(ObjectSubtype::Node)
}

/// The handle of an object, or the value itself of anything else.
pub(super) fn backing(object: &RemoteObject) -> JSHandleBacking {
  if let Some(id) = &object.object_id {
    return JSHandleBacking::Remote(HandleRemote::WebKit(Arc::from(id.as_str())));
  }
  JSHandleBacking::Value(value(object))
}

fn value(object: &RemoteObject) -> SerializedValue {
  // `null` stands for NaN and 0 for -0; only the description tells.
  if object.r#type == ObjectType::Number
    && let Some(special) = object
      .description
      .as_deref()
      .and_then(crate::backend::remote_value::unserializable)
  {
    return special;
  }
  match &object.value {
    None | Some(Value::Null) if object.r#type == ObjectType::Undefined => {
      SerializedValue::Special(SpecialValue::Undefined)
    },
    None | Some(Value::Null) => SerializedValue::Special(SpecialValue::Null),
    Some(value) => SerializedValue::from_json(value, &mut SerializationContext::default()),
  }
}

/// How a value reads in a message, after `wkExecutionContext.ts::renderPreview`.
pub(super) fn preview(object: &RemoteObject) -> Option<String> {
  if is_node(object) {
    return Some("JSHandle@node".to_string());
  }
  match object.r#type {
    ObjectType::Undefined => return Some("undefined".to_string()),
    ObjectType::Number if object.description.is_some() => return object.description.clone(),
    _ => {},
  }
  match &object.value {
    Some(Value::String(text)) => return Some(text.clone()),
    Some(value) => return Some(value.to_string()),
    None => {},
  }
  let properties = object
    .preview
    .as_ref()
    .and_then(|preview| preview.properties.as_deref());
  match (object.description.as_deref(), properties) {
    (Some("Object"), Some(properties)) => {
      let tokens: Vec<String> = properties
        .iter()
        .map(|property| format!("{}: {}", property.name, told(property)))
        .collect();
      Some(format!("{{{}}}", tokens.join(", ")))
    },
    (_, Some(properties)) if object.subtype == Some(ObjectSubtype::Array) => {
      let entries = properties
        .iter()
        .filter_map(|property| Some((property.name.parse().ok()?, told(property).to_string())));
      Some(crate::backend::remote_value::sparse_array(entries.collect()))
    },
    (description, _) => description.map(str::to_string),
  }
}

fn told(property: &PropertyPreview) -> &str {
  property.value.as_deref().unwrap_or("undefined")
}
