//! `CdpPage` navigation, lifecycle waits, and history traversal.

use ferridriver_cdp_proto::heap_profiler::CollectGarbage;
use ferridriver_cdp_proto::page::{
  BringToFront, CaptureScreenshot, CaptureScreenshotFormat, GetNavigationHistory, Navigate, NavigateToHistoryEntry,
  ReferrerPolicy, Reload, Viewport,
};

use super::*;
use crate::backend::NavLifecycle;
use crate::backend::navigation::{Mark, within};

impl CdpPage {
  // ---- Navigation ----

  /// The navigation timeout guards the WHOLE navigation, `Page.navigate`
  /// included.
  ///
  /// Playwright runs `Frame.goto` inside one progress controller whose
  /// deadline covers the protocol call as well as the lifecycle wait
  /// (`server/frames.ts::goto`). Timing only the lifecycle wait, as this
  /// did, means a server that never answers the navigation request
  /// leaves `page.goto` blocked past its own timeout — the request has
  /// not committed a document yet, so the lifecycle wait has not
  /// started.
  ///
  /// # Errors
  ///
  /// Returns a timeout error when the navigation does not reach `lifecycle` within `timeout_ms` (0 waits
  /// without limit), and an error if `Page.navigate` fails or reports a navigation error.
  pub async fn goto(
    &self,
    url: &str,
    lifecycle: NavLifecycle,
    timeout_ms: u64,
    referer: Option<&str>,
  ) -> Result<Option<Response>> {
    let goto = async {
      let since = self.navigations.mark();
      let answer = self
        .send_typed(&Navigate {
          url,
          referrer: referer,
          // The caller named it, so no policy may shorten or drop it.
          referrer_policy: referer.map(|_| ReferrerPolicy::UnsafeUrl),
          ..Navigate::default()
        })
        .await?;
      if let Some(error) = answer.error_text.filter(|error| !error.is_empty()) {
        if let Some(loader) = answer.loader_id {
          // Its error page may commit only after whoever comes next has set out.
          self.navigations.failed(&loader, &error);
        }
        return Err(FerriError::Backend(format!("Navigation failed: {error}")));
      }
      // Whoever asks for the main frame next is saved a `Page.getFrameTree`.
      if !answer.frame_id.is_empty() {
        let _ = self.main_frame_id.set(answer.frame_id);
      }
      // A loader comes only with a new document. A jump to a fragment has
      // none, and its event can trail the answer, the address with it.
      let moved = match answer.loader_id.filter(|loader| !loader.is_empty()) {
        Some(loader) => self.navigations.reached(&loader, url, since, lifecycle).await?,
        None => self.navigations.moved(since, NavLifecycle::Commit).await?,
      };
      // No request is made for an `about:` document, so nothing is gained by
      // waiting for the reader of the requests to have passed it.
      if url.starts_with("about:") {
        return Ok(None);
      }
      Ok(self.navigations.response(moved).await)
    };
    within(timeout_ms, format!("navigating to {url}"), goto).await
  }

  /// Where the page's navigations are before an input action.
  #[must_use]
  pub(crate) fn nav_snapshot(&self) -> Mark {
    self.navigations.mark()
  }

  /// Playwright `waitForSignalsCreatedBy`: if the just-completed action
  /// started a navigation since `since`, wait for the next commit, a reload's
  /// too. One that never commits (cancelled, or a child frame's) costs at most
  /// `timeout_ms`, and an action that started none costs nothing.
  pub(crate) async fn settle_navigation(&self, since: Mark, timeout_ms: u64) {
    if self.navigations.started_since(since) {
      let committed = self.navigations.committed_since(since);
      let _ = tokio::time::timeout_at(crate::backend::deadline_for(timeout_ms), committed).await;
    }
  }

