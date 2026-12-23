//! Command-line surface.
//!
//! One module per command group, mirroring `commands/`: the arguments a
//! command takes live next to nothing else, so adding a flag means opening one
//! small file rather than scrolling a thousand-line enum.
//!
//! Two conventions hold across every command here, because a CLI that answers
//! `--help` differently per command is a CLI nobody learns:
//!
//! * options are grouped with `help_heading`, and the process-wide ones sit
//!   under `Global` at the bottom rather than interleaved with the command's
//!   own;
//! * every command carries `after_help` examples, which is what people
//!   actually read.

mod audit;
mod bdd;
mod browser;
mod capture_api;
mod config;
mod ext;
mod run;
mod runner;
mod serve;
mod session;
mod test;
mod tools;
mod trace;
mod worker;

#[cfg(test)]
pub(crate) use audit::AuditPreset;
pub(crate) use audit::{AuditArgs, AuditFormat, AuditHeapArgs, AuditSubcommand, AuditTraceArgs, OfflineAuditFormat};
pub(crate) use bdd::BddArgs;
pub(crate) use browser::{BrowserArgs, EffectiveBrowser, PageSizeArgs, Transport, effective_browser};
pub(crate) use capture_api::{CaptureApiArgs, CaptureApiOutputFormat};
pub(crate) use config::{ConfigArgs, DoctorArgs};
pub(crate) use ext::{ExtArgs, ExtCheckArgs, ExtCommand, ExtTypesArgs};
pub(crate) use run::RunArgs;
pub(crate) use runner::RunnerArgs;
pub(crate) use serve::{BrowserCommand, BrowserCommandArgs, BrowserServeArgs};
pub(crate) use session::{
  SessionArgs, SessionCommand, SessionHostArgs, SessionListArgs, SessionOpenArgs, SessionTargetArgs,
};
pub(crate) use test::{RustTestArgs, TestRunArgs, TestRunner};
#[cfg(test)]
pub(crate) use tools::AnnotateModeArg;
pub(crate) use tools::{
  AgentTarget, AnnotateArgs, AnnotateSubcommand, AnnotateWaitArgs, CodegenArgs, CompletionsArgs, InitArgs, InstallArgs,
  McpArgs, MergeReportsArgs, ShowReportArgs, UpgradeArgs,
};
pub(crate) use trace::{TraceArgs, TraceCommand, TraceLsArgs, TraceSection, TraceShowArgs, TraceViewArgs};
pub(crate) use worker::WorkerArgs;

use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

use crate::ui;

#[derive(Parser)]
#[command(
  name = "ferridriver",
  about = "Rust-based browser automation: MCP server, test runner, BDD runner, script runner",
  long_about = "ferridriver drives Chromium, Firefox and WebKit behind one Playwright-shaped API.\n\
    The same binary serves an MCP server for coding agents, runs TypeScript and Gherkin suites\n\
    natively without Node, executes one-off scripts, and reads the traces any of them recorded.",
  // `-V` is the short answer — the version a canary carries already names
  // its commit — while `--version` adds the channel and the target, so a bug
  // report names an artifact rather than a number anyone could be running.
  version = crate::build_info::VERSION,
  long_version = crate::build_info::LONG_VERSION,
  propagate_version = true,
  arg_required_else_help = true,
  // Wrap long help against a readable measure rather than the full width of
  // a maximised terminal, where a 200-column paragraph is unreadable.
  max_term_width = 100,
  after_help = "Examples:\n  \
    ferridriver init                       scaffold a project here\n  \
    ferridriver install chromium           download a browser\n  \
    ferridriver test tests/login.spec.ts   run one spec\n  \
    ferridriver run -e \"await page.goto('https://example.com')\" --instance dev\n  \
    ferridriver doctor                     check the setup end to end\n\n\
    Run `ferridriver <command> --help` for that command's options and examples."
)]
pub(crate) struct Cli {
  /// Verbose output (-v = debug, -vv = trace including CDP protocol)
  #[arg(short, long, action = clap::ArgAction::Count, global = true, help_heading = "Global")]
  pub verbose: u8,

