//! `WorkerJs`: a dedicated web worker of a page. Playwright `class Worker`.

use rquickjs::class::Trace;
use rquickjs::function::Opt;
use rquickjs::{Ctx, JsLifetime, Value};

use crate::bindings::convert::FerriResultCtxExt;

/// Bound on the worker-listener pump, like the page-event pump.
const WORKER_PUMP_CAPACITY: usize = 64;

type WorkerPumpMsg = (u64, ferridriver::worker::WorkerEvent);

/// What a listener of `event` is given.
fn worker_event_to_js<'js>(ctx: &Ctx<'js>, event: ferridriver::worker::WorkerEvent) -> rquickjs::Result<Value<'js>> {
  match event {
    ferridriver::worker::WorkerEvent::Close(worker) => {
      rquickjs::IntoJs::into_js(crate::bindings::identity::worker_object(ctx, worker)?, ctx)
    },
    ferridriver::worker::WorkerEvent::Console(message) => rquickjs::IntoJs::into_js(
      rquickjs::Class::instance(
        ctx.clone(),
        crate::bindings::console_message::ConsoleMessageJs::new(message),
      )?,
      ctx,
    ),
  }
}

#[derive(JsLifetime)]
struct WorkerEventPumpUd(tokio::sync::mpsc::Sender<WorkerPumpMsg>);

/// Get (or lazily start) this context's worker-listener pump: listeners
/// run on the interpreter thread, never on the backend thread.
fn ensure_worker_pump(ctx: &Ctx<'_>) -> tokio::sync::mpsc::Sender<WorkerPumpMsg> {
  if let Some(ud) = ctx.userdata::<WorkerEventPumpUd>() {
    return ud.0.clone();
  }
  let (tx, mut rx) = tokio::sync::mpsc::channel::<WorkerPumpMsg>(WORKER_PUMP_CAPACITY);
  let pump_ctx = ctx.clone();
  ctx.spawn(async move {
    while let Some((id, event)) = rx.recv().await {
      let Ok(Some(saved)) = crate::bindings::page::with_page_callbacks(&pump_ctx, |r| r.get_object_listener(id)) else {
        continue;
      };
      let Ok(f) = saved.restore(&pump_ctx) else { continue };
      let Ok(arg) = worker_event_to_js(&pump_ctx, event) else {
        continue;
      };
      let _: rquickjs::Result<Value<'_>> = f.call((arg,));
    }
  });
  let _ = ctx.store_userdata(WorkerEventPumpUd(tx.clone()));
  tx
}

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "Worker")]
pub struct WorkerJs {
  #[qjs(skip_trace)]
  inner: ferridriver::worker::Worker,
  /// `(registry id, event, core listener)` for each listener registered
  /// through this worker, so `off(event, fn)` can release it.
  #[qjs(skip_trace)]
  listeners: std::cell::RefCell<Vec<(u64, String, ferridriver::events::ListenerId)>>,
}

impl WorkerJs {
  #[must_use]
  pub(crate) fn new(inner: ferridriver::worker::Worker) -> Self {
    Self {
      inner,
      listeners: std::cell::RefCell::new(Vec::new()),
    }
  }

  fn register<'js>(
    &self,
    ctx: &Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
    once: bool,
    front: bool,
  ) -> rquickjs::Result<()> {
    let id = crate::bindings::page::with_page_callbacks(ctx, crate::bindings::page::PageCallbacks::next_route_id)?;
    let saved = crate::bindings::page::SavedCallback::save(ctx, handler);
    crate::bindings::page::with_page_callbacks(ctx, |r| r.insert_object_listener(id, saved))?;
    let pump = ensure_worker_pump(ctx);
    let callback: std::sync::Arc<dyn Fn(ferridriver::worker::WorkerEvent) + Send + Sync> =
      std::sync::Arc::new(move |event| {
        let _ = pump.try_send((id, event));
      });
    let core = match (once, front) {
      (true, _) => self.inner.events().once(&event, callback),
      (false, true) => self.inner.events().prepend(&event, callback),
      (false, false) => self.inner.events().on(&event, callback),
    };
    self.listeners.borrow_mut().push((id, event, core));
    Ok(())
  }
}

#[rquickjs::methods]
impl WorkerJs {
  /// Playwright: `worker.url(): string`.
  #[qjs(rename = "url")]
  pub fn url(&self) -> String {
    self.inner.url().to_string()
  }

  /// Playwright: `worker.on('close' | 'console', listener)`.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing from this context.
  #[qjs(rename = "on")]
  pub fn on<'js>(
    this: rquickjs::function::This<rquickjs::class::Class<'js, Self>>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<rquickjs::class::Class<'js, Self>> {
    this.0.borrow().register(&ctx, event, handler, false, false)?;
    Ok(this.0)
  }

