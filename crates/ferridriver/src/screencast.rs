//! Page screencast controller: video recording, live frame streaming, action
//! decorations, and user overlays.
//!
//! Mirrors Playwright 1.64's `class Screencast`
//! (`packages/playwright-core/src/client/screencast.ts`):
//!
//! ```text
//! interface Screencast {
//!   start(options?: {
//!     path?: string;
//!     size?: { width: number; height: number };
//!     fps?: number;
//!     quality?: number;
//!     onFrame?: (frame: { data: Buffer; timestamp: number; viewportWidth: number; viewportHeight: number }) => Promise<void> | void;
//!   }): Promise<Disposable>;
//!   stop(): Promise<void>;
//!   showActions(options?: {
//!     position?: 'top-left' | 'top' | 'top-right' | 'bottom-left' | 'bottom' | 'bottom-right';
//!     duration?: number;
//!     fontSize?: number;
//!     style?: {
//!       point?: string | Record<string, string | number>;
//!       highlight?: string | Record<string, string | number>;
//!       title?: string | Record<string, string | number>;
//!     };
//!     cursor?: boolean;
//!   }): Promise<Disposable>;
//!   hideActions(): Promise<void>;
//!   showOverlay(html: string, options?: { duration?: number }): Promise<Disposable>;
//!   hideOverlay(id?: string): Promise<void>;
//!   showOverlays(): Promise<void>;
//!   hideOverlays(): Promise<void>;
//!   showChapter(title: string, options?: { description?: string; duration?: number }): Promise<void>;
//! }
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustc_hash::FxHashSet;

use crate::backend::screencast::{ScreencastParams, ScreencastSubscription};
use crate::error::{FerriError, Result};
use crate::options::VideoSize;
use crate::page::Page;
use crate::video::{VideoRecordingHandle, normalize_fps};

/// Default JPEG quality for `page.screencast.start(...)`.
/// Matches Playwright's `DEFAULT_SCREENCAST_OPTIONS.quality` (`90`).
pub const DEFAULT_QUALITY: u8 = 90;

/// Default action decoration fade duration in milliseconds.
pub const DEFAULT_ACTION_DURATION_MS: u64 = 500;

/// Default action title font size in CSS pixels.
pub const DEFAULT_ACTION_FONT_SIZE_PX: u32 = 24;

/// Default chapter overlay display duration in milliseconds.
pub const DEFAULT_CHAPTER_DURATION_MS: u64 = 2_000;

/// Live screencast frame delivered to [`ScreencastStartOptions::on_frame`].
///
/// Mirrors Playwright 1.64+ `onFrame` payload `{ data, timestamp, viewportWidth, viewportHeight }`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreencastFrame {
  /// Raw JPEG bytes.
  pub data: Vec<u8>,
  /// Presentation timestamp in seconds.
  pub timestamp: f64,
  /// Viewport width in CSS pixels (`metadata.deviceWidth` on CDP, or the page's viewport size).
  pub viewport_width: u32,
  /// Viewport height in CSS pixels (`metadata.deviceHeight` on CDP, or the page's viewport size).
  pub viewport_height: u32,
}

/// Callback invoked for each live screencast frame.
pub type OnFrameCallback = Arc<dyn Fn(ScreencastFrame) + Send + Sync + 'static>;

/// Options for [`Screencast::start`].
#[derive(Clone, Default)]
pub struct ScreencastStartOptions {
  /// Optional output file path for video recording (`.mp4` or `.webm`).
  pub path: Option<PathBuf>,
  /// Optional frame dimensions. When omitted, follows the page's viewport
  /// scaled within 800x800 (or `800x600` when no viewport is set).
  pub size: Option<VideoSize>,
  /// Optional target frame rate (`1..=120`, default `25`).
  pub fps: Option<u32>,
  /// Optional JPEG quality (`1..=100`, default `90`).
  pub quality: Option<u8>,
  /// Optional live frame callback receiving [`ScreencastFrame`].
  pub on_frame: Option<OnFrameCallback>,
}

impl std::fmt::Debug for ScreencastStartOptions {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ScreencastStartOptions")
      .field("path", &self.path)
      .field("size", &self.size)
      .field("fps", &self.fps)
      .field("quality", &self.quality)
      .field("has_on_frame", &self.on_frame.is_some())
      .finish()
  }
}

impl ScreencastStartOptions {
  /// Construct empty screencast start options.
  #[must_use]
  pub fn new() -> Self {
    Self::default()
  }

  /// Record video to `path`.
  #[must_use]
  pub fn path(mut self, path: impl Into<PathBuf>) -> Self {
    self.path = Some(path.into());
    self
  }

  /// Set the target frame size.
  #[must_use]
  pub const fn size(mut self, width: u32, height: u32) -> Self {
    self.size = Some(VideoSize { width, height });
    self
  }

  /// Set the target frame rate (`1..=120`).
  #[must_use]
  pub const fn fps(mut self, fps: u32) -> Self {
    self.fps = Some(fps);
    self
  }

  /// Set the JPEG quality (`1..=100`).
  #[must_use]
  pub const fn quality(mut self, quality: u8) -> Self {
    self.quality = Some(quality);
    self
  }

  /// Register a live frame callback.
  #[must_use]
  pub fn on_frame(mut self, callback: impl Fn(ScreencastFrame) + Send + Sync + 'static) -> Self {
    self.on_frame = Some(Arc::new(callback));
    self
  }

