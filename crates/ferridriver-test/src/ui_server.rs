//! Web UI server for `ferridriver bdd --ui` — a localhost app that lists
//! scenarios, streams live run events over a websocket, and serves run
//! artifacts (trace zips, screenshots) over HTTP.
//!
//! The server is transport only: it owns no run state machine. The run
//! loop ([`crate::runner::TestRunner::run_ui`]) publishes the test list
//! and per-run reporter events through [`UiState`], and receives
//! [`UiCommand`]s parsed from websocket clients. Events fan out through a
//! `tokio::sync::broadcast` channel so any number of browser tabs stay in
//! sync; a lagged tab is resynchronized from the state snapshot instead
//! of silently missing updates.

use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Path as UrlPath, Query, State, WebSocketUpgrade};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use tokio::sync::{broadcast, mpsc};

use crate::model::TestPlan;
#[cfg(test)]
use crate::model::{AttachmentBody, TestOutcome};
use crate::reporter::{ReporterEvent, Subscription};
#[cfg(test)]
use crate::ui_wire::encode_url_path;
use crate::ui_wire::{export_live_trace_zip, is_loopback_origin, test_list_json};
pub use crate::ui_wire::{register_live_trace, reporter_event_to_json, start_live_trace_server, unregister_live_trace};

const INDEX_HTML: &str = include_str!("ui_assets/index.html");

/// The trace viewer this server hands out.
///
/// It is `ferridriver-viewer`'s embedded app, not a second copy: this
/// crate used to carry its own `ui_assets/trace_viewer.zip` at
/// playwright-core 1.61.1 while the viewer crate carried 1.62.1, so the
/// same UI arrived at two different versions depending on which entry
/// point opened it, and the wire protocols implemented against the
/// pinned version only matched one of them.
const TRACE_VIEWER: ferridriver_viewer::App = ferridriver_viewer::App::TraceViewer;

/// Command sent from a browser tab to the run loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiCommand {
  RunAll,
  RunFailed,
  RunGrep(String),
  RunTest(String),
  RunFile(String),
  Stop,
}

impl UiCommand {
  /// Parse a client websocket text frame: `{cmd:"runAll"}` |
  /// `{cmd:"runFailed"}` | `{cmd:"runGrep", pattern}` | `{cmd:"runTest", id}` |
  /// `{cmd:"runFile", file}` | `{cmd:"stop"}`.
  #[must_use]
  pub fn parse(text: &str) -> Option<Self> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    match value.get("cmd")?.as_str()? {
      "runAll" => Some(Self::RunAll),
      "runFailed" => Some(Self::RunFailed),
      "runGrep" => Some(Self::RunGrep(value.get("pattern")?.as_str()?.to_string())),
      "runTest" => Some(Self::RunTest(value.get("id")?.as_str()?.to_string())),
      "runFile" => Some(Self::RunFile(value.get("file")?.as_str()?.to_string())),
      "stop" => Some(Self::Stop),
      _ => None,
    }
  }
}

/// Last-known UI state, replayed to tabs that connect (or lag) mid-run.
#[derive(Default)]
struct UiSnapshot {
  /// Latest full `testList` message (statuses baked in at publish time).
  test_list: Option<serde_json::Value>,
  /// Latest status per test id, overlaid onto `test_list` on replay.
  statuses: rustc_hash::FxHashMap<String, String>,
  /// Latest serialized `testFinished` message per test id — without
  /// these, a tab that connects (or lags) after a run has pass/fail
  /// dots but no outcome: no trace link, no error, no attachments.
  outcomes: rustc_hash::FxHashMap<String, String>,
  /// Latest serialized `runFinished` message (header totals).
  last_run: Option<String>,
  watch_status: String,
}

/// Shared server state: broadcast fan-out, command intake, artifact root,
/// and the replay snapshot.
pub struct UiState {
  events: broadcast::Sender<String>,
  commands: mpsc::UnboundedSender<UiCommand>,
  artifacts_root: PathBuf,
  snapshot: std::sync::RwLock<UiSnapshot>,
}

impl UiState {
  fn send(&self, message: &serde_json::Value) {
    let _ = self.events.send(message.to_string());
  }

