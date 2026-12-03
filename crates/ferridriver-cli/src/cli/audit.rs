//! `ferridriver audit` arguments.

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};
use ferridriver::ferridriver_perf::ScoringPreset;

#[expect(
  clippy::struct_excessive_bools,
  reason = "clap derives one independent `--flag` per bool; folding them into enums would change the command line"
)]
#[derive(Args)]
pub(crate) struct AuditArgs {
  #[command(flatten)]
  pub config: super::ConfigSource,

  #[command(subcommand)]
  pub subcommand: Option<AuditSubcommand>,

  /// URL to audit. Optional when auditing a live `--session` page's current URL
  /// or invoking an offline subcommand (`trace`, `heap`).
  pub url: Option<String>,

  /// Lighthouse scoring and Lantern throttling preset (`mobile` or `desktop`).
  #[arg(long, value_enum, default_value = "mobile", help_heading = "Audit")]
  pub preset: AuditPreset,

  /// Comma-separated categories to run (`performance,accessibility,best-practices,seo`).
  /// Defaults to all four categories.
  #[arg(long, value_delimiter = ',', value_name = "LIST", help_heading = "Audit")]
  pub categories: Vec<String>,

  /// Collect V8 JS and Blink CSS coverage for `UnusedJavaScript` and `UnusedCSS` insights.
  #[arg(long, help_heading = "Audit")]
  pub coverage: bool,

  /// Enable Blink CSS selector statistics for the `SlowCSSSelector` insight.
  #[arg(long, help_heading = "Audit")]
  pub selector_stats: bool,

  /// Force reload before auditing (default when auditing an active `--session` page
  /// with performance enabled).
  #[arg(long, help_heading = "Audit")]
  pub reload: bool,

  /// CI quality budget assertions, repeatable or comma-separated
  /// (e.g. `performance=90,accessibility=95,lcp=2500,fcp=1800,tbt=200,cls=0.1,a11y-violations=0`).
  /// Exits with status 1 when any budget fails.
  #[arg(long, value_delimiter = ',', value_name = "SPEC", help_heading = "Audit")]
  pub budget: Vec<String>,

  /// Output format (`terminal`, `markdown`, `json`, `html`).
  /// Defaults to `terminal` (or `json` when `--json` is passed).
  #[arg(
    id = "format",
    long = "format",
    value_parser = ["terminal", "markdown", "json", "html"],
    help_heading = "Output"
  )]
  pub format: Option<String>,

  /// Write rendered report to a file instead of stdout.
  #[arg(short = 'o', long, value_name = "PATH", help_heading = "Output")]
  pub output: Option<PathBuf>,

  /// Save raw Chrome performance trace JSON to disk.
  #[arg(long, value_name = "PATH", help_heading = "Output")]
  pub save_trace: Option<PathBuf>,

  /// Browser to launch (`chromium`, `firefox`, `webkit`). Defaults to Chromium.
  #[arg(long, conflicts_with_all = ["session", "instance"], help_heading = "Browser")]
  pub browser: Option<ferridriver::options::BrowserKind>,

  /// Show the browser window instead of running headless.
  #[arg(long, conflicts_with = "session", help_heading = "Browser")]
  pub headed: bool,

  /// Playwright storage-state JSON file (cookies + localStorage) for authenticated audits.
  #[arg(long, value_name = "PATH", conflicts_with = "session", help_heading = "Browser")]
  pub storage_state: Option<PathBuf>,

  /// Configured `[browser]` instance from `ferridriver.toml`.
  #[arg(long, conflicts_with = "session", help_heading = "Browser")]
  pub instance: Option<String>,

  /// Audit a live named session instead of launching a browser.
  #[arg(long, short = 's', conflicts_with = "instance", help_heading = "Browser")]
  pub session: Option<String>,

  /// Browser context within `--session`. Defaults to the session's default context.
  #[arg(long, requires = "session", help_heading = "Browser")]
  pub context: Option<String>,
}

#[derive(Subcommand)]
pub(crate) enum AuditSubcommand {
  /// Analyse a saved raw Chrome performance trace JSON file completely offline
  /// (no browser launched).
  #[command(after_help = "Examples:\n  \
    ferridriver audit trace trace.json\n  \
    ferridriver audit trace trace.json --preset desktop --insight RenderBlocking\n  \
    ferridriver audit trace trace.json --format json -o perf.json")]
  Trace(AuditTraceArgs),

