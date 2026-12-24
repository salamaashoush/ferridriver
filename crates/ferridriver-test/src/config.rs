//! Test runner configuration: re-exports the data types from `ferridriver-config`
//! and adds runtime-only helpers (CLI argument parsing, override merging,
//! environment-variable resolution).
//!
//! Programmatic suite hooks live on [`crate::model::TestHooks`] -- they cannot
//! be part of `TestConfig` because their type closes over runtime fixture
//! and failure types defined in this crate.

pub use ferridriver_config::test::{
  BddIsolation, BrowserConfig, CaptureGitInfo, CliOverrides, ColorSchemeSetting, ContextConfig,
  DEFAULT_EXPECT_TIMEOUT_MS, ExpectConfig, FilePattern, GeolocationConfig, GracefulShutdown, HttpCredentialsConfig,
  MockNotFoundConfig, MocksConfig, ProjectConfig, ProxyConfig, RegExpPattern, ReportSlowTestsConfig, ReporterConfig,
  Retries, RetryRule, RetryStrategy, ScreenshotMode, ScreenshotOption, ShardArg, StorageStateSetting, StringOrList,
  TestConfig, TestLocation, ToHaveScreenshotConfig, ToMatchAriaSnapshotConfig, ToMatchSnapshotConfig, ToPassConfig,
  TraceMode, TraceOption, UpdateSnapshotsMode, UpdateSourceMethod, VideoConfig, VideoMode, VideoOption, ViewportConfig,
  ViewportOverride, WebServerConfig, expand_context_options, expand_device_keys,
};

use std::path::Path;
use std::path::PathBuf;

// ── CLI parsing ─────────────────────────────────────────────────────────────

/// Output format selected for `--list`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ListFormat {
  #[default]
  Default,
  Json,
  /// Libtest / `cargo-nextest` compatible `<suite>::<name>: test` lines with no footer.
  Terse,
}

/// Full result of parsing a Rust test harness binary's CLI arguments.
#[expect(
  clippy::struct_excessive_bools,
  reason = "each bool represents an independent libtest CLI switch (--exact, --help, --ignored, --include-ignored)"
)]
#[derive(Debug, Clone, Default)]
pub struct ParsedCliArgs {
  pub overrides: CliOverrides,
  pub list_format: ListFormat,
  pub exact: bool,
  pub show_help: bool,
  pub ignored_only: bool,
  pub include_ignored: bool,
}

/// Usage text printed for `--help` / `-h`.
#[must_use]
pub fn harness_usage_text() -> &'static str {
  "\
Usage: <test-binary> [OPTIONS] [FILTER...]

Libtest / cargo-nextest compatible options:
  [FILTER...]              Run only tests matching these substrings (or exact names with --exact)
      --exact              Match filters against the exact test name
      --skip <FILTER>      Skip tests matching FILTER (repeatable)
      --list               List tests without running them
      --format <FMT>       Listing format: pretty, terse, json
      --test-threads <N>   Alias for --workers
      --ignored            Run (or list) only skipped/ignored tests
      --include-ignored    Run both normal and skipped/ignored tests
      --nocapture          Accepted for cargo test / nextest compatibility
  -h, --help               Show this help message and exit

Ferridriver test options:
  -j, --workers <N|P%>     Number of parallel workers (or CPU percentage)
      --headed             Run browser in headed mode
      --headless           Run browser in headless mode
      --browser <NAME>     Browser engine: chromium, firefox, webkit, safari
      --backend <NAME>     Protocol backend: cdp-pipe, cdp-ws, bidi, webkit
      --base-url <URL>     Base URL for page.goto() and request fixtures
  -c, --config <PATH>      Path to ferridriver.toml
      --reporter <LIST>    Reporters (comma-separated or repeatable)
      --retries <N>        Number of retries on failure
      --timeout <MS>       Per-test timeout in milliseconds
      --global-timeout <MS> Overall run timeout in milliseconds
  -g, --grep <PATTERN>     Run tests matching regex PATTERN
  -G, --grep-invert <PAT>  Exclude tests matching regex PAT
      --tag <TAG>          Run only tests with TAG
      --project <NAME>     Run only the named project (repeatable)
      --shard <X/N>        Run shard X of N
      --shuffle [SEED]     Randomize test execution order
      --repeat-each <N>    Run each test N times
  -x, --max-failures <N>   Stop after N failures (-x stops after 1)
      --forbid-only        Fail if any test is marked .only
      --last-failed        Re-run only tests that failed in the last run
  -u, --update-snapshots [MODE] Update snapshots (all, changed, missing, none, default)
      --ignore-snapshots   Skip snapshot comparisons
      --video <MODE>       Video mode (off, on, retain-on-failure, on-first-retry)
      --trace <MODE>       Trace mode (off, on, retain-on-failure, on-first-retry)
      --debug [start|fail] Pause test execution for debugging

Feature file options (bdd_main!):
  -t, --tags <EXPR>        Run scenarios matching a tag expression
      --dry-run            Match steps without running them
      --strict, --no-strict Fail (or not) on undefined and pending steps
      --fail-fast          Stop a scenario run at the first failure
      --step-timeout <MS>  Per-step timeout in milliseconds
      --order <ORDER>      Scenario order: defined, random, random:SEED
      --language <CODE>    Default Gherkin language"
}

/// `--debug`, `--debug start`, `--debug fail`, or `--debug=start|fail` from a
/// harness binary's own argv.
///
/// Parsed apart from [`CliOverrides`] because that type lives in
/// `ferridriver-config`, below the debug surface — and a config field
/// naming a runner type would invert the layering for one flag.
///
/// # Errors
///
/// Returns the reason when `--debug` is followed by a value other than
/// `start` or `fail`.
pub fn parse_debug_mode() -> Result<Option<crate::debug::DebugMode>, String> {
  if let Some(mode) = parse_debug_mode_from(std::env::args())? {
    return Ok(Some(mode));
  }
  match std::env::var("FERRITEST_DEBUG").ok().filter(|v| !v.is_empty()) {
    Some(value) => value.parse().map(Some),
    None => Ok(None),
  }
}

