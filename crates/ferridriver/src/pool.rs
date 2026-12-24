//! Warm browser pool keeping pre-launched browser processes keyed by
//! [`LaunchFingerprint`] and handing out isolated ephemeral browser contexts
//! per job.
//!
//! Each acquired [`ContextLease`] receives a fresh incognito/ephemeral
//! [`BrowserContext`] (isolated cookies, storage, cache, permissions, and service
//! workers). Releasing the lease unconditionally closes the context within a
//! bounded timeout; if closing fails or times out, or if the browser exceeds
//! its configured run-count, age, or RSS limits, the parent browser instance is
//! marked tainted/retiring and recycled cleanly.

use std::collections::BTreeSet;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::browser::Browser;
use crate::browser_type::BrowserType;
use crate::context::BrowserContext;
use crate::error::{FerriError, Result};
use crate::options::{BrowserContextOptions, BrowserKind, LaunchOptions, ProxyConfig, spki_list_from_ca_certs};

const SPKI_FLAG_PREFIX: &str = "--ignore-certificate-errors-spki-list=";

/// Default maximum number of warm browser processes held by a pool.
pub const DEFAULT_MAX_BROWSERS: usize = 4;

/// Default maximum concurrent contexts allowed on a single warm browser.
pub const DEFAULT_MAX_CONTEXTS_PER_BROWSER: usize = 8;

/// Default number of completed context runs before a warm browser is recycled.
pub const DEFAULT_MAX_RUNS_PER_BROWSER: u64 = 100;

/// Default maximum age of a warm browser before recycling (30 minutes).
pub const DEFAULT_MAX_BROWSER_AGE: Duration = Duration::from_mins(30);

/// Default RSS ceiling in MiB before recycling a warm browser (1536 MiB).
pub const DEFAULT_MAX_BROWSER_RSS_MB: u64 = 1536;

/// Default idle TTL before an unused warm browser is closed (5 minutes).
pub const DEFAULT_IDLE_TTL: Duration = Duration::from_mins(5);

/// Default timeout for closing an ephemeral context on lease release.
pub const DEFAULT_CONTEXT_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Launch configuration key used to bucket warm browsers.
///
/// Two jobs with equal [`LaunchFingerprint`] values can share the same warm
/// browser process while remaining isolated in separate ephemeral
/// [`BrowserContext`]s. Any difference in launch-time flags (browser kind,
/// headless mode, browser-level proxy, extra CLI arguments, Chromium CA SPKI
/// allowlist, or executable path) produces a distinct bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchFingerprint {
  /// Browser engine (`chromium`, `firefox`, `webkit`, ...).
  pub browser: BrowserKind,
  /// Headless (`true`) vs headed (`false`) mode.
  pub headless: bool,
  /// Browser-level proxy configuration, if required at launch time.
  ///
  /// On Chromium, per-context proxies can be supplied on
  /// [`BrowserContextOptions::proxy`] instead so jobs with different proxies
  /// share one warm browser process.
  pub proxy: Option<ProxyConfig>,
  /// Extra browser command-line arguments.
  pub extra_args: Vec<String>,
  /// Deduplicated, sorted SHA-256 SPKI hashes (base64) for Chromium's
  /// `--ignore-certificate-errors-spki-list`.
  pub ca_spki_list: Vec<String>,
  /// Optional explicit path to the browser executable.
  pub executable_path: Option<PathBuf>,
}

impl Default for LaunchFingerprint {
  fn default() -> Self {
    Self {
      browser: BrowserKind::Chromium,
      headless: true,
      proxy: None,
      extra_args: Vec::new(),
      ca_spki_list: Vec::new(),
      executable_path: None,
    }
  }
}

impl Hash for LaunchFingerprint {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.browser.name().hash(state);
    self.headless.hash(state);
    match &self.proxy {
      Some(proxy) => {
        true.hash(state);
        proxy.server.hash(state);
        proxy.bypass.hash(state);
        proxy.username.hash(state);
        proxy.password.hash(state);
      },
      None => false.hash(state),
    }
    self.extra_args.hash(state);
    self.ca_spki_list.hash(state);
    self.executable_path.hash(state);
  }
}

impl LaunchFingerprint {
  /// Create a headless fingerprint for `browser`.
  #[must_use]
  pub fn new(browser: BrowserKind) -> Self {
    Self {
      browser,
      ..Self::default()
    }
  }

  /// Attach custom CA certificates (inline PEM or PEM file paths), resolving
  /// them into sorted, deduplicated SPKI hashes.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] if any CA entry cannot be read or
  /// parsed, or [`FerriError::Unsupported`] on non-Chromium browsers.
  pub fn with_ca_certs(mut self, ca_certs: &[String]) -> Result<Self> {
    if ca_certs.is_empty() {
      return Ok(self);
    }
    let hashes = spki_list_from_ca_certs(ca_certs)?;
    if self.browser != BrowserKind::Chromium {
      return Err(FerriError::unsupported(format!(
        "caCerts SPKI trust list is only supported on Chromium ({} does not accept \
         --ignore-certificate-errors-spki-list)",
        self.browser.name()
      )));
    }
    let mut set: BTreeSet<String> = self.ca_spki_list.into_iter().collect();
    set.extend(hashes);
    self.ca_spki_list = set.into_iter().collect();
    Ok(self)
  }

  /// Build [`LaunchOptions`] corresponding to this fingerprint.
  #[must_use]
  pub fn to_launch_options(&self) -> LaunchOptions {
    let mut args = self.extra_args.clone();
    if self.browser == BrowserKind::Chromium && !self.ca_spki_list.is_empty() {
      if let Some(existing) = args.iter_mut().find(|arg| arg.starts_with(SPKI_FLAG_PREFIX)) {
        let mut merged: BTreeSet<String> = existing
          .strip_prefix(SPKI_FLAG_PREFIX)
          .unwrap_or_default()
          .split(',')
          .filter(|s| !s.is_empty())
          .map(str::to_string)
          .collect();
        merged.extend(self.ca_spki_list.iter().cloned());
        let joined: Vec<&str> = merged.iter().map(String::as_str).collect();
        *existing = format!("{SPKI_FLAG_PREFIX}{}", joined.join(","));
      } else {
        args.push(format!("{SPKI_FLAG_PREFIX}{}", self.ca_spki_list.join(",")));
      }
    }
    LaunchOptions {
      headless: Some(self.headless),
      executable_path: self.executable_path.as_ref().map(|p| p.to_string_lossy().into_owned()),
      args,
      proxy: self.proxy.clone(),
      ..LaunchOptions::default()
    }
  }
}

