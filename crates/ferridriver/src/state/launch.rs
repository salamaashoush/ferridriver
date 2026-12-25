//! Browser instance launching, discovery, and connection helpers.

use std::sync::Arc;

use crate::backend::{AnyBrowser, AnyPage, BackendKind};
use crate::error::{FerriError, Result};
use rustc_hash::FxHashMap as HashMap;

use super::discover::{
  chrome_flags_with, detect_firefox, detect_ladybird, detect_lightpanda, discover_chrome_ws, discover_ws_with_headers,
  is_chromium_channel, resolve_chromium_for_channel,
};
use super::{
  BrowserInstance, BrowserState, ConnectMode, InstanceInfo, InstanceOverridesFn, InstanceResolverFn,
  LaunchInstanceOutcome, LaunchInstanceRequest, PendingOwner, RuntimeLaunchOverrides, allocation,
};

/// Metadata supplied to [`BrowserState::install_instance_with_meta`].
#[cfg(test)]
pub(super) struct InstanceMeta {
  pub browser_kind: crate::options::BrowserKind,
  pub headless: bool,
  pub channel: Option<String>,
  pub launched: bool,
}

/// Whether `url` is safe and meaningful to navigate back to after a browser relaunch.
///
/// Permits `http:`, `https:`, and `file:` URLs; rejects transient or browser-internal
/// schemes such as `about:blank`, `chrome://`, `data:`, `javascript:`, and `blob:`.
#[must_use]
pub(crate) fn is_restorable_url(url: &str) -> bool {
  let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
    return false;
  };
  matches!(parsed.scheme(), "http" | "https" | "file")
}

/// Pre-flight validation of an [`EffectiveLaunch`] before evicting a live browser
/// or spawning a child process.
pub(super) fn validate_effective_launch(eff: &EffectiveLaunch) -> Result<()> {
  match eff.browser_kind {
    crate::options::BrowserKind::Safari if eff.headless => {
      return Err(FerriError::unsupported("Safari does not support headless mode"));
    },
    crate::options::BrowserKind::Lightpanda if !eff.headless => {
      return Err(FerriError::unsupported("Lightpanda is headless only"));
    },
    _ => {},
  }
  if eff.browser_kind == crate::options::BrowserKind::Chromium && eff.backend_kind == BackendKind::WebDriver {
    return Err(FerriError::unsupported(
      "Local Classic WebDriver launching currently requires Safari; use a WebDriver endpoint for other installed drivers",
    ));
  }
  if eff.ignore_default_args.is_some()
    && (eff.browser_kind != crate::options::BrowserKind::Chromium
      || !matches!(eff.backend_kind, BackendKind::CdpPipe | BackendKind::CdpWs))
  {
    let backend = match eff.browser_kind {
      crate::options::BrowserKind::Safari => "safari",
      crate::options::BrowserKind::Ladybird => "ladybird",
      crate::options::BrowserKind::Lightpanda => "lightpanda",
      _ => eff.backend_kind.name(),
    };
    eff.reject_ignore_default_args(backend)?;
  }
  #[cfg(all(unix, not(target_os = "macos")))]
  if !eff.headless {
    let has_display = |var: &str| {
      eff.env.get(var).is_some_and(|v| !v.is_empty()) || std::env::var_os(var).is_some_and(|v| !v.is_empty())
    };
    if !has_display("DISPLAY") && !has_display("WAYLAND_DISPLAY") {
      return Err(FerriError::unsupported(
        "Headed browser launch requires a graphical display (neither DISPLAY nor WAYLAND_DISPLAY is set); \
         run under Xvfb/Wayland or use headless mode",
      ));
    }
  }
  Ok(())
}

impl BrowserState {
  // ── Instance management ─────────────────────────────────────────────────

  /// Everything a launch needs from the state, snapshotted so the
  /// launch itself can run without holding the lock.
  #[cfg(test)]
  pub(super) fn launch_spec(&self) -> LaunchSpec {
    self.launch_spec_for("default")
  }

  /// Snapshot launch-relevant state for `instance`, including any runtime
  /// launch overrides registered for it.
  pub(super) fn launch_spec_for(&self, instance: &str) -> LaunchSpec {
    LaunchSpec {
      backend_kind: self.backend_kind,
      browser_kind: self.browser_kind,
      launch_timeout: self.launch_timeout,
      connection_headers: self.connection_headers.clone(),
      launch_env: self.launch_env.clone(),
      firefox_user_prefs: self.firefox_user_prefs.clone(),
      chromium_sandbox: self.chromium_sandbox,
      headless: self.headless,
      chromium_path: self.chromium_path.clone(),
      explicit_executable_path: self.explicit_executable_path.clone(),
      base_channel: self.base_channel.clone(),
      user_data_dir: self.user_data_dir.clone(),
      connect_mode: self.connect_mode.clone(),
      base_args: self.extra_args.clone(),
      base_ignore_default_args: self.base_ignore_default_args.clone(),
      proxy: self.proxy.clone(),
      launched_proxies: Arc::clone(&self.launched_proxies),
      default_viewport: self.default_viewport.clone(),
      maximized_viewport: self.window_mode == super::WindowMode::Maximized,
      downloads_path: self.downloads_path.clone(),
      no_defaults: self.context_defaults_policy == super::ContextDefaultsPolicy::Skip,
      adoption: Adoption::Emulated,
      overrides_fn: self.instance_overrides_fn.clone(),
      resolver_fn: self.instance_resolver_fn.clone(),
      runtime_override: self.runtime_overrides.get(instance).cloned(),
    }
  }

