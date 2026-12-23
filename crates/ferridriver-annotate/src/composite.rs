//! Pure-Rust PNG compositor for live visual annotations and side-by-side
//! `Before | After` verification diffs.
//!
//! Uses only the existing `image` (`0.25`) crate with an embedded 5×7 pixel
//! bitmap font rendered at `2x` integer scale for crisp, dependency-free
//! callout badges and diff headers.

use std::io::Cursor;

use image::{ImageFormat, Rgba, RgbaImage};

use ferridriver::error::{FerriError, Result};

use super::types::{Annotation, AnnotationIntent, AnnotationKind, ViewportRect};

/// Per-channel RGB/A difference threshold above which a pixel is counted as
/// visually changed (filters out subpixel antialiasing noise).
const PIXEL_DIFF_CHANNEL_THRESHOLD: u8 = 12;

/// Half the width of a freehand stroke, and how far its halo reaches past it.
const STROKE_RADIUS_CSS_PX: f64 = 1.75;
const STROKE_HALO_CSS_PX: f64 = 1.25;
const STROKE_HALO_ALPHA: u8 = 170;

/// Pixels of stroke drawn per pin. A pen covers a 4K screen dozens of times over within it.
const MAX_STROKE_STEPS: u32 = 400_000;

/// Outline opacity of the elements a pin is about besides its main one.
const RELATED_OUTLINE_ALPHA: u8 = 150;

/// CSS pixel padding around a target rect for cropped pixel-diff calculation.
pub(crate) const DIFF_PADDING_CSS_PX: f64 = 24.0;

/// CSS pixel context padding around the union of target rects in the
/// side-by-side `Before | After` composite.
const BEFORE_AFTER_PADDING_CSS_PX: f64 = 96.0;

/// Minimum CSS width/height for `Before | After` context crops (clamped to
/// viewport dimensions) so panels and headers remain legible even on tiny icons.
const MIN_CROP_CSS_WIDTH: f64 = 260.0;
const MIN_CROP_CSS_HEIGHT: f64 = 160.0;

/// Integer bitmap font scale factor (`2x` renders 5×7 glyphs at crisp 10×14 px).
const FONT_SCALE: u32 = 2;
const GLYPH_WIDTH: u32 = 5;
const GLYPH_HEIGHT: u32 = 7;
const GLYPH_SPACING: u32 = 1;

const COLOR_FIX: Rgba<u8> = Rgba([0x63, 0x66, 0xF1, 255]); // Indigo #6366F1
const COLOR_LAYOUT: Rgba<u8> = Rgba([0x06, 0xB6, 0xD4, 255]); // Cyan #06B6D4
const COLOR_COPY: Rgba<u8> = Rgba([0xF5, 0x9E, 0x0B, 255]); // Amber #F59E0B
const COLOR_BUG: Rgba<u8> = Rgba([0xF4, 0x3F, 0x5E, 255]); // Rose #F43F5E
const COLOR_QUESTION: Rgba<u8> = Rgba([0x8B, 0x5C, 0xF6, 255]); // Violet #8B5CF6

const COLOR_BEFORE_HIGHLIGHT: Rgba<u8> = Rgba([0xF4, 0x3F, 0x5E, 255]); // Rose #F43F5E
const COLOR_AFTER_HIGHLIGHT: Rgba<u8> = Rgba([0x10, 0xB9, 0x81, 255]); // Emerald #10B981
const COLOR_HEADER_BG: Rgba<u8> = Rgba([0x0F, 0x17, 0x2A, 255]); // Slate-900 #0F172A
const COLOR_DIVIDER: Rgba<u8> = Rgba([0x33, 0x41, 0x55, 255]); // Slate-700 #334155
const COLOR_TEXT_LIGHT: Rgba<u8> = Rgba([0xF8, 0xFA, 0xFC, 255]); // Slate-50 #F8FAFC
const COLOR_TEXT_DARK: Rgba<u8> = Rgba([0x0F, 0x17, 0x2A, 255]); // Slate-900 #0F172A
const COLOR_TEXT_MUTED: Rgba<u8> = Rgba([0xCB, 0xD5, 0xE1, 255]); // Slate-300 #CBD5E1

/// Integer pixel bounding box clamped to image coordinates `[x0, x1) × [y0, y1)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PixelRect {
  x0: u32,
  y0: u32,
  x1: u32,
  y1: u32,
}

impl PixelRect {
  const fn width(self) -> u32 {
    self.x1.saturating_sub(self.x0)
  }

  const fn height(self) -> u32 {
    self.y1.saturating_sub(self.y0)
  }

  const fn is_non_empty(self) -> bool {
    self.x1 > self.x0 && self.y1 > self.y0
  }
}

/// Composite color-coded annotation boxes and numbered callout badges (`#1`,
/// `#2`, ...) onto a clean full-viewport PNG screenshot.
///
/// Coordinate mapping derives exact `scale_x = img.width() / css_viewport.0`
/// and `scale_y = img.height() / css_viewport.1` from the decoded image rather
/// than relying on `devicePixelRatio` alone, keeping overlays pixel-accurate
/// under fractional DPR and browser page zoom.
///
/// # Errors
///
/// Returns [`FerriError::Backend`] if `clean_png` cannot be decoded or the
/// composited image cannot be encoded as PNG.
pub fn composite_annotated_png(clean_png: &[u8], css_viewport: (f64, f64), pins: &[Annotation]) -> Result<Vec<u8>> {
  let mut img = decode_png(clean_png)?;
  let img_w = img.width();
  let img_h = img.height();
  let (scale_x, scale_y) = compute_scales(img_w, img_h, css_viewport);
  let stroke = stroke_width_for_scale(scale_x, scale_y);

  // A flow is about no place on the picture.
  for pin in pins.iter().filter(|pin| pin.kind != AnnotationKind::Flow) {
    let color = intent_color(pin.intent);
    let text_color = badge_text_color(pin.intent);
    let label = format!("#{}", pin.number);

    for related in &pin.related {
      let rect = map_css_rect_to_pixels(related.target.rect, scale_x, scale_y, img_w, img_h);
      if rect.is_non_empty() {
        fill_rect_blended(&mut img, rect, with_alpha(color, 14));
        draw_rect_outline(&mut img, rect, stroke, with_alpha(color, RELATED_OUTLINE_ALPHA));
        draw_callout_badge(&mut img, rect, &label, color, text_color);
      }
    }

    let box_rect = map_css_rect_to_pixels(pin.target.rect, scale_x, scale_y, img_w, img_h);
    let drawn = pin.kind == AnnotationKind::Region && draw_strokes(&mut img, &pin.strokes, (scale_x, scale_y), color);
    if box_rect.is_non_empty() && !drawn {
      let tint_alpha = match pin.kind {
        AnnotationKind::TextSelection => 40,
        AnnotationKind::Element | AnnotationKind::Region | AnnotationKind::Flow => 28,
      };
      fill_rect_blended(&mut img, box_rect, with_alpha(color, tint_alpha));

      match pin.kind {
        AnnotationKind::Region => {
          let dash = stroke.saturating_mul(4).max(8);
          let gap = stroke.saturating_mul(2).max(5);
          draw_dashed_rect_outline(&mut img, box_rect, stroke, dash, gap, color);
        },
        AnnotationKind::Element | AnnotationKind::TextSelection | AnnotationKind::Flow => {
          draw_rect_outline(&mut img, box_rect, stroke, color);
        },
      }
    }
    if pin.kind != AnnotationKind::Region {
      draw_strokes(&mut img, &pin.strokes, (scale_x, scale_y), color);
    }

    draw_callout_badge(&mut img, box_rect, &label, color, text_color);
  }

  encode_png(&img)
}

