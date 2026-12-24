//! `ferridriver init` — make a directory into a ferridriver project.
//!
//! There was no path from "the binary is installed" to "a suite runs": the
//! config schema, the spec shape and the type declarations were each
//! documented somewhere else, and nothing put them on disk. This writes the
//! smallest set of files that makes `ferridriver test` work, refuses to
//! clobber anything without `--force`, and ends by saying what to run.

use std::path::{Path, PathBuf};

use crate::cli;
use crate::commands::ext::types;
use crate::ui;

/// What happened to one scaffolded file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wrote {
  Created,
  Skipped,
  Replaced,
}

impl Wrote {
  fn label(self) -> String {
    match self {
      Self::Created => ui::success("created"),
      Self::Replaced => ui::success("replaced"),
      Self::Skipped => ui::dim("exists"),
    }
  }
}

pub(crate) fn run(args: &cli::InitArgs) -> anyhow::Result<()> {
  let root = args.dir.clone().unwrap_or_else(|| PathBuf::from("."));
  let (done, rust_mode) = scaffold(&root, args)?;

  if ui::json() {
    let payload: Vec<serde_json::Value> = done
      .iter()
      .map(|(path, what)| {
        serde_json::json!({
          "path": path.display().to_string(),
          "status": match what { Wrote::Created => "created", Wrote::Replaced => "replaced", Wrote::Skipped => "skipped" },
        })
      })
      .collect();
    return ui::print_json(&payload);
  }

  ui::section("Scaffolded");
  let mut table = ui::Table::new(&["", "FILE"]).flex(1);
  for (path, what) in &done {
    table.row([what.label(), ui::path(&ui::short_path(path, 80))]);
  }
  table.print(ui::width());

  let skipped = done.iter().filter(|(_, w)| matches!(w, Wrote::Skipped)).count();
  if skipped > 0 {
    ui::say(&format!(
      "\n{}",
      ui::warning(&format!(
        "{skipped} file(s) already existed and were left alone — pass --force to replace them"
      ))
    ));
  }

  if rust_mode {
    ui::section("Cargo.toml");
    ui::say(&format!(
      "  Add to {}:\n\n{}\n",
      ui::path("Cargo.toml"),
      ui::code(&cargo_toml_snippet())
    ));
    ui::next_steps(&[
      ("install a browser", "ferridriver install chromium".to_string()),
      ("run with cargo", "cargo test --test e2e".to_string()),
      ("run with ferridriver", "ferridriver rust-test --test e2e".to_string()),
      ("check the setup", "ferridriver doctor".to_string()),
    ]);
  } else {
    ui::next_steps(&[
      ("install a browser", "ferridriver install chromium".to_string()),
      ("run the example", "ferridriver test".to_string()),
      if args.bdd {
        ("run the feature", "ferridriver bdd".to_string())
      } else {
        ("check the setup", "ferridriver doctor".to_string())
      },
    ]);
  }
  Ok(())
}

/// Whether `init` should scaffold a Rust `ferridriver-test` project rather
/// than TypeScript specs.
fn is_rust_mode(args: &cli::InitArgs, root: &Path) -> bool {
  if args.rust {
    true
  } else if args.ts || args.bdd {
    false
  } else {
    root.join("Cargo.toml").is_file()
  }
}

/// Write the scaffold files into `root` and report `(files, rust_mode)`.
fn scaffold(root: &Path, args: &cli::InitArgs) -> anyhow::Result<(Vec<(PathBuf, Wrote)>, bool)> {
  std::fs::create_dir_all(root).map_err(|e| anyhow::anyhow!("create {}: {e}", root.display()))?;

  let rust_mode = is_rust_mode(args, root);
  let mut done: Vec<(PathBuf, Wrote)> = Vec::new();
  let config_name = format!("ferridriver.{}", args.config_format);

  if rust_mode {
    done.push(write(
      &root.join(&config_name),
      &rust_config_document(&args.config_format),
      args.force,
    )?);
    done.push(write(&root.join("tests/e2e.rs"), EXAMPLE_RUST_TEST, args.force)?);
    if let Some(targets) = args.agents.as_deref() {
      done.extend(crate::commands::init_agents::scaffold_agents(
        root, targets, args.force,
      )?);
    }
    return Ok((done, true));
  }

  done.push(write(
    &root.join(&config_name),
    &config_document(&args.config_format, args.bdd),
    args.force,
  )?);
  done.push(write(&root.join("tests/example.spec.ts"), EXAMPLE_SPEC, args.force)?);
  done.push(write(&root.join("tests/tsconfig.json"), TSCONFIG, args.force)?);
  if args.bdd {
    done.push(write(
      &root.join("tests/features/example.feature"),
      EXAMPLE_FEATURE,
      args.force,
    )?);
    done.push(write(&root.join("tests/steps/example.ts"), EXAMPLE_STEPS, args.force)?);
  }

  // The declarations an editor resolves `@ferridriver/test` through. Written
  // into `node_modules` because that is where TypeScript already looks, so no
  // `paths` mapping and no npm install are involved.
  let types_root = root.join("node_modules");
  let written = types::materialize(&types_root).map_err(|e| anyhow::anyhow!("write type declarations: {e}"))?;
  for (_, path) in &written {
    done.push((path.clone(), Wrote::Created));
  }

  if let Some(targets) = args.agents.as_deref() {
    done.extend(crate::commands::init_agents::scaffold_agents(
      root, targets, args.force,
    )?);
  }

  Ok((done, false))
}