  /// Per-instance launch permit. Two sessions racing to first-use the
  /// same instance must not each spawn a browser, and the loser has to
  /// wait for the winner rather than for the global write lock.
  pub(super) fn launch_permit(&self, instance: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = self
      .launch_permits
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(
      map
        .entry(instance.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
  }

  /// Whether `instance` exists and its browser is still reachable.
  #[must_use]
  pub(crate) fn instance_is_live(&self, instance: &str) -> bool {
    self.instances.get(instance).is_some_and(|i| i.browser.is_alive())
  }

  /// Ensure `instance` is up, doing the launch off the state lock.
  ///
  /// [`Self::ensure_instance`] holds the caller's write guard across
  /// the whole launch — process spawn, protocol handshake, and any
  /// configured args/discovery subprocess — which stalls every other
  /// session in the server, including ones on a different browser. This
  /// takes the write lock to register ownership and install the finished instance.
  ///
  /// # Errors
  ///
  /// Returns an error if the browser process fails to start or the
  /// connection fails.
  pub(crate) async fn ensure_instance_shared(state: &Arc<tokio::sync::RwLock<Self>>, instance: &str) -> Result<()> {
    let permit = {
      let guard = state.read().await;
      guard.ensure_not_disposed()?;
      if guard.instance_is_live(instance) {
        return Ok(());
      }
      guard.launch_permit(instance)
    };
    let held = Arc::clone(&permit).lock_owned().await;
    Self::ensure_instance_with_permit(state, instance, &permit, held).await
  }

  /// Complete instance startup while the caller already holds `instance`'s
  /// launch permit, preventing double-locking in callers such as [`Self::launch_instance`].
  async fn ensure_instance_with_permit(
    state: &Arc<tokio::sync::RwLock<Self>>,
    instance: &str,
    permit: &Arc<tokio::sync::Mutex<()>>,
    held: tokio::sync::OwnedMutexGuard<()>,
  ) -> Result<()> {
    let runtime = tokio::runtime::Handle::try_current().map_err(|error| FerriError::backend(error.to_string()))?;
    let allocation = {
      let mut guard = state.write().await;
      guard.ensure_not_disposed()?;
      if !Arc::ptr_eq(permit, &guard.launch_permit(instance)) {
        return Err(allocation::Allocation::closed_error());
      }
      if guard.instance_is_live(instance) {
        return Ok(());
      }
      if guard.instances.contains_key(instance) {
        tracing::warn!(
          target: "ferridriver::state",
          instance,
          "browser instance is gone; relaunching",
        );
      }
      guard.check_cleanup_pending(instance)?;
      guard.prepare_allocation(instance)
    };
    allocation
      .spawn(&runtime, Arc::clone(state), instance.to_owned(), Some(held))
      .await
      .map_err(|error| FerriError::backend(format!("Browser initialization task stopped: {error}")))?
  }

  /// Launch or switch the browser instance backing `session` according to `request`.
  ///
  /// Pre-flight resolves and validates the target launch configuration before
  /// touching any live browser. When `request.preserve_state` is `true` and the
  /// instance is currently live, exports cookies, `localStorage`, context options,
  /// and active URL before evicting the old browser and restores them afterward.
  ///
  /// # Errors
  ///
  /// Returns an error if the requested browser/backend/headless combination is
  /// unsupported, the instance has unfinished cleanup, or launching fails.
  pub async fn launch_instance(
    state: &Arc<tokio::sync::RwLock<Self>>,
    session: &str,
    request: LaunchInstanceRequest,
  ) -> Result<LaunchInstanceOutcome> {
    Box::pin(Self::launch_instance_inner(state, session, request)).await
  }

  async fn launch_instance_inner(
    state: &Arc<tokio::sync::RwLock<Self>>,
    session: &str,
    request: LaunchInstanceRequest,
  ) -> Result<LaunchInstanceOutcome> {
    let (key, permit) = {
      let guard = state.read().await;
      guard.ensure_not_disposed()?;
      let key = guard.session_key(session);
      let permit = guard.launch_permit(&key.instance);
      (key, permit)
    };
    let instance = key.instance.to_string();
    let composite = key.to_composite();
    let held = Arc::clone(&permit).lock_owned().await;

    let new_override = RuntimeLaunchOverrides {
      browser_kind: request.browser_kind,
      backend_kind: request.backend_kind,
      headless: request.headless,
      channel: request.channel.clone(),
      executable_path: request.executable_path.clone(),
      user_data_dir: request.user_data_dir.clone(),
      args: request.args.clone(),
      force_launch: request.require_launched
        || request.executable_path.is_some()
        || request.user_data_dir.is_some()
        || !request.args.is_empty(),
    };

    let (preflight_spec, live_info) = {
      let guard = state.read().await;
      guard.ensure_not_disposed()?;
      if !Arc::ptr_eq(&permit, &guard.launch_permit(&instance)) {
        return Err(allocation::Allocation::closed_error());
      }
      let mut spec = guard.launch_spec_for(&instance);
      spec.runtime_override = Some(new_override.clone());
      let live_info = guard.instance_info(&instance).filter(|info| info.alive);
      (spec, live_info)
    };

    let (resolved_mode, effective) = Box::pin(preflight_spec.resolve_off_lock(&instance)).await?;
    if matches!(resolved_mode, ConnectMode::Launch) {
      validate_effective_launch(&effective)?;
    }

    if let Some(live) = live_info.as_ref()
      && matches_live_instance(live, &request, &resolved_mode, &effective)
    {
      return Ok(LaunchInstanceOutcome {
        info: live.clone(),
        relaunched: false,
        storage_restored: false,
        restored_url: None,
        warnings: Vec::new(),
      });
    }

    let mut warnings = Vec::new();
    let snapshot = if request.preserve_state && live_info.is_some() {
      Box::pin(snapshot_session_state(state, &key, &composite, &mut warnings)).await
    } else {
      PreservedSessionState::default()
    };

    Box::pin(Self::evict_and_relaunch(state, &instance, &permit, held, new_override)).await?;

    let (storage_restored, restored_url) = if request.preserve_state {
      Box::pin(restore_session_state(
        state,
        &composite,
        snapshot,
        request.restore_wait_until,
        &mut warnings,
      ))
      .await?
    } else {
      (false, None)
    };

    let info = {
      let guard = state.read().await;
      guard
        .instance_info(&instance)
        .ok_or_else(|| FerriError::backend(format!("instance '{instance}' disappeared after launch")))?
    };

    Ok(LaunchInstanceOutcome {
      info,
      relaunched: true,
      storage_restored,
      restored_url,
      warnings,
    })
  }

  async fn evict_and_relaunch(
    state: &Arc<tokio::sync::RwLock<Self>>,
    instance: &str,
    permit: &Arc<tokio::sync::Mutex<()>>,
    held: tokio::sync::OwnedMutexGuard<()>,
    new_override: RuntimeLaunchOverrides,
  ) -> Result<()> {
    let prev_override = {
      let mut guard = state.write().await;
      guard.ensure_not_disposed()?;
      if !Arc::ptr_eq(permit, &guard.launch_permit(instance)) {
        return Err(allocation::Allocation::closed_error());
      }
      guard.evict_instance(instance).await?;
      guard.check_cleanup_pending(instance)?;
      guard.runtime_overrides.insert(instance.to_owned(), new_override)
    };

    if let Err(err) = Box::pin(Self::ensure_instance_with_permit(state, instance, permit, held)).await {
      let mut guard = state.write().await;
      match prev_override {
        Some(prev) => {
          guard.runtime_overrides.insert(instance.to_owned(), prev);
        },
        None => {
          guard.runtime_overrides.remove(instance);
        },
      }
      return Err(err);
    }
    Ok(())
  }

  /// Convenience wrapper around [`Self::launch_instance`] that forces
  /// `request.preserve_state = true`.
  ///
  /// # Errors
  ///
  /// Propagates any error from [`Self::launch_instance`].
  pub async fn relaunch_instance_preserving_state(
    state: &Arc<tokio::sync::RwLock<Self>>,
    session: &str,
    mut request: LaunchInstanceRequest,
  ) -> Result<LaunchInstanceOutcome> {
    request.preserve_state = true;
    Box::pin(Self::launch_instance(state, session, request)).await
  }

  pub(super) fn prepare_allocation(&mut self, instance: &str) -> allocation::Start {
    let (generation, owner, completion) = self.begin_allocation(instance);
    allocation::Start {
      spec: self.launch_spec_for(instance),
      shutdown_generation: self.shutdown_generation,
      generation,
      owner,
      completion,
    }
  }

  pub(crate) fn start_owned(
    mut self,
    resources: Option<&crate::BrowserResources>,
  ) -> Result<impl std::future::Future<Output = Result<Arc<tokio::sync::RwLock<Self>>>> + Send + 'static> {
    self.ensure_not_disposed()?;
    let runtime = tokio::runtime::Handle::try_current().map_err(|error| FerriError::backend(error.to_string()))?;
    let allocation = self.prepare_allocation("default");
    let state = self.into_shared();
    if let Some(resources) = resources {
      resources.retain(Arc::clone(&state))?;
    }
    let completed = allocation.spawn(&runtime, Arc::clone(&state), "default".into(), None);
    Ok(async move {
      completed
        .await
        .map_err(|error| FerriError::backend(format!("Browser initialization task stopped: {error}")))??;
      Ok(state)
    })
  }

  pub(crate) fn ensure_not_disposed(&self) -> Result<()> {
    if self.disposed {
      Err(FerriError::target_closed(Some(
        "browser resources have been disposed".into(),
      )))
    } else {
      Ok(())
    }
  }

  pub(super) fn begin_allocation(
    &mut self,
    instance: &str,
  ) -> (u64, Arc<allocation::Allocation>, allocation::Completion) {
    let generation = self.next_instance_generation();
    let (allocation, completion) = allocation::Allocation::new();
    self.pending_cleanup.push((
      instance.to_owned(),
      PendingOwner::Allocation {
        generation,
        owner: Arc::clone(&allocation),
      },
    ));
    (generation, allocation, completion)
  }

  pub(super) async fn finish_allocation(
    state: &Arc<tokio::sync::RwLock<Self>>,
    instance: &str,
    shutdown_generation: u64,
    generation: u64,
    allocation: &allocation::Allocation,
    created: Result<allocation::ProducedInstance>,
  ) -> Result<()> {
    let adoption = {
      let mut guard = state.write().await;
      if guard.shutdown_generation != shutdown_generation || allocation.is_closing() {
        return Err(allocation::Allocation::closed_error());
      }
      Box::pin(guard.register_allocation(instance, generation, allocation, created)).await?
    };
    // Without the lock: a tab that does not answer holds up nobody else.
    let adopted = match adoption {
      Some(adoption) => Some(Box::pin(adoption.within(allocation)).await),
      None => None,
    };
    Box::pin(state.write().await.complete_install(instance, generation, adopted)).await
  }

  pub(super) async fn install_allocation(
    &mut self,
    instance: &str,
    generation: u64,
    allocation: &allocation::Allocation,
    created: Result<allocation::ProducedInstance>,
  ) -> Result<()> {
    let adoption = self
      .register_allocation(instance, generation, allocation, created)
      .await?;
    let adopted = match adoption {
      Some(adoption) => Some(Box::pin(adoption.within(allocation)).await),
      None => None,
    };
    self.complete_install(instance, generation, adopted).await
  }

  /// Take over the browser an allocation produced, in place of the one the
  /// instance had. What is left to do for it is to adopt its pages, if any.
  async fn register_allocation(
    &mut self,
    instance: &str,
    generation: u64,
    allocation: &allocation::Allocation,
    created: Result<allocation::ProducedInstance>,
  ) -> Result<Option<PageAdoption>> {
    let index = self.pending_instance_index(generation)?;
    let produced = match created {
      Ok(produced) => produced,
      Err(error) => {
        if !allocation.has_partial_resources() {
          self.pending_cleanup.swap_remove(index);
        }
        return Err(error);
      },
    };
    let launched = matches!(produced.mode, ConnectMode::Launch);
    let preserve_viewport = produced.adoption == Adoption::AsTheyAre
      || matches!(
        produced.mode,
        ConnectMode::WebDriver { .. } | ConnectMode::Device { .. }
      );
    self.pending_cleanup[index].1 = BrowserInstance {
      browser: allocation.take_browser().await?,
      contexts: HashMap::default(),
      adopting: Arc::default(),
      generation,
      refocus: crate::context::Refocus::default(),
      headless: allocation.is_headless(),
      browser_kind: produced.browser_kind,
      backend_kind: produced.backend_kind,
      channel: produced.channel,
      launched,
    }
    .into();
    Box::pin(self.replace_instance(instance, generation)).await?;
    if launched {
      Ok(None)
    } else {
      self.adoption(instance, generation, preserve_viewport).map(Some)
    }
  }

  /// Evict a dead entry, adopt existing pages when connecting, and
  /// register `browser` as `instance_name` with explicit metadata.
  #[cfg(test)]
  pub(super) fn install_instance_with_meta(
    &mut self,
    instance_name: &str,
    browser: AnyBrowser,
    meta: InstanceMeta,
    adopt_pages: bool,
    preserve_viewport: bool,
  ) -> impl std::future::Future<Output = Result<()>> {
    let generation = self.next_instance_generation();
    let backend_kind = browser.kind();
    // Registration must survive even when the returned future is never polled.
    self.pending_cleanup.push((
      instance_name.to_owned(),
      BrowserInstance {
        browser,
        contexts: HashMap::default(),
        adopting: Arc::default(),
        generation,
        refocus: crate::context::Refocus::default(),
        headless: meta.headless,
        browser_kind: meta.browser_kind,
        backend_kind,
        channel: meta.channel,
        launched: meta.launched,
      }
      .into(),
    ));
    self.finish_install_instance(instance_name, generation, adopt_pages, preserve_viewport)
  }

  /// Evict a dead entry, adopt existing pages when connecting, and
  /// register `browser` as `instance_name`.
  #[cfg(test)]
  pub(super) fn install_instance(
    &mut self,
    instance_name: &str,
    browser: AnyBrowser,
    adopt_pages: bool,
    preserve_viewport: bool,
  ) -> impl std::future::Future<Output = Result<()>> {
    let meta = InstanceMeta {
      browser_kind: self.browser_kind,
      headless: false,
      channel: None,
      launched: false,
    };
    self.install_instance_with_meta(instance_name, browser, meta, adopt_pages, preserve_viewport)
  }

  #[cfg(test)]
  async fn finish_install_instance(
    &mut self,
    instance_name: &str,
    generation: u64,
    adopt_pages: bool,
    preserve_viewport: bool,
  ) -> Result<()> {
    self.replace_instance(instance_name, generation).await?;
    let adopted = if adopt_pages {
      let adoption = self.adoption(instance_name, generation, preserve_viewport)?;
      Some(Box::pin(adoption.adopt()).await)
    } else {
      None
    };
    self.complete_install(instance_name, generation, adopted).await
  }

  /// Close the browser the instance has, to make room for the one of
  /// `generation`.
  async fn replace_instance(&mut self, instance_name: &str, generation: u64) -> Result<()> {
    if let Some(instance) = self.instances.remove(instance_name) {
      self.pending_cleanup.push((instance_name.to_owned(), instance.into()));
    }
    self
      .connected
      .store(!self.instances.is_empty(), std::sync::atomic::Ordering::Relaxed);
    self
      .cleanup_instances_except(Some(instance_name), Some(generation))
      .await
  }

  /// What adopting the pages of the browser of `generation` takes.
  fn adoption(&self, instance_name: &str, generation: u64, preserve_viewport: bool) -> Result<PageAdoption> {
    let index = self.pending_instance_index(generation)?;
    let instance = self.pending_cleanup[index]
      .1
      .instance()
      .ok_or_else(|| FerriError::invalid_state("browser is not ready for adoption"))?;
    let (viewport, defaults) = if preserve_viewport {
      (None, None)
    } else {
      let defaults = self
        .context_defaults
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
      (self.default_viewport.clone(), defaults)
    };
    Ok(PageAdoption {
      instance_name: instance_name.to_owned(),
      browser: instance.browser.clone(),
      adopting: Arc::clone(&instance.adopting),
      context: crate::context::ContextState::new("default".to_owned(), instance.refocus),
      viewport,
      defaults,
      no_defaults: self.context_defaults_policy == super::ContextDefaultsPolicy::Skip,
    })
  }

  /// Make the browser of `generation` the instance's, with the pages that
  /// were adopted, unless it was closed meanwhile.
  async fn complete_install(
    &mut self,
    instance_name: &str,
    generation: u64,
    adopted: Option<Result<crate::context::ContextState>>,
  ) -> Result<()> {
    let Ok(index) = self.pending_instance_index(generation) else {
      if let Some(Ok(context)) = adopted {
        context.pages.iter().for_each(AnyPage::dispose_local);
      }
      return Err(allocation::Allocation::closed_error());
    };
    if let Some(adopted) = adopted {
      let context = match adopted {
        Ok(context) => context,
        Err(error) => {
          return match self.cleanup_instances(Some(instance_name)).await {
            Ok(()) => Err(error),
            Err(cleanup) => Err(FerriError::backend(format!(
              "{error}; browser cleanup failed: {cleanup}"
            ))),
          };
        },
      };
      self
        .context_pages
        .set(&format!("{instance_name}:default"), &context.pages);
      if let Some(instance) = self.pending_cleanup[index].1.instance_mut() {
        instance.contexts.insert("default".to_owned(), context);
        instance.adopting = Arc::default();
      }
    }
    let (name, owner) = self.pending_cleanup.swap_remove(index);
    match owner {
      PendingOwner::Browser(instance) => {
        self.instances.insert(name, *instance);
        self.start_popup_pump(instance_name);
      },
      owner @ PendingOwner::Allocation { .. } => {
        self.pending_cleanup.push((name, owner));
        return Err(FerriError::invalid_state("browser is not ready for installation"));
      },
    }
    self.connected.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
  }

  fn pending_instance_index(&self, generation: u64) -> Result<usize> {
    self
      .pending_cleanup
      .iter()
      .position(|(_, instance)| instance.generation() == generation)
      .ok_or_else(|| FerriError::backend("incoming browser disappeared during installation"))
  }

  pub(super) fn check_cleanup_pending(&self, name: &str) -> Result<()> {
    if self.pending_cleanup.iter().any(|(pending, _)| pending == name) {
      return Err(FerriError::invalid_state(format!(
        "instance '{name}' has unfinished cleanup; retry closing it"
      )));
    }
    Ok(())
  }

  pub(super) async fn evict_instance(&mut self, instance_name: &str) -> Result<()> {
    if let Some(instance) = self.instances.remove(instance_name) {
      self.pending_cleanup.push((instance_name.to_owned(), instance.into()));
    }
    self.cleanup_instances(Some(instance_name)).await
  }

  pub(super) async fn cleanup_instances(&mut self, only: Option<&str>) -> Result<()> {
    self.cleanup_instances_except(only, None).await
  }

  async fn cleanup_instances_except(&mut self, only: Option<&str>, retained_generation: Option<u64>) -> Result<()> {
    let mut errors = Vec::new();
    let mut index = 0;
    while index < self.pending_cleanup.len() {
      let (name, instance) = &self.pending_cleanup[index];
      if only.is_some_and(|only| only != name) || retained_generation == Some(instance.generation()) {
        index += 1;
        continue;
      }
      let mut composites = Vec::new();
      if let Some(instance) = instance.instance() {
        composites.extend(instance.contexts.keys().map(|context| format!("{name}:{context}")));
        instance.drop_adopting();
        for context in instance.contexts.values() {
          for page in &context.pages {
            page.finish_screen_recording().await;
            page.dispose_local();
          }
        }
      }
      for composite in composites {
        self.purge_context_registries(&composite).await;
      }
      let (name, instance) = &mut self.pending_cleanup[index];
      let result = match instance {
        PendingOwner::Browser(instance) => {
          instance.contexts.clear();
          instance.browser.close().await
        },
        PendingOwner::Allocation { owner, .. } => owner.close().await,
      };
      match result {
        Ok(()) => {
          self.pending_cleanup.swap_remove(index);
        },
        Err(error) => {
          errors.push(format!("{name}: {error}"));
          index += 1;
        },
      }
    }
    if errors.is_empty() {
      Ok(())
    } else {
      Err(FerriError::backend(errors.join("; ")))
    }
  }
}

/// What an instance was launched pointing at, by instance name.
pub(super) type LaunchedProxies = Arc<std::sync::Mutex<rustc_hash::FxHashMap<String, LaunchedProxy>>>;

#[derive(Debug)]
pub(super) struct LaunchedProxy {
  pub(super) proxy: crate::options::ProxyConfig,
  /// Held, never read: the relay serves the browser until dropped.
  _relay: Option<Arc<crate::proxy_relay::ProxyRelay>>,
}

#[derive(Default)]
struct PreservedSessionState {
  own_opts: Option<crate::options::BrowserContextOptions>,
  url: Option<String>,
  storage: Option<serde_json::Value>,
}

fn matches_live_instance(
  live: &InstanceInfo,
  request: &LaunchInstanceRequest,
  resolved_mode: &ConnectMode,
  effective: &EffectiveLaunch,
) -> bool {
  if request.force_relaunch
    || request.executable_path.is_some()
    || !request.args.is_empty()
    || request.user_data_dir.is_some()
  {
    return false;
  }
  if request.require_launched && !live.launched {
    return false;
  }
  if live.browser_kind != effective.browser_kind {
    return false;
  }
  let backend_matches = live.backend_kind == effective.backend_kind
    || (!live.launched
      && request.backend_kind.is_none()
      && live.browser_kind == crate::options::BrowserKind::Chromium
      && matches!(live.backend_kind, BackendKind::CdpPipe | BackendKind::CdpWs));
  if !backend_matches {
    return false;
  }
  let target_headless = match resolved_mode {
    ConnectMode::Launch => effective.headless,
    ConnectMode::Device { headless, .. } => *headless,
    ConnectMode::ConnectUrl(_)
    | ConnectMode::ConnectUrlWith { .. }
    | ConnectMode::AutoConnect { .. }
    | ConnectMode::WebDriver { .. } => false,
  };
  if live.headless != target_headless {
    return false;
  }
  let target_channel = match resolved_mode {
    ConnectMode::Launch => effective.channel.as_deref(),
    ConnectMode::AutoConnect { channel, .. } => Some(channel.as_str()),
    _ => None,
  };
  live.channel.as_deref() == target_channel || (!live.launched && request.channel.is_none())
}

async fn snapshot_session_state(
  state: &Arc<tokio::sync::RwLock<BrowserState>>,
  key: &super::SessionKey,
  composite: &str,
  warnings: &mut Vec<String>,
) -> PreservedSessionState {
  let (own_opts, active_page, has_context) = {
    let guard = state.read().await;
    let own_opts = guard.own_context_options(composite);
    let ctx = guard
      .instances
      .get(&*key.instance)
      .and_then(|inst| inst.contexts.get(&*key.context));
    (own_opts, ctx.and_then(|c| c.active_page().cloned()), ctx.is_some())
  };

  let mut url = None;
  if let Some(page) = active_page {
    match page.url().await {
      Ok(found) => url = found,
      Err(err) => warnings.push(format!("failed to read active page URL before relaunch: {err}")),
    }
  }

  let mut storage = None;
  if has_context {
    let ctx_ref = crate::context::BrowserContext::new_async(Arc::clone(state), composite.to_owned()).await;
    match ctx_ref.storage_state().await {
      Ok(exported) => match serde_json::to_value(&exported) {
        Ok(val) => storage = Some(val),
        Err(err) => warnings.push(format!("failed to serialize storage state before relaunch: {err}")),
      },
      Err(err) => warnings.push(format!("failed to export storage state before relaunch: {err}")),
    }
  }

  PreservedSessionState { own_opts, url, storage }
}

async fn restore_session_state(
  state: &Arc<tokio::sync::RwLock<BrowserState>>,
  composite: &str,
  snapshot: PreservedSessionState,
  restore_wait_until: Option<crate::options::LoadState>,
  warnings: &mut Vec<String>,
) -> Result<(bool, Option<String>)> {
  if let Some(mut opts) = snapshot.own_opts {
    // Drop any static `storageState` input so opening the first page does not
    // clobber the live cookies/localStorage we captured right before relaunch.
    opts.storage_state = None;
    state.read().await.set_context_options(composite, opts);
  }

  let target_url = snapshot.url.filter(|url| is_restorable_url(url));
  let has_storage = snapshot.storage.as_ref().is_some_and(|val| {
    let has_cookies = val
      .get("cookies")
      .and_then(serde_json::Value::as_array)
      .is_some_and(|a| !a.is_empty());
    let has_origins = val
      .get("origins")
      .and_then(serde_json::Value::as_array)
      .is_some_and(|a| !a.is_empty());
    has_cookies || has_origins
  });

  if !has_storage && target_url.is_none() {
    return Ok((false, None));
  }

  let ctx_ref = crate::context::BrowserContext::new_async(Arc::clone(state), composite.to_owned()).await;
  // Open a tab FIRST so the browser stays at >= 1 tab while
  // `restore_storage_state` opens and closes its throwaway storage page.
  let page = ctx_ref.new_page().await?;

  let mut storage_restored = false;
  if has_storage && let Some(ref val) = snapshot.storage {
    match Box::pin(ctx_ref.restore_storage_state(val, false)).await {
      Ok(()) => storage_restored = true,
      Err(err) => warnings.push(format!("failed to restore storage state after relaunch: {err}")),
    }
  }

  let mut restored_url = None;
  if let Some(url) = target_url {
    let wait_until = restore_wait_until.unwrap_or(crate::options::LoadState::DomContentLoaded);
    match page.goto(&url).wait_until(wait_until).await {
      Ok(_) => restored_url = Some(url),
      Err(err) => warnings.push(format!("failed to restore URL '{url}' after relaunch: {err}")),
    }
  }

  Ok((storage_restored, restored_url))
}

/// Adopting the pages a browser has open, which takes no part of the state:
/// they are asked one after the other, and one may not answer.
struct PageAdoption {
  instance_name: String,
  browser: AnyBrowser,
  /// [`BrowserInstance::adopting`].
  adopting: Arc<std::sync::Mutex<Vec<AnyPage>>>,
  context: crate::context::ContextState,
  viewport: Option<crate::options::ViewportConfig>,
  defaults: Option<crate::options::BrowserContextOptions>,
  no_defaults: bool,
}

impl PageAdoption {
  /// [`Self::adopt`] in what is left of the time the connection may take.
  async fn within(self, allocation: &allocation::Allocation) -> Result<crate::context::ContextState> {
    let adopt = Box::pin(self.adopt());
    let Some(budget) = allocation.connection_budget() else {
      return adopt.await;
    };
    let adopted = budget.scope(budget.wait(adopt)).await;
    adopted.map_err(|error| error.error("adopting browser pages"))?
  }

