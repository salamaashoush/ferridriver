mod changed;
mod process;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

#[derive(Clone)]
struct Job {
  name: String,
  command: Vec<String>,
  cwd: PathBuf,
  env: BTreeMap<String, String>,
  dependencies: Vec<String>,
  browsers: usize,
  cargo: bool,
  timeout: u64,
}

impl Job {
  fn new(name: &str, command: &[&str], dependencies: &[&str]) -> Self {
    Self {
      name: name.into(),
      command: command.iter().map(|s| (*s).into()).collect(),
      cwd: PathBuf::new(),
      env: BTreeMap::new(),
      dependencies: dependencies.iter().map(|s| (*s).into()).collect(),
      browsers: 0,
      cargo: command.first() == Some(&"cargo"),
      timeout: job_timeout(),
    }
  }
}

/// Seconds any one check may run. 900 fits a desktop running the whole
/// gate at once; a slower machine running one suite alone sets
/// `FERRIDRIVER_GATE_TIMEOUT` rather than having the suite cut short.
fn job_timeout() -> u64 {
  static TIMEOUT: OnceLock<u64> = OnceLock::new();
  *TIMEOUT.get_or_init(|| {
    std::env::var("FERRIDRIVER_GATE_TIMEOUT")
      .ok()
      .and_then(|value| value.parse().ok())
      .filter(|&seconds| seconds > 0)
      .unwrap_or(900)
  })
}

/// Every binary but the gate's own, by name: the gate is running, and Windows
/// refuses to replace a running executable. `--exclude` would leave out the
/// features this crate turns on, and `rust-build` would compile most of the
/// workspace again.
const BUILD: &[&str] = &[
  "cargo",
  "build",
  "--locked",
  "--workspace",
  "--lib",
  "--bin=ferridriver",
  "--bin=ferridriver-fixtures",
  "--bin=ferridriver-adb-fixture",
  "--bin=ferridriver-runtime-probe",
  "--bin=ferridriver-websocket-probe",
  "--bin=sidecar_echo",
];

/// The suites that drive browsers, as `--only` names them.
const BROWSER_SUITES: [&str; 5] = ["e2e", "integration", "bdd", "acceptance", "acceptance-bdd"];

fn positive(value: &str) -> Result<usize> {
  let n = value.parse::<usize>().context("expected a positive worker count")?;
  if n == 0 {
    bail!("worker count must be greater than zero");
  }
  Ok(n)
}

fn select_jobs(jobs: Vec<Job>, selected: &[String]) -> Result<Vec<Job>> {
  if selected.is_empty() {
    return Ok(jobs);
  }
  let mut required = BTreeSet::new();
  let mut pending = selected.to_vec();
  while let Some(name) = pending.pop() {
    if name == "napi" {
      let suites: Vec<_> = jobs.iter().filter(|job| job.name.starts_with("napi/")).collect();
      if suites.is_empty() {
        bail!("no addon test files found");
      }
      pending.extend(suites.into_iter().map(|job| job.name.clone()));
      continue;
    }
    if name == "integration" {
      pending.push("integration-cargo".into());
    }
    let job = jobs
      .iter()
      .find(|job| job.name == name)
      .with_context(|| format!("unknown check: {name}"))?;
    if required.insert(name) {
      pending.extend(job.dependencies.iter().cloned());
    }
  }
  Ok(jobs.into_iter().filter(|job| required.contains(&job.name)).collect())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GateMode {
  Test,
  Ready,
}

struct GatePlan<'a> {
  workers: usize,
  mode: GateMode,
  overlap_ready_prerequisites: bool,
  exclusive: bool,
  has_rust_build: bool,
  projects: &'a [String],
}

