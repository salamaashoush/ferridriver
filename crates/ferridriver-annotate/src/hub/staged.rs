//! Pins that are staged and not sent yet.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use ferridriver::error::{FerriError, Result};
use ferridriver::page::{Page, WeakPage};
use ferridriver::private_world::{PrivateNode, PrivateWorld};

use super::capture::{Capture, ViewportMetrics};
use super::{AnnotationHub, MAX_STAGED_PINS, NEXT_HUB_ID};
use crate::bridge::{RawPinEvent, RawPinUpdate};
use crate::flow::FlowEdit;
use crate::location::PinNode;
use crate::persist::DraftPin;
use crate::recording::TakenFlow;
use crate::types::{
  AnnotateOptions, Annotation, AnnotationHubEvent, AnnotationKind, EditRequest, PinEdit, PinInput, PinPatch,
  StagedPinView, ViewportRect,
};
use crate::{build_preview_label, now_ms, require_support};

/// Limits on a freehand drawing.
const MAX_STROKES: usize = 40;
const MAX_STROKE_POINTS: usize = 400;

/// Changes one pin can try on the live page.
const MAX_EDITS: usize = 30;

/// Element behind a staged pin, for re-measuring it. Holds the renderer session
/// rather than the page, which owns this hub.
/// Capture-on-drop state for a single staged pin.
#[derive(Clone)]
pub(super) struct StagedPinEntry {
  pub(super) annotation: Annotation,
  pub(super) capture: Capture,
  pub(super) node: Option<PinNode>,
  /// Where the target is now, as opposed to `annotation.target.rect`, where it was.
  pub(super) live_rect: ViewportRect,
  pub(super) visible: bool,
  /// Elements of `annotation.related`, and where they are now.
  pub(super) related: Vec<(PinNode, ViewportRect)>,
  /// Inline style the element had before a remote surface tried changes on it.
  pub(super) tried: Vec<TriedEdit>,
  pub(super) preview_label: Option<String>,
  /// The flow as recorded, for one that can still be edited.
  pub(super) taken: Option<Arc<TakenFlow>>,
  pub(super) edit: FlowEdit,
}

/// Inline value to put back when a tried change is reverted.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TriedEdit {
  property: String,
  inline: String,
  priority: String,
  before: String,
  after: String,
}

impl StagedPinEntry {
  pub(super) fn to_draft(&self) -> DraftPin {
    DraftPin {
      annotation: self.annotation.clone(),
      viewport: self.capture.metrics.size,
      dpr: self.capture.metrics.dpr,
      scroll: self.capture.metrics.scroll,
      png: self.capture.file.clone(),
    }
  }

  /// Bring back a pin whose page is gone. Its element has to be found again by whoever
  /// draws it; until then it is listed but not shown on the page.
  pub(super) fn from_draft(draft: DraftPin) -> Self {
    let png = draft.png.as_ref().and_then(|path| match std::fs::read(path) {
      Ok(bytes) => Some(Arc::from(bytes)),
      Err(err) => {
        tracing::warn!(%err, path = %path.display(), "screenshot of an unsent pin is gone");
        None
      },
    });
    Self {
      capture: Capture {
        png,
        file: draft.png,
        metrics: ViewportMetrics {
          size: draft.viewport,
          dpr: draft.dpr,
          scroll: draft.scroll,
        },
        url: draft.annotation.page_url.clone().unwrap_or_default(),
      },
      node: None,
      live_rect: draft.annotation.target.rect,
      visible: false,
      related: Vec::new(),
      tried: Vec::new(),
      preview_label: build_preview_label(&draft.annotation),
      // Its pictures went with the process that recorded it.
      taken: draft.annotation.flow.as_deref().map(|flow| {
        Arc::new(TakenFlow {
          flow: flow.clone(),
          pictures: Vec::new(),
        })
      }),
      edit: FlowEdit::default(),
      annotation: draft.annotation,
    }
  }

