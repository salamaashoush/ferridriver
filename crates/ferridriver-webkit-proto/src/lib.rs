//! Commands, answers and events of the protocol Playwright's `WebKit`
//! build is driven with.
//!
//! All but this file is written by `scripts/protocol.py` from
//! `packages/playwright-core/src/server/webkit/protocol.d.ts`: the commands
//! and events that script names, and the types they need. A command names
//! its method and the answer it gets, so neither can be mixed up with
//! another's.

#![expect(clippy::struct_field_names, reason = "these are the names of the protocol")]

pub mod console;
pub mod dialog;
pub mod dom;
pub mod emulation;
pub mod events;
pub mod generic_types;
pub mod heap;
pub mod input;
pub mod network;
pub mod page;
pub mod playwright;
pub mod runtime;
pub mod screencast;
pub mod security;
pub mod target;
pub mod worker;

pub use events::WebKitEvent;
use ferridriver_types::protocol::present;
pub use ferridriver_types::protocol::{Command, EmptyResponse, Event};

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn unit_param_commands_serialize_as_empty_json_object() {
    assert_eq!(serde_json::to_string(&playwright::GetInfo {}).unwrap(), "{}");
    assert_eq!(serde_json::to_string(&page::Enable {}).unwrap(), "{}");
    assert_eq!(serde_json::to_string(&runtime::Enable {}).unwrap(), "{}");
    assert_eq!(serde_json::to_string(&network::Enable {}).unwrap(), "{}");
    assert_eq!(serde_json::to_string(&console::Enable {}).unwrap(), "{}");
    assert_eq!(serde_json::to_string(&worker::Enable {}).unwrap(), "{}");
  }

  #[test]
  fn playwright_navigate_omits_optional_referrer() {
    let cmd = playwright::Navigate {
      url: "https://example.com/",
      page_proxy_id: "page-1",
      frame_id: None,
      referrer: None,
    };
    let v = serde_json::to_value(cmd).unwrap();
    assert_eq!(
      v,
      serde_json::json!({ "url": "https://example.com/", "pageProxyId": "page-1" })
    );
  }

  #[test]
  fn an_event_is_told_by_its_name_and_may_say_more_than_is_known() {
    let parse = |method: &str, params: &str| WebKitEvent::parse(method, params.as_bytes());
    let created = parse(
      "Playwright.pageProxyCreated",
      r#"{"browserContextId":"c","pageProxyId":"p","openerId":"o","new":1}"#,
    );
    assert!(matches!(
      created,
      Ok(Some(WebKitEvent::PlaywrightPageProxyCreated(event))) if event.opener_id.as_deref() == Some("o")
    ));
    let message = r#"{"message":{"source":"a-new-one","level":"log","text":"hi"}}"#;
    let Ok(Some(WebKitEvent::ConsoleMessageAdded(event))) = parse("Console.messageAdded", message) else {
      panic!("not a message");
    };
    assert_eq!(event.message.source, console::ChannelSource::Unknown);
    assert!(matches!(parse("Page.notOurs", "{}"), Ok(None)));
    assert!(parse("Playwright.pageProxyDestroyed", "{}").is_err());
  }
}
