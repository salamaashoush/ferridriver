//! `CdpPage` JavaScript evaluation, frame queries, element resolution, and content.

use ferridriver_cdp_proto::browser::{Behavior, SetDownloadBehavior};
use ferridriver_cdp_proto::dom::{DescribeNode, GetDocument, GetFrameOwner, QuerySelector, ResolveNode};
use ferridriver_cdp_proto::page::{CreateIsolatedWorld, SetDocumentContent, SetInterceptFileChooserDialog};
use ferridriver_cdp_proto::{CdpEvent, web_mcp};

use super::*;

impl CdpPage {
  // ---- JavaScript ----

  /// The utility world `element` belongs to, when that is known without
  /// asking the browser: the element is this page's own (not a child
  /// renderer's) and the page has one frame, whose utility world has been
  /// announced.
  #[must_use]
  pub fn known_utility_context(&self, element: &CdpElement) -> Option<i64> {
    if element.session_id().as_deref() != self.session_id.as_deref() {
      return None;
    }
    let frames = self
      .frame_contexts
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut ids = frames.keys();
    let (Some(only), None) = (ids.next(), ids.next()) else {
      return None;
    };
    self
      .utility_contexts
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .get(only)
      .copied()
  }

  /// # Errors
  ///
  /// Returns an error if the injected script cannot be installed in the page.
  pub async fn injected_script(&self) -> Result<String> {
    self.ensure_engine_injected().await?;
    Ok("window.__fd".to_string())
  }

  /// Ensures the selector engine is injected into the current execution context.
  /// Idempotent and navigation-aware.
  ///
  /// # Errors
  ///
  /// Returns an error if the injected script cannot be installed in the page.
  pub async fn ensure_engine_injected(&self) -> Result<()> {
    self.injected_script.ensure(self).await
  }

  /// Idempotently fire `Page.setInterceptFileChooserDialog({enabled:true})`.
  /// Mirrors Playwright's `_updateFileChooserInterception`
  /// (`packages/playwright-core/src/server/chromium/crPage.ts`):
  /// the CDP command is a no-op until any test path needs file
  /// chooser events, at which point this method is called and the
  /// command fires once. Subsequent calls are no-ops.
  ///
  /// # Errors
  ///
  /// Never fails: a rejected `Page.setInterceptFileChooserDialog` is ignored, and the `Result` keeps the
  /// signature every backend shares.
  pub async fn enable_file_chooser_intercept(&self) -> Result<()> {
    if self
      .file_chooser_intercept_enabled
      .swap(true, std::sync::atomic::Ordering::Relaxed)
    {
      return Ok(());
    }
    let intercept = SetInterceptFileChooserDialog {
      enabled: true,
      ..SetInterceptFileChooserDialog::default()
    };
    let _ = self.send_typed(&intercept).await;
    for renderer in self.renderer_pages() {
      let _ = renderer.send_typed(&intercept).await;
    }
    Ok(())
  }

  /// Idempotently fire `Browser.setDownloadBehavior` so download
  /// events flow. Mirrors Playwright's per-context download config
  /// (`packages/playwright-core/src/server/chromium/crBrowser.ts`)
  /// but lazy: not fired until a test path actually needs downloads.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Browser.setDownloadBehavior`, the target has closed, or the command
  /// outlives its time budget.
  pub async fn enable_download_behavior(&self) -> Result<()> {
    if self.no_defaults {
      return Ok(());
    }
    if self
      .download_behavior_enabled
      .swap(true, std::sync::atomic::Ordering::Relaxed)
    {
      return Ok(());
    }
    // `allowAndName` writes each download to `<downloadPath>/<guid>`
    // rather than the server's suggested name, so parallel downloads
    // sharing a tempdir cannot collide. `deny` still needs
    // `eventsEnabled` and a path: Chrome reports the refusal as a
    // `downloadProgress` state of `canceled`, which is how
    // `download.path()` learns to reject.
    let behavior = if self.accept_downloads.load(std::sync::atomic::Ordering::Relaxed) {
      Behavior::AllowAndName
    } else {
      Behavior::Deny
    };
    let downloads = SetDownloadBehavior {
      behavior,
      browser_context_id: self.browser_context_id.as_deref(),
      download_path: Some(&self.downloads_dir.browser_path()),
      events_enabled: Some(true),
    };
    self.send_typed(&downloads).await.map(|_| ())
  }

