//! Wire protocol for the session socket.
//!
//! A client sends one [`Command`] frame. The server answers with zero or more
//! [`ServerFrame::Event`] frames while the command runs, then exactly one
//! [`ServerFrame::Response`]. Frames are JSON values terminated by a single NUL
//! (`\x00`) byte — the same framing ferridriver already speaks to `WebKit`'s
//! inspector pipe, chosen here for the same reasons: compact, dependency-free,
//! and trivially debuggable with `socat`/`nc`.
//!
//! The protocol is deliberately verb-agnostic: the [`Command::verb`] string
//! and free-form [`Command::args`] object are interpreted by the host's
//! [`crate::Dispatcher`]. A bound browser's main verb is `run`, whose args
//! are a [`ScriptRequest`] — anything a script can express goes through
//! it. The other verbs carry what a script cannot do well: a stream of
//! screencast frames ([`SCREENCAST_VERB`]), input relayed one event at a
//! time with no compile step ([`INPUT_VERB`]), the choice of the page both
//! of those follow ([`PAGE_SELECT_VERB`]), and a recorder whose actions
//! arrive as they happen ([`RECORDER_START_VERB`] and its siblings).
//!
//! Each context has one selected page, which `run`, `input` without a
//! `page` and the screencast act on. It changes only when asked: a page a
//! page opens (a popup) is listed and selected only when the context has no
//! other, and when the selected page closes the first page left is selected,
//! as Playwright's dashboard attaches `context.pages()[0]`.
//!
//! A command answers in order on its connection, and a long-running one
//! (`screencast`, `recorder.start`) holds its connection until it ends, so
//! a client watching and driving at once uses one connection per stream.
//! Hanging up ends a stream.

use std::collections::BTreeMap;

pub use ferridriver::annotate::{
  AnnotateOptions, AnnotationBatch, PinInput, PinPatch, PointInspectResult, StagedPinView, VerifyOptions, VerifyReport,
};
pub use ferridriver::picker::{NativePicker, NativePickerOption};
use serde::{Deserialize, Serialize};

/// A single request from a client to a session server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Command {
  /// Correlates the response to this request. The client assigns it; the
  /// server echoes it back. Sequential per connection.
  pub id: u64,
  /// The action to perform — [`RUN_VERB`] for a bound browser. Interpreted by
  /// the host [`crate::Dispatcher`].
  pub verb: String,
  /// Browser context within the bound browser to act on. `None` targets the
  /// session's default context. Mirrors the `:context` half of an MCP
  /// session key.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub context: Option<String>,
  /// Verb-specific arguments. Shape is the verb's contract, validated by the
  /// dispatcher, not here.
  #[serde(default)]
  pub args: serde_json::Value,
}

impl Command {
  /// Build a command with no context and the given args.
  pub fn new(id: u64, verb: impl Into<String>, args: serde_json::Value) -> Self {
    Self {
      id,
      verb: verb.into(),
      context: None,
      args,
    }
  }

  /// Set the target context (builder style).
  #[must_use]
  pub fn with_context(mut self, context: Option<String>) -> Self {
    self.context = context;
    self
  }
}

/// Run a script against the bound browser.
pub const RUN_VERB: &str = "run";
pub const CLOSE_VERB: &str = "session.close";
/// The first command on a connection to a token-protected endpoint; args
/// `{"token": "..."}`. Any other first command is refused.
pub const AUTH_VERB: &str = "session.auth";
/// Dispatch one [`InputEvent`] to a page of the context; args are an
/// [`InputRequest`].
pub const INPUT_VERB: &str = "input";
/// Select a page of the context, the one `input` without a `page` and the
/// screencast follow; args are a [`PageSelectRequest`], the response text
/// the context's pages ([`PageEntry`] list) once it is selected.
pub const PAGE_SELECT_VERB: &str = "page.select";
/// Stream the selected page's [`EventPayload::Frame`]s, following the
/// selection, and the context's [`EventPayload::Pages`] whenever they
/// change, until the client hangs up or no page is left; args are a
/// [`ScreencastRequest`].
pub const SCREENCAST_VERB: &str = "screencast";
/// Acknowledge screencast frames flushed by the client up to a sequence
/// number for adaptive congestion pacing; args are a [`ScreencastAckRequest`].
pub const SCREENCAST_ACK_VERB: &str = "screencast.ack";
/// Update the active screencast's target dimensions, JPEG quality, or pause
/// state (`0x0` pauses frame emission while keeping the stream subscribed);
/// args are a [`ScreencastResizeRequest`].
pub const SCREENCAST_RESIZE_VERB: &str = "screencast.resize";
/// Apply runtime emulation overrides mid-session across the active context or
/// a named page; args are an [`EmulationPatch`], response is an
/// [`EmulationResult`].
pub const EMULATION_SET_VERB: &str = "emulation.set";
/// Hit-test a native `<select>` element at viewport coordinates `(x, y)`
/// across nested iframes; args are a [`PickerHitTestRequest`], response is a
/// [`NativePicker`] or JSON `null`.
pub const PICKER_HIT_TEST_VERB: &str = "picker.hit_test";
/// Select an option on a native `<select>` element at `(x, y)` and dispatch
/// `input` + `change` events; args are a [`PickerSelectRequest`], response is
/// a [`PickerSelectResult`].
pub const PICKER_SELECT_VERB: &str = "picker.select";
/// Drive browser chrome navigation and tabs (`navigate`, `back`, `forward`,
/// `reload`, `new_tab`, `close_tab`); args are a [`ChromeAction`], response is
/// a [`ChromeResult`].
pub const CHROME_VERB: &str = "chrome";
/// Stream secret-redacted [`EventPayload::Evidence`] entries (`console`,
/// `network`, `navigation`) for the context until the client hangs up or the
/// context closes; args are an [`EvidenceSubscribeRequest`].
pub const EVIDENCE_SUBSCRIBE_VERB: &str = "evidence.subscribe";
/// Record the context's pages and their frames, streaming
/// [`EventPayload::Recorded`] and [`EventPayload::RecorderMode`] until
/// [`RECORDER_STOP_VERB`] or a hang-up; args are a [`RecorderStartRequest`],
/// the response a [`RecordingResult`].
pub const RECORDER_START_VERB: &str = "recorder.start";
/// End the context's recording; answers with its [`RecordingResult`].
pub const RECORDER_STOP_VERB: &str = "recorder.stop";
/// Change what the next click on the recorded page means; args are a
/// [`RecorderModeRequest`].
pub const RECORDER_MODE_VERB: &str = "recorder.mode";
/// Record an assertion about the page itself; args are a
/// [`RecorderAssertRequest`], the response the recorded action.
pub const RECORDER_ASSERT_VERB: &str = "recorder.assert";
/// Make a recorded step's value a secret; args are a
/// [`RecorderSecretRequest`], the response `{"name": ..., "steps": [...]}`,
/// the indices of the steps rewritten.
pub const RECORDER_SECRET_VERB: &str = "recorder.secret";
/// Record an explicit navigation (e.g. from a live session's address bar);
/// args are a [`RecorderNavigateRequest`], the response the recorded action.
pub const RECORDER_NAVIGATE_VERB: &str = "recorder.navigate";
/// Pure-CDP hover/point inspection for remote visual annotation at viewport
/// coordinates `(x, y)`; args are an [`AnnotateInspectRequest`], response is a
/// [`PointInspectResult`] or JSON `null`.
pub const ANNOTATE_INSPECT_VERB: &str = "annotate.inspect";
/// Stage an annotation pin on the target page via pure-CDP resolution and
/// 3-tier provenance; args are an [`AnnotatePinRequest`] (or plain
/// [`PinInput`]), response is a [`StagedPinView`].
pub const ANNOTATE_PIN_VERB: &str = "annotate.pin";
/// Apply an incremental [`PinPatch`] to a staged annotation pin; args are an
/// [`AnnotatePinUpdateRequest`], response is the updated [`StagedPinView`].
pub const ANNOTATE_PIN_UPDATE_VERB: &str = "annotate.pin_update";
/// Delete a staged annotation pin by `pinId`; args are an
/// [`AnnotatePinDeleteRequest`], response is an [`AnnotatePinDeleteResult`].
pub const ANNOTATE_PIN_DELETE_VERB: &str = "annotate.pin_delete";
/// Clear all staged annotation pins on the target page; args are an
/// [`AnnotateClearRequest`] (or `{}`), response is an [`AnnotateClearResult`].
pub const ANNOTATE_CLEAR_VERB: &str = "annotate.clear";
/// Finalize staged annotation pins or submit a one-shot list of pins into an
/// [`AnnotationBatch`]; args are an [`AnnotateSubmitRequest`].
pub const ANNOTATE_SUBMIT_VERB: &str = "annotate.submit";
/// Run Mode C closed-loop visual verification on a stored annotation batch;
/// args are an [`AnnotateVerifyRequest`], response is a [`VerifyReport`].
pub const ANNOTATE_VERIFY_VERB: &str = "annotate.verify";

