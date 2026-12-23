//! `ContextDebugger` — NAPI binding for `browserContext.debugger`
//! (Playwright 1.59 `Debugger`).

use napi::Result;
use napi_derive::napi;

/// Source location for `debugger.runTo(location)` and `PausedDetails`.
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebuggerLocation {
  pub file: String,
  pub line: Option<u32>,
  pub column: Option<u32>,
}

impl From<DebuggerLocation> for ferridriver::debugger::DebuggerLocation {
  fn from(loc: DebuggerLocation) -> Self {
    Self {
      file: loc.file,
      line: loc.line,
      column: loc.column,
    }
  }
}

impl From<ferridriver::debugger::DebuggerLocation> for DebuggerLocation {
  fn from(loc: ferridriver::debugger::DebuggerLocation) -> Self {
    Self {
      file: loc.file,
      line: loc.line,
      column: loc.column,
    }
  }
}

/// Details of the currently paused API action.
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PausedDetails {
  pub location: DebuggerLocation,
  pub title: String,
}

impl From<ferridriver::debugger::PausedDetails> for PausedDetails {
  fn from(details: ferridriver::debugger::PausedDetails) -> Self {
    Self {
      location: details.location.into(),
      title: details.title,
    }
  }
}

type PausedStateTsfn = napi::threadsafe_function::ThreadsafeFunction<(), (), (), napi::Status, false, true, 0>;

/// Programmatic stepping debugger attached to a [`crate::context::BrowserContext`].
///
/// Mirrors Playwright 1.59's `Debugger` (`packages/playwright-core/src/client/debugger.ts`).
#[napi]
pub struct ContextDebugger {
  inner: ferridriver::debugger::ContextDebugger,
  listeners: crate::emitter::ListenerRegistry<(), ferridriver::debugger::DebuggerListenerId>,
}

impl ContextDebugger {
  pub(crate) fn wrap(inner: ferridriver::debugger::ContextDebugger) -> Self {
    Self {
      inner,
      listeners: crate::emitter::ListenerRegistry::new(),
    }
  }
}

#[napi]
#[expect(
  clippy::needless_pass_by_value,
  clippy::unused_async,
  clippy::unused_async_trait_impl,
  reason = "napi-derive takes JS strings, functions and option bags only by value, and turns only an async fn into the Promise the Playwright signature returns"
)]
impl ContextDebugger {
  /// Playwright: `debugger.requestPause(): Promise<void>`.
  #[napi]
  pub async fn request_pause(&self) -> Result<()> {
    self.inner.request_pause();
    Ok(())
  }

  /// Playwright: `debugger.resume(): Promise<void>`.
  #[napi]
  pub async fn resume(&self) -> Result<()> {
    self.inner.resume();
    Ok(())
  }

  /// Playwright: `debugger.next(): Promise<void>`.
  #[napi]
  pub async fn next(&self) -> Result<()> {
    self.inner.next();
    Ok(())
  }

  /// Playwright: `debugger.runTo(location: { file: string; line?: number; column?: number }): Promise<void>`.
  #[napi]
  pub async fn run_to(&self, location: DebuggerLocation) -> Result<()> {
    self.inner.run_to(location.into());
    Ok(())
  }

  /// Playwright: `debugger.pausedDetails(): PausedDetails | null`.
  #[napi]
  pub fn paused_details(&self) -> Option<PausedDetails> {
    self.inner.paused_details().map(Into::into)
  }

