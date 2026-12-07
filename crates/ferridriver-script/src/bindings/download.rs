//! `DownloadJs` — `QuickJS` binding for
//! [`ferridriver::download::Download`].
//!
//! Mirrors Playwright's client-side `Download` class from
//! `/tmp/playwright/packages/playwright-core/src/client/download.ts`:
//! sync `url()` / `suggestedFilename()` accessors + async `path()` /
//! `saveAs(path)` / `cancel()` / `delete()` / `failure()`.

use ferridriver::download::Download as CoreDownload;
use rquickjs::JsLifetime;
use rquickjs::class::Trace;

use crate::bindings::convert::FerriResultCtxExt;

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "Download")]
pub struct DownloadJs {
  #[qjs(skip_trace)]
  inner: CoreDownload,
}

impl DownloadJs {
  #[must_use]
  pub fn new(inner: CoreDownload) -> Self {
    Self { inner }
  }
}

#[rquickjs::methods]
impl DownloadJs {
  /// Playwright: `download.url(): string`.
  #[qjs(rename = "url")]
  #[must_use]
  pub fn url(&self) -> String {
    self.inner.url().to_string()
  }

  /// Playwright: `download.suggestedFilename(): string`.
  #[qjs(rename = "suggestedFilename")]
  #[must_use]
  pub fn suggested_filename(&self) -> String {
    self.inner.suggested_filename()
  }

  /// Playwright: `download.page(): Page`. Answers `null` only when the
  /// owning page has already been closed (the Rust weak-backref model
  /// surfaces that case; Playwright's TS type is non-nullable).
  ///
  /// # Errors
  ///
  /// Throws when the page's object cannot be created or restored in this context.
  #[qjs(rename = "page")]
  pub fn page<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: rquickjs::Ctx<'js>,
  ) -> rquickjs::Result<crate::bindings::convert::Null<rquickjs::Class<'js, crate::bindings::page::PageJs>>> {
    let page = self.inner.page();
    Ok(crate::bindings::convert::Null(
      page
        .map(|page| crate::bindings::identity::page_object(&ctx, page))
        .transpose()?,
    ))
  }

  /// Playwright: `download.path(): Promise<string>`.
  ///
  /// # Errors
  ///
  /// Rejects with the core error when the download failed or was cancelled.
  #[qjs(rename = "path")]
  pub async fn path(&self, ctx: rquickjs::Ctx<'_>) -> rquickjs::Result<String> {
    let p = self.inner.path().await.into_js_with(&ctx)?;
    Ok(p.to_string_lossy().into_owned())
  }

  /// Playwright: `download.saveAs(path): Promise<void>`.
  ///
  /// # Errors
  ///
  /// Rejects with a `PermissionDeniedError` when the realm's write grant refuses `path`, or the core
  /// error when the download failed or the copy cannot be written.
  #[qjs(rename = "saveAs")]
  pub async fn save_as(&self, ctx: rquickjs::Ctx<'_>, path: String) -> rquickjs::Result<()> {
    crate::bindings::convert::writable(&ctx, std::path::Path::new(&path))?;
    self
      .inner
      .save_as(&std::path::PathBuf::from(path))
      .await
      .into_js_with(&ctx)
  }

  /// Playwright: `download.cancel(): Promise<void>`.
  ///
  /// # Errors
  ///
  /// Rejects with the core error when the download cannot be cancelled.
  #[qjs(rename = "cancel")]
  pub async fn cancel(&self, ctx: rquickjs::Ctx<'_>) -> rquickjs::Result<()> {
    self.inner.cancel().await.into_js_with(&ctx)
  }

  /// Playwright: `download.delete(): Promise<void>`.
  ///
  /// # Errors
  ///
  /// Rejects with the core error when the downloaded file cannot be deleted.
  #[qjs(rename = "delete")]
  pub async fn delete(&self, ctx: rquickjs::Ctx<'_>) -> rquickjs::Result<()> {
    self.inner.delete().await.into_js_with(&ctx)
  }

  /// Playwright: `download.failure(): Promise<string | null>`.
  #[qjs(rename = "failure")]
  pub async fn failure(&self) -> crate::bindings::convert::Null<String> {
    crate::bindings::convert::Null(self.inner.failure().await)
  }

  /// Playwright: `download.createReadStream(): Promise<Readable>`.
  ///
  /// Returns a Node-compatible `node:stream` `Readable` that streams the
  /// downloaded file asynchronously in chunks as `Buffer`s with backpressure
  /// and prompt file-handle cleanup on EOF or `destroy()`.
  ///
  /// # Errors
  ///
  /// Rejects with the core error if the download failed, was cancelled, or the
  /// file cannot be opened, or if `node:stream` cannot be loaded.
  #[qjs(rename = "createReadStream")]
  pub async fn create_read_stream<'js>(&self, ctx: rquickjs::Ctx<'js>) -> rquickjs::Result<rquickjs::Value<'js>> {
    let file = self.inner.create_read_stream().await.into_js_with(&ctx)?;
    let reader = rquickjs::Class::instance(
      ctx.clone(),
      DownloadFileReader {
        file: std::sync::Arc::new(tokio::sync::Mutex::new(Some(file))),
      },
    )?;

    let stream_ns: rquickjs::Object<'js> = rquickjs::Module::import(&ctx, "node:stream")?.into_future().await?;
    let readable_ctor: rquickjs::Value<'js> = stream_ns.get("Readable")?;
    let factory: rquickjs::Function<'js> = ctx.eval(
      r"(function(Readable, reader) {
        let reading = false;
        let eof = false;
        return new Readable({
          read(size) {
            if (reading || eof) return;
            reading = true;
            const pull = () => {
              reader.read(size).then(
                (chunk) => {
                  reading = false;
                  if (chunk === null) {
                    eof = true;
                    this.push(null);
                    return;
                  }
                  if (this.push(chunk)) {
                    reading = true;
                    pull();
                  }
                },
                (err) => {
                  reading = false;
                  eof = true;
                  this.destroy(err);
                }
              );
            };
            pull();
          },
          destroy(err, cb) {
            eof = true;
            reader.close();
            cb(err);
          },
        });
      })",
    )?;
    factory.call((readable_ctor, reader))
  }
}