/// One input event for [`INPUT_VERB`]. Coordinates are CSS pixels in the
/// page's viewport, the space a screencast frame depicts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
  MouseMove {
    x: f64,
    y: f64,
  },
  /// `button` is `left` (default), `right` or `middle`. `click_count` is
  /// the press's place in a run of clicks: 2 for the second press of a
  /// double click, which is what makes the page see `dblclick`.
  MouseDown {
    x: f64,
    y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    button: Option<String>,
    #[serde(default = "first_click")]
    click_count: u32,
  },
  MouseUp {
    x: f64,
    y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    button: Option<String>,
    #[serde(default = "first_click")]
    click_count: u32,
  },
  /// Scrolls whatever is under `(x, y)`.
  MouseWheel {
    x: f64,
    y: f64,
    #[serde(default)]
    delta_x: f64,
    #[serde(default)]
    delta_y: f64,
  },
  /// A key by its DOM `key` name (`a`, `Enter`, `Shift`), held until
  /// [`InputEvent::KeyUp`].
  KeyDown {
    key: String,
  },
  KeyUp {
    key: String,
  },
  /// Text entered as an IME would, with no key events.
  InsertText {
    text: String,
  },
}

fn first_click() -> u32 {
  1
}

/// [`INPUT_VERB`]'s arguments: the event's own fields, and beside them an
/// optional `page`, the target id of the page the event goes to (the main
/// frame id, which on Chromium is the CDP target id). Without one the event
/// goes to the context's selected page, which a popup never becomes by
/// opening while another page is open: [`PAGE_SELECT_VERB`] moves it.
///
/// `{"type": "mouse_down", "x": 10, "y": 20, "page": "8E1A..."}`
#[derive(Debug, Clone, PartialEq)]
pub struct InputRequest {
  pub event: InputEvent,
  pub page: Option<String>,
}

impl Serialize for InputRequest {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    let mut value = serde_json::to_value(&self.event).map_err(serde::ser::Error::custom)?;
    if let (Some(page), Some(fields)) = (&self.page, value.as_object_mut()) {
      fields.insert("page".into(), page.clone().into());
    }
    value.serialize(serializer)
  }
}

// By hand rather than `#[serde(flatten)]`: a flattened float does not
// decode where `serde_json`'s `arbitrary_precision` is on, and every
// pointer coordinate is one.
impl<'de> Deserialize<'de> for InputRequest {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    use serde::de::Error as _;
    let mut value = serde_json::Value::deserialize(deserializer)?;
    let page = match value.as_object_mut().and_then(|fields| fields.remove("page")) {
      None | Some(serde_json::Value::Null) => None,
      Some(serde_json::Value::String(page)) => Some(page),
      Some(other) => return Err(D::Error::custom(format!("`page` is a target id string, not {other}"))),
    };
    let event = InputEvent::deserialize(value).map_err(D::Error::custom)?;
    Ok(Self { event, page })
  }
}

/// [`PAGE_SELECT_VERB`]'s arguments: the target id of the page to select,
/// as [`InputRequest::page`] names one.
///
/// `{"page": "8E1A..."}`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSelectRequest {
  pub page: String,
}

/// One open page of a context, as [`EventPayload::Pages`] and
/// [`PAGE_SELECT_VERB`] list it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageEntry {
  /// The target id [`InputRequest::page`] and [`PageSelectRequest::page`]
  /// take.
  pub page: String,
  pub url: String,
  #[serde(default)]
  pub title: String,
  /// The page `input` without a `page`, a `run` and the screencast act on.
  #[serde(default)]
  pub selected: bool,
}

/// Image encoding of a screencast [`EventPayload::Frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameFormat {
  #[default]
  Jpeg,
  Png,
}

impl FrameFormat {
  #[must_use]
  pub const fn is_default(self) -> bool {
    matches!(self, Self::Jpeg)
  }
}

#[expect(
  clippy::trivially_copy_pass_by_ref,
  reason = "serde skip_serializing_if passes the field by reference"
)]
const fn is_default_frame_format(format: &FrameFormat) -> bool {
  format.is_default()
}

/// Adaptive screencast JPEG quality tier chosen from uplink congestion
/// hysteresis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityTier {
  #[default]
  Normal,
  Low,
}

#[expect(
  clippy::trivially_copy_pass_by_ref,
  reason = "serde skip_serializing_if passes the field by reference"
)]
const fn is_zero_u64(v: &u64) -> bool {
  *v == 0
}

const fn default_true() -> bool {
  true
}

const fn default_max_evidence_text() -> usize {
  4000
}