fn jobs(root: &Path, plan: &GatePlan<'_>) -> Result<Vec<Job>> {
  let ready = plan.mode == GateMode::Ready;
  let mut jobs = vec![
    Job::new(
      "build",
      BUILD,
      if ready && !plan.overlap_ready_prerequisites {
        &["lint"]
      } else {
        &[]
      },
    ),
    Job::new(
      "rust-build",
      &[
        "cargo",
        "test",
        "--locked",
        "--workspace",
        "--no-run",
        "--message-format=json",
      ],
      &["build"],
    ),
    Job::new(
      "types",
      &[
        "bun",
        "x",
        "--package",
        "typescript",
        "tsc",
        "--noEmit",
        "-p",
        "tests/tsconfig.json",
      ],
      &[],
    ),
    Job::new("napi-build", &["bun", "run", "build:debug"], &["build"]),
    Job::new(
      "doc-tests",
      &["cargo", "test", "--locked", "--workspace", "--doc"],
      &["rust-build"],
    ),
  ];
  if !plan.has_rust_build {
    // The Rust harness UI test drives `cargo test --workspace --test e2e`
    // and has 600s for its runs. A cold compile of that target ate the whole
    // budget on a CI runner, so when `rust-build` is not already compiling
    // every workspace test target, build this one up front.
    jobs.push(Job::new(
      "ui-example-build",
      &["cargo", "test", "--locked", "--workspace", "--test", "e2e", "--no-run"],
      &["build"],
    ));
  }
  jobs.extend(napi_jobs(root)?);
  if ready && plan.overlap_ready_prerequisites {
    // The executable build is the prerequisite for browser suites, while
    // clippy is an independent verdict. Let them overlap in the full gate
    // so a slow lint cannot keep the native gate idle before E2E starts.
    jobs[0].cargo = false;
  }
  if ready {
    jobs.extend(ready_jobs());
  }
  let mut suites = suite_jobs(plan);
  if plan.has_rust_build {
    // The suites time browsers, so they start once the compiler is done with
    // the machine. That is also sooner: each slows the other down.
    for job in &mut suites {
      job.dependencies.push("rust-build".into());
    }
  }
  jobs.extend(suites);
  for job in &mut jobs {
    if job.name.starts_with("napi") {
      job.cwd = "crates/ferridriver-node".into();
      if job.name == "napi-build" {
        job.cargo = true;
      } else {
        // This target exercises the standalone HTTP client and never creates
        // a browser context. Charging it browser slots delays unrelated work
        // behind the NAPI fanout without protecting any shared resource.
        job.browsers = if job.name == "napi/api-response.test.ts" {
          0
        } else {
          plan.workers.min(2)
        };
      }
    }
    if job.name == "format" {
      job.cargo = false;
    }
  }
  Ok(jobs)
}

/// Group the NAPI addon test files into balanced parallel jobs.
///
/// Running 80+ tiny test files as separate `bun test` processes spends most
/// of the wall clock in Bun cold-start and process-group teardown. Large
/// suites and the zero-browser HTTP client test stay dedicated so LPT starts
/// them first, while smaller files are size-balanced into a compact set of
/// multi-file shards.
fn napi_jobs(root: &Path) -> Result<Vec<Job>> {
  const DEDICATED_MIN_BYTES: u64 = 10_000;
  const TARGET_FILES_PER_SHARD: usize = 7;
  const MAX_SHARDS: usize = 10;

  let mut entries = Vec::new();
  for entry in std::fs::read_dir(root.join("crates/ferridriver-node/test"))? {
    let path = entry?.path();
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
      continue;
    };
    if path.is_file()
      && [".test.ts", ".test.js", ".test.mjs"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
    {
      let size = path.metadata().map_or(0, |meta| meta.len());
      entries.push((name.to_string(), size));
    }
  }
  entries.sort_by(|a, b| a.0.cmp(&b.0));

  let mut out = Vec::new();
  let mut small = Vec::new();
  for (name, size) in entries {
    if name == "api-response.test.ts" || size >= DEDICATED_MIN_BYTES {
      // bun's default of 5s per test is less than a cold Firefox launch
      // takes on a CI runner, and these tests launch their own browsers.
      out.push(Job::new(
        &format!("napi/{name}"),
        &["bun", "test", &format!("test/{name}"), "--timeout", "30000"],
        &["napi-build", "types"],
      ));
    } else {
      small.push((name, size));
    }
  }
  if small.is_empty() {
    return Ok(out);
  }
  // Greedy LPT bin-packing by source size so every shard finishes together.
  small.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
  let shard_count = small.len().div_ceil(TARGET_FILES_PER_SHARD).clamp(1, MAX_SHARDS);
  let mut buckets: Vec<(u64, Vec<String>)> = vec![(0, Vec::new()); shard_count];
  for (name, size) in small {
    if let Some(bucket) = buckets.iter_mut().min_by_key(|(total, _)| *total) {
      bucket.0 += size;
      bucket.1.push(format!("test/{name}"));
    }
  }
  for (index, (_, mut files)) in buckets.into_iter().enumerate() {
    if files.is_empty() {
      continue;
    }
    files.sort();
    let mut command = vec!["bun".to_string(), "test".to_string()];
    command.extend(files);
    command.extend(["--timeout".to_string(), "30000".to_string()]);
    let mut job = Job::new(&format!("napi/shard-{:02}", index + 1), &[], &["napi-build", "types"]);
    job.command = command;
    out.push(job);
  }
  Ok(out)
}