  /// Playwright: `debugger.on('pausedstatechanged', listener)`.
  #[napi(
    ts_args_type = "event: 'pausedstatechanged', listener: () => void",
    ts_return_type = "this"
  )]
  pub fn on<'env>(
    &self,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: napi::bindgen_prelude::Function<'static, (), ()>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    self.register(&event, &listener, false)?;
    Ok(this.object)
  }

  /// Node's `addListener`, an alias of [`Self::on`].
  #[napi(
    ts_args_type = "event: 'pausedstatechanged', listener: () => void",
    ts_return_type = "this"
  )]
  pub fn add_listener<'env>(
    &self,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: napi::bindgen_prelude::Function<'static, (), ()>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    self.register(&event, &listener, false)?;
    Ok(this.object)
  }

  /// [`Self::on`], called before the listeners already there.
  #[napi(
    ts_args_type = "event: 'pausedstatechanged', listener: () => void",
    ts_return_type = "this"
  )]
  pub fn prepend_listener<'env>(
    &self,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: napi::bindgen_prelude::Function<'static, (), ()>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    if let Some(id) = self.register(&event, &listener, false)? {
      self.inner.bring_to_front(id);
    }
    Ok(this.object)
  }

  /// One-shot variant of [`Self::on`].
  #[napi(
    ts_args_type = "event: 'pausedstatechanged', listener: () => void",
    ts_return_type = "this"
  )]
  pub fn once<'env>(
    &self,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: napi::bindgen_prelude::Function<'static, (), ()>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    self.register(&event, &listener, true)?;
    Ok(this.object)
  }

  /// Remove `listener` from `event`, or every listener of `event`.
  #[napi(
    ts_args_type = "event: 'pausedstatechanged', listener?: () => void",
    ts_return_type = "this"
  )]
  pub fn off<'env>(
    &self,
    env: napi::Env,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: Option<napi::bindgen_prelude::Function<'static, (), ()>>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    for id in self.listeners.take_matching(env, &event, listener.as_ref())? {
      self.inner.off_paused_state_changed(id);
    }
    Ok(this.object)
  }

  /// Node's `removeListener`, an alias of [`Self::off`].
  #[napi(
    ts_args_type = "event: 'pausedstatechanged', listener?: () => void",
    ts_return_type = "this"
  )]
  pub fn remove_listener<'env>(
    &self,
    env: napi::Env,
    this: napi::bindgen_prelude::This<'env>,
    event: String,
    listener: Option<napi::bindgen_prelude::Function<'static, (), ()>>,
  ) -> Result<napi::bindgen_prelude::Object<'env>> {
    for id in self.listeners.take_matching(env, &event, listener.as_ref())? {
      self.inner.off_paused_state_changed(id);
    }
    Ok(this.object)
  }
}

impl ContextDebugger {
  fn register(
    &self,
    event: &str,
    listener: &napi::bindgen_prelude::Function<'static, (), ()>,
    once: bool,
  ) -> Result<Option<ferridriver::debugger::DebuggerListenerId>> {
    if event != "pausedstatechanged" {
      return Ok(None);
    }
    let fn_ref = listener.create_ref()?;
    let tsfn: PausedStateTsfn = listener
      .build_threadsafe_function()
      .callee_handled::<false>()
      .weak::<true>()
      .max_queue_size::<0>()
      .build()?;
    let callback: ferridriver::debugger::PausedStateCallback = std::sync::Arc::new(move || {
      tsfn.call((), napi::threadsafe_function::ThreadsafeFunctionCallMode::NonBlocking);
    });
    let id = if once {
      self.inner.once_paused_state_changed(callback)
    } else {
      self.inner.on_paused_state_changed(callback)
    };
    self.listeners.record(event, id, fn_ref);
    Ok(Some(id))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn location_and_paused_details_roundtrip_conversions() {
    let napi_loc = DebuggerLocation {
      file: "spec.ts".to_string(),
      line: Some(12),
      column: Some(4),
    };
    let core_loc: ferridriver::debugger::DebuggerLocation = napi_loc.clone().into();
    assert_eq!(DebuggerLocation::from(core_loc.clone()), napi_loc);

    let core_details = ferridriver::debugger::PausedDetails {
      location: core_loc,
      title: "page.click".to_string(),
    };
    let napi_details = PausedDetails::from(core_details);
    assert_eq!(napi_details.title, "page.click");
    assert_eq!(napi_details.location, napi_loc);
  }

  #[tokio::test]
  async fn context_debugger_wrapper_controls_core_state() {
    let core = ferridriver::debugger::ContextDebugger::new();
    let wrapped = ContextDebugger::wrap(core.clone());
    assert!(wrapped.paused_details().is_none());

    wrapped.request_pause().await.unwrap();
    assert!(core.is_armed());

    let mut events = core.subscribe_paused_state_changed();
    let task_core = core.clone();
    let task = tokio::spawn(async move {
      task_core
        .before_action(
          "page.goto",
          Some(ferridriver::debugger::DebuggerLocation {
            file: "test.spec.ts".to_string(),
            line: Some(7),
            column: None,
          }),
        )
        .await;
    });

    events.recv().await.unwrap();
    assert_eq!(
      wrapped.paused_details(),
      Some(PausedDetails {
        location: DebuggerLocation {
          file: "test.spec.ts".to_string(),
          line: Some(7),
          column: None,
        },
        title: "page.goto".to_string(),
      })
    );

    wrapped.resume().await.unwrap();
    assert!(wrapped.paused_details().is_none());
    task.await.unwrap();
  }
}