/// Configuration for [`WarmBrowserPool`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserPoolConfig {
  /// Maximum warm browser processes kept alive across all fingerprints.
  pub max_browsers: usize,
  /// Maximum concurrent contexts allowed per warm browser process.
  pub max_contexts_per_browser: usize,
  /// Recycle a warm browser after this many completed context runs (`0` disables).
  pub max_runs_per_browser: u64,
  /// Recycle a warm browser after this lifetime (`Duration::ZERO` disables).
  pub max_browser_age: Duration,
  /// Recycle a warm browser when sampled RSS exceeds this value in MiB (`0` disables).
  pub max_browser_rss_mb: u64,
  /// Close idle warm browsers unused for longer than this duration (`Duration::ZERO` disables).
  pub idle_ttl: Duration,
  /// Maximum time allowed for [`BrowserContext::close`] on release before tainting the browser.
  pub context_close_timeout: Duration,
}

impl Default for BrowserPoolConfig {
  fn default() -> Self {
    Self {
      max_browsers: DEFAULT_MAX_BROWSERS,
      max_contexts_per_browser: DEFAULT_MAX_CONTEXTS_PER_BROWSER,
      max_runs_per_browser: DEFAULT_MAX_RUNS_PER_BROWSER,
      max_browser_age: DEFAULT_MAX_BROWSER_AGE,
      max_browser_rss_mb: DEFAULT_MAX_BROWSER_RSS_MB,
      idle_ttl: DEFAULT_IDLE_TTL,
      context_close_timeout: DEFAULT_CONTEXT_CLOSE_TIMEOUT,
    }
  }
}

/// Why a pooled browser instance was retired and closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecycleReason {
  MaxRuns,
  MaxRss,
  MaxAge,
  IdleTtl,
  ContextCloseTimeout,
  BrowserCrash,
  Tainted,
  Explicit,
  PoolEviction,
  Shutdown,
}

/// Lifecycle state of one warm browser slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserSlotState {
  Active,
  Retiring,
}

/// Point-in-time status of one warm browser instance in the pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSlotStats {
  pub instance_id: u64,
  pub browser: String,
  pub headless: bool,
  pub active_contexts: usize,
  pub total_runs: u64,
  pub age_ms: u64,
  pub idle_ms: u64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub rss_mb: Option<u64>,
  pub tainted: bool,
  pub state: BrowserSlotState,
  pub connected: bool,
}

/// Point-in-time statistics for [`WarmBrowserPool`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerStats {
  pub browsers: Vec<BrowserSlotStats>,
  pub active_browsers: usize,
  pub active_contexts: usize,
  pub total_runs: u64,
  pub total_launches: u64,
  pub total_recycles: u64,
}

// ── Internal backend abstraction (enables deterministic unit tests) ─────────

type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

trait PoolBackend: Send + Sync + 'static {
  type BrowserHandle: Clone + Send + Sync + 'static;
  type ContextHandle: Clone + Send + Sync + 'static;

  fn launch<'a>(&'a self, fingerprint: &'a LaunchFingerprint) -> BoxFut<'a, Result<Self::BrowserHandle>>;
  fn new_context<'a>(
    &'a self,
    browser: &'a Self::BrowserHandle,
    options: BrowserContextOptions,
  ) -> BoxFut<'a, Result<Self::ContextHandle>>;
  fn close_context<'a>(&'a self, context: &'a Self::ContextHandle) -> BoxFut<'a, Result<()>>;
  fn close_browser<'a>(&'a self, browser: &'a Self::BrowserHandle) -> BoxFut<'a, Result<()>>;
  fn is_connected(&self, browser: &Self::BrowserHandle) -> bool;
  fn sample_rss_mb(&self, _instance_id: u64, _active_browsers: usize) -> Option<u64> {
    None
  }
}

struct RealPoolBackend;

impl PoolBackend for RealPoolBackend {
  type BrowserHandle = Browser;
  type ContextHandle = BrowserContext;

  fn launch<'a>(&'a self, fingerprint: &'a LaunchFingerprint) -> BoxFut<'a, Result<Self::BrowserHandle>> {
    Box::pin(async move {
      let browser_type = BrowserType::of(fingerprint.browser);
      browser_type.launch().options(fingerprint.to_launch_options()).await
    })
  }

  fn new_context<'a>(
    &'a self,
    browser: &'a Self::BrowserHandle,
    options: BrowserContextOptions,
  ) -> BoxFut<'a, Result<Self::ContextHandle>> {
    Box::pin(async move { browser.new_context().options(options).await })
  }

  fn close_context<'a>(&'a self, context: &'a Self::ContextHandle) -> BoxFut<'a, Result<()>> {
    Box::pin(async move { context.close().await })
  }

  fn close_browser<'a>(&'a self, browser: &'a Self::BrowserHandle) -> BoxFut<'a, Result<()>> {
    Box::pin(async move { browser.close().await })
  }

  fn is_connected(&self, browser: &Self::BrowserHandle) -> bool {
    browser.is_connected()
  }

  fn sample_rss_mb(&self, _instance_id: u64, active_browsers: usize) -> Option<u64> {
    sample_descendant_rss_mb().map(|total| {
      let divisor = u64::try_from(active_browsers.max(1)).unwrap_or(1);
      total / divisor
    })
  }
}

/// Best-effort RSS sum in MiB of all descendant processes of the current
/// process, implemented purely in safe Rust.
fn sample_descendant_rss_mb() -> Option<u64> {
  #[cfg(target_os = "linux")]
  {
    linux_descendant_rss_mb(std::process::id())
  }
  #[cfg(target_os = "macos")]
  {
    macos_descendant_rss_mb(std::process::id())
  }
  #[cfg(not(any(target_os = "linux", target_os = "macos")))]
  {
    None
  }
}

#[cfg(target_os = "linux")]
fn linux_descendant_rss_mb(root_pid: u32) -> Option<u64> {
  // Return None if procfs is not accessible for the current process.
  let _ = std::fs::read_dir(format!("/proc/{root_pid}/task")).ok()?;
  let mut queue = vec![root_pid];
  let mut descendants = Vec::new();
  let mut visited = rustc_hash::FxHashSet::default();
  visited.insert(root_pid);

  while let Some(pid) = queue.pop() {
    let task_dir = format!("/proc/{pid}/task");
    let Ok(entries) = std::fs::read_dir(task_dir) else {
      continue;
    };
    for entry in entries.flatten() {
      let children_path = entry.path().join("children");
      let Ok(contents) = std::fs::read_to_string(children_path) else {
        continue;
      };
      for token in contents.split_whitespace() {
        if let Ok(child_pid) = token.parse::<u32>()
          && visited.insert(child_pid)
        {
          descendants.push(child_pid);
          queue.push(child_pid);
        }
      }
    }
  }

  if descendants.is_empty() {
    return Some(0);
  }

  let mut total_kib = 0u64;
  for pid in descendants {
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
      continue;
    };
    for line in status.lines() {
      if let Some(rest) = line.strip_prefix("VmRSS:")
        && let Some(kib_str) = rest.split_whitespace().next()
        && let Ok(kib) = kib_str.parse::<u64>()
      {
        total_kib = total_kib.saturating_add(kib);
        break;
      }
    }
  }
  Some(total_kib / 1024)
}

