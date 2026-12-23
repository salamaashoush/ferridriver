//! A value in the page, and what went wrong with it, as CDP tells of them.
//! After Playwright's `crProtocolHelper.ts` and `crExecutionContext.ts`.

use std::fmt::Write as _;
use std::sync::Arc;

use ferridriver_cdp_proto::runtime::{
  CallArgument, CallFrame, ExceptionDetails, ObjectSubtype, ObjectType, RemoteObject, StackTrace,
};
use serde_json::Value;

use crate::backend::common::split_error_message;
use crate::backend::remote_value::{RemoteKind, RemoteTold, js_string};
use crate::console_message::{ConsoleMessageLocation, ConsoleStackFrame};
use crate::error::{FerriError, Result};
use crate::js_handle::{EvaluateResult, HandleRemote, JSHandleBacking};
use crate::protocol::SerializedValue;

/// How many frames of a stack are kept, those it was awaited from included.
const MAX_FRAMES: usize = 64;

/// A script that threw answers without a protocol error: the throw is beside
/// the result, and a caller that does not look reports success for a call
/// that failed.
pub(super) fn thrown_in_page(exception: Option<&ExceptionDetails>) -> Result<()> {
  exception.map_or(Ok(()), |exception| {
    Err(FerriError::Backend(exception_message(exception)))
  })
}

/// The value a script of ours left, sent by value.
pub(super) fn value_of(result: RemoteObject, exception: Option<&ExceptionDetails>) -> Result<Option<Value>> {
  thrown_in_page(exception).map(|()| result.value)
}

/// What a script the user wrote ended with, or the error it threw.
pub(super) fn outcome(result: RemoteObject, exception: Option<&ExceptionDetails>) -> Result<RemoteObject> {
  match exception {
    Some(exception) => Err(FerriError::evaluation(exception_message(exception))),
    None => Ok(result),
  }
}

/// What the utility script answered with. It sends a value as the JSON of
/// ours, and nothing for `undefined`.
pub(super) fn evaluated(result: RemoteObject, by_value: bool, session: Option<&Arc<str>>) -> Result<EvaluateResult> {
  if by_value {
    return Ok(EvaluateResult::Value(crate::worker::decode_evaluation(
      result.value.unwrap_or_default(),
    )?));
  }
  Ok(EvaluateResult::Handle(backing(&result, session), is_node(&result)))
}

pub(super) fn by_value(value: impl Into<Value>) -> CallArgument {
  CallArgument {
    value: Some(value.into()),
    ..CallArgument::default()
  }
}