const fn with_alpha(color: Rgba<u8>, alpha: u8) -> Rgba<u8> {
  Rgba([color.0[0], color.0[1], color.0[2], alpha])
}

/// Draw freehand strokes, given as points in CSS pixels, over a light halo that keeps them legible
/// on a page of their own color. Returns whether any of them touched the image.
fn draw_strokes(img: &mut RgbaImage, strokes: &[Vec<(f64, f64)>], scale: (f64, f64), color: Rgba<u8>) -> bool {
  let radius = STROKE_RADIUS_CSS_PX * scale.0.max(scale.1).max(1.0);
  let halo = radius + STROKE_HALO_CSS_PX * scale.0.max(scale.1).max(1.0);
  let (width, height) = img.dimensions();
  let mut line = CoverageMask::new(width, height, radius);
  let mut outline = CoverageMask::new(width, height, halo);
  let mut budget = MAX_STROKE_STEPS;

  for stroke in strokes {
    let mut points = stroke
      .iter()
      .filter(|(x, y)| x.is_finite() && y.is_finite())
      .map(|(x, y)| (x * scale.0, y * scale.1));
    let Some(mut from) = points.next() else { continue };
    line.stamp(from);
    outline.stamp(from);
    for to in points {
      if budget == 0 {
        break;
      }
      if let Some((start, end)) = clip_segment(from, to, (f64::from(width), f64::from(height)), halo + 1.0) {
        let length = (end.0 - start.0).hypot(end.1 - start.1);
        let steps = f64_to_u32_clamped(length.ceil(), budget).max(1);
        budget = budget.saturating_sub(steps);
        for step in 1..=steps {
          let t = f64::from(step) / f64::from(steps);
          let at = (start.0 + (end.0 - start.0) * t, start.1 + (end.1 - start.1) * t);
          line.stamp(at);
          outline.stamp(at);
        }
      }
      from = to;
    }
  }

  outline.blend_onto(img, Rgba([255, 255, 255, STROKE_HALO_ALPHA]));
  line.blend_onto(img, color)
}

/// The part of a segment within `margin` of the image, so that no point far outside it is walked.
fn clip_segment(from: (f64, f64), to: (f64, f64), size: (f64, f64), margin: f64) -> Option<((f64, f64), (f64, f64))> {
  let (dx, dy) = (to.0 - from.0, to.1 - from.1);
  let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
  for (delta, start, limit) in [(dx, from.0, size.0), (dy, from.1, size.1)] {
    let (low, high) = (-margin - start, limit + margin - start);
    if delta == 0.0 {
      if low > 0.0 || high < 0.0 {
        return None;
      }
      continue;
    }
    let (near, far) = if delta > 0.0 {
      (low / delta, high / delta)
    } else {
      (high / delta, low / delta)
    };
    enter = enter.max(near);
    leave = leave.min(far);
  }
  let at = |t: f64| (from.0 + dx * t, from.1 + dy * t);
  (enter <= leave).then(|| (at(enter), at(leave)))
}

/// How much of each pixel a line covers. Overlapping segments keep the larger coverage instead of
/// adding up, so joints and crossings do not darken.
struct CoverageMask {
  width: u32,
  height: u32,
  radius: f64,
  coverage: Vec<u8>,
}

impl CoverageMask {
  fn new(width: u32, height: u32, radius: f64) -> Self {
    Self {
      width,
      height,
      radius,
      coverage: Vec::new(),
    }
  }

  /// Cover a disc around `center`.
  fn stamp(&mut self, center: (f64, f64)) {
    let reach = self.radius + 1.0;
    let (x0, x1) = (
      f64_to_u32_clamped(center.0 - reach, self.width),
      f64_to_u32_clamped((center.0 + reach).ceil(), self.width),
    );
    let (y0, y1) = (
      f64_to_u32_clamped(center.1 - reach, self.height),
      f64_to_u32_clamped((center.1 + reach).ceil(), self.height),
    );
    if x0 >= x1 || y0 >= y1 {
      return;
    }
    let row = usize::try_from(self.width).unwrap_or(0);
    if self.coverage.is_empty() {
      self.coverage = vec![0; row.saturating_mul(usize::try_from(self.height).unwrap_or(0))];
    }
    for y in y0..y1 {
      for x in x0..x1 {
        let distance = (f64::from(x) + 0.5 - center.0).hypot(f64::from(y) + 0.5 - center.1);
        let covered = unit_to_u8(self.radius + 0.5 - distance);
        let index = usize::try_from(y).unwrap_or(0) * row + usize::try_from(x).unwrap_or(0);
        if let Some(value) = self.coverage.get_mut(index) {
          *value = (*value).max(covered);
        }
      }
    }
  }

  fn blend_onto(&self, img: &mut RgbaImage, color: Rgba<u8>) -> bool {
    let mut touched = false;
    for (pixel, covered) in img
      .pixels_mut()
      .zip(&self.coverage)
      .filter(|(_, covered)| **covered > 0)
    {
      touched = true;
      *pixel = blend_pixel(
        *pixel,
        with_alpha(
          color,
          unit_to_u8(f64::from(*covered) * f64::from(color.0[3]) / (255.0 * 255.0)),
        ),
      );
    }
    touched
  }
}

