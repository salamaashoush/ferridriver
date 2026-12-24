//! `ferridriver test` and `ferridriver rust-test` arguments.

use clap::{Args, ValueEnum};

use super::browser::BrowserArgs;
use super::runner::RunnerArgs;

#[derive(Args)]
pub(crate) struct TestRunArgs {
  #[command(flatten)]
  pub config: super::ConfigSource,

  /// Test files to run: paths, globs, or regular expressions over the
  /// file's path (as Playwright reads them). They narrow what each
  /// project's `testMatch` finds; a project others depend on still runs
  /// whole. `path:line` (or `path:line:column`) runs only the test
  /// declared there.
  pub files: Vec<String>,

  /// Only run tests whose full title matches this substring/regex.
  #[arg(long, short = 'g', help_heading = "Selection")]
  pub grep: Option<String>,

  /// Skip tests whose full title matches this substring/regex.
  #[arg(long, short = 'G', help_heading = "Selection")]
  pub grep_invert: Option<String>,

  /// Only run tests carrying this tag (from `test(title, { tag })`).
  #[arg(long, help_heading = "Selection")]
  pub tag: Option<String>,

  /// Only re-run the tests that failed in the previous run.
  #[arg(long, help_heading = "Selection")]
  pub last_failed: bool,

  /// Only run test files changed since the given git ref (default HEAD).
  #[arg(long, num_args = 0..=1, default_missing_value = "HEAD", help_heading = "Selection")]
  pub only_changed: Option<String>,

  /// List the tests a run with these flags would execute, without running
  /// them, starting a web server or launching a browser. With `--format
  /// json`, one document with a record per test (stable id, project,
  /// file, line, title path, tags, annotations, retries, timeout, serial
  /// group).
  #[arg(long, help_heading = "Selection")]
  pub list: bool,

  /// Retry count for failing tests.
  #[arg(long, help_heading = "Run")]
  pub retries: Option<u32>,

  /// Per-test timeout in milliseconds.
  #[arg(long, help_heading = "Run")]
  pub timeout: Option<u64>,

  /// Stop after this many failures.
  #[arg(long, help_heading = "Run")]
  pub max_failures: Option<u32>,

  /// Run each test N times.
  #[arg(long, help_heading = "Run")]
  pub repeat_each: Option<u32>,

  /// Schedule test files, and tests in parallel mode, in a random order;
  /// pass a seed to reproduce a previous order.
  #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "SEED", help_heading = "Run")]
  pub shuffle: Option<String>,

  /// Fail the run when `test.only` is present (CI guard).
  #[arg(long, help_heading = "Run")]
  pub forbid_only: bool,

  /// Serve an extra import specifier from a native module, repeatable:
  /// `--module-alias @playwright/test=@ferridriver/test`. Merged on top
  /// of `[test].moduleAliases`; lets a suite written against another
  /// runner run byte-for-byte unmodified.
  #[arg(long = "module-alias", value_name = "SPECIFIER=NATIVE_MODULE", help_heading = "Run")]
  pub module_alias: Vec<String>,

  #[command(flatten)]
  pub runner: RunnerArgs,

  #[command(flatten)]
  pub browser: BrowserArgs,
}

#[expect(
  clippy::struct_excessive_bools,
  reason = "clap derives one independent `--flag` per bool; folding them into enums would change the command line"
)]
#[derive(Args)]
pub(crate) struct RustTestArgs {
  #[command(flatten)]
  pub config: super::ConfigSource,

  /// Test name filter passed through to the underlying runner.
  pub filter: Option<String>,

  /// Cargo package filter (`-p <name>`). May be repeated.
  #[arg(short = 'p', long = "package", help_heading = "Selection")]
  pub packages: Vec<String>,

  /// Test every package of the workspace. With `--test`, cargo builds the
  /// target with the features the whole workspace asks for
  #[arg(long, conflicts_with = "packages", help_heading = "Selection")]
  pub workspace: bool,

