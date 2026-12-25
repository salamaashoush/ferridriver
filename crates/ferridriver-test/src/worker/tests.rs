use super::{
  EffectiveContextConfig, after_hooks_step, artifacts::artifact_dir_name, build_context_options, config_viewport,
  failure_attachments,
};
use crate::config::{ContextConfig, ViewportConfig, expand_device_keys};

#[test]
fn an_output_dir_name_is_one_path_component_windows_accepts() {
  assert_eq!(
    artifact_dir_name("tests/e2e/tracing.test.ts", "tracing har tracing_start_har", ""),
    "tests-e2e-tracing-tracing-har-tracing_start_har"
  );
  let hostile = artifact_dir_name("C:\\specs\\a.spec.mjs", "a > b: \"c\" <d>|e? *f ../../g", "cdp-pipe");
  assert!(
    !hostile.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*', ' ']) && !hostile.contains(".."),
    "{hostile}"
  );
  let long = artifact_dir_name("a.test.ts", &"title ".repeat(30), "");
  assert_eq!(long.chars().count(), 60, "{long}");
}

#[tokio::test]
async fn a_wedged_teardown_step_names_itself_and_skips_the_rest() {
  let (_limit_tx, limit) = tokio::sync::watch::channel(std::time::Duration::from_millis(50));
  let budget = ferridriver::pause::BudgetStart::now();
  let mut stuck = None;
  assert_eq!(
    after_hooks_step(budget, &limit, &mut stuck, "capturing the failure screenshot", async {
      1
    })
    .await,
    Some(1)
  );
  assert_eq!(
    after_hooks_step(
      budget,
      &limit,
      &mut stuck,
      "saving the trace",
      std::future::pending::<()>()
    )
    .await,
    None
  );
  assert_eq!(stuck, Some("saving the trace"));
  let polled = std::sync::atomic::AtomicBool::new(false);
  let close = async { polled.store(true, std::sync::atomic::Ordering::SeqCst) };
  assert_eq!(
    after_hooks_step(budget, &limit, &mut stuck, "closing the browser context", close).await,
    None
  );
  assert!(!polled.load(std::sync::atomic::Ordering::SeqCst));
  assert_eq!(stuck, Some("saving the trace"));
}

/// A `use` block as a config layer leaves it: the device expanded,
/// then deserialized into the typed bag.
fn used(block: serde_json::Value) -> ContextConfig {
  let serde_json::Value::Object(mut map) = block else {
    panic!("a use block is an object");
  };
  expand_device_keys(&mut map);
  serde_json::from_value(serde_json::Value::Object(map)).expect("context config")
}

fn effective(context: ContextConfig, fallback: Option<ViewportConfig>) -> EffectiveContextConfig {
  let mut browser = crate::config::BrowserConfig::default();
  browser.viewport = fallback.map(ferridriver_config::browser::ViewportOverride::Size);
  browser.use_options = context.clone();
  EffectiveContextConfig {
    context,
    default_viewport: config_viewport(&browser),
    viewport_override: None,
    request_base_url: None,
  }
}

#[test]
fn throttling_in_the_use_block_reaches_the_context_options() {
  let context = used(serde_json::json!({ "networkConditions": "slow-4g", "cpuThrottling": 4 }));
  let opts = build_context_options(
    &effective(context, None),
    std::path::Path::new("."),
    ferridriver::backend::BackendKind::CdpPipe,
  );
  assert_eq!(
    opts.network_conditions,
    ferridriver::options::NetworkConditions::preset("slow-4g")
  );
  assert_eq!(opts.cpu_throttling_rate, Some(4.0));
}

#[test]
fn an_unknown_network_preset_fails_the_config_rather_than_running_unthrottled() {
  let parsed: Result<ContextConfig, _> = serde_json::from_value(serde_json::json!({ "networkConditions": "dial-up" }));
  let message = parsed.err().map_or_default(|e| e.to_string());
  assert!(message.contains("unknown network preset"), "{message}");
}

