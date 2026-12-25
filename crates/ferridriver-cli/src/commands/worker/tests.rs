use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ferridriver::options::{BrowserKind, ViewportOption};
use ferridriver::pool::BrowserPoolConfig;
use ferridriver_config::FerridriverConfig;
use tokio::io::{AsyncWriteExt as _, BufReader};
use tokio::sync::mpsc;

use super::audit::AuditJobArgs;
use super::heap_check::HeapCheckJobArgs;
use super::run_script::RunScriptJobArgs;
use super::run_test::{
  FinishSuiteArgs, FinishSuiteResultPayload, RunTestJobArgs, RunTestResultPayload, get_or_spawn_warm_worker,
  select_test_assignment,
};
use super::serve::{dispatch_command, serve_stream};
use super::warm::{WarmWorkerKey, WorkerState};
use super::wire::{
  VERB_AUTH, VERB_FINISH_SUITE, VERB_PING, VERB_RECYCLE, VERB_RUN_SCRIPT, VERB_RUN_TEST, VERB_SHUTDOWN, VERB_STATS,
  WorkerCommand, WorkerErrorCode, WorkerEvent, WorkerEventPayload, WorkerFrame, WorkerResponse, read_frame,
  write_frame,
};

use clap::Parser as _;

#[tokio::test]
async fn worker_command_and_frame_round_trip() {
  let cmd = WorkerCommand {
    id: 42,
    verb: VERB_RUN_SCRIPT.to_string(),
    args: serde_json::json!({ "code": "return 1 + 1;", "args": [1, "a"] }),
  };
  let encoded_cmd = serde_json::to_vec(&cmd).unwrap();
  let decoded_cmd: WorkerCommand = serde_json::from_slice(&encoded_cmd).unwrap();
  assert_eq!(cmd, decoded_cmd);

  let frames = vec![
    WorkerFrame::Event(WorkerEvent {
      id: 42,
      payload: WorkerEventPayload::Console {
        level: "log".to_string(),
        message: "hello".to_string(),
        ts_ms: 1234,
      },
    }),
    WorkerFrame::Event(WorkerEvent {
      id: 42,
      payload: WorkerEventPayload::Action {
        phase: "end".to_string(),
        title: "page.goto".to_string(),
        duration_ms: Some(15),
        error: None,
      },
    }),
    WorkerFrame::Response(WorkerResponse::ok(42, serde_json::json!({ "value": 2 }))),
    WorkerFrame::Response(WorkerResponse::err(43, WorkerErrorCode::InvalidArgs, "bad args")),
  ];

  let (mut client, server) = tokio::io::duplex(4096);
  let expected = frames.clone();
  let writer = tokio::spawn(async move {
    for frame in expected {
      write_frame(&mut client, &frame).await.unwrap();
    }
  });

  let mut reader = BufReader::new(server);
  for expected_frame in frames {
    let raw = read_frame(&mut reader).await.unwrap().expect("expected frame");
    let decoded: WorkerFrame = serde_json::from_slice(&raw).unwrap();
    assert_eq!(decoded, expected_frame);
  }
  assert!(read_frame(&mut reader).await.unwrap().is_none());
  writer.await.unwrap();
}

#[tokio::test]
async fn dispatch_ping_stats_recycle_unknown_and_shutdown() {
  let state = WorkerState::new(FerridriverConfig::default(), BrowserPoolConfig::default());
  let (tx, _rx) = mpsc::channel(16);

  let ping = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 1,
      verb: VERB_PING.to_string(),
      args: serde_json::Value::Null,
    },
    tx.clone(),
  )
  .await;
  assert!(ping.ok);
  let ping_val = ping.result.unwrap();
  assert_eq!(ping_val["ok"], true);
  assert_eq!(ping_val["version"], crate::build_info::VERSION);
  assert_eq!(ping_val["pid"], std::process::id());

  let stats_resp = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 2,
      verb: VERB_STATS.to_string(),
      args: serde_json::Value::Null,
    },
    tx.clone(),
  )
  .await;
  assert!(stats_resp.ok);
  let stats_val = stats_resp.result.unwrap();
  assert_eq!(stats_val["browsers"].as_array().unwrap().len(), 0);
  assert_eq!(stats_val["total_runs"], 0);
  assert_eq!(stats_val["cache_hits"], 0);
  assert_eq!(stats_val["cache_misses"], 0);
  assert!(stats_val["uptime_ms"].is_u64());

  let recycle = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 3,
      verb: VERB_RECYCLE.to_string(),
      args: serde_json::json!({ "idleOnly": true }),
    },
    tx.clone(),
  )
  .await;
  assert!(recycle.ok);
  assert_eq!(recycle.result.unwrap()["recycled"], 0);

  let unknown = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 4,
      verb: "worker.unknown".to_string(),
      args: serde_json::Value::Null,
    },
    tx.clone(),
  )
  .await;
  assert!(!unknown.ok);
  assert_eq!(unknown.error.unwrap().code, WorkerErrorCode::UnknownVerb);

  let shutdown = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 5,
      verb: VERB_SHUTDOWN.to_string(),
      args: serde_json::Value::Null,
    },
    tx.clone(),
  )
  .await;
  assert!(shutdown.ok);
  assert!(state.is_draining());

  let after_drain = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 6,
      verb: VERB_RUN_SCRIPT.to_string(),
      args: serde_json::json!({ "code": "return 1;" }),
    },
    tx,
  )
  .await;
  assert!(!after_drain.ok);
  assert_eq!(after_drain.error.unwrap().code, WorkerErrorCode::Draining);
}

