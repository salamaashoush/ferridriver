//! `DebuggerJs`: `QuickJS` binding for `context.debugger`
//! (Playwright 1.59 `Debugger`).
//!
//! Mirrors Playwright's `Debugger` (`packages/playwright-core/src/client/debugger.ts`):
//! `requestPause()`, `resume()`, `next()`, `runTo(location)`,
//! `pausedDetails()`, and `'pausedstatechanged'` event listeners
//! (`on` / `addListener` / `once` / `off` / `removeListener`).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ferridriver::debugger::{ContextDebugger, DebuggerListenerId, DebuggerLocation};
use rquickjs::class::{Class, Trace};
use rquickjs::function::{Opt, This};
use rquickjs::{Ctx, JsLifetime, Value};
use rustc_hash::FxHashMap;

use crate::bindings::convert::{serde_from_js, serde_to_js, throw_named};
use crate::bindings::page::SavedCallback;

const DEBUGGER_PUMP_CAPACITY: usize = 256;

struct DebuggerListenerEntry {
  event: String,
  core_id: Option<DebuggerListenerId>,
  callback: SavedCallback,
}

#[derive(Default)]
struct DebuggerCallbacks {
  next_id: u64,
  listeners: FxHashMap<u64, DebuggerListenerEntry>,
}

#[derive(JsLifetime)]
struct DebuggerCallbacksUd(std::cell::RefCell<DebuggerCallbacks>);

fn with_debugger_callbacks<R>(ctx: &Ctx<'_>, f: impl FnOnce(&mut DebuggerCallbacks) -> R) -> rquickjs::Result<R> {
  if ctx.userdata::<DebuggerCallbacksUd>().is_none() {
    let _ = ctx.store_userdata(DebuggerCallbacksUd(std::cell::RefCell::new(
      DebuggerCallbacks::default(),
    )));
  }
  let ud = ctx
    .userdata::<DebuggerCallbacksUd>()
    .ok_or_else(|| throw_named(ctx, "Error", "debugger callbacks registry missing"))?;
  let mut reg = ud.0.borrow_mut();
  Ok(f(&mut reg))
}

#[derive(JsLifetime)]
struct DebuggerEventPumpUd(tokio::sync::mpsc::Sender<(u64, bool)>);

fn ensure_debugger_pump(ctx: &Ctx<'_>) -> tokio::sync::mpsc::Sender<(u64, bool)> {
  if let Some(ud) = ctx.userdata::<DebuggerEventPumpUd>() {
    return ud.0.clone();
  }
  let (tx, mut rx) = tokio::sync::mpsc::channel::<(u64, bool)>(DEBUGGER_PUMP_CAPACITY);
  let pump_ctx = ctx.clone();
  ctx.spawn(async move {
    while let Some((id, remove_after)) = rx.recv().await {
      let Ok(Some(saved)) = with_debugger_callbacks(&pump_ctx, |r| {
        let cb = r.listeners.get(&id).map(|e| e.callback.clone());
        if remove_after {
          r.listeners.remove(&id);
        }
        cb
      }) else {
        continue;
      };
      let _: rquickjs::Result<Value<'_>> = saved.call_bracketed(&pump_ctx, ());
    }
  });
  let _ = ctx.store_userdata(DebuggerEventPumpUd(tx.clone()));
  tx
}

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "Debugger")]
pub struct DebuggerJs {
  #[qjs(skip_trace)]
  inner: ContextDebugger,
}

impl DebuggerJs {
  #[must_use]
  pub fn new(inner: ContextDebugger) -> Self {
    Self { inner }
  }
}

#[rquickjs::methods]
#[expect(
  clippy::needless_pass_by_value,
  clippy::unused_async,
  clippy::unused_async_trait_impl,
  reason = "rquickjs hands methods their Ctx and JS arguments by value, and async fn returns the Promise Playwright specifies"
)]
impl DebuggerJs {
  /// Playwright: `debugger.requestPause(): Promise<void>`.
  #[qjs(rename = "requestPause")]
  pub async fn request_pause(&self) {
    self.inner.request_pause();
  }

  /// Playwright: `debugger.resume(): Promise<void>`.
  #[qjs(rename = "resume")]
  pub async fn resume(&self) {
    self.inner.resume();
  }

  /// Playwright: `debugger.next(): Promise<void>`.
  #[qjs(rename = "next")]
  pub async fn next(&self) {
    self.inner.next();
  }