#[test]
fn a_devices_use_keys_reach_the_context_options() {
  let context = used(serde_json::json!({ "device": "iPhone 15" }));
  let effective = effective(context, Some(ViewportConfig::default()));
  let opts = build_context_options(
    &effective,
    std::path::Path::new("."),
    ferridriver::backend::BackendKind::CdpPipe,
  );

  assert!(matches!(
    opts.viewport,
    ferridriver::options::ViewportOption::Size {
      width: 393,
      height: 659
    }
  ));
  let screen = opts.screen.expect("the descriptor's screen reaches the context");
  assert_eq!((screen.width, screen.height), (393, 852));
  assert_eq!(opts.device_scale_factor, Some(3.0));
  assert_eq!(opts.is_mobile, Some(true));
  assert_eq!(opts.has_touch, Some(true));
  assert!(opts.user_agent.expect("userAgent").contains("iPhone"));
}

#[test]
fn a_use_viewport_wins_over_the_browsers_own() {
  let context = used(serde_json::json!({ "viewport": { "width": 411, "height": 823 } }));
  let effective = effective(
    context,
    Some(ViewportConfig {
      width: 1280,
      height: 720,
    }),
  );
  assert!(matches!(
    build_context_options(
      &effective,
      std::path::Path::new("."),
      ferridriver::backend::BackendKind::CdpPipe,
    )
    .viewport,
    ferridriver::options::ViewportOption::Size {
      width: 411,
      height: 823
    }
  ));
}

#[test]
fn a_null_use_viewport_clears_the_browsers_own() {
  let context = used(serde_json::json!({ "viewport": null }));
  let effective = effective(
    context,
    Some(ViewportConfig {
      width: 1280,
      height: 720,
    }),
  );
  assert!(
    matches!(
      effective.default_viewport,
      Some(ferridriver_config::browser::ViewportOverride::Disabled)
    ),
    "`viewport: null` is not the same as leaving it out"
  );
  assert_eq!(
    build_context_options(
      &effective,
      std::path::Path::new("."),
      ferridriver::backend::BackendKind::CdpPipe
    )
    .viewport,
    ferridriver::options::ViewportOption::Null
  );
}

#[test]
fn default_and_disabled_viewports_do_not_share_pooled_contexts() {
  let default = effective(ContextConfig::default(), None);
  let disabled = effective(used(serde_json::json!({"viewport":null})), None);
  let backend = ferridriver::backend::BackendKind::CdpPipe;
  assert_ne!(default.pool_key(backend), disabled.pool_key(backend));
  assert_eq!(
    build_context_options(&default, std::path::Path::new("."), backend).viewport,
    ferridriver::options::ViewportOption::Default
  );
}

#[test]
fn passing_and_failing_screenshots_use_distinct_names_and_paths() {
  let dir = tempfile::tempdir().expect("tempdir");
  let mut info = crate::model::TestInfo::new_anonymous();
  info.output_dir = dir.path().to_path_buf();
  let png = b"\x89PNG\r\n\x1a\n";

  let passed = failure_attachments(&info, 1, false, Some(png), None);
  assert_eq!(passed.len(), 1);
  assert_eq!(passed[0].name, "screenshot");
  assert_eq!(passed[0].content_type, "image/png");
  match &passed[0].body {
    crate::model::AttachmentBody::Path(path) => {
      assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("test-passed-attempt1.png")
      );
      assert_eq!(std::fs::read(path).expect("read passed png"), png);
    },
    other @ crate::model::AttachmentBody::Bytes(_) => panic!("expected Path attachment, got {other:?}"),
  }

  let failed = failure_attachments(&info, 2, true, Some(png), None);
  assert_eq!(failed.len(), 1);
  assert_eq!(failed[0].name, "screenshot-on-failure");
  match &failed[0].body {
    crate::model::AttachmentBody::Path(path) => {
      assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("test-failed-attempt2.png")
      );
      assert_eq!(std::fs::read(path).expect("read failed png"), png);
    },
    other @ crate::model::AttachmentBody::Bytes(_) => panic!("expected Path attachment, got {other:?}"),
  }
}

