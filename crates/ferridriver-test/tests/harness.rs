//! What a `main!()` binary does as a process: the listing `cargo nextest`
//! reads, and the run it starts for each listed name.
//!
//! The binary is both sides. Started plainly it runs the checks below, and
//! each check starts it again as a harness holding the `#[ferritest]`
//! functions of this file, in a directory without a config.

use std::process::ExitCode;

const AS_HARNESS: &str = "HARNESS_TEST_CHILD";

#[cfg(test)]
mod suite {
  use std::path::Path;

  use ferridriver_test::prelude::*;

  #[ferritest]
  async fn plain() {
    println!("ran plain");
  }

  #[ferritest(skip = "webkit")]
  async fn not_on_webkit() {
    println!("ran not_on_webkit");
  }

  #[ferritest]
  #[ignore = "needs a staging server"]
  async fn ignored() {
    println!("ran ignored");
  }

  #[ferritest]
  async fn panics() {
    assert_eq!(1 + 1, 3, "arithmetic");
  }

  #[ferritest]
  async fn lost(nobody: &String) {
    println!("ran lost with {nobody}");
  }

  #[ferritest_suite(mode = "serial")]
  mod cart {
    use ferridriver_test::prelude::*;

    static ADDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    #[ferritest]
    async fn adds() {
      ADDED.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    #[ferritest]
    async fn pays() {
      assert!(ADDED.load(std::sync::atomic::Ordering::SeqCst), "adds ran before");
      println!("ran pays");
    }
  }

  mod locked {
    use super::overlap;
    use ferridriver_test::prelude::*;

    #[ferritest(lock = "db")]
    async fn first() -> ferridriver_test::Result<()> {
      overlap().await
    }

    #[ferritest(lock = "db")]
    async fn second() -> ferridriver_test::Result<()> {
      overlap().await
    }
  }

  /// Fails when another process is inside at the same time.
  async fn overlap() -> ferridriver_test::Result<()> {
    let marker = Path::new("inside");
    std::fs::File::create_new(marker).context("two tests held one lock")?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    std::fs::remove_file(marker)?;
    Ok(())
  }

  pub(crate) async fn serve(mode: String) -> ferridriver_test::Result<AppServer> {
    if mode == "unavailable" {
      return Err(TestFailure::msg("no database"));
    }
    std::fs::write("started", "")?;
    AppServer::spawn_tcp(|_listener, shutdown| async move {
      match mode.as_str() {
        "dying" => return Err(std::io::Error::other("database is gone")),
        "panicking" => panic!("no routes"),
        _ => shutdown.await,
      }
      std::fs::write("stopped", "")
    })
    .await
  }
}

#[cfg(test)]
mod checks {
  use std::path::Path;
  use std::process::{Command, ExitCode, Output};

  use super::AS_HARNESS;

  fn harness(cwd: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(std::env::current_exe().expect("this binary"));
    command
      .args(args)
      .current_dir(cwd)
      .env(AS_HARNESS, "1")
      .env("NEXTEST", "1");
    for (name, _) in std::env::vars_os() {
      let ours = name.to_str().is_some_and(|name| name.starts_with("FERRI"));
      if ours {
        command.env_remove(name);
      }
    }
    command
  }

  fn run(cwd: &Path, args: &[&str]) -> Output {
    harness(cwd, args).output().expect("start the harness")
  }

  fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
  }

  fn listed(cwd: &Path, args: &[&str]) -> Vec<String> {
    let output = run(cwd, args);
    assert!(output.status.success(), "{output:?}");
    stdout(&output)
      .lines()
      .map(|line| line.strip_suffix(": test").expect("a libtest line").to_string())
      .collect()
  }

  fn the_listing_names_what_a_process_can_run_alone(cwd: &Path) {
    let mut names = listed(cwd, &["--list", "--format", "terse"]);
    names.sort();
    assert_eq!(
      names,
      [
        "suite::cart (serial)",
        "suite::ignored",
        "suite::locked::first",
        "suite::locked::second",
        "suite::lost",
        "suite::not_on_webkit",
        "suite::panics",
        "suite::plain"
      ]
    );
  }

  fn a_conditional_skip_is_ignored_on_its_browser_alone(cwd: &Path) {
    let ignored = ["--list", "--format", "terse", "--ignored"];
    assert_eq!(listed(cwd, &ignored), ["suite::ignored"]);
    let on_webkit = [&ignored[..], &["--browser", "webkit"]].concat();
    assert_eq!(listed(cwd, &on_webkit), ["suite::not_on_webkit", "suite::ignored"]);
  }