/// [`SCREENCAST_VERB`]'s arguments. Frames are JPEG, scaled down to fit
/// `max_width` x `max_height`; unset bounds default to the viewport.
///
/// Accepts both `snake_case` and `camelCase` keys for all optional fields so
/// existing clients continue working unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreencastRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub quality: Option<u8>,
  /// Congested-tier JPEG quality when [`Self::adaptive`] is enabled (default 52).
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "lowQuality")]
  pub low_quality: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "maxWidth")]
  pub max_width: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "maxHeight")]
  pub max_height: Option<u32>,
  /// Enable congestion-based quality hysteresis and ack pacing.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub adaptive: bool,
  /// Emit a lossless PNG settle frame after motion stops.
  #[serde(default, skip_serializing_if = "std::ops::Not::not", alias = "settlePng")]
  pub settle_png: bool,
  /// Idle delay before capturing a settle PNG (default 220 ms).
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "settleDelayMs")]
  pub settle_delay_ms: Option<u64>,
  /// Drop a settle PNG if encoded bytes exceed this cap (default 2 MiB).
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "maxSettleBytes")]
  pub max_settle_bytes: Option<usize>,
  /// Max deferral waiting for [`SCREENCAST_ACK_VERB`] before self-pacing
  /// (default 50 ms).
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "ackPacingMs")]
  pub ack_pacing_ms: Option<u64>,
}

/// [`SCREENCAST_ACK_VERB`]'s arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastAckRequest {
  /// Highest frame sequence number flushed by the client to its viewer.
  pub seq: u64,
}

/// [`SCREENCAST_RESIZE_VERB`]'s arguments. Passing `0x0` (or `paused: true`)
/// pauses frame emission while keeping the screencast stream subscribed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastResizeRequest {
  #[serde(alias = "max_width")]
  pub max_width: u32,
  #[serde(alias = "max_height")]
  pub max_height: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub quality: Option<u8>,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub paused: bool,
}

impl ScreencastResizeRequest {
  /// Whether this resize request pauses frame emission (`0x0` or `paused: true`).
  #[must_use]
  pub const fn is_paused(&self) -> bool {
    self.paused || self.max_width == 0 || self.max_height == 0
  }
}

/// Logical CSS viewport dimensions for [`EmulationPatch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewportSize {
  pub width: u32,
  pub height: u32,
}

/// Emulated screen geometry and device characteristics for [`EmulationPatch`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenPatch {
  pub width: u32,
  pub height: u32,
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "device_scale_factor")]
  pub device_scale_factor: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "is_mobile")]
  pub is_mobile: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "has_touch")]
  pub has_touch: Option<bool>,
}

/// Geographic location override for [`EmulationPatch`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GeolocationPatch {
  pub latitude: f64,
  pub longitude: f64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accuracy: Option<f64>,
}

/// [`EMULATION_SET_VERB`]'s arguments: partial mid-session emulation update.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmulationPatch {
  /// Optional target id of a single page to update. When absent, applies to
  /// all open pages in the context and persists for newly opened pages.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
  /// Playwright device preset name (e.g. `"iPhone 15"`). Explicit fields in
  /// this patch override the preset's defaults.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<ViewportSize>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub screen: Option<ScreenPatch>,
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "device_scale_factor")]
  pub device_scale_factor: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "is_mobile")]
  pub is_mobile: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "has_touch")]
  pub has_touch: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "user_agent")]
  pub user_agent: Option<String>,
  /// `"light"`, `"dark"`, `"no-preference"`, or `"null"` / `""` to clear.
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "color_scheme")]
  pub color_scheme: Option<String>,
  /// `"reduce"`, `"no-preference"`, or `"null"` / `""` to clear.
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "reduced_motion")]
  pub reduced_motion: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub locale: Option<String>,
  #[serde(
    default,
    skip_serializing_if = "Option::is_none",
    alias = "timezoneId",
    alias = "timezone_id"
  )]
  pub timezone: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub geolocation: Option<GeolocationPatch>,
  #[serde(default, skip_serializing_if = "std::ops::Not::not", alias = "clear_geolocation")]
  pub clear_geolocation: bool,
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "extra_http_headers")]
  pub extra_http_headers: Option<BTreeMap<String, String>>,
}

/// Structured response for [`EMULATION_SET_VERB`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmulationResult {
  pub applied: Vec<String>,
  pub unsupported: Vec<String>,
}

/// [`PICKER_HIT_TEST_VERB`]'s arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerHitTestRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
  pub x: f64,
  pub y: f64,
}

/// [`PICKER_SELECT_VERB`]'s arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerSelectRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
  pub x: f64,
  pub y: f64,
  pub index: usize,
}

/// Response for [`PICKER_SELECT_VERB`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerSelectResult {
  pub selected: bool,
}

/// [`ANNOTATE_INSPECT_VERB`]'s arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotateInspectRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
  pub x: f64,
  pub y: f64,
}

/// [`ANNOTATE_PIN_VERB`]'s arguments: a [`PinInput`] alongside optional `page`
/// target id and [`AnnotateOptions`].
#[derive(Debug, Clone)]
pub struct AnnotatePinRequest {
  pub input: PinInput,
  pub page: Option<String>,
  pub options: Option<AnnotateOptions>,
}

impl Serialize for AnnotatePinRequest {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    let mut value = serde_json::to_value(&self.input).map_err(serde::ser::Error::custom)?;
    if let Some(fields) = value.as_object_mut() {
      if let Some(ref page) = self.page {
        fields.insert("page".into(), page.clone().into());
      }
      if let Some(ref options) = self.options {
        fields.insert(
          "options".into(),
          serde_json::to_value(options).map_err(serde::ser::Error::custom)?,
        );
      }
    }
    value.serialize(serializer)
  }
}

// By hand rather than `#[serde(flatten)]`: a flattened float does not decode
// where `serde_json`'s `arbitrary_precision` is on, and `PinInput` carries
// viewport coordinates and rectangles.
impl<'de> Deserialize<'de> for AnnotatePinRequest {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    use serde::de::Error as _;
    let mut value = serde_json::Value::deserialize(deserializer)?;
    let page = match value.as_object_mut().and_then(|fields| fields.remove("page")) {
      None | Some(serde_json::Value::Null) => None,
      Some(serde_json::Value::String(page)) => Some(page),
      Some(other) => return Err(D::Error::custom(format!("`page` is a target id string, not {other}"))),
    };
    let options = match value.as_object_mut().and_then(|fields| fields.remove("options")) {
      None | Some(serde_json::Value::Null) => None,
      Some(raw) => Some(AnnotateOptions::deserialize(raw).map_err(D::Error::custom)?),
    };
    let input = PinInput::deserialize(value).map_err(D::Error::custom)?;
    Ok(Self { input, page, options })
  }
}

/// [`ANNOTATE_PIN_UPDATE_VERB`]'s arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotatePinUpdateRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
  #[serde(alias = "pin_id")]
  pub pin_id: String,
  pub patch: PinPatch,
}

/// [`ANNOTATE_PIN_DELETE_VERB`]'s arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotatePinDeleteRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
  #[serde(alias = "pin_id")]
  pub pin_id: String,
}

/// Response for [`ANNOTATE_PIN_DELETE_VERB`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotatePinDeleteResult {
  pub deleted: bool,
}

