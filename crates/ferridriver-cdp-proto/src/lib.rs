//! Commands, answers and events of the Chrome `DevTools` Protocol.
//!
//! All but this file is written by `scripts/protocol.py` from the protocol
//! Chromium tells of itself: the commands and events that script names, and
//! the types they need. A command names its method and the answer it gets,
//! so neither can be mixed up with another's.
//!
//! The browser may be an older Chrome or another engine that speaks CDP. A
//! plain field it leaves out, or has `null` for, has its default, and one
//! the protocol calls experimental is an `Option`. An id must be there.

#![expect(clippy::struct_field_names, reason = "these are the names of the protocol")]
#![expect(
  clippy::struct_excessive_bools,
  reason = "the protocol tells of its flags one by one"
)]

pub mod accessibility;
pub mod browser;
pub mod css;
pub mod debugger;
pub mod dom;
pub mod dom_debugger;
pub mod emulation;
pub mod events;
pub mod fetch;
pub mod heap_profiler;
pub mod input;
pub mod inspector;
pub mod io;
pub mod network;
pub mod page;
pub mod performance;
pub mod profiler;
pub mod runtime;
pub mod security;
pub mod storage;
pub mod target;
pub mod tracing;
pub mod web_mcp;

pub use events::CdpEvent;
pub use ferridriver_types::protocol::{Command, EmptyResponse, Event};
use ferridriver_types::protocol::{or_default, present};
use serde::Deserialize;

/// The site a partitioned cookie is kept for. Chrome before 129 gives the
/// site alone, as text.
fn partition_key<'de, D: serde::Deserializer<'de>>(
  deserializer: D,
) -> Result<Option<network::CookiePartitionKey>, D::Error> {
  #[derive(Deserialize)]
  #[serde(untagged)]
  enum Told {
    Site(String),
    Key(network::CookiePartitionKey),
  }
  let key = match Option::deserialize(deserializer)? {
    Some(Told::Key(key)) => key,
    Some(Told::Site(site)) => site.as_str().into(),
    None => return Ok(None),
  };
  Ok(Some(key).filter(|key| !key.top_level_site.is_empty()))
}

