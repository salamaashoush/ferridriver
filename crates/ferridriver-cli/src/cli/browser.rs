//! Browser and transport options shared by every command that opens one.

use clap::{Args, ValueEnum};
use ferridriver::backend::BackendKind;
use ferridriver::state::ConnectMode;

/// Browser backend and connection options.
#[derive(Args, Clone)]
pub(crate) struct BrowserArgs {
  /// Browser to automate; its driver is selected automatically.
  #[arg(long, help_heading = "Browser")]
  pub browser: Option<ferridriver::options::BrowserKind>,
  /// Browser protocol / backend to use (`cdp`, `bidi`, `webkit`,
  /// `webdriver`; legacy `cdp-pipe`, `cdp-ws`, `cdp-raw` also accepted).
  /// Unset means "whatever the config says", falling back to Chromium over
  /// CDP pipe; there is deliberately no clap default, because a default is
  /// indistinguishable from an explicit choice and the config could then
  /// never be overridden on the command line.
  #[arg(long, alias = "protocol", help_heading = "Browser")]
  pub backend: Option<Backend>,

  /// CDP wire transport (`pipe` or `ws`). Applies only to CDP backends.
  #[arg(long, help_heading = "Browser")]
  pub cdp_transport: Option<CdpTransport>,

  /// Run the browser without a visible window. Off by default because
  /// MCP's canonical use case is an interactive debugging / agent
  /// session where the user wants to watch the browser.
  #[arg(long, overrides_with = "headed", help_heading = "Browser")]
  pub headless: bool,

  /// Force a visible window, overriding `headless = true` in the config.
  #[arg(long, overrides_with = "headless", help_heading = "Browser")]
  pub headed: bool,

  /// Path to Chrome/Chromium binary.
  #[arg(long, help_heading = "Browser")]
  pub executable_path: Option<String>,

  /// Connect to a browser or `WebDriver` endpoint.
  #[arg(long, help_heading = "Browser")]
  pub connect: Option<String>,

  /// Auto-connect to a running Chrome by channel name.
  #[arg(long, help_heading = "Browser")]
  pub auto_connect: Option<String>,

  /// User data directory used by `--auto-connect`.
  #[arg(long, help_heading = "Browser")]
  pub user_data_dir: Option<String>,
}

/// The size of the pages a host opens.
#[derive(Args, Clone, Default)]
pub(crate) struct PageSizeArgs {
  /// Page size: `1440x900`, `phone`, `tablet`, `laptop`, `desktop`, `window` (a window the page
  /// fills, so resizing it by hand resizes the page) or `maximized`.
  #[arg(long, value_name = "SIZE", help_heading = "Browser")]
  pub viewport: Option<ferridriver_config::browser::ViewportOverride>,

  /// Playwright device to emulate, such as `"iPhone 15"`.
  #[arg(long, value_name = "NAME", help_heading = "Browser", value_parser = known_device)]
  pub device: Option<String>,
}

fn known_device(name: &str) -> Result<String, String> {
  ferridriver::devices::get(name)
    .map(|_| name.to_owned())
    .ok_or_else(|| "use a name from Playwright's devices, such as \"iPhone 15\"".to_owned())
}

impl PageSizeArgs {
  /// Put the flags over what the config says. Each replaces the whole of the size written there.
  pub(crate) fn apply(&self, browser: &mut ferridriver_config::mcp::BrowserConfig) {
    if self.viewport.is_some() || self.device.is_some() {
      browser.viewport.clone_from(&self.viewport);
      browser.device.clone_from(&self.device);
    }
  }
}

/// The browser settings a run will actually use, after CLI flags are
/// applied on top of the config file.
///
/// Lives beside [`BrowserArgs`] because it IS the precedence rule for
/// those flags: `ferridriver mcp` and `ferridriver config` both read it,
/// so a report can never describe a resolution the server does not
/// perform.
pub(crate) struct EffectiveBrowser {
  pub browser: ferridriver::options::BrowserKind,
  pub backend: ferridriver::backend::BackendKind,
  pub headless: bool,
  /// Whether the value came from the command line rather than the file,
  /// so `ferridriver config` can say which one is in force.
  pub backend_from_cli: bool,
  pub headless_from_cli: bool,
}

/// Apply CLI-over-config precedence for the browser flags.
/// # Errors
/// Rejects incompatible browser and protocol choices after applying CLI precedence.
pub(crate) fn effective_browser(
  args: &BrowserArgs,
  mcp: &ferridriver_config::mcp::McpConfig,
) -> anyhow::Result<EffectiveBrowser> {
  let cli_backend = args.backend_kind();
  let cli_transport = args.transport_override();
  let cli_headless = args.headless_override();
  let (configured_browser, configured_backend) = mcp.browser_choices();
  let configured_transport = mcp.transport();
  let selection = ferridriver::options::BrowserSelection::resolve_with_transport(
    args.browser.or(configured_browser),
    cli_backend.or_else(|| args.browser.is_none().then_some(configured_backend).flatten()),
    cli_transport.or_else(|| {
      (args.browser.is_none() && cli_backend.is_none())
        .then_some(configured_transport)
        .flatten()
    }),
  )?;
  Ok(EffectiveBrowser {
    browser: selection.browser,
    backend: selection.backend,
    headless: cli_headless.unwrap_or_else(|| mcp.headless()),
    backend_from_cli: cli_backend.is_some() || cli_transport.is_some(),
    headless_from_cli: cli_headless.is_some(),
  })
}