  /// Evaluate `expression` directly inside the frame's isolated `UTILITY_WORLD`
  /// execution context (where DOM prototypes and element setters are untouched
  /// by page/framework scripts). Reuses the cached `utility_contexts` entry
  /// populated by `ContextSnapshots` + `context_observer`, lazily creating the
  /// world once via `Page.createIsolatedWorld` only when absent or stale.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.createIsolatedWorld` or
  /// `Runtime.evaluate`, the target has closed, or the expression throws.
  pub async fn evaluate_in_utility_world(
    &self,
    frame_id: Option<&str>,
    expression: &str,
  ) -> Result<Option<serde_json::Value>> {
    if let Some(fid) = frame_id
      && let Some(renderer) = self.page_for_frame(fid).await?
    {
      return Box::pin(renderer.evaluate_in_utility_world(Some(fid), expression)).await;
    }
    let fid: &str = frame_id
      .or_else(|| self.main_frame_id.get().map(String::as_str))
      .unwrap_or(&self.target_id);
    let mut ctx_id = self
      .utility_contexts
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .get(fid)
      .copied();
    for attempt in 0..2 {
      let context_id = if let Some(id) = ctx_id {
        id
      } else {
        let world = self
          .send_typed(&CreateIsolatedWorld {
            frame_id: fid,
            world_name: Some(UTILITY_WORLD),
            grant_univeral_access: Some(true),
            content_security_policy: None,
          })
          .await?;
        let id = world.execution_context_id;
        self
          .utility_contexts
          .write()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .insert(fid.to_owned(), id);
        id
      };
      match self.value_in(Some(context_id), expression).await {
        Ok(value) => return Ok(value),
        Err(err)
          if attempt == 0
            && crate::backend::refusal::Refusal::of(&err) == Some(crate::backend::refusal::Refusal::NoDocument) =>
        {
          self
            .utility_contexts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(fid);
          ctx_id = None;
        },
        Err(err) => return Err(err),
      }
    }
    Err(FerriError::backend("failed to evaluate in utility world"))
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Runtime.evaluate`, the target has closed, or the command outlives
  /// its time budget. Also returns [`FerriError::Backend`] carrying the exception text when the expression
  /// throws.
  pub async fn evaluate(&self, expression: &str) -> Result<Option<serde_json::Value>> {
    self.value_in(None, expression).await
  }

  /// The value of `expression` in a context, or in the page's own.
  async fn value_in(&self, context_id: Option<i64>, expression: &str) -> Result<Option<serde_json::Value>> {
    let evaluate = Evaluate {
      expression,
      context_id,
      return_by_value: Some(true),
      await_promise: Some(true),
      ..Evaluate::default()
    };
    let answer = self.send_typed(&evaluate).await?;
    remote::value_of(answer.result, answer.exception_details.as_deref())
  }

  pub(super) fn peek_frame_context(&self, frame_id: &str) -> Option<i64> {
    self
      .frame_contexts
      .read()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .get(frame_id)
      .copied()
  }

  pub(super) async fn resolve_frame_context(&self, frame_id: &str) -> Result<i64> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
      // Register the waiter BEFORE checking the map (pin + enable, same
      // idiom as `settle_navigation`) so an insert landing between the
      // check and the await still wakes us.
      let notified = self.frame_contexts_notify.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if let Some(id) = self.peek_frame_context(frame_id) {
        return Ok(id);
      }
      let grace = tokio::time::Instant::now() + std::time::Duration::from_millis(50);
      if tokio::time::timeout_at(grace.min(deadline), notified.as_mut())
        .await
        .is_ok()
      {
        continue;
      }
      if tokio::time::Instant::now() >= deadline {
        return Err(FerriError::detached(format!(
          "No execution context found for frame '{frame_id}'. Frame may not be loaded yet."
        )));
      }
      let _ = tokio::time::timeout_at(deadline, Box::pin(self.create_frame_context(frame_id))).await;
    }
  }

  /// Make Chrome create the main world of a child frame. It does so by itself only while
  /// no debugger has detached from the page: after that, a frame without scripts has no
  /// context, and has not run its init scripts, until something needs one.
  async fn create_frame_context(&self, frame_id: &str) -> Result<()> {
    let owner = self.send_typed(&GetFrameOwner { frame_id }).await?;
    let described = self
      .send_typed(&DescribeNode {
        backend_node_id: Some(owner.backend_node_id),
        ..Default::default()
      })
      .await?;
    let Some(document) = described.node.content_document else {
      return Ok(());
    };
    let resolved = self
      .send_typed(&ResolveNode {
        backend_node_id: Some(document.backend_node_id),
        ..Default::default()
      })
      .await?;
    if let Some(ref object_id) = resolved.object.object_id {
      self.send_typed(&ReleaseObject { object_id }).await?;
    }
    Ok(())
  }

  /// ferridriver's equivalent of Playwright's
  /// `evaluateExpression(context, expr, { returnByValue, isFunction }, ...args)`
  /// (`packages/playwright-core/src/server/javascript.ts`).
  /// `args` are the variadic positional arguments passed to the user
  /// function after isomorphic serialization — for `page.evaluate(fn, arg)`
  /// that's `[arg]`; for `handle.evaluate(fn, arg)` it's `[handle, arg]`
  /// with the handle supplied via `{h: 0}` in `args[0]` and its wire
  /// ref in `handles[0]`. There is no separate receiver/`this`
  /// binding — Playwright doesn't have one either.
  ///
  /// # Errors
  ///
  /// Returns a String error on protocol failure, `exceptionDetails`
  /// from the page, or backend/handle mismatch.
  pub async fn call_utility_evaluate(
    &self,
    fn_source: &str,
    args: &[crate::protocol::SerializedValue],
    handles: &[crate::protocol::HandleId],
    frame_id: Option<&str>,
    is_function: Option<bool>,
    return_by_value: bool,
  ) -> Result<crate::js_handle::EvaluateResult> {
    if let Some(frame) = frame_id
      && let Some(renderer) = self.page_for_frame(frame).await?
    {
      return Box::pin(renderer.call_utility_evaluate(
        fn_source,
        args,
        handles,
        frame_id,
        is_function,
        return_by_value,
      ))
      .await;
    }
    if frame_id.is_none()
      && let Some(crate::protocol::HandleId::Cdp { session_id, .. }) = handles.first()
      && session_id.as_deref() != self.session_id.as_deref()
    {
      let renderer = self.page_for_session(session_id.as_deref())?;
      return Box::pin(renderer.call_utility_evaluate(fn_source, args, handles, None, is_function, return_by_value))
        .await;
    }
    self
      .call_utility_in_renderer(fn_source, args, handles, frame_id, is_function, return_by_value)
      .await
  }

  async fn call_utility_in_renderer(
    &self,
    fn_source: &str,
    args: &[crate::protocol::SerializedValue],
    handles: &[crate::protocol::HandleId],
    frame_id: Option<&str>,
    is_function: Option<bool>,
    return_by_value: bool,
  ) -> Result<crate::js_handle::EvaluateResult> {
    self.ensure_engine_injected().await?;

    let context_id = match frame_id {
      Some(fid) => Some(self.resolve_frame_context(fid).await?),
      None => None,
    };

    Box::pin(self.call_utility_in_context(fn_source, args, handles, context_id, is_function, return_by_value)).await
  }

  /// `WebMCP.invokeTool` on the session that owns `frame_id`, answered by
  /// its `toolResponded` event. `None` when the browser has no `WebMCP`
  /// domain (Chromium without `DevToolsWebMCPSupport`). Dropping the future
  /// before the answer cancels the invocation in the page.
  pub(crate) async fn webmcp_invoke(
    &self,
    frame_id: &str,
    name: &str,
    input: &serde_json::Value,
  ) -> Result<Option<web_mcp::ToolRespondedEvent>> {
    if let Some(renderer) = self.page_for_frame(frame_id).await? {
      return Box::pin(renderer.webmcp_invoke(frame_id, name, input)).await;
    }
    if let Err(error) = self.send_typed(&web_mcp::Enable {}).await {
      if crate::backend::refusal::Refusal::of(&error) == Some(crate::backend::refusal::Refusal::Unknown) {
        return Ok(None);
      }
      return Err(error);
    }
    // Chromium answers `invokeTool` before the tool runs, so the response
    // event can only be matched once the id is known; tap before invoking.
    let mut responses = self
      .transport
      .tap_event_methods(&["WebMCP.toolResponded"], self.session_id.as_deref());
    let invoke = web_mcp::InvokeTool {
      frame_id,
      tool_id: None,
      tool_name: Some(name),
      input,
    };
    let id = self.send_typed(&invoke).await?.invocation_id;
    let mut pending = PendingWebMcpInvocation {
      transport: Arc::clone(&self.transport),
      session_id: self.session_id.clone(),
      id: Some(id.clone()),
    };
    while let Some(message) = responses.recv().await {
      if message.session() == self.session_id.as_deref()
        && let Some(CdpEvent::WebMCPToolResponded(response)) = message.event()
        && response.invocation_id == id
      {
        pending.id = None;
        return Ok(Some(response.clone()));
      }
    }
    Err(FerriError::target_closed(Some(
      "the browser connection closed while a WebMCP tool was running".into(),
    )))
  }

  pub(crate) async fn evaluate_isolated(
    &self,
    source: &str,
    arg: &crate::protocol::SerializedArgument,
    frame_id: &str,
  ) -> Result<crate::protocol::SerializedValue> {
    if let Some(renderer) = self.page_for_frame(frame_id).await? {
      return Box::pin(renderer.evaluate_isolated(source, arg, frame_id)).await;
    }
    let world = CreateIsolatedWorld {
      frame_id,
      world_name: Some("__ferridriver_webmcp"),
      grant_univeral_access: None,
      content_security_policy: None,
    };
    let context = self.send_typed(&world).await?.execution_context_id;
    let inject = Evaluate {
      expression: crate::selectors::UTILITY_SCRIPT_JS,
      context_id: Some(context),
      return_by_value: Some(true),
      await_promise: Some(true),
      ..Evaluate::default()
    };
    let injected = self.send_typed(&inject).await?;
    remote::outcome(injected.result, injected.exception_details.as_deref())?;
    match self
      .call_utility_in_context(
        source,
        std::slice::from_ref(&arg.value),
        &arg.handles,
        Some(context),
        Some(true),
        true,
      )
      .await?
    {
      crate::js_handle::EvaluateResult::Value(value) => Ok(value),
      crate::js_handle::EvaluateResult::Handle(..) => {
        Err(FerriError::protocol("isolated evaluation", "expected a value"))
      },
    }
  }

  pub(super) async fn call_utility_in_context(
    &self,
    fn_source: &str,
    args: &[crate::protocol::SerializedValue],
    handles: &[crate::protocol::HandleId],
    context_id: Option<i64>,
    is_function: Option<bool>,
    return_by_value: bool,
  ) -> Result<crate::js_handle::EvaluateResult> {
    let mut arguments = remote::utility_arguments(is_function, return_by_value, fn_source, args)?;
    for handle in handles {
      match handle {
        crate::protocol::HandleId::Cdp {
          object_id: obj_id,
          session_id,
        } => {
          if session_id.as_deref() != self.session_id.as_deref() {
            return Err(FerriError::invalid_argument(
              "handles",
              "handles belong to different renderer sessions",
            ));
          }
          arguments.push(remote::by_id(obj_id));
        },
        _ => {
          return Err(FerriError::invalid_argument(
            "handles",
            "call_utility_evaluate: non-CDP handle in arg.handles on CDP backend",
          ));
        },
      }
    }

    // Anchor strategy:
    //  1. `executionContextId` (frame_contexts cache hit) — best,
    //     unambiguous, no extra RTT.
    //  2. First handle's `objectId` — Chrome runs the function with
    //     `this` bound to that handle, IN that handle's context. The
    //     wrapper ignores `this`, so this just gives us a free
    //     context anchor without an extra RTT.
    //  3. `Runtime.evaluate` IIFE fallback — avoids `callFunctionOn`
    //     entirely (which needs an anchor) by inlining literal args
    //     into the wrapper expression. Chrome picks the default
    //     execution context for an `evaluate` call without
    //     `contextId`, so no `globalThis` lookup needed.
    //
    //  Prior behaviour fired `Runtime.evaluate("globalThis")` to
    //  obtain an anchoring objectId — costs 1 extra RTT per
    //  evaluate. Path 3 below replaces that with a single
    //  `Runtime.evaluate` (the user's wrapper invocation), saving
    //  one RTT per evaluate that has no handles AND no cached
    //  contextId — i.e. the bench's `page.evaluate(string)` shape.
    let anchor = match (context_id, handles.first()) {
      (None, Some(crate::protocol::HandleId::Cdp { object_id, .. })) => Some(object_id.as_str()),
      _ => None,
    };
    if context_id.is_some() || anchor.is_some() {
      let call = CallFunctionOn {
        function_declaration: UTILITY_EVAL_WRAPPER,
        arguments: Some(&arguments),
        return_by_value: Some(return_by_value),
        await_promise: Some(true),
        user_gesture: Some(true),
        execution_context_id: context_id,
        object_id: anchor,
        ..CallFunctionOn::default()
      };
      let answer = self.send_typed(&call).await?;
      return self.evaluated(answer.result, answer.exception_details.as_deref(), return_by_value);
    }

    // Every path passes `userGesture` as Playwright's `evaluateWithArguments`
    // does: an evaluated `window.open` is a popup, not a blocked one.
    // No contextId, no handles — use Runtime.evaluate IIFE. Chrome
    // picks the default execution context. Wrap as
    // `(WRAPPER)(literal_args...)`. Args are JS-literal-safe via
    // `serde_json::to_string` (a valid JSON string is a valid JS
    // string literal too).
    let literals = arguments
      .iter()
      .map(|argument| serde_json::to_string(&argument.value))
      .collect::<std::result::Result<Vec<_>, _>>()?;
    let evaluate = Evaluate {
      expression: &format!("({UTILITY_EVAL_WRAPPER})({})", literals.join(",")),
      return_by_value: Some(return_by_value),
      await_promise: Some(true),
      user_gesture: Some(true),
      ..Evaluate::default()
    };
    let answer = self.send_typed(&evaluate).await?;
    self.evaluated(answer.result, answer.exception_details.as_deref(), return_by_value)
  }

  /// What the wrapper of the `UtilityScript` answered with.
  fn evaluated(
    &self,
    result: ferridriver_cdp_proto::runtime::RemoteObject,
    exception: Option<&ferridriver_cdp_proto::runtime::ExceptionDetails>,
    return_by_value: bool,
  ) -> Result<crate::js_handle::EvaluateResult> {
    if let Some(exception) = exception {
      return Err(FerriError::evaluation_in_chromium(remote::exception_message(exception)));
    }
    remote::evaluated(result, return_by_value, self.session_id.as_ref())
  }

  // ---- Frames ----

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.getFrameTree`, the target has closed, or the command outlives
  /// its time budget.
  pub async fn get_frame_tree(&self) -> Result<Vec<super::super::FrameInfo>> {
    // Consume the seeded tree captured during the per-page parallel
    // `enable_domains` batch. Skips the per-call `Page.getFrameTree`
    // RTT for the first read after `new_page` — every subsequent read
    // (e.g. after a navigation or iframe attach) goes back to the
    // network. Mirrors Playwright's `frameManager._frameTree` which
    // is seeded from the `Page.getFrameTree` it fires inside
    // `FrameSession._initialize` and then maintained via events
    // (`packages/playwright-core/src/server/chromium/crPage.ts`).
    {
      let mut guard = match self.seeded_frame_tree.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
      };
      if let Some(tree) = guard.take() {
        return Ok(tree);
      }
    }
    let tree = self.send_typed(&GetFrameTree {}).await?;
    let mut frames = Vec::new();
    collect_frames(&tree.frame_tree, &mut frames);

    // Chrome's `Page.getFrameTree` returns the iframe's HTML `name`
    // attribute on the `frame.name` field, but srcdoc iframes can
    // report an empty `name` until the child document settles — the
    // attribute is populated on the parent's element but not yet on
    // the CDP-side frame metadata. Fill in the missing names by
    // evaluating `window.name` in each empty-named child frame.
    let child_indices: Vec<usize> = frames
      .iter()
      .enumerate()
      .filter(|(_, f)| f.parent_frame_id.is_some() && f.name.is_empty())
      .map(|(i, _)| i)
      .collect();
    if !child_indices.is_empty() {
      let frame_ids: Vec<String> = child_indices.iter().map(|&i| frames[i].frame_id.clone()).collect();
      if self.flavor.is_lightpanda() {
        // Lightpanda leaves `window.name` undefined on iframes and omits
        // `frame.name` from `Page.getFrameTree`, so read the owner element's
        // `name` attribute directly.
        let futs: Vec<_> = frame_ids
          .iter()
          .map(|fid| Self::resolve_frame_owner_name(&self.transport, self.session_id.as_deref(), fid))
          .collect();
        let results = futures::future::join_all(futs).await;
        for (idx, name) in child_indices.into_iter().zip(results) {
          if let Some(name) = name {
            frames[idx].name = name;
          }
        }
      } else {
        let futs: Vec<_> = frame_ids
          .iter()
          .map(|fid| self.evaluate_in_frame("window.name", fid))
          .collect();
        let results = futures::future::join_all(futs).await;
        for (idx, result) in child_indices.into_iter().zip(results) {
          if let Ok(Some(val)) = result
            && let Some(name) = val.as_str()
            && !name.is_empty()
          {
            frames[idx].name = name.to_string();
          }
        }
      }
    }
    Ok(frames)
  }

