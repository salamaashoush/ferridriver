use ferridriver_webdriver_proto::document::{Margin, Orientation, PageSize, PrintPage};

use super::page::WebDriverPage;
use crate::backend::{BackgroundColor, ImageFormat, ScreenshotCapture, ScreenshotScale};
use crate::error::{FerriError, Result};

impl WebDriverPage {
  /// Generate a PDF of the current page with `Print Page`.
  ///
  /// # Errors
  ///
  /// Returns `FerriError::InvalidArgument` for an unknown paper `format`, and an error when the
  /// `WebDriver` `POST /session/{id}/print` command fails or returns data that is not base64.
  pub async fn pdf(&self, opts: crate::options::PdfOptions) -> Result<Vec<u8>> {
    use base64::Engine;
    let sheet = opts.sheet()?.in_centimetres();
    let encoded = self
      .send(&PrintPage {
        page: PageSize {
          width: sheet.width,
          height: sheet.height,
        },
        margin: Margin {
          top: sheet.margin_top,
          bottom: sheet.margin_bottom,
          left: sheet.margin_left,
          right: sheet.margin_right,
        },
        scale: sheet.scale,
        background: opts.print_background.unwrap_or(false),
        orientation: if opts.landscape.unwrap_or(false) {
          Orientation::Landscape
        } else {
          Orientation::Portrait
        },
        page_ranges: &opts.page_range_list(),
      })
      .await?;
    base64::engine::general_purpose::STANDARD
      .decode(encoded)
      .map_err(|error| FerriError::protocol("print", error.to_string()))
  }

  /// Classic `WebDriver` has no background override.
  ///
  /// # Errors
  ///
  /// Returns `FerriError::Unsupported` when `color` is `Some`.
  pub fn set_background_color(color: Option<BackgroundColor>) -> Result<()> {
    if color.is_some() {
      return Err(FerriError::unsupported(
        "Classic WebDriver screenshots do not expose transparent-background capture",
      ));
    }
    Ok(())
  }

  /// Classic `WebDriver` captures the visible viewport only, so the rect is
  /// cropped out of that capture and anything beyond it is refused.
  ///
  /// # Errors
  ///
  /// Returns `FerriError::Unsupported` when the rect extends beyond the visible viewport,
  /// `FerriError::InvalidArgument` when the clipped area is empty, and an error when reading the
  /// viewport geometry, the `WebDriver` `GET /session/{id}/screenshot` command, or decoding and
  /// encoding the image fails.
  pub async fn take_screenshot(&self, capture: ScreenshotCapture) -> Result<Vec<u8>> {
    let Viewport {
      width: viewport_width,
      height: viewport_height,
      scroll_x,
      scroll_y,
    } = self
      .ask(
        "return {width:innerWidth,height:innerHeight,scrollX:scrollX,scrollY:scrollY};",
        vec![],
      )
      .await?;
    let rect = match (capture.document_rect, capture.viewport_rect) {
      (_, Some(rect)) => rect,
      (Some(rect), None) => crate::options::ClipRect {
        x: rect.x - scroll_x,
        y: rect.y - scroll_y,
        width: rect.width,
        height: rect.height,
      },
      (None, None) => return Err(FerriError::backend("screenshot: no rect to capture")),
    };
    let beyond = !capture.fits_viewport
      || rect.x < 0.0
      || rect.y < 0.0
      || rect.x + rect.width > viewport_width
      || rect.y + rect.height > viewport_height;
    if beyond {
      return Err(FerriError::unsupported(
        "Classic WebDriver screenshots capture the visible viewport and cannot capture beyond it",
      ));
    }
    let bytes = self.screenshot_png().await?;
    let (image_width, image_height) =
      crate::imaging::dimensions(&bytes).ok_or_else(|| FerriError::protocol("screenshot", "not a PNG"))?;
    if viewport_width <= 0.0 {
      return Err(FerriError::protocol("screenshot", "invalid viewport width"));
    }
    let ratio = f64::from(image_width) / viewport_width;
    let x = pixels((rect.x * ratio).floor())?;
    let y = pixels((rect.y * ratio).floor())?;
    let width = pixels((rect.width * ratio).ceil())?.min(image_width.saturating_sub(x));
    let height = pixels((rect.height * ratio).ceil())?.min(image_height.saturating_sub(y));
    if width == 0 || height == 0 {
      return Err(FerriError::invalid_argument(
        "clip",
        "Clipped area is either empty or outside the resulting image",
      ));
    }
    let size = if capture.scale == ScreenshotScale::Css && (ratio - 1.0).abs() > f64::EPSILON {
      Some((
        pixels((f64::from(width) / ratio).round())?,
        pixels((f64::from(height) / ratio).round())?,
      ))
    } else {
      None
    };
    let whole = (width, height) == (image_width, image_height);
    if whole && size.is_none() && capture.format == ImageFormat::Png {
      return Ok(bytes);
    }
    let crop = crate::imaging::Region { x, y, width, height };
    crate::imaging::convert(&bytes, Some(crop), size, capture.format, capture.quality)
  }
}

/// What of the document is in view, in CSS pixels.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Viewport {
  width: f64,
  height: f64,
  scroll_x: f64,
  scroll_y: f64,
}

fn pixels(value: f64) -> Result<u32> {
  value
    .to_string()
    .parse()
    .map_err(|_| FerriError::invalid_argument("screenshot", "invalid pixel dimension"))
}
