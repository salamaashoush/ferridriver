//! Test discovery: inventory-based collection for Rust, glob-based file scanning.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::config::{FilePattern, RegExpPattern, TestConfig};
use crate::fixture::FixturePool;
use std::fmt;
use std::path::Path;

use crate::model::{
  EachHook, ExpectedStatus, HookFn, Hooks, SuiteHookFn, SuiteScope, TestAnnotation, TestCase, TestFailure, TestId,
  TestInfo, TestPlan, TestSuite,
};

// ── Inventory-based registration (populated by #[ferritest] macro) ──

/// What the `#[ferritest]` proc macro submits via `inventory::submit!`.
pub struct TestRegistration {
  pub file: &'static str,
  /// Where the test function is written; reporters print it and a
  /// file's tests run in this order.
  pub line: u32,
  pub column: u32,
  /// Row of a `#[ferritest_each]` expansion (0 for a plain test), which
  /// orders the rows of one function after each other.
  pub index: u32,
  /// The `module_path!()` of the test function.
  /// Used to derive the suite name from the Rust module structure.
  pub module_path: &'static str,
  pub name: &'static str,
  pub fixture_requests: &'static [&'static str],
  /// Builder fn pointer (const-storable in the inventory static) so
  /// annotations can carry owned strings (tags, skip reasons).
  pub annotations: fn() -> Vec<TestAnnotation>,
  pub timeout_ms: Option<u64>,
  pub retries: Option<u32>,
  /// Raw JSON string for fixture/context overrides (viewport, locale, etc.)
  pub use_options: Option<&'static str>,
  pub test_fn: RegisteredSuiteFn,
}

inventory::collect!(TestRegistration);

/// The future a registered test or hook body returns.
pub type RegisteredFuture = Pin<Box<dyn Future<Output = Result<(), TestFailure>> + Send>>;
/// A registered test body, or a `before_all` / `after_all` hook.
pub type RegisteredSuiteFn = fn(FixturePool) -> RegisteredFuture;
/// A registered `before_each` / `after_each` hook.
pub type RegisteredEachFn = fn(FixturePool, Arc<TestInfo>) -> RegisteredFuture;

/// Hook kind tag for inventory registration (no closures — just the discriminant).
#[derive(Debug, Clone, Copy)]
pub enum HookKindTag {
  BeforeAll,
  AfterAll,
  BeforeEach,
  AfterEach,
}

/// What `#[before_all]` / `#[after_all]` / `#[before_each]` / `#[after_each]` submit.
pub struct HookRegistration {
  pub module_path: &'static str,
  /// Hooks of one kind run in the order they are written.
  pub line: u32,
  /// For `before_all/after_all`: `fn(FixturePool) -> Future<Result<(), TestFailure>>`
  pub suite_hook_fn: Option<RegisteredSuiteFn>,
  /// For `before_each/after_each`: `fn(FixturePool, Arc<TestInfo>) -> Future<Result<(), TestFailure>>`
  pub each_hook_fn: Option<RegisteredEachFn>,
  pub kind: HookKindTag,
}

inventory::collect!(HookRegistration);

/// What the `#[fixture]` proc macro submits via `inventory::submit!`.
///
/// `build` is a plain fn pointer (const-storable in the inventory static)
/// that constructs the heap-allocated [`crate::fixture::FixtureDef`] at collection time.
pub struct FixtureRegistration {
  pub name: &'static str,
  pub module_path: &'static str,
  pub build: fn() -> crate::fixture::FixtureDef,
}

inventory::collect!(FixtureRegistration);

/// What the `#[ferritest_suite]` proc macro submits via `inventory::submit!`.
/// Applies to the suite derived from `module_path` and to those inside it.
pub struct SuiteRegistration {
  pub module_path: &'static str,
  /// `None` keeps the mode of the module around it.
  pub mode: Option<crate::model::SuiteMode>,
  pub annotations: fn() -> Vec<TestAnnotation>,
  pub timeout_ms: Option<u64>,
  pub retries: Option<u32>,
  /// Raw JSON, as [`TestRegistration::use_options`].
  pub use_options: Option<&'static str>,
}

inventory::collect!(SuiteRegistration);

impl SuiteRegistration {
  /// Give `suite` what this declares, under what its tests already have:
  /// applied from the innermost module out, the closest one wins.
  fn apply_to(&self, suite: &mut TestSuite) {
    for test in &mut suite.tests {
      if test.timeout.is_none() {
        test.timeout = self.timeout_ms.map(std::time::Duration::from_millis);
      }
      if test.retries.is_none() {
        test.retries = self.retries.map(Into::into);
      }
      if let Some(options) = self.use_options {
        test.use_options = Some(options_under(options, test.use_options.take()));
      }
      test.annotations.splice(0..0, (self.annotations)());
    }
  }
}

/// `outer` with the keys of `inner` replacing its own.
fn options_under(outer: &str, inner: Option<serde_json::Value>) -> serde_json::Value {
  let mut merged: serde_json::Value = serde_json::from_str(outer).unwrap_or_default();
  match (&mut merged, inner) {
    (serde_json::Value::Object(merged), Some(serde_json::Value::Object(inner))) => merged.extend(inner),
    (_, Some(inner)) => return inner,
    (_, None) => {},
  }
  merged
}