  /// Playwright: `debugger.runTo(location: { file: string; line?: number; column?: number }): Promise<void>`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` when `location` is not a `{ file, line?, column? }` object.
  #[qjs(rename = "runTo")]
  pub async fn run_to<'js>(&self, ctx: Ctx<'js>, location: Value<'js>) -> rquickjs::Result<()> {
    let loc: DebuggerLocation = serde_from_js(&ctx, location)?;
    self.inner.run_to(loc);
    Ok(())
  }

  /// Playwright: `debugger.pausedDetails(): PausedDetails | null`.
  ///
  /// # Errors
  ///
  /// Throws if converting `PausedDetails` to a JS object fails.
  #[qjs(rename = "pausedDetails")]
  pub fn paused_details<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    match self.inner.paused_details() {
      Some(details) => serde_to_js(&ctx, &details),
      None => Ok(Value::new_null(ctx)),
    }
  }

  /// Playwright: `debugger.on('pausedstatechanged', listener)`.
  ///
  /// # Errors
  ///
  /// Throws when the callback registry is unavailable.
  #[qjs(rename = "on")]
  pub fn on<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    this.0.borrow().register(&ctx, &event, handler, false)?;
    Ok(this.0)
  }

  /// Alias of [`Self::on`].
  ///
  /// # Errors
  ///
  /// Throws when the callback registry is unavailable.
  #[qjs(rename = "addListener")]
  pub fn add_listener<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    this.0.borrow().register(&ctx, &event, handler, false)?;
    Ok(this.0)
  }

  /// [`Self::on`], called before the listeners already there.
  ///
  /// # Errors
  ///
  /// Throws when the callback registry is unavailable.
  #[qjs(rename = "prependListener")]
  pub fn prepend_listener<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    {
      let debugger = this.0.borrow();
      if let Some(id) = debugger.register(&ctx, &event, handler, false)? {
        debugger.inner.bring_to_front(id);
      }
    }
    Ok(this.0)
  }

  /// One-shot variant of [`Self::on`].
  ///
  /// # Errors
  ///
  /// Throws when the callback registry is unavailable.
  #[qjs(rename = "once")]
  pub fn once<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    this.0.borrow().register(&ctx, &event, handler, true)?;
    Ok(this.0)
  }

  /// Remove a previously registered listener (matched by JS function identity).
  ///
  /// # Errors
  ///
  /// Throws when the callback registry is unavailable or a saved callback cannot be restored.
  #[qjs(rename = "off")]
  pub fn off<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: Opt<rquickjs::Function<'js>>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    this.0.borrow().unregister(&ctx, &event, handler.0)?;
    Ok(this.0)
  }

  /// Alias of [`Self::off`].
  ///
  /// # Errors
  ///
  /// Throws when the callback registry is unavailable or a saved callback cannot be restored.
  #[qjs(rename = "removeListener")]
  pub fn remove_listener<'js>(
    this: This<Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: Opt<rquickjs::Function<'js>>,
  ) -> rquickjs::Result<Class<'js, Self>> {
    this.0.borrow().unregister(&ctx, &event, handler.0)?;
    Ok(this.0)
  }
}

