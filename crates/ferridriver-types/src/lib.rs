//! What an editor needs to know about this ferridriver build without
//! linking the browser engine: the TypeScript declarations for the test
//! and extension APIs, and the device registry `use.device` accepts.
//! [`keyboard`] is the keyboard layout and state the browser backends
//! dispatch key events from, for anything else that sends raw input.
//! [`protocol`] is what the crates of the browser protocols share.
//!
//! The CLI writes the declarations out for `ferridriver ext check` and
//! editors; a service that edits scripts and test settings in the browser
//! serves both to its editor, matching the runtime its runners use.

pub mod devices;
pub mod keyboard;
pub mod language;
pub mod protocol;

pub use language::{OutputLanguage, Scaffold};

/// Single HTTP header entry preserving original case and duplicate keys.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HeaderEntry {
  pub name: String,
  pub value: String,
}

/// The version the declarations describe.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `@ferridriver/extension` — `defineTool`, the handler context, the
/// package manifest.
pub const EXTENSION_DTS: &str = include_str!("../packages/extension/index.d.ts");

/// `@ferridriver/test` — the browser bindings (`Page`, `BrowserContext`,
/// `Locator`, ...) the extension declarations build on.
pub const TEST_DTS: &str = include_str!("../packages/test/index.d.ts");

/// The part of Node a spec's runtime implements (`process`, `node:fs`,
/// `node:child_process`, ...). `TEST_DTS` takes Node's own types, as a
/// project with `@types/node` or bun's types has them, so the two never
/// compete; this subset stands in for `@types/node` where nothing is
/// installed, as when `ferridriver ext check` checks a bare package.
pub const TEST_NODE_DTS: &str = include_str!("../packages/test/node.d.ts");

/// The globals of a plain script (`[test] scriptMatch`): `page`,
/// `context`, `browser`, `request`, `expect` and `test`. Only a script sees
/// them, so an editor of test files leaves this out.
pub const TEST_SCRIPT_DTS: &str = include_str!("../packages/test/script.d.ts");

/// Ambient BDD globals (`Given`, `When`, `Then`, `Before`, `After`,
/// `bindSteps`, `DataTable`, `FerriWorld`, `$`-fixtures).
pub const TEST_BDD_DTS: &str = include_str!("../packages/test/bdd.d.ts");

/// Ambient `@cucumber/cucumber` and `cucumber` module declarations layered on
/// [`TEST_BDD_DTS`].
pub const TEST_CUCUMBER_DTS: &str = include_str!("../packages/test/cucumber.d.ts");

/// Ambient `playwright-bdd` v7/v8 module declaration layered on
/// [`TEST_BDD_DTS`].
pub const TEST_PLAYWRIGHT_BDD_DTS: &str = include_str!("../packages/test/playwright-bdd.d.ts");

/// Standalone `@cucumber/cucumber` package declaration written into
/// `node_modules/@cucumber/cucumber/index.d.ts` by `ferridriver ext types`.
pub const CUCUMBER_DTS: &str = include_str!("../packages/cucumber/index.d.ts");

/// Standalone `playwright-bdd` package declaration written into
/// `node_modules/playwright-bdd/index.d.ts` by `ferridriver ext types`.
pub const PLAYWRIGHT_BDD_DTS: &str = include_str!("../packages/playwright-bdd/index.d.ts");

/// Playwright's device registry as JSON, keyed by device name: the same
/// file [`devices`] compiles in, so a name listed here is one
/// `use.device` resolves.
pub const DEVICES_JSON: &str = devices::SOURCE;

/// One declaration package.
pub struct TypesPackage {
  pub name: &'static str,
  pub declaration: &'static str,
  /// Files beside `index.d.ts`, as `(file name, contents)`.
  pub additional: &'static [(&'static str, &'static str)],
}