fn parse_debug_mode_from<I, S>(args: I) -> Result<Option<crate::debug::DebugMode>, String>
where
  I: IntoIterator<Item = S>,
  S: Into<String>,
{
  let args: Vec<String> = args.into_iter().map(Into::into).collect();
  for (idx, arg) in args.iter().enumerate().skip(1) {
    if arg == "--" {
      break;
    }
    if arg == "--debug" {
      return match args.get(idx + 1).filter(|v| !v.starts_with('-')) {
        Some(value) => value.parse().map(Some),
        None => Ok(Some(crate::debug::DebugMode::Start)),
      };
    }
    if let Some(value) = arg.strip_prefix("--debug=") {
      return value.parse().map(Some);
    }
  }
  Ok(None)
}

/// Parse CLI args from `std::env::args()` for a Rust test harness binary,
/// supporting libtest / `cargo-nextest` flags, `=`-separated values,
/// positional test filters, and rejecting unknown `--flags`.
///
/// # Errors
///
/// Returns a human-readable usage error on an unknown flag, a missing flag
/// value, or a malformed numeric/enum flag value.
pub fn parse_cli_args() -> Result<ParsedCliArgs, String> {
  parse_cli_args_from(std::env::args())
}

/// Parse CLI args from an explicit argument iterator (`argv[0]` is the binary
/// name and is skipped).
///
/// # Errors
///
/// Returns a human-readable usage error on an unknown flag, a missing flag
/// value, or a malformed numeric/enum flag value.
pub fn parse_cli_args_from<I, S>(args: I) -> Result<ParsedCliArgs, String>
where
  I: IntoIterator<Item = S>,
  S: Into<String>,
{
  parse_cli_args_inner(args, true)
}

/// Parse common CLI args from `std::env::args()` into [`CliOverrides`].
///
/// Handles all flags shared between E2E tests and BDD tests, plus BDD-specific
/// flags (`--tags`, `--dry-run`, `--strict`, `--fail-fast`, `--step-timeout`,
/// `--order`, `--language`). Unknown flags are ignored for backward
/// compatibility with front-ends (such as `ferridriver-bdd`) that parse their
/// own additional flags; Rust test harnesses should use [`parse_cli_args`].
///
/// `FERRITEST_*` environment variables seed the overrides first (the channel
/// `ferridriver test` uses to reach harness binaries spawned through
/// cargo/nextest, where extra CLI flags would be rejected by libtest
/// binaries in the same run); explicit CLI flags win over them.
#[must_use]
pub fn parse_common_cli_args() -> CliOverrides {
  parse_cli_args_inner(std::env::args(), false).map_or_default(|parsed| parsed.overrides)
}

fn parse_cli_args_inner<I, S>(args: I, strict: bool) -> Result<ParsedCliArgs, String>
where
  I: IntoIterator<Item = S>,
  S: Into<String>,
{
  let args: Vec<String> = args.into_iter().map(Into::into).collect();
  let mut parsed = ParsedCliArgs::default();
  apply_env_overrides(&mut parsed.overrides);
  if parsed.overrides.list_json {
    parsed.list_format = ListFormat::Json;
  }

  let mut positional_filters: Vec<String> = Vec::new();
  let mut skip_patterns: Vec<String> = Vec::new();
  let mut explicit_grep = false;
  let mut explicit_grep_invert: Option<String> = None;
  let mut after_double_dash = false;
  let mut i = 1;

  while let Some(arg) = args.get(i) {
    if !after_double_dash && arg == "--" {
      after_double_dash = true;
      i += 1;
      continue;
    }

    if after_double_dash || !arg.starts_with('-') || arg == "-" {
      positional_filters.push(arg.clone());
      i += 1;
      continue;
    }

    let (flag, eq_val) = match arg.split_once('=') {
      Some((flag, val)) => (flag, Some(val)),
      None => (arg.as_str(), None),
    };
    let next_val = args.get(i + 1).map(String::as_str);

    if let Some(handled) = apply_cli_switch(&mut parsed, flag, eq_val, strict)? {
      let () = handled;
      i += 1;
      continue;
    }

    if let Some(consumed_next) = apply_cli_value(
      &mut parsed,
      flag,
      eq_val,
      next_val,
      &mut explicit_grep,
      &mut explicit_grep_invert,
      &mut skip_patterns,
      strict,
    )? {
      i += 1 + usize::from(consumed_next);
      continue;
    }

    if let Some(consumed_next) = apply_cli_optional_value(&mut parsed.overrides, flag, eq_val, next_val)? {
      i += 1 + usize::from(consumed_next);
      continue;
    }

    if strict {
      return Err(format!(
        "unknown option '{flag}'. Run with --help to see supported options."
      ));
    }
    i += 1;
  }

  // Apply positional filters (e.g. `cargo test --test e2e my_test`) when no
  // explicit `--grep` flag was supplied on the command line.
  if !positional_filters.is_empty() && !explicit_grep {
    let escaped: Vec<String> = positional_filters.iter().map(|p| regex::escape(p)).collect();
    let pattern = if parsed.exact {
      format!("^(?:{})$", escaped.join("|"))
    } else {
      escaped.join("|")
    };
    parsed.overrides.grep = Some(pattern);
  }

  // Combine `--grep-invert` and libtest `--skip <pat>` filters.
  let mut invert_parts: Vec<String> = Vec::new();
  if let Some(inv) = explicit_grep_invert {
    invert_parts.push(inv);
  }
  if !skip_patterns.is_empty() {
    let escaped: Vec<String> = skip_patterns.iter().map(|p| regex::escape(p)).collect();
    let skip_re = if parsed.exact {
      format!("^(?:{})$", escaped.join("|"))
    } else {
      escaped.join("|")
    };
    invert_parts.push(skip_re);
  }
  if !invert_parts.is_empty() {
    let combined = if invert_parts.len() == 1 {
      invert_parts.remove(0)
    } else {
      invert_parts
        .into_iter()
        .map(|p| format!("(?:{p})"))
        .collect::<Vec<_>>()
        .join("|")
    };
    parsed.overrides.grep_invert = Some(combined);
  }

  Ok(parsed)
}

