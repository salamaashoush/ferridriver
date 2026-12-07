//! `ferridriver worker` — long-lived daemon with a warm browser pool and
//! content-addressed `QuickJS` bytecode cache over NUL-delimited JSON.
//!
//! Every request is a UTF-8 JSON [`WorkerCommand`] terminated by a single NUL
//! (`\x00`) byte. While a command runs, the worker emits zero or more
//! [`WorkerFrame::Event`] frames (console output, browser actions) followed by
//! exactly one [`WorkerFrame::Response`] echoing the originating command `id`.
//!
//! In `--stdio` mode, stdout carries protocol frames exclusively via
//! [`tokio::io::stdout`]; diagnostics go to stderr / tracing.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ferridriver::audit::{AuditCategorySelection, AuditOptions, preset_device_scale_factor, preset_viewport};
use ferridriver::ferridriver_audits::AuditBudget;
use ferridriver::ferridriver_perf::ScoringPreset;
use ferridriver::heap::LeakOptions;
use ferridriver::options::{
  BrowserContextOptions, BrowserKind, MediaOverride, ProxyConfig, StorageStateInput, ViewportOption,
};
use ferridriver::pool::{BrowserPoolConfig, BrowserSlotStats, LaunchFingerprint, WarmBrowserPool};
use ferridriver::response::Secrets;
use ferridriver::trace::{ActionInfo, ActionObserver};
use ferridriver_config::FerridriverConfig;
use ferridriver_script::{
  BytecodeCacheConfig, ConsoleEntry, ConsoleSink, Outcome, ScriptBytecodeCache, ScriptCacheKey, default_runtime_tag,
  is_typescript_path, source_is_es_module,
};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc};

use crate::cli;

/// Maximum wire frame size (64 MiB), matching `ferridriver-session`'s NUL-delimited framing.
pub(crate) const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// Wire protocol version reported by `worker.ping`.
pub(crate) const WORKER_PROTOCOL_VERSION: u32 = 1;

pub(crate) const VERB_AUTH: &str = "worker.auth";
pub(crate) const VERB_PING: &str = "worker.ping";
pub(crate) const VERB_STATS: &str = "worker.stats";
pub(crate) const VERB_RUN_SCRIPT: &str = "worker.run_script";
pub(crate) const VERB_AUDIT: &str = "worker.audit";
pub(crate) const VERB_HEAP_CHECK: &str = "worker.heap_check";
pub(crate) const VERB_RECYCLE: &str = "worker.recycle";
pub(crate) const VERB_SHUTDOWN: &str = "worker.shutdown";

const DEFAULT_HEAP_TOP_CLASSES: usize = 15;
const EVENT_CHANNEL_CAPACITY: usize = 256;

// ── Wire protocol types ─────────────────────────────────────────────────────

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
  fn ok(id: u64, result: serde_json::Value) -> Self {
    Self {
      id,
      ok: true,
      result: Some(result),
      error: None,
    }
  }

  #[must_use]
  fn err(id: u64, code: WorkerErrorCode, message: impl Into<String>) -> Self {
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
struct PingPayload {
  ok: bool,
  version: String,
  pid: u32,
  protocol: u32,
}

/// Payload returned by `worker.stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StatsPayload {
  browsers: Vec<BrowserSlotStats>,
  total_runs: u64,
  cache_hits: u64,
  cache_misses: u64,
  cache_evictions: u64,
  cache_entries: usize,
  cache_bytes: usize,
  uptime_ms: u64,
}

