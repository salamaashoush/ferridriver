//! `ferridriver mcp` — serve the browser to a coding agent.

use std::sync::Arc;

use ferridriver_config::FerridriverConfig;
use ferridriver_mcp::McpServer;

use crate::cli;
use crate::commands::script_setup;
use crate::ui;

fn apply_security_flags(mcp: &mut ferridriver_config::mcp::McpConfig, args: &cli::McpArgs) {
  if let Some(sandbox) = args.sandbox {
    mcp.sandbox = Some(sandbox.into());
  }
  if args.remote_artifacts {
    mcp.remote_artifacts = Some(true);
  }
  if args.frame_untrusted {
    mcp.frame_untrusted = Some(true);
  }
  if let Some(mode) = args.annotate_mode {
    mcp.annotate_mode = Some(mode.into());
  } else if args.annotate {
    mcp.annotate = Some(true);
  } else if args.no_annotate {
    mcp.annotate = Some(false);
  }
}

fn resolve_annotate_control_token(cli_token: Option<&str>) -> Option<String> {
  resolve_annotate_control_token_with_env(cli_token, std::env::var("FERRIDRIVER_ANNOTATE_TOKEN").ok().as_deref())
}

fn resolve_annotate_control_token_with_env(cli_token: Option<&str>, env_token: Option<&str>) -> Option<String> {
  cli_token
    .or(env_token)
    .map(str::trim)
    .filter(|token| !token.is_empty())
    .map(str::to_string)
}

fn resolve_http_tokens(cli_tokens: &[String]) -> Vec<Option<String>> {
  let mut given = cli_tokens.to_vec();
  if given.is_empty()
    && let Ok(from_env) = std::env::var("FERRIDRIVER_MCP_TOKEN")
  {
    given = from_env
      .split(',')
      .map(str::trim)
      .filter(|token| !token.is_empty())
      .map(str::to_string)
      .collect();
  }
  if given.is_empty() {
    vec![None]
  } else {
    given.into_iter().map(Some).collect()
  }
}

