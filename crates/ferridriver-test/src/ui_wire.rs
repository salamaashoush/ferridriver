//! Harness-side wire client for `ferridriver test --ui`.
//!
//! The CLI hosts the web UI server in its own process and spawns cargo test
//! cycles as children. It exports [`UI_SOCK_ENV`]; every `#[ferritest]` harness
//! binary in the cycle connects back over that unix socket and streams
//! newline-delimited JSON: one `testList` hello carrying the discovered
//! (pre-filter) plan, then each reporter event mapped through
//! [`reporter_event_to_json`] — the exact wire shape browser tabs already
//! consume, so the CLI forwards lines verbatim.
//!
//! Commands flow the other way out-of-band: the CLI encodes them as
//! `FERRITEST_*` environment variables on the next spawned cycle and
//! kills the child's process group for Stop, so the socket stays
//! one-way.
//!
//! Live traces cannot be exported by the CLI (the recorder spool lives
//! in this process), so each harness serves its own `/live-trace`
//! endpoint ([`start_live_trace_server`]) and rewrites
//! `testStarted.liveTraceUrl` to the absolute URL.

use std::fmt::Write as _;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::config::{CliOverrides, TestConfig};
use crate::model::{AttachmentBody, TestOutcome, TestPlan};
use crate::reporter::{Reporter, ReporterEvent};

/// Live-trace registry: the composite session key of the in-progress
/// trace for each running test, keyed by the test's full name.
static LIVE_TRACES: std::sync::LazyLock<Mutex<rustc_hash::FxHashMap<String, String>>> =
  std::sync::LazyLock::new(|| Mutex::new(rustc_hash::FxHashMap::default()));

type ExportCacheMap = rustc_hash::FxHashMap<String, (u64, Arc<[u8]>)>;

/// Last exported live snapshot per composite — polls where the trace grew
/// nothing since serve the cached bytes instead of paying an O(trace) zip
/// re-export per tick.
static EXPORT_CACHE: std::sync::LazyLock<Mutex<ExportCacheMap>> =
  std::sync::LazyLock::new(|| Mutex::new(ExportCacheMap::default()));

/// Publish the active trace's composite key for `test_full_name` so the
/// UI server can export live snapshots while the test runs.
pub fn register_live_trace(test_full_name: &str, composite: &str) {
  LIVE_TRACES
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .insert(test_full_name.to_string(), composite.to_string());
}

/// Drop the live-trace entry for `test_full_name` (trace stopped) and
/// evict its cached export snapshot.
pub fn unregister_live_trace(test_full_name: &str) {
  let composite = LIVE_TRACES
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .remove(test_full_name);
  if let Some(composite) = composite {
    EXPORT_CACHE
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .remove(&composite);
  }
}

fn live_trace_composite(test_full_name: &str) -> Option<String> {
  LIVE_TRACES
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .get(test_full_name)
    .cloned()
}

/// Export a cached-or-fresh zip snapshot for `key` (the test's execution key).
pub(crate) async fn export_live_trace_zip(key: &str) -> Option<Arc<[u8]>> {
  use ferridriver::trace::LiveTraceSnapshot;

  let composite = live_trace_composite(key)?;
  let cached = EXPORT_CACHE
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .get(&composite)
    .cloned();
  let known_version = cached.as_ref().map(|(version, _)| *version);

  let composite_owned = composite.clone();
  let exported =
    tokio::task::spawn_blocking(move || ferridriver::trace::export_live_snapshot(&composite_owned, known_version))
      .await;

  match exported {
    Ok(Ok(LiveTraceSnapshot::Unchanged(_))) => cached.map(|(_, bytes)| bytes),
    Ok(Ok(LiveTraceSnapshot::Zip { version, bytes })) => {
      let bytes: Arc<[u8]> = Arc::from(bytes);
      EXPORT_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(composite, (version, Arc::clone(&bytes)));
      Some(bytes)
    },
    _ => None,
  }
}

