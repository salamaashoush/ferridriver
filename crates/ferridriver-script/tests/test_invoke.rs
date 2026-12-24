//! Invocation surface of `@ferridriver/test`: registered bodies run
//! through `run_test` with a mock [`TestHostBridge`] — fixtures object,
//! custom-fixture use()-handshake lifecycle, each-hooks, runtime
//! modifiers, `test.step`, and the `testInfo` object.

use std::sync::Arc;

use ferridriver_script::{
  CollectedTests, CompiledBundle, ExtensionHost, InMemoryVars, RunContext, ScriptCaps, ScriptEngineConfig, Session,
  TEST_SKIP_SENTINEL, bundle_and_compile_named, collect_tests, eval_bundle, teardown_worker_fixtures,
};
use ferridriver_test::host::{RunTestSpec, TestInfoData, TestWorldData};

mod support;
#[path = "support/run_test.rs"]
mod test_phases;

use support::MockBridge;
use test_phases::run_test;

struct Harness {
  session: Session,
  collected: CollectedTests,
  _bundle: CompiledBundle,
  // Declared last so it drops after the session: the fixture files back
  // the bundle's disk cache for the session's whole life.
  _dir: tempfile::TempDir,
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn harness(source: &str) -> Result<Harness, Box<dyn std::error::Error>> {
  let dir = tempfile::tempdir()?;
  let entry = dir.path().join("invoke.test.ts");
  std::fs::write(&entry, source)?;
  let bundle = bundle_and_compile_named(&[entry], dir.path(), "ferridriver-tests.js").await?;
  let context = RunContext {
    vars: Arc::new(InMemoryVars::new()),
    script_root: dir.path().into(),
    artifacts: None,
    page: None,
    browser_context: None,
    request: None,
    browser: None,
    extensions: Vec::new(),
    host: ExtensionHost::Test,
    caps: ScriptCaps::default(),
    session: None,
  };
  let session = Session::create(ScriptEngineConfig::default(), &context).await?;
  eval_bundle(&session.vm_handle(), &bundle).await?;
  let collected = collect_tests(&session.vm_handle()).await?;
  Ok(Harness {
    session,
    collected,
    _bundle: bundle,
    _dir: dir,
  })
}

fn world(title: &str) -> TestWorldData {
  TestWorldData {
    page: None,
    context: None,
    request: None,
    browser: None,
    browser_name: "chromium".to_string(),
    headless: true,
    is_mobile: false,
    has_touch: false,
    base_url: None,
    use_options: serde_json::json!({}),
    expect: std::sync::Arc::default(),
    locks: Vec::new(),
    info: TestInfoData {
      title: title.to_string(),
      title_path: vec![title.to_string()],
      file: "invoke.test.ts".to_string(),
      line: 1,
      column: 1,
      retry: 0,
      worker_index: 0,
      parallel_index: 0,
      repeat_each_index: 0,
      timeout_ms: 30_000,
      expected_status: "passed".to_string(),
      tags: Vec::new(),
      output_dir: "/out".to_string(),
      snapshot_dir: "/snap".to_string(),
      snapshot_suffix: String::new(),
      project_name: Some("unit".to_string()),
      config: serde_json::Value::Null,
    },
  }
}

fn spec(idx: usize) -> RunTestSpec {
  RunTestSpec {
    test_idx: idx,
    modifiers: Vec::new(),
    hooks_before: Vec::new(),
    hooks_after: Vec::new(),
    source_label: "invoke.test.ts".to_string(),
  }
}

/// The spec for `title` with every suite modifier that applies to it,
/// outer scope first — the ancestor walk `ferridriver-testjs`'
/// `modifiers_for` does for a real run, minus the per-file filter (one
/// file per harness).
fn spec_with_modifiers(h: &Harness, title: &str) -> Result<RunTestSpec, String> {
  let idx = title_index(&h.collected, title)?;
  let mut scopes: Vec<Option<usize>> = vec![None];
  let mut chain: Vec<usize> = Vec::new();
  let mut cur = h.collected.tests[idx].suite;
  while let Some(i) = cur {
    chain.push(i);
    cur = h.collected.suites[i].parent;
  }
  chain.reverse();
  scopes.extend(chain.into_iter().map(Some));
  let modifiers = scopes
    .iter()
    .flat_map(|scope| {
      h.collected
        .modifiers
        .iter()
        .enumerate()
        .filter(move |(_, m)| m.suite == *scope)
        .map(|(i, _)| i)
    })
    .collect();
  Ok(RunTestSpec { modifiers, ..spec(idx) })
}

fn title_index(c: &CollectedTests, title: &str) -> Result<usize, String> {
  c.tests
    .iter()
    .position(|t| t.title == title)
    .ok_or_else(|| format!("no test titled `{title}`"))
}

#[tokio::test(flavor = "multi_thread")]
async fn fixtures_scalars_and_test_info() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test('scalars', async ({ browserName, headless, isMobile, hasTouch, testInfo }) => {
  if (browserName !== 'chromium') throw new Error('browserName: ' + browserName);
  if (headless !== true) throw new Error('headless');
  if (isMobile !== false) throw new Error('isMobile');
  if (hasTouch !== false) throw new Error('hasTouch');
  if (testInfo.title !== 'scalars') throw new Error('title: ' + testInfo.title);
  if (testInfo.workerIndex !== 0) throw new Error('workerIndex');
  if (testInfo.project.name !== 'unit') throw new Error('project');
  if (testInfo.expectedStatus !== 'passed') throw new Error('expectedStatus');
});

test('second arg is testInfo', async ({ browserName }, info) => {
  if (info.title !== 'second arg is testInfo') throw new Error('info arg: ' + info.title);
});
",
  )
  .await?;
  let bridge = Arc::new(MockBridge::default());
  let idx = title_index(&h.collected, "scalars")?;
  run_test(
    &h.session.vm_handle(),
    spec(idx),
    world("scalars"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect("scalars test passes");
  let idx = title_index(&h.collected, "second arg is testInfo")?;
  run_test(
    &h.session.vm_handle(),
    spec(idx),
    world("second arg is testInfo"),
    bridge,
  )
  .await
  .expect("info arg test passes");
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_modifiers_reach_the_bridge() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test('skips', async () => {
  test.skip(true, 'not here');
  throw new Error('unreachable');
});

test('fails expectedly', async () => {
  test.fail();
  throw new Error('intended');
});

test('slow and setTimeout', async () => {
  test.slow();
  test.setTimeout(90000);
});

test('conditional skip false path', async ({ browserName }) => {
  test.skip(browserName === 'firefox', 'firefox only');
});
",
  )
  .await?;

  let bridge = Arc::new(MockBridge::default());
  let err = run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "skips")?),
    world("skips"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect_err("skip aborts the body");
  assert!(
    err.message.contains(TEST_SKIP_SENTINEL),
    "sentinel missing: {}",
    err.message
  );
  assert!(bridge.state(|s| s.skipped));
  assert_eq!(bridge.state(|s| s.skip_reason.clone()), Some("not here".to_string()));

  let bridge = Arc::new(MockBridge::default());
  let err = run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "fails expectedly")?),
    world("fails expectedly"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect_err("body error propagates; worker inverts via expected_failure");
  assert!(err.message.contains("intended"));
  assert!(bridge.state(|s| s.expected_failure));

  let bridge = Arc::new(MockBridge::default());
  run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "slow and setTimeout")?),
    world("slow and setTimeout"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect("modifier-only body passes");
  assert!(bridge.state(|s| s.slow));
  assert_eq!(bridge.state(|s| s.timeout_override), Some(90_000));

  let bridge = Arc::new(MockBridge::default());
  run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "conditional skip false path")?),
    world("conditional skip false path"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect("false condition does not skip");
  assert!(!bridge.state(|s| s.skipped));
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn steps_nest_and_return_values() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test('steps', async () => {
  const v = await test.step('outer', async () => {
    await test.step('inner', async () => {});
    return 42;
  });
  if (v !== 42) throw new Error('step return: ' + v);
});

test('failing step', async () => {
  await test.step('boom', async () => {
    throw new Error('step exploded');
  });
});
",
  )
  .await?;

  let bridge = Arc::new(MockBridge::default());
  run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "steps")?),
    world("steps"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect("steps pass");
  let events = bridge.state(|s| s.step_events.clone());
  // Each step also reports where it was opened. The recorder has no
  // source map, so the position is the bundle's own — what matters is
  // that a step is located at all, and that the inner one is a
  // different line from the outer.
  assert_eq!(
    events,
    [
      "begin s1 `outer` parent=- at=bundle.js:3:23",
      "begin s2 `inner` parent=s1 at=bundle.js:4:14",
      "end s2 err=- status=Passed",
      "end s1 err=- status=Passed",
    ]
  );

  let bridge = Arc::new(MockBridge::default());
  let err = run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "failing step")?),
    world("failing step"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect_err("step error fails the test");
  assert!(err.message.contains("step exploded"), "got: {}", err.message);
  let events = bridge.state(|s| s.step_events.clone());
  assert_eq!(events.len(), 2);
  assert!(events[1].starts_with("end s1 err=") && events[1].contains("step exploded"));
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn test_info_attach_annotate_and_getters() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test('attaches', async ({ testInfo }) => {
  await testInfo.attach('positional', 'text/plain', Buffer.from('hello'), undefined);
  await testInfo.attach('bag', { body: 'world', contentType: 'text/x-custom' });
  if (testInfo.attachmentCount !== 2) throw new Error('count: ' + testInfo.attachmentCount);
  testInfo.annotate('issue', 'JIRA-9');
  const anns = testInfo.annotations;
  if (!Array.isArray(anns) || anns.length !== 1) throw new Error('annotations');
  if (anns[0].type !== 'issue' || anns[0].description !== 'JIRA-9') throw new Error('annotation shape');
  if (testInfo.outputPath('a', 'b.txt') !== '/out/a/b.txt') throw new Error('outputPath');
  // The bridge answers `/snap/<kind>/<name>`, so this also pins the
  // default kind Playwright applies when the bag omits it
  // (`worker/testInfo.ts:644`).
  if (testInfo.snapshotPath('x.png') !== '/snap/snapshot/x.png') throw new Error('snapshotPath: ' + testInfo.snapshotPath('x.png'));
  if (testInfo.snapshotPath('x.png', { kind: 'screenshot' }) !== '/snap/screenshot/x.png') throw new Error('snapshotPath kind: ' + testInfo.snapshotPath('x.png', { kind: 'screenshot' }));
});
",
  )
  .await?;

  let bridge = Arc::new(MockBridge::default());
  run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "attaches")?),
    world("attaches"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect("attach test passes");
  let atts = bridge.state(|s| s.attachments.clone());
  assert_eq!(atts.len(), 2);
  assert_eq!(atts[0].0, "positional");
  assert_eq!(atts[0].1, "text/plain");
  assert_eq!(atts[0].2, b"hello");
  assert_eq!(atts[1].0, "bag");
  assert_eq!(atts[1].1, "text/x-custom");
  assert_eq!(atts[1].2, b"world");
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_fixtures_setup_use_teardown_lifecycle() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

globalThis.log = [];

const extended = test.extend({
  greeting: async ({ browserName }, use) => {
    globalThis.log.push('setup greeting for ' + browserName);
    await use('hello from ' + browserName);
    globalThis.log.push('teardown greeting');
  },
  port: [4321, { option: true }],
});

extended('uses fixtures', async ({ greeting, port }) => {
  globalThis.log.push('body sees ' + greeting + ' port ' + port);
});

extended('port override', async ({ port }) => {
  globalThis.log.push('override port ' + port);
});

test('log probe', async () => {
  throw new Error('LOG:' + JSON.stringify(globalThis.log));
});
",
  )
  .await?;

  let bridge = Arc::new(MockBridge::default());
  run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "uses fixtures")?),
    world("uses fixtures"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect("fixture test passes");

  let mut w = world("port override");
  w.use_options = serde_json::json!({ "port": 9999 });
  run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "port override")?),
    w,
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect("override test passes");

  let err = run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "log probe")?),
    world("log probe"),
    bridge,
  )
  .await
  .expect_err("probe throws the log");
  let msg = &err.message;
  assert!(msg.contains("setup greeting for chromium"), "log: {msg}");
  assert!(msg.contains("body sees hello from chromium port 4321"), "log: {msg}");
  assert!(msg.contains("teardown greeting"), "log: {msg}");
  assert!(msg.contains("override port 9999"), "log: {msg}");
  // Teardown ran right after the body, before the next test started.
  let teardown_pos = msg.find("teardown greeting").expect("teardown in log");
  let next_test = msg.find("override port").expect("next test in log");
  assert!(teardown_pos < next_test, "teardown must precede the next test: {msg}");
  assert_eq!(msg.matches("setup greeting").count(), 1, "greeting set up once: {msg}");
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn worker_scoped_fixtures_cache_across_tests() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

