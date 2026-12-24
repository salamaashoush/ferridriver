//! Turning staged pins into a batch, with its images on disk.

use std::path::{Path, PathBuf};

use ferridriver::error::{FerriError, Result};
use ferridriver::page::Page;

use super::capture::Capture;
use super::staged::{StagedPinEntry, StagedSession, pin_number, split_untouched_drafts};
use super::{AnnotationHub, MAX_STAGED_PINS};
use crate::bridge::RawBatchSubmit;
use crate::flow::{Flow, FlowEdit};
use crate::recording::{TakenFlow, save_start_state};
use crate::types::{AnnotateOptions, Annotation, AnnotationBatch, AnnotationBatchState, AnnotationHubEvent, PinInput};
use crate::{BatchNotifyFn, Feedback, capture_error_baselines, composite, now_ms, require_support};

impl AnnotationHub {
  /// Finalize staged pins into an [`AnnotationBatch`].
  ///
  /// Pins without a note stay staged as long as another pin has one: several people
  /// share this buffer, and such a pin is usually one somebody is still writing.
  ///
  /// Composites the annotated PNG, writes artifacts when `options.artifact_dir` is set,
  /// pushes the batch into [`Self::store`], and broadcasts
  /// [`AnnotationHubEvent::BatchFinalized`].
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] if no pins are currently staged.
  pub async fn submit_staged(
    &self,
    page: &Page,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
  ) -> Result<AnnotationBatch> {
    let _ops = self.ops.lock().await;
    self.submit_where(page, options, on_batch, true).await
  }

  async fn submit_where(
    &self,
    page: &Page,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
    keep_drafts: bool,
  ) -> Result<AnnotationBatch> {
    let (entries, tampered, started_at_ms, left_over) = {
      let mut session = self.staged.lock().await;
      if session.pins.is_empty() {
        return Err(FerriError::invalid_argument(
          "staged",
          "no staged annotation pins to submit",
        ));
      }
      let tampered = session.tampered;
      let started_at_ms = session.started_at_ms;
      let (entries, drafts) = split_untouched_drafts(std::mem::take(&mut session.pins), keep_drafts);
      session.started_at_ms = drafts.first().map(|draft| draft.annotation.created_at_ms);
      session.pins = drafts;
      session.renumber();
      self.sync_views(&session);
      (entries, tampered, started_at_ms, !session.pins.is_empty())
    };

    let result = Box::pin(self.finalize_entries(page, entries, tampered, started_at_ms, options, on_batch)).await;
    if left_over {
      self.broadcast_snapshot();
    }
    self.disable_debuggers().await;
    result
  }

  /// Resolve and immediately submit a one-shot list of [`PinInput`]s without mutating
  /// any unrelated staged pins.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] if `pins` is empty, has more than
  /// [`MAX_STAGED_PINS`] entries, or points at nothing, or [`FerriError::Unsupported`]
  /// for a browser that draws nothing.
  pub async fn submit_one_shot(
    &self,
    page: &Page,
    pins: Vec<PinInput>,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
  ) -> Result<AnnotationBatch> {
    if pins.is_empty() || pins.len() > MAX_STAGED_PINS {
      return Err(FerriError::invalid_argument(
        "pins",
        format!(
          "an annotation batch takes 1 to {MAX_STAGED_PINS} pins, got {}",
          pins.len()
        ),
      ));
    }
    require_support(page)?;
    let _ops = self.ops.lock().await;

    let started_at_ms = now_ms();
    let mut batch = StagedSession::default();
    for input in pins {
      let requested_id = input.pin_id.clone();
      let mut entry = Box::pin(self.capture_pin_from_input(page, input, options)).await?;
      entry.annotation.id = batch.allocate_pin_id(requested_id.as_deref());
      batch.upsert(entry);
    }

    let result = Box::pin(self.finalize_entries(page, batch.pins, false, Some(started_at_ms), options, on_batch)).await;
    self.disable_debuggers().await;
    result
  }

  /// Finalize a local HUD submission: every pin staged on this page, including those
  /// dropped in iframes, on earlier documents, or from remote surfaces.
  pub(crate) async fn submit_hud_batch(
    &self,
    page: &Page,
    submit: RawBatchSubmit,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
  ) -> Result<AnnotationBatch> {
    let _ops = self.ops.lock().await;
    let mut tampered = submit.tampered;
    for raw in submit.pins {
      tampered |= raw.tampered;
      let mut session = self.staged.lock().await;
      if let Some(existing) = session.pins.iter_mut().find(|p| p.annotation.id == raw.pin_id) {
        existing.annotation.intent = raw.intent;
        existing.annotation.note = raw.note;
      } else {
        drop(session);
        let entry = Box::pin(self.capture_pin_from_hud(page, &raw, options)).await?;
        self.staged.lock().await.upsert(entry);
      }
    }
    self.staged.lock().await.tampered |= tampered;
    self.submit_where(page, options, on_batch, false).await
  }

  async fn finalize_entries(
    &self,
    page: &Page,
    entries: Vec<StagedPinEntry>,
    tampered: bool,
    started_at_ms: Option<u64>,
    options: &AnnotateOptions,
    on_batch: Option<&BatchNotifyFn>,
  ) -> Result<AnnotationBatch> {
    // Errors the person triggered before submitting are not regressions of the fix.
    let (console_error_baseline, page_error_baseline) = capture_error_baselines(page);
    let store = self.store();
    let batch_id = store.next_batch_id();
    let title = page.title().await.unwrap_or_default();

    let Some(base) = entries
      .iter()
      .rev()
      .find(|entry| entry.capture.png.is_some())
      .or_else(|| entries.last())
      .map(|entry| entry.capture.clone())
    else {
      return Err(FerriError::invalid_argument(
        "pins",
        "cannot finalize an empty annotation batch",
      ));
    };

    // Changes tried on the page are still applied: show the agent what they look like.
    let url_now = page.url();
    let shows_edits = |entry: &StagedPinEntry| !entry.annotation.edits.is_empty() && entry.capture.url == url_now;
    let proposed = if entries.iter().any(shows_edits) {
      page
        .screenshot()
        .await
        .map_err(|err| tracing::warn!(%err, "cannot capture the changes tried on the page"))
        .ok()
    } else {
      None
    };
    let edited: Vec<bool> = entries.iter().map(shows_edits).collect();
    let flows: Vec<_> = entries
      .iter()
      .map(|entry| (entry.taken.clone(), entry.edit.clone()))
      .collect();
    self.revert_tried(entries.clone()).await;

    let mut pins = Vec::with_capacity(entries.len());
    let mut captures = Vec::with_capacity(entries.len());
    for (idx, entry) in entries.into_iter().enumerate() {
      let mut annotation = entry.annotation;
      annotation.number = pin_number(idx);
      pins.push(annotation);
      captures.push(entry.capture);
    }

    let artifact_dir = options.artifact_dir.clone();
    let (dir_id, image_base) = (batch_id.clone(), base.clone());
    let (pins, images) = tokio::task::spawn_blocking(move || {
      let mut pins = pins;
      let images = write_batch_images(artifact_dir.as_deref(), &dir_id, &image_base, &captures, &mut pins);
      if let (Some(png), Some((dir, uri_base))) = (proposed, images.dir.as_ref()) {
        let saved = save_image(dir, uri_base, "proposed.png", &png);
        for (pin, _) in pins.iter_mut().zip(&edited).filter(|(_, edited)| **edited) {
          pin.proposed_image_uri = saved.as_ref().map(|image| image.uri.clone());
        }
      }
      for (pin, (taken, edit)) in pins.iter_mut().zip(&flows) {
        if let (Some(taken), Some(flow)) = (taken, pin.flow.as_mut()) {
          save_start_state(&flow.id);
          if let Some((dir, uri_base)) = images.dir.as_ref() {
            save_step_pictures(dir, uri_base, pin.number, taken, edit, flow);
          }
        }
      }
      (pins, images)
    })
    .await
    .map_err(|err| FerriError::backend(format!("rendering annotation screenshots failed: {err}")))?;

    let batch = AnnotationBatch {
      id: batch_id,
      state: AnnotationBatchState::Pending,
      url: base.url.clone(),
      title,
      viewport_width: base.metrics.size.0,
      viewport_height: base.metrics.size.1,
      device_pixel_ratio: base.metrics.dpr,
      prompt: store.active_collect().1.or_else(|| options.prompt.clone()),
      pins,
      before_clean_path: images.clean.as_ref().map(|image| image.path.clone()),
      annotated_image_path: images.annotated.as_ref().map(|image| image.path.clone()),
      before_clean_uri: images.clean.map(|image| image.uri),
      annotated_image_uri: images.annotated.map(|image| image.uri),
      tampered,
      created_at_ms: started_at_ms.unwrap_or_else(now_ms),
      console_error_baseline,
      page_error_baseline,
      last_verification: None,
    };

    store.push_batch(batch.clone());
    if let Some(notify) = on_batch {
      notify(&Feedback::Batch(Box::new(batch.clone())));
    }
    let _ = self.event_tx.send(AnnotationHubEvent::BatchFinalized {
      batch_id: batch.id.clone(),
      pin_count: batch.pins.len(),
      pin_ids: batch.pins.iter().map(|pin| pin.id.clone()).collect(),
      url: batch.url.clone(),
    });

    Ok(batch)
  }
}

