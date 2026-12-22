//! Image work done here because the browser cannot do it: converting, cropping, and resampling
//! screenshots, and the blank frame of a recording that never got one.
//!
//! Without the `images` feature each of these is [`FerriError::Unsupported`]. What a browser
//! encodes itself (PNG everywhere, JPEG and WebP in Chromium) never comes through here.

use crate::backend::ImageFormat;
use crate::error::Result;

/// The size in a PNG's or a JPEG's header.
pub(crate) fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
  if let Some(header) = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n") {
    let size = |at: usize| Some(u32::from_be_bytes(header.get(at..at + 4)?.try_into().ok()?));
    return Some((size(8)?, size(12)?));
  }
  let mut rest = bytes.strip_prefix(&[0xFF, 0xD8])?;
  loop {
    let (&[0xFF, marker], after) = rest.split_first_chunk::<2>()? else {
      return None;
    };
    let length = usize::from(u16::from_be_bytes(*after.first_chunk::<2>()?));
    let segment = after.get(..length)?;
    // Start of frame, in all its kinds; C4, C8, and CC in between are tables.
    if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
      let size = |at: usize| {
        Some(u32::from(u16::from_be_bytes([
          *segment.get(at)?,
          *segment.get(at + 1)?,
        ])))
      };
      return Some((size(5)?, size(3)?));
    }
    // Padding before a marker is any number of FF bytes.
    rest = &after[length..];
    while let [0xFF, 0xFF, ..] = rest {
      rest = &rest[1..];
    }
  }
}

/// A part of an image, in its own pixels.
#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "images"), expect(dead_code, reason = "read only by the conversion"))]
pub(crate) struct Region {
  pub x: u32,
  pub y: u32,
  pub width: u32,
  pub height: u32,
}

pub(crate) use work::{blank_jpeg, convert};

#[cfg(feature = "images")]
mod work {
  use super::{ImageFormat, Region, Result};
  use crate::error::FerriError;

  fn failed(what: &str) -> impl Fn(image::ImageError) -> FerriError {
    move |error| FerriError::backend(format!("screenshot {what}: {error}"))
  }

  /// `bytes` in `format`, with only `crop` kept of it and that resampled to `size`.
  ///
  /// WebP is lossless when `quality` is absent or 100, as Playwright's `encodeWebp` has it.
  pub(crate) fn convert(
    bytes: &[u8],
    crop: Option<Region>,
    size: Option<(u32, u32)>,
    format: ImageFormat,
    quality: Option<u8>,
  ) -> Result<Vec<u8>> {
    let mut image = image::load_from_memory(bytes).map_err(failed("decode"))?;
    if let Some(Region { x, y, width, height }) = crop {
      image = image.crop_imm(x, y, width, height);
    }
    if let Some((width, height)) = size {
      image = image.resize_exact(width, height, image::imageops::FilterType::Lanczos3);
    }
    let mut out = std::io::Cursor::new(Vec::new());
    match format {
      ImageFormat::Png => image
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(failed("png encode"))?,
      ImageFormat::Jpeg => image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.unwrap_or(80))
        .encode_image(&image.to_rgb8())
        .map_err(failed("jpeg encode"))?,
      ImageFormat::Webp => {
        let image = image.to_rgba8();
        let encoder = webp::Encoder::from_rgba(image.as_raw(), image.width(), image.height());
        let webp = match quality {
          Some(quality) if quality < 100 => encoder.encode(f32::from(quality)),
          _ => encoder.encode_lossless(),
        };
        return Ok(webp.to_vec());
      },
    }
    Ok(out.into_inner())
  }

  /// Playwright's `createWhiteImage`: a white JPEG at quality 80.
  pub(crate) fn blank_jpeg(width: u32, height: u32) -> Result<Vec<u8>> {
    let white = image::RgbImage::from_pixel(width.max(1), height.max(1), image::Rgb([255, 255, 255]));
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
      .encode_image(&white)
      .map_err(failed("white frame"))?;
    Ok(jpeg)
  }
}

#[cfg(not(feature = "images"))]
mod work {
  use super::{ImageFormat, Region, Result};
  use crate::error::FerriError;

  pub(crate) fn convert(
    _bytes: &[u8],
    _crop: Option<Region>,
    _size: Option<(u32, u32)>,
    _format: ImageFormat,
    _quality: Option<u8>,
  ) -> Result<Vec<u8>> {
    Err(FerriError::unsupported(
      "this browser cannot produce the requested screenshot itself; build ferridriver with its `images` feature",
    ))
  }

  pub(crate) fn blank_jpeg(_width: u32, _height: u32) -> Result<Vec<u8>> {
    Err(FerriError::unsupported(
      "the page was closed before it drew anything to record; build ferridriver with its `images` feature",
    ))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[cfg(feature = "images")]
  #[test]
  fn headers_give_the_size_that_was_encoded() {
    let jpeg = blank_jpeg(321, 77).expect("a jpeg");
    assert_eq!(dimensions(&jpeg), Some((321, 77)));
    let png = convert(&jpeg, None, None, ImageFormat::Png, None).expect("a png");
    assert_eq!(dimensions(&png), Some((321, 77)));
    for end in 0..jpeg.len().min(200) {
      let _ = dimensions(&jpeg[..end]);
    }
  }

  #[test]
  fn other_bytes_have_no_size() {
    for bytes in [
      &b""[..],
      b"\xFF\xD8",
      b"\xFF\xD8\xFF\xE0\x00\x00",
      b"\x89PNG\r\n\x1a\n",
      b"GIF89a",
    ] {
      assert_eq!(dimensions(bytes), None);
    }
  }

  #[cfg(feature = "images")]
  #[test]
  fn a_crop_is_taken_before_the_resize() {
    let source = image::RgbaImage::from_fn(4, 2, |x, _| {
      if x < 2 {
        image::Rgba([255, 0, 0, 255])
      } else {
        image::Rgba([0, 0, 255, 255])
      }
    });
    let mut png = std::io::Cursor::new(Vec::new());
    source.write_to(&mut png, image::ImageFormat::Png).expect("encode");
    let right = Region {
      x: 2,
      y: 0,
      width: 2,
      height: 2,
    };
    let out = convert(png.get_ref(), Some(right), Some((6, 6)), ImageFormat::Png, None).expect("convert");
    let out = image::load_from_memory(&out).expect("decode").to_rgba8();
    assert_eq!(out.dimensions(), (6, 6));
    assert!(out.pixels().all(|pixel| pixel.0 == [0, 0, 255, 255]));
  }
}
