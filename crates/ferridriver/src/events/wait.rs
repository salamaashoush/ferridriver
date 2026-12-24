//! Waiting for one event.

use std::future::{Future, IntoFuture};
use std::pin::Pin;

use super::{EmitterEvent, EventSubscription, WaiterGuard};
use crate::error::Result;

type Matching<T> = Box<dyn Fn(&T) -> bool + Send + Sync>;

type Ready = Pin<Box<dyn Future<Output = Result<()>> + Send>>;

/// A wait for an event, listening since it was made: what is triggered
/// between then and the `await` is not missed. A dialog that opens is the
/// wait's to answer.
///
/// ```no_run
/// # use ferridriver::prelude::*;
/// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
/// let response = page
///   .wait_for_event(event::Response)
///   .matching(|response| response.status() == 200)
///   .timeout(5_000);
/// page.click("#save").await?;
/// println!("{}", response.await?.url());
/// # Ok(())
/// # }
/// ```
#[must_use = "a wait does nothing until awaited"]
pub struct EventWait<E, T> {
  listening: WaiterGuard<E>,
  events: EventSubscription<E>,
  name: String,
  payload: fn(E) -> Option<T>,
  matching: Option<Matching<T>>,
  timeout_ms: u64,
  ready: Option<Ready>,
  settled: Option<Result<T>>,
}

impl<E, T> std::fmt::Debug for EventWait<E, T> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("EventWait")
      .field("event", &self.name)
      .field("timeout_ms", &self.timeout_ms)
      .finish_non_exhaustive()
  }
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
      listening,
      events,
      name,
      payload,
      matching: None,
      timeout_ms,
      ready: None,
      settled: None,
    }
  }

  /// The wait for something there is no more waiting for.
  pub(crate) fn settled(mut self, outcome: Result<T>) -> Self {
    self.settled = Some(outcome);
    self
  }

  /// Fail when `ready`, which has the browser report the event, does.
  pub(crate) fn once_ready(mut self, ready: impl Future<Output = Result<()>> + Send + 'static) -> Self {
    self.ready = Some(Box::pin(ready));
    self
  }

  /// Until the browser reports the event.
  pub(super) async fn ready(&mut self) -> Result<()> {
    match self.ready.take() {
      Some(ready) => ready.await,
      None => Ok(()),
    }
  }

  /// How long to wait, in milliseconds or as a `Duration`; 0 is forever.
  pub fn timeout(mut self, timeout: impl Into<crate::options::TimeoutMs>) -> Self {
    self.timeout_ms = timeout.into().0;
    self
  }

  /// Pass over the events `predicate` turns down.
  pub fn matching(mut self, predicate: impl Fn(&T) -> bool + Send + Sync + 'static) -> Self {
    self.listening.turn_picky(&self.name);
    self.matching = Some(match self.matching.take() {
      Some(earlier) => Box::new(move |payload| earlier(payload) && predicate(payload)),
      None => Box::new(predicate),
    });
    self
  }

  /// The first thing `accept` makes of an event, in its own time: for a
  /// predicate that has to be awaited, wherever this future is polled.
  ///
  /// # Errors
  ///
  /// As awaiting the wait. What `accept` itself fails with is the inner
  /// error.
  pub async fn first_accepted<R, X, F, Fut>(mut self, mut accept: F) -> Result<std::result::Result<R, X>>
  where
    F: FnMut(T) -> Fut,
    Fut: Future<Output = std::result::Result<Option<R>, X>>,
  {
    enum Stopped<X> {
      Here(crate::error::FerriError),
      ByCaller(X),
    }
    self.ready().await?;
    if let Some(outcome) = self.settled.take() {
      return match accept(outcome?).await {
        Ok(Some(found)) => Ok(Ok(found)),
        Ok(None) => Err(crate::error::FerriError::target_closed(None)),
        Err(error) => Ok(Err(error)),
      };
    }
    self.listening.turn_picky(&self.name);
    let awaited = format!("event \"{}\"", self.name);
    let (name, payload, matching) = (&self.name, self.payload, &self.matching);
    let found = self
      .events
      .first_accepted(&awaited, self.timeout_ms, |event| {
        let asked = if E::matches_name(name, &event) {
          let taken = payload(event).filter(|payload| matching.as_ref().is_none_or(|matching| matching(payload)));
          Ok(taken.map(&mut accept))
        } else {
          E::ends(name, &event).map_or(Ok(None), Err)
        };
        async move {
          match asked {
            Ok(Some(asked)) => asked.await.map_err(Stopped::ByCaller),
            Ok(None) => Ok(None),
            Err(error) => Err(Stopped::Here(error)),
          }
        }
      })
      .await?;
    match found {
      Ok(found) => Ok(Ok(found)),
      Err(Stopped::ByCaller(error)) => Ok(Err(error)),
      Err(Stopped::Here(error)) => Err(error),
    }
  }

  async fn next(mut self) -> Result<T> {
    self.ready().await?;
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