globalThis.workerLog = [];

const extended = test.extend({
  server: [
    async ({}, use) => {
      globalThis.workerLog.push('worker setup');
      await use('srv-' + globalThis.workerLog.length);
      globalThis.workerLog.push('worker teardown');
    },
    { scope: 'worker' },
  ],
});

extended('first', async ({ server }) => {
  globalThis.workerLog.push('first got ' + server);
});

extended('second', async ({ server }) => {
  globalThis.workerLog.push('second got ' + server);
});

test('probe', async () => {
  throw new Error('LOG:' + JSON.stringify(globalThis.workerLog));
});
",
  )
  .await?;

  let bridge = Arc::new(MockBridge::default());
  for title in ["first", "second"] {
    run_test(
      &h.session.vm_handle(),
      spec(title_index(&h.collected, title)?),
      world(title),
      Arc::<MockBridge>::clone(&bridge),
    )
    .await
    .unwrap_or_else(|e| panic!("{title} failed: {}", e.message));
  }
  teardown_worker_fixtures(&h.session.vm_handle())
    .await
    .expect("worker teardown");
  let err = run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "probe")?),
    world("probe"),
    bridge,
  )
  .await
  .expect_err("probe throws the log");
  let msg = &err.message;
  assert_eq!(msg.matches("worker setup").count(), 1, "one setup: {msg}");
  assert!(msg.contains("first got srv-1"), "log: {msg}");
  assert!(msg.contains("second got srv-1"), "log: {msg}");
  assert_eq!(msg.matches("worker teardown").count(), 1, "one teardown: {msg}");
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn each_hooks_run_around_the_body_and_share_fixtures() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

