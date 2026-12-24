//! What calling a function in the page takes and gives, by type:
//!
//! ```no_run
//! # use ferridriver::prelude::*;
//! # async fn example(page: Page) -> Result<()> {
//! let title: String = page.evaluate("() => document.title").await?;
//! let items: u32 = page.evaluate("sel => document.querySelectorAll(sel).length").arg("li").await?;
//! page.evaluate::<()>("() => window.scrollTo(0, 0)").await?;
//!
//! let list = page.evaluate_handle("() => window.list").await?;
//! let third: Option<String> = page.evaluate("([list, n]) => list[n]").arg((&list, 2)).await?;
//! # Ok(())
//! # }
//! ```
//!
//! The source is a function or an expression. Its result has to fit the
//! type asked for: a function that returns nothing gives `()` or `None`.

use std::future::Future;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::action::Action;
use crate::error::Result;
use crate::options::{EvaluateOptions, Polling, TimeoutMs, WaitForFunctionOptions};
use crate::protocol::{SerializedArgument, SerializedValue, argument_from_serde, result_to_serde};

/// What a page function is called with: its argument, and the options `O`
/// of the call.
#[derive(Default)]
pub struct PageCall<O = ()> {
  arg: Option<Result<SerializedArgument>>,
  options: O,
}

impl<O, T> Action<'_, PageCall<O>, T> {
  /// The argument of the function. A [`JSHandle`](crate::JSHandle) or an
  /// [`ElementHandle`](crate::ElementHandle), alone or anywhere inside the
  /// value, is passed as the object it points at.
  ///
  /// Where the function is called with an element or an object of its own,
  /// the argument comes after it: `(element, arg) => ...`.
  pub fn arg(self, arg: impl Serialize) -> Self {
    self.with(|call| call.arg = Some(argument_from_serde(&arg)))
  }
}

impl<T> Action<'_, PageCall<EvaluateOptions>, T> {
  /// How long to wait for the element, in milliseconds or as a `Duration`;
  /// 0 is forever.
  pub fn timeout(self, timeout: impl Into<TimeoutMs>) -> Self {
    self.with(|call| call.options.timeout = Some(timeout.into().0))
  }
}

impl<T> Action<'_, PageCall<WaitForFunctionOptions>, T> {
  /// How often to call the function: on every animation frame, the default,
  /// or on an interval in milliseconds.
  pub fn polling(self, polling: impl Into<Polling>) -> Self {
    self.with(|call| call.options.polling = Some(polling.into()))
  }

  /// How long to wait, in milliseconds or as a `Duration`; 0 is forever.
  pub fn timeout(self, timeout: impl Into<TimeoutMs>) -> Self {
    self.with(|call| call.options.timeout = Some(timeout.into().0))
  }
}

/// A call whose answer `run` brings.
#[track_caller]
pub(crate) fn call<'a, O, T, F>(run: impl FnOnce(SerializedArgument, O) -> F + Send + 'a) -> Action<'a, PageCall<O>, T>
where
  O: Default + Send + 'a,
  F: Future<Output = Result<T>> + Send + 'a,
{
  Action::new(move |call: PageCall<O>| {
    Box::pin(async move {
      run(
        call.arg.unwrap_or_else(|| Ok(SerializedArgument::default()))?,
        call.options,
      )
      .await
    })
  })
}

/// [`call`], with the answer read as a `T`.
#[track_caller]
pub(crate) fn call_for<'a, O, T, F>(
  run: impl FnOnce(SerializedArgument, O) -> F + Send + 'a,
) -> Action<'a, PageCall<O>, T>
where
  O: Default + Send + 'a,
  T: DeserializeOwned + 'a,
  F: Future<Output = Result<SerializedValue>> + Send + 'a,
{
  call(move |arg, options| {
    let answer = run(arg, options);
    async move { result_to_serde(&answer.await?) }
  })
}
