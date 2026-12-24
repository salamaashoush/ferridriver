//! What is read off the page for a pin, and read again when the page has changed.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use ferridriver::error::{FerriError, Result};
use ferridriver::page::Page;
use ferridriver::private_world::PrivateWorld;
use rustc_hash::FxHashMap;

use super::staged::{StagedPinEntry, checked_strokes};
use super::views::{MAX_SENT_VIEWS, without_fragment};
use super::{AnnotationHub, MAX_RELATED};
use crate::bridge::{RawPinEvent, resolve_pin, resolve_related};
use crate::flow::FlowEdit;
use crate::location::{
  PinNode, fetch_border_box, harvest_pin_target_with_classes, harvest_region_children, offset_rect, resolve_point,
};
use crate::resolver::{ResolvedElementProvenance, collect_causal_context};
use crate::types::{
  AnnotateOptions, Annotation, AnnotationBatchState, AnnotationKind, CssProvenance, PinInput, PinStatus, PinTarget,
  RelatedElement, ViewportRect,
};
use crate::verify::capture_pin_baseline;
use crate::{
  build_preview_label, now_ms, query_viewport_metrics, raw_pin_to_target, require_support,
  synthesize_interactive_locator,
};

/// What the page looked like when a pin was captured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewportMetrics {
  pub size: (f64, f64),
  pub dpr: f64,
  pub scroll: (f64, f64),
}

impl Default for ViewportMetrics {
  fn default() -> Self {
    Self {
      size: (1280.0, 720.0),
      dpr: 1.0,
      scroll: (0.0, 0.0),
    }
  }
}

/// Clean screenshot together with the page state its pixels belong to.
#[derive(Clone)]
pub(super) struct Capture {
  pub(super) png: Option<Arc<[u8]>>,
  /// Where `png` is kept while the pin is unsent, if the store is on disk.
  pub(super) file: Option<PathBuf>,
  pub(super) metrics: ViewportMetrics,
  pub(super) url: String,
}

impl Capture {
  pub(super) async fn take(page: &Page) -> Self {
    let mut metrics = query_viewport_metrics(page).await;
    let mut url = page.url();
    for attempt in 0.. {
      let png = match page.screenshot().await {
        Ok(png) => Some(Arc::from(png)),
        Err(err) => {
          tracing::warn!(%err, "annotation screenshot failed");
          None
        },
      };
      let (metrics_after, url_after) = (query_viewport_metrics(page).await, page.url());
      let settled = metrics_after == metrics && url_after == url;
      (metrics, url) = (metrics_after, url_after);
      if settled || attempt == 2 {
        return Self {
          png,
          file: None,
          metrics,
          url,
        };
      }
    }
    Self {
      png: None,
      file: None,
      metrics,
      url,
    }
  }

  /// Whether a rect measured for `other` lands on the same pixels of this screenshot.
  pub(super) fn shows(&self, other: &Self) -> bool {
    self.metrics == other.metrics && self.url == other.url
  }
}
impl AnnotationHub {
  /// Re-measure pins and broadcast a snapshot when any moved, so surfaces that draw over a
  /// video of the page follow scrolling, layout, and navigation.
  pub async fn refresh_pins(&self, page: &Page) {
    if require_support(page).is_err() {
      return;
    }
    let sent_moved = self.refresh_sent(page).await;
    let staged_moved = self.staged_count.load(Ordering::Relaxed) > 0 && self.refresh_staged(page).await;
    if sent_moved || staged_moved {
      self.broadcast_snapshot();
    }
  }

