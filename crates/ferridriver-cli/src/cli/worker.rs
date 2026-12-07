//! `ferridriver worker` arguments.

use clap::Args;

/// Arguments for the long-lived `ferridriver worker` daemon.
#[derive(Args, Debug, Clone)]
pub(crate) struct WorkerArgs {
  #[command(flatten)]
  pub config: super::ConfigSource,

  /// Speak NUL-delimited JSON frames over stdin/stdout (default when `--listen`
  /// is not set).
  #[arg(long, conflicts_with = "listen", help_heading = "Transport")]
  pub stdio: bool,

  /// Listen for NUL-delimited JSON connections on a TCP socket address
  /// (`127.0.0.1:9400`) or Unix domain socket (`unix:///path/to/worker.sock`).
  #[arg(long, value_name = "ADDR", help_heading = "Transport")]
  pub listen: Option<String>,

  /// Shared secret required as the first `worker.auth` command on `--listen`
  /// connections. Also read from `FERRIDRIVER_WORKER_TOKEN`.
  #[arg(long, value_name = "SECRET", help_heading = "Transport")]
  pub token: Option<String>,

  /// Maximum number of warm browser processes kept alive across fingerprints.
  #[arg(long, default_value_t = 4, value_name = "N", help_heading = "Pool")]
  pub max_browsers: usize,

  /// Recycle a warm browser after this many completed runs (`0` disables).
  #[arg(long, default_value_t = 100, value_name = "N", help_heading = "Pool")]
  pub max_runs: u64,

  /// Recycle a warm browser when sampled RSS exceeds this value in MiB (`0` disables).
  #[arg(long, default_value_t = 1536, value_name = "MB", help_heading = "Pool")]
  pub max_rss_mb: u64,

  /// Close idle warm browsers unused for longer than this many seconds (`0` disables).
  #[arg(long, default_value_t = 300, value_name = "SECS", help_heading = "Pool")]
  pub idle_timeout: u64,

  /// Drain in-flight jobs, close warm browsers, and exit when standard input closes.
  #[arg(long, help_heading = "Transport")]
  pub exit_with_stdin: bool,
}