#[cfg(target_os = "macos")]
fn macos_descendant_rss_mb(root_pid: u32) -> Option<u64> {
  let output = std::process::Command::new("ps")
    .args(["-ax", "-o", "ppid=,pid=,rss="])
    .output()
    .ok()?;
  if !output.status.success() {
    return None;
  }
  let stdout = String::from_utf8_lossy(&output.stdout);
  let mut children_by_ppid: FxHashMap<u32, Vec<(u32, u64)>> = FxHashMap::default();
  for line in stdout.lines() {
    let mut parts = line.split_whitespace();
    let (Some(parent_str), Some(child_str), Some(rss_str)) = (parts.next(), parts.next(), parts.next()) else {
      continue;
    };
    let (Ok(parent_pid), Ok(child_pid), Ok(rss_kib)) = (
      parent_str.parse::<u32>(),
      child_str.parse::<u32>(),
      rss_str.parse::<u64>(),
    ) else {
      continue;
    };
    children_by_ppid
      .entry(parent_pid)
      .or_default()
      .push((child_pid, rss_kib));
  }

  let mut queue = vec![root_pid];
  let mut visited = rustc_hash::FxHashSet::default();
  visited.insert(root_pid);
  let mut total_kib = 0u64;
  while let Some(pid) = queue.pop() {
    if let Some(kids) = children_by_ppid.get(&pid) {
      for &(child_pid, rss_kib) in kids {
        if visited.insert(child_pid) {
          total_kib = total_kib.saturating_add(rss_kib);
          queue.push(child_pid);
        }
      }
    }
  }
  Some(total_kib / 1024)
}

// ── Generic Pool Core ───────────────────────────────────────────────────────

struct PooledBrowser<B: PoolBackend> {
  instance_id: u64,
  fingerprint: LaunchFingerprint,
  handle: B::BrowserHandle,
  launched_at: Instant,
  last_used_at: Instant,
  active_contexts: usize,
  runs_completed: u64,
  last_rss_mb: Option<u64>,
  tainted: bool,
  retiring: bool,
}

impl<B: PoolBackend> PooledBrowser<B> {
  fn recycle_reason(&self, config: &BrowserPoolConfig, now: Instant, connected: bool) -> Option<RecycleReason> {
    if !connected {
      return Some(RecycleReason::BrowserCrash);
    }
    if self.tainted {
      return Some(RecycleReason::Tainted);
    }
    if config.max_runs_per_browser > 0 && self.runs_completed >= config.max_runs_per_browser {
      return Some(RecycleReason::MaxRuns);
    }
    if !config.max_browser_age.is_zero() && now.saturating_duration_since(self.launched_at) >= config.max_browser_age {
      return Some(RecycleReason::MaxAge);
    }
    if config.max_browser_rss_mb > 0 && self.last_rss_mb.is_some_and(|rss| rss >= config.max_browser_rss_mb) {
      return Some(RecycleReason::MaxRss);
    }
    if self.active_contexts == 0
      && !config.idle_ttl.is_zero()
      && now.saturating_duration_since(self.last_used_at) >= config.idle_ttl
    {
      return Some(RecycleReason::IdleTtl);
    }
    None
  }

  fn to_stats(&self, now: Instant, connected: bool) -> BrowserSlotStats {
    let age_ms = u64::try_from(now.saturating_duration_since(self.launched_at).as_millis()).unwrap_or(u64::MAX);
    let idle_ms = if self.active_contexts > 0 {
      0
    } else {
      u64::try_from(now.saturating_duration_since(self.last_used_at).as_millis()).unwrap_or(u64::MAX)
    };
    BrowserSlotStats {
      instance_id: self.instance_id,
      browser: self.fingerprint.browser.name().to_string(),
      headless: self.fingerprint.headless,
      active_contexts: self.active_contexts,
      total_runs: self.runs_completed,
      age_ms,
      idle_ms,
      rss_mb: self.last_rss_mb,
      tainted: self.tainted,
      state: if self.retiring {
        BrowserSlotState::Retiring
      } else {
        BrowserSlotState::Active
      },
      connected,
    }
  }
}

struct PoolState<B: PoolBackend> {
  /// Active warm browsers keyed by `instance_id`.
  browsers: FxHashMap<u64, PooledBrowser<B>>,
  /// Browsers marked retiring that still have in-flight contexts; closed as
  /// soon as their last active context finishes.
  draining: FxHashMap<u64, PooledBrowser<B>>,
  shutting_down: bool,
  total_runs: u64,
  total_launches: u64,
  total_recycles: u64,
}

impl<B: PoolBackend> Default for PoolState<B> {
  fn default() -> Self {
    Self {
      browsers: FxHashMap::default(),
      draining: FxHashMap::default(),
      shutting_down: false,
      total_runs: 0,
      total_launches: 0,
      total_recycles: 0,
    }
  }
}

struct PoolInner<B: PoolBackend> {
  config: BrowserPoolConfig,
  backend: B,
  next_id: AtomicU64,
  state: Mutex<PoolState<B>>,
}

impl<B: PoolBackend> PoolInner<B> {
  fn new(config: BrowserPoolConfig, backend: B) -> Arc<Self> {
    Arc::new(Self {
      config,
      backend,
      next_id: AtomicU64::new(1),
      state: Mutex::new(PoolState::default()),
    })
  }

  fn lock_state(&self) -> std::sync::MutexGuard<'_, PoolState<B>> {
    self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  fn stats(&self) -> WorkerStats {
    let now = Instant::now();
    let state = self.lock_state();
    let mut slots: Vec<BrowserSlotStats> = state
      .browsers
      .values()
      .chain(state.draining.values())
      .map(|b| b.to_stats(now, self.backend.is_connected(&b.handle)))
      .collect();
    slots.sort_by_key(|s| s.instance_id);
    let active_contexts = slots.iter().map(|s| s.active_contexts).sum();
    let active_browsers = state.browsers.len();
    WorkerStats {
      browsers: slots,
      active_browsers,
      active_contexts,
      total_runs: state.total_runs,
      total_launches: state.total_launches,
      total_recycles: state.total_recycles,
    }
  }