pub(super) struct SavedImage {
  path: PathBuf,
  pub(super) uri: String,
}

#[derive(Default)]
pub(super) struct BatchImages {
  dir: Option<(PathBuf, String)>,
  clean: Option<SavedImage>,
  pub(super) annotated: Option<SavedImage>,
}

/// Render and save the batch's screenshots.
///
/// A rect only fits the screenshot taken in the same document at the same scroll
/// position. Pins that do not fit `base` get their own pair of images.
pub(super) fn write_batch_images(
  artifact_dir: Option<&Path>,
  batch_id: &str,
  base: &Capture,
  captures: &[Capture],
  pins: &mut [Annotation],
) -> BatchImages {
  let Some(root) = artifact_dir else {
    return BatchImages::default();
  };
  let (dir, uri_base) = match create_batch_dir(root, batch_id) {
    Ok(created) => created,
    Err(err) => {
      tracing::warn!(%err, root = %root.display(), "cannot create annotation artifact directory");
      return BatchImages::default();
    },
  };

  let mut images = BatchImages {
    dir: Some((dir.clone(), uri_base.clone())),
    ..BatchImages::default()
  };
  let mut done = vec![false; pins.len()];
  while let Some(first) = done.iter().position(|done| !done) {
    let Some(reference) = captures.get(first) else { break };
    let group: Vec<usize> = captures
      .iter()
      .enumerate()
      .filter(|(_, capture)| capture.shows(reference))
      .map(|(idx, _)| idx)
      .collect();
    for &idx in &group {
      if let Some(done) = done.get_mut(idx) {
        *done = true;
      }
    }
    // The newest screenshot shows menus the person opened for the last pin.
    let Some((png, metrics)) = group
      .iter()
      .rev()
      .filter_map(|&idx| captures.get(idx))
      .find_map(|capture| Some((capture.png.clone()?, capture.metrics)))
    else {
      continue;
    };
    let shown: Vec<Annotation> = group.iter().filter_map(|&idx| pins.get(idx).cloned()).collect();
    let is_base = reference.shows(base);
    let suffix = if is_base {
      String::new()
    } else {
      format!("-{}", first + 1)
    };

    let clean = save_image(&dir, &uri_base, &format!("before-clean{suffix}.png"), &png);
    let annotated = match composite::composite_annotated_png(&png, metrics.size, &shown) {
      Ok(bytes) => save_image(&dir, &uri_base, &format!("annotated{suffix}.png"), &bytes),
      Err(err) => {
        tracing::warn!(%err, %batch_id, "cannot draw annotation pins");
        None
      },
    };
    if is_base {
      images.clean = clean;
      images.annotated = annotated;
    } else {
      for idx in group {
        if let Some(pin) = pins.get_mut(idx) {
          pin.drop_crop_artifact = annotated.as_ref().map(|image| image.uri.clone());
          pin.before_clean_path = clean.as_ref().map(|image| image.path.clone());
        }
      }
    }
  }
  images
}

