//! `CdpPage` screenshots, screencast, PDF export, and accessibility tree.

use ferridriver_cdp_proto::CdpEvent;
use ferridriver_cdp_proto::accessibility::{AXPropertyName, AXValue, GetFullAXTree};
use ferridriver_cdp_proto::dom::Rgba;
use ferridriver_cdp_proto::emulation::SetDefaultBackgroundColorOverride;
use ferridriver_cdp_proto::page::{
  CaptureScreenshot, CaptureScreenshotFormat, GetLayoutMetrics, PrintToPDF, ScreencastFrameAck, StartScreencast,
  StartScreencastFormat, StopScreencast, Viewport,
};
use ferridriver_types::protocol::name_of;

use super::*;

impl CdpPage {
  // ---- Screenshots ----

  /// `crPage.ts::setBackgroundColor`.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Emulation.setDefaultBackgroundColorOverride`, the target has closed,
  /// or the command outlives its time budget.
  pub async fn set_background_color(&self, color: Option<BackgroundColor>) -> Result<()> {
    self
      .send_typed(&SetDefaultBackgroundColorOverride {
        color: color.map(|c| Rgba {
          r: c.r.into(),
          g: c.g.into(),
          b: c.b.into(),
          a: Some(c.a),
        }),
      })
      .await?;
    Ok(())
  }

  /// `crPage.ts::takeScreenshot`.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.getLayoutMetrics`, `Runtime.evaluate`, `Page.captureScreenshot`
  /// or `Emulation.setTouchEmulationEnabled`, the target has closed, or the command outlives its time budget.
  /// Also fails when there is no rectangle to capture, the paint wait throws, or the answer carries no valid
  /// base64 image.
  pub async fn take_screenshot(&self, capture: ScreenshotCapture) -> Result<Vec<u8>> {
    let hidden = self.shared.extensions.hide_overlay().await;
    let result = self.take_screenshot_inner(capture).await;
    hidden.restore().await;
    result
  }

