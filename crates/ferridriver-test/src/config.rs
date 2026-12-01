//! Test runner configuration: re-exports the data types from `ferridriver-config`
//! and adds runtime-only helpers (CLI argument parsing, override merging,
//! environment-variable resolution).
//!
//! Programmatic suite hooks live on [`crate::model::TestHooks`] -- they cannot
//! be part of `TestConfig` because their type closes over runtime fixture
//! and failure types defined in this crate.

pub use ferridriver_config::test::{
  BddIsolation, BrowserConfig, CliOverrides, ColorSchemeSetting, ContextConfig, DEFAULT_EXPECT_TIMEOUT_MS,
  ExpectConfig, GeolocationConfig, GracefulShutdown, HttpCredentialsConfig, ProjectConfig, ProxyConfig,
  ReportSlowTestsConfig, ReporterConfig, RetryStrategy, ScreenshotMode, ScreenshotOption, ShardArg, StringOrList,
  TestConfig, TestLocation, ToHaveScreenshotConfig, ToMatchAriaSnapshotConfig, ToMatchSnapshotConfig, ToPassConfig,
  TraceMode, TraceOption, UpdateSnapshotsMode, VideoConfig, VideoMode, VideoOption, ViewportConfig, ViewportOverride,
  WebServerConfig, expand_device_keys,
};

use std::path::Path;
use std::path::PathBuf;

// ── CLI parsing ─────────────────────────────────────────────────────────────

/// Parse common CLI args from `std::env::args()` into [`CliOverrides`].
///
/// Handles all flags shared between E2E tests and BDD tests, plus BDD-specific
/// flags (`--tags`, `--dry-run`, `--strict`, `--fail-fast`, `--step-timeout`,
/// `--order`, `--language`). BDD flags are silently ignored when running
/// non-BDD test runs.
///
/// `FERRITEST_*` environment variables seed the overrides first (the channel
/// `ferridriver test` uses to reach harness binaries spawned through
/// cargo/nextest, where extra CLI flags would be rejected by libtest
/// binaries in the same run); explicit CLI flags win over them.
/// `--debug`, `--debug start` or `--debug fail` from a harness binary's own
/// argv.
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
  let args: Vec<String> = std::env::args().collect();
  let Some(at) = args.iter().position(|a| a == "--debug") else {
    return Ok(None);
  };
  match args.get(at + 1).filter(|v| !v.starts_with('-')) {
    Some(value) => value.parse().map(Some),
    None => Ok(Some(crate::debug::DebugMode::Start)),
  }
}

#[must_use]
pub fn parse_common_cli_args() -> CliOverrides {
  let args: Vec<String> = std::env::args().collect();
  let mut overrides = CliOverrides::default();
  apply_env_overrides(&mut overrides);
  let mut i = 1;
  while let Some(arg) = args.get(i) {
    let value = args.get(i + 1);
    let consumed = if apply_cli_switch(&mut overrides, arg) {
      false
    } else if apply_cli_value(&mut overrides, arg, value) {
      true
    } else {
      apply_cli_optional_value(&mut overrides, arg, value).unwrap_or(false)
    };
    i += 1 + usize::from(consumed);
  }
  overrides
}

/// A flag that takes no value. `false` when `arg` is not one.
fn apply_cli_switch(overrides: &mut CliOverrides, arg: &str) -> bool {
  match arg {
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
    _ => return false,
  }
  true
}

/// A flag whose value is the next argument, taken whatever it is. `false`
/// when `arg` is not one.
fn apply_cli_value(overrides: &mut CliOverrides, arg: &str, value: Option<&String>) -> bool {
  match arg {
    "--workers" | "-j" => overrides.workers = value.and_then(|v| ferridriver_config::test::parse_workers(v).ok()),
    "--retries" => overrides.retries = value.and_then(|v| v.parse().ok()),
    "--timeout" => overrides.timeout = value.and_then(|v| v.parse().ok()),
    "--backend" => overrides.backend = value.cloned(),
    "--grep" | "-g" => overrides.grep = value.cloned(),
    "--tag" => overrides.tag = value.cloned(),
    "--max-failures" => overrides.max_failures = value.and_then(|v| v.parse().ok()),
    "--repeat-each" => overrides.repeat_each = value.and_then(|v| v.parse().ok()),
    "--global-timeout" => overrides.global_timeout = value.and_then(|v| v.parse().ok()),
    "--tsconfig" => overrides.tsconfig = value.cloned(),
    "--project" => {
      if let Some(name) = value {
        overrides.project_filter.push(name.clone());
      }
    },
    "--teardown" => overrides.teardown = value.cloned(),
    "--profile" => overrides.profile = value.cloned(),
    "--tags" | "-t" => overrides.bdd_tags = value.cloned(),
    "--step-timeout" => overrides.bdd_step_timeout = value.and_then(|v| v.parse().ok()),
    "--order" => overrides.bdd_order = value.cloned(),
    "--language" => overrides.bdd_language = value.cloned(),
    _ => return false,
  }
  true
}

