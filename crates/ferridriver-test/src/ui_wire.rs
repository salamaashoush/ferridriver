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

use crate::model::{AttachmentBody, TestAnnotation, TestFailure, TestId, TestOutcome, TestPlan, TestStep};
use crate::reporter::{Reporter, ReporterEvent};
use crate::snapshot_record::SnapshotComparison;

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

/// Maximum size (bytes) of an in-memory image attachment inlined as a
/// `data:` URL in UI outcome payloads.
const INLINE_IMAGE_LIMIT: usize = 2 * 1024 * 1024;

fn format_tag(tag: &str) -> String {
  if tag.starts_with('@') {
    tag.to_string()
  } else {
    format!("@{tag}")
  }
}

fn collect_tags(sources: &[&[TestAnnotation]]) -> Vec<String> {
  let mut out = Vec::new();
  let mut seen = rustc_hash::FxHashSet::default();
  for list in sources {
    for annotation in *list {
      if let TestAnnotation::Tag(tag) = annotation {
        let formatted = format_tag(tag);
        if seen.insert(formatted.clone()) {
          out.push(formatted);
        }
      }
    }
  }
  out
}

fn collect_annotations(sources: &[&[TestAnnotation]]) -> Vec<serde_json::Value> {
  let mut out = Vec::new();
  for list in sources {
    for annotation in *list {
      let (kind, description): (&str, Option<&str>) = match annotation {
        TestAnnotation::Skip { reason, .. } => ("skip", reason.as_deref()),
        TestAnnotation::Fixme { reason, .. } => ("fixme", reason.as_deref()),
        TestAnnotation::Fail { reason, .. } => ("fail", reason.as_deref()),
        TestAnnotation::Slow { reason, .. } => ("slow", reason.as_deref()),
        TestAnnotation::Info { type_name, description } => (type_name.as_str(), Some(description.as_str())),
        TestAnnotation::Tag(_) | TestAnnotation::Only | TestAnnotation::Lock(_) => continue,
      };
      let mut entry = serde_json::json!({ "type": kind });
      if let Some(desc) = description.filter(|d| !d.is_empty()) {
        entry["description"] = serde_json::Value::String(desc.to_string());
      }
      out.push(entry);
    }
  }
  out
}

