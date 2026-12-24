//! `ferridriver rust-test` — the cargo test wrapper.
//!
//! Three ways to run the same command: once, on every source/config change,
//! or under the web app in `ui`. All three build it through
//! [`build_base_test_command`], so the `FERRITEST_*` / `FERRIDRIVER_*`
//! environment a harness binary reads cannot differ between a plain run and
//! a watched one.

pub(crate) mod ui;

use std::path::{Path, PathBuf};

use ferridriver_config::FerridriverConfig;

use crate::cli;
use crate::ui as term;

/// `cargo test` or `cargo nextest`, with the arguments only one of them has.
fn runner_command(args: &cli::RustTestArgs, runner: cli::TestRunner) -> std::process::Command {
  let mut cmd = std::process::Command::new("cargo");
  match runner {
    cli::TestRunner::Nextest => {
      cmd.arg("nextest");
      cmd.arg(if args.list { "list" } else { "run" });
      if let Some(profile) = args.profile.as_deref() {
        cmd.arg("--profile").arg(profile);
      }
      if let Some(workers) = args.workers.filter(|_| !args.list) {
        cmd.arg("--test-threads").arg(workers.to_string());
      }
    },
    cli::TestRunner::Cargo => {
      cmd.arg("test");
      if let Some(profile) = args.profile.as_deref() {
        cmd.env("FERRITEST_PROFILE", profile);
      }
    },
  }
  cmd
}

/// Build the underlying cargo command shared by the plain `rust-test` path,
/// watch mode, and the `--ui` cycle spawner: runner selection, `FERRITEST_*` /
/// `FERRIDRIVER_*` env exports, and Cargo package/build filters.
///
/// When `include_target_filters` is `true`, Cargo target flags (`--lib`,
/// `--bins`, `--test <TARGET>`) are appended as well. The `--ui` run cycle
/// passes `false` because it scopes each run to the exact `--test <bin>`
/// targets holding the user's selected tests.
pub(crate) fn build_base_test_command(
  args: &cli::RustTestArgs,
  runner: cli::TestRunner,
  include_target_filters: bool,
) -> std::process::Command {
  let mut cmd = runner_command(args, runner);

  // Config forwarding so harness binaries resolve the same config file even
  // when Cargo sets their cwd to a workspace member directory.
  if let Some(path) = args.config.path.as_deref() {
    cmd.env("FERRIDRIVER_CONFIG", resolve_config_env_path(path));
  }
  if args.config.no_inherit {
    cmd.env("FERRIDRIVER_NO_INHERIT", "1");
  }

  // Harness environment forwarding.
  if let Some(headless) = args.windows.headless_override() {
    cmd.env("FERRITEST_HEADLESS", if headless { "1" } else { "0" });
  }
  if let Some(browser) = args.browser.as_deref() {
    cmd.env("FERRITEST_BROWSER", browser);
  }
  if let Some(backend) = args.backend.as_deref() {
    cmd.env("FERRITEST_BACKEND", backend);
  }
  if let Some(workers) = args.workers {
    cmd.env("FERRITEST_WORKERS", workers.to_string());
  }
  if let Some(grep) = args.grep.as_deref() {
    cmd.env("FERRITEST_GREP", grep);
  }
  if let Some(tag) = args.tag.as_deref() {
    cmd.env("FERRITEST_TAG", tag);
  }
  if let Some(retries) = args.retries {
    cmd.env("FERRITEST_RETRIES", retries.to_string());
  }
  if let Some(timeout) = args.timeout {
    cmd.env("FERRITEST_TIMEOUT", timeout.to_string());
  }
  if let Some(trace) = args.trace.as_deref() {
    cmd.env("FERRIDRIVER_TRACE", trace);
    cmd.env("FERRITEST_TRACE", trace);
  }
  if let Some(video) = args.video.as_deref() {
    cmd.env("FERRIDRIVER_VIDEO", video);
    cmd.env("FERRITEST_VIDEO", video);
  }
  if !args.reporter.is_empty() {
    cmd.env("FERRITEST_REPORTER", args.reporter.join(","));
  }
  if !args.project.is_empty() {
    cmd.env("FERRITEST_PROJECT", args.project.join(","));
  }
  if args.last_failed {
    cmd.env("FERRITEST_LAST_FAILED", "1");
  }
  if let Some(mode) = args.update_snapshots {
    cmd.env("FERRITEST_UPDATE_SNAPSHOTS", update_snapshots_env_value(mode));
  }
  if let Some(mode) = args.debug {
    cmd.env("FERRITEST_DEBUG", debug_mode_env_value(mode));
  }
  if args.list {
    cmd.env("FERRITEST_LIST", "1");
  }

  // Cargo package, target, and build flags.
  for pkg in &args.packages {
    cmd.arg("-p").arg(pkg);
  }
  if args.workspace {
    cmd.arg("--workspace");
  }
  if include_target_filters {
    if args.lib {
      cmd.arg("--lib");
    }
    if args.bins {
      cmd.arg("--bins");
    }
    for target in &args.tests {
      cmd.arg("--test").arg(target);
    }
  }
  for features in &args.features {
    cmd.arg("--features").arg(features);
  }
  if args.all_features {
    cmd.arg("--all-features");
  }
  if args.release {
    cmd.arg("--release");
  }

  cmd
}