  /// Integration test target (`--test <TARGET>`). May be repeated.
  #[arg(long = "test", value_name = "TARGET", help_heading = "Selection")]
  pub tests: Vec<String>,

  /// Test only this package's library (`--lib`).
  #[arg(long, help_heading = "Selection")]
  pub lib: bool,

  /// Test all binaries (`--bins`).
  #[arg(long, help_heading = "Selection")]
  pub bins: bool,

  /// List tests without running them (exported as `FERRITEST_LIST=1` and
  /// forwarded to the underlying runner).
  #[arg(long, conflicts_with_all = ["watch", "ui"], help_heading = "Selection")]
  pub list: bool,

  /// Space or comma separated list of Cargo features to activate (`-F`).
  /// May be repeated.
  #[arg(short = 'F', long = "features", value_name = "FEATURES", help_heading = "Cargo")]
  pub features: Vec<String>,

  /// Activate all available Cargo features (`--all-features`).
  #[arg(long, help_heading = "Cargo")]
  pub all_features: bool,

  /// Build test artifacts in release mode (`--release`).
  #[arg(long, help_heading = "Cargo")]
  pub release: bool,

  /// Force a specific runner backend regardless of config.
  #[arg(long, value_enum, help_heading = "Run")]
  pub runner: Option<TestRunner>,

  /// Runner profile name: passed as `--profile <NAME>` to `cargo nextest`,
  /// or exported as `FERRITEST_PROFILE` when running through `cargo test`.
  #[arg(long, help_heading = "Run")]
  pub profile: Option<String>,

  #[command(flatten)]
  pub windows: HarnessWindows,

  /// Browser engine for ferritest harness binaries (`chromium`, `firefox`,
  /// `webkit`, `safari`; exported as `FERRITEST_BROWSER`).
  #[arg(long, value_name = "NAME", help_heading = "Harness")]
  pub browser: Option<String>,

  /// Browser backend for ferritest harness binaries (`cdp`, `bidi`,
  /// `webkit`, `webdriver`, or `cdp-pipe`/`cdp-ws`; exported as
  /// `FERRITEST_BACKEND`).
  #[arg(long, help_heading = "Harness")]
  pub backend: Option<String>,

  /// Worker count for ferritest harness binaries (exported as
  /// `FERRITEST_WORKERS`).
  #[arg(short = 'j', long, help_heading = "Harness")]
  pub workers: Option<usize>,

  /// Test-title filter for ferritest harness binaries (exported as
  /// `FERRITEST_GREP`).
  #[arg(long, short = 'g', help_heading = "Harness")]
  pub grep: Option<String>,

  /// Tag filter for ferritest harness binaries (exported as
  /// `FERRITEST_TAG`).
  #[arg(long, help_heading = "Harness")]
  pub tag: Option<String>,

  /// Retry count for ferritest harness binaries (exported as
  /// `FERRITEST_RETRIES`).
  #[arg(long, help_heading = "Harness")]
  pub retries: Option<u32>,

  /// Per-test timeout in milliseconds for ferritest harness binaries
  /// (exported as `FERRITEST_TIMEOUT`).
  #[arg(long, value_name = "MS", help_heading = "Harness")]
  pub timeout: Option<u64>,

  /// Trace recording mode for ferritest harness binaries (`off`, `on`,
  /// `retain-on-failure`, `on-first-retry`; exported as
  /// `FERRIDRIVER_TRACE` and `FERRITEST_TRACE`).
  #[arg(long, value_name = "MODE", help_heading = "Harness")]
  pub trace: Option<String>,

  /// Video recording mode for ferritest harness binaries (`off`, `on`,
  /// `retain-on-failure`, `on-first-retry`; exported as
  /// `FERRIDRIVER_VIDEO` and `FERRITEST_VIDEO`).
  #[arg(long, value_name = "MODE", help_heading = "Harness")]
  pub video: Option<String>,

  /// Reporter for ferritest harness binaries, repeatable (e.g.
  /// `--reporter list --reporter junit=results.xml`; exported as
  /// `FERRITEST_REPORTER`).
  #[arg(long, value_name = "NAME", help_heading = "Harness")]
  pub reporter: Vec<String>,

