//! Page-event plumbing: event → live JS object conversion, and the
//! predicate wait loops.

use crate::bindings::listeners::{self, Emitter, Mode};

use ferridriver::Page;

use crate::bindings::convert::FerriResultCtxExt;

/// Lift a core [`ferridriver::events::PageEvent`] into the live class
/// instance Playwright hands to listeners: `ConsoleMessage`, `Request`,
/// `Response`, `WebSocket`, `Dialog`, `FileChooser`, `Download`, a live
/// `Frame` for the frame events, the `Page` itself for `load` /
/// `domcontentloaded` / `close`, and a native JS `Error` for
/// `pageerror`. Mirrors the NAPI binding's `live_event_arg`; shared by
/// the `page.on` event pump and `waitForEvent`.
pub(crate) fn page_event_to_js<'js>(
  ctx: &rquickjs::Ctx<'js>,
  page: &Page,
  ev: ferridriver::events::PageEvent,
) -> rquickjs::Result<rquickjs::Value<'js>> {
  use ferridriver::events::PageEvent;
  use rquickjs::IntoJs;
  use rquickjs::class::Class;
  match ev {
    PageEvent::Console(m) => {
      Class::instance(ctx.clone(), crate::bindings::console_message::ConsoleMessageJs::new(m))?.into_js(ctx)
    },
    PageEvent::Request(r) | PageEvent::RequestFinished(r) | PageEvent::RequestFailed(r) => {
      crate::bindings::identity::RequestObject {
        request: r,
        page: Some(page.clone()),
      }
      .into_js(ctx)
    },
    PageEvent::Response(r) => crate::bindings::identity::ResponseObject {
      response: r,
      page: Some(page.clone()),
    }
    .into_js(ctx),
    PageEvent::WebSocket(ws) => crate::bindings::identity::socket_object(ctx, ws)?.into_js(ctx),
    PageEvent::Dialog(d) | PageEvent::DialogClosed(d) => crate::bindings::identity::dialog_object(ctx, d)?.into_js(ctx),
    PageEvent::FileChooser(fc) => {
      Class::instance(ctx.clone(), crate::bindings::file_chooser::FileChooserJs::new(fc))?.into_js(ctx)
    },
    PageEvent::Download(d) => Class::instance(ctx.clone(), crate::bindings::download::DownloadJs::new(d))?.into_js(ctx),
    PageEvent::PageError(err) => crate::bindings::web_error::build_native_error(ctx, err.error()),
    PageEvent::FrameAttached(info)
    | PageEvent::FrameNavigated(info)
    | PageEvent::FrameNavigatedWithinDocument(info) => {
      crate::bindings::identity::frame_object(ctx, page.frame_for_id(&info.frame_id))?.into_js(ctx)
    },
    PageEvent::FrameDetached { frame_id } => {
      crate::bindings::identity::frame_object(ctx, page.frame_for_id(&frame_id))?.into_js(ctx)
    },
    PageEvent::Load | PageEvent::DomContentLoaded | PageEvent::Close | PageEvent::Crash => {
      crate::bindings::identity::page_object(ctx, page.clone())?.into_js(ctx)
    },
    PageEvent::Popup(popup) => crate::bindings::identity::page_object(ctx, popup)?.into_js(ctx),
    PageEvent::Worker(worker) => crate::bindings::identity::worker_object(ctx, worker)?.into_js(ctx),
  }
}

/// ECMAScript `ToBoolean` for a predicate's return value.
pub(crate) fn js_truthy(v: &rquickjs::Value<'_>) -> bool {
  if v.is_undefined() || v.is_null() {
    return false;
  }
  if let Some(b) = v.as_bool() {
    return b;
  }
  if let Some(i) = v.as_int() {
    return i != 0;
  }
  if let Some(f) = v.as_float() {
    return f != 0.0 && !f.is_nan();
  }
  if let Some(s) = v.as_string() {
    return !s.to_string().unwrap_or_default().is_empty();
  }
  true
}

/// Call a JS predicate and resolve `boolean | Promise<boolean>`.
pub(crate) async fn call_predicate_truthy<'js>(
  pred: &rquickjs::Function<'js>,
  arg: impl rquickjs::IntoJs<'js>,
  ctx: &rquickjs::Ctx<'js>,
) -> rquickjs::Result<bool> {
  let arg = arg.into_js(ctx)?;
  let mp: rquickjs::promise::MaybePromise<'js> = pred.call((arg,))?;
  let v: rquickjs::Value<'js> = mp.into_future().await?;
  Ok(js_truthy(&v))
}