/// Build the underlying cargo command with all Cargo target filters included.
pub(crate) fn base_test_command(args: &cli::RustTestArgs, runner: cli::TestRunner) -> std::process::Command {
  build_base_test_command(args, runner, true)
}

/// The exact command `ferridriver rust-test` runs once — shared with watch
/// mode, which re-runs it per file change.
fn full_test_command(args: &cli::RustTestArgs, chosen_runner: cli::TestRunner) -> std::process::Command {
  use std::process::Stdio;
  let mut cmd = base_test_command(args, chosen_runner);
  if let Some(filter) = args.filter.as_deref() {
    // nextest lists every binary before it applies the filter; handing the
    // filter to the harnesses as well keeps those listings short.
    if chosen_runner == cli::TestRunner::Nextest && args.grep.is_none() {
      cmd.env("FERRITEST_GREP", filter);
    }
    cmd.arg(filter);
  }

  let needs_cargo_list_arg = args.list && chosen_runner == cli::TestRunner::Cargo;
  if needs_cargo_list_arg || !args.passthrough.is_empty() {
    cmd.arg("--");
    if needs_cargo_list_arg && !args.passthrough.iter().any(|arg| arg == "--list") {
      cmd.arg("--list");
    }
    for arg in &args.passthrough {
      cmd.arg(arg);
    }
  }
  cmd
    .stdout(Stdio::inherit())
    .stderr(Stdio::inherit())
    .stdin(Stdio::inherit());
  cmd
}

/// Resolve the `CliOverrides` corresponding to `args` for watch / UI config
/// resolution.
pub(crate) fn cli_overrides(
  args: &cli::RustTestArgs,
  runner: cli::TestRunner,
) -> ferridriver_test::config::CliOverrides {
  ferridriver_test::config::CliOverrides {
    headless_override: args.windows.headless_override(),
    browser: args.browser.clone(),
    backend: args.backend.clone(),
    workers: args.workers.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
    grep: args.grep.clone(),
    tag: args.tag.clone(),
    retries: args.retries,
    timeout: args.timeout,
    trace: args.trace.clone(),
    video: args.video.clone(),
    reporter: args.reporter.clone(),
    project_filter: args.project.clone(),
    last_failed: args.last_failed,
    update_snapshots: args.update_snapshots,
    list_only: args.list,
    // Only apply `--profile` to `TestConfig` when running via `cargo test`;
    // under nextest, `--profile` names a `.config/nextest.toml` profile.
    profile: (runner == cli::TestRunner::Cargo)
      .then(|| args.profile.clone())
      .flatten(),
    ..Default::default()
  }
}