fn ready_jobs() -> Vec<Job> {
  let mut jobs = Vec::new();
  jobs.push(Job::new("format", &["cargo", "fmt", "--all", "--", "--check"], &[]));
  jobs.push(Job::new(
    "lint",
    &[
      "cargo",
      "clippy",
      "--locked",
      "--workspace",
      "--all-targets",
      "--",
      "-D",
      "warnings",
    ],
    &["format"],
  ));
  // The workspace turns every browser of the library on, so only a build of
  // its own shows that one can be left out.
  for browsers in ["", "firefox", "webkit", "webdriver"] {
    let name = if browsers.is_empty() { "chromium" } else { browsers };
    jobs.push(Job::new(
      &format!("only-{name}"),
      &[
        "cargo",
        "check",
        "--locked",
        "--package",
        "ferridriver",
        "--no-default-features",
        "--features",
        browsers,
        "--config",
        r#"build.warnings="deny""#,
      ],
      &["lint"],
    ));
  }
  // The crates over the library, which name no browser of their own.
  jobs.push(Job::new(
    "only-dependents",
    &[
      "cargo",
      "check",
      "--locked",
      "--package=ferridriver-session",
      "--package=ferridriver-annotate",
      "--package=ferridriver-audits",
      "--package=ferridriver-codegen",
      "--package=ferridriver-viewer",
      "--package=ferridriver-script",
      "--package=ferridriver-test",
      "--package=ferridriver-bdd",
      "--package=ferridriver-mcp",
      "--config",
      r#"build.warnings="deny""#,
    ],
    &["lint"],
  ));
  let mut docs = Job::new(
    "docs",
    &["cargo", "doc", "--locked", "--workspace", "--no-deps", "--keep-going"],
    &["lint"],
  );
  docs.env.insert(
    "RUSTDOCFLAGS".into(),
    format!("{} -Dwarnings", std::env::var("RUSTDOCFLAGS").unwrap_or_default()),
  );
  jobs.push(docs);
  jobs
}

/// `exclusive` is true when one browser suite was selected on its own,
/// which is how CI runs them: that suite then owns every browser slot
/// instead of the share it gets beside the others in a full gate run.
/// The e2e projects the gate holds green. `ladybird` and `lightpanda` are
/// projects too, run with `--project`; they fail the part of the suite
/// their engines have not implemented yet.
const GATED_PROJECTS: [&str; 5] = ["chromium", "chromium-ws", "firefox", "firefox-bidi", "webkit"];

fn e2e_job(workers: usize, projects: &[String]) -> Job {
  // Browser work is mostly waiting on independent renderer processes. The
  // one-CPU CI quota otherwise collapses the E2E suite to a serial run; 16
  // workers is the measured throughput knee for this suite.
  let e2e_workers = workers.clamp(1, 16);
  let mut e2e = Job::new(
    "e2e",
    &[
      "target/debug/ferridriver",
      "test",
      "--headless",
      "--workers",
      &e2e_workers.to_string(),
      "--forbid-only",
      "--retries",
      "0",
    ],
    &["build", "types"],
  );
  let projects: Vec<&str> = if projects.is_empty() {
    GATED_PROJECTS.to_vec()
  } else {
    projects.iter().map(String::as_str).collect()
  };
  for project in projects {
    e2e.command.extend(["--project".to_string(), project.to_string()]);
  }
  e2e.browsers = e2e_workers;
  e2e
}