globalThis.hookLog = [];

test.beforeEach(async ({ browserName }) => {
  globalThis.hookLog.push('before ' + browserName);
});

test.afterEach(async () => {
  globalThis.hookLog.push('after');
});

test('body', async () => {
  globalThis.hookLog.push('body');
});

test('failing body', async () => {
  globalThis.hookLog.push('failing body');
  throw new Error('body failed');
});

test('probe', async () => {
  throw new Error('LOG:' + JSON.stringify(globalThis.hookLog));
});
",
  )
  .await?;

  let hooks_before = vec![0usize];
  let hooks_after = vec![1usize];
  let bridge = Arc::new(MockBridge::default());

  let mut s0 = spec(title_index(&h.collected, "body")?);
  s0.hooks_before = hooks_before.clone();
  s0.hooks_after = hooks_after.clone();
  run_test(
    &h.session.vm_handle(),
    s0,
    world("body"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect("hooked test passes");

  let mut s1 = spec(title_index(&h.collected, "failing body")?);
  s1.hooks_before = hooks_before;
  s1.hooks_after = hooks_after;
  let err = run_test(
    &h.session.vm_handle(),
    s1,
    world("failing body"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect_err("body failure propagates");
  assert!(err.message.contains("body failed"));

  let err = run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "probe")?),
    world("probe"),
    bridge,
  )
  .await
  .expect_err("probe throws the log");
  let msg = &err.message;
  assert!(
    msg.contains(r#"["before chromium","body","after","before chromium","failing body","after"#),
    "afterEach must run on failure too: {msg}"
  );
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn each_arg_reaches_the_body() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test.each([
  { name: 'Alice', n: 1 },
  { name: 'Bob', n: 2 },
])('row $name', async ({ browserName }, row) => {
  if (typeof row.n !== 'number') throw new Error('row not passed');
  if (row.name === 'Bob' && row.n !== 2) throw new Error('wrong row');
});
",
  )
  .await?;
  let bridge = Arc::new(MockBridge::default());
  for title in ["row Alice", "row Bob"] {
    run_test(
      &h.session.vm_handle(),
      spec(title_index(&h.collected, title)?),
      world(title),
      Arc::<MockBridge>::clone(&bridge),
    )
    .await
    .unwrap_or_else(|e| panic!("{title} failed: {}", e.message));
  }
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn factory_that_never_calls_use_is_an_error() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

const extended = test.extend({
  broken: async ({}, use) => {
    return 'never used';
  },
});

extended('needs broken', async ({ broken }) => {});
",
  )
  .await?;
  let bridge = Arc::new(MockBridge::default());
  let err = run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "needs broken")?),
    world("needs broken"),
    bridge,
  )
  .await
  .expect_err("factory without use() must fail");
  assert!(
    err.message.contains("finished without calling use()"),
    "got: {}",
    err.message
  );
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn snapshot_matchers_cross_the_bridge() -> TestResult {
  let h = harness(
    r"import { test, expect } from '@ferridriver/test';

test('value snapshot', async () => {
  await expect('rendered output').toMatchSnapshot('greeting');
  await expect('auto named').toMatchSnapshot();
});
",
  )
  .await?;
  let bridge = Arc::new(MockBridge::default());
  run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "value snapshot")?),
    world("value snapshot"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect("snapshot test passes");
  let calls = bridge.state(|s| s.snapshot_calls.clone());
  assert_eq!(calls, ["text value name=greeting", "text value name=<auto>"]);
  Ok(())
}