/// File patterns watched by `ferridriver rust-test --watch` and `--ui`.
pub(crate) fn watch_globs(args: &cli::RustTestArgs) -> Vec<String> {
  let mut globs = vec![
    "**/*.rs".to_string(),
    "ferridriver.toml".to_string(),
    "**/ferridriver.toml".to_string(),
    "Cargo.toml".to_string(),
    "**/Cargo.toml".to_string(),
  ];
  if let Some(config_path) = args.config.path.as_deref()
    && let Some(name) = config_path.file_name().and_then(|n| n.to_str())
  {
    let nested = format!("**/{name}");
    if !globs.iter().any(|g| g == name) {
      globs.push(name.to_string());
    }
    if !globs.iter().any(|g| g == &nested) {
      globs.push(nested);
    }
  }
  globs
}

fn resolve_config_env_path(path: &Path) -> PathBuf {
  if path.is_absolute() {
    path.to_path_buf()
  } else if let Ok(canonical) = std::fs::canonicalize(path) {
    canonical
  } else if let Ok(cwd) = std::env::current_dir() {
    cwd.join(path)
  } else {
    path.to_path_buf()
  }
}

fn update_snapshots_env_value(mode: ferridriver_config::test::UpdateSnapshotsMode) -> &'static str {
  match mode {
    ferridriver_config::test::UpdateSnapshotsMode::All => "all",
    ferridriver_config::test::UpdateSnapshotsMode::Changed => "changed",
    ferridriver_config::test::UpdateSnapshotsMode::Missing => "missing",
    ferridriver_config::test::UpdateSnapshotsMode::None => "none",
    ferridriver_config::test::UpdateSnapshotsMode::Default => "default",
  }
}

fn debug_mode_env_value(mode: ferridriver_test::debug::DebugMode) -> &'static str {
  match mode {
    ferridriver_test::debug::DebugMode::Start => "start",
    ferridriver_test::debug::DebugMode::Fail => "fail",
  }
}

fn resolve_test_runner(args: &cli::RustTestArgs, nextest_available: bool) -> cli::TestRunner {
  if let Some(explicit) = args.runner {
    return explicit;
  }
  if !nextest_available {
    return cli::TestRunner::Cargo;
  }
  // nextest starts a process, and so a browser, per test. A filter picks a
  // few tests out of one harness, which `cargo test` runs on one browser,
  // and its `--list` prints the harness's own listing.
  if (args.filter.is_some() || args.list) && !args.lib && !args.bins {
    return cli::TestRunner::Cargo;
  }
  // These read or write one file (or terminal) for the whole run, which
  // the many processes of a nextest run would each replace.
  if args.last_failed || args.debug.is_some() || !args.reporter.is_empty() {
    return cli::TestRunner::Cargo;
  }
  cli::TestRunner::Nextest
}

fn choose_test_runner(args: &cli::RustTestArgs) -> cli::TestRunner {
  let nextest_available = args.runner.is_none() && detect_nextest_available();
  resolve_test_runner(args, nextest_available)
}

pub(crate) fn run(args: &cli::RustTestArgs) -> anyhow::Result<()> {
  let chosen_runner = choose_test_runner(args);
  let mut cmd = full_test_command(args, chosen_runner);

  tracing::info!(
    runner = chosen_runner.name(),
    args = ?cmd.get_args().collect::<Vec<_>>(),
    "running cargo tests"
  );

  let status = cmd
    .status()
    .map_err(|e| anyhow::anyhow!("failed to spawn `cargo`: {e}"))?;
  if status.success() {
    Ok(())
  } else {
    // cargo already reported the failures; its status is the run's.
    Err(crate::error::AlreadyReported(status.code().unwrap_or(ferridriver_test::exit::FAILED)).into())
  }
}