  /// Warnings, errors and results only — no progress narration.
  #[arg(
    long,
    short = 'q',
    global = true,
    conflicts_with = "verbose",
    help_heading = "Global"
  )]
  pub quiet: bool,

  /// Output format for commands that produce a document. `json` also
  /// silences narration and renders failures as JSON, so a program reads
  /// one shape whether the run succeeded or not.
  ///
  /// A suite run's document is its report, not this flag: use `--reporter
  /// json` (or `junit`, `html`, `blob`, `stream`) for `test` and `bdd`.
  /// `test --list` and `bdd --list` do read it, and print the listing as
  /// one JSON document.
  #[arg(
    long,
    global = true,
    value_parser = ["human", "json"],
    default_value = "human",
    help_heading = "Global"
  )]
  pub format: String,

  /// Shorthand for `--format json`.
  #[arg(long, global = true, conflicts_with = "format", help_heading = "Global")]
  pub json: bool,

  /// When to colour output. `auto` (the default) drops colour when the
  /// output is redirected, when `NO_COLOR` is set, and when a coding agent
  /// rather than a person is reading it.
  #[arg(
    long,
    global = true,
    value_enum,
    default_value = "auto",
    value_name = "WHEN",
    help_heading = "Global"
  )]
  pub color: ColorArg,

  #[command(subcommand)]
  pub command: Command,
}

/// Which configuration layers a command reads.
///
/// Declared per command rather than on the root, because only some commands
/// read configuration at all: `install`, `codegen`, `init`, `upgrade` and
/// `completions` never see the resolved document, and advertising these
/// flags on them promised something they could not do — and, once a missing
/// `--config` became an error, failed them for naming a file they would
/// never have opened.
///
/// Still `global`, so they propagate into a command's own subcommands:
/// `session --config x open dev` and `session open dev --config x` both
/// parse, as they did when the root owned them.
#[derive(clap::Args, Clone, Default, Debug)]
pub(crate) struct ConfigSource {
  /// Config file path, applied on top of the discovered config layers
  /// (machine, user, repository, cwd). Format inferred from the
  /// extension.
  #[arg(
    short = 'c',
    long = "config",
    global = true,
    value_name = "PATH",
    help_heading = "Config"
  )]
  pub path: Option<PathBuf>,

  /// Ignore every config layer except `--config` (or, without it, the
  /// config in the current directory). For reproducible runs that must
  /// not pick up machine-, user- or repository-level settings. Also
  /// settable as `FERRIDRIVER_NO_INHERIT=1` (read by the loader, so it
  /// applies to child processes too).
  #[arg(long = "no-inherit", global = true, help_heading = "Config")]
  pub no_inherit: bool,
}

impl ConfigSource {
  /// Whether the discovered layers apply underneath `path`.
  #[must_use]
  pub(crate) fn inherit(&self) -> bool {
    !self.no_inherit
  }
}

/// `--color`, mapped onto [`ui::ColorChoice`].
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum ColorArg {
  Auto,
  Always,
  Never,
}

impl Cli {
  /// The configuration layers this invocation reads.
  ///
  /// Read back off the chosen command because `main` resolves the layer
  /// stack before dispatch, while the flags now belong to the commands that
  /// actually consume it. A command that reads no configuration answers with
  /// the default, and the stack it never looks at is the discovered one.
  #[must_use]
  pub(crate) fn config_source(&self) -> ConfigSource {
    match &self.command {
      Command::Mcp(a) => a.config.clone(),
      Command::Annotate(a) => a.config.clone(),
      Command::Bdd(a) => a.config.clone(),
      Command::Test(a) => a.config.clone(),
      Command::RustTest(a) => a.config.clone(),
      Command::Run(a) => a.config.clone(),
      Command::Session(a) => a.config.clone(),
      Command::Config(a) => a.config.clone(),
      Command::Doctor(a) => a.config.clone(),
      Command::Ext(a) => a.config.clone(),
      Command::Trace(a) => a.config.clone(),
      Command::Audit(a) => a.config.clone(),
      Command::MergeReports(a) => a.config.clone(),
      Command::ShowReport(a) => a.config.clone(),
      Command::Worker(a) => a.config.clone(),
      Command::Init(_)
      | Command::Install(_)
      | Command::Codegen(_)
      | Command::CaptureApi(_)
      | Command::Browser(_)
      | Command::Upgrade(_)
      | Command::Completions(_) => ConfigSource::default(),
    }
  }