#[tokio::test]
async fn info_bridge_tracks_flattened_errors_attachments_status_and_test_id() {
  use std::sync::Arc;
  use std::time::Duration;

  use crate::host::{DeadlineControl, InfoBridge, SourceMap, TestHostBridge};
  use crate::model::{TestInfo, TestModifiers};

  struct NoopDeadline;
  impl DeadlineControl for NoopDeadline {
    fn arm(&self, _: Duration) {}
    fn disarm(&self) {}
  }

  struct NoopMap;
  impl SourceMap for NoopMap {
    fn remap(&self, _: u32, _: u32) -> Option<(String, u32, u32)> {
      None
    }
    fn remap_file(&self, _: &str, _: u32, _: u32) -> Option<(String, u32, u32)> {
      None
    }
  }

  let mut info = TestInfo::new_anonymous();
  info.test_id.file = "tests/agg.spec.ts".into();
  info.test_id.name = "flattens".into();
  let expected_id = info.test_id.stable_id("");
  let info = Arc::new(info);
  let modifiers = Arc::new(TestModifiers::default());
  let bridge = InfoBridge::new(
    Arc::clone(&info),
    Arc::clone(&modifiers),
    Arc::new(NoopDeadline),
    Arc::new(NoopMap),
    Arc::from(std::path::Path::new(".")),
    Duration::from_secs(30),
    Vec::new(),
  );

  assert_eq!(bridge.test_id().as_deref(), Some(expected_id.as_str()));
  assert!(bridge.status().is_none());

  bridge
    .attach("log".into(), "text/plain".into(), b"hello".to_vec(), None)
    .await;
  assert_eq!(bridge.attachment_count(), 1);
  let atts = bridge.attachments();
  assert_eq!(atts.len(), 1);
  assert_eq!(atts[0].name, "log");
  assert_eq!(atts[0].body.as_deref(), Some(b"hello".as_slice()));

  bridge.record_error("first leaf".into(), None, None, None);
  bridge.record_error("second leaf".into(), None, None, None);
  bridge.record_soft_error("soft leaf".into(), None, None);

  let messages: Vec<String> = bridge.errors().into_iter().map(|error| error.message).collect();
  assert_eq!(messages, ["first leaf", "second leaf", "soft leaf"]);
  assert_eq!(bridge.status().as_deref(), Some("failed"));

  let drained = info.drain_errors();
  assert_eq!(drained.len(), 2);
  assert_eq!(drained[0].message, "first leaf");
  assert_eq!(drained[1].message, "second leaf");
}

struct HookCounters {
  before_all: std::sync::Arc<std::sync::atomic::AtomicU32>,
  after_all: std::sync::Arc<std::sync::atomic::AtomicU32>,
  before_each: std::sync::Arc<std::sync::atomic::AtomicU32>,
  after_each: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

fn reported(call: crate::model::HookFn) -> crate::model::EachHook {
  call.into()
}

fn counting_hooks() -> (std::sync::Arc<crate::model::Hooks>, HookCounters) {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicU32, Ordering};

  let counters = HookCounters {
    before_all: Arc::new(AtomicU32::new(0)),
    after_all: Arc::new(AtomicU32::new(0)),
    before_each: Arc::new(AtomicU32::new(0)),
    after_each: Arc::new(AtomicU32::new(0)),
  };
  let hooks = Arc::new(crate::model::Hooks {
    before_all: vec![Arc::new({
      let c = Arc::clone(&counters.before_all);
      move |_pool| {
        let c = Arc::clone(&c);
        Box::pin(async move {
          c.fetch_add(1, Ordering::SeqCst);
          Ok(())
        })
      }
    })],
    after_all: vec![Arc::new({
      let c = Arc::clone(&counters.after_all);
      move |_pool| {
        let c = Arc::clone(&c);
        Box::pin(async move {
          c.fetch_add(1, Ordering::SeqCst);
          Ok(())
        })
      }
    })],
    before_each: vec![reported(Arc::new({
      let c = Arc::clone(&counters.before_each);
      move |_pool, _info| {
        let c = Arc::clone(&c);
        Box::pin(async move {
          c.fetch_add(1, Ordering::SeqCst);
          Ok(())
        })
      }
    }))],
    after_each: vec![reported(Arc::new({
      let c = Arc::clone(&counters.after_each);
      move |_pool, _info| {
        let c = Arc::clone(&c);
        Box::pin(async move {
          c.fetch_add(1, Ordering::SeqCst);
          Ok(())
        })
      }
    }))],
  });
  (hooks, counters)
}

