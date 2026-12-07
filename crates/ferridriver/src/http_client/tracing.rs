//! Playwright `APIRequestContext.tracing` recorder for [`super::HttpClient`].
//!
//! Records `APIRequestContext.fetch` actions, `tracing.group()` nesting, and
//! HAR-compatible network entries (with SHA-1 response body resources) into a
//! Playwright VERSION 8 trace archive via [`crate::trace::TraceRecorder`].
//!
//! Uses an [`AtomicBool`] fast-path so HTTP requests pay zero locking overhead
//! when tracing is inactive.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{FerriError, Result};
use crate::trace::{
  ActionErrorInfo, AfterActionEvent, BeforeActionEvent, StackFrame, TraceEvent, TraceLocation, TraceRecorder,
  TraceResource, TracingChunkOptions, TracingStartOptions, TracingStopOptions,
};

use super::HttpResponse;

#[derive(Default)]
struct HttpClientTracingInner {
  active: AtomicBool,
  recorder: std::sync::Mutex<Option<Arc<TraceRecorder>>>,
  network_entries: std::sync::Mutex<Vec<serde_json::Value>>,
}

/// Per-`HttpClient` trace state shared across all clones of an [`super::HttpClient`].
#[derive(Clone, Default)]
pub(crate) struct HttpClientTracing {
  inner: Arc<HttpClientTracingInner>,
}

/// In-flight HTTP request span started when tracing is active.
pub(crate) struct PendingHttpTrace {
  state: HttpClientTracing,
  recorder: Arc<TraceRecorder>,
  call_id: String,
  start_monotonic: f64,
  started_date_time: String,
  method: String,
  url: String,
  request_headers: Vec<(String, String)>,
  request_body_size: i64,
}

impl HttpClientTracing {
  /// Start recording traces on this `HttpClient`.
  ///
  /// # Errors
  ///
  /// Errors if tracing is already active or the trace spool cannot be created.
  pub(crate) fn start(&self, options: &TracingStartOptions) -> Result<()> {
    let mut slot = self
      .inner
      .recorder
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot.is_some() {
      return Err(FerriError::backend("Tracing has already been started".to_string()));
    }
    let recorder = Arc::new(TraceRecorder::new(
      options,
      "api".to_string(),
      serde_json::json!({}),
      0,
      TraceLocation::temporary(),
    )?);
    self
      .inner
      .network_entries
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clear();
    *slot = Some(recorder);
    self.inner.active.store(true, Ordering::Release);
    Ok(())
  }

  /// Start a new trace chunk without stopping tracing.
  ///
  /// # Errors
  ///
  /// Errors if tracing has not been started.
  pub(crate) fn start_chunk(&self, options: TracingChunkOptions) -> Result<()> {
    let recorder = self
      .current_recorder()
      .ok_or_else(|| FerriError::backend("Must start tracing before starting a new chunk".to_string()))?;
    let network_len = self
      .inner
      .network_entries
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .len();
    recorder.start_chunk(network_len, options.name, options.title);
    Ok(())
  }

  /// Open a titled `tracing.group()` span.
  ///
  /// # Errors
  ///
  /// Errors if tracing has not been started.
  pub(crate) fn group(&self, name: String, location: Option<StackFrame>) -> Result<()> {
    let recorder = self
      .current_recorder()
      .ok_or_else(|| FerriError::backend("Must start tracing before creating a group".to_string()))?;
    recorder.begin_group(name, location.into_iter().collect());
    Ok(())
  }

  /// Close the innermost `tracing.group()` span.
  ///
  /// # Errors
  ///
  /// Errors if tracing has not been started.
  pub(crate) fn group_end(&self) -> Result<()> {
    let recorder = self
      .current_recorder()
      .ok_or_else(|| FerriError::backend("Must start tracing before ending a group".to_string()))?;
    recorder.end_group();
    Ok(())
  }

  /// Export the current chunk (if `path` is set) and roll into a new chunk.
  ///
  /// # Errors
  ///
  /// Errors if tracing has not been started or the export fails.
  pub(crate) async fn stop_chunk(&self, options: TracingStopOptions) -> Result<()> {
    let recorder = self
      .current_recorder()
      .ok_or_else(|| FerriError::backend("Must start tracing before stopping".to_string()))?;
    let (network, total_len) = self.network_slice_from(&recorder);
    if let Some(path) = options.path {
      export_blocking(Arc::clone(&recorder), path, network).await?;
    }
    recorder.start_chunk(total_len, None, None);
    Ok(())
  }