  async fn take_screenshot_inner(&self, capture: ScreenshotCapture) -> Result<Vec<u8>> {
    let metrics = self.send_typed(&GetLayoutMetrics {}).await?;
    let visual = &metrics.visual_viewport;
    let page_scale = if visual.scale > 0.0 { visual.scale } else { 1.0 };
    let document_rect = match (capture.document_rect, capture.viewport_rect) {
      (Some(rect), _) => rect,
      (None, Some(viewport)) => crate::options::ClipRect {
        x: visual.page_x + viewport.x,
        y: visual.page_y + viewport.y,
        width: (viewport.width / page_scale + 1e-3).floor(),
        height: (viewport.height / page_scale + 1e-3).floor(),
      },
      (None, None) => return Err(FerriError::backend("screenshot: no rect to capture")),
    };
    // A document rect is laid out content, so the current page scale
    // does not apply to it.
    let mut clip_scale = if capture.viewport_rect.is_some() {
      page_scale
    } else {
      1.0
    };
    if capture.scale == ScreenshotScale::Css {
      // The deviceScaleFactor override does not reach the layout
      // metrics, so an emulated one wins over the computed ratio.
      let overridden = self
        .last_metrics
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|metrics| metrics.device_scale_factor)
        .filter(|factor| *factor > 0.0);
      let computed = metrics.content_size.width / metrics.css_content_size.width;
      let computed = Some(computed).filter(|factor| factor.is_finite() && *factor > 0.0);
      clip_scale /= overridden.or(computed).unwrap_or(1.0);
    }
    let transcode_from_png = self.flavor.is_lightpanda() && capture.format != ImageFormat::Png;
    let format = match capture.format {
      ImageFormat::Jpeg if !transcode_from_png => CaptureScreenshotFormat::Jpeg,
      ImageFormat::Webp if !transcode_from_png => CaptureScreenshotFormat::Webp,
      _ => CaptureScreenshotFormat::Png,
    };
    let shot = CaptureScreenshot {
      format: Some(format),
      clip: Some(Viewport {
        x: document_rect.x,
        y: document_rect.y,
        width: document_rect.width,
        height: document_rect.height,
        scale: clip_scale,
      }),
      capture_beyond_viewport: Some(!capture.fits_viewport),
      quality: capture.quality.filter(|_| !transcode_from_png).map(Into::into),
      ..CaptureScreenshot::default()
    };
    // Capturing beyond the viewport resets touch emulation in Chromium
    // (crbug.com/558509412), so a page that had it gets it back.
    let had_touch = !capture.fits_viewport
      && self
        .evaluate("navigator.maxTouchPoints > 0")
        .await
        .ok()
        .flatten()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let bytes = screenshot::capture(&self.transport, self.session_id.as_deref(), &shot).await?;
    let bytes = if transcode_from_png && capture.format != ImageFormat::Png {
      crate::imaging::convert(&bytes, None, None, capture.format, capture.quality)?
    } else {
      bytes
    };
    if had_touch {
      self.send_typed(&settings::TOUCH).await?;
    }
    Ok(bytes)
  }

  // ---- Screencast (video recording) ----

  /// Start CDP screencast. Chrome will emit `Page.screencastFrame` events with JPEG data.
  ///
  /// Returns `(frame_rx, shutdown_tx)`. The caller drives shutdown by
  /// sending `()` on `shutdown_tx` — the listener drains any in-flight
  /// `screencastFrame` events that arrived between
  /// `Page.stopScreencast` and the shutdown signal, then drops the
  /// frame sender so the consumer's `recv()` returns `None`. This is
  /// deterministic: no `sleep` hack to "give frames time to arrive".
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.startScreencast`, the target has closed, or the command
  /// outlives its time budget.
  pub async fn start_screencast(
    &self,
    quality: u8,
    max_width: u32,
    max_height: u32,
  ) -> Result<crate::backend::screencast::RawScreencast> {
    // Subscribe to the event stream BEFORE firing `Page.startScreencast`
    // so the very first `Page.screencastFrame` event isn't lost in the
    // gap between the command being sent and the listener subscribing.
    // For short recordings (fast goto+close) that single missed frame
    // is the difference between ffmpeg producing a valid file and
    // exiting with "Output file does not contain any stream".
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    Self::spawn_screencast_listener(Arc::clone(&self.transport), self.session_id.clone(), tx, shutdown_rx);

    self
      .send_typed(&StartScreencast {
        format: Some(StartScreencastFormat::Jpeg),
        quality: Some(quality.into()),
        max_width: Some(max_width.into()),
        max_height: Some(max_height.into()),
        every_nth_frame: Some(1),
        ..StartScreencast::default()
      })
      .await
      .map_err(|e| map_cdp_unsupported(e, "screencast / video recording is not supported by this browser"))?;

    Ok((rx, shutdown_tx))
  }

  /// Stop CDP screencast.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.stopScreencast`, the target has closed, or the command outlives
  /// its time budget.
  pub async fn stop_screencast(&self) -> Result<()> {
    self.send_typed(&StopScreencast {}).await?;
    Ok(())
  }

  /// Background task: listens for `Page.screencastFrame` events, decodes JPEG, acks, forwards.
  ///
  /// Passes raw JPEG frames to the channel. Frame interpolation (gap-filling) is handled
  /// by the video recorder layer, not here. ACK is sent immediately and non-blocking
  /// (matching Playwright's approach) so Chrome sends the next frame ASAP.
  ///
  /// `shutdown_rx` provides cooperative teardown. The select loop is
  /// `biased` so any event already buffered in the broadcast channel
  /// is processed before the shutdown signal is observed — that's
  /// what keeps short recordings from losing the trailing frames
  /// Chrome emitted just before `Page.stopScreencast` landed.
  fn spawn_screencast_listener(
    transport: Arc<CdpTransport>,
    session_id: Option<Arc<str>>,
    frame_tx: tokio::sync::mpsc::UnboundedSender<crate::backend::screencast::RawScreencastFrame>,
    shutdown_rx: tokio::sync::oneshot::Receiver<()>,
  ) {
    // Subscribed here, not in the task: frames sent before the task is
    // first polled would otherwise have no receiver.
    let mut rx = transport.subscribe_event_method("Page.screencastFrame");
    tokio::spawn(async move {
      let mut shutdown_rx = shutdown_rx;
      loop {
        let event = tokio::select! {
          biased;
          ev = rx.recv() => match ev {
            Ok(ev) => ev,
            // Screencast frames arrive fast enough to lap the
            // subscription; the lapped frames are lost but exiting
            // here would silently end the whole recording.
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
          },
          _ = &mut shutdown_rx => {
            // Drain any events already buffered in the broadcast
            // subscription -- those are the frames Chrome shipped
            // before `Page.stopScreencast` returned. Once the
            // subscription is empty, drop `frame_tx` so the consumer
            // sees end-of-stream.
            loop {
              match rx.try_recv() {
                Ok(ev) => Self::process_screencast_event(&ev, session_id.as_ref(), &transport, &frame_tx),
                // Lagged only reports the overwritten frames — newer
                // ones are still buffered behind it, keep draining.
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {},
                Err(_) => break,
              }
            }
            break;
          },
        };
        Self::process_screencast_event(&event, session_id.as_ref(), &transport, &frame_tx);
      }
    });
  }

  fn process_screencast_event(
    message: &CdpMessage,
    session_id: Option<&Arc<str>>,
    transport: &Arc<CdpTransport>,
    frame_tx: &tokio::sync::mpsc::UnboundedSender<crate::backend::screencast::RawScreencastFrame>,
  ) {
    if session_id.is_some() && message.session() != session_id.map(|session| &**session) {
      return;
    }
    let Some(CdpEvent::PageScreencastFrame(event)) = message.event() else {
      return;
    };
    let metadata = &event.metadata;
    let timestamp = metadata.timestamp.unwrap_or_else(|| {
      std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
    });
    let pixels = |size: f64| {
      let size = f64_to_u64_saturating(size.round());
      u32::try_from(size).ok().filter(|size| *size > 0)
    };
    if let Ok(data) = base64::engine::general_purpose::STANDARD.decode(&event.data) {
      let _ = frame_tx.send(crate::backend::screencast::RawScreencastFrame {
        data,
        timestamp,
        device_width: pixels(metadata.device_width),
        device_height: pixels(metadata.device_height),
      });
    }
    let ack = ScreencastFrameAck {
      session_id: event.session_id,
    };
    let transport = Arc::clone(transport);
    let session = session_id.cloned();
    tokio::spawn(async move {
      let _ = transport.send(session.as_deref(), &ack).await;
    });
  }

  // ---- PDF ----

  /// Generate a PDF of the current page using CDP `Page.printToPDF`.
  ///
  /// Param mapping mirrors
  /// `/tmp/playwright/packages/playwright-core/src/server/chromium/crPdf.ts::CRPDF.generate`
  /// 1:1. When `format` is set, its canonical inch dimensions override
  /// `width`/`height`. Otherwise `width`/`height` (if present) are converted
  /// to inches via [`crate::options::PdfSize::to_inches`]. Margins default
  /// to `0` per side and are converted the same way. Every optional field
  /// falls back to Playwright's default when `None`.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.printToPDF`, the target has closed, or the command outlives its
  /// time budget. Returns [`FerriError::InvalidArgument`] for an unknown paper `format`, and an error when
  /// the answer carries no data or the data is not valid base64.
  pub async fn pdf(&self, opts: crate::options::PdfOptions) -> Result<Vec<u8>> {
    let mut paper_width = 8.5_f64;
    let mut paper_height = 11.0_f64;
    if let Some(ref format) = opts.format {
      if let Some((w, h)) = crate::options::pdf_paper_format_size(format) {
        paper_width = w;
        paper_height = h;
      } else {
        return Err(FerriError::invalid_argument(
          "format",
          format!("unknown paper format: {format}"),
        ));
      }
    } else {
      if let Some(ref w) = opts.width {
        paper_width = w.to_inches();
      }
      if let Some(ref h) = opts.height {
        paper_height = h.to_inches();
      }
    }

    let margin = opts.margin.unwrap_or_default();
    let margin_top = margin.top.as_ref().map_or(0.0, crate::options::PdfSize::to_inches);
    let margin_right = margin.right.as_ref().map_or(0.0, crate::options::PdfSize::to_inches);
    let margin_bottom = margin.bottom.as_ref().map_or(0.0, crate::options::PdfSize::to_inches);
    let margin_left = margin.left.as_ref().map_or(0.0, crate::options::PdfSize::to_inches);

    let header_template = opts.header_template.unwrap_or_default();
    let footer_template = opts.footer_template.unwrap_or_default();
    let page_ranges = opts.page_ranges.unwrap_or_default();
    let result = self
      .send_typed(&PrintToPDF {
        landscape: Some(opts.landscape.unwrap_or(false)),
        display_header_footer: Some(opts.display_header_footer.unwrap_or(false)),
        header_template: Some(&header_template),
        footer_template: Some(&footer_template),
        print_background: Some(opts.print_background.unwrap_or(false)),
        scale: Some(opts.scale.unwrap_or(1.0)),
        paper_width: Some(paper_width),
        paper_height: Some(paper_height),
        margin_top: Some(margin_top),
        margin_bottom: Some(margin_bottom),
        margin_left: Some(margin_left),
        margin_right: Some(margin_right),
        page_ranges: Some(&page_ranges),
        prefer_css_page_size: Some(opts.prefer_css_page_size.unwrap_or(false)),
        generate_tagged_pdf: Some(opts.tagged.unwrap_or(false)),
        generate_document_outline: Some(opts.outline.unwrap_or(false)),
        transfer_mode: None,
      })
      .await?;
    base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &result.data)
      .map_err(|e| FerriError::Backend(format!("Decode PDF: {e}")))
  }

  // ---- File upload ----

  // ---- Accessibility ----

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Accessibility.getFullAXTree`, the target has closed, or the command
  /// outlives its time budget. Also fails when it returns no nodes.
  pub async fn accessibility_tree(&self) -> Result<Vec<AxNodeData>> {
    self.accessibility_tree_with_depth(-1).await
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Accessibility.getFullAXTree`, the target has closed, or the command
  /// outlives its time budget. Also fails when it returns no nodes.
  pub async fn accessibility_tree_with_depth(&self, depth: i32) -> Result<Vec<AxNodeData>> {
    let result = self
      .send_typed(&GetFullAXTree {
        depth: Some(i64::from(depth)),
        frame_id: None,
      })
      .await?;

    let nodes: Vec<AxNodeData> = result
      .nodes
      .into_iter()
      .map(|node| {
        let ax_str = |v: Option<AXValue>| -> Option<String> {
          v.and_then(|av| av.value)
            .and_then(|val| val.as_str().map(std::string::ToString::to_string))
        };
        let properties = node
          .properties
          .unwrap_or_default()
          .into_iter()
          .filter(|p| p.name != AXPropertyName::Unknown)
          .map(|p| AxProperty {
            name: name_of(p.name).to_lowercase(),
            value: p.value.value,
          })
          .collect();

        AxNodeData {
          node_id: node.node_id,
          parent_id: node.parent_id,
          backend_dom_node_id: node.backend_dom_node_id,
          ignored: node.ignored,
          role: ax_str(node.role),
          name: ax_str(node.name),
          description: ax_str(node.description),
          properties,
        }
      })
      .collect();

    if let Some(overlay) = self.shared.extensions.overlay() {
      return Ok(filter_hidden_ax_nodes(nodes, &overlay.host_nodes()));
    }

    Ok(nodes)
  }
}

