//! Commands, answers and events of the `WebDriver` `BiDi` protocol.
//!
//! All but this file and `values.rs` is written by
//! `scripts/bidi_protocol.py` from the types Playwright keeps of the
//! standard. A command names its method and the answer it gets, so neither
//! can be mixed up with another's.
//!
//! The browser may be behind the standard. A plain field it leaves out, or
//! has `null` for, has its default, and a word the protocol does not have is `Unknown`. The id
//! of a browsing context or a request must be there.

#![expect(
  clippy::option_option,
  reason = "what is left out stays as it is, and what is null is reset"
)]

pub mod browser;
pub mod browsing_context;
pub mod emulation;
pub mod events;
pub mod input;
pub mod log;
pub mod network;
pub mod permissions;
pub mod script;
pub mod session;
pub mod storage;
mod values;
pub mod web_extension;

pub use events::BidiEvent;
use ferridriver_types::protocol::or_default;
pub use ferridriver_types::protocol::{Command, EmptyResponse, Event};

#[cfg(test)]
mod tests {
  use super::*;
  use script::{EvaluateResult, LocalValue, RemoteValue, Target};
  use serde_json::json;

  fn event(method: &str, params: &serde_json::Value) -> Result<Option<BidiEvent>, serde_json::Error> {
    BidiEvent::parse(method, params.to_string().as_bytes())
  }

  #[test]
  fn commands_leave_out_what_is_not_given() {
    assert_eq!(serde_json::to_string(&session::Status {}).unwrap(), "{}");
    assert_eq!(serde_json::to_string(&browser::Close {}).unwrap(), "{}");
    let navigate = browsing_context::Navigate {
      context: "ctx-1",
      url: "https://example.com/",
      wait: Some(browsing_context::ReadinessState::Complete),
    };
    assert_eq!(
      serde_json::to_value(navigate).unwrap(),
      json!({ "context": "ctx-1", "url": "https://example.com/", "wait": "complete" })
    );
    let intercept = network::AddIntercept {
      phases: &[network::InterceptPhase::BeforeRequestSent],
      contexts: Some(&["ctx-1"]),
      ..Default::default()
    };
    assert_eq!(
      serde_json::to_value(intercept).unwrap(),
      json!({ "phases": ["beforeRequestSent"], "contexts": ["ctx-1"] })
    );
  }

  #[test]
  fn what_a_command_resets_is_null() {
    let viewport = browsing_context::SetViewport {
      context: Some("ctx-1"),
      viewport: Some(None),
      ..Default::default()
    };
    assert_eq!(
      serde_json::to_value(viewport).unwrap(),
      json!({ "context": "ctx-1", "viewport": null })
    );
    let scripting = emulation::SetScriptingEnabled {
      contexts: Some(&["ctx-1"]),
      ..Default::default()
    };
    assert_eq!(
      serde_json::to_value(scripting).unwrap(),
      json!({ "enabled": null, "contexts": ["ctx-1"] })
    );
  }

  #[test]
  fn arguments_say_what_they_are() {
    let call = script::CallFunction {
      function_declaration: "f",
      target: Target::sandboxed("ctx-1", "world"),
      arguments: Some(&[
        "x".into(),
        true.into(),
        2.0.into(),
        LocalValue::node("n1"),
        LocalValue::object("h1"),
        LocalValue::Channel(script::ChannelValue::new("c1")),
      ]),
      ..Default::default()
    };
    assert_eq!(
      serde_json::to_value(call).unwrap(),
      json!({
        "functionDeclaration": "f",
        "awaitPromise": false,
        "target": { "context": "ctx-1", "sandbox": "world" },
        "arguments": [
          { "type": "string", "value": "x" },
          { "type": "boolean", "value": true },
          { "type": "number", "value": 2 },
          { "sharedId": "n1" },
          { "handle": "h1" },
          { "type": "channel", "value": { "channel": "c1" } },
        ],
      })
    );
  }

  #[test]
  fn a_script_comes_to_a_value_or_throws() {
    let came: EvaluateResult = serde_json::from_value(json!({
      "type": "success", "realm": "r1",
      "result": { "type": "node", "sharedId": "n1", "value": { "nodeType": 1, "childNodeCount": 0 } },
    }))
    .unwrap();
    assert_eq!(came.into_value().unwrap().shared_id(), Some("n1"));
    let threw: EvaluateResult = serde_json::from_value(json!({
      "type": "exception", "exceptionDetails": { "text": "Error: no" },
    }))
    .unwrap();
    assert_eq!(threw.into_value().unwrap_err(), "Error: no");
    let other: RemoteValue = serde_json::from_value(json!({ "type": "iterator", "handle": "h1" })).unwrap();
    assert_eq!(other, RemoteValue::Unknown);
  }

  #[test]
  fn an_object_has_text_or_values_for_keys() {
    let map: RemoteValue = serde_json::from_value(json!({ "type": "map", "value": [
      ["a", { "type": "null" }],
      [{ "type": "number", "value": "NaN" }, { "type": "undefined" }],
    ] }))
    .unwrap();
    let RemoteValue::Map(map) = map else { panic!("a map") };
    let entries = map.value.unwrap();
    assert_eq!(entries[0].0, script::RemoteKey::Text("a".to_owned()));
    assert!(matches!(&entries[1].0, script::RemoteKey::RemoteValue(key) if matches!(**key, RemoteValue::Number(_))));
  }

  #[test]
  fn events_are_told_apart_by_name() {
    let prompt = json!({ "context": "ctx-1", "type": "confirm", "message": "Sure?", "handler": "ignore" });
    assert!(matches!(
      event("browsingContext.userPromptOpened", &prompt),
      Ok(Some(BidiEvent::BrowsingContextUserPromptOpened(prompt)))
        if prompt.r#type == browsing_context::UserPromptType::Confirm && prompt.message == "Sure?"
    ));
    let entry = json!({
      "type": "console", "method": "log", "level": "info", "text": "hello", "timestamp": 1,
      "source": { "realm": "r1", "context": "ctx-1" }, "args": [{ "type": "string", "value": "hello" }],
    });
    assert!(matches!(
      event("log.entryAdded", &entry),
      Ok(Some(BidiEvent::LogEntryAdded(log::Entry::Console(entry)))) if entry.args[0].as_str() == Some("hello")
    ));
    let other =
      json!({ "type": "deprecation", "level": "warn", "text": "old", "timestamp": 1, "source": { "realm": "r1" } });
    assert!(matches!(
      event("log.entryAdded", &other),
      Ok(Some(BidiEvent::LogEntryAdded(log::Entry::GenericLogEntry(_))))
    ));
    assert!(matches!(event("vendor.somethingElse", &json!({})), Ok(None)));
  }

  #[test]
  fn an_event_may_leave_out_all_but_its_ids() {
    assert!(event("browsingContext.load", &json!({ "context": "ctx-1" })).is_ok());
    assert!(event("browsingContext.load", &json!({ "url": "https://example.com/" })).is_err());
    // What Firefox says of a tab that is gone.
    let gone = json!({ "context": "ctx-1", "clientWindow": null, "url": null, "userContext": null, "children": null });
    assert!(event("browsingContext.contextDestroyed", &gone).is_ok());
    assert!(event("network.responseStarted", &json!({ "request": { "request": "1" } })).is_ok());
    assert!(event("network.responseStarted", &json!({ "context": "ctx-1" })).is_err());
  }
}
