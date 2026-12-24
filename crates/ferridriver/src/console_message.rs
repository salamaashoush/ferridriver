//! `ConsoleMessage` — live handle for page-side `console.*` calls.
//!
//! Mirrors Playwright's client-side `ConsoleMessage` from
//! `packages/playwright-core/src/client/consoleMessage.ts`
//! and its server-side shape from
//! `packages/playwright-core/src/server/console.ts`.
//!
//! `ConsoleMessage` is not the wire shape of a console call: it carries a live `Vec<JSHandle>` for `args()`,
//! a `{url, line, column}` `ConsoleMessageLocation`, the owning
//! `Page` (weak), and a timestamp.
//!
//! Usage:
//!
//! ```no_run
//! # use ferridriver::prelude::*;
//! # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
//! page.on(event::Console, |message| {
//!     println!("[{}] {}", message.type_str(), message.text());
//! });
//! # Ok(())
//! # }
//! ```
//!
//! Lifecycle rules (Playwright-faithful):
//!
//! * When the page fires a `console.*` call, the backend's console
//!   listener builds a live `ConsoleMessage`, stores it in the
//!   per-context console log, and emits it as `PageEvent::Console`.
//! * `args` is `Vec<JSHandle>` — each arg is either a remote-backed
//!   handle (object / array / element / function) or a value-backed
//!   handle (primitive), matching Playwright's dual `JSHandle` shape.
//! * `text()` lazily falls back to `args.map(jsonValue).join(' ')` when
//!   no explicit text was reported by the protocol — matches Playwright's
//!   `server/console.ts::text()` lazy getter.

use std::sync::Arc;

use crate::js_handle::{JSHandle, WeakJSHandle};
use crate::page::Page;

/// `{ url, lineNumber, columnNumber }` source location of the
/// `console.*` call. Matches Playwright's `ConsoleMessageLocation`
/// (`packages/playwright-core/src/server/types.ts`).
/// Defaults to `{ "", 0, 0 }` when the protocol doesn't surface a
/// stack trace.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConsoleMessageLocation {
  pub url: String,
  #[serde(rename = "lineNumber")]
  pub line_number: u32,
  #[serde(rename = "columnNumber")]
  pub column_number: u32,
}

/// One call frame from a `console.*` stack trace (populated from CDP
/// `Runtime.consoleAPICalled` `stackTrace.callFrames`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleStackFrame {
  #[serde(default)]
  pub function_name: String,
  #[serde(default)]
  pub url: String,
  #[serde(default)]
  pub line_number: u32,
  #[serde(default)]
  pub column_number: u32,
}

/// Live console-message handle. Cheaply cloneable — every clone
/// shares the same arguments. Mirrors Playwright's `ConsoleMessage`
/// client class.
#[derive(Clone)]
pub struct ConsoleMessage {
  inner: Arc<ConsoleMessageState>,
}

struct ConsoleMessageState {
  /// `'log' | 'debug' | 'info' | 'error' | 'warning' | 'dir' | ...`
  /// Playwright's `ConsoleMessage.type()` string. `BiDi` reports
  /// `'warn'` which the backend listener remaps to `'warning'`
  /// (matches Playwright's `bidiPage.ts::_onLogEntryAdded`).
  type_str: String,
  /// Explicit text reported by the protocol (CDP doesn't populate
  /// this; `BiDi`'s `timeLog` / `timeEnd` do). `None` means "derive
  /// from args" — `text()` lazily joins `args.map(jsonValue)`.
  text_override: std::sync::OnceLock<String>,
  explicit_text: Option<String>,
  args: Vec<WeakJSHandle>,
  location: ConsoleMessageLocation,
  stack_trace: Vec<ConsoleStackFrame>,
  timestamp: u64,
  /// Weak back-reference to the owning page. `ConsoleMessage::page`
  /// upgrades it; returns `None` if the page has been dropped.
  page: crate::backend::ErasedWeakPage,
  worker: Option<crate::worker::Worker>,
  /// How the protocol describes each of `args`.
  previews: Vec<Option<String>>,
}

/// One argument of a `console.*` call, as a backend reads it off the wire.
pub(crate) struct ConsoleArg {
  pub(crate) backing: crate::js_handle::JSHandleBacking,
  pub(crate) is_node: bool,
  pub(crate) preview: Option<String>,
}