  fn mark_tainted(&self, instance_id: u64) {
    let mut state = self.lock_state();
    if let Some(browser) = state.browsers.get_mut(&instance_id) {
      browser.tainted = true;
    } else if let Some(browser) = state.draining.get_mut(&instance_id) {
      browser.tainted = true;
    }
  }

  fn collect_expired_unlocked(
    &self,
    state: &mut PoolState<B>,
    now: Instant,
  ) -> Vec<(u64, B::BrowserHandle, RecycleReason)> {
    let mut to_retire = Vec::new();
    for (&id, slot) in &state.browsers {
      let connected = self.backend.is_connected(&slot.handle);
      if let Some(reason) = slot.recycle_reason(&self.config, now, connected) {
        to_retire.push((id, reason));
      }
    }

    let mut to_close = Vec::new();
    for (id, reason) in to_retire {
      if let Some(mut slot) = state.browsers.remove(&id) {
        slot.retiring = true;
        state.total_recycles = state.total_recycles.saturating_add(1);
        if slot.active_contexts == 0 {
          to_close.push((id, slot.handle, reason));
        } else {
          state.draining.insert(id, slot);
        }
      }
    }
    to_close
  }

  async fn close_handles(&self, handles: Vec<(u64, B::BrowserHandle, RecycleReason)>) {
    for (instance_id, handle, reason) in handles {
      tracing::debug!(
        target: "ferridriver::pool",
        instance_id,
        ?reason,
        "closing recycled warm browser"
      );
      if let Err(err) = self.backend.close_browser(&handle).await {
        tracing::warn!(
          target: "ferridriver::pool",
          instance_id,
          ?reason,
          error = %err,
          "error while closing recycled warm browser"
        );
      }
    }
  }

  async fn reap_expired(&self) -> usize {
    let to_close = {
      let mut state = self.lock_state();
      self.collect_expired_unlocked(&mut state, Instant::now())
    };
    let count = to_close.len();
    self.close_handles(to_close).await;
    count
  }

  async fn recycle_all(&self) -> usize {
    let (to_close, total) = {
      let mut state = self.lock_state();
      let ids: Vec<u64> = state.browsers.keys().copied().collect();
      let total = ids.len();
      let mut to_close = Vec::new();
      for id in ids {
        if let Some(mut slot) = state.browsers.remove(&id) {
          slot.retiring = true;
          state.total_recycles = state.total_recycles.saturating_add(1);
          if slot.active_contexts == 0 {
            to_close.push((id, slot.handle, RecycleReason::Explicit));
          } else {
            state.draining.insert(id, slot);
          }
        }
      }
      (to_close, total)
    };
    self.close_handles(to_close).await;
    total
  }

  async fn recycle_idle(&self) -> usize {
    let to_close = {
      let mut state = self.lock_state();
      let idle_ids: Vec<u64> = state
        .browsers
        .iter()
        .filter(|(_, slot)| slot.active_contexts == 0)
        .map(|(&id, _)| id)
        .collect();
      let mut to_close = Vec::new();
      for id in idle_ids {
        if let Some(mut slot) = state.browsers.remove(&id) {
          slot.retiring = true;
          state.total_recycles = state.total_recycles.saturating_add(1);
          to_close.push((id, slot.handle, RecycleReason::Explicit));
        }
      }
      to_close
    };
    let count = to_close.len();
    self.close_handles(to_close).await;
    count
  }

  async fn shutdown(&self) -> Result<()> {
    let to_close = {
      let mut state = self.lock_state();
      state.shutting_down = true;
      let mut to_close = Vec::new();
      for (id, slot) in state.browsers.drain() {
        to_close.push((id, slot.handle, RecycleReason::Shutdown));
      }
      for (id, slot) in state.draining.drain() {
        to_close.push((id, slot.handle, RecycleReason::Shutdown));
      }
      to_close
    };
    let mut first_err: Option<FerriError> = None;
    for (instance_id, handle, reason) in to_close {
      if let Err(err) = self.backend.close_browser(&handle).await {
        tracing::warn!(
          target: "ferridriver::pool",
          instance_id,
          ?reason,
          error = %err,
          "failed to close browser during pool shutdown"
        );
        if first_err.is_none() {
          first_err = Some(err);
        }
      }
    }
    match first_err {
      Some(err) => Err(err),
      None => Ok(()),
    }
  }

  fn evict_lru_idle_unlocked(state: &mut PoolState<B>) -> Option<(u64, B::BrowserHandle, RecycleReason)> {
    let evict_id = state
      .browsers
      .values()
      .filter(|slot| slot.active_contexts == 0)
      .min_by_key(|slot| slot.last_used_at)
      .map(|slot| slot.instance_id)?;
    let mut evicted = state.browsers.remove(&evict_id)?;
    evicted.retiring = true;
    state.total_recycles = state.total_recycles.saturating_add(1);
    Some((evict_id, evicted.handle, RecycleReason::PoolEviction))
  }

  async fn acquire_browser(&self, fingerprint: &LaunchFingerprint) -> Result<(u64, B::BrowserHandle)> {
    let now = Instant::now();
    let max_browsers = self.config.max_browsers.max(1);
    let max_contexts = self.config.max_contexts_per_browser.max(1);

    let (reused, to_close_first) = {
      let mut state = self.lock_state();
      if state.shutting_down {
        return Err(FerriError::closed("browser pool is shutting down"));
      }
      let mut to_close = self.collect_expired_unlocked(&mut state, now);

      let candidate_id = state
        .browsers
        .values()
        .filter(|slot| {
          slot.fingerprint == *fingerprint
            && !slot.tainted
            && !slot.retiring
            && slot.active_contexts < max_contexts
            && self.backend.is_connected(&slot.handle)
        })
        .min_by_key(|slot| (slot.active_contexts, slot.runs_completed))
        .map(|slot| slot.instance_id);

      if let Some(id) = candidate_id
        && let Some(slot) = state.browsers.get_mut(&id)
      {
        slot.active_contexts += 1;
        slot.last_used_at = now;
        (Some((id, slot.handle.clone())), to_close)
      } else {
        if state.browsers.len() >= max_browsers {
          if let Some(evicted) = Self::evict_lru_idle_unlocked(&mut state) {
            to_close.push(evicted);
          } else {
            return Err(FerriError::AtCapacity(format!(
              "browser pool at capacity ({max_browsers} busy browser(s)); cannot launch {}",
              fingerprint.browser.name()
            )));
          }
        }
        (None, to_close)
      }
    };

    self.close_handles(to_close_first).await;
    if let Some(hit) = reused {
      return Ok(hit);
    }

    let handle = self.backend.launch(fingerprint).await?;
    let instance_id = self.next_id.fetch_add(1, Ordering::Relaxed);
    let launched_at = Instant::now();

    let (close_if_shutdown, evicted_if_over) = {
      let mut state = self.lock_state();
      if state.shutting_down {
        (Some(handle.clone()), Vec::new())
      } else {
        let mut evicted = Vec::new();
        while state.browsers.len() >= max_browsers {
          let Some(item) = Self::evict_lru_idle_unlocked(&mut state) else {
            break;
          };
          evicted.push(item);
        }
        state.total_launches = state.total_launches.saturating_add(1);
        state.browsers.insert(
          instance_id,
          PooledBrowser {
            instance_id,
            fingerprint: fingerprint.clone(),
            handle: handle.clone(),
            launched_at,
            last_used_at: launched_at,
            active_contexts: 1,
            runs_completed: 0,
            last_rss_mb: None,
            tainted: false,
            retiring: false,
          },
        );
        (None, evicted)
      }
    };

    self.close_handles(evicted_if_over).await;
    if let Some(shutdown_handle) = close_if_shutdown {
      let _ = self.backend.close_browser(&shutdown_handle).await;
      return Err(FerriError::closed("browser pool is shutting down"));
    }
    Ok((instance_id, handle))
  }