/// `ferridriver rust-test --watch`: run the test command, then re-run it
/// whenever a `.rs`, `ferridriver.toml`, or `Cargo.toml` file under the
/// working directory changes (`testIgnore` patterns from the resolved
/// `[test]` config excluded). A change arriving while a cycle runs queues
/// exactly one re-run for when it finishes; Ctrl-C / SIGTERM kill the
/// cycle's whole process group (cargo, harness binaries, browsers) and exit.
pub(crate) async fn run_watch(config: FerridriverConfig, args: cli::RustTestArgs) -> anyhow::Result<()> {
  let chosen_runner = choose_test_runner(&args);
  let overrides = cli_overrides(&args, chosen_runner);
  let test_config = ferridriver_test::config::resolve_config_from(*config.test, &overrides)
    .map_err(|e| anyhow::anyhow!("config error: {e}"))?;
  let cwd = std::env::current_dir()?;
  let globs: Vec<_> = watch_globs(&args).into_iter().map(Into::into).collect();
  let watcher = ferridriver_test::watch::FileWatcher::new(&cwd, &globs, &test_config.test_ignore)
    .map_err(|e| anyhow::anyhow!("start file watcher: {e}"))?;
  let mut sigterm = crate::commands::lifetime::Termination::new()?;

  loop {
    let cmd = full_test_command(&args, chosen_runner);
    // Fresh process group so an interrupt kills cargo + harness
    // binaries + their browsers without touching this process.
    #[cfg(unix)]
    let cmd = {
      let mut cmd = cmd;
      std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
      cmd
    };
    let mut child = tokio::process::Command::from(cmd)
      .spawn()
      .map_err(|e| anyhow::anyhow!("failed to spawn `cargo`: {e}"))?;
    let pid = child.id();

    let mut rerun_pending = false;
    let status = loop {
      tokio::select! {
        status = child.wait() => break status?,
        _ = tokio::signal::ctrl_c() => {
          ui::kill_process_group(pid);
          return Ok(());
        },
        () = sigterm.recv() => {
          ui::kill_process_group(pid);
          return Ok(());
        },
        change = watcher.recv() => {
          if change.is_some() {
            let _ = watcher.drain_deduped();
            rerun_pending = true;
          }
        },
      }
    };

    let outcome = if status.success() {
      term::success("passed")
    } else {
      term::failure("failed")
    };
    if rerun_pending {
      term::say(&format!(
        "\n{}  {outcome}; files changed during the run — re-running\n",
        term::badge("watch", &console::Style::new().on_cyan().black())
      ));
      continue;
    }
    term::say(&format!(
      "\n{}  {outcome}; waiting for changes {}\n",
      term::badge("watch", &console::Style::new().on_cyan().black()),
      term::dim("(Ctrl-C to quit)")
    ));
    tokio::select! {
      _ = tokio::signal::ctrl_c() => return Ok(()),
      () = sigterm.recv() => return Ok(()),
      change = watcher.recv() => {
        if change.is_none() {
          return Ok(());
        }
        let _ = watcher.drain_deduped();
      },
    }
  }
}