  /// The default context of the browser, with the pages it has open.
  async fn adopt(self) -> Result<crate::context::ContextState> {
    // Adopt existing pages into the "default" context of this instance.
    // For launch mode, pages are created on demand by the caller (the
    // test runner creates isolated contexts, MCP creates pages lazily).
    //
    // An adopted page is emulated with the configured viewport, exactly
    // as a page this instance opened would be. The browser on the other
    // end of a discover command is one this config declares and both
    // sides share, not a stranger's: a browser reached through a
    // persistent profile comes up at whatever window bounds Chrome
    // restored from the profile's last run, so adopting a page without
    // emulating anything hands every later call that stale size.
    // `viewport: null` is how a config asks to leave it alone; the
    // explicit `connect` tool ([`BrowserState::connect_to_url`]) never touches
    // it, matching Playwright's `connectOverCDP`.
    //
    // A config with device or context options ([`BrowserState::set_context_defaults`])
    // gets all of them, not just the viewport: they are the options of the
    // default context's pages. Only those pages are adopted: a page of a
    // context another client made is that client's, so it is neither
    // emulated, listed by `context.pages()`, nor taken over as a blank page.
    // Without such options a page still gets the media emulation every page
    // gets, as Playwright's `connectOverCDP` gives the pages it attaches to.
    let instance = self.instance_name.as_str();
    let mut ctx = self.context;
    let existing_pages = Box::pin(self.browser.pages()).await?;
    for page in existing_pages {
      page.attach_listeners(
        Arc::clone(&ctx.console_log),
        Arc::clone(&ctx.network_log),
        Arc::clone(&ctx.dialog_log),
      );
      ctx.pages.push(page);
    }
    self
      .adopting
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone_from(&ctx.pages);
    if let Some(options) = &self.defaults {
      for page in &ctx.pages {
        // Boxed as `dyn`: the whole options path inlined into the launch
        // task's future overflows the compiler's `Send` check on it.
        let applied: std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + '_>> =
          Box::pin(page.apply_context_options(options));
        if let Err(e) = applied.await {
          tracing::warn!(
            target: "ferridriver::state",
            instance,
            error = %e,
            "could not apply the configured context options to an adopted page",
          );
        }
      }
    } else {
      for page in &ctx.pages {
        if let Some(vp) = &self.viewport
          && let Err(e) = page.emulate_viewport(vp).await
        {
          tracing::warn!(
            target: "ferridriver::state",
            instance,
            error = %e,
            "could not emulate the configured viewport on an adopted page",
          );
        }
        if !self.no_defaults
          && let Err(e) = page
            .emulate_context_media(crate::options::EmulateMediaOptions::default())
            .await
        {
          tracing::warn!(
            target: "ferridriver::state",
            instance,
            error = %e,
            "could not emulate the default media features on an adopted page",
          );
        }
      }
    }
    Ok(ctx)
  }
}

/// What becomes of the pages a browser that was attached to has open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Adoption {
  /// They get the configured viewport and context options.
  Emulated,
  /// They keep the size they have.
  AsTheyAre,
}