fn suite_jobs(plan: &GatePlan<'_>) -> Vec<Job> {
  let mut jobs = vec![e2e_job(plan.workers, plan.projects)];
  let shared_workers = if plan.exclusive {
    plan.workers
  } else {
    (plan.workers / 8).max(1)
  };
  let worker_count = shared_workers.to_string();
  for (name, command) in [
    (
      "integration",
      vec![
        "target/debug/ferridriver",
        "test",
        "--no-inherit",
        "--config",
        "tests/integration/ferridriver.toml",
        "--headless",
        "--workers",
        &worker_count,
      ],
    ),
    (
      "bdd",
      vec![
        "target/debug/ferridriver",
        "bdd",
        "tests/features/",
        "--project",
        "chromium",
        "--headless",
        "--workers",
        &worker_count,
      ],
    ),
    (
      "acceptance",
      vec![
        "target/debug/ferridriver",
        "test",
        "--no-inherit",
        "--config",
        "tests/acceptance/parity/playwright.config.ts",
        "--headless",
        "--workers",
        &worker_count,
      ],
    ),
    (
      "acceptance-bdd",
      vec![
        "../../../target/debug/ferridriver",
        "bdd",
        "--no-inherit",
        "--headless",
        "--workers",
        &worker_count,
      ],
    ),
  ] {
    let mut job = Job::new(name, &command, &["build", "types"]);
    job.command.push("--forbid-only".into());
    if matches!(name, "integration" | "acceptance") {
      job.command.extend(["--retries", "0"].map(String::from));
    }
    job.browsers = shared_workers;
    if name == "acceptance-bdd" {
      job.cwd = "tests/acceptance/driving".into();
    }
    if name == "integration" {
      jobs.push(integration_cargo_job(&job, plan));
      job.command.extend(["--grep-invert", RUNS_CARGO].map(String::from));
    }
    jobs.push(job);
  }
  jobs
}

/// The integration specs that run cargo, by file name. Each is one of two
/// jobs through `--grep` and `--grep-invert` of the same words.
const RUNS_CARGO: &str = "rust-harness-ui";

/// The specs of `integration` that run cargo themselves: alone in cargo's
/// lane, so that no other build changes the target directory between their
/// discovery and their run, and so that the rest need not wait for it.
fn integration_cargo_job(integration: &Job, plan: &GatePlan<'_>) -> Job {
  let mut job = integration.clone();
  job.name = "integration-cargo".into();
  if !plan.has_rust_build {
    job.dependencies.push("ui-example-build".into());
  }
  job.command.extend(["--grep", RUNS_CARGO].map(String::from));
  job.cargo = true;
  job.browsers = 1;
  job
}

fn rust_jobs(log: &Path, root: &Path, workers: usize) -> Result<Vec<Job>> {
  let mut jobs = Vec::new();
  let mut seen = BTreeSet::new();
  let rust_libdir = std::process::Command::new("rustc")
    .args(["--print", "target-libdir"])
    .output()
    .ok()
    .filter(|output| output.status.success())
    .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
    .filter(|path| !path.is_empty());
  for line in std::fs::read_to_string(log)?.lines() {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
      continue;
    };
    if value["reason"] != "compiler-artifact" || value["profile"]["test"] != true {
      continue;
    }
    let Some(executable) = value["executable"].as_str() else {
      continue;
    };
    if !seen.insert(executable.to_string()) {
      continue;
    }
    let target = value["target"]["name"]
      .as_str()
      .context("test artifact missing target name")?;
    let source = value["target"]["src_path"]
      .as_str()
      .context("test artifact missing source")?;
    // Canonical like `root`: on Windows that is the `\\?\` form, which a
    // path cargo reports never starts with.
    let crate_root = Path::new(source)
      .ancestors()
      .find(|dir| dir.join("Cargo.toml").exists())
      .context("test crate root")?
      .canonicalize()?;
    let package = crate_root
      .file_name()
      .context("test crate directory")?
      .to_string_lossy();
    let integration = value["target"]["kind"]
      .as_array()
      .is_some_and(|kinds| kinds.iter().any(|kind| kind == "test"));
    let mut job = Job::new(&format!("rust/{package}/{target}"), &[executable], &["rust-build"]);
    job.cargo = package == "ferridriver-cli" && target == "test_ui_mode";
    let example = Path::new(source)
      .components()
      .any(|part| part.as_os_str() == "examples");
    if integration && !example {
      job.command.push("--test-threads=1".into());
    } else if !integration {
      job.command.push(format!("--test-threads={workers}"));
    }
    job.cwd = crate_root.strip_prefix(root)?.into();
    job.browsers = if !integration {
      0
    } else if package == "ferridriver-test" && target != "screenshot_diff" {
      workers
    } else {
      1
    };
    job.env.insert("FERRITEST_WORKERS".into(), "1".into());
    job.env.insert("FERRITEST_HEADLESS".into(), "true".into());
    if let Some(libdir) = &rust_libdir {
      job.env.insert("LD_LIBRARY_PATH".into(), libdir.clone());
    }
    jobs.push(job);
  }
  if jobs.is_empty() {
    bail!("cargo produced no test executables");
  }
  Ok(jobs)
}

