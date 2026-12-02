//! `ferridriver bdd` — the Gherkin suite runner.

use ferridriver_config::FerridriverConfig;

use crate::cli;
use crate::commands::{script_setup, suite};
use crate::ui;

pub(crate) async fn run(config: FerridriverConfig, args: cli::BddArgs) -> anyhow::Result<()> {
  let caps = suite::caps(&config);
  ferridriver_bdd::js::set_bdd_script_caps(caps.clone());
  ferridriver_bdd::js::set_bdd_sidecars(script_setup::sidecar_specs(&config));

  let strict = args.strict();
  let list_steps = args.list_steps;
  let (features, locations) = suite::split_locations(args.features);
  let shuffle = args.shuffle.map(|seed| {
    if seed.is_empty() {
      (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos())
        % 1_000_000_000)
        .to_string()
    } else {
      seed
    }
  });
  let mut overrides = ferridriver_test::config::CliOverrides {
    locations,
    grep: args.grep,
    grep_invert: args.grep_invert,
    last_failed: args.last_failed,
    retries: args.retries,
    timeout: args.timeout,
    max_failures: args.max_failures,
    repeat_each: args.repeat_each,
    forbid_only: args.forbid_only,
    shuffle,
    list_only: args.list,
    bdd_tags: args.tags,
    bdd_dry_run: args.dry_run,
    fail_fast: args.runner.fail_fast,
    bdd_fail_fast: args.runner.fail_fast,
    bdd_strict: strict,
    bdd_step_timeout: args.step_timeout,
    bdd_order: args.order,
    bdd_language: args.language,
    bdd_steps: args.steps,
    world_parameters: args.world_parameters,
    ..Default::default()
  };
  suite::apply_shared(&mut overrides, &args.runner, &args.browser)?;

  let mut test_config = Box::pin(suite::resolve(config, &caps, args.runner.debug, &mut overrides)).await?;
  // CLI-supplied feature globs override the [test].features list when provided.
  if !features.is_empty() {
    test_config.features = features;
  }

  if list_steps {
    let steps = match ferridriver_bdd::collect_listed_steps(&test_config, &overrides).await {
      Ok(steps) => steps,
      Err(ferridriver_bdd::PlanError::Usage(msg)) => return Err(crate::error::usage(msg)),
      Err(ferridriver_bdd::PlanError::Suite(msg)) => anyhow::bail!("{msg}"),
    };
    if ui::json() {
      return ui::print_json(&steps);
    }
    let mut table = ui::Table::new(&["KIND", "EXPRESSION", "SOURCE"]).flex(1);
    for step in &steps {
      let source = if step.line > 0 {
        format!("{}:{}", step.file, step.line)
      } else {
        step.file.clone()
      };
      table.row([step.kind.clone(), step.expression.clone(), ui::dim(&source)]);
    }
    table.print(ui::width());
    return Ok(());
  }

  let exit_code = Box::pin(ferridriver_bdd::run_bdd_with(test_config, overrides)).await;
  crate::error::reported_status(exit_code)
}