#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "input is clamped to [0.0, 1.0] before scaling to the u8 range"
)]
fn unit_to_u8(value: f64) -> u8 {
  (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Compute the percentage (`0.0..=100.0`) of changed pixels between `before_png`
/// and `after_png` inside a `+24px` CSS-padded region around `rect`.
///
/// A pixel counts as changed when any RGBA channel differs by strictly more than
/// `12` (filtering out subpixel font-antialiasing jitter).
///
/// Returns `None` when there is nothing to compare: `rect` lies outside the viewport, or the
/// screenshots differ in size, where glyphs rasterised at another scale would count as changes.
///
/// # Errors
///
/// Returns [`FerriError::Backend`] if either PNG fails to decode.
pub fn compute_region_pixel_diff(
  before_png: &[u8],
  after_png: &[u8],
  css_viewport: (f64, f64),
  rect: ViewportRect,
) -> Result<Option<f64>> {
  let frames = FramePair::decode(before_png, after_png, css_viewport)?;
  Ok(frames.and_then(|frames| frames.changed_percent(rect, DIFF_PADDING_CSS_PX)))
}

/// Two screenshots of the same size, for comparing several regions of them.
pub(crate) struct FramePair {
  before: RgbaImage,
  after: RgbaImage,
  viewport: ViewportRect,
}

impl FramePair {
  /// `None` when the screenshots differ in size.
  pub(crate) fn decode(before_png: &[u8], after_png: &[u8], css_viewport: (f64, f64)) -> Result<Option<Self>> {
    let before = decode_png(before_png)?;
    let after = decode_png(after_png)?;
    if before.dimensions() != after.dimensions() {
      return Ok(None);
    }
    let viewport = ViewportRect {
      x: 0.0,
      y: 0.0,
      width: sanitize_positive(css_viewport.0, f64::from(before.width().max(1))),
      height: sanitize_positive(css_viewport.1, f64::from(before.height().max(1))),
    };
    Ok(Some(Self {
      before,
      after,
      viewport,
    }))
  }

  /// Percentage of changed pixels within `padding` CSS pixels of `rect`, or `None` when `rect` lies
  /// outside the viewport.
  pub(crate) fn changed_percent(&self, rect: ViewportRect, padding: f64) -> Option<f64> {
    rect.intersect(self.viewport)?;
    let (width, height) = self.before.dimensions();
    let (vw, vh) = (self.viewport.width, self.viewport.height);
    let scale = compute_scales(width, height, (vw, vh));
    let region = map_css_rect_to_pixels(
      pad_and_clamp_css_rect(rect, padding, vw, vh),
      scale.0,
      scale.1,
      width,
      height,
    );
    let total = u64::from(region.width()) * u64::from(region.height());
    if total == 0 {
      return None;
    }

    let mut changed: u64 = 0;
    for y in region.y0..region.y1 {
      for x in region.x0..region.x1 {
        if pixel_exceeds_threshold(
          *self.before.get_pixel(x, y),
          *self.after.get_pixel(x, y),
          PIXEL_DIFF_CHANNEL_THRESHOLD,
        ) {
          changed += 1;
        }
      }
    }

    #[expect(
      clippy::cast_precision_loss,
      reason = "pixel counts for viewport screenshots fit cleanly within f64 mantissa precision"
    )]
    let pct = ((changed as f64) / (total as f64) * 100.0).clamp(0.0, 100.0);
    Some(pct)
  }
}

/// Produce a single side-by-side `Before | After` comparison PNG cropped around
/// the union of `before_rect` and `after_rect` (with `+96px` CSS context padding,
/// capped at the full viewport).
///
/// The left panel highlights `before_rect` in rose; the right panel highlights
/// `after_rect` in emerald; a dark header bar carries `BEFORE`, `AFTER`, and
/// `header_label`, separated by a crisp 2px vertical divider.
///
/// # Errors
///
/// Returns [`FerriError::Backend`] if either input PNG fails to decode or the
/// composite PNG fails to encode.
pub fn composite_before_after_png(
  before_png: &[u8],
  after_png: &[u8],
  css_viewport: (f64, f64),
  before_rect: Option<ViewportRect>,
  after_rect: Option<ViewportRect>,
  header_label: &str,
) -> Result<Vec<u8>> {
  let before = decode_png(before_png)?;
  let after = decode_png(after_png)?;

  let vw = sanitize_positive(css_viewport.0, f64::from(before.width().max(1)));
  let vh = sanitize_positive(css_viewport.1, f64::from(before.height().max(1)));

  let union_rect = union_optional_rects(before_rect, after_rect);
  let crop_css = match union_rect {
    Some(rect) => {
      let padded = pad_and_clamp_css_rect(rect, BEFORE_AFTER_PADDING_CSS_PX, vw, vh);
      ensure_min_crop_size(padded, vw, vh)
    },
    None => ViewportRect {
      x: 0.0,
      y: 0.0,
      width: vw,
      height: vh,
    },
  };

  let before_scale = compute_scales(before.width(), before.height(), (vw, vh));
  let after_scale = compute_scales(after.width(), after.height(), (vw, vh));

  let before_crop = map_css_rect_to_pixels(
    crop_css,
    before_scale.0,
    before_scale.1,
    before.width(),
    before.height(),
  );
  let after_crop = map_css_rect_to_pixels(crop_css, after_scale.0, after_scale.1, after.width(), after.height());

  let panel_w = before_crop.width().max(after_crop.width()).max(1);
  let panel_h = before_crop.height().max(after_crop.height()).max(1);

  let mut left_panel = crop_into_panel(&before, before_crop, panel_w, panel_h);
  let mut right_panel = crop_into_panel(&after, after_crop, panel_w, panel_h);

  draw_panel_highlight(
    &mut left_panel,
    before_rect,
    crop_css,
    before_scale,
    COLOR_BEFORE_HIGHLIGHT,
  );
  draw_panel_highlight(
    &mut right_panel,
    after_rect,
    crop_css,
    after_scale,
    COLOR_AFTER_HIGHLIGHT,
  );

  let out = compose_side_by_side_canvas(&left_panel, &right_panel, header_label);
  encode_png(&out)
}

fn draw_panel_highlight(
  panel: &mut RgbaImage,
  target_rect: Option<ViewportRect>,
  crop_css: ViewportRect,
  scale: (f64, f64),
  color: Rgba<u8>,
) {
  let Some(rect) = target_rect.filter(|r| r.is_non_empty()) else {
    return;
  };
  let local_css = ViewportRect {
    x: rect.x - crop_css.x,
    y: rect.y - crop_css.y,
    width: rect.width,
    height: rect.height,
  };
  let local_px = map_css_rect_to_pixels(local_css, scale.0, scale.1, panel.width(), panel.height());
  if local_px.is_non_empty() {
    let stroke = stroke_width_for_scale(scale.0, scale.1);
    fill_rect_blended(panel, local_px, Rgba([color[0], color[1], color[2], 24]));
    draw_rect_outline(panel, local_px, stroke, color);
  }
}