/// A first parameter naming nothing is Playwright's load error, not an
/// `undefined` the body then fails on somewhere unrelated
/// (`common/fixtures.ts:250-256` via `common/poolBuilder.ts:66-71`).
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_first_parameter_name_is_reported_by_name() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test('asks for nothing anyone registered', async ({ deployment }) => {
  if (deployment !== undefined) throw new Error('unreachable');
});
",
  )
  .await?;
  let err = run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "asks for nothing anyone registered")?),
    world("asks for nothing anyone registered"),
    Arc::new(MockBridge::default()),
  )
  .await
  .expect_err("an unknown parameter must fail the test");
  assert_eq!(err.message, "Test has unknown parameter \"deployment\".");
  Ok(())
}

/// A hook is checked too, and the message names the hook the way
/// Playwright does.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_hook_parameter_names_the_hook() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test.beforeEach(async ({ notAFixture }) => { void notAFixture; });

test('body is fine', async ({ browserName }) => { void browserName; });
",
  )
  .await?;
  let mut s = spec(title_index(&h.collected, "body is fine")?);
  s.hooks_before = h
    .collected
    .hooks
    .iter()
    .enumerate()
    .filter(|(_, hook)| hook.kind == "beforeEach")
    .map(|(i, _)| i)
    .collect();
  assert!(!s.hooks_before.is_empty(), "the beforeEach must be collected");
  let err = run_test(
    &h.session.vm_handle(),
    s,
    world("body is fine"),
    Arc::new(MockBridge::default()),
  )
  .await
  .expect_err("an unknown hook parameter must fail the test");
  assert_eq!(err.message, "beforeEach hook has unknown parameter \"notAFixture\".");
  Ok(())
}