/// Immutable snapshot of the launch-relevant state, taken under a read
/// guard so the launch runs unlocked.
pub(super) struct LaunchSpec {
  pub(super) backend_kind: BackendKind,
  pub(super) browser_kind: crate::options::BrowserKind,
  pub(super) launch_timeout: Option<u64>,
  pub(super) connection_headers: Option<rustc_hash::FxHashMap<String, String>>,
  launch_env: rustc_hash::FxHashMap<String, String>,
  firefox_user_prefs: Option<rustc_hash::FxHashMap<String, serde_json::Value>>,
  chromium_sandbox: Option<bool>,
  headless: bool,
  chromium_path: String,
  explicit_executable_path: Option<String>,
  base_channel: Option<String>,
  user_data_dir: Option<String>,
  connect_mode: ConnectMode,
  base_args: Vec<String>,
  base_ignore_default_args: Option<crate::options::IgnoreDefaultArgs>,
  proxy: Option<crate::options::ProxyConfig>,
  launched_proxies: LaunchedProxies,
  default_viewport: Option<crate::options::ViewportConfig>,
  maximized_viewport: bool,
  pub(super) downloads_path: Option<std::path::PathBuf>,
  pub(super) no_defaults: bool,
  pub(super) adoption: Adoption,
  overrides_fn: Option<InstanceOverridesFn>,
  resolver_fn: Option<InstanceResolverFn>,
  pub(super) runtime_override: Option<RuntimeLaunchOverrides>,
}