/// Create a directory of its own for a batch. Every session numbers its batches from
/// one, and sessions and restarts share an artifact root.
pub(super) fn create_batch_dir(root: &Path, batch_id: &str) -> std::io::Result<(PathBuf, String)> {
  let parent = root.join("annotations");
  std::fs::create_dir_all(&parent)?;
  let mut name = batch_id.to_owned();
  let mut attempt = 1_u32;
  loop {
    let dir = parent.join(&name);
    match std::fs::create_dir(&dir) {
      Ok(()) => return Ok((dir, format!("artifact://annotations/{name}"))),
      Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 10_000 => {
        attempt += 1;
        name = format!("{batch_id}-{attempt}");
      },
      Err(err) => return Err(err),
    }
  }
}

/// Write the pictures of the steps a flow kept, and name them on its steps.
fn save_step_pictures(dir: &Path, uri_base: &str, pin: u32, taken: &TakenFlow, edit: &FlowEdit, flow: &mut Flow) {
  for (recorded, png) in &taken.pictures {
    let left_out = |number: u32| edit.left_out.contains(&number);
    let kept = (!left_out(*recorded)).then(|| (1..*recorded).filter(|&number| !left_out(number)).count());
    if let Some(step) = kept.and_then(|index| flow.steps.get_mut(index)) {
      let name = format!("flow-{pin}-step-{}.png", step.number);
      step.image_uri = save_image(dir, uri_base, &name, png).map(|image| image.uri);
    }
  }
}

fn save_image(dir: &Path, uri_base: &str, name: &str, bytes: &[u8]) -> Option<SavedImage> {
  let path = dir.join(name);
  match std::fs::write(&path, bytes) {
    Ok(()) => Some(SavedImage {
      path,
      uri: format!("{uri_base}/{name}"),
    }),
    Err(err) => {
      tracing::warn!(%err, path = %path.display(), "cannot save annotation screenshot");
      None
    },
  }
}