/// Collect every `#[fixture]`-registered custom fixture into a defs map,
/// keyed by fixture name. Merged into the worker fixture pool so tests and
/// other fixtures can resolve them via `ctx.get::<T>(name)`.
#[must_use]
pub fn collect_rust_fixtures() -> rustc_hash::FxHashMap<String, crate::fixture::FixtureDef> {
  let mut defs = rustc_hash::FxHashMap::default();
  for reg in inventory::iter::<FixtureRegistration> {
    defs.insert(reg.name.to_string(), (reg.build)());
  }
  defs
}

/// Refuse a `#[ferritest]` of `plan` that takes a fixture which is not one of
/// `known`, before anything runs.
///
/// # Errors
///
/// The test and the fixture, with the fixtures there are.
pub(crate) fn check_requested_fixtures(
  plan: &TestPlan,
  known: &std::collections::BTreeSet<&str>,
) -> Result<(), String> {
  let selected = |reg: &TestRegistration| {
    let mut tests = plan.suites.iter().flat_map(|suite| &suite.tests);
    tests.any(|test| {
      test.id.file == reg.file && test.id.name == reg.name && test.id.line == usize::try_from(reg.line).ok()
    })
  };
  for reg in inventory::iter::<TestRegistration> {
    let unknown = reg.fixture_requests.iter().find(|name| !known.contains(**name));
    if let Some(unknown) = unknown
      && selected(reg)
    {
      let known: Vec<&str> = known.iter().copied().collect();
      return Err(format!(
        "test '{}' ({}:{}) takes a fixture '{unknown}', and there is none of that name. There are: {}",
        reg.name,
        reg.file,
        reg.line,
        known.join(", ")
      ));
    }
  }
  Ok(())
}

/// Refuse two `#[fixture]` functions of one name: a parameter names its
/// fixture and nothing else, so only one of them could ever be meant.
///
/// # Errors
///
/// The duplicate, with the modules defining it.
pub(crate) fn check_fixture_names() -> Result<(), String> {
  unique_fixture_names(
    inventory::iter::<FixtureRegistration>
      .into_iter()
      .map(|reg| (reg.name, reg.module_path)),
  )
}

fn unique_fixture_names<'a>(fixtures: impl Iterator<Item = (&'a str, &'a str)>) -> Result<(), String> {
  let mut fixtures: Vec<(&str, &str)> = fixtures.collect();
  fixtures.sort_unstable();
  let duplicate = fixtures.windows(2).find(|pair| pair[0].0 == pair[1].0);
  match duplicate {
    None => Ok(()),
    Some(pair) => Err(format!(
      "fixture '{}' is defined in both `{}` and `{}`; fixture names are shared by the whole binary, so rename one",
      pair[0].0, pair[0].1, pair[1].1
    )),
  }
}

// ── Discovery ──

/// Derive suite name from `module_path!()`.
///
/// `module_path!()` expands to the MODULE path (it never includes the
/// function name), so `"my_crate::login_tests"` -> `"login_tests"`. We strip
/// only the crate root; the remainder is the suite. A top-level test (no
/// enclosing module) keeps the crate name as its suite.
fn suite_from_module_path(mp: &str) -> &str {
  mp.split_once("::").map_or(mp, |(_, rest)| rest)
}

/// Nesting depth of a `module_path!()` (0 for crate root, 1 for `crate::a`,
/// 2 for `crate::a::b`, etc.).
fn module_depth(mp: &str) -> usize {
  mp.matches("::").count()
}

/// Whether a hook or suite mode declared in `decl_module_path` applies to a
/// suite with name `suite_name`:
/// - crate-root declarations (no `"::"`) apply to every suite in the binary;
/// - module declarations apply to the exact module suite and any nested child
///   module (`suite.name == prefix || suite.name.starts_with("{prefix}::")`).
fn module_applies_to_suite(decl_module_path: &str, suite_name: &str) -> bool {
  if !decl_module_path.contains("::") {
    return true;
  }
  let prefix = suite_from_module_path(decl_module_path);
  suite_name == prefix
    || suite_name
      .strip_prefix(prefix)
      .is_some_and(|rest| rest.starts_with("::"))
}

/// The scope of every module that has tests, linked to the modules around
/// it, with the hooks and the mode declared in each.
///
/// A declaration at the root of any crate in the binary applies to every
/// test in it, so those share the one outermost scope.
#[derive(Default)]
struct ModuleScopes {
  built: rustc_hash::FxHashMap<String, Arc<SuiteScope>>,
}

impl ModuleScopes {
  fn of(&mut self, module_path: &str) -> Arc<SuiteScope> {
    let module = if module_path.contains("::") { module_path } else { "" };
    if let Some(scope) = self.built.get(module) {
      return Arc::clone(scope);
    }
    let parent = (!module.is_empty()).then(|| self.of(module.rsplit_once("::").map_or("", |(outer, _)| outer)));
    let declared_here = |path: &str| {
      if module.is_empty() {
        !path.contains("::")
      } else {
        path == module
      }
    };
    let scope = Arc::new(SuiteScope {
      key: module.to_string(),
      label: if module.is_empty() {
        String::new()
      } else {
        suite_from_module_path(module).to_string()
      },
      mode: inventory::iter::<SuiteRegistration>
        .into_iter()
        .filter(|reg| declared_here(reg.module_path))
        .find_map(|reg| reg.mode),
      hooks: declared_hooks(declared_here),
      parent,
      ..SuiteScope::default()
    });
    self.built.insert(module.to_string(), Arc::clone(&scope));
    scope
  }
}