pub(crate) async fn run(mut config: FerridriverConfig, args: cli::McpArgs) -> anyhow::Result<()> {
  // The mcp section drives chrome args, instances, and server metadata.
  // CLI flags fall back when the [mcp] section is empty so the user can
  // launch the server with no config file at all.
  let sidecars = script_setup::sidecar_specs(&config);
  let extensions = config.extension_specs();
  let extension_policy = config.extensions.policy();
  let extension_settings = config.extensions.settings();
  let test_config = config.test.clone();
  let scripting = std::mem::take(&mut config.scripting);
  // CLI flags beat the config file. The old order was inverted, so
  // `--headless` / `--backend` were silently dropped whenever the
  // config set those keys at all.
  let effective = cli::effective_browser(&args.browser, &config.mcp)?;
  config.mcp.browser.browser = Some(effective.browser);
  if args.browser.backend.is_some() || args.browser.browser.is_some() || args.browser.cdp_transport.is_some() {
    config.mcp.browser.backend = Some(ferridriver_config::mcp::BackendChoice::parse(effective.backend.name())?);
    config.mcp.browser.transport = effective.backend.transport();
  }
  let (backend, headless) = (effective.backend, effective.headless);
  let connect_mode = args.browser.connect_mode();
  args.size.apply(&mut config.mcp.browser);

  apply_security_flags(&mut config.mcp, &args);

  let caps = ferridriver_script::ScriptCaps::from_scripting(&scripting)
    .with_extension_policy(extension_policy)
    .with_extension_settings(extension_settings);
  let config: Arc<dyn ferridriver_mcp::McpServerConfig> = Arc::new(config);
  let build = || {
    McpServer::with_options(connect_mode.clone(), backend, headless, Arc::clone(&config))
      .with_script_caps(caps.clone())
      .with_sidecars(sidecars.clone())
      .with_test_config(test_config.clone())
  };
  let served = match args.transport.transport {
    // stdio IS the protocol channel: nothing but frames may touch stdout,
    // so the startup line goes to stderr or nowhere at all.
    cli::Transport::Stdio => {
      let mut server = build().with_saved_annotations();
      server.load_extensions(&extensions).await;
      ui::note(&format!(
        "serving MCP over stdio ({} backend, {})",
        backend.name(),
        if headless { "headless" } else { "headed" }
      ));
      Box::pin(ferridriver_mcp::mcp::serve_stdio_with(server)).await?
    },
    cli::Transport::Http => {
      let options = ferridriver_mcp::mcp::HttpOptions {
        host: args.transport.host,
        port: args.transport.port,
        allowed_origins: args.transport.allowed_origins,
        allowed_hosts: args.transport.allowed_hosts,
        annotate_control_token: resolve_annotate_control_token(args.annotate_token.as_deref()),
        ..Default::default()
      };
      if args.transport.exit_with_stdin {
        let closed = super::lifetime::stdin_closed()?;
        let shutdown = options.shutdown.clone();
        tokio::spawn(async move {
          closed.await;
          shutdown.cancel();
        });
      }
      // One server, with its own browsers, per token: a client cannot reach
      // another's pages by guessing its session key.
      let tokens = resolve_http_tokens(&args.transport.tokens);
      let only_client = tokens.len() == 1;
      let mut clients = Vec::with_capacity(tokens.len());
      for token in tokens {
        let mut server = build();
        server.load_extensions(&extensions).await;
        if only_client {
          server = server.with_saved_annotations();
        }
        clients.push(ferridriver_mcp::mcp::HttpClient { token, server });
      }
      ui::note(&format!(
        "serving MCP over HTTP ({} backend, {}){}",
        backend.name(),
        if headless { "headless" } else { "headed" },
        match clients.len() {
          1 if clients[0].token.is_some() => ", bearer token required".to_string(),
          1 => String::new(),
          n => format!(", {n} clients with a token each"),
        }
      ));
      Box::pin(ferridriver_mcp::mcp::serve_http_clients(clients, options)).await?
    },
  };
  match served {
    ferridriver_mcp::mcp::Served::Finished(result) => result,
    ferridriver_mcp::mcp::Served::Signalled(result) => {
      let code = match &result {
        Ok(()) => ferridriver_test::exit::PASSED,
        Err(err) => crate::error::report(err),
      };
      Err(crate::error::ExitNow(code).into())
    },
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use clap::Parser as _;

  #[test]
  fn cli_parses_mcp_annotate_flag_and_sets_config() {
    let parsed = cli::Cli::try_parse_from(["ferridriver", "mcp", "--annotate"]).expect("parse mcp --annotate");
    let cli::Command::Mcp(args) = parsed.command else {
      panic!("expected Command::Mcp");
    };
    assert!(args.annotate);
    assert!(!args.no_annotate);

    let mut mcp_cfg = ferridriver_config::mcp::McpConfig::default();
    assert_eq!(mcp_cfg.annotate, None);
    apply_security_flags(&mut mcp_cfg, &args);
    assert_eq!(mcp_cfg.annotate, Some(true));
  }

  #[test]
  fn cli_parses_mcp_no_annotate_flag_and_sets_config() {
    let parsed = cli::Cli::try_parse_from(["ferridriver", "mcp", "--no-annotate"]).expect("parse mcp --no-annotate");
    let cli::Command::Mcp(args) = parsed.command else {
      panic!("expected Command::Mcp");
    };
    assert!(!args.annotate);
    assert!(args.no_annotate);

    let mut mcp_cfg = ferridriver_config::mcp::McpConfig::default();
    assert_eq!(mcp_cfg.annotate, None);
    apply_security_flags(&mut mcp_cfg, &args);
    assert_eq!(mcp_cfg.annotate, Some(false));
  }

  #[test]
  fn cli_rejects_conflicting_annotate_and_no_annotate() {
    let Err(err) = cli::Cli::try_parse_from(["ferridriver", "mcp", "--annotate", "--no-annotate"]) else {
      panic!("expected --annotate and --no-annotate to conflict");
    };
    assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
  }

  #[test]
  fn mcp_without_annotate_preserves_config_default() {
    let parsed = cli::Cli::try_parse_from(["ferridriver", "mcp"]).expect("parse mcp");
    let cli::Command::Mcp(args) = parsed.command else {
      panic!("expected Command::Mcp");
    };
    assert!(!args.annotate);
    assert!(!args.no_annotate);

    let mut mcp_cfg = ferridriver_config::mcp::McpConfig::default();
    apply_security_flags(&mut mcp_cfg, &args);
    assert_eq!(mcp_cfg.annotate, None);
    assert_eq!(mcp_cfg.annotate_mode, None);
  }

  #[test]
  fn cli_parses_mcp_annotate_mode_and_sets_config() {
    use ferridriver_config::mcp::AnnotationMode;

    for (flag_val, expected_arg, expected_mode) in [
      ("disabled", cli::AnnotateModeArg::Disabled, AnnotationMode::Disabled),
      ("local", cli::AnnotateModeArg::Local, AnnotationMode::Local),
      ("remote", cli::AnnotateModeArg::Remote, AnnotationMode::Remote),
      ("hybrid", cli::AnnotateModeArg::Hybrid, AnnotationMode::Hybrid),
    ] {
      let parsed = cli::Cli::try_parse_from(["ferridriver", "mcp", "--annotate-mode", flag_val])
        .expect("parse mcp --annotate-mode");
      let cli::Command::Mcp(args) = parsed.command else {
        panic!("expected Command::Mcp");
      };
      assert_eq!(args.annotate_mode, Some(expected_arg));
      assert!(!args.annotate);
      assert!(!args.no_annotate);

      let mut mcp_cfg = ferridriver_config::mcp::McpConfig::default();
      apply_security_flags(&mut mcp_cfg, &args);
      assert_eq!(mcp_cfg.annotate_mode, Some(expected_mode));
      assert_eq!(mcp_cfg.annotate, None);
    }
  }

  #[test]
  fn cli_rejects_conflicting_annotate_mode_with_legacy_flags() {
    let Err(err_enable) = cli::Cli::try_parse_from(["ferridriver", "mcp", "--annotate-mode", "remote", "--annotate"])
    else {
      panic!("expected --annotate-mode and --annotate to conflict");
    };
    assert_eq!(err_enable.kind(), clap::error::ErrorKind::ArgumentConflict);

    let Err(err_disable) =
      cli::Cli::try_parse_from(["ferridriver", "mcp", "--annotate-mode", "remote", "--no-annotate"])
    else {
      panic!("expected --annotate-mode and --no-annotate to conflict");
    };
    assert_eq!(err_disable.kind(), clap::error::ErrorKind::ArgumentConflict);
  }

  #[test]
  fn cli_parses_mcp_annotate_token_and_resolves_env_fallback() {
    let parsed = cli::Cli::try_parse_from([
      "ferridriver",
      "mcp",
      "--annotate-mode",
      "remote",
      "--annotate-token",
      "ctrl-secret-42",
    ])
    .expect("parse mcp --annotate-token");
    let cli::Command::Mcp(args) = parsed.command else {
      panic!("expected Command::Mcp");
    };
    assert_eq!(args.annotate_token.as_deref(), Some("ctrl-secret-42"));
    assert_eq!(
      resolve_annotate_control_token_with_env(args.annotate_token.as_deref(), Some("env-token")).as_deref(),
      Some("ctrl-secret-42")
    );
    assert_eq!(
      resolve_annotate_control_token_with_env(None, Some("  env-token  ")).as_deref(),
      Some("env-token")
    );
    assert_eq!(
      resolve_annotate_control_token_with_env(Some("  "), Some("env-token")),
      None
    );
    assert_eq!(resolve_annotate_control_token_with_env(None, Some("   ")), None);
    assert_eq!(resolve_annotate_control_token_with_env(None, None), None);
  }
}