// ── Verb argument schemas ───────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
struct AuthArgs {
  token: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RecycleArgs {
  #[serde(default, alias = "idleOnly")]
  idle_only: bool,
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

const fn default_true() -> bool {
  true
}

const fn default_iterations() -> usize {
  1
}

#[derive(Debug, Clone, Deserialize)]
struct RunScriptJobArgs {
  #[serde(default)]
  code: Option<String>,
  #[serde(default, alias = "scriptPath")]
  script_path: Option<PathBuf>,
  #[serde(default, alias = "isTypeScript")]
  is_typescript: bool,
  #[serde(default)]
  args: Vec<serde_json::Value>,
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
  #[serde(default)]
  secrets: BTreeMap<String, String>,
  #[serde(default)]
  env: BTreeMap<String, String>,
  #[serde(default, alias = "timeoutMs")]
  timeout_ms: Option<u64>,
  #[serde(default, alias = "workDir")]
  work_dir: Option<PathBuf>,
  #[serde(default = "default_true", alias = "openPage")]
  open_page: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct AuditJobArgs {
  url: String,
  #[serde(default)]
  preset: ScoringPreset,
  #[serde(default)]
  categories: Vec<AuditCategorySelection>,
  #[serde(default, alias = "includeCoverage")]
  include_coverage: bool,
  #[serde(default, alias = "includeSelectorStats")]
  include_selector_stats: bool,
  #[serde(default)]
  budget: Option<AuditBudget>,
  #[serde(default, alias = "saveTracePath")]
  save_trace_path: Option<PathBuf>,
  #[serde(default = "default_true", alias = "emulateViewport")]
  emulate_viewport: bool,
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
  #[serde(default, alias = "timeoutMs")]
  timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct HeapCheckJobArgs {
  url: String,
  #[serde(default, alias = "setupScript")]
  setup_script: Option<String>,
  #[serde(alias = "actionScript")]
  action_script: String,
  #[serde(default = "default_iterations")]
  iterations: usize,
  #[serde(default, alias = "topClasses")]
  top_classes: Option<usize>,
  #[serde(default, alias = "minDeltaBytes")]
  min_delta_bytes: Option<i64>,
  #[serde(default, alias = "maxRetainingPaths")]
  max_retaining_paths: Option<usize>,
  #[serde(default, alias = "maxPathDepth")]
  max_path_depth: Option<usize>,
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
  #[serde(default)]
  secrets: BTreeMap<String, String>,
  #[serde(default)]
  env: BTreeMap<String, String>,
  #[serde(default, alias = "timeoutMs")]
  timeout_ms: Option<u64>,
}

// ── Worker runtime state ────────────────────────────────────────────────────

struct WorkerState {
  config: FerridriverConfig,
  pool: WarmBrowserPool,
  bytecode_cache: ScriptBytecodeCache,
  runtime_tag: String,
  started_at: Instant,
  draining: AtomicBool,
  in_flight: AtomicUsize,
  drained: Notify,
  shutdown: Notify,
}

impl WorkerState {
  fn new(config: FerridriverConfig, pool_config: BrowserPoolConfig) -> Arc<Self> {
    Arc::new(Self {
      config,
      pool: WarmBrowserPool::new(pool_config),
      bytecode_cache: ScriptBytecodeCache::new(BytecodeCacheConfig::default()),
      runtime_tag: default_runtime_tag(),
      started_at: Instant::now(),
      draining: AtomicBool::new(false),
      in_flight: AtomicUsize::new(0),
      drained: Notify::new(),
      shutdown: Notify::new(),
    })
  }

  fn uptime_ms(&self) -> u64 {
    u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
  }

  fn is_draining(&self) -> bool {
    self.draining.load(Ordering::Acquire)
  }

  fn begin_shutdown(&self) {
    self.draining.store(true, Ordering::Release);
    self.shutdown.notify_waiters();
  }

  async fn wait_for_drain(&self) {
    loop {
      let notified = self.drained.notified();
      if self.in_flight.load(Ordering::Acquire) == 0 {
        return;
      }
      notified.await;
    }
  }

  fn stats_payload(&self) -> StatsPayload {
    let pool_stats = self.pool.stats();
    let cache_stats = self.bytecode_cache.stats();
    StatsPayload {
      browsers: pool_stats.browsers,
      total_runs: pool_stats.total_runs,
      cache_hits: cache_stats.hits,
      cache_misses: cache_stats.misses,
      cache_evictions: cache_stats.evictions,
      cache_entries: cache_stats.entries,
      cache_bytes: cache_stats.bytes,
      uptime_ms: self.uptime_ms(),
    }
  }
}

struct InFlightGuard {
  state: Arc<WorkerState>,
}

impl InFlightGuard {
  fn acquire(state: &Arc<WorkerState>) -> Self {
    state.in_flight.fetch_add(1, Ordering::AcqRel);
    Self {
      state: Arc::clone(state),
    }
  }
}

impl Drop for InFlightGuard {
  fn drop(&mut self) {
    if self.state.in_flight.fetch_sub(1, Ordering::AcqRel) == 1 {
      self.state.drained.notify_waiters();
    }
  }
}

// ── Streaming console & action observers ────────────────────────────────────

#[derive(Debug)]
struct WorkerConsoleSink {
  job_id: u64,
  tx: mpsc::Sender<WorkerFrame>,
  secrets: Secrets,
}

impl ConsoleSink for WorkerConsoleSink {
  fn emit(&self, entry: &ConsoleEntry) {
    let level = serde_json::to_value(entry.level)
      .ok()
      .and_then(|v| v.as_str().map(str::to_string))
      .unwrap_or_else(|| "log".to_string());
    let message = self.secrets.redact(&entry.message).into_owned();
    let _ = self.tx.try_send(WorkerFrame::Event(WorkerEvent {
      id: self.job_id,
      payload: WorkerEventPayload::Console {
        level,
        message,
        ts_ms: entry.ts_ms,
      },
    }));
  }
}

#[derive(Debug)]
struct WorkerActionObserver {
  job_id: u64,
  tx: mpsc::Sender<WorkerFrame>,
  secrets: Secrets,
}

impl ActionObserver for WorkerActionObserver {
  fn action_begin(&self, action: &ActionInfo) {
    let title = self.secrets.redact(&action.title).into_owned();
    let _ = self.tx.try_send(WorkerFrame::Event(WorkerEvent {
      id: self.job_id,
      payload: WorkerEventPayload::Action {
        phase: "begin".to_string(),
        title,
        duration_ms: None,
        error: None,
      },
    }));
  }

  fn action_end(&self, action: &ActionInfo, elapsed: Duration, error: Option<&str>) {
    let title = self.secrets.redact(&action.title).into_owned();
    let duration_ms = Some(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
    let error = error.map(|e| self.secrets.redact(e).into_owned());
    let _ = self.tx.try_send(WorkerFrame::Event(WorkerEvent {
      id: self.job_id,
      payload: WorkerEventPayload::Action {
        phase: "end".to_string(),
        title,
        duration_ms,
        error,
      },
    }));
  }

  fn action_log(&self, action: &ActionInfo, message: &str) {
    let title = self
      .secrets
      .redact(&format!("{}: {message}", action.title))
      .into_owned();
    let _ = self.tx.try_send(WorkerFrame::Event(WorkerEvent {
      id: self.job_id,
      payload: WorkerEventPayload::Action {
        phase: "log".to_string(),
        title,
        duration_ms: None,
        error: None,
      },
    }));
  }
}

// ── NUL-delimited framing ───────────────────────────────────────────────────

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

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
  if a.len() != b.len() {
    return false;
  }
  let mut diff = 0u8;
  for (&x, &y) in a.iter().zip(b.iter()) {
    diff |= x ^ y;
  }
  diff == 0
}

// ── Command dispatch ────────────────────────────────────────────────────────

async fn dispatch_command(
  state: Arc<WorkerState>,
  cmd: WorkerCommand,
  tx: mpsc::Sender<WorkerFrame>,
) -> WorkerResponse {
  match cmd.verb.as_str() {
    VERB_PING => {
      let payload = PingPayload {
        ok: true,
        version: crate::build_info::VERSION.to_string(),
        pid: std::process::id(),
        protocol: WORKER_PROTOCOL_VERSION,
      };
      match serde_json::to_value(payload) {
        Ok(value) => WorkerResponse::ok(cmd.id, value),
        Err(err) => WorkerResponse::err(cmd.id, WorkerErrorCode::Internal, err.to_string()),
      }
    },
    VERB_STATS => match serde_json::to_value(state.stats_payload()) {
      Ok(value) => WorkerResponse::ok(cmd.id, value),
      Err(err) => WorkerResponse::err(cmd.id, WorkerErrorCode::Internal, err.to_string()),
    },
    VERB_RECYCLE => {
      let parsed: RecycleArgs = if cmd.args.is_null() {
        RecycleArgs::default()
      } else {
        match serde_json::from_value(cmd.args) {
          Ok(args) => args,
          Err(err) => return WorkerResponse::err(cmd.id, WorkerErrorCode::InvalidArgs, err.to_string()),
        }
      };
      let recycled = if parsed.idle_only {
        state.pool.recycle_idle().await
      } else {
        state.pool.recycle_all().await
      };
      WorkerResponse::ok(cmd.id, serde_json::json!({ "recycled": recycled }))
    },
    VERB_SHUTDOWN => {
      state.begin_shutdown();
      state.wait_for_drain().await;
      if let Err(err) = state.pool.shutdown().await {
        tracing::warn!(target: "ferridriver::worker", error = %err, "pool shutdown reported error");
      }
      WorkerResponse::ok(cmd.id, serde_json::json!({ "ok": true }))
    },
    VERB_RUN_SCRIPT => {
      if state.is_draining() {
        return WorkerResponse::err(cmd.id, WorkerErrorCode::Draining, "worker is draining");
      }
      let _guard = InFlightGuard::acquire(&state);
      Box::pin(handle_run_script(state, cmd.id, cmd.args, tx)).await
    },
    VERB_AUDIT => {
      if state.is_draining() {
        return WorkerResponse::err(cmd.id, WorkerErrorCode::Draining, "worker is draining");
      }
      let _guard = InFlightGuard::acquire(&state);
      Box::pin(handle_audit(state, cmd.id, cmd.args)).await
    },
    VERB_HEAP_CHECK => {
      if state.is_draining() {
        return WorkerResponse::err(cmd.id, WorkerErrorCode::Draining, "worker is draining");
      }
      let _guard = InFlightGuard::acquire(&state);
      Box::pin(handle_heap_check(state, cmd.id, cmd.args, tx)).await
    },
    other => WorkerResponse::err(cmd.id, WorkerErrorCode::UnknownVerb, format!("unknown verb {other:?}")),
  }
}

fn build_fingerprint_and_context(
  browser: Option<BrowserKind>,
  headless: Option<bool>,
  executable_path: Option<PathBuf>,
  extra_args: Vec<String>,
  ca_certs: Vec<String>,
  proxy: Option<WireProxyConfig>,
  context_options: Option<WireContextOptions>,
  config: &FerridriverConfig,
) -> anyhow::Result<(LaunchFingerprint, BrowserContextOptions)> {
  let (configured_browser, _) = config.mcp.browser_choices();
  let browser_kind = browser.or(configured_browser).unwrap_or(BrowserKind::Chromium);
  let is_headless = headless.unwrap_or_else(|| config.mcp.headless());

  let mut ctx_opts = match context_options {
    Some(opts) => opts.into_core()?,
    None => BrowserContextOptions::default(),
  };

  let mut combined_ca = ca_certs;
  combined_ca.extend(ctx_opts.ca_certs.iter().cloned());

  let job_proxy = proxy.map(WireProxyConfig::into_core).transpose()?;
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
    extra_args,
    ca_spki_list: Vec::new(),
    executable_path,
  };
  if !combined_ca.is_empty() {
    fp = fp.with_ca_certs(&combined_ca)?;
  }
  Ok((fp, ctx_opts))
}

async fn handle_run_script(
  state: Arc<WorkerState>,
  job_id: u64,
  raw_args: serde_json::Value,
  tx: mpsc::Sender<WorkerFrame>,
) -> WorkerResponse {
  let job: RunScriptJobArgs = match serde_json::from_value(raw_args) {
    Ok(args) => args,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  let (source, script_path) = match (job.code, job.script_path) {
    (Some(code), path) => (code, path),
    (None, Some(path)) => match tokio::fs::read_to_string(&path).await {
      Ok(code) => (code, Some(path)),
      Err(err) => {
        return WorkerResponse::err(
          job_id,
          WorkerErrorCode::InvalidArgs,
          format!("failed to read script {}: {err}", path.display()),
        );
      },
    },
    (None, None) => {
      return WorkerResponse::err(
        job_id,
        WorkerErrorCode::InvalidArgs,
        "worker.run_script requires either `code` or `scriptPath`",
      );
    },
  };

  let (fingerprint, ctx_opts) = match build_fingerprint_and_context(
    job.browser,
    job.headless,
    job.executable_path,
    job.extra_args,
    job.ca_certs,
    job.proxy,
    job.context_options,
    &state.config,
  ) {
    Ok(pair) => pair,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  let lease = match state.pool.acquire_context(fingerprint, ctx_opts).await {
    Ok(lease) => lease,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::BrowserUnavailable, err.to_string()),
  };

  let secrets = Secrets::new(job.secrets);
  let context = lease.context().clone();
  let composite = context.composite();
  let observer = Arc::new(WorkerActionObserver {
    job_id,
    tx: tx.clone(),
    secrets: secrets.clone(),
  });
  let _observer_guard = ferridriver::trace::observe_session_actions(&composite, observer);

  let run_result = Box::pin(execute_script_in_context(
    &state,
    &context,
    job_id,
    &source,
    script_path.as_deref(),
    job.is_typescript,
    &job.args,
    job.env,
    job.timeout_ms,
    job.work_dir.as_deref(),
    job.open_page,
    &secrets,
    tx,
  ))
  .await;

  if let Err(close_err) = lease.release().await {
    tracing::warn!(
      target: "ferridriver::worker",
      job_id,
      error = %close_err,
      "error releasing pooled browser context"
    );
  }

  match run_result {
    Ok(script_result) => {
      let mut value = match serde_json::to_value(&script_result) {
        Ok(val) => val,
        Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::Internal, err.to_string()),
      };
      secrets.redact_json(&mut value);
      match &script_result.outcome {
        Outcome::Ok { .. } => WorkerResponse::ok(job_id, value),
        Outcome::Error { error } => WorkerResponse {
          id: job_id,
          ok: false,
          result: Some(value),
          error: Some(WorkerError {
            code: WorkerErrorCode::ExecutionError,
            message: secrets.redact(&error.message).into_owned(),
          }),
        },
      }
    },
    Err((code, msg)) => WorkerResponse::err(job_id, code, secrets.redact(&msg).into_owned()),
  }
}

#[expect(
  clippy::too_many_arguments,
  reason = "keeps isolated job execution parameters explicit without introducing an extra wrapper struct"
)]
async fn execute_script_in_context(
  state: &WorkerState,
  context: &ferridriver::context::ContextRef,
  job_id: u64,
  source: &str,
  script_path: Option<&Path>,
  is_typescript: bool,
  args: &[serde_json::Value],
  env: BTreeMap<String, String>,
  timeout_ms: Option<u64>,
  work_dir: Option<&Path>,
  open_page: bool,
  secrets: &Secrets,
  tx: mpsc::Sender<WorkerFrame>,
) -> Result<ferridriver_script::ScriptResult, (WorkerErrorCode, String)> {
  let page = if open_page {
    Some(
      context
        .new_page()
        .await
        .map_err(|e| (WorkerErrorCode::BrowserUnavailable, format!("opening page: {e}")))?,
    )
  } else {
    None
  };

  let script_root = work_dir
    .map(Path::to_path_buf)
    .or_else(|| script_path.and_then(|p| p.parent().map(Path::to_path_buf)))
    .or_else(|| std::env::current_dir().ok())
    .unwrap_or_else(|| PathBuf::from("."));

  let caps = ferridriver_script::ScriptCaps {
    allow_env: env.keys().cloned().collect(),
    env: env.clone(),
    ..ferridriver_script::ScriptCaps::default()
  };

  let run_ctx = ferridriver_script::RunContext {
    vars: Arc::new(ferridriver_script::InMemoryVars::new()),
    script_root: script_root.clone(),
    artifacts: None,
    page,
    browser_context: Some(Arc::new(context.clone())),
    request: None,
    browser: None,
    extensions: Vec::new(),
    host: ferridriver_script::ExtensionHost::Script,
    caps,
    session: Some(context.composite()),
  };

  let console_sink = Arc::new(WorkerConsoleSink {
    job_id,
    tx,
    secrets: secrets.clone(),
  });
  let engine_config = ferridriver_script::ScriptEngineConfig {
    console_sink: Some(console_sink),
    secrets: secrets.clone(),
    env: env.into_iter().collect(),
    ..ferridriver_script::ScriptEngineConfig::default()
  };

  let resources = Arc::new(ferridriver_script::SessionResources::default());
  let session = resources
    .create(engine_config, &run_ctx)
    .await
    .map_err(|e| (WorkerErrorCode::Internal, format!("creating script VM: {}", e.message)))?;

  let run_opts = ferridriver_script::RunOptions {
    timeout: timeout_ms.map(Duration::from_millis),
    ..ferridriver_script::RunOptions::default()
  };

  let is_module = is_typescript || script_path.is_some_and(is_typescript_path) || source_is_es_module(source);

  let result = if is_module {
    let salt = format!(
      "module:ts={is_typescript}:path={}",
      script_path.map_or("", |p| p.to_str().unwrap_or(""))
    );
    let cache_key = ScriptCacheKey::compute_with_salt(source.as_bytes(), &state.runtime_tag, salt.as_bytes());
    let bundle = state
      .bytecode_cache
      .get_or_compile_module(cache_key, || async {
        compile_worker_module(source, script_path, is_typescript, &script_root).await
      })
      .await
      .map_err(|e| (WorkerErrorCode::CompileError, e.message))?;
    session.execute_module(&bundle, args, run_opts, &run_ctx).await.result
  } else {
    let cache_key = ScriptCacheKey::compute_with_salt(source.as_bytes(), &state.runtime_tag, b"script");
    let prepared = state
      .bytecode_cache
      .get_or_insert_script(cache_key, || source.to_string());
    session.execute(&prepared, args, run_opts, &run_ctx).await.result
  };

  let _ = resources.close().await;
  Ok(result)
}

async fn compile_worker_module(
  source: &str,
  script_path: Option<&Path>,
  is_typescript: bool,
  script_root: &Path,
) -> Result<ferridriver_script::CompiledBundle, ferridriver_script::ScriptError> {
  if let Some(path) = script_path {
    let cwd = path.parent().unwrap_or(script_root);
    return ferridriver_script::bundle_and_compile(std::slice::from_ref(&path.to_path_buf()), cwd).await;
  }
  let ext = if is_typescript { "ts" } else { "mjs" };
  let dir = tempfile::tempdir_in(script_root)
    .or_else(|_| tempfile::tempdir())
    .map_err(|e| ferridriver_script::ScriptError::internal(format!("tempdir for script bundle: {e}")))?;
  let entry = dir.path().join(format!("worker-script.{ext}"));
  tokio::fs::write(&entry, source)
    .await
    .map_err(|e| ferridriver_script::ScriptError::internal(format!("write temp script: {e}")))?;
  ferridriver_script::bundle_and_compile(std::slice::from_ref(&entry), script_root).await
}

async fn handle_audit(state: Arc<WorkerState>, job_id: u64, raw_args: serde_json::Value) -> WorkerResponse {
  let job: AuditJobArgs = match serde_json::from_value(raw_args) {
    Ok(args) => args,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  let (fingerprint, mut ctx_opts) = match build_fingerprint_and_context(
    job.browser,
    job.headless,
    job.executable_path,
    job.extra_args,
    job.ca_certs,
    job.proxy,
    job.context_options,
    &state.config,
  ) {
    Ok(pair) => pair,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  if job.emulate_viewport && matches!(ctx_opts.viewport, ViewportOption::Default) {
    let (width, height) = preset_viewport(job.preset);
    let is_mobile = matches!(job.preset, ScoringPreset::Mobile);
    ctx_opts.viewport = ViewportOption::Size {
      width: i64::from(width),
      height: i64::from(height),
    };
    ctx_opts
      .device_scale_factor
      .get_or_insert_with(|| preset_device_scale_factor(job.preset));
    ctx_opts.is_mobile.get_or_insert(is_mobile);
    ctx_opts.has_touch.get_or_insert(is_mobile);
  }

  let lease = match state.pool.acquire_context(fingerprint, ctx_opts).await {
    Ok(lease) => lease,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::BrowserUnavailable, err.to_string()),
  };

  let audit_opts = AuditOptions {
    url: Some(job.url),
    preset: job.preset,
    categories: job.categories,
    include_coverage: job.include_coverage,
    include_selector_stats: job.include_selector_stats,
    save_trace_path: job.save_trace_path,
    budget: job.budget,
    emulate_viewport: job.emulate_viewport,
    ..AuditOptions::default()
  };

  let run_fut = async {
    let page = lease.context().new_page().await?;
    page.audit().options(audit_opts).await
  };

  let outcome = match job.timeout_ms {
    Some(ms) => match tokio::time::timeout(Duration::from_millis(ms), run_fut).await {
      Ok(res) => res,
      Err(_) => Err(ferridriver::FerriError::timeout("worker.audit", ms)),
    },
    None => run_fut.await,
  };

  if let Err(close_err) = lease.release().await {
    tracing::warn!(
      target: "ferridriver::worker",
      job_id,
      error = %close_err,
      "error releasing pooled browser context after audit"
    );
  }

  match outcome {
    Ok(report) => match serde_json::to_value(&report) {
      Ok(val) => WorkerResponse::ok(job_id, val),
      Err(err) => WorkerResponse::err(job_id, WorkerErrorCode::Internal, err.to_string()),
    },
    Err(err) => WorkerResponse::err(job_id, WorkerErrorCode::ExecutionError, err.to_string()),
  }
}

async fn handle_heap_check(
  state: Arc<WorkerState>,
  job_id: u64,
  raw_args: serde_json::Value,
  tx: mpsc::Sender<WorkerFrame>,
) -> WorkerResponse {
  let job: HeapCheckJobArgs = match serde_json::from_value(raw_args) {
    Ok(args) => args,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  let (fingerprint, ctx_opts) = match build_fingerprint_and_context(
    job.browser,
    job.headless,
    job.executable_path,
    job.extra_args,
    job.ca_certs,
    job.proxy,
    job.context_options,
    &state.config,
  ) {
    Ok(pair) => pair,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::InvalidArgs, err.to_string()),
  };

  let lease = match state.pool.acquire_context(fingerprint, ctx_opts).await {
    Ok(lease) => lease,
    Err(err) => return WorkerResponse::err(job_id, WorkerErrorCode::BrowserUnavailable, err.to_string()),
  };

  let secrets = Secrets::new(job.secrets);
  let context = lease.context().clone();
  let iterations = job.iterations.max(1);
  let top_classes = job.top_classes.unwrap_or(DEFAULT_HEAP_TOP_CLASSES);
  let mut leak_opts = LeakOptions {
    top_classes,
    ..LeakOptions::default()
  };
  if let Some(min_delta) = job.min_delta_bytes {
    leak_opts.min_delta_bytes = min_delta;
  }
  if let Some(max_paths) = job.max_retaining_paths {
    leak_opts.max_retaining_paths = max_paths;
  }
  if let Some(max_depth) = job.max_path_depth {
    leak_opts.max_path_depth = max_depth;
  }

  let run_fut = Box::pin(execute_heap_check_in_context(
    &context,
    job_id,
    &job.url,
    job.setup_script.as_deref(),
    &job.action_script,
    iterations,
    top_classes,
    &leak_opts,
    job.env,
    job.timeout_ms,
    &secrets,
    tx,
  ));

  let outcome = match job.timeout_ms {
    Some(ms) => match Box::pin(tokio::time::timeout(Duration::from_millis(ms), run_fut)).await {
      Ok(res) => res,
      Err(_) => Err((
        WorkerErrorCode::ExecutionError,
        format!("worker.heap_check timed out after {ms}ms"),
      )),
    },
    None => run_fut.await,
  };

  if let Err(close_err) = lease.release().await {
    tracing::warn!(
      target: "ferridriver::worker",
      job_id,
      error = %close_err,
      "error releasing pooled browser context after heap_check"
    );
  }

  match outcome {
    Ok(payload) => WorkerResponse::ok(job_id, payload),
    Err((code, msg)) => WorkerResponse::err(job_id, code, secrets.redact(&msg).into_owned()),
  }
}

#[expect(
  clippy::too_many_arguments,
  reason = "keeps heap check execution parameters explicit without introducing an extra wrapper struct"
)]
async fn execute_heap_check_in_context(
  context: &ferridriver::context::ContextRef,
  job_id: u64,
  url: &str,
  setup_script: Option<&str>,
  action_script: &str,
  iterations: usize,
  top_classes: usize,
  leak_opts: &LeakOptions,
  env: BTreeMap<String, String>,
  timeout_ms: Option<u64>,
  secrets: &Secrets,
  tx: mpsc::Sender<WorkerFrame>,
) -> Result<serde_json::Value, (WorkerErrorCode, String)> {
  let page = context
    .new_page()
    .await
    .map_err(|e| (WorkerErrorCode::BrowserUnavailable, format!("opening page: {e}")))?;
  page
    .goto(url)
    .await
    .map_err(|e| (WorkerErrorCode::ExecutionError, format!("navigating to {url}: {e}")))?;

  let script_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
  let caps = ferridriver_script::ScriptCaps {
    allow_env: env.keys().cloned().collect(),
    env: env.clone(),
    ..ferridriver_script::ScriptCaps::default()
  };

  let run_ctx = ferridriver_script::RunContext {
    vars: Arc::new(ferridriver_script::InMemoryVars::new()),
    script_root,
    artifacts: None,
    page: Some(Arc::clone(&page)),
    browser_context: Some(Arc::new(context.clone())),
    request: None,
    browser: None,
    extensions: Vec::new(),
    host: ferridriver_script::ExtensionHost::Script,
    caps,
    session: Some(context.composite()),
  };

  let console_sink = Arc::new(WorkerConsoleSink {
    job_id,
    tx,
    secrets: secrets.clone(),
  });
  let engine_config = ferridriver_script::ScriptEngineConfig {
    console_sink: Some(console_sink),
    secrets: secrets.clone(),
    env: env.into_iter().collect(),
    ..ferridriver_script::ScriptEngineConfig::default()
  };

  let resources = Arc::new(ferridriver_script::SessionResources::default());
  let session = resources
    .create(engine_config, &run_ctx)
    .await
    .map_err(|e| (WorkerErrorCode::Internal, format!("creating script VM: {}", e.message)))?;

  let run_opts = ferridriver_script::RunOptions {
    timeout: timeout_ms.map(Duration::from_millis),
    ..ferridriver_script::RunOptions::default()
  };

  if let Some(setup_src) = setup_script {
    let res = session.execute(setup_src, &[], run_opts.clone(), &run_ctx).await.result;
    if let Outcome::Error { error } = res.outcome {
      let _ = resources.close().await;
      return Err((
        WorkerErrorCode::ExecutionError,
        format!("setup script failed: {}", error.message),
      ));
    }
  }

  let baseline = page
    .take_heap_snapshot()
    .await
    .map_err(|e| (WorkerErrorCode::ExecutionError, format!("baseline heap snapshot: {e}")))?
    .into_compact();

  for iter in 0..iterations {
    let res = session
      .execute(action_script, &[serde_json::json!(iter)], run_opts.clone(), &run_ctx)
      .await
      .result;
    if let Outcome::Error { error } = res.outcome {
      let _ = resources.close().await;
      return Err((
        WorkerErrorCode::ExecutionError,
        format!("action script failed on iteration {iter}: {}", error.message),
      ));
    }
  }

  let post = page
    .take_heap_snapshot()
    .await
    .map_err(|e| (WorkerErrorCode::ExecutionError, format!("post heap snapshot: {e}")))?
    .into_compact();

  let _ = resources.close().await;

  let leak_report = post.detect_leaks(&baseline, leak_opts);
  let summary = post.summary_report(top_classes);

  let mut payload = serde_json::json!({
    "iterations": iterations,
    "baselineNodeCount": baseline.node_count(),
    "postNodeCount": post.node_count(),
    "baselineTotalBytes": baseline.total_size(),
    "postTotalBytes": post.total_size(),
    "leakReport": leak_report,
    "summary": summary,
  });
  secrets.redact_json(&mut payload);
  Ok(payload)
}