  fn to_view(&self) -> StagedPinView {
    StagedPinView {
      pin_id: self.annotation.id.clone(),
      number: self.annotation.number,
      kind: self.annotation.kind,
      intent: self.annotation.intent,
      note: self.annotation.note.clone(),
      flow: self.taken.as_ref().map(|taken| taken.flow.view_with(&self.edit)),
      rect: self.live_rect,
      tag: self.annotation.target.tag.clone(),
      exact_selector: self.annotation.target.exact_selector.clone(),
      preview_label: self.preview_label.clone(),
      author: self.annotation.author.clone(),
      page_url: self.annotation.page_url.clone(),
      visible: self.visible,
      frame_path: self.annotation.target.frame_path.clone(),
      related_selectors: self
        .annotation
        .related
        .iter()
        .filter_map(|related| related.target.exact_selector.clone())
        .collect(),
      related_rects: self.related.iter().map(|(_, rect)| *rect).collect(),
      strokes: {
        let dropped_at = self.annotation.target.rect;
        let moved = (self.live_rect.x - dropped_at.x, self.live_rect.y - dropped_at.y);
        self
          .annotation
          .strokes
          .iter()
          .map(|stroke| stroke.iter().map(|(x, y)| (x + moved.0, y + moved.1)).collect())
          .collect()
      },
      edits: self.annotation.edits.clone(),
      created_at_ms: self.annotation.created_at_ms,
    }
  }

  fn is_untouched_draft(&self) -> bool {
    self.annotation.kind != AnnotationKind::Flow
      && self.annotation.note.trim().is_empty()
      && self.annotation.edits.is_empty()
  }
}

/// Mutable staging buffer protected by [`AnnotationHub::staged`].
#[derive(Default)]
pub(super) struct StagedSession {
  pub(super) pins: Vec<StagedPinEntry>,
  next_pin_seq: u64,
  pub(super) tampered: bool,
  pub(super) started_at_ms: Option<u64>,
}

impl StagedSession {
  pub(super) fn allocate_pin_id(&mut self, requested: Option<&str>) -> String {
    if let Some(id) = requested.map(str::trim).filter(|id| !id.is_empty()) {
      return id.to_owned();
    }
    loop {
      self.next_pin_seq = self.next_pin_seq.saturating_add(1);
      let candidate = format!("pin_{}", self.next_pin_seq);
      if !self.pins.iter().any(|p| p.annotation.id == candidate) {
        return candidate;
      }
    }
  }

  pub(super) fn contains(&self, pin_id: &str) -> bool {
    self.pins.iter().any(|p| p.annotation.id == pin_id)
  }

  /// Insert `entry`, replacing a pin with the same id in place.
  pub(super) fn upsert(&mut self, entry: StagedPinEntry) {
    self.started_at_ms.get_or_insert(entry.annotation.created_at_ms);
    if let Some(existing) = self.pins.iter_mut().find(|p| p.annotation.id == entry.annotation.id) {
      *existing = entry;
    } else {
      self.pins.push(entry);
    }
    self.renumber();
  }

  pub(super) fn renumber(&mut self) {
    for (idx, entry) in self.pins.iter_mut().enumerate() {
      entry.annotation.number = pin_number(idx);
    }
    if self.pins.is_empty() {
      self.started_at_ms = None;
      self.tampered = false;
    }
  }

  pub(super) fn view(&self, pin_id: &str) -> Option<StagedPinView> {
    self
      .pins
      .iter()
      .find(|p| p.annotation.id == pin_id)
      .map(StagedPinEntry::to_view)
  }

  pub(super) fn views(&self) -> Vec<StagedPinView> {
    self.pins.iter().map(StagedPinEntry::to_view).collect()
  }
}