/// Build the `testList` message from a plan, overlaying known statuses.
pub(crate) fn test_list_json(plan: &TestPlan, statuses: &rustc_hash::FxHashMap<String, String>) -> serde_json::Value {
  let mut projects: Vec<String> = Vec::new();
  let mut seen_projects = rustc_hash::FxHashSet::default();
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
          let project = test
            .metadata
            .as_ref()
            .and_then(|meta| meta.get("project"))
            .and_then(serde_json::Value::as_str)
            .filter(|p| !p.is_empty());
          if let Some(proj) = project
            && seen_projects.insert(proj.to_string())
          {
            projects.push(proj.to_string());
          }
          let suite_name = test
            .id
            .suite
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| (!suite.name.is_empty()).then_some(suite.name.as_str()));
          let tags = collect_tags(&[&suite.annotations, &test.annotations]);
          let annotations = collect_annotations(&[&suite.annotations, &test.annotations]);

          let mut entry = serde_json::json!({
            "id": id,
            "title": test.id.name,
            "file": test.id.file_location(),
            "status": status,
          });
          if let Some(proj) = project {
            entry["project"] = serde_json::Value::String(proj.to_string());
          }
          if let Some(suite_name) = suite_name {
            entry["suite"] = serde_json::Value::String(suite_name.to_string());
          }
          if !tags.is_empty() {
            entry["tags"] = serde_json::json!(tags);
          }
          if let Some(line) = test.id.line {
            entry["line"] = serde_json::json!(line);
          }
          if !annotations.is_empty() {
            entry["annotations"] = serde_json::Value::Array(annotations);
          }
          entry
        })
        .collect();
      serde_json::json!({
        "title": suite.name,
        "file": suite.file,
        "tests": tests,
      })
    })
    .collect();
  serde_json::json!({
    "type": "testList",
    "projects": projects,
    "suites": suites,
  })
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
    ReporterEvent::RunHookFinished(hook) => serde_json::json!({
      "type": "runHookFinished",
      "workerId": hook.worker_id,
      "error": hook.error,
      "durationMs": u64::try_from(hook.duration.as_millis()).unwrap_or(u64::MAX),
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

fn error_json(failure: &TestFailure, test_id: &TestId) -> serde_json::Value {
  let location = failure
    .stack
    .as_deref()
    .and_then(crate::reporter::base::parse_error_location)
    .map(|loc| format!("{}:{}:{}", loc.file, loc.line, loc.column))
    .or_else(|| test_id.line.map(|line| format!("{}:{line}", test_id.file)));
  let mut entry = serde_json::json!({
    "message": failure.message,
  });
  if let Some(ref stack) = failure.stack {
    entry["stack"] = serde_json::Value::String(stack.clone());
  }
  if let Some(ref diff) = failure.diff {
    entry["diff"] = serde_json::Value::String(diff.clone());
  }
  if let Some(location) = location {
    entry["location"] = serde_json::Value::String(location);
  }
  if let Some(ref context) = failure.error_context {
    entry["errorContext"] = serde_json::Value::String(context.clone());
  }
  entry
}

fn serialize_ui_steps(steps: &[TestStep]) -> Vec<serde_json::Value> {
  steps
    .iter()
    .filter(|step| step.category.is_visible())
    .map(|step| {
      let mut entry = serde_json::json!({
        "title": step.title,
        "status": format!("{:?}", step.status).to_ascii_lowercase(),
        "durationMs": u64::try_from(step.duration.as_millis()).unwrap_or(u64::MAX),
      });
      if let Some(ref subtitle) = step.subtitle {
        entry["subtitle"] = serde_json::Value::String(subtitle.clone());
      }
      if let Some(ref error) = step.error {
        entry["error"] = serde_json::Value::String(error.clone());
      }
      if let Some(ref location) = step.location {
        entry["location"] = serde_json::Value::String(location.to_string());
      }
      let nested = serialize_ui_steps(&step.steps);
      if !nested.is_empty() {
        entry["steps"] = serde_json::Value::Array(nested);
      }
      entry
    })
    .collect()
}

fn serialize_ui_snapshots(snapshots: &[SnapshotComparison]) -> Vec<serde_json::Value> {
  snapshots
    .iter()
    .map(|snapshot| {
      let mut entry = serde_json::json!({
        "name": snapshot.name,
        "status": snapshot.status,
      });
      if let Some(ratio) = snapshot.diff_ratio {
        entry["diffRatio"] = serde_json::json!(ratio);
      }
      if let Some(pixels) = snapshot.diff_pixels {
        entry["diffPixels"] = serde_json::json!(pixels);
      }
      if let Some(width) = snapshot.width {
        entry["width"] = serde_json::json!(width);
      }
      if let Some(height) = snapshot.height {
        entry["height"] = serde_json::json!(height);
      }
      if let Some(ref message) = snapshot.message {
        entry["message"] = serde_json::Value::String(message.clone());
      }
      if let Some(ref expected) = snapshot.expected {
        entry["expected"] = serde_json::Value::String(expected.clone());
      }
      if let Some(ref actual) = snapshot.actual {
        entry["actual"] = serde_json::Value::String(actual.clone());
      }
      if let Some(ref diff) = snapshot.diff {
        entry["diff"] = serde_json::Value::String(diff.clone());
      }
      entry
    })
    .collect()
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
      match &attachment.body {
        AttachmentBody::Path(path) => {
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
        },
        AttachmentBody::Bytes(bytes) => {
          if attachment.content_type.starts_with("image/") && bytes.len() <= INLINE_IMAGE_LIMIT {
            use base64::Engine as _;
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            entry["dataUrl"] = serde_json::Value::String(format!("data:{};base64,{encoded}", attachment.content_type));
          }
        },
      }
      entry
    })
    .collect();
  let errors: Vec<serde_json::Value> = crate::reporter::base::attempt_errors(outcome)
    .into_iter()
    .map(|failure| error_json(failure, &outcome.test_id))
    .collect();
  let steps = serialize_ui_steps(&outcome.steps);
  let snapshots = serialize_ui_snapshots(&outcome.snapshots);
  let tags = collect_tags(&[&outcome.annotations]);
  let annotations = collect_annotations(&[&outcome.annotations]);
  let started_at_ms = {
    let ms = outcome.start_epoch_ms();
    (ms > 0).then_some(ms)
  };
  let mut value = serde_json::json!({
    "status": outcome.status.to_string(),
    "outcome": crate::model::outcome_kind(&[outcome.status], outcome.expected_status).as_str(),
    "expectedStatus": crate::reporter::base::expected_status_str(outcome.expected_status),
    "durationMs": u64::try_from(outcome.duration.as_millis()).unwrap_or(u64::MAX),
    "attempt": outcome.attempt,
    "maxAttempts": outcome.max_attempts,
    "workerIndex": outcome.worker_index,
    "error": outcome.error.as_ref().map(ToString::to_string),
    "errors": errors,
    "steps": steps,
    "snapshots": snapshots,
    "attachments": attachments,
    "stdout": outcome.stdout,
    "stderr": outcome.stderr,
    "tags": tags,
    "annotations": annotations,
  });
  if let Some(ms) = started_at_ms {
    value["startedAtMs"] = serde_json::json!(ms);
  }
  if !outcome.project_name.is_empty() {
    value["project"] = serde_json::Value::String(outcome.project_name.clone());
  }
  value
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
pub async fn run_harness_ui(sock_path: PathBuf, mut run: Box<crate::app::HarnessRun>) -> i32 {
  let config = &mut run.config;
  if let Some(dir) = std::env::var_os(UI_ARTIFACTS_ENV).filter(|v| !v.is_empty()) {
    config.output_dir = PathBuf::from(dir);
  }
  if config.trace == crate::config::TraceMode::Off {
    config.trace = crate::config::TraceMode::On;
  }
  let plan = crate::discovery::collect_rust_tests(config);

  let sock = match UiSock::connect(&sock_path) {
    Ok(sock) => Arc::new(sock),
    Err(e) => {
      eprintln!(
        "ferritest: UI server socket {} unreachable ({e}); running without UI streaming",
        sock_path.display()
      );
      let mut runner = run.into_runner(crate::model::TestHooks::default());
      return Box::pin(runner.run(plan)).await;
    },
  };
  sock.send(&hello_message(&plan));
  if run.overrides.list_only {
    return 0;
  }

  let live_trace_base = match start_live_trace_server().await {
    Ok(addr) => Some(format!("http://{addr}")),
    Err(e) => {
      tracing::warn!(target: "ferridriver::ui", "live-trace server failed to start: {e}");
      None
    },
  };
  let artifacts_root = run.config.output_dir.clone();
  let mut runner = run.into_runner(crate::model::TestHooks::default());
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
      documents: std::sync::Arc::default(),
      repetitions_expanded: false,
      suites: Vec::new(),
      total_tests: 0,
      shard: None,
      fully_parallel: false,
    };
    let message = hello_message(&plan);
    assert_eq!(message["type"].as_str(), Some("testList"));
    assert!(message["binary"].as_str().is_some_and(|b| !b.is_empty()));
    assert!(message["suites"].is_array());
    assert!(message["projects"].is_array());
  }

  #[test]
  fn test_list_json_includes_optional_metadata_and_projects() {
    use crate::model::{ExpectedStatus, SuiteMode, TestCase, TestSuite};

    let test_fn: crate::model::TestFn = Arc::new(|_| Box::pin(async { Ok(()) }));
    let plan = TestPlan {
      documents: std::sync::Arc::default(),
      repetitions_expanded: false,
      suites: vec![TestSuite {
        name: "Auth".into(),
        file: "tests/auth.spec.ts".into(),
        annotations: vec![TestAnnotation::Tag("smoke".into())],
        scope: std::sync::Arc::new(crate::model::SuiteScope {
          mode: Some(SuiteMode::Parallel),
          ..Default::default()
        }),
        tests: vec![TestCase {
          prepare: None,
          option_fixtures: None,
          id: TestId {
            repeat_each_index: 0,
            file: "tests/auth.spec.ts".into(),
            suite: Some("Auth".into()),
            name: "logs in".into(),
            line: Some(14),
            column: Some(3),
            root_path: None,
          },
          test_fn,
          fixture_requests: Vec::new(),
          annotations: vec![
            TestAnnotation::Tag("@fast".into()),
            TestAnnotation::Slow {
              condition: None,
              reason: Some("network".into()),
            },
            TestAnnotation::Info {
              type_name: "issue".into(),
              description: "#42".into(),
            },
          ],
          timeout: None,
          retries: None,
          expected_status: ExpectedStatus::Pass,
          use_options: None,
          metadata: Some(serde_json::json!({ "project": "chromium" })),
        }],
      }],
      total_tests: 1,
      shard: None,
      fully_parallel: false,
    };

    let json = test_list_json(&plan, &rustc_hash::FxHashMap::default());
    assert_eq!(json["projects"], serde_json::json!(["chromium"]));
    let entry = &json["suites"][0]["tests"][0];
    assert_eq!(entry["project"].as_str(), Some("chromium"));
    assert_eq!(entry["suite"].as_str(), Some("Auth"));
    assert_eq!(entry["line"].as_u64(), Some(14));
    assert_eq!(entry["tags"], serde_json::json!(["@smoke", "@fast"]));
    assert_eq!(
      entry["annotations"],
      serde_json::json!([
        { "type": "slow", "description": "network" },
        { "type": "issue", "description": "#42" }
      ])
    );
  }

  fn sample_steps() -> Vec<TestStep> {
    use std::time::{Duration, SystemTime};

    use crate::model::{StepCategory, StepLocation, StepStatus};

    vec![TestStep {
      step_id: "s1".into(),
      parent_step_id: None,
      start_time: SystemTime::UNIX_EPOCH,
      title: "navigate".into(),
      subtitle: Some("https://example.test".into()),
      category: StepCategory::TestStep,
      duration: Duration::from_millis(45),
      status: StepStatus::Passed,
      error: None,
      location: Some(StepLocation {
        file: "tests/hero.spec.ts".into(),
        line: 12,
        column: 5,
      }),
      params: None,
      metadata: None,
      annotations: Vec::new(),
      steps: vec![
        TestStep {
          step_id: "s2".into(),
          parent_step_id: Some("s1".into()),
          start_time: SystemTime::UNIX_EPOCH,
          title: "internal fixture".into(),
          subtitle: None,
          category: StepCategory::Fixture,
          duration: Duration::from_millis(5),
          status: StepStatus::Passed,
          error: None,
          location: None,
          params: None,
          metadata: None,
          annotations: Vec::new(),
          steps: Vec::new(),
        },
        TestStep {
          step_id: "s3".into(),
          parent_step_id: Some("s1".into()),
          start_time: SystemTime::UNIX_EPOCH,
          title: "check title".into(),
          subtitle: None,
          category: StepCategory::TestStep,
          duration: Duration::from_millis(20),
          status: StepStatus::Failed,
          error: Some("mismatch".into()),
          location: None,
          params: None,
          metadata: None,
          annotations: Vec::new(),
          steps: Vec::new(),
        },
      ],
    }]
  }

  fn sample_snapshot() -> SnapshotComparison {
    use crate::snapshot_record::{SnapshotComparisonKind, SnapshotStatus};

    let mut snap = SnapshotComparison::new(
      "hero.png".into(),
      SnapshotComparisonKind::Screenshot,
      "hero.png".into(),
      SnapshotStatus::Changed,
    );
    snap.diff_ratio = Some(0.05);
    snap.diff_pixels = Some(120);
    snap.width = Some(800);
    snap.height = Some(600);
    snap.message = Some("120 pixels differ".into());
    snap.expected = Some("hero-expected.png".into());
    snap.actual = Some("hero-actual.png".into());
    snap.diff = Some("hero-diff.png".into());
    snap
  }

  #[test]
  fn outcome_json_includes_errors_steps_snapshots_and_metadata() {
    use std::time::{Duration, SystemTime};

    use crate::model::{Attachment, TestStatus};

    let root = tempfile::tempdir().expect("tempdir");
    let primary_error = TestFailure {
      message: "expected 1 to equal 2".into(),
      stack: Some("    at tests/hero.spec.ts:22:5".into()),
      diff: Some("- 1\n+ 2".into()),
      screenshot: None,
      error_context: Some("- heading \"Hero\"".into()),
    };
    let soft_error = TestFailure::msg("soft mismatch");
    let attach = |name: &str| Attachment {
      name: name.into(),
      content_type: "image/png".into(),
      body: AttachmentBody::Path(root.path().join(name)),
      step_id: None,
    };

    let outcome = Arc::new(TestOutcome {
      test_id: TestId {
        repeat_each_index: 0,
        file: "tests/hero.spec.ts".into(),
        suite: Some("Hero".into()),
        name: "matches snapshot".into(),
        line: Some(10),
        column: None,
        root_path: None,
      },
      status: TestStatus::Failed,
      duration: Duration::from_millis(250),
      attempt: 2,
      max_attempts: 3,
      error: Some(primary_error.clone()),
      errors: vec![primary_error, soft_error],
      steps: sample_steps(),
      snapshots: vec![sample_snapshot()],
      attachments: vec![
        attach("hero-expected.png"),
        attach("hero-actual.png"),
        attach("hero-diff.png"),
      ],
      annotations: vec![
        TestAnnotation::Tag("visual".into()),
        TestAnnotation::Info {
          type_name: "owner".into(),
          description: "ui".into(),
        },
      ],
      project_name: "webkit".into(),
      worker_index: 3,
      start_time: SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
      ..Default::default()
    });

    let json = reporter_event_to_json(&ReporterEvent::TestFinished { outcome }, root.path());
    let out = &json["outcome"];

    assert_eq!(out["workerIndex"].as_u64(), Some(3));
    assert_eq!(out["startedAtMs"].as_i64(), Some(1_700_000_000_000));
    assert_eq!(out["project"].as_str(), Some("webkit"));
    assert_eq!(out["tags"], serde_json::json!(["@visual"]));
    assert_eq!(
      out["annotations"],
      serde_json::json!([{ "type": "owner", "description": "ui" }])
    );
    assert!(
      out["error"]
        .as_str()
        .is_some_and(|e| e.contains("expected 1 to equal 2"))
    );
    assert_eq!(out["errors"].as_array().map(Vec::len), Some(2));
    assert_eq!(out["errors"][0]["location"].as_str(), Some("tests/hero.spec.ts:22:5"));
    assert_eq!(out["errors"][0]["diff"].as_str(), Some("- 1\n+ 2"));
    assert_eq!(out["errors"][0]["errorContext"].as_str(), Some("- heading \"Hero\""));
    assert_eq!(out["errors"][1]["message"].as_str(), Some("soft mismatch"));
    assert_eq!(out["steps"].as_array().map(Vec::len), Some(1));
    assert_eq!(out["steps"][0]["subtitle"].as_str(), Some("https://example.test"));
    assert_eq!(out["steps"][0]["steps"].as_array().map(Vec::len), Some(1));
    assert_eq!(out["steps"][0]["steps"][0]["title"].as_str(), Some("check title"));
    assert_eq!(out["snapshots"].as_array().map(Vec::len), Some(1));
    assert_eq!(out["snapshots"][0]["name"].as_str(), Some("hero.png"));
    assert_eq!(out["snapshots"][0]["status"].as_str(), Some("changed"));
    assert_eq!(out["snapshots"][0]["diffRatio"].as_f64(), Some(0.05));
    assert_eq!(out["snapshots"][0]["expected"].as_str(), Some("hero-expected.png"));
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
