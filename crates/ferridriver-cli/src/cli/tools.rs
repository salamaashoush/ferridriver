//! Arguments for the commands that do one job and exit: scaffolding a
//! project, serving MCP, installing browsers, recording a script, merging
//! shard reports, emitting completions.

use std::path::PathBuf;

use clap::{Args, Subcommand};

use super::browser::{BrowserArgs, PageSizeArgs, TransportArgs};

/// Target coding-agent platforms for `ferridriver init --agents`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, clap::ValueEnum)]
pub(crate) enum AgentTarget {
  /// Claude Code subagents under `.claude/agents/`.
  Claude,
  /// Cursor rules under `.cursor/rules/ferridriver-agents.mdc`.
  Cursor,
  /// Codex agent instructions (`AGENTS.ferridriver.md`).
  Codex,
  /// Scaffold definitions for Claude Code, Cursor, and Codex.
  All,
}

#[expect(
  clippy::struct_excessive_bools,
  reason = "clap derives one independent `--flag` per bool; folding them into enums would change the command line"
)]
#[derive(Args)]
pub(crate) struct InitArgs {
  /// Directory to scaffold. Defaults to the current one.
  pub dir: Option<PathBuf>,

  /// Syntax to write the config in. Named `--config-format` rather than
  /// `--format`, which is the global output-format flag.
  #[arg(long = "config-format", value_name = "EXT", default_value = "toml", value_parser = ["toml", "yaml", "json"])]
  pub config_format: String,

  /// Scaffold a Rust `ferridriver-test` harness (`tests/e2e.rs`) and a Rust
  /// `ferridriver.toml`. Auto-selected when `Cargo.toml` is present unless
  /// `--ts` or `--bdd` is passed.
  #[arg(long, conflicts_with_all = ["bdd", "ts"])]
  pub rust: bool,

  /// Scaffold TypeScript specs (`tests/example.spec.ts`) even when
  /// `Cargo.toml` is present in the target directory.
  #[arg(long, alias = "js", conflicts_with = "rust")]
  pub ts: bool,

  /// Also scaffold a feature file and a step file for `ferridriver bdd`.
  #[arg(long, conflicts_with = "rust")]
  pub bdd: bool,

  /// Scaffold Planner, Generator, and Healer agent definitions for `claude`,
  /// `cursor`, `codex`, or `all`. Passing `--agents` with no value defaults to
  /// `all`; pass a comma-separated list (for example `--agents claude,cursor`)
  /// to select specific targets.
  #[arg(
    long,
    value_name = "TARGETS",
    num_args = 0..=1,
    default_missing_value = "all",
    value_delimiter = ',',
    value_enum
  )]
  pub agents: Option<Vec<AgentTarget>>,

  /// Overwrite files that already exist. Without it, anything present is
  /// left alone and reported as skipped.
  #[arg(long)]
  pub force: bool,
}

/// CLI spelling of `[mcp] sandbox`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum SandboxProfileArg {
  /// Default local-developer profile.
  Standard,
  /// Hardened profile: `run_script` path jail, locked-down permissions, and
  /// untrusted page-content framing.
  Strict,
}

impl From<SandboxProfileArg> for ferridriver_config::mcp::SandboxProfile {
  fn from(value: SandboxProfileArg) -> Self {
    match value {
      SandboxProfileArg::Standard => Self::Standard,
      SandboxProfileArg::Strict => Self::Strict,
    }
  }
}

/// CLI spelling of `[mcp] annotateMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum AnnotateModeArg {
  /// Disable the interactive `annotate` MCP tool (minimal 14-tool schema).
  Disabled,
  /// Local headed Chromium in-page HUD + loopback discovery/event bridge.
  Local,
  /// External/remote viewer surface (compatible with headless + `--sandbox strict`).
  Remote,
  /// Support both remote viewer surfaces (when attached) and local headed HUD.
  Hybrid,
}

impl From<AnnotateModeArg> for ferridriver_config::mcp::AnnotationMode {
  fn from(value: AnnotateModeArg) -> Self {
    match value {
      AnnotateModeArg::Disabled => Self::Disabled,
      AnnotateModeArg::Local => Self::Local,
      AnnotateModeArg::Remote => Self::Remote,
      AnnotateModeArg::Hybrid => Self::Hybrid,
    }
  }
}

#[expect(
  clippy::struct_excessive_bools,
  reason = "clap derives one independent `--flag` per bool; folding them into enums would change the command line"
)]
#[derive(Args)]
pub(crate) struct McpArgs {
  #[command(flatten)]
  pub config: super::ConfigSource,

  #[command(flatten)]
  pub browser: BrowserArgs,

