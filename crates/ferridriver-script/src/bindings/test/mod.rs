//! Playwright-shaped test registration surface for the shared `QuickJS`
//! engine (`import { test, describe, expect } from '@ferridriver/test'`).
//!
//! `test`/`describe` and every modifier (`skip`/`fixme`/`fail`/`slow`/
//! `only`/`each`/`use`/`extend`/hooks) are native Rust functions — no JS
//! glue. Registrations land in a Rust `TestRegistry` held as context
//! userdata (single-threaded VM, `RefCell`). Test bodies are kept as
//! `Persistent` functions; the test-runner glue crate snapshots the
//! registry after the bundled test module evaluates ([`collect_tests`])
//! and invokes bodies by registration index — the same architecture the
//! BDD step surface uses ([`super::bdd`]).
//!
//! No business logic here: filtering, retries, worker scheduling and
//! reporting all stay in the `ferridriver-test` core.

mod builders;
mod collect;
mod registry;
mod runner;
mod step;

use std::cell::RefCell;

use rquickjs::{Ctx, Function, Object, Value};

use crate::bindings::convert::ferri_throw;
use crate::bindings::registry::throw_script_error;
use crate::error::ScriptError;

pub use collect::{
  CollectedFileAnnotation, CollectedFileConfigure, CollectedFileUse, CollectedFixture, CollectedModifier,
  CollectedSuite, CollectedTest, CollectedTestHook, CollectedTests, collect_tests,
};
pub use registry::{CollectedAnnotation, CollectedSuiteMode, TEST_SKIP_SENTINEL, base_is_sealed, seal_base_fixtures};
pub(crate) use registry::{TestRegistry, current_bridge, destructured_keys, fixture_set_of, with_test_registry};
pub(crate) use runner::{resolve_custom_fixtures, teardown_test_fixtures};
pub use runner::{run_script_test, run_standalone_hook, run_test, teardown_worker_fixtures};
pub(crate) use step::{
  clear_current_test, current_world_object, fixture_set_table, fixture_table, registration_count, registrations_since,
  registry_marks, set_current_test,
};

use builders::{make_describe_object, make_test_object};
use registry::{BASE_FIXTURE_SET, TestRegistryUserData, define_fixtures, merge_tests};

/// Install the Playwright-shaped test surface: the `TestRegistry`
/// userdata plus the base `test` / `describe` objects and `mergeTests`
/// on the `ferridriver` global (consumed by the `@ferridriver/test`
/// native module — they are NOT bare globals). Idempotent; called once
/// at `Session::create`, for EVERY host: a fixture chain an extension
/// or a step file builds must exist wherever it is imported, and only
/// the Test host consumes what registering leaves behind.
///
/// # Errors
///
/// When building the `test`/`describe` objects, installing `defineConfig`,
/// or setting a property on `ferridriver` or the globals fails.
pub fn install_test(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
  if ctx.userdata::<TestRegistryUserData>().is_some() {
    return Ok(());
  }
  let _ = ctx.store_userdata(TestRegistryUserData(RefCell::new(TestRegistry::new())));

  let test = make_test_object(ctx, BASE_FIXTURE_SET)?;
  let describe = make_describe_object(ctx)?;
  let fd = crate::bindings::runtime::ensure_ferridriver(ctx)?;
  // Playwright exports the unextended root as `_baseTest`; it is this
  // very object, not a copy, so `mergeTests(_baseTest, x)` sees the
  // shared ancestor it has to dedup against.
  //
  // Both are read-only: they ARE the base chain's identity, and an
  // importer links to the object it found here. Letting a package
  // reassign either would give it a way to look like it had replaced
  // the base chain while every module that already imported kept the
  // original — the failure `defineFixtures` exists to avoid.
  fd.prop("baseTest", rquickjs::object::Property::from(test.clone()).enumerable())?;
  fd.prop("test", rquickjs::object::Property::from(test).enumerable())?;
  fd.set("describe", describe)?;
  fd.set("mergeTests", Function::new(ctx.clone(), merge_tests)?)?;
  crate::bindings::define_config::install(ctx)?;
  fd.set("selectors", make_selectors_object(ctx)?)?;
  let define_fixtures_fn = Function::new(ctx.clone(), define_fixtures)?;
  define_fixtures_fn.set_name("defineFixtures")?;
  ctx.globals().set("defineFixtures", define_fixtures_fn.clone())?;
  fd.set("defineFixtures", define_fixtures_fn)?;
  Ok(())
}

