//! Reading a Playwright trace back into a model.
//!
//! The viewer does this in TypeScript (`isomorphic/trace/traceModel.ts`);
//! this is the same shape in Rust, so a trace can be inspected without a
//! browser — `ferridriver trace show` renders from it, and tests assert
//! against it instead of grepping JSON lines.
//!
//! A trace is a set of named entries, either zipped (`trace.zip`) or loose
//! on disk (a recording in progress). Inside them, `<prefix>.trace` and
//! `<prefix>.network` are JSONL event streams; one `<prefix>` is one browser
//! context, and an archive can hold several (the test runner merges its own
//! step stream in beside the browser's).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Where a trace's entries are read from.
pub enum TraceSource {
  /// A `trace.zip` archive.
  Zip(PathBuf),
  /// A directory of loose trace files — what a live recording writes.
  Dir(PathBuf),
}

impl TraceSource {
  /// Classify `path`: a directory is read loose, anything else as an archive.
  ///
  /// # Errors
  ///
  /// Errors when `path` does not exist.
  pub fn open(path: &Path) -> Result<Self, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
      Ok(Self::Dir(path.to_path_buf()))
    } else {
      Ok(Self::Zip(path.to_path_buf()))
    }
  }

  /// Names of every entry, in the form the trace stream references them
  /// (`trace.trace`, `resources/<sha1>`, …).
  ///
  /// # Errors
  ///
  /// Errors when the archive or directory cannot be read.
  pub fn entry_names(&self) -> Result<Vec<String>, String> {
    match self {
      Self::Zip(path) => {
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let zip = zip::ZipArchive::new(file).map_err(|e| format!("{}: {e}", path.display()))?;
        zip
          .file_names()
          .map(|name| name.map(std::borrow::Cow::into_owned))
          .collect::<Result<_, _>>()
          .map_err(|e| format!("{}: {e}", path.display()))
      },
      Self::Dir(dir) => {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(dir)
          .map_err(|e| format!("{}: {e}", dir.display()))?
          .flatten()
        {
          let name = entry.file_name().to_string_lossy().into_owned();
          if entry.path().is_dir() {
            if let Ok(nested) = std::fs::read_dir(entry.path()) {
              names.extend(
                nested
                  .flatten()
                  .map(|e| format!("{name}/{}", e.file_name().to_string_lossy())),
              );
            }
          } else {
            names.push(name);
          }
        }
        Ok(names)
      },
    }
  }

  /// Read one entry, `None` when the trace has no such entry.
  ///
  /// # Errors
  ///
  /// Errors when the entry exists but cannot be read.
  pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
    match self {
      Self::Zip(path) => {
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{}: {e}", path.display()))?;
        let Ok(mut entry) = zip.by_name(name) else {
          return Ok(None);
        };
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).map_err(|e| format!("{name}: {e}"))?;
        Ok(Some(bytes))
      },
      Self::Dir(dir) => match std::fs::read(dir.join(name)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{name}: {e}")),
      },
    }
  }

  fn read_text(&self, name: &str) -> Result<Option<String>, String> {
    Ok(
      self
        .read(name)?
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
    )
  }
}

/// Multi-locator metadata captured alongside an interaction action so a broken
/// selector can be matched deterministically against a newer DOM snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LocatorBundle {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub role: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub label: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub test_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub placeholder: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub text: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub css: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tag: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub landmark: Option<String>,
}

/// Compact structural fingerprint of a single DOM element for deterministic
/// cross-run locator healing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DomFingerprint {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub aria_role: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessible_name: Option<String>,
  #[serde(default)]
  pub tag: String,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub attributes: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ancestor_roles: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub sibling_index: Option<u32>,
}

/// One call recorded in the trace: a browser action, an expect, or a test
/// step, assembled from its `before` / `input` / `after` lines.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Action {
  pub call_id: String,
  pub parent_id: Option<String>,
  pub step_id: Option<String>,
  pub class: String,
  pub method: String,
  pub title: String,
  pub params: serde_json::Value,
  pub page_id: Option<String>,
  pub start_time: f64,
  /// `None` while the action is still running (a live trace, or a crash).
  pub end_time: Option<f64>,
  pub error: Option<ActionError>,
  pub attachments: Vec<Attachment>,
  pub logs: Vec<String>,
  pub stack: Vec<StackFrame>,
  pub point: Option<(f64, f64)>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub locator_bundle: Option<LocatorBundle>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub dom_fingerprint: Option<DomFingerprint>,
}

