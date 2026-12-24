//! Attaching an instance to a browser that somebody else runs.

use std::sync::Arc;

use tokio::sync::RwLock;

use super::launch::resolve_with_prefix;
use super::{BrowserState, ConnectMode, allocation};
use crate::error::{FerriError, Result};

impl BrowserState {
  /// Attach `instance` to the Chromium at a WebSocket or HTTP debugger URL,
  /// and count the pages it has open. The browser the instance had goes only
  /// once the new one has answered.
  ///
  /// # Errors
  ///
  /// Returns an error if the browser cannot be reached or its pages cannot
  /// be listed.
  pub async fn connect_to_url(state: &Arc<RwLock<Self>>, instance: &str, url: &str) -> Result<usize> {
    Box::pin(Self::attach(state, instance, ConnectMode::ConnectUrl(url.to_owned()))).await
  }

  /// Attach `instance` to the browser its resolver names, or else to the
  /// running Chrome of `channel`, found by its `DevToolsActivePort` file.
  ///
  /// # Errors
  ///
  /// Returns an error if no such browser runs, or it cannot be reached.
  pub async fn connect_auto(
    state: &Arc<RwLock<Self>>,
    instance: &str,
    channel: &str,
    user_data_dir: Option<&str>,
  ) -> Result<usize> {
    let instance_resolver = state.read().await.instance_resolver_fn.clone();
    let configured = match instance_resolver {
      Some(resolver) => {
        let name = instance.to_owned();
        // A resolver may run a command that waits for a browser.
        tokio::task::spawn_blocking(move || resolve_with_prefix(&resolver, &name))
          .await
          .map_err(|error| FerriError::backend(format!("instance resolver failed: {error}")))?
      },
      None => None,
    };
    let mode = configured.unwrap_or_else(|| ConnectMode::AutoConnect {
      channel: channel.to_owned(),
      user_data_dir: user_data_dir.map(str::to_owned),
    });
    Box::pin(Self::attach(state, instance, mode)).await
  }

  async fn attach(state: &Arc<RwLock<Self>>, instance: &str, mode: ConnectMode) -> Result<usize> {
    match mode {
      ConnectMode::ConnectUrl(_) | ConnectMode::ConnectUrlWith { .. } | ConnectMode::AutoConnect { .. } => {},
      ConnectMode::Device { .. } | ConnectMode::WebDriver { .. } => {
        return Err(FerriError::unsupported(
          "an instance cannot be switched to a WebDriver session",
        ));
      },
      ConnectMode::Launch => {
        return Err(FerriError::backend(format!(
          "the resolver of '{instance}' has a browser to launch, not one to attach to"
        )));
      },
    }
    let runtime = tokio::runtime::Handle::try_current().map_err(|error| FerriError::backend(error.to_string()))?;
    let permit = {
      let state = state.read().await;
      state.ensure_not_disposed()?;
      state.launch_permit(instance)
    };
    let held = Arc::clone(&permit).lock_owned().await;
    let mut allocation = {
      let mut state = state.write().await;
      state.ensure_not_disposed()?;
      if !Arc::ptr_eq(&permit, &state.launch_permit(instance)) {
        return Err(allocation::Allocation::closed_error());
      }
      state.check_cleanup_pending(instance)?;
      state.runtime_overrides.remove(instance);
      state.prepare_allocation(instance)
    };
    allocation.spec.attach_to(mode);
    allocation
      .spawn(&runtime, Arc::clone(state), instance.to_owned(), Some(held))
      .await
      .map_err(|error| FerriError::backend(format!("Browser connection task stopped: {error}")))??;
    let state = state.read().await;
    Ok(state.instance(instance)?.context("default")?.pages.len())
  }
}