  async fn acquire_context(
    self: &Arc<Self>,
    fingerprint: LaunchFingerprint,
    options: BrowserContextOptions,
  ) -> Result<LeaseInner<B>> {
    let (instance_id, browser) = self.acquire_browser(&fingerprint).await?;
    match self.backend.new_context(&browser, options).await {
      Ok(context) => Ok(LeaseInner {
        pool: Arc::clone(self),
        instance_id,
        browser,
        context,
        tainted_by_caller: AtomicBool::new(false),
        released: false,
      }),
      Err(err) => {
        self
          .finish_lease(instance_id, false, Some(RecycleReason::BrowserCrash))
          .await;
        Err(err)
      },
    }
  }

  async fn finish_lease(&self, instance_id: u64, count_as_run: bool, taint_reason: Option<RecycleReason>) {
    let now = Instant::now();
    let active_browsers = {
      let state = self.lock_state();
      state.browsers.len().max(1)
    };
    let sampled_rss = if self.config.max_browser_rss_mb > 0 {
      self.backend.sample_rss_mb(instance_id, active_browsers)
    } else {
      None
    };

    let to_close = {
      let mut state = self.lock_state();
      if count_as_run {
        state.total_runs = state.total_runs.saturating_add(1);
      }

      let mut to_close = Vec::new();
      if let Some(slot) = state.browsers.get_mut(&instance_id) {
        slot.active_contexts = slot.active_contexts.saturating_sub(1);
        if count_as_run {
          slot.runs_completed = slot.runs_completed.saturating_add(1);
        }
        slot.last_used_at = now;
        if sampled_rss.is_some() {
          slot.last_rss_mb = sampled_rss;
        }
        if taint_reason.is_some() {
          slot.tainted = true;
        }
        let connected = self.backend.is_connected(&slot.handle);
        let reason = taint_reason.or_else(|| slot.recycle_reason(&self.config, now, connected));
        if let Some(reason) = reason
          && let Some(mut retired) = state.browsers.remove(&instance_id)
        {
          retired.retiring = true;
          state.total_recycles = state.total_recycles.saturating_add(1);
          if retired.active_contexts == 0 {
            to_close.push((instance_id, retired.handle, reason));
          } else {
            state.draining.insert(instance_id, retired);
          }
        }
      } else if let Some(slot) = state.draining.get_mut(&instance_id) {
        slot.active_contexts = slot.active_contexts.saturating_sub(1);
        if count_as_run {
          slot.runs_completed = slot.runs_completed.saturating_add(1);
        }
        slot.last_used_at = now;
        if taint_reason.is_some() {
          slot.tainted = true;
        }
        if slot.active_contexts == 0
          && let Some(retired) = state.draining.remove(&instance_id)
        {
          to_close.push((
            instance_id,
            retired.handle,
            taint_reason.unwrap_or(RecycleReason::Explicit),
          ));
        }
      }
      to_close
    };

    self.close_handles(to_close).await;
  }

  async fn release_context(&self, instance_id: u64, context: &B::ContextHandle, tainted_by_caller: bool) -> Result<()> {
    let close_timeout = self.config.context_close_timeout;
    let close_res = if close_timeout.is_zero() {
      Ok(self.backend.close_context(context).await)
    } else {
      tokio::time::timeout(close_timeout, self.backend.close_context(context)).await
    };

    let (taint_reason, return_err) = match close_res {
      Ok(Ok(())) => (tainted_by_caller.then_some(RecycleReason::Tainted), None),
      Ok(Err(err)) => (Some(RecycleReason::BrowserCrash), Some(err)),
      Err(_) => (
        Some(RecycleReason::ContextCloseTimeout),
        Some(FerriError::timeout(
          "closing pooled browser context",
          u64::try_from(close_timeout.as_millis()).unwrap_or(u64::MAX),
        )),
      ),
    };

    self.finish_lease(instance_id, true, taint_reason).await;
    match return_err {
      Some(err) => Err(err),
      None => Ok(()),
    }
  }
}

impl<B: PoolBackend> Drop for PoolInner<B> {
  fn drop(&mut self) {
    let handles: Vec<B::BrowserHandle> = {
      let mut state = self.lock_state();
      state.shutting_down = true;
      let mut drained: Vec<B::BrowserHandle> = state.browsers.drain().map(|(_, slot)| slot.handle).collect();
      drained.extend(state.draining.drain().map(|(_, slot)| slot.handle));
      drained
    };
    if handles.is_empty() {
      return;
    }
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
      // Best-effort async close for any browsers not explicitly shut down.
      // Note: `RealPoolBackend`'s `Browser` also kills child process groups
      // on drop, so browser processes are never orphaned even without a runtime.
      for handle in handles {
        // Only spawn async close when `B` is owned; we cannot move `&self.backend`
        // into `'static`, so dropping `handle` directly triggers process teardown.
        rt.spawn(async move {
          drop(handle);
        });
      }
    }
  }
}

struct LeaseInner<B: PoolBackend> {
  pool: Arc<PoolInner<B>>,
  instance_id: u64,
  browser: B::BrowserHandle,
  context: B::ContextHandle,
  tainted_by_caller: AtomicBool,
  released: bool,
}