  /// Publish a fresh test list built from a full plan. Existing statuses
  /// are preserved for tests that survive the rebuild; statuses and
  /// outcomes of tests that no longer exist are dropped — replaying a
  /// removed test's outcome would resurrect it in connecting tabs and
  /// inflate their counts.
  pub fn publish_test_list(&self, plan: &TestPlan) {
    let mut snapshot = self.snapshot.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    let message = test_list_json(plan, &snapshot.statuses);
    prune_to_listed_tests(&mut snapshot, &message);
    snapshot.test_list = Some(message.clone());
    drop(snapshot);
    self.send(&message);
  }

  /// Publish and remember the watch status (`"running"` / `"idle"`).
  /// Returning to idle sweeps tests a cancelled run left in `"running"`
  /// back to `"idle"` so snapshots do not show phantom activity.
  pub fn set_watch_status(&self, status: &str) {
    let mut snapshot = self.snapshot.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    snapshot.watch_status = status.to_string();
    if status == "idle" {
      for value in snapshot.statuses.values_mut() {
        if value == "running" {
          "idle".clone_into(value);
        }
      }
    }
    drop(snapshot);
    self.send(&serde_json::json!({ "type": "watchStatus", "status": status }));
  }

  /// Drain one run's reporter events into the broadcast channel, keeping
  /// the status + outcome snapshot current for late-joining tabs. Step
  /// events are not forwarded: the app's detail pane is the embedded
  /// trace viewer (its Actions panel is the step list), so per-step
  /// frames would only burn serialization and websocket bandwidth —
  /// thousands of dead messages per BDD run.
  pub async fn forward_run_events(self: Arc<Self>, mut subscription: Subscription) {
    while let Some(event) = subscription.rx.recv().await {
      if matches!(event, ReporterEvent::StepStarted(_) | ReporterEvent::StepFinished(_)) {
        continue;
      }
      let message = reporter_event_to_json(&event, &self.artifacts_root);
      self.publish_wire_event(&message);
    }
  }

  /// Publish an already-serialized wire event, keeping the status +
  /// outcome snapshot current for late-joining tabs. Shared by
  /// [`Self::forward_run_events`] and the `ferridriver test --ui`
  /// bridge, whose events arrive as JSON lines from harness processes
  /// rather than as in-process [`ReporterEvent`]s.
  pub fn publish_wire_event(&self, message: &serde_json::Value) {
    let id = message.get("id").and_then(|v| v.as_str());
    match (message.get("type").and_then(|v| v.as_str()), id) {
      (Some("testStarted"), Some(id)) => {
        self
          .snapshot
          .write()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .statuses
          .insert(id.to_string(), "running".to_string());
      },
      (Some("testFinished"), Some(id)) => {
        let status = message
          .get("outcome")
          .and_then(|o| o.get("status"))
          .and_then(|s| s.as_str())
          .unwrap_or("failed")
          .to_string();
        let mut snapshot = self.snapshot.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        snapshot.statuses.insert(id.to_string(), status);
        snapshot.outcomes.insert(id.to_string(), message.to_string());
      },
      (Some("runFinished"), _) => {
        self
          .snapshot
          .write()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .last_run = Some(message.to_string());
      },
      _ => {},
    }
    self.send(message);
  }

  /// Publish a pre-built `testList` message. The `test --ui` bridge
  /// aggregates suites from several harness binaries into one list, so
  /// it cannot use the plan-based [`Self::publish_test_list`]. Known
  /// statuses overlay the incoming list before it is stored and sent;
  /// statuses and outcomes of vanished tests are pruned (see
  /// [`Self::publish_test_list`]).
  pub fn publish_test_list_message(&self, mut message: serde_json::Value) {
    let mut snapshot = self.snapshot.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    overlay_statuses(&mut message, &snapshot.statuses);
    prune_to_listed_tests(&mut snapshot, &message);
    snapshot.test_list = Some(message.clone());
    drop(snapshot);
    self.send(&message);
  }

  /// Notify clients that the in-flight run was cancelled (Stop): no
  /// `runFinished` follows, so tabs reset their running state on this.
  pub fn publish_run_cancelled(&self) {
    self.send(&serde_json::json!({ "type": "runCancelled" }));
  }

  /// Clear stored statuses, outcomes, and last-run totals from the
  /// snapshot and notify all connected tabs so they reset to idle
  /// without restarting the server.
  pub fn clear_results(&self) {
    let mut snapshot = self.snapshot.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    snapshot.statuses.clear();
    snapshot.outcomes.clear();
    snapshot.last_run = None;
    if let Some(ref mut list) = snapshot.test_list {
      reset_list_statuses(list);
    }
    drop(snapshot);
    self.send(&serde_json::json!({ "type": "resultsCleared" }));
  }