/// A flag that takes no value. Returns `Ok(Some(()))` when recognized,
/// `Ok(None)` when `flag` is not a switch, or `Err` if given an unexpected
/// `=value` in strict mode.
fn apply_cli_switch(
  parsed: &mut ParsedCliArgs,
  flag: &str,
  eq_val: Option<&str>,
  strict: bool,
) -> Result<Option<()>, String> {
  let overrides = &mut parsed.overrides;
  match flag {
    "--help" | "-h" => parsed.show_help = true,
    "--headless" => overrides.headless_override = Some(true),
    "--headed" => overrides.headless_override = Some(false),
    "--list" => overrides.list_only = true,
    "--forbid-only" => overrides.forbid_only = true,
    "--last-failed" => overrides.last_failed = true,
    "-x" => overrides.fail_fast = true,
    "--pass-with-no-tests" => overrides.pass_with_no_tests = true,
    "--ignore-snapshots" => overrides.ignore_snapshots = true,
    "--fully-parallel" => overrides.fully_parallel = Some(true),
    "--no-deps" => overrides.no_deps = true,
    "--fail-on-flaky-tests" => overrides.fail_on_flaky_tests = true,
    "--dry-run" => overrides.bdd_dry_run = true,
    "--strict" => overrides.bdd_strict = Some(true),
    "--no-strict" => overrides.bdd_strict = Some(false),
    "--fail-fast" => overrides.bdd_fail_fast = true,
    "--exact" => parsed.exact = true,
    "--ignored" => parsed.ignored_only = true,
    "--include-ignored" => parsed.include_ignored = true,
    "--nocapture" | "--no-capture" | "--show-output" | "--quiet" | "-q" => {},
    _ => return Ok(None),
  }
  if eq_val.is_some() && strict {
    return Err(format!("flag '{flag}' does not take a value"));
  }
  Ok(Some(()))
}

/// A flag that requires a value (either `--flag=value` or `--flag value`).
/// Returns `Ok(Some(consumed_next))` when recognized, `Ok(None)` otherwise.
#[expect(
  clippy::too_many_lines,
  reason = "centralizes every value-taking CLI flag in one match for clear error messages"
)]
fn apply_cli_value(
  parsed: &mut ParsedCliArgs,
  flag: &str,
  eq_val: Option<&str>,
  next_val: Option<&str>,
  explicit_grep: &mut bool,
  explicit_grep_invert: &mut Option<String>,
  skip_patterns: &mut Vec<String>,
  strict: bool,
) -> Result<Option<bool>, String> {
  let is_value_flag = matches!(
    flag,
    "--workers"
      | "-j"
      | "--test-threads"
      | "--retries"
      | "--timeout"
      | "--browser"
      | "--backend"
      | "--base-url"
      | "--config"
      | "-c"
      | "--reporter"
      | "--add-reporter"
      | "--grep"
      | "-g"
      | "--grep-invert"
      | "-G"
      | "--skip"
      | "--tag"
      | "--max-failures"
      | "--repeat-each"
      | "--global-timeout"
      | "--output"
      | "--output-dir"
      | "--tsconfig"
      | "--project"
      | "--teardown"
      | "--profile"
      | "--video"
      | "--trace"
      | "--shard"
      | "--format"
      | "--color"
      | "--tags"
      | "-t"
      | "--step-timeout"
      | "--order"
      | "--language"
  );
  if !is_value_flag {
    return Ok(None);
  }

  let (val, consumed_next) = match (eq_val, next_val) {
    (Some(v), _) => (v, false),
    (None, Some(v)) => (v, true),
    (None, None) => {
      if strict {
        return Err(format!("flag '{flag}' requires a value"));
      }
      return Ok(Some(false));
    },
  };

  let overrides = &mut parsed.overrides;
  match flag {
    "--workers" | "-j" | "--test-threads" => match ferridriver_config::test::parse_workers(val) {
      Ok(w) => overrides.workers = Some(w),
      Err(e) if strict => return Err(format!("invalid value for '{flag}': {e}")),
      Err(_) => {},
    },
    "--retries" => match val.parse() {
      Ok(v) => overrides.retries = Some(v),
      Err(e) if strict => return Err(format!("invalid value for '{flag}': {e}")),
      Err(_) => {},
    },
    "--timeout" => match val.parse() {
      Ok(v) => overrides.timeout = Some(v),
      Err(e) if strict => return Err(format!("invalid value for '{flag}': {e}")),
      Err(_) => {},
    },
    "--browser" => overrides.browser = Some(val.to_string()),
    "--backend" => overrides.backend = Some(val.to_string()),
    "--base-url" => overrides.base_url = Some(val.to_string()),
    "--config" | "-c" => overrides.config_path = Some(val.to_string()),
    "--reporter" => {
      for entry in val.split(',') {
        let entry = entry.trim();
        if !entry.is_empty() {
          overrides.reporter.push(entry.to_string());
        }
      }
    },
    "--add-reporter" => overrides.add_reporter.push(val.to_string()),
    "--grep" | "-g" => {
      *explicit_grep = true;
      overrides.grep = Some(val.to_string());
    },
    "--grep-invert" | "-G" => {
      *explicit_grep_invert = Some(val.to_string());
    },
    "--skip" => skip_patterns.push(val.to_string()),
    "--tag" => overrides.tag = Some(val.to_string()),
    "--max-failures" => match val.parse() {
      Ok(v) => overrides.max_failures = Some(v),
      Err(e) if strict => return Err(format!("invalid value for '{flag}': {e}")),
      Err(_) => {},
    },
    "--repeat-each" => match val.parse() {
      Ok(v) => overrides.repeat_each = Some(v),
      Err(e) if strict => return Err(format!("invalid value for '{flag}': {e}")),
      Err(_) => {},
    },
    "--global-timeout" => match val.parse() {
      Ok(v) => overrides.global_timeout = Some(v),
      Err(e) if strict => return Err(format!("invalid value for '{flag}': {e}")),
      Err(_) => {},
    },
    "--output" | "--output-dir" => overrides.output_dir = Some(val.to_string()),
    "--tsconfig" => overrides.tsconfig = Some(val.to_string()),
    "--project" => overrides.project_filter.push(val.to_string()),
    "--teardown" => overrides.teardown = Some(val.to_string()),
    "--profile" => overrides.profile = Some(val.to_string()),
    "--video" => overrides.video = Some(val.to_string()),
    "--trace" => overrides.trace = Some(val.to_string()),
    "--shard" => match ShardArg::parse(val) {
      Ok(s) => overrides.shard = Some(s),
      Err(e) if strict => return Err(format!("invalid value for '{flag}': {e}")),
      Err(_) => {},
    },
    "--format" => match val {
      "terse" => {
        parsed.list_format = ListFormat::Terse;
        overrides.list_json = false;
      },
      "json" => {
        parsed.list_format = ListFormat::Json;
        overrides.list_json = true;
      },
      "pretty" | "default" => {
        parsed.list_format = ListFormat::Default;
        overrides.list_json = false;
      },
      other if strict => {
        return Err(format!(
          "invalid value '{other}' for '--format' (expected pretty, terse, or json)"
        ));
      },
      _ => {},
    },
    "--color" => {},
    "--tags" | "-t" => overrides.bdd_tags = Some(val.to_string()),
    "--step-timeout" => match val.parse() {
      Ok(v) => overrides.bdd_step_timeout = Some(v),
      Err(e) if strict => return Err(format!("invalid value for '{flag}': {e}")),
      Err(_) => {},
    },
    "--order" => overrides.bdd_order = Some(val.to_string()),
    "--language" => overrides.bdd_language = Some(val.to_string()),
    _ => return Ok(None),
  }

  Ok(Some(consumed_next))
}