/// Run a URL wait whose condition is `url`: a glob, a `RegExp`, or the
/// caller's `(url: URL) => boolean | Promise<boolean>`. The wait asks a
/// predicate about each URL through a channel, and this future answers on
/// the script's own thread while the wait runs, so the predicate is
/// called like any other callback in the script's turn. What it throws
/// rejects the wait as it was thrown.
pub(crate) async fn wait_for_url_condition<'js, W, F>(
  ctx: &rquickjs::Ctx<'js>,
  url: &rquickjs::Value<'js>,
  wait: W,
) -> rquickjs::Result<()>
where
  W: FnOnce(ferridriver::url_matcher::UrlCondition) -> F,
  F: std::future::Future<Output = ferridriver::error::Result<()>>,
{
  use ferridriver::error::FerriError;
  type Question = (String, tokio::sync::oneshot::Sender<ferridriver::error::Result<bool>>);

  let Some(predicate) = url.as_function().cloned() else {
    let matcher = super::url_value_to_matcher(ctx, url)?;
    return wait(matcher.into()).await.into_js_with(ctx);
  };
  let (asks, mut questions) = tokio::sync::mpsc::unbounded_channel::<Question>();
  let condition = ferridriver::url_matcher::UrlCondition::predicate(move |url| {
    let asks = asks.clone();
    async move {
      let gone = || FerriError::backend("waitForURL: the script stopped answering its predicate");
      let (answer, answered) = tokio::sync::oneshot::channel();
      asks.send((url, answer)).map_err(|_| gone())?;
      answered.await.map_err(|_| gone())?
    }
  });
  let thrown: std::cell::RefCell<Option<rquickjs::Value<'js>>> = std::cell::RefCell::new(None);
  let answering = async {
    while let Some((url, answer)) = questions.recv().await {
      let asked = async {
        let url_ctor: rquickjs::function::Constructor<'js> = ctx.globals().get("URL")?;
        let url_obj: rquickjs::Value<'js> = url_ctor.construct((url,))?;
        call_predicate_truthy(&predicate, url_obj, ctx).await
      };
      let reply = match asked.await {
        Ok(matched) => Ok(matched),
        Err(rquickjs::Error::Exception) => {
          *thrown.borrow_mut() = Some(ctx.catch());
          Err(FerriError::backend("waitForURL: the predicate threw"))
        },
        Err(error) => Err(FerriError::backend(format!("waitForURL: {error}"))),
      };
      let _ = answer.send(reply);
    }
  };
  let waited = {
    let waiting = wait(condition);
    tokio::pin!(answering, waiting);
    tokio::select! {
      biased;
      waited = &mut waiting => waited,
      () = &mut answering => waiting.await,
    }
  };
  match (waited, thrown.into_inner()) {
    (Err(_), Some(exception)) => Err(ctx.throw(exception)),
    (waited, _) => waited.into_js_with(ctx),
  }
}

/// Binding-side wait loop for a `(Request) => boolean` predicate: the
/// predicate needs a live `Request`, so it runs in the JS runtime
/// while the loop drains the page event broadcast.
pub(crate) async fn wait_request_predicate<'js>(
  ctx: rquickjs::Ctx<'js>,
  page: Page,
  mut rx: ferridriver::EventSubscription<ferridriver::events::PageEvent>,
  pred: rquickjs::Function<'js>,
  timeout_ms: u64,
) -> rquickjs::Result<crate::bindings::identity::RequestObject> {
  use crate::bindings::identity::RequestObject;
  use ferridriver::events::PageEvent;
  let request: rquickjs::Result<_> = rx
    .first_accepted("request", timeout_ms, async |event| {
      let PageEvent::Request(request) = event else {
        return Ok(None);
      };
      let shown = RequestObject {
        request: request.clone(),
        page: Some(page.clone()),
      };
      Ok(call_predicate_truthy(&pred, shown, &ctx).await?.then_some(request))
    })
    .await
    .into_js_with(&ctx)?;
  Ok(RequestObject {
    request: request?,
    page: Some(page),
  })
}

/// Response-side twin of [`wait_request_predicate`].
pub(crate) async fn wait_response_predicate<'js>(
  ctx: rquickjs::Ctx<'js>,
  page: Page,
  mut rx: ferridriver::EventSubscription<ferridriver::events::PageEvent>,
  pred: rquickjs::Function<'js>,
  timeout_ms: u64,
) -> rquickjs::Result<crate::bindings::identity::ResponseObject> {
  use crate::bindings::identity::ResponseObject;
  use ferridriver::events::PageEvent;
  let response: rquickjs::Result<_> = rx
    .first_accepted("response", timeout_ms, async |event| {
      let PageEvent::Response(response) = event else {
        return Ok(None);
      };
      let shown = ResponseObject {
        response: response.clone(),
        page: Some(page.clone()),
      };
      Ok(call_predicate_truthy(&pred, shown, &ctx).await?.then_some(response))
    })
    .await
    .into_js_with(&ctx)?;
  Ok(ResponseObject {
    response: response?,
    page: Some(page),
  })
}

