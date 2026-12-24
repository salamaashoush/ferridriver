//! `ScreencastJs`: `QuickJS` binding for Playwright 1.64's `page.screencast`
//! (`packages/playwright-core/src/client/screencast.ts`).

use std::path::PathBuf;
use std::sync::Arc;

use ferridriver::options::VideoSize;
use ferridriver::screencast::{
  OverlayHandle, Screencast, ScreencastFrame, ScreencastStartOptions, ShowActionsOptions, ShowChapterOptions,
  ShowOverlayOptions,
};
use rquickjs::class::{Class, Trace};
use rquickjs::function::Opt;
use rquickjs::{Ctx, IntoJs, JsLifetime, Object, Value};

use crate::bindings::convert::{FerriResultCtxExt, f64_to_u32, serde_from_js, type_error, writable};
use crate::bindings::page::callbacks::SavedCallback;

/// Attach `[Symbol.asyncDispose]` pointing at the instance's `dispose` method
/// so `await using session = await page.screencast.start(...)` works cleanly.
fn attach_async_dispose<'js>(ctx: &Ctx<'js>, obj: &Object<'js>) {
  let globals = ctx.globals();
  let Ok(symbol_ctor) = globals.get::<_, Object<'js>>("Symbol") else {
    return;
  };
  let Ok(sym_val) = symbol_ctor.get::<_, Value<'js>>("asyncDispose") else {
    return;
  };
  if let Some(sym) = sym_val.into_symbol()
    && let Ok(dispose_fn) = obj.get::<_, Value<'js>>("dispose")
  {
    let _ = obj.set(sym, dispose_fn);
  }
}

/// Build a JS `Disposable` instance with `[Symbol.asyncDispose]` wired.
fn disposable_to_js<'js>(ctx: &Ctx<'js>, disposable: ferridriver::Disposable) -> rquickjs::Result<Value<'js>> {
  let instance = Class::instance(ctx.clone(), crate::bindings::disposable::DisposableJs::new(disposable))?;
  let obj: Object<'js> = instance.clone().into_inner();
  attach_async_dispose(ctx, &obj);
  instance.into_js(ctx)
}

/// JS handle returned by `page.screencast.showOverlay(...)`: carries `id` plus
/// `dispose()` / `remove()` and `[Symbol.asyncDispose]`.
#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "ScreencastOverlay")]
pub struct ScreencastOverlayJs {
  #[qjs(skip_trace)]
  inner: OverlayHandle,
}

#[rquickjs::methods]
impl ScreencastOverlayJs {
  /// Unique overlay identifier accepted by `page.screencast.hideOverlay(id)`.
  #[qjs(get, rename = "id")]
  #[must_use]
  pub fn id(&self) -> String {
    self.inner.id().to_string()
  }

  /// Remove this overlay. Idempotent.
  ///
  /// # Errors
  ///
  /// Rejects with the core error if removing the overlay fails.
  #[qjs(rename = "dispose")]
  pub async fn dispose(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
    self.inner.dispose().await.into_js_with(&ctx)
  }

  /// Alias for `dispose()`.
  ///
  /// # Errors
  ///
  /// As `dispose()`.
  #[qjs(rename = "remove")]
  pub async fn remove(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
    self.inner.dispose().await.into_js_with(&ctx)
  }
}

/// JS wrapper for [`ferridriver::screencast::Screencast`], exposed via `page.screencast`.
#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "Screencast")]
pub struct ScreencastJs {
  #[qjs(skip_trace)]
  inner: Screencast,
}

impl ScreencastJs {
  #[must_use]
  pub(crate) fn new(inner: Screencast) -> Self {
    Self { inner }
  }
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JsScreencastSize {
  width: f64,
  height: f64,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JsVideoTarget {
  path: Option<String>,
}

fn read_opt_f64<'js>(ctx: &Ctx<'js>, obj: &Object<'js>, key: &str) -> rquickjs::Result<Option<f64>> {
  let val: Value<'js> = obj.get(key)?;
  if val.is_undefined() || val.is_null() {
    return Ok(None);
  }
  val
    .as_number()
    .map(Some)
    .ok_or_else(|| type_error(ctx, format!("screencast.start: {key} must be a number")))
}

fn read_opt_string<'js>(ctx: &Ctx<'js>, obj: &Object<'js>, key: &str) -> rquickjs::Result<Option<String>> {
  let val: Value<'js> = obj.get(key)?;
  if val.is_undefined() || val.is_null() {
    return Ok(None);
  }
  val
    .into_string()
    .map(|s| s.to_string().map(Some))
    .transpose()?
    .map_or_else(
      || Err(type_error(ctx, format!("screencast.start: {key} must be a string"))),
      Ok,
    )
}