impl<B: PoolBackend> LeaseInner<B> {
  fn mark_tainted(&self) {
    self.tainted_by_caller.store(true, Ordering::Release);
    self.pool.mark_tainted(self.instance_id);
  }

  async fn release(mut self) -> Result<()> {
    self.released = true;
    let tainted = self.tainted_by_caller.load(Ordering::Acquire);
    self
      .pool
      .release_context(self.instance_id, &self.context, tainted)
      .await
  }
}

impl<B: PoolBackend> Drop for LeaseInner<B> {
  fn drop(&mut self) {
    if self.released {
      return;
    }
    self.released = true;
    let pool = Arc::clone(&self.pool);
    let instance_id = self.instance_id;
    let context = self.context.clone();
    let tainted = self.tainted_by_caller.load(Ordering::Acquire);
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
      rt.spawn(async move {
        let _ = pool.release_context(instance_id, &context, tainted).await;
      });
    } else {
      let mut state = pool.lock_state();
      if let Some(slot) = state.browsers.get_mut(&instance_id) {
        slot.active_contexts = slot.active_contexts.saturating_sub(1);
        slot.tainted = true;
      } else if let Some(slot) = state.draining.get_mut(&instance_id) {
        slot.active_contexts = slot.active_contexts.saturating_sub(1);
        slot.tainted = true;
      }
    }
  }
}

// ── Public WarmBrowserPool & ContextLease ───────────────────────────────────

/// Pool of warm launched browser processes that hands out isolated ephemeral
/// [`BrowserContext`] leases per job.
///
/// Cloning [`WarmBrowserPool`] is cheap and shares the same underlying pool.
#[derive(Clone)]
pub struct WarmBrowserPool {
  inner: Arc<PoolInner<RealPoolBackend>>,
}

impl std::fmt::Debug for WarmBrowserPool {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("WarmBrowserPool").finish_non_exhaustive()
  }
}

impl WarmBrowserPool {
  /// Create a new warm browser pool with `config`.
  #[must_use]
  pub fn new(config: BrowserPoolConfig) -> Self {
    Self {
      inner: PoolInner::new(config, RealPoolBackend),
    }
  }

  /// Active configuration of this pool.
  #[must_use]
  pub fn config(&self) -> &BrowserPoolConfig {
    &self.inner.config
  }

  /// Acquire an isolated ephemeral [`BrowserContext`] on a warm browser matching
  /// `fingerprint`, launching a new browser if no healthy warm match is
  /// available.
  ///
  /// Call [`ContextLease::release`] when the job completes so the context is
  /// closed promptly and recycling thresholds are checked synchronously.
  ///
  /// # Errors
  ///
  /// Returns an error if the pool is shutting down, at capacity with no idle
  /// browser to evict, or if launching the browser or creating the context
  /// fails.
  pub async fn acquire_context(
    &self,
    fingerprint: LaunchFingerprint,
    options: BrowserContextOptions,
  ) -> Result<ContextLease> {
    let inner = self.inner.acquire_context(fingerprint, options).await?;
    Ok(ContextLease { inner })
  }

  /// Recycle all currently pooled warm browsers. Idle browsers are closed
  /// immediately; browsers with active contexts are drained and closed as soon
  /// as their last lease is released. Returns the number of browsers scheduled
  /// for recycling.
  pub async fn recycle_all(&self) -> usize {
    self.inner.recycle_all().await
  }

  /// Close all currently idle warm browsers without disturbing active jobs.
  /// Returns the number of browsers closed.
  pub async fn recycle_idle(&self) -> usize {
    self.inner.recycle_idle().await
  }

  /// Reap any idle browsers that exceeded `idle_ttl`, `max_browser_age`,
  /// `max_runs_per_browser`, `max_browser_rss_mb`, or disconnected/tainted.
  pub async fn reap_expired(&self) -> usize {
    self.inner.reap_expired().await
  }

  /// Point-in-time snapshot of pool statistics.
  #[must_use]
  pub fn stats(&self) -> WorkerStats {
    self.inner.stats()
  }

  /// Stop accepting new leases and close every owned browser process cleanly.
  ///
  /// # Errors
  ///
  /// Returns the first close error encountered while shutting down browsers.
  pub async fn shutdown(&self) -> Result<()> {
    self.inner.shutdown().await
  }
}

impl Default for WarmBrowserPool {
  fn default() -> Self {
    Self::new(BrowserPoolConfig::default())
  }
}

/// Exclusive lease of an isolated ephemeral [`BrowserContext`] checked out from a
/// [`WarmBrowserPool`].
///
/// Always closes the underlying context when [`Self::release`] is called (or on
/// [`Drop`] as a safety net).
pub struct ContextLease {
  inner: LeaseInner<RealPoolBackend>,
}

impl std::fmt::Debug for ContextLease {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ContextLease")
      .field("context", self.context())
      .finish_non_exhaustive()
  }
}

impl ContextLease {
  /// The isolated ephemeral browser context for this job.
  #[must_use]
  pub fn context(&self) -> &BrowserContext {
    &self.inner.context
  }

  /// The parent warm browser handle hosting this context.
  #[must_use]
  pub fn browser(&self) -> &Browser {
    &self.inner.browser
  }

  /// Pool-assigned identifier of the parent warm browser instance.
  #[must_use]
  pub fn instance_id(&self) -> u64 {
    self.inner.instance_id
  }

  /// Mark the parent browser tainted so it will be recycled when this lease is
  /// released.
  pub fn mark_tainted(&self) {
    self.inner.mark_tainted();
  }