/// [`ANNOTATE_CLEAR_VERB`]'s arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotateClearRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
}

/// Response for [`ANNOTATE_CLEAR_VERB`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotateClearResult {
  pub cleared: bool,
}

/// [`ANNOTATE_SUBMIT_VERB`]'s arguments.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotateSubmitRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub pins: Option<Vec<PinInput>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub options: Option<AnnotateOptions>,
}

/// [`ANNOTATE_VERIFY_VERB`]'s arguments.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotateVerifyRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none", alias = "batch_id")]
  pub batch_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub options: Option<VerifyOptions>,
}

/// [`CHROME_VERB`]'s arguments: browser chrome navigation and tab actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ChromeAction {
  Navigate {
    url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    page: Option<String>,
  },
  Back {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    page: Option<String>,
  },
  Forward {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    page: Option<String>,
  },
  Reload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    page: Option<String>,
  },
  NewTab {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
  },
  CloseTab {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    page: Option<String>,
  },
}

/// Response for [`CHROME_VERB`]: updated page strip and affected page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChromeResult {
  pub pages: Vec<PageEntry>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
}

/// [`EVIDENCE_SUBSCRIBE_VERB`]'s arguments.
#[expect(
  clippy::struct_excessive_bools,
  reason = "wire protocol DTO carrying independent subscription filter flags"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceSubscribeRequest {
  #[serde(default = "default_true")]
  pub console: bool,
  #[serde(default = "default_true")]
  pub network: bool,
  #[serde(default = "default_true", alias = "pages")]
  pub navigation: bool,
  #[serde(default, skip_serializing_if = "std::ops::Not::not", alias = "includeHeaders")]
  pub include_headers: bool,
  #[serde(default = "default_max_evidence_text", alias = "maxTextBytes")]
  pub max_text_bytes: usize,
}

impl Default for EvidenceSubscribeRequest {
  fn default() -> Self {
    Self {
      console: true,
      network: true,
      navigation: true,
      include_headers: false,
      max_text_bytes: default_max_evidence_text(),
    }
  }
}

/// One secret-redacted evidence record streamed inside
/// [`EventPayload::Evidence`].
///
/// No field here is a float, keeping `Event` flattening safe when
/// `serde_json`'s `arbitrary_precision` feature is enabled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EvidenceEntry {
  Console {
    page: String,
    ts_ms: u64,
    /// `"console"` or `"pageerror"`.
    source: String,
    level: String,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
  },
  Network {
    page: String,
    request_id: String,
    ts_ms: u64,
    method: String,
    url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transfer_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    request_headers: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    response_headers: Vec<(String, String)>,
  },
  Navigation {
    page: String,
    ts_ms: u64,
    /// `"opened"`, `"navigated"`, `"load"`, `"title"`, or `"closed"`.
    event: String,
    url: String,
    #[serde(default)]
    title: String,
  },
}

/// [`RECORDER_START_VERB`]'s arguments.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecorderStartRequest {
  /// `ts` (default), `rust` or `gherkin`: the language of each event's
  /// `code` and of the final source.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub language: Option<String>,
  /// `test` (default), an `@ferridriver/test` spec, or `script`, a file
  /// `ferridriver run` executes. Only TypeScript has the choice.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub target: Option<String>,
  /// The test's title in a TypeScript spec. Defaults to `test`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub title: Option<String>,
  /// Navigate here before recording starts, so the recording opens on it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  /// The mode to start in. Defaults to `recording`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub mode: Option<String>,
  /// `env`: a value typed into a secret field (a password field, or one
  /// whose `autocomplete` asks for a password, a one-time code, or a
  /// card's number or code) is recorded as the environment variable the
  /// code reads in its place. Its value reaches only this command's
  /// client, as [`EventPayload::Secret`], and the result's `secrets`.
  /// Absent, values are recorded as typed.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub secrets: Option<String>,
}

/// [`RECORDER_SECRET_VERB`]'s arguments: the index of a fill or value
/// assertion among the recorded actions, and the environment variable its
/// value is to be read from.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecorderSecretRequest {
  pub step: usize,
  pub name: String,
}

/// [`RECORDER_MODE_VERB`]'s arguments: one of `recording`, `none`,
/// `assertingVisibility`, `assertingText`, `assertingValue`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecorderModeRequest {
  pub mode: String,
}

/// What [`RECORDER_ASSERT_VERB`] asserts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageAssertion {
  /// `toHaveURL` with the page's current URL.
  Url,
  /// `toHaveTitle` with the page's current title.
  Title,
}

/// [`RECORDER_ASSERT_VERB`]'s arguments.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecorderAssertRequest {
  pub kind: PageAssertion,
}

/// [`RECORDER_NAVIGATE_VERB`]'s arguments.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecorderNavigateRequest {
  pub url: String,
}

/// What a finished recording answers with, as the response text's JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingResult {
  /// The whole file in the requested language and target.
  pub source: String,
  pub actions: Vec<ferridriver_codegen::RecordedAction>,
  /// Under `"secrets": "env"`, each secret the actions read and its value.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub secrets: Vec<ferridriver_codegen::recorder::RecordedSecret>,
}

/// How the host should treat [`ScriptRequest::code`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptKind {
  /// A plain script body, where a top-level `return` yields the result.
  #[default]
  Source,
  /// A bundled ES module whose `default` export is the result. The client
  /// bundles (so relative imports resolve against ITS working directory) and
  /// the host compiles, which keeps `QuickJS` bytecode from ever crossing the
  /// wire between differently-built binaries.
  Module,
}

/// The `run` verb's arguments.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptRequest {
  #[serde(default)]
  pub kind: ScriptKind,
  /// Script body, or bundled ES module source for [`ScriptKind::Module`].
  pub code: String,
  /// Source map JSON for a bundled module, so host-side stack frames point
  /// back at the client's original `.ts`/`.js` files.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub source_map: Option<String>,
  /// Module label used in stack frames. Defaults host-side when absent.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub module_name: Option<String>,
  /// Positional arguments exposed to the script as the `args` global.
  #[serde(default)]
  pub args: Vec<serde_json::Value>,
  /// Wall-clock budget for this run.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timeout_ms: Option<u64>,
  /// Stream every browser action ([`EventPayload::Action`]) as it happens.
  /// Off by default: an untraced run should not pay for the observer.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub trace: bool,
  /// Stream the source of each action the script performs
  /// ([`EventPayload::Code`]), in this language (`ts`, `rust`, `gherkin`).
  /// `None` — the default — emits none.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub code_language: Option<String>,
  /// Report the page the context is left on ([`EventPayload::Page`]) once the
  /// script finishes. Off by default: reading the title is a round-trip a run
  /// that does not want the report should not pay for.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub page_state: bool,
}

