use super::collect::collect_registry;
use super::invoke::{HookArg, JsArg, PickleStepArg, StepOutcome, invoke_hook, invoke_step};
use super::set_default_timeout_if_unset;
use super::world::{ScenarioSpec, begin_scenario, end_scenario};

use std::sync::Arc;
use std::time::Duration;

use ferridriver_test::host::{InfoBridge, TestInfoData, TestWorldData};
use ferridriver_test::model::{TestInfo, TestModifiers};

use crate::engine::{ExtensionHost, RunContext, ScriptEngineConfig, Session};

async fn bdd_session_from_source(source: &str) -> (Session, Arc<crate::bundle::CompiledBundle>) {
  let bundle = Arc::new(
    crate::bundle::compile_bundled_source(source, "steps.ts", None)
      .await
      .expect("compile steps"),
  );
  let ctx = RunContext {
    vars: Arc::new(crate::vars::InMemoryVars::new()),
    script_root: std::path::PathBuf::from("."),
    artifacts: None,
    page: None,
    browser_context: None,
    request: None,
    browser: None,
    extensions: Vec::new(),
    host: ExtensionHost::Bdd,
    caps: crate::engine::ScriptCaps::default(),
    session: None,
  };
  let session = Session::create(ScriptEngineConfig::default(), &ctx)
    .await
    .expect("create session");
  crate::bundle::eval_bundle(&session.vm_handle(), &bundle)
    .await
    .expect("eval steps");
  (session, bundle)
}

fn dummy_bridge(session: &Session, bundle: &Arc<crate::bundle::CompiledBundle>) -> Arc<InfoBridge> {
  let cwd = Arc::new(std::path::PathBuf::from("."));
  Arc::new(InfoBridge::new(
    Arc::new(TestInfo::new_anonymous()),
    Arc::new(TestModifiers::default()),
    Arc::new(session.deadline()),
    Arc::new(crate::bundle::BundleSourceMap::new(
      Arc::clone(bundle),
      Arc::from(cwd.as_path()),
    )),
    Arc::from(cwd.as_path()),
    Duration::from_secs(30),
    Vec::new(),
  ))
}

const PLAYWRIGHT_BDD_TEST_SRC: &str = r"
    import { createBdd, DataTable, defineBddConfig, cucumberReporter } from 'playwright-bdd';
    import { test } from '@ferridriver/test';

    const out1 = defineBddConfig({});
    const out2 = defineBddConfig({ outputDir: 'custom-gen' });
    const repJson = cucumberReporter('json', { outputFile: 'out.json' });
    const repMsg = cucumberReporter('message');
    const repHtml = cucumberReporter('html', { outputFile: 'r.html' });

    const base = createBdd();
    base.Given('config check', async function ({ $tags, $uri, $step, $testInfo, $test, $workerInfo }) {
      this.attach(JSON.stringify({
        out1, out2, repJson, repMsg, repHtml,
        hasAliases: typeof base.BeforeScenario === 'function'
          && typeof base.AfterScenario === 'function'
          && typeof base.BeforeWorker === 'function'
          && typeof base.AfterWorker === 'function',
        hasDataTable: typeof DataTable === 'function',
        tags: $tags,
        uri: $uri,
        stepTitle: $step.title,
        sameTestInfo: $testInfo === this.testInfo,
        hasTest: typeof $test === 'function',
        workerIndex: $workerInfo.workerIndex,
      }), 'application/json');
    });

    const custom = test.extend({
      myWorld: async ({}, use) => {
        await use({ prefix: 'W:', seen: [] });
      },
    });
    const worldBdd = createBdd(custom, { worldFixture: 'myWorld' });
    worldBdd.When('world step {int}', function (n) {
      this.seen.push(this.prefix + n);
      return this.seen.join(',');
    });
    worldBdd.Then('verify world', function () {
      if (this.seen[0] !== 'W:7') throw new Error('unexpected: ' + JSON.stringify(this.seen));
    });
  ";