  /// Find the elements of sent pins again. By selector: the agent's edit usually replaced
  /// the element itself.
  async fn refresh_sent(&self, page: &Page) -> bool {
    const MEASURE_JS: &str = r"(pins => {
      const [width, height] = [innerWidth, innerHeight];
      const find = selector => {
        let root = document, found = null;
        for (const part of selector.split(' >> ')) {
          if (found) root = found.shadowRoot;
          const matches = root ? root.querySelectorAll(part) : [];
          if (matches.length !== 1) return null;
          found = matches[0];
        }
        return found;
      };
      return pins.map(({ selector, area }) => {
        let rect = null;
        try {
          if (area) rect = { x: area.x - scrollX, y: area.y - scrollY, width: area.width, height: area.height };
          else rect = find(selector)?.getBoundingClientRect().toJSON() ?? null;
        } catch {}
        if (!rect) return [null, false];
        const { x, y, width: w, height: h } = rect;
        return [{ x, y, width: w, height: h }, w > 0 && h > 0 && x < width && y < height && x + w > 0 && y + h > 0];
      });
    })";
    let mut batches = self.store().list();
    batches.retain(|batch| batch.state != AnnotationBatchState::Dismissed);
    let url = page.url();
    let (mut here, mut elsewhere) = (Vec::new(), Vec::new());
    for (batch, pin) in batches
      .iter()
      .rev()
      .take(MAX_SENT_VIEWS)
      .flat_map(|batch| batch.pins.iter().map(move |pin| (batch, pin)))
    {
      let same_page = without_fragment(pin.page_url.as_deref().unwrap_or(&batch.url)) == without_fragment(&url);
      let area = (pin.kind == AnnotationKind::Region)
        .then_some(pin.baseline.as_ref())
        .flatten()
        .map(|baseline| offset_rect(pin.target.rect, (baseline.scroll_x, baseline.scroll_y)));
      match pin.target.exact_selector {
        _ if !same_page || !pin.target.frame_path.is_empty() => elsewhere.push(pin.id.clone()),
        ref selector if selector.is_some() || area.is_some() => {
          here.push((
            pin.id.clone(),
            serde_json::json!({ "selector": selector, "area": area }),
          ));
        },
        _ => elsewhere.push(pin.id.clone()),
      }
    }

    let mut rects: FxHashMap<String, (Option<ViewportRect>, bool)> =
      elsewhere.into_iter().map(|id| (id, (None, false))).collect();
    if !here.is_empty() {
      let (ids, pins): (Vec<String>, Vec<serde_json::Value>) = here.into_iter().unzip();
      let expression = format!("{MEASURE_JS}({})", serde_json::Value::Array(pins));
      let Ok(Some(measured)) = page.inner().evaluate(&expression).await else {
        return false;
      };
      let Ok(measured) = serde_json::from_value::<Vec<(Option<ViewportRect>, bool)>>(measured) else {
        return false;
      };
      rects.extend(ids.into_iter().zip(measured));
    }
    let mut current = self
      .sent_rects
      .write()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let moved = *current != rects;
    *current = rects;
    moved
  }

  async fn refresh_staged(&self, page: &Page) -> bool {
    let pins: Vec<StagedPinEntry> = self.staged.lock().await.pins.clone();
    let metrics = query_viewport_metrics(page).await;
    let url = page.url();
    let viewport = ViewportRect {
      x: 0.0,
      y: 0.0,
      width: metrics.size.0,
      height: metrics.size.1,
    };

    let Ok(world) = PrivateWorld::of(page).await else {
      return false;
    };
    let mut measured = Vec::with_capacity(pins.len());
    for pin in pins {
      let dropped_at = pin.capture.metrics.scroll;
      let scrolled = (dropped_at.0 - metrics.scroll.0, dropped_at.1 - metrics.scroll.1);
      let rect = match pin.node {
        Some(ref node) => fetch_border_box(&world, &node.scrolled(scrolled)).await,
        None => (pin.capture.url == url).then(|| offset_rect(pin.annotation.target.rect, scrolled)),
      };
      let mut related = Vec::with_capacity(pin.related.len());
      for (node, last) in &pin.related {
        let rect = fetch_border_box(&world, &node.scrolled(scrolled)).await;
        related.push(rect.unwrap_or(*last));
      }
      let visible = rect.is_some_and(|rect| rect.intersect(viewport).is_some());
      measured.push((pin.annotation.id, rect, visible, related));
    }

    let mut session = self.staged.lock().await;
    let mut moved = false;
    for (pin_id, rect, visible, related) in measured {
      let Some(entry) = session.pins.iter_mut().find(|p| p.annotation.id == pin_id) else {
        continue;
      };
      let rect = rect.unwrap_or(entry.live_rect);
      if rect != entry.live_rect || visible != entry.visible {
        entry.live_rect = rect;
        entry.visible = visible;
        moved = true;
      }
      for ((_, last), rect) in entry.related.iter_mut().zip(related) {
        moved |= *last != rect;
        *last = rect;
      }
    }
    if moved {
      self.sync_views(&session);
    }
    moved
  }

  pub(super) async fn capture_pin_from_input(
    &self,
    page: &Page,
    input: PinInput,
    options: &AnnotateOptions,
  ) -> Result<StagedPinEntry> {
    require_support(page)?;
    let strokes = checked_strokes(input.strokes)?;
    if input.related_points.len() > MAX_RELATED {
      return Err(FerriError::invalid_argument(
        "related_points",
        format!("a pin takes at most {MAX_RELATED} further elements"),
      ));
    }
    let capture = Capture::take(page).await;

    let hinted = input.target_hint.is_some();
    let mut target = input.target_hint.unwrap_or_default();
    if let Some(rect) = input.rect.filter(|rect| rect.is_non_empty()) {
      target.rect = rect;
    }
    if target.selected_text.is_none() {
      target.selected_text = input.selected_text;
    }

    let mut classes = input.classes;
    let mut node = None;
    if input.kind == AnnotationKind::Region {
      if !target.rect.is_non_empty() {
        return Err(FerriError::invalid_argument(
          "rect",
          "a region pin needs a non-empty rect",
        ));
      }
      if target.tag.is_empty() {
        target.tag.push_str("region");
      }
      if target.region_children.is_empty() {
        target.region_children = harvest_region_children(page, target.rect).await;
      }
    } else {
      let point = match (input.client_x, input.client_y) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some((x, y)),
        _ if target.rect.is_non_empty() => Some((
          target.rect.x + target.rect.width * 0.5,
          target.rect.y + target.rect.height * 0.5,
        )),
        _ => None,
      };
      if let Some((x, y)) = point {
        node = resolve_point(page, x, y).await?;
      }
      if let Some(ref resolved) = node {
        let (harvested, harvested_classes) =
          harvest_pin_target_with_classes(&PrivateWorld::of(page).await?, resolved).await;
        // The caller's rect may describe whatever was hovered a moment earlier.
        if input.kind == AnnotationKind::Element && harvested.rect.is_non_empty() {
          target.rect = harvested.rect;
        }
        merge_missing_target_fields(&mut target, harvested);
        if classes.is_empty() {
          classes = harvested_classes;
        }
      } else if !hinted {
        return Err(FerriError::invalid_argument("pin", "no element at the pin's position"));
      }
    }

    let mut related = Vec::new();
    for (x, y) in input.related_points {
      if let Some(found) = resolve_point(page, x, y).await? {
        related.push(found);
      }
    }

    let annotation = Annotation {
      id: input.pin_id.unwrap_or_default(),
      number: 0,
      kind: input.kind,
      intent: input.intent,
      note: input.note,
      trusted_human_input: input.trusted_human_input,
      author: input.author,
      target,
      source: None,
      css: None,
      causal: None,
      flow: None,
      page_url: Some(capture.url.clone()),
      baseline: None,
      related: Vec::new(),
      edits: Vec::new(),
      proposed_image_uri: None,
      strokes,
      status: PinStatus::Open,
      thread: Vec::new(),
      drop_crop_artifact: None,
      before_clean_path: None,
      created_at_ms: input.created_at_ms.filter(|&t| t > 0).unwrap_or_else(now_ms),
    };
    Ok(Box::pin(self.enrich(page, annotation, node, related, classes, capture, options)).await)
  }

  pub(super) async fn capture_pin_from_hud(
    &self,
    page: &Page,
    raw: &RawPinEvent,
    options: &AnnotateOptions,
  ) -> Result<StagedPinEntry> {
    require_support(page)?;
    let strokes = checked_strokes(raw.strokes.clone())?;
    let mut capture = Capture::take(page).await;
    if let Some(ref dropped_on) = raw.page_url
      && *dropped_on != capture.url
    {
      // The page navigated first, so the screenshot shows something else.
      capture.png = None;
      capture.url.clone_from(dropped_on);
    }
    let mut target = raw_pin_to_target(raw);

    let picked = match resolve_pin(page, raw).await {
      Ok(picked) => picked,
      Err(err) => {
        tracing::debug!(%err, pin_id = %raw.pin_id, "annotation HUD target did not resolve");
        None
      },
    };
    if let Some(ref picked) = picked {
      target.frame_path.clone_from(&picked.frame_path);
      target.rect = offset_rect(target.rect, picked.frame_offset);
    }
    if raw.is_top_frame && !raw.is_fixed {
      // The person may have scrolled between dropping the pin and the screenshot.
      let (now_x, now_y) = capture.metrics.scroll;
      target.rect = offset_rect(target.rect, (raw.scroll_x - now_x, raw.scroll_y - now_y));
    }
    let moved = (target.rect.x - raw.rect.x, target.rect.y - raw.rect.y);
    let strokes = strokes
      .into_iter()
      .map(|stroke| stroke.into_iter().map(|(x, y)| (x + moved.0, y + moved.1)).collect())
      .collect();

    let annotation = Annotation {
      id: raw.pin_id.clone(),
      number: raw.number,
      kind: raw.kind,
      intent: raw.intent,
      note: raw.note.clone(),
      trusted_human_input: true,
      author: None,
      target,
      source: None,
      css: None,
      causal: None,
      flow: None,
      page_url: Some(capture.url.clone()),
      baseline: None,
      related: Vec::new(),
      edits: Vec::new(),
      proposed_image_uri: None,
      strokes,
      status: PinStatus::Open,
      thread: Vec::new(),
      drop_crop_artifact: None,
      before_clean_path: None,
      created_at_ms: if raw.created_at_ms > 0 {
        raw.created_at_ms
      } else {
        now_ms()
      },
    };
    let node = picked.filter(|_| raw.kind != AnnotationKind::Region);
    let related = resolve_related(page, raw).await;
    Ok(Box::pin(self.enrich(page, annotation, node, related, raw.classes.clone(), capture, options)).await)
  }

  /// Attach source, CSS, and causal context to a pin whose target is known.
  async fn enrich(
    &self,
    page: &Page,
    mut annotation: Annotation,
    node: Option<PinNode>,
    related: Vec<PinNode>,
    classes: Vec<String>,
    capture: Capture,
    options: &AnnotateOptions,
  ) -> StagedPinEntry {
    if capture.url == page.url() {
      annotation.baseline = capture_pin_baseline(page, &annotation.target).await;
    }
    if let (Some(baseline), Some(recorder)) = (&annotation.baseline, self.flow_recorder()) {
      #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a time since 1970 in milliseconds"
      )]
      let loaded = baseline.document_origin_ms.max(0.0) as u64;
      annotation.flow = recorder.leading_to(loaded).map(Box::new);
    }
    if let Some(ref node) = node {
      let provenance = {
        let mut pool = self.resolvers.lock().await;
        pool.set_workspace_root(options.workspace_root.clone());
        Box::pin(pool.resolve_for_node(page, node, options.resolve_sources)).await
      };
      if let Some(provenance) = provenance {
        apply_resolved_provenance(&mut annotation, provenance);
      }
    }
    let mut related_nodes = Vec::with_capacity(related.len());
    for node in &related {
      let Ok(world) = PrivateWorld::of(page).await else {
        break;
      };
      let (target, classes) = harvest_pin_target_with_classes(&world, node).await;
      let mut element = RelatedElement {
        baseline: capture_pin_baseline(page, &target).await,
        target,
        source: None,
        css: None,
      };
      let provenance = {
        let mut pool = self.resolvers.lock().await;
        Box::pin(pool.resolve_for_node(page, node, options.resolve_sources)).await
      };
      if let Some(provenance) = provenance {
        element.source = provenance.source;
        element.css = provenance.css;
      }
      if !classes.is_empty() {
        let css = element.css.get_or_insert_with(CssProvenance::default);
        if css.classes.is_empty() {
          css.classes = classes;
        }
      }
      if element.target.interactive_locator.is_none() {
        element.target.interactive_locator = synthesize_interactive_locator(&element.target);
      }
      related_nodes.push((node.clone(), element.target.rect));
      annotation.related.push(element);
    }
    if !classes.is_empty() {
      let css = annotation.css.get_or_insert_with(CssProvenance::default);
      if css.classes.is_empty() {
        css.classes = classes;
      }
    }
    if annotation.target.interactive_locator.is_none() {
      annotation.target.interactive_locator = synthesize_interactive_locator(&annotation.target);
    }
    if options.include_causal_context {
      let causal = collect_causal_context(page, 10_000).await;
      if !causal.failed_requests.is_empty() || !causal.console_errors.is_empty() {
        annotation.causal = Some(causal);
      }
    }

    StagedPinEntry {
      preview_label: build_preview_label(&annotation),
      live_rect: annotation.target.rect,
      visible: true,
      // Text and region pins mark an area, not the element's own box.
      node: node.filter(|_| annotation.kind == AnnotationKind::Element),
      related: related_nodes,
      tried: Vec::new(),
      taken: None,
      edit: FlowEdit::default(),
      annotation,
      capture,
    }
  }
}