/// The `inventory`-registered hooks of the module `declared_here` picks, in
/// the order they are written.
fn declared_hooks(declared_here: impl Fn(&str) -> bool) -> Hooks {
  let mut registered: Vec<&HookRegistration> = inventory::iter::<HookRegistration>
    .into_iter()
    .filter(|reg| declared_here(reg.module_path))
    .collect();
  registered.sort_by_key(|reg| (reg.module_path, reg.line));
  let mut hooks = Hooks::default();
  for reg in registered {
    let around_suite = reg.suite_hook_fn.map(|f| Arc::new(f) as SuiteHookFn);
    let around_test = reg.each_hook_fn.map(|f| EachHook::from(Arc::new(f) as HookFn));
    match reg.kind {
      HookKindTag::BeforeAll => hooks.before_all.extend(around_suite),
      HookKindTag::AfterAll => hooks.after_all.extend(around_suite),
      HookKindTag::BeforeEach => hooks.before_each.extend(around_test),
      HookKindTag::AfterEach => hooks.after_each.extend(around_test),
    }
  }
  hooks
}

/// Collect all registered tests and build a `TestPlan`.
pub fn collect_rust_tests(config: &TestConfig) -> TestPlan {
  let mut suites: rustc_hash::FxHashMap<String, TestSuite> = rustc_hash::FxHashMap::default();
  let mut scopes = ModuleScopes::default();

  // `inventory` yields registrations in link order, which is not source
  // order; Playwright runs a file's tests in the order they are written.
  let mut registrations: Vec<&TestRegistration> = inventory::iter::<TestRegistration>.into_iter().collect();
  registrations.sort_by_key(|reg| (reg.file, reg.line, reg.column, reg.index));

  for reg in registrations {
    let file = reg.file.to_string();
    // Derive suite name from module_path: strip the last segment (fn name).
    let suite_name = suite_from_module_path(reg.module_path);
    let suite_key = format!("{file}::{suite_name}");

    let test_fn_ptr = reg.test_fn;
    let test_case: TestCase = TestCase {
      prepare: None,
      option_fixtures: None,
      metadata: None,
      id: TestId {
        root_path: None,
        repeat_each_index: 0,
        file: file.clone(),
        suite: Some(suite_name.to_string()),
        name: reg.name.to_string(),
        line: usize::try_from(reg.line).ok(),
        column: usize::try_from(reg.column).ok(),
      },
      test_fn: Arc::new(move |pool| test_fn_ptr(pool)),
      fixture_requests: reg.fixture_requests.iter().map(|s| (*s).to_string()).collect(),
      annotations: (reg.annotations)(),
      timeout: reg.timeout_ms.map(std::time::Duration::from_millis),
      retries: reg.retries.map(Into::into),
      expected_status: ExpectedStatus::Pass,
      use_options: reg.use_options.map(|s| serde_json::from_str(s).unwrap_or_default()),
    };

    let suite = suites.entry(suite_key).or_insert_with(|| TestSuite {
      name: suite_name.to_string(),
      file: file.clone(),
      tests: Vec::new(),
      annotations: Vec::new(),
      scope: scopes.of(reg.module_path),
    });
    suite.tests.push(test_case);
  }

  // `#[ferritest_suite]` declarations, innermost module first.
  let mut declared: Vec<&SuiteRegistration> = inventory::iter::<SuiteRegistration>.into_iter().collect();
  declared.sort_by_key(|reg| (std::cmp::Reverse(module_depth(reg.module_path)), reg.module_path));
  for suite in suites.values_mut() {
    for reg in &declared {
      if module_applies_to_suite(reg.module_path, &suite.name) {
        reg.apply_to(suite);
      }
    }
  }

  let mut suites: Vec<TestSuite> = suites.into_values().collect();
  suites.sort_by(|a, b| {
    let first_line = |suite: &TestSuite| suite.tests.first().and_then(|t| t.id.line);
    (a.file.as_str(), first_line(a)).cmp(&(b.file.as_str(), first_line(b)))
  });
  let total_tests = suites.iter().map(|s| s.tests.len()).sum();

  let mut plan = TestPlan {
    suites,
    total_tests,
    ..TestPlan::default()
  };
  plan.anchor(&crate::identity::root(config));
  plan
}

/// Filter a test plan by grep pattern.
///
/// Matches against the Playwright-style full name (`file > suite > name`)
/// followed by the tags (`common/test.ts::_grepTitleWithTags`),
/// the libtest/nextest terse name (`suite::name`), and the bare test name
/// (`name`), so both `--grep` regexes and `cargo test` / `cargo-nextest`
/// `--exact suite::name` selectors work identically. The name a serial suite
/// is listed under for nextest (`suite (serial)`) selects all of its tests.
pub fn filter_by_grep(plan: &mut TestPlan, pattern: &str, invert: bool) {
  let is_match = grep_matcher(pattern);
  for suite in &mut plan.suites {
    let in_group = suite
      .tests
      .first()
      .and_then(|test| crate::listing::serial_group_name(suite, &test.id))
      .is_some_and(|name| is_match(&name));
    suite.tests.retain(|test| {
      let full = test.id.full_name();
      let mut tagged = full.clone();
      let terse = crate::listing::terse_name(&test.id);
      for annotation in &test.annotations {
        if let TestAnnotation::Tag(tag) = annotation {
          tagged.push(' ');
          tagged.push_str(tag);
        }
      }
      let matched = is_match(&full) || is_match(&tagged) || is_match(&terse) || is_match(&test.id.name) || in_group;
      matched != invert
    });
  }
  plan.suites.retain(|s| !s.tests.is_empty());
  plan.total_tests = plan.suites.iter().map(|s| s.tests.len()).sum();
}