  /// Run only the named `[test.projects]` entries in ferritest harness
  /// binaries, repeatable (exported as `FERRITEST_PROJECT`).
  #[arg(long, value_name = "NAME", help_heading = "Harness")]
  pub project: Vec<String>,

  /// Re-run only the tests that failed in the previous run (exported as
  /// `FERRITEST_LAST_FAILED=1`).
  #[arg(long, help_heading = "Harness")]
  pub last_failed: bool,

  /// Update snapshots in ferritest harness binaries (`all`, `changed`,
  /// `missing`, `none`, or `default`; bare `-u` / `--update-snapshots`
  /// means `changed`; exported as `FERRITEST_UPDATE_SNAPSHOTS`).
  #[arg(
    long,
    short = 'u',
    value_name = "MODE",
    num_args = 0..=1,
    default_missing_value = "changed",
    value_parser = ferridriver_config::test::UpdateSnapshotsMode::parse,
    help_heading = "Harness"
  )]
  pub update_snapshots: Option<ferridriver_config::test::UpdateSnapshotsMode>,

  /// Pause test execution in ferritest harness binaries for debugging
  /// (`start` or `fail`; bare `--debug` means `start`; exported as
  /// `FERRITEST_DEBUG`).
  #[arg(
    long,
    value_name = "WHERE",
    num_args = 0..=1,
    default_missing_value = "start",
    help_heading = "Harness"
  )]
  pub debug: Option<ferridriver_test::debug::DebugMode>,

  /// Watch mode: run the tests, then re-run the same command whenever a
  /// `.rs`, `ferridriver.toml`, or `Cargo.toml` file changes (`testIgnore`
  /// patterns from the config are excluded). A change arriving mid-run
  /// queues one re-run after the current cycle finishes.
  #[arg(long, conflicts_with = "ui", help_heading = "Run")]
  pub watch: bool,

  /// UI mode: serve a localhost web app that lists ferritest harness
  /// tests, streams live results, and refreshes on file changes or
  /// in-app commands. Each cycle respawns `cargo test`, which runs a
  /// harness binary as one process that streams its events back over a
  /// unix socket; nextest starts one per test. Filtering happens in-app, so
  /// --grep and positional filters conflict with this flag.
  #[arg(
    long,
    conflicts_with_all = ["filter", "grep", "passthrough", "lib", "bins", "list"],
    help_heading = "Run"
  )]
  pub ui: bool,

  /// Port for the --ui server (defaults to an ephemeral free port;
  /// the chosen URL is printed on startup).
  #[arg(long, requires = "ui", help_heading = "Run")]
  pub ui_port: Option<u16>,

  /// Pass remaining arguments through to the underlying runner.
  #[arg(last = true)]
  pub passthrough: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum TestRunner {
  Nextest,
  Cargo,
}

impl TestRunner {
  #[must_use]
  pub(crate) fn name(self) -> &'static str {
    match self {
      Self::Nextest => "nextest",
      Self::Cargo => "cargo",
    }
  }
}

/// Whether ferritest harness binaries open their browsers in windows.
#[derive(Args)]
pub(crate) struct HarnessWindows {
  /// Run ferritest harness binaries headless, which is the default
  /// (exported as `FERRITEST_HEADLESS`; non-harness test binaries ignore it).
  #[arg(long, overrides_with = "headed", help_heading = "Harness")]
  pub headless: bool,

  /// Open the harness binaries' browsers in windows to watch the run.
  #[arg(long, overrides_with = "headless", help_heading = "Harness")]
  pub headed: bool,
}

impl HarnessWindows {
  /// `--headless` / `--headed`, or `None` when the config decides.
  pub(crate) fn headless_override(&self) -> Option<bool> {
    match (self.headless, self.headed) {
      (true, _) => Some(true),
      (_, true) => Some(false),
      _ => None,
    }
  }
}