  /// Stop tracing and optionally export the archive to `path`.
  ///
  /// # Errors
  ///
  /// Errors if tracing has not been started or the export fails.
  pub(crate) async fn stop(&self, options: TracingStopOptions) -> Result<()> {
    let recorder = {
      let mut slot = self
        .inner
        .recorder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      let taken = slot.take();
      if taken.is_some() {
        self.inner.active.store(false, Ordering::Release);
      }
      taken
    }
    .ok_or_else(|| FerriError::backend("Must start tracing before stopping".to_string()))?;
    let (network, _) = self.network_slice_from(&recorder);
    self
      .inner
      .network_entries
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clear();
    if let Some(path) = options.path {
      export_blocking(recorder, path, network).await?;
    }
    Ok(())
  }

  /// Begin recording an HTTP request if tracing is currently active.
  pub(crate) fn begin_request(
    &self,
    method: &str,
    url: &str,
    request_headers: Vec<(String, String)>,
    request_body_size: i64,
  ) -> Option<PendingHttpTrace> {
    if !self.inner.active.load(Ordering::Acquire) {
      return None;
    }
    let recorder = self.current_recorder()?;
    let call_id = recorder.next_call_id();
    let start_monotonic = recorder.monotonic_ms();
    let parent_id = recorder.current_parent();
    recorder.push_event(&TraceEvent::Before(BeforeActionEvent {
      call_id: call_id.clone(),
      start_time: start_monotonic,
      class: "APIRequestContext".to_string(),
      method: "fetch".to_string(),
      title: format!("{method} {url}"),
      params: serde_json::json!({
        "url": url,
        "method": method,
      }),
      page_id: None,
      parent_id,
      step_id: None,
      before_snapshot: None,
      stack: Vec::new(),
    }));
    Some(PendingHttpTrace {
      state: self.clone(),
      recorder,
      call_id,
      start_monotonic,
      started_date_time: crate::tracing::now_iso8601(),
      method: method.to_string(),
      url: url.to_string(),
      request_headers,
      request_body_size,
    })
  }

  fn current_recorder(&self) -> Option<Arc<TraceRecorder>> {
    self
      .inner
      .recorder
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone()
  }

  fn network_slice_from(&self, recorder: &TraceRecorder) -> (Vec<serde_json::Value>, usize) {
    let start = usize::try_from(recorder.network_start_len.load(Ordering::SeqCst)).unwrap_or(0);
    let entries = self
      .inner
      .network_entries
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let total = entries.len();
    let slice = entries.iter().skip(start).cloned().collect();
    (slice, total)
  }

  fn push_network_entry(&self, entry: serde_json::Value) {
    self
      .inner
      .network_entries
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .push(entry);
  }
}