/// Keep only the tests a run on `browser` skips (`Skip` or `Fixme`, with the
/// condition, if any, holding), matching libtest's `--ignored` filter.
pub fn filter_by_ignored(plan: &mut TestPlan, browser: &crate::config::BrowserConfig) {
  for suite in &mut plan.suites {
    suite.tests.retain(|test| crate::worker::should_skip(test, browser));
  }
  plan.suites.retain(|s| !s.tests.is_empty());
  plan.total_tests = plan.suites.iter().map(|s| s.tests.len()).sum();
}

/// The grep predicate [`filter_by_grep`] applies to a test's full name:
/// case-insensitive regex, falling back to case-insensitive literal
/// substring match when the pattern has invalid regex syntax. Exposed
/// so out-of-process planners (the `test --ui` bridge counting how many
/// tests a cycle will select) share the exact semantics instead of
/// mirroring them.
pub fn grep_matcher(pattern: &str) -> impl Fn(&str) -> bool + use<> {
  let re = regex::RegexBuilder::new(pattern).case_insensitive(true).build().ok();
  let pattern_lower = pattern.to_lowercase();
  move |full_name: &str| match &re {
    Some(re) => re.is_match(full_name),
    None => full_name.to_lowercase().contains(&pattern_lower),
  }
}

/// Error returned when `--forbid-only` is set and `.only()` markers are found.
pub struct ForbidOnlyError {
  pub tests: Vec<String>,
}

impl fmt::Display for ForbidOnlyError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    writeln!(f, "Error: test.only() found in {} test(s):", self.tests.len())?;
    for name in &self.tests {
      writeln!(f, "  {name}")?;
    }
    Ok(())
  }
}

/// Check that no tests or suites have `Only` annotations.
/// Returns `Err` listing all offending tests if any are found.
///
/// # Errors
///
/// Returns a [`ForbidOnlyError`] naming every test that is, or sits in a
/// suite that is, marked `only`.
pub fn check_forbid_only(plan: &TestPlan) -> Result<(), ForbidOnlyError> {
  let mut only_tests: Vec<String> = Vec::new();

  for suite in &plan.suites {
    let suite_is_only = suite.annotations.iter().any(|a| matches!(a, TestAnnotation::Only));
    for test in &suite.tests {
      let test_is_only = test.annotations.iter().any(|a| matches!(a, TestAnnotation::Only));
      if suite_is_only || test_is_only {
        only_tests.push(test.id.full_name());
      }
    }
  }

  if only_tests.is_empty() {
    Ok(())
  } else {
    Err(ForbidOnlyError { tests: only_tests })
  }
}

/// Filter a test plan to only `Only`-marked tests/suites.
/// If no `Only` annotations exist, the plan is unchanged.
pub fn filter_by_only(plan: &mut TestPlan) {
  let has_only = plan.suites.iter().any(|suite| {
    suite.annotations.iter().any(|a| matches!(a, TestAnnotation::Only))
      || suite
        .tests
        .iter()
        .any(|t| t.annotations.iter().any(|a| matches!(a, TestAnnotation::Only)))
  });

  if !has_only {
    return;
  }

  for suite in &mut plan.suites {
    let suite_is_only = suite.annotations.iter().any(|a| matches!(a, TestAnnotation::Only));
    if !suite_is_only {
      suite
        .tests
        .retain(|t| t.annotations.iter().any(|a| matches!(a, TestAnnotation::Only)));
    }
  }
  plan.suites.retain(|s| !s.tests.is_empty());
  plan.total_tests = plan.suites.iter().map(|s| s.tests.len()).sum();
}

/// Filter a test plan to only tests listed in a rerun file.
/// The rerun file contains one `file:line` or `file > suite > name` entry per line.
/// If the file doesn't exist or is empty, logs a warning and runs all tests.
pub fn filter_by_rerun(plan: &mut TestPlan, rerun_path: &Path) {
  let content = match std::fs::read_to_string(rerun_path) {
    Ok(c) if !c.trim().is_empty() => c,
    Ok(_) => {
      tracing::warn!("rerun file {} is empty, running all tests", rerun_path.display());
      return;
    },
    Err(_) => {
      tracing::warn!("rerun file {} not found, running all tests", rerun_path.display());
      return;
    },
  };

  let rerun_set: rustc_hash::FxHashSet<String> = content
    .lines()
    .map(|l| l.trim().to_string())
    .filter(|l| !l.is_empty())
    .collect();

  for suite in &mut plan.suites {
    suite
      .tests
      .retain(|test| rerun_set.contains(&test.id.file_location()) || rerun_set.contains(&test.id.full_name()));
  }
  plan.suites.retain(|s| !s.tests.is_empty());
  plan.total_tests = plan.suites.iter().map(|s| s.tests.len()).sum();
}

/// Keep only the tests whose stable id under `project` is in `ids`
/// (`--test-id`, `--test-list`).
pub fn filter_by_test_ids(plan: &mut TestPlan, project: &str, ids: &[String]) {
  let wanted: rustc_hash::FxHashSet<&str> = ids.iter().map(String::as_str).collect();
  for suite in &mut plan.suites {
    suite
      .tests
      .retain(|test| wanted.contains(test.id.stable_id(project).as_str()));
  }
  plan.suites.retain(|s| !s.tests.is_empty());
  plan.total_tests = plan.suites.iter().map(|s| s.tests.len()).sum();
}