  /// Node's `addListener`, an alias of `on`.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing from this context.
  #[qjs(rename = "addListener")]
  pub fn add_listener<'js>(
    this: rquickjs::function::This<rquickjs::class::Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<rquickjs::class::Class<'js, Self>> {
    Self::on(this, ctx, event, handler)
  }

  /// `on`, called before the listeners already there.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing from this context.
  #[qjs(rename = "prependListener")]
  pub fn prepend_listener<'js>(
    this: rquickjs::function::This<rquickjs::class::Class<'js, Self>>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<rquickjs::class::Class<'js, Self>> {
    this.0.borrow().register(&ctx, event, handler, false, true)?;
    Ok(this.0)
  }

  /// One-shot `on`.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing from this context.
  #[qjs(rename = "once")]
  pub fn once<'js>(
    this: rquickjs::function::This<rquickjs::class::Class<'js, Self>>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    event: String,
    handler: rquickjs::Function<'js>,
  ) -> rquickjs::Result<rquickjs::class::Class<'js, Self>> {
    this.0.borrow().register(&ctx, event, handler, true, false)?;
    Ok(this.0)
  }

  /// Remove `handler` from `event`, or every listener of `event`
  /// registered through this worker.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing or a saved listener cannot be restored into
  /// this context.
  #[qjs(rename = "off")]
  pub fn off<'js>(
    this: rquickjs::function::This<rquickjs::class::Class<'js, Self>>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    event: String,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    handler: Opt<rquickjs::Function<'js>>,
  ) -> rquickjs::Result<rquickjs::class::Class<'js, Self>> {
    {
      let worker = this.0.borrow();
      let mut listeners = worker.listeners.borrow_mut();
      let mut kept = Vec::with_capacity(listeners.len());
      for (id, name, core) in listeners.drain(..) {
        let hit = name == event
          && match &handler.0 {
            None => true,
            Some(handler) => crate::bindings::page::with_page_callbacks(&ctx, |r| r.get_object_listener(id))?
              .map(|saved| saved.restore(&ctx))
              .transpose()?
              .is_some_and(|stored| stored.as_value() == handler.as_value()),
          };
        if hit {
          crate::bindings::page::with_page_callbacks(&ctx, |r| r.remove_object_listener(id))?;
          worker.inner.events().off(core);
        } else {
          kept.push((id, name, core));
        }
      }
      *listeners = kept;
    }
    Ok(this.0)
  }

  /// Node's `removeListener`, an alias of `off`.
  ///
  /// # Errors
  ///
  /// Throws when the page callback registry is missing or a saved listener cannot be restored into
  /// this context.
  #[qjs(rename = "removeListener")]
  pub fn remove_listener<'js>(
    this: rquickjs::function::This<rquickjs::class::Class<'js, Self>>,
    ctx: Ctx<'js>,
    event: String,
    handler: Opt<rquickjs::Function<'js>>,
  ) -> rquickjs::Result<rquickjs::class::Class<'js, Self>> {
    Self::off(this, ctx, event, handler)
  }

  /// Playwright: `worker.evaluate(pageFunction, arg?): Promise<R>`.
  ///
  /// # Errors
  ///
  /// Rejects with an `Error` naming where a function sat in `arg`, a `TypeError` for an `arg` that
  /// cannot be serialized, or the core error when the evaluation throws or the worker is gone.
  #[qjs(rename = "evaluate")]
  pub async fn evaluate<'js>(
    &self,
    ctx: Ctx<'js>,
    page_function: Value<'js>,
    arg: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let (source, is_function) = crate::bindings::convert::extract_page_function(&ctx, page_function)?;
    let serialized = crate::bindings::convert::quickjs_arg_to_serialized(&ctx, arg.0)?;
    let result = self
      .inner
      .evaluate(&source, serialized, is_function)
      .await
      .into_js_with(&ctx)?;
    crate::bindings::convert::serialized_value_to_quickjs(&ctx, &result)
  }

  /// Playwright: `worker.evaluateHandle(pageFunction, arg?): Promise<JSHandle>`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` for an `arg` that cannot be serialized, or the
  /// core error when the evaluation throws or the worker is gone.
  #[qjs(rename = "evaluateHandle")]
  pub async fn evaluate_handle<'js>(
    &self,
    ctx: Ctx<'js>,
    page_function: Value<'js>,
    arg: Opt<Value<'js>>,
  ) -> rquickjs::Result<crate::bindings::js_handle::JSHandleJs> {
    let (source, is_function) = crate::bindings::convert::extract_page_function(&ctx, page_function)?;
    let serialized = crate::bindings::convert::quickjs_arg_to_serialized(&ctx, arg.0)?;
    let handle = self
      .inner
      .evaluate_handle(&source, serialized, is_function)
      .await
      .into_js_with(&ctx)?;
    Ok(crate::bindings::js_handle::JSHandleJs::new(handle))
  }

  /// Playwright: `worker.waitForEvent('close' | 'console',
  /// optionsOrTimeout?)`. The second argument is a timeout in ms or a
  /// `{ timeout? }` bag.
  ///
  /// # Errors
  ///
  /// Rejects with the core error for an event a worker does not emit, a `TimeoutError` when it does
  /// not come in time, or when the worker closes first.
  #[qjs(rename = "waitForEvent")]
  pub fn wait_for_event<'js>(
    &self,
    ctx: Ctx<'js>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    event: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::promise::Promised<impl std::future::Future<Output = rquickjs::Result<Value<'js>>> + 'js> {
    let timeout_ms = match options.0 {
      Some(v) if v.is_number() => v.as_number(),
      Some(v) => v
        .as_object()
        .and_then(|bag| bag.get::<_, Option<f64>>("timeout").ok().flatten()),
      None => None,
    };
    let timeout = timeout_ms.map_or(30_000, crate::bindings::convert::ms_f64_to_u64);
    let next = self.inner.wait_for_event(&event, timeout);
    rquickjs::promise::Promised::from(async move { worker_event_to_js(&ctx, next.await.into_js_with(&ctx)?) })
  }
}
