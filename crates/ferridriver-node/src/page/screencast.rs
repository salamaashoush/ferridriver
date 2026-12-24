//! NAPI binding for [`ferridriver::screencast::Screencast`].
//!
//! Mirrors Playwright 1.64's `page.screencast`
//! (`packages/playwright-core/src/client/screencast.ts`).

use std::path::PathBuf;
use std::sync::Arc;

use ferridriver::options::VideoSize;
use ferridriver::screencast::{
  OverlayHandle, ScreencastStartOptions, ShowActionsOptions, ShowChapterOptions, ShowOverlayOptions,
};
use napi::Result;
use napi::bindgen_prelude::{
  Buffer, ClassInstance, Function, JavaScriptClassExt, JsObjectValue, Object, PromiseRaw, Unknown,
};
use napi_derive::napi;

use crate::error::IntoNapi;

/// Frame payload delivered to `page.screencast.start({ onFrame })`.
#[napi(object)]
pub(super) struct ScreencastFrameData {
  pub data: Buffer,
  pub timestamp: f64,
  pub viewport_width: u32,
  pub viewport_height: u32,
}

/// Overlay handle returned by `page.screencast.showOverlay(...)`.
#[napi]
pub struct ScreencastOverlay {
  inner: OverlayHandle,
}

#[napi]
impl ScreencastOverlay {
  /// Unique overlay id accepted by `page.screencast.hideOverlay(id)`.
  #[napi(getter)]
  #[must_use]
  pub fn id(&self) -> String {
    self.inner.id().to_string()
  }

  /// Remove this overlay. Idempotent.
  #[napi]
  pub async fn dispose(&self) -> Result<()> {
    self.inner.dispose().await.into_napi()
  }

  /// Alias for `dispose()`.
  #[napi]
  pub async fn remove(&self) -> Result<()> {
    self.inner.dispose().await.into_napi()
  }
}

/// Attach `[Symbol.asyncDispose]` pointing at `dispose` so `await using` works
/// natively in Node.js and Bun.
fn attach_async_dispose<'env>(env: napi::Env, obj: &mut Object<'env>) -> Result<()> {
  let global = env.get_global()?;
  if let Ok(symbol_ctor) = global.get_named_property::<Object<'env>>("Symbol")
    && let Ok(async_dispose_sym) = symbol_ctor.get_named_property::<Unknown<'env>>("asyncDispose")
    && async_dispose_sym.get_type()? == napi::ValueType::Symbol
    && let Ok(dispose_fn) = obj.get_named_property::<Unknown<'env>>("dispose")
  {
    let _ = obj.set_property(async_dispose_sym, dispose_fn);
  }
  Ok(())
}

/// Playwright 1.64 `page.screencast` controller.
#[napi]
pub struct Screencast {
  inner: ferridriver::screencast::Screencast,
}

impl Screencast {
  pub(crate) fn wrap(inner: ferridriver::screencast::Screencast) -> Self {
    Self { inner }
  }
}