  /// Messages that bring a fresh (or lagged) tab up to date: the test
  /// list, every known test outcome, the last run's totals, and the
  /// watch status.
  fn snapshot_messages(&self) -> Vec<String> {
    let snapshot = self.snapshot.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut messages = Vec::with_capacity(3 + snapshot.outcomes.len());
    if let Some(ref list) = snapshot.test_list {
      let mut list = list.clone();
      overlay_statuses(&mut list, &snapshot.statuses);
      messages.push(list.to_string());
    }
    // Skip outcomes of currently-running tests — replaying a previous
    // attempt's `testFinished` after the list would flip the client's
    // "running" state back to finished.
    messages.extend(
      snapshot
        .outcomes
        .iter()
        .filter(|(id, _)| snapshot.statuses.get(*id).is_none_or(|s| s != "running"))
        .map(|(_, message)| message.clone()),
    );
    if let Some(ref last_run) = snapshot.last_run {
      messages.push(last_run.clone());
    }
    let status = if snapshot.watch_status.is_empty() {
      "idle"
    } else {
      snapshot.watch_status.as_str()
    };
    messages.push(serde_json::json!({ "type": "watchStatus", "status": status }).to_string());
    messages
  }
}

/// A running UI server. `state` is shared with the run loop; `commands`
/// yields client commands in arrival order.
pub struct UiServer {
  pub addr: SocketAddr,
  pub state: Arc<UiState>,
  pub commands: mpsc::UnboundedReceiver<UiCommand>,
}

impl UiServer {
  /// Bind `127.0.0.1:<port>` (an ephemeral port when `None`) and serve
  /// the app in a background task.
  ///
  /// # Errors
  ///
  /// Errors if the listener cannot bind.
  pub async fn start(artifacts_root: PathBuf, port: Option<u16>) -> ferridriver::error::Result<Self> {
    use ferridriver::FerriError;

    // Attachment paths arrive absolute (worker absolutizes
    // TestInfo.outputDir), so a relative root would never strip-prefix
    // into a servable `/artifact/` urlPath. Normalize against the same
    // cwd the worker used.
    let artifacts_root = std::path::absolute(&artifacts_root).unwrap_or(artifacts_root);

    let (events, _) = broadcast::channel(4096);
    let (commands_tx, commands_rx) = mpsc::unbounded_channel();
    let state = Arc::new(UiState {
      events,
      commands: commands_tx,
      artifacts_root,
      snapshot: std::sync::RwLock::new(UiSnapshot {
        watch_status: "idle".to_string(),
        ..UiSnapshot::default()
      }),
    });

    let addr = SocketAddr::from(([127, 0, 0, 1], port.unwrap_or(0)));
    let listener = tokio::net::TcpListener::bind(addr)
      .await
      .map_err(|e| FerriError::backend(format!("bind UI server {addr}: {e}")))?;
    let addr = listener
      .local_addr()
      .map_err(|e| FerriError::backend(format!("UI server local_addr: {e}")))?;

    let app = Router::new()
      .route("/", get(index))
      .route("/ws", get(ws_upgrade))
      .route("/artifact/{*path}", get(artifact))
      .route("/live-trace", get(live_trace))
      .route("/trace-viewer", get(trace_viewer_index))
      .route("/trace-viewer/", get(trace_viewer_index))
      .route("/trace-viewer/{*path}", get(trace_viewer_asset))
      .with_state(Arc::clone(&state));
    tokio::spawn(async move {
      let _ = axum::serve(listener, app).await;
    });

    Ok(Self {
      addr,
      state,
      commands: commands_rx,
    })
  }
}

async fn index() -> Html<&'static str> {
  Html(INDEX_HTML)
}

async fn trace_viewer_index() -> Response {
  serve_trace_viewer("index.html")
}

async fn trace_viewer_asset(UrlPath(path): UrlPath<String>) -> Response {
  serve_trace_viewer(&path)
}