impl Action {
  /// Wall duration in milliseconds, `None` while still running.
  #[must_use]
  pub fn duration_ms(&self) -> Option<f64> {
    self.end_time.map(|end| (end - self.start_time).max(0.0))
  }

  /// Qualified API call name (for example `Locator.click` or `Expect.toHaveText`).
  #[must_use]
  pub fn api_name(&self) -> String {
    match (self.class.is_empty(), self.method.is_empty()) {
      (false, false) => format!("{}.{}", self.class, self.method),
      (true, false) => self.method.clone(),
      (false, true) => self.class.clone(),
      (true, true) => self.title.clone(),
    }
  }

  /// The target as the script wrote it (`getByRole('button', { name: 'Go' })`),
  /// for actions that took a selector.
  #[must_use]
  pub fn locator(&self) -> Option<String> {
    let selector = self.params.get("selector")?.as_str()?;
    Some(crate::locator_generator::as_locator(selector))
  }

  /// What the viewer shows as the action's name.
  #[must_use]
  pub fn display_title(&self) -> &str {
    if self.title.is_empty() {
      &self.method
    } else {
      &self.title
    }
  }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ActionError {
  pub name: String,
  pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Attachment {
  pub name: String,
  pub content_type: String,
  /// Entry name inside the trace, when the body travels with it.
  pub sha1: Option<String>,
  /// On-disk path, for attachments left outside the trace.
  pub path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StackFrame {
  pub file: String,
  pub line: u32,
  pub column: u32,
}

impl std::fmt::Display for StackFrame {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{}:{}", self.file, self.line)
  }
}

/// A console message recorded from the page.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleMessage {
  pub time: f64,
  pub message_type: String,
  pub text: String,
  pub page_id: Option<String>,
  pub url: String,
  pub line_number: u32,
  pub column_number: u32,
}

/// A page lifecycle event (`page`, `dialog`, `download`, `pageError`, …).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageEvent {
  pub time: f64,
  pub method: String,
  pub params: serde_json::Value,
}

/// A test-level failure written into the trace by the runner.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceError {
  pub message: String,
  pub stack: Vec<StackFrame>,
}

/// One request from the `.network` stream: a HAR entry, with the
/// trace-clock start time Playwright adds to it.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkEntry {
  pub method: String,
  pub url: String,
  /// 0 when no response arrived.
  pub status: u32,
  pub mime_type: String,
  /// Sum of the known phases, in milliseconds.
  pub duration_ms: f64,
  /// When the request started, on the same clock as action times.
  pub start_time: Option<f64>,
  pub timings: NetworkTimings,
  /// Decoded body size, when the body was read.
  pub size: Option<u64>,
  pub protocol: Option<String>,
  pub server_ip: Option<String>,
  pub page_id: Option<String>,
  /// Why the request failed, when it did not get a response.
  pub failure: Option<String>,
  pub request_headers: Vec<Header>,
  pub response_headers: Vec<Header>,
  /// Entry name of the response body inside the trace (`resources/<sha1>`).
  pub body: Option<String>,
}

impl NetworkEntry {
  /// Whether the request failed outright or came back 4xx/5xx.
  #[must_use]
  pub fn failed(&self) -> bool {
    self.status == 0 || self.status >= 400
  }
}

/// HAR phase timings in milliseconds; `None` where the browser reported none
/// (`-1`), which is every phase on Firefox and `WebKit`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkTimings {
  pub dns: Option<f64>,
  pub connect: Option<f64>,
  pub ssl: Option<f64>,
  pub send: Option<f64>,
  pub wait: Option<f64>,
  pub receive: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Header {
  pub name: String,
  pub value: String,
}

/// One film-strip frame: a JPEG of the page at `timestamp` on the action
/// clock.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastFrame {
  pub page_id: String,
  /// Entry name inside the trace (`resources/<pageId>-<epochMs>.jpeg`).
  pub entry: String,
  pub width: u32,
  pub height: u32,
  pub timestamp: f64,
}