/// Keep only the tests declared at one of `locations` (`file:line`
/// arguments). The file is compared as a resolved path, so `./a.spec.ts`
/// and `a.spec.ts` name the same file; a column, when both sides have one,
/// must match too.
pub fn filter_by_locations(plan: &mut TestPlan, locations: &[crate::config::TestLocation]) {
  let wanted: Vec<(std::path::PathBuf, usize, Option<usize>)> = locations
    .iter()
    .map(|location| {
      (
        crate::identity::comparable_path(Path::new(&location.file)),
        location.line as usize,
        location.column.map(|c| c as usize),
      )
    })
    .collect();
  for suite in &mut plan.suites {
    let file = crate::identity::comparable_path(Path::new(&suite.file));
    suite.tests.retain(|test| {
      let test_file = if test.id.file == suite.file {
        file.clone()
      } else {
        crate::identity::comparable_path(Path::new(&test.id.file))
      };
      wanted.iter().any(|(path, line, column)| {
        *path == test_file
          && test.id.line == Some(*line)
          && match (column, test.id.column) {
            (Some(want), Some(have)) => *want == have,
            _ => true,
          }
      })
    });
  }
  plan.suites.retain(|s| !s.tests.is_empty());
  plan.total_tests = plan.suites.iter().map(|s| s.tests.len()).sum();
}

/// Give every test the tags its run has, ahead of its own.
pub fn tag_all(plan: &mut TestPlan, tags: &[String]) {
  for test in plan.suites.iter_mut().flat_map(|suite| &mut suite.tests) {
    for tag in tags.iter().rev() {
      let has = |a: &TestAnnotation| matches!(a, TestAnnotation::Tag(t) if t == tag);
      if !test.annotations.iter().any(has) {
        test.annotations.insert(0, TestAnnotation::Tag(tag.clone()));
      }
    }
  }
}

