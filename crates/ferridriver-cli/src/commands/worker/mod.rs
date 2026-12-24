//! `ferridriver worker` — long-lived daemon with a warm browser pool and
//! content-addressed `QuickJS` bytecode cache over NUL-delimited JSON.
//!
//! Every request is a UTF-8 JSON [`WorkerCommand`] terminated by a single NUL
//! (`\x00`) byte. While a command runs, the worker emits zero or more
//! [`WorkerFrame::Event`] frames (console output, browser actions) followed by
//! exactly one [`WorkerFrame::Response`] echoing the originating command `id`.
//!
//! In `--stdio` mode, stdout carries protocol frames exclusively via
//! [`tokio::io::stdout`]; diagnostics go to stderr / tracing.

mod audit;
mod heap_check;
mod observe;
mod run_script;
mod run_test;
mod serve;
mod warm;
mod wire;

use std::sync::Arc;
use std::time::Duration;

use ferridriver::pool::BrowserPoolConfig;
use ferridriver_config::FerridriverConfig;

use crate::cli;

use serve::{run_listener, run_stdio};
use warm::{WorkerState, spawn_idle_reaper};

const fn default_true() -> bool {
  true
}

pub(crate) async fn run(config: FerridriverConfig, args: cli::WorkerArgs) -> anyhow::Result<()> {
  let pool_config = BrowserPoolConfig {
    max_browsers: args.max_browsers.max(1),
    max_runs_per_browser: args.max_runs,
    max_browser_rss_mb: args.max_rss_mb,
    idle_ttl: Duration::from_secs(args.idle_timeout),
    ..BrowserPoolConfig::default()
  };
  let state = WorkerState::new(config, pool_config);

  let reaper = spawn_idle_reaper(Arc::clone(&state), args.idle_timeout);

  let result = if let Some(listen_addr) = args.listen.as_deref() {
    let token = args
      .token
      .or_else(|| std::env::var("FERRIDRIVER_WORKER_TOKEN").ok().filter(|t| !t.is_empty()))
      .map(Arc::<str>::from);
    Box::pin(run_listener(
      Arc::clone(&state),
      listen_addr,
      token,
      args.exit_with_stdin,
    ))
    .await
  } else {
    Box::pin(run_stdio(Arc::clone(&state))).await
  };

  state.begin_shutdown();
  reaper.abort();
  state.wait_for_drain().await;
  state.shutdown_warm_workers().await;
  if let Err(err) = state.pool.shutdown().await {
    tracing::warn!(target: "ferridriver::worker", error = %err, "worker browser pool shutdown error");
  }
  result
}

#[cfg(test)]
mod tests;