/// Everything one browser context contributed to the trace.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextEntry {
  /// The `<prefix>` its streams were named after.
  pub prefix: String,
  pub title: Option<String>,
  pub origin: String,
  pub browser_name: String,
  pub platform: String,
  pub recorder_version: Option<String>,
  pub sdk_language: Option<String>,
  pub wall_time: f64,
  pub monotonic_time: f64,
  pub options: serde_json::Value,
  pub actions: Vec<Action>,
  pub console: Vec<ConsoleMessage>,
  pub events: Vec<PageEvent>,
  pub errors: Vec<TraceError>,
  pub stdout: Vec<String>,
  pub stderr: Vec<String>,
  pub network: Vec<NetworkEntry>,
  pub screencast_frames: Vec<ScreencastFrame>,
  /// Pages seen in the trace, in first-seen order.
  pub pages: Vec<String>,
  /// Page element fingerprints recorded for deterministic locator healing.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub page_elements: Vec<DomFingerprint>,
}

/// A whole trace: one entry per recorded context.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceModel {
  pub contexts: Vec<ContextEntry>,
  /// Whether the trace carries the sources its stacks point at.
  pub has_sources: bool,
}

impl TraceModel {
  /// Parse every context in `source`.
  ///
  /// # Errors
  ///
  /// Errors when the trace holds no `.trace` stream, or an entry cannot be
  /// read.
  pub fn load(source: &TraceSource) -> Result<Self, String> {
    let names = source.entry_names()?;
    let mut prefixes: Vec<String> = names
      .iter()
      .filter_map(|name| name.strip_suffix(".trace").map(ToString::to_string))
      .collect();
    prefixes.sort();
    if prefixes.is_empty() {
      return Err("not a Playwright trace: no .trace stream inside".to_string());
    }
    let has_sources = names
      .iter()
      .any(|name| name.starts_with("src/") || name.contains("src@"));

    let mut contexts = Vec::with_capacity(prefixes.len());
    for prefix in prefixes {
      let trace = source.read_text(&format!("{prefix}.trace"))?.unwrap_or_default();
      let network = source.read_text(&format!("{prefix}.network"))?.unwrap_or_default();
      let mut context = parse_context(&prefix, &trace);
      context.network = parse_network(&network);
      contexts.push(context);
    }
    contexts.sort_by(|a, b| a.wall_time.total_cmp(&b.wall_time));
    Ok(Self { contexts, has_sources })
  }

  /// Actions of every context, ordered by start time — what a reader wants
  /// when the split into contexts does not matter.
  #[must_use]
  pub fn all_actions(&self) -> Vec<&Action> {
    let mut actions: Vec<&Action> = self.contexts.iter().flat_map(|c| c.actions.iter()).collect();
    actions.sort_by(|a, b| a.start_time.total_cmp(&b.start_time));
    actions
  }

  /// Every failure in the trace: failed actions first, then errors the
  /// runner recorded on their own.
  #[must_use]
  pub fn failures(&self) -> Vec<String> {
    let mut failures: Vec<String> = self
      .all_actions()
      .into_iter()
      .filter_map(|action| {
        action
          .error
          .as_ref()
          .map(|e| format!("{}: {}", action.display_title(), e.message))
      })
      .collect();
    failures.extend(
      self
        .contexts
        .iter()
        .flat_map(|c| c.errors.iter().map(|e| e.message.clone())),
    );
    failures
  }
}