pub(super) fn pin_number(idx: usize) -> u32 {
  u32::try_from(idx + 1).unwrap_or(u32::MAX)
}
impl AnnotationHub {
  /// Stage a pin from any surface (remote viewer, SDK, or headless client).
  ///
  /// Captures a clean PNG immediately on drop, resolves the target node purely over
  /// CDP, updates staged state, and broadcasts [`AnnotationHubEvent::PinStaged`] along
  /// with [`AnnotationHubEvent::PinPreviewReady`] when a preview label resolves.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::Unsupported`] for a browser that draws nothing, and
  /// [`FerriError::InvalidArgument`] when [`MAX_STAGED_PINS`] are staged already or
  /// nothing is found at the pin's position.
  pub async fn stage_pin(&self, page: &Page, input: PinInput, options: &AnnotateOptions) -> Result<StagedPinView> {
    require_support(page)?;
    self.bind_page(page);
    let _ops = self.ops.lock().await;
    let requested_id = input.pin_id.as_deref().map(str::trim).map(str::to_owned);
    self.ensure_room(requested_id.as_deref()).await?;

    let mut entry = Box::pin(self.capture_pin_from_input(page, input, options)).await?;
    self.keep_screenshot(&mut entry).await;
    let mut session = self.staged.lock().await;
    entry.annotation.id = session.allocate_pin_id(requested_id.as_deref());
    self.commit_staged(&mut session, entry)
  }