  /// Resolved FPS clamped to `1..=120` (default `25`).
  #[must_use]
  pub fn resolved_fps(&self) -> u32 {
    normalize_fps(self.fps)
  }

  /// Resolved JPEG quality clamped to `1..=100` (default `90`).
  #[must_use]
  pub fn resolved_quality(&self) -> u8 {
    self.quality.unwrap_or(DEFAULT_QUALITY).clamp(1, 100)
  }

  /// Resolved even frame dimensions, honoring explicit `size` or scaling
  /// `viewport` to fit within 800x800 (`800x600` when absent).
  #[must_use]
  pub fn resolved_size(&self, viewport: Option<(i64, i64)>) -> (u32, u32) {
    let (width, height) = match (self.size, viewport) {
      (Some(size), _) => (size.width, size.height),
      (None, Some((width, height))) if width > 0 && height > 0 => {
        let (w, h) = (width.unsigned_abs(), height.unsigned_abs());
        let longest = w.max(h);
        let fit = |side: u64| {
          let scaled = if longest > 800 { side * 800 / longest } else { side };
          u32::try_from(scaled).unwrap_or(800)
        };
        (fit(w), fit(h))
      },
      _ => (800, 600),
    };
    ((width & !1).max(2), (height & !1).max(2))
  }
}

/// Position of the action title banner for [`ShowActionsOptions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActionPosition {
  TopLeft,
  Top,
  #[default]
  TopRight,
  BottomLeft,
  Bottom,
  BottomRight,
}

impl ActionPosition {
  /// Wire/CSS position keyword.
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::TopLeft => "top-left",
      Self::Top => "top",
      Self::TopRight => "top-right",
      Self::BottomLeft => "bottom-left",
      Self::Bottom => "bottom",
      Self::BottomRight => "bottom-right",
    }
  }
}

/// CSS style declaration accepted by [`ActionDecorationStyle`]: either raw CSS
/// text (`"background: red;"`) or a map of CSS property-value pairs
/// (`{ backgroundColor: "red", borderRadius: "50%" }`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum StyleDeclaration {
  CssText(String),
  Properties(BTreeMap<String, serde_json::Value>),
}

impl StyleDeclaration {
  /// Serialize to an inline `element.style.cssText` string, translating
  /// camelCase JS property names into kebab-case CSS property names.
  #[must_use]
  pub fn to_css_text(&self) -> String {
    match self {
      Self::CssText(text) => text.clone(),
      Self::Properties(map) => {
        let mut out = String::new();
        for (key, value) in map {
          let formatted = match value {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Bool(b) => b.to_string(),
            _ => continue,
          };
          if !out.is_empty() {
            out.push(' ');
          }
          out.push_str(&camel_to_kebab(key));
          out.push_str(": ");
          out.push_str(&formatted);
          out.push(';');
        }
        out
      },
    }
  }
}

/// Convert camelCase CSS property names (e.g. `backgroundColor`) into
/// kebab-case (`background-color`), leaving CSS custom properties (`--foo`)
/// and already-kebab names intact.
fn camel_to_kebab(name: &str) -> String {
  if name.starts_with("--") {
    return name.to_string();
  }
  let mut out = String::with_capacity(name.len() + 4);
  for ch in name.chars() {
    if ch.is_ascii_uppercase() {
      out.push('-');
      out.push(ch.to_ascii_lowercase());
    } else {
      out.push(ch);
    }
  }
  out
}

/// Per-decoration CSS style overrides for [`ShowActionsOptions::style`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionDecorationStyle {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub point: Option<StyleDeclaration>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub highlight: Option<StyleDeclaration>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub title: Option<StyleDeclaration>,
}

/// Options for [`Screencast::show_actions`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowActionsOptions {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub position: Option<ActionPosition>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub duration: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub font_size: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub style: Option<ActionDecorationStyle>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cursor: Option<bool>,
}

impl ShowActionsOptions {
  /// Effective action decoration duration in milliseconds.
  #[must_use]
  pub fn resolved_duration(&self) -> u64 {
    self.duration.unwrap_or(DEFAULT_ACTION_DURATION_MS)
  }

  /// Effective action title banner position.
  #[must_use]
  pub fn resolved_position(&self) -> ActionPosition {
    self.position.unwrap_or_default()
  }

  /// Effective action title font size in CSS pixels.
  #[must_use]
  pub fn resolved_font_size(&self) -> u32 {
    self.font_size.unwrap_or(DEFAULT_ACTION_FONT_SIZE_PX)
  }

  /// Whether the animated action cursor is enabled.
  #[must_use]
  pub fn resolved_cursor(&self) -> bool {
    self.cursor.unwrap_or(false)
  }

  /// Resolved inline CSS text for the action point decoration.
  #[must_use]
  pub fn resolved_point_css(&self) -> String {
    self
      .style
      .as_ref()
      .and_then(|s| s.point.as_ref())
      .map_or_else(
        || {
          "width: 20px; height: 20px; border-radius: 50%; background: rgba(255, 69, 58, 0.45); border: 2px solid rgba(255, 69, 58, 0.9);".to_string()
        },
        StyleDeclaration::to_css_text,
      )
  }