pub const PACKAGES: &[TypesPackage] = &[
  TypesPackage {
    name: "@ferridriver/extension",
    declaration: EXTENSION_DTS,
    additional: &[],
  },
  TypesPackage {
    name: "@ferridriver/test",
    declaration: TEST_DTS,
    additional: &[
      ("script.d.ts", TEST_SCRIPT_DTS),
      ("bdd.d.ts", TEST_BDD_DTS),
      ("cucumber.d.ts", TEST_CUCUMBER_DTS),
      ("playwright-bdd.d.ts", TEST_PLAYWRIGHT_BDD_DTS),
    ],
  },
  TypesPackage {
    name: "@cucumber/cucumber",
    declaration: CUCUMBER_DTS,
    additional: &[],
  },
  TypesPackage {
    name: "cucumber",
    declaration: "export * from '@cucumber/cucumber';\n",
    additional: &[],
  },
  TypesPackage {
    name: "playwright-bdd",
    declaration: PLAYWRIGHT_BDD_DTS,
    additional: &[],
  },
];

#[cfg(test)]
mod tests {
  use std::path::Path;
  use std::process::Command;

  use super::*;

  #[test]
  fn device_registry_is_keyed_by_name() {
    assert!(DEVICES_JSON.trim_start().starts_with('{'));
    assert!(DEVICES_JSON.contains("\"iPhone 15\": {"));
  }

  /// Every `include_str!` / `include_bytes!` inside `ferridriver-types` must
  /// stay strictly inside `CARGO_MANIFEST_DIR`; reaching outside breaks
  /// `cargo vendor` and `cargo package`.
  #[test]
  fn all_embedded_files_live_inside_crate_root() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
      .canonicalize()
      .expect("canonical manifest dir");
    let src_dir = manifest_dir.join("src");
    let mut stack = vec![src_dir];
    let mut checked = 0usize;
    while let Some(dir) = stack.pop() {
      for entry in std::fs::read_dir(&dir).expect("read src dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
          stack.push(path);
          continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
          continue;
        }
        let text = std::fs::read_to_string(&path).expect("read rs source");
        let parent = path.parent().expect("rs file parent");
        for needle in ["include_str!(\"", "include_bytes!(\""] {
          let mut rest = text.as_str();
          while let Some((_, after)) = rest.split_once(needle) {
            if let Some((rel, tail)) = after.split_once("\")") {
              let resolved = parent
                .join(rel)
                .canonicalize()
                .unwrap_or_else(|e| panic!("{}: failed to resolve {rel:?}: {e}", path.display()));
              assert!(
                resolved.starts_with(&manifest_dir),
                "{} embeds {rel:?} which resolves outside crate root {}",
                path.display(),
                manifest_dir.display()
              );
              checked += 1;
              rest = tail;
            } else {
              break;
            }
          }
        }
      }
    }
    assert!(checked >= 10, "expected to verify embedded files, found {checked}");
  }

  #[test]
  fn test_declarations_take_node_s_own_types() {
    assert!(TEST_DTS.starts_with("/// <reference types=\"node\" />"));
    assert!(TEST_NODE_DTS.contains("process"));
  }

  #[test]
  fn bdd_declarations_are_packaged_and_strict() {
    let test_pkg = PACKAGES
      .iter()
      .find(|p| p.name == "@ferridriver/test")
      .expect("@ferridriver/test package must exist");
    let additional_names: Vec<&str> = test_pkg.additional.iter().map(|(name, _)| *name).collect();
    assert!(additional_names.contains(&"bdd.d.ts"));
    assert!(additional_names.contains(&"cucumber.d.ts"));
    assert!(additional_names.contains(&"playwright-bdd.d.ts"));

    assert!(PACKAGES.iter().any(|p| p.name == "@cucumber/cucumber"));
    assert!(PACKAGES.iter().any(|p| p.name == "cucumber"));
    assert!(PACKAGES.iter().any(|p| p.name == "playwright-bdd"));

    // No `[key: string]: unknown` index-signature escape hatch in declaration bodies.
    let has_index_escape = |src: &str| {
      src.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.starts_with("//") && !trimmed.starts_with('*') && trimmed.contains("[key: string]: unknown")
      })
    };
    assert!(!has_index_escape(TEST_BDD_DTS));
    assert!(!has_index_escape(CUCUMBER_DTS));
    assert!(!has_index_escape(PLAYWRIGHT_BDD_DTS));
  }

  fn materialize_all(root: &Path) {
    for pkg in PACKAGES {
      let dir = root.join(pkg.name);
      std::fs::create_dir_all(&dir).unwrap();
      std::fs::write(dir.join("index.d.ts"), pkg.declaration).unwrap();
      for (name, contents) in pkg.additional {
        std::fs::write(dir.join(name), contents).unwrap();
      }
      let manifest = format!(
        "{{\n  \"name\": \"{}\",\n  \"version\": \"{VERSION}\",\n  \"types\": \"./index.d.ts\",\n  \
         \"exports\": {{ \".\": {{ \"types\": \"./index.d.ts\" }} }}\n}}\n",
        pkg.name
      );
      std::fs::write(dir.join("package.json"), manifest).unwrap();
    }
    let node_dir = root.join("@types/node");
    std::fs::create_dir_all(&node_dir).unwrap();
    std::fs::write(node_dir.join("index.d.ts"), TEST_NODE_DTS).unwrap();
    let node_manifest =
      format!("{{\n  \"name\": \"@types/node\",\n  \"version\": \"{VERSION}\",\n  \"types\": \"./index.d.ts\"\n}}\n");
    std::fs::write(node_dir.join("package.json"), node_manifest).unwrap();
  }

  fn run_tsc(tsconfig: &Path) -> Option<std::process::Output> {
    if let Ok(out) = Command::new("tsc").arg("--noEmit").arg("-p").arg(tsconfig).output() {
      return Some(out);
    }
    if let Ok(out) = Command::new("bun")
      .args(["x", "tsc", "--noEmit", "-p"])
      .arg(tsconfig)
      .output()
    {
      return Some(out);
    }
    None
  }

  const MATERIALIZED_CHECK_TS: &str = r"
