//! `JSHandleJs`: `QuickJS` wrapper around `ferridriver::JSHandle`.
//!
//! Mirrors the NAPI surface in `crates/ferridriver-node/src/js_handle.rs`
//! and Playwright's `JSHandle` TS interface. Phase-C surface covers lifecycle
//! only — `dispose`, `isDisposed`, `asElement`. Phase D extends with
//! `evaluate`, `evaluateHandle`, `getProperties`, `getProperty`, `jsonValue`.

use ferridriver::JSHandle;
use rquickjs::JsLifetime;
use rquickjs::class::Trace;

use crate::bindings::convert::FerriResultCtxExt;
use crate::bindings::convert::{extract_page_function, serialized_value_to_quickjs};

/// QuickJS-visible wrapper around a core [`JSHandle`].
///
/// Held without `Arc` because [`JSHandle`] is itself `Clone` and shares
/// its dispose flag through an internal `Arc<AtomicBool>`.
#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "JSHandle")]
pub struct JSHandleJs {
  #[qjs(skip_trace)]
  inner: JSHandle,
}

impl JSHandleJs {
  #[must_use]
  pub fn new(inner: JSHandle) -> Self {
    Self { inner }
  }

  #[must_use]
  pub fn inner(&self) -> &JSHandle {
    &self.inner
  }
}

#[rquickjs::methods]
impl JSHandleJs {
  /// Playwright `jsHandle.isDisposed(): boolean` — METHOD (not
  /// property): callers write `h.isDisposed()` with parens.
  #[qjs(rename = "isDisposed")]
  #[must_use]
  pub fn is_disposed(&self) -> bool {
    self.inner.is_disposed()
  }

  /// Release the underlying remote object. Playwright:
  /// `jsHandle.dispose(): Promise<void>`. Idempotent — calling twice
  /// short-circuits the second time.
  ///
  /// # Errors
  ///
  /// Rejects with the core error under its Playwright name, such as `TargetClosedError`, when
  /// releasing the remote object fails.
  #[qjs(rename = "dispose")]
  pub async fn dispose(&self, ctx: rquickjs::Ctx<'_>) -> rquickjs::Result<()> {
    self.inner.dispose().await.into_js_with(&ctx)
  }