#[tokio::main]
async fn main() -> Result<()> {
  let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize()?;
  let mut workers = std::env::var("FERRIDRIVER_GATE_WORKERS")
    .ok()
    .map(|s| positive(&s))
    .transpose()?
    .unwrap_or(32);
  // Scale process concurrency to the host (at least 4 so a CPU-quota CI
  // container still overlaps IO-bound browser waits, up to 16 on desktops so
  // NAPI shards and Rust unit tests saturate the machine without starving).
  let mut parallel = std::thread::available_parallelism()
    .map_or(8, std::num::NonZeroUsize::get)
    .clamp(4, 16);
  let mut mode = "ready".to_string();
  let mut selected = Vec::new();
  let mut projects = Vec::new();
  let mut since = None;
  let mut args = std::env::args().skip(1).peekable();
  while let Some(arg) = args.next() {
    match arg.as_str() {
      "ready" | "test" => mode = arg,
      "--workers" => workers = positive(&args.next().context("--workers needs a value")?)?,
      "--jobs" | "-j" => parallel = positive(&args.next().context("--jobs needs a value")?)?,
      "--only" => selected.push(args.next().context("--only needs a check name")?),
      "--project" => projects.push(args.next().context("--project needs a project name")?),
      "--changed" => {
        let named = args.next_if(|value| !value.starts_with('-'));
        since = Some(named.unwrap_or_else(|| "HEAD".into()));
      },
      _ => bail!(
        "unknown argument {arg}; usage: cargo gate [ready|test] [--workers N] [--jobs N] [--only NAME] [--project NAME] \
         [--changed [REF]]"
      ),
    }
  }
  let selection = match since {
    Some(since) if selected.is_empty() && projects.is_empty() => select_changed(&root, &since)?,
    Some(_) => bail!("--changed chooses the checks and projects itself; leave out --only and --project"),
    None => None,
  };
  if let Some(selection) = &selection {
    selected = selection.checks.iter().cloned().collect();
    projects = selection.projects.iter().cloned().collect();
  }
  let exclusive = selected
    .iter()
    .filter(|name| BROWSER_SUITES.contains(&name.as_str()))
    .count()
    == 1;
  let plan = GatePlan {
    workers,
    mode: if mode == "ready" {
      GateMode::Ready
    } else {
      GateMode::Test
    },
    overlap_ready_prerequisites: selected.is_empty(),
    exclusive,
    has_rust_build: selected.is_empty() || selected.iter().any(|name| name == "rust-build"),
    projects: &projects,
  };
  let all = jobs(&root, &plan)?;
  let jobs = match &selection {
    Some(selection) => changed_jobs(all, selection, &mut selected, workers)?,
    None => select_jobs(all, &selected)?,
  };
  if jobs.is_empty() {
    eprintln!("Nothing that changed is checked by the gate.");
    return Ok(());
  }
  let packages = selection.as_ref().map(|selection| &selection.packages);
  run_gate(&root, workers, parallel, packages, jobs).await
}

/// What the files that differ from `since` can break, or `None` for the
/// whole gate.
fn select_changed(root: &Path, since: &str) -> Result<Option<changed::Selection>> {
  let files = changed::files(root, since)?;
  let selection = changed::select(&files, &changed::dependents(root)?);
  match &selection {
    Some(selection) => eprintln!(
      "{} files differ from {since}; checking {}. The whole gate is what a commit needs.",
      files.len(),
      if selection.packages.is_empty() {
        "the suites they are in".to_owned()
      } else {
        format!("{} packages and the suites they are in", selection.packages.len())
      }
    ),
    None => eprintln!("A file that differs from {since} can break anything; running the whole gate."),
  }
  Ok(selection)
}

