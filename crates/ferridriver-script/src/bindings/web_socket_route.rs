//! `WebSocketRouteJs` / `WebSocketRouteServerJs` — `QuickJS` bindings for
//! `page.routeWebSocket` / `context.routeWebSocket` (Playwright 1.60).

use std::sync::Arc;

use ferridriver::web_socket_route::{WebSocketRoute as CoreRoute, WebSocketRouteServer as CoreServer, WsMessage};
use rquickjs::function::Opt;
use rquickjs::{Ctx, Function, IntoJs, JsLifetime, Value, class::Trace};

use crate::bindings::listeners::{self, Emitter};
use crate::bindings::page::callbacks::{RouteOwner, with_page_callbacks};

/// Build a core WS route handler that dispatches to the JS handler saved
/// under `handler_id`. Shared by `page.routeWebSocket` and
/// `context.routeWebSocket`.
///
/// The dispatch is a VM-loop job (see [`crate::bindings::listeners`]): the
/// loop is always alive, so this works while the VM idles between executes
/// AND while a script is parked on a host await, and the awaited job blocks
/// the returned future until the JS handler (where `connectToServer()` /
/// `onMessage` are wired) has run, so the driver observes that state before
/// `after_handle`.
pub(crate) fn build_ws_route_handler(
  vm: ferrijs::VmHandle,
  handler_id: u64,
  owner: RouteOwner,
) -> ferridriver::web_socket_route::WsHandler {
  Arc::new(move |route| {
    let vm = vm.clone();
    let owner = owner.clone();
    Box::pin(async move {
      let _: Result<rquickjs::Result<()>, crate::error::ScriptError> = crate::vm_with!(vm => |ctx| {
        use rquickjs::class::Class;
        if let Some(saved) = with_page_callbacks(&ctx, |r| r.get_ws_callback(handler_id))? {
          let f = saved.restore(&ctx)?;
          let route_class = Class::instance(ctx.clone(), WebSocketRouteJs::new(route, owner))?;
          let settled = async {
              let ret: Value<'_> = f.call((route_class,))?;
              // Await an async route handler so `connectToServer()` /
              // `onMessage` set up inside it are observed before
              // `after_handle` (mirrors Playwright awaiting the handler).
              if let Some(promise) = ret.as_promise() {
                promise.clone().into_future::<Value<'_>>().await?;
              }
              rquickjs::Result::Ok(())
            }
          .await;
          if let Err(error) = settled {
            ferrijs_std::uncaught::report_error(&ctx, &error);
          }
        }
        Ok(())
      })
      .await;
    })
  })
}

fn ws_message_from_js(value: &Value<'_>) -> WsMessage {
  if let Some(s) = value.as_string() {
    return WsMessage::Text(s.to_string().unwrap_or_default());
  }
  if let Some(obj) = value.as_object() {
    if let Some(buf) = rquickjs::ArrayBuffer::from_object(obj.clone())
      && let Some(bytes) = crate::bindings::convert::array_buffer_bytes(&buf, 0, usize::MAX)
    {
      return WsMessage::Binary(bytes);
    }
    if let Ok(ta) = rquickjs::TypedArray::<u8>::from_object(obj.clone())
      && let Some(bytes) = crate::bindings::convert::typed_array_bytes(&ta)
    {
      return WsMessage::Binary(bytes);
    }
  }
  WsMessage::Text(String::new())
}

fn ws_message_to_js<'js>(ctx: &Ctx<'js>, msg: WsMessage) -> rquickjs::Result<Value<'js>> {
  match msg {
    WsMessage::Text(s) => s.into_js(ctx),
    WsMessage::Binary(b) => ferrijs_std::buffer::Buffer(b).into_js(ctx),
  }
}

fn parse_close(options: &Opt<Value<'_>>) -> ferridriver::web_socket_route::WebSocketCloseOptions {
  let Some(obj) = options.0.as_ref().and_then(rquickjs::Value::as_object) else {
    return ferridriver::web_socket_route::WebSocketCloseOptions::default();
  };
  let code = obj
    .get::<_, Option<f64>>("code")
    .ok()
    .flatten()
    .map(crate::bindings::convert::f64_to_u32);
  let reason = obj.get::<_, Option<String>>("reason").ok().flatten();
  ferridriver::web_socket_route::WebSocketCloseOptions { code, reason }
}

/// A core callback that calls `cb` with each message.
fn make_msg_cb<'js>(
  ctx: &Ctx<'js>,
  cb: Function<'js>,
  owner: RouteOwner,
) -> rquickjs::Result<Arc<dyn Fn(WsMessage) + Send + Sync>> {
  let delivery = listeners::callback(ctx, Emitter::SocketRoute(owner), cb)?;
  Ok(Arc::new(move |message: WsMessage| {
    delivery.send(move |ctx| Ok(vec![ws_message_to_js(ctx, message)?]));
  }))
}