  #[command(flatten)]
  pub size: PageSizeArgs,

  #[command(flatten)]
  pub transport: TransportArgs,

  /// Execution sandbox profile (`standard` or `strict`). In `strict` mode,
  /// `run_script` confines file paths to `script_root`, locks down scripting
  /// permissions (`read` to `[script_root, artifacts_root]`, `write` to
  /// `[artifacts_root]`, `run: false`, `allow_env: []`), and wraps untrusted
  /// page outputs in `<untrusted-page-content>` tags.
  #[arg(long, value_enum, help_heading = "Security")]
  pub sandbox: Option<SandboxProfileArg>,

  /// Omit host filesystem paths from MCP server instructions and direct
  /// remote callers to fetch outputs exclusively via `artifact://` URIs.
  #[arg(long, help_heading = "Security")]
  pub remote_artifacts: bool,

  /// Wrap untrusted page outputs (`snapshot`, `search_page`, `webmcp_call`)
  /// in `<untrusted-page-content origin="...">...</untrusted-page-content>`
  /// tags. Enabled automatically under `--sandbox strict`.
  #[arg(long, help_heading = "Security")]
  pub frame_untrusted: bool,

  /// Force-enable the interactive 'annotate' MCP tool (enabled by default in standard mode, disabled in strict sandbox).
  #[arg(long, conflicts_with_all = ["no_annotate", "annotate_mode"], help_heading = "Interactive")]
  pub annotate: bool,

  /// Disable the interactive 'annotate' MCP tool to keep the minimal 14-tool schema.
  #[arg(long = "no-annotate", conflicts_with_all = ["annotate", "annotate_mode"], help_heading = "Interactive")]
  pub no_annotate: bool,

  /// Annotation surface mode (`disabled`, `local`, `remote`, or `hybrid`).
  /// Takes precedence over `--annotate`/`--no-annotate` and allows headless + `--sandbox strict`
  /// cloud sessions to serve `remote` visual annotations.
  #[arg(
    long = "annotate-mode",
    value_enum,
    value_name = "MODE",
    conflicts_with_all = ["annotate", "no_annotate"],
    help_heading = "Interactive"
  )]
  pub annotate_mode: Option<AnnotateModeArg>,

  /// Dedicated bearer token authenticating remote annotation control-plane endpoints.
  /// Read from `FERRIDRIVER_ANNOTATE_TOKEN` when omitted.
  #[arg(long = "annotate-token", value_name = "TOKEN", help_heading = "Interactive")]
  pub annotate_token: Option<String>,
}

#[derive(Args)]
pub(crate) struct AnnotateArgs {
  #[command(flatten)]
  pub config: super::ConfigSource,

  #[command(subcommand)]
  pub subcommand: Option<AnnotateSubcommand>,

  /// Optional starting URL to open in the headed annotation browser (e.g. `http://localhost:3000`).
  pub url: Option<String>,

  /// Attach to an already-running Chrome/Chromium via `DevToolsActivePort`.
  #[arg(
    long,
    conflicts_with_all = ["attach", "ws_endpoint"],
    help_heading = "Connection"
  )]
  pub auto_connect: bool,

  /// Attach to an existing named `ferridriver session` (must expose a Chromium CDP WebSocket).
  #[arg(
    long,
    value_name = "SESSION",
    conflicts_with_all = ["auto_connect", "ws_endpoint"],
    help_heading = "Connection"
  )]
  pub attach: Option<String>,

  /// Attach directly to an existing CDP WebSocket (or HTTP `/json/version`) endpoint.
  #[arg(
    long,
    alias = "connect",
    value_name = "URL",
    conflicts_with_all = ["auto_connect", "attach"],
    help_heading = "Connection"
  )]
  pub ws_endpoint: Option<String>,

  /// Browser to launch: any but `lightpanda`, which draws nothing. Real Safari takes no input by
  /// hand while automated; `webkit` is its engine without that limit.
  #[arg(
    long,
    conflicts_with_all = ["attach", "ws_endpoint", "auto_connect"],
    help_heading = "Browser"
  )]
  pub browser: Option<ferridriver::options::BrowserKind>,

  /// Browser channel for `--auto-connect` or launch (e.g. `chrome`, `beta`, `dev`, `canary`, `chromium`).
  #[arg(
    long = "browser-channel",
    alias = "channel",
    value_name = "CHANNEL",
    help_heading = "Browser"
  )]
  pub browser_channel: Option<String>,

  /// Path to a Chrome/Chromium binary to launch.
  #[arg(long, value_name = "PATH", help_heading = "Browser")]
  pub executable_path: Option<String>,

  /// User data directory for `--auto-connect` discovery or persistent profile launch.
  #[arg(long, value_name = "PATH", help_heading = "Browser")]
  pub user_data_dir: Option<String>,

  /// Co-host a Streamable HTTP `ferridriver mcp --annotate` server on `127.0.0.1:<PORT>`
  /// attached to this exact headed browser.
  #[arg(long, value_name = "PORT", help_heading = "MCP")]
  pub mcp_port: Option<u16>,

  /// Directory where clean and annotated PNG artifacts are written (defaults to `.ferridriver/artifacts`).
  #[arg(long, value_name = "PATH", help_heading = "Annotations")]
  pub output_dir: Option<PathBuf>,

  /// Initial banner prompt displayed inside the annotation HUD pill.
  #[arg(long, value_name = "TEXT", help_heading = "Annotations")]
  pub prompt: Option<String>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum AnnotateSubcommand {
  /// Block at 0% CPU until the next visual annotation batch is submitted, print it, and exit 0.
  #[command(after_help = "Examples:\n  \
    ferridriver annotate wait\n  \
    ferridriver annotate wait --session default --json\n  \
    ferridriver annotate wait --after 2 --timeout 300\n  \
    ferridriver annotate wait --mcp-url https://mcp.example.com/sessions/.../mcp --token \"$FERRIDRIVER_MCP_TOKEN\"")]
  Wait(AnnotateWaitArgs),
}