fn hot_dispatch_case(
  name: &str,
  fail: bool,
  body_calls: &std::sync::Arc<std::sync::atomic::AtomicU32>,
) -> crate::model::TestCase {
  use std::sync::Arc;
  use std::sync::atomic::Ordering;

  let calls = Arc::clone(body_calls);
  crate::model::TestCase {
    prepare: None,
    option_fixtures: None,
    id: crate::model::TestId {
      root_path: None,
      repeat_each_index: 0,
      file: "hot_dispatch.spec.rs".to_owned(),
      suite: Some("standby".to_owned()),
      name: name.to_owned(),
      line: None,
      column: None,
    },
    test_fn: Arc::new(move |pool| {
      let calls = Arc::clone(&calls);
      Box::pin(async move {
        calls.fetch_add(1, Ordering::SeqCst);
        let tag = pool.get::<String>("seed_tag").await?;
        if tag.as_str() != "warm-v1" {
          return Err(crate::model::TestFailure::msg(format!("unexpected seed_tag: {tag}")));
        }
        if fail {
          Err(crate::model::TestFailure::msg("intentional failure"))
        } else {
          Ok(())
        }
      })
    }),
    fixture_requests: Vec::new(),
    annotations: Vec::new(),
    timeout: None,
    retries: None,
    expected_status: crate::model::ExpectedStatus::Pass,
    use_options: None,
    metadata: None,
  }
}

#[tokio::test]
async fn worker_run_single_test_and_runner_hot_dispatch() {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicU32, Ordering};

  use crate::config::{CliOverrides, TestConfig};
  use crate::dispatcher::TestAssignment;
  use crate::fixture::{FixturePool, FixtureScope};
  use crate::model::{SuiteMode, TestStatus};
  use crate::runner::{BrowserHandle, TestRunner};
  use crate::worker::Worker;

  let (hooks, counters) = counting_hooks();
  let body_calls = Arc::new(AtomicU32::new(0));
  let config = Arc::new(TestConfig::default());
  let browser_handle = Arc::new(BrowserHandle::new(ferridriver::options::LaunchPlan::default()));
  let global_pool = FixturePool::new(rustc_hash::FxHashMap::default(), FixtureScope::Global);
  global_pool.inject("seed_tag", Arc::new("warm-v1".to_owned()));

  let worker = Worker::new(1, 0, config, None, false);
  let r1 = worker
    .run_single_test(
      &browser_handle,
      &global_pool,
      TestAssignment {
        test: hot_dispatch_case("direct-1", false, &body_calls),
        attempt: 1,
        scope: Arc::new(crate::model::SuiteScope {
          key: "hot_dispatch.spec.rs::standby".to_owned(),
          hooks: (*hooks).clone(),
          mode: Some(SuiteMode::Parallel),
          ..Default::default()
        }),
      },
    )
    .await;
  assert_eq!(r1.result.outcome.status, TestStatus::Passed);
  assert!(!r1.needs_fresh_browser);
  assert_eq!(counters.before_all.load(Ordering::SeqCst), 1);
  assert_eq!(counters.after_all.load(Ordering::SeqCst), 1);
  assert_eq!(body_calls.load(Ordering::SeqCst), 1);

  let mut seeded: rustc_hash::FxHashMap<String, Arc<dyn std::any::Any + Send + Sync>> =
    rustc_hash::FxHashMap::default();
  seeded.insert("seed_tag".to_owned(), Arc::new("warm-v1".to_owned()));
  let runner = TestRunner::new(TestConfig::default(), CliOverrides::default()).with_global_fixtures(seeded);
  let fresh_handle = runner.build_browser_handle().expect("build browser handle");
  let single = runner
    .run_single_test(&fresh_handle, hot_dispatch_case("runner-single", false, &body_calls))
    .await;
  assert_eq!(single.result.outcome.status, TestStatus::Passed);
  assert!(!single.needs_fresh_browser);
  assert!(fresh_handle.try_get().is_none());
}