// ── Connection loop ─────────────────────────────────────────────────────────

async fn serve_stream<R, W>(
  state: Arc<WorkerState>,
  reader: R,
  mut writer: W,
  required_token: Option<Arc<str>>,
) -> anyhow::Result<()>
where
  R: AsyncRead + Unpin + Send + 'static,
  W: AsyncWrite + Unpin + Send + 'static,
{
  let (tx, mut rx) = mpsc::channel::<WorkerFrame>(EVENT_CHANNEL_CAPACITY);
  let writer_task = tokio::spawn(async move {
    while let Some(frame) = rx.recv().await {
      if let Err(err) = write_frame(&mut writer, &frame).await {
        tracing::debug!(target: "ferridriver::worker", error = %err, "worker frame write closed");
        break;
      }
    }
  });

  let mut buf_reader = BufReader::new(reader);
  let mut authenticated = required_token.is_none();
  let mut jobs = Vec::new();

  loop {
    let raw = match read_frame(&mut buf_reader).await {
      Ok(Some(bytes)) => bytes,
      Ok(None) => break,
      Err(err) => {
        let _ = tx
          .send(WorkerFrame::Response(WorkerResponse::err(
            0,
            WorkerErrorCode::InvalidArgs,
            err.to_string(),
          )))
          .await;
        break;
      },
    };

    let cmd: WorkerCommand = match serde_json::from_slice(&raw) {
      Ok(cmd) => cmd,
      Err(err) => {
        let _ = tx
          .send(WorkerFrame::Response(WorkerResponse::err(
            0,
            WorkerErrorCode::InvalidArgs,
            format!("invalid command JSON: {err}"),
          )))
          .await;
        continue;
      },
    };

    if !authenticated {
      let authorized = if cmd.verb == VERB_AUTH {
        serde_json::from_value::<AuthArgs>(cmd.args.clone()).is_ok_and(|auth| {
          required_token
            .as_deref()
            .is_some_and(|expected| constant_time_eq(auth.token.as_bytes(), expected.as_bytes()))
        })
      } else {
        false
      };
      if authorized {
        authenticated = true;
        let _ = tx
          .send(WorkerFrame::Response(WorkerResponse::ok(
            cmd.id,
            serde_json::json!({ "ok": true }),
          )))
          .await;
        continue;
      }
      let _ = tx
        .send(WorkerFrame::Response(WorkerResponse::err(
          cmd.id,
          WorkerErrorCode::Unauthorized,
          "authentication required via worker.auth",
        )))
        .await;
      break;
    }

    let is_shutdown = cmd.verb == VERB_SHUTDOWN;
    let is_control = matches!(cmd.verb.as_str(), VERB_PING | VERB_STATS | VERB_RECYCLE | VERB_SHUTDOWN);

    if is_control {
      let resp = dispatch_command(Arc::clone(&state), cmd, tx.clone()).await;
      let _ = tx.send(WorkerFrame::Response(resp)).await;
      if is_shutdown {
        break;
      }
    } else {
      let job_state = Arc::clone(&state);
      let job_tx = tx.clone();
      jobs.push(tokio::spawn(async move {
        let resp = dispatch_command(job_state, cmd, job_tx.clone()).await;
        let _ = job_tx.send(WorkerFrame::Response(resp)).await;
      }));
    }
  }

  for handle in jobs {
    let _ = handle.await;
  }
  drop(tx);
  let _ = writer_task.await;
  Ok(())
}