  /// Inspect a V8 `.heapsnapshot` or diff two snapshots for memory leaks
  /// completely offline (no browser launched).
  #[command(after_help = "Examples:\n  \
    ferridriver audit heap page.heapsnapshot --top 20\n  \
    ferridriver audit heap before.heapsnapshot --diff after.heapsnapshot\n  \
    ferridriver audit heap before.heapsnapshot --diff after.heapsnapshot --format json -o leaks.json")]
  Heap(AuditHeapArgs),
}

#[derive(Args)]
pub(crate) struct AuditTraceArgs {
  /// Path to raw Chrome performance trace JSON file.
  pub file: PathBuf,

  /// Lighthouse scoring and Lantern throttling preset (`mobile` or `desktop`).
  #[arg(long, value_enum, default_value = "mobile", help_heading = "Trace")]
  pub preset: AuditPreset,

  /// Print full drill-down for one insight key (case-insensitive, e.g. `RenderBlocking`).
  #[arg(long, value_name = "KEY", help_heading = "Trace")]
  pub insight: Option<String>,

  /// Output format (`markdown` or `json`). Defaults to `markdown` (or `json` when `--json` is passed).
  #[arg(
    id = "format",
    long = "format",
    value_parser = ["markdown", "json"],
    help_heading = "Output"
  )]
  pub format: Option<String>,

  /// Write rendered report to a file instead of stdout.
  #[arg(short = 'o', long, value_name = "PATH", help_heading = "Output")]
  pub output: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct AuditHeapArgs {
  /// Path to `.heapsnapshot` file (baseline snapshot when `--diff` is passed).
  pub snapshot: PathBuf,

  /// Second `.heapsnapshot` file to compare against `<SNAPSHOT>` for leak detection.
  #[arg(long, value_name = "AFTER", help_heading = "Heap")]
  pub diff: Option<PathBuf>,

  /// Number of top classes to report (default: 15 for summary, 10 for leak diff).
  #[arg(long, value_name = "N", help_heading = "Heap")]
  pub top: Option<usize>,

  /// Output format (`markdown` or `json`). Defaults to `markdown` (or `json` when `--json` is passed).
  #[arg(
    id = "format",
    long = "format",
    value_parser = ["markdown", "json"],
    help_heading = "Output"
  )]
  pub format: Option<String>,

  /// Write rendered report to a file instead of stdout.
  #[arg(short = 'o', long, value_name = "PATH", help_heading = "Output")]
  pub output: Option<PathBuf>,
}

/// Lighthouse scoring and Lantern throttling preset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum AuditPreset {
  #[default]
  Mobile,
  Desktop,
}

impl From<AuditPreset> for ScoringPreset {
  fn from(value: AuditPreset) -> Self {
    match value {
      AuditPreset::Mobile => Self::Mobile,
      AuditPreset::Desktop => Self::Desktop,
    }
  }
}

/// Output format for live `ferridriver audit` reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuditFormat {
  Terminal,
  Markdown,
  Json,
  Html,
}

impl AuditArgs {
  /// Resolve the effective output format for live audits, respecting global `--json`.
  #[must_use]
  pub(crate) fn resolved_format(&self, global_json: bool) -> AuditFormat {
    match self.format.as_deref() {
      Some("terminal") => AuditFormat::Terminal,
      Some("markdown") => AuditFormat::Markdown,
      Some("json") => AuditFormat::Json,
      Some("html") => AuditFormat::Html,
      _ if global_json => AuditFormat::Json,
      _ => AuditFormat::Terminal,
    }
  }
}

/// Output format for offline `ferridriver audit trace` / `ferridriver audit heap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OfflineAuditFormat {
  Markdown,
  Json,
}

impl OfflineAuditFormat {
  /// Resolve the effective output format for offline `audit trace` / `audit heap`.
  #[must_use]
  pub(crate) fn resolve(explicit: Option<&str>, global_json: bool) -> Self {
    match explicit {
      Some("json") => Self::Json,
      Some("markdown") => Self::Markdown,
      _ if global_json => Self::Json,
      _ => Self::Markdown,
    }
  }
}
