//! One module per command, and the dispatch that picks between them.
//!
//! `main` parses and resolves; everything a command actually does lives here,
//! so adding a command means adding a file and one arm rather than growing a
//! single function past the point anyone can read it.

pub(crate) mod annotate;
pub(crate) mod app_window;
pub(crate) mod audit;
pub(crate) mod bdd;
pub(crate) mod bootstrap;
pub(crate) mod browser;
pub(crate) mod capture_api;
pub(crate) mod codegen;
pub(crate) mod completions;
pub(crate) mod config;
pub(crate) mod ext;
pub(crate) mod init;
pub(crate) mod init_agents;
pub(crate) mod install;
pub(crate) mod instance;
pub(crate) mod lifetime;
pub(crate) mod mcp;
pub(crate) mod merge;
pub(crate) mod run;
pub(crate) mod rust_test;
pub(crate) mod script_setup;
pub(crate) mod session;
pub(crate) mod show_report;
pub(crate) mod suite;
pub(crate) mod test;
pub(crate) mod trace;
pub(crate) mod upgrade;
pub(crate) mod worker;

use ferridriver_config::FerridriverConfig;

use crate::cli;

/// Run the command the arguments named.
///
/// Every arm is boxed rather than awaited inline: this frame is the union of
/// all of them, so inline futures would put every command's stack behind
/// whichever single one is running.
pub(crate) async fn dispatch(
  args: cli::Cli,
  config: FerridriverConfig,
  startup: &ferridriver_config::Startup,
  contributed: bootstrap::ContributedDefaults,
) -> anyhow::Result<()> {
  match args.command {
    cli::Command::Init(init_args) => init::run(&init_args),
    cli::Command::Mcp(mcp_args) => Box::pin(mcp::run(config, mcp_args)).await,
    cli::Command::Bdd(bdd_args) => Box::pin(bdd::run(config, bdd_args)).await,
    cli::Command::Test(test_args) => Box::pin(test::run(config, test_args)).await,
    cli::Command::RustTest(test_args) => {
      if test_args.ui {
        Box::pin(rust_test::ui::run(config, test_args)).await
      } else if test_args.watch {
        Box::pin(rust_test::run_watch(config, test_args)).await
      } else {
        rust_test::run(&test_args)
      }
    },
    cli::Command::Run(run_args) => Box::pin(run::run(config, run_args)).await,
    cli::Command::Install(install_args) => Box::pin(install::run(install_args)).await,
    cli::Command::Codegen(codegen_args) => Box::pin(codegen::run(codegen_args)).await,
    cli::Command::Annotate(annotate_args) => Box::pin(annotate::run(config, annotate_args)).await,
    cli::Command::Browser(browser_args) => Box::pin(browser::run(browser_args)).await,
    cli::Command::Session(session_args) => {
      // The detached host has to resolve the same layers this process did,
      // so `session open` hands its own `--config` / `--no-inherit` on.
      let source = session_args.config.clone();
      let origin = session::ConfigOrigin {
        explicit: source.path.as_deref(),
        inherit: source.inherit(),
      };
      Box::pin(session::run(config, origin, session_args)).await
    },
    cli::Command::Config(config_args) => config::run_config(startup, contributed, &config_args),
    cli::Command::Doctor(doctor_args) => Box::pin(config::doctor::run(startup, contributed, doctor_args)).await,
    cli::Command::Ext(ext_args) => Box::pin(ext::run(config, ext_args)).await,
    cli::Command::Trace(trace_args) => Box::pin(trace::run(&config, trace_args)).await,
    cli::Command::Audit(audit_args) => Box::pin(audit::run(config, audit_args)).await,
    cli::Command::MergeReports(merge_args) => Box::pin(merge::run(config, merge_args)).await,
    cli::Command::ShowReport(report_args) => Box::pin(show_report::run(&config, report_args)).await,
    cli::Command::Upgrade(upgrade_args) => Box::pin(upgrade::run(upgrade_args)).await,
    cli::Command::Completions(completions_args) => completions::run(&completions_args),
    cli::Command::Worker(worker_args) => Box::pin(worker::run(config, worker_args)).await,
    cli::Command::CaptureApi(capture_args) => capture_api::run(&capture_args),
  }
}