/// A flag whose value is optional. Returns `Ok(Some(consumed_next))` when
/// recognized, `Ok(None)` otherwise.
fn apply_cli_optional_value(
  overrides: &mut CliOverrides,
  flag: &str,
  eq_val: Option<&str>,
  next_val: Option<&str>,
) -> Result<Option<bool>, String> {
  match flag {
    // Consumed by `parse_debug_mode`; skipped here so its optional value
    // is not mistaken for a positional.
    "--debug" => Ok(Some(eq_val.is_none() && next_val.is_some_and(|v| !v.starts_with('-')))),
    "--shuffle" => {
      if let Some(seed) = eq_val {
        overrides.shuffle = Some(seed.to_string());
        Ok(Some(false))
      } else {
        overrides.shuffle = Some("random".to_string());
        Ok(Some(false))
      }
    },
    "--update-snapshots" | "-u" => {
      if let Some(val) = eq_val {
        let mode = UpdateSnapshotsMode::parse(val)?;
        overrides.update_snapshots = Some(mode);
        return Ok(Some(false));
      }
      // A bare flag means `changed`, Playwright's preset.
      let parsed = next_val.and_then(|v| UpdateSnapshotsMode::parse(v).ok());
      overrides.update_snapshots = Some(parsed.unwrap_or(UpdateSnapshotsMode::Changed));
      Ok(Some(parsed.is_some()))
    },
    "--only-changed" => {
      if let Some(val) = eq_val {
        overrides.only_changed = Some(val.to_string());
        return Ok(Some(false));
      }
      match next_val {
        Some(value) if !value.starts_with('-') => {
          overrides.only_changed = Some(value.to_string());
          Ok(Some(true))
        },
        _ => {
          overrides.only_changed = Some(String::new());
          Ok(Some(false))
        },
      }
    },
    _ => Ok(None),
  }
}

static RUN_BASE_URL: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// `baseURL` as published by the run, else `FERRIDRIVER_BASE_URL`.
///
/// Playwright's webServer plugin sets `PLAYWRIGHT_TEST_BASE_URL` and its
/// `baseURL` option fixture defaults to it
/// (`plugins/webServerPlugin.ts`, `index.ts`). The run publishes the same
/// value here: without this fallback a `webServer` that only declares a
/// `staticDir`/`port` starts a server nothing resolves against, and
/// `page.goto('/')` reaches the browser verbatim.
#[must_use]
pub fn run_base_url() -> Option<String> {
  let published = RUN_BASE_URL
    .read()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone();
  published
    .or_else(|| std::env::var("FERRIDRIVER_BASE_URL").ok())
    .filter(|v| !v.is_empty())
}

/// The variables the run hands to what it starts: the spec realms and the
/// child processes they and the runner spawn.
///
/// Playwright's webServer plugin exports `PLAYWRIGHT_TEST_BASE_URL` into
/// `process.env` (`plugins/webServerPlugin.ts`), so every worker and child
/// inherits it. Here each consumer is handed the value explicitly instead,
/// since writing the environment of a multi-threaded process is undefined
/// behaviour.
#[must_use]
pub fn run_env() -> Vec<(String, String)> {
  run_base_url()
    .map(|url| ("FERRIDRIVER_BASE_URL".to_owned(), url))
    .into_iter()
    .chain(suite_env())
    .collect()
}

static SUITE_ENV: std::sync::RwLock<std::collections::BTreeMap<String, String>> =
  std::sync::RwLock::new(std::collections::BTreeMap::new());

/// The variables the suite's `globalSetup` put in `process.env`.
#[must_use]
pub fn suite_env() -> Vec<(String, String)> {
  let held = SUITE_ENV.read().unwrap_or_else(std::sync::PoisonError::into_inner);
  held.iter().map(|(name, value)| (name.clone(), value.clone())).collect()
}

/// Add variables a `globalSetup` set to [`suite_env`]: Playwright's workers
/// inherit the runner's environment as its setup left it.
pub fn publish_suite_env(variables: impl IntoIterator<Item = (String, String)>) {
  SUITE_ENV
    .write()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .extend(variables);
}

