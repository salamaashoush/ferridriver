//! The phases of one test in the order the runner takes them, for tests of
//! what each does in the VM.

use std::sync::Arc;

use ferridriver_script::{
  ScriptError, VmHandle, begin_test, close_test, run_test_body, run_test_hook, set_up_test_body,
};
use ferridriver_test::host::{RunTestSpec, TestHostBridge, TestWorldData};

/// Run a test through; `ended` is told how its body did before the
/// `afterEach` hooks run.
pub(super) async fn run_test_observed(
  vm: &VmHandle,
  spec: RunTestSpec,
  world: TestWorldData,
  bridge: Arc<dyn TestHostBridge>,
  ended: impl FnOnce(bool),
) -> Result<(), ScriptError> {
  let label = spec.source_label.clone();
  let (test_idx, before, after) = (spec.test_idx, spec.hooks_before.clone(), spec.hooks_after.clone());
  let mut result = begin_test(vm, spec, world, Arc::clone(&bridge)).await;
  for hook in before {
    if result.is_ok() {
      result = run_test_hook(vm, hook, label.clone()).await;
    }
  }
  if result.is_ok() {
    result = set_up_test_body(vm, test_idx, label.clone()).await;
  }
  if result.is_ok() {
    result = run_test_body(vm, test_idx, label.clone()).await;
  }
  ended(result.is_err());
  for hook in after {
    let hook = run_test_hook(vm, hook, label.clone()).await;
    result = result.and(hook);
  }
  result.and(close_test(vm).await)
}

pub(super) async fn run_test(
  vm: &VmHandle,
  spec: RunTestSpec,
  world: TestWorldData,
  bridge: Arc<dyn TestHostBridge>,
) -> Result<(), ScriptError> {
  run_test_observed(vm, spec, world, bridge, |_| {}).await
}
