//! `BidiPage` screenshots, accessibility, PDF, and screencast.

use ferridriver_bidi_proto::BidiEvent;
use ferridriver_bidi_proto::browsing_context::{
  self, BoxClipRectangle, CaptureScreenshot, CaptureScreenshotOrigin, ClipRectangle, PrintMarginParameters,
  PrintOrientation, PrintPageParameters, PrintPageRanges,
};

use super::{
  Arc, BackgroundColor, BidiPage, Engine, FerriError, ImageFormat, Ordering, Result, ScreenshotCapture,
  ScreenshotScale, to_css_pixels,
};

impl BidiPage {
  // ── Screenshots ─────────────────────────────────────────────────────────

  /// `bidiPage.ts::setBackgroundColor`: no `BiDi` command overrides the
  /// default background, so only the reset is accepted.
  ///
  /// # Errors
  ///
  /// Returns `FerriError::Unsupported` when `color` is `Some`, since no `BiDi` command overrides
  /// the default background.
  pub fn set_background_color(color: Option<BackgroundColor>) -> Result<()> {
    if color.is_some() {
      return Err(FerriError::unsupported(
        "BiDi/Firefox does not support `omitBackground` screenshots — no BiDi command exposes the transparent-background override.",
      ));
    }
    Ok(())
  }

  /// `bidiPage.ts::takeScreenshot`. `browsingContext.captureScreenshot`
  /// always captures at the device pixel ratio, and upstream lets `scale`
  /// go unhonoured there; `css` is met here by resampling the capture to
  /// the rect's CSS size, as the `WebDriver` backend does.
  ///
  /// # Errors
  ///
  /// Returns an error when `capture` has no rect, when the scroll-offset `script.evaluate` or
  /// `browsingContext.captureScreenshot` fails, or when the image data is missing or cannot be
  /// decoded, resampled or re-encoded.
  pub async fn take_screenshot(&self, capture: ScreenshotCapture) -> Result<Vec<u8>> {
    let (rect, origin) = match (capture.document_rect, capture.viewport_rect) {
      // Firefox clips a document-origin capture to the root element's
      // scroll size, which is 0 tall when the page's content is all
      // absolutely positioned, so a rect the viewport can hold is taken
      // in viewport coordinates instead.
      (Some(rect), _) if capture.fits_viewport => {
        let scroll = self
          .evaluate_in("JSON.stringify([window.scrollX, window.scrollY])", &self.context_id)
          .await?;
        let scroll = scroll.as_ref().and_then(serde_json::Value::as_str);
        let (x, y): (f64, f64) = scroll
          .and_then(|scroll| serde_json::from_str(scroll).ok())
          .ok_or_else(|| FerriError::backend("screenshot: the page does not say where it is scrolled to"))?;
        (
          crate::options::ClipRect {
            x: rect.x - x,
            y: rect.y - y,
            ..rect
          },
          CaptureScreenshotOrigin::Viewport,
        )
      },
      (Some(rect), _) => (rect, CaptureScreenshotOrigin::Document),
      (None, Some(rect)) => (rect, CaptureScreenshotOrigin::Viewport),
      (None, None) => return Err(FerriError::backend("screenshot: no rect to capture")),
    };
    let format_type = match capture.format {
      ImageFormat::Png => "image/png",
      ImageFormat::Webp => "image/webp",
      ImageFormat::Jpeg => "image/jpeg",
    };
    let shot = self
      .send(&CaptureScreenshot {
        context: &self.context_id,
        origin: Some(origin),
        format: Some(browsing_context::ImageFormat {
          r#type: format_type.to_owned(),
          quality: capture.quality.map(|quality| f64::from(quality) / 100.0),
        }),
        clip: Some(ClipRectangle::Box(BoxClipRectangle {
          x: rect.x,
          y: rect.y,
          width: rect.width,
          height: rect.height,
        })),
        ..Default::default()
      })
      .await?;
    let bytes = base64::engine::general_purpose::STANDARD
      .decode(shot.data)
      .map_err(|e| FerriError::Backend(format!("Screenshot base64 decode: {e}")))?;
    if capture.scale == ScreenshotScale::Css {
      return to_css_pixels(bytes, &rect, &capture);
    }
    Ok(bytes)
  }

  // ── Accessibility ───────────────────────────────────────────────────────

  // ── Element screenshot ──────────────────────────────────────────────────

  // (Handled above in screenshot_element)

  // ── PDF ─────────────────────────────────────────────────────────────────