/// A `console.*` call, as a backend reads it off the wire.
pub(crate) struct ConsoleCall {
  pub(crate) kind: String,
  pub(crate) explicit_text: Option<String>,
  pub(crate) args: Vec<ConsoleArg>,
  pub(crate) location: ConsoleMessageLocation,
  pub(crate) stack_trace: Vec<ConsoleStackFrame>,
  pub(crate) timestamp: u64,
}

impl ConsoleMessage {
  /// Construct a new console message. Called by backend console
  /// listeners; user code receives already-built `ConsoleMessage`s via
  /// `page.on("console", cb)` / `page.waitForEvent("console")`.
  #[must_use]
  pub fn new(
    page: &Page,
    type_str: impl Into<String>,
    text: Option<String>,
    args: Vec<JSHandle>,
    location: ConsoleMessageLocation,
    timestamp: u64,
  ) -> Self {
    Self::new_with_stack_trace(page, type_str, text, args, location, timestamp, Vec::new())
  }

  /// Construct a new console message carrying full call frames (e.g. from CDP
  /// `Runtime.consoleAPICalled` `stackTrace.callFrames`).
  #[must_use]
  pub fn new_with_stack_trace(
    page: &Page,
    type_str: impl Into<String>,
    text: Option<String>,
    args: Vec<JSHandle>,
    location: ConsoleMessageLocation,
    timestamp: u64,
    stack_trace: Vec<ConsoleStackFrame>,
  ) -> Self {
    Self {
      inner: Arc::new(ConsoleMessageState {
        type_str: type_str.into(),
        text_override: std::sync::OnceLock::new(),
        explicit_text: text,
        args: args.into_iter().map(|arg| arg.downgrade()).collect(),
        location,
        stack_trace,
        timestamp,
        page: crate::backend::ErasedWeakPage::from_page(page),
        worker: None,
        previews: Vec::new(),
      }),
    }
  }

  /// The message for `call`, made in `page` or in one of its workers.
  pub(crate) fn on_page(page: &Page, worker: Option<crate::worker::Worker>, call: ConsoleCall) -> Self {
    let handle = |backing, is_node| match &worker {
      Some(worker) => JSHandle::from_worker_backing(worker.clone(), backing),
      None => JSHandle::from_backing(page.clone(), backing, is_node),
    };
    let (args, previews) = call
      .args
      .into_iter()
      .map(|arg| (handle(arg.backing, arg.is_node), arg.preview))
      .unzip();
    let mut message = Self::state(
      call.kind,
      call.explicit_text,
      args,
      call.location,
      call.timestamp,
      call.stack_trace,
    );
    message.page = crate::backend::ErasedWeakPage::from_page(page);
    message.previews = previews;
    message.worker = worker;
    Self {
      inner: Arc::new(message),
    }
  }

  /// The message for a `call` made in a service worker, which has no page.
  pub(crate) fn in_service_worker(worker: &crate::worker::Worker, call: ConsoleCall) -> Self {
    let (args, previews) = call
      .args
      .into_iter()
      .map(|arg| (JSHandle::from_worker_backing(worker.clone(), arg.backing), arg.preview))
      .unzip();
    let mut message = Self::state(
      call.kind,
      call.explicit_text,
      args,
      call.location,
      call.timestamp,
      call.stack_trace,
    );
    message.previews = previews;
    message.worker = Some(worker.clone());
    Self {
      inner: Arc::new(message),
    }
  }

  fn state(
    type_str: String,
    explicit_text: Option<String>,
    args: Vec<JSHandle>,
    location: ConsoleMessageLocation,
    timestamp: u64,
    stack_trace: Vec<ConsoleStackFrame>,
  ) -> ConsoleMessageState {
    ConsoleMessageState {
      type_str,
      text_override: std::sync::OnceLock::new(),
      explicit_text,
      args: args.into_iter().map(|arg| arg.downgrade()).collect(),
      location,
      stack_trace,
      timestamp,
      page: crate::backend::ErasedWeakPage::default(),
      worker: None,
      previews: Vec::new(),
    }
  }

  /// Ad-hoc constructor for cases where the owning page isn't
  /// available at build time (worker-scoped consoles, tests). The weak
  /// back-reference is empty; `page()` returns `None`.
  #[must_use]
  pub fn new_detached(
    type_str: impl Into<String>,
    text: Option<String>,
    args: Vec<JSHandle>,
    location: ConsoleMessageLocation,
    timestamp: u64,
  ) -> Self {
    Self::new_detached_with_stack_trace(type_str, text, args, location, timestamp, Vec::new())
  }