/// Whether `origin` is an http(s) origin on a loopback host.
pub(crate) fn is_loopback_origin(origin: &str) -> bool {
  let Some(rest) = origin
    .strip_prefix("http://")
    .or_else(|| origin.strip_prefix("https://"))
  else {
    return false;
  };
  let host = match rest.rsplit_once(':') {
    Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
    _ => rest,
  };
  matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

fn is_allowed_cors_origin(origin: &str) -> bool {
  is_loopback_origin(origin) || origin == "https://trace.playwright.dev"
}

/// Percent-encode a string for use as a URL query-parameter value.
pub(crate) fn encode_query_value(value: &str) -> String {
  let mut encoded = String::with_capacity(value.len());
  for byte in value.bytes() {
    match byte {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => encoded.push(byte as char),
      _ => {
        let _ = write!(encoded, "%{byte:02X}");
      },
    }
  }
  encoded
}

/// Decode a percent-encoded URL query parameter value (`+` treated as space).
fn decode_query_value(value: &str) -> String {
  let bytes = value.as_bytes();
  let mut out = Vec::with_capacity(bytes.len());
  let mut i = 0;
  while i < bytes.len() {
    match bytes[i] {
      b'+' => {
        out.push(b' ');
        i += 1;
      },
      b'%' if i + 2 < bytes.len() => {
        let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
        if let Some(decoded) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
          out.push(decoded);
          i += 3;
        } else {
          out.push(b'%');
          i += 1;
        }
      },
      byte => {
        out.push(byte);
        i += 1;
      },
    }
  }
  String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encode a relative artifact path for use in a URL path,
/// keeping `/` separators intact.
pub(crate) fn encode_url_path(relative: &str) -> String {
  let mut encoded = String::with_capacity(relative.len());
  for byte in relative.bytes() {
    match byte {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => encoded.push(byte as char),
      _ => {
        let _ = write!(encoded, "%{byte:02X}");
      },
    }
  }
  encoded
}

/// Build the `testList` message from a plan, overlaying known statuses.
pub(crate) fn test_list_json(plan: &TestPlan, statuses: &rustc_hash::FxHashMap<String, String>) -> serde_json::Value {
  let suites: Vec<serde_json::Value> = plan
    .suites
    .iter()
    .map(|suite| {
      let tests: Vec<serde_json::Value> = suite
        .tests
        .iter()
        .map(|test| {
          let id = test.id.execution_key();
          let status = statuses.get(&id).map_or("idle", String::as_str);
          serde_json::json!({
            "id": id,
            "title": test.id.name,
            "file": test.id.file_location(),
            "status": status,
          })
        })
        .collect();
      serde_json::json!({
        "title": suite.name,
        "file": suite.file,
        "tests": tests,
      })
    })
    .collect();
  serde_json::json!({ "type": "testList", "suites": suites })
}

/// Map a [`ReporterEvent`] to its websocket JSON message. Explicit
/// mapping — the wire shape is API; internal reporter types stay
/// unserialized.
#[must_use]
pub fn reporter_event_to_json(event: &ReporterEvent, artifacts_root: &Path) -> serde_json::Value {
  match event {
    ReporterEvent::RunStarted {
      total_tests,
      num_workers,
      ..
    } => serde_json::json!({
      "type": "runStarted",
      "totalTests": total_tests,
      "workers": num_workers,
    }),
    ReporterEvent::WorkerStarted { worker_id } => serde_json::json!({
      "type": "workerStarted",
      "workerId": worker_id,
    }),
    ReporterEvent::TestStarted { test_id, attempt, .. } => serde_json::json!({
      "type": "testStarted",
      "id": test_id.execution_key(),
      "attempt": attempt,
      "liveTraceUrl": format!("/live-trace?key={}", encode_query_value(&test_id.execution_key())),
    }),
    ReporterEvent::StepStarted(step) => serde_json::json!({
      "type": "stepStarted",
      "id": step.test_id.execution_key(),
      "stepId": step.step_id,
      "parentStepId": step.parent_step_id,
      "title": step.title,
      "category": step.category.to_string(),
      "location": step.location.as_ref().map(ToString::to_string),
    }),
    ReporterEvent::StepFinished(step) => serde_json::json!({
      "type": "stepFinished",
      "id": step.test_id.execution_key(),
      "stepId": step.step_id,
      "title": step.title,
      "category": step.category.to_string(),
      "durationMs": u64::try_from(step.duration.as_millis()).unwrap_or(u64::MAX),
      "error": step.error,
    }),
    ReporterEvent::TestFinished { outcome } => serde_json::json!({
      "type": "testFinished",
      "id": outcome.test_id.execution_key(),
      "outcome": outcome_json(outcome, artifacts_root),
    }),
    ReporterEvent::WorkerFinished { worker_id } => serde_json::json!({
      "type": "workerFinished",
      "workerId": worker_id,
    }),
    ReporterEvent::RunFinished {
      total,
      passed,
      failed,
      skipped,
      flaky,
      duration,
      status,
    } => serde_json::json!({
      "type": "runFinished",
      "status": status.as_str(),
      "totals": {
        "total": total,
        "passed": passed,
        "failed": failed,
        "skipped": skipped,
        "flaky": flaky,
        "durationMs": u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
      },
    }),
    ReporterEvent::TestOutput(output) => serde_json::json!({
      "type": "testOutput",
      "id": output.test_id.execution_key(),
      "stream": if output.stderr { "stderr" } else { "stdout" },
      "text": output.text,
    }),
    ReporterEvent::RunError { error, worker_info } => serde_json::json!({
      "type": "runError",
      "error": error.message,
      "stack": error.stack,
      "workerInfo": worker_info,
    }),
  }
}

fn outcome_json(outcome: &TestOutcome, artifacts_root: &Path) -> serde_json::Value {
  let attachments: Vec<serde_json::Value> = outcome
    .attachments
    .iter()
    .map(|attachment| {
      let mut entry = serde_json::json!({
        "name": attachment.name,
        "contentType": attachment.content_type,
      });
      if let AttachmentBody::Path(ref path) = attachment.body {
        entry["path"] = serde_json::Value::String(path.display().to_string());
        if let Ok(relative) = path.strip_prefix(artifacts_root) {
          let relative = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
          let encoded = encode_url_path(&relative);
          entry["urlPath"] = serde_json::Value::String(format!("/artifact/{encoded}"));
        }
      }
      entry
    })
    .collect();
  serde_json::json!({
    "status": outcome.status.to_string(),
    "outcome": crate::model::outcome_kind(&[outcome.status], outcome.expected_status).as_str(),
    "expectedStatus": crate::reporter::base::expected_status_str(outcome.expected_status),
    "durationMs": u64::try_from(outcome.duration.as_millis()).unwrap_or(u64::MAX),
    "attempt": outcome.attempt,
    "error": outcome.error.as_ref().map(ToString::to_string),
    "attachments": attachments,
    "stdout": outcome.stdout,
    "stderr": outcome.stderr,
  })
}

/// Bind a minimal HTTP/1.1 server exposing ONLY `/live-trace` on an ephemeral
/// localhost port without pulling in `axum` or `ferridriver-viewer`.
///
/// # Errors
///
/// Errors if the listener cannot bind.
pub async fn start_live_trace_server() -> ferridriver::error::Result<SocketAddr> {
  use ferridriver::FerriError;

  let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
    .await
    .map_err(|e| FerriError::backend(format!("bind live-trace server: {e}")))?;
  let addr = listener
    .local_addr()
    .map_err(|e| FerriError::backend(format!("live-trace server local_addr: {e}")))?;
  tokio::spawn(async move {
    loop {
      let Ok((stream, _)) = listener.accept().await else {
        break;
      };
      tokio::spawn(serve_live_trace_conn(stream));
    }
  });
  Ok(addr)
}

async fn serve_live_trace_conn(mut stream: tokio::net::TcpStream) {
  let mut buf = [0u8; 8192];
  let Ok(Ok(n)) = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut buf)).await else {
    return;
  };
  if n == 0 {
    return;
  }
  let request = String::from_utf8_lossy(&buf[..n]);
  let mut lines = request.lines();
  let Some(request_line) = lines.next() else {
    return;
  };
  let mut parts = request_line.split_whitespace();
  let method = parts.next().unwrap_or("");
  let target = parts.next().unwrap_or("");

  let mut origin: Option<&str> = None;
  for line in lines {
    if line.is_empty() {
      break;
    }
    if let Some((name, val)) = line.split_once(':')
      && name.trim().eq_ignore_ascii_case("origin")
    {
      origin = Some(val.trim());
    }
  }

  let (path, query) = target.split_once('?').unwrap_or((target, ""));
  if method != "GET" || path != "/live-trace" {
    let _ = stream
      .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
      .await;
    return;
  }

  let key = query.split('&').find_map(|pair| {
    let (k, v) = pair.split_once('=')?;
    (k == "key").then(|| decode_query_value(v))
  });
  let Some(key) = key else {
    let _ = stream
      .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
      .await;
    return;
  };

  let Some(bytes) = export_live_trace_zip(&key).await else {
    let _ = stream
      .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
      .await;
    return;
  };

  let mut head = format!(
    "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nCache-Control: no-store\r\nVary: Origin\r\nContent-Length: {}\r\nConnection: close\r\n",
    bytes.len()
  );
  if let Some(origin) = origin
    && is_allowed_cors_origin(origin)
  {
    let _ = write!(head, "Access-Control-Allow-Origin: {origin}\r\n");
  }
  head.push_str("\r\n");
  let _ = stream.write_all(head.as_bytes()).await;
  let _ = stream.write_all(&bytes).await;
}