  /// Save an unsent pin's screenshot next to the store's file, if it has one.
  async fn keep_screenshot(&self, entry: &mut StagedPinEntry) {
    let (Some(dir), Some(png)) = (self.store().drafts_dir(), entry.capture.png.clone()) else {
      return;
    };
    let path = dir.join(format!(
      "{}-{}.png",
      now_ms(),
      NEXT_HUB_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let written = {
      let path = path.clone();
      tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&path, &png)
      })
      .await
    };
    match written {
      Ok(Ok(())) => entry.capture.file = Some(path),
      Ok(Err(err)) => tracing::warn!(%err, "cannot keep the screenshot of an unsent pin"),
      Err(err) => tracing::warn!(%err, "cannot keep the screenshot of an unsent pin"),
    }
  }

  pub(super) async fn ensure_room(&self, pin_id: Option<&str>) -> Result<()> {
    let session = self.staged.lock().await;
    if session.pins.len() < MAX_STAGED_PINS || pin_id.is_some_and(|id| session.contains(id)) {
      return Ok(());
    }
    Err(FerriError::invalid_argument(
      "pins",
      format!("{MAX_STAGED_PINS} annotation pins are staged already; submit or delete some first"),
    ))
  }

  fn commit_staged(&self, session: &mut StagedSession, entry: StagedPinEntry) -> Result<StagedPinView> {
    let pin_id = entry.annotation.id.clone();
    session.upsert(entry);
    self.sync_views(session);
    let view = session
      .view(&pin_id)
      .ok_or_else(|| FerriError::backend("staged pin disappeared during insertion"))?;

    let _ = self.event_tx.send(AnnotationHubEvent::PinStaged { pin: view.clone() });
    if let Some(ref label) = view.preview_label {
      let _ = self.event_tx.send(AnnotationHubEvent::PinPreviewReady {
        pin_id,
        preview_label: label.clone(),
      });
    }
    Ok(view)
  }

  /// Apply an incremental [`PinPatch`] to an already-staged pin and broadcast
  /// [`AnnotationHubEvent::PinUpdated`].
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] if no staged pin matches `pin_id`.
  pub async fn update_pin(&self, pin_id: &str, patch: PinPatch) -> Result<StagedPinView> {
    let _ops = self.ops.lock().await;
    let mut session = self.staged.lock().await;
    let Some(entry) = session.pins.iter_mut().find(|p| p.annotation.id == pin_id) else {
      return Err(FerriError::invalid_argument(
        "pin_id",
        format!("no staged annotation pin with id `{pin_id}`"),
      ));
    };
    apply_pin_patch(&mut entry.annotation, &patch);
    if let (Some(edit), Some(taken)) = (&patch.flow, &entry.taken) {
      entry.annotation.flow = Some(Box::new(taken.flow.edited(edit)));
      entry.edit.clone_from(edit);
    }
    if let Some(rect) = patch.rect.filter(|rect| rect.is_non_empty()) {
      entry.live_rect = rect;
    }
    entry.preview_label = build_preview_label(&entry.annotation);
    let view = entry.to_view();
    self.sync_views(&session);
    drop(session);

    let _ = self.event_tx.send(AnnotationHubEvent::PinUpdated { pin: view.clone() });
    Ok(view)
  }

  /// Delete a staged pin by `pin_id`, broadcasting [`AnnotationHubEvent::PinDeleted`]
  /// and a snapshot with the new numbering when a pin was removed.
  pub async fn delete_pin(&self, pin_id: &str) -> bool {
    let _ops = self.ops.lock().await;
    let mut session = self.staged.lock().await;
    if !session.contains(pin_id) {
      return false;
    }
    let removed: Vec<StagedPinEntry> = session.pins.extract_if(.., |p| p.annotation.id == pin_id).collect();
    session.renumber();
    self.sync_views(&session);
    drop(session);
    self.revert_tried(removed).await;

    let _ = self.event_tx.send(AnnotationHubEvent::PinDeleted {
      pin_id: pin_id.to_owned(),
    });
    self.broadcast_snapshot();
    true
  }

  /// Clear all staged pins and ephemerally disable pooled CDP `Debugger` domains.
  pub async fn clear_staged(&self) {
    let _ops = self.ops.lock().await;
    {
      let mut session = self.staged.lock().await;
      let cleared = std::mem::take(&mut session.pins);
      session.renumber();
      self.sync_views(&session);
      drop(session);
      self.revert_tried(cleared).await;
    }
    self.broadcast_snapshot();
    self.disable_debuggers().await;
  }

  /// Try changes on a staged pin's element, live on the page, replacing those tried before.
  /// An empty list puts the element back.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] for an unknown pin, one without an element, or
  /// a malformed change, and a CDP error when the element cannot be reached.
  pub async fn try_edits(&self, page: &Page, pin_id: &str, edits: Vec<EditRequest>) -> Result<StagedPinView> {
    if edits.len() > MAX_EDITS {
      return Err(FerriError::invalid_argument(
        "edits",
        format!("a pin takes at most {MAX_EDITS} changes"),
      ));
    }
    require_support(page)?;
    let _ops = self.ops.lock().await;
    let (node, tried) = {
      let session = self.staged.lock().await;
      let entry = session.pins.iter().find(|p| p.annotation.id == pin_id).ok_or_else(|| {
        FerriError::invalid_argument("pin_id", format!("no staged annotation pin with id `{pin_id}`"))
      })?;
      let node = entry
        .node
        .clone()
        .ok_or_else(|| FerriError::invalid_argument("pin_id", "only a pin on an element can be adjusted"))?;
      (node, entry.tried.clone())
    };
    let world = PrivateWorld::of(page).await?;
    let tried: Vec<TriedEdit> = apply_edits(&world, &node.node, &tried, &edits).await?;

    let mut session = self.staged.lock().await;
    let entry = session
      .pins
      .iter_mut()
      .find(|p| p.annotation.id == pin_id)
      .ok_or_else(|| FerriError::invalid_argument("pin_id", "the pin was deleted meanwhile"))?;
    entry.annotation.edits = tried
      .iter()
      .map(|edit| PinEdit {
        property: edit.property.clone(),
        before: edit.before.clone(),
        after: edit.after.clone(),
      })
      .collect();
    entry.tried = tried;
    let view = entry.to_view();
    self.sync_views(&session);
    drop(session);
    let _ = self.event_tx.send(AnnotationHubEvent::PinUpdated { pin: view.clone() });
    Ok(view)
  }

  /// Put elements back that a remote surface changed for pins that are no longer staged.
  pub(super) async fn revert_tried(&self, entries: Vec<StagedPinEntry>) {
    let Some(page) = self.page.get().and_then(WeakPage::upgrade) else {
      return;
    };
    let Ok(world) = PrivateWorld::of(&page).await else {
      return;
    };
    for entry in entries {
      if let Some(ref node) = entry.node
        && !entry.tried.is_empty()
        && let Err(err) = apply_edits(&world, &node.node, &entry.tried, &[]).await
      {
        tracing::debug!(%err, "cannot put a tried change back");
      }
    }
  }

  /// Stage a pin dropped or moved to another element in the local HUD.
  pub(crate) async fn stage_hud_pin(
    &self,
    page: &Page,
    raw: &RawPinEvent,
    options: &AnnotateOptions,
  ) -> Result<StagedPinView> {
    let _ops = self.ops.lock().await;
    self.ensure_room(Some(&raw.pin_id)).await?;
    let mut entry = Box::pin(self.capture_pin_from_hud(page, raw, options)).await?;
    self.keep_screenshot(&mut entry).await;
    let mut session = self.staged.lock().await;
    if let Some(existing) = session.pins.iter().find(|p| p.annotation.id == raw.pin_id)
      && existing.annotation.target.exact_selector == entry.annotation.target.exact_selector
    {
      // Only further elements were picked: what was tried on the first one still stands.
      entry.annotation.edits.clone_from(&existing.annotation.edits);
    }
    session.tampered |= raw.tampered;
    self.commit_staged(&mut session, entry)
  }

  /// Apply a local HUD note or intent edit.
  pub(crate) async fn update_hud_pin(&self, update: RawPinUpdate) {
    if update.tampered {
      self.staged.lock().await.tampered = true;
    }
    let patch = PinPatch {
      intent: Some(update.intent),
      note: Some(update.note),
      flow: update.flow,
      ..PinPatch::default()
    };
    if let Err(err) = self.update_pin(&update.pin_id, patch).await {
      tracing::debug!(%err, "annotation HUD edited a pin that is not staged");
      return;
    }
    let mut session = self.staged.lock().await;
    let Some(entry) = session.pins.iter_mut().find(|p| p.annotation.id == update.pin_id) else {
      return;
    };
    let mut edits = update.edits;
    edits.truncate(MAX_EDITS);
    if entry.annotation.edits != edits {
      entry.annotation.edits = edits;
      self.sync_views(&session);
    }
  }
}

