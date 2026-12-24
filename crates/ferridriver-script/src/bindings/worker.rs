//! `WorkerJs`: a dedicated web worker of a page. Playwright `class Worker`.

use rquickjs::class::Trace;
use rquickjs::function::Opt;
use rquickjs::{Ctx, JsLifetime, Value};

use crate::bindings::convert::FerriResultCtxExt;
use crate::bindings::listeners::{self, Emitter, Mode, ObjectId};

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

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "Worker")]
pub struct WorkerJs {
  #[qjs(skip_trace)]
  inner: ferridriver::worker::Worker,
  #[qjs(skip_trace)]
  id: ObjectId,
}

impl WorkerJs {
  #[must_use]
  pub(crate) fn new(inner: ferridriver::worker::Worker) -> Self {
    Self {
      inner,
      id: ObjectId::next(),
    }
  }

  fn register<'js>(
    &self,
    ctx: &Ctx<'js>,
    event: &str,
    handler: rquickjs::Function<'js>,
    once: bool,
    front: bool,
  ) -> rquickjs::Result<()> {
    let worker = self.inner.clone();
    let mode = Mode { once, front };
    listeners::listen(ctx, Emitter::Worker(self.id), event, handler, mode, |delivery| {
      let callback = move |happened: ferridriver::worker::WorkerEvent| {
        delivery.send(move |ctx| Ok(vec![worker_event_to_js(ctx, happened)?]));
      };
      let id = match (once, front) {
        (true, _) => worker.events().once(event, callback),
        (false, true) => worker.events().prepend(event, callback),
        (false, false) => worker.events().on(event, callback),
      };
      Box::new(move || worker.events().off(id))
    })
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
    this.0.borrow().register(&ctx, &event, handler, false, false)?;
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
    this.0.borrow().register(&ctx, &event, handler, false, true)?;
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
    this.0.borrow().register(&ctx, &event, handler, true, false)?;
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
    listeners::off(&ctx, &Emitter::Worker(this.0.borrow().id), &event, handler.0.as_ref())?;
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
      .evaluate_serialized(&source, serialized, is_function)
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
      .evaluate_handle_serialized(&source, serialized, is_function)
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
    let mut next = self.inner.wait_for_event(&event);
    if let Some(timeout) = timeout_ms {
      next = next.timeout(crate::bindings::convert::ms_f64_to_u64(timeout));
    }
    rquickjs::promise::Promised::from(async move { worker_event_to_js(&ctx, next.await.into_js_with(&ctx)?) })
  }
}