impl BrowserArgs {
  /// The backend the user asked for on the command line, if any.
  /// `None` means "defer to the config file".
  pub(crate) fn backend_kind(&self) -> Option<BackendKind> {
    self.backend.as_ref().map(backend_to_kind)
  }

  /// Explicit CDP transport (`--cdp-transport pipe|ws`), if passed.
  pub(crate) fn transport_override(&self) -> Option<ferridriver::options::ChromiumTransport> {
    self.cdp_transport.map(|t| match t {
      CdpTransport::Pipe => ferridriver::options::ChromiumTransport::Pipe,
      CdpTransport::Ws => ferridriver::options::ChromiumTransport::Ws,
    })
  }

  /// The backend wire name the user asked for, for the string-typed
  /// `[test]` override path.
  pub(crate) fn backend_name(&self) -> Option<&'static str> {
    self.backend_kind().map(BackendKind::name)
  }

  /// Explicit headed/headless choice, or `None` when neither flag was
  /// passed and the config decides.
  pub(crate) fn headless_override(&self) -> Option<bool> {
    match (self.headless, self.headed) {
      (true, _) => Some(true),
      (_, true) => Some(false),
      _ => None,
    }
  }

  pub(crate) fn connect_mode(&self) -> ConnectMode {
    resolve_connect_mode(self)
  }
}

#[derive(Args, Clone)]
pub(crate) struct TransportArgs {
  /// Transport protocol: stdio (default) or http.
  #[arg(long, default_value = "stdio", help_heading = "Transport")]
  pub transport: Transport,

  /// Port for HTTP transport.
  #[arg(long, default_value = "8080", help_heading = "Transport")]
  pub port: u16,

  /// Address the HTTP transport listens on. A non-loopback address needs
  /// `--token`, since whoever reaches it drives the browser.
  #[arg(long, default_value = "127.0.0.1", help_heading = "Transport")]
  pub host: std::net::IpAddr,

  /// Bearer token an HTTP client must send (`Authorization: Bearer
  /// <token>`). Repeat it to serve several clients: each token gets
  /// browsers of its own. Read from `FERRIDRIVER_MCP_TOKEN`
  /// (comma-separated) when not given, which keeps it out of `ps`.
  #[arg(long = "token", help_heading = "Transport")]
  pub tokens: Vec<String>,

  /// Allowed browser `Origin` header for the HTTP transport (repeatable, e.g.
  /// `--allowed-origin http://localhost:3000`). When omitted, requests
  /// carrying an `Origin` header are rejected with `403 Forbidden` while
  /// non-browser MCP clients without `Origin` remain allowed.
  #[arg(long = "allowed-origin", value_name = "ORIGIN", help_heading = "Transport")]
  pub allowed_origins: Vec<String>,

  /// Extra allowed `Host` header for the HTTP transport (repeatable, e.g.
  /// `--allowed-host mcp.example.com`). Added alongside `localhost`,
  /// `127.0.0.1`, `::1`, and any specific bind IP.
  #[arg(long = "allowed-host", value_name = "HOST", help_heading = "Transport")]
  pub allowed_hosts: Vec<String>,

  /// Stop the HTTP transport, closing its browsers, when standard input
  /// ends, so a supervisor holding the other end of a pipe takes the server
  /// down with it however it exits. The stdio transport always ends with
  /// its input.
  #[arg(long, help_heading = "Transport")]
  pub exit_with_stdin: bool,
}

#[derive(Clone, ValueEnum)]
pub(crate) enum Backend {
  #[value(name = "cdp")]
  Cdp,
  CdpPipe,
  #[value(name = "cdp-ws", alias = "cdp-raw")]
  CdpWs,
  #[value(name = "webkit")]
  WebKit,
  Juggler,
  Bidi,
  #[value(name = "webdriver", alias = "web-driver")]
  WebDriver,
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum CdpTransport {
  Pipe,
  Ws,
}

#[derive(Clone, ValueEnum)]
pub(crate) enum Transport {
  Stdio,
  Http,
}

pub(super) fn backend_to_kind(b: &Backend) -> BackendKind {
  match b {
    Backend::Cdp | Backend::CdpPipe => BackendKind::CdpPipe,
    Backend::CdpWs => BackendKind::CdpWs,
    Backend::WebKit => BackendKind::WebKit,
    Backend::Juggler => BackendKind::Juggler,
    Backend::Bidi => BackendKind::Bidi,
    Backend::WebDriver => BackendKind::WebDriver,
  }
}

pub(super) fn resolve_connect_mode(args: &BrowserArgs) -> ConnectMode {
  if let Some(ref url) = args.connect {
    ConnectMode::ConnectUrl(url.clone())
  } else if let Some(ref channel) = args.auto_connect {
    ConnectMode::AutoConnect {
      channel: channel.clone(),
      user_data_dir: args.user_data_dir.clone(),
    }
  } else {
    ConnectMode::Launch
  }
}
