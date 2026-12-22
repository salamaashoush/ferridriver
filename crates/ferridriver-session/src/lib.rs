//! Named browser sessions for ferridriver.
//!
//! A bound browser is published under a human-readable session id so a
//! separate process (the `ferridriver` CLI, another agent) can reattach to
//! the same live browser and drive it. This is ferridriver's native answer
//! to Playwright's `Browser.bind` / `playwright-cli attach` flow — the API
//! surface matches, the mechanism does not.
//!
//! Three pieces compose the feature:
//! - [`registry`] persists a small descriptor per session under the user
//!   cache dir, so any process can discover live sessions by id.
//! - [`protocol`] + [`transport`] define the NUL-delimited-JSON command wire
//!   spoken over a Unix-domain socket (named pipe on Windows) or TCP, where
//!   a token guards the endpoint.
//! - [`server`] accepts client connections and routes each command frame
//!   through a [`Dispatcher`]; [`client`] is the matching call/response side.
//!
//! The crate depends only on `ferridriver` core, so it sits below the
//! scripting and binding layers without a cycle. The host (the CLI, the
//! `QuickJS` binding) supplies a [`Dispatcher`] that maps commands onto live
//! browser state, and a [`ScriptHost`] that runs the scripts those commands
//! carry.

#![recursion_limit = "256"]

mod annotate;
pub mod bind;
pub mod browser_dispatch;
pub mod client;
pub mod dispatch;
mod drive;
mod emulation;
mod evidence;
mod lifecycle;
pub mod pacer;
mod picker;
pub mod protocol;
pub mod registry;
pub mod server;
pub mod transport;

pub use bind::{
  BindOptions, BoundSession, bind, bind_dispatcher, bind_global, bind_in, unbind, unbind_browser, unbind_id,
};
pub use browser_dispatch::{
  BrowserDispatcher, browser_name_for, context_key_for, dispatcher_for, page_for, parse_session_key,
};
pub use client::SessionClient;
pub use dispatch::{ActionDetail, Dispatcher, EventSink, PageCounts, ReleaseFuture, ScriptHost};
pub use pacer::{
  ACK_PACING_TIMEOUT, CONGESTION_DROP_STREAK, CONGESTION_RECOVER_STREAK, FramePacer, MAX_SETTLE_PNG_BYTES,
  ProducedFrame, QUALITY_SWITCH_COOLDOWN, RESIZE_DEBOUNCE, SCREENCAST_QUALITY_LOW, SCREENCAST_QUALITY_NORMAL,
  SETTLE_DELAY, ScreencastView,
};
pub use protocol::{
  ANNOTATE_CLEAR_VERB, ANNOTATE_INSPECT_VERB, ANNOTATE_PIN_DELETE_VERB, ANNOTATE_PIN_UPDATE_VERB, ANNOTATE_PIN_VERB,
  ANNOTATE_SUBMIT_VERB, ANNOTATE_VERIFY_VERB, AUTH_VERB, ActionPhase, AnnotateClearRequest, AnnotateClearResult,
  AnnotateInspectRequest, AnnotateOptions, AnnotatePinDeleteRequest, AnnotatePinDeleteResult, AnnotatePinRequest,
  AnnotatePinUpdateRequest, AnnotateSubmitRequest, AnnotateVerifyRequest, AnnotationBatch, CHROME_VERB, CLOSE_VERB,
  ChromeAction, ChromeResult, Command, EMULATION_SET_VERB, EVIDENCE_SUBSCRIBE_VERB, EmulationPatch, EmulationResult,
  Event, EventPayload, EvidenceEntry, EvidenceSubscribeRequest, FrameFormat, GeolocationPatch, INPUT_VERB, InputEvent,
  InputRequest, NativePicker, NativePickerOption, PAGE_SELECT_VERB, PICKER_HIT_TEST_VERB, PICKER_SELECT_VERB,
  PageAssertion, PageEntry, PageSelectRequest, PickerHitTestRequest, PickerSelectRequest, PickerSelectResult, PinInput,
  PinPatch, PointInspectResult, QualityTier, RECORDER_ASSERT_VERB, RECORDER_MODE_VERB, RECORDER_NAVIGATE_VERB,
  RECORDER_SECRET_VERB, RECORDER_START_VERB, RECORDER_STOP_VERB, RUN_VERB, RecorderAssertRequest, RecorderModeRequest,
  RecorderNavigateRequest, RecorderSecretRequest, RecorderStartRequest, RecordingResult, Response, SCREENCAST_ACK_VERB,
  SCREENCAST_RESIZE_VERB, SCREENCAST_VERB, ScreenPatch, ScreencastAckRequest, ScreencastRequest,
  ScreencastResizeRequest, ScriptKind, ScriptRequest, ServerFrame, StagedPinView, VerifyOptions, VerifyReport,
  ViewportSize,
};
pub use registry::{Registry, SessionDescriptor};
pub use server::{Endpoint, SessionServer, endpoint_token};

use thiserror::Error;

/// The build identity stamped into every descriptor and checked on attach.
///
/// Frames carry no version of their own: a session is a live process, so the
/// only skew that can happen is a client from one build talking to a host from
/// another, and the descriptor is read before the first frame is written.
pub const WIRE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Errors surfaced by the session layer.
#[derive(Debug, Error)]
pub enum SessionError {
  /// The session id was not found in the registry.
  #[error("no session named '{0}'")]
  NotFound(String),
  /// The registry entry exists but its endpoint refused a connection.
  #[error("session '{0}' is not reachable (stale or shutting down)")]
  Unreachable(String),
  /// The session was bound by a different ferridriver build.
  #[error("session '{id}' was opened by ferridriver {theirs}, this is {ours}; close and reopen it")]
  VersionMismatch { id: String, theirs: String, ours: String },
  /// The endpoint requires a token and refused the one offered (or none was).
  #[error("session refused the connection: {0}")]
  Unauthorized(String),
  /// A command verb the dispatcher does not implement.
  #[error("unknown command verb: '{0}'")]
  UnknownVerb(String),
  /// The peer closed the connection before sending a complete response.
  #[error("connection closed by peer")]
  ConnectionClosed,
  /// The dispatcher returned a domain error for a command.
  #[error("{0}")]
  Dispatch(String),
  /// Filesystem / IO failure (registry read/write, socket bind/connect).
  #[error("io: {0}")]
  Io(#[from] std::io::Error),
  /// JSON encode/decode failure on the wire or in the registry file.
  #[error("json: {0}")]
  Json(#[from] serde_json::Error),
}

/// Convenience result alias for the crate.
pub type Result<T> = std::result::Result<T, SessionError>;
