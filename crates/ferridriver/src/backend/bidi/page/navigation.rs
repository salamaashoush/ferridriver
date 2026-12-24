//! `BidiPage` frames and navigation.

use crate::backend::refusal::no_history_entry;
use ferridriver_bidi_proto::browsing_context::{
  Activate, ContextLocator, ContextLocatorValue, GetTree, LocateNodes, Locator, Navigate, NavigateResult,
  ReadinessState, Reload, TraverseHistory,
};
use ferridriver_bidi_proto::network::{Header, SetExtraHeaders};
use ferridriver_bidi_proto::script::{CallFunction, Evaluate, LocalValue, ResultOwnership, Target};

use crate::backend::navigation::{Mark, Moved, Navigations, within};

use super::{BidiPage, FerriError, FrameInfo, NavLifecycle, Response, Result, collect_frames};

impl BidiPage {
  pub(crate) fn navigations(&self) -> &Navigations {
    &self.navigations
  }

  // ── Frames ──────────────────────────────────────────────────────────────

  /// # Errors
  ///
  /// Returns an error when `browsingContext.getTree` fails or its response has no `contexts` array.
  /// A child frame whose name lookup fails keeps an empty name instead.
  pub async fn get_frame_tree(&self) -> Result<Vec<FrameInfo>> {
    let tree = self
      .send(&GetTree {
        root: Some(&self.context_id),
        ..Default::default()
      })
      .await?;
    let mut frames = Vec::new();
    for context in tree.contexts {
      collect_frames(context, None, &mut frames);
    }

    // BiDi doesn't include frame names in the context tree.
    // Resolve names in parallel by evaluating `window.name` in each child frame.
    let child_indices: Vec<usize> = frames
      .iter()
      .enumerate()
      .filter(|(_, f)| f.parent_frame_id.is_some() && f.name.is_empty())
      .map(|(i, _)| i)
      .collect();
    if !child_indices.is_empty() {
      let futs: Vec<_> = child_indices
        .iter()
        .map(|&i| self.evaluate_in("window.name", &frames[i].frame_id))
        .collect();
      let results = futures::future::join_all(futs).await;
      for (idx, result) in child_indices.into_iter().zip(results) {
        if let Ok(Some(val)) = result
          && let Some(name) = val.as_str()
        {
          frames[idx].name = name.to_string();
        }
      }
    }
    Ok(frames)
  }

  /// # Errors
  ///
  /// Returns an error when the `script.evaluate` command fails or its result cannot be parsed, and
  /// `FerriError::Evaluation` when the expression throws. For a child frame it also fails when
  /// injecting the selector engine fails or the operation's deadline passes while waiting for the
  /// frame to load.
  pub async fn evaluate_in_frame(&self, expression: &str, frame_id: &str) -> Result<Option<serde_json::Value>> {
    // In BiDi, frames ARE browsing contexts. A frame-scoped eval
    // (selector engine queries) needs `window.__fd` in that child
    // context — inject on demand after the child is parseable
    // (Residual 2). Skip for the main context (already injected by the
    // caller's `ensure_engine_injected`).
    if frame_id != &*self.context_id {
      self.wait_context_ready(frame_id).await?;
      self.ensure_engine_injected_in(frame_id).await?;
    }
    self.evaluate_in(expression, frame_id).await
  }