#[tokio::test]
async fn serve_stream_enforces_token_auth_and_handles_ping_and_stats() {
  let state = WorkerState::new(FerridriverConfig::default(), BrowserPoolConfig::default());

  // 1. Unauthenticated ping must be rejected with Unauthorized.
  let (client, server) = tokio::io::duplex(4096);
  let (server_r, server_w) = tokio::io::split(server);
  let server_task = tokio::spawn(serve_stream(
    Arc::clone(&state),
    server_r,
    server_w,
    Some(Arc::from("top-secret")),
  ));
  let (client_r, mut client_w) = tokio::io::split(client);
  let mut client_buf = BufReader::new(client_r);

  let mut frame = serde_json::to_vec(&WorkerCommand {
    id: 1,
    verb: VERB_PING.to_string(),
    args: serde_json::Value::Null,
  })
  .unwrap();
  frame.push(0);
  client_w.write_all(&frame).await.unwrap();
  client_w.flush().await.unwrap();

  let raw = read_frame(&mut client_buf).await.unwrap().unwrap();
  let reply: WorkerFrame = serde_json::from_slice(&raw).unwrap();
  match reply {
    WorkerFrame::Response(resp) => {
      assert!(!resp.ok);
      assert_eq!(resp.error.unwrap().code, WorkerErrorCode::Unauthorized);
    },
    WorkerFrame::Event(_) => panic!("expected error response"),
  }
  client_w.shutdown().await.unwrap();
  drop(client_w);
  server_task.await.unwrap().unwrap();

  // 2. Valid worker.auth followed by worker.ping and worker.stats succeeds.
  let (client, server) = tokio::io::duplex(4096);
  let (server_r, server_w) = tokio::io::split(server);
  let server_task = tokio::spawn(serve_stream(
    Arc::clone(&state),
    server_r,
    server_w,
    Some(Arc::from("top-secret")),
  ));
  let (client_r, mut client_w) = tokio::io::split(client);
  let mut client_buf = BufReader::new(client_r);

  for cmd in [
    WorkerCommand {
      id: 10,
      verb: VERB_AUTH.to_string(),
      args: serde_json::json!({ "token": "top-secret" }),
    },
    WorkerCommand {
      id: 11,
      verb: VERB_PING.to_string(),
      args: serde_json::Value::Null,
    },
    WorkerCommand {
      id: 12,
      verb: VERB_STATS.to_string(),
      args: serde_json::Value::Null,
    },
  ] {
    let mut bytes = serde_json::to_vec(&cmd).unwrap();
    bytes.push(0);
    client_w.write_all(&bytes).await.unwrap();
  }
  client_w.flush().await.unwrap();
  client_w.shutdown().await.unwrap();
  drop(client_w);

  let mut responses = Vec::new();
  while let Some(raw) = read_frame(&mut client_buf).await.unwrap() {
    let decoded: WorkerFrame = serde_json::from_slice(&raw).unwrap();
    if let WorkerFrame::Response(resp) = decoded {
      responses.push(resp);
    }
  }
  server_task.await.unwrap().unwrap();

  assert_eq!(responses.len(), 3);
  assert!(responses.iter().all(|r| r.ok));
  assert_eq!(responses[0].id, 10);
  assert_eq!(responses[1].id, 11);
  assert_eq!(responses[2].id, 12);
  assert_eq!(responses[1].result.as_ref().unwrap()["ok"], true);
  assert_eq!(responses[2].result.as_ref().unwrap()["total_runs"], 0);
}