import { test, expect, mergeTests } from '@ferridriver/test';
import {
  createBdd,
  DataTable as PwDataTable,
  defineBddConfig,
  cucumberReporter,
  type BddConfig,
  type BddStepInfo,
  type BddBuiltInFixtures,
  type BddWorld,
} from 'playwright-bdd';
import {
  Given as CukeGiven,
  When as CukeWhen,
  Then as CukeThen,
  Before as CukeBefore,
  After as CukeAfter,
  BeforeAll as CukeBeforeAll,
  AfterAll as CukeAfterAll,
  BeforeStep as CukeBeforeStep,
  AfterStep as CukeAfterStep,
  World,
  Status,
  DataTable as CukeDataTable,
  defineParameterType,
  setDefaultTimeout,
  setDefinitionFunctionWrapper,
  setWorldConstructor,
  setParallelCanAssign,
  type IWorld,
  type IWorldOptions,
  type ITestCaseHookParameter,
  type ITestStepHookParameter,
  type IDefineStepOptions,
  type IDefineTestCaseHookOptions,
  type IDefineTestStepHookOptions,
  type IDefineTestRunHookOptions,
  type TestStepResultStatus,
  type BeforeHookDefinition,
  type AfterHookDefinition,
  type StepDefinition,
} from '@cucumber/cucumber';
import { Given as LegacyGiven } from 'cucumber';

// 1. Default createBdd() with built-in TestFixtures + $-fixtures + strict typo rejection
const baseBdd = createBdd();
baseBdd.Given('open', async ({ page, $tags, $testInfo, $step, $uri, $test, $workerInfo }) => {
  const tags: readonly string[] = $tags;
  const title: string = $step.title;
  const uri: string = $uri;
  const wi: number = $workerInfo.workerIndex;
  const ti: string = $testInfo.title;
  void tags;
  void title;
  void uri;
  void wi;
  void ti;
  void $test;
  await page.goto('/');
});
// @ts-expect-error misspelled fixture must fail strict typecheck
baseBdd.Given('typo', async ({ pag }) => {
  void pag;
});

