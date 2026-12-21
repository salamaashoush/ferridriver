//! `CdpPage` screenshots, screencast, PDF export, and accessibility tree.

use super::*;

fn transcode_png(png: &[u8], format: ImageFormat, quality: Option<u8>) -> Result<Vec<u8>> {
  match format {
    ImageFormat::Png => Ok(png.to_vec()),
    ImageFormat::Jpeg => {
      let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map_err(|e| FerriError::backend(format!("screenshot png decode: {e}")))?
        .to_rgb8();
      let mut out = Vec::new();
      image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.unwrap_or(80))
        .encode_image(&image)
        .map_err(|e| FerriError::backend(format!("screenshot jpeg encode: {e}")))?;
      Ok(out)
    },
    ImageFormat::Webp => crate::backend::encode_webp_from_png(png, quality),
  }
}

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
      .send_typed(&ferridriver_cdp_proto::emulation::SetDefaultBackgroundColorOverride {
        color: color.map(|c| ferridriver_cdp_proto::emulation::Rgba {
          r: c.r,
          g: c.g,
          b: c.b,
          a: c.a,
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
    let hid_annotate = self.hide_annotate_hud_for_capture().await;
    let result = self.take_screenshot_inner(capture).await;
    if hid_annotate {
      self.restore_annotate_hud_after_capture().await;
    }
    result
  }

  async fn take_screenshot_inner(&self, capture: ScreenshotCapture) -> Result<Vec<u8>> {
    let metrics = self.cmd("Page.getLayoutMetrics", super::super::empty_params()).await?;
    let metric = |object: &str, key: &str| {
      metrics
        .get(object)
        .and_then(|v| v.get(key))
        .and_then(serde_json::Value::as_f64)
    };
    let page_scale = metric("visualViewport", "scale").unwrap_or(1.0);
    let document_rect = match (capture.document_rect, capture.viewport_rect) {
      (Some(rect), _) => rect,
      (None, Some(viewport)) => crate::options::ClipRect {
        x: metric("visualViewport", "pageX").unwrap_or(0.0) + viewport.x,
        y: metric("visualViewport", "pageY").unwrap_or(0.0) + viewport.y,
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
        .last_metrics_params
        .lock()
        .ok()
        .and_then(|p| {
          p.as_ref()
            .and_then(|p| p.get("deviceScaleFactor"))
            .and_then(serde_json::Value::as_f64)
        })
        .filter(|dsf| *dsf > 0.0);
      let computed = match (metric("contentSize", "width"), metric("cssContentSize", "width")) {
        (Some(device), Some(css)) if css > 0.0 => Some(device / css),
        _ => None,
      };
      clip_scale /= overridden.or(computed).filter(|dsf| *dsf > 0.0).unwrap_or(1.0);
    }
    let transcode_from_png = self.flavor.is_lightpanda() && capture.format != ImageFormat::Png;
    let wire_format = if transcode_from_png {
      "png"
    } else {
      match capture.format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpeg",
        ImageFormat::Webp => "webp",
      }
    };
    let mut params = serde_json::json!({
      "format": wire_format,
      "clip": {
        "x": document_rect.x,
        "y": document_rect.y,
        "width": document_rect.width,
        "height": document_rect.height,
        "scale": clip_scale,
      },
      "captureBeyondViewport": !capture.fits_viewport,
    });
    if !transcode_from_png && let Some(quality) = capture.quality {
      params["quality"] = serde_json::json!(quality);
    }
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
    let bytes = screenshot::capture(&self.transport, self.session_id.as_deref(), params).await?;
    let bytes = if transcode_from_png {
      transcode_png(&bytes, capture.format, capture.quality)?
    } else {
      bytes
    };
    if had_touch {
      self
        .send_typed(&ferridriver_cdp_proto::emulation::SetTouchEmulationEnabled {
          enabled: true,
          max_touch_points: Some(5),
        })
        .await?;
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
      .send_typed(&ferridriver_cdp_proto::page::StartScreencast {
        format: Some("jpeg"),
        quality: Some(quality),
        max_width: Some(max_width),
        max_height: Some(max_height),
        every_nth_frame: Some(1),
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
    self.send_typed(&ferridriver_cdp_proto::page::StopScreencast {}).await?;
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
    event: &serde_json::Value,
    session_id: Option<&Arc<str>>,
    transport: &Arc<CdpTransport>,
    frame_tx: &tokio::sync::mpsc::UnboundedSender<crate::backend::screencast::RawScreencastFrame>,
  ) {
    if let Some(expected_sid) = session_id {
      let event_sid = event.get("sessionId").and_then(|v| v.as_str());
      if event_sid != Some(&**expected_sid) {
        return;
      }
    }
    if event.get("method").and_then(|m| m.as_str()) != Some("Page.screencastFrame") {
      return;
    }
    let Some(params) = event.get("params") else { return };
    let metadata = params.get("metadata");
    let timestamp = metadata
      .and_then(|m| m.get("timestamp"))
      .and_then(serde_json::Value::as_f64)
      .unwrap_or_else(|| {
        std::time::SystemTime::now()
          .duration_since(std::time::UNIX_EPOCH)
          .unwrap_or_default()
          .as_secs_f64()
      });
    let parse_dim = |key: &str| -> Option<u32> {
      let val = metadata?.get(key)?;
      val.as_u64().and_then(|n| u32::try_from(n).ok()).or_else(|| {
        val
          .as_f64()
          .filter(|v| v.is_finite() && *v > 0.0)
          .and_then(|v| format!("{:.0}", v.round()).parse::<u32>().ok())
      })
    };
    let device_width = parse_dim("deviceWidth");
    let device_height = parse_dim("deviceHeight");
    if let Some(data_str) = params.get("data").and_then(|v| v.as_str())
      && let Ok(jpeg_bytes) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data_str)
    {
      let _ = frame_tx.send(crate::backend::screencast::RawScreencastFrame {
        data: jpeg_bytes,
        timestamp,
        device_width,
        device_height,
      });
    }
    let ack_id = params.get("sessionId").and_then(serde_json::Value::as_i64).unwrap_or(0);
    let t = Arc::clone(transport);
    let sid = session_id.cloned();
    tokio::spawn(async move {
      let _ = t
        .send(
          sid.as_deref(),
          &ferridriver_cdp_proto::page::ScreencastFrameAck { session_id: ack_id },
        )
        .await;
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
      .send_typed(&ferridriver_cdp_proto::page::PrintToPdf {
        landscape: opts.landscape.unwrap_or(false),
        display_header_footer: opts.display_header_footer.unwrap_or(false),
        header_template: &header_template,
        footer_template: &footer_template,
        print_background: opts.print_background.unwrap_or(false),
        scale: opts.scale.unwrap_or(1.0),
        paper_width,
        paper_height,
        margin_top,
        margin_bottom,
        margin_left,
        margin_right,
        page_ranges: &page_ranges,
        prefer_css_page_size: opts.prefer_css_page_size.unwrap_or(false),
        generate_tagged_pdf: opts.tagged.unwrap_or(false),
        generate_document_outline: opts.outline.unwrap_or(false),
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
      .send_typed(&ferridriver_cdp_proto::accessibility::GetFullAxTree {
        depth: Some(i64::from(depth)),
        frame_id: None,
      })
      .await?;

    let nodes: Vec<AxNodeData> = result
      .nodes
      .into_iter()
      .map(|node| {
        let ax_str = |v: Option<ferridriver_cdp_proto::accessibility::AxValue>| -> Option<String> {
          v.and_then(|av| av.value)
            .and_then(|val| val.as_str().map(std::string::ToString::to_string))
        };
        let properties = node
          .properties
          .unwrap_or_default()
          .into_iter()
          .map(|p| AxProperty {
            name: p.name.to_lowercase(),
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

    let hidden_ids = {
      let guard = self
        .annotate_hidden_backend_ids
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      if guard.is_empty() { None } else { Some(guard.clone()) }
    };
    if let Some(hidden) = hidden_ids {
      return Ok(filter_hidden_ax_nodes(nodes, &hidden));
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