  fn every_listed_name_runs_alone(cwd: &Path) {
    for (name, marker, others) in [
      ("suite::plain", "ran plain", "ran not_on_webkit"),
      ("suite::not_on_webkit", "ran not_on_webkit", "ran plain"),
      ("suite::cart (serial)", "ran pays", "ran plain"),
    ] {
      let output = run(cwd, &["--exact", name, "--nocapture"]);
      let text = stdout(&output);
      assert!(output.status.success(), "{name}: {output:?}");
      assert!(text.contains(marker) && !text.contains(others), "{name}: {text}");
    }
    let output = run(cwd, &["--exact", "suite::ignored", "--nocapture", "--ignored"]);
    assert!(stdout(&output).contains("ran ignored"), "{output:?}");
  }

  fn a_named_lock_holds_across_processes(cwd: &Path) {
    let children = ["suite::locked::first", "suite::locked::second"].map(|name| {
      harness(cwd, &["--exact", name])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("start the harness")
    });
    for child in children {
      let output = child.wait_with_output().expect("wait");
      assert!(output.status.success(), "{output:?}");
    }
  }

  fn an_app_server_runs_only_around_tests(cwd: &Path) {
    let serving = |args: &[&str]| {
      harness(cwd, args)
        .env(AS_HARNESS, "serving")
        .output()
        .expect("start the harness")
    };
    let output = serving(&["--list", "--format", "terse"]);
    assert!(output.status.success(), "{output:?}");
    assert!(!cwd.join("started").exists(), "a listing serves nothing");

    let output = serving(&["--exact", "suite::plain"]);
    assert!(output.status.success(), "{output:?}");
    assert!(cwd.join("started").exists() && cwd.join("stopped").exists());
  }

  fn an_app_server_that_stops_or_never_starts_fails_the_run(cwd: &Path) {
    for (mode, reason) in [
      ("dying", "stopped before the run did: database is gone"),
      ("panicking", "stopped before the run did: it panicked: no routes"),
      ("unavailable", "app server start failed: no database"),
    ] {
      let output = harness(cwd, &["--exact", "suite::plain"])
        .env(AS_HARNESS, mode)
        .output()
        .expect("start the harness");
      let text = format!("{}{}", stdout(&output), String::from_utf8_lossy(&output.stderr));
      assert!(!output.status.success(), "{mode}: {text}");
      assert!(text.contains(reason), "{mode}: {text}");
    }
  }

  fn a_panic_is_shown_with_the_frames_of_the_test(cwd: &Path) {
    let output = run(cwd, &["--exact", "suite::panics"]);
    let text = format!("{}{}", stdout(&output), String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("arithmetic") && text.contains("harness.rs:"), "{text}");
    for foreign in ["library/core", "library/std", "tokio::", "ferridriver_test::worker"] {
      assert!(!text.contains(foreign), "{foreign}: {text}");
    }
  }

  fn an_unknown_fixture_is_refused_before_anything_runs(cwd: &Path) {
    let output = run(cwd, &["suite::lost", "suite::plain", "--nocapture"]);
    let text = format!("{}{}", stdout(&output), String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success(), "{text}");
    assert!(
      text.contains("test 'lost'")
        && text.contains("takes a fixture 'nobody'")
        && text.contains("There are: browser, context, page, request, test_info"),
      "{text}"
    );
    assert!(!text.contains("ran plain"), "{text}");
  }

  type Check = fn(&Path);

  pub(crate) fn run_all() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--list") {
      if !args.iter().any(|arg| arg == "--ignored") {
        println!("harness: test");
      }
      return ExitCode::SUCCESS;
    }
    let checks: [(&str, Check); 8] = [
      ("listing", the_listing_names_what_a_process_can_run_alone),
      ("conditional skip", a_conditional_skip_is_ignored_on_its_browser_alone),
      ("run alone", every_listed_name_runs_alone),
      ("locks", a_named_lock_holds_across_processes),
      ("served", an_app_server_runs_only_around_tests),
      ("server failure", an_app_server_that_stops_or_never_starts_fails_the_run),
      ("panic", a_panic_is_shown_with_the_frames_of_the_test),
      ("unknown fixture", an_unknown_fixture_is_refused_before_anything_runs),
    ];
    for (name, check) in checks {
      println!("check: {name}");
      let cwd = tempfile::tempdir().expect("tempdir");
      check(cwd.path());
    }
    ExitCode::SUCCESS
  }
}

fn main() -> ExitCode {
  match std::env::var(AS_HARNESS) {
    Ok(mode) if mode == "1" => ferridriver_test::run_harness(),
    Ok(mode) => ferridriver_test::run_harness_with(|harness| harness.serve(|| suite::serve(mode)).run()),
    Err(_) => checks::run_all(),
  }
}