impl DebuggerJs {
  fn register<'js>(
    &self,
    ctx: &Ctx<'js>,
    event: &str,
    handler: rquickjs::Function<'js>,
    once: bool,
  ) -> rquickjs::Result<Option<DebuggerListenerId>> {
    let saved = SavedCallback::save(ctx, handler);
    let id = with_debugger_callbacks(ctx, |r| {
      r.next_id = r.next_id.wrapping_add(1);
      r.next_id
    })?;

    let core_id = if event == "pausedstatechanged" {
      let tx = ensure_debugger_pump(ctx);
      let id_slot = Arc::new(AtomicU64::new(id));
      let cb: ferridriver::debugger::PausedStateCallback = Arc::new(move || {
        let _ = tx.try_send((id_slot.load(Ordering::Relaxed), once));
      });
      Some(if once {
        self.inner.once_paused_state_changed(cb)
      } else {
        self.inner.on_paused_state_changed(cb)
      })
    } else {
      None
    };

    with_debugger_callbacks(ctx, |r| {
      r.listeners.insert(
        id,
        DebuggerListenerEntry {
          event: event.to_string(),
          core_id,
          callback: saved,
        },
      );
    })?;
    Ok(core_id)
  }

  fn unregister<'js>(
    &self,
    ctx: &Ctx<'js>,
    event: &str,
    handler: Option<rquickjs::Function<'js>>,
  ) -> rquickjs::Result<()> {
    let target = handler.map(rquickjs::Function::into_value);
    let entries: Vec<(u64, Option<DebuggerListenerId>, SavedCallback)> = with_debugger_callbacks(ctx, |r| {
      r.listeners
        .iter()
        .filter(|(_, e)| e.event == event)
        .map(|(id, e)| (*id, e.core_id, e.callback.clone()))
        .collect()
    })?;
    for (id, core_id, cb) in entries {
      if target.is_none() || Some(cb.restore(ctx)?.into_value()) == target {
        with_debugger_callbacks(ctx, |r| r.listeners.remove(&id))?;
        if let Some(core_id) = core_id {
          self.inner.off_paused_state_changed(core_id);
        }
      }
    }
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::time::Duration;

  use ferridriver::context::BrowserContext;
  use ferridriver::debugger::DebuggerLocation;
  use ferridriver::options::LaunchPlan;
  use ferridriver::state::{BrowserState, ConnectMode};

  use crate::{
    ExtensionHost, InMemoryVars, Outcome, RunContext, RunOptions, ScriptCaps, ScriptEngine, ScriptEngineConfig,
  };

  #[tokio::test]
  async fn quickjs_context_debugger_controls_pause_and_events() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = BrowserState::with_plan(ConnectMode::Launch, LaunchPlan::default()).into_shared();
    let bcx = Arc::new(BrowserContext::new_async(state, "default".to_string()).await);
    let core_dbg = bcx.debugger();

    let driver_dbg = core_dbg.clone();
    let driver = tokio::spawn(async move {
      let mut wait_arm = 0usize;
      while !driver_dbg.is_armed() && wait_arm < 200 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        wait_arm += 1;
      }
      driver_dbg
        .before_action(
          "page.goto",
          Some(DebuggerLocation {
            file: "demo.spec.ts".to_string(),
            line: Some(12),
            column: Some(3),
          }),
        )
        .await;
      driver_dbg
        .before_action(
          "locator.click",
          Some(DebuggerLocation {
            file: "demo.spec.ts".to_string(),
            line: Some(20),
            column: Some(5),
          }),
        )
        .await;
    });

    let engine = ScriptEngine::new(ScriptEngineConfig::default());
    let run_ctx = RunContext {
      vars: Arc::new(InMemoryVars::new()),
      script_root: tmp.path().to_path_buf(),
      artifacts: None,
      page: None,
      browser_context: Some(Arc::clone(&bcx)),
      request: None,
      browser: None,
      extensions: Vec::new(),
      host: ExtensionHost::Mcp,
      caps: ScriptCaps::default(),
      session: Some("default:default".to_owned()),
    };

    let res = engine
      .run(
        r"
          const dbg = context.debugger;
          let events = 0;
          let onceEvents = 0;
          const onChange = () => { events += 1; };
          const onOnce = () => { onceEvents += 1; };
          dbg.on('pausedstatechanged', onChange);
          dbg.once('pausedstatechanged', onOnce);

          const beforeArm = dbg.pausedDetails();
          await dbg.requestPause();

          while (dbg.pausedDetails() === null) {
            await new Promise((r) => setTimeout(r, 5));
          }
          const first = dbg.pausedDetails();
          await dbg.runTo({ file: 'demo.spec.ts', line: 20 });

          while (dbg.pausedDetails() === null) {
            await new Promise((r) => setTimeout(r, 5));
          }
          const second = dbg.pausedDetails();

          dbg.off('pausedstatechanged', onChange);
          await dbg.resume();
          await new Promise((r) => setTimeout(r, 20));

          return {
            beforeArm,
            firstTitle: first.title,
            firstLine: first.location.line,
            secondTitle: second.title,
            secondLine: second.location.line,
            afterResume: dbg.pausedDetails(),
            events,
            onceEvents,
          };
        ",
        &[],
        RunOptions::default(),
        run_ctx,
      )
      .await;

    driver.await.expect("driver finished");
    let Outcome::Ok { success } = res.outcome else {
      panic!("expected Ok outcome, got: {:?}", res.outcome);
    };
    assert_eq!(success.value["beforeArm"], serde_json::Value::Null);
    assert_eq!(success.value["firstTitle"], "page.goto");
    assert_eq!(success.value["firstLine"], 12);
    assert_eq!(success.value["secondTitle"], "locator.click");
    assert_eq!(success.value["secondLine"], 20);
    assert_eq!(success.value["afterResume"], serde_json::Value::Null);
    assert!(success.value["events"].as_u64().unwrap_or(0) >= 2);
    assert_eq!(success.value["onceEvents"], 1);
  }
}
