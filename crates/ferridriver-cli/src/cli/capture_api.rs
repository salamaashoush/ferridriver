//! `ferridriver capture-api` arguments.

use std::path::PathBuf;

use clap::Args;

/// Output format for `ferridriver capture-api`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CaptureApiOutputFormat {
  /// Structured JSON `ApiManifest` (default).
  #[default]
  Json,
  /// Deterministic TypeScript Ferridriver `request` replay script.
  Ts,
}

#[derive(Args, Debug)]
pub(crate) struct CaptureApiArgs {
  /// Path to a recorded HAR 1.2 file (`.har` JSON or `.zip` HAR archive).
  #[arg(value_name = "HAR_PATH")]
  pub har_path: PathBuf,

  /// Primary first-party origin URL (e.g. `https://app.example.com`).
  /// Inferred from the HAR when omitted.
  #[arg(long, value_name = "URL", help_heading = "Filtering")]
  pub origin: Option<String>,

  /// Include third-party API hosts (analytics and telemetry remain filtered).
  #[arg(long, help_heading = "Filtering")]
  pub allow_third_party: bool,

  /// Output format (`json` or `ts`). Uses `String` to stay type-compatible
  /// with the root CLI's global `--format` argument override.
  #[arg(
    id = "format",
    long = "format",
    value_parser = ["json", "ts"],
    default_value = "json",
    help_heading = "Output"
  )]
  pub format: String,

  /// Write output to a file instead of stdout.
  #[arg(long = "out", short = 'o', value_name = "PATH", help_heading = "Output")]
  pub out: Option<PathBuf>,
}

impl CaptureApiArgs {
  #[must_use]
  pub(crate) fn output_format(&self) -> CaptureApiOutputFormat {
    if self.format.eq_ignore_ascii_case("ts") {
      CaptureApiOutputFormat::Ts
    } else {
      CaptureApiOutputFormat::Json
    }
  }
}