/// The jobs of `selection`, with the specs that changed run as jobs of their
/// own.
fn changed_jobs(
  mut jobs: Vec<Job>,
  selection: &changed::Selection,
  selected: &mut Vec<String>,
  workers: usize,
) -> Result<Vec<Job>> {
  if !selection.e2e.is_empty() {
    let left: Vec<String> = GATED_PROJECTS
      .iter()
      .filter(|project| !selection.projects.contains(**project))
      .map(ToString::to_string)
      .collect();
    if !left.is_empty() {
      let mut specs = e2e_job(workers, &left);
      specs.name = "e2e-specs".into();
      specs.command.extend(selection.e2e.iter().cloned());
      selected.push(specs.name.clone());
      jobs.push(specs);
    }
  }
  if !selection.napi.is_empty() && !selection.checks.contains("napi") {
    let mut specs = Job::new(
      "napi/changed",
      &["bun", "test", "--timeout", "30000"],
      &["napi-build", "types"],
    );
    specs
      .command
      .extend(selection.napi.iter().map(|name| format!("test/{name}")));
    specs.cwd = "crates/ferridriver-node".into();
    specs.browsers = workers.min(2);
    selected.push(specs.name.clone());
    jobs.push(specs);
  }
  if selected.is_empty() {
    return Ok(Vec::new());
  }
  let mut jobs = select_jobs(jobs, selected)?;
  if !selection.integration.contains(changed::INTEGRATION_SUITE) {
    let (cargo, rest): (Vec<_>, Vec<_>) = selection
      .integration
      .iter()
      .cloned()
      .partition(|file| file.contains(RUNS_CARGO));
    jobs.retain(|job| match job.name.as_str() {
      "integration" => !rest.is_empty(),
      "integration-cargo" => !cargo.is_empty(),
      _ => true,
    });
    for job in &mut jobs {
      match job.name.as_str() {
        "integration" => job.command.extend(rest.iter().cloned()),
        "integration-cargo" => job.command.extend(cargo.iter().cloned()),
        _ => {},
      }
    }
  }
  Ok(jobs)
}

fn log_paths(root: &Path) -> Result<(PathBuf, PathBuf)> {
  let cache = std::env::var_os("FERRIDRIVER_GATE_CACHE_DIR").map_or_else(|| root.join("target/gate"), PathBuf::from);
  let logs = cache.join(format!(
    "{}-{}",
    SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
    std::process::id()
  ));
  std::fs::create_dir_all(&logs)?;
  Ok((logs, cache.join("timings.json")))
}

fn sort_jobs(pending: &mut [Job], timings: &BTreeMap<String, f64>) {
  let prerequisites: BTreeSet<_> = pending
    .iter()
    .flat_map(|job| job.dependencies.iter().cloned())
    .collect();
  pending.sort_by(|a, b| {
    prerequisites
      .contains(&b.name)
      .cmp(&prerequisites.contains(&a.name))
      .then_with(|| {
        timings
          .get(&b.name)
          .unwrap_or(&f64::MAX)
          .total_cmp(timings.get(&a.name).unwrap_or(&f64::MAX))
      })
  });
}