#[tokio::test]
async fn warm_worker_preserves_suite_state_until_shutdown() {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicU32, Ordering};
  use std::time::Instant;

  use crate::config::TestConfig;
  use crate::dispatcher::TestAssignment;
  use crate::fixture::{FixturePool, FixtureScope};
  use crate::model::{SuiteMode, TestStatus};
  use crate::runner::BrowserHandle;
  use crate::worker::{WarmWorker, Worker};

  let (hooks, counters) = counting_hooks();
  let body_calls = Arc::new(AtomicU32::new(0));
  let config = Arc::new(TestConfig::default());
  let browser_handle = Arc::new(BrowserHandle::new(ferridriver::options::LaunchPlan::default()));
  let global_pool = FixturePool::new(rustc_hash::FxHashMap::default(), FixtureScope::Global);
  global_pool.inject("seed_tag", Arc::new("warm-v1".to_owned()));

  let mut warm = WarmWorker::new(Worker::new(2, 0, config, None, false), browser_handle, global_pool);
  let t0 = Instant::now();
  let w1 = warm
    .run_test(TestAssignment {
      test: hot_dispatch_case("warm-1", false, &body_calls),
      attempt: 1,
      scope: Arc::new(crate::model::SuiteScope {
        key: "hot_dispatch.spec.rs::standby".to_owned(),
        hooks: (*hooks).clone(),
        mode: Some(SuiteMode::Parallel),
        ..Default::default()
      }),
    })
    .await;
  let w2 = warm
    .run_test(TestAssignment {
      test: hot_dispatch_case("warm-2", true, &body_calls),
      attempt: 1,
      scope: Arc::new(crate::model::SuiteScope {
        key: "hot_dispatch.spec.rs::standby".to_owned(),
        hooks: (*hooks).clone(),
        mode: Some(SuiteMode::Parallel),
        ..Default::default()
      }),
    })
    .await;
  let elapsed = t0.elapsed();

  assert_eq!(w1.result.outcome.status, TestStatus::Passed);
  assert_eq!(w2.result.outcome.status, TestStatus::Failed);
  assert_eq!(warm.dispatched_count(), 2);
  assert_eq!(counters.before_all.load(Ordering::SeqCst), 1);
  assert_eq!(counters.after_all.load(Ordering::SeqCst), 0);
  assert_eq!(counters.before_each.load(Ordering::SeqCst), 2);
  assert_eq!(counters.after_each.load(Ordering::SeqCst), 2);
  assert_eq!(body_calls.load(Ordering::SeqCst), 2);
  assert!(
    elapsed.as_millis() < 500,
    "expected sub-100ms hot-dispatch overhead, took {}ms",
    elapsed.as_millis()
  );

  warm.shutdown().await.expect("warm worker shutdown");
  assert_eq!(counters.after_all.load(Ordering::SeqCst), 1);
}