  /// Deterministic iframe-element -> content-frame id via
  /// `DOM.describeNode` on the element's remote object. Replaces the
  /// fragile name/url cache heuristic for unnamed / `srcdoc` iframes.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `DOM.describeNode`, the target has closed, or the command outlives
  /// its time budget.
  pub async fn content_frame_id(&self, object_id: &str) -> Result<Option<String>> {
    let describe = DescribeNode {
      object_id: Some(object_id),
      ..DescribeNode::default()
    };
    Ok(self.send_typed(&describe).await?.node.frame_id)
  }

  /// Mark a child frame's owner `<iframe>` element with the child's
  /// frame id via the trace snapshot streamer (mirrors
  /// `crPage.ts::getFrameElement`: `DOM.getFrameOwner` →
  /// `DOM.resolveNode` into the parent's main-world context →
  /// `Runtime.callFunctionOn` with the element as `this`).
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `DOM.getFrameOwner`, `DOM.resolveNode` or `Runtime.callFunctionOn`,
  /// the target has closed, or the command outlives its time budget. Also fails when the frame owner has no
  /// backend node or does not resolve to an object.
  pub async fn mark_snapshot_iframe(
    &self,
    child_frame_id: &str,
    parent_frame_id: &str,
    streamer_global: &str,
  ) -> Result<()> {
    let owner = self
      .send_typed(&GetFrameOwner {
        frame_id: child_frame_id,
      })
      .await?;
    // Resolve the owner element in the parent's world when we know it,
    // and otherwise let the protocol pick the node's own frame — the
    // main frame's context id is frequently absent from the map (its
    // creation event predates the tracker), and WAITING for one that
    // will never arrive cost the full resolve timeout on every snapshot
    // of every action on a page with an iframe.
    let resolve = ResolveNode {
      backend_node_id: Some(owner.backend_node_id),
      execution_context_id: self.peek_frame_context(parent_frame_id),
      ..ResolveNode::default()
    };
    let object_id = self
      .send_typed(&resolve)
      .await?
      .object
      .object_id
      .ok_or_else(|| FerriError::protocol("DOM.resolveNode", "frame owner did not resolve to an object"))?;
    let declaration =
      format!("function(frameId) {{ const s = window[{streamer_global:?}]; if (s) s.markIframe(this, frameId); }}");
    let mark = CallFunctionOn {
      function_declaration: &declaration,
      object_id: Some(&object_id),
      arguments: Some(&[remote::by_value(child_frame_id)]),
      return_by_value: Some(true),
      ..CallFunctionOn::default()
    };
    let call = self.send_typed(&mark).await;
    let _ = self.release_object(&object_id).await;
    call.map(|_| ())
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Runtime.evaluate`, the target has closed, or the command outlives
  /// its time budget. Also fails when the frame has no execution context within 2 seconds, or the expression
  /// throws.
  pub async fn evaluate_in_frame(&self, expression: &str, frame_id: &str) -> Result<Option<serde_json::Value>> {
    if let Some(renderer) = self.page_for_frame(frame_id).await? {
      return Box::pin(renderer.evaluate_in_frame(expression, frame_id)).await;
    }
    // The main frame's default context often never reaches the map: its
    // `Runtime.executionContextCreated` fires while the page is being
    // set up, before the tracker subscribes, and `setContent` replaces
    // the document without minting a new one. Waiting for it costs the
    // full resolve timeout and then fails — an evaluate in the main
    // frame is a plain evaluate, which is what the default context is.
    if self.peek_main_frame_id().as_deref() == Some(frame_id)
      && !self
        .frame_contexts
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(frame_id)
    {
      return self.evaluate(expression).await;
    }
    let ctx_id = self.resolve_frame_context(frame_id).await?;
    self.value_in(Some(ctx_id), expression).await
  }

  // ---- Elements ----

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `DOM.getDocument` or `DOM.querySelector`, the target has closed, or
  /// the command outlives its time budget. Returns [`FerriError::InvalidSelector`] when nothing matches
  /// `selector`.
  pub async fn find_element(&self, selector: &str) -> Result<AnyElement> {
    let document = GetDocument {
      depth: Some(0),
      ..GetDocument::default()
    };
    let root = self.send_typed(&document).await?.root;
    let query = QuerySelector {
      node_id: root.node_id,
      selector,
    };
    let node_id = self.send_typed(&query).await?.node_id;

    if node_id == 0 {
      return Err(FerriError::element_not_found(selector));
    }

    Ok(AnyElement::Cdp(CdpElement {
      transport: Arc::clone(&self.transport),
      session_id: self.session_id.clone(),
      handles: Arc::new(tokio::sync::Mutex::new(CdpElementHandles {
        node_id: Some(node_id),
        object_id: None,
      })),
    }))
  }

  /// Construct a [`CdpElement`] directly from a `Runtime.RemoteObjectId`
  /// without re-resolving through the DOM. Used by
  /// [`crate::backend::element_from_remote`] when a [`crate::js_handle::JSHandle`]
  /// turns out to wrap a DOM node and needs to be re-packaged as an
  /// [`crate::element_handle::ElementHandle`] — the remote is already
  /// addressable, so we can skip a round-trip by seeding the element's
  /// `object_id` slot directly.
  pub(crate) fn element_from_object_id(&self, object_id: Arc<str>, session_id: Option<Arc<str>>) -> CdpElement {
    CdpElement {
      transport: Arc::clone(&self.transport),
      session_id,
      handles: Arc::new(tokio::sync::Mutex::new(CdpElementHandles {
        node_id: None,
        object_id: Some(object_id),
      })),
    }
  }

  /// Evaluate `js` in the execution context of `frame_id` (or the main
  /// page when `frame_id` is `None`) and return the resulting DOM
  /// element. Used by `Locator` to scope action-method resolution to
  /// the locator's bound `Frame` — Playwright parity.
  ///
  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Runtime.evaluate`, the target has closed, or the command outlives
  /// its time budget. Also fails when the frame has no execution context within 2 seconds, the script throws,
  /// or it does not return a DOM element.
  pub async fn evaluate_to_element(&self, js: &str, frame_id: Option<&str>) -> Result<AnyElement> {
    if let Some(frame) = frame_id
      && let Some(renderer) = self.page_for_frame(frame).await?
    {
      return Box::pin(renderer.evaluate_to_element(js, frame_id)).await;
    }
    // Note: previously fired `DOM.getDocument` here but discarded the
    // result. It was a leftover from when this path used
    // `DOM.querySelector` (which DOES require the agent's DOM tree
    // to be populated). The current `Runtime.evaluate` path returns
    // a `RemoteObjectId` directly from the renderer's V8 context,
    // independent of the DOM agent state — no priming needed.
    // Saves 1 RTT per locator action / element handle resolve.

    // Resolve the frame's execution context id (None → main page).
    let context_id = match frame_id {
      Some(fid) => Some(self.resolve_frame_context(fid).await?),
      None => None,
    };

    let evaluate = Evaluate {
      expression: js,
      context_id,
      return_by_value: Some(false),
      ..Evaluate::default()
    };
    let answer = self.send_typed(&evaluate).await?;
    let object_id = remote::outcome(answer.result, answer.exception_details.as_deref())?
      .object_id
      .ok_or_else(|| FerriError::protocol("Runtime.evaluate", "JS did not return a DOM element"))?;

    Ok(AnyElement::Cdp(CdpElement {
      transport: Arc::clone(&self.transport),
      session_id: self.session_id.clone(),
      handles: Arc::new(tokio::sync::Mutex::new(CdpElementHandles {
        node_id: None,
        object_id: Some(Arc::from(object_id)),
      })),
    }))
  }

  // ---- Content ----

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Runtime.evaluate`, the target has closed, or the command outlives
  /// its time budget.
  pub async fn content(&self) -> Result<String> {
    let html = self.value_in(None, "document.documentElement.outerHTML").await?;
    Ok(match html {
      Some(serde_json::Value::String(html)) => html,
      _ => String::new(),
    })
  }

  /// # Errors
  ///
  /// Returns an error if Chrome rejects `Page.getFrameTree` or `Page.setDocumentContent`, the target has
  /// closed, or the command outlives its time budget. Also fails when the frame tree has no main frame.
  pub async fn set_content(&self, html: &str) -> Result<()> {
    let frame_id = self.main_frame_id().await?;

    // Selector engine is already injected via Page.addScriptToEvaluateOnNewDocument
    // during page setup, so setDocumentContent triggers it automatically.
    self.send_typed(&SetDocumentContent { frame_id, html }).await?;
    Ok(())
  }

  async fn main_frame_id(&self) -> Result<&str> {
    let ask = || async { Ok(self.send_typed(&GetFrameTree {}).await?.frame_tree.frame.id) };
    self.main_frame_id.get_or_try_init(ask).await.map(String::as_str)
  }

  /// Set the main frame's HTML and immediately evaluate `check_js` in a single
  /// pipelined CDP batch (strict FIFO ordering on the page session), saving a
  /// sequential round trip on every `page.setContent()`.
  ///
  /// # Errors
  ///
  /// Returns an error if resolving the main frame id or `Page.setDocumentContent`
  /// fails; an evaluation error in `check_js` is surfaced as `Ok(None)` so the
  /// caller falls back to lifecycle waiting.
  pub async fn set_content_and_check(&self, html: &str, check_js: &str) -> Result<Option<serde_json::Value>> {
    let frame_id = self.main_frame_id().await?;

    let set_cmd = SetDocumentContent { frame_id, html };
    let check_cmd = Evaluate {
      expression: check_js,
      return_by_value: Some(true),
      await_promise: Some(false),
      ..Evaluate::default()
    };
    let (set_res, check_res) = tokio::join!(self.send_typed(&set_cmd), self.send_typed(&check_cmd));
    set_res?;
    Ok(check_res.ok().and_then(|res| {
      if res.exception_details.is_some() {
        return None;
      }
      res.result.value
    }))
  }
}