/// Publish the run's `baseURL` to [`run_base_url`].
///
/// A process-wide value rather than `std::env::set_var`: the run is
/// already on a multi-threaded runtime, and setting the environment while
/// another thread reads it is undefined behaviour.
pub(crate) fn publish_run_base_url(url: &str) {
  *RUN_BASE_URL.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(url.to_string());
}

/// Anchored, regex-escaped alternation matching exactly `ids` when run
/// through the runner's grep filter.
fn exact_id_alternation(ids: &[&str]) -> String {
  let escaped: Vec<String> = ids.iter().map(|id| regex::escape(id)).collect();
  format!("^(?:{})$", escaped.join("|"))
}

fn apply_env_overrides(overrides: &mut CliOverrides) {
  apply_env_overrides_from(overrides, |name| std::env::var(name).ok().filter(|v| !v.is_empty()));
}

fn apply_env_overrides_from<F>(overrides: &mut CliOverrides, env: F)
where
  F: Fn(&str) -> Option<String>,
{
  if let Some(v) = env("FERRITEST_HEADLESS") {
    overrides.headless_override = Some(v != "0" && v != "false");
  }
  if let Some(v) = env("FERRITEST_BROWSER") {
    overrides.browser = Some(v);
  }
  if let Some(v) = env("FERRITEST_BACKEND") {
    overrides.backend = Some(v);
  }
  if let Some(v) = env("FERRITEST_WORKERS") {
    overrides.workers = ferridriver_config::test::parse_workers(&v).ok();
  }
  if let Some(v) = env("FERRITEST_GREP") {
    overrides.grep = Some(v);
  }
  // Exact-id selection file (newline-delimited full names). The
  // `test --ui` bridge uses it for run-file / run-failed scopes: an
  // env-var alternation of hundreds of escaped ids can blow past the
  // kernel's env size limit (E2BIG), a file cannot. Wins over
  // FERRITEST_GREP when both are set.
  if let Some(path) = env("FERRITEST_ID_FILE")
    && let Ok(contents) = std::fs::read_to_string(&path)
  {
    let ids: Vec<&str> = contents.lines().filter(|line| !line.trim().is_empty()).collect();
    if !ids.is_empty() {
      overrides.grep = Some(exact_id_alternation(&ids));
    }
  }
  if let Some(v) = env("FERRITEST_TAG") {
    overrides.tag = Some(v);
  }
  if let Some(v) = env("FERRITEST_RETRIES") {
    overrides.retries = v.parse().ok();
  }
  if let Some(v) = env("FERRITEST_TIMEOUT") {
    overrides.timeout = v.parse().ok();
  }
  if let Some(v) = env("FERRITEST_TRACE") {
    overrides.trace = Some(v);
  }
  if let Some(v) = env("FERRITEST_VIDEO") {
    overrides.video = Some(v);
  }
  if let Some(v) = env("FERRITEST_REPORTER") {
    overrides.reporter = v
      .split(',')
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .map(str::to_string)
      .collect();
  }
  if let Some(v) = env("FERRITEST_PROJECT") {
    overrides.project_filter = v
      .split(',')
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .map(str::to_string)
      .collect();
  }
  if env("FERRITEST_LAST_FAILED").is_some_and(|v| v != "0" && v != "false") {
    overrides.last_failed = true;
  }
  if let Some(v) = env("FERRITEST_UPDATE_SNAPSHOTS") {
    overrides.update_snapshots = UpdateSnapshotsMode::parse(&v).ok();
  }
  if let Some(v) = env("FERRITEST_PROFILE") {
    overrides.profile = Some(v);
  }
  if env("FERRITEST_LIST").is_some_and(|v| v != "0" && v != "false") {
    overrides.list_only = true;
  }
}

/// A `--reporter` value: a name, or `name=target` where the target is the
/// reporter's `outputFile` (`junit=results.xml`, `stream=fd:3`).
fn reporter_from_flag(spec: &str) -> ReporterConfig {
  let mut options = std::collections::BTreeMap::new();
  let name = match spec.split_once('=') {
    Some((name, target)) if !name.is_empty() => {
      options.insert("outputFile".to_string(), serde_json::Value::String(target.to_string()));
      name
    },
    _ => spec,
  };
  ReporterConfig {
    name: name.to_string(),
    options,
  }
}

// ── Config resolution ───────────────────────────────────────────────────────

/// Resolve the final test config by merging: defaults < config file < env vars
/// < CLI overrides.
///
/// `overrides.config_path`, when set, points at a unified `ferridriver.toml`;
/// otherwise the standard search paths are tried via
/// [`ferridriver_config::FerridriverConfig::load`].
///
/// # Errors
///
/// Returns an error if a config file is found but cannot be read or parsed.
pub fn resolve_config(overrides: &CliOverrides) -> ferridriver::error::Result<TestConfig> {
  use ferridriver::FerriError;
  let cfg = if let Some(path) = &overrides.config_path {
    ferridriver_config::FerridriverConfig::load_from(Path::new(path)).map_err(|e| FerriError::backend(e.to_string()))?
  } else {
    ferridriver_config::FerridriverConfig::load(None).map_err(|e| FerriError::backend(e.to_string()))?
  };
  resolve_config_from(*cfg.test, overrides)
}

/// Apply profile, env, and CLI overrides to an already-loaded `TestConfig`.
///
/// Useful when the caller (e.g. the unified CLI) loads
/// [`ferridriver_config::FerridriverConfig`] up front and only wants to layer
/// runtime overrides on top of `cfg.test` without re-reading the config file.
///
/// # Errors
///
/// Returns an error if the named profile cannot be applied.
pub fn resolve_config_from(mut config: TestConfig, overrides: &CliOverrides) -> ferridriver::error::Result<TestConfig> {
  apply_profile(&mut config, overrides)?;
  apply_early_env(&mut config);
  // CLI overrides (highest priority).
  apply_reporter_overrides(&mut config, overrides);
  apply_browser_overrides(&mut config, overrides);
  apply_run_overrides(&mut config, overrides)?;
  apply_late_env(&mut config);
  config.apply_command_line();

  config.workers = Some(config.worker_count());

  // Normalize browser↔backend consistency after all overrides are applied.
  config.browser.apply_use_engine();
  config.browser.resolve_kinds()?;
  config.browser.normalize();
  config.apply_use_options();

  for retries in std::iter::once(&config.retries).chain(config.projects.iter().filter_map(|p| p.retries.as_ref())) {
    crate::retries::check(retries).map_err(|error| ferridriver::FerriError::invalid_argument("retries", error))?;
  }

  Ok(config)
}