async fn run_gate(
  root: &Path,
  workers: usize,
  parallel: usize,
  packages: Option<&BTreeSet<String>>,
  mut pending: Vec<Job>,
) -> Result<()> {
  let (logs, timings_path) = log_paths(root)?;
  let mut timings: BTreeMap<String, f64> = std::fs::read(&timings_path)
    .ok()
    .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    .unwrap_or_default();
  let mut completed = BTreeMap::<String, bool>::new();
  let mut running = tokio::task::JoinSet::new();
  // Install the SIGINT handler before spawning any child so a backgrounded
  // gate (`... &` in /bin/sh, which starts with SIG_IGN) cannot miss an
  // interrupt sent as soon as the first child signals readiness.
  #[cfg(unix)]
  let mut interrupt =
    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).context("register SIGINT handler")?;
  let (cancel, cancellation) = tokio::sync::watch::channel(false);
  let mut used_browsers = 0;
  let mut cargo_busy = false;
  let mut fixture_server = None;
  let started = Instant::now();
  eprintln!(
    "Gate: {parallel} jobs, {workers} browser slots. Logs: {}",
    logs.display()
  );
  loop {
    sort_jobs(&mut pending, &timings);
    block_failed_jobs(&mut pending, &mut completed);
    let mut index = 0;
    while index < pending.len() {
      let job = &pending[index];
      if running.len() >= parallel
        || (job.cargo && cargo_busy)
        || used_browsers + job.browsers > workers
        || !job.dependencies.iter().all(|dep| completed.get(dep) == Some(&true))
      {
        index += 1;
        continue;
      }
      let mut job = pending.remove(index);
      if matches!(job.name.as_str(), "e2e" | "e2e-specs" | "bdd") && fixture_server.is_none() {
        fixture_server = Some(process::FixtureServer::start(root, &logs).await?);
      }
      job.env.insert(
        "FERRIDRIVER_BIN".into(),
        root.join("target/debug/ferridriver").display().to_string(),
      );
      used_browsers += job.browsers;
      cargo_busy |= job.cargo;
      let root = root.to_path_buf();
      let logs = logs.clone();
      let cancellation = cancellation.clone();
      eprintln!("START {}", job.name);
      running.spawn(async move {
        let result = process::run(&job, &root, &logs, cancellation).await;
        (job, result)
      });
    }
    if running.is_empty() {
      if pending.is_empty() {
        break;
      }
      bail!("gate dependency cycle or unschedulable resource request");
    }
    #[cfg(unix)]
    let interrupted = interrupt.recv();
    #[cfg(not(unix))]
    let interrupted = tokio::signal::ctrl_c();
    let (job, result) = tokio::select! {
      result = running.join_next() => result.context("missing running job")??,
      _ = interrupted => {
        cancel.send_replace(true);
        while running.join_next().await.is_some() {}
        if let Some(server) = &mut fixture_server {
          server.stop().await;
        }
        std::fs::write(&timings_path, serde_json::to_vec_pretty(&timings)?)?;
        bail!("gate interrupted; child processes stopped");
      }
    };
    used_browsers -= job.browsers;
    if job.cargo {
      cargo_busy = false;
    }
    let built = record_result(&job, result, &mut completed, &mut timings);
    if let Some(log) = built {
      let mut tests = rust_jobs(&log, root, workers)?;
      if let Some(packages) = packages {
        tests.retain(|job| packages.contains(&job.cwd.to_string_lossy().replace('\\', "/")));
      }
      pending.extend(tests);
    }
  }
  if let Some(server) = &mut fixture_server {
    server.stop().await;
  }
  std::fs::write(&timings_path, serde_json::to_vec_pretty(&timings)?)?;
  verdict(&completed, started, &logs)
}

fn verdict(completed: &BTreeMap<String, bool>, started: Instant, logs: &Path) -> Result<()> {
  let failures = completed.values().filter(|&&passed| !passed).count();
  eprintln!(
    "{} checks, {failures} failed or blocked, {:.2}s total",
    completed.len(),
    started.elapsed().as_secs_f64()
  );
  if failures > 0 {
    bail!("gate failed; full logs: {}", logs.display());
  }
  Ok(())
}

fn block_failed_jobs(pending: &mut Vec<Job>, completed: &mut BTreeMap<String, bool>) {
  loop {
    let before = pending.len();
    pending.retain(|job| {
      if job.dependencies.iter().any(|dep| completed.get(dep) == Some(&false)) {
        eprintln!("BLOCKED {} (dependency failed)", job.name);
        completed.insert(job.name.clone(), false);
        false
      } else {
        true
      }
    });
    if pending.len() == before {
      break;
    }
  }
}

/// Report how `job` went. Returns the log of the build that lists the Rust
/// test executables, once it has passed.
fn record_result(
  job: &Job,
  result: Result<process::Finished>,
  completed: &mut BTreeMap<String, bool>,
  timings: &mut BTreeMap<String, f64>,
) -> Option<PathBuf> {
  let result = match result {
    Ok(result) => result,
    Err(error) => {
      eprintln!("FAIL {}: {error:#}", job.name);
      completed.insert(job.name.clone(), false);
      return None;
    },
  };
  eprintln!(
    "{} {} ({:.2}s) {}",
    if result.passed { "PASS" } else { "FAIL" },
    result.name,
    result.elapsed,
    result.log.display()
  );
  if result.passed {
    timings.insert(result.name.clone(), result.elapsed);
  } else {
    let text = std::fs::read_to_string(&result.log).unwrap_or_default();
    let lines: Vec<_> = text.lines().collect();
    eprintln!("{}", lines[lines.len().saturating_sub(30)..].join("\n"));
  }
  completed.insert(result.name.clone(), result.passed);
  (result.passed && result.name == "rust-build").then_some(result.log)
}
