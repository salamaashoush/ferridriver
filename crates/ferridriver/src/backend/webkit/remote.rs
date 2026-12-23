//! A value in the page as `WebKit` tells of it.

use std::sync::Arc;

use ferridriver_webkit_proto::runtime::{CallArgument, ObjectSubtype, ObjectType, RemoteObject};
use serde_json::Value;

use crate::backend::remote_value::{RemoteKind, RemoteTold};
use crate::error::{FerriError, Result};
use crate::js_handle::{EvaluateResult, HandleRemote, JSHandleBacking};
use crate::protocol::SerializedValue;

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
  JSHandleBacking::Value(told(object).value())
}

fn told(object: &RemoteObject) -> RemoteTold<'_> {
  RemoteTold {
    kind: match (object.r#type, object.subtype) {
      (_, Some(ObjectSubtype::Node)) => RemoteKind::Node,
      (_, Some(ObjectSubtype::Array)) => RemoteKind::Array,
      (ObjectType::Number, _) => RemoteKind::Number,
      (ObjectType::Undefined, _) => RemoteKind::Undefined,
      _ => RemoteKind::Other,
    },
    value: object.value.as_ref(),
    unserializable: None,
    description: object.description.as_deref(),
  }
}

/// How a value reads in a message, after `wkExecutionContext.ts::renderPreview`.
pub(super) fn preview(object: &RemoteObject) -> Option<String> {
  let properties = object
    .preview
    .as_ref()
    .and_then(|preview| preview.properties.as_deref());
  told(object).preview(properties.map(|properties| {
    properties
      .iter()
      .map(|property| (property.name.as_str(), property.value.as_deref()))
  }))
}