// 2. Custom test.extend with both test and worker fixtures + mergeTests
const customTest = test.extend<{ tenant: string; role: 'admin' | 'user' }, { workerToken: number }>({
  tenant: async ({}, use) => { await use('acme'); },
  role: async ({}, use) => { await use('admin'); },
  workerToken: [async ({}, use) => { await use(42); }, { scope: 'worker' }],
});
const merged = mergeTests(customTest, test.extend<{ extra: boolean }>({ extra: async ({}, use) => { await use(true); } }));
const customBdd = createBdd(merged);
customBdd.When('acting as {string}', async ({ page, tenant, role, workerToken, extra, $tags }, label: string) => {
  const t: string = tenant;
  const r: 'admin' | 'user' = role;
  const w: number = workerToken;
  const e: boolean = extra;
  void t; void r; void w; void e; void $tags; void label;
  await expect(page.locator('#app')).toBeVisible();
});
// @ts-expect-error unknown fixture on customTest must fail
customBdd.Then('bad', async ({ missingFixture }) => {
  void missingFixture;
});
customBdd.BeforeScenario({ name: 'setup', order: 1, tags: '@smoke', timeout: 5000 }, async ({ tenant }) => {
  void tenant;
});
customBdd.AfterScenario(async ({ result }) => {
  const status: TestStepResultStatus | undefined = result?.status;
  void status;
});
customBdd.BeforeWorker({ name: 'boot', order: 0 }, async ({ browserName, $workerInfo, workerToken }) => {
  void browserName; void $workerInfo; void workerToken;
});
customBdd.AfterWorker(async ({ $workerInfo }) => {
  void $workerInfo;
});
customBdd.BeforeStep(async ({ pickleStep, testStepId, $step }) => {
  void pickleStep.text; void testStepId; void $step.title;
});
customBdd.AfterStep(async ({ testCaseStartedId }) => {
  void testCaseStartedId;
});

// 3. worldFixture option on createBdd
class FixtureWorld {
  count = 0;
  inc(n: number) { this.count += n; }
}
const worldTest = test.extend<{ world: FixtureWorld }>({
  world: async ({}, use) => { await use(new FixtureWorld()); },
});
const worldBdd = createBdd(worldTest, { worldFixture: 'world' });
worldBdd.Given('I add {int}', function (n: number) {
  this.inc(n);
});

// 4. defineBddConfig & cucumberReporter & DataTable
const cfg: BddConfig = {
  features: ['features/**/*.feature'],
  steps: 'steps/**/*.ts',
  tags: '@smoke and not @wip',
  language: 'en',
  outputDir: '.features-gen',
  importTestFrom: 'steps/fixtures.ts',
  featuresRoot: 'features',
  quotes: 'single',
  missingSteps: 'fail-on-gen',
  verbose: true,
};
const testDir: string = defineBddConfig(cfg);
const htmlRep: [string, Record<string, unknown>] = cucumberReporter('html', { outputFile: 'out.html' });
const customRep: [string, Record<string, unknown>] = cucumberReporter('custom-formatter');
const dt: PwDataTable = new PwDataTable([['a', 'b']]);
void testDir; void htmlRep; void customRep; void dt;

// 5. @cucumber/cucumber generic World, link, attach overloads, hooks, parameter types
interface AppParams { env: 'staging' | 'prod'; retries: number }
class AppWorld extends World<AppParams> {
  items: string[] = [];
  constructor(options: IWorldOptions<AppParams>) {
    super(options);
  }
  async record(name: string) {
    this.items.push(name);
    await this.attach('plain', 'text/plain');
    await this.attach(new Uint8Array([1, 2]), { mediaType: 'image/png', fileName: 'shot.png' });
    await this.attach(new ArrayBuffer(4));
    await this.link('https://example.com', 'Trace');
    this.log(this.parameters.env, this.parameters.retries);
  }
}
const wCheck: IWorld<AppParams> = new AppWorld({
  attach: () => {},
  log: () => {},
  link: () => {},
  parameters: { env: 'prod', retries: 2 },
});
// @ts-expect-error invalid parameter key on generic World<AppParams>
void wCheck.parameters.nonExistent;

setWorldConstructor(AppWorld);
setDefaultTimeout(10_000);
setDefinitionFunctionWrapper((fn) => fn);
setParallelCanAssign(() => true);
defineParameterType<number>({
  name: 'amount',
  regexp: [/\$(\d+)/, '(\\d+) USD'],
  useForSnippets: true,
  preferForRegexpMatch: false,
  transformer(raw) {
    return Number(raw);
  },
});