/// Unconditionally strip every `AXNode` whose `backend_dom_node_id` is in
/// `hidden_backend_ids` AND all of its descendants (via `parent_id` edges).
fn filter_hidden_ax_nodes(nodes: Vec<AxNodeData>, hidden_backend_ids: &rustc_hash::FxHashSet<i64>) -> Vec<AxNodeData> {
  if hidden_backend_ids.is_empty() || nodes.is_empty() {
    return nodes;
  }

  let mut children_by_parent: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
  let mut excluded: rustc_hash::FxHashSet<&str> = rustc_hash::FxHashSet::default();
  let mut queue: Vec<&str> = Vec::new();

  for node in &nodes {
    if let Some(ref parent) = node.parent_id {
      children_by_parent
        .entry(parent.as_str())
        .or_default()
        .push(node.node_id.as_str());
    }
    if node
      .backend_dom_node_id
      .is_some_and(|bid| hidden_backend_ids.contains(&bid))
      && excluded.insert(node.node_id.as_str())
    {
      queue.push(node.node_id.as_str());
    }
  }

  if queue.is_empty() {
    return nodes;
  }

  while let Some(current) = queue.pop() {
    if let Some(children) = children_by_parent.get(current) {
      for &child in children {
        if excluded.insert(child) {
          queue.push(child);
        }
      }
    }
  }

  let excluded_owned: rustc_hash::FxHashSet<String> = excluded.into_iter().map(str::to_owned).collect();
  nodes
    .into_iter()
    .filter(|node| !excluded_owned.contains(&node.node_id))
    .collect()
}