#[derive(Debug, Args)]
pub(crate) struct AnnotateWaitArgs {
  /// MCP session name to watch (defaults to the most recent active annotation session).
  #[arg(long)]
  pub session: Option<String>,
  /// Return the first batch past this sequence number, even if an earlier wait already
  /// returned it (default: the first batch no wait has returned yet).
  #[arg(long)]
  pub after: Option<u64>,
  /// Maximum seconds to wait before timing out (default: 600).
  #[arg(long, default_value_t = 600)]
  pub timeout: u64,
  /// Emit raw JSON payload instead of formatted Markdown brief.
  #[arg(long)]
  pub json: bool,
  /// Optional remote Streamable HTTP MCP endpoint URL (e.g. `https://mcp.example.com/sessions/.../mcp`).
  /// Connects directly over Streamable HTTP instead of reading a local `0600` event descriptor file.
  #[arg(long = "mcp-url", value_name = "URL")]
  pub mcp_url: Option<String>,
  /// Bearer token for `--mcp-url` (`Authorization: Bearer <token>`).
  /// Read from `FERRIDRIVER_MCP_TOKEN` when omitted.
  #[arg(long, value_name = "TOKEN")]
  pub token: Option<String>,
}

#[derive(Args)]
pub(crate) struct InstallArgs {
  /// Browsers to install: `chromium`, `chromium-headless-shell`,
  /// `chromedriver`, `firefox`, `webkit`, `safari`, `ladybird`,
  /// `lightpanda`, `android`, `android-driver`, `ios`, `axe`, or `ffmpeg`.
  /// Defaults to `chromium`.
  /// `chromedriver` is the `ChromeDriver` of the installed Chromium's
  /// version, for driving it over classic `WebDriver`. `android-driver` is
  /// the pair of APKs the Android device API installs on a device for
  /// its selector actions.
  pub browsers: Vec<String>,

  /// Also install required system libraries (Linux only; uses the
  /// platform package manager and may require sudo).
  #[arg(long)]
  pub with_deps: bool,

  /// Keep the older versions of a browser this install replaces. Without
  /// it they are removed from the cache: a launch takes the newest
  /// version there, so nothing would run them again.
  #[arg(long)]
  pub no_remove: bool,

  #[arg(long)]
  pub accept_licenses: bool,

  #[arg(long, default_value_t = 35)]
  pub android_api_level: u32,