#[test]
fn every_job_takes_its_browser_and_context_the_same_way() {
  let job = serde_json::json!({
    "url": "https://example.com",
    "actionScript": "",
    "browser": "firefox",
    "headless": false,
    "executablePath": "/opt/firefox",
    "extraArgs": ["-foo"],
    "proxy": {"server": "http://127.0.0.1:3128"},
    "contextOptions": {"userAgent": "acme", "viewport": {"width": 800, "height": 600}},
  });
  let launches = [
    serde_json::from_value::<RunScriptJobArgs>(job.clone()).unwrap().launch,
    serde_json::from_value::<AuditJobArgs>(job.clone()).unwrap().launch,
    serde_json::from_value::<HeapCheckJobArgs>(job).unwrap().launch,
  ];
  for launch in launches {
    let (fingerprint, context) = launch.resolve(&FerridriverConfig::default()).unwrap();
    assert_eq!(fingerprint.browser, BrowserKind::Firefox);
    assert!(!fingerprint.headless);
    assert_eq!(fingerprint.executable_path.as_deref(), Some(Path::new("/opt/firefox")));
    assert_eq!(fingerprint.extra_args, ["-foo"]);
    assert_eq!(fingerprint.proxy.unwrap().server, "http://127.0.0.1:3128");
    assert_eq!(context.user_agent.as_deref(), Some("acme"));
    assert!(matches!(
      context.viewport,
      ViewportOption::Size {
        width: 800,
        height: 600
      }
    ));
  }
}

#[test]
fn cli_parses_worker_flags() {
  let cli = crate::cli::Cli::try_parse_from([
    "ferridriver",
    "worker",
    "--listen",
    "127.0.0.1:9400",
    "--token",
    "abc",
    "--max-browsers",
    "6",
    "--max-runs",
    "50",
    "--max-rss-mb",
    "2048",
    "--idle-timeout",
    "600",
    "--exit-with-stdin",
  ])
  .unwrap();
  match cli.command {
    crate::cli::Command::Worker(args) => {
      assert!(!args.stdio);
      assert_eq!(args.listen.as_deref(), Some("127.0.0.1:9400"));
      assert_eq!(args.token.as_deref(), Some("abc"));
      assert_eq!(args.max_browsers, 6);
      assert_eq!(args.max_runs, 50);
      assert_eq!(args.max_rss_mb, 2048);
      assert_eq!(args.idle_timeout, 600);
      assert!(args.exit_with_stdin);
    },
    _ => panic!("expected Worker command"),
  }
}

#[test]
fn run_test_and_finish_suite_json_rpc_round_trip() {
  let run_cmd = WorkerCommand {
    id: 101,
    verb: VERB_RUN_TEST.to_string(),
    args: serde_json::json!({
      "specPath": "tests/login.spec.ts",
      "title": "signs in cleanly",
      "suiteKey": "tests/login.spec.ts::Auth",
      "attempt": 2,
      "slot": 1,
      "timeoutMs": 15000,
      "headless": true
    }),
  };
  let raw = serde_json::to_vec(&run_cmd).unwrap();
  let decoded: WorkerCommand = serde_json::from_slice(&raw).unwrap();
  assert_eq!(decoded, run_cmd);

  let parsed_run: RunTestJobArgs = serde_json::from_value(decoded.args).unwrap();
  assert_eq!(parsed_run.spec_path, PathBuf::from("tests/login.spec.ts"));
  assert_eq!(parsed_run.title.as_deref(), Some("signs in cleanly"));
  assert_eq!(parsed_run.suite_key.as_deref(), Some("tests/login.spec.ts::Auth"));
  assert_eq!(parsed_run.attempt, 2);
  assert_eq!(parsed_run.slot, 1);
  assert_eq!(parsed_run.timeout_ms, Some(15_000));
  assert_eq!(parsed_run.headless, Some(true));

  // Snake-case aliases also deserialize cleanly.
  let snake_run: RunTestJobArgs = serde_json::from_value(serde_json::json!({
    "spec_path": "tests/cart.spec.ts",
    "test_id": "abc123",
    "suite_key": "cart",
    "work_dir": "/tmp/work",
    "timeout_ms": 5000
  }))
  .unwrap();
  assert_eq!(snake_run.spec_path, PathBuf::from("tests/cart.spec.ts"));
  assert_eq!(snake_run.test_id.as_deref(), Some("abc123"));
  assert_eq!(snake_run.suite_key.as_deref(), Some("cart"));
  assert_eq!(snake_run.attempt, 1);

  let finish_cmd = WorkerCommand {
    id: 102,
    verb: VERB_FINISH_SUITE.to_string(),
    args: serde_json::json!({ "suiteKey": "tests/login.spec.ts::Auth", "slot": 1 }),
  };
  let finish_raw = serde_json::to_vec(&finish_cmd).unwrap();
  let finish_decoded: WorkerCommand = serde_json::from_slice(&finish_raw).unwrap();
  assert_eq!(finish_decoded, finish_cmd);

  let parsed_finish: FinishSuiteArgs = serde_json::from_value(finish_decoded.args).unwrap();
  assert_eq!(parsed_finish.suite_key, "tests/login.spec.ts::Auth");
  assert_eq!(parsed_finish.slot, Some(1));

  let res = RunTestResultPayload {
    test_id: "id-1".into(),
    title: "Auth > signs in cleanly".into(),
    file: "tests/login.spec.ts".into(),
    suite_key: "tests/login.spec.ts::Auth".into(),
    status: "passed".into(),
    passed: true,
    duration_ms: 42,
    attempt: 1,
    should_retry: false,
    needs_fresh_browser: false,
    error: None,
    teardown_error: None,
    dispatched_count: 3,
    active_suites: 1,
  };
  let res_val = serde_json::to_value(&res).unwrap();
  let res_back: RunTestResultPayload = serde_json::from_value(res_val).unwrap();
  assert_eq!(res_back, res);
}