fn compose_side_by_side_canvas(left_panel: &RgbaImage, right_panel: &RgbaImage, header_label: &str) -> RgbaImage {
  let panel_w = left_panel.width();
  let panel_h = left_panel.height();
  let divider_w: u32 = 2;
  let header_h: u32 = 38;
  let out_w = panel_w.saturating_mul(2).saturating_add(divider_w);
  let out_h = header_h.saturating_add(panel_h);
  let mut out = RgbaImage::from_pixel(out_w, out_h, COLOR_HEADER_BG);

  // Header bottom hairline border.
  fill_rect_solid(
    &mut out,
    PixelRect {
      x0: 0,
      y0: header_h.saturating_sub(1),
      x1: out_w,
      y1: header_h,
    },
    COLOR_DIVIDER,
  );

  let pill_h = GLYPH_HEIGHT * FONT_SCALE + 10;
  let pill_y = header_h.saturating_sub(pill_h) / 2;
  draw_pill_label(&mut out, 10, pill_y, "BEFORE", COLOR_BEFORE_HIGHLIGHT, COLOR_TEXT_LIGHT);

  let right_origin_x = panel_w.saturating_add(divider_w);
  let after_pill_w = pill_width_for_text("AFTER");
  draw_pill_label(
    &mut out,
    right_origin_x.saturating_add(10),
    pill_y,
    "AFTER",
    COLOR_AFTER_HIGHLIGHT,
    COLOR_TEXT_DARK,
  );

  let trimmed_label = header_label.trim();
  if !trimmed_label.is_empty() {
    let label_start_x = right_origin_x
      .saturating_add(10)
      .saturating_add(after_pill_w)
      .saturating_add(12);
    let avail_w = out_w.saturating_sub(label_start_x).saturating_sub(10);
    let char_pitch = (GLYPH_WIDTH + GLYPH_SPACING) * FONT_SCALE;
    let max_chars = usize::try_from(avail_w / char_pitch.max(1)).unwrap_or(0);
    if max_chars > 0 {
      let clipped: String = trimmed_label.chars().take(max_chars).collect();
      let text_y = header_h.saturating_sub(GLYPH_HEIGHT * FONT_SCALE) / 2;
      draw_text(&mut out, label_start_x, text_y, &clipped, FONT_SCALE, COLOR_TEXT_MUTED);
    }
  }

  blit_image(&mut out, left_panel, 0, header_h);
  blit_image(&mut out, right_panel, right_origin_x, header_h);

  fill_rect_solid(
    &mut out,
    PixelRect {
      x0: panel_w,
      y0: 0,
      x1: panel_w.saturating_add(divider_w),
      y1: out_h,
    },
    COLOR_DIVIDER,
  );

  out
}

fn decode_png(bytes: &[u8]) -> Result<RgbaImage> {
  image::load_from_memory_with_format(bytes, ImageFormat::Png)
    .map(|img| img.to_rgba8())
    .map_err(|err| FerriError::backend(format!("failed to decode PNG for annotation composite: {err}")))
}

fn encode_png(img: &RgbaImage) -> Result<Vec<u8>> {
  let mut buf = Vec::new();
  img
    .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
    .map_err(|err| FerriError::backend(format!("failed to encode composited PNG: {err}")))?;
  Ok(buf)
}

fn sanitize_positive(value: f64, fallback: f64) -> f64 {
  if value.is_finite() && value >= 1.0 {
    value
  } else {
    fallback.max(1.0)
  }
}

fn compute_scales(img_w: u32, img_h: u32, css_viewport: (f64, f64)) -> (f64, f64) {
  let vw = sanitize_positive(css_viewport.0, f64::from(img_w.max(1)));
  let vh = sanitize_positive(css_viewport.1, f64::from(img_h.max(1)));
  (f64::from(img_w) / vw, f64::from(img_h) / vh)
}

fn stroke_width_for_scale(scale_x: f64, scale_y: f64) -> u32 {
  let s = scale_x.max(scale_y);
  let scaled = f64_to_u32_clamped((s * 2.0).round(), 6);
  scaled.clamp(2, 5)
}

#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "input is explicitly checked for finiteness and clamped to [0.0, max]"
)]
fn f64_to_u32_clamped(value: f64, max: u32) -> u32 {
  if !value.is_finite() || value <= 0.0 {
    return 0;
  }
  let capped = value.min(f64::from(max));
  capped as u32
}

fn map_css_rect_to_pixels(rect: ViewportRect, scale_x: f64, scale_y: f64, img_w: u32, img_h: u32) -> PixelRect {
  if !rect.x.is_finite() || !rect.y.is_finite() || !rect.width.is_finite() || !rect.height.is_finite() {
    return PixelRect {
      x0: 0,
      y0: 0,
      x1: 0,
      y1: 0,
    };
  }
  let x0_f = (rect.x * scale_x).floor();
  let y0_f = (rect.y * scale_y).floor();
  let x1_f = ((rect.x + rect.width.max(0.0)) * scale_x).ceil();
  let y1_f = ((rect.y + rect.height.max(0.0)) * scale_y).ceil();

  let x0 = f64_to_u32_clamped(x0_f, img_w);
  let y0 = f64_to_u32_clamped(y0_f, img_h);
  let mut x1 = f64_to_u32_clamped(x1_f, img_w);
  let mut y1 = f64_to_u32_clamped(y1_f, img_h);

  if rect.width > 0.0 && x1 <= x0 && x0 < img_w {
    x1 = (x0 + 1).min(img_w);
  }
  if rect.height > 0.0 && y1 <= y0 && y0 < img_h {
    y1 = (y0 + 1).min(img_h);
  }
  PixelRect { x0, y0, x1, y1 }
}

fn pad_and_clamp_css_rect(rect: ViewportRect, padding: f64, vw: f64, vh: f64) -> ViewportRect {
  let rx = if rect.x.is_finite() { rect.x } else { 0.0 };
  let ry = if rect.y.is_finite() { rect.y } else { 0.0 };
  let rw = if rect.width.is_finite() {
    rect.width.max(0.0)
  } else {
    0.0
  };
  let rh = if rect.height.is_finite() {
    rect.height.max(0.0)
  } else {
    0.0
  };

  let x0 = (rx - padding).clamp(0.0, vw);
  let y0 = (ry - padding).clamp(0.0, vh);
  let x1 = (rx + rw + padding).clamp(x0, vw);
  let y1 = (ry + rh + padding).clamp(y0, vh);

  ViewportRect {
    x: x0,
    y: y0,
    width: (x1 - x0).max(0.0),
    height: (y1 - y0).max(0.0),
  }
}