/// Filter a test plan by tag.
pub fn filter_by_tag(plan: &mut TestPlan, tag: &str) {
  for suite in &mut plan.suites {
    suite.tests.retain(|test| {
      test
        .annotations
        .iter()
        .any(|a| matches!(a, TestAnnotation::Tag(t) if t == tag))
    });
  }
  plan.suites.retain(|s| !s.tests.is_empty());
  plan.total_tests = plan.suites.iter().map(|s| s.tests.len()).sum();
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::model::{ExpectedStatus, TestCase, TestPlan, TestSuite};

  fn dummy_test(name: &str, annotations: Vec<TestAnnotation>) -> TestCase {
    TestCase {
      prepare: None,
      option_fixtures: None,
      metadata: None,
      id: TestId {
        root_path: None,
        repeat_each_index: 0,
        file: "test.rs".into(),
        suite: Some("suite".into()),
        name: name.into(),
        line: None,
        column: None,
      },
      test_fn: Arc::new(|_| Box::pin(async { Ok(()) })),
      fixture_requests: vec![],
      annotations,
      timeout: None,
      retries: None,
      expected_status: ExpectedStatus::Pass,
      use_options: None,
    }
  }

  fn make_plan(tests: Vec<TestCase>, suite_annotations: Vec<TestAnnotation>) -> TestPlan {
    let total = tests.len();
    TestPlan {
      documents: std::sync::Arc::default(),
      repetitions_expanded: false,
      suites: vec![TestSuite {
        name: "suite".into(),
        file: "test.rs".into(),
        tests,
        annotations: suite_annotations,
        scope: std::sync::Arc::new(crate::model::SuiteScope {
          mode: Some(crate::model::SuiteMode::default()),
          ..Default::default()
        }),
      }],
      total_tests: total,
      shard: None,
      fully_parallel: false,
    }
  }

  #[test]
  fn forbid_only_no_only_markers() {
    let plan = make_plan(vec![dummy_test("test1", vec![]), dummy_test("test2", vec![])], vec![]);
    assert!(check_forbid_only(&plan).is_ok());
  }

  #[test]
  fn forbid_only_detects_test_level_only() {
    let plan = make_plan(
      vec![
        dummy_test("normal", vec![]),
        dummy_test("focused", vec![TestAnnotation::Only]),
      ],
      vec![],
    );
    let err = check_forbid_only(&plan).unwrap_err();
    assert_eq!(err.tests.len(), 1);
    assert!(err.tests[0].contains("focused"));
  }

  #[test]
  fn forbid_only_detects_suite_level_only() {
    let plan = make_plan(
      vec![dummy_test("test1", vec![]), dummy_test("test2", vec![])],
      vec![TestAnnotation::Only],
    );
    let err = check_forbid_only(&plan).unwrap_err();
    assert_eq!(err.tests.len(), 2);
  }

  #[test]
  fn filter_by_only_keeps_only_marked_tests() {
    let mut plan = make_plan(
      vec![
        dummy_test("normal1", vec![]),
        dummy_test("focused", vec![TestAnnotation::Only]),
        dummy_test("normal2", vec![]),
      ],
      vec![],
    );
    filter_by_only(&mut plan);
    assert_eq!(plan.total_tests, 1);
    assert_eq!(plan.suites[0].tests[0].id.name, "focused");
  }

  #[test]
  fn filter_by_only_no_only_keeps_all() {
    let mut plan = make_plan(vec![dummy_test("test1", vec![]), dummy_test("test2", vec![])], vec![]);
    filter_by_only(&mut plan);
    assert_eq!(plan.total_tests, 2);
  }

  #[test]
  fn filter_by_only_suite_level_keeps_all_in_suite() {
    let mut plan = make_plan(
      vec![dummy_test("test1", vec![]), dummy_test("test2", vec![])],
      vec![TestAnnotation::Only],
    );
    filter_by_only(&mut plan);
    assert_eq!(plan.total_tests, 2);
  }

  #[test]
  fn forbid_only_error_message_format() {
    let plan = make_plan(vec![dummy_test("focused", vec![TestAnnotation::Only])], vec![]);
    let err = check_forbid_only(&plan).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("test.only() found in 1 test(s)"));
    assert!(msg.contains("focused"));
  }

  #[test]
  fn filter_by_rerun_keeps_matching_tests() {
    let dir = std::env::temp_dir().join("ferritest_rerun_test");
    std::fs::create_dir_all(&dir).unwrap();
    let rerun_path = dir.join("@rerun.txt");
    std::fs::write(&rerun_path, "test.rs:10\n").unwrap();

    let mut plan = make_plan(
      vec![
        {
          let mut t = dummy_test("match", vec![]);
          t.id.line = Some(10);
          t
        },
        dummy_test("nomatch", vec![]),
      ],
      vec![],
    );
    filter_by_rerun(&mut plan, &rerun_path);
    assert_eq!(plan.total_tests, 1);
    assert_eq!(plan.suites[0].tests[0].id.name, "match");

    std::fs::remove_dir_all(&dir).expect("remove the test directory");
  }

  #[test]
  fn filter_by_rerun_missing_file_keeps_all() {
    let mut plan = make_plan(vec![dummy_test("test1", vec![]), dummy_test("test2", vec![])], vec![]);
    filter_by_rerun(&mut plan, Path::new("/nonexistent/@rerun.txt"));
    assert_eq!(plan.total_tests, 2);
  }

  #[test]
  fn filter_by_rerun_empty_file_keeps_all() {
    let dir = std::env::temp_dir().join("ferritest_rerun_empty");
    std::fs::create_dir_all(&dir).unwrap();
    let rerun_path = dir.join("@rerun.txt");
    std::fs::write(&rerun_path, "  \n").unwrap();

    let mut plan = make_plan(vec![dummy_test("test1", vec![]), dummy_test("test2", vec![])], vec![]);
    filter_by_rerun(&mut plan, &rerun_path);
    assert_eq!(plan.total_tests, 2);

    std::fs::remove_dir_all(&dir).expect("remove the test directory");
  }

  #[test]
  fn filter_by_rerun_matches_full_name() {
    let dir = std::env::temp_dir().join("ferritest_rerun_fullname");
    std::fs::create_dir_all(&dir).unwrap();
    let rerun_path = dir.join("@rerun.txt");
    std::fs::write(&rerun_path, "test.rs > suite > focused\n").unwrap();

    let mut plan = make_plan(vec![dummy_test("focused", vec![]), dummy_test("other", vec![])], vec![]);
    filter_by_rerun(&mut plan, &rerun_path);
    assert_eq!(plan.total_tests, 1);
    assert_eq!(plan.suites[0].tests[0].id.name, "focused");

    std::fs::remove_dir_all(&dir).expect("remove the test directory");
  }

  #[test]
  fn module_prefix_and_crate_root_inheritance_match_nested_suites() {
    assert!(module_applies_to_suite("my_e2e", "auth"));
    assert!(module_applies_to_suite("my_e2e", "auth::login"));
    assert!(module_applies_to_suite("my_e2e::auth", "auth"));
    assert!(module_applies_to_suite("my_e2e::auth", "auth::login"));
    assert!(!module_applies_to_suite("my_e2e::auth", "auth_other"));
    assert!(!module_applies_to_suite("my_e2e::auth", "billing::checkout"));
  }

  #[test]
  fn a_fixture_name_used_twice_is_refused_with_both_modules() {
    let distinct = [("db", "e2e::auth"), ("users", "e2e::auth")];
    assert_eq!(unique_fixture_names(distinct.into_iter()), Ok(()));
    let twice = [("db", "e2e::billing"), ("users", "e2e"), ("db", "e2e::auth")];
    let error = unique_fixture_names(twice.into_iter()).unwrap_err();
    assert!(
      error.starts_with("fixture 'db' is defined in both `e2e::auth` and `e2e::billing`"),
      "{error}"
    );
  }

  #[test]
  fn a_conditional_skip_is_ignored_only_where_its_condition_holds() {
    let skip = |condition: Option<&str>| TestAnnotation::Skip {
      reason: None,
      condition: condition.map(str::to_string),
    };
    let names_on = |browser: &str| {
      let mut plan = make_plan(
        vec![
          dummy_test("runs", vec![]),
          dummy_test("never", vec![skip(None)]),
          dummy_test("not_on_webkit", vec![skip(Some("webkit"))]),
        ],
        vec![],
      );
      let browser = crate::config::BrowserConfig {
        browser: browser.into(),
        ..Default::default()
      };
      filter_by_ignored(&mut plan, &browser);
      plan.suites[0]
        .tests
        .iter()
        .map(|t| t.id.name.clone())
        .collect::<Vec<_>>()
    };
    assert_eq!(names_on("chromium"), ["never"]);
    assert_eq!(names_on("webkit"), ["never", "not_on_webkit"]);
  }

  #[test]
  fn a_serial_suites_name_selects_all_of_its_tests() {
    let mut plan = make_plan(vec![dummy_test("adds", vec![]), dummy_test("pays", vec![])], vec![]);
    let mut parallel = plan.clone();
    plan.suites[0].scope = Arc::new(SuiteScope {
      mode: Some(crate::model::SuiteMode::Serial),
      ..SuiteScope::default()
    });
    filter_by_grep(&mut plan, r"^(?:suite \(serial\))$", false);
    assert_eq!(plan.total_tests, 2);
    filter_by_grep(&mut parallel, r"^(?:suite \(serial\))$", false);
    assert_eq!(parallel.total_tests, 0);
  }

  #[test]
  fn filter_by_grep_matches_libtest_exact_terse_name() {
    let mut plan = make_plan(vec![dummy_test("login", vec![]), dummy_test("login_2", vec![])], vec![]);
    filter_by_grep(&mut plan, "^(?:suite::login)$", false);
    assert_eq!(plan.total_tests, 1);
    assert_eq!(plan.suites[0].tests[0].id.name, "login");
  }
}