#[test]
fn select_test_assignment_matches_by_title_id_and_rejects_ambiguous() {
  use ferridriver_test::model::{ExpectedStatus, SuiteMode, TestCase, TestId, TestPlan, TestSuite};

  let mk_case = |name: &str| TestCase {
    prepare: None,
    option_fixtures: None,
    id: TestId {
      root_path: None,
      repeat_each_index: 0,
      file: "tests/demo.spec.ts".into(),
      suite: Some("Demo".into()),
      name: name.into(),
      line: None,
      column: None,
    },
    test_fn: Arc::new(|_| Box::pin(async { Ok(()) })),
    fixture_requests: Vec::new(),
    annotations: Vec::new(),
    timeout: None,
    retries: None,
    expected_status: ExpectedStatus::Pass,
    use_options: None,
    metadata: None,
  };

  let t1 = mk_case("alpha");
  let t1_id = t1.id.stable_id("");
  let t2 = mk_case("beta login");

  let plan = TestPlan {
    documents: std::sync::Arc::default(),
    repetitions_expanded: false,
    suites: vec![TestSuite {
      name: "Demo".into(),
      file: "tests/demo.spec.ts".into(),
      tests: vec![t1, t2],
      annotations: Vec::new(),
      scope: std::sync::Arc::new(ferridriver_test::model::SuiteScope {
        key: "tests/demo.spec.ts::Demo".into(),
        mode: Some(SuiteMode::Parallel),
        ..Default::default()
      }),
    }],
    total_tests: 2,
    shard: None,
    fully_parallel: false,
  };

  let base_job = RunTestJobArgs {
    spec_path: PathBuf::from("tests/demo.spec.ts"),
    title: None,
    test_id: None,
    suite_key: None,
    attempt: 1,
    slot: 0,
    work_dir: None,
    project: None,
    browser: None,
    headless: None,
    timeout_ms: Some(4000),
    env: BTreeMap::new(),
  };

  // Ambiguous without title/testId.
  let err = select_test_assignment(&plan, &base_job).err().unwrap();
  assert_eq!(err.0, WorkerErrorCode::InvalidArgs);

  // Match by stable testId.
  let by_id = select_test_assignment(
    &plan,
    &RunTestJobArgs {
      test_id: Some(t1_id),
      ..base_job.clone()
    },
  )
  .expect("matched by testId");
  assert_eq!(by_id.test.id.name, "alpha");
  assert_eq!(by_id.test.timeout, Some(Duration::from_millis(4000)));
  assert_eq!(by_id.scope.key, "tests/demo.spec.ts::Demo");

  // Match by substring title.
  let by_title = select_test_assignment(
    &plan,
    &RunTestJobArgs {
      title: Some("LOGIN".into()),
      suite_key: Some("custom-suite".into()),
      ..base_job
    },
  )
  .expect("matched by title");
  assert_eq!(by_title.test.id.name, "beta login");
  assert_eq!(by_title.scope.key, "custom-suite");
}