/// A built-in the world in hand does not carry is still a known name.
/// A `beforeAll` world has no `page`; answering "unknown parameter" for
/// it would be a worse lie than the `undefined` this check replaces.
#[tokio::test(flavor = "multi_thread")]
async fn a_builtin_absent_from_this_world_is_not_an_unknown_parameter() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test('names a built-in this world lacks', async ({ page }) => {
  if (page !== undefined) throw new Error('this world carries no page');
});
",
  )
  .await?;
  run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "names a built-in this world lacks")?),
    world("names a built-in this world lacks"),
    Arc::new(MockBridge::default()),
  )
  .await
  .expect("a built-in name must pass the check whatever this world carries");
  Ok(())
}

/// And a registered custom fixture passes, so the check cannot be
/// passing everything or failing everything.
#[tokio::test(flavor = "multi_thread")]
async fn a_registered_fixture_passes_the_check() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

const t = test.extend({ deployment: async ({}, use) => { await use('staging'); } });

t('asks for what it registered', async ({ deployment }) => {
  if (deployment !== 'staging') throw new Error('deployment: ' + String(deployment));
});
",
  )
  .await?;
  run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "asks for what it registered")?),
    world("asks for what it registered"),
    Arc::new(MockBridge::default()),
  )
  .await
  .expect("a registered fixture resolves");
  Ok(())
}

/// `test.skip(callback)` at describe scope: the callback is kept, then
/// evaluated per test with THAT test's fixtures, and its truthy return
/// skips the test. Playwright's `suite._modifiers`
/// (`common/testType.ts:232`, evaluated at `worker/workerMain.ts:545`).
#[tokio::test(flavor = "multi_thread")]
async fn a_describe_scope_callback_modifier_skips_with_its_fixtures() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test.describe('group', () => {
  test.skip(({ browserName }) => browserName === 'chromium', 'chromium only');
  test('is skipped', async () => { throw new Error('body must not run'); });
});
",
  )
  .await?;
  let bridge = Arc::new(MockBridge::default());
  let err = run_test(
    &h.session.vm_handle(),
    spec_with_modifiers(&h, "is skipped")?,
    world("is skipped"),
    Arc::<MockBridge>::clone(&bridge),
  )
  .await
  .expect_err("the modifier must abort the test");
  assert!(
    err.message.contains(TEST_SKIP_SENTINEL),
    "expected the skip sentinel, got: {}",
    err.message
  );
  assert!(bridge.state(|s| s.skipped), "the bridge must be told it is a skip");
  Ok(())
}