/// How a path glob reads, as minimatch does with `{ nocase, dot }`: `*`
/// stays within one directory, case is ignored, dotfiles are included.
const PATH_GLOB: glob::MatchOptions = glob::MatchOptions {
  case_sensitive: false,
  require_literal_separator: true,
  require_literal_leading_dot: false,
};

/// Playwright's `createFileMatcher` (`packages/playwright/src/util.ts`): a glob not already
/// starting with `**/` is given one, so `console/**/*.spec.ts` matches wherever `console` sits,
/// and is matched ignoring case, with dotfiles included. A regular expression is searched for.
/// Either way it is the file's absolute path that is matched.
#[derive(Debug, Clone, Default)]
pub struct FileMatcher {
  globs: Vec<glob::Pattern>,
  expressions: Vec<regex::Regex>,
}

impl FileMatcher {
  /// Drops a pattern that does not parse, with a warning naming it.
  #[must_use]
  pub fn new<P: Clone + Into<FilePattern>>(patterns: &[P]) -> Self {
    let mut matcher = Self::default();
    for pattern in patterns {
      match pattern.clone().into() {
        FilePattern::Glob(glob) => matcher.add_glob(&glob),
        FilePattern::RegExp(RegExpPattern { source, flags }) => {
          // Where a search resumes says nothing about whether it matches.
          match ferridriver::url_matcher::compile_js_regex(&source, &flags.replace(['d', 'v', 'y'], "")) {
            Ok(expression) => matcher.expressions.push(expression),
            Err(error) => tracing::warn!("ignoring the file pattern /{source}/{flags}: {error}"),
          }
        },
      }
    }
    matcher
  }

  fn add_glob(&mut self, glob: &str) {
    for glob in expand_braces(&glob.replace('\\', "/")) {
      let anchored = if glob.starts_with("**/") || Path::new(&glob).is_absolute() {
        glob
      } else {
        format!("**/{}", glob.trim_start_matches('/'))
      };
      match glob::Pattern::new(&anchored) {
        Ok(pattern) => self.globs.push(pattern),
        Err(error) => tracing::warn!("ignoring the file pattern {anchored}: {error}"),
      }
    }
  }

  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.globs.is_empty() && self.expressions.is_empty()
  }

  /// Whether a glob names everything under `directory`, which then need not be read.
  #[must_use]
  pub fn covers(&self, directory: &Path) -> bool {
    let inside = directory.join("file").to_string_lossy().replace('\\', "/");
    self
      .globs
      .iter()
      .any(|glob| glob.as_str().ends_with("/**") && glob.matches_with(&inside, PATH_GLOB))
  }

  /// Whether `file`, an absolute path, matches any pattern.
  #[must_use]
  pub fn matches(&self, file: &Path) -> bool {
    let native = file.to_string_lossy();
    let path = native.replace('\\', "/");
    self.globs.iter().any(|pattern| pattern.matches_with(&path, PATH_GLOB))
      || self
        .expressions
        .iter()
        .any(|expression| expression.is_match(&native) || expression.is_match(&path))
  }
}

/// Every glob a `{a,b}` in `glob` stands for. Braces without a comma are literal, as in
/// minimatch.
fn expand_braces(glob: &str) -> Vec<String> {
  let part = |from: usize, to: usize| glob.get(from..to).unwrap_or_default();
  for (open, _) in glob.match_indices('{') {
    let mut depth = 0;
    let mut cuts = vec![open];
    for (at, c) in glob.char_indices().skip_while(|(at, _)| *at < open) {
      match c {
        '{' => depth += 1,
        '}' => depth -= 1,
        ',' if depth == 1 => cuts.push(at),
        _ => {},
      }
      if depth == 0 {
        cuts.push(at);
        break;
      }
    }
    if depth == 0 && cuts.len() > 2 {
      let (before, after) = (part(0, open), part(cuts[cuts.len() - 1] + 1, glob.len()));
      return cuts
        .windows(2)
        .flat_map(|ends| expand_braces(&format!("{before}{}{after}", part(ends[0] + 1, ends[1]))))
        .collect();
    }
  }
  vec![glob.to_owned()]
}