pub(super) fn by_id(object: &str) -> CallArgument {
  CallArgument {
    object_id: Some(object.to_string()),
    ..CallArgument::default()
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
pub(super) fn backing(object: &RemoteObject, session: Option<&Arc<str>>) -> JSHandleBacking {
  if let Some(id) = &object.object_id {
    return JSHandleBacking::Remote(HandleRemote::Cdp {
      object_id: Arc::from(id.as_str()),
      session_id: session.cloned(),
    });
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
    unserializable: object.unserializable_value.as_deref(),
    description: object.description.as_deref(),
  }
}

/// How a value reads in a message, after `crExecutionContext.ts::renderPreview`.
pub(super) fn preview(object: &RemoteObject) -> Option<String> {
  told(object).preview(object.preview.as_ref().map(|preview| {
    preview
      .properties
      .iter()
      .map(|property| (property.name.as_str(), property.value.as_deref()))
  }))
}

/// A line or a column. Neither is ever below 0 nor near the end of a `u32`.
fn place(at: i64) -> u32 {
  u32::try_from(at.max(0)).unwrap_or(u32::MAX)
}

/// Where a message came from, `crProtocolHelper.ts::toConsoleMessageLocation`.
pub(super) fn location(stack: Option<&StackTrace>) -> ConsoleMessageLocation {
  stack
    .and_then(|stack| stack.call_frames.first())
    .map_or_default(|frame| ConsoleMessageLocation {
      url: frame.url.clone(),
      line_number: place(frame.line_number),
      column_number: place(frame.column_number),
    })
}

/// Every frame of a stack, then those it was awaited from.
pub(super) fn stack_frames(stack: Option<&StackTrace>) -> Vec<ConsoleStackFrame> {
  std::iter::successors(stack, |stack| stack.parent.as_deref())
    .flat_map(|stack| &stack.call_frames)
    .take(MAX_FRAMES)
    .map(|frame| ConsoleStackFrame {
      function_name: frame.function_name.clone(),
      url: frame.url.clone(),
      line_number: place(frame.line_number),
      column_number: place(frame.column_number),
    })
    .collect()
}

/// What the page threw, with its stack: `getExceptionMessage`.
pub(super) fn exception_message(details: &ExceptionDetails) -> String {
  if let Some(exception) = &details.exception {
    if let Some(description) = &exception.description {
      return description.clone();
    }
    if let Some(value) = &exception.value {
      return js_string(value);
    }
  }
  let mut message = details.text.clone();
  for frame in details.stack_trace.iter().flat_map(|stack| &stack.call_frames) {
    let CallFrame {
      function_name,
      url,
      line_number,
      column_number,
      ..
    } = frame;
    let function_name = if function_name.is_empty() {
      "<anonymous>"
    } else {
      function_name
    };
    let _ = write!(
      message,
      "\n    at {function_name} ({url}:{line_number}:{column_number})"
    );
  }
  message
}

/// The name, message and stack of what the page threw: `exceptionToError`.
/// The message ends where the first line of the stack begins. An error whose
/// preview has a `name` goes by that one, as subclasses of `Error` do.
pub(super) fn error_details(details: &ExceptionDetails) -> crate::web_error::ErrorDetails {
  let told = exception_message(details);
  let lines: Vec<&str> = told.split('\n').collect();
  let (head, stack) = match lines.iter().position(|line| line.starts_with("    at")) {
    Some(first) => (lines[..first].join("\n"), told.clone()),
    None => (told.clone(), String::new()),
  };
  let (name, message) = split_error_message(&head);
  let own_name = details
    .exception
    .as_ref()
    .and_then(|exception| exception.preview.as_ref())
    .and_then(|preview| preview.properties.iter().find(|property| property.name == "name"))
    .and_then(|property| property.value.clone());
  crate::web_error::ErrorDetails {
    name: own_name.unwrap_or(name),
    message,
    stack,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn read(object: &Value) -> RemoteObject {
    serde_json::from_value(object.clone()).unwrap()
  }

  #[test]
  fn remote_objects_read_as_playwright_prints_them() {
    for (object, expected) in [
      (json!({"type": "undefined"}), "undefined"),
      (json!({"type": "object", "subtype": "null", "value": null}), "null"),
      (json!({"type": "number", "value": 1.5}), "1.5"),
      (
        json!({"type": "number", "unserializableValue": "-0", "description": "-0"}),
        "-0",
      ),
      (
        json!({"type": "object", "description": "Object", "preview": {"properties": [
          {"name": "a", "type": "number", "value": "1"}, {"name": "b", "type": "accessor"}]}}),
        "{a: 1, b: undefined}",
      ),
      (
        json!({"type": "object", "subtype": "array", "description": "Array(6)", "preview": {"properties": [
          {"name": "4", "value": "x"}, {"name": "1", "value": "y"}, {"name": "extra", "value": "z"}]}}),
        "[empty, y, empty x 2, x]",
      ),
      (
        json!({"type": "object", "subtype": "map", "description": "Map(1)"}),
        "Map(1)",
      ),
      (
        json!({"type": "object", "subtype": "node", "description": "div"}),
        "JSHandle@node",
      ),
    ] {
      assert_eq!(preview(&read(&object)).as_deref(), Some(expected), "{object}");
    }
    assert_eq!(preview(&read(&json!({"type": "object"}))), None);
  }

  #[test]
  fn a_stack_goes_on_with_what_it_was_awaited_from() {
    let stack: StackTrace = serde_json::from_value(json!({
      "callFrames": [
        { "functionName": "inner", "scriptId": "1", "url": "https://example.test/a.js", "lineNumber": 10, "columnNumber": 2 },
        { "functionName": "", "scriptId": "1", "url": "https://example.test/a.js", "lineNumber": 25, "columnNumber": 0 }
      ],
      "parent": {
        "callFrames": [
          { "functionName": "onClick", "scriptId": "2", "url": "https://example.test/ui.js", "lineNumber": 7, "columnNumber": 4 }
        ]
      }
    }))
    .unwrap();
    let frames = stack_frames(Some(&stack));
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0].function_name, "inner");
    assert_eq!(frames[0].url, "https://example.test/a.js");
    assert_eq!((frames[0].line_number, frames[0].column_number), (10, 2));
    assert_eq!(
      (frames[2].function_name.as_str(), frames[2].line_number),
      ("onClick", 7)
    );
    assert_eq!(location(Some(&stack)).line_number, 10);
    assert_eq!(stack_frames(None), []);
  }
}