/// Where the CLI's UI bridge listens: a Unix socket path, or on Windows,
/// which has no Unix sockets in std, a loopback `127.0.0.1:port`.
pub const UI_SOCK_ENV: &str = "FERRITEST_UI_SOCK";
/// Absolute artifacts root the CLI serves under `/artifact/`. Harness
/// output is redirected there so attachment `urlPath`s resolve across
/// processes (a harness's default cwd-relative `test-results` would
/// resolve against the package dir, not the dir the CLI serves).
pub const UI_ARTIFACTS_ENV: &str = "FERRITEST_UI_ARTIFACTS";
/// List-only cycle: send the `testList` hello and exit without running.
pub const LIST_ENV: &str = "FERRITEST_LIST";

/// Line-oriented JSON writer over the UI unix socket. Writes are
/// synchronous — the socket is local and lines are small, so a blocking
/// `write_all` under the mutex is cheaper and more deterministic at
/// process exit than an async writer task that must be drained. A write
/// timeout bounds the damage of a wedged CLI (stopped in a debugger,
/// SIGSTOP): the send fails after two seconds instead of blocking a
/// runtime worker for the rest of the run.
pub struct UiSock {
  stream: Mutex<UiStream>,
}

#[cfg(unix)]
type UiStream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type UiStream = std::net::TcpStream;