  /// Resolved inline CSS text for the element highlight decoration.
  #[must_use]
  pub fn resolved_highlight_css(&self) -> String {
    self.style.as_ref().and_then(|s| s.highlight.as_ref()).map_or_else(
      || {
        "background: rgba(111, 168, 220, 0.25); outline: 2px solid rgba(111, 168, 220, 0.9); border-radius: 2px;"
          .to_string()
      },
      StyleDeclaration::to_css_text,
    )
  }

  /// Resolved inline CSS text for the action title banner, combining
  /// `fontSize` with any custom `style.title` declaration.
  #[must_use]
  pub fn resolved_title_css(&self) -> String {
    let base = format!("font-size: {}px;", self.resolved_font_size());
    match self.style.as_ref().and_then(|s| s.title.as_ref()) {
      Some(custom) => {
        let extra = custom.to_css_text();
        if extra.is_empty() {
          base
        } else {
          format!("{base} {extra}")
        }
      },
      None => base,
    }
  }
}

/// Options for [`Screencast::show_overlay`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowOverlayOptions {
  /// Optional auto-hide duration in milliseconds.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub duration: Option<u64>,
}

/// Options for [`Screencast::show_chapter`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowChapterOptions {
  /// Optional description displayed below the chapter title.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub description: Option<String>,
  /// Display duration in milliseconds (default `2000`).
  #[serde(skip_serializing_if = "Option::is_none")]
  pub duration: Option<u64>,
}

struct LiveFrameStream {
  subscription: ScreencastSubscription,
  pump_task: tokio::task::JoinHandle<()>,
}

struct ActiveScreencast {
  session_id: u64,
  recording: Option<VideoRecordingHandle>,
  live_stream: Option<LiveFrameStream>,
}

/// Per-page screencast state stored on [`Page`].
#[derive(Default)]
pub(crate) struct ScreencastState {
  next_session_id: u64,
  active: Option<ActiveScreencast>,
  show_actions: Option<ShowActionsOptions>,
  next_overlay_id: u64,
  overlays: FxHashSet<String>,
}

/// Handle returned by [`Screencast::start`]. Calling [`Self::stop`] or
/// [`Self::dispose`] finalizes the recording and stops live frame delivery.
/// Idempotent: subsequent calls are no-ops.
#[derive(Clone)]
pub struct ScreencastSession {
  screencast: Screencast,
  session_id: u64,
  stopped: Arc<AtomicBool>,
}

impl ScreencastSession {
  /// Stop this screencast session if it is still active, returning the written
  /// video file path when recording to disk.
  ///
  /// # Errors
  ///
  /// Propagates any encoder or I/O failure while finalizing the video file.
  pub async fn stop(&self) -> Result<Option<PathBuf>> {
    if self.stopped.swap(true, Ordering::AcqRel) {
      return Ok(None);
    }
    self.screencast.stop_session(self.session_id).await
  }

  /// Dispose this screencast session (Playwright `Disposable.dispose()`).
  ///
  /// # Errors
  ///
  /// Propagates any failure from [`Self::stop`].
  pub async fn dispose(&self) -> Result<()> {
    let _ = self.stop().await?;
    Ok(())
  }

  /// Convert into a generic [`crate::Disposable`] whose `dispose()` stops this
  /// screencast session.
  #[must_use]
  pub fn into_disposable(self) -> crate::Disposable {
    crate::Disposable::new(move || async move { self.dispose().await })
  }
}

impl std::fmt::Debug for ScreencastSession {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ScreencastSession")
      .field("session_id", &self.session_id)
      .field("stopped", &self.stopped.load(Ordering::Acquire))
      .finish_non_exhaustive()
  }
}

/// Handle returned by [`Screencast::show_overlay`]. Exposes the overlay `id`
/// for [`Screencast::hide_overlay`] and a `dispose()` method for cleanup.
#[derive(Clone)]
pub struct OverlayHandle {
  id: String,
  screencast: Screencast,
  disposed: Arc<AtomicBool>,
}

impl OverlayHandle {
  /// The unique identifier of this overlay.
  #[must_use]
  pub fn id(&self) -> &str {
    &self.id
  }

  /// Remove this overlay from the page. Idempotent.
  ///
  /// # Errors
  ///
  /// Returns an error if evaluating the removal script fails on a live page.
  pub async fn dispose(&self) -> Result<()> {
    if self.disposed.swap(true, Ordering::AcqRel) {
      return Ok(());
    }
    self.screencast.hide_overlay(&self.id).await
  }

  /// Convert into a generic [`crate::Disposable`].
  #[must_use]
  pub fn into_disposable(self) -> crate::Disposable {
    crate::Disposable::new(move || async move { self.dispose().await })
  }
}

impl std::fmt::Debug for OverlayHandle {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("OverlayHandle")
      .field("id", &self.id)
      .field("disposed", &self.disposed.load(Ordering::Acquire))
      .finish_non_exhaustive()
  }
}

/// Resolve a backend frame's viewport dimensions in CSS pixels with zero extra RTT:
/// prefer protocol metadata (`deviceWidth`/`deviceHeight` on CDP), fall back to
/// the page's cached viewport size, and finally to the screencast frame dimensions.
fn resolve_viewport_dimensions(
  device_width: Option<u32>,
  device_height: Option<u32>,
  page_viewport: Option<(i64, i64)>,
  fallback: (u32, u32),
) -> (u32, u32) {
  if let (Some(w), Some(h)) = (device_width, device_height)
    && w > 0
    && h > 0
  {
    return (w, h);
  }
  if let Some((w, h)) = page_viewport
    && w > 0
    && h > 0
  {
    return (
      u32::try_from(w).unwrap_or(fallback.0),
      u32::try_from(h).unwrap_or(fallback.1),
    );
  }
  fallback
}