/// Playwright's `selectors`
/// (`packages/playwright-core/src/client/selectors.ts`): `register(name,
/// script, options)` and `setTestIdAttribute(attributeName)`.
///
/// Both rules are core's — the registry, the duplicate-name message, the
/// `Function | string | { path, content }` lowering — so this only
/// decides which of those shapes the caller passed.
fn make_selectors_object<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Object<'js>> {
  let obj = Object::new(ctx.clone())?;

  let register = Function::new(
    ctx.clone(),
    |ctx: Ctx<'js>, name: String, script: Value<'js>, options: rquickjs::function::Opt<Object<'js>>| {
      let lowered = if let Some(func) = script.as_function() {
        let source: String = func
          .as_object()
          .ok_or_else(|| {
            throw_script_error(
              &ctx,
              &ScriptError::internal("selectors.register: script must be a function".to_string()),
            )
          })?
          .get::<_, Function<'js>>("toString")?
          .call((rquickjs::function::This(func.clone()),))?;
        ferridriver::selectors::SelectorScript::Function(source)
      } else if let Some(source) = script.as_string() {
        ferridriver::selectors::SelectorScript::Source(source.to_string()?)
      } else if let Some(bag) = script.as_object() {
        match (
          bag.get::<_, Option<String>>("content")?,
          bag.get::<_, Option<String>>("path")?,
        ) {
          (Some(content), _) => ferridriver::selectors::SelectorScript::Source(content),
          (None, Some(path)) => {
            crate::bindings::convert::readable(&ctx, std::path::Path::new(&path))?;
            ferridriver::selectors::SelectorScript::Path(std::path::PathBuf::from(path))
          },
          (None, None) => {
            return Err(throw_script_error(
              &ctx,
              &ScriptError::internal("Either path or content property must be present".to_string()),
            ));
          },
        }
      } else {
        return Err(throw_script_error(
          &ctx,
          &ScriptError::internal(
            "selectors.register: script must be a function, a string, or { path } / { content }".to_string(),
          ),
        ));
      };

      let content_script = options
        .0
        .map(|o| o.get::<_, Option<bool>>("contentScript"))
        .transpose()?
        .flatten()
        .unwrap_or(false);
      let source = ferridriver::selectors::evaluation_script(&lowered).map_err(|e| ferri_throw(&ctx, &e))?;
      ferridriver::selectors::register_selector_engine(&name, &source, content_script)
        .map_err(|e| ferri_throw(&ctx, &e))?;
      // Playwright's `register` is `Promise<void>`; a suite may `.then`
      // it, so hand back a real promise rather than `undefined`.
      let (promise, resolve, _reject) = rquickjs::Promise::new(&ctx)?;
      resolve.call::<_, ()>(())?;
      Ok::<_, rquickjs::Error>(promise)
    },
  )?;
  obj.set("register", register)?;

  let set_test_id_attribute = Function::new(ctx.clone(), |name: String| {
    ferridriver::selectors::set_default_test_id_attribute(&name);
  })?;
  obj.set("setTestIdAttribute", set_test_id_attribute)?;
  Ok(obj)
}

#[cfg(test)]
mod tests {
  use std::sync::{Arc, Mutex};