  /// Ad-hoc constructor carrying full call frames without an owning page.
  #[must_use]
  pub fn new_detached_with_stack_trace(
    type_str: impl Into<String>,
    text: Option<String>,
    args: Vec<JSHandle>,
    location: ConsoleMessageLocation,
    timestamp: u64,
    stack_trace: Vec<ConsoleStackFrame>,
  ) -> Self {
    Self {
      inner: Arc::new(ConsoleMessageState {
        type_str: type_str.into(),
        text_override: std::sync::OnceLock::new(),
        explicit_text: text,
        args: args.into_iter().map(|arg| arg.downgrade()).collect(),
        location,
        stack_trace,
        timestamp,
        page: crate::backend::ErasedWeakPage::default(),
        worker: None,
        previews: Vec::new(),
      }),
    }
  }

  /// Console-message kind. Playwright: `ConsoleMessage.type(): string`.
  /// The raw string (`"log"`, `"info"`, `"error"`, `"warning"`, ...)
  /// matching Playwright's `ConsoleMessageType` union.
  #[must_use]
  pub fn type_str(&self) -> &str {
    &self.inner.type_str
  }

  /// Text body. Playwright: `ConsoleMessage.text(): string`. If the
  /// protocol reported explicit text, returns it; otherwise lazily
  /// joins the previews of its arguments and caches the result
  /// (matches `server/console.ts::text()` lazy getter).
  #[must_use]
  pub fn text(&self) -> &str {
    if let Some(ref s) = self.inner.explicit_text {
      return s.as_str();
    }
    self
      .inner
      .text_override
      .get_or_init(|| {
        let previews: Vec<String> = (0..self.inner.args.len()).map(|index| self.preview(index)).collect();
        previews.join(" ")
      })
      .as_str()
  }

  /// How argument `index` reads.
  fn preview(&self, index: usize) -> String {
    let described = self.inner.previews.get(index).and_then(Clone::clone);
    described
      .or_else(|| self.inner.args.get(index).map(|arg| preview_arg(arg.backing())))
      .unwrap_or_default()
  }

  /// Live `JSHandle` args. Playwright: `ConsoleMessage.args(): JSHandle[]`.
  /// A message does not hold its page, so those of a page whose every
  /// handle was dropped are gone.
  #[must_use]
  pub fn args(&self) -> Vec<JSHandle> {
    self.inner.args.iter().filter_map(WeakJSHandle::upgrade).collect()
  }

  pub(crate) fn args_count(&self) -> usize {
    self.inner.args.len()
  }

  /// Source location of the `console.*` call site. Playwright:
  /// `ConsoleMessage.location(): { url, lineNumber, columnNumber }`.
  #[must_use]
  pub fn location(&self) -> &ConsoleMessageLocation {
    &self.inner.location
  }

  /// Stack frames recorded at the `console.*` call site (populated on CDP
  /// from `Runtime.consoleAPICalled.stackTrace.callFrames`, empty on backends
  /// that do not report call frames).
  #[must_use]
  pub fn stack_trace(&self) -> &[ConsoleStackFrame] {
    &self.inner.stack_trace
  }

  /// Owning page (weak). Returns `None` if the page has been dropped.
  /// Playwright: `ConsoleMessage.page(): Page | null`.
  #[must_use]
  pub fn page(&self) -> Option<Page> {
    self.inner.page.upgrade()
  }

  /// The worker that logged it. Playwright: `ConsoleMessage.worker():
  /// Worker | null`. Firefox does not say which one, so there it is the
  /// page's worker running the script that logged, if any.
  #[must_use]
  pub fn worker(&self) -> Option<&crate::worker::Worker> {
    self.inner.worker.as_ref()
  }

  /// Wall-clock timestamp (milliseconds since epoch) reported by the
  /// protocol. Playwright: `ConsoleMessage.timestamp(): number`.
  #[must_use]
  pub fn timestamp(&self) -> u64 {
    self.inner.timestamp
  }