#[tokio::test]
#[expect(
  clippy::too_many_lines,
  reason = "exercises finish-suite eviction, teardown errors, global cleanup, and slots end-to-end"
)]
async fn warm_worker_finish_suite_eviction_teardown_errors_global_cleanup_and_slots() {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicU32, Ordering};

  use crate::config::{CliOverrides, TestConfig};
  use crate::dispatcher::TestAssignment;
  use crate::fixture::{FixtureDef, FixturePool, FixtureScope};
  use crate::model::{Hooks, SuiteMode, TestFailure, TestStatus};
  use crate::runner::{BrowserHandle, TestRunner};
  use crate::worker::{WarmWorker, Worker};

  // 1. Failing afterAll in Worker::run_single_test surfaces in SingleTestRun::teardown_error.
  let failing_hooks = Arc::new(Hooks {
    before_all: vec![Arc::new(|_pool| Box::pin(async { Ok(()) }))],
    after_all: vec![Arc::new(|_pool| {
      Box::pin(async { Err(TestFailure::msg("afterAll boom")) })
    })],
    before_each: Vec::new(),
    after_each: Vec::new(),
  });
  let body_calls = Arc::new(AtomicU32::new(0));
  let config = Arc::new(TestConfig::default());
  let browser_handle = Arc::new(BrowserHandle::new(ferridriver::options::LaunchPlan::default()));
  let global_pool = FixturePool::new(rustc_hash::FxHashMap::default(), FixtureScope::Global);
  global_pool.inject("seed_tag", Arc::new("warm-v1".to_owned()));

  let worker = Worker::new(10, 0, Arc::clone(&config), None, false);
  let single = worker
    .run_single_test(
      &browser_handle,
      &global_pool,
      TestAssignment {
        test: hot_dispatch_case("teardown-surface", false, &body_calls),
        attempt: 1,
        scope: Arc::new(crate::model::SuiteScope {
          key: "suite-fail-teardown".to_owned(),
          hooks: (*failing_hooks).clone(),
          mode: Some(SuiteMode::Parallel),
          ..Default::default()
        }),
      },
    )
    .await;
  assert_eq!(single.result.outcome.status, TestStatus::Passed);
  assert!(
    single
      .teardown_error
      .as_deref()
      .is_some_and(|e| e.contains("afterAll boom")),
    "expected afterAll error in teardown_error, got {:?}",
    single.teardown_error
  );

  // 2. WarmWorker::finish_suite, bounded active_suites eviction, recycle_browser,
  //    and owned FixtureScope::Global teardown on shutdown.
  let global_torn_down = Arc::new(AtomicU32::new(0));
  let td_flag = Arc::clone(&global_torn_down);
  let mut global_defs = rustc_hash::FxHashMap::default();
  global_defs.insert(
    "owned_global".to_owned(),
    FixtureDef {
      name: "owned_global".to_owned(),
      scope: FixtureScope::Global,
      auto: false,
      dependencies: Vec::new(),
      timeout: std::time::Duration::from_secs(5),
      setup: Arc::new(|_pool| {
        Box::pin(async move { Ok(Arc::new("global-val".to_owned()) as Arc<dyn std::any::Any + Send + Sync>) })
      }),
      teardown: Some(Arc::new(move |_val| {
        let td = Arc::clone(&td_flag);
        Box::pin(async move {
          td.fetch_add(1, Ordering::SeqCst);
          Ok(())
        })
      })),
    },
  );
  let owned_global_pool = FixturePool::new(global_defs, FixtureScope::Global);
  owned_global_pool.inject("seed_tag", Arc::new("warm-v1".to_owned()));
  let _ = owned_global_pool
    .get::<String>("owned_global")
    .await
    .expect("instantiate global fixture");

  let (hooks_ok, counters_ok) = counting_hooks();
  let mut warm = WarmWorker::new(
    Worker::new(11, 3, Arc::clone(&config), None, false),
    Arc::new(BrowserHandle::new(ferridriver::options::LaunchPlan::default())),
    owned_global_pool,
  )
  .with_owned_global_pool(true)
  .with_max_active_suites(2);

  // Run suite-a (with failing afterAll) and suite-b (with ok hooks) -> 2 active suites.
  let r_a = warm
    .run_test(TestAssignment {
      test: hot_dispatch_case("s-a", false, &body_calls),
      attempt: 1,
      scope: Arc::new(crate::model::SuiteScope {
        key: "suite-a".to_owned(),
        hooks: (*failing_hooks).clone(),
        mode: Some(SuiteMode::Parallel),
        ..Default::default()
      }),
    })
    .await;
  assert!(r_a.teardown_error.is_none());
  assert_eq!(warm.active_suite_count(), 1);

  let _ = warm
    .run_test(TestAssignment {
      test: hot_dispatch_case("s-b", false, &body_calls),
      attempt: 1,
      scope: Arc::new(crate::model::SuiteScope {
        key: "suite-b".to_owned(),
        hooks: (*hooks_ok).clone(),
        mode: Some(SuiteMode::Parallel),
        ..Default::default()
      }),
    })
    .await;
  assert_eq!(warm.active_suite_count(), 2);

  // Running suite-c exceeds cap (2) -> evicts oldest (suite-a) and surfaces its afterAll error!
  let r_c = warm
    .run_test(TestAssignment {
      test: hot_dispatch_case("s-c", false, &body_calls),
      attempt: 1,
      scope: Arc::new(crate::model::SuiteScope {
        key: "suite-c".to_owned(),
        hooks: (*hooks_ok).clone(),
        mode: Some(SuiteMode::Parallel),
        ..Default::default()
      }),
    })
    .await;
  assert_eq!(warm.active_suite_count(), 2);
  assert!(
    r_c
      .teardown_error
      .as_deref()
      .is_some_and(|e| e.contains("afterAll boom")),
    "evicted suite afterAll error must surface: {:?}",
    r_c.teardown_error
  );

  // Explicit finish_suite tears down suite-b immediately.
  warm.finish_suite("suite-b").await.expect("finish suite-b");
  assert_eq!(warm.active_suite_count(), 1);
  assert_eq!(counters_ok.after_all.load(Ordering::SeqCst), 1);

  // recycle_browser tears down remaining suite-c and installs a fresh browser handle.
  warm.recycle_browser().await.expect("recycle browser");
  assert_eq!(warm.active_suite_count(), 0);
  assert_eq!(counters_ok.after_all.load(Ordering::SeqCst), 2);

  // Shutdown tears down owned global fixture.
  warm.shutdown().await.expect("shutdown owned warm worker");
  assert_eq!(global_torn_down.load(Ordering::SeqCst), 1);

  // 3. TestRunner::spawn_warm_worker assigns distinct parallelIndex slots.
  let runner = TestRunner::new(TestConfig::default(), CliOverrides::default());
  let w0 = runner
    .spawn_warm_worker(0, rustc_hash::FxHashMap::default(), None)
    .expect("spawn slot 0");
  let w2 = runner
    .spawn_warm_worker(2, rustc_hash::FxHashMap::default(), None)
    .expect("spawn slot 2");
  assert_eq!(w0.worker().slot, 0);
  assert_eq!(w2.worker().slot, 2);
  w0.shutdown().await.expect("shutdown w0");
  w2.shutdown().await.expect("shutdown w2");
}