/// Internal chunked file reader backing `Download.createReadStream()`.
#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "__DownloadFileReader")]
struct DownloadFileReader {
  #[qjs(skip_trace)]
  file: std::sync::Arc<tokio::sync::Mutex<Option<tokio::fs::File>>>,
}

#[rquickjs::methods]
impl DownloadFileReader {
  #[qjs(rename = "read")]
  async fn read<'js>(
    &self,
    ctx: rquickjs::Ctx<'js>,
    size: rquickjs::function::Opt<f64>,
  ) -> rquickjs::Result<rquickjs::Value<'js>> {
    use tokio::io::AsyncReadExt as _;

    const DEFAULT_CHUNK_SIZE: usize = 65_536;
    const MAX_CHUNK_SIZE: usize = 256 * 1024;

    let wanted = size
      .0
      .filter(|v| v.is_finite() && *v >= 1.0)
      .map_or(DEFAULT_CHUNK_SIZE, |v| {
        usize::try_from(crate::bindings::convert::f64_to_u32(v)).unwrap_or(DEFAULT_CHUNK_SIZE)
      })
      .clamp(1, MAX_CHUNK_SIZE);

    let mut guard = self.file.lock().await;
    let Some(file) = guard.as_mut() else {
      return Ok(rquickjs::Value::new_null(ctx));
    };
    let mut buf = vec![0u8; wanted];
    let n = file
      .read(&mut buf)
      .await
      .map_err(|e| crate::bindings::convert::throw_named(&ctx, "Error", format!("download stream read error: {e}")))?;
    if n == 0 {
      *guard = None;
      return Ok(rquickjs::Value::new_null(ctx));
    }
    buf.truncate(n);
    let ab = rquickjs::ArrayBuffer::new(ctx.clone(), buf)?;
    crate::bindings::convert::node_buffer(&ctx, ab)
  }

  #[qjs(rename = "close")]
  fn close(&self) {
    if let Ok(mut guard) = self.file.try_lock() {
      *guard = None;
    } else {
      let close_ref = std::sync::Arc::clone(&self.file);
      if let Ok(rt) = tokio::runtime::Handle::try_current() {
        rt.spawn(async move {
          *close_ref.lock().await = None;
        });
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn create_read_stream_yields_node_readable_buffer_chunks_in_quickjs() {
    let dir = std::env::temp_dir().join(format!("fd-download-stream-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let payload: Vec<u8> = (0..150_000usize).map(|i| u8::try_from(i % 251).unwrap_or(0)).collect();
    let file_path = dir.join("artifact.bin");
    std::fs::write(&file_path, &payload).unwrap();

    let download = CoreDownload::new_resolved_for_test(file_path.clone(), None);
    let failed_download = CoreDownload::new_resolved_for_test(dir.join("missing.bin"), Some("canceled".into()));

    let runtime = ferrijs::Runtime::builder().build().await.unwrap();
    runtime
      .with_sync(move |ctx| {
        ctx.globals().set(
          "__dl",
          rquickjs::Class::instance(ctx.clone(), DownloadJs::new(download))?,
        )?;
        ctx.globals().set(
          "__dlFailed",
          rquickjs::Class::instance(ctx.clone(), DownloadJs::new(failed_download))?,
        )?;
        Ok::<(), rquickjs::Error>(())
      })
      .await
      .unwrap()
      .unwrap();

    let run = runtime
      .eval_script(
        r"
        const { Readable } = await import('node:stream');
        const stream = await __dl.createReadStream();
        const isReadable = stream instanceof Readable;
        const chunks = [];
        let allBuffers = true;
        for await (const chunk of stream) {
          if (!Buffer.isBuffer(chunk)) allBuffers = false;
          chunks.push(chunk);
        }
        const combined = Buffer.concat(chunks);
        let failedErr = null;
        try {
          await __dlFailed.createReadStream();
        } catch (e) {
          failedErr = String(e);
        }
        return {
          isReadable,
          allBuffers,
          chunkCount: chunks.length,
          byteLength: combined.length,
          firstByte: combined[0],
          lastByte: combined[combined.length - 1],
          failedErr,
        };
        ",
        &[],
        ferrijs::RunOptions::default(),
      )
      .await;
    let result = run.result.expect("script should succeed");

    assert_eq!(result["isReadable"], true);
    assert_eq!(result["allBuffers"], true);
    assert!(
      result["chunkCount"].as_u64().unwrap() >= 2,
      "expected multi-chunk read: {result}"
    );
    assert_eq!(result["byteLength"], 150_000);
    assert_eq!(result["firstByte"], i64::from(payload[0]));
    assert_eq!(result["lastByte"], i64::from(*payload.last().unwrap()));
    assert!(
      result["failedErr"].as_str().unwrap_or("").contains("canceled"),
      "expected canceled error: {result}"
    );

    let _ = std::fs::remove_dir_all(&dir);
  }
}