/// A flag whose value is optional. `Some(true)` when it took the next
/// argument as its value, `None` when `arg` is not one.
fn apply_cli_optional_value(overrides: &mut CliOverrides, arg: &str, value: Option<&String>) -> Option<bool> {
  match arg {
    // Consumed by `parse_debug_mode`; skipped here so its optional value
    // is not mistaken for a positional.
    "--debug" => Some(value.is_some_and(|v| !v.starts_with('-'))),
    "--update-snapshots" | "-u" => {
      // A bare flag means `changed`, Playwright's preset.
      let parsed = value.and_then(|v| UpdateSnapshotsMode::parse(v).ok());
      overrides.update_snapshots = Some(parsed.unwrap_or(UpdateSnapshotsMode::Changed));
      Some(parsed.is_some())
    },
    "--only-changed" => match value {
      Some(value) if !value.starts_with('-') => {
        overrides.only_changed = Some(value.clone());
        Some(true)
      },
      _ => {
        overrides.only_changed = Some(String::new());
        Some(false)
      },
    },
    _ => None,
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
    .collect()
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
  fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
  }
  if let Some(v) = env("FERRITEST_HEADLESS") {
    overrides.headless_override = Some(v != "0" && v != "false");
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

  config.workers = Some(config.worker_count());

  // Normalize browser↔backend consistency after all overrides are applied.
  config.browser.apply_use_engine();
  config.browser.resolve_kinds()?;
  config.browser.normalize();
  config.apply_use_options();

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
    config.retries = v;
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
  if let Some(shard) = &overrides.shard {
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
  if let Some(headless) = overrides.headless_override {
    config.browser.headless = headless;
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
  }
  if let Some(ref p) = overrides.executable_path {
    config.browser.executable_path = Some(p.clone());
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
    config.browser.viewport = Some(ferridriver_config::browser::ViewportOverride::Size(viewport));
  }
  if let Some(m) = overrides.is_mobile {
    config.browser.use_options.is_mobile = m;
  }
  if let Some(t) = overrides.has_touch {
    config.browser.use_options.has_touch = t;
  }
  if let Some(ref cs) = overrides.color_scheme {
    config.browser.use_options.color_scheme = Some(ColorSchemeSetting::Scheme(cs.clone()));
  }
  if let Some(ref l) = overrides.locale {
    config.browser.use_options.locale = Some(l.clone());
  }
  if let Some(o) = overrides.offline {
    config.browser.use_options.offline = o;
  }
  if let Some(b) = overrides.bypass_csp {
    config.browser.use_options.bypass_csp = b;
  }
}

/// Flags that shape the run itself.
fn apply_run_overrides(config: &mut TestConfig, overrides: &CliOverrides) -> ferridriver::error::Result<()> {
  use ferridriver::FerriError;
  if let Some(w) = overrides.workers {
    config.workers = Some(w);
  }
  if let Some(t) = overrides.timeout {
    config.timeout = t;
  }
  if let Some(r) = overrides.retries {
    config.retries = r;
  }
  if let Some(dir) = &overrides.output_dir {
    config.output_dir = PathBuf::from(dir);
  }
  if let Some(ref patterns) = overrides.test_match {
    config.test_match.clone_from(patterns);
  }
  if overrides.forbid_only {
    config.forbid_only = true;
  }
  if let Some(video) = &overrides.video {
    config.video.mode = VideoMode::parse_label(video);
  }
  if let Some(trace) = &overrides.trace {
    config.trace = TraceMode::parse_label(trace);
  }
  if let Some(ref ss) = overrides.storage_state {
    config.storage_state = Some(ss.clone());
  }
  if let Some(mode) = overrides.update_snapshots {
    config.update_snapshots = mode;
  }
  if let Some(n) = overrides.max_failures {
    config.max_failures = n;
  }
  if let Some(n) = overrides.repeat_each {
    config.repeat_each = n;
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
  if let Some(p) = overrides.fully_parallel {
    config.fully_parallel = p;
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
    config.video.mode = VideoMode::parse_label(&v);
  }
  if let Ok(t) = std::env::var("FERRIDRIVER_TRACE") {
    config.trace = TraceMode::parse_label(&t);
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
}