CukeGiven('I have {int} items', async function (this: AppWorld, n: number) {
  await this.record(String(n));
});
CukeWhen('zero-arg custom world step', function (this: AppWorld) {
  this.items.push('ok');
});
CukeWhen('cucumber-js typed arg with default world', async function (url: string) {
  await this.page.goto(url);
});
CukeThen('fixture destructuring works with expect', async ({ page }) => {
  await expect(page.locator('#ok')).toBeVisible();
});
LegacyGiven('legacy specifier works', function (this: AppWorld) {
  void this.items;
});
CukeBefore({ name: 'before', order: 1, tags: '@ui', timeout: 3000 }, function (this: AppWorld, scenario: ITestCaseHookParameter) {
  void scenario.gherkinDocument;
  void scenario.testCaseStartedId;
  void scenario.willBeRetried;
  void scenario.pickle.name;
});
CukeAfter(async function (this: AppWorld, scenario: ITestCaseHookParameter) {
  if (scenario.result?.status === Status.FAILED) {
    await this.link('https://example.com/failure');
  }
});
CukeBeforeStep(function (this: AppWorld, step: ITestStepHookParameter) {
  void step.pickleStep.text;
  void step.testStepId;
  void step.gherkinDocument;
  void step.testCaseStartedId;
});
CukeAfterStep(function (this: AppWorld, step: ITestStepHookParameter) {
  void step.result?.status;
});
CukeBeforeAll({ name: 'init', timeout: 5000 }, async () => {});
CukeAfterAll(async () => {});

