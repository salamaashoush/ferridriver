//! Commands, answers and events of Juggler, the protocol Playwright
//! patches into its Firefox build.
//!
//! All but this file is written by `scripts/juggler-proto.py` from
//! `packages/playwright-core/src/server/firefox/protocol.d.ts`. A
//! command names its method and the answer it gets, so neither can be
//! mixed up with another's. The browser refuses a `null` where it expects
//! a value, so what is not set is left out.

pub mod browser;
pub mod events;
pub mod heap;
pub mod network;
pub mod page;
mod revision;
pub mod runtime;

pub use events::JugglerEvent;
pub use revision::FIREFOX_BUILD;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// A command, with its method and its answer.
pub trait Command: Serialize {
  const METHOD: &'static str;
  type Response: DeserializeOwned;
}

/// A value that is there, `null` included: what is left out stands for
/// `undefined`.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<serde_json::Value>, D::Error> {
  serde::Deserialize::deserialize(deserializer).map(Some)
}

/// The answer of a command that has nothing to say.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct EmptyResponse;

impl<'de> serde::Deserialize<'de> for EmptyResponse {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    serde::de::IgnoredAny::deserialize(deserializer).map(|_| Self)
  }
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn what_is_not_set_is_left_out() {
    let navigate = page::Navigate {
      frame_id: "f",
      url: "https://example.com/",
      referer: None,
    };
    assert_eq!(page::Navigate::METHOD, "Page.navigate");
    assert_eq!(
      serde_json::to_value(navigate).expect("json"),
      json!({ "frameId": "f", "url": "https://example.com/" })
    );
    assert_eq!(serde_json::to_value(browser::GetInfo {}).expect("json"), json!({}));
  }

  #[test]
  fn undefined_and_null_are_told_apart() {
    let value = |result| {
      serde_json::from_value::<runtime::EvaluateResponse>(json!({ "result": result }))
        .expect("answer")
        .result
        .expect("result")
        .value
    };
    assert_eq!(value(json!({})), None);
    assert_eq!(value(json!({ "value": null })), Some(json!(null)));
    let empty: EmptyResponse = serde_json::from_value(json!(null)).expect("empty");
    assert_eq!(empty, EmptyResponse);
  }

  #[test]
  fn an_event_is_known_by_its_name() {
    let committed = json!({ "frameId": "f", "navigationId": "n", "url": "about:blank", "name": "" });
    let event = JugglerEvent::parse("Page.navigationCommitted", committed.to_string().as_bytes());
    assert!(matches!(event, Ok(Some(JugglerEvent::PageNavigationCommitted(e))) if e.frame_id == "f"));
    assert!(matches!(
      JugglerEvent::parse("Page.ready", b""),
      Ok(Some(JugglerEvent::PageReady))
    ));
    assert!(matches!(JugglerEvent::parse("Page.unheardOf", b"{}"), Ok(None)));
    assert!(JugglerEvent::parse("Page.frameDetached", b"{}").is_err());
  }
}