  /// Force a GC pass in the page's JS engine. Mirrors Playwright's
  /// `crPage.requestGC` (`HeapProfiler.collectGarbage`).
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `HeapProfiler.collectGarbage`, the target has closed, or the command
  /// outlives its time budget.
  pub async fn request_gc(&self) -> Result<()> {
    self
      .send_typed(&CollectGarbage {})
      .await
      .map_err(|e| map_cdp_unsupported(e, "requestGC needs Chromium"))?;
    Ok(())
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.bringToFront`, the target has closed, or the command outlives
  /// its time budget.
  pub async fn bring_to_front(&self) -> Result<()> {
    self.send_typed(&BringToFront {}).await?;
    // The tab that was in front may have sized the window they share for a viewport of its own.
    let own = self
      .last_metrics
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .as_ref()
      .map(|metrics| (metrics.width, metrics.height));
    if let Some((width, height)) = own.filter(|_| self.headful) {
      let viewport = crate::options::ViewportConfig {
        width,
        height,
        ..Default::default()
      };
      self.fit_window(&viewport).await;
    }
    Ok(())
  }

  /// Bring the page to the front of a browser that draws only the tab
  /// in front, and return once it is drawn there. A tab asked to the
  /// front while another is still opening is overtaken by it, and
  /// nothing says so: its animation frames keep firing either way. A
  /// capture is what only the tab in front answers, so one pixel of one
  /// is the evidence, and the request is made again until it arrives.
  /// When it never does, the caller's capture reports its own timeout.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.bringToFront` or `Page.captureScreenshot`, the target has
  /// closed, or the command outlives its time budget.
  pub async fn bring_to_front_drawn(&self) -> Result<()> {
    let pixel = CaptureScreenshot {
      format: Some(CaptureScreenshotFormat::Png),
      clip: Some(Viewport {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
        scale: 1.0,
      }),
      ..Default::default()
    };
    for _ in 0..FRONT_TAB_ATTEMPTS {
      self.send_typed(&BringToFront {}).await?;
      let drawn = self.send_typed(&pixel);
      if let Ok(answer) = tokio::time::timeout(FRONT_TAB_DRAWN, drawn).await {
        return answer.map(|_| ());
      }
    }
    Ok(())
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.reload`, a timeout error when the new document does not reach
  /// `lifecycle` within `timeout_ms`, and [`FerriError::TargetClosed`] if the target crashes before it does.
  pub async fn reload(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    within(timeout_ms, "reloading".into(), async {
      let since = self.navigations.mark();
      self.send_typed(&Reload::default()).await?;
      let moved = self.navigations.replaced(since, lifecycle).await?;
      Ok(self.navigations.response(moved).await)
    })
    .await
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.getNavigationHistory` or `Page.navigateToHistoryEntry`, the
  /// target has closed, or the command outlives its time budget. Also returns [`FerriError::TargetClosed`] if
  /// the target crashes before the entry commits.
  pub async fn go_back(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    self.history_go(-1, lifecycle, timeout_ms).await
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.getNavigationHistory` or `Page.navigateToHistoryEntry`, the
  /// target has closed, or the command outlives its time budget. Also returns [`FerriError::TargetClosed`] if
  /// the target crashes before the entry commits.
  pub async fn go_forward(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    self.history_go(1, lifecycle, timeout_ms).await
  }

  async fn history_go(&self, delta: i32, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    let hist = self.send_typed(&GetNavigationHistory {}).await?;
    let current = i32::try_from(hist.current_index).unwrap_or(i32::MAX);
    let target = current + delta;
    let Ok(target_usize) = usize::try_from(target) else {
      return Ok(None);
    };
    let Some(entry) = hist.entries.get(target_usize) else {
      return Ok(None);
    };
    let entry_id = entry.id;
    within(timeout_ms, "moving through the history".into(), async {
      let since = self.navigations.mark();
      self.send_typed(&NavigateToHistoryEntry { entry_id }).await?;
      let moved = self.navigations.moved(since, lifecycle).await?;
      Ok(self.navigations.response(moved).await)
    })
    .await
  }

  /// Backend-level synchronous accessor for the cached top-level
  /// `frameId`. Populated by `CdpPage::goto` from the
  /// `Page.navigate` response (see `nav_result.frameId`) and by the
  /// lazy `set_content` path.
  #[must_use]
  pub fn peek_main_frame_id(&self) -> Option<String> {
    self.main_frame_id.get().cloned()
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Runtime.evaluate`, the target has closed, or the command outlives
  /// its time budget.
  pub async fn url(&self) -> Result<Option<String>> {
    let told = self.evaluate("location.href").await?;
    Ok(match told {
      Some(serde_json::Value::String(told)) => Some(told),
      _ => None,
    })
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Runtime.evaluate`, the target has closed, or the command outlives
  /// its time budget.
  pub async fn title(&self) -> Result<Option<String>> {
    let told = self.evaluate("document.title").await?;
    Ok(match told {
      Some(serde_json::Value::String(told)) => Some(told),
      _ => None,
    })
  }
}
