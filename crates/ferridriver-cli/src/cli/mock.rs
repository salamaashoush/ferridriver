//! `ferridriver mock` arguments — formal verification of mock suites and
//! recorded browser HAR traces via `ferrimock-verify`.

use std::path::PathBuf;

use clap::{Args, Subcommand};

/// Output format for `ferridriver mock check`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MockCheckOutputFormat {
  /// Human-readable text summary (default).
  #[default]
  Text,
  /// Pretty-printed `CheckReport` JSON.
  Json,
  /// SARIF 2.1.0 JSON for GitHub Code Scanning / IDE diagnostics.
  Sarif,
  /// `JUnit` XML for CI test dashboards.
  Junit,
}

#[derive(Args, Debug)]
pub(crate) struct MockArgs {
  #[command(subcommand)]
  pub command: MockCommand,
}

#[derive(Subcommand, Debug)]
pub(crate) enum MockCommand {
  /// Formally verify a mock file/directory (dead mocks, UNSAT matchers,
  /// contract soundness, state machines) and/or a recorded browser HAR trace
  /// (cross-origin secret/JWT leaks, `OpenAPI` drift, retry storms, AI/MCP SSE).
  #[command(after_help = "Examples:\n  \
    ferridriver mock check mocks/\n  \
    ferridriver mock check mocks/api.yaml --openapi openapi.yaml\n  \
    ferridriver mock check --trace session.har\n  \
    ferridriver mock check mocks/ --trace session.har --format sarif -o report.sarif")]
  Check(MockCheckArgs),
}

#[derive(Args, Debug)]
pub(crate) struct MockCheckArgs {
  /// Path to a ferrimock YAML/JSON file or directory of mocks. Optional when
  /// `--trace` is supplied for standalone HAR trace verification.
  #[arg(value_name = "MOCK_PATH")]
  pub path: Option<PathBuf>,

  /// Recorded browser HAR 1.2/1.3 trace to verify (`V060..V064`: `OpenAPI`
  /// contracts, machine trajectories, cross-origin secret/JWT leaks, retry
  /// storms, AI/MCP SSE streams).
  #[arg(long, value_name = "HAR_PATH", help_heading = "Verification")]
  pub trace: Option<PathBuf>,

  /// `OpenAPI` 3.0/3.1 YAML or JSON specification(s) to check mocks and/or traces against.
  #[arg(long = "openapi", value_name = "SPEC_PATH", help_heading = "Specifications")]
  pub openapi: Vec<PathBuf>,

  /// MCP manifest JSON/YAML file(s) to check tool/resource/prompt contracts against.
  #[arg(long = "mcp-manifest", value_name = "MANIFEST_PATH", help_heading = "Specifications")]
  pub mcp_manifests: Vec<PathBuf>,

  /// `GraphQL` SDL schema file(s) to check root field completeness against.
  #[arg(long = "graphql", value_name = "SDL_PATH", help_heading = "Specifications")]
  pub graphql: Vec<PathBuf>,

  /// Treat warnings as non-blocking (exit non-zero only on error-level violations).
  #[arg(long, help_heading = "Policy")]
  pub lenient: bool,

  /// Accept (suppress) specific rule names or finding codes (e.g. `V002`).
  #[arg(long = "accept", value_name = "RULE_OR_CODE", help_heading = "Policy")]
  pub accept: Vec<String>,

  /// Output format (`text`, `json`, `sarif`, or `junit`). Uses `String` to
  /// stay type-compatible with the root CLI's global `--format` flag.
  #[arg(
    id = "format",
    long = "format",
    value_parser = ["text", "json", "sarif", "junit"],
    default_value = "text",
    help_heading = "Output"
  )]
  pub format: String,

  /// Write report output to a file instead of stdout.
  #[arg(long = "out", short = 'o', value_name = "PATH", help_heading = "Output")]
  pub out: Option<PathBuf>,
}

impl MockCheckArgs {
  #[must_use]
  pub(crate) fn output_format(&self) -> MockCheckOutputFormat {
    if self.format.eq_ignore_ascii_case("json") {
      MockCheckOutputFormat::Json
    } else if self.format.eq_ignore_ascii_case("sarif") {
      MockCheckOutputFormat::Sarif
    } else if self.format.eq_ignore_ascii_case("junit") {
      MockCheckOutputFormat::Junit
    } else {
      MockCheckOutputFormat::Text
    }
  }
}