fn cargo_toml_snippet() -> String {
  let version = crate::build_info::RELEASE_VERSION;
  format!(
    "  [dev-dependencies]\n  \
     ferridriver-test = \"{version}\"\n\n  \
     [[test]]\n  \
     name = \"e2e\"\n  \
     harness = false"
  )
}

/// Write one file, creating its parent, and report which of the three things
/// happened. Existing content is never destroyed without `--force`.
fn write(path: &Path, contents: &str, force: bool) -> anyhow::Result<(PathBuf, Wrote)> {
  let existed = path.exists();
  if existed && !force {
    return Ok((path.to_path_buf(), Wrote::Skipped));
  }
  // `--force` is the intent to replace, but overwriting someone's config is
  // not undoable — so where there is a person at the terminal, they get to
  // say no to each file. With no terminal `--force` stands on its own.
  if existed && !ui::prompt::confirm(&format!("replace {}?", ui::path(&ui::short_path(path, 60))), false)? {
    return Ok((path.to_path_buf(), Wrote::Skipped));
  }
  if let Some(parent) = path.parent() {
    std::fs::create_dir_all(parent).map_err(|e| anyhow::anyhow!("create {}: {e}", parent.display()))?;
  }
  std::fs::write(path, contents).map_err(|e| anyhow::anyhow!("write {}: {e}", path.display()))?;
  Ok((
    path.to_path_buf(),
    if existed { Wrote::Replaced } else { Wrote::Created },
  ))
}

/// The starting config, in whichever of the three supported syntaxes was
/// asked for. Keys are camelCase on the wire in all of them.
fn config_document(format: &str, bdd: bool) -> String {
  let steps = if bdd { r#""tests/steps/**/*.ts""# } else { "" };
  match format {
    "yaml" => format!(
      "test:\n  \
       testMatch:\n    - 'tests/**/*.spec.ts'\n    - 'tests/**/*.test.ts'\n  fullyParallel: true\n  \
       {}\
       browser:\n    headless: true\n\n\
       mcp:\n  \
       browser:\n    backend: cdp\n",
      if bdd {
        "features:\n    - 'tests/features/**/*.feature'\n  steps:\n    - 'tests/steps/**/*.ts'\n  "
      } else {
        ""
      }
    ),
    "json" => format!(
      "{{\n  \"test\": {{\n    \"testMatch\": [\"tests/**/*.spec.ts\", \"tests/**/*.test.ts\"],\n    \
       \"fullyParallel\": true,\n{}    \
       \"browser\": {{ \"headless\": true }}\n  }},\n  \
       \"mcp\": {{ \"browser\": {{ \"backend\": \"cdp\" }} }}\n}}\n",
      if bdd {
        "    \"features\": [\"tests/features/**/*.feature\"],\n    \"steps\": [\"tests/steps/**/*.ts\"],\n"
      } else {
        ""
      }
    ),
    _ => format!(
      "# What `ferridriver test` and `ferridriver bdd` run.\n\
       # Every key is camelCase; `ferridriver config` shows what a run resolves to.\n\
       [test]\n\
       testMatch = [\"tests/**/*.spec.ts\", \"tests/**/*.test.ts\"]\n\
       fullyParallel = true\n{}\n\
       [test.browser]\n\
       headless = true\n\n\
       # What `ferridriver mcp` serves to a coding agent.\n\
       [mcp.browser]\n\
       backend = \"cdp\"\n",
      if bdd {
        format!("features = [\"tests/features/**/*.feature\"]\nsteps = [{steps}]\n")
      } else {
        String::new()
      }
    ),
  }
}

const EXAMPLE_SPEC: &str = r"import { test, expect } from '@ferridriver/test'

test('the page has a title', async ({ page }) => {
  await page.goto('https://example.com')
  await expect(page).toHaveTitle(/Example/)
})

test('the heading is there', async ({ page }) => {
  await page.goto('https://example.com')
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('Example Domain')
})
";

const TSCONFIG: &str = r#"{
  "compilerOptions": {
    "target": "ES2022",
    "module": "ESNext",
    "moduleResolution": "bundler",
    "strict": true,
    "noEmit": true,
    "types": [],
    "lib": ["ES2022", "DOM"]
  },
  "include": ["**/*.ts"]
}
"#;