#[napi]
impl Screencast {
  /// Playwright: `screencast.start(options?)`: starts video recording and/or
  /// live frame streaming. Returns a `Disposable` with `[Symbol.asyncDispose]`.
  #[napi(
    ts_args_type = "options?: { path?: string; video?: { path?: string }; size?: { width: number; height: number }; fps?: number; quality?: number; onFrame?: (frame: { data: Buffer; timestamp: number; viewportWidth: number; viewportHeight: number }) => void | Promise<void> }",
    ts_return_type = "Promise<Disposable & { [Symbol.asyncDispose](): Promise<void> }>"
  )]
  pub fn start<'env>(
    &self,
    env: &'env napi::Env,
    options: Option<Object<'env>>,
  ) -> Result<PromiseRaw<'env, ClassInstance<'env, crate::disposable::Disposable>>> {
    let mut start_opts = ScreencastStartOptions::new();

    if let Some(obj) = options {
      let mut path: Option<String> = obj.get_named_property("path").ok().flatten();
      if path.is_none()
        && let Ok(Some(video_obj)) = obj.get_named_property::<Option<Object<'_>>>("video")
      {
        path = video_obj.get_named_property("path").ok().flatten();
      }
      if let Some(p) = path {
        start_opts.path = Some(PathBuf::from(p));
      }

      if let Ok(Some(size_obj)) = obj.get_named_property::<Option<Object<'_>>>("size") {
        let width: Option<f64> = size_obj.get_named_property("width").ok().flatten();
        let height: Option<f64> = size_obj.get_named_property("height").ok().flatten();
        if let (Some(w), Some(h)) = (width, height) {
          start_opts.size = Some(VideoSize {
            width: crate::types::f64_to_u32(w),
            height: crate::types::f64_to_u32(h),
          });
        }
      }

      if let Ok(Some(fps)) = obj.get_named_property::<Option<f64>>("fps") {
        start_opts.fps = Some(crate::types::f64_to_u32(fps));
      }

      if let Ok(Some(quality)) = obj.get_named_property::<Option<f64>>("quality") {
        let q = u8::try_from(crate::types::f64_to_u32(quality)).unwrap_or(100);
        start_opts.quality = Some(q);
      }

      if let Ok(Some(callback)) = obj.get_named_property::<Option<Function<'_, ScreencastFrameData, ()>>>("onFrame") {
        let tsfn = callback
          .build_threadsafe_function()
          .callee_handled::<false>()
          .weak::<true>()
          .max_queue_size::<0>()
          .build()?;
        start_opts.on_frame = Some(Arc::new(move |frame| {
          let payload = ScreencastFrameData {
            data: Buffer::from(frame.data),
            timestamp: frame.timestamp,
            viewport_width: frame.viewport_width,
            viewport_height: frame.viewport_height,
          };
          tsfn.call(
            payload,
            napi::threadsafe_function::ThreadsafeFunctionCallMode::NonBlocking,
          );
        }));
      }
    }

    let inner = self.inner.clone();
    env.spawn_future_with_callback(
      async move {
        let session = inner.start(start_opts).await.into_napi()?;
        Ok(session.into_disposable())
      },
      |env, disposable| {
        let instance = crate::disposable::Disposable::wrap(disposable).into_instance(env)?;
        let mut obj = instance.as_object(env);
        attach_async_dispose(*env, &mut obj)?;
        Ok(instance)
      },
    )
  }

  /// Playwright: `screencast.stop(): Promise<void>`.
  #[napi]
  pub async fn stop(&self) -> Result<()> {
    let _ = self.inner.stop().await.into_napi()?;
    Ok(())
  }

  /// Playwright 1.64: `screencast.showActions(options?): Promise<Disposable>`.
  #[napi(
    js_name = "showActions",
    ts_args_type = "options?: { position?: 'top-left' | 'top' | 'top-right' | 'bottom-left' | 'bottom' | 'bottom-right'; duration?: number; fontSize?: number; style?: { point?: string | Record<string, string | number>; highlight?: string | Record<string, string | number>; title?: string | Record<string, string | number> }; cursor?: boolean }",
    ts_return_type = "Promise<Disposable & { [Symbol.asyncDispose](): Promise<void> }>"
  )]
  pub fn show_actions<'env>(
    &self,
    env: &'env napi::Env,
    options: Option<serde_json::Value>,
  ) -> Result<PromiseRaw<'env, ClassInstance<'env, crate::disposable::Disposable>>> {
    let opts: Option<ShowActionsOptions> = match options {
      Some(val) if !val.is_null() => Some(
        serde_json::from_value(val)
          .map_err(|e| napi::Error::from_reason(format!("invalid showActions options: {e}")))?,
      ),
      _ => None,
    };
    let inner = self.inner.clone();
    env.spawn_future_with_callback(
      async move { inner.show_actions().maybe_options(opts).await.into_napi() },
      |env, disposable| {
        let instance = crate::disposable::Disposable::wrap(disposable).into_instance(env)?;
        let mut obj = instance.as_object(env);
        attach_async_dispose(*env, &mut obj)?;
        Ok(instance)
      },
    )
  }

  /// Playwright: `screencast.hideActions(): Promise<void>`.
  #[napi(js_name = "hideActions")]
  pub async fn hide_actions(&self) -> Result<()> {
    self.inner.hide_actions().await.into_napi()
  }

  /// Playwright: `screencast.showOverlay(html, options?): Promise<Disposable>`.
  #[napi(
    js_name = "showOverlay",
    ts_args_type = "html: string, options?: { duration?: number }",
    ts_return_type = "Promise<ScreencastOverlay & { [Symbol.asyncDispose](): Promise<void> }>"
  )]
  pub fn show_overlay<'env>(
    &self,
    env: &'env napi::Env,
    html: String,
    options: Option<serde_json::Value>,
  ) -> Result<PromiseRaw<'env, ClassInstance<'env, ScreencastOverlay>>> {
    let opts: Option<ShowOverlayOptions> = match options {
      Some(val) if !val.is_null() => Some(
        serde_json::from_value(val)
          .map_err(|e| napi::Error::from_reason(format!("invalid showOverlay options: {e}")))?,
      ),
      _ => None,
    };
    let inner = self.inner.clone();
    env.spawn_future_with_callback(
      async move { inner.show_overlay(&html).maybe_options(opts).await.into_napi() },
      |env, handle| {
        let instance = ScreencastOverlay { inner: handle }.into_instance(env)?;
        let mut obj = instance.as_object(env);
        attach_async_dispose(*env, &mut obj)?;
        Ok(instance)
      },
    )
  }

  /// Playwright: `screencast.hideOverlay(id?): Promise<void>`.
  #[napi(js_name = "hideOverlay")]
  pub async fn hide_overlay(&self, id: Option<String>) -> Result<()> {
    match id {
      Some(id) => self.inner.hide_overlay(&id).await,
      None => self.inner.remove_overlays().await,
    }
    .into_napi()
  }

  /// Playwright: `screencast.showOverlays(): Promise<void>`.
  #[napi(js_name = "showOverlays")]
  pub async fn show_overlays(&self) -> Result<()> {
    self.inner.show_overlays().await.into_napi()
  }

  /// Playwright: `screencast.hideOverlays(): Promise<void>`.
  #[napi(js_name = "hideOverlays")]
  pub async fn hide_overlays(&self) -> Result<()> {
    self.inner.hide_overlays().await.into_napi()
  }

  /// Playwright: `screencast.showChapter(title, options?): Promise<void>`.
  #[napi(
    js_name = "showChapter",
    ts_args_type = "title: string, options?: { description?: string; duration?: number }"
  )]
  pub async fn show_chapter(&self, title: String, options: Option<serde_json::Value>) -> Result<()> {
    let opts: Option<ShowChapterOptions> = match options {
      Some(val) if !val.is_null() => Some(
        serde_json::from_value(val)
          .map_err(|e| napi::Error::from_reason(format!("invalid showChapter options: {e}")))?,
      ),
      _ => None,
    };
    self.inner.show_chapter(&title).maybe_options(opts).await.into_napi()
  }
}