/// Serve one embedded trace-viewer file. Correct Content-Type matters:
/// the viewer's service worker (`sw.bundle.js`) is rejected by the
/// browser unless it arrives as JavaScript. Hash-named bundle assets
/// are served immutable; entry points and the service worker are
/// revalidated so a viewer upgrade takes effect on reload.
fn serve_trace_viewer(path: &str) -> Response {
  let key = if path.is_empty() { "index.html" } else { path };
  match TRACE_VIEWER.asset(key) {
    Some(bytes) => {
      let mime = mime_guess::from_path(key).first_or_octet_stream();
      let is_html = Path::new(key)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html"));
      let immutable = !is_html && key != "sw.bundle.js" && key != "manifest.webmanifest";
      let cache = if immutable {
        "public, max-age=31536000, immutable"
      } else {
        "no-cache"
      };
      Response::builder()
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::CACHE_CONTROL, cache)
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    },
    None => StatusCode::NOT_FOUND.into_response(),
  }
}

/// Export a snapshot of a running test's in-progress trace to a zip and
/// serve it. `key` is the test's full name (the same id the client saw
/// on `testStarted`). Returns 404 before the test's trace starts, after
/// it stops, or for an unknown test — the live poller treats 404 as
/// "not recording yet" and keeps trying. The exported zip is a normal
/// Playwright trace the embedded viewer loads via its `postMessage`
/// hook; CORS is open so the viewer (any origin) can consume it.
async fn live_trace(
  headers: axum::http::HeaderMap,
  Query(params): Query<rustc_hash::FxHashMap<String, String>>,
) -> Response {
  let Some(key) = params.get("key") else {
    return StatusCode::BAD_REQUEST.into_response();
  };
  match export_live_trace_zip(key).await {
    Some(bytes) => live_trace_response(&headers, axum::body::Bytes::copy_from_slice(&bytes)),
    None => StatusCode::NOT_FOUND.into_response(),
  }
}