#[tokio::test]
#[expect(clippy::too_many_lines, reason = "end-to-end worker dispatch lifecycle test")]
async fn dispatch_run_test_and_finish_suite_routing_and_before_all_eviction() {
  use ferridriver_test::model::{ExpectedStatus, SuiteMode, TestCase, TestId};

  let state = WorkerState::new(FerridriverConfig::default(), BrowserPoolConfig::default());
  let (tx, _rx) = mpsc::channel(16);

  // Invalid args on run_test -> InvalidArgs.
  let bad_run = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 20,
      verb: VERB_RUN_TEST.to_string(),
      args: serde_json::json!({}),
    },
    tx.clone(),
  )
  .await;
  assert!(!bad_run.ok);
  assert_eq!(bad_run.error.unwrap().code, WorkerErrorCode::InvalidArgs);

  // Missing spec file on run_test -> InvalidArgs.
  let missing_spec = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 21,
      verb: VERB_RUN_TEST.to_string(),
      args: serde_json::json!({ "specPath": "/nonexistent/missing.spec.ts" }),
    },
    tx.clone(),
  )
  .await;
  assert!(!missing_spec.ok);
  assert_eq!(missing_spec.error.unwrap().code, WorkerErrorCode::InvalidArgs);

  // Blank suiteKey on finish_suite -> InvalidArgs.
  let blank_suite = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 22,
      verb: VERB_FINISH_SUITE.to_string(),
      args: serde_json::json!({ "suiteKey": "   " }),
    },
    tx.clone(),
  )
  .await;
  assert!(!blank_suite.ok);
  assert_eq!(blank_suite.error.unwrap().code, WorkerErrorCode::InvalidArgs);

  // Pre-register a persistent WarmWorker in slot 0 and run two tests in the
  // same suite (no browser needed because neither test uses the page fixture),
  // then evict the suite via `worker.finish_suite` and assert beforeAll ran
  // once and afterAll ran on eviction!
  let before_all_calls = Arc::new(AtomicUsize::new(0));
  let after_all_calls = Arc::new(AtomicUsize::new(0));
  let hooks = Arc::new(ferridriver_test::model::Hooks {
    before_all: vec![{
      let counter = Arc::clone(&before_all_calls);
      Arc::new(move |_| {
        let counter = Arc::clone(&counter);
        Box::pin(async move {
          counter.fetch_add(1, Ordering::SeqCst);
          Ok(())
        })
      })
    }],
    after_all: vec![{
      let counter = Arc::clone(&after_all_calls);
      Arc::new(move |_| {
        let counter = Arc::clone(&counter);
        Box::pin(async move {
          counter.fetch_add(1, Ordering::SeqCst);
          Ok(())
        })
      })
    }],
    before_each: Vec::new(),
    after_each: Vec::new(),
  });

  let key = WarmWorkerKey {
    slot: 0,
    browser: BrowserKind::Chromium.name(),
    headless: true,
  };
  let warm_lock = Box::pin(get_or_spawn_warm_worker(
    &state,
    key,
    ferridriver_test::config::TestConfig::default(),
  ))
  .await
  .expect("spawn warm worker");

  for name in ["test-a", "test-b"] {
    let assignment = ferridriver_test::dispatcher::TestAssignment {
      test: TestCase {
        prepare: None,
        option_fixtures: None,
        id: TestId {
          root_path: None,
          repeat_each_index: 0,
          file: "tests/suite.spec.ts".into(),
          suite: Some("SuiteA".into()),
          name: name.into(),
          line: None,
          column: None,
        },
        test_fn: Arc::new(|_| Box::pin(async { Ok(()) })),
        fixture_requests: Vec::new(),
        annotations: Vec::new(),
        timeout: None,
        retries: None,
        expected_status: ExpectedStatus::Pass,
        use_options: None,
        metadata: None,
      },
      attempt: 1,
      scope: Arc::new(ferridriver_test::model::SuiteScope {
        key: "tests/suite.spec.ts::SuiteA".into(),
        hooks: (*hooks).clone(),
        mode: Some(SuiteMode::Parallel),
        ..Default::default()
      }),
    };
    let mut warm = warm_lock.lock().await;
    let run = warm.run_test(assignment).await;
    assert_eq!(run.result.outcome.status, ferridriver_test::model::TestStatus::Passed);
  }

  assert_eq!(
    before_all_calls.load(Ordering::SeqCst),
    1,
    "beforeAll must run once across warm dispatches"
  );
  assert_eq!(
    after_all_calls.load(Ordering::SeqCst),
    0,
    "afterAll must not run before finish_suite"
  );
  assert_eq!(warm_lock.lock().await.active_suite_count(), 1);

  // Dispatch `worker.finish_suite` through the JSON-RPC router!
  let finished = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 23,
      verb: VERB_FINISH_SUITE.to_string(),
      args: serde_json::json!({ "suiteKey": "tests/suite.spec.ts::SuiteA", "slot": 0 }),
    },
    tx.clone(),
  )
  .await;
  assert!(finished.ok, "finish_suite failed: {:?}", finished.error);
  let payload: FinishSuiteResultPayload = serde_json::from_value(finished.result.unwrap()).unwrap();
  assert_eq!(payload.suite_key, "tests/suite.spec.ts::SuiteA");
  assert_eq!(payload.workers_checked, 1);
  assert_eq!(payload.active_suites, 0);
  assert_eq!(
    after_all_calls.load(Ordering::SeqCst),
    1,
    "finish_suite must run afterAll"
  );

  // Shut down and verify both verbs return Draining afterward.
  let shutdown = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 24,
      verb: VERB_SHUTDOWN.to_string(),
      args: serde_json::Value::Null,
    },
    tx.clone(),
  )
  .await;
  assert!(shutdown.ok);

  let run_draining = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 25,
      verb: VERB_RUN_TEST.to_string(),
      args: serde_json::json!({ "specPath": "tests/suite.spec.ts" }),
    },
    tx.clone(),
  )
  .await;
  assert_eq!(run_draining.error.unwrap().code, WorkerErrorCode::Draining);

  let finish_draining = dispatch_command(
    Arc::clone(&state),
    WorkerCommand {
      id: 26,
      verb: VERB_FINISH_SUITE.to_string(),
      args: serde_json::json!({ "suiteKey": "tests/suite.spec.ts::SuiteA" }),
    },
    tx,
  )
  .await;
  assert_eq!(finish_draining.error.unwrap().code, WorkerErrorCode::Draining);
}