impl UiSock {
  /// Connect to the CLI's listener at `path` ([`UI_SOCK_ENV`]).
  ///
  /// # Errors
  ///
  /// Errors if the socket cannot be connected.
  pub fn connect(path: &Path) -> std::io::Result<Self> {
    #[cfg(unix)]
    let stream = UiStream::connect(path)?;
    #[cfg(windows)]
    let stream = UiStream::connect(path.to_string_lossy().as_ref())?;
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));
    Ok(Self {
      stream: Mutex::new(stream),
    })
  }

  /// Send one message as an NDJSON line. Failures are ignored: a dead
  /// CLI (user hit ctrl-C mid-cycle) must not fail the test run itself.
  pub fn send(&self, message: &serde_json::Value) {
    let mut line = message.to_string();
    line.push('\n');
    let mut stream = self.stream.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = stream.write_all(line.as_bytes());
  }
}

/// Reporter that mirrors every event onto the UI socket in the app's
/// wire shape.
pub struct UiSockReporter {
  sock: Arc<UiSock>,
  artifacts_root: PathBuf,
  /// `http://127.0.0.1:<port>` of this process's live-trace server;
  /// prefixed onto the relative `liveTraceUrl` of `testStarted`.
  live_trace_base: Option<String>,
}

#[async_trait::async_trait]
impl Reporter for UiSockReporter {
  async fn on_event(&mut self, event: &ReporterEvent) {
    // Step events never reach browser tabs (the embedded trace viewer
    // is the step list) — skip the serialization and socket traffic.
    if matches!(event, ReporterEvent::StepStarted(_) | ReporterEvent::StepFinished(_)) {
      return;
    }
    let mut message = reporter_event_to_json(event, &self.artifacts_root);
    if let (Some(base), Some(relative)) = (
      self.live_trace_base.as_deref(),
      message.get("liveTraceUrl").and_then(|v| v.as_str()),
    ) {
      message["liveTraceUrl"] = serde_json::Value::String(format!("{base}{relative}"));
    }
    self.sock.send(&message);
  }
}