fn ensure_min_crop_size(rect: ViewportRect, vw: f64, vh: f64) -> ViewportRect {
  let target_w = MIN_CROP_CSS_WIDTH.min(vw);
  let target_h = MIN_CROP_CSS_HEIGHT.min(vh);

  let (x, width) = if rect.width < target_w {
    let center = rect.x + rect.width / 2.0;
    let x0 = (center - target_w / 2.0).clamp(0.0, (vw - target_w).max(0.0));
    (x0, target_w)
  } else {
    (rect.x, rect.width)
  };

  let (y, height) = if rect.height < target_h {
    let center = rect.y + rect.height / 2.0;
    let y0 = (center - target_h / 2.0).clamp(0.0, (vh - target_h).max(0.0));
    (y0, target_h)
  } else {
    (rect.y, rect.height)
  };

  ViewportRect { x, y, width, height }
}

fn union_optional_rects(a: Option<ViewportRect>, b: Option<ViewportRect>) -> Option<ViewportRect> {
  match (a.filter(|r| r.is_non_empty()), b.filter(|r| r.is_non_empty())) {
    (Some(r1), Some(r2)) => {
      let x0 = r1.x.min(r2.x);
      let y0 = r1.y.min(r2.y);
      let x1 = (r1.x + r1.width).max(r2.x + r2.width);
      let y1 = (r1.y + r1.height).max(r2.y + r2.height);
      Some(ViewportRect {
        x: x0,
        y: y0,
        width: (x1 - x0).max(0.0),
        height: (y1 - y0).max(0.0),
      })
    },
    (Some(r), None) | (None, Some(r)) => Some(r),
    (None, None) => None,
  }
}

fn crop_into_panel(src: &RgbaImage, crop: PixelRect, panel_w: u32, panel_h: u32) -> RgbaImage {
  let mut panel = RgbaImage::from_pixel(panel_w, panel_h, COLOR_HEADER_BG);
  let copy_w = crop.width().min(panel_w);
  let copy_h = crop.height().min(panel_h);
  for dy in 0..copy_h {
    for dx in 0..copy_w {
      let px = *src.get_pixel(crop.x0 + dx, crop.y0 + dy);
      panel.put_pixel(dx, dy, px);
    }
  }
  panel
}

fn blit_image(dst: &mut RgbaImage, src: &RgbaImage, ox: u32, oy: u32) {
  let max_w = dst.width().saturating_sub(ox).min(src.width());
  let max_h = dst.height().saturating_sub(oy).min(src.height());
  for y in 0..max_h {
    for x in 0..max_w {
      let px = *src.get_pixel(x, y);
      dst.put_pixel(ox + x, oy + y, px);
    }
  }
}

const fn pixel_exceeds_threshold(a: Rgba<u8>, b: Rgba<u8>, threshold: u8) -> bool {
  a.0[0].abs_diff(b.0[0]) > threshold
    || a.0[1].abs_diff(b.0[1]) > threshold
    || a.0[2].abs_diff(b.0[2]) > threshold
    || a.0[3].abs_diff(b.0[3]) > threshold
}

const fn intent_color(intent: AnnotationIntent) -> Rgba<u8> {
  match intent {
    AnnotationIntent::Fix => COLOR_FIX,
    AnnotationIntent::Layout => COLOR_LAYOUT,
    AnnotationIntent::Copy => COLOR_COPY,
    AnnotationIntent::Bug => COLOR_BUG,
    AnnotationIntent::Question => COLOR_QUESTION,
  }
}

const fn badge_text_color(intent: AnnotationIntent) -> Rgba<u8> {
  match intent {
    AnnotationIntent::Copy | AnnotationIntent::Layout => COLOR_TEXT_DARK,
    AnnotationIntent::Fix | AnnotationIntent::Bug | AnnotationIntent::Question => COLOR_TEXT_LIGHT,
  }
}

fn blend_pixel(dst: Rgba<u8>, src: Rgba<u8>) -> Rgba<u8> {
  let a = u16::from(src[3]);
  if a == 0 {
    return dst;
  }
  if a == 255 {
    return src;
  }
  let inv = 255 - a;
  let r = (u16::from(src[0]) * a + u16::from(dst[0]) * inv + 127) / 255;
  let g = (u16::from(src[1]) * a + u16::from(dst[1]) * inv + 127) / 255;
  let b = (u16::from(src[2]) * a + u16::from(dst[2]) * inv + 127) / 255;
  #[expect(
    clippy::cast_possible_truncation,
    reason = "weighted average of u8 channels is guaranteed to be <= 255"
  )]
  Rgba([r as u8, g as u8, b as u8, 255])
}

fn put_blended(img: &mut RgbaImage, x: u32, y: u32, color: Rgba<u8>) {
  if x < img.width() && y < img.height() {
    let dst = *img.get_pixel(x, y);
    img.put_pixel(x, y, blend_pixel(dst, color));
  }
}

fn fill_rect_solid(img: &mut RgbaImage, rect: PixelRect, color: Rgba<u8>) {
  let x1 = rect.x1.min(img.width());
  let y1 = rect.y1.min(img.height());
  for y in rect.y0..y1 {
    for x in rect.x0..x1 {
      img.put_pixel(x, y, color);
    }
  }
}

fn fill_rect_blended(img: &mut RgbaImage, rect: PixelRect, color: Rgba<u8>) {
  let x1 = rect.x1.min(img.width());
  let y1 = rect.y1.min(img.height());
  for y in rect.y0..y1 {
    for x in rect.x0..x1 {
      put_blended(img, x, y, color);
    }
  }
}

fn draw_rect_outline(img: &mut RgbaImage, rect: PixelRect, thickness: u32, color: Rgba<u8>) {
  if !rect.is_non_empty() || thickness == 0 {
    return;
  }
  let t = thickness.min(rect.width()).min(rect.height()).max(1);
  let inner_y0 = rect.y0.saturating_add(t).min(rect.y1);
  let inner_y1 = rect.y1.saturating_sub(t).max(inner_y0);
  // The four sides do not overlap, so a translucent color stays even at the corners.
  for side in [
    PixelRect { y1: inner_y0, ..rect },
    PixelRect { y0: inner_y1, ..rect },
    PixelRect {
      y0: inner_y0,
      y1: inner_y1,
      x1: rect.x0.saturating_add(t).min(rect.x1),
      ..rect
    },
    PixelRect {
      y0: inner_y0,
      y1: inner_y1,
      x0: rect.x1.saturating_sub(t).max(rect.x0),
      ..rect
    },
  ] {
    fill_rect_blended(img, side, color);
  }
}