#[tokio::test]
async fn playwright_bdd_native_module_exports_and_create_bdd_defaults() {
  let (session, bundle) = bdd_session_from_source(PLAYWRIGHT_BDD_TEST_SRC).await;
  let vm = session.vm_handle();
  let reg = collect_registry(&vm).await.unwrap();
  assert_eq!(reg.steps.len(), 3);
  assert_eq!(reg.steps[0].fixture_set, Some(0));
  assert!(reg.steps[0].line > 0, "call-site line must be captured");

  let world = TestWorldData {
    info: TestInfoData {
      title: "my scenario".into(),
      file: "features/demo.feature".into(),
      tags: vec!["@smoke".into()],
      worker_index: 3,
      parallel_index: 1,
      ..TestInfoData::default()
    },
    ..TestWorldData::default()
  };

  begin_scenario(
    &vm,
    ScenarioSpec {
      world,
      parameters: serde_json::Value::Null,
      fixture_set: reg.steps[1].fixture_set.unwrap(),
      requested: vec![
        "$tags".into(),
        "$uri".into(),
        "$step".into(),
        "$testInfo".into(),
        "$test".into(),
        "$workerInfo".into(),
        "myWorld".into(),
      ],
      source_label: bundle.module_name.clone(),
    },
    dummy_bridge(&session, &bundle),
  )
  .await
  .unwrap();

  invoke_step(
    &vm,
    0,
    vec![],
    None,
    None,
    Some("config check".into()),
    bundle.module_name.clone(),
  )
  .await
  .unwrap();
  invoke_step(
    &vm,
    1,
    vec![JsArg::Int(7)],
    None,
    None,
    Some("world step 7".into()),
    bundle.module_name.clone(),
  )
  .await
  .unwrap();
  invoke_step(
    &vm,
    2,
    vec![],
    None,
    None,
    Some("verify world".into()),
    bundle.module_name.clone(),
  )
  .await
  .unwrap();

  let atts = end_scenario(&vm).await.unwrap();
  assert_eq!(atts.len(), 1);
  let payload: serde_json::Value = serde_json::from_slice(&atts[0].bytes).unwrap();
  assert_eq!(payload["out1"], ".features-gen");
  assert_eq!(payload["out2"], "custom-gen");
  assert_eq!(payload["repJson"][0], "cucumber-json");
  assert_eq!(payload["repMsg"][0], "messages");
  assert_eq!(payload["repHtml"][0], "html");
  assert_eq!(payload["hasAliases"], true);
  assert_eq!(payload["hasDataTable"], true);
  assert_eq!(payload["tags"], serde_json::json!(["@smoke"]));
  assert_eq!(payload["uri"], "features/demo.feature");
  assert_eq!(payload["stepTitle"], "config check");
  assert_eq!(payload["sameTestInfo"], true);
  assert_eq!(payload["hasTest"], true);
  assert_eq!(payload["workerIndex"], 3);
}

const CUCUMBER_PARITY_TEST_SRC: &str = r"
    import {
      Given, Before, After, BeforeStep, defineParameterType,
      setWorldConstructor, setDefinitionFunctionWrapper, World, DataTable,
    } from '@cucumber/cucumber';

    class CustomWorld extends World {
      constructor(options) {
        super(options);
        this.hadAttachInCtor = typeof options.attach === 'function';
        this.hadLinkInCtor = typeof options.link === 'function';
        this.factor = options.parameters.factor || 1;
      }
    }
    setWorldConstructor(CustomWorld);

    defineParameterType({
      name: 'coord',
      regexp: [/(\d+),(\d+)/i, /(\d+):(\d+)/],
      transformer(x, y) {
        return { x: Number(x) * this.factor, y: Number(y) * this.factor };
      },
    });

    setDefinitionFunctionWrapper((fn) => {
      return async function (...args) {
        this.wrappedCount = (this.wrappedCount || 0) + 1;
        return await fn.apply(this, args);
      };
    });

    Before({ name: 'setup-hook', order: -5 }, async function (info) {
      if ('result' in info) throw new Error('Before must omit result');
      if (this.pickle !== undefined) throw new Error('world must not be polluted with pickle');
    });

    BeforeStep({ name: 'step-hook', order: 1 }, async function ({ pickleStep, testStepId, $step }) {
      this.lastStepHook = `${pickleStep.keyword}${pickleStep.text}|${testStepId}|${$step.title}`;
    });

    After({ name: 'teardown-hook', order: 2 }, async function (info) {
      if (info.result.status !== 'PASSED') throw new Error('expected PASSED');
      if (this.result !== undefined) throw new Error('world must not be polluted with result');
    });

    Given(/^case insensitive$/i, async function (coord, table) {
      const p = this.attach('payload', { mediaType: 'text/plain', fileName: 'note.txt' });
      if (!p || typeof p.then !== 'function') throw new Error('attach must return a Promise');
      await p;
      this.link('https://example.com', 'docs');
      const bad = new DataTable([['a', 'b', 'c']]);
      let threw = false;
      try { bad.rowsHash(); } catch (e) { threw = e.message.includes('exactly 2 columns'); }
      if (!threw) throw new Error('rowsHash should throw on 3-column row');
      const rh = table.rowsHash();
      this.attach(JSON.stringify({
        coord,
        rh,
        hadAttachInCtor: this.hadAttachInCtor,
        hadLinkInCtor: this.hadLinkInCtor,
        wrappedCount: this.wrappedCount,
        lastStepHook: this.lastStepHook,
      }), 'application/json');
    });
  ";