fn merge_missing_target_fields(target: &mut PinTarget, harvested: PinTarget) {
  if target.tag.is_empty() {
    target.tag = harvested.tag;
  }
  if target.id.is_none() {
    target.id = harvested.id;
  }
  if target.test_id.is_none() {
    target.test_id = harvested.test_id;
  }
  if target.exact_selector.is_none() {
    target.exact_selector = harvested.exact_selector;
  }
  if target.role.is_none() {
    target.role = harvested.role;
  }
  if target.accessible_name.is_none() {
    target.accessible_name = harvested.accessible_name;
  }
  if target.inner_text.is_none() {
    target.inner_text = harvested.inner_text;
  }
  if target.outer_html.is_none() {
    target.outer_html = harvested.outer_html;
  }
  if !target.rect.is_non_empty() && harvested.rect.is_non_empty() {
    target.rect = harvested.rect;
  }
  if !target.is_fixed && harvested.is_fixed {
    target.is_fixed = true;
  }
  if target.frame_path.is_empty() && !harvested.frame_path.is_empty() {
    target.frame_path = harvested.frame_path;
  }
}

fn apply_resolved_provenance(annotation: &mut Annotation, prov: ResolvedElementProvenance) {
  annotation.source = prov.source;
  annotation.css = prov.css;
  let target = &mut annotation.target;
  if prov.ax.role.is_some() {
    target.role = prov.ax.role;
  }
  if prov.ax.accessible_name.is_some() {
    target.accessible_name = prov.ax.accessible_name;
  }
  if !prov.ax.states.is_empty() {
    target.states = prov.ax.states;
  }
}