/// Assemble one context from its JSONL stream.
fn parse_context(prefix: &str, trace: &str) -> ContextEntry {
  let mut context = ContextEntry {
    prefix: prefix.to_string(),
    ..ContextEntry::default()
  };
  // Actions arrive as separate before / input / after lines that have to be
  // joined by callId; insertion order is kept so a live trace (missing its
  // `after` lines) still reads in call order.
  let mut actions: BTreeMap<String, usize> = BTreeMap::new();
  let mut ordered: Vec<Action> = Vec::new();

  for line in trace.lines().filter(|line| !line.trim().is_empty()) {
    let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
      continue;
    };
    match event
      .get("type")
      .and_then(serde_json::Value::as_str)
      .unwrap_or_default()
    {
      "context-options" => apply_context_options(&mut context, &event),
      "before" => {
        let action = parse_before(&event);
        note_page(&mut context, action.page_id.clone());
        actions.insert(action.call_id.clone(), ordered.len());
        ordered.push(action);
      },
      "input" => {
        if let Some(action) = action_mut(&actions, &mut ordered, &event) {
          action.point = parse_point(&event);
        }
      },
      "after" => {
        if let Some(action) = action_mut(&actions, &mut ordered, &event) {
          apply_after(action, &event);
        }
        if let Some(elements) = parse_dom_fingerprints(event.get("pageElements")) {
          context.page_elements.extend(elements);
        }
      },
      "page-elements" | "dom-fingerprints" => {
        if let Some(elements) = parse_dom_fingerprints(event.get("elements").or_else(|| event.get("pageElements"))) {
          context.page_elements.extend(elements);
        }
      },
      "log" => {
        if let Some(action) = action_mut(&actions, &mut ordered, &event) {
          action.logs.push(string(&event, "message"));
        }
      },
      "console" => context.console.push(parse_console(&event)),
      "event" => {
        let method = string(&event, "method");
        if method == "page" {
          note_page(&mut context, opt_string(&event, "pageId"));
        }
        context.events.push(PageEvent {
          time: number(&event, "time"),
          method,
          params: event.get("params").cloned().unwrap_or(serde_json::Value::Null),
        });
      },
      "error" => context.errors.push(TraceError {
        message: string(&event, "message"),
        stack: parse_stack(event.get("stack")),
      }),
      "stdout" => context.stdout.push(string(&event, "text")),
      "stderr" => context.stderr.push(string(&event, "text")),
      "screencast-frame" => context.screencast_frames.push(ScreencastFrame {
        page_id: string(&event, "pageId"),
        entry: format!("resources/{}", string(&event, "sha1")),
        width: integer(&event, "width"),
        height: integer(&event, "height"),
        timestamp: number(&event, "timestamp"),
      }),
      _ => {},
    }
  }

  context.actions = ordered;
  context
}

fn note_page(context: &mut ContextEntry, page_id: Option<String>) {
  if let Some(page) = page_id
    && !context.pages.contains(&page)
  {
    context.pages.push(page);
  }
}

fn parse_before(event: &serde_json::Value) -> Action {
  Action {
    call_id: string(event, "callId"),
    parent_id: opt_string(event, "parentId"),
    step_id: opt_string(event, "stepId"),
    class: string(event, "class"),
    method: string(event, "method"),
    title: string(event, "title"),
    params: event.get("params").cloned().unwrap_or(serde_json::Value::Null),
    page_id: opt_string(event, "pageId"),
    start_time: number(event, "startTime"),
    stack: parse_stack(event.get("stack")),
    locator_bundle: parse_locator_bundle(event.get("locatorBundle")),
    dom_fingerprint: parse_dom_fingerprint(event.get("domFingerprint")),
    ..Action::default()
  }
}

fn apply_after(action: &mut Action, event: &serde_json::Value) {
  action.end_time = Some(number(event, "endTime"));
  action.error = event.get("error").and_then(|error| {
    Some(ActionError {
      name: error.get("name").and_then(serde_json::Value::as_str)?.to_string(),
      message: error
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string(),
    })
  });
  if action.point.is_none() {
    action.point = parse_point(event);
  }
  if action.locator_bundle.is_none() {
    action.locator_bundle = parse_locator_bundle(event.get("locatorBundle"));
  }
  if action.dom_fingerprint.is_none() {
    action.dom_fingerprint = parse_dom_fingerprint(event.get("domFingerprint"));
  }
  for attachment in event
    .get("attachments")
    .and_then(serde_json::Value::as_array)
    .into_iter()
    .flatten()
  {
    action.attachments.push(Attachment {
      name: string(attachment, "name"),
      content_type: string(attachment, "contentType"),
      sha1: opt_string(attachment, "sha1").or_else(|| opt_string(attachment, "file")),
      path: opt_string(attachment, "path"),
    });
  }
}

fn parse_locator_bundle(value: Option<&serde_json::Value>) -> Option<LocatorBundle> {
  serde_json::from_value(value?.clone()).ok()
}

fn parse_dom_fingerprint(value: Option<&serde_json::Value>) -> Option<DomFingerprint> {
  serde_json::from_value(value?.clone()).ok()
}

fn parse_dom_fingerprints(value: Option<&serde_json::Value>) -> Option<Vec<DomFingerprint>> {
  serde_json::from_value(value?.clone()).ok()
}