/// Split off pins without a note, unless that would leave nothing to submit.
pub(super) fn split_untouched_drafts(
  entries: Vec<StagedPinEntry>,
  keep_drafts: bool,
) -> (Vec<StagedPinEntry>, Vec<StagedPinEntry>) {
  if !keep_drafts || entries.iter().all(StagedPinEntry::is_untouched_draft) {
    return (entries, Vec::new());
  }
  entries.into_iter().partition(|entry| !entry.is_untouched_draft())
}

/// Refuse a drawing that is too large or has points that are not numbers.
pub(super) fn checked_strokes(strokes: Vec<Vec<(f64, f64)>>) -> Result<Vec<Vec<(f64, f64)>>> {
  let points_ok = |stroke: &Vec<(f64, f64)>| {
    stroke.len() <= MAX_STROKE_POINTS && stroke.iter().all(|(x, y)| x.is_finite() && y.is_finite())
  };
  if strokes.len() > MAX_STROKES || !strokes.iter().all(points_ok) {
    return Err(FerriError::invalid_argument(
      "strokes",
      format!("a drawing takes at most {MAX_STROKES} strokes of {MAX_STROKE_POINTS} points"),
    ));
  }
  Ok(strokes)
}

/// Replace the changes tried on `element` and report what each did to its computed value.
async fn apply_edits(
  world: &PrivateWorld,
  node: &PrivateNode,
  tried: &[TriedEdit],
  edits: &[EditRequest],
) -> Result<Vec<TriedEdit>> {
  const APPLY_JS: &str = r"function(undo, edits) {
    const textNode = () => {
      const own = [...this.childNodes].filter(n => n.nodeType === 3 && n.nodeValue.trim());
      return own.length === 1 ? own[0] : null;
    };
    const read = name => name === 'text'
      ? (textNode()?.nodeValue ?? '').trim()
      : getComputedStyle(this).getPropertyValue(name).trim();
    // Check everything first, so that a bad change leaves the element as it is.
    for (const { property, value } of edits) {
      if (property.startsWith('transition')) throw new Error(`${property} cannot be tried on the page`);
      if (property === 'text' ? !textNode() : !CSS.supports(property, value)) {
        throw new Error(property === 'text'
          ? 'this element has no text of its own to change'
          : `not a value for ${property}: ${value}`);
      }
    }
    const put = (property, value, priority) => value
      ? this.style.setProperty(property, value, priority)
      : this.style.removeProperty(property);
    for (const { property, inline, priority } of undo) {
      if (property === 'text') { const node = textNode(); if (node) node.nodeValue = inline; }
      else put(property, inline, priority);
    }
    // With a transition running, the old value would read back as the new one.
    const moves = [this.style.getPropertyValue('transition'), this.style.getPropertyPriority('transition')];
    this.style.setProperty('transition', 'none', 'important');
    const applied = edits.map(({ property, value }) => {
      const before = read(property);
      let inline = '', priority = '';
      if (property === 'text') {
        const node = textNode();
        inline = node.nodeValue;
        node.nodeValue = value;
      } else {
        inline = this.style.getPropertyValue(property);
        priority = this.style.getPropertyPriority(property);
        this.style.setProperty(property, value, 'important');
      }
      return { property, inline, priority, before, after: read(property) };
    });
    getComputedStyle(this).transitionProperty;
    put('transition', ...moves);
    return applied;
  }";
  let undo: Vec<serde_json::Value> = tried
    .iter()
    .map(|edit| serde_json::json!({ "property": edit.property, "inline": edit.inline, "priority": edit.priority }))
    .collect();
  let gone = || FerriError::invalid_argument("pin_id", "the pinned element is gone");
  let applied = world
    .call(node, APPLY_JS, &[undo.into(), serde_json::to_value(edits)?])
    .await
    .map_err(|error| FerriError::invalid_argument("edits", error.to_string()))?;
  Ok(serde_json::from_value(applied.ok_or_else(gone)?)?)
}

