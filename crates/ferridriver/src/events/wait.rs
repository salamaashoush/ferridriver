//! Waiting for one event.

use std::future::{Future, IntoFuture};
use std::pin::Pin;

use super::{EmitterEvent, EventSubscription, WaiterGuard};
use crate::error::{FerriError, Result};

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
    let limit = (self.timeout_ms > 0).then(|| std::time::Duration::from_millis(self.timeout_ms));
    let next = async {
      while let Some(event) = self.events.recv().await {
        if E::matches_name(&self.name, &event)
          && let Some(payload) = (self.payload)(event)
          && self.matching.as_ref().is_none_or(|matching| matching(&payload))
        {
          return Ok(payload);
        }
      }
      Err(FerriError::target_closed(Some("event channel closed".into())))
    };
    match limit {
      Some(limit) => tokio::time::timeout(limit, next)
        .await
        .unwrap_or_else(|_| Err(FerriError::timeout("waiting for event", self.timeout_ms))),
      None => next.await,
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