const EXAMPLE_FEATURE: &str = r#"Feature: Example

  Scenario: the page has a title
    Given I open "https://example.com"
    Then the title contains "Example"
"#;

const EXAMPLE_STEPS: &str = r"import { expect } from '@ferridriver/test'
import { createBdd } from 'playwright-bdd'

const { Given, Then } = createBdd()

Given('I open {string}', async ({ page }, url: string) => {
  await page.goto(url)
})

Then('the title contains {string}', async ({ page }, fragment: string) => {
  await expect(page).toHaveTitle(new RegExp(fragment))
})
";
/// The starting config for a Rust `ferridriver-test` project: no TypeScript
/// `testMatch` globs.
fn rust_config_document(format: &str) -> String {
  match format {
    "yaml" => "\
test:
  timeout: 30000
  fullyParallel: true
  browser:
    headless: true

mcp:
  browser:
    backend: cdp
"
    .to_string(),
    "json" => "\
{
  \"test\": {
    \"timeout\": 30000,
    \"fullyParallel\": true,
    \"browser\": { \"headless\": true }
  },
  \"mcp\": { \"browser\": { \"backend\": \"cdp\" } }
}
"
    .to_string(),
    _ => "\
# Configuration for `ferridriver rust-test` and `ferridriver-test` harnesses.
# Every key is camelCase; `ferridriver config` shows what a run resolves to.
[test]
timeout = 30000
fullyParallel = true

[test.browser]
headless = true

# What `ferridriver mcp` serves to a coding agent.
[mcp.browser]
backend = \"cdp\"
"
    .to_string(),
  }
}

const EXAMPLE_RUST_TEST: &str = r#"use ferridriver_test::prelude::*;

ferridriver_test::main!();

#[ferritest]
async fn homepage_loads(page: &Page) -> ferridriver_test::Result<()> {
  page.set_content("<h1>Welcome to ferridriver</h1><button>Click me</button>").await?;
  expect(page.get_by_role("heading")).to_have_text("Welcome to ferridriver").await?;
  expect(page.get_by_role("button")).to_be_visible().await?;
  Ok(())
}
"#;

#[cfg(test)]
mod tests {
  use clap::Parser as _;

  use super::*;

  fn default_init_args() -> cli::InitArgs {
    cli::InitArgs {
      dir: None,
      config_format: "toml".to_string(),
      rust: false,
      ts: false,
      bdd: false,
      agents: None,
      force: false,
    }
  }

  #[test]
  fn init_rust_flag_scaffolds_rust_files_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut args = default_init_args();
    args.rust = true;

    let (done, rust_mode) = scaffold(dir.path(), &args).expect("scaffold");
    assert!(rust_mode);
    assert_eq!(done.len(), 2);

    let config = std::fs::read_to_string(dir.path().join("ferridriver.toml")).expect("config");
    assert!(
      !config.contains("testMatch"),
      "Rust config must not emit JS testMatch:\n{config}"
    );
    assert!(config.contains("[test.browser]"));

    let test_file = std::fs::read_to_string(dir.path().join("tests/e2e.rs")).expect("tests/e2e.rs");
    assert!(test_file.contains("use ferridriver_test::prelude::*;"));
    assert!(test_file.contains("ferridriver_test::main!();"));
    assert!(test_file.contains("#[ferritest]"));
    assert!(test_file.contains("async fn homepage_loads(page: &Page) -> ferridriver_test::Result<()>"));