/// `--profile`: the named profile merged over the config.
fn apply_profile(config: &mut TestConfig, overrides: &CliOverrides) -> ferridriver::error::Result<()> {
  use ferridriver::FerriError;
  // Apply profile overrides.
  if let Some(profile_name) = &overrides.profile {
    if let Some(profile_value) = config.profiles.get(profile_name) {
      let mut base = serde_json::to_value(&*config)?;
      json_merge(&mut base, profile_value);
      *config = serde_json::from_value(base)?;
    } else {
      return Err(FerriError::invalid_argument(
        "profile",
        format!("profile '{profile_name}' not found in config"),
      ));
    }
  }
  Ok(())
}

/// `FERRIDRIVER_*` variables that CLI flags still override.
fn apply_early_env(config: &mut TestConfig) {
  // Environment variable overrides.
  if let Ok(w) = std::env::var("FERRIDRIVER_WORKERS")
    && let Ok(v) = ferridriver_config::test::parse_workers(&w)
  {
    config.workers = Some(v);
  }
  if let Ok(r) = std::env::var("FERRIDRIVER_RETRIES")
    && let Ok(v) = r.parse()
  {
    config.retries = Retries::Count(v);
  }
  if let Ok(t) = std::env::var("FERRIDRIVER_TIMEOUT")
    && let Ok(v) = t.parse()
  {
    config.timeout = v;
  }
  if let Ok(b) = std::env::var("FERRIDRIVER_BACKEND") {
    config.browser.backend = b;
  }
}

/// `--reporter`, `--add-reporter` and the shard a sharded run names.
fn apply_reporter_overrides(config: &mut TestConfig, overrides: &CliOverrides) {
  if !overrides.reporter.is_empty() {
    config.reporter = overrides.reporter.iter().map(|spec| reporter_from_flag(spec)).collect();
  }
  // Playwright's `--add-reporter`: appended to whatever the config or
  // `--reporter` chose, once each.
  for spec in &overrides.add_reporter {
    let entry = reporter_from_flag(spec);
    if !config.reporter.iter().any(|r| r.name == entry.name) {
      config.reporter.push(entry);
    }
  }
  // A sharded run's blob and stream name their shard in the header, and the
  // blob in its file name, unless the config already said otherwise.
  if let Some(shard) = overrides.shard.as_ref().or(config.shard.as_ref()) {
    for entry in &mut config.reporter {
      if matches!(entry.name.as_str(), "blob" | "stream") {
        entry
          .options
          .entry("shardIndex".to_string())
          .or_insert_with(|| serde_json::Value::from(shard.current));
        entry
          .options
          .entry("shardTotal".to_string())
          .or_insert_with(|| serde_json::Value::from(shard.total));
      }
    }
  }
}

/// Flags that choose and configure the browser.
fn apply_browser_overrides(config: &mut TestConfig, overrides: &CliOverrides) {
  let mut used = ferridriver_config::test::ContextConfig {
    headless: overrides.headless_override,
    base_url: overrides.base_url.clone(),
    is_mobile: overrides.is_mobile,
    has_touch: overrides.has_touch,
    color_scheme: overrides.color_scheme.clone().map(ColorSchemeSetting::Scheme),
    locale: overrides.locale.clone(),
    offline: overrides.offline,
    bypass_csp: overrides.bypass_csp,
    storage_state: overrides.storage_state.clone().map(StorageStateSetting::Path),
    ..Default::default()
  };
  if let Some(headless) = overrides.headless_override {
    config.browser.headless = headless;
    config.browser.headless_override = Some(headless);
  }
  if let Some(ref b) = overrides.browser {
    config.browser.browser.clone_from(b);
    if overrides.backend.is_none() {
      config.browser.backend = "auto".into();
    }
    if overrides.transport.is_none() {
      config.browser.transport = None;
    }
  }
  if let Some(ref b) = overrides.backend {
    config.browser.backend.clone_from(b);
  }
  if let Some(t) = overrides.transport {
    config.browser.transport = Some(t);
  }
  if let Some(ref ch) = overrides.channel {
    config.browser.channel = Some(ch.clone());
    config.browser.use_options.channel = Some(ch.clone());
  }
  if let Some(ref p) = overrides.executable_path {
    config.browser.executable_path = Some(p.clone());
    if let Some(launch) = &mut config.browser.use_options.launch_options {
      launch.executable_path = None;
    }
  }
  if let Some(ref connect) = overrides.connect {
    config.browser.connect = Some(connect.clone());
  }
  if !overrides.browser_args.is_empty() {
    config.browser.args.clone_from(&overrides.browser_args);
  }
  if let Some(ref url) = overrides.base_url {
    config.base_url = Some(url.clone());
  }
  if overrides.viewport_width.is_some() || overrides.viewport_height.is_some() {
    let mut viewport = config
      .browser
      .viewport
      .as_ref()
      .and_then(ferridriver_config::browser::ViewportOverride::size)
      .unwrap_or_default();
    if let Some(width) = overrides.viewport_width {
      viewport.width = width;
    }
    if let Some(height) = overrides.viewport_height {
      viewport.height = height;
    }
    used.viewport = Some(ferridriver_config::browser::ViewportOverride::Size(viewport));
  }
  config.command_line.use_options = used;
}