fn apply_pin_patch(ann: &mut Annotation, patch: &PinPatch) {
  if let Some(intent) = patch.intent {
    ann.intent = intent;
  }
  if let Some(ref note) = patch.note {
    ann.note.clone_from(note);
  }
  if let Some(rect) = patch.rect
    && rect.is_non_empty()
  {
    ann.target.rect = rect;
  }
  if patch.selected_text.is_some() {
    ann.target.selected_text.clone_from(&patch.selected_text);
  }
  if let Some(ref tag) = patch.tag {
    ann.target.tag.clone_from(tag);
  }
  if patch.id.is_some() {
    ann.target.id.clone_from(&patch.id);
  }
  if patch.test_id.is_some() {
    ann.target.test_id.clone_from(&patch.test_id);
  }
  if patch.inner_text.is_some() {
    ann.target.inner_text.clone_from(&patch.inner_text);
  }
  if patch.outer_html.is_some() {
    ann.target.outer_html.clone_from(&patch.outer_html);
  }
  if let Some(is_fixed) = patch.is_fixed {
    ann.target.is_fixed = is_fixed;
  }
  if patch.exact_selector.is_some() {
    ann.target.exact_selector.clone_from(&patch.exact_selector);
  }
  if patch.author.is_some() {
    ann.author.clone_from(&patch.author);
  }
}