/// The same modifier whose callback answers false leaves the test alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_falsy_callback_modifier_runs_the_test() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test.describe('group', () => {
  test.skip(({ browserName }) => browserName === 'firefox', 'firefox only');
  test('runs', async ({ browserName }) => {
    if (browserName !== 'chromium') throw new Error('browserName: ' + browserName);
  });
});
",
  )
  .await?;
  run_test(
    &h.session.vm_handle(),
    spec_with_modifiers(&h, "runs")?,
    world("runs"),
    Arc::new(MockBridge::default()),
  )
  .await
  .expect("a false condition must not skip");
  Ok(())
}

/// A modifier reaches the bridge for the non-aborting kinds too.
#[tokio::test(flavor = "multi_thread")]
async fn callback_modifiers_cover_fail_and_slow() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test.describe('failing', () => {
  test.fail(() => true, 'known bad');
  test('expected to fail', async () => {});
});

test.describe('slow', () => {
  test.slow(() => true);
  test('is slow', async () => {});
});
",
  )
  .await?;
  let failing = Arc::new(MockBridge::default());
  run_test(
    &h.session.vm_handle(),
    spec_with_modifiers(&h, "expected to fail")?,
    world("expected to fail"),
    Arc::<MockBridge>::clone(&failing),
  )
  .await
  .expect("fail does not abort the body");
  assert!(failing.state(|s| s.expected_failure), "fail must flip the expectation");

  let slow = Arc::new(MockBridge::default());
  run_test(
    &h.session.vm_handle(),
    spec_with_modifiers(&h, "is slow")?,
    world("is slow"),
    Arc::<MockBridge>::clone(&slow),
  )
  .await
  .expect("slow does not abort the body");
  assert!(slow.state(|s| s.slow), "slow must reach the bridge");
  Ok(())
}

/// A callback inside a running test is refused with Playwright's own
/// message: the fixtures it would read are already resolved by then, so
/// accepting it would silently do nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_callback_modifier_inside_a_test_body_is_refused() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test('uses a callback at the wrong scope', async () => {
  test.skip(() => true, 'nope');
});
",
  )
  .await?;
  let err = run_test(
    &h.session.vm_handle(),
    spec(title_index(&h.collected, "uses a callback at the wrong scope")?),
    world("uses a callback at the wrong scope"),
    Arc::new(MockBridge::default()),
  )
  .await
  .expect_err("a callback is not valid inside a test body");
  assert!(
    err
      .message
      .contains("test.skip() with a function can only be called inside describe block"),
    "expected Playwright's message, got: {}",
    err.message
  );
  Ok(())
}

/// The static form at describe scope annotates the suite instead of
/// throwing "can only be called while a test is running", and a falsy
/// condition registers nothing at all.
#[tokio::test(flavor = "multi_thread")]
async fn the_static_form_at_describe_scope_annotates_the_suite() -> TestResult {
  let h = harness(
    r"import { test } from '@ferridriver/test';

test.describe('annotated', () => {
  test.skip(true, 'not yet');
  test('a', async () => {});
});

test.describe('untouched', () => {
  test.skip(false, 'never');
  test('b', async () => {});
});
",
  )
  .await?;
  let suite_of = |title: &str| -> Result<_, String> {
    let t = &h.collected.tests[title_index(&h.collected, title)?];
    Ok(t.suite.map_or_default(|i| h.collected.suites[i].annotations.clone()))
  };
  let annotated = suite_of("a")?;
  assert!(
    annotated
      .iter()
      .any(|a| a.kind == "skip" && a.value.as_deref() == Some("not yet")),
    "expected a skip annotation carrying its reason, got: {annotated:?}"
  );
  let unannotated = suite_of("b")?;
  assert!(
    unannotated.is_empty(),
    "a falsy condition must leave no annotation: {unannotated:?}"
  );
  Ok(())
}