  /// Mark a child frame's owner `<iframe>` element with the child's
  /// frame id via the trace snapshot streamer (mirrors
  /// `bidiPage.ts::getFrameElement`: `browsingContext.locateNodes` with
  /// a context locator in the parent, then `script.callFunction` in the
  /// parent realm with the element as argument).
  ///
  /// # Errors
  ///
  /// Returns an error when `browsingContext.locateNodes` fails or finds no element for the child
  /// frame or `script.callFunction` fails, and `FerriError::Evaluation` when the marking script
  /// throws.
  pub async fn mark_snapshot_iframe(
    &self,
    child_frame_id: &str,
    parent_frame_id: &str,
    streamer_global: &str,
  ) -> Result<()> {
    let located = self
      .send(&LocateNodes {
        context: parent_frame_id,
        locator: Locator::Context(ContextLocator {
          value: ContextLocatorValue {
            context: child_frame_id.to_owned(),
          },
        }),
        ..Default::default()
      })
      .await?;
    let owner = located.nodes.into_iter().next().and_then(|node| node.shared_id);
    let owner = owner.ok_or_else(|| FerriError::protocol("browsingContext.locateNodes", "no node for child frame"))?;
    let declaration =
      format!("(el, frameId) => {{ const s = window[{streamer_global:?}]; if (s) s.markIframe(el, frameId); }}");
    self
      .session
      .run(CallFunction {
        function_declaration: &declaration,
        target: Target::context(parent_frame_id),
        arguments: Some(&[LocalValue::node(owner), child_frame_id.into()]),
        result_ownership: Some(ResultOwnership::None),
        ..Default::default()
      })
      .await
      .map(|_| ())
  }

  // ── Navigation ──────────────────────────────────────────────────────────

  /// # Errors
  ///
  /// Returns an error when `browsingContext.navigate` fails, and a timeout error when the
  /// navigation or the wait for its response outlasts `timeout_ms`. Failures of the
  /// `network.setExtraHeaders` calls that carry `referer` are ignored.
  pub async fn goto(
    &self,
    url: &str,
    lifecycle: NavLifecycle,
    timeout_ms: u64,
    referer: Option<&str>,
  ) -> Result<Option<Response>> {
    self.injected_script.reset();
    self.clear_handle_realms();
    let since = self.navigations.mark();

    // WebDriver BiDi `browsingContext.navigate` has no `referrer` param —
    // Playwright's own BiDi backend drops it too
    // (`packages/playwright-core/src/server/bidi/bidiPage.ts::navigateFrame`
    // takes a `referrer` arg and never uses it). The honest BiDi analogue
    // is `network.setExtraHeaders` which we set for the duration of this
    // navigation and reset afterwards so it doesn't leak into subsequent
    // requests on the same context.
    if let Some(referer) = referer {
      let mut headers = self.known_extra_headers().clone();
      headers.retain(|header| !header.name.eq_ignore_ascii_case("referer"));
      headers.push(Header::new("Referer", referer));
      let _ = self.send_extra_headers(&headers).await;
    }

    let response = within(timeout_ms, format!("navigating to {url}"), async {
      let answer = self
        .send(&Navigate {
          context: &self.context_id,
          url,
          wait: Some(ReadinessState::None),
        })
        .await
        .map_err(|error| match error {
          FerriError::Protocol { message, .. } => FerriError::navigation(url, message),
          error => error,
        })?;
      let moved = self.arrived(answer, since, lifecycle).await?;
      Ok(self.navigations.response(moved).await)
    })
    .await;
    if referer.is_some() {
      let headers = self.known_extra_headers().clone();
      let _ = self.send_extra_headers(&headers).await;
    }
    response
  }

  /// Wait for what `browsingContext.navigate` or `reload` has started. The
  /// command itself could wait, but for that one document: a page that goes
  /// elsewhere by itself would be answered for before it has got there.
  async fn arrived(&self, answer: NavigateResult, since: Mark, lifecycle: NavLifecycle) -> Result<Moved> {
    match answer.navigation {
      Some(navigation) => {
        self
          .navigations
          .reached(&navigation, &answer.url, since, lifecycle)
          .await
      },
      None => self.navigations.moved(since, lifecycle).await,
    }
  }

  pub(super) fn known_extra_headers(&self) -> std::sync::MutexGuard<'_, Vec<Header>> {
    self
      .extra_headers
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  /// Have every request of the page carry `headers`, and no others of ours.
  pub(super) async fn send_extra_headers(&self, headers: &[Header]) -> Result<()> {
    self
      .send(&SetExtraHeaders {
        headers,
        contexts: Some(&[&self.context_id]),
        ..Default::default()
      })
      .await
      .map(|_| ())
  }