/// Flags that shape the run itself.
fn apply_run_overrides(config: &mut TestConfig, overrides: &CliOverrides) -> ferridriver::error::Result<()> {
  use ferridriver::FerriError;
  if let Some(w) = overrides.workers {
    config.workers = Some(w);
  }
  *config.command_line = ferridriver_config::test::CommandLine {
    timeout: overrides.timeout,
    retries: overrides.retries.map(Retries::Count),
    output_dir: overrides.output_dir.as_ref().map(PathBuf::from),
    fully_parallel: overrides.fully_parallel,
    repeat_each: overrides.repeat_each,
    step_timeout: overrides.bdd_step_timeout,
    trace: overrides.trace.as_deref().map(TraceMode::parse_label),
    video: overrides.video.as_deref().map(VideoMode::parse_label),
    use_options: std::mem::take(&mut config.command_line.use_options),
  };
  config.quiet |= overrides.quiet;
  if let Some(ref patterns) = overrides.test_match {
    config.test_match.clone_from(patterns);
  }
  if overrides.forbid_only {
    config.forbid_only = true;
  }
  if let Some(ref ss) = overrides.storage_state {
    config.storage_state = Some(ss.clone());
  }
  if let Some(mode) = overrides.update_snapshots {
    config.update_snapshots = mode;
  }
  if let Some(method) = overrides.update_source_method {
    config.update_source_method = method;
  }
  if let Some(n) = overrides.max_failures {
    config.max_failures = n;
  }
  if overrides.fail_fast {
    config.fail_fast = true;
  }
  if let Some(t) = overrides.global_timeout {
    config.global_timeout = t;
  }
  if overrides.ignore_snapshots {
    config.ignore_snapshots = true;
  }
  if overrides.pass_with_no_tests {
    config.pass_with_no_tests = true;
  }
  if let Some(ref ts) = overrides.tsconfig {
    config.tsconfig = Some(ts.clone());
  }
  if let Some(ref n) = overrides.name {
    config.name = Some(n.clone());
  }
  if overrides.fail_on_flaky_tests {
    config.fail_on_flaky_tests = true;
  }
  for spec in &overrides.module_aliases {
    let (from, to) = spec.split_once('=').ok_or_else(|| {
      FerriError::invalid_argument(
        "module-alias",
        format!("invalid --module-alias {spec:?} (expected <specifier>=<native module>)"),
      )
    })?;
    config
      .module_aliases
      .insert(from.trim().to_string(), to.trim().to_string());
  }
  Ok(())
}

/// `FERRIDRIVER_*` variables that override CLI flags.
fn apply_late_env(config: &mut TestConfig) {
  if let Ok(t) = std::env::var("FERRIDRIVER_GLOBAL_TIMEOUT")
    && let Ok(v) = t.parse()
  {
    config.global_timeout = v;
  }
  if let Ok(v) = std::env::var("FERRIDRIVER_VIDEO") {
    config.command_line.video = Some(VideoMode::parse_label(&v));
  }
  if let Ok(t) = std::env::var("FERRIDRIVER_TRACE") {
    config.command_line.trace = Some(TraceMode::parse_label(&t));
  }
}

fn json_merge(base: &mut serde_json::Value, overlay: &serde_json::Value) {
  match (base, overlay) {
    (serde_json::Value::Object(base_map), serde_json::Value::Object(overlay_map)) => {
      for (key, value) in overlay_map {
        if let Some(existing) = base_map.get_mut(key) {
          json_merge(existing, value);
        } else {
          base_map.insert(key.clone(), value.clone());
        }
      }
    },
    (base, _) => {
      *base = overlay.clone();
    },
  }
}

#[cfg(test)]
mod tests {
  use super::{CliOverrides, TestConfig, resolve_config_from};

  #[test]
  fn a_flag_goes_over_every_project() {
    let mut config: TestConfig = serde_json::from_value(serde_json::json!({
      "projects": [{
        "name": "own",
        "retries": 3,
        "timeout": 1000,
        "outputDir": "own",
        "fullyParallel": true,
        "use": {
          "baseURL": "http://project.example.com",
          "headless": false,
          "trace": { "mode": "off", "screenshots": false },
          "video": "off",
          "locale": "de-DE",
          "hasTouch": true,
        },
      }],
    }))
    .expect("config");
    config.timeout = 2000;
    let resolved = |overrides: &CliOverrides| {
      let config = resolve_config_from(config.clone(), overrides).expect("resolve");
      config.merge_project(&config.projects[0])
    };

    let own = resolved(&CliOverrides::default());
    assert_eq!((own.timeout, own.retries.most(), own.fully_parallel), (1000, 3, true));
    assert_eq!(own.output_dir, std::path::Path::new("own"));
    assert_eq!(own.base_url.as_deref(), Some("http://project.example.com"));

    let flagged = resolved(&CliOverrides {
      timeout: Some(3000),
      retries: Some(0),
      output_dir: Some("flag".into()),
      fully_parallel: Some(false),
      base_url: Some("http://flag.example.com".into()),
      headless_override: Some(true),
      trace: Some("on".into()),
      video: Some("on".into()),
      has_touch: Some(false),
      ..CliOverrides::default()
    });
    assert_eq!(
      (flagged.timeout, flagged.retries.most(), flagged.fully_parallel),
      (3000, 0, false)
    );
    assert_eq!(flagged.output_dir, std::path::Path::new("flag"));
    assert_eq!(flagged.base_url.as_deref(), Some("http://flag.example.com"));
    assert!(flagged.browser.headless);
    assert_eq!(flagged.trace, super::TraceMode::On);
    assert_eq!(flagged.video.mode, super::VideoMode::On);
    let used = &flagged.browser.use_options;
    assert_eq!((used.has_touch, used.locale.as_deref()), (Some(false), Some("de-DE")));
    let trace = used.trace.as_ref().expect("trace");
    assert_eq!(trace.screenshots, Some(false), "a mode leaves what is recorded alone");
  }