fn draw_dashed_rect_outline(
  img: &mut RgbaImage,
  rect: PixelRect,
  thickness: u32,
  dash_len: u32,
  gap_len: u32,
  color: Rgba<u8>,
) {
  if !rect.is_non_empty() || thickness == 0 {
    return;
  }
  let period = dash_len.saturating_add(gap_len).max(1);
  let t = thickness.min(rect.width()).min(rect.height()).max(1);

  // Horizontal dashed edges (top & bottom)
  let mut x = rect.x0;
  while x < rect.x1 {
    if (x - rect.x0) % period < dash_len {
      let seg_end = (x + 1).min(rect.x1);
      fill_rect_solid(
        img,
        PixelRect {
          x0: x,
          y0: rect.y0,
          x1: seg_end,
          y1: rect.y0.saturating_add(t).min(rect.y1),
        },
        color,
      );
      fill_rect_solid(
        img,
        PixelRect {
          x0: x,
          y0: rect.y1.saturating_sub(t).max(rect.y0),
          x1: seg_end,
          y1: rect.y1,
        },
        color,
      );
    }
    x += 1;
  }

  // Vertical dashed edges (left & right)
  let mut y = rect.y0;
  while y < rect.y1 {
    if (y - rect.y0) % period < dash_len {
      let seg_end = (y + 1).min(rect.y1);
      fill_rect_solid(
        img,
        PixelRect {
          x0: rect.x0,
          y0: y,
          x1: rect.x0.saturating_add(t).min(rect.x1),
          y1: seg_end,
        },
        color,
      );
      fill_rect_solid(
        img,
        PixelRect {
          x0: rect.x1.saturating_sub(t).max(rect.x0),
          y0: y,
          x1: rect.x1,
          y1: seg_end,
        },
        color,
      );
    }
    y += 1;
  }
}

fn fill_rounded_rect(img: &mut RgbaImage, rect: PixelRect, radius: u32, color: Rgba<u8>) {
  if !rect.is_non_empty() {
    return;
  }
  let r = radius.min(rect.width() / 2).min(rect.height() / 2);
  let r_sq = r.saturating_mul(r);
  let x1 = rect.x1.min(img.width());
  let y1 = rect.y1.min(img.height());

  for y in rect.y0..y1 {
    for x in rect.x0..x1 {
      let dx = if x < rect.x0 + r {
        rect.x0 + r - x
      } else if x >= rect.x1.saturating_sub(r) {
        x + 1 - rect.x1.saturating_sub(r)
      } else {
        0
      };
      let dy = if y < rect.y0 + r {
        rect.y0 + r - y
      } else if y >= rect.y1.saturating_sub(r) {
        y + 1 - rect.y1.saturating_sub(r)
      } else {
        0
      };
      if dx == 0 || dy == 0 || dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)) <= r_sq {
        put_blended(img, x, y, color);
      }
    }
  }
}

fn measure_text_width(text: &str, scale: u32) -> u32 {
  let count = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
  if count == 0 {
    return 0;
  }
  let glyphs = count.saturating_mul(GLYPH_WIDTH);
  let gaps = count.saturating_sub(1).saturating_mul(GLYPH_SPACING);
  glyphs.saturating_add(gaps).saturating_mul(scale)
}

fn pill_width_for_text(label: &str) -> u32 {
  measure_text_width(label, FONT_SCALE).saturating_add(16)
}

fn draw_pill_label(img: &mut RgbaImage, x: u32, y: u32, label: &str, bg: Rgba<u8>, fg: Rgba<u8>) {
  let pad_x: u32 = 8;
  let pad_y: u32 = 5;
  let text_w = measure_text_width(label, FONT_SCALE);
  let text_h = GLYPH_HEIGHT * FONT_SCALE;
  let pill_w = text_w.saturating_add(pad_x * 2);
  let pill_h = text_h.saturating_add(pad_y * 2);

  fill_rounded_rect(
    img,
    PixelRect {
      x0: x,
      y0: y,
      x1: x.saturating_add(pill_w),
      y1: y.saturating_add(pill_h),
    },
    6,
    bg,
  );
  draw_text(
    img,
    x.saturating_add(pad_x),
    y.saturating_add(pad_y),
    label,
    FONT_SCALE,
    fg,
  );
}

fn draw_callout_badge(img: &mut RgbaImage, box_rect: PixelRect, label: &str, bg: Rgba<u8>, fg: Rgba<u8>) {
  let pad_x: u32 = 8;
  let pad_y: u32 = 5;
  let text_w = measure_text_width(label, FONT_SCALE);
  let text_h = GLYPH_HEIGHT * FONT_SCALE;
  let badge_w = text_w.saturating_add(pad_x * 2);
  let badge_h = text_h.saturating_add(pad_y * 2);

  let img_w = img.width();
  let img_h = img.height();
  let margin: u32 = 2;

  // Prefer placing the badge just above the top-left corner of the pin box;
  // fall back to inside/below if near the top edge, and always clamp cleanly
  // inside image bounds so badges never clip off-screen.
  let desired_x = box_rect.x0;
  let desired_y = if box_rect.y0 >= badge_h.saturating_add(4) {
    box_rect.y0 - badge_h - 4
  } else if box_rect.y1.saturating_add(4).saturating_add(badge_h) <= img_h.saturating_sub(margin) {
    box_rect.y1.saturating_add(4)
  } else {
    box_rect.y0.saturating_add(margin)
  };

  let max_x = img_w.saturating_sub(badge_w.saturating_add(margin));
  let max_y = img_h.saturating_sub(badge_h.saturating_add(margin));
  let bx = desired_x.clamp(margin.min(max_x), max_x);
  let by = desired_y.clamp(margin.min(max_y), max_y);

  // Subtle dark drop halo for contrast on bright/white pages.
  fill_rounded_rect(
    img,
    PixelRect {
      x0: bx.saturating_sub(1),
      y0: by.saturating_sub(1),
      x1: bx.saturating_add(badge_w).saturating_add(1),
      y1: by.saturating_add(badge_h).saturating_add(1),
    },
    7,
    Rgba([0x0F, 0x17, 0x2A, 210]),
  );

  fill_rounded_rect(
    img,
    PixelRect {
      x0: bx,
      y0: by,
      x1: bx.saturating_add(badge_w),
      y1: by.saturating_add(badge_h),
    },
    6,
    bg,
  );

  draw_text(
    img,
    bx.saturating_add(pad_x),
    by.saturating_add(pad_y),
    label,
    FONT_SCALE,
    fg,
  );
}

