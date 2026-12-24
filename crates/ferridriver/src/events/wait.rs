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
  settled: Option<Result<T>>,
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
      settled: None,
    }
  }

  /// The wait for something there is no more waiting for.
  pub(crate) fn settled(mut self, outcome: Result<T>) -> Self {
    self.settled = Some(outcome);
    self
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
    if let Some(outcome) = self.settled {
      return outcome;
    }
    let awaited = format!("event \"{}\"", self.name);
    self
      .events
      .first_accepted(&awaited, self.timeout_ms, |event| {
        std::future::ready(if E::matches_name(&self.name, &event) {
          let payload = (self.payload)(event);
          Ok(payload.filter(|payload| self.matching.as_ref().is_none_or(|matching| matching(payload))))
        } else {
          E::ends(&self.name, &event).map_or(Ok(None), Err)
        })
      })
      .await?
  }
}

impl<E: EmitterEvent, T: Send + 'static> IntoFuture for EventWait<E, T> {
  type Output = Result<T>;
  type IntoFuture = Pin<Box<dyn Future<Output = Result<T>> + Send>>;

  fn into_future(self) -> Self::IntoFuture {
    Box::pin(self.next())
  }
}
