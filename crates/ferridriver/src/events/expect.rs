//! Doing something that brings about an event, and waiting for it.

use std::future::{Future, IntoFuture};
use std::pin::Pin;

use super::{EmitterEvent, EventWait};
use crate::action::ActionFuture;
use crate::error::Result;

/// An action and the event it brings about, as Playwright's `Promise.all` of
/// the two. Awaited, it runs the action and answers with what the event
/// brought and what the action did; it has listened since it was made.
///
/// ```no_run
/// # use ferridriver::prelude::*;
/// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
/// let (download, ()) = page
///   .expect_event(event::Download, || page.click("#export"))
///   .timeout(5_000)
///   .await?;
/// # Ok(())
/// # }
/// ```
///
/// It fails with the action's error if that fails, and with the wait's when
/// the event does not come.
#[must_use = "nothing happens until awaited"]
pub struct ExpectEvent<'a, E, T, R> {
  wait: EventWait<E, T>,
  action: Box<dyn FnOnce() -> ActionFuture<'a, R> + Send + 'a>,
}

impl<E, T, R> std::fmt::Debug for ExpectEvent<'_, E, T, R> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ExpectEvent")
      .field("wait", &self.wait)
      .finish_non_exhaustive()
  }
}

impl<'a, E: EmitterEvent, T: Send + 'static, R: Send + 'a> ExpectEvent<'a, E, T, R> {
  pub(crate) fn new<F, Fut>(wait: EventWait<E, T>, action: F) -> Self
  where
    F: FnOnce() -> Fut + Send + 'a,
    Fut: IntoFuture<Output = Result<R>>,
    Fut::IntoFuture: Send + 'a,
  {
    Self {
      wait,
      action: Box::new(move || Box::pin(action().into_future())),
    }
  }

  /// How long to wait for the event once the action is over, in milliseconds
  /// or as a `Duration`; 0 is forever.
  pub fn timeout(mut self, timeout: impl Into<crate::options::TimeoutMs>) -> Self {
    self.wait = self.wait.timeout(timeout);
    self
  }

  /// Pass over the events `predicate` turns down.
  pub fn matching(mut self, predicate: impl Fn(&T) -> bool + Send + Sync + 'static) -> Self {
    self.wait = self.wait.matching(predicate);
    self
  }
}

impl<'a, E: EmitterEvent, T: Send + 'static, R: Send + 'a> IntoFuture for ExpectEvent<'a, E, T, R> {
  type Output = Result<(T, R)>;
  type IntoFuture = Pin<Box<dyn Future<Output = Result<(T, R)>> + Send + 'a>>;

  fn into_future(mut self) -> Self::IntoFuture {
    Box::pin(async move {
      self.wait.ready().await?;
      let result = (self.action)().await?;
      Ok((self.wait.await?, result))
    })
  }
}

/// `expect_event` and a shorter name for it with each of the events listed,
/// on something that has `wait_for_event`.
macro_rules! expect_events {
  ($on:ty, $event:ident { $($(#[$doc:meta])* $name:ident: $key:ident => $payload:ty;)+ }) => {
    impl $on {
      /// Listen for `event`, run `action`, and answer with what the event
      /// brought and what the action did.
      ///
      /// ```no_run
      /// # use ferridriver::prelude::*;
      /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
      /// let (event, done) = page.expect_event(event::Console, || page.click("button")).timeout(5_000).await?;
      /// # Ok(())
      /// # }
      /// ```
      pub fn expect_event<'a, K, F, Fut, R>(
        &self,
        event: K,
        action: F,
      ) -> crate::events::ExpectEvent<'a, crate::events::$event, K::Payload, R>
      where
        K: crate::event::EventKey<crate::events::$event>,
        F: FnOnce() -> Fut + Send + 'a,
        Fut: std::future::IntoFuture<Output = crate::error::Result<R>>,
        Fut::IntoFuture: Send + 'a,
        R: Send + 'a,
      {
        crate::events::ExpectEvent::new(self.wait_for_event(event), action)
      }

      $(
        $(#[$doc])*
        pub fn $name<'a, F, Fut, R>(
          &self,
          action: F,
        ) -> crate::events::ExpectEvent<'a, crate::events::$event, $payload, R>
        where
          F: FnOnce() -> Fut + Send + 'a,
          Fut: std::future::IntoFuture<Output = crate::error::Result<R>>,
          Fut::IntoFuture: Send + 'a,
          R: Send + 'a,
        {
          self.expect_event(crate::event::$key, action)
        }
      )+
    }
  };
}

pub(crate) use expect_events;