#[rquickjs::methods]
impl ScreencastJs {
  /// Playwright: `screencast.start(options?)`: starts video recording and/or
  /// live frame streaming, returning a `Disposable` supporting `await using`.
  ///
  /// # Errors
  ///
  /// Rejects on invalid options, denied write path, already-active screencast,
  /// or backend capture errors.
  #[qjs(rename = "start")]
  pub fn start<'js>(
    &self,
    ctx: Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<
    rquickjs::promise::Promised<impl std::future::Future<Output = rquickjs::Result<Value<'js>>> + 'js>,
  > {
    let mut start_opts = ScreencastStartOptions::new();
    let mut frame_callback: Option<SavedCallback> = None;

    if let Some(val) = options.0
      && !val.is_undefined()
      && !val.is_null()
    {
      let Some(obj) = val.into_object() else {
        return Err(type_error(&ctx, "screencast.start: options must be an object"));
      };

      let mut path = read_opt_string(&ctx, &obj, "path")?;
      if path.is_none() {
        let video_val: Value<'js> = obj.get("video")?;
        if !video_val.is_undefined() && !video_val.is_null() {
          let video: JsVideoTarget = serde_from_js(&ctx, video_val)?;
          path = video.path;
        }
      }
      if let Some(p) = path {
        writable(&ctx, std::path::Path::new(&p))?;
        start_opts.path = Some(PathBuf::from(p));
      }

      let size_val: Value<'js> = obj.get("size")?;
      if !size_val.is_undefined() && !size_val.is_null() {
        let size: JsScreencastSize = serde_from_js(&ctx, size_val)?;
        start_opts.size = Some(VideoSize {
          width: f64_to_u32(size.width),
          height: f64_to_u32(size.height),
        });
      }

      if let Some(fps) = read_opt_f64(&ctx, &obj, "fps")? {
        start_opts.fps = Some(f64_to_u32(fps));
      }
      if let Some(quality) = read_opt_f64(&ctx, &obj, "quality")? {
        let q = u8::try_from(f64_to_u32(quality)).unwrap_or(100);
        start_opts.quality = Some(q);
      }

      let on_frame_val: Value<'js> = obj.get("onFrame")?;
      if !on_frame_val.is_undefined() && !on_frame_val.is_null() {
        let func = on_frame_val
          .into_function()
          .ok_or_else(|| type_error(&ctx, "screencast.start: onFrame must be a function"))?;
        frame_callback = Some(SavedCallback::save(&ctx, func));
      }
    }

    let mut frame_rx = None;
    if frame_callback.is_some() {
      let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<ScreencastFrame>();
      start_opts.on_frame = Some(Arc::new(move |frame| {
        let _ = tx.send(frame);
      }));
      frame_rx = Some(rx);
    }

    let inner = self.inner.clone();
    Ok(rquickjs::promise::Promised::from(async move {
      let session = inner.start(start_opts).await.into_js_with(&ctx)?;
      if let (Some(saved), Some(mut rx)) = (frame_callback, frame_rx) {
        let pump_ctx = ctx.clone();
        ctx.spawn(async move {
          while let Some(frame) = rx.recv().await {
            let Ok(func) = saved.restore(&pump_ctx) else { break };
            let deliver = || -> rquickjs::Result<()> {
              let payload = Object::new(pump_ctx.clone())?;
              let ab = rquickjs::ArrayBuffer::new(pump_ctx.clone(), frame.data)?;
              let buf = crate::bindings::convert::node_buffer(&pump_ctx, ab)?;
              payload.set("data", buf)?;
              payload.set("timestamp", frame.timestamp)?;
              payload.set("viewportWidth", frame.viewport_width)?;
              payload.set("viewportHeight", frame.viewport_height)?;
              let _: Value<'_> = func.call((payload,))?;
              Ok(())
            };
            let _ = deliver();
          }
        });
      }
      disposable_to_js(&ctx, session.into_disposable())
    }))
  }

