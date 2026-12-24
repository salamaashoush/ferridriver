//! What the worker keeps between jobs: browsers, test workers, compiled specs and bytecode.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ferridriver::pool::{BrowserPoolConfig, WarmBrowserPool};
use ferridriver_config::FerridriverConfig;
use ferridriver_script::{BytecodeCacheConfig, ScriptBytecodeCache, default_runtime_tag};
use rustc_hash::FxHashMap;
use tokio::sync::Notify;

use super::wire::StatsPayload;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct WarmWorkerKey {
  pub(super) slot: usize,
  pub(super) browser: &'static str,
  pub(super) headless: bool,
}

/// A spec and what of a job its plan is made with.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct SpecPlanKey {
  pub(super) spec: PathBuf,
  pub(super) work_dir: PathBuf,
  pub(super) browser: &'static str,
  pub(super) headless: bool,
}

pub(super) struct CachedSpecPlan {
  /// The variables of the job it was made for, which its VMs run with.
  pub(super) env: std::collections::BTreeMap<String, String>,
  pub(super) plan: ferridriver_test::model::TestPlan,
  pub(super) session_pool: Arc<ferridriver_testjs::SessionPool>,
}

pub(super) struct WorkerState {
  pub(super) config: FerridriverConfig,
  pub(super) pool: WarmBrowserPool,
  pub(super) warm_workers:
    tokio::sync::Mutex<FxHashMap<WarmWorkerKey, Arc<tokio::sync::Mutex<ferridriver_test::worker::WarmWorker>>>>,
  pub(super) spec_plans: tokio::sync::Mutex<FxHashMap<SpecPlanKey, CachedSpecPlan>>,
  pub(super) bytecode_cache: ScriptBytecodeCache,
  pub(super) runtime_tag: String,
  started_at: Instant,
  draining: AtomicBool,
  in_flight: AtomicUsize,
  drained: Notify,
  pub(super) shutdown: Notify,
}

impl WorkerState {
  pub(super) fn new(config: FerridriverConfig, pool_config: BrowserPoolConfig) -> Arc<Self> {
    Arc::new(Self {
      config,
      pool: WarmBrowserPool::new(pool_config),
      warm_workers: tokio::sync::Mutex::new(FxHashMap::default()),
      spec_plans: tokio::sync::Mutex::new(FxHashMap::default()),
      bytecode_cache: ScriptBytecodeCache::new(BytecodeCacheConfig::default()),
      runtime_tag: default_runtime_tag(),
      started_at: Instant::now(),
      draining: AtomicBool::new(false),
      in_flight: AtomicUsize::new(0),
      drained: Notify::new(),
      shutdown: Notify::new(),
    })
  }

  pub(super) async fn shutdown_warm_workers(&self) {
    let workers: Vec<Arc<tokio::sync::Mutex<ferridriver_test::worker::WarmWorker>>> = {
      let mut guard = self.warm_workers.lock().await;
      guard.drain().map(|(_, w)| w).collect()
    };
    for worker_lock in workers {
      match Arc::try_unwrap(worker_lock) {
        Ok(mutex) => {
          let warm = mutex.into_inner();
          if let Err(err) = warm.shutdown().await {
            tracing::warn!(target: "ferridriver::worker", error = %err, "warm test worker shutdown error");
          }
        },
        Err(worker_lock) => {
          let mut warm = worker_lock.lock().await;
          if let Err(err) = warm.recycle_browser().await {
            tracing::warn!(target: "ferridriver::worker", error = %err, "warm test worker recycle error during shutdown");
          }
        },
      }
    }

    let pools: Vec<Arc<ferridriver_testjs::SessionPool>> = {
      let mut guard = self.spec_plans.lock().await;
      guard.drain().map(|(_, cached)| cached.session_pool).collect()
    };
    for session_pool in pools {
      if let Err(error) = session_pool.teardown().await {
        tracing::warn!(target: "ferridriver::worker", "{error}");
      }
    }
  }

  fn uptime_ms(&self) -> u64 {
    u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
  }

  pub(super) fn is_draining(&self) -> bool {
    self.draining.load(Ordering::Acquire)
  }

  pub(super) fn begin_shutdown(&self) {
    self.draining.store(true, Ordering::Release);
    self.shutdown.notify_waiters();
  }

  pub(super) async fn wait_for_drain(&self) {
    loop {
      let notified = self.drained.notified();
      if self.in_flight.load(Ordering::Acquire) == 0 {
        return;
      }
      notified.await;
    }
  }

  pub(super) fn stats_payload(&self) -> StatsPayload {
    let pool_stats = self.pool.stats();
    let cache_stats = self.bytecode_cache.stats();
    StatsPayload {
      browsers: pool_stats.browsers,
      total_runs: pool_stats.total_runs,
      cache_hits: cache_stats.hits,
      cache_misses: cache_stats.misses,
      cache_evictions: cache_stats.evictions,
      cache_entries: cache_stats.entries,
      cache_bytes: cache_stats.bytes,
      uptime_ms: self.uptime_ms(),
    }
  }
}

pub(super) struct InFlightGuard {
  state: Arc<WorkerState>,
}

impl InFlightGuard {
  pub(super) fn acquire(state: &Arc<WorkerState>) -> Self {
    state.in_flight.fetch_add(1, Ordering::AcqRel);
    Self {
      state: Arc::clone(state),
    }
  }
}

impl Drop for InFlightGuard {
  fn drop(&mut self) {
    if self.state.in_flight.fetch_sub(1, Ordering::AcqRel) == 1 {
      self.state.drained.notify_waiters();
    }
  }
}

pub(super) fn spawn_idle_reaper(state: Arc<WorkerState>, idle_timeout_secs: u64) -> tokio::task::JoinHandle<()> {
  tokio::spawn(async move {
    if idle_timeout_secs == 0 {
      return;
    }
    let interval_secs = (idle_timeout_secs / 2).clamp(5, 30);
    let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
    ticker.tick().await;
    loop {
      tokio::select! {
        _ = ticker.tick() => {
          let reaped = state.pool.reap_expired().await;
          if reaped > 0 {
            tracing::debug!(target: "ferridriver::worker", reaped, "reaped expired warm browsers");
          }
        }
        () = state.shutdown.notified() => break,
      }
    }
  })
}
