//! An event as a browser told of it.

use std::sync::OnceLock;

use ferridriver_types::protocol::Event;
use serde_json::value::RawValue;

/// One event, shared by everyone who listens for it. What it says stays
/// text until the first of them asks, and is read once for all.
#[derive(Debug)]
pub struct Notification<E> {
  method: Box<str>,
  session: Option<Box<str>>,
  params: Box<RawValue>,
  event: OnceLock<Option<Box<dyn Held<E>>>>,
}

/// An event behind a trait, whose bounds say what the compiler would
/// otherwise find out by following every type of the protocol from every
/// future that has a page.
trait Held<E>: std::fmt::Debug + Send + Sync {
  fn told(&self) -> &E;
}

impl<E: std::fmt::Debug + Send + Sync> Held<E> for E {
  fn told(&self) -> &E {
    self
  }
}

impl<E: Event + std::fmt::Debug + Send + Sync + 'static> Notification<E> {
  /// An event of `session`, which is empty for one of the browser's own.
  /// `None` when `params` is not JSON.
  #[must_use]
  pub fn new(method: &str, session: &str, params: &[u8]) -> Option<Self> {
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
  pub fn event(&self) -> Option<&E> {
    let event = self.event.get_or_init(|| {
      let parsed = E::parse(&self.method, self.params().as_bytes()).unwrap_or_else(|error| {
        tracing::warn!(target: "ferridriver::protocol", method = self.method(), %error, "an event does not say what the protocol has it say");
        None
      });
      parsed.map(|event| Box::new(event) as Box<dyn Held<E>>)
    });
    event.as_deref().map(Held::told)
  }
}
