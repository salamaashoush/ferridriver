//! `--changed`: the checks that what git says has changed can break, for use
//! between edits. The whole gate stays what a commit needs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// The backends of the library, and the e2e projects each one runs.
const BACKENDS: [(&str, &[&str]); 4] = [
  ("cdp", &["chromium", "chromium-ws"]),
  ("juggler", &["firefox"]),
  ("bidi", &["firefox-bidi"]),
  ("webkit", &["webkit"]),
];

/// The crates whose own behaviour the integration suite is about.
const INTEGRATION: [&str; 4] = [
  "ferridriver-cli",
  "ferridriver-mcp",
  "ferridriver-session",
  "ferridriver-config",
];

/// All of the integration suite, as a file of it that changed.
pub(crate) const INTEGRATION_SUITE: &str = "tests/integration/";

/// The checks to run, narrowed to what changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Selection {
  /// Checks by name, as `--only` takes them.
  pub(crate) checks: BTreeSet<String>,
  /// The directories of the packages whose Rust tests run.
  pub(crate) packages: BTreeSet<String>,
  /// The projects the whole e2e suite runs on.
  pub(crate) projects: BTreeSet<String>,
  /// The e2e specs that changed, which run on every project.
  pub(crate) e2e: BTreeSet<String>,
  pub(crate) integration: BTreeSet<String>,
  pub(crate) napi: BTreeSet<String>,
}

/// Directory of each workspace package, and the directories of those that
/// depend on it.
pub(crate) type Dependents = BTreeMap<String, BTreeSet<String>>;

fn git(root: &Path, args: &[&str]) -> Result<Vec<String>> {
  let output = Command::new("git").current_dir(root).args(args).output()?;
  if !output.status.success() {
    bail!(
      "git {}: {}",
      args.join(" "),
      String::from_utf8_lossy(&output.stderr).trim()
    );
  }
  let told = String::from_utf8_lossy(&output.stdout);
  Ok(told.lines().map(str::to_owned).collect())
}

/// The files that differ from `since`, committed or not, and the new ones.
pub(crate) fn files(root: &Path, since: &str) -> Result<Vec<String>> {
  let mut files = git(root, &["diff", "--name-only", since, "--"])?;
  files.extend(git(root, &["ls-files", "--others", "--exclude-standard"])?);
  Ok(files)
}

pub(crate) fn dependents(root: &Path) -> Result<Dependents> {
  let output = Command::new("cargo")
    .current_dir(root)
    .args(["metadata", "--locked", "--no-deps", "--format-version=1"])
    .output()?;
  if !output.status.success() {
    bail!("cargo metadata: {}", String::from_utf8_lossy(&output.stderr).trim());
  }
  let told: serde_json::Value = serde_json::from_slice(&output.stdout)?;
  let packages = told["packages"]
    .as_array()
    .context("cargo metadata lists no packages")?;
  let mut directories = BTreeMap::new();
  for package in packages {
    let manifest = package["manifest_path"].as_str().context("a package has no manifest")?;
    let directory = Path::new(manifest).parent().context("a manifest has no directory")?;
    let directory = directory
      .canonicalize()?
      .strip_prefix(root)?
      .to_string_lossy()
      .replace('\\', "/");
    directories.insert(package["name"].as_str().context("a package has no name")?, directory);
  }
  let mut dependents: Dependents = directories.values().map(|dir| (dir.clone(), BTreeSet::new())).collect();
  for package in packages {
    let Some(directory) = package["name"].as_str().and_then(|name| directories.get(name)) else {
      continue;
    };
    for dependency in package["dependencies"].as_array().into_iter().flatten() {
      let on = dependency["name"].as_str().and_then(|name| directories.get(name));
      if let Some(known) = on.and_then(|on| dependents.get_mut(on)) {
        known.insert(directory.clone());
      }
    }
  }
  Ok(dependents)
}

/// `package` and all that is built from it.
fn reached(package: &str, dependents: &Dependents) -> BTreeSet<String> {
  let mut reached = BTreeSet::new();
  let mut pending = vec![package.to_owned()];
  while let Some(next) = pending.pop() {
    if reached.insert(next.clone()) {
      pending.extend(dependents.get(&next).into_iter().flatten().cloned());
    }
  }
  reached
}

/// Whether no check of the gate reads `file`.
fn is_unchecked(file: &str) -> bool {
  let markdown = Path::new(file)
    .extension()
    .is_some_and(|extension| extension == "md" || extension == "mdx");
  // A file beside the crates belongs to none of them.
  let beside = file.strip_prefix("crates/").is_some_and(|rest| !rest.contains('/'));
  let elsewhere = ["site/", "docs/", ".github/", ".githooks/"];
  markdown || beside || file == "justfile" || elsewhere.iter().any(|dir| file.starts_with(dir))
}