  /// Generate a PDF of the current page via `WebDriver` `BiDi`
  /// `browsingContext.print`.
  ///
  /// # Errors
  ///
  /// Returns `FerriError::InvalidArgument` for an unknown paper `format`, and an error when
  /// `browsingContext.print` fails or its PDF data is missing or not valid base64.
  pub async fn pdf(&self, opts: crate::options::PdfOptions) -> Result<Vec<u8>> {
    let sheet = opts.sheet()?.in_centimetres();
    let page_ranges: Vec<PrintPageRanges> = opts
      .page_range_list()
      .into_iter()
      .map(|range| PrintPageRanges::Text(range.to_owned()))
      .collect();
    let printed = self
      .send(&browsing_context::Print {
        context: &self.context_id,
        background: Some(opts.print_background.unwrap_or(false)),
        margin: Some(PrintMarginParameters {
          bottom: Some(sheet.margin_bottom),
          left: Some(sheet.margin_left),
          right: Some(sheet.margin_right),
          top: Some(sheet.margin_top),
        }),
        orientation: Some(if opts.landscape.unwrap_or(false) {
          PrintOrientation::Landscape
        } else {
          PrintOrientation::Portrait
        }),
        page: Some(PrintPageParameters {
          width: Some(sheet.width),
          height: Some(sheet.height),
        }),
        page_ranges: (!page_ranges.is_empty()).then_some(&page_ranges),
        scale: Some(sheet.scale),
        // Firefox shrinks to fit unless told not to, and then takes no scale.
        shrink_to_fit: opts.scale.map(|_| false),
      })
      .await?;
    base64::engine::general_purpose::STANDARD
      .decode(printed.data)
      .map_err(|e| FerriError::Backend(format!("PDF base64 decode: {e}")))
  }

  // ── Screencast ──────────────────────────────────────────────────────────

  /// Start screencast via repeated screenshots + event-driven captures.
  /// `BiDi` has no native screencast API. We combine polling at ~15 fps with
  /// captures on navigation/load events to ensure key visual transitions
  /// are recorded even for fast tests.
  pub fn start_screencast(
    &self,
    quality: u8,
    _max_width: u32,
    _max_height: u32,
  ) -> impl std::future::Future<Output = Result<crate::backend::screencast::RawScreencast>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let session = Arc::clone(&self.session);
    let ctx_id = Arc::clone(&self.context_id);
    let closed = Arc::clone(&self.closed);

    // Subscribe to navigation events to capture frames at key moments.
    let mut event_rx = self.session.transport.subscribe_events();
    let event_notify = Arc::new(tokio::sync::Notify::new());
    let event_notify2 = Arc::clone(&event_notify);
    let event_ctx = Arc::clone(&self.context_id);

    // Tracked in `listener_tasks` (below) so page close reclaims it —
    // the session-wide subscription otherwise keeps this tap alive
    // long after the recording stopped.
    let nav_tap = tokio::spawn(async move {
      while let Some(event) = crate::events::recv_tolerant(&mut event_rx).await {
        if let Some(
          BidiEvent::BrowsingContextLoad(shown)
          | BidiEvent::BrowsingContextDomContentLoaded(shown)
          | BidiEvent::BrowsingContextNavigationCommitted(shown),
        ) = event.event()
          && *shown.context == *event_ctx
        {
          event_notify2.notify_one();
        }
      }
    });
    let nav_tap_abort = nav_tap.abort_handle();
    self.track_listener(nav_tap.abort_handle());

    tokio::spawn(async move {
      let target_interval = std::time::Duration::from_millis(66); // ~15 fps
      let capture = CaptureScreenshot {
        context: &ctx_id,
        format: Some(browsing_context::ImageFormat {
          r#type: "image/jpeg".to_owned(),
          quality: Some(f64::from(quality) / 100.0),
        }),
        origin: Some(CaptureScreenshotOrigin::Viewport),
        ..Default::default()
      };

      loop {
        if closed.load(Ordering::Relaxed)
          || !matches!(
            shutdown_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
          )
        {
          break;
        }
        let frame_start = tokio::time::Instant::now();

        let Ok(shot) = session.send(&capture).await else { break };
        if let Ok(jpeg_bytes) = base64::engine::general_purpose::STANDARD.decode(shot.data) {
          let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
          if tx
            .send(crate::backend::screencast::RawScreencastFrame {
              data: jpeg_bytes,
              timestamp: ts,
              device_width: None,
              device_height: None,
            })
            .is_err()
          {
            break;
          }
        }

        // Sleep for the remainder of the frame interval, or wake early on
        // navigation events to capture content transitions.
        let elapsed = frame_start.elapsed();
        if elapsed < target_interval {
          let remaining = target_interval.checked_sub(elapsed).unwrap_or_default();
          tokio::select! {
            () = tokio::time::sleep(remaining) => {},
            () = event_notify.notified() => {},
            _ = &mut shutdown_rx => break,
          }
        }
      }
      nav_tap_abort.abort();
    });

    std::future::ready(Ok((rx, shutdown_tx)))
  }

  pub fn stop_screencast(&self) -> impl std::future::Future<Output = Result<()>> {
    let _ = &self.context_id;
    std::future::ready(Ok(()))
  }
}