  #[arg(long)]
  pub android_sdk: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct CodegenArgs {
  /// URL to open in the codegen browser.
  pub url: Option<String>,

  /// Output file for generated test code.
  #[arg(short, long)]
  pub output: Option<PathBuf>,

  /// Output language: `ts` (runnable script, default), `rust`
  /// (`#[ferritest]`), or `gherkin` (`.feature`).
  #[arg(long, default_value = "ts", value_parser = ["ts", "rust", "gherkin"])]
  pub language: String,

  /// What TypeScript output is: `script`, a file `ferridriver run`
  /// executes, `test`, an `@ferridriver/test` spec `ferridriver test`
  /// runs, or `plain`, the steps alone, which `ferridriver test` runs as a
  /// file `[test] scriptMatch` names. Rust and Gherkin output are tests
  /// already.
  #[arg(long, default_value = "script", value_parser = ["script", "test", "plain"])]
  pub target: String,

  /// The test's title in a `--target test` spec.
  #[arg(long, value_name = "TITLE")]
  pub title: Option<String>,

  /// Record on a live session instead of launching a browser: whatever
  /// drives the session's page, a person at its headed window or input
  /// relayed to a headless one, is recorded. The URL, when given, is opened
  /// first. Type `visible`, `text` or `value` and Enter, then click an
  /// element, to record an assertion about it; `url` or `title` asserts the
  /// page itself. `stop`, Ctrl+C or SIGTERM ends the recording.
  #[arg(long, value_name = "SESSION", conflicts_with = "pick_locator")]
  pub attach: Option<String>,

  /// Browser context within the attached session.
  #[arg(long, requires = "attach")]
  pub context: Option<String>,

  /// Pick one element instead of recording: open the page, wait for a
  /// click, and print that element's selector. Answers "what do I call
  /// this" rather than "what did I just do", so nothing is recorded and
  /// `--language` and `--output` do not apply.
  #[arg(long)]
  pub pick_locator: bool,

  #[command(flatten)]
  pub browser: BrowserArgs,
}

#[derive(Args)]
pub(crate) struct MergeReportsArgs {
  #[command(flatten)]
  pub config: super::ConfigSource,

  /// Directory holding the shards' blob zips (and `stream` reporter
  /// `.jsonl` files), or those files themselves.
  #[arg(default_value = ".")]
  pub inputs: Vec<PathBuf>,

  /// Reporter to produce from the merged stream, repeatable, optionally
  /// with a target (`junit=merged.xml`); a path names a JS/TS reporter.
  /// Defaults to `list` plus whatever the config declares.
  #[arg(long)]
  pub reporter: Vec<String>,

  /// Where the merged report's files are written. Defaults to the
  /// config's `outputDir`.
  #[arg(long)]
  pub output_dir: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct ShowReportArgs {
  #[command(flatten)]
  pub config: super::ConfigSource,

  /// Path to an HTML report directory (`playwright-report` /
  /// `ferridriver-report`) or a `.zip` report archive.
  #[arg(value_name = "REPORT")]
  pub report: Option<PathBuf>,

  /// Host address to bind the report server on.
  #[arg(long, default_value = "127.0.0.1", value_name = "HOST", help_heading = "Server")]
  pub host: String,

  /// Port to bind the report server on (`0` picks a free port; defaults to
  /// 9323 with fallback to an ephemeral port when omitted).
  #[arg(long, value_name = "PORT", help_heading = "Server")]
  pub port: Option<u16>,

  /// Print the URL and keep serving without opening a browser window.
  #[arg(long, help_heading = "Server")]
  pub no_open: bool,
}

// Independent flags with no relationship to each other: grouping them into
// an enum would model a state machine that does not exist and would change
// the CLI surface to satisfy a lint about the struct behind it.
#[expect(
  clippy::struct_excessive_bools,
  reason = "clap derives one independent `--flag` per bool; folding them into enums would change the command line"
)]
#[derive(Args)]
pub(crate) struct UpgradeArgs {
  /// Follow the canary channel: the rolling prerelease built from every
  /// push to main. A canary build already follows it; this is how a stable
  /// build opts in.
  #[arg(long, conflicts_with = "stable")]
  pub canary: bool,

  /// Follow the stable channel. Only needed to move a canary build back
  /// onto the released line.
  #[arg(long, conflicts_with = "canary")]
  pub stable: bool,

  /// Report what is available and change nothing.
  #[arg(long)]
  pub check: bool,

  /// Install even when the running version is already current — for
  /// repairing a damaged install, or moving between channels at the same
  /// version.
  #[arg(long)]
  pub force: bool,

  /// Install this exact release tag instead of the channel's newest, e.g.
  /// `v0.4.0`. Downgrades are allowed.
  #[arg(long, value_name = "TAG")]
  pub tag: Option<String>,
}

impl UpgradeArgs {
  /// The channel this run follows: what the flags say, or the channel this
  /// binary was built for. A canary that silently upgraded itself onto
  /// stable would be a one-way door nobody asked for.
  #[must_use]
  pub(crate) fn channel(&self) -> crate::commands::upgrade::Channel {
    use crate::commands::upgrade::Channel;
    match (self.canary, self.stable) {
      (true, _) => Channel::Canary,
      (_, true) => Channel::Stable,
      _ if crate::build_info::is_canary() => Channel::Canary,
      _ => Channel::Stable,
    }
  }
}

#[derive(Args)]
pub(crate) struct CompletionsArgs {
  /// Shell to generate for. Detected from `$SHELL` when omitted.
  #[arg(value_enum)]
  pub shell: Option<clap_complete::Shell>,
}