/// Resolve a backend frame timestamp to a valid presentation timestamp in
/// seconds, falling back to current Unix epoch seconds if the backend emitted
/// an invalid or non-positive sentinel.
fn resolve_frame_timestamp(timestamp: f64) -> f64 {
  if timestamp.is_finite() && timestamp > 0.0 {
    timestamp
  } else {
    SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .unwrap_or_default()
      .as_secs_f64()
  }
}

/// Escape plain text for safe interpolation into chapter card HTML.
fn escape_html(input: &str) -> String {
  let mut escaped = String::with_capacity(input.len());
  for ch in input.chars() {
    match ch {
      '&' => escaped.push_str("&amp;"),
      '<' => escaped.push_str("&lt;"),
      '>' => escaped.push_str("&gt;"),
      '"' => escaped.push_str("&quot;"),
      '\'' => escaped.push_str("&#39;"),
      other => escaped.push(other),
    }
  }
  escaped
}

/// Build non-intrusive chapter overlay markup for [`Screencast::show_chapter`].
fn render_chapter_html(title: &str, description: Option<&str>) -> String {
  let safe_title = escape_html(title);
  let desc_block = description.filter(|d| !d.is_empty()).map_or_else(String::new, |desc| {
    let safe_desc = escape_html(desc);
    format!(
      "<div style=\"margin-top:10px;font-size:18px;font-weight:400;opacity:0.88;line-height:1.45;\">{safe_desc}</div>"
    )
  });
  format!(
    "<div data-pw-chapter=\"true\" style=\"position:fixed;inset:0;display:flex;align-items:center;justify-content:center;background:rgba(15,23,42,0.72);backdrop-filter:blur(6px);pointer-events:none;font-family:system-ui,-apple-system,sans-serif;color:#ffffff;padding:32px;box-sizing:border-box;\">\
       <div style=\"max-width:720px;text-align:center;padding:28px 36px;border-radius:14px;background:rgba(15,23,42,0.88);box-shadow:0 20px 50px rgba(0,0,0,0.45);border:1px solid rgba(255,255,255,0.14);\">\
         <div style=\"font-size:32px;font-weight:700;letter-spacing:-0.01em;line-height:1.25;\">{safe_title}</div>\
         {desc_block}\
       </div>\
     </div>"
  )
}

/// Bootstrap `window.__fdScreencastHighlight` backed by the vendored
/// `window.__fdDevtools.Highlight` class (which owns `_screencastDecorations`,
/// `_actionCursorElement`, `_titleElement`, and `_userOverlayContainer`).
const ENSURE_HIGHLIGHT_HOST_JS: &str = r"(function() {
  if (!window.__fdScreencastHighlight) {
    if (window.__fdDevtools && typeof window.__fdDevtools.Highlight === 'function') {
      var stub = {
        document: document,
        window: window,
        isUnderTest: false,
        utils: {
          builtins: {
            setTimeout: window.setTimeout.bind(window),
            clearTimeout: window.clearTimeout.bind(window),
            requestAnimationFrame: window.requestAnimationFrame.bind(window),
            cancelAnimationFrame: window.cancelAnimationFrame.bind(window)
          }
        }
      };
      window.__fdScreencastHighlight = new window.__fdDevtools.Highlight(stub);
    } else {
      var host = document.createElement('div');
      host.setAttribute('data-pw-screencast-host', 'true');
      host.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483647;';
      var overlays = new Map();
      window.__fdScreencastHighlight = {
        install: function() {
          if (document.documentElement && !document.documentElement.contains(host))
            document.documentElement.appendChild(host);
        },
        showScreencastHighlight: function() {},
        showScreencastPoint: function() {},
        hideScreencastDecorations: function() {},
        moveActionCursor: function() {},
        hideActionCursor: function() {},
        showActionTitle: function() {},
        hideActionTitle: function() {},
        addUserOverlay: function(id, html) {
          var el = document.createElement('div');
          el.className = 'x-pw-user-overlay';
          el.innerHTML = html;
          for (var s of el.querySelectorAll('script')) s.remove();
          for (var node of el.querySelectorAll('*')) {
            for (var attr of [...node.attributes]) {
              if (attr.name.startsWith('on')) node.removeAttribute(attr.name);
            }
          }
          overlays.set(id, el);
          host.appendChild(el);
          return id;
        },
        removeUserOverlay: function(id) {
          var el = overlays.get(id);
          if (el) { el.remove(); overlays.delete(id); }
        },
        setUserOverlaysVisible: function(visible) {
          host.style.display = visible ? '' : 'none';
        }
      };
    }
  }
  try { window.__fdScreencastHighlight.install(); } catch (_) {}
})()";

/// Playwright 1.64 `page.screencast` controller.
#[derive(Clone)]
pub struct Screencast {
  page: Page,
}

impl std::fmt::Debug for Screencast {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Screencast").finish_non_exhaustive()
  }
}