  /// Close the isolated context and return the slot to the pool.
  ///
  /// If closing fails or exceeds `context_close_timeout`, the parent browser is
  /// marked tainted and recycled.
  ///
  /// # Errors
  ///
  /// Returns an error if closing the context failed or timed out.
  pub async fn release(self) -> Result<()> {
    self.inner.release().await
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::atomic::AtomicUsize;

  #[derive(Clone, Debug)]
  struct MockBrowser {
    id: u64,
    connected: Arc<AtomicBool>,
  }

  #[derive(Clone, Debug)]
  struct MockContext {
    id: u64,
    closed: Arc<AtomicBool>,
  }

  #[derive(Default)]
  struct MockBehavior {
    fail_context_close: AtomicBool,
    delay_context_close_ms: AtomicU64,
    rss_mb: Mutex<Option<u64>>,
    next_browser_id: AtomicU64,
    next_context_id: AtomicU64,
    launches: AtomicUsize,
    browser_closes: AtomicUsize,
    context_closes: AtomicUsize,
  }

  #[derive(Clone, Default)]
  struct MockBackend {
    behavior: Arc<MockBehavior>,
  }

  impl MockBackend {
    fn set_rss_mb(&self, rss: Option<u64>) {
      *self.behavior.rss_mb.lock().unwrap() = rss;
    }

    fn launches(&self) -> usize {
      self.behavior.launches.load(Ordering::SeqCst)
    }

    fn browser_closes(&self) -> usize {
      self.behavior.browser_closes.load(Ordering::SeqCst)
    }

    fn context_closes(&self) -> usize {
      self.behavior.context_closes.load(Ordering::SeqCst)
    }
  }

  impl PoolBackend for MockBackend {
    type BrowserHandle = MockBrowser;
    type ContextHandle = MockContext;

    fn launch<'a>(&'a self, _fingerprint: &'a LaunchFingerprint) -> BoxFut<'a, Result<Self::BrowserHandle>> {
      Box::pin(async move {
        self.behavior.launches.fetch_add(1, Ordering::SeqCst);
        let id = self.behavior.next_browser_id.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(MockBrowser {
          id,
          connected: Arc::new(AtomicBool::new(true)),
        })
      })
    }

    fn new_context<'a>(
      &'a self,
      _browser: &'a Self::BrowserHandle,
      _options: BrowserContextOptions,
    ) -> BoxFut<'a, Result<Self::ContextHandle>> {
      Box::pin(async move {
        let id = self.behavior.next_context_id.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(MockContext {
          id,
          closed: Arc::new(AtomicBool::new(false)),
        })
      })
    }

    fn close_context<'a>(&'a self, context: &'a Self::ContextHandle) -> BoxFut<'a, Result<()>> {
      let delay_ms = self.behavior.delay_context_close_ms.load(Ordering::SeqCst);
      let fail = self.behavior.fail_context_close.load(Ordering::SeqCst);
      let closed = Arc::clone(&context.closed);
      let behavior = Arc::clone(&self.behavior);
      Box::pin(async move {
        if delay_ms > 0 {
          tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        closed.store(true, Ordering::SeqCst);
        behavior.context_closes.fetch_add(1, Ordering::SeqCst);
        if fail {
          Err(FerriError::backend("simulated context close failure"))
        } else {
          Ok(())
        }
      })
    }

    fn close_browser<'a>(&'a self, browser: &'a Self::BrowserHandle) -> BoxFut<'a, Result<()>> {
      let connected = Arc::clone(&browser.connected);
      let behavior = Arc::clone(&self.behavior);
      Box::pin(async move {
        connected.store(false, Ordering::SeqCst);
        behavior.browser_closes.fetch_add(1, Ordering::SeqCst);
        Ok(())
      })
    }

    fn is_connected(&self, browser: &Self::BrowserHandle) -> bool {
      browser.connected.load(Ordering::SeqCst)
    }

    fn sample_rss_mb(&self, _instance_id: u64, _active_browsers: usize) -> Option<u64> {
      *self.behavior.rss_mb.lock().unwrap()
    }
  }

  #[test]
  fn launch_fingerprint_hash_eq_and_spki_flag() {
    let mut a = LaunchFingerprint::new(BrowserKind::Chromium);
    a.extra_args = vec!["--disable-gpu".into()];
    a.ca_spki_list = vec!["hashA==".into(), "hashB==".into()];
    a.executable_path = Some(PathBuf::from("/usr/bin/chromium"));
    a.proxy = Some(ProxyConfig {
      server: "http://127.0.0.1:8080".into(),
      bypass: Some("localhost".into()),
      username: Some("u".into()),
      password: Some("p".into()),
    });

    let b = a.clone();
    assert_eq!(a, b);

    let mut map: FxHashMap<LaunchFingerprint, u32> = FxHashMap::default();
    map.insert(a.clone(), 1);
    assert_eq!(map.get(&b), Some(&1));

    let mut c = a.clone();
    c.headless = false;
    assert_ne!(a, c);
    assert_eq!(map.get(&c), None);

    let launch_opts = a.to_launch_options();
    assert_eq!(launch_opts.headless, Some(true));
    assert!(
      launch_opts
        .args
        .contains(&"--ignore-certificate-errors-spki-list=hashA==,hashB==".to_string())
    );
    assert_eq!(launch_opts.executable_path.as_deref(), Some("/usr/bin/chromium"));
  }

  #[tokio::test]
  async fn reuses_warm_browser_for_same_fingerprint_and_buckets_distinct_ones() {
    let backend = MockBackend::default();
    let pool = PoolInner::new(BrowserPoolConfig::default(), backend.clone());

    let fp_chrome = LaunchFingerprint::new(BrowserKind::Chromium);
    let fp_firefox = LaunchFingerprint::new(BrowserKind::Firefox);

    let lease1 = pool
      .acquire_context(fp_chrome.clone(), BrowserContextOptions::default())
      .await
      .unwrap();
    let b1_id = lease1.browser.id;
    let c1_id = lease1.context.id;
    lease1.release().await.unwrap();

    let lease2 = pool
      .acquire_context(fp_chrome, BrowserContextOptions::default())
      .await
      .unwrap();
    assert_eq!(lease2.browser.id, b1_id, "must reuse warm browser");
    assert_ne!(lease2.context.id, c1_id, "must create fresh ephemeral context");
    lease2.release().await.unwrap();

    let lease3 = pool
      .acquire_context(fp_firefox, BrowserContextOptions::default())
      .await
      .unwrap();
    assert_ne!(
      lease3.browser.id, b1_id,
      "distinct fingerprint launches distinct browser"
    );
    lease3.release().await.unwrap();

    assert_eq!(backend.launches(), 2);
    assert_eq!(backend.context_closes(), 3);
    let stats = pool.stats();
    assert_eq!(stats.active_browsers, 2);
    assert_eq!(stats.active_contexts, 0);
    assert_eq!(stats.total_runs, 3);
    assert_eq!(stats.total_launches, 2);

    pool.shutdown().await.unwrap();
    assert_eq!(backend.browser_closes(), 2);
  }

  #[tokio::test]
  async fn recycles_browser_after_max_runs() {
    let backend = MockBackend::default();
    let config = BrowserPoolConfig {
      max_runs_per_browser: 2,
      ..BrowserPoolConfig::default()
    };
    let pool = PoolInner::new(config, backend.clone());
    let fp = LaunchFingerprint::new(BrowserKind::Chromium);

    let l1 = pool
      .acquire_context(fp.clone(), BrowserContextOptions::default())
      .await
      .unwrap();
    let first_browser = l1.browser.id;
    l1.release().await.unwrap();

    let l2 = pool
      .acquire_context(fp.clone(), BrowserContextOptions::default())
      .await
      .unwrap();
    assert_eq!(l2.browser.id, first_browser);
    l2.release().await.unwrap();

    // After 2 runs, the first browser must have been recycled.
    assert_eq!(backend.browser_closes(), 1);
    assert_eq!(pool.stats().total_recycles, 1);

    let l3 = pool
      .acquire_context(fp, BrowserContextOptions::default())
      .await
      .unwrap();
    assert_ne!(l3.browser.id, first_browser);
    l3.release().await.unwrap();
    assert_eq!(backend.launches(), 2);

    pool.shutdown().await.unwrap();
  }