  /// Playwright: `jsHandle.asElement(): ElementHandle | null`
  /// (`/tmp/playwright/packages/playwright-core/src/client/jsHandle.ts:65`).
  /// Inspects the remote value and returns a fresh `ElementHandle`
  /// (sharing this handle's dispose flag) when the value is a DOM
  /// Node, otherwise `null`.
  /// Playwright: `jsHandle.asElement(): ElementHandle | null`.
  /// Explicit `null` (NOT `undefined`) — rquickjs maps `Option::None` to
  /// JS `undefined`, so we hand back a JS Value carrying a real `null`.
  ///
  /// # Errors
  ///
  /// Throws when the engine cannot create the `ElementHandle` object.
  #[qjs(rename = "asElement")]
  pub fn as_element<'js>(&self, ctx: rquickjs::Ctx<'js>) -> rquickjs::Result<rquickjs::Value<'js>> {
    use rquickjs::class::Class;
    use rquickjs::{IntoJs, Value};
    match self.inner.as_element() {
      Some(e) => {
        let wrapper = crate::bindings::element_handle::ElementHandleJs::new(e);
        let inst = Class::instance(ctx.clone(), wrapper)?;
        inst.into_js(&ctx)
      },
      None => Ok(Value::new_null(ctx)),
    }
  }

  /// Playwright: `jsHandle.jsonValue(): Promise<T>`. Rich types
  /// (`Date` / `RegExp` / `BigInt` / `URL` / `Error` / typed arrays /
  /// `NaN` / `±Infinity` / `undefined` / `-0`) arrive as native JS —
  /// matches Playwright's `parseSerializedValue` at
  /// `/tmp/playwright/packages/playwright-core/src/protocol/serializers.ts:19`.
  ///
  /// # Errors
  ///
  /// Rejects with the core error under its Playwright name, such as `TargetClosedError`, when
  /// reading the value fails.
  #[qjs(rename = "jsonValue")]
  pub async fn json_value<'js>(&self, ctx: rquickjs::Ctx<'js>) -> rquickjs::Result<rquickjs::Value<'js>> {
    let v = self.inner.json_value().await.into_js_with(&ctx)?;
    serialized_value_to_quickjs(&ctx, &v)
  }

  /// Playwright: `jsHandle.getProperty(propertyName): Promise<JSHandle>`.
  ///
  /// # Errors
  ///
  /// Rejects with the core error under its Playwright name, such as `TargetClosedError`, when
  /// reading the property fails.
  #[qjs(rename = "getProperty")]
  pub async fn get_property(&self, ctx: rquickjs::Ctx<'_>, name: String) -> rquickjs::Result<JSHandleJs> {
    let h = self.inner.get_property(&name).await.into_js_with(&ctx)?;
    Ok(JSHandleJs::new(h))
  }

  /// Playwright: `jsHandle.getProperties(): Promise<Map<string, JSHandle>>`.
  /// The `QuickJS` surface returns a plain object `{ [key]: JSHandle }`
  /// mirroring the NAPI `Record<string, JSHandle>` shape — ergonomic
  /// on the JS side without losing per-key handle identity.
  ///
  /// # Errors
  ///
  /// Rejects with the core error under its Playwright name, such as `TargetClosedError`, when
  /// reading the properties fails.
  #[qjs(rename = "getProperties")]
  pub async fn get_properties<'js>(&self, ctx: rquickjs::Ctx<'js>) -> rquickjs::Result<rquickjs::Value<'js>> {
    let pairs = self.inner.get_properties().await.into_js_with(&ctx)?;
    let obj = rquickjs::Object::new(ctx.clone())?;
    for (k, h) in pairs {
      let handle_js = rquickjs::Class::instance(ctx.clone(), JSHandleJs::new(h))?;
      obj.set(k, handle_js)?;
    }
    Ok(obj.into_value())
  }

  /// Playwright: `jsHandle.evaluate(pageFunction, arg?): Promise<R>`.
  /// `pageFunction` accepts a string or a JS function — matches
  /// Playwright's `String(pageFunction)` + `typeof fn === 'function'`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` when `arg` is cyclic, nested too deeply or out of range, an `Error`
  /// when `arg` holds a function and `options.exposeFunctions` is unset, and with the core error
  /// when the page function throws or the page is gone.
  #[qjs(rename = "evaluate")]
  pub async fn evaluate<'js>(
    &self,
    ctx: rquickjs::Ctx<'js>,
    page_function: rquickjs::Value<'js>,
    arg: rquickjs::function::Opt<rquickjs::Value<'js>>,
    options: rquickjs::function::Opt<rquickjs::Value<'js>>,
  ) -> rquickjs::Result<rquickjs::Value<'js>> {
    let (source, is_fn) = extract_page_function(&ctx, page_function)?;
    let serialized = crate::bindings::convert::quickjs_arg_with_functions(
      &ctx,
      arg.0,
      crate::bindings::convert::ArgFunctions::from_options(
        options.0.as_ref(),
        self.inner.page().map(ferridriver::Page::backend_page_id),
      )?,
    )?;
    let result = self
      .inner
      .evaluate_serialized(&source, serialized, is_fn)
      .await
      .into_js_with(&ctx)?;
    serialized_value_to_quickjs(&ctx, &result)
  }

  /// Playwright: `jsHandle.evaluateHandle(pageFunction, arg?): Promise<JSHandle>`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` when `arg` is cyclic, nested too deeply or out of range, an `Error`
  /// when `arg` holds a function and `options.exposeFunctions` is unset, and with the core error
  /// when the page function throws or the page is gone.
  #[qjs(rename = "evaluateHandle")]
  pub async fn evaluate_handle<'js>(
    &self,
    ctx: rquickjs::Ctx<'js>,
    page_function: rquickjs::Value<'js>,
    arg: rquickjs::function::Opt<rquickjs::Value<'js>>,
    options: rquickjs::function::Opt<rquickjs::Value<'js>>,
  ) -> rquickjs::Result<JSHandleJs> {
    let (source, is_fn) = extract_page_function(&ctx, page_function)?;
    let serialized = crate::bindings::convert::quickjs_arg_with_functions(
      &ctx,
      arg.0,
      crate::bindings::convert::ArgFunctions::from_options(
        options.0.as_ref(),
        self.inner.page().map(ferridriver::Page::backend_page_id),
      )?,
    )?;
    let handle = self
      .inner
      .evaluate_handle_serialized(&source, serialized, is_fn)
      .await
      .into_js_with(&ctx)?;
    Ok(JSHandleJs::new(handle))
  }
}