#[tokio::test]
async fn run_test_goes_by_the_job_and_the_files_as_they_are() {
  let dir = tempfile::tempdir().expect("tempdir");
  let spec = dir.path().join("job.spec.ts");
  let helper = dir.path().join("helper.ts");
  std::fs::write(
    &spec,
    "import { test, expect } from '@ferridriver/test';
     import { word } from './helper';
     test('reads', ({ baseURL }) => { throw new Error([word, process.env.JOB, baseURL].join(' ')); });
     test('fails as expected', () => { test.fail(); throw new Error('no'); });
     test('passes unexpectedly', () => { test.fail(); });",
  )
  .expect("spec");
  std::fs::write(&helper, "export const word = 'first';").expect("helper");

  let state = WorkerState::new(FerridriverConfig::default(), BrowserPoolConfig::default());
  let run = |title: &str, job: &str| {
    let command = WorkerCommand {
      id: 1,
      verb: VERB_RUN_TEST.to_string(),
      args: serde_json::json!({
        "specPath": spec,
        "title": title,
        "env": { "JOB": job, "BASE_URL": format!("http://{job}.example.com") },
      }),
    };
    let (tx, _rx) = mpsc::channel(16);
    let answer = Box::pin(dispatch_command(Arc::clone(&state), command, tx));
    async move {
      let answer = answer.await;
      assert!(answer.ok, "{:?}", answer.error);
      let ran: RunTestResultPayload = serde_json::from_value(answer.result.expect("a result")).expect("payload");
      ran
    }
  };
  let read = |ran: RunTestResultPayload| ran.error.expect("it throws what it read");

  let read_now = read(run("reads", "one").await);
  assert!(read_now.contains("first one http://one.example.com"), "{read_now}");
  let read_now = read(run("reads", "two").await);
  assert!(read_now.contains("first two http://two.example.com"), "{read_now}");
  let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
  std::fs::write(&helper, "export const word = 'second';").expect("helper");
  let file = std::fs::File::options().write(true).open(&helper).expect("helper");
  file.set_modified(later).expect("mtime");
  let read_now = read(run("reads", "two").await);
  assert!(read_now.contains("second two"), "{read_now}");

  let failed = run("fails as expected", "two").await;
  assert_eq!((failed.status.as_str(), failed.passed), ("failed", true));
  let passed = run("passes unexpectedly", "two").await;
  assert_eq!((passed.status.as_str(), passed.passed), ("passed", false));
  state.shutdown_warm_workers().await;
}