  #[tokio::test]
  async fn recycles_browser_on_context_close_timeout() {
    let backend = MockBackend::default();
    backend.behavior.delay_context_close_ms.store(80, Ordering::SeqCst);
    let config = BrowserPoolConfig {
      context_close_timeout: Duration::from_millis(20),
      ..BrowserPoolConfig::default()
    };
    let pool = PoolInner::new(config, backend.clone());
    let fp = LaunchFingerprint::new(BrowserKind::Chromium);

    let l1 = pool
      .acquire_context(fp.clone(), BrowserContextOptions::default())
      .await
      .unwrap();
    let first_browser = l1.browser.id;
    let err = l1.release().await.unwrap_err();
    assert!(matches!(err, FerriError::Timeout { .. }), "expected Timeout, got {err}");

    assert_eq!(backend.browser_closes(), 1, "timed-out context must recycle browser");
    assert_eq!(pool.stats().active_browsers, 0);

    backend.behavior.delay_context_close_ms.store(0, Ordering::SeqCst);
    let l2 = pool
      .acquire_context(fp, BrowserContextOptions::default())
      .await
      .unwrap();
    assert_ne!(l2.browser.id, first_browser);
    l2.release().await.unwrap();
    pool.shutdown().await.unwrap();
  }

  #[tokio::test]
  async fn recycles_browser_on_rss_and_age_and_crash() {
    let backend = MockBackend::default();
    let config = BrowserPoolConfig {
      max_browser_rss_mb: 500,
      max_browser_age: Duration::from_secs(600),
      ..BrowserPoolConfig::default()
    };
    let pool = PoolInner::new(config, backend.clone());
    let fp = LaunchFingerprint::new(BrowserKind::Chromium);

    // 1. RSS threshold triggers recycle.
    backend.set_rss_mb(Some(600));
    let l1 = pool
      .acquire_context(fp.clone(), BrowserContextOptions::default())
      .await
      .unwrap();
    let b1 = l1.browser.id;
    l1.release().await.unwrap();
    assert_eq!(backend.browser_closes(), 1);

    // 2. Disconnected / crashed browser triggers recycle on next acquire.
    backend.set_rss_mb(Some(100));
    let l2 = pool
      .acquire_context(fp.clone(), BrowserContextOptions::default())
      .await
      .unwrap();
    let b2 = l2.browser.id;
    assert_ne!(b2, b1);
    let b2_connected = Arc::clone(&l2.browser.connected);
    l2.release().await.unwrap();
    assert_eq!(backend.browser_closes(), 1);

    b2_connected.store(false, Ordering::SeqCst);
    let l3 = pool
      .acquire_context(fp, BrowserContextOptions::default())
      .await
      .unwrap();
    assert_ne!(l3.browser.id, b2);
    assert_eq!(backend.browser_closes(), 2);
    l3.release().await.unwrap();
    pool.shutdown().await.unwrap();
  }

  #[tokio::test]
  async fn max_browsers_evicts_lru_idle_and_recycle_all_drains_active() {
    let backend = MockBackend::default();
    let config = BrowserPoolConfig {
      max_browsers: 2,
      ..BrowserPoolConfig::default()
    };
    let pool = PoolInner::new(config, backend.clone());

    let l_chrome = pool
      .acquire_context(
        LaunchFingerprint::new(BrowserKind::Chromium),
        BrowserContextOptions::default(),
      )
      .await
      .unwrap();
    l_chrome.release().await.unwrap();

    let l_ff = pool
      .acquire_context(
        LaunchFingerprint::new(BrowserKind::Firefox),
        BrowserContextOptions::default(),
      )
      .await
      .unwrap();
    l_ff.release().await.unwrap();
    assert_eq!(pool.stats().active_browsers, 2);

    // Launching WebKit exceeds max_browsers=2 -> evicts LRU idle (Chromium).
    let l_wk = pool
      .acquire_context(
        LaunchFingerprint::new(BrowserKind::WebKit),
        BrowserContextOptions::default(),
      )
      .await
      .unwrap();
    assert_eq!(backend.browser_closes(), 1);

    // recycle_all while WebKit has an active context: Firefox closes now,
    // WebKit closes once its lease releases.
    let recycled = pool.recycle_all().await;
    assert_eq!(recycled, 2);
    assert_eq!(backend.browser_closes(), 2);

    l_wk.release().await.unwrap();
    assert_eq!(backend.browser_closes(), 3);
    assert_eq!(pool.stats().active_browsers, 0);
  }

  #[tokio::test]
  async fn idle_ttl_reaps_unused_browsers() {
    let backend = MockBackend::default();
    let config = BrowserPoolConfig {
      idle_ttl: Duration::from_millis(25),
      ..BrowserPoolConfig::default()
    };
    let pool = PoolInner::new(config, backend.clone());

    let lease = pool
      .acquire_context(
        LaunchFingerprint::new(BrowserKind::Chromium),
        BrowserContextOptions::default(),
      )
      .await
      .unwrap();
    lease.release().await.unwrap();
    assert_eq!(pool.stats().active_browsers, 1);

    tokio::time::sleep(Duration::from_millis(40)).await;
    let reaped = pool.reap_expired().await;
    assert_eq!(reaped, 1);
    assert_eq!(backend.browser_closes(), 1);
    assert_eq!(pool.stats().active_browsers, 0);
  }

  #[tokio::test]
  async fn dropping_lease_without_release_closes_context_asynchronously() {
    let backend = MockBackend::default();
    let pool = PoolInner::new(BrowserPoolConfig::default(), backend.clone());

    let lease = pool
      .acquire_context(
        LaunchFingerprint::new(BrowserKind::Chromium),
        BrowserContextOptions::default(),
      )
      .await
      .unwrap();
    let ctx_closed = Arc::clone(&lease.context.closed);
    drop(lease);

    for _ in 0..20 {
      if ctx_closed.load(Ordering::SeqCst) {
        break;
      }
      tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(ctx_closed.load(Ordering::SeqCst));
    assert_eq!(pool.stats().active_contexts, 0);
    pool.shutdown().await.unwrap();
  }
}
