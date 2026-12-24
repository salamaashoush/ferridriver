//! `TracingJs`: `QuickJS` binding for `context.tracing`.
//!
//! Mirrors Playwright's `Tracing` (`client/tracing.ts`). HAR recording
//! (`startHar` / `stopHar`) is fully wired; the trace `.zip` recorder
//! (`start` / `stop` / `startChunk` / `stopChunk`) surfaces the core's
//! typed Unsupported error.

use ferridriver::BrowserContext;
use ferridriver::tracing::{HarContentPolicy, HarMode, StartHarOptions};
use rquickjs::function::Opt;
use rquickjs::{Ctx, JsLifetime, Value, class::Trace};

use crate::bindings::convert::FerriResultCtxExt;

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "Tracing")]
pub struct TracingJs {
  #[qjs(skip_trace)]
  inner: ferridriver::tracing::Tracing,
}

impl TracingJs {
  #[must_use]
  pub fn new(ctx: &BrowserContext) -> Self {
    Self { inner: ctx.tracing() }
  }

  #[must_use]
  pub fn from_tracing(inner: ferridriver::tracing::Tracing) -> Self {
    Self { inner }
  }
}

#[rquickjs::methods]
impl TracingJs {
  /// Playwright: `tracing.startHar(path, { content?, mode?, urlFilter?, resourcesDir? })`.
  /// A `.zip` path packs `har.har` plus attached bodies; default content
  /// policy is `attach` for `.zip`, `embed` otherwise.
  ///
  /// # Errors
  ///
  /// Rejects with a `PermissionDeniedError` when the realm's write grant refuses `path` or
  /// `resourcesDir`, a `TypeError` for an option of the wrong type, or the core error when HAR
  /// recording cannot start.
  #[qjs(rename = "startHar")]
  pub async fn start_har<'js>(&self, ctx: Ctx<'js>, path: String, options: Opt<Value<'js>>) -> rquickjs::Result<()> {
    crate::bindings::convert::writable(&ctx, std::path::Path::new(&path))?;
    let opts = parse_start_har_options(&ctx, options)?;
    if let Some(dir) = &opts.resources_dir {
      crate::bindings::convert::writable(&ctx, dir)?;
    }
    self.inner.start_har(path, opts).await.into_js_with(&ctx)
  }

  /// Playwright: `tracing.stopHar()`.
  ///
  /// # Errors
  ///
  /// Rejects with the core error when no HAR recording is running or the HAR cannot be written.
  #[qjs(rename = "stopHar")]
  pub async fn stop_har(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
    self.inner.stop_har().await.into_js_with(&ctx)
  }

  /// Playwright: `tracing.start(options?: { name?, title?, screenshots?,
  /// snapshots?, sources? })`. Records a Playwright-format trace; write
  /// it with `stop({ path })`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` for an option of the wrong type, or the core error when tracing cannot
  /// start.
  #[qjs(rename = "start")]
  pub async fn start<'js>(&self, ctx: Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<()> {
    let opts = parse_tracing_start_options(&options)?;
    self.inner.start().options(opts).await.into_js_with(&ctx)
  }

  /// Playwright: `tracing.startChunk(options?: { name?, title? })`.
  ///
  /// # Errors
  ///
  /// Rejects with a `TypeError` for an option of the wrong type, or the core error when tracing is not
  /// running.
  #[qjs(rename = "startChunk")]
  pub async fn start_chunk<'js>(&self, ctx: Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<()> {
    let opts = parse_tracing_chunk_options(&options)?;
    self.inner.start_chunk().options(opts).await.into_js_with(&ctx)
  }

  /// Playwright: `tracing.group(name, options?: { location? })`. Nests
  /// everything up to `groupEnd()` under one entry in the viewer.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for an option of the wrong type, or the core error when tracing is not
  /// running.
  #[qjs(rename = "group")]
  pub fn group<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    name: String,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<()> {
    let location = parse_group_location(&options)?;
    self.inner.begin_group(name, location).into_js_with(&ctx)
  }

  /// Playwright: `tracing.groupEnd()`.
  ///
  /// # Errors
  ///
  /// Throws the core error when tracing was not started.
  #[qjs(rename = "groupEnd")]
  pub fn group_end(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'_>,
  ) -> rquickjs::Result<()> {
    self.inner.group_end().into_js_with(&ctx)
  }

  /// Playwright: `tracing.stopChunk(options?: { path? })`.
  ///
  /// # Errors
  ///
  /// Rejects with a `PermissionDeniedError` when the realm's write grant refuses `path`, a `TypeError`
  /// for an option of the wrong type, or the core error when the trace cannot be written.
  #[qjs(rename = "stopChunk")]
  pub async fn stop_chunk<'js>(&self, ctx: Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<()> {
    let opts = parse_tracing_stop_options(&ctx, &options)?;
    self.inner.stop_chunk().options(opts).await.into_js_with(&ctx)
  }

  /// Playwright: `tracing.stop(options?: { path? })`.
  ///
  /// # Errors
  ///
  /// Rejects with a `PermissionDeniedError` when the realm's write grant refuses `path`, a `TypeError`
  /// for an option of the wrong type, or the core error when the trace cannot be written.
  #[qjs(rename = "stop")]
  pub async fn stop<'js>(&self, ctx: Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<()> {
    let opts = parse_tracing_stop_options(&ctx, &options)?;
    self.inner.stop().options(opts).await.into_js_with(&ctx)
  }
}