fn parse_point(event: &serde_json::Value) -> Option<(f64, f64)> {
  let point = event.get("point")?;
  Some((
    point.get("x").and_then(serde_json::Value::as_f64)?,
    point.get("y").and_then(serde_json::Value::as_f64)?,
  ))
}

fn parse_console(event: &serde_json::Value) -> ConsoleMessage {
  let location = event.get("location");
  ConsoleMessage {
    time: number(event, "time"),
    message_type: string(event, "messageType"),
    text: string(event, "text"),
    page_id: opt_string(event, "pageId"),
    url: location.map_or_default(|location| string(location, "url")),
    line_number: location.map_or_default(|location| integer(location, "lineNumber")),
    column_number: location.map_or_default(|location| integer(location, "columnNumber")),
  }
}

fn action_mut<'a>(
  index: &BTreeMap<String, usize>,
  actions: &'a mut [Action],
  event: &serde_json::Value,
) -> Option<&'a mut Action> {
  let call_id = event.get("callId")?.as_str()?;
  let position = *index.get(call_id)?;
  actions.get_mut(position)
}

fn apply_context_options(context: &mut ContextEntry, event: &serde_json::Value) {
  context.title = opt_string(event, "title").filter(|t| !t.is_empty());
  context.origin = string(event, "origin");
  context.browser_name = string(event, "browserName");
  context.platform = string(event, "platform");
  context.recorder_version = opt_string(event, "playwrightVersion");
  context.sdk_language = opt_string(event, "sdkLanguage");
  context.wall_time = number(event, "wallTime");
  context.monotonic_time = number(event, "monotonicTime");
  context.options = event.get("options").cloned().unwrap_or(serde_json::Value::Null);
}

fn parse_network(network: &str) -> Vec<NetworkEntry> {
  let mut entries = Vec::new();
  for line in network.lines().filter(|line| !line.trim().is_empty()) {
    let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
      continue;
    };
    let Some(snapshot) = event.get("snapshot") else {
      continue;
    };
    let request = snapshot.get("request");
    let response = snapshot.get("response");
    let content = response.and_then(|r| r.get("content"));
    let timings = snapshot.get("timings");
    let phase = |key: &str| {
      timings
        .and_then(|t| t.get(key))
        .and_then(serde_json::Value::as_f64)
        .filter(|value| *value >= 0.0)
    };
    entries.push(NetworkEntry {
      method: request.map_or_default(|r| string(r, "method")),
      url: request.map_or_default(|r| string(r, "url")),
      status: response.map_or_default(|r| integer(r, "status")),
      mime_type: content.map_or_default(|c| string(c, "mimeType")),
      duration_ms: number(snapshot, "time").max(0.0),
      start_time: snapshot.get("_monotonicTime").and_then(serde_json::Value::as_f64),
      timings: NetworkTimings {
        dns: phase("dns"),
        connect: phase("connect"),
        ssl: phase("ssl"),
        send: phase("send"),
        wait: phase("wait"),
        receive: phase("receive"),
      },
      size: content
        .and_then(|c| c.get("size"))
        .and_then(serde_json::Value::as_i64)
        .and_then(|size| u64::try_from(size).ok()),
      protocol: response
        .and_then(|r| opt_string(r, "httpVersion"))
        .filter(|v| !v.is_empty()),
      server_ip: opt_string(snapshot, "serverIPAddress")
        .map(|ip| ip.trim_matches(['[', ']']).to_string())
        .filter(|ip| !ip.is_empty()),
      page_id: opt_string(snapshot, "pageref"),
      failure: opt_string(snapshot, "_failureText").or_else(|| response.and_then(|r| opt_string(r, "_failureText"))),
      request_headers: request.map_or_default(|r| headers(r.get("headers"))),
      response_headers: response.map_or_default(|r| headers(r.get("headers"))),
      body: content
        .and_then(|c| opt_string(c, "_sha1"))
        .map(|sha1| format!("resources/{sha1}")),
    });
  }
  entries
}

fn headers(value: Option<&serde_json::Value>) -> Vec<Header> {
  value.and_then(serde_json::Value::as_array).map_or_default(|headers| {
    headers
      .iter()
      .map(|header| Header {
        name: string(header, "name"),
        value: string(header, "value"),
      })
      .collect()
  })
}