/// One instance's launch inputs after per-instance overrides are applied
/// to the state's base plan.
#[derive(Debug)]
pub(super) struct EffectiveLaunch {
  pub(super) firefox_user_prefs: Option<rustc_hash::FxHashMap<String, serde_json::Value>>,
  pub(super) chromium_sandbox: Option<bool>,
  pub(super) backend_kind: BackendKind,
  pub(super) browser_kind: crate::options::BrowserKind,
  pub(super) channel: Option<String>,
  pub(super) launch_timeout: Option<u64>,
  pub(super) headless: bool,
  pub(super) chromium_path: String,
  pub(super) user_data_dir: Option<String>,
  pub(super) args: Vec<String>,
  pub(super) env: rustc_hash::FxHashMap<String, String>,
  pub(super) ignore_default_args: Option<crate::options::IgnoreDefaultArgs>,
  pub(super) proxy: Option<crate::options::ProxyConfig>,
  /// What the browser ends up pointed at: `proxy`, or the proxy an
  /// instance's own flags name.
  pub(super) launched_proxy: Option<crate::options::ProxyConfig>,
}

impl EffectiveLaunch {
  /// Refuse `ignoreDefaultArgs` on a backend that has no default switch
  /// list to drop.
  ///
  /// Only the Chromium launch path injects a switch set
  /// ([`CHROMIUM_SWITCHES`]); the Firefox and `WebKit` paths pass just the
  /// structural transport flags (`--remote-debugging-port`, `--profile`,
  /// `--inspector-pipe`, `--user-data-dir`), which are not defaults a
  /// caller may drop without breaking the connection. Saying so is the
  /// point: accepting the option and applying it nowhere is how a caller
  /// believes a switch was dropped when it never was.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::Unsupported`] naming the backend.
  pub(super) fn reject_ignore_default_args(&self, backend: &str) -> Result<()> {
    if self.ignore_default_args.is_none() {
      return Ok(());
    }
    Err(FerriError::unsupported(format!(
      "ignoreDefaultArgs is not supported on the {backend} backend: ferridriver injects no default \
       switch list there, only the transport flags the connection needs. Drop the option, or set it \
       on the Chromium instances only."
    )))
  }
}