impl Screencast {
  pub(crate) fn new(page: Page) -> Self {
    Self { page }
  }

  fn state(&self) -> &tokio::sync::Mutex<ScreencastState> {
    self.page.screencast_state()
  }

  /// Start video recording and/or live frame streaming on this page.
  ///
  /// Mirrors Playwright's `page.screencast.start(options?)`.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] if a screencast is already active,
  /// or propagates backend / filesystem errors when starting capture.
  pub async fn start(&self, options: ScreencastStartOptions) -> Result<ScreencastSession> {
    let mut state = self.state().lock().await;
    if state.active.is_some() {
      return Err(FerriError::invalid_argument(
        "screencast",
        "Screencast is already started",
      ));
    }

    let (width, height) = options.resolved_size(self.page.viewport_size().map(|size| (size.width, size.height)));
    let quality = options.resolved_quality();
    let fps = options.resolved_fps();
    let explicit_fps = options.fps.map(|f| normalize_fps(Some(f)));

    let recording = if let Some(path) = options.path {
      if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
      {
        tokio::fs::create_dir_all(parent)
          .await
          .map_err(|e| FerriError::io(format!("screencast create dir {}", parent.display()), e))?;
      }
      Some(crate::video::start_recording_with_fps(&self.page, path, width, height, quality, Some(fps)).await?)
    } else {
      None
    };

    let live_stream = if let Some(on_frame) = options.on_frame {
      let params = ScreencastParams::new(quality, width, height);
      let (subscription, mut frames) = match self.page.inner().subscribe_screencast(params).await {
        Ok(pair) => pair,
        Err(err) => {
          if let Some(rec) = recording {
            let _ = rec.stop().await;
          }
          return Err(err);
        },
      };
      let min_interval = explicit_fps.map(|rate| Duration::from_secs_f64(1.0 / f64::from(rate)));
      let page_ref = self.page.clone();
      let pump_task = tokio::spawn(async move {
        let mut last_emitted: Option<Instant> = None;
        while let Some(frame) = frames.recv().await {
          if let Some(interval) = min_interval
            && let Some(prev) = last_emitted
            && frame.received_at.saturating_duration_since(prev) < interval
          {
            continue;
          }
          last_emitted = Some(frame.received_at);
          let ts = resolve_frame_timestamp(frame.timestamp);
          let (viewport_width, viewport_height) = resolve_viewport_dimensions(
            frame.device_width,
            frame.device_height,
            page_ref.viewport_size().map(|size| (size.width, size.height)),
            (width, height),
          );
          let shown = ScreencastFrame {
            data: frame.data,
            timestamp: ts,
            viewport_width,
            viewport_height,
          };
          let _ = crate::callback::contained(|| on_frame(shown));
        }
      });
      Some(LiveFrameStream {
        subscription,
        pump_task,
      })
    } else if recording.is_none() {
      // Bare `screencast.start()` with neither `path` nor `onFrame`: keep a
      // live screencast subscription active until `stop()`.
      let params = ScreencastParams::new(quality, width, height);
      let (subscription, mut frames) = self.page.inner().subscribe_screencast(params).await?;
      let pump_task = tokio::spawn(async move { while frames.recv().await.is_some() {} });
      Some(LiveFrameStream {
        subscription,
        pump_task,
      })
    } else {
      None
    };

    state.next_session_id += 1;
    let session_id = state.next_session_id;
    state.active = Some(ActiveScreencast {
      session_id,
      recording,
      live_stream,
    });
    drop(state);

    Ok(ScreencastSession {
      screencast: self.clone(),
      session_id,
      stopped: Arc::new(AtomicBool::new(false)),
    })
  }

  /// Stop the active screencast on this page, finalizing any video recording.
  /// Idempotent: returns `Ok(None)` when no screencast is running.
  ///
  /// # Errors
  ///
  /// Propagates any encoder or I/O error while finalizing the recorded video.
  pub async fn stop(&self) -> Result<Option<PathBuf>> {
    let active = self.state().lock().await.active.take();
    Self::finish_active(active).await
  }

  async fn stop_session(&self, session_id: u64) -> Result<Option<PathBuf>> {
    let active = {
      let mut state = self.state().lock().await;
      if state.active.as_ref().is_some_and(|a| a.session_id == session_id) {
        state.active.take()
      } else {
        None
      }
    };
    Self::finish_active(active).await
  }

  async fn finish_active(active: Option<ActiveScreencast>) -> Result<Option<PathBuf>> {
    let Some(active) = active else {
      return Ok(None);
    };
    if let Some(live) = active.live_stream {
      live.subscription.stop().await;
      let _ = live.pump_task.await;
    }
    if let Some(recording) = active.recording {
      let path = recording.stop().await?;
      return Ok(Some(path));
    }
    Ok(None)
  }

  /// Return the currently configured [`ShowActionsOptions`], if action
  /// decorations are enabled.
  pub async fn active_show_actions(&self) -> Option<ShowActionsOptions> {
    self.state().lock().await.show_actions.clone()
  }