fn parse_stack(value: Option<&serde_json::Value>) -> Vec<StackFrame> {
  value.and_then(serde_json::Value::as_array).map_or_default(|frames| {
    frames
      .iter()
      .map(|frame| StackFrame {
        file: string(frame, "file"),
        line: integer(frame, "line"),
        column: integer(frame, "column"),
      })
      .collect()
  })
}

fn string(value: &serde_json::Value, key: &str) -> String {
  value
    .get(key)
    .and_then(serde_json::Value::as_str)
    .unwrap_or_default()
    .to_string()
}

fn opt_string(value: &serde_json::Value, key: &str) -> Option<String> {
  value
    .get(key)
    .and_then(serde_json::Value::as_str)
    .map(ToString::to_string)
}

fn number(value: &serde_json::Value, key: &str) -> f64 {
  value.get(key).and_then(serde_json::Value::as_f64).unwrap_or_default()
}

/// Integer fields (line numbers, status codes) as written — never rounded
/// off a float, so a malformed value reads as absent instead of as zero-ish.
fn integer(value: &serde_json::Value, key: &str) -> u32 {
  value
    .get(key)
    .and_then(serde_json::Value::as_u64)
    .and_then(|number| u32::try_from(number).ok())
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
  use super::*;

  const TRACE: &str = concat!(
    r#"{"version":8,"type":"context-options","origin":"library","browserName":"chromium","platform":"darwin","wallTime":1000,"monotonicTime":0,"title":"smoke","options":{},"sdkLanguage":"javascript"}"#,
    "\n",
    r#"{"type":"before","callId":"call@1","startTime":10,"class":"Page","method":"goto","title":"page.goto","params":{"url":"http://a"},"pageId":"page@1","stack":[{"file":"/spec.ts","line":4,"column":3}]}"#,
    "\n",
    r#"{"type":"after","callId":"call@1","endTime":60}"#,
    "\n",
    r##"{"type":"before","callId":"call@2","startTime":70,"class":"Locator","method":"click","title":"locator.click","params":{"selector":"#go"},"pageId":"page@1","parentId":"call@1"}"##,
    "\n",
    r##"{"type":"log","callId":"call@2","time":75,"message":"waiting for locator('#go')"}"##,
    "\n",
    r#"{"type":"input","callId":"call@2","point":{"x":12,"y":34}}"#,
    "\n",
    r#"{"type":"after","callId":"call@2","endTime":1070,"error":{"name":"TimeoutError","message":"Timeout 1000ms exceeded"},"attachments":[{"name":"screenshot","contentType":"image/png","sha1":"abc.png"}]}"#,
    "\n",
    r#"{"type":"console","time":80,"messageType":"error","text":"boom","pageId":"page@1","location":{"url":"http://a","lineNumber":2,"columnNumber":1}}"#,
    "\n",
    r#"{"type":"event","time":5,"class":"BrowserContext","method":"page","params":{"pageId":"page@1"},"pageId":"page@1"}"#,
    "\n",
    r#"{"type":"error","message":"expect(received).toBe(expected)","stack":[{"file":"/spec.ts","line":9,"column":1}]}"#,
    "\n",
    r#"{"type":"stdout","timestamp":90,"text":"hello"}"#,
    "\n",
    r#"{"type":"screencast-frame","pageId":"page@1","sha1":"page@1-1.jpeg","width":800,"height":600,"timestamp":20}"#,
    "\n",
  );

  const NETWORK: &str = concat!(
    r#"{"type":"resource-snapshot","snapshot":{"time":12.5,"request":{"method":"GET","url":"http://a/app.js"},"response":{"status":200,"content":{"mimeType":"text/javascript"}}}}"#,
    "\n",
    r#"{"type":"resource-snapshot","snapshot":{"time":3,"request":{"method":"POST","url":"http://a/api"},"response":{"status":500,"content":{"mimeType":"application/json"}}}}"#,
    "\n",
  );

  fn write_trace(dir: &Path, prefix: &str) {
    std::fs::write(dir.join(format!("{prefix}.trace")), TRACE).expect("write trace");
    std::fs::write(dir.join(format!("{prefix}.network")), NETWORK).expect("write network");
  }

  #[test]
  fn reads_a_loose_recording_as_one_context() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_trace(dir.path(), "trace");
    let model = TraceModel::load(&TraceSource::Dir(dir.path().to_path_buf())).expect("model");

    assert_eq!(model.contexts.len(), 1);
    let context = &model.contexts[0];
    assert_eq!(context.browser_name, "chromium");
    assert_eq!(context.title.as_deref(), Some("smoke"));
    assert_eq!(context.pages, vec!["page@1"]);
    assert_eq!(context.screencast_frames.len(), 1);
    assert_eq!(context.screencast_frames[0].entry, "resources/page@1-1.jpeg");
    assert!((context.screencast_frames[0].timestamp - 20.0).abs() < f64::EPSILON);
    assert_eq!(context.console.len(), 1);
    assert_eq!(context.stdout, vec!["hello"]);
    assert_eq!(context.errors.len(), 1);
    assert_eq!(context.network.len(), 2);
    assert!(context.network[1].failed());
  }

  #[test]
  fn joins_action_lines_into_calls() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_trace(dir.path(), "trace");
    let model = TraceModel::load(&TraceSource::Dir(dir.path().to_path_buf())).expect("model");
    let actions = &model.contexts[0].actions;

    assert_eq!(actions.len(), 2);
    assert_eq!(actions[0].display_title(), "page.goto");
    assert_eq!(actions[0].duration_ms(), Some(50.0));
    assert_eq!(
      actions[0].stack.first().map(ToString::to_string).as_deref(),
      Some("/spec.ts:4")
    );

    let click = &actions[1];
    assert_eq!(click.parent_id.as_deref(), Some("call@1"));
    assert_eq!(click.point, Some((12.0, 34.0)));
    assert_eq!(click.logs, vec!["waiting for locator('#go')"]);
    assert_eq!(click.error.as_ref().map(|e| e.name.as_str()), Some("TimeoutError"));
    assert_eq!(click.attachments.first().map(|a| a.name.as_str()), Some("screenshot"));
  }

  #[test]
  fn failures_cover_actions_and_runner_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_trace(dir.path(), "trace");
    let model = TraceModel::load(&TraceSource::Dir(dir.path().to_path_buf())).expect("model");
    let failures = model.failures();
    assert_eq!(failures.len(), 2);
    assert!(failures[0].starts_with("locator.click: Timeout"));
    assert!(failures[1].starts_with("expect("));
  }

  #[test]
  fn network_entries_keep_phases_headers_and_start() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("trace.trace"), TRACE).expect("write trace");
    std::fs::write(
      dir.path().join("trace.network"),
      concat!(
        r#"{"type":"resource-snapshot","snapshot":{"time":40,"_monotonicTime":25.5,"pageref":"page@1","serverIPAddress":"[2606::1]","timings":{"dns":2,"connect":10,"ssl":8,"send":0,"wait":15,"receive":-1},"request":{"method":"GET","url":"https://a/","headers":[{"name":"accept","value":"*/*"}]},"response":{"status":200,"httpVersion":"h2","headers":[{"name":"content-type","value":"text/html"}],"content":{"size":1349,"mimeType":"text/html","_sha1":"b0f.html"}}}}"#,
        "\n",
        r#"{"type":"resource-snapshot","snapshot":{"time":0,"_failureText":"net::ERR_BLOCKED_BY_CLIENT","request":{"method":"POST","url":"https://b/"},"response":{"status":0,"content":{"size":-1,"mimeType":"x-unknown"}}}}"#,
        "\n",
      ),
    )
    .expect("write network");
    let model = TraceModel::load(&TraceSource::Dir(dir.path().to_path_buf())).expect("model");
    let [ok, blocked] = &model.contexts[0].network[..] else {
      panic!("two entries")
    };
    assert_eq!(ok.start_time, Some(25.5));
    assert_eq!(ok.timings.dns, Some(2.0));
    assert_eq!(ok.timings.receive, None);
    assert_eq!(ok.size, Some(1349));
    assert_eq!(ok.protocol.as_deref(), Some("h2"));
    assert_eq!(ok.server_ip.as_deref(), Some("2606::1"));
    assert_eq!(ok.page_id.as_deref(), Some("page@1"));
    assert_eq!(ok.request_headers[0].name, "accept");
    assert_eq!(ok.body.as_deref(), Some("resources/b0f.html"));
    assert!(blocked.failed());
    assert_eq!(blocked.size, None);
    assert_eq!(blocked.failure.as_deref(), Some("net::ERR_BLOCKED_BY_CLIENT"));
  }

  #[test]
  fn an_action_names_its_target_as_a_locator() {
    let action = Action {
      params: serde_json::json!({ "selector": "internal:role=button[name=\"Login\"i]" }),
      ..Action::default()
    };
    assert_eq!(
      action.locator().as_deref(),
      Some("getByRole('button', { name: 'Login' })")
    );
  }

  #[test]
  fn an_unfinished_action_has_no_duration() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
      dir.path().join("live.trace"),
      concat!(
        r#"{"version":8,"type":"context-options","origin":"library","browserName":"chromium","platform":"darwin","wallTime":1,"monotonicTime":0,"options":{}}"#,
        "\n",
        r#"{"type":"before","callId":"call@1","startTime":10,"class":"Locator","method":"click","title":"locator.click","params":{}}"#,
        "\n",
      ),
    )
    .expect("write");
    let model = TraceModel::load(&TraceSource::Dir(dir.path().to_path_buf())).expect("model");
    assert_eq!(model.contexts[0].actions[0].duration_ms(), None);
  }

  #[test]
  fn several_prefixes_are_several_contexts() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_trace(dir.path(), "browser");
    write_trace(dir.path(), "runner");
    let model = TraceModel::load(&TraceSource::Dir(dir.path().to_path_buf())).expect("model");
    assert_eq!(model.contexts.len(), 2);
    assert_eq!(model.all_actions().len(), 4);
  }

  #[test]
  fn a_zip_reads_the_same_as_a_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let zip_path = dir.path().join("trace.zip");
    {
      let file = std::fs::File::create(&zip_path).expect("create");
      let mut writer = zip::ZipWriter::new(file);
      let options = zip::write::SimpleFileOptions::default();
      writer.start_file("trace.trace", options).expect("entry");
      std::io::Write::write_all(&mut writer, TRACE.as_bytes()).expect("write");
      writer.start_file("trace.network", options).expect("entry");
      std::io::Write::write_all(&mut writer, NETWORK.as_bytes()).expect("write");
      writer.start_file("resources/src@1.txt", options).expect("entry");
      std::io::Write::write_all(&mut writer, b"source").expect("write");
      writer.finish().expect("finish");
    }
    let model = TraceModel::load(&TraceSource::open(&zip_path).expect("open")).expect("model");
    assert!(model.has_sources);
    assert_eq!(model.contexts[0].actions.len(), 2);
    assert_eq!(model.contexts[0].network.len(), 2);
  }

  #[test]
  fn a_non_trace_file_is_reported_as_such() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, b"nope").expect("write");
    let error = TraceModel::load(&TraceSource::Dir(dir.path().to_path_buf())).expect_err("must fail");
    assert!(error.contains("no .trace stream"), "{error}");
  }

  #[test]
  fn trace_stream_parses_optional_locator_bundle_and_page_elements() {
    let dir = tempfile::tempdir().expect("tempdir");
    let stream = concat!(
      r#"{"version":8,"type":"context-options","origin":"library","browserName":"chromium","platform":"darwin","wallTime":1,"monotonicTime":0,"options":{}}"#,
      "\n",
      r##"{"type":"before","callId":"call@1","startTime":10,"class":"Locator","method":"click","title":"locator.click","params":{"selector":"#old-id"},"locatorBundle":{"role":"button","name":"Pay Now","testId":"pay-btn","css":"#old-id","landmark":"main"}}"##,
      "\n",
      r#"{"type":"after","callId":"call@1","endTime":50,"error":{"name":"TimeoutError","message":"locator not found"},"pageElements":[{"ariaRole":"button","accessibleName":"Pay Now","tag":"button","attributes":{"data-testid":"pay-btn"},"ancestorRoles":["main"],"siblingIndex":0}]}"#,
      "\n",
    );
    std::fs::write(dir.path().join("trace.trace"), stream).expect("write");
    let model = TraceModel::load(&TraceSource::Dir(dir.path().to_path_buf())).expect("model");
    let ctx = &model.contexts[0];
    let action = &ctx.actions[0];
    assert_eq!(
      action.locator_bundle.as_ref().and_then(|b| b.test_id.as_deref()),
      Some("pay-btn")
    );
    assert_eq!(ctx.page_elements.len(), 1);
    let candidates = crate::heal::rank_heal_candidates(action, &ctx.page_elements);
    assert_eq!(candidates[0].locator, "getByTestId('pay-btn')");
  }
}