fn draw_text(img: &mut RgbaImage, x: u32, y: u32, text: &str, scale: u32, color: Rgba<u8>) {
  let step = (GLYPH_WIDTH + GLYPH_SPACING).saturating_mul(scale);
  let mut cursor_x = x;
  for ch in text.chars() {
    let bitmap = glyph_5x7(ch);
    for (row_idx, &row_bits) in bitmap.iter().enumerate() {
      let row_u32 = u32::try_from(row_idx).unwrap_or(0);
      for col in 0..GLYPH_WIDTH {
        let mask = 1_u8 << (GLYPH_WIDTH - 1 - col);
        if (row_bits & mask) != 0 {
          let px0 = cursor_x.saturating_add(col.saturating_mul(scale));
          let py0 = y.saturating_add(row_u32.saturating_mul(scale));
          fill_rect_solid(
            img,
            PixelRect {
              x0: px0,
              y0: py0,
              x1: px0.saturating_add(scale),
              y1: py0.saturating_add(scale),
            },
            color,
          );
        }
      }
    }
    cursor_x = cursor_x.saturating_add(step);
  }
}

/// Compact 5×7 pixel bitmap font.
///
/// Each byte encodes 5 horizontal pixels in bits `4..=0` (MSB on the left).
const fn glyph_5x7(ch: char) -> [u8; 7] {
  match ch {
    // Digits 0-9
    '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
    '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
    '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
    '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
    '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
    '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
    '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
    '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
    '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],

    // Uppercase A-Z (lowercase folds to uppercase except distinct lowercase 'x')
    'A' | 'a' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
    'B' | 'b' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
    'C' | 'c' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
    'D' | 'd' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
    'E' | 'e' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
    'F' | 'f' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
    'G' | 'g' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
    'H' | 'h' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
    'I' | 'i' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    'J' | 'j' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
    'K' | 'k' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
    'L' | 'l' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
    'M' | 'm' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
    'N' | 'n' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
    'O' | 'o' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
    'P' | 'p' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
    'Q' | 'q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
    'R' | 'r' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
    'S' | 's' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
    'T' | 't' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
    'U' | 'u' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
    'V' | 'v' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
    'W' | 'w' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
    'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
    'x' => [0b00000, 0b00000, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001],
    'Y' | 'y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
    'Z' | 'z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],

    // Punctuation & symbols
    '#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
    ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
    '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
    '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
    '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
    '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
    '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
    '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
    '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
    '→' => [0b00000, 0b00100, 0b00010, 0b11111, 0b00010, 0b00100, 0b00000],
    '✓' => [0b00000, 0b00001, 0b00010, 0b10100, 0b01000, 0b00000, 0b00000],
    '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
    ' ' => [0b00000; 7],
    _ => [0b01110, 0b10001, 0b00010, 0b00100, 0b00100, 0b00000, 0b00100],
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::types::PinTarget;

  fn make_solid_png(width: u32, height: u32, color: Rgba<u8>) -> Result<Vec<u8>> {
    let img = RgbaImage::from_pixel(width, height, color);
    encode_png(&img)
  }

  fn sample_pin(number: u32, kind: AnnotationKind, intent: AnnotationIntent, rect: ViewportRect) -> Annotation {
    Annotation {
      id: format!("pin_{number}"),
      number,
      kind,
      intent,
      note: "Adjust spacing".to_string(),
      trusted_human_input: true,
      author: None,
      target: PinTarget {
        tag: "button".to_string(),
        rect,
        ..PinTarget::default()
      },
      source: None,
      css: None,
      causal: None,
      flow: None,
      page_url: None,
      drop_crop_artifact: None,
      before_clean_path: None,
      baseline: None,
      related: Vec::new(),
      edits: Vec::new(),
      proposed_image_uri: None,
      strokes: Vec::new(),
      status: crate::types::PinStatus::Open,
      thread: Vec::new(),
      created_at_ms: 1_700_000_000_000,
    }
  }

  #[test]
  fn composite_annotated_png_roundtrips_and_clamps_edges() -> Result<()> {
    // 2x Retina backing store for a 400x300 CSS viewport -> 800x600 physical px.
    let base = make_solid_png(800, 600, Rgba([255, 255, 255, 255]))?;
    let pins = vec![
      // Pin right at top-left corner (badge must clamp inside image, never clip).
      sample_pin(
        1,
        AnnotationKind::Element,
        AnnotationIntent::Fix,
        ViewportRect {
          x: 0.0,
          y: 0.0,
          width: 40.0,
          height: 20.0,
        },
      ),
      // Region pin near bottom-right corner with overshoot beyond viewport.
      sample_pin(
        2,
        AnnotationKind::Region,
        AnnotationIntent::Layout,
        ViewportRect {
          x: 370.0,
          y: 280.0,
          width: 80.0,
          height: 50.0,
        },
      ),
    ];

    let composited = composite_annotated_png(&base, (400.0, 300.0), &pins)?;
    let decoded = decode_png(&composited)?;
    assert_eq!(decoded.width(), 800);
    assert_eq!(decoded.height(), 600);

    // Top-left box border at (0, 0) should carry the Fix indigo color.
    let top_left_px = *decoded.get_pixel(0, 0);
    assert_eq!(top_left_px, COLOR_FIX);

    // Bottom-right region box mapped at 2x scale starts at x=740, y=560 and clamps at 800x600.
    let mapped = map_css_rect_to_pixels(pins[1].target.rect, 2.0, 2.0, 800, 600);
    assert_eq!(
      mapped,
      PixelRect {
        x0: 740,
        y0: 560,
        x1: 800,
        y1: 600,
      }
    );
    Ok(())
  }

  #[test]
  fn region_pixel_diff_zero_on_identical_and_positive_on_mutation() -> Result<()> {
    let before = make_solid_png(400, 300, Rgba([240, 240, 240, 255]))?;
    let rect = ViewportRect {
      x: 100.0,
      y: 80.0,
      width: 60.0,
      height: 40.0,
    };

    let identical = compute_region_pixel_diff(&before, &before, (400.0, 300.0), rect)?;
    assert!(identical.is_some_and(|pct| (pct - 0.0).abs() < f64::EPSILON));

    // Mutate a 30x20 patch inside the target rect in `after`.
    let mut after_img = decode_png(&before)?;
    for y in 90..110 {
      for x in 110..140 {
        after_img.put_pixel(x, y, Rgba([20, 20, 200, 255]));
      }
    }
    let after = encode_png(&after_img)?;

    let diff_pct = compute_region_pixel_diff(&before, &after, (400.0, 300.0), rect)?.unwrap_or_default();
    assert!(diff_pct > 0.0, "expected positive pixel diff, got {diff_pct}");
    assert!(
      diff_pct <= 100.0,
      "diff percentage must stay within 100%, got {diff_pct}"
    );
    Ok(())
  }

  #[test]
  fn composite_before_after_dimensions_and_crop_bounds() -> Result<()> {
    // 1.5x fractional zoom viewport: 800x600 CSS -> 1200x900 px.
    let before = make_solid_png(1200, 900, Rgba([250, 250, 250, 255]))?;
    let after = make_solid_png(1200, 900, Rgba([245, 255, 245, 255]))?;

    let b_rect = Some(ViewportRect {
      x: 200.0,
      y: 150.0,
      width: 120.0,
      height: 40.0,
    });
    let a_rect = Some(ViewportRect {
      x: 200.0,
      y: 150.0,
      width: 140.0,
      height: 44.0,
    });

    let png = composite_before_after_png(&before, &after, (800.0, 600.0), b_rect, a_rect, "ANN_01 | 12.4% ✓")?;
    let decoded = decode_png(&png)?;

    // Union is 140x44 + 96px padding on each side = 332x236 CSS -> at 1.5x = 498x354 px per panel.
    // Total width = 2 * panel_w + 2px divider; total height = 38px header + panel_h.
    let expected_panel_w = 498;
    let expected_panel_h = 354;
    assert_eq!(decoded.width(), expected_panel_w * 2 + 2);
    assert_eq!(decoded.height(), expected_panel_h + 38);

    // Header top-left pixel should be dark slate.
    assert_eq!(*decoded.get_pixel(0, 0), COLOR_HEADER_BG);
    // Vertical divider pixel should be slate-700.
    assert_eq!(*decoded.get_pixel(expected_panel_w, 100), COLOR_DIVIDER);
    Ok(())
  }

  #[test]
  fn pixel_diff_is_absent_rather_than_zero_when_not_comparable() -> Result<()> {
    let black = make_solid_png(400, 300, Rgba([0, 0, 0, 255]))?;
    let white = make_solid_png(400, 300, Rgba([255, 255, 255, 255]))?;
    let below_fold = ViewportRect {
      x: 10.0,
      y: 900.0,
      width: 50.0,
      height: 50.0,
    };
    assert_eq!(
      compute_region_pixel_diff(&black, &white, (400.0, 300.0), below_fold)?,
      None
    );

    let retina = make_solid_png(800, 600, Rgba([0, 0, 0, 255]))?;
    let visible = ViewportRect { y: 20.0, ..below_fold };
    assert_eq!(
      compute_region_pixel_diff(&retina, &black, (400.0, 300.0), visible)?,
      None
    );
    assert_eq!(
      compute_region_pixel_diff(&black, &white, (400.0, 300.0), visible)?,
      Some(100.0)
    );
    Ok(())
  }

  fn region_with_strokes(rect: ViewportRect, strokes: Vec<Vec<(f64, f64)>>) -> Annotation {
    Annotation {
      strokes,
      ..sample_pin(3, AnnotationKind::Region, AnnotationIntent::Fix, rect)
    }
  }

  #[test]
  fn strokes_replace_the_region_box_at_any_density() -> Result<()> {
    let rect = ViewportRect {
      x: 40.0,
      y: 60.0,
      width: 120.0,
      height: 80.0,
    };
    for density in [1_u32, 2] {
      let base = make_solid_png(200 * density, 200 * density, Rgba([255, 255, 255, 255]))?;
      let pin = region_with_strokes(rect, vec![vec![(40.0, 60.0), (160.0, 140.0), (900.0, 640.0)]]);
      let img = decode_png(&composite_annotated_png(&base, (200.0, 200.0), &[pin])?)?;
      let at = |x: u32, y: u32| *img.get_pixel(x * density, y * density);
      assert_eq!(at(100, 100), COLOR_FIX, "on the line at {density}x");
      assert_eq!(at(190, 160), COLOR_FIX, "clipped, not dropped");
      assert_eq!(at(100, 60), Rgba([255; 4]), "no box edge");
      assert_eq!(at(140, 80), Rgba([255; 4]), "no tint");
      // Smoothed edges: some pixels lie between the stroke color and the white page.
      let between = img
        .pixels()
        .filter(|p| p[0] > COLOR_FIX[0] && p[0] < 255 && p[2] >= COLOR_FIX[2])
        .count();
      assert!(between > 50, "{between} blended pixels at {density}x");
    }
    Ok(())
  }

  #[test]
  fn related_elements_carry_the_number_of_their_pin() -> Result<()> {
    use crate::types::RelatedElement;
    let rect = |x: f64| ViewportRect {
      x,
      y: 60.0,
      width: 80.0,
      height: 40.0,
    };
    let base = make_solid_png(400, 200, Rgba([255, 255, 255, 255]))?;
    let mut pin = sample_pin(3, AnnotationKind::Element, AnnotationIntent::Fix, rect(20.0));
    pin.related = vec![RelatedElement {
      target: PinTarget {
        rect: rect(220.0),
        ..PinTarget::default()
      },
      source: None,
      css: None,
      baseline: None,
    }];
    let img = decode_png(&composite_annotated_png(&base, (400.0, 200.0), &[pin])?)?;
    let (main, related) = (*img.get_pixel(20, 80), *img.get_pixel(220, 80));
    assert_eq!(main, COLOR_FIX);
    assert!(related[0] > main[0] && related[0] < 255, "lighter outline: {related:?}");
    // Same badge above both boxes.
    for (dx, dy) in (0..44).flat_map(|dx| (30..56).map(move |dy| (dx, dy))) {
      assert_eq!(img.get_pixel(20 + dx, dy), img.get_pixel(220 + dx, dy));
    }
    Ok(())
  }

  #[test]
  fn absurd_strokes_are_drawn_in_bounded_time() -> Result<()> {
    let base = make_solid_png(200, 200, Rgba([255, 255, 255, 255]))?;
    let zigzag: Vec<(f64, f64)> = (0..100_000)
      .map(|i| if i % 2 == 0 { (-1e300, -1e300) } else { (1e300, 1e300) })
      .chain([(f64::NAN, 0.0), (f64::INFINITY, 5.0), (10.0, 10.0)])
      .collect();
    let rect = ViewportRect {
      x: 0.0,
      y: 0.0,
      width: 10.0,
      height: 10.0,
    };
    let started = std::time::Instant::now();
    composite_annotated_png(
      &base,
      (200.0, 200.0),
      &[region_with_strokes(rect, vec![zigzag, Vec::new()])],
    )?;
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    Ok(())
  }
}