fn detect_nextest_available() -> bool {
  // Probe for nextest availability with `cargo nextest --version`. Cheap (~5ms).
  std::process::Command::new("cargo")
    .args(["nextest", "--version"])
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .status()
    .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
  use clap::Parser as _;
  use rustc_hash::FxHashMap;

  use super::*;

  fn parse_rust_test(tokens: &[&str]) -> cli::RustTestArgs {
    let mut full = vec!["ferridriver", "rust-test"];
    full.extend_from_slice(tokens);
    let parsed = cli::Cli::try_parse_from(full).expect("valid rust-test cli args");
    match parsed.command {
      cli::Command::RustTest(args) => args,
      _ => panic!("expected RustTest subcommand"),
    }
  }

  fn cmd_args(cmd: &std::process::Command) -> Vec<String> {
    cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
  }

  fn cmd_envs(cmd: &std::process::Command) -> FxHashMap<String, Option<String>> {
    cmd
      .get_envs()
      .map(|(k, v)| {
        (
          k.to_string_lossy().into_owned(),
          v.map(|val| val.to_string_lossy().into_owned()),
        )
      })
      .collect()
  }

  #[test]
  fn the_whole_workspace_is_selected_in_place_of_packages() {
    let args = parse_rust_test(&["--workspace", "--test", "e2e"]);
    for runner in [cli::TestRunner::Cargo, cli::TestRunner::Nextest] {
      let command = cmd_args(&base_test_command(&args, runner));
      assert!(
        command.ends_with(&["--workspace", "--test", "e2e"].map(String::from)),
        "{command:?}"
      );
    }
    let both = ["ferridriver", "rust-test", "--workspace", "-p", "one"];
    assert!(cli::Cli::try_parse_from(both).is_err());
  }

  #[test]
  fn cargo_target_and_build_flags_forward_to_cargo_and_nextest() {
    let args = parse_rust_test(&[
      "-p",
      "my-app",
      "--test",
      "e2e",
      "--test",
      "smoke",
      "--lib",
      "--bins",
      "-F",
      "feat_a,feat_b",
      "--all-features",
      "--release",
    ]);

    let cargo_cmd = base_test_command(&args, cli::TestRunner::Cargo);
    assert_eq!(
      cmd_args(&cargo_cmd),
      vec![
        "test",
        "-p",
        "my-app",
        "--lib",
        "--bins",
        "--test",
        "e2e",
        "--test",
        "smoke",
        "--features",
        "feat_a,feat_b",
        "--all-features",
        "--release",
      ]
    );

    let nextest_cmd = base_test_command(&args, cli::TestRunner::Nextest);
    assert_eq!(
      cmd_args(&nextest_cmd),
      vec![
        "nextest",
        "run",
        "-p",
        "my-app",
        "--lib",
        "--bins",
        "--test",
        "e2e",
        "--test",
        "smoke",
        "--features",
        "feat_a,feat_b",
        "--all-features",
        "--release",
      ]
    );

    // UI run cycles strip Cargo target filters so `scope.binaries` owns `--test`.
    let ui_run_cmd = build_base_test_command(&args, cli::TestRunner::Cargo, false);
    assert_eq!(
      cmd_args(&ui_run_cmd),
      vec![
        "test",
        "-p",
        "my-app",
        "--features",
        "feat_a,feat_b",
        "--all-features",
        "--release",
      ]
    );
  }

  #[test]
  fn harness_and_config_flags_export_expected_env_vars() {
    let config_path = std::env::temp_dir().join("custom-ferridriver.toml");
    let config_path_str = config_path.to_string_lossy().into_owned();
    let args = parse_rust_test(&[
      "-c",
      &config_path_str,
      "--no-inherit",
      "--headed",
      "--browser",
      "firefox",
      "--backend",
      "bidi",
      "-j",
      "4",
      "-g",
      "checkout",
      "--tag",
      "smoke",
      "--retries",
      "2",
      "--timeout",
      "45000",
      "--trace",
      "retain-on-failure",
      "--video",
      "on-first-retry",
      "--reporter",
      "list",
      "--reporter",
      "junit=results.xml",
      "--project",
      "desktop",
      "--project",
      "mobile",
      "--last-failed",
      "--update-snapshots",
      "all",
      "--debug",
      "fail",
    ]);

    let cmd = base_test_command(&args, cli::TestRunner::Cargo);
    let envs = cmd_envs(&cmd);
    assert_eq!(
      envs.get("FERRIDRIVER_CONFIG").and_then(Option::as_deref),
      Some(config_path_str.as_str())
    );
    assert_eq!(envs.get("FERRIDRIVER_NO_INHERIT").and_then(Option::as_deref), Some("1"));
    assert_eq!(envs.get("FERRITEST_HEADLESS").and_then(Option::as_deref), Some("0"));
    assert_eq!(
      envs.get("FERRITEST_BROWSER").and_then(Option::as_deref),
      Some("firefox")
    );
    assert_eq!(envs.get("FERRITEST_BACKEND").and_then(Option::as_deref), Some("bidi"));
    assert_eq!(envs.get("FERRITEST_WORKERS").and_then(Option::as_deref), Some("4"));
    assert_eq!(envs.get("FERRITEST_GREP").and_then(Option::as_deref), Some("checkout"));
    assert_eq!(envs.get("FERRITEST_TAG").and_then(Option::as_deref), Some("smoke"));
    assert_eq!(envs.get("FERRITEST_RETRIES").and_then(Option::as_deref), Some("2"));
    assert_eq!(envs.get("FERRITEST_TIMEOUT").and_then(Option::as_deref), Some("45000"));
    assert_eq!(
      envs.get("FERRIDRIVER_TRACE").and_then(Option::as_deref),
      Some("retain-on-failure")
    );
    assert_eq!(
      envs.get("FERRITEST_TRACE").and_then(Option::as_deref),
      Some("retain-on-failure")
    );
    assert_eq!(
      envs.get("FERRIDRIVER_VIDEO").and_then(Option::as_deref),
      Some("on-first-retry")
    );
    assert_eq!(
      envs.get("FERRITEST_VIDEO").and_then(Option::as_deref),
      Some("on-first-retry")
    );
    assert_eq!(
      envs.get("FERRITEST_REPORTER").and_then(Option::as_deref),
      Some("list,junit=results.xml")
    );
    assert_eq!(
      envs.get("FERRITEST_PROJECT").and_then(Option::as_deref),
      Some("desktop,mobile")
    );
    assert_eq!(envs.get("FERRITEST_LAST_FAILED").and_then(Option::as_deref), Some("1"));
    assert_eq!(
      envs.get("FERRITEST_UPDATE_SNAPSHOTS").and_then(Option::as_deref),
      Some("all")
    );
    assert_eq!(envs.get("FERRITEST_DEBUG").and_then(Option::as_deref), Some("fail"));
  }

  #[test]
  fn bare_update_snapshots_and_debug_use_expected_defaults() {
    let args = parse_rust_test(&["-u", "--debug"]);
    let envs = cmd_envs(&base_test_command(&args, cli::TestRunner::Cargo));
    assert_eq!(
      envs.get("FERRITEST_UPDATE_SNAPSHOTS").and_then(Option::as_deref),
      Some("changed")
    );
    assert_eq!(envs.get("FERRITEST_DEBUG").and_then(Option::as_deref), Some("start"));
  }

  #[test]
  fn profile_forwards_to_nextest_flag_or_cargo_env() {
    let args = parse_rust_test(&["--profile", "ci"]);

    let nextest_cmd = base_test_command(&args, cli::TestRunner::Nextest);
    assert_eq!(cmd_args(&nextest_cmd), vec!["nextest", "run", "--profile", "ci"]);
    assert!(!cmd_envs(&nextest_cmd).contains_key("FERRITEST_PROFILE"));

    let cargo_cmd = base_test_command(&args, cli::TestRunner::Cargo);
    assert_eq!(cmd_args(&cargo_cmd), vec!["test"]);
    assert_eq!(
      cmd_envs(&cargo_cmd).get("FERRITEST_PROFILE").and_then(Option::as_deref),
      Some("ci")
    );
  }

  #[test]
  fn positional_filter_prefers_cargo_when_runner_is_auto_detected() {
    // Plain positional filter or `--test e2e my_test`: route to `cargo test`
    // even when nextest is installed so `harness = false` targets run `my_test`.
    let plain_filter = parse_rust_test(&["my_test"]);
    assert_eq!(resolve_test_runner(&plain_filter, true), cli::TestRunner::Cargo);

    let target_filter = parse_rust_test(&["--test", "e2e", "my_test"]);
    assert_eq!(resolve_test_runner(&target_filter, true), cli::TestRunner::Cargo);
    let cmd = full_test_command(&target_filter, cli::TestRunner::Cargo);
    assert_eq!(cmd_args(&cmd), vec!["test", "--test", "e2e", "my_test"]);

    // `--lib` uses standard libtest, so nextest auto-detection stays enabled.
    let lib_filter = parse_rust_test(&["--lib", "my_unit_test"]);
    assert_eq!(resolve_test_runner(&lib_filter, true), cli::TestRunner::Nextest);

    // Explicit `--grep` works cleanly under nextest without needing fallback.
    let grep_only = parse_rust_test(&["--test", "e2e", "-g", "my_test"]);
    assert_eq!(resolve_test_runner(&grep_only, true), cli::TestRunner::Nextest);
    assert_eq!(
      cmd_envs(&full_test_command(&grep_only, cli::TestRunner::Nextest))
        .get("FERRITEST_GREP")
        .and_then(Option::as_deref),
      Some("my_test")
    );

    // Explicit `--runner nextest` is always respected.
    let explicit_nextest = parse_rust_test(&["--runner", "nextest", "--test", "e2e", "my_test"]);
    assert_eq!(resolve_test_runner(&explicit_nextest, true), cli::TestRunner::Nextest);
    let cmd = full_test_command(&explicit_nextest, cli::TestRunner::Nextest);
    assert_eq!(cmd_args(&cmd), vec!["nextest", "run", "--test", "e2e", "my_test"]);
    assert_eq!(
      cmd_envs(&cmd).get("FERRITEST_GREP").and_then(Option::as_deref),
      Some("my_test")
    );
  }

  #[test]
  fn what_one_process_writes_for_the_whole_run_stays_on_cargo_test() {
    for flags in [&["--last-failed"][..], &["--debug"], &["--reporter", "html"]] {
      let args = parse_rust_test(flags);
      assert_eq!(resolve_test_runner(&args, true), cli::TestRunner::Cargo, "{flags:?}");
    }
  }

  #[test]
  fn workers_bound_the_processes_nextest_starts() {
    let args = parse_rust_test(&["-j", "2"]);
    let command = base_test_command(&args, cli::TestRunner::Nextest);
    assert_eq!(cmd_args(&command), ["nextest", "run", "--test-threads", "2"]);
    let listing = parse_rust_test(&["-j", "2", "--list"]);
    let command = base_test_command(&listing, cli::TestRunner::Nextest);
    assert_eq!(cmd_args(&command), ["nextest", "list"]);
  }

  #[test]
  fn list_flag_sets_env_and_forwards_cleanly_for_cargo_and_nextest() {
    let args = parse_rust_test(&["--test", "e2e", "--list"]);
    assert_eq!(resolve_test_runner(&args, true), cli::TestRunner::Cargo);

    let cargo_cmd = full_test_command(&args, cli::TestRunner::Cargo);
    assert_eq!(cmd_args(&cargo_cmd), vec!["test", "--test", "e2e", "--", "--list"]);
    assert_eq!(
      cmd_envs(&cargo_cmd).get("FERRITEST_LIST").and_then(Option::as_deref),
      Some("1")
    );

    // Passthrough merges after a single `--` without duplicating `--list`.
    let with_passthrough = parse_rust_test(&["--list", "--", "--format", "json"]);
    assert_eq!(
      cmd_args(&full_test_command(&with_passthrough, cli::TestRunner::Cargo)),
      vec!["test", "--", "--list", "--format", "json"]
    );

    let nextest_cmd = full_test_command(&args, cli::TestRunner::Nextest);
    assert_eq!(cmd_args(&nextest_cmd), vec!["nextest", "list", "--test", "e2e"]);
    assert_eq!(
      cmd_envs(&nextest_cmd).get("FERRITEST_LIST").and_then(Option::as_deref),
      Some("1")
    );
  }

  #[test]
  fn watch_globs_include_rust_sources_ferridriver_toml_and_cargo_toml() {
    let args = parse_rust_test(&["-c", "configs/custom.toml"]);
    let globs = watch_globs(&args);
    assert!(globs.iter().any(|g| g == "**/*.rs"));
    assert!(globs.iter().any(|g| g == "ferridriver.toml"));
    assert!(globs.iter().any(|g| g == "**/ferridriver.toml"));
    assert!(globs.iter().any(|g| g == "Cargo.toml"));
    assert!(globs.iter().any(|g| g == "**/Cargo.toml"));
    assert!(globs.iter().any(|g| g == "custom.toml"));
    assert!(globs.iter().any(|g| g == "**/custom.toml"));
  }
}