impl ScriptRequest {
  /// A plain-source request with no args and no timeout.
  pub fn source(code: impl Into<String>) -> Self {
    Self {
      kind: ScriptKind::Source,
      code: code.into(),
      source_map: None,
      module_name: None,
      args: Vec::new(),
      timeout_ms: None,
      trace: false,
      code_language: None,
      page_state: false,
    }
  }
}

/// A frame sent by the server. Console output streams as [`ServerFrame::Event`]
/// while a command runs; exactly one [`ServerFrame::Response`] ends it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
  Event(Event),
  Response(Response),
}

/// An out-of-band notification emitted while a command is still running.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
  /// The [`Command::id`] this event belongs to.
  pub id: u64,
  #[serde(flatten)]
  pub payload: EventPayload,
}

/// What an [`Event`] carries.
///
/// `console` levels are the same lowercase names `ScriptResult` serializes
/// (`log`, `info`, `warn`, `error`, `debug`, `trace`, `system`), so a client
/// that already knows the scripting crate can decode them straight into its
/// own console type. This crate stays below the scripting layer and treats the
/// level as an opaque string.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum EventPayload {
  Console {
    level: String,
    message: String,
    ts_ms: u64,
  },
  /// One browser action (`page.*`, `locator.*`, `expect.*`) starting,
  /// logging a line, or finishing. Sent only when the request asked for it
  /// ([`ScriptRequest::trace`]).
  Action {
    phase: ActionPhase,
    /// `call@N`, so the frames of one action can be paired up.
    call_id: String,
    /// Display title (`page.goto`).
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    params: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// The call-log line, for [`ActionPhase::Log`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    /// `file:line` the call was written at, when the host captured one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    location: Option<String>,
  },
  /// One line of source reproducing an action the script just performed, in
  /// the language the request asked for. Sent only when the request set
  /// [`ScriptRequest::code_language`].
  Code {
    line: String,
  },
  /// One screencast frame, for [`SCREENCAST_VERB`]. `data` is a base64 JPEG
  /// (or PNG when `format == FrameFormat::Png` for a settle frame);
  /// `viewport_width` x `viewport_height` is the CSS-pixel viewport it
  /// depicts, the space [`InputEvent`] coordinates are in, whatever size
  /// the image was scaled to. `timestamp_ms` is the backend's frame clock.
  ///
  /// Optional pacing/settle fields default cleanly and are omitted when unset
  /// so older clients continue decoding frames unchanged.
  ///
  /// No field here is a float: event payloads are flattened, and a flattened
  /// float does not decode where `serde_json`'s `arbitrary_precision` is on,
  /// which the bundler turns on for the whole CLI build.
  Frame {
    data: String,
    timestamp_ms: u64,
    viewport_width: u32,
    viewport_height: u32,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    seq: u64,
    #[serde(default, skip_serializing_if = "is_default_frame_format")]
    format: FrameFormat,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    settle: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quality_tier: Option<QualityTier>,
  },
  /// One recorded action, for [`RECORDER_START_VERB`], with the statements
  /// that reproduce it. `replacesIndex` is the index, in the list of
  /// recorded actions, of an entry this one supersedes: a click that became
  /// a double click, a fill that grew, an action found to have opened a
  /// popup however far back. `replaces_previous` is also set when that
  /// entry is the last one.
  Recorded {
    action: ferridriver_codegen::RecordedAction,
    code: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    replaces_previous: bool,
    #[serde(rename = "replacesIndex", default, skip_serializing_if = "Option::is_none")]
    replaces_index: Option<usize>,
  },
  /// The recorder's mode: first once it is attached to every page, input
  /// before that going unrecorded, then each time it changes, including
  /// its return to `recording` after an assertion was picked.
  RecorderMode {
    mode: String,
  },
  /// The value the secret `name` stands for, sent under `"secrets": "env"`
  /// to the client that started the recording and no one else, once the
  /// step that typed it is settled. The only message carrying the value.
  Secret {
    name: String,
    value: String,
  },
  /// The context's open pages in the order they opened, for
  /// [`SCREENCAST_VERB`]: first when the stream starts, then whenever a page
  /// opens, loads, navigates or closes, or the selection moves, as
  /// Playwright's dashboard pushes `tabs`.
  Pages {
    pages: Vec<PageEntry>,
  },
  /// The page the context is left on once the run finished. Sent once, after
  /// the last action, and only when the request set
  /// [`ScriptRequest::page_state`].
  Page {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    console_errors: usize,
    #[serde(default)]
    console_warnings: usize,
    #[serde(default)]
    page_errors: usize,
  },
  /// One secret-redacted evidence entry for [`EVIDENCE_SUBSCRIBE_VERB`].
  Evidence {
    entry: EvidenceEntry,
  },
}

/// Which edge of an action an [`EventPayload::Action`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionPhase {
  Begin,
  Log,
  End,
}

/// The server's answer to a [`Command`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
  /// Echoes [`Command::id`] so the client can match it.
  pub id: u64,
  /// `true` when the verb succeeded; `false` carries [`Response::error`].
  pub ok: bool,
  /// Human / agent readable result text (a snapshot, a status line, an
  /// evaluation result). Always present on success; empty allowed.
  #[serde(default)]
  pub text: String,
  /// Failure detail when `ok` is `false`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

impl Response {
  /// A successful text response.
  pub fn ok(id: u64, text: impl Into<String>) -> Self {
    Self {
      id,
      ok: true,
      text: text.into(),
      error: None,
    }
  }

  /// A successful response whose text is a JSON document (the serialized
  /// script result). Kept distinct from [`Response::ok`] at the call site so
  /// the intent — "this text is structured, parse it" — is visible.
  #[must_use]
  pub fn ok_json(id: u64, value: &serde_json::Value) -> Self {
    Self::ok(id, value.to_string())
  }