    assert!(!dir.path().join("tests/example.spec.ts").exists());
    assert!(!dir.path().join("tests/tsconfig.json").exists());
    assert!(!dir.path().join("node_modules").exists());
  }

  #[test]
  fn init_auto_detects_cargo_toml_as_rust_mode() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"demo\"\n").expect("write Cargo.toml");

    let args = default_init_args();
    let (done, rust_mode) = scaffold(dir.path(), &args).expect("scaffold");
    assert!(rust_mode);
    assert_eq!(done.len(), 2);
    assert!(dir.path().join("ferridriver.toml").is_file());
    assert!(dir.path().join("tests/e2e.rs").is_file());
    assert!(!dir.path().join("tests/tsconfig.json").exists());
    assert!(!dir.path().join("node_modules").exists());
  }

  #[test]
  fn init_ts_and_bdd_override_cargo_toml_auto_detection() {
    let ts_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(ts_dir.path().join("Cargo.toml"), "[package]\nname = \"demo\"\n").expect("Cargo.toml");
    let mut ts_args = default_init_args();
    ts_args.ts = true;

    let (_, rust_mode) = scaffold(ts_dir.path(), &ts_args).expect("ts scaffold");
    assert!(!rust_mode);
    assert!(ts_dir.path().join("tests/example.spec.ts").is_file());
    assert!(ts_dir.path().join("tests/tsconfig.json").is_file());
    assert!(!ts_dir.path().join("tests/e2e.rs").exists());

    let bdd_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(bdd_dir.path().join("Cargo.toml"), "[package]\nname = \"demo\"\n").expect("Cargo.toml");
    let mut bdd_args = default_init_args();
    bdd_args.bdd = true;

    let (_, rust_mode) = scaffold(bdd_dir.path(), &bdd_args).expect("bdd scaffold");
    assert!(!rust_mode);
    assert!(bdd_dir.path().join("tests/features/example.feature").is_file());
    assert!(bdd_dir.path().join("tests/steps/example.ts").is_file());
    assert!(!bdd_dir.path().join("tests/e2e.rs").exists());
  }

  #[test]
  fn init_without_cargo_toml_keeps_typescript_behavior() {
    let dir = tempfile::tempdir().expect("tempdir");
    let args = default_init_args();

    let (_, rust_mode) = scaffold(dir.path(), &args).expect("scaffold");
    assert!(!rust_mode);
    let config = std::fs::read_to_string(dir.path().join("ferridriver.toml")).expect("config");
    assert!(config.contains("tests/**/*.spec.ts"));
    assert!(dir.path().join("tests/example.spec.ts").is_file());
    assert!(dir.path().join("tests/tsconfig.json").is_file());
    assert!(dir.path().join("node_modules").is_dir());
    assert!(!dir.path().join("tests/e2e.rs").exists());
  }

  #[test]
  fn rust_config_documents_parse_in_all_formats() {
    for ext in ["toml", "yaml", "json"] {
      let dir = tempfile::tempdir().expect("tempdir");
      let path = dir.path().join(format!("ferridriver.{ext}"));
      let doc = rust_config_document(ext);
      assert!(!doc.contains("testMatch"), "{ext} must not contain JS testMatch");
      std::fs::write(&path, &doc).expect("write config");
      ferridriver_config::FerridriverConfig::load_from(&path)
        .unwrap_or_else(|e| panic!("rust {ext} config should parse: {e}"));
    }
  }

  #[test]
  fn init_cli_flags_reject_rust_with_bdd_or_ts() {
    assert!(cli::Cli::try_parse_from(["ferridriver", "init", "--rust"]).is_ok());
    assert!(cli::Cli::try_parse_from(["ferridriver", "init", "--ts"]).is_ok());
    assert!(cli::Cli::try_parse_from(["ferridriver", "init", "--js"]).is_ok());
    assert!(cli::Cli::try_parse_from(["ferridriver", "init", "--rust", "--bdd"]).is_err());
    assert!(cli::Cli::try_parse_from(["ferridriver", "init", "--rust", "--ts"]).is_err());
    assert!(cli::Cli::try_parse_from(["ferridriver", "init", "--rust", "--js"]).is_err());
  }

  #[test]
  fn cargo_toml_snippet_mentions_harness_false_and_ferridriver_test() {
    let snippet = cargo_toml_snippet();
    assert!(snippet.contains("[dev-dependencies]"));
    assert!(snippet.contains("ferridriver-test"));
    assert!(snippet.contains("name = \"e2e\""));
    assert!(snippet.contains("harness = false"));
  }

  #[test]
  fn bdd_scaffold_uses_playwright_bdd_create_bdd() {
    assert!(EXAMPLE_STEPS.contains("from 'playwright-bdd'"));
    assert!(EXAMPLE_STEPS.contains("createBdd()"));
    assert!(EXAMPLE_STEPS.contains("import { expect } from '@ferridriver/test'"));
    assert!(!EXAMPLE_STEPS.contains("import { Given"));
  }
}