  use ferridriver_test::host::{
    AriaExpectation, BridgeFuture, RunTestSpec, SnapshotTarget, TestHostBridge, TestWorldData,
  };
  use ferridriver_test::step::{StepDriver, StepFuture, StepOutcome, StepSpec, StepStarted};

  use super::*;
  use crate::bundle::{bundle_and_compile_named, eval_bundle};
  use crate::engine::{ExtensionHost, RunContext, ScriptCaps, ScriptEngineConfig, Session};

  #[derive(Default)]
  struct MiniBridge {
    skipped: Mutex<bool>,
    skip_reason: Mutex<Option<String>>,
    expected_failure: Mutex<bool>,
    slow: Mutex<bool>,
    annotations: Mutex<Vec<(String, Option<String>)>>,
  }

  impl StepDriver for MiniBridge {
    fn begin_step(&self, _spec: StepSpec) -> StepFuture<'_, StepStarted> {
      Box::pin(async {
        StepStarted {
          step_id: "s".into(),
          location: None,
          boxed_stack: Vec::new(),
          title_path: Vec::new(),
        }
      })
    }
    fn end_step(&self, _step_id: String, _outcome: StepOutcome) -> StepFuture<'_, ()> {
      Box::pin(async {})
    }
  }

  impl TestHostBridge for MiniBridge {
    fn attach(&self, _: String, _: String, _: Vec<u8>, _: Option<String>) -> BridgeFuture<()> {
      Box::pin(async {})
    }
    fn attachment_count(&self) -> usize {
      0
    }
    fn annotate(&self, kind: String, description: Option<String>) {
      self.annotations.lock().expect("lock").push((kind, description));
    }
    fn annotations(&self) -> Vec<(String, Option<String>)> {
      self.annotations.lock().expect("lock").clone()
    }
    fn record_soft_error(&self, _: String, _: Option<String>, _: Option<String>) {}
    fn set_failure_context(&self, _: Option<String>) {}
    fn set_skip(&self, reason: Option<String>) {
      *self.skipped.lock().expect("lock") = true;
      *self.skip_reason.lock().expect("lock") = reason;
    }
    fn set_expected_failure(&self) {
      *self.expected_failure.lock().expect("lock") = true;
    }
    fn set_slow(&self) {
      *self.slow.lock().expect("lock") = true;
    }
    fn set_timeout_override(&self, _: u64) {}
    fn output_path(&self, parts: &[String]) -> String {
      parts.join("/")
    }
    fn snapshot_path(&self, name: &[String], _: &str) -> Result<String, String> {
      Ok(name.join("/"))
    }
    fn errors(&self) -> Vec<String> {
      Vec::new()
    }
    fn match_value_snapshot(
      &self,
      _: ferridriver_test::snapshot::SnapshotValue,
      _: ferridriver_test::snapshot_path::SnapshotName,
      _: serde_json::Value,
      _: bool,
    ) -> Result<(), String> {
      Ok(())
    }
    fn match_screenshot(
      &self,
      _: SnapshotTarget,
      _: ferridriver_test::snapshot_path::SnapshotName,
      _: serde_json::Value,
      _: bool,
    ) -> BridgeFuture<Result<(), String>> {
      Box::pin(async { Ok(()) })
    }
    fn match_aria_snapshot(
      &self,
      _: SnapshotTarget,
      _: AriaExpectation,
      _: bool,
      _: Option<u64>,
    ) -> BridgeFuture<Result<(), String>> {
      Box::pin(async { Ok(()) })
    }
  }

  async fn load_spec(source: &str) -> (tempfile::TempDir, Session, CollectedTests) {
    let dir = tempfile::tempdir().expect("tempdir");
    let spec = dir.path().join("case.spec.ts");
    std::fs::write(&spec, source).expect("write spec");
    let bundle = bundle_and_compile_named(std::slice::from_ref(&spec), dir.path(), "case.spec.ts")
      .await
      .expect("bundle");
    let run_ctx = RunContext {
      vars: Arc::new(crate::vars::InMemoryVars::new()),
      script_root: dir.path().to_path_buf(),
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
    let session = Session::create(ScriptEngineConfig::default(), &run_ctx)
      .await
      .expect("session");
    eval_bundle(&session.vm_handle(), &bundle).await.expect("eval");
    let collected = collect_tests(&session.vm_handle()).await.expect("collect");
    (dir, session, collected)
  }

  #[tokio::test]
  async fn describe_configure_default_mode_preserves_lock_retries_and_timeout() {
    let (_dir, _session, collected) = load_spec(
      r"
import { test } from '@ferridriver/test';

test.describe.configure({ mode: 'default', lock: 'file-db', retries: 3, timeout: 9000 });

test.describe('group', () => {
  test.describe.configure({ mode: 'default', lock: 'group-db', retries: 2, timeout: 4500 });
  test('inside', async () => {});
});
",
    )
    .await;

    assert_eq!(collected.file_configure.len(), 1);
    assert_eq!(collected.file_configure[0].mode.as_deref(), Some("default"));
    assert_eq!(collected.file_configure[0].retries, Some(3));
    assert_eq!(collected.file_configure[0].timeout_ms, Some(9000));
    assert!(
      collected
        .file_annotations
        .iter()
        .any(|a| a.annotation.kind == "lock" && a.annotation.value.as_deref() == Some("file-db"))
    );

    assert_eq!(collected.suites.len(), 1);
    let suite = &collected.suites[0];
    assert_eq!(suite.mode.as_deref(), Some("default"));
    assert_eq!(suite.retries, Some(2));
    assert_eq!(suite.timeout_ms, Some(4500));
    assert!(
      suite
        .annotations
        .iter()
        .any(|a| a.kind == "lock" && a.value.as_deref() == Some("group-db"))
    );
  }

  #[tokio::test]
  async fn empty_string_argument_to_modifiers_is_description_not_falsy_condition() {
    let (_dir, session, collected) = load_spec(
      r"
import { test } from '@ferridriver/test';

test.describe('static-empty', () => {
  test.skip('');
  test.fixme('');
  test.fail('');
  test.slow('');
  test.skip(false);
  test.skip('', 'ignored because condition is empty string');
  test('placeholder', async () => {});
});

test('runtime skip empty', async () => {
  test.skip('');
});

test('runtime fixme empty', async () => {
  test.fixme('');
});

test('runtime fail and slow empty', async () => {
  test.fail('');
  test.slow('');
});

test('runtime falsy condition with reason is noop', async () => {
  test.skip('', 'not skipped');
});
",
    )
    .await;

    // Static annotations inside 'static-empty': skip, fixme, fail, slow all recorded with Some(""),
    // while `test.skip(false)` and `test.skip('', 'ignored...')` were NOT recorded.
    let kinds: Vec<(&str, Option<&str>)> = collected.suites[0]
      .annotations
      .iter()
      .map(|a| (a.kind.as_str(), a.value.as_deref()))
      .collect();
    assert_eq!(
      kinds,
      vec![
        ("skip", Some("")),
        ("fixme", Some("")),
        ("fail", Some("")),
        ("slow", Some("")),
      ]
    );

    let vm = session.vm_handle();
    let spec = |test_idx| RunTestSpec {
      test_idx,
      hooks_before: Vec::new(),
      hooks_after: Vec::new(),
      modifiers: Vec::new(),
      source_label: "case.spec.ts".into(),
    };

    // test 1: runtime `test.skip('')`
    let b1 = Arc::new(MiniBridge::default());
    let err = run_test(&vm, spec(1), TestWorldData::default(), Arc::clone(&b1) as _)
      .await
      .expect_err("test.skip('') must skip");
    assert!(err.message.contains(TEST_SKIP_SENTINEL), "{}", err.message);
    assert!(*b1.skipped.lock().expect("lock"));
    assert_eq!(b1.skip_reason.lock().expect("lock").as_deref(), Some(""));

    // test 2: runtime `test.fixme('')`
    let b2 = Arc::new(MiniBridge::default());
    let err = run_test(&vm, spec(2), TestWorldData::default(), Arc::clone(&b2) as _)
      .await
      .expect_err("test.fixme('') must skip");
    assert!(err.message.contains(TEST_SKIP_SENTINEL), "{}", err.message);

    // test 3: runtime `test.fail('')` + `test.slow('')`
    let b3 = Arc::new(MiniBridge::default());
    run_test(&vm, spec(3), TestWorldData::default(), Arc::clone(&b3) as _)
      .await
      .expect("fail+slow returns ok");
    assert!(*b3.expected_failure.lock().expect("lock"));
    assert!(*b3.slow.lock().expect("lock"));

    // test 4: runtime `test.skip('', 'not skipped')` is falsy condition -> no-op
    let b4 = Arc::new(MiniBridge::default());
    run_test(&vm, spec(4), TestWorldData::default(), Arc::clone(&b4) as _)
      .await
      .expect("falsy condition should not skip");
    assert!(!*b4.skipped.lock().expect("lock"));
  }

  #[tokio::test]
  async fn test_abort_aborts_body_async_callbacks_hooks_and_fixtures() {
    let (_dir, session, collected) = load_spec(
      r"
import { test as base } from '@ferridriver/test';

const test = base.extend<{ badFixture: string }>({
  badFixture: async ({}, use) => {
    test.abort('fixture aborted');
    await use('never');
  },
});

test('sync abort with message', async () => {
  test.abort('explicit abort reason');
});

test('default message abort', async () => {
  test.abort();
});

test('swallowed abort still fails', async () => {
  try {
    test.abort('cannot swallow me');
  } catch {}
});

test('async callback abort wakes pending promise', async () => {
  setTimeout(() => test.abort('aborted from callback'), 10);
  await new Promise(() => {});
});

test('fixture abort', async ({ badFixture }) => {
  void badFixture;
});

test.describe('hook abort', () => {
  test.beforeEach(async () => {
    test.abort('aborted in beforeEach');
  });
  test('never runs body', async () => {
    throw new Error('body must not run');
  });
});
",
    )
    .await;

    let vm = session.vm_handle();
    let run_one = |idx: usize, before: Vec<usize>| {
      let vm = vm.clone();
      async move {
        let bridge = Arc::new(MiniBridge::default());
        run_test(
          &vm,
          RunTestSpec {
            test_idx: idx,
            hooks_before: before,
            hooks_after: Vec::new(),
            modifiers: Vec::new(),
            source_label: "case.spec.ts".into(),
          },
          TestWorldData::default(),
          bridge,
        )
        .await
      }
    };

    let err = run_one(0, vec![]).await.expect_err("sync abort");
    assert!(err.message.contains("explicit abort reason"), "{}", err.message);

    let err = run_one(1, vec![]).await.expect_err("default abort");
    assert!(err.message.contains("Test aborted"), "{}", err.message);

    let err = run_one(2, vec![]).await.expect_err("swallowed abort");
    assert!(err.message.contains("cannot swallow me"), "{}", err.message);

    let err = tokio::time::timeout(std::time::Duration::from_secs(2), run_one(3, vec![]))
      .await
      .expect("async callback abort must wake pending promise immediately")
      .expect_err("async callback abort");
    assert!(err.message.contains("aborted from callback"), "{}", err.message);

    let err = run_one(4, vec![]).await.expect_err("fixture abort");
    assert!(err.message.contains("fixture aborted"), "{}", err.message);

    assert_eq!(collected.hooks.len(), 1);
    let err = run_one(5, vec![0]).await.expect_err("hook abort");
    assert!(err.message.contains("aborted in beforeEach"), "{}", err.message);
  }
}