  /// Force a GC pass in the page's JS engine. Mirrors Playwright's
  /// `bidiPage.requestGC`: evaluate `TestUtils.gc()` and surface an
  /// exception result (Firefox builds without `TestUtils`) as
  /// `Unsupported` — Playwright's `BiDi` backend throws the same way.
  ///
  /// # Errors
  ///
  /// Returns an error when the `script.evaluate` command fails, and `FerriError::Unsupported` when
  /// `TestUtils.gc()` throws because the Firefox build has no `TestUtils`.
  pub async fn request_gc(&self) -> Result<()> {
    let collected = self
      .session
      .run(Evaluate {
        expression: "TestUtils.gc()",
        target: Target::context(&*self.context_id),
        await_promise: true,
        ..Default::default()
      })
      .await;
    match collected {
      Err(FerriError::Evaluation(_)) => Err(FerriError::unsupported(
        "requestGC: TestUtils.gc() is unavailable in this Firefox build over WebDriver BiDi",
      )),
      collected => collected.map(|_| ()),
    }
  }

  /// # Errors
  ///
  /// Returns an error when the `browsingContext.activate` command fails.
  pub async fn bring_to_front(&self) -> Result<()> {
    self
      .send(&Activate {
        context: &self.context_id,
      })
      .await?;
    Ok(())
  }

  /// # Errors
  ///
  /// Returns an error when the `browsingContext.reload` command fails, and a timeout error when the
  /// reload or the wait for its response outlasts `timeout_ms`.
  pub async fn reload(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    self.injected_script.reset();
    self.clear_handle_realms();
    let since = self.navigations.mark();
    within(timeout_ms, "reloading".into(), async {
      let answer = self
        .send(&Reload {
          context: &self.context_id,
          ignore_cache: None,
          wait: Some(ReadinessState::None),
        })
        .await?;
      let moved = self.arrived(answer, since, lifecycle).await?;
      Ok(self.navigations.response(moved).await)
    })
    .await
  }

  /// # Errors
  ///
  /// Returns an error when the `browsingContext.traverseHistory` command fails, and a timeout error
  /// when the traversal or the wait for its response outlasts `timeout_ms`.
  pub async fn go_back(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    self.traverse_history(-1, lifecycle, timeout_ms).await
  }

  /// # Errors
  ///
  /// Returns an error when the `browsingContext.traverseHistory` command fails, and a timeout error
  /// when the traversal or the wait for its response outlasts `timeout_ms`.
  pub async fn go_forward(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    self.traverse_history(1, lifecycle, timeout_ms).await
  }

  async fn traverse_history(&self, delta: i64, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    within(timeout_ms, "moving through the history".into(), async {
      let since = self.navigations.mark();
      let step = TraverseHistory {
        context: &self.context_id,
        delta,
      };
      match self.send(&step).await {
        Err(error) if no_history_entry(&error) => return Ok(None),
        answer => answer?,
      };
      // The answer comes before the document does.
      let moved = self.navigations.moved(since, lifecycle).await?;
      Ok(self.navigations.response(moved).await)
    })
    .await
  }

  /// # Errors
  ///
  /// Returns an error when the `script.evaluate` of `location.href` fails or its result cannot be
  /// parsed, and `FerriError::Evaluation` when it throws.
  pub async fn url(&self) -> Result<Option<String>> {
    self
      .evaluate_in("location.href", &self.context_id)
      .await
      .map(|v| v.and_then(|val| val.as_str().map(String::from)))
  }

  /// # Errors
  ///
  /// Returns an error when the `script.evaluate` of `document.title` fails or its result cannot be
  /// parsed, and `FerriError::Evaluation` when it throws.
  pub async fn title(&self) -> Result<Option<String>> {
    self
      .evaluate_in("document.title", &self.context_id)
      .await
      .map(|v| v.and_then(|val| val.as_str().map(String::from)))
  }
}
