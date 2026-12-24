//! Browsers and contexts: opening, checking, forgetting and closing them.

use std::sync::Arc;

use rmcp::ErrorData;

use crate::server::McpServer;

impl McpServer {
  /// Drop every cache keyed by `context`, including the page wrapper.
  /// Prefer this over `state.invalidate_context` from tool code: the
  /// wrapper cache lives on the server, so invalidating only the state
  /// caches leaves a wrapper pointing at a page that is going away.
  pub(crate) fn invalidate_context(&self, context: &str) {
    self.state.invalidate_context(context);
    self
      .page_wrappers
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .remove(context);
  }

  /// Drop cached `page_wrappers`, `ref_maps`, `log_handles`, and `diagnostics`
  /// for every context belonging to `instance` while keeping per-session
  /// `AnnotationStore` batches intact across browser/mode switches.
  pub(crate) async fn invalidate_instance(&self, instance: &str) {
    let known = self.state.known_instances().await;
    self.state.invalidate_instance_contexts(instance).await;
    let mut cache = self
      .page_wrappers
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.retain(|k, _| ferridriver::state::SessionKey::parse_with(k, &known).instance.as_ref() != instance);
  }

  /// Validate that `instance` is permitted to launch, running the operator's
  /// `instance_health` hook off the async reactor.
  pub(crate) async fn check_instance_health(&self, instance: &str) -> Result<(), ErrorData> {
    let config = Arc::clone(&self.config);
    let instance_owned = instance.to_string();
    tokio::task::spawn_blocking(move || config.instance_health(&instance_owned))
      .await
      .map_err(|e| Self::err(format!("instance health check failed: {e}")))?
      .map_err(Self::err)
  }

  /// Launch or switch the browser instance backing `session` via
  /// [`ferridriver::state::BrowserState::launch_instance`], enforcing
  /// `instance_health` off-thread first and invalidating stale instance caches
  /// (while preserving `AnnotationStore`) whenever a relaunch occurs.
  pub(crate) async fn launch_or_switch_browser(
    &self,
    session: &str,
    req: ferridriver::state::LaunchInstanceRequest,
  ) -> Result<ferridriver::state::LaunchInstanceOutcome, ErrorData> {
    let key = self.state.session_key(session).await;
    let instance = key.instance.to_string();
    self.check_instance_health(&instance).await?;
    let state_arc = self.state.raw_state();
    let outcome = Box::pin(ferridriver::state::BrowserState::launch_instance(
      &state_arc, session, req,
    ))
    .await
    .map_err(Self::err)?;
    if outcome.relaunched {
      self.invalidate_instance(&instance).await;
    }
    Ok(outcome)
  }

  /// Drop every per-context cache, including page wrappers. Used after
  /// a change that can invalidate more contexts than the caller can
  /// name (closing a whole instance, shutting the server down).
  pub(crate) fn invalidate_all_caches(&self) {
    self.state.invalidate_all();
    self
      .page_wrappers
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clear();
  }

  /// Release everything the server holds for `context` after its
  /// browser-side state is gone: the caches, diagnostics snapshots, and the
  /// script session (its `QuickJS` VM, `vars`, and HTTP client). Without the
  /// session drop, closing a context left a warm VM alive until the LRU cap or
  /// the idle TTL got to it.
  pub(crate) async fn release_context(&self, context: &str) -> Result<(), String> {
    self.invalidate_context(context);
    self.state.clear_diagnostics(context);
    self.state.remove_event_bridge(context);
    let result = self.sessions.remove(context).await.map_err(|error| error.message);
    self.state.remove_context_lock(context);
    result
  }

  /// Close every browser this server launched and drop all per-context
  /// caches. Idempotent, and safe to call while tool calls are in
  /// flight — they fail with `TargetClosed` rather than hanging.
  ///
  /// The transports are pipes for `cdp-pipe` / `webkit`, so those
  /// browsers exit on their own when the process dies. A `cdp-raw`
  /// Chrome or a `bidi` Firefox does not: it is reparented to pid 1 and
  /// stays, which is why every exit path has to come through here.
  /// # Errors
  /// Failed cleanup retains its owners and keeps script admission closed for retry.
  pub async fn shutdown_browsers(&self) -> Result<(), String> {
    self.close_browsers(false).await
  }

  pub(crate) async fn shutdown(&self) -> Result<(), String> {
    self.close_browsers(true).await
  }

  async fn close_browsers(&self, terminal: bool) -> Result<(), String> {
    let browsers = Box::pin(async {
      self
        .state
        .write()
        .await
        .shutdown()
        .await
        .map_err(|error| ferridriver_script::ScriptError::internal(error.to_string()))
    });
    let result = if terminal {
      self.sessions.close_after(browsers).await
    } else {
      self.sessions.clear_after(browsers).await
    };
    self.invalidate_all_caches();
    self.state.shutdown_event_bridges();
    result.map_err(|error| error.message)
  }
}
