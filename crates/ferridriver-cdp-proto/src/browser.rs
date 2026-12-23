//! The `Browser` domain.

use serde::{Deserialize, Serialize};

use crate::{Command, EmptyResponse};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionType {
  #[serde(rename = "ar")]
  Ar,
  #[serde(rename = "audioCapture")]
  AudioCapture,
  #[serde(rename = "automaticFullscreen")]
  AutomaticFullscreen,
  #[serde(rename = "backgroundFetch")]
  BackgroundFetch,
  #[serde(rename = "backgroundSync")]
  BackgroundSync,
  #[serde(rename = "cameraPanTiltZoom")]
  CameraPanTiltZoom,
  #[serde(rename = "capturedSurfaceControl")]
  CapturedSurfaceControl,
  #[serde(rename = "clipboardReadWrite")]
  ClipboardReadWrite,
  #[serde(rename = "clipboardSanitizedWrite")]
  ClipboardSanitizedWrite,
  #[serde(rename = "displayCapture")]
  DisplayCapture,
  #[serde(rename = "durableStorage")]
  DurableStorage,
  #[serde(rename = "geolocation")]
  Geolocation,
  #[serde(rename = "handTracking")]
  HandTracking,
  #[serde(rename = "idleDetection")]
  IdleDetection,
  #[serde(rename = "keyboardLock")]
  KeyboardLock,
  #[serde(rename = "localFonts")]
  LocalFonts,
  #[serde(rename = "localNetwork")]
  LocalNetwork,
  #[serde(rename = "localNetworkAccess")]
  LocalNetworkAccess,
  #[serde(rename = "loopbackNetwork")]
  LoopbackNetwork,
  #[serde(rename = "midi")]
  Midi,
  #[serde(rename = "midiSysex")]
  MidiSysex,
  #[serde(rename = "nfc")]
  Nfc,
  #[serde(rename = "notifications")]
  Notifications,
  #[serde(rename = "paymentHandler")]
  PaymentHandler,
  #[serde(rename = "periodicBackgroundSync")]
  PeriodicBackgroundSync,
  #[serde(rename = "pointerLock")]
  PointerLock,
  #[serde(rename = "protectedMediaIdentifier")]
  ProtectedMediaIdentifier,
  #[serde(rename = "sensors")]
  Sensors,
  #[serde(rename = "smartCard")]
  SmartCard,
  #[serde(rename = "speakerSelection")]
  SpeakerSelection,
  #[serde(rename = "storageAccess")]
  StorageAccess,
  #[serde(rename = "videoCapture")]
  VideoCapture,
  #[serde(rename = "vr")]
  Vr,
  #[serde(rename = "wakeLockScreen")]
  WakeLockScreen,
  #[serde(rename = "wakeLockSystem")]
  WakeLockSystem,
  #[serde(rename = "webAppInstallation")]
  WebAppInstallation,
  #[serde(rename = "webPrinting")]
  WebPrinting,
  #[serde(rename = "windowManagement")]
  WindowManagement,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantPermissions<'a> {
  pub permissions: &'a [PermissionType],
  #[serde(skip_serializing_if = "Option::is_none")]
  pub origin: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for GrantPermissions<'_> {
  const METHOD: &'static str = "Browser.grantPermissions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetPermissions<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for ResetPermissions<'_> {
  const METHOD: &'static str = "Browser.resetPermissions";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Behavior {
  #[serde(rename = "deny")]
  Deny,
  #[serde(rename = "allow")]
  Allow,
  #[serde(rename = "allowAndName")]
  AllowAndName,
  #[serde(rename = "default")]
  Default,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDownloadBehavior<'a> {
  pub behavior: Behavior,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub download_path: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub events_enabled: Option<bool>,
}

impl Command for SetDownloadBehavior<'_> {
  const METHOD: &'static str = "Browser.setDownloadBehavior";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelDownload<'a> {
  pub guid: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub browser_context_id: Option<&'a str>,
}

impl Command for CancelDownload<'_> {
  const METHOD: &'static str = "Browser.cancelDownload";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Close {}

impl Command for Close {
  const METHOD: &'static str = "Browser.close";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetVersionResponse {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub protocol_version: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub product: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub revision: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub user_agent: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub js_version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetVersion {}

impl Command for GetVersion {
  const METHOD: &'static str = "Browser.getVersion";
  type Response = GetVersionResponse;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowState {
  #[serde(rename = "normal")]
  Normal,
  #[serde(rename = "minimized")]
  Minimized,
  #[serde(rename = "maximized")]
  Maximized,
  #[serde(rename = "fullscreen")]
  Fullscreen,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bounds {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub left: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub top: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub width: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub height: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub window_state: Option<WindowState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetWindowBoundsResponse {
  pub bounds: Bounds,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetWindowBounds {
  pub window_id: i64,
}

impl Command for GetWindowBounds {
  const METHOD: &'static str = "Browser.getWindowBounds";
  type Response = GetWindowBoundsResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetWindowForTargetResponse {
  pub window_id: i64,
  pub bounds: Bounds,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetWindowForTarget<'a> {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub target_id: Option<&'a str>,
}

impl Command for GetWindowForTarget<'_> {
  const METHOD: &'static str = "Browser.getWindowForTarget";
  type Response = GetWindowForTargetResponse;
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetWindowBounds {
  pub window_id: i64,
  pub bounds: Bounds,
}

impl Command for SetWindowBounds {
  const METHOD: &'static str = "Browser.setWindowBounds";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetContentsSize {
  pub window_id: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub width: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub height: Option<i64>,
}

impl Command for SetContentsSize {
  const METHOD: &'static str = "Browser.setContentsSize";
  type Response = EmptyResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadWillBeginEvent {
  pub frame_id: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub guid: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub url: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub suggested_filename: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadProgressState {
  #[serde(rename = "inProgress")]
  InProgress,
  #[serde(rename = "completed")]
  Completed,
  #[serde(rename = "canceled")]
  Canceled,
  /// One this protocol does not have.
  #[default]
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgressEvent {
  #[serde(default, deserialize_with = "crate::or_default")]
  pub guid: String,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub total_bytes: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub received_bytes: f64,
  #[serde(default, deserialize_with = "crate::or_default")]
  pub state: DownloadProgressState,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub file_path: Option<String>,
}
