//! What a page is printed on, resolved once for every backend that prints.
//!
//! As in Playwright, what a protocol has no field for (header and footer, CSS page size, outline
//! and tags outside CDP) does not change the PDF.

use crate::error::{FerriError, Result};
use crate::options::{PdfOptions, PdfSize, pdf_paper_format_size};

/// The paper and what of it is printed on, in inches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PdfSheet {
  pub(crate) width: f64,
  pub(crate) height: f64,
  pub(crate) margin_top: f64,
  pub(crate) margin_right: f64,
  pub(crate) margin_bottom: f64,
  pub(crate) margin_left: f64,
  /// Of the page's content.
  pub(crate) scale: f64,
}

impl PdfOptions {
  /// The sheet these options ask for: US Letter without margins unless they say otherwise. A
  /// `format` wins over `width` and `height`, and a side of zero is one not given.
  ///
  /// # Errors
  ///
  /// [`FerriError::InvalidArgument`] for an unknown paper `format`.
  pub(crate) fn sheet(&self) -> Result<PdfSheet> {
    let side = |size: Option<&PdfSize>, default: f64| {
      size
        .map(PdfSize::to_inches)
        .filter(|inches| *inches != 0.0)
        .unwrap_or(default)
    };
    let (width, height) = match self.format.as_deref().filter(|format| !format.is_empty()) {
      Some(format) => pdf_paper_format_size(format)
        .ok_or_else(|| FerriError::invalid_argument("format", format!("unknown paper format: {format}")))?,
      None => (side(self.width.as_ref(), 8.5), side(self.height.as_ref(), 11.0)),
    };
    let margin = self.margin.clone().unwrap_or_default();
    Ok(PdfSheet {
      width,
      height,
      margin_top: side(margin.top.as_ref(), 0.0),
      margin_right: side(margin.right.as_ref(), 0.0),
      margin_bottom: side(margin.bottom.as_ref(), 0.0),
      margin_left: side(margin.left.as_ref(), 0.0),
      scale: self.scale.unwrap_or(1.0),
    })
  }
}

/// What the two W3C protocols take: lengths in centimetres and page ranges as a list.
#[cfg(feature = "webdriver")]
mod w3c {
  use super::{PdfOptions, PdfSheet};

  const CENTIMETRES_PER_INCH: f64 = 2.54;

  impl PdfSheet {
    pub(crate) fn in_centimetres(self) -> Self {
      let centimetres = |inches: f64| inches * CENTIMETRES_PER_INCH;
      Self {
        width: centimetres(self.width),
        height: centimetres(self.height),
        margin_top: centimetres(self.margin_top),
        margin_right: centimetres(self.margin_right),
        margin_bottom: centimetres(self.margin_bottom),
        margin_left: centimetres(self.margin_left),
        scale: self.scale,
      }
    }
  }

  impl PdfOptions {
    /// The ranges of `page_ranges`. None stands for all pages.
    pub(crate) fn page_range_list(&self) -> Vec<&str> {
      self
        .page_ranges
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|range| !range.is_empty())
        .collect()
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::options::PdfMargin;

  fn options() -> PdfOptions {
    PdfOptions {
      width: Some(PdfSize::Inches(4.0)),
      height: Some(PdfSize::Pixels(480.0)),
      margin: Some(PdfMargin {
        top: Some(PdfSize::Inches(1.0)),
        left: Some(PdfSize::Pixels(48.0)),
        ..PdfMargin::default()
      }),
      scale: Some(0.5),
      page_ranges: Some(" 1-2, ,4 ".into()),
      ..PdfOptions::default()
    }
  }

  #[test]
  fn a_sheet_is_letter_without_margins_until_told_otherwise() {
    let letter = PdfSheet {
      width: 8.5,
      height: 11.0,
      margin_top: 0.0,
      margin_right: 0.0,
      margin_bottom: 0.0,
      margin_left: 0.0,
      scale: 1.0,
    };
    assert_eq!(PdfOptions::default().sheet().unwrap(), letter);
    let zero = PdfOptions {
      width: Some(PdfSize::Pixels(0.0)),
      ..PdfOptions::default()
    };
    assert_eq!(zero.sheet().unwrap(), letter);
    let asked = PdfSheet {
      width: 4.0,
      height: 5.0,
      margin_top: 1.0,
      margin_left: 0.5,
      scale: 0.5,
      ..letter
    };
    assert_eq!(options().sheet().unwrap(), asked);
  }

  #[test]
  fn a_format_wins_over_sides_and_must_be_known() {
    let with_format = |format: &str| PdfOptions {
      format: Some(format.into()),
      ..options()
    };
    let sheet = with_format("A4").sheet().unwrap();
    assert_eq!((sheet.width, sheet.height), (8.27, 11.7));
    assert!(matches!(
      with_format("A99").sheet(),
      Err(FerriError::InvalidArgument { .. })
    ));
  }

  #[cfg(feature = "webdriver")]
  #[test]
  fn w3c_protocols_get_centimetres_and_a_list_of_ranges() {
    let options = options();
    let sheet = options.sheet().unwrap().in_centimetres();
    assert_eq!((sheet.width, sheet.height), (10.16, 12.7));
    assert_eq!((sheet.margin_top, sheet.margin_left), (2.54, 1.27));
    assert!((sheet.scale - 0.5).abs() < f64::EPSILON, "a scale has no unit");
    assert_eq!(options.page_range_list(), ["1-2", "4"]);
    assert_eq!(PdfOptions::default().page_range_list(), Vec::<&str>::new());
  }
}