impl LaunchSpec {
  /// Attach to the browser `mode` names, whatever the instance is configured
  /// to launch, and leave its windows as they are.
  pub(super) fn attach_to(&mut self, mode: ConnectMode) {
    // Only an endpoint that comes with its own headers is one the
    // configured headers were meant for.
    if !matches!(mode, ConnectMode::ConnectUrlWith { .. }) {
      self.connection_headers = None;
      self.backend_kind = BackendKind::CdpWs;
      self.browser_kind = crate::options::BrowserKind::Chromium;
      self.overrides_fn = None;
    }
    self.connect_mode = mode;
    self.resolver_fn = None;
    self.adoption = Adoption::AsTheyAre;
  }

  /// Resolve the connect mode and the effective launch inputs for
  /// `instance`.
  ///
  /// Both callbacks are operator-supplied and routinely spawn a
  /// subprocess or probe a TCP port, so they run on the blocking pool:
  /// on an async worker they stall unrelated tasks, and the args
  /// command for an operator-supplied gateway instance takes hundreds of ms.
  ///
  /// # Errors
  ///
  /// Propagates an overrides-callback error, which aborts the launch
  /// instead of silently starting an unconfigured browser.
  pub(super) async fn resolve_off_lock(&self, instance: &str) -> Result<(ConnectMode, EffectiveLaunch)> {
    let runtime = self.runtime_override.as_ref();
    let force_launch = runtime.is_some_and(|r| r.force_launch);
    let (overrides, mode) = self.run_callbacks(instance, force_launch).await?;
    let mode = if force_launch {
      ConnectMode::Launch
    } else {
      mode.unwrap_or_else(|| self.connect_mode.clone())
    };

    let selection = self.resolve_browser_selection(&overrides, runtime)?;
    let browser_kind = selection.browser;
    let switched_from_base = browser_kind != self.browser_kind;
    let runtime_switched_from_overrides = runtime
      .and_then(|r| r.browser_kind)
      .is_some_and(|kind| kind != overrides.kind.unwrap_or(self.browser_kind));

    let explicit_headless = runtime.and_then(|r| r.headless).or(overrides.headless);
    // What a browser cannot be launched as says nothing about one that is already running.
    let headless = if matches!(mode, ConnectMode::Launch) {
      self.resolve_headless(browser_kind, switched_from_base, explicit_headless)?
    } else {
      explicit_headless.unwrap_or(self.headless)
    };

    let mut args = if switched_from_base {
      Vec::new()
    } else {
      self.base_args.clone()
    };
    if !runtime_switched_from_overrides {
      args.extend(overrides.args);
    }
    if let Some(rt) = runtime {
      args.extend(rt.args.iter().cloned());
    }
    let channel_override = runtime.and_then(|r| r.channel.clone()).or_else(|| {
      (!runtime_switched_from_overrides)
        .then(|| overrides.channel.clone())
        .flatten()
    });
    let effective_channel = channel_override
      .clone()
      .or_else(|| (!switched_from_base).then(|| self.base_channel.clone()).flatten());

    let selection = if matches!(mode, ConnectMode::Launch) {
      selection.for_channel(effective_channel.as_deref())
    } else {
      selection.without_juggler()
    };
    self.apply_window_size_flags(&mode, browser_kind, selection.backend, &mut args);

    if browser_kind == crate::options::BrowserKind::Chromium && matches!(mode, ConnectMode::Launch) {
      check_chromium_channel(effective_channel.as_deref())?;
    }

    let chromium_path = self.resolve_executable_path(
      browser_kind,
      selection.backend,
      headless,
      switched_from_base,
      runtime_switched_from_overrides,
      overrides.executable_path.as_deref(),
      runtime.and_then(|r| r.executable_path.as_deref()),
      channel_override.as_deref(),
      effective_channel.as_deref(),
    );

    let user_data_dir = runtime
      .and_then(|r| r.user_data_dir.clone())
      .or_else(|| {
        (!runtime_switched_from_overrides)
          .then(|| overrides.user_data_dir.clone())
          .flatten()
      })
      .or_else(|| (!switched_from_base).then(|| self.user_data_dir.clone()).flatten());

    let ignore_default_args = (!runtime_switched_from_overrides)
      .then(|| overrides.ignore_default_args.clone())
      .flatten()
      .or_else(|| {
        (!switched_from_base)
          .then(|| self.base_ignore_default_args.clone())
          .flatten()
      });

    let mut env = self.launch_env.clone();
    env.extend(overrides.env);
    let effective = EffectiveLaunch {
      firefox_user_prefs: self.firefox_user_prefs.clone(),
      chromium_sandbox: self.chromium_sandbox,
      backend_kind: selection.backend,
      browser_kind,
      channel: effective_channel,
      launch_timeout: self.launch_timeout,
      headless,
      chromium_path,
      user_data_dir,
      args,
      env,
      ignore_default_args,
      proxy: self.proxy.clone(),
      launched_proxy: overrides.launched_proxy.or_else(|| self.proxy.clone()),
    };
    Ok((mode, effective))
  }

  async fn run_callbacks(
    &self,
    instance: &str,
    force_launch: bool,
  ) -> Result<(crate::options::InstanceOverrides, Option<ConnectMode>)> {
    let overrides_fn = self.overrides_fn.clone();
    let resolver_fn = if force_launch { None } else { self.resolver_fn.clone() };
    if overrides_fn.is_none() && resolver_fn.is_none() {
      return Ok((crate::options::InstanceOverrides::default(), None));
    }
    let name = instance.to_string();
    let joined = tokio::task::spawn_blocking(move || {
      let overrides = overrides_fn.map_or_else(|| Ok(crate::options::InstanceOverrides::default()), |f| f(&name));
      let mode = resolver_fn.and_then(|f| f(&name));
      (overrides, mode)
    })
    .await;
    match joined {
      Ok((Ok(overrides), mode)) => Ok((overrides, mode)),
      Ok((Err(message), _)) => Err(FerriError::backend(message)),
      Err(e) => Err(FerriError::backend(format!(
        "instance overrides/resolver task failed for '{instance}': {e}"
      ))),
    }
  }

  fn resolve_headless(
    &self,
    browser_kind: crate::options::BrowserKind,
    switched_from_base: bool,
    explicit_headless: Option<bool>,
  ) -> Result<bool> {
    match browser_kind {
      crate::options::BrowserKind::Safari => {
        let requested = explicit_headless.or_else(|| (!switched_from_base).then_some(self.headless));
        if requested == Some(true) {
          return Err(FerriError::unsupported("Safari does not support headless mode"));
        }
        Ok(false)
      },
      crate::options::BrowserKind::Lightpanda => {
        let requested = explicit_headless.or_else(|| (!switched_from_base).then_some(self.headless));
        if requested == Some(false) {
          return Err(FerriError::unsupported("Lightpanda is headless only"));
        }
        Ok(true)
      },
      _ => Ok(explicit_headless.unwrap_or(self.headless)),
    }
  }

