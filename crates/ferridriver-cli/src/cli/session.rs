//! `ferridriver session` arguments.

use clap::{Args, Subcommand};

use super::browser::{BrowserArgs, PageSizeArgs};

#[derive(Args)]
pub(crate) struct SessionArgs {
  #[command(flatten)]
  pub config: super::ConfigSource,

  #[command(subcommand)]
  pub command: SessionCommand,
}

#[derive(Subcommand)]
pub(crate) enum SessionCommand {
  /// Provision a browser or device, bind it under `id`, and serve it in the background.
  /// Spawns a detached host process and returns once the session is live.
  #[command(after_help = "Examples:\n  \
    ferridriver session open dev\n  \
    ferridriver session open staging https://example.com --headed\n  \
    ferridriver session open dev --extension ./tools")]
  Open(SessionOpenArgs),

  /// Internal: run the long-lived session host in the foreground (launch +
  /// bind + serve until killed). `open` spawns this detached; not meant to be
  /// invoked directly.
  #[command(hide = true)]
  Host(SessionHostArgs),

  /// Attach to a live session: connect and print its current snapshot.
  #[command(after_help = "Examples:\n  ferridriver session attach dev")]
  Attach(SessionTargetArgs),

  /// List all live sessions discoverable in the registry.
  #[command(
    visible_alias = "ls",
    after_help = "Examples:\n  \
    ferridriver session list\n  \
    ferridriver session list --format json"
  )]
  List(SessionListArgs),

  /// Close the browser and wait for provider cleanup before retiring its session.
  Close(SessionTargetArgs),

  /// Close every live session.
  CloseAll,
}

#[derive(Args)]
pub(crate) struct SessionOpenArgs {
  /// Session id to publish the browser under.
  pub id: String,

  /// URL to open in the session's first page (defaults to `about:blank`).
  pub url: Option<String>,

  /// Configured browser or device instance to host.
  #[arg(long)]
  pub instance: Option<String>,

  /// Extension file(s), directory(ies), or ESM package specifiers the
  /// session's scripts get as `tools.*`. Repeatable; merged with the
  /// `extensions` list from `ferridriver.toml`. The host loads these once,
  /// so every `ferridriver run --session <id>` sees them.
  #[arg(long = "extension")]
  pub extensions: Vec<String>,

  /// Listen on TCP at this address instead of a Unix socket, so clients on
  /// other machines can attach. Beyond loopback the endpoint requires a
  /// token: `FERRIDRIVER_SESSION_TOKEN` when set, otherwise a generated
  /// one. Either way the endpoint printed (and listed) carries it.
  #[arg(long)]
  pub host: Option<String>,

  /// TCP port to listen on; `0`, or unset with `--host`, picks a free one.
  /// Alone it listens on loopback.
  #[arg(long)]
  pub port: Option<u16>,

  /// End the session, closing its browser, when this command's standard
  /// input ends. The session's host keeps that input after `open` returns,
  /// so whoever holds the other end of the pipe decides how long the
  /// session lives, and takes it down however it exits.
  #[arg(long)]
  pub exit_with_stdin: bool,

  #[command(flatten)]
  pub browser: BrowserArgs,

  #[command(flatten)]
  pub size: PageSizeArgs,
}

#[derive(Args)]
pub(crate) struct SessionHostArgs {
  /// Session id to publish the browser under.
  pub id: String,

  /// URL to open in the session's first page.
  pub url: Option<String>,

  /// Configured browser or device instance to host.
  #[arg(long)]
  pub instance: Option<String>,

  #[arg(long, hide = true)]
  pub startup_error: Option<std::path::PathBuf>,

  /// Extensions to load for this session's scripts (see `session open`).
  #[arg(long = "extension")]
  pub extensions: Vec<String>,

  /// Listen on TCP at this address instead of a Unix socket, so clients on
  /// other machines can attach. Beyond loopback the endpoint requires a
  /// token: `FERRIDRIVER_SESSION_TOKEN` when set, otherwise a generated
  /// one. Either way the endpoint printed (and listed) carries it.
  #[arg(long)]
  pub host: Option<String>,

  /// TCP port to listen on; `0`, or unset with `--host`, picks a free one.
  /// Alone it listens on loopback.
  #[arg(long)]
  pub port: Option<u16>,

  /// Stop when standard input ends (see `session open`).
  #[arg(long, hide = true)]
  pub exit_with_stdin: bool,

  #[command(flatten)]
  pub browser: BrowserArgs,

  #[command(flatten)]
  pub size: PageSizeArgs,
}

#[derive(Args)]
pub(crate) struct SessionTargetArgs {
  /// Session id.
  pub id: String,
}

#[derive(Args)]
pub(crate) struct SessionListArgs;