  #[test]
  fn module_alias_flags_merge_over_config() {
    let mut config = TestConfig::default();
    config
      .module_aliases
      .insert("@playwright/test".to_string(), "ferridriver".to_string());
    let overrides = CliOverrides {
      module_aliases: vec![
        "@playwright/test = @ferridriver/test".to_string(),
        "playwright=ferridriver".to_string(),
      ],
      ..Default::default()
    };

    let resolved = resolve_config_from(config, &overrides).expect("resolve");
    assert_eq!(
      resolved.module_aliases.get("@playwright/test").map(String::as_str),
      Some("@ferridriver/test"),
      "CLI flag wins over the config entry"
    );
    assert_eq!(
      resolved.module_aliases.get("playwright").map(String::as_str),
      Some("ferridriver")
    );
  }

  #[test]
  fn module_alias_flag_without_equals_is_rejected() {
    let overrides = CliOverrides {
      module_aliases: vec!["@playwright/test".to_string()],
      ..Default::default()
    };
    let err = resolve_config_from(TestConfig::default(), &overrides).expect_err("must reject");
    assert!(
      err.to_string().contains("expected <specifier>=<native module>"),
      "{err}"
    );
  }

  #[test]
  fn cli_parses_equals_flags_and_libtest_flags() {
    let parsed = super::parse_cli_args_from([
      "e2e",
      "--workers=2",
      "--test-threads=3",
      "--grep=login",
      "--grep-invert=slow",
      "--skip=flaky",
      "--nocapture",
      "--ignored",
      "--include-ignored",
      "--browser=firefox",
      "--base-url=http://127.0.0.1:4000",
      "--config=custom.toml",
      "--reporter=list,json",
      "--shuffle=42",
      "--list",
      "--format=terse",
    ])
    .expect("valid libtest + ferridriver args");

    assert_eq!(parsed.overrides.workers, Some(3));
    assert_eq!(parsed.overrides.grep.as_deref(), Some("login"));
    assert_eq!(parsed.overrides.grep_invert.as_deref(), Some("(?:slow)|(?:flaky)"));
    assert_eq!(parsed.overrides.browser.as_deref(), Some("firefox"));
    assert_eq!(parsed.overrides.base_url.as_deref(), Some("http://127.0.0.1:4000"));
    assert_eq!(parsed.overrides.config_path.as_deref(), Some("custom.toml"));
    assert_eq!(parsed.overrides.reporter, vec!["list", "json"]);
    assert_eq!(parsed.overrides.shuffle.as_deref(), Some("42"));
    assert!(parsed.overrides.list_only);
    assert_eq!(parsed.list_format, super::ListFormat::Terse);
    assert!(parsed.ignored_only);
    assert!(parsed.include_ignored);
  }

  #[test]
  fn cli_maps_positional_args_and_exact_to_grep() {
    let sub = super::parse_cli_args_from(["e2e", "alpha", "beta (1)"]).expect("positionals");
    assert_eq!(sub.overrides.grep.as_deref(), Some(r"alpha|beta \(1\)"));

    let exact = super::parse_cli_args_from(["e2e", "suite::my_test", "--exact"]).expect("exact");
    assert!(exact.exact);
    assert_eq!(exact.overrides.grep.as_deref(), Some("^(?:suite::my_test)$"));
  }

  #[test]
  fn cli_handles_help_json_format_and_rejects_unknown_flags() {
    let help = super::parse_cli_args_from(["e2e", "--help"]).expect("help");
    assert!(help.show_help);

    let json_list = super::parse_cli_args_from(["e2e", "--list", "--format", "json"]).expect("json");
    assert_eq!(json_list.list_format, super::ListFormat::Json);
    assert!(json_list.overrides.list_json);

    let err = super::parse_cli_args_from(["e2e", "--definitely-not-a-flag"]).expect_err("unknown flag");
    assert!(err.contains("--definitely-not-a-flag"), "{err}");
  }

  #[test]
  fn env_overrides_cover_forwarded_rust_test_vars() {
    let vars = std::collections::BTreeMap::from([
      ("FERRITEST_HEADLESS", "0"),
      ("FERRITEST_BROWSER", "firefox"),
      ("FERRITEST_BACKEND", "bidi"),
      ("FERRITEST_WORKERS", "2"),
      ("FERRITEST_GREP", "checkout"),
      ("FERRITEST_TAG", "smoke"),
      ("FERRITEST_RETRIES", "1"),
      ("FERRITEST_TIMEOUT", "45000"),
      ("FERRITEST_TRACE", "retain-on-failure"),
      ("FERRITEST_VIDEO", "on-first-retry"),
      ("FERRITEST_REPORTER", "list, junit=results.xml"),
      ("FERRITEST_PROJECT", "desktop, mobile"),
      ("FERRITEST_LAST_FAILED", "1"),
      ("FERRITEST_UPDATE_SNAPSHOTS", "all"),
      ("FERRITEST_PROFILE", "ci"),
      ("FERRITEST_LIST", "1"),
    ]);
    let mut overrides = CliOverrides::default();
    super::apply_env_overrides_from(&mut overrides, |name| vars.get(name).map(|v| (*v).to_string()));

    assert_eq!(overrides.headless_override, Some(false));
    assert_eq!(overrides.browser.as_deref(), Some("firefox"));
    assert_eq!(overrides.backend.as_deref(), Some("bidi"));
    assert_eq!(overrides.workers, Some(2));
    assert_eq!(overrides.grep.as_deref(), Some("checkout"));
    assert_eq!(overrides.tag.as_deref(), Some("smoke"));
    assert_eq!(overrides.retries, Some(1));
    assert_eq!(overrides.timeout, Some(45_000));
    assert_eq!(overrides.trace.as_deref(), Some("retain-on-failure"));
    assert_eq!(overrides.video.as_deref(), Some("on-first-retry"));
    assert_eq!(overrides.reporter, vec!["list", "junit=results.xml"]);
    assert_eq!(overrides.project_filter, vec!["desktop", "mobile"]);
    assert!(overrides.last_failed);
    assert_eq!(
      overrides.update_snapshots,
      Some(ferridriver_config::test::UpdateSnapshotsMode::All)
    );
    assert_eq!(overrides.profile.as_deref(), Some("ci"));
    assert!(overrides.list_only);
  }
}
