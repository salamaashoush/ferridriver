//! What a request is for.

/// What the page asked for a resource as, by Playwright's names
/// (`server/network.ts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceType {
  Document,
  Stylesheet,
  Image,
  Media,
  Font,
  Script,
  Fetch,
  Xhr,
  WebSocket,
  EventSource,
  Manifest,
  TextTrack,
  Beacon,
  Ping,
  CspReport,
  #[default]
  Other,
}

impl ResourceType {
  #[must_use]
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Document => "document",
      Self::Stylesheet => "stylesheet",
      Self::Image => "image",
      Self::Media => "media",
      Self::Font => "font",
      Self::Script => "script",
      Self::Fetch => "fetch",
      Self::Xhr => "xhr",
      Self::WebSocket => "websocket",
      Self::EventSource => "eventsource",
      Self::Manifest => "manifest",
      Self::TextTrack => "texttrack",
      Self::Beacon => "beacon",
      Self::Ping => "ping",
      Self::CspReport => "cspreport",
      Self::Other => "other",
    }
  }
}

impl std::fmt::Display for ResourceType {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}