/// The `testList` hello: the full discovered plan plus the binary key
/// the CLI aggregates sidebars under (several test binaries can
/// participate in one cycle).
fn hello_message(plan: &TestPlan) -> serde_json::Value {
  let mut message = test_list_json(plan, &rustc_hash::FxHashMap::default());
  message["binary"] = serde_json::Value::String(binary_key());
  message
}

/// Stable identity for this test binary across rebuilds. Cargo names
/// test executables `<target>-<16-hex-hash>` and the hash changes with
/// every code edit; keeping it would leave stale sidebar entries behind
/// after each watch-triggered rebuild.
fn binary_key() -> String {
  let stem = std::env::current_exe()
    .ok()
    .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
    .unwrap_or_else(|| "harness".to_string());
  match stem.rsplit_once('-') {
    Some((base, hash)) if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && !base.is_empty() => {
      base.to_string()
    },
    _ => stem,
  }
}

/// Harness entry for a UI cycle: hello with the full plan, then either
/// exit (list cycle) or run with the socket reporter attached. Traces
/// are forced on, mirroring `TestRunner::run_ui`, so every finished
/// test carries a trace attachment for the embedded viewer.
pub async fn run_harness_ui(sock_path: PathBuf, mut config: TestConfig, overrides: CliOverrides) -> i32 {
  if let Some(dir) = std::env::var_os(UI_ARTIFACTS_ENV).filter(|v| !v.is_empty()) {
    config.output_dir = PathBuf::from(dir);
  }
  if config.trace == crate::config::TraceMode::Off {
    config.trace = crate::config::TraceMode::On;
  }
  let plan = crate::discovery::collect_rust_tests(&config);

  let sock = match UiSock::connect(&sock_path) {
    Ok(sock) => Arc::new(sock),
    Err(e) => {
      eprintln!(
        "ferritest: UI server socket {} unreachable ({e}); running without UI streaming",
        sock_path.display()
      );
      let mut runner = crate::runner::TestRunner::new(config, overrides);
      return Box::pin(runner.run(plan)).await;
    },
  };
  sock.send(&hello_message(&plan));
  if overrides.list_only {
    return 0;
  }

  let live_trace_base = match start_live_trace_server().await {
    Ok(addr) => Some(format!("http://{addr}")),
    Err(e) => {
      tracing::warn!(target: "ferridriver::ui", "live-trace server failed to start: {e}");
      None
    },
  };
  let artifacts_root = config.output_dir.clone();
  let mut runner = crate::runner::TestRunner::new(config, overrides);
  runner.add_reporter(Box::new(UiSockReporter {
    sock,
    artifacts_root,
    live_trace_base,
  }));
  Box::pin(runner.run(plan)).await
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn hello_carries_binary_and_suites() {
    let plan = TestPlan {
      repetitions_expanded: false,
      suites: Vec::new(),
      total_tests: 0,
      shard: None,
    };
    let message = hello_message(&plan);
    assert_eq!(message["type"].as_str(), Some("testList"));
    assert!(message["binary"].as_str().is_some_and(|b| !b.is_empty()));
    assert!(message["suites"].is_array());
  }

  #[test]
  fn sock_streams_ndjson_lines() {
    #[cfg(unix)]
    let dir = tempfile::tempdir().expect("tempdir");
    #[cfg(unix)]
    let (path, listener) = {
      let path = dir.path().join("ui.sock");
      let listener = std::os::unix::net::UnixListener::bind(&path).expect("bind");
      (path, listener)
    };
    #[cfg(windows)]
    let (path, listener) = {
      let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
      (
        PathBuf::from(listener.local_addr().expect("address").to_string()),
        listener,
      )
    };
    let sock = UiSock::connect(&path).expect("connect");
    sock.send(&serde_json::json!({ "type": "testStarted", "id": "a" }));
    sock.send(&serde_json::json!({ "type": "testFinished", "id": "a" }));
    drop(sock);

    let (stream, _) = listener.accept().expect("accept");
    let reader = std::io::BufReader::new(stream);
    let lines: Vec<serde_json::Value> = std::io::BufRead::lines(reader)
      .map(|l| serde_json::from_str(&l.expect("line")).expect("json"))
      .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["type"].as_str(), Some("testStarted"));
    assert_eq!(lines[1]["id"].as_str(), Some("a"));
  }
}
