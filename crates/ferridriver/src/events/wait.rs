//! Waiting for one event.

use std::future::{Future, IntoFuture};
use std::pin::Pin;

use super::{EmitterEvent, EventSubscription, WaiterGuard};
use crate::error::Result;

type Matching<T> = Box<dyn Fn(&T) -> bool + Send + Sync>;

/// A wait for an event, listening since it was made: what is triggered
/// between then and the `await` is not missed.
///
/// ```ignore
/// let response = page
///   .wait_for_event(event::Response)
///   .matching(|response| response.status() == 200)
///   .timeout(5_000);
/// page.click("#save").await?;
/// println!("{}", response.await?.url());
/// ```
#[must_use = "a wait does nothing until awaited"]
pub struct EventWait<E, T> {
  _listening: WaiterGuard<E>,
  events: EventSubscription<E>,
  name: String,
  payload: fn(E) -> Option<T>,
  matching: Option<Matching<T>>,
  timeout_ms: u64,
}

impl<E: EmitterEvent, T: Send + 'static> EventWait<E, T> {
  pub(super) fn new(
    listening: WaiterGuard<E>,
    events: EventSubscription<E>,
    name: String,
    payload: fn(E) -> Option<T>,
    timeout_ms: u64,
  ) -> Self {
    Self {
      _listening: listening,
      events,
      name,
      payload,
      matching: None,
      timeout_ms,
    }
  }

  /// How long to wait, in milliseconds or as a `Duration`; 0 is forever.
  pub fn timeout(mut self, timeout: impl Into<crate::options::TimeoutMs>) -> Self {
    self.timeout_ms = timeout.into().0;
    self
  }

  /// Pass over the events `predicate` turns down.
  pub fn matching(mut self, predicate: impl Fn(&T) -> bool + Send + Sync + 'static) -> Self {
    self.matching = Some(Box::new(predicate));
    self
  }

  async fn next(mut self) -> Result<T> {
    let found = self
      .events
      .first_accepted("event", self.timeout_ms, |event| {
        let found = E::matches_name(&self.name, &event)
          .then(|| (self.payload)(event))
          .flatten()
          .filter(|payload| self.matching.as_ref().is_none_or(|matching| matching(payload)));
        std::future::ready(Ok::<_, std::convert::Infallible>(found))
      })
      .await?;
    match found {
      Ok(payload) => Ok(payload),
      Err(never) => match never {},
    }
  }
}

impl<E: EmitterEvent, T: Send + 'static> IntoFuture for EventWait<E, T> {
  type Output = Result<T>;
  type IntoFuture = Pin<Box<dyn Future<Output = Result<T>> + Send>>;

  fn into_future(self) -> Self::IntoFuture {
    Box::pin(self.next())
  }
}