impl super::PageJs {
  fn emitter(&self) -> Emitter {
    Emitter::Page(self.inner.backend_page_id())
  }

  pub(super) fn off_impl<'js>(
    &self,
    ctx: &rquickjs::Ctx<'js>,
    event: &str,
    listener: Option<&rquickjs::Value<'js>>,
  ) -> rquickjs::Result<()> {
    listeners::off(
      ctx,
      &self.emitter(),
      event,
      listener.and_then(rquickjs::Value::as_function),
    )
  }

  /// Shared core for `page.on` / `page.once` / `prependListener` / `prependOnceListener`.
  pub(super) fn register_listener<'js>(
    &self,
    ctx: &rquickjs::Ctx<'js>,
    event: &str,
    listener: rquickjs::Function<'js>,
    once: bool,
    front: bool,
  ) -> rquickjs::Result<()> {
    let page = self.inner.clone();
    let mode = Mode { once, front };
    listeners::listen(ctx, self.emitter(), event, listener, mode, |delivery| {
      let of = page.clone();
      let callback = move |happened: ferridriver::events::PageEvent| {
        let page = of.clone();
        delivery.send(move |ctx| Ok(vec![super::page_event_to_js(ctx, &page, happened)?]));
      };
      let id = match (once, front) {
        (false, false) => page.on(event, callback),
        (true, false) => page.once(event, callback),
        (false, true) => page.prepend_listener(event, callback),
        (true, true) => page.prepend_once_listener(event, callback),
      };
      Box::new(move || page.off(id))
    })
  }

  pub(super) fn listeners_impl<'js>(
    &self,
    ctx: &rquickjs::Ctx<'js>,
    event: &str,
  ) -> rquickjs::Result<Vec<rquickjs::Value<'js>>> {
    listeners::listeners(ctx, &self.emitter(), event)
  }

  pub(super) fn remove_all_listeners_impl<'js>(
    this: rquickjs::function::This<rquickjs::class::Class<'js, Self>>,
    ctx: &rquickjs::Ctx<'js>,
    event: Option<&str>,
    options: rquickjs::function::Opt<rquickjs::Value<'js>>,
  ) -> rquickjs::Result<rquickjs::Value<'js>> {
    let emitter = {
      let page = this.0.borrow();
      let emitter = page.emitter();
      listeners::remove_all(ctx, &emitter, event)?;
      match event {
        Some(event) => page.inner.remove_listeners_named(event),
        None => page.inner.remove_all_listeners(),
      }
      emitter
    };
    match options.0.filter(|v| !v.is_undefined() && !v.is_null()) {
      Some(options) => listeners::quiesce(ctx, &emitter, event, &options),
      None => Ok(this.0.into_value()),
    }
  }

  pub(super) fn console_messages_impl<'js>(
    &self,
    ctx: &rquickjs::Ctx<'js>,
    options: &rquickjs::function::Opt<rquickjs::Value<'js>>,
  ) -> rquickjs::Result<Vec<rquickjs::Value<'js>>> {
    let filter = ferridriver::observed::ObservedFilter::parse(super::opt_str_field(options, "filter")?.as_deref());
    let msgs = self.inner.console_messages(filter);
    let mut out = Vec::with_capacity(msgs.len());
    for m in msgs {
      let instance =
        rquickjs::class::Class::instance(ctx.clone(), crate::bindings::console_message::ConsoleMessageJs::new(m))?;
      out.push(rquickjs::IntoJs::into_js(instance, ctx)?);
    }
    Ok(out)
  }

  pub(super) fn page_errors_impl<'js>(
    &self,
    ctx: &rquickjs::Ctx<'js>,
    options: &rquickjs::function::Opt<rquickjs::Value<'js>>,
  ) -> rquickjs::Result<Vec<rquickjs::Value<'js>>> {
    let filter = ferridriver::observed::ObservedFilter::parse(super::opt_str_field(options, "filter")?.as_deref());
    let errs = self.inner.page_errors(filter);
    let mut out = Vec::with_capacity(errs.len());
    for e in errs {
      out.push(crate::bindings::web_error::build_native_error(ctx, e.error())?);
    }
    Ok(out)
  }
}