/// The positional file arguments of `ferridriver test a.spec.ts dir/`.
/// Playwright reads each as a regular expression over the absolute path
/// (`forceRegExp`), so `console/dunning` and `dunning.spec.ts` both pick
/// the file; ferridriver has also always taken paths and globs. An
/// argument naming a file or directory that exists picks that file or
/// what is under it; one with glob characters picks what it matches as a
/// glob from the working directory or as an expression.
#[derive(Debug, Clone, Default)]
pub struct FileFilter {
  entries: Vec<FileFilterEntry>,
}

#[derive(Debug, Clone)]
enum FileFilterEntry {
  Path(std::path::PathBuf),
  Expression(regex::Regex),
  GlobOrExpression(glob::Pattern, Option<regex::Regex>),
}

impl FileFilter {
  #[must_use]
  pub fn new(args: &[String], cwd: &Path) -> Self {
    let entries = args
      .iter()
      .filter_map(|arg| {
        let path = cwd.join(arg);
        if path.exists() {
          return Some(FileFilterEntry::Path(crate::identity::comparable_path(&path)));
        }
        let expression = regex::RegexBuilder::new(arg).case_insensitive(true).build().ok();
        // Anchored at the working directory as files are compared: links
        // followed, so `/var/...` and `/private/var/...` agree.
        let anchored = crate::identity::comparable_path(cwd).join(arg);
        if arg.contains(['*', '?', '['])
          && let Ok(glob) = glob::Pattern::new(&anchored.to_string_lossy().replace('\\', "/"))
        {
          return Some(FileFilterEntry::GlobOrExpression(glob, expression));
        }
        expression.map(FileFilterEntry::Expression)
      })
      .collect();
    Self { entries }
  }

  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }

  /// Whether `file` is one the arguments pick.
  #[must_use]
  pub fn matches(&self, file: &Path) -> bool {
    let comparable = crate::identity::comparable_path(file);
    let text = comparable.to_string_lossy().replace('\\', "/");
    self.entries.iter().any(|entry| match entry {
      FileFilterEntry::Path(path) => comparable.starts_with(path),
      FileFilterEntry::Expression(expression) => expression.is_match(&text),
      FileFilterEntry::GlobOrExpression(glob, expression) => {
        glob.matches_with(&text, PATH_GLOB) || expression.as_ref().is_some_and(|expression| expression.is_match(&text))
      },
    })
  }
}

/// Keep only the suites whose file `keep` accepts.
pub fn filter_by_file(plan: &mut TestPlan, keep: impl Fn(&Path) -> bool) {
  plan
    .suites
    .retain(|suite| keep(&crate::identity::comparable_path(Path::new(&suite.file))));
  plan.total_tests = plan.suites.iter().map(|s| s.tests.len()).sum();
}

#[cfg(test)]
mod file_selection_tests {
  use super::{FileFilter, FileMatcher, FilePattern, RegExpPattern, expand_braces};
  use std::path::Path;

  #[test]
  fn a_pattern_matches_wherever_its_directory_sits_ignoring_case() {
    let console = FileMatcher::new(&["console/**/*.spec.ts".to_owned()]);
    assert!(console.matches(Path::new("/repo/e2e/console/dunning.spec.ts")));
    assert!(console.matches(Path::new("/repo/e2e/Console/deep/billing.SPEC.ts")));
    assert!(!console.matches(Path::new("/repo/e2e/learning.spec.ts")));
    let ignore = FileMatcher::new(&["console/**".to_owned()]);
    assert!(ignore.matches(Path::new("/repo/e2e/console/owner.setup.ts")));
    let braces = FileMatcher::new(&["{a,b/**}/*.{spec,test}.{ts,js}"]);
    for file in ["/w/a/x.spec.ts", "/w/b/c/x.test.js", "/w/b/x.spec.js"] {
      assert!(braces.matches(Path::new(file)), "{file}");
    }
    assert!(!braces.matches(Path::new("/w/c/x.spec.ts")));
    assert_eq!(expand_braces("a{b}c{d"), ["a{b}c{d"]);
    let expression = FileMatcher::new(&[FilePattern::RegExp(RegExpPattern {
      source: r"[/\\]LOG\.spec\.ts$".into(),
      flags: "gi".into(),
    })]);
    assert!(expression.matches(Path::new("/w/log.spec.ts")));
    assert!(!expression.matches(Path::new("/w/catalog.spec.ts")));
    let star = FileMatcher::new(&["*.spec.ts".to_owned()]);
    assert!(star.matches(Path::new("/repo/e2e/a.spec.ts")));
    let dotted = FileMatcher::new(&["**/*.ts".to_owned()]);
    assert!(dotted.matches(Path::new("/repo/.hidden/a.ts")));
  }

  #[test]
  fn positional_files_pick_by_path_by_expression_or_by_glob() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    std::fs::create_dir_all(root.join("e2e/console")).expect("dirs");
    for file in ["e2e/console/dunning.spec.ts", "e2e/learning.spec.ts"] {
      std::fs::write(root.join(file), "").expect("write");
    }
    let dunning = root.join("e2e/console/dunning.spec.ts");
    let learning = root.join("e2e/learning.spec.ts");

    let by_path = FileFilter::new(&["e2e/console".to_owned()], root);
    assert!(by_path.matches(&dunning) && !by_path.matches(&learning));
    let by_expression = FileFilter::new(&["DUNNING".to_owned()], root);
    assert!(by_expression.matches(&dunning) && !by_expression.matches(&learning));
    let by_glob = FileFilter::new(&["e2e/*.spec.ts".to_owned()], root);
    assert!(!by_glob.matches(&dunning) && by_glob.matches(&learning));
  }
}
