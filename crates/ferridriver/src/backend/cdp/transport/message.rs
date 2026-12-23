//! An event as the browser told of it.

use std::sync::OnceLock;

use ferridriver_cdp_proto::CdpEvent;
use serde_json::value::RawValue;

/// One event, shared by everyone who listens for it. What it says stays
/// text until the first of them asks, and is read once for all.
#[derive(Debug)]
pub struct CdpMessage {
  method: Box<str>,
  session: Option<Box<str>>,
  params: Box<RawValue>,
  event: OnceLock<Option<Box<dyn Held>>>,
}

/// An event behind a trait, whose bounds say what the compiler would
/// otherwise find out by following every type of the protocol from every
/// future that has a page.
trait Held: std::fmt::Debug + Send + Sync {
  fn get(&self) -> &CdpEvent;
}

impl Held for CdpEvent {
  fn get(&self) -> &CdpEvent {
    self
  }
}

impl CdpMessage {
  /// `None` when `params` is not JSON.
  pub(super) fn new(method: &str, session: &str, params: &[u8]) -> Option<Self> {
    let params = if params.is_empty() { b"{}" } else { params };
    Some(Self {
      method: method.into(),
      session: (!session.is_empty()).then(|| session.into()),
      params: serde_json::from_slice(params).ok()?,
      event: OnceLock::new(),
    })
  }

  #[must_use]
  pub fn method(&self) -> &str {
    &self.method
  }

  /// The session the event is of. `None` for one of the browser's own.
  #[must_use]
  pub fn session(&self) -> Option<&str> {
    self.session.as_deref()
  }

  /// What the event says, as it came.
  #[must_use]
  pub fn params(&self) -> &str {
    self.params.get()
  }

  /// The event by its type. `None` for one ferridriver has no use for, or
  /// one that does not say what the protocol has it say.
  #[must_use]
  pub fn event(&self) -> Option<&CdpEvent> {
    let event = self.event.get_or_init(|| {
      let parsed = CdpEvent::parse(&self.method, self.params().as_bytes()).unwrap_or_else(|error| {
        tracing::warn!(target: "ferridriver::cdp::recv", method = self.method(), %error, "an event does not say what the protocol has it say");
        None
      });
      parsed.map(|event| Box::new(event) as Box<dyn Held>)
    });
    event.as_deref().map(Held::get)
  }
}