type WsCloseCallback = Arc<dyn Fn(Option<u32>, Option<String>) + Send + Sync>;

/// Stash a JS close callback `(code?, reason?) => ...` (matches
/// Playwright's two-argument `onClose` handler).
fn make_close_cb<'js>(ctx: &Ctx<'js>, cb: Function<'js>, owner: RouteOwner) -> rquickjs::Result<WsCloseCallback> {
  let delivery = listeners::callback(ctx, Emitter::SocketRoute(owner), cb)?;
  Ok(Arc::new(move |code: Option<u32>, reason: Option<String>| {
    delivery.send(move |ctx| Ok(vec![code.into_js(ctx)?, reason.into_js(ctx)?]));
  }))
}

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "WebSocketRoute")]
pub struct WebSocketRouteJs {
  #[qjs(skip_trace)]
  inner: CoreRoute,
  /// Owning page/context of the route registration — `onMessage` /
  /// `onClose` callbacks registered through this route are stored
  /// under it so close-time cleanup releases them.
  #[qjs(skip_trace)]
  owner: RouteOwner,
}

impl WebSocketRouteJs {
  #[must_use]
  pub(crate) fn new(inner: CoreRoute, owner: RouteOwner) -> Self {
    Self { inner, owner }
  }
}

#[rquickjs::methods]
impl WebSocketRouteJs {
  #[qjs(rename = "url")]
  #[must_use]
  pub fn url(&self) -> String {
    self.inner.url().to_string()
  }

  #[qjs(rename = "protocols")]
  #[must_use]
  pub fn protocols(&self) -> Vec<String> {
    self.inner.protocols().to_vec()
  }

  #[qjs(rename = "send")]
  pub async fn send<'js>(&self, _ctx: Ctx<'js>, message: Value<'js>) {
    self.inner.send(ws_message_from_js(&message)).await;
  }

  #[qjs(rename = "close")]
  pub async fn close<'js>(&self, _ctx: Ctx<'js>, options: Opt<Value<'js>>) {
    self.inner.close_with(parse_close(&options)).await;
  }

  /// # Errors
  ///
  /// Throws an `Error` when the page-callback registry is unavailable.
  #[qjs(rename = "onMessage")]
  pub fn on_message<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    handler: Function<'js>,
  ) -> rquickjs::Result<()> {
    let cb = make_msg_cb(&ctx, handler, self.owner.clone())?;
    self.inner.add_message_handler(cb);
    Ok(())
  }

  /// # Errors
  ///
  /// Throws an `Error` when the page-callback registry is unavailable.
  #[qjs(rename = "onClose")]
  pub fn on_close<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    handler: Function<'js>,
  ) -> rquickjs::Result<()> {
    let cb = make_close_cb(&ctx, handler, self.owner.clone())?;
    self.inner.add_close_handler(cb);
    Ok(())
  }

  #[qjs(rename = "connectToServer")]
  #[must_use]
  pub fn connect_to_server(&self) -> WebSocketRouteServerJs {
    WebSocketRouteServerJs {
      inner: self.inner.connect_to_server(),
      owner: self.owner.clone(),
    }
  }
}

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "WebSocketRouteServer")]
pub struct WebSocketRouteServerJs {
  #[qjs(skip_trace)]
  inner: CoreServer,
  #[qjs(skip_trace)]
  owner: RouteOwner,
}

#[rquickjs::methods]
impl WebSocketRouteServerJs {
  #[qjs(rename = "url")]
  #[must_use]
  pub fn url(&self) -> String {
    self.inner.url().to_string()
  }

  #[qjs(rename = "send")]
  pub async fn send<'js>(&self, _ctx: Ctx<'js>, message: Value<'js>) {
    self.inner.send(ws_message_from_js(&message)).await;
  }

  #[qjs(rename = "close")]
  pub async fn close<'js>(&self, _ctx: Ctx<'js>, options: Opt<Value<'js>>) {
    self.inner.close_with(parse_close(&options)).await;
  }

  /// # Errors
  ///
  /// Throws an `Error` when the page-callback registry is unavailable.
  #[qjs(rename = "onMessage")]
  pub fn on_message<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    handler: Function<'js>,
  ) -> rquickjs::Result<()> {
    let cb = make_msg_cb(&ctx, handler, self.owner.clone())?;
    self.inner.add_message_handler(cb);
    Ok(())
  }

  /// # Errors
  ///
  /// Throws an `Error` when the page-callback registry is unavailable.
  #[qjs(rename = "onClose")]
  pub fn on_close<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    handler: Function<'js>,
  ) -> rquickjs::Result<()> {
    let cb = make_close_cb(&ctx, handler, self.owner.clone())?;
    self.inner.add_close_handler(cb);
    Ok(())
  }
}