  /// A failure response.
  pub fn err(id: u64, error: impl Into<String>) -> Self {
    Self {
      id,
      ok: false,
      text: String::new(),
      error: Some(error.into()),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn command_omits_empty_context_and_roundtrips() {
    let cmd = Command::new(7, "snapshot", serde_json::json!({}));
    let wire = serde_json::to_string(&cmd).unwrap();
    assert!(!wire.contains("context"), "absent context must not serialize: {wire}");
    let back: Command = serde_json::from_str(&wire).unwrap();
    assert_eq!(back.id, 7);
    assert_eq!(back.verb, "snapshot");
    assert!(back.context.is_none());
  }

  #[test]
  fn command_with_context_roundtrips() {
    let cmd = Command::new(1, RUN_VERB, serde_json::json!({ "code": "return 1" })).with_context(Some("admin".into()));
    let back: Command = serde_json::from_str(&serde_json::to_string(&cmd).unwrap()).unwrap();
    assert_eq!(back.context.as_deref(), Some("admin"));
    assert_eq!(back.args["code"], "return 1");
  }

  #[test]
  fn script_request_defaults_to_source_kind() {
    let req: ScriptRequest = serde_json::from_value(serde_json::json!({ "code": "return 1" })).unwrap();
    assert_eq!(req.kind, ScriptKind::Source);
    assert_eq!(req.args, [] as [serde_json::Value; 0]);
    assert!(req.timeout_ms.is_none());
  }

  #[test]
  fn script_request_module_roundtrips() {
    let req = ScriptRequest {
      kind: ScriptKind::Module,
      code: "export default 1".into(),
      source_map: Some("{}".into()),
      module_name: Some("run.js".into()),
      args: vec![serde_json::json!("a")],
      timeout_ms: Some(500),
      trace: true,
      code_language: Some("rust".into()),
      page_state: true,
    };
    let back: ScriptRequest = serde_json::from_str(&serde_json::to_string(&req).unwrap()).unwrap();
    assert_eq!(back.kind, ScriptKind::Module);
    assert_eq!(back.module_name.as_deref(), Some("run.js"));
    assert_eq!(back.timeout_ms, Some(500));
    assert!(back.page_state);
  }

  #[test]
  fn a_page_event_roundtrips_and_an_older_client_defaults_its_fields() {
    let wire = serde_json::to_string(&ServerFrame::Event(Event {
      id: 2,
      payload: EventPayload::Page {
        url: "https://example.com/".into(),
        title: "Example".into(),
        console_errors: 1,
        console_warnings: 0,
        page_errors: 2,
      },
    }))
    .unwrap();
    assert!(wire.contains("\"event\":\"page\""), "{wire}");
    match serde_json::from_str::<ServerFrame>(&wire).unwrap() {
      ServerFrame::Event(Event {
        payload: EventPayload::Page { url, page_errors, .. },
        ..
      }) => {
        assert_eq!(url, "https://example.com/");
        assert_eq!(page_errors, 2);
      },
      other => panic!("page event decoded as {other:?}"),
    }

    // A host built before the counts existed sends only the url; decoding
    // must not fail the whole run over a missing tally.
    let minimal: EventPayload = serde_json::from_value(serde_json::json!({
      "event": "page",
      "url": "https://example.com/",
    }))
    .expect("url alone decodes");
    assert!(matches!(minimal, EventPayload::Page { console_errors: 0, .. }));
  }

  #[test]
  fn server_frames_are_distinguishable_on_the_wire() {
    let event = ServerFrame::Event(Event {
      id: 9,
      payload: EventPayload::Console {
        level: "warn".into(),
        message: "careful".into(),
        ts_ms: 12,
      },
    });
    let wire = serde_json::to_string(&event).unwrap();
    assert!(wire.contains("\"type\":\"event\""), "{wire}");
    assert!(wire.contains("\"event\":\"console\""), "{wire}");
    match serde_json::from_str::<ServerFrame>(&wire).unwrap() {
      ServerFrame::Event(e) => {
        assert_eq!(e.id, 9);
        let EventPayload::Console { level, message, ts_ms } = e.payload else {
          panic!("console payload decoded as another variant");
        };
        assert_eq!((level.as_str(), message.as_str(), ts_ms), ("warn", "careful", 12));
      },
      ServerFrame::Response(_) => panic!("event frame decoded as a response"),
    }

    let response = ServerFrame::Response(Response::ok(9, "done"));
    let wire = serde_json::to_string(&response).unwrap();
    assert!(wire.contains("\"type\":\"response\""), "{wire}");
    assert!(matches!(
      serde_json::from_str::<ServerFrame>(&wire).unwrap(),
      ServerFrame::Response(r) if r.text == "done"
    ));
  }

  #[test]
  fn input_events_use_the_snake_case_wire_shape() {
    let down: InputEvent = serde_json::from_value(serde_json::json!({
      "type": "mouse_down", "x": 10.5, "y": 20,
    }))
    .unwrap();
    assert_eq!(
      down,
      InputEvent::MouseDown {
        x: 10.5,
        y: 20.0,
        button: None,
        click_count: 1
      }
    );
    let wheel = serde_json::to_value(InputEvent::MouseWheel {
      x: 1.0,
      y: 2.0,
      delta_x: 0.0,
      delta_y: 120.0,
    })
    .unwrap();
    assert_eq!(
      wheel,
      serde_json::json!({"type": "mouse_wheel", "x": 1.0, "y": 2.0, "delta_x": 0.0, "delta_y": 120.0})
    );
    let text: InputEvent = serde_json::from_value(serde_json::json!({"type": "insert_text", "text": "hi"})).unwrap();
    assert_eq!(text, InputEvent::InsertText { text: "hi".into() });
  }

  #[test]
  fn an_input_request_names_its_page_beside_the_event() {
    let targeted: InputRequest = serde_json::from_value(serde_json::json!({
      "type": "mouse_down", "x": 10.5, "y": 20, "page": "8E1A",
    }))
    .unwrap();
    assert_eq!(targeted.page.as_deref(), Some("8E1A"));
    assert!(matches!(targeted.event, InputEvent::MouseDown { x, .. } if (x - 10.5).abs() < f64::EPSILON));
    assert_eq!(
      serde_json::to_value(&targeted).unwrap(),
      serde_json::json!({"type": "mouse_down", "x": 10.5, "y": 20.0, "click_count": 1, "page": "8E1A"})
    );

    let active: InputRequest = serde_json::from_value(serde_json::json!({"type": "key_down", "key": "a"})).unwrap();
    assert_eq!(active.page, None);
    assert!(
      !serde_json::to_value(&active)
        .unwrap()
        .as_object()
        .unwrap()
        .contains_key("page")
    );

    let wrong = serde_json::from_value::<InputRequest>(serde_json::json!({"type": "key_up", "key": "a", "page": 3}));
    assert!(wrong.unwrap_err().to_string().contains("target id"));
  }

  #[test]
  fn a_pages_event_and_a_select_request_use_their_wire_shapes() {
    let wire = serde_json::to_value(ServerFrame::Event(Event {
      id: 4,
      payload: EventPayload::Pages {
        pages: vec![
          PageEntry {
            page: "8E1A".into(),
            url: "https://example.com/".into(),
            title: "Shop".into(),
            selected: true,
          },
          PageEntry {
            page: "9F2B".into(),
            url: "https://example.com/help".into(),
            title: String::new(),
            selected: false,
          },
        ],
      },
    }))
    .unwrap();
    let expected = serde_json::json!({
      "type": "event",
      "id": 4,
      "event": "pages",
      "pages": [
        {"page": "8E1A", "url": "https://example.com/", "title": "Shop", "selected": true},
        {"page": "9F2B", "url": "https://example.com/help", "title": "", "selected": false},
      ],
    });
    assert_eq!(wire, expected);
    let ServerFrame::Event(Event {
      payload: EventPayload::Pages { pages },
      ..
    }) = serde_json::from_value::<ServerFrame>(expected).unwrap()
    else {
      panic!("a pages event decoded as another frame");
    };
    assert_eq!(pages.iter().filter(|page| page.selected).count(), 1);

    let select: PageSelectRequest = serde_json::from_value(serde_json::json!({"page": "9F2B"})).unwrap();
    assert_eq!(select.page, "9F2B");
    assert!(serde_json::from_value::<PageSelectRequest>(serde_json::json!({})).is_err());
  }

  #[test]
  fn a_recorded_event_carries_the_action_in_its_own_wire_shape() {
    let wire = serde_json::to_value(ServerFrame::Event(Event {
      id: 3,
      payload: EventPayload::Recorded {
        action: ferridriver_codegen::RecordedAction {
          page: "page".into(),
          action: ferridriver_codegen::Action::Click {
            selector: "#go".into(),
            locator: "locator('#go')".into(),
            options: ferridriver_codegen::ClickOptions::default(),
          },
          popup: Some("page1".into()),
        },
        code: "await page.locator('#go').click();".into(),
        replaces_previous: false,
        replaces_index: Some(4),
      },
    }))
    .unwrap();
    let expected = serde_json::json!({
      "type": "event",
      "id": 3,
      "event": "recorded",
      "action": {"type": "click", "selector": "#go", "locator": "locator('#go')", "page": "page", "popup": "page1"},
      "code": "await page.locator('#go').click();",
      "replacesIndex": 4,
    });
    assert_eq!(wire, expected);
    // The flattened action decodes back through the flattened payload.
    let ServerFrame::Event(Event {
      payload: EventPayload::Recorded { action, .. },
      ..
    }) = serde_json::from_value::<ServerFrame>(expected).unwrap()
    else {
      panic!("a recorded event decoded as another frame");
    };
    assert_eq!(action.popup.as_deref(), Some("page1"));
    assert!(matches!(action.action, ferridriver_codegen::Action::Click { .. }));
    // A recording from before pages had names was all on the first page.
    let older: ferridriver_codegen::RecordedAction =
      serde_json::from_value(serde_json::json!({"type": "navigate", "url": "https://example.com/"})).unwrap();
    assert_eq!(older.page, "page");
    let mode = serde_json::to_value(EventPayload::RecorderMode {
      mode: "assertingText".into(),
    })
    .unwrap();
    assert_eq!(
      mode,
      serde_json::json!({"event": "recorder_mode", "mode": "assertingText"})
    );
  }

  #[test]
  fn response_variants_roundtrip() {
    let ok = Response::ok(3, "done");
    let back: Response = serde_json::from_str(&serde_json::to_string(&ok).unwrap()).unwrap();
    assert!(back.ok && back.error.is_none());

    let json = Response::ok_json(4, &serde_json::json!({ "status": "ok" }));
    let back: Response = serde_json::from_str(&serde_json::to_string(&json).unwrap()).unwrap();
    assert_eq!(
      serde_json::from_str::<serde_json::Value>(&back.text).unwrap()["status"],
      "ok"
    );

    let err = Response::err(5, "boom");
    let back: Response = serde_json::from_str(&serde_json::to_string(&err).unwrap()).unwrap();
    assert!(!back.ok);
    assert_eq!(back.error.as_deref(), Some("boom"));
  }

  #[test]
  fn legacy_frame_event_decodes_and_default_frame_preserves_wire_shape() {
    // Older host sends only the 4 original fields.
    let legacy = serde_json::json!({
      "type": "event",
      "id": 1,
      "event": "frame",
      "data": "/9j/abc",
      "timestamp_ms": 100,
      "viewport_width": 1280,
      "viewport_height": 720,
    });
    let ServerFrame::Event(Event {
      payload:
        EventPayload::Frame {
          data,
          timestamp_ms,
          viewport_width,
          viewport_height,
          seq,
          format,
          settle,
          quality_tier,
        },
      ..
    }) = serde_json::from_value::<ServerFrame>(legacy.clone()).unwrap()
    else {
      panic!("legacy frame decoded as another frame");
    };
    assert_eq!(data, "/9j/abc");
    assert_eq!((timestamp_ms, viewport_width, viewport_height), (100, 1280, 720));
    assert_eq!(seq, 0);
    assert_eq!(format, FrameFormat::Jpeg);
    assert!(!settle);
    assert_eq!(quality_tier, None);

    // Re-serializing default optional fields keeps exact backward-compatible JSON.
    let wire = serde_json::to_value(ServerFrame::Event(Event {
      id: 1,
      payload: EventPayload::Frame {
        data,
        timestamp_ms,
        viewport_width,
        viewport_height,
        seq,
        format,
        settle,
        quality_tier,
      },
    }))
    .unwrap();
    assert_eq!(wire, legacy);

    // Adaptive settle PNG frame carries all new optional fields cleanly.
    let settle_frame = ServerFrame::Event(Event {
      id: 2,
      payload: EventPayload::Frame {
        data: "iVBORw0KGgo=".into(),
        timestamp_ms: 250,
        viewport_width: 1280,
        viewport_height: 720,
        seq: 42,
        format: FrameFormat::Png,
        settle: true,
        quality_tier: Some(QualityTier::Low),
      },
    });
    let settle_wire = serde_json::to_value(&settle_frame).unwrap();
    assert_eq!(settle_wire["seq"], 42);
    assert_eq!(settle_wire["format"], "png");
    assert_eq!(settle_wire["settle"], true);
    assert_eq!(settle_wire["quality_tier"], "low");
    let back: ServerFrame = serde_json::from_value(settle_wire).unwrap();
    assert!(matches!(
      back,
      ServerFrame::Event(Event {
        payload: EventPayload::Frame {
          seq: 42,
          format: FrameFormat::Png,
          settle: true,
          quality_tier: Some(QualityTier::Low),
          ..
        },
        ..
      })
    ));
  }

  #[test]
  fn screencast_control_requests_accept_snake_and_camel_case() {
    let legacy_req: ScreencastRequest = serde_json::from_value(serde_json::json!({
      "quality": 80,
      "max_width": 1280,
      "max_height": 720,
    }))
    .unwrap();
    assert_eq!(legacy_req.quality, Some(80));
    assert_eq!(legacy_req.max_width, Some(1280));
    assert_eq!(legacy_req.max_height, Some(720));
    assert!(!legacy_req.adaptive);
    assert!(!legacy_req.settle_png);

    let v2_req: ScreencastRequest = serde_json::from_value(serde_json::json!({
      "quality": 72,
      "lowQuality": 52,
      "maxWidth": 1920,
      "maxHeight": 1080,
      "adaptive": true,
      "settlePng": true,
      "settleDelayMs": 220,
      "maxSettleBytes": 2_097_152,
      "ackPacingMs": 50,
    }))
    .unwrap();
    assert!(v2_req.adaptive);
    assert!(v2_req.settle_png);
    assert_eq!(v2_req.low_quality, Some(52));
    assert_eq!(v2_req.max_width, Some(1920));
    assert_eq!(v2_req.max_height, Some(1080));
    assert_eq!(v2_req.settle_delay_ms, Some(220));
    assert_eq!(v2_req.max_settle_bytes, Some(2_097_152));
    assert_eq!(v2_req.ack_pacing_ms, Some(50));

    let ack: ScreencastAckRequest = serde_json::from_value(serde_json::json!({ "seq": 19 })).unwrap();
    assert_eq!(ack.seq, 19);

    let pause_zero: ScreencastResizeRequest =
      serde_json::from_value(serde_json::json!({ "max_width": 0, "max_height": 0 })).unwrap();
    assert!(pause_zero.is_paused());

    let active_resize: ScreencastResizeRequest =
      serde_json::from_value(serde_json::json!({ "maxWidth": 1024, "maxHeight": 768, "quality": 65 })).unwrap();
    assert!(!active_resize.is_paused());
    assert_eq!(active_resize.quality, Some(65));

    let explicit_pause: ScreencastResizeRequest =
      serde_json::from_value(serde_json::json!({ "maxWidth": 1024, "maxHeight": 768, "paused": true })).unwrap();
    assert!(explicit_pause.is_paused());
  }

  #[test]
  fn emulation_patch_and_result_roundtrip() {
    let patch: EmulationPatch = serde_json::from_value(serde_json::json!({
      "page": "P1",
      "device": "iPhone 15",
      "viewport": { "width": 393, "height": 659 },
      "screen": { "width": 393, "height": 852, "deviceScaleFactor": 3.0, "isMobile": true, "hasTouch": true },
      "colorScheme": "dark",
      "reducedMotion": "reduce",
      "locale": "fr-FR",
      "timezoneId": "Europe/Paris",
      "geolocation": { "latitude": 48.8566, "longitude": 2.3522, "accuracy": 10.0 },
      "userAgent": "CustomUA/1.0",
    }))
    .unwrap();
    assert_eq!(patch.page.as_deref(), Some("P1"));
    assert_eq!(patch.device.as_deref(), Some("iPhone 15"));
    assert_eq!(patch.timezone.as_deref(), Some("Europe/Paris"));
    assert_eq!(patch.reduced_motion.as_deref(), Some("reduce"));

    let wire = serde_json::to_string(&patch).unwrap();
    let back: EmulationPatch = serde_json::from_str(&wire).unwrap();
    assert_eq!(back, patch);

    // Also accepts snake_case aliases.
    let snake: EmulationPatch = serde_json::from_value(serde_json::json!({
      "color_scheme": "light",
      "reduced_motion": "no-preference",
      "clear_geolocation": true,
      "user_agent": "UA",
      "timezone": "UTC",
    }))
    .unwrap();
    assert!(snake.clear_geolocation);
    assert_eq!(snake.timezone.as_deref(), Some("UTC"));

    let result = EmulationResult {
      applied: vec!["viewport".into(), "colorScheme".into()],
      unsupported: vec!["hasTouch".into()],
    };
    let back_res: EmulationResult = serde_json::from_str(&serde_json::to_string(&result).unwrap()).unwrap();
    assert_eq!(back_res, result);
  }

  #[test]
  fn picker_chrome_and_evidence_wire_frames_roundtrip() {
    let hit: PickerHitTestRequest =
      serde_json::from_value(serde_json::json!({ "x": 12.5, "y": 44.0, "page": "T1" })).unwrap();
    assert_eq!(hit.page.as_deref(), Some("T1"));
    assert!((hit.x - 12.5).abs() < f64::EPSILON);

    let sel: PickerSelectRequest =
      serde_json::from_value(serde_json::json!({ "x": 12.5, "y": 44.0, "index": 2 })).unwrap();
    assert_eq!(sel.index, 2);
    assert!(sel.page.is_none());

    for raw in [
      serde_json::json!({ "action": "navigate", "url": "https://example.com" }),
      serde_json::json!({ "action": "back" }),
      serde_json::json!({ "action": "forward", "page": "T2" }),
      serde_json::json!({ "action": "reload" }),
      serde_json::json!({ "action": "new_tab", "url": "https://example.com/2" }),
      serde_json::json!({ "action": "close_tab" }),
      serde_json::json!({ "action": "close_tab", "page": "T2" }),
    ] {
      let action: ChromeAction = serde_json::from_value(raw.clone()).unwrap();
      assert_eq!(serde_json::to_value(&action).unwrap(), raw);
    }

    let sub_default: EvidenceSubscribeRequest = serde_json::from_value(serde_json::json!({})).unwrap();
    assert!(sub_default.console && sub_default.network && sub_default.navigation);
    assert!(!sub_default.include_headers);
    assert_eq!(sub_default.max_text_bytes, 4000);

    let ev = ServerFrame::Event(Event {
      id: 11,
      payload: EventPayload::Evidence {
        entry: EvidenceEntry::Network {
          page: "P1".into(),
          request_id: "req-1".into(),
          ts_ms: 1_730_000_000_000,
          method: "POST".into(),
          url: "https://example.com/api".into(),
          status: Some(201),
          duration_ms: Some(45),
          mime_type: Some("application/json".into()),
          transfer_bytes: Some(512),
          failure: None,
          request_headers: vec![("accept".into(), "application/json".into())],
          response_headers: Vec::new(),
        },
      },
    });
    let ev_wire = serde_json::to_value(&ev).unwrap();
    assert_eq!(ev_wire["event"], "evidence");
    assert_eq!(ev_wire["entry"]["kind"], "network");
    assert!(ev_wire["entry"].get("response_headers").is_none());
    let back: ServerFrame = serde_json::from_value(ev_wire).unwrap();
    assert!(matches!(
      back,
      ServerFrame::Event(Event {
        payload: EventPayload::Evidence {
          entry: EvidenceEntry::Network { status: Some(201), .. }
        },
        ..
      })
    ));
  }

  #[test]
  fn annotate_wire_requests_and_results_roundtrip() {
    let inspect: AnnotateInspectRequest = serde_json::from_value(serde_json::json!({ "x": 15.5, "y": 42.25 })).unwrap();
    assert!((inspect.x - 15.5).abs() < f64::EPSILON);
    assert!((inspect.y - 42.25).abs() < f64::EPSILON);
    assert!(inspect.page.is_none());

    let pin: AnnotatePinRequest = serde_json::from_value(serde_json::json!({
      "clientX": 100.5,
      "clientY": 200.25,
      "note": "Fix padding",
      "page": "T1",
    }))
    .unwrap();
    assert_eq!(pin.page.as_deref(), Some("T1"));
    assert_eq!(pin.input.note, "Fix padding");
    let pin_wire = serde_json::to_value(&pin).unwrap();
    assert_eq!(pin_wire["clientX"], 100.5);
    assert_eq!(pin_wire["clientY"], 200.25);
    assert_eq!(pin_wire["page"], "T1");

    let del_res = AnnotatePinDeleteResult { deleted: true };
    assert_eq!(
      serde_json::to_value(del_res).unwrap(),
      serde_json::json!({ "deleted": true })
    );

    let clear_res = AnnotateClearResult { cleared: true };
    assert_eq!(
      serde_json::to_value(clear_res).unwrap(),
      serde_json::json!({ "cleared": true })
    );
  }
}