  fn apply_window_size_flags(
    &self,
    mode: &ConnectMode,
    browser_kind: crate::options::BrowserKind,
    backend_kind: BackendKind,
    args: &mut Vec<String>,
  ) {
    // Match the browser window to the viewport unless the caller
    // already pinned a size or asked for a maximized window.
    if !matches!(mode, ConnectMode::Device { .. })
      && !matches!(
        browser_kind,
        crate::options::BrowserKind::Safari
          | crate::options::BrowserKind::Ladybird
          | crate::options::BrowserKind::Lightpanda
      )
      && backend_kind != BackendKind::WebKit
    {
      if self.maximized_viewport {
        if browser_kind == crate::options::BrowserKind::Chromium && !args.iter().any(|a| a == "--start-maximized") {
          args.push("--start-maximized".to_string());
        }
      } else if !args.iter().any(|a| a.starts_with("--window-size"))
        && let Some(ref vp) = self.default_viewport
      {
        args.push(format!("--window-size={},{}", vp.width, vp.height));
      }
    }
  }

  #[expect(
    clippy::too_many_arguments,
    reason = "layers runtime, instance-fn, explicit base, cached base, and channel resolution cleanly"
  )]
  fn resolve_executable_path(
    &self,
    browser_kind: crate::options::BrowserKind,
    backend_kind: BackendKind,
    headless: bool,
    switched_from_base: bool,
    runtime_switched_from_overrides: bool,
    override_executable_path: Option<&str>,
    runtime_executable_path: Option<&str>,
    channel_override: Option<&str>,
    effective_channel: Option<&str>,
  ) -> String {
    runtime_executable_path
      .map(str::to_owned)
      .or_else(|| {
        (!runtime_switched_from_overrides)
          .then(|| override_executable_path.map(str::to_owned))
          .flatten()
      })
      .unwrap_or_else(|| {
        if !switched_from_base
          && channel_override.is_none()
          && let Some(ref explicit) = self.explicit_executable_path
        {
          explicit.clone()
        } else if !switched_from_base
          && backend_kind == self.backend_kind
          && headless == self.headless
          && effective_channel == self.base_channel.as_deref()
        {
          self.chromium_path.clone()
        } else {
          browser_executable(browser_kind, backend_kind, headless, effective_channel)
        }
      })
  }

  fn resolve_browser_selection(
    &self,
    overrides: &crate::options::InstanceOverrides,
    runtime: Option<&RuntimeLaunchOverrides>,
  ) -> Result<crate::options::BrowserSelection> {
    let rt_kind = runtime.and_then(|r| r.browser_kind);
    let rt_backend = runtime.and_then(|r| r.backend_kind);
    let (sel_browser, sel_backend) = if let Some(kind) = rt_kind {
      let backend = rt_backend.or_else(|| {
        if overrides.kind == Some(kind) {
          overrides.backend
        } else if overrides.kind.is_none() && kind == self.browser_kind {
          overrides.backend.or(Some(self.backend_kind))
        } else {
          None
        }
      });
      (Some(kind), backend)
    } else if let Some(backend) = rt_backend {
      let browser = overrides.kind.or_else(|| {
        crate::options::BrowserSelection::resolve(Some(self.browser_kind), Some(backend))
          .ok()
          .map(|s| s.browser)
      });
      (browser, Some(backend))
    } else {
      (
        overrides
          .kind
          .or_else(|| overrides.backend.is_none().then_some(self.browser_kind)),
        overrides
          .backend
          .or_else(|| overrides.kind.is_none().then_some(self.backend_kind)),
      )
    };
    crate::options::BrowserSelection::resolve(sel_browser, sel_backend)
  }

  pub(super) fn record_launched_proxy(
    &self,
    instance: &str,
    proxy: Option<&crate::options::ProxyConfig>,
    relay: Option<Arc<crate::proxy_relay::ProxyRelay>>,
  ) {
    let mut launched = self
      .launched_proxies
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    match proxy {
      Some(proxy) => launched.insert(
        instance.to_string(),
        LaunchedProxy {
          proxy: proxy.clone(),
          _relay: relay,
        },
      ),
      None => launched.remove(instance),
    };
  }

  /// Point `eff` at a loopback relay when its proxy is one the browser
  /// cannot log in to. The relay has to outlive
  /// the launch, so it is handed back to be kept with the instance.
  pub(super) async fn relay_launch_proxy(
    &self,
    eff: &mut EffectiveLaunch,
  ) -> Result<Option<Arc<crate::proxy_relay::ProxyRelay>>> {
    let Some(proxy) = eff.proxy.as_ref().filter(|proxy| proxy.needs_relay(eff.backend_kind)) else {
      return Ok(None);
    };
    let relay = crate::proxy_relay::ProxyRelay::start(proxy).await?;
    eff.proxy = Some(relay.browser_proxy(proxy));
    Ok(Some(relay))
  }

  pub(super) async fn launch_browser(&self, eff: &EffectiveLaunch) -> Result<AnyBrowser> {
    if let Some(browser) = Box::pin(launch_with_own_launcher(eff)).await? {
      return Ok(browser);
    }
    match eff.backend_kind {
      BackendKind::CdpPipe | BackendKind::CdpWs => Box::pin(launch_chromium(eff)).await,
      #[cfg(feature = "webkit")]
      BackendKind::WebKit => Box::pin(launch_webkit(eff)).await,
      #[cfg(feature = "firefox")]
      BackendKind::Juggler => Box::pin(launch_playwright_firefox(eff)).await,
      #[cfg(feature = "webdriver")]
      BackendKind::Bidi => Box::pin(super::webdriver::launch_stock_firefox(eff)).await,
      #[cfg(feature = "webdriver")]
      BackendKind::WebDriver => Err(FerriError::unsupported(
        "Local Classic WebDriver launching currently requires Safari; use a WebDriver endpoint for other installed drivers",
      )),
      #[cfg(not(all(feature = "webkit", feature = "firefox", feature = "webdriver")))]
      left_out => Err(left_out.left_out()),
    }
  }
}

async fn launch_chromium(eff: &EffectiveLaunch) -> Result<AnyBrowser> {
  use crate::backend::cdp::CdpBrowser;
  let mut args = eff.args.clone();
  // A setting of the process on every engine that has one, so it is lowered
  // here rather than at context creation: a context that names no proxy of
  // its own inherits it.
  args.extend(
    eff
      .proxy
      .as_ref()
      .map_or_default(|proxy| proxy.launch_flags(eff.backend_kind)),
  );
  let flags = chrome_flags_with(
    eff.headless,
    &args,
    eff.ignore_default_args.as_ref(),
    eff.chromium_sandbox == Some(true),
  );
  let (path, env) = (&eff.chromium_path, &eff.env);
  let profile = eff.user_data_dir.as_deref().map(std::path::Path::new);
  let browser = match (eff.backend_kind, profile) {
    (BackendKind::CdpWs, Some(dir)) => Box::pin(CdpBrowser::launch_ws_with_flags_in_dir(path, &flags, dir, env)).await,
    (BackendKind::CdpWs, None) => Box::pin(CdpBrowser::launch_ws_with_flags(path, &flags, env)).await,
    (_, Some(dir)) => Box::pin(CdpBrowser::launch_pipe_with_flags_in_dir(path, &flags, dir, env)).await,
    (_, None) => Box::pin(CdpBrowser::launch_pipe_with_flags(path, &flags, env)).await,
  };
  Ok(AnyBrowser::Cdp(browser?))
}

/// The executable that was asked for, if one was.
fn named_executable(eff: &EffectiveLaunch) -> Option<std::path::PathBuf> {
  (!eff.chromium_path.is_empty()).then(|| std::path::PathBuf::from(&eff.chromium_path))
}

#[cfg(feature = "webkit")]
async fn launch_webkit(eff: &EffectiveLaunch) -> Result<AnyBrowser> {
  use crate::backend::webkit::{LaunchConfig, WebKitBrowser};
  eff.reject_ignore_default_args("webkit")?;
  let config = LaunchConfig {
    executable_path: named_executable(eff),
    headless: eff.headless,
    env: eff.env.clone(),
    user_data_dir: eff.user_data_dir.as_ref().map(std::path::PathBuf::from),
    extra_args: eff.args.clone(),
    proxy_server: eff.proxy.as_ref().map(crate::options::ProxyConfig::server_origin),
    proxy_bypass_list: eff.proxy.as_ref().and_then(crate::options::ProxyConfig::bypass_list),
  };
  Ok(AnyBrowser::WebKit(WebKitBrowser::launch(&config).await?))
}

