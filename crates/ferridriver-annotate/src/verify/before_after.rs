//! The picture of before and after.

use std::path::{Path, PathBuf};

use ferridriver::error::Result;

use super::look::{PinLook, pin_before_png};
use super::probes::PageState;
use crate::composite;
use crate::types::{AnnotationBatch, PinVerifyResult, ViewportRect};

pub(super) async fn save_before_after(dir: &Path, verified_at_ms: u64, png: &[u8]) -> Result<(PathBuf, String)> {
  tokio::fs::create_dir_all(dir).await?;
  let name = format!("verify-{verified_at_ms}.png");
  let path = dir.join(&name);
  tokio::fs::write(&path, png).await?;
  Ok((path, format!("artifact://{name}")))
}

pub(super) struct BeforeAfter {
  before_png: Vec<u8>,
  after_png: Vec<u8>,
  viewport: (f64, f64),
  before: Option<ViewportRect>,
  after: Option<ViewportRect>,
}

impl BeforeAfter {
  pub(super) fn render(&self, header_label: &str) -> Result<Vec<u8>> {
    composite::composite_before_after_png(
      &self.before_png,
      &self.after_png,
      self.viewport,
      self.before,
      self.after,
      header_label,
    )
  }
}

/// Pair the batch screenshot with the page as it was when its pins were inspected.
pub(super) async fn compose_before_after(
  batch: &AnnotationBatch,
  looks: &[Option<PinLook>],
  after_png: Option<Vec<u8>>,
  state: &PageState,
) -> Option<BeforeAfter> {
  let before_path = batch.before_clean_path.as_deref()?;
  let before_png = tokio::fs::read(before_path).await.ok()?;
  let shown = || {
    batch
      .pins
      .iter()
      .zip(looks)
      .filter(|(pin, look)| look.is_some() && pin_before_png(pin, batch) == Some(before_path))
  };
  Some(BeforeAfter {
    before_png,
    after_png: after_png?,
    viewport: state.viewport(),
    before: union_rects(shown().flat_map(|(pin, _)| {
      std::iter::once(pin.target.rect).chain(pin.related.iter().map(|related| related.target.rect))
    })),
    after: union_rects(shown().filter_map(|(_, look)| look.as_ref()).flat_map(PinLook::rects)),
  })
}

pub(super) fn build_diff_header_label(batch: &AnnotationBatch, results: &[PinVerifyResult], passed: bool) -> String {
  let status_glyph = if passed { "✓" } else { "!" };
  if let [single] = results
    && let Some(pct) = single.pixel_diff_percent
  {
    return format!("{} | {:.1}% {}", batch.id.to_uppercase(), pct, status_glyph);
  }
  format!(
    "{} | {} PINS {}",
    batch.id.to_uppercase(),
    batch.pins.len(),
    status_glyph
  )
}

pub(super) fn union_rects(rects: impl Iterator<Item = ViewportRect>) -> Option<ViewportRect> {
  let mut acc: Option<ViewportRect> = None;
  for r in rects {
    if !r.is_non_empty() {
      continue;
    }
    acc = Some(match acc {
      None => r,
      Some(cur) => {
        let x0 = cur.x.min(r.x);
        let y0 = cur.y.min(r.y);
        let x1 = (cur.x + cur.width).max(r.x + r.width);
        let y1 = (cur.y + cur.height).max(r.y + r.height);
        ViewportRect {
          x: x0,
          y: y0,
          width: (x1 - x0).max(0.0),
          height: (y1 - y0).max(0.0),
        }
      },
    });
  }
  acc
}