  /// Whether this command reads the resolved configuration stack.
  ///
  /// Commands that never consume `config`, `startup` or `contributed`
  /// skip config discovery, `.ts` config evaluation, and extension
  /// defaults completely so fast utility commands (`completions`, `init`,
  /// `install`, `upgrade`, `codegen`, `browser`) start without disk or
  /// JS runtime overhead.
  #[must_use]
  pub(crate) fn reads_config(&self) -> bool {
    match &self.command {
      Command::Audit(a) => a.subcommand.is_none() && a.session.is_none(),
      Command::Annotate(a) => {
        a.subcommand.is_none() && !a.auto_connect && a.attach.is_none() && a.ws_endpoint.is_none()
      },
      Command::Init(_)
      | Command::Install(_)
      | Command::Codegen(_)
      | Command::CaptureApi(_)
      | Command::Browser(_)
      | Command::Upgrade(_)
      | Command::Completions(_) => false,
      _ => true,
    }
  }

  /// Whether this command launches browsers directly and should reclaim
  /// stale browser processes left by earlier crashed runs.
  ///
  /// `mcp` performs its own sweep inside `ferridriver_mcp::mcp`, and
  /// non-browser commands (`completions`, `init`, `config`, `trace`,
  /// `session list/close/attach`, ...) never spawn browsers.
  #[must_use]
  pub(crate) fn sweeps_stale_browsers(&self) -> bool {
    match &self.command {
      Command::Bdd(_)
      | Command::Test(_)
      | Command::RustTest(_)
      | Command::Run(_)
      | Command::Codegen(_)
      | Command::Browser(_)
      | Command::Worker(_)
      | Command::Doctor(_) => true,
      Command::Audit(a) => a.subcommand.is_none() && a.session.is_none(),
      Command::Annotate(a) => {
        a.subcommand.is_none() && !a.auto_connect && a.attach.is_none() && a.ws_endpoint.is_none()
      },
      Command::Session(a) => matches!(a.command, SessionCommand::Open(_) | SessionCommand::Host(_)),
      Command::Init(_)
      | Command::Mcp(_)
      | Command::Install(_)
      | Command::CaptureApi(_)
      | Command::Config(_)
      | Command::Ext(_)
      | Command::Trace(_)
      | Command::MergeReports(_)
      | Command::ShowReport(_)
      | Command::Upgrade(_)
      | Command::Completions(_) => false,
    }
  }

  /// The presentation policy these flags describe.
  #[must_use]
  pub(crate) fn presentation(&self) -> (ui::ColorChoice, ui::Format, bool) {
    let color = match self.color {
      ColorArg::Auto => ui::ColorChoice::Auto,
      ColorArg::Always => ui::ColorChoice::Always,
      ColorArg::Never => ui::ColorChoice::Never,
    };
    let format = if self.json || self.format == "json" {
      ui::Format::Json
    } else {
      ui::Format::Human
    };
    (color, format, self.quiet)
  }
}

#[derive(Subcommand)]
pub(crate) enum Command {
  /// Scaffold a project here: a config, a first spec, and the type
  /// declarations an editor needs.
  #[command(after_help = "Examples:\n  \
    ferridriver init\n  \
    ferridriver init --bdd                  also scaffold features/ and steps/\n  \
    ferridriver init --config-format yaml\n  \
    ferridriver init --force                overwrite what is already there")]
  Init(InitArgs),

  /// Run the MCP server.
  #[command(after_help = "Examples:\n  \
    ferridriver mcp                          stdio, for a coding agent\n  \
    ferridriver mcp --transport http --port 8080\n  \
    ferridriver mcp --backend webkit --headed")]
  Mcp(McpArgs),