// ── Transport entrypoint ────────────────────────────────────────────────────

pub(crate) async fn run(config: FerridriverConfig, args: cli::WorkerArgs) -> anyhow::Result<()> {
  let pool_config = BrowserPoolConfig {
    max_browsers: args.max_browsers.max(1),
    max_runs_per_browser: args.max_runs,
    max_browser_rss_mb: args.max_rss_mb,
    idle_ttl: Duration::from_secs(args.idle_timeout),
    ..BrowserPoolConfig::default()
  };
  let state = WorkerState::new(config, pool_config);

  let reaper = spawn_idle_reaper(Arc::clone(&state), args.idle_timeout);

  let result = if let Some(listen_addr) = args.listen.as_deref() {
    let token = args
      .token
      .or_else(|| std::env::var("FERRIDRIVER_WORKER_TOKEN").ok().filter(|t| !t.is_empty()))
      .map(Arc::<str>::from);
    Box::pin(run_listener(
      Arc::clone(&state),
      listen_addr,
      token,
      args.exit_with_stdin,
    ))
    .await
  } else {
    Box::pin(run_stdio(Arc::clone(&state))).await
  };

  state.begin_shutdown();
  reaper.abort();
  state.wait_for_drain().await;
  if let Err(err) = state.pool.shutdown().await {
    tracing::warn!(target: "ferridriver::worker", error = %err, "worker browser pool shutdown error");
  }
  result
}