fn live_trace_response(headers: &axum::http::HeaderMap, bytes: axum::body::Bytes) -> Response {
  let mut builder = Response::builder()
    .header(header::CONTENT_TYPE, "application/zip")
    .header(header::CACHE_CONTROL, "no-store")
    .header(header::VARY, "Origin");
  if let Some(origin) = cors_allow_origin(headers) {
    builder = builder.header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
  }
  builder
    .body(Body::from(bytes))
    .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Upgrade a websocket client. Browsers enforce no cross-origin policy
/// on websocket handshakes, so the `Origin` header is checked here: a
/// page served by any non-loopback origin (an external website) must
/// not be able to command runs or read results. Non-browser clients
/// (no `Origin` header) are allowed — they are local processes, which
/// could reach the socket regardless.
async fn ws_upgrade(
  State(state): State<Arc<UiState>>,
  headers: axum::http::HeaderMap,
  ws: WebSocketUpgrade,
) -> Response {
  match headers.get(header::ORIGIN).map(|v| v.to_str()) {
    None => {},
    Some(Ok(origin)) if is_loopback_origin(origin) => {},
    Some(_) => return StatusCode::FORBIDDEN.into_response(),
  }
  ws.on_upgrade(move |socket| client_session(socket, state))
}

/// CORS reflection for artifact/live-trace responses: echo the caller's
/// `Origin` only for loopback origins (the UI app fetching a harness's
/// live-trace server across ports) and trace.playwright.dev (the
/// online viewer loading a trace zip). External origins get no CORS
/// grant.
fn cors_allow_origin(headers: &axum::http::HeaderMap) -> Option<header::HeaderValue> {
  let origin = headers.get(header::ORIGIN)?;
  let text = origin.to_str().ok()?;
  (is_loopback_origin(text) || text == "https://trace.playwright.dev").then(|| origin.clone())
}

async fn client_session(mut socket: WebSocket, state: Arc<UiState>) {
  let mut events = state.events.subscribe();
  for message in state.snapshot_messages() {
    if socket.send(Message::Text(message.into())).await.is_err() {
      return;
    }
  }
  loop {
    tokio::select! {
      event = events.recv() => {
        match event {
          Ok(message) => {
            if socket.send(Message::Text(message.into())).await.is_err() {
              break;
            }
          },
          Err(broadcast::error::RecvError::Lagged(_)) => {
            // Best-effort fan-out dropped frames for this slow tab —
            // resend the snapshot so it reconverges.
            for message in state.snapshot_messages() {
              if socket.send(Message::Text(message.into())).await.is_err() {
                return;
              }
            }
          },
          Err(broadcast::error::RecvError::Closed) => break,
        }
      }
      incoming = socket.recv() => {
        match incoming {
          Some(Ok(Message::Text(text))) => {
            if is_clear_results_cmd(&text) {
              state.clear_results();
            } else if let Some(command) = UiCommand::parse(&text) {
              let _ = state.commands.send(command);
            }
          },
          Some(Ok(Message::Close(_)) | Err(_)) | None => break,
          Some(Ok(_)) => {},
        }
      }
    }
  }
}

/// Serve a file from the run's output directory. The path is confined to
/// the artifacts root (no traversal, no symlink escape); CORS is
/// granted only to loopback origins and trace.playwright.dev (see
/// [`cors_allow_origin`]). Delegates to `tower_http::ServeFile`,
/// which streams from disk and honors `Range` / conditional requests —
/// `<video>` seeking on webm attachments needs 206 partial content.
async fn artifact(
  State(state): State<Arc<UiState>>,
  UrlPath(path): UrlPath<String>,
  request: axum::extract::Request,
) -> Response {
  let Some(full_path) = resolve_artifact_path(&state.artifacts_root, &path) else {
    return StatusCode::NOT_FOUND.into_response();
  };
  let allow_origin = cors_allow_origin(request.headers());
  let served = tower::ServiceExt::oneshot(tower_http::services::ServeFile::new(&full_path), request).await;
  let mut response = match served {
    Ok(response) => response.into_response(),
    Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
  };
  response
    .headers_mut()
    .insert(header::VARY, header::HeaderValue::from_static("Origin"));
  if let Some(origin) = allow_origin {
    response
      .headers_mut()
      .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
  }
  response
}

/// Resolve a client-supplied relative path against the artifacts root.
/// Returns `None` for absolute paths, any `..`/root component, missing
/// files, or canonicalized paths that escape the root (symlinks).
fn resolve_artifact_path(root: &Path, relative: &str) -> Option<PathBuf> {
  let relative = Path::new(relative);
  if relative.is_absolute() {
    return None;
  }
  let mut clean = PathBuf::new();
  for component in relative.components() {
    match component {
      Component::Normal(part) => clean.push(part),
      Component::CurDir => {},
      Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
    }
  }
  if clean.as_os_str().is_empty() {
    return None;
  }
  let canonical_root = root.canonicalize().ok()?;
  let canonical = canonical_root.join(clean).canonicalize().ok()?;
  canonical.starts_with(&canonical_root).then_some(canonical)
}

/// Drop snapshot statuses/outcomes whose test id no longer appears in
/// the `testList` message about to be published.
fn prune_to_listed_tests(snapshot: &mut UiSnapshot, list: &serde_json::Value) {
  let mut live = rustc_hash::FxHashSet::default();
  for suite in list.get("suites").and_then(|s| s.as_array()).into_iter().flatten() {
    for test in suite.get("tests").and_then(|t| t.as_array()).into_iter().flatten() {
      if let Some(id) = test.get("id").and_then(|i| i.as_str()) {
        live.insert(id.to_string());
      }
    }
  }
  snapshot.statuses.retain(|id, _| live.contains(id));
  snapshot.outcomes.retain(|id, _| live.contains(id));
}

/// Whether a client websocket frame requests clearing stored run results.
fn is_clear_results_cmd(text: &str) -> bool {
  serde_json::from_str::<serde_json::Value>(text)
    .ok()
    .and_then(|value| {
      value
        .get("cmd")
        .and_then(|cmd| cmd.as_str())
        .map(|s| s == "clearResults")
    })
    .unwrap_or(false)
}

/// Reset every test's baked-in `status` field in a cached `testList` to
/// `"idle"` so connecting tabs after `clearResults` do not see stale dots.
fn reset_list_statuses(list: &mut serde_json::Value) {
  let Some(suites) = list.get_mut("suites").and_then(|s| s.as_array_mut()) else {
    return;
  };
  for suite in suites {
    let Some(tests) = suite.get_mut("tests").and_then(|t| t.as_array_mut()) else {
      continue;
    };
    for test in tests {
      test["status"] = serde_json::Value::String("idle".to_string());
    }
  }
}

/// Overlay the latest statuses onto a cached `testList` message.
fn overlay_statuses(list: &mut serde_json::Value, statuses: &rustc_hash::FxHashMap<String, String>) {
  let Some(suites) = list.get_mut("suites").and_then(|s| s.as_array_mut()) else {
    return;
  };
  for suite in suites {
    let Some(tests) = suite.get_mut("tests").and_then(|t| t.as_array_mut()) else {
      continue;
    };
    for test in tests {
      let Some(id) = test.get("id").and_then(|i| i.as_str()) else {
        continue;
      };
      if let Some(status) = statuses.get(id) {
        test["status"] = serde_json::Value::String(status.clone());
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use std::time::Duration;

  use super::*;
  use crate::model::{Attachment, TestId, TestStatus};

  fn test_id() -> TestId {
    TestId {
      root_path: None,
      repeat_each_index: 0,
      file: "features/smoke.feature".into(),
      suite: Some("UI smoke".into()),
      name: "blank page".into(),
      line: Some(3),
      column: None,
    }
  }

  #[test]
  fn command_parse_accepts_all_four_commands() {
    assert_eq!(UiCommand::parse(r#"{"cmd":"runAll"}"#), Some(UiCommand::RunAll));
    assert_eq!(UiCommand::parse(r#"{"cmd":"runFailed"}"#), Some(UiCommand::RunFailed));
    assert_eq!(
      UiCommand::parse(r#"{"cmd":"runGrep","pattern":"smoke"}"#),
      Some(UiCommand::RunGrep("smoke".into()))
    );
    assert_eq!(
      UiCommand::parse(r#"{"cmd":"runTest","id":"a > b > c"}"#),
      Some(UiCommand::RunTest("a > b > c".into()))
    );
    assert_eq!(
      UiCommand::parse(r#"{"cmd":"runFile","file":"features/smoke.feature"}"#),
      Some(UiCommand::RunFile("features/smoke.feature".into()))
    );
    assert_eq!(UiCommand::parse(r#"{"cmd":"stop"}"#), Some(UiCommand::Stop));
    assert_eq!(UiCommand::parse(r#"{"cmd":"reboot"}"#), None);
    assert_eq!(UiCommand::parse("not json"), None);
    assert_eq!(UiCommand::parse(r#"{"cmd":"runGrep"}"#), None);
    assert_eq!(UiCommand::parse(r#"{"cmd":"runFile"}"#), None);
  }

  #[test]
  fn idle_transition_sweeps_running_statuses() {
    let (events, _) = tokio::sync::broadcast::channel(16);
    let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
    let state = UiState {
      events,
      commands,
      artifacts_root: PathBuf::from("/tmp"),
      snapshot: std::sync::RwLock::new(UiSnapshot::default()),
    };
    state.snapshot.write().expect("lock").statuses.extend([
      ("a".to_string(), "running".to_string()),
      ("b".to_string(), "passed".to_string()),
    ]);
    state.set_watch_status("idle");
    let snapshot = state.snapshot.read().expect("lock");
    assert_eq!(snapshot.statuses["a"], "idle");
    assert_eq!(snapshot.statuses["b"], "passed");
  }

  #[test]
  fn clear_results_resets_snapshot_and_broadcasts() {
    let (events, mut rx) = tokio::sync::broadcast::channel(16);
    let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
    let state = UiState {
      events,
      commands,
      artifacts_root: PathBuf::from("/tmp"),
      snapshot: std::sync::RwLock::new(UiSnapshot::default()),
    };
    state.publish_test_list_message(serde_json::json!({
      "type": "testList",
      "suites": [{
        "title": "s",
        "file": "f.spec.ts",
        "tests": [{ "id": "f.spec.ts > s > one", "title": "one", "file": "f.spec.ts", "status": "idle" }],
      }],
    }));
    state.publish_wire_event(&serde_json::json!({
      "type": "testFinished",
      "id": "f.spec.ts > s > one",
      "outcome": { "status": "failed", "durationMs": 50 },
    }));
    state.publish_wire_event(&serde_json::json!({
      "type": "runFinished",
      "totals": { "total": 1, "passed": 0, "failed": 1, "skipped": 0, "flaky": 0, "durationMs": 50 },
    }));
    while rx.try_recv().is_ok() {}

    assert!(is_clear_results_cmd(r#"{"cmd":"clearResults"}"#));
    assert!(!is_clear_results_cmd(r#"{"cmd":"runAll"}"#));

    state.clear_results();
    let broadcast: serde_json::Value = serde_json::from_str(&rx.try_recv().expect("broadcast")).expect("json");
    assert_eq!(broadcast["type"].as_str(), Some("resultsCleared"));

    let snapshot = state.snapshot.read().expect("lock");
    assert!(snapshot.statuses.is_empty());
    assert!(snapshot.outcomes.is_empty());
    assert!(snapshot.last_run.is_none());
    drop(snapshot);

    let replayed = state.snapshot_messages();
    assert_eq!(replayed.len(), 2, "only testList + watchStatus should replay");
    let list: serde_json::Value = serde_json::from_str(&replayed[0]).expect("list json");
    assert_eq!(list["suites"][0]["tests"][0]["status"].as_str(), Some("idle"));
  }

  #[test]
  fn loopback_origins_allowed_external_rejected() {
    assert!(is_loopback_origin("http://127.0.0.1:8080"));
    assert!(is_loopback_origin("http://localhost:3000"));
    assert!(is_loopback_origin("http://localhost"));
    assert!(is_loopback_origin("http://[::1]:9000"));
    assert!(is_loopback_origin("http://[::1]"));
    assert!(!is_loopback_origin("https://evil.example"));
    assert!(!is_loopback_origin("https://localhost.evil.example"));
    assert!(!is_loopback_origin("http://192.168.1.10:8080"));
    assert!(!is_loopback_origin("null"));
    assert!(!is_loopback_origin("file://localhost"));
  }

  #[test]
  fn cors_reflects_loopback_and_trace_viewer_origins_only() {
    let mut headers = axum::http::HeaderMap::new();
    assert!(cors_allow_origin(&headers).is_none(), "no Origin, no grant");

    headers.insert(header::ORIGIN, "http://127.0.0.1:4242".parse().expect("value"));
    let allowed = cors_allow_origin(&headers).expect("loopback origin allowed");
    assert_eq!(allowed.to_str().ok(), Some("http://127.0.0.1:4242"));

    headers.insert(header::ORIGIN, "https://trace.playwright.dev".parse().expect("value"));
    assert!(cors_allow_origin(&headers).is_some());

    headers.insert(header::ORIGIN, "https://evil.example".parse().expect("value"));
    assert!(cors_allow_origin(&headers).is_none());
  }

  #[test]
  fn snapshot_prunes_state_of_removed_tests() {
    let mut snapshot = UiSnapshot::default();
    snapshot.statuses.insert("kept".to_string(), "passed".to_string());
    snapshot.statuses.insert("gone".to_string(), "failed".to_string());
    snapshot
      .outcomes
      .insert("gone".to_string(), r#"{"type":"testFinished","id":"gone"}"#.to_string());
    let list = serde_json::json!({
      "type": "testList",
      "suites": [{ "title": "s", "file": "f", "tests": [{ "id": "kept", "title": "kept", "status": "idle" }] }],
    });
    prune_to_listed_tests(&mut snapshot, &list);
    assert!(snapshot.statuses.contains_key("kept"));
    assert!(!snapshot.statuses.contains_key("gone"));
    assert!(snapshot.outcomes.is_empty(), "removed test's outcome must not replay");
  }

  #[test]
  fn artifact_path_rejects_traversal_and_absolute_paths() {
    let root = tempfile::tempdir().expect("tempdir");
    let nested = root.path().join("suite").join("test");
    std::fs::create_dir_all(&nested).expect("mkdir");
    std::fs::write(nested.join("trace.zip"), b"zip").expect("write");
    std::fs::write(root.path().join("top.txt"), b"top").expect("write");

    let ok = resolve_artifact_path(root.path(), "suite/test/trace.zip").expect("valid path resolves");
    assert!(ok.ends_with("trace.zip"));
    assert!(resolve_artifact_path(root.path(), "top.txt").is_some());

    assert!(resolve_artifact_path(root.path(), "../top.txt").is_none());
    assert!(resolve_artifact_path(root.path(), "suite/../../top.txt").is_none());
    assert!(resolve_artifact_path(root.path(), "/etc/passwd").is_none());
    assert!(resolve_artifact_path(root.path(), "").is_none());
    assert!(resolve_artifact_path(root.path(), "suite/test/missing.zip").is_none());
  }

  #[test]
  fn artifact_path_rejects_symlink_escape() {
    let root = tempfile::tempdir().expect("tempdir");
    let outside = tempfile::tempdir().expect("tempdir");
    std::fs::write(outside.path().join("secret.txt"), b"secret").expect("write");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), root.path().join("link.txt")).expect("symlink");
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(outside.path().join("secret.txt"), root.path().join("link.txt"))
      .expect("symlink");
    assert!(resolve_artifact_path(root.path(), "link.txt").is_none());
  }

  #[test]
  fn url_path_encoding_preserves_slashes_and_escapes_spaces() {
    assert_eq!(encode_url_path("a/b.zip"), "a/b.zip");
    assert_eq!(
      encode_url_path("smoke.feature > UI > blank/t-attempt1.trace.zip"),
      "smoke.feature%20%3E%20UI%20%3E%20blank/t-attempt1.trace.zip"
    );
  }

  #[test]
  fn test_finished_maps_outcome_with_artifact_url() {
    let root = tempfile::tempdir().expect("tempdir");
    let trace_path = root.path().join("key with space").join("t-attempt1.trace.zip");
    let outcome = std::sync::Arc::new(TestOutcome {
      test_id: test_id(),
      status: TestStatus::Passed,
      duration: Duration::from_millis(1234),
      attempt: 1,
      max_attempts: 1,
      error: None,
      attachments: vec![Attachment {
        name: "trace".into(),
        content_type: "application/zip".into(),
        body: AttachmentBody::Path(trace_path),
        step_id: None,
      }],
      ..Default::default()
    });
    let event = ReporterEvent::TestFinished { outcome };
    let json = reporter_event_to_json(&event, root.path());

    assert_eq!(json["type"].as_str(), Some("testFinished"));
    assert_eq!(
      json["id"].as_str(),
      Some("features/smoke.feature > UI smoke > blank page")
    );
    assert_eq!(json["outcome"]["status"].as_str(), Some("passed"));
    assert_eq!(json["outcome"]["durationMs"].as_u64(), Some(1234));
    assert!(json["outcome"]["error"].is_null());
    let attachment = &json["outcome"]["attachments"][0];
    assert_eq!(attachment["name"].as_str(), Some("trace"));
    assert_eq!(attachment["contentType"].as_str(), Some("application/zip"));
    assert_eq!(
      attachment["urlPath"].as_str(),
      Some("/artifact/key%20with%20space/t-attempt1.trace.zip")
    );
  }

  #[test]
  fn run_finished_maps_totals() {
    let event = ReporterEvent::RunFinished {
      status: crate::reporter::RunStatus::Passed,
      total: 5,
      passed: 3,
      failed: 1,
      skipped: 1,
      flaky: 0,
      duration: Duration::from_secs(2),
    };
    let json = reporter_event_to_json(&event, Path::new("/tmp"));
    assert_eq!(json["type"].as_str(), Some("runFinished"));
    assert_eq!(json["totals"]["total"].as_u64(), Some(5));
    assert_eq!(json["totals"]["passed"].as_u64(), Some(3));
    assert_eq!(json["totals"]["failed"].as_u64(), Some(1));
    assert_eq!(json["totals"]["skipped"].as_u64(), Some(1));
    assert_eq!(json["totals"]["durationMs"].as_u64(), Some(2000));
  }

  #[test]
  fn step_events_map_ids_and_durations() {
    let started = ReporterEvent::StepStarted(std::sync::Arc::new(crate::reporter::StepStartedEvent {
      project: String::new(),
      test_id: test_id(),
      step_id: "s1".into(),
      parent_step_id: None,
      title: "Given a blank page".into(),
      category: crate::model::StepCategory::TestStep,
      location: None,
      subtitle: None,
      params: None,
    }));
    let json = reporter_event_to_json(&started, Path::new("/tmp"));
    assert_eq!(json["type"].as_str(), Some("stepStarted"));
    assert_eq!(json["stepId"].as_str(), Some("s1"));
    assert!(json["parentStepId"].is_null());
    assert_eq!(json["category"].as_str(), Some("test.step"));

    let finished = ReporterEvent::StepFinished(std::sync::Arc::new(crate::reporter::StepFinishedEvent {
      project: String::new(),
      test_id: test_id(),
      step_id: "s1".into(),
      title: "Given a blank page".into(),
      category: crate::model::StepCategory::TestStep,
      duration: Duration::from_millis(88),
      error: Some("boom".into()),
      metadata: None,
      annotations: Vec::new(),
    }));
    let json = reporter_event_to_json(&finished, Path::new("/tmp"));
    assert_eq!(json["type"].as_str(), Some("stepFinished"));
    assert_eq!(json["durationMs"].as_u64(), Some(88));
    assert_eq!(json["error"].as_str(), Some("boom"));
  }
}