/// What `files` can break, or `None` where one of them can break anything.
pub(crate) fn select(files: &[String], dependents: &Dependents) -> Option<Selection> {
  let mut selection = Selection::default();
  for file in files.iter().filter(|file| !is_unchecked(file)) {
    let name = file.rsplit('/').next().unwrap_or(file);
    let spec = name.contains(".test.");
    if file.starts_with("tests/e2e/") {
      selection.checks.insert("types".into());
      if spec {
        selection.e2e.insert(file.clone());
      } else {
        selection.checks.insert("e2e".into());
        selection.projects.extend(crate::GATED_PROJECTS.map(String::from));
      }
    } else if file.starts_with(INTEGRATION_SUITE) {
      selection.checks.insert("integration".into());
      selection
        .integration
        .insert(if spec { file.clone() } else { INTEGRATION_SUITE.into() });
    } else if file.starts_with("tests/features/") {
      selection.checks.insert("bdd".into());
    } else if file.starts_with("tests/acceptance/") {
      selection
        .checks
        .extend(["acceptance", "acceptance-bdd"].map(String::from));
    } else if file.starts_with("crates/ferridriver-node/test/") {
      if spec {
        selection.napi.insert(name.to_owned());
      } else {
        selection.checks.insert("napi".into());
      }
    } else {
      // The longest directory that holds it: one package may lie in another.
      let package = dependents
        .keys()
        .filter(|directory| {
          file
            .strip_prefix(directory.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
        })
        .max_by_key(|directory| directory.len())?;
      select_package(package, file, dependents, &mut selection);
    }
  }
  Some(selection)
}

fn select_package(package: &str, file: &str, dependents: &Dependents, selection: &mut Selection) {
  selection.checks.insert("rust-build".into());
  if file
    .strip_prefix(package)
    .is_some_and(|rest| rest.starts_with("/tests/"))
  {
    selection.packages.insert(package.to_owned());
    return;
  }
  let reached = reached(package, dependents);
  if reached.contains("crates/ferridriver-cli") {
    let backend = file
      .strip_prefix("crates/ferridriver/src/backend/")
      .and_then(|rest| rest.split('/').next())
      .map(|backend| backend.trim_end_matches(".rs"));
    let projects = BACKENDS
      .iter()
      .find(|(name, _)| Some(*name) == backend)
      .map_or(&["chromium"][..], |(_, projects)| projects);
    selection.checks.insert("e2e".into());
    selection.projects.extend(projects.iter().map(ToString::to_string));
  }
  if INTEGRATION.iter().any(|name| package.ends_with(&format!("/{name}"))) {
    selection.checks.insert("integration".into());
    selection.integration.insert(INTEGRATION_SUITE.into());
  }
  if package.contains("ferridriver-bdd") {
    selection.checks.insert("bdd".into());
  }
  if package == "crates/ferridriver-node" {
    selection.checks.insert("napi".into());
  }
  selection.packages.extend(reached);
}

#[cfg(test)]
mod tests {
  use super::*;

  fn workspace() -> Dependents {
    let of = |names: &[&str]| names.iter().map(ToString::to_string).collect::<BTreeSet<_>>();
    BTreeMap::from([
      (
        "crates/ferridriver".into(),
        of(&["crates/ferridriver-cli", "crates/ferridriver-node"]),
      ),
      ("crates/ferridriver-cli".into(), of(&[])),
      ("crates/ferridriver-node".into(), of(&[])),
      ("crates/ferridriver-heap".into(), of(&["crates/ferridriver-mcp"])),
      ("crates/ferridriver-mcp".into(), of(&["crates/ferridriver-cli"])),
      ("crates/ferridriver-gate".into(), of(&[])),
    ])
  }

  fn changed(files: &[&str]) -> Option<Selection> {
    select(&files.iter().map(ToString::to_string).collect::<Vec<_>>(), &workspace())
  }

  fn names(set: &BTreeSet<String>) -> Vec<&str> {
    set.iter().map(String::as_str).collect()
  }

  #[test]
  fn a_package_brings_the_tests_of_all_that_is_built_from_it() {
    let selection = changed(&["crates/ferridriver-heap/src/lib.rs"]).unwrap();
    assert_eq!(
      names(&selection.packages),
      [
        "crates/ferridriver-cli",
        "crates/ferridriver-heap",
        "crates/ferridriver-mcp"
      ]
    );
    assert_eq!(names(&selection.checks), ["e2e", "rust-build"]);
    assert_eq!(names(&selection.projects), ["chromium"]);
  }

  #[test]
  fn a_backend_runs_on_its_own_browser() {
    let selection = changed(&["crates/ferridriver/src/backend/juggler/input.rs"]).unwrap();
    assert_eq!(names(&selection.projects), ["firefox"]);
    let shared = changed(&["crates/ferridriver/src/backend/any_page.rs"]).unwrap();
    assert_eq!(names(&shared.projects), ["chromium"]);
  }

  #[test]
  fn a_package_that_no_binary_holds_starts_no_browser() {
    let selection = changed(&["crates/ferridriver-gate/src/main.rs"]).unwrap();
    assert_eq!(names(&selection.checks), ["rust-build"]);
  }

  #[test]
  fn a_spec_runs_alone_and_a_helper_runs_its_suite() {
    let spec = changed(&["tests/e2e/click.test.ts", "crates/ferridriver-node/test/page.test.ts"]).unwrap();
    assert_eq!(names(&spec.e2e), ["tests/e2e/click.test.ts"]);
    assert_eq!(names(&spec.napi), ["page.test.ts"]);
    assert_eq!(names(&spec.checks), ["types"]);
    let helper = changed(&["tests/e2e/helpers/png.ts"]).unwrap();
    assert_eq!(names(&helper.checks), ["e2e", "types"]);
    assert_eq!(helper.projects.len(), crate::GATED_PROJECTS.len());
  }

  #[test]
  fn what_is_not_checked_runs_nothing_and_an_unknown_file_runs_everything() {
    assert_eq!(
      changed(&["README.md", "site/docs/index.mdx", "justfile", "crates/stray"]),
      Some(Selection::default())
    );
    assert_eq!(changed(&["Cargo.lock", "tests/e2e/click.test.ts"]), None);
  }
}