fn spawn_idle_reaper(state: Arc<WorkerState>, idle_timeout_secs: u64) -> tokio::task::JoinHandle<()> {
  tokio::spawn(async move {
    if idle_timeout_secs == 0 {
      return;
    }
    let interval_secs = (idle_timeout_secs / 2).clamp(5, 30);
    let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
    ticker.tick().await;
    loop {
      tokio::select! {
        _ = ticker.tick() => {
          let reaped = state.pool.reap_expired().await;
          if reaped > 0 {
            tracing::debug!(target: "ferridriver::worker", reaped, "reaped expired warm browsers");
          }
        }
        () = state.shutdown.notified() => break,
      }
    }
  })
}

async fn run_stdio(state: Arc<WorkerState>) -> anyhow::Result<()> {
  let stdin = tokio::io::stdin();
  let stdout = tokio::io::stdout();
  serve_stream(state, stdin, stdout, None).await
}

async fn run_listener(
  state: Arc<WorkerState>,
  listen_addr: &str,
  token: Option<Arc<str>>,
  exit_with_stdin: bool,
) -> anyhow::Result<()> {
  #[cfg(unix)]
  if let Some(path) = listen_addr.strip_prefix("unix://") {
    return Box::pin(run_unix_listener(state, Path::new(path), token, exit_with_stdin)).await;
  }

  let addr: SocketAddr = listen_addr
    .parse()
    .map_err(|e| crate::error::usage(format!("invalid --listen address {listen_addr:?}: {e}")))?;

  if !addr.ip().is_loopback() && token.is_none() {
    return Err(crate::error::usage(
      "binding a non-loopback --listen address requires --token or FERRIDRIVER_WORKER_TOKEN",
    ));
  }

  let listener = TcpListener::bind(addr).await?;
  let bound = listener.local_addr()?;
  tracing::info!(target: "ferridriver::worker", %bound, "ferridriver worker listening");

  let stdin = if exit_with_stdin {
    futures::future::Either::Left(super::lifetime::stdin_closed()?)
  } else {
    futures::future::Either::Right(std::future::pending())
  };
  let mut term = super::lifetime::Termination::new()?;

  tokio::pin!(stdin);
  loop {
    tokio::select! {
      accepted = listener.accept() => {
        let (stream, _peer) = accepted?;
        let conn_state = Arc::clone(&state);
        let conn_token = token.clone();
        tokio::spawn(async move {
          let (reader, writer) = stream.into_split();
          if let Err(err) = serve_stream(conn_state, reader, writer, conn_token).await {
            tracing::debug!(target: "ferridriver::worker", error = %err, "TCP worker connection ended with error");
          }
        });
      }
      () = state.shutdown.notified() => break,
      () = &mut stdin => {
        state.begin_shutdown();
        break;
      }
      _ = tokio::signal::ctrl_c() => {
        state.begin_shutdown();
        break;
      }
      () = term.recv() => {
        state.begin_shutdown();
        break;
      }
    }
  }
  Ok(())
}

