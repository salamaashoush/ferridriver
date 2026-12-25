//! `ferridriver bdd` arguments.

use clap::Args;

use super::browser::BrowserArgs;
use super::runner::RunnerArgs;

// Independent bool flags from `clap` parse — grouping into enums adds
// no value; each flag has its own --foo.
#[expect(
  clippy::struct_excessive_bools,
  reason = "clap derives one independent `--flag` per bool; folding them into enums would change the command line"
)]
#[derive(Args)]
pub(crate) struct BddArgs {
  #[command(flatten)]
  pub config: super::ConfigSource,

  /// Feature file globs. Overrides `[bdd].features` from config.
  /// `path:line` runs only the scenario (or examples row) on that line.
  pub features: Vec<String>,

  /// Tag filter expression, e.g. `@smoke and not @wip`.
  #[arg(long, help_heading = "Selection")]
  pub tags: Option<String>,

  /// Only run scenarios whose full title matches this substring/regex.
  #[arg(long, short = 'g', visible_alias = "name", help_heading = "Selection")]
  pub grep: Option<String>,

  /// Skip scenarios whose full title matches this substring/regex.
  #[arg(long, short = 'G', help_heading = "Selection")]
  pub grep_invert: Option<String>,

  /// Only re-run the scenarios that failed in the previous run.
  #[arg(long, help_heading = "Selection")]
  pub last_failed: bool,

  /// Run every scenario without executing a step: each step is matched
  /// against the step definitions and reported, undefined and ambiguous
  /// ones as failures (undefined only pending with `--no-strict`). No
  /// browser launches and no web server starts.
  #[arg(long, help_heading = "Selection")]
  pub dry_run: bool,

  /// List the scenarios a run would execute, with any undefined or
  /// ambiguous steps, without running them. With `--format json`, one
  /// document with a record per scenario (see `ferridriver test --list`);
  /// step problems appear on the record and in `errors`, and fail the
  /// listing (undefined ones only under `--strict`, the default).
  #[arg(long, help_heading = "Selection")]
  pub list: bool,

  /// List all registered step definitions (built-in and custom) with their
  /// kind, expression, and source location without running scenarios.
  /// Supports `--format json`.
  #[arg(long, help_heading = "Selection")]
  pub list_steps: bool,

  /// Retry count for failing scenarios.
  #[arg(long, help_heading = "Run")]
  pub retries: Option<u32>,

  /// Per-scenario timeout in milliseconds.
  #[arg(long, help_heading = "Run")]
  pub timeout: Option<u64>,

  /// Stop after this many failures.
  #[arg(long, help_heading = "Run")]
  pub max_failures: Option<u32>,

  /// Run each scenario N times.
  #[arg(long, help_heading = "Run")]
  pub repeat_each: Option<u32>,

  /// Fail the run when `@only` is present (CI guard).
  #[arg(long, help_heading = "Run")]
  pub forbid_only: bool,

  /// Schedule scenarios in a random order; pass a seed to reproduce a
  /// previous order.
  #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "SEED", help_heading = "Run")]
  pub shuffle: Option<String>,

  /// Treat undefined or pending steps as failures (default).
  #[arg(long, overrides_with = "no_strict", help_heading = "Gherkin")]
  pub strict: bool,

  /// Report undefined or pending steps without failing the run.
  #[arg(long = "no-strict", overrides_with = "strict", help_heading = "Gherkin")]
  pub no_strict: bool,

  /// What one step may take, in milliseconds; its scenario keeps the test
  /// timeout.
  #[arg(long, help_heading = "Gherkin")]
  pub step_timeout: Option<u64>,

  /// Scenario execution order: `defined`, `reverse`, `random`, or `random:<seed>`.
  #[arg(long, help_heading = "Gherkin")]
  pub order: Option<String>,

  /// Gherkin keyword language (e.g. `en`, `de`, `fr`).
  #[arg(long, help_heading = "Gherkin")]
  pub language: Option<String>,

  /// JavaScript step-definition file globs, e.g.
  /// `--steps 'steps/**/*.js'`. May be repeated. Overrides
  /// `[test].steps` from config. Defaults to `steps/**/*.js` and
  /// `step_definitions/**/*.js` when omitted.
  #[arg(long, help_heading = "Gherkin")]
  pub steps: Vec<String>,

  /// Cucumber world parameters as a JSON object, exposed to every
  /// scenario as `this.parameters`. Overrides `[test].worldParameters`.
  #[arg(long, help_heading = "Gherkin")]
  pub world_parameters: Option<String>,

  #[command(flatten)]
  pub runner: RunnerArgs,

  #[command(flatten)]
  pub browser: BrowserArgs,
}

impl BddArgs {
  /// `--strict` / `--no-strict`, or `None` when neither was passed and the
  /// config decides.
  #[must_use]
  pub(crate) fn strict(&self) -> Option<bool> {
    match (self.strict, self.no_strict) {
      (true, _) => Some(true),
      (_, true) => Some(false),
      _ => None,
    }
  }
}

#[cfg(test)]
mod tests {
  use clap::Parser;

  use super::BddArgs;

  #[derive(Parser)]
  struct Wrapper {
    #[command(flatten)]
    bdd: BddArgs,
  }

  #[test]
  fn parses_list_steps_and_runner_selection_flags() {
    let parsed = Wrapper::try_parse_from([
      "bdd",
      "--list-steps",
      "--name",
      "checkout",
      "-G",
      "flaky",
      "--retries",
      "2",
      "--timeout",
      "15000",
      "--max-failures",
      "3",
      "--repeat-each",
      "2",
      "--forbid-only",
      "--last-failed",
      "--shuffle",
      "99",
    ])
    .expect("bdd flags parse");

    assert!(parsed.bdd.list_steps);
    assert_eq!(parsed.bdd.grep.as_deref(), Some("checkout"));
    assert_eq!(parsed.bdd.grep_invert.as_deref(), Some("flaky"));
    assert_eq!(parsed.bdd.retries, Some(2));
    assert_eq!(parsed.bdd.timeout, Some(15000));
    assert_eq!(parsed.bdd.max_failures, Some(3));
    assert_eq!(parsed.bdd.repeat_each, Some(2));
    assert!(parsed.bdd.forbid_only);
    assert!(parsed.bdd.last_failed);
    assert_eq!(parsed.bdd.shuffle.as_deref(), Some("99"));
  }
}