  /// Playwright: `screencast.stop(): Promise<void>`.
  ///
  /// # Errors
  ///
  /// Rejects if finalizing the video recording fails.
  #[qjs(rename = "stop")]
  pub async fn stop(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
    let _ = self.inner.stop().await.into_js_with(&ctx)?;
    Ok(())
  }

  /// Playwright 1.64: `screencast.showActions(options?): Promise<Disposable>`.
  ///
  /// # Errors
  ///
  /// Rejects on malformed options or page evaluation failure.
  #[qjs(rename = "showActions")]
  pub async fn show_actions<'js>(&self, ctx: Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<Value<'js>> {
    let opts: Option<ShowActionsOptions> = match options.0 {
      Some(val) if !val.is_undefined() && !val.is_null() => Some(serde_from_js(&ctx, val)?),
      _ => None,
    };
    let disposable = self.inner.show_actions().maybe_options(opts).await.into_js_with(&ctx)?;
    disposable_to_js(&ctx, disposable)
  }

  /// Playwright: `screencast.hideActions(): Promise<void>`.
  ///
  /// # Errors
  ///
  /// Rejects if page teardown evaluation fails.
  #[qjs(rename = "hideActions")]
  pub async fn hide_actions(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
    self.inner.hide_actions().await.into_js_with(&ctx)
  }

  /// Playwright: `screencast.showOverlay(html, options?): Promise<Disposable>`.
  ///
  /// # Errors
  ///
  /// Rejects on malformed options or overlay injection failure.
  #[qjs(rename = "showOverlay")]
  pub async fn show_overlay<'js>(
    &self,
    ctx: Ctx<'js>,
    html: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let opts: Option<ShowOverlayOptions> = match options.0 {
      Some(val) if !val.is_undefined() && !val.is_null() => Some(serde_from_js(&ctx, val)?),
      _ => None,
    };
    let handle = self
      .inner
      .show_overlay(&html)
      .maybe_options(opts)
      .await
      .into_js_with(&ctx)?;
    let instance = Class::instance(ctx.clone(), ScreencastOverlayJs { inner: handle })?;
    let obj: Object<'js> = instance.clone().into_inner();
    attach_async_dispose(&ctx, &obj);
    instance.into_js(&ctx)
  }

  /// Playwright: `screencast.hideOverlay(id?): Promise<void>`.
  ///
  /// # Errors
  ///
  /// Rejects if overlay removal fails.
  #[qjs(rename = "hideOverlay")]
  pub async fn hide_overlay(&self, ctx: Ctx<'_>, id: Opt<String>) -> rquickjs::Result<()> {
    match id.0 {
      Some(id) => self.inner.hide_overlay(&id).await,
      None => self.inner.remove_overlays().await,
    }
    .into_js_with(&ctx)
  }

  /// Playwright: `screencast.showOverlays(): Promise<void>`.
  ///
  /// # Errors
  ///
  /// Rejects if page evaluation fails.
  #[qjs(rename = "showOverlays")]
  pub async fn show_overlays(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
    self.inner.show_overlays().await.into_js_with(&ctx)
  }

  /// Playwright: `screencast.hideOverlays(): Promise<void>`.
  ///
  /// # Errors
  ///
  /// Rejects if page evaluation fails.
  #[qjs(rename = "hideOverlays")]
  pub async fn hide_overlays(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
    self.inner.hide_overlays().await.into_js_with(&ctx)
  }

  /// Playwright: `screencast.showChapter(title, options?): Promise<void>`.
  ///
  /// # Errors
  ///
  /// Rejects on malformed options or chapter overlay failure.
  #[qjs(rename = "showChapter")]
  pub async fn show_chapter<'js>(
    &self,
    ctx: Ctx<'js>,
    title: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<()> {
    let opts: Option<ShowChapterOptions> = match options.0 {
      Some(val) if !val.is_undefined() && !val.is_null() => Some(serde_from_js(&ctx, val)?),
      _ => None,
    };
    self
      .inner
      .show_chapter(&title)
      .maybe_options(opts)
      .await
      .into_js_with(&ctx)
  }
}