#[cfg(unix)]
async fn run_unix_listener(
  state: Arc<WorkerState>,
  path: &Path,
  token: Option<Arc<str>>,
  exit_with_stdin: bool,
) -> anyhow::Result<()> {
  if path.exists() {
    let _ = tokio::fs::remove_file(path).await;
  }
  if let Some(parent) = path.parent()
    && !parent.as_os_str().is_empty()
  {
    tokio::fs::create_dir_all(parent).await?;
  }
  let listener = tokio::net::UnixListener::bind(path)?;
  tracing::info!(target: "ferridriver::worker", socket = %path.display(), "ferridriver worker listening");

  let stdin = if exit_with_stdin {
    futures::future::Either::Left(super::lifetime::stdin_closed()?)
  } else {
    futures::future::Either::Right(std::future::pending())
  };
  let mut term = super::lifetime::Termination::new()?;

  tokio::pin!(stdin);
  loop {
    tokio::select! {
      accepted = listener.accept() => {
        let (stream, _peer) = accepted?;
        let conn_state = Arc::clone(&state);
        let conn_token = token.clone();
        tokio::spawn(async move {
          let (reader, writer) = stream.into_split();
          if let Err(err) = serve_stream(conn_state, reader, writer, conn_token).await {
            tracing::debug!(target: "ferridriver::worker", error = %err, "Unix worker connection ended with error");
          }
        });
      }
      () = state.shutdown.notified() => break,
      () = &mut stdin => {
        state.begin_shutdown();
        break;
      }
      _ = tokio::signal::ctrl_c() => {
        state.begin_shutdown();
        break;
      }
      () = term.recv() => {
        state.begin_shutdown();
        break;
      }
    }
  }
  let _ = tokio::fs::remove_file(path).await;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use clap::Parser as _;

  #[tokio::test]
  async fn worker_command_and_frame_round_trip() {
    let cmd = WorkerCommand {
      id: 42,
      verb: VERB_RUN_SCRIPT.to_string(),
      args: serde_json::json!({ "code": "return 1 + 1;", "args": [1, "a"] }),
    };
    let encoded_cmd = serde_json::to_vec(&cmd).unwrap();
    let decoded_cmd: WorkerCommand = serde_json::from_slice(&encoded_cmd).unwrap();
    assert_eq!(cmd, decoded_cmd);

    let frames = vec![
      WorkerFrame::Event(WorkerEvent {
        id: 42,
        payload: WorkerEventPayload::Console {
          level: "log".to_string(),
          message: "hello".to_string(),
          ts_ms: 1234,
        },
      }),
      WorkerFrame::Event(WorkerEvent {
        id: 42,
        payload: WorkerEventPayload::Action {
          phase: "end".to_string(),
          title: "page.goto".to_string(),
          duration_ms: Some(15),
          error: None,
        },
      }),
      WorkerFrame::Response(WorkerResponse::ok(42, serde_json::json!({ "value": 2 }))),
      WorkerFrame::Response(WorkerResponse::err(43, WorkerErrorCode::InvalidArgs, "bad args")),
    ];

    let (mut client, server) = tokio::io::duplex(4096);
    let expected = frames.clone();
    let writer = tokio::spawn(async move {
      for frame in expected {
        write_frame(&mut client, &frame).await.unwrap();
      }
    });

    let mut reader = BufReader::new(server);
    for expected_frame in frames {
      let raw = read_frame(&mut reader).await.unwrap().expect("expected frame");
      let decoded: WorkerFrame = serde_json::from_slice(&raw).unwrap();
      assert_eq!(decoded, expected_frame);
    }
    assert!(read_frame(&mut reader).await.unwrap().is_none());
    writer.await.unwrap();
  }

  #[tokio::test]
  async fn dispatch_ping_stats_recycle_unknown_and_shutdown() {
    let state = WorkerState::new(FerridriverConfig::default(), BrowserPoolConfig::default());
    let (tx, _rx) = mpsc::channel(16);

    let ping = dispatch_command(
      Arc::clone(&state),
      WorkerCommand {
        id: 1,
        verb: VERB_PING.to_string(),
        args: serde_json::Value::Null,
      },
      tx.clone(),
    )
    .await;
    assert!(ping.ok);
    let ping_val = ping.result.unwrap();
    assert_eq!(ping_val["ok"], true);
    assert_eq!(ping_val["version"], crate::build_info::VERSION);
    assert_eq!(ping_val["pid"], std::process::id());

    let stats_resp = dispatch_command(
      Arc::clone(&state),
      WorkerCommand {
        id: 2,
        verb: VERB_STATS.to_string(),
        args: serde_json::Value::Null,
      },
      tx.clone(),
    )
    .await;
    assert!(stats_resp.ok);
    let stats_val = stats_resp.result.unwrap();
    assert_eq!(stats_val["browsers"].as_array().unwrap().len(), 0);
    assert_eq!(stats_val["total_runs"], 0);
    assert_eq!(stats_val["cache_hits"], 0);
    assert_eq!(stats_val["cache_misses"], 0);
    assert!(stats_val["uptime_ms"].is_u64());

    let recycle = dispatch_command(
      Arc::clone(&state),
      WorkerCommand {
        id: 3,
        verb: VERB_RECYCLE.to_string(),
        args: serde_json::json!({ "idleOnly": true }),
      },
      tx.clone(),
    )
    .await;
    assert!(recycle.ok);
    assert_eq!(recycle.result.unwrap()["recycled"], 0);

    let unknown = dispatch_command(
      Arc::clone(&state),
      WorkerCommand {
        id: 4,
        verb: "worker.unknown".to_string(),
        args: serde_json::Value::Null,
      },
      tx.clone(),
    )
    .await;
    assert!(!unknown.ok);
    assert_eq!(unknown.error.unwrap().code, WorkerErrorCode::UnknownVerb);

    let shutdown = dispatch_command(
      Arc::clone(&state),
      WorkerCommand {
        id: 5,
        verb: VERB_SHUTDOWN.to_string(),
        args: serde_json::Value::Null,
      },
      tx.clone(),
    )
    .await;
    assert!(shutdown.ok);
    assert!(state.is_draining());

    let after_drain = dispatch_command(
      Arc::clone(&state),
      WorkerCommand {
        id: 6,
        verb: VERB_RUN_SCRIPT.to_string(),
        args: serde_json::json!({ "code": "return 1;" }),
      },
      tx,
    )
    .await;
    assert!(!after_drain.ok);
    assert_eq!(after_drain.error.unwrap().code, WorkerErrorCode::Draining);
  }

  #[tokio::test]
  async fn serve_stream_enforces_token_auth_and_handles_ping_and_stats() {
    let state = WorkerState::new(FerridriverConfig::default(), BrowserPoolConfig::default());

    // 1. Unauthenticated ping must be rejected with Unauthorized.
    let (client, server) = tokio::io::duplex(4096);
    let (server_r, server_w) = tokio::io::split(server);
    let server_task = tokio::spawn(serve_stream(
      Arc::clone(&state),
      server_r,
      server_w,
      Some(Arc::from("top-secret")),
    ));
    let (client_r, mut client_w) = tokio::io::split(client);
    let mut client_buf = BufReader::new(client_r);

    let mut frame = serde_json::to_vec(&WorkerCommand {
      id: 1,
      verb: VERB_PING.to_string(),
      args: serde_json::Value::Null,
    })
    .unwrap();
    frame.push(0);
    client_w.write_all(&frame).await.unwrap();
    client_w.flush().await.unwrap();

    let raw = read_frame(&mut client_buf).await.unwrap().unwrap();
    let reply: WorkerFrame = serde_json::from_slice(&raw).unwrap();
    match reply {
      WorkerFrame::Response(resp) => {
        assert!(!resp.ok);
        assert_eq!(resp.error.unwrap().code, WorkerErrorCode::Unauthorized);
      },
      WorkerFrame::Event(_) => panic!("expected error response"),
    }
    client_w.shutdown().await.unwrap();
    drop(client_w);
    server_task.await.unwrap().unwrap();

    // 2. Valid worker.auth followed by worker.ping and worker.stats succeeds.
    let (client, server) = tokio::io::duplex(4096);
    let (server_r, server_w) = tokio::io::split(server);
    let server_task = tokio::spawn(serve_stream(
      Arc::clone(&state),
      server_r,
      server_w,
      Some(Arc::from("top-secret")),
    ));
    let (client_r, mut client_w) = tokio::io::split(client);
    let mut client_buf = BufReader::new(client_r);

    for cmd in [
      WorkerCommand {
        id: 10,
        verb: VERB_AUTH.to_string(),
        args: serde_json::json!({ "token": "top-secret" }),
      },
      WorkerCommand {
        id: 11,
        verb: VERB_PING.to_string(),
        args: serde_json::Value::Null,
      },
      WorkerCommand {
        id: 12,
        verb: VERB_STATS.to_string(),
        args: serde_json::Value::Null,
      },
    ] {
      let mut bytes = serde_json::to_vec(&cmd).unwrap();
      bytes.push(0);
      client_w.write_all(&bytes).await.unwrap();
    }
    client_w.flush().await.unwrap();
    client_w.shutdown().await.unwrap();
    drop(client_w);

    let mut responses = Vec::new();
    while let Some(raw) = read_frame(&mut client_buf).await.unwrap() {
      let decoded: WorkerFrame = serde_json::from_slice(&raw).unwrap();
      if let WorkerFrame::Response(resp) = decoded {
        responses.push(resp);
      }
    }
    server_task.await.unwrap().unwrap();

    assert_eq!(responses.len(), 3);
    assert!(responses.iter().all(|r| r.ok));
    assert_eq!(responses[0].id, 10);
    assert_eq!(responses[1].id, 11);
    assert_eq!(responses[2].id, 12);
    assert_eq!(responses[1].result.as_ref().unwrap()["ok"], true);
    assert_eq!(responses[2].result.as_ref().unwrap()["total_runs"], 0);
  }

  #[test]
  fn cli_parses_worker_flags() {
    let cli = crate::cli::Cli::try_parse_from([
      "ferridriver",
      "worker",
      "--listen",
      "127.0.0.1:9400",
      "--token",
      "abc",
      "--max-browsers",
      "6",
      "--max-runs",
      "50",
      "--max-rss-mb",
      "2048",
      "--idle-timeout",
      "600",
      "--exit-with-stdin",
    ])
    .unwrap();
    match cli.command {
      crate::cli::Command::Worker(args) => {
        assert!(!args.stdio);
        assert_eq!(args.listen.as_deref(), Some("127.0.0.1:9400"));
        assert_eq!(args.token.as_deref(), Some("abc"));
        assert_eq!(args.max_browsers, 6);
        assert_eq!(args.max_runs, 50);
        assert_eq!(args.max_rss_mb, 2048);
        assert_eq!(args.idle_timeout, 600);
        assert!(args.exit_with_stdin);
      },
      _ => panic!("expected Worker command"),
    }
  }
}