fn parse_tracing_start_options(options: &Opt<Value<'_>>) -> rquickjs::Result<ferridriver::trace::TracingStartOptions> {
  let mut out = ferridriver::trace::TracingStartOptions::default();
  let Some(obj) = options
    .0
    .as_ref()
    .filter(|v| !v.is_undefined() && !v.is_null())
    .and_then(rquickjs::Value::as_object)
  else {
    return Ok(out);
  };
  out.name = obj.get::<_, Option<String>>("name")?;
  out.title = obj.get::<_, Option<String>>("title")?;
  out.screenshots = obj.get::<_, Option<bool>>("screenshots")?.unwrap_or(false);
  out.attachments = obj.get::<_, Option<bool>>("attachments")?.unwrap_or(true);
  out.snapshots = obj.get::<_, Option<bool>>("snapshots")?.unwrap_or(false);
  out.sources = obj.get::<_, Option<bool>>("sources")?.unwrap_or(false);
  out.streaming = ferridriver::trace::TraceStreaming::from_live(obj.get::<_, Option<bool>>("live")?.unwrap_or(false));
  Ok(out)
}

fn parse_tracing_chunk_options(options: &Opt<Value<'_>>) -> rquickjs::Result<ferridriver::trace::TracingChunkOptions> {
  let mut out = ferridriver::trace::TracingChunkOptions::default();
  let Some(obj) = options
    .0
    .as_ref()
    .filter(|v| !v.is_undefined() && !v.is_null())
    .and_then(rquickjs::Value::as_object)
  else {
    return Ok(out);
  };
  out.name = obj.get::<_, Option<String>>("name")?;
  out.title = obj.get::<_, Option<String>>("title")?;
  Ok(out)
}

fn parse_group_location(options: &Opt<Value<'_>>) -> rquickjs::Result<Option<ferridriver::trace::StackFrame>> {
  let Some(obj) = options
    .0
    .as_ref()
    .filter(|v| !v.is_undefined() && !v.is_null())
    .and_then(rquickjs::Value::as_object)
  else {
    return Ok(None);
  };
  let Some(location) = obj.get::<_, Option<rquickjs::Object<'_>>>("location")? else {
    return Ok(None);
  };
  let Some(file) = location.get::<_, Option<String>>("file")? else {
    return Ok(None);
  };
  Ok(Some(ferridriver::trace::StackFrame {
    file,
    line: location.get::<_, Option<u32>>("line")?.unwrap_or(0),
    column: location.get::<_, Option<u32>>("column")?.unwrap_or(0),
  }))
}

fn parse_tracing_stop_options(
  ctx: &Ctx<'_>,
  options: &Opt<Value<'_>>,
) -> rquickjs::Result<ferridriver::trace::TracingStopOptions> {
  let mut out = ferridriver::trace::TracingStopOptions::default();
  let Some(obj) = options
    .0
    .as_ref()
    .filter(|v| !v.is_undefined() && !v.is_null())
    .and_then(rquickjs::Value::as_object)
  else {
    return Ok(out);
  };
  out.path = obj.get::<_, Option<String>>("path")?.map(std::path::PathBuf::from);
  if let Some(path) = &out.path {
    crate::bindings::convert::writable(ctx, path)?;
  }
  Ok(out)
}

fn parse_start_har_options<'js>(ctx: &Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<StartHarOptions> {
  let Some(obj) = options
    .0
    .filter(|v| !v.is_undefined() && !v.is_null())
    .and_then(rquickjs::Value::into_object)
  else {
    return Ok(StartHarOptions::default());
  };
  let content = match obj.get::<_, Option<String>>("content")?.as_deref() {
    Some("embed") => Some(HarContentPolicy::Embed),
    Some("attach") => Some(HarContentPolicy::Attach),
    Some("omit") => Some(HarContentPolicy::Omit),
    _ => None,
  };
  let mode = match obj.get::<_, Option<String>>("mode")?.as_deref() {
    Some("full") => Some(HarMode::Full),
    Some("minimal") => Some(HarMode::Minimal),
    _ => None,
  };
  let url_filter = match obj.get::<_, Option<Value<'js>>>("urlFilter")? {
    Some(v) if !v.is_undefined() && !v.is_null() => {
      Some(crate::bindings::page::options::url_value_to_matcher(ctx, &v)?)
    },
    _ => None,
  };
  let resources_dir = obj
    .get::<_, Option<String>>("resourcesDir")?
    .map(std::path::PathBuf::from);
  Ok(StartHarOptions {
    content,
    mode,
    url_filter,
    resources_dir,
  })
}