  /// Show visual decorations for actions (point, highlight, title, and
  /// optional animated cursor) on the page.
  ///
  /// Mirrors Playwright 1.64's `page.screencast.showActions(options?)`.
  ///
  /// # Errors
  ///
  /// Returns an error if injecting or configuring the overlay fails.
  #[track_caller]
  pub fn show_actions(&self) -> crate::action::Action<'static, ShowActionsOptions, crate::Disposable> {
    let screencast = self.clone();
    crate::action::Action::new(move |options| Box::pin(async move { screencast.show_actions_impl(options).await }))
  }

  async fn show_actions_impl(&self, opts: ShowActionsOptions) -> Result<crate::Disposable> {
    self.ensure_highlight_host().await?;

    let config = serde_json::json!({
      "position": opts.resolved_position().as_str(),
      "duration": opts.resolved_duration(),
      "fontSize": opts.resolved_font_size(),
      "cursor": opts.resolved_cursor(),
      "pointStyle": opts.resolved_point_css(),
      "highlightStyle": opts.resolved_highlight_css(),
      "titleStyle": opts.resolved_title_css(),
    });
    let config_json =
      serde_json::to_string(&config).map_err(|e| FerriError::backend(format!("serialize showActions config: {e}")))?;

    let script = format!(
      r"(function(cfg) {{
        var h = window.__fdScreencastHighlight;
        if (!h) return;
        window.__fdScreencastActionsConfig = cfg;
        if (window.__fdScreencastActionsCleanup) {{
          window.__fdScreencastActionsCleanup();
        }}
        var onPointerMove = function(e) {{
          if (cfg.cursor) h.moveActionCursor(e.clientX, e.clientY, cfg.duration);
        }};
        var onPointerDown = function(e) {{
          h.install();
          if (cfg.cursor) h.moveActionCursor(e.clientX, e.clientY, cfg.duration);
          h.showScreencastPoint(e.clientX, e.clientY, cfg.pointStyle, cfg.duration);
          var target = e.target;
          if (target && typeof target.getBoundingClientRect === 'function') {{
            var rect = target.getBoundingClientRect();
            if (rect.width > 0 || rect.height > 0) {{
              h.showScreencastHighlight(
                {{ x: rect.x, y: rect.y, width: rect.width, height: rect.height }},
                cfg.highlightStyle,
                cfg.duration
              );
            }}
            var label = (target.getAttribute && (target.getAttribute('aria-label') || target.getAttribute('title')))
              || (target.textContent || '').trim().slice(0, 60)
              || (target.tagName || '').toLowerCase();
            if (label) {{
              h.showActionTitle(label, cfg.duration, cfg.position, cfg.titleStyle);
            }}
          }}
        }};
        document.addEventListener('pointermove', onPointerMove, true);
        document.addEventListener('pointerdown', onPointerDown, true);
        window.__fdScreencastActionsCleanup = function() {{
          document.removeEventListener('pointermove', onPointerMove, true);
          document.removeEventListener('pointerdown', onPointerDown, true);
          window.__fdScreencastActionsCleanup = null;
        }};
      }})({config_json})"
    );
    let _ = self.page.inner().evaluate(&script).await?;
    self.state().lock().await.show_actions = Some(opts);

    let screencast = self.clone();
    Ok(crate::Disposable::new(move || async move {
      screencast.hide_actions().await
    }))
  }

  /// Hide action decorations and tear down action listeners on the page.
  ///
  /// Mirrors Playwright's `page.screencast.hideActions()`.
  ///
  /// # Errors
  ///
  /// Returns an error if evaluating the teardown script fails on a live page.
  pub async fn hide_actions(&self) -> Result<()> {
    self.state().lock().await.show_actions = None;
    if self.page.is_closed() {
      return Ok(());
    }
    let _ = self
      .page
      .inner()
      .evaluate(
        r"(function() {
          if (window.__fdScreencastActionsCleanup) window.__fdScreencastActionsCleanup();
          window.__fdScreencastActionsConfig = null;
          var h = window.__fdScreencastHighlight;
          if (h) {
            h.hideScreencastDecorations();
            h.hideActionTitle();
            h.hideActionCursor();
          }
        })()",
      )
      .await?;
    Ok(())
  }

  /// Inject a non-intrusive HTML overlay into the page's screencast glass pane.
  ///
  /// Mirrors Playwright's `page.screencast.showOverlay(html, options?)`.
  ///
  /// # Errors
  ///
  /// Returns an error if injecting the overlay fails.
  #[track_caller]
  pub fn show_overlay(
    &self,
    html: impl AsRef<str>,
  ) -> crate::action::Action<'static, ShowOverlayOptions, OverlayHandle> {
    self.show_overlay_action(html.as_ref())
  }

  #[track_caller]
  fn show_overlay_action(&self, html: &str) -> crate::action::Action<'static, ShowOverlayOptions, OverlayHandle> {
    let (screencast, html) = (self.clone(), html.to_owned());
    crate::action::Action::new(move |options: ShowOverlayOptions| {
      Box::pin(async move { screencast.show_overlay_impl(&html, options.duration).await })
    })
  }

  async fn show_overlay_impl(&self, html: &str, duration: Option<u64>) -> Result<OverlayHandle> {
    self.ensure_highlight_host().await?;

    let id = {
      let mut state = self.state().lock().await;
      state.next_overlay_id += 1;
      let id = format!("overlay-{}", state.next_overlay_id);
      state.overlays.insert(id.clone());
      id
    };

    let id_json = serde_json::to_string(&id).map_err(|e| FerriError::backend(format!("serialize overlay id: {e}")))?;
    let html_json =
      serde_json::to_string(html).map_err(|e| FerriError::backend(format!("serialize overlay html: {e}")))?;
    let script = format!(
      "(function(){{ var h = window.__fdScreencastHighlight; if (h) {{ h.install(); h.addUserOverlay({id_json}, {html_json}); }} }})()"
    );
    if let Err(err) = self.page.inner().evaluate(&script).await {
      self.state().lock().await.overlays.remove(&id);
      return Err(err);
    }

    let handle = OverlayHandle {
      id,
      screencast: self.clone(),
      disposed: Arc::new(AtomicBool::new(false)),
    };

    if let Some(duration_ms) = duration {
      let timer_handle = handle.clone();
      tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(duration_ms)).await;
        let _ = timer_handle.dispose().await;
      });
    }

    Ok(handle)
  }

  /// Playwright: `page.screencast.hideOverlay(id)`. Remove one overlay, as
  /// [`OverlayHandle::dispose`] does.
  ///
  /// # Errors
  ///
  /// Returns an error if evaluating the removal script fails on a live page.
  pub async fn hide_overlay(&self, id: impl AsRef<str>) -> Result<()> {
    let id = id.as_ref();
    self.take_overlays(Some(id)).await
  }

  /// Playwright: `page.screencast.hideOverlay()`. Remove every overlay there
  /// is; [`Self::hide_overlays`] only keeps them from showing.
  ///
  /// # Errors
  ///
  /// As [`Self::hide_overlay`].
  pub async fn remove_overlays(&self) -> Result<()> {
    self.take_overlays(None).await
  }

  async fn take_overlays(&self, id: Option<&str>) -> Result<()> {
    let ids: Vec<String> = {
      let mut state = self.state().lock().await;
      match id {
        Some(target) => {
          state.overlays.remove(target);
          vec![target.to_string()]
        },
        None => state.overlays.drain().collect(),
      }
    };
    if self.page.is_closed() || ids.is_empty() {
      return Ok(());
    }
    let ids_json =
      serde_json::to_string(&ids).map_err(|e| FerriError::backend(format!("serialize overlay ids: {e}")))?;
    let script = format!(
      "(function(ids){{ var h = window.__fdScreencastHighlight; if (!h) return; for (var i = 0; i < ids.length; i++) h.removeUserOverlay(ids[i]); }})({ids_json})"
    );
    let _ = self.page.inner().evaluate(&script).await?;
    Ok(())
  }

  /// Make all active user overlays visible.
  ///
  /// # Errors
  ///
  /// Returns an error if the page evaluation fails.
  pub async fn show_overlays(&self) -> Result<()> {
    self.set_overlays_visible(true).await
  }

  /// Temporarily hide all active user overlays without removing them.
  ///
  /// # Errors
  ///
  /// Returns an error if the page evaluation fails.
  pub async fn hide_overlays(&self) -> Result<()> {
    self.set_overlays_visible(false).await
  }

  async fn set_overlays_visible(&self, visible: bool) -> Result<()> {
    if self.page.is_closed() {
      return Ok(());
    }
    let script = format!(
      "(function(){{ var h = window.__fdScreencastHighlight; if (h) h.setUserOverlaysVisible({visible}); }})()"
    );
    let _ = self.page.inner().evaluate(&script).await?;
    Ok(())
  }

  /// Display a chapter title card overlay for `options.duration` milliseconds
  /// (default `2000` ms), then automatically remove it before returning.
  ///
  /// Mirrors Playwright's `page.screencast.showChapter(title, options?)`.
  ///
  /// # Errors
  ///
  /// Returns an error if injecting or removing the chapter overlay fails.
  #[track_caller]
  pub fn show_chapter(&self, title: impl AsRef<str>) -> crate::action::Action<'static, ShowChapterOptions, ()> {
    self.show_chapter_action(title.as_ref())
  }

  #[track_caller]
  fn show_chapter_action(&self, title: &str) -> crate::action::Action<'static, ShowChapterOptions, ()> {
    let (screencast, title) = (self.clone(), title.to_owned());
    crate::action::Action::new(move |options| {
      Box::pin(async move { screencast.show_chapter_impl(&title, options).await })
    })
  }

  async fn show_chapter_impl(&self, title: &str, opts: ShowChapterOptions) -> Result<()> {
    let duration_ms = opts.duration.unwrap_or(DEFAULT_CHAPTER_DURATION_MS);
    let html = render_chapter_html(title, opts.description.as_deref());
    let overlay = self.show_overlay(&html).await?;
    if duration_ms > 0 {
      tokio::time::sleep(Duration::from_millis(duration_ms)).await;
    }
    overlay.dispose().await
  }

  async fn ensure_highlight_host(&self) -> Result<()> {
    let _ = crate::selectors::ensure_devtools_support(self.page.inner(), None).await;
    let _ = self.page.inner().evaluate(ENSURE_HIGHLIGHT_HOST_JS).await?;
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::video::{DEFAULT_FPS, MAX_FPS, MIN_FPS};

  #[test]
  fn screencast_start_options_defaults_and_resolution() {
    let defaults = ScreencastStartOptions::new();
    assert_eq!(defaults.resolved_fps(), DEFAULT_FPS);
    assert_eq!(defaults.resolved_quality(), DEFAULT_QUALITY);
    assert_eq!(defaults.resolved_size(None), (800, 600));
    assert_eq!(defaults.resolved_size(Some((1280, 720))), (800, 450));
    assert_eq!(defaults.resolved_size(Some((641, 481))), (640, 480));

    let custom = ScreencastStartOptions::new()
      .path("/tmp/demo.mp4")
      .size(1281, 721)
      .fps(60)
      .quality(85)
      .on_frame(|_frame| {});
    assert_eq!(custom.path, Some(PathBuf::from("/tmp/demo.mp4")));
    assert_eq!(custom.resolved_size(None), (1280, 720));
    assert_eq!(custom.resolved_fps(), 60);
    assert_eq!(custom.resolved_quality(), 85);
    assert!(custom.on_frame.is_some());

    // Bounds clamping
    assert_eq!(ScreencastStartOptions::new().fps(0).resolved_fps(), MIN_FPS);
    assert_eq!(ScreencastStartOptions::new().fps(999).resolved_fps(), MAX_FPS);
    assert_eq!(ScreencastStartOptions::new().quality(0).resolved_quality(), 1);
    assert_eq!(ScreencastStartOptions::new().quality(200).resolved_quality(), 100);
  }

  #[test]
  fn show_actions_options_deserializes_style_and_cursor() {
    let json = serde_json::json!({
      "position": "bottom-left",
      "duration": 650,
      "fontSize": 18,
      "cursor": true,
      "style": {
        "point": { "backgroundColor": "red", "borderWidth": 2, "--pw-ring": "4px" },
        "highlight": "outline: 2px solid orange;",
        "title": { "color": "#fff", "borderRadius": "8px" }
      }
    });
    let opts: ShowActionsOptions = serde_json::from_value(json).expect("parse ShowActionsOptions");
    assert_eq!(opts.resolved_position(), ActionPosition::BottomLeft);
    assert_eq!(opts.resolved_duration(), 650);
    assert_eq!(opts.resolved_font_size(), 18);
    assert!(opts.resolved_cursor());

    let point_css = opts.resolved_point_css();
    assert!(point_css.contains("background-color: red;"));
    assert!(point_css.contains("border-width: 2;"));
    assert!(point_css.contains("--pw-ring: 4px;"));

    assert_eq!(opts.resolved_highlight_css(), "outline: 2px solid orange;");

    let title_css = opts.resolved_title_css();
    assert!(title_css.starts_with("font-size: 18px;"));
    assert!(title_css.contains("color: #fff;"));
    assert!(title_css.contains("border-radius: 8px;"));
  }

  #[test]
  fn show_actions_options_defaults_are_well_formed() {
    let opts = ShowActionsOptions::default();
    assert_eq!(opts.resolved_position(), ActionPosition::TopRight);
    assert_eq!(opts.resolved_duration(), DEFAULT_ACTION_DURATION_MS);
    assert_eq!(opts.resolved_font_size(), DEFAULT_ACTION_FONT_SIZE_PX);
    assert!(!opts.resolved_cursor());
    assert_ne!(opts.resolved_point_css(), "");
    assert_ne!(opts.resolved_highlight_css(), "");
    assert_eq!(opts.resolved_title_css(), "font-size: 24px;");
  }

  #[test]
  fn chapter_html_escapes_markup_and_renders_optional_description() {
    let with_desc = render_chapter_html("Step <1> & \"Setup\"", Some("Click 'Continue' > next"));
    assert!(with_desc.contains("Step &lt;1&gt; &amp; &quot;Setup&quot;"));
    assert!(with_desc.contains("Click &#39;Continue&#39; &gt; next"));
    assert!(!with_desc.contains("<1>"));

    let without_desc = render_chapter_html("Intro", None);
    assert!(without_desc.contains("Intro"));
    assert!(!without_desc.contains("margin-top:10px"));
  }

  #[test]
  fn resolve_frame_timestamp_preserves_valid_and_falls_back_on_invalid() {
    assert!((resolve_frame_timestamp(1_700_000_000.25) - 1_700_000_000.25).abs() < f64::EPSILON);
    assert!(resolve_frame_timestamp(0.0) > 0.0);
    assert!(resolve_frame_timestamp(-5.0) > 0.0);
    assert!(resolve_frame_timestamp(f64::NAN) > 0.0);
    assert!(resolve_frame_timestamp(f64::INFINITY) > 0.0);
  }

  #[test]
  fn resolve_viewport_dimensions_prefers_metadata_then_page_viewport_then_fallback() {
    // CDP metadata deviceWidth/deviceHeight wins when both are non-zero.
    assert_eq!(
      resolve_viewport_dimensions(Some(1440), Some(900), Some((1280, 720)), (800, 600)),
      (1440, 900)
    );
    // Falls back to page viewport when metadata is absent or zero.
    assert_eq!(
      resolve_viewport_dimensions(None, None, Some((1280, 720)), (800, 600)),
      (1280, 720)
    );
    assert_eq!(
      resolve_viewport_dimensions(Some(0), Some(900), Some((1280, 720)), (800, 600)),
      (1280, 720)
    );
    // Falls back to resolved screencast size when both metadata and page viewport are absent.
    assert_eq!(resolve_viewport_dimensions(None, None, None, (800, 600)), (800, 600));
    assert_eq!(
      resolve_viewport_dimensions(None, None, Some((0, -1)), (640, 480)),
      (640, 480)
    );
  }
}