  /// Run TypeScript/JavaScript test files (`*.test.ts`, `*.spec.ts`).
  ///
  /// Playwright-shaped `test` / `describe` / `expect` from
  /// `@ferridriver/test`, executed in the embedded `QuickJS` engine. No
  /// Node required.
  #[command(
    visible_alias = "t",
    after_help = "Examples:\n  \
      ferridriver test\n  \
      ferridriver test tests/login.spec.ts -g \"signs in\"\n  \
      ferridriver test --project webkit --workers 4\n  \
      ferridriver test --ui                     browse and re-run in a web app\n  \
      ferridriver test --last-failed --debug    step through what broke\n  \
      ferridriver test --shard 2/4 --reporter blob   one CI shard, report-2.zip\n  \
      ferridriver test --list --format json     every test with its stable id\n  \
      ferridriver test --test-list ids.txt --reporter stream=fd:3\n  \
      ferridriver test tests/cart.spec.ts:12    the test declared on line 12\n\n\
      Exit status: 0 passed, 1 tests failed, 2 usage or config error,\n\
      3 interrupted by a signal, 4 infrastructure failure (a browser that\n\
      did not launch, a worker that crashed, a web server that did not start)."
  )]
  Test(TestRunArgs),

  /// Run BDD/Cucumber feature files through the same test runner.
  #[command(
    visible_alias = "b",
    after_help = "Examples:\n  \
      ferridriver bdd\n  \
      ferridriver bdd tests/features/ --tags \"@smoke and not @wip\"\n  \
      ferridriver bdd --steps 'tests/steps/**/*.ts' --dry-run\n  \
      ferridriver bdd --list --format json      scenarios, ids, undefined steps\n  \
      ferridriver bdd --ui\n\n\
      Exit status: 0 passed, 1 tests failed, 2 usage or config error,\n\
      3 interrupted by a signal, 4 infrastructure failure."
  )]
  Bdd(BddArgs),

  /// Run cargo unit/integration tests via nextest (or cargo test).
  #[command(
    visible_alias = "rt",
    after_help = "Examples:\n  \
      ferridriver rust-test\n  \
      ferridriver rust-test -p ferridriver --backend webkit\n  \
      ferridriver rust-test --watch\n  \
      ferridriver rust-test -- --nocapture       pass through to the runner"
  )]
  RustTest(RustTestArgs),

  /// Execute a JS/TS script with Playwright-style bindings.
  ///
  /// Without `--instance` or `--session` the script owns its own browser
  /// via `chromium()` / `firefox()` / `webkit()`, so a script that never
  /// opens one costs nothing.
  #[command(
    visible_alias = "r",
    after_help = "Examples:\n  \
      ferridriver run script.ts\n  \
      ferridriver run -e \"return (await page.title())\" --session dev\n  \
      ferridriver run script.ts --instance staging --headed --trace\n  \
      ferridriver run script.ts --code rust --code-out tests/e2e.rs\n  \
      echo \"…\" | ferridriver run - --format json"
  )]
  Run(RunArgs),

  /// Download browser binaries into the local cache.
  #[command(after_help = "Examples:\n  \
    ferridriver install                      chromium\n  \
    ferridriver install firefox webkit\n  \
    ferridriver install --with-deps chromium   also the system libraries (Linux)")]
  Install(InstallArgs),

  /// Record interactions in a browser and emit them as a test.
  #[command(after_help = "Examples:\n  \
    ferridriver codegen https://example.com\n  \
    ferridriver codegen https://example.com --language gherkin -o login.feature\n  \
    ferridriver codegen https://example.com --target test -o login.spec.ts\n  \
    ferridriver codegen --attach dev --target test -o login.spec.ts")]
  Codegen(CodegenArgs),

  /// Launch or attach to a headed browser with the live visual UI annotation HUD enabled.
  #[command(after_help = "Examples:\n  \
    ferridriver annotate http://localhost:3000\n  \
    ferridriver annotate http://localhost:3000 --mcp-port 8080\n  \
    ferridriver annotate --auto-connect\n  \
    ferridriver annotate --attach dev\n  \
    ferridriver annotate --ws-endpoint ws://127.0.0.1:9222/devtools/browser/...\n  \
    ferridriver annotate wait --session default")]
  Annotate(AnnotateArgs),

  /// Manage and drive named browser sessions (open / attach / list / close).
  #[command(
    visible_alias = "s",
    after_help = "Examples:\n  \
      ferridriver session open dev https://example.com\n  \
      ferridriver session list\n  \
      ferridriver run -e \"await page.click('#go')\" --session dev\n  \
      ferridriver session close dev"
  )]
  Session(SessionArgs),

  /// Serve a launched browser to other processes.
  #[command(after_help = "Examples:\n  \
    ferridriver browser serve\n  \
    ferridriver browser serve --host 0.0.0.0 --token \"$GRID_TOKEN\"")]
  Browser(BrowserCommandArgs),

  /// Show the resolved configuration: which files layered, what each key
  /// resolved to, and where that value came from.
  #[command(
    visible_alias = "cfg",
    after_help = "Examples:\n  \
      ferridriver config\n  \
      ferridriver config --resolved --format json\n  \
      ferridriver config --backend webkit    what a run with this flag would see"
  )]
  Config(ConfigArgs),

  /// Check that this setup will actually work: config found, extensions
  /// loadable, instance commands runnable, browsers installed.
  #[command(after_help = "Examples:\n  \
    ferridriver doctor\n  \
    ferridriver doctor --instances     also run each instance's commands\n  \
    ferridriver doctor --format json")]
  Doctor(DoctorArgs),

  /// Author extensions: load them and report what they register.
  #[command(after_help = "Examples:\n  \
    ferridriver ext check\n  \
    ferridriver ext dev ./my-extension     re-check on every save\n  \
    ferridriver ext types                  write the .d.ts an editor needs")]
  Ext(ExtArgs),

  /// Read recorded traces: open one in the viewer, print one in the
  /// terminal, or list what a run left behind.
  #[command(after_help = "Examples:\n  \
    ferridriver trace ls\n  \
    ferridriver trace view                 the newest trace\n  \
    ferridriver trace show --errors        just what failed, as text")]
  Trace(TraceArgs),

  /// Run Lighthouse-style audits (Performance, Accessibility, Best Practices,
  /// SEO, Security) with CI budgets, or analyse Chrome traces and V8 heap
  /// snapshots offline.
  #[command(after_help = "Examples:\n  \
    ferridriver audit https://example.com\n  \
    ferridriver audit https://example.com --preset desktop --budget performance=90,lcp=2500\n  \
    ferridriver audit https://example.com --format html -o report.html --save-trace trace.json\n  \
    ferridriver audit --session dev --coverage --selector-stats\n  \
    ferridriver audit trace trace.json --insight RenderBlocking\n  \
    ferridriver audit heap before.heapsnapshot --diff after.heapsnapshot")]
  Audit(AuditArgs),

  /// Merge the `blob` reports of several shards into one report.
  ///
  /// Each shard runs with `--reporter blob`, writing a `report-N.zip`
  /// (`N` from `--shard`); this replays every event in those blobs (or in
  /// `stream` reporter `.jsonl` files) through the reporters you name,
  /// producing the single HTML / `JUnit` / JSON report the run would have
  /// produced unsharded. Attempts of one test from different inputs fold
  /// into one test, so a test that failed on one machine and passed when
  /// re-run on another is reported flaky.
  #[command(
    name = "merge-reports",
    after_help = "Examples:\n  \
      ferridriver merge-reports blob-report/\n  \
      ferridriver merge-reports shard-*/report.zip --reporter html --reporter junit"
  )]
  MergeReports(MergeReportsArgs),

  /// Serve an HTML test report directory or `.zip` archive directly in-memory.
  #[command(
    name = "show-report",
    after_help = "Examples:\n  \
      ferridriver show-report\n  \
      ferridriver show-report playwright-report\n  \
      ferridriver show-report report.zip --port 9323 --no-open"
  )]
  ShowReport(ShowReportArgs),

  /// Replace this binary with the newest release.
  #[command(after_help = "Examples:\n  \
    ferridriver upgrade                 the newest release on your channel\n  \
    ferridriver upgrade --check         report what is available, change nothing\n  \
    ferridriver upgrade --canary        follow the builds from every push to main\n  \
    ferridriver upgrade --stable        move a canary build back onto releases\n  \
    ferridriver upgrade --tag v0.4.0    install one exact release")]
  Upgrade(UpgradeArgs),

  /// Generate a shell completion script.
  #[command(after_help = "Examples:\n  \
    ferridriver completions zsh > ~/.zfunc/_ferridriver\n  \
    ferridriver completions bash >> ~/.bashrc\n  \
    ferridriver completions fish > ~/.config/fish/completions/ferridriver.fish")]
  Completions(CompletionsArgs),

  /// Run a long-lived worker daemon with a warm browser pool and `QuickJS`
  /// bytecode cache over NUL-delimited JSON.
  #[command(after_help = "Examples:\n  \
    ferridriver worker --stdio\n  \
    ferridriver worker --stdio --max-browsers 4 --max-runs 100 --exit-with-stdin\n  \
    ferridriver worker --listen 127.0.0.1:9400 --token \"$FERRIDRIVER_WORKER_TOKEN\"")]
  Worker(WorkerArgs),

  /// Crystallize first-party XHR/fetch/GraphQL API endpoints from a recorded
  /// HAR 1.2 archive into a JSON manifest or deterministic TypeScript replay script.
  #[command(
    name = "capture-api",
    after_help = "Examples:\n  \
      ferridriver capture-api traffic.har\n  \
      ferridriver capture-api traffic.har --origin https://app.example.com --format ts --out replay.ts\n  \
      ferridriver capture-api recording.zip --format json --out api-manifest.json"
  )]
  CaptureApi(CaptureApiArgs),
}