impl PendingHttpTrace {
  /// Record a completed HTTP response (even if `failOnStatusCode` turns it into an error).
  pub(crate) fn finish_response(self, response: &HttpResponse, error: Option<String>) {
    let end_monotonic = self.recorder.monotonic_ms();
    let duration_ms = (end_monotonic - self.start_monotonic).max(0.0);

    let req_headers: Vec<serde_json::Value> = self
      .request_headers
      .iter()
      .map(|(name, value)| serde_json::json!({ "name": name, "value": value }))
      .collect();
    let resp_headers_pairs = response.headers();
    let resp_headers: Vec<serde_json::Value> = resp_headers_pairs
      .iter()
      .map(|(name, value)| serde_json::json!({ "name": name, "value": value }))
      .collect();
    let mime_type = resp_headers_pairs
      .iter()
      .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
      .map_or("application/octet-stream", |(_, v)| v.as_str());
    let redirect_url = resp_headers_pairs
      .iter()
      .find(|(name, _)| name.eq_ignore_ascii_case("location"))
      .map_or("", |(_, v)| v.as_str());

    let query_string: Vec<serde_json::Value> = reqwest::Url::parse(&self.url).ok().map_or_default(|parsed| {
      parsed
        .query_pairs()
        .map(|(name, value)| serde_json::json!({ "name": name, "value": value }))
        .collect()
    });

    let body = response.body().unwrap_or(&[]);
    let body_size = i64::try_from(body.len()).unwrap_or(i64::MAX);
    let mut content = serde_json::json!({
      "size": body_size,
      "mimeType": mime_type,
    });
    if !body.is_empty() {
      let ext = mime_extension(mime_type);
      let resource_name = format!("{}.{ext}", crate::tracing::sha1_hex(body));
      self.recorder.push_resource(&TraceResource {
        name: resource_name.clone(),
        bytes: body.to_vec(),
      });
      content["_sha1"] = serde_json::json!(resource_name);
    }

    let entry = serde_json::json!({
      "startedDateTime": self.started_date_time,
      "time": duration_ms,
      "_monotonicTime": self.start_monotonic,
      "request": {
        "method": self.method,
        "url": self.url,
        "httpVersion": "HTTP/1.1",
        "cookies": [],
        "headers": req_headers,
        "queryString": query_string,
        "headersSize": -1,
        "bodySize": self.request_body_size,
      },
      "response": {
        "status": response.status(),
        "statusText": response.status_text(),
        "httpVersion": "HTTP/1.1",
        "cookies": [],
        "headers": resp_headers,
        "content": content,
        "redirectURL": redirect_url,
        "headersSize": -1,
        "bodySize": body_size,
      },
      "cache": {},
      "timings": {
        "send": 0,
        "wait": duration_ms,
        "receive": 0,
      },
    });
    self.state.push_network_entry(entry);

    self.recorder.push_event(&TraceEvent::After(AfterActionEvent {
      call_id: self.call_id,
      end_time: end_monotonic,
      error: error.map(|message| ActionErrorInfo {
        name: "Error".to_string(),
        message,
      }),
      after_snapshot: None,
      attachments: Vec::new(),
    }));
  }

  /// Record a failed HTTP request that produced no response.
  pub(crate) fn finish_error(self, error: &str) {
    let end_monotonic = self.recorder.monotonic_ms();
    let duration_ms = (end_monotonic - self.start_monotonic).max(0.0);
    let req_headers: Vec<serde_json::Value> = self
      .request_headers
      .iter()
      .map(|(name, value)| serde_json::json!({ "name": name, "value": value }))
      .collect();
    let entry = serde_json::json!({
      "startedDateTime": self.started_date_time,
      "time": duration_ms,
      "_monotonicTime": self.start_monotonic,
      "_failureText": error,
      "request": {
        "method": self.method,
        "url": self.url,
        "httpVersion": "HTTP/1.1",
        "cookies": [],
        "headers": req_headers,
        "queryString": [],
        "headersSize": -1,
        "bodySize": self.request_body_size,
      },
      "response": {
        "status": -1,
        "statusText": "",
        "httpVersion": "HTTP/1.1",
        "cookies": [],
        "headers": [],
        "content": { "size": 0, "mimeType": "x-unknown" },
        "redirectURL": "",
        "headersSize": -1,
        "bodySize": -1,
      },
      "cache": {},
      "timings": {
        "send": -1,
        "wait": -1,
        "receive": -1,
      },
    });
    self.state.push_network_entry(entry);

    self.recorder.push_event(&TraceEvent::After(AfterActionEvent {
      call_id: self.call_id,
      end_time: end_monotonic,
      error: Some(ActionErrorInfo {
        name: "Error".to_string(),
        message: error.to_string(),
      }),
      after_snapshot: None,
      attachments: Vec::new(),
    }));
  }
}

fn mime_extension(content_type: &str) -> &'static str {
  let media = content_type
    .split(';')
    .next()
    .map_or("", str::trim)
    .to_ascii_lowercase();
  match media.as_str() {
    "application/json" | "text/json" => "json",
    "text/html" => "html",
    "text/plain" => "txt",
    "text/css" => "css",
    "application/javascript" | "text/javascript" => "js",
    "application/xml" | "text/xml" => "xml",
    "image/png" => "png",
    "image/jpeg" => "jpeg",
    "image/webp" => "webp",
    _ => "dat",
  }
}

async fn export_blocking(recorder: Arc<TraceRecorder>, path: PathBuf, network: Vec<serde_json::Value>) -> Result<()> {
  tokio::task::spawn_blocking(move || recorder.export(&path, &network))
    .await
    .map_err(|e| FerriError::backend(format!("trace export task: {e}")))?
}