#[tokio::test]
async fn adopt_context_mounts_declarative_mocks_and_close_disposes_without_leaking() {
  use std::path::PathBuf;
  use std::sync::Arc;

  use ferridriver::route::{InterceptedRequest, RouteAction, run_route_chain};
  use rustc_hash::FxHashMap;

  let tmp = tempfile::tempdir().expect("tempdir");
  let yaml_path = tmp.path().join("api.yaml");
  std::fs::write(
    &yaml_path,
    r#"
mocks:
  - id: hello
    match:
      method: GET
      url: /api/hello
    response:
      status: 200
      headers:
        content-type: application/json
      body: '{"greeting":"hi"}'
"#,
  )
  .expect("write api.yaml");

  let mut config = crate::config::TestConfig::default();
  config.config_dir = Some(tmp.path().to_path_buf());
  config.mocks = Some(crate::config::MocksConfig {
    dir: None,
    files: vec![PathBuf::from("api.yaml")],
    url: Some("**/api/**".into()),
    not_found: Some(crate::config::MockNotFoundConfig::Abort { reason: None }),
    preserve_latency: None,
    track_unmatched: false,
  });

  let resources = super::TestBrowserResources::new(
    Arc::new(crate::runner::BrowserHandle::new(
      ferridriver::options::LaunchPlan::default(),
    )),
    super::context_config::build_suite_effective_context_config(&config),
    tmp.path().to_path_buf(),
    None,
    crate::context_pool::ContextPool::new(0),
    false,
    None,
    config.resolved_mocks(),
  );

  let state = ferridriver::state::BrowserState::with_plan(
    ferridriver::state::ConnectMode::Launch,
    ferridriver::options::LaunchPlan::default(),
  )
  .into_shared();
  let ctx = ferridriver::context::BrowserContext::new_async(Arc::clone(&state), "default".to_owned()).await;

  resources.adopt_context(&ctx).await.expect("adopt_context mounts mocks");

  let entries = {
    let reg = state.read().await.context_routes_handle();
    let guard = reg.read().await;
    guard.get("default:default").expect("mounted mock route").clone()
  };
  assert_eq!(entries.len(), 1);

  let chain = tokio::sync::RwLock::new(entries);
  let req = |url: &str| InterceptedRequest {
    request_id: "req-1".to_owned(),
    url: url.to_owned(),
    method: "GET".to_owned(),
    headers: FxHashMap::default(),
    post_data: None,
    resource_type: ferridriver::network::ResourceType::Fetch,
  };

  let hit = run_route_chain(&chain, req("https://app.test/api/hello")).await;
  let RouteAction::Fulfill(resp) = hit else {
    panic!("expected Fulfill, got {hit:?}");
  };
  assert_eq!(resp.status, 200);
  assert_eq!(resp.body, br#"{"greeting":"hi"}"#);

  let miss = run_route_chain(&chain, req("https://app.test/api/missing")).await;
  assert!(
    matches!(miss, RouteAction::Abort(_)),
    "expected Abort for unmatched /api/*, got {miss:?}"
  );

  let static_req = run_route_chain(&chain, req("https://app.test/index.html")).await;
  assert!(
    matches!(static_req, RouteAction::Continue(_)),
    "expected Continue outside url filter, got {static_req:?}"
  );

  // Closing TestBrowserResources disposes the mounted route cleanly so pooled/reused contexts never leak.
  resources.close().await;
  let reg = state.read().await.context_routes_handle();
  let guard = reg.read().await;
  assert!(
    guard.get("default:default").is_none_or(Vec::is_empty),
    "close() must dispose mounted mock routes"
  );
}

#[test]
fn a_panic_shows_the_frames_of_the_test_alone() {
  let backtrace = "   0: std::backtrace::Backtrace::force_capture
             at /rustc/abc/library/std/src/backtrace.rs:312:9
   1: ferridriver_test::worker::artifacts::install_panic_capture::{{closure}}
             at /home/me/.cargo/registry/src/x/ferridriver-test-0.9.0/src/worker/artifacts.rs:590:25
   2: core::panicking::panic_fmt
             at /rustc/abc/library/core/src/panicking.rs:75:14
   3: e2e::cart::total
             at ./tests/e2e.rs:12:3
   4: e2e::cart::adds::{{closure}}
             at ./tests/e2e.rs:20:5
   5: e2e::cart::adds::{{closure}}::{{closure}}
             at ./tests/e2e.rs:20:5
   6: <core::pin::Pin<P> as core::future::future::Future>::poll
             at /rustc/abc/library/core/src/future/future.rs:124:9
   7: e2e::main
             at ./tests/e2e.rs:40:1
   8: __pthread_start";
  assert_eq!(
    super::artifacts::own_frames(backtrace),
    "  e2e::cart::total
             at ./tests/e2e.rs:12:3
  e2e::cart::adds::{{closure}}
             at ./tests/e2e.rs:20:5"
  );
}