  /// Full diagnostic JSON view of this console message, including `type`,
  /// `text`, `location`, `timestamp`, and `stackTrace`.
  #[must_use]
  pub fn to_detail_json(&self) -> serde_json::Value {
    serde_json::json!({
      "type": self.type_str(),
      "text": self.text(),
      "location": self.location(),
      "timestamp": self.timestamp(),
      "stackTrace": self.stack_trace(),
    })
  }

  /// The `args: [{ preview, value }]` array the trace's `console`
  /// event carries (Playwright's `tracing.ts::_onConsoleMessage`:
  /// `args: message.args().map(a => ({ preview: a.toString(), value:
  /// a.rawValue() }))`). `preview` is the handle's string preview;
  /// `value` is the raw serialized value for a primitive-backed handle
  /// and `null` for a remote (object) handle — the recorder runs on
  /// the synchronous event path and must not issue a protocol
  /// round-trip to serialize a live object.
  #[must_use]
  pub fn trace_args(&self) -> Vec<serde_json::Value> {
    self
      .inner
      .args
      .iter()
      .enumerate()
      .map(|(index, h)| {
        let value = match h.backing() {
          crate::js_handle::JSHandleBacking::Value(v) => v.to_json_like().unwrap_or(serde_json::Value::Null),
          crate::js_handle::JSHandleBacking::Remote(_) => serde_json::Value::Null,
        };
        serde_json::json!({ "preview": self.preview(index), "value": value })
      })
      .collect()
  }
}

impl std::fmt::Debug for ConsoleMessage {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ConsoleMessage")
      .field("type", &self.inner.type_str)
      .field("text", &self.text())
      .field("args_count", &self.inner.args.len())
      .field("location", &self.inner.location)
      .field("timestamp", &self.inner.timestamp)
      .finish()
  }
}

/// Stringify a `JSHandle` for the text-fallback join. Value-backed
/// handles render their inline primitive via
/// [`crate::protocol::SerializedValue`]'s `to_json`; remote-backed
/// handles render as `[object Object]` / `[object Array]` / etc. —
/// matches Playwright's `server/console.ts::text()` which calls
/// `JSHandle.preview()` (stringified `Object.prototype.toString` on
/// remote objects).
fn preview_arg(backing: &crate::js_handle::JSHandleBacking) -> String {
  match backing {
    crate::js_handle::JSHandleBacking::Value(v) => match v.to_json_like() {
      Some(serde_json::Value::Null) => "null".to_string(),
      Some(serde_json::Value::Bool(b)) => b.to_string(),
      Some(serde_json::Value::Number(n)) => n.to_string(),
      Some(serde_json::Value::String(s)) => s,
      Some(other) => other.to_string(),
      None => "JSHandle@primitive".to_string(),
    },
    crate::js_handle::JSHandleBacking::Remote(_) => "JSHandle@object".to_string(),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn console_message_exposes_stack_trace_and_detail_json() {
    let location = ConsoleMessageLocation {
      url: "https://example.test/app.js".into(),
      line_number: 41,
      column_number: 12,
    };
    let frames = vec![
      ConsoleStackFrame {
        function_name: "handleClick".into(),
        url: "https://example.test/app.js".into(),
        line_number: 41,
        column_number: 12,
      },
      ConsoleStackFrame {
        function_name: "dispatch".into(),
        url: "https://example.test/framework.js".into(),
        line_number: 108,
        column_number: 4,
      },
    ];
    let msg = ConsoleMessage::new_detached_with_stack_trace(
      "error",
      Some("boom".into()),
      Vec::new(),
      location,
      1_700_000_000_000,
      frames.clone(),
    );
    assert_eq!(msg.stack_trace(), frames.as_slice());

    let detail = msg.to_detail_json();
    assert_eq!(detail["type"], "error");
    assert_eq!(detail["text"], "boom");
    assert_eq!(detail["timestamp"], 1_700_000_000_000_u64);
    assert_eq!(detail["location"]["url"], "https://example.test/app.js");
    assert_eq!(detail["location"]["lineNumber"], 41);
    assert_eq!(detail["stackTrace"][0]["functionName"], "handleClick");
    assert_eq!(detail["stackTrace"][1]["lineNumber"], 108);

    // Default constructor leaves stack_trace empty.
    let plain = ConsoleMessage::new_detached(
      "log",
      Some("hi".into()),
      Vec::new(),
      ConsoleMessageLocation::default(),
      0,
    );
    assert_eq!(plain.stack_trace(), []);
  }
}