#[tokio::test]
async fn cucumber_parity_regexp_flags_param_types_world_attach_link_and_datatable() {
  let (session, bundle) = bdd_session_from_source(CUCUMBER_PARITY_TEST_SRC).await;
  let vm = session.vm_handle();
  let reg = collect_registry(&vm).await.unwrap();
  assert_eq!(reg.steps[0].pattern, "(?i:^case insensitive$)");
  assert_eq!(reg.param_types[0].regexp, r"(?i:(\d+),(\d+))|(\d+):(\d+)");
  assert_eq!(reg.hooks[0].name.as_deref(), Some("setup-hook"));
  assert_eq!(reg.hooks[0].order, Some(-5));
  assert_eq!(reg.hooks[1].name.as_deref(), Some("step-hook"));
  assert_eq!(reg.hooks[1].order, Some(1));

  begin_scenario(
    &vm,
    ScenarioSpec {
      world: TestWorldData::default(),
      parameters: serde_json::json!({ "factor": 10 }),
      fixture_set: 0,
      requested: vec![],
      source_label: bundle.module_name.clone(),
    },
    dummy_bridge(&session, &bundle),
  )
  .await
  .unwrap();

  let before_arg = HookArg {
    name: "s".into(),
    uri: "a.feature".into(),
    ..HookArg::default()
  };
  assert_eq!(
    invoke_hook(&vm, 0, Some(&before_arg), &bundle.module_name)
      .await
      .unwrap(),
    StepOutcome::Passed
  );

  let before_step_arg = HookArg {
    name: "s".into(),
    uri: "a.feature".into(),
    pickle_step: Some(PickleStepArg {
      text: "case insensitive".into(),
      keyword: "Given ".into(),
    }),
    test_step_id: Some("step-0".into()),
    ..HookArg::default()
  };
  assert_eq!(
    invoke_hook(&vm, 1, Some(&before_step_arg), &bundle.module_name)
      .await
      .unwrap(),
    StepOutcome::Passed
  );

  let outcome = invoke_step(
    &vm,
    0,
    vec![JsArg::Custom {
      type_name: "coord".into(),
      groups: vec!["2".into(), "3".into()],
    }],
    Some(vec![vec!["k".into(), "v".into()]]),
    None,
    Some("case insensitive".into()),
    bundle.module_name.clone(),
  )
  .await
  .unwrap();
  assert_eq!(outcome, StepOutcome::Passed);

  let after_arg = HookArg {
    name: "s".into(),
    uri: "a.feature".into(),
    status: Some("PASSED".into()),
    duration_ns: Some(1_500_000_000),
    ..HookArg::default()
  };
  assert_eq!(
    invoke_hook(&vm, 2, Some(&after_arg), &bundle.module_name)
      .await
      .unwrap(),
    StepOutcome::Passed
  );

  let atts = end_scenario(&vm).await.unwrap();
  assert_eq!(atts.len(), 3);
  assert_eq!(atts[0].file_name.as_deref(), Some("note.txt"));
  assert_eq!(atts[1].media_type, "text/uri-list");
  assert_eq!(atts[1].file_name.as_deref(), Some("docs"));
  assert_eq!(atts[1].bytes, b"https://example.com");
  let payload: serde_json::Value = serde_json::from_slice(&atts[2].bytes).unwrap();
  assert_eq!(payload["coord"], serde_json::json!({ "x": 20, "y": 30 }));
  assert_eq!(payload["rh"], serde_json::json!({ "k": "v" }));
  assert_eq!(payload["hadAttachInCtor"], true);
  assert_eq!(payload["hadLinkInCtor"], true);
  assert_eq!(payload["wrappedCount"], 3);
  assert_eq!(
    payload["lastStepHook"],
    "Given case insensitive|step-0|case insensitive"
  );
}

#[tokio::test]
async fn skip_and_timeout_seeding_work_in_sync_async_steps_and_hooks() {
  let src = r"
    import { Given, Before, setDefaultTimeout } from '@cucumber/cucumber';
    Before(function () { this.skip(); });
    Given('sync test skip', function ({ testInfo }) { testInfo.skip(true, 'nope'); });
    Given('hook pending', function () { return 'pending'; });
  ";
  let (session, bundle) = bdd_session_from_source(src).await;
  let vm = session.vm_handle();
  set_default_timeout_if_unset(&vm, 12345).await.unwrap();
  assert_eq!(collect_registry(&vm).await.unwrap().default_timeout_ms, 12345);

  begin_scenario(
    &vm,
    ScenarioSpec {
      world: TestWorldData::default(),
      parameters: serde_json::Value::Null,
      fixture_set: 0,
      requested: vec![],
      source_label: bundle.module_name.clone(),
    },
    dummy_bridge(&session, &bundle),
  )
  .await
  .unwrap();

  assert_eq!(
    invoke_hook(&vm, 0, None, &bundle.module_name).await.unwrap(),
    StepOutcome::Skipped
  );
  assert_eq!(
    invoke_step(&vm, 0, vec![], None, None, None, bundle.module_name.clone())
      .await
      .unwrap(),
    StepOutcome::Skipped
  );
  assert_eq!(
    invoke_step(&vm, 1, vec![], None, None, None, bundle.module_name.clone())
      .await
      .unwrap(),
    StepOutcome::Pending
  );
  let _ = end_scenario(&vm).await.unwrap();
}
