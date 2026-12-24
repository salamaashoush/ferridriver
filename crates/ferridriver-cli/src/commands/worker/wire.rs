//! What goes over the wire: frames, commands, their arguments and replies.

use std::path::PathBuf;

use ferridriver::options::{
  BrowserContextOptions, BrowserKind, MediaOverride, ProxyConfig, StorageStateInput, ViewportOption,
};
use ferridriver::pool::{BrowserSlotStats, LaunchFingerprint};
use ferridriver_config::FerridriverConfig;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncWrite, AsyncWriteExt as _};

/// Maximum wire frame size (64 MiB), matching `ferridriver-session`'s NUL-delimited framing.
pub(crate) const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// Wire protocol version reported by `worker.ping`.
pub(crate) const WORKER_PROTOCOL_VERSION: u32 = 1;

pub(crate) const VERB_AUTH: &str = "worker.auth";
pub(crate) const VERB_PING: &str = "worker.ping";
pub(crate) const VERB_STATS: &str = "worker.stats";
pub(crate) const VERB_RUN_SCRIPT: &str = "worker.run_script";
pub(crate) const VERB_RUN_TEST: &str = "worker.run_test";
pub(crate) const VERB_FINISH_SUITE: &str = "worker.finish_suite";
pub(crate) const VERB_AUDIT: &str = "worker.audit";
pub(crate) const VERB_HEAP_CHECK: &str = "worker.heap_check";
pub(crate) const VERB_RECYCLE: &str = "worker.recycle";
pub(crate) const VERB_SHUTDOWN: &str = "worker.shutdown";

/// Single request frame sent by a client to `ferridriver worker`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerCommand {
  pub id: u64,
  pub verb: String,
  #[serde(default)]
  pub args: serde_json::Value,
}

/// Frame emitted by `ferridriver worker` back to the client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum WorkerFrame {
  Event(WorkerEvent),
  Response(WorkerResponse),
}

/// Streaming progress/output event correlated with a [`WorkerCommand::id`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerEvent {
  pub id: u64,
  #[serde(flatten)]
  pub payload: WorkerEventPayload,
}

/// Event payloads emitted while a job runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(crate) enum WorkerEventPayload {
  Console {
    level: String,
    message: String,
    ts_ms: u64,
  },
  Action {
    phase: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
}

/// Terminal reply for a [`WorkerCommand`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerResponse {
  pub id: u64,
  pub ok: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub result: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<WorkerError>,
}

impl WorkerResponse {
  #[must_use]
  pub(super) fn ok(id: u64, result: serde_json::Value) -> Self {
    Self {
      id,
      ok: true,
      result: Some(result),
      error: None,
    }
  }

  #[must_use]
  pub(super) fn err(id: u64, code: WorkerErrorCode, message: impl Into<String>) -> Self {
    Self {
      id,
      ok: false,
      result: None,
      error: Some(WorkerError {
        code,
        message: message.into(),
      }),
    }
  }
}

/// Structured error returned on a failed [`WorkerResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerError {
  pub code: WorkerErrorCode,
  pub message: String,
}

/// Machine-readable error categories for `ferridriver worker`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkerErrorCode {
  Unauthorized,
  UnknownVerb,
  InvalidArgs,
  Draining,
  BrowserUnavailable,
  CompileError,
  ExecutionError,
  Internal,
}

/// Payload returned by `worker.ping`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PingPayload {
  pub(super) ok: bool,
  pub(super) version: String,
  pub(super) pid: u32,
  pub(super) protocol: u32,
}