impl From<&str> for network::CookiePartitionKey {
  fn from(site: &str) -> Self {
    Self {
      top_level_site: site.to_owned(),
      has_cross_site_ancestor: false,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn event(method: &str, params: &serde_json::Value) -> Result<Option<CdpEvent>, serde_json::Error> {
    CdpEvent::parse(method, params.to_string().as_bytes())
  }

  #[test]
  fn commands_leave_out_what_is_not_given() {
    assert_eq!(serde_json::to_string(&page::StopLoading {}).unwrap(), "{}");
    assert_eq!(serde_json::to_string(&browser::GetVersion {}).unwrap(), "{}");
    let navigate = page::Navigate {
      url: "https://example.com",
      ..Default::default()
    };
    assert_eq!(
      serde_json::to_value(navigate).unwrap(),
      json!({ "url": "https://example.com" })
    );
    let create = target::CreateTarget {
      url: "about:blank",
      browser_context_id: Some("ctx-1"),
      background: Some(true),
      ..Default::default()
    };
    assert_eq!(
      serde_json::to_value(create).unwrap(),
      json!({ "url": "about:blank", "browserContextId": "ctx-1", "background": true })
    );
    let read = io::Read {
      handle: "h1",
      ..Default::default()
    };
    assert_eq!(serde_json::to_value(read).unwrap(), json!({ "handle": "h1" }));
    let cancel = web_mcp::CancelInvocation { invocation_id: "inv-1" };
    assert_eq!(
      serde_json::to_value(cancel).unwrap(),
      json!({ "invocationId": "inv-1" })
    );
  }

  #[test]
  fn an_empty_answer_may_say_more() {
    let _: EmptyResponse = serde_json::from_str("{}").unwrap();
    let _: EmptyResponse = serde_json::from_str(r#"{"ignored":true}"#).unwrap();
  }

  #[test]
  fn events_are_read_by_their_name() {
    let console = json!({ "type": "warning", "args": [{ "type": "string", "value": "hi" }], "executionContextId": 3, "timestamp": 1234.5 });
    assert!(
      matches!(event("Runtime.consoleAPICalled", &console), Ok(Some(CdpEvent::RuntimeConsoleAPICalled(e))) if e.r#type == runtime::ConsoleAPICalledType::Warning && e.args.len() == 1)
    );
    let dialog = json!({ "type": "prompt", "message": "Name?", "defaultPrompt": "Alice" });
    assert!(
      matches!(event("Page.javascriptDialogOpening", &dialog), Ok(Some(CdpEvent::PageJavascriptDialogOpening(e))) if e.r#type == page::DialogType::Prompt && e.default_prompt.as_deref() == Some("Alice"))
    );
    let download = json!({ "guid": "g1", "state": "completed" });
    assert!(
      matches!(event("Browser.downloadProgress", &download), Ok(Some(CdpEvent::BrowserDownloadProgress(e))) if e.guid == "g1" && e.state == browser::DownloadProgressState::Completed)
    );
    let load = json!({ "frameId": "F1", "loaderId": "L1", "name": "load", "timestamp": 1.0 });
    assert!(
      matches!(event("Page.lifecycleEvent", &load), Ok(Some(CdpEvent::PageLifecycleEvent(e))) if e.name == "load" && e.loader_id == "L1")
    );
    assert!(matches!(
      event("Inspector.targetCrashed", &json!({})),
      Ok(Some(CdpEvent::InspectorTargetCrashed))
    ));
    assert!(matches!(event("Unknown.method", &json!({})), Ok(None)));
  }

  #[test]
  fn a_plain_field_may_be_missing_but_an_id_may_not() {
    let frame = json!({ "frame": { "id": "F1", "loaderId": "L1", "url": "https://example.test/", "name": "main" } });
    assert!(
      matches!(event("Page.frameNavigated", &frame), Ok(Some(CdpEvent::PageFrameNavigated(e))) if e.frame.id == "F1")
    );
    assert!(event("Page.frameNavigated", &json!({ "bad": true })).is_err());
    let attached = json!({ "sessionId": "S1", "targetInfo": { "targetId": "T1", "type": "page", "browserContextId": "BC1" }, "waitingForDebugger": true });
    let Ok(Some(CdpEvent::TargetAttachedToTarget(attached))) = event("Target.attachedToTarget", &attached) else {
      panic!("an attached target");
    };
    assert!(attached.waiting_for_debugger && attached.session_id == "S1");
    let info = attached.target_info;
    assert_eq!(
      (info.target_id.as_str(), info.r#type.as_str(), info.url.as_str()),
      ("T1", "page", "")
    );
    assert_eq!(info.browser_context_id.as_deref(), Some("BC1"));
    assert!(
      event(
        "Target.attachedToTarget",
        &json!({ "sessionId": "S1", "targetInfo": {} })
      )
      .is_err()
    );
  }

  #[test]
  fn a_cookies_site_is_text_before_chrome_129_and_an_object_since() {
    let site = |key: serde_json::Value| {
      let cookie = json!({ "name": "__Host-sid", "value": "abc", "domain": "embed.example.com", "path": "/", "partitionKey": key });
      let cookie: network::Cookie = serde_json::from_value(cookie).unwrap();
      cookie.partition_key.map(|key| key.top_level_site)
    };
    assert_eq!(
      site(json!("https://top.example.com")).as_deref(),
      Some("https://top.example.com")
    );
    let object = json!({ "topLevelSite": "https://top.example.com", "hasCrossSiteAncestor": true });
    assert_eq!(site(object).as_deref(), Some("https://top.example.com"));
    assert_eq!(
      site(json!({ "topLevelSite": "https://site.test" })).as_deref(),
      Some("https://site.test")
    );
    assert_eq!(site(json!({ "topLevelSite": "" })), None);
    assert_eq!(site(json!(null)), None);
  }

  #[test]
  fn a_cookie_is_set_for_its_site() {
    let cookie = network::CookieParam {
      name: "__Host-chip".into(),
      value: "val".into(),
      partition_key: Some("https://top.example.com".into()),
      ..Default::default()
    };
    assert_eq!(
      serde_json::to_value(&cookie).unwrap(),
      json!({ "name": "__Host-chip", "value": "val", "partitionKey": { "topLevelSite": "https://top.example.com", "hasCrossSiteAncestor": false } })
    );
  }
}