#[cfg(test)]
mod ax_filter_tests {
  use super::*;

  fn ax(id: &str, parent: Option<&str>, backend: Option<i64>, role: &str) -> AxNodeData {
    AxNodeData {
      node_id: id.to_string(),
      parent_id: parent.map(str::to_string),
      backend_dom_node_id: backend,
      ignored: false,
      role: Some(role.to_string()),
      name: None,
      description: None,
      properties: Vec::new(),
    }
  }

  #[test]
  fn strips_hidden_hud_host_and_all_descendants_including_focused_textbox() {
    let nodes = vec![
      ax("root", None, Some(1), "RootWebArea"),
      ax("page_btn", Some("root"), Some(2), "button"),
      // Deliberately place grandchild before child to prove order independence.
      ax("hud_textarea", Some("hud_popover"), Some(99), "textbox"),
      ax("hud_host", Some("root"), Some(42), "generic"),
      ax("hud_popover", Some("hud_host"), Some(43), "dialog"),
      ax("page_link", Some("root"), Some(3), "link"),
    ];
    let mut hidden = rustc_hash::FxHashSet::default();
    hidden.insert(42);

    let filtered = filter_hidden_ax_nodes(nodes, &hidden);
    let ids: Vec<&str> = filtered.iter().map(|n| n.node_id.as_str()).collect();
    assert_eq!(ids, vec!["root", "page_btn", "page_link"]);
  }
}