const _typeRefs: [
  BddStepInfo?,
  BddBuiltInFixtures?,
  BddWorld?,
  IDefineStepOptions?,
  IDefineTestCaseHookOptions?,
  IDefineTestStepHookOptions?,
  IDefineTestRunHookOptions?,
  BeforeHookDefinition?,
  AfterHookDefinition?,
  StepDefinition?,
  CukeDataTable?,
] = [];
void _typeRefs;
";

  #[test]
  fn materialized_packages_typecheck_strictly() {
    let base = std::env::temp_dir().join(format!("ferridriver-types-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let node_modules = base.join("node_modules");
    materialize_all(&node_modules);

    std::fs::write(base.join("check.ts"), MATERIALIZED_CHECK_TS).unwrap();
    let tsconfig = base.join("tsconfig.json");
    std::fs::write(
      &tsconfig,
      r#"{
  "compilerOptions": {
    "target": "ES2022",
    "module": "ESNext",
    "moduleResolution": "bundler",
    "strict": true,
    "noEmit": true,
    "skipLibCheck": true,
    "types": ["node"]
  },
  "files": ["./check.ts"]
}
"#,
    )
    .unwrap();

    if let Some(out) = run_tsc(&tsconfig) {
      let stdout = String::from_utf8_lossy(&out.stdout);
      let stderr = String::from_utf8_lossy(&out.stderr);
      let _ = std::fs::remove_dir_all(&base);
      assert!(
        out.status.success(),
        "tsc failed on materialized BDD packages:\nstdout:\n{stdout}\nstderr:\n{stderr}"
      );
    } else {
      let _ = std::fs::remove_dir_all(&base);
    }
  }

  #[test]
  fn ambient_bdd_declarations_typecheck_strictly() {
    let base = std::env::temp_dir().join(format!("ferridriver-ambient-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let node_modules = base.join("node_modules");
    materialize_all(&node_modules);

    let ambient_check = r"
import { test, expect } from '@ferridriver/test';

const custom = test.extend<{ apiUrl: string }>({
  apiUrl: async ({}, use) => { await use('https://example.test'); },
});
const { Given: BoundGiven, BeforeScenario, AfterScenario, BeforeWorker, AfterWorker } = bindSteps(custom);

BoundGiven('bound step', async ({ page, apiUrl, $tags, $step, $testInfo, $uri, $test, $workerInfo }) => {
  void apiUrl; void $tags; void $step; void $testInfo; void $uri; void $test; void $workerInfo;
  await expect(page.locator('body')).toBeVisible();
});
// @ts-expect-error misspelled fixture must fail on bindSteps
BoundGiven('bound typo', async ({ pag }) => {
  void pag;
});
BeforeScenario({ name: 's', order: 1 }, async ({ apiUrl }) => { void apiUrl; });
AfterScenario(async ({ result }) => { void result?.status; });
BeforeWorker(async ({ $workerInfo }) => { void $workerInfo.workerIndex; });
AfterWorker(async ({ browserName }) => { void browserName; });

Given('ambient destructured', async ({ page, $tags }) => {
  void $tags;
  await expect(page.locator('#btn')).toBeEnabled();
});
// @ts-expect-error misspelled fixture on ambient Before
Before(async ({ pag }) => {
  void pag;
});
";
    std::fs::write(base.join("ambient.ts"), ambient_check).unwrap();
    let tsconfig = base.join("tsconfig.json");
    std::fs::write(
      &tsconfig,
      r#"{
  "compilerOptions": {
    "target": "ES2022",
    "module": "ESNext",
    "moduleResolution": "bundler",
    "strict": true,
    "noEmit": true,
    "skipLibCheck": true,
    "types": ["node"]
  },
  "files": [
    "./node_modules/@ferridriver/test/bdd.d.ts",
    "./ambient.ts"
  ]
}
"#,
    )
    .unwrap();

    if let Some(out) = run_tsc(&tsconfig) {
      let stdout = String::from_utf8_lossy(&out.stdout);
      let stderr = String::from_utf8_lossy(&out.stderr);
      let _ = std::fs::remove_dir_all(&base);
      assert!(
        out.status.success(),
        "tsc failed on ambient BDD declarations:\nstdout:\n{stdout}\nstderr:\n{stderr}"
      );
    } else {
      let _ = std::fs::remove_dir_all(&base);
    }
  }

  #[test]
  fn ambient_cucumber_and_playwright_bdd_modules_typecheck() {
    let base = std::env::temp_dir().join(format!("ferridriver-ambient-mods-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let test_pkg = base.join("packages/test");
    let node_pkg = base.join("types/node");
    std::fs::create_dir_all(&test_pkg).unwrap();
    std::fs::create_dir_all(&node_pkg).unwrap();
    std::fs::write(test_pkg.join("index.d.ts"), TEST_DTS).unwrap();
    std::fs::write(test_pkg.join("bdd.d.ts"), TEST_BDD_DTS).unwrap();
    std::fs::write(test_pkg.join("cucumber.d.ts"), TEST_CUCUMBER_DTS).unwrap();
    std::fs::write(test_pkg.join("playwright-bdd.d.ts"), TEST_PLAYWRIGHT_BDD_DTS).unwrap();
    std::fs::write(node_pkg.join("index.d.ts"), TEST_NODE_DTS).unwrap();
    std::fs::write(base.join("check.ts"), MATERIALIZED_CHECK_TS).unwrap();

    let tsconfig = base.join("tsconfig.json");
    std::fs::write(
      &tsconfig,
      r#"{
  "compilerOptions": {
    "target": "ES2022",
    "module": "ESNext",
    "moduleResolution": "bundler",
    "strict": true,
    "noEmit": true,
    "skipLibCheck": true,
    "types": ["node"],
    "typeRoots": ["./types"],
    "paths": {
      "@ferridriver/test": ["./packages/test/index.d.ts"]
    }
  },
  "files": [
    "./packages/test/cucumber.d.ts",
    "./packages/test/playwright-bdd.d.ts",
    "./check.ts"
  ]
}
"#,
    )
    .unwrap();

    if let Some(out) = run_tsc(&tsconfig) {
      let stdout = String::from_utf8_lossy(&out.stdout);
      let stderr = String::from_utf8_lossy(&out.stderr);
      let _ = std::fs::remove_dir_all(&base);
      assert!(
        out.status.success(),
        "tsc failed on ambient cucumber.d.ts + playwright-bdd.d.ts:\nstdout:\n{stdout}\nstderr:\n{stderr}"
      );
    } else {
      let _ = std::fs::remove_dir_all(&base);
    }
  }
}