/// Payload returned by `worker.stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StatsPayload {
  pub(super) browsers: Vec<BrowserSlotStats>,
  pub(super) total_runs: u64,
  pub(super) cache_hits: u64,
  pub(super) cache_misses: u64,
  pub(super) cache_evictions: u64,
  pub(super) cache_entries: usize,
  pub(super) cache_bytes: usize,
  pub(super) uptime_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct AuthArgs {
  pub(super) token: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct RecycleArgs {
  #[serde(default, alias = "idleOnly")]
  pub(super) idle_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct WireProxyConfig {
  server: String,
  #[serde(default)]
  bypass: Option<String>,
  #[serde(default)]
  username: Option<String>,
  #[serde(default)]
  password: Option<String>,
}

impl WireProxyConfig {
  fn into_core(self) -> anyhow::Result<ProxyConfig> {
    let proxy = ProxyConfig {
      server: self.server,
      bypass: self.bypass,
      username: self.username,
      password: self.password,
    };
    proxy.validate()?;
    Ok(proxy)
  }
}

#[derive(Debug, Clone, Deserialize)]
struct WireViewport {
  width: i64,
  height: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct WireContextOptions {
  #[serde(default)]
  viewport: Option<WireViewport>,
  #[serde(default, alias = "noViewport")]
  no_viewport: bool,
  #[serde(default, alias = "userAgent")]
  user_agent: Option<String>,
  #[serde(default)]
  locale: Option<String>,
  #[serde(default, alias = "timezoneId")]
  timezone_id: Option<String>,
  #[serde(default, alias = "baseUrl", alias = "baseURL")]
  base_url: Option<String>,
  #[serde(default, alias = "extraHttpHeaders", alias = "extraHTTPHeaders")]
  extra_http_headers: Option<FxHashMap<String, String>>,
  #[serde(default, alias = "ignoreHttpsErrors", alias = "ignoreHTTPSErrors")]
  ignore_https_errors: Option<bool>,
  #[serde(default, alias = "bypassCsp", alias = "bypassCSP")]
  bypass_csp: Option<bool>,
  #[serde(default, alias = "deviceScaleFactor")]
  device_scale_factor: Option<f64>,
  #[serde(default, alias = "isMobile")]
  is_mobile: Option<bool>,
  #[serde(default, alias = "hasTouch")]
  has_touch: Option<bool>,
  #[serde(default, alias = "javaScriptEnabled")]
  java_script_enabled: Option<bool>,
  #[serde(default)]
  offline: Option<bool>,
  #[serde(default)]
  permissions: Option<Vec<String>>,
  #[serde(default)]
  proxy: Option<WireProxyConfig>,
  #[serde(default, alias = "storageState")]
  storage_state: Option<serde_json::Value>,
  #[serde(default, alias = "caCerts")]
  ca_certs: Vec<String>,
  #[serde(default, alias = "colorScheme")]
  color_scheme: Option<String>,
}

impl WireContextOptions {
  fn into_core(self) -> anyhow::Result<BrowserContextOptions> {
    let viewport = if self.no_viewport {
      ViewportOption::Null
    } else if let Some(vp) = self.viewport {
      ViewportOption::Size {
        width: vp.width,
        height: vp.height,
      }
    } else {
      ViewportOption::Default
    };
    let proxy = self.proxy.map(WireProxyConfig::into_core).transpose()?;
    let storage_state = self.storage_state.map(|val| match val {
      serde_json::Value::String(path) => StorageStateInput::Path(PathBuf::from(path)),
      other => StorageStateInput::Inline(other),
    });
    let color_scheme = match self.color_scheme.as_deref() {
      None => MediaOverride::Unchanged,
      Some("null") => MediaOverride::Disabled,
      Some(value) => MediaOverride::Set(value.to_string()),
    };
    Ok(BrowserContextOptions {
      viewport,
      user_agent: self.user_agent,
      locale: self.locale,
      timezone_id: self.timezone_id,
      base_url: self.base_url,
      extra_http_headers: self.extra_http_headers,
      ignore_https_errors: self.ignore_https_errors,
      bypass_csp: self.bypass_csp,
      device_scale_factor: self.device_scale_factor,
      is_mobile: self.is_mobile,
      has_touch: self.has_touch,
      java_script_enabled: self.java_script_enabled,
      offline: self.offline,
      permissions: self.permissions,
      proxy,
      storage_state,
      ca_certs: self.ca_certs,
      color_scheme,
      ..BrowserContextOptions::default()
    })
  }
}

/// The browser a job wants and the context it runs in.
#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct JobLaunch {
  #[serde(default)]
  browser: Option<BrowserKind>,
  #[serde(default)]
  headless: Option<bool>,
  #[serde(default, alias = "executablePath")]
  executable_path: Option<PathBuf>,
  #[serde(default, alias = "extraArgs")]
  extra_args: Vec<String>,
  #[serde(default, alias = "caCerts")]
  ca_certs: Vec<String>,
  #[serde(default)]
  proxy: Option<WireProxyConfig>,
  #[serde(default, alias = "contextOptions")]
  context_options: Option<WireContextOptions>,
}

impl JobLaunch {
  /// The browser to take from the pool and the options of the context to open in it.
  pub(super) fn resolve(
    self,
    config: &FerridriverConfig,
  ) -> anyhow::Result<(LaunchFingerprint, BrowserContextOptions)> {
    let (configured_browser, _) = config.mcp.browser_choices();
    let browser_kind = self.browser.or(configured_browser).unwrap_or(BrowserKind::Chromium);
    let is_headless = self.headless.unwrap_or_else(|| config.mcp.headless());

    let mut ctx_opts = match self.context_options {
      Some(opts) => opts.into_core()?,
      None => BrowserContextOptions::default(),
    };

    let mut combined_ca = self.ca_certs;
    combined_ca.extend(ctx_opts.ca_certs.iter().cloned());

    let job_proxy = self.proxy.map(WireProxyConfig::into_core).transpose()?;
    let effective_proxy = job_proxy.or_else(|| ctx_opts.proxy.clone());

    // Chromium accepts per-context proxies via Target.createBrowserContext, so
    // keep the warm browser proxy-free to share across different proxy targets.
    // Other engines require a browser-level proxy launch flag.
    let launch_proxy = match (browser_kind, effective_proxy) {
      (BrowserKind::Chromium, Some(p)) => {
        ctx_opts.proxy = Some(p);
        None
      },
      (_, Some(p)) => {
        ctx_opts.proxy = Some(p.clone());
        Some(p)
      },
      (_, None) => None,
    };

    let mut fp = LaunchFingerprint {
      browser: browser_kind,
      headless: is_headless,
      proxy: launch_proxy,
      extra_args: self.extra_args,
      ca_spki_list: Vec::new(),
      executable_path: self.executable_path,
    };
    if !combined_ca.is_empty() {
      fp = fp.with_ca_certs(&combined_ca)?;
    }
    Ok((fp, ctx_opts))
  }
}

/// Read one NUL-terminated frame into a buffer, rejecting payloads over
/// [`MAX_FRAME_BYTES`]. Returns `Ok(None)` on clean EOF at a frame boundary.
pub(crate) async fn read_frame<R: AsyncBufRead + Unpin>(reader: &mut R) -> std::io::Result<Option<Vec<u8>>> {
  let mut buf = Vec::new();
  loop {
    let available = reader.fill_buf().await?;
    if available.is_empty() {
      if buf.is_empty() {
        return Ok(None);
      }
      return Err(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "unexpected EOF before NUL frame terminator",
      ));
    }
    if let Some(pos) = available.iter().position(|&b| b == 0) {
      if buf.len().saturating_add(pos) > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(
          std::io::ErrorKind::InvalidData,
          format!("wire frame exceeds maximum size of {MAX_FRAME_BYTES} bytes"),
        ));
      }
      buf.extend_from_slice(&available[..pos]);
      reader.consume(pos + 1);
      return Ok(Some(buf));
    }
    let chunk_len = available.len();
    if buf.len().saturating_add(chunk_len) > MAX_FRAME_BYTES {
      return Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("wire frame exceeds maximum size of {MAX_FRAME_BYTES} bytes"),
      ));
    }
    buf.extend_from_slice(available);
    reader.consume(chunk_len);
  }
}

/// Serialize `frame` as UTF-8 JSON terminated by a single NUL byte and flush.
pub(crate) async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, frame: &WorkerFrame) -> std::io::Result<()> {
  let mut bytes = serde_json::to_vec(frame).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
  if bytes.len() > MAX_FRAME_BYTES {
    return Err(std::io::Error::new(
      std::io::ErrorKind::InvalidData,
      format!(
        "outgoing frame size {} exceeds maximum of {MAX_FRAME_BYTES} bytes",
        bytes.len()
      ),
    ));
  }
  bytes.push(0);
  writer.write_all(&bytes).await?;
  writer.flush().await
}