#[cfg(feature = "firefox")]
async fn launch_playwright_firefox(eff: &EffectiveLaunch) -> Result<AnyBrowser> {
  use crate::backend::juggler::{JugglerBrowser, launcher::LaunchConfig};
  eff.reject_ignore_default_args("juggler")?;
  let config = LaunchConfig {
    executable_path: named_executable(eff),
    headless: eff.headless,
    args: eff.args.clone(),
    env: eff.env.clone(),
    user_data_dir: eff.user_data_dir.as_ref().map(std::path::PathBuf::from),
    firefox_user_prefs: eff.firefox_user_prefs.clone().unwrap_or_default(),
    timeout_ms: eff.launch_timeout,
  };
  Ok(AnyBrowser::Juggler(
    JugglerBrowser::launch(&config, eff.proxy.as_ref()).await?,
  ))
}

/// Launch a product that has a launcher of its own rather than the
/// backend's browser spawn; `None` for every other product.
pub(super) async fn launch_with_own_launcher(eff: &EffectiveLaunch) -> Result<Option<AnyBrowser>> {
  Ok(Some(match eff.browser_kind {
    #[cfg(feature = "webdriver")]
    crate::options::BrowserKind::Safari => super::webdriver::launch_safari(eff).await?,
    #[cfg(feature = "webdriver")]
    crate::options::BrowserKind::Ladybird => super::webdriver::launch_ladybird(eff).await?,
    crate::options::BrowserKind::Lightpanda => launch_lightpanda(eff).await?,
    _ => return Ok(None),
  }))
}

/// Lightpanda serves CDP itself; its arguments are `lightpanda serve`
/// options, and it has no window to show.
pub(super) async fn launch_lightpanda(eff: &EffectiveLaunch) -> Result<AnyBrowser> {
  eff.reject_ignore_default_args("lightpanda")?;
  if !eff.headless {
    return Err(FerriError::unsupported("Lightpanda is headless only"));
  }
  let binary = if eff.chromium_path.is_empty() {
    detect_lightpanda()?
  } else {
    eff.chromium_path.clone()
  };
  let browser = crate::backend::cdp::CdpBrowser::launch_lightpanda(
    std::path::Path::new(&binary),
    crate::backend::cdp::lightpanda::ServeOptions {
      proxy: eff.proxy.as_ref(),
      user_data_dir: eff.user_data_dir.as_deref().map(std::path::Path::new),
      args: &eff.args,
      env: &eff.env,
      timeout_ms: eff.launch_timeout.unwrap_or(30_000),
    },
  )
  .await?;
  Ok(AnyBrowser::Cdp(browser))
}

fn check_chromium_channel(channel: Option<&str>) -> Result<()> {
  match channel.filter(|channel| !is_chromium_channel(channel)) {
    Some(channel) => Err(FerriError::invalid_argument(
      "channel",
      format!("Unsupported chromium channel \"{channel}\""),
    )),
    None => Ok(()),
  }
}

/// The executable `backend` drives `kind` with, or nothing when its own
/// launcher finds it: Playwright's Firefox is another build than the stock
/// one.
pub(super) fn browser_executable(
  kind: crate::options::BrowserKind,
  backend: BackendKind,
  headless: bool,
  channel: Option<&str>,
) -> String {
  if backend == BackendKind::Juggler {
    return String::new();
  }
  match kind {
    crate::options::BrowserKind::Chromium => resolve_chromium_for_channel(headless, channel),
    crate::options::BrowserKind::Firefox => channel
      .and_then(super::discover::firefox_channel_path)
      .map(str::to_owned)
      .or_else(|| std::env::var("FIREFOX_PATH").ok())
      .or_else(|| detect_firefox().ok())
      .unwrap_or_else(|| "firefox".to_owned()),
    crate::options::BrowserKind::Safari => "/usr/bin/safaridriver".to_owned(),
    crate::options::BrowserKind::Ladybird => detect_ladybird().unwrap_or_default(),
    crate::options::BrowserKind::Lightpanda => detect_lightpanda().unwrap_or_default(),
    crate::options::BrowserKind::WebKit => String::new(),
  }
}

/// Ask a resolver about the full session key, then about the instance
/// half of a composite key (`"staging:default"` → `"staging"`).
pub(super) fn resolve_with_prefix(resolver: &InstanceResolverFn, instance_name: &str) -> Option<ConnectMode> {
  if let Some(mode) = resolver(instance_name) {
    return Some(mode);
  }
  let prefix = instance_name.split(':').next()?;
  if prefix == instance_name {
    return None;
  }
  resolver(prefix)
}

/// Attach to a browser someone else is running. CDP uses discovery for HTTP
/// endpoints; `BiDi` accepts either its direct WebSocket endpoint or a W3C
/// `WebDriver` endpoint that negotiates `webSocketUrl` during session creation.
pub(super) async fn connect_browser(
  mode: &ConnectMode,
  backend_kind: BackendKind,
  headers: Option<&rustc_hash::FxHashMap<String, String>>,
  args: &[String],
  downloads_path: Option<&std::path::Path>,
  no_defaults: bool,
) -> Result<AnyBrowser> {
  use crate::backend::cdp::CdpBrowser;

  // An endpoint's own `connectOptions.headers` win over the state-wide ones.
  let merged;
  let headers = match mode {
    ConnectMode::ConnectUrlWith { headers: Some(own), .. } => {
      let mut all = headers.cloned().unwrap_or_default();
      all.extend(own.iter().map(|(name, value)| (name.clone(), value.clone())));
      merged = all;
      Some(&merged)
    },
    _ => headers,
  };
  if let ConnectMode::Device { target, headless } = mode {
    return match target {
      crate::device::DeviceTarget::Android(options) => crate::android::launch(options, *headless, args).await,
      #[cfg(feature = "webdriver")]
      crate::device::DeviceTarget::Ios(options) => Box::pin(crate::ios::launch(options, *headless)).await,
      #[cfg(not(feature = "webdriver"))]
      crate::device::DeviceTarget::Ios(_) => Err(BackendKind::WebDriver.left_out()),
    };
  }
  #[cfg(feature = "webdriver")]
  if let Some(browser) = Box::pin(super::webdriver::connect(mode, backend_kind, headers)).await? {
    return Ok(browser);
  }
  if backend_kind.feature().is_some() || matches!(mode, ConnectMode::WebDriver { .. }) {
    return Err(backend_kind.left_out());
  }
  let ws_url = match mode {
    ConnectMode::ConnectUrl(url) | ConnectMode::ConnectUrlWith { url, .. }
      if url.starts_with("ws://") || url.starts_with("wss://") =>
    {
      url.clone()
    },
    ConnectMode::ConnectUrl(url) | ConnectMode::ConnectUrlWith { url, .. } => {
      discover_ws_with_headers(url, headers).await?
    },
    ConnectMode::AutoConnect { channel, user_data_dir } => discover_chrome_ws(channel, user_data_dir.as_deref())?,
    ConnectMode::Device { .. } | ConnectMode::WebDriver { .. } => {
      return Err(FerriError::unsupported(
        "WebDriver HTTP sessions require the BiDi backend",
      ));
    },
    ConnectMode::Launch => return Err(FerriError::backend("connect_browser called with Launch mode")),
  };
  Ok(AnyBrowser::Cdp(
    Box::pin(CdpBrowser::connect_with_options(
      &ws_url,
      &headers
        .into_iter()
        .flatten()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect(),
      downloads_path,
      no_defaults,
    ))
    .await?,
  ))
}
