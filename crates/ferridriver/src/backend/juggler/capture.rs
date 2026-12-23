//! Pictures of a page, and its accessibility tree.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

use super::page::JugglerPage;
use super::protocol::JugglerEvent;
use super::protocol::page::{
  Rect, ScreencastFrameAck, ScreencastFrameEvent, Screenshot, ScreenshotMimeType, StartScreencast, StopScreencast,
};
use crate::backend::screencast::{RawScreencast, RawScreencastFrame};
use crate::backend::{AxNodeData, BackgroundColor, ImageFormat, ScreenshotCapture, ScreenshotScale};
use crate::error::{FerriError, Result};

fn frame(event: ScreencastFrameEvent) -> Option<RawScreencastFrame> {
  Some(RawScreencastFrame {
    data: BASE64.decode(event.data).ok()?,
    timestamp: event.timestamp,
    device_width: Some(pixels(event.device_width)),
    device_height: Some(pixels(event.device_height)),
  })
}

#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "a cast from a float stops at the ends of the integer, and a picture is no larger"
)]
fn pixels(length: f64) -> u32 {
  length.round() as u32
}

impl JugglerPage {
  /// # Errors
  /// For any colour: Firefox draws no page without its background.
  pub fn set_background_color(color: Option<BackgroundColor>) -> Result<()> {
    match color {
      None => Ok(()),
      Some(_) => Err(FerriError::unsupported("omitBackground is not supported in Firefox")),
    }
  }

  /// # Errors
  /// When the page goes away, or has nothing at that place.
  pub async fn take_screenshot(&self, capture: ScreenshotCapture) -> Result<Vec<u8>> {
    let rect = match (capture.document_rect, capture.viewport_rect) {
      (Some(rect), _) => rect,
      (None, Some(mut rect)) => {
        // The browser counts from the top of the document.
        let scrolled = self
          .evaluate("[window.scrollX, window.scrollY]")
          .await?
          .unwrap_or_default();
        rect.x += scrolled[0].as_f64().unwrap_or(0.0);
        rect.y += scrolled[1].as_f64().unwrap_or(0.0);
        rect
      },
      (None, None) => return Err(FerriError::backend("screenshot: no rect to capture")),
    };
    let picture = self
      .send(&Screenshot {
        mime_type: match capture.format {
          ImageFormat::Png => ScreenshotMimeType::Png,
          ImageFormat::Jpeg => ScreenshotMimeType::Jpeg,
          ImageFormat::Webp => ScreenshotMimeType::Webp,
        },
        clip: Rect {
          x: rect.x,
          y: rect.y,
          width: rect.width,
          height: rect.height,
        },
        quality: capture.quality.map(Into::into),
        omit_device_scale_factor: Some(capture.scale == ScreenshotScale::Css),
      })
      .await?;
    BASE64
      .decode(picture.data)
      .map_err(|error| FerriError::protocol("Page.screenshot", error.to_string()))
  }

  /// # Errors
  /// When the page goes away.
  pub async fn accessibility_tree(&self) -> Result<Vec<AxNodeData>> {
    self.accessibility_tree_with_depth(-1).await
  }

  /// # Errors
  /// When the page goes away.
  pub async fn accessibility_tree_with_depth(&self, depth: i32) -> Result<Vec<AxNodeData>> {
    self.ensure_engine_injected().await?;
    self.evaluate(crate::selectors::AX_SUPPORT_JS).await?;
    let tree = self
      .evaluate(&format!("JSON.stringify(window.__fd.accessibilityTree({depth}))"))
      .await?;
    let nodes: Vec<serde_json::Value> = match tree.as_ref().and_then(serde_json::Value::as_str) {
      Some(tree) => serde_json::from_str(tree)?,
      None => Vec::new(),
    };
    Ok(crate::backend::parse_ax_nodes(&nodes))
  }

  /// # Errors
  /// When the page goes away.
  pub async fn start_screencast(&self, quality: u8, width: u32, height: u32) -> Result<RawScreencast> {
    let mut events = self.session.events();
    self
      .send(&StartScreencast {
        width: width.into(),
        height: height.into(),
        quality: quality.into(),
      })
      .await?;
    let (frames, taken) = tokio::sync::mpsc::unbounded_channel();
    let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
    let session = self.session.clone();
    tokio::spawn(async move {
      loop {
        let event = tokio::select! {
          biased;
          event = events.recv() => event,
          _ = &mut stopped => break,
        };
        let Some(event) = event else { break };
        let JugglerEvent::PageScreencastFrame(event) = event else {
          continue;
        };
        if frame(event).is_some_and(|frame| frames.send(frame).is_err()) {
          break;
        }
        // The next frame comes once this one is acknowledged. The page
        // may be closing, with nobody left to hear it.
        drop(session.send(&ScreencastFrameAck {}));
      }
      while let Ok(event) = events.try_recv() {
        if let JugglerEvent::PageScreencastFrame(event) = event
          && let Some(frame) = frame(event)
        {
          let _ = frames.send(frame);
        }
      }
    });
    Ok((taken, stop))
  }

  /// # Errors
  /// Never: a page that is gone records nothing any more.
  pub async fn stop_screencast(&self) -> Result<()> {
    if let Err(error) = self.session.send(&StopScreencast {}).await {
      tracing::debug!(%error, "the screencast ended with its page");
    }
    Ok(())
  }
}
