//! Unit tests for `CdpTransport`, `CdpDispatcher`, lifecycle routing, and taps.

use super::*;

#[cfg(test)]
pub(crate) async fn verify_operation_budgets<M>(
  transport: CdpTransport,
  dispatcher: Arc<CdpDispatcher>,
  writer: tokio::sync::mpsc::Sender<M>,
  mut queued: tokio::sync::mpsc::Receiver<M>,
  placeholder: M,
) {
  use crate::operation_budget::OperationBudget;
  let params = serde_json::json!({});
  for timeout in [0, 90_000] {
    let mut command = Box::pin(OperationBudget::new(timeout).unwrap().scope(transport.send_raw(
      None,
      "Runtime.evaluate",
      &params,
    )));
    assert!(futures::poll!(&mut command).is_pending());
    assert!(queued.recv().await.is_some());
    tokio::time::advance(std::time::Duration::from_secs(61)).await;
    assert!(futures::poll!(&mut command).is_pending());
    assert_eq!(dispatcher.pending_count(), 1);
    let id = *dispatcher.pending.iter().next().unwrap().key();
    dispatcher.dispatch_message(
      serde_json::json!({"id":id,"result":{"value":42}})
        .to_string()
        .as_bytes(),
    );
    assert_eq!(command.await.unwrap()["value"], 42);
    assert_eq!(dispatcher.pending_count(), 0);
  }
  let mut command = Box::pin(transport.send_raw(None, "Runtime.evaluate", &params));
  assert!(futures::poll!(&mut command).is_pending());
  assert!(queued.recv().await.is_some());
  let id = *dispatcher.pending.iter().next().unwrap().key();
  drop(command);
  assert_eq!(dispatcher.pending_count(), 0);
  dispatcher.dispatch_message(serde_json::json!({"id":id,"result":{}}).to_string().as_bytes());
  assert_eq!(dispatcher.pending_count(), 0);
  writer
    .send(placeholder)
    .await
    .unwrap_or_else(|_| panic!("writer closed"));
  let mut command = Box::pin(OperationBudget::new(1000).unwrap().scope(transport.send_raw(
    None,
    "Runtime.evaluate",
    &params,
  )));
  assert!(futures::poll!(&mut command).is_pending());
  tokio::time::advance(std::time::Duration::from_secs(1)).await;
  assert!(command.await.unwrap_err().is_timeout_error());
  assert_eq!(dispatcher.pending_count(), 0);
  assert!(queued.recv().await.is_some());
  assert!(queued.try_recv().is_err());
}

#[cfg(test)]
mod dispatcher_tests {
  #[test]
  fn retired_contexts_are_not_replayed_to_later_observers() {
    use serde_json::json;
    for retired in [
      json!({"sessionId":"session","method":"Runtime.executionContextDestroyed","params":{"executionContextId":11}}),
      json!({"sessionId":"session","method":"Runtime.executionContextsCleared","params":{}}),
      json!({"sessionId":"session","method":"Page.frameDetached","params":{"frameId":"frame"}}),
      json!({"method":"Target.detachedFromTarget","params":{"sessionId":"session"}}),
      json!({"sessionId":"session","method":"Inspector.detached","params":{}}),
      serde_json::Value::Null,
    ] {
      let dispatcher = super::CdpDispatcher::new();
      dispatcher.dispatch_message(
        &serde_json::to_vec(
          &json!({"sessionId":"session","method":"Runtime.executionContextCreated",
        "params":{"context":{"id":11,"auxData":{"frameId":"frame","isDefault":true}}}}),
        )
        .unwrap(),
      );
      if retired.is_null() {
        dispatcher.fail_all_pending("fixture closed");
      } else {
        dispatcher.dispatch_message(&serde_json::to_vec(&retired).unwrap());
      }
      let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
      let observed = Arc::clone(&seen);
      dispatcher.register_lifecycle_tracker(
        "session",
        super::LifecycleTracker {
          navigations: std::sync::Arc::default(),
          frames: std::sync::Arc::new(std::sync::Mutex::new(crate::frame_cache::FrameCache::new("frame"))),
          frame_observer: std::sync::Arc::new(move |message| {
            observed.lock().unwrap().push(message.method().to_owned());
          }),
        },
      );
      assert!(
        seen.lock().unwrap().is_empty(),
        "retired context was replayed after {retired}"
      );
    }
  }

  #[test]
  fn closing_terminates_existing_and_late_event_subscriptions() {
    let dispatcher = super::CdpDispatcher::new();
    for _ in 0..2 {
      let broadcasts = [
        dispatcher.subscribe_events(),
        dispatcher.subscribe_event_method("Page.loadEventFired"),
        dispatcher.subscribe_event_domain("Page"),
      ];
      let taps = [
        dispatcher.tap_event_methods(&["Page.loadEventFired"], None),
        dispatcher.tap_event_domains(&["Page"], None),
        dispatcher.tap_all_events("sashoush"),
      ];
      dispatcher.fail_all_pending("closed");
      dispatcher.dispatch_message(br#"{"method":"Page.loadEventFired","sessionId":"sashoush","params":{}}"#);
      for mut receiver in broadcasts {
        assert!(matches!(
          receiver.try_recv(),
          Err(tokio::sync::broadcast::error::TryRecvError::Closed)
        ));
      }
      for mut receiver in taps {
        assert!(matches!(
          receiver.try_recv(),
          Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
        ));
      }
    }
  }

  #[test]
  fn closing_during_command_encoding_cannot_leave_a_pending_response() {
    let dispatcher = super::CdpDispatcher::new();
    dispatcher.fail_all_pending("closed during command encoding");
    let result = dispatcher.register_command(1, None, "Runtime.evaluate");
    assert!(matches!(result, Err(crate::FerriError::TargetClosed { .. })));
    assert_eq!(dispatcher.pending_count(), 0);
  }

  use super::*;
  use ferridriver_cdp_proto::Command as _;
  use ferridriver_cdp_proto::page::{Navigate, SetLifecycleEventsEnabled};
  use std::sync::atomic::{AtomicUsize, Ordering};
  use std::time::Instant;

  use crate::backend::NavLifecycle::{Commit, Load};
  use crate::backend::navigation::{Mark, Moved, Navigations};

  #[test]
  fn detaching_one_session_rejects_only_its_pending_commands() {
    for event in [
      br#"{"method":"Inspector.detached","sessionId":"closing","params":{"reason":"target_closed"}}"#.as_slice(),
      br#"{"method":"Target.detachedFromTarget","params":{"sessionId":"closing","targetId":"page"}}"#.as_slice(),
    ] {
      let dispatcher = CdpDispatcher::new();
      let (_, _, mut closing) = dispatcher
        .build_command(Some("closing"), "Runtime.evaluate", &serde_json::json!({}))
        .unwrap();
      let (_, _, mut live) = dispatcher
        .build_command(Some("live"), "Runtime.evaluate", &serde_json::json!({}))
        .unwrap();
      let (_, _, mut root) = dispatcher
        .build_command(None, "Target.getTargets", &serde_json::json!({}))
        .unwrap();
      dispatcher.dispatch_message(event);
      assert!(matches!(closing.try_recv(), Ok(Err(FerriError::TargetClosed { .. }))));
      assert!(matches!(live.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
      assert!(matches!(root.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
      assert_eq!(dispatcher.pending.len(), 2);
      dispatcher.fail_all_pending("test finished");
    }
  }

  #[test]
  fn commands_racing_session_detachment_report_target_closed() {
    let dispatcher = CdpDispatcher::new();
    let (id, _, mut response) = dispatcher
      .build_command(Some("closing"), "Runtime.evaluate", &serde_json::json!({}))
      .unwrap();
    dispatcher.dispatch_message(
      format!(r#"{{"id":{id},"error":{{"code":-32001,"message":"Session with given id not found."}}}}"#).as_bytes(),
    );
    assert!(matches!(response.try_recv(), Ok(Err(FerriError::TargetClosed { .. }))));
  }

  const NETWORK_EVENT: &[u8] = br#"{"method":"Network.requestWillBeSent","sessionId":"s1","params":{"requestId":"r1","request":{"url":"https://example.test/asset.js","method":"GET"},"type":"Script"}}"#;
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  #[ignore = "benchmark; run with --ignored --nocapture"]
  async fn bench_routed_event_dispatch_wakeups() {
    const EVENTS: usize = 2_000;
    const LISTENERS: usize = 8;

    let global = CdpDispatcher::new();
    let global_wakeups = Arc::new(AtomicUsize::new(0));
    let mut global_handles = Vec::with_capacity(LISTENERS);
    for _ in 0..LISTENERS {
      let mut rx = global.subscribe_events();
      let wakeups = Arc::clone(&global_wakeups);
      global_handles.push(tokio::spawn(async move {
        for _ in 0..EVENTS {
          let event = rx.recv().await.expect("global event");
          let _ = event.event();
          wakeups.fetch_add(1, Ordering::Relaxed);
        }
      }));
    }
    tokio::task::yield_now().await;
    let global_started = Instant::now();
    for _ in 0..EVENTS {
      global.dispatch_message(NETWORK_EVENT);
    }
    for handle in global_handles {
      handle.await.expect("global listener task");
    }
    let global_elapsed = global_started.elapsed();

    let routed = CdpDispatcher::new();
    let mut idle_method_receivers = [
      routed.subscribe_event_method("Runtime.consoleAPICalled"),
      routed.subscribe_event_method("Runtime.exceptionThrown"),
      routed.subscribe_event_method("Page.javascriptDialogOpening"),
      routed.subscribe_event_method("Page.fileChooserOpened"),
      routed.subscribe_event_method("Runtime.bindingCalled"),
      routed.subscribe_event_method("Page.screencastFrame"),
    ];
    let mut idle_domain_receivers = [
      routed.subscribe_event_domain("Browser"),
      routed.subscribe_event_domain("Fetch"),
    ];
    let routed_wakeups = Arc::new(AtomicUsize::new(0));
    let mut network_rx = routed.subscribe_event_domain("Network");
    let wakeups = Arc::clone(&routed_wakeups);
    let network_handle = tokio::spawn(async move {
      for _ in 0..EVENTS {
        let event = network_rx.recv().await.expect("routed network event");
        let _ = event.event();
        wakeups.fetch_add(1, Ordering::Relaxed);
      }
    });
    tokio::task::yield_now().await;
    let routed_started = Instant::now();
    for _ in 0..EVENTS {
      routed.dispatch_message(NETWORK_EVENT);
    }
    network_handle.await.expect("network listener task");
    let routed_elapsed = routed_started.elapsed();

    let idle_method_wakeups: usize = idle_method_receivers
      .iter_mut()
      .map(|rx| rx.try_recv().ok().map_or(0, |_| 1))
      .sum();
    let idle_domain_wakeups: usize = idle_domain_receivers
      .iter_mut()
      .map(|rx| rx.try_recv().ok().map_or(0, |_| 1))
      .sum();

    println!(
      "global broadcast: {:?}, wakeups={}",
      global_elapsed,
      global_wakeups.load(Ordering::Relaxed)
    );
    println!(
      "routed dispatch:   {:?}, wakeups={}, idle_wakeups={}",
      routed_elapsed,
      routed_wakeups.load(Ordering::Relaxed),
      idle_method_wakeups + idle_domain_wakeups
    );

    assert_eq!(global_wakeups.load(Ordering::Relaxed), EVENTS * LISTENERS);
    assert_eq!(routed_wakeups.load(Ordering::Relaxed), EVENTS);
    assert_eq!(idle_method_wakeups + idle_domain_wakeups, 0);
  }

  #[test]
  fn a_command_is_written_the_same_typed_prepared_or_raw() {
    let dispatcher = CdpDispatcher::new();
    let command = SetLifecycleEventsEnabled { enabled: true };
    let prepared = Prepared::new(&command);
    let method = SetLifecycleEventsEnabled::METHOD;
    let words = |built: Result<(u64, Vec<u8>, oneshot::Receiver<CdpResult>)>| {
      let (id, data, _answer) = built.expect("a command");
      let data = String::from_utf8(data).expect("utf8");
      data.replacen(&format!(r#""id":{id}"#), r#""id":0"#, 1)
    };
    for session in [Some("sess-9"), None] {
      let typed = words(dispatcher.build_command(session, method, &command));
      let raw = serde_json::json!({ "enabled": true });
      assert_eq!(words(dispatcher.build_command(session, method, &raw)), typed);
      assert_eq!(
        words(dispatcher.build_command(session, prepared.method(), prepared.params().unwrap())),
        typed
      );
      let session = session.map_or(String::new(), |session| format!(r#","sessionId":"{session}""#));
      assert_eq!(
        typed,
        format!(r#"{{"id":0,"method":"Page.setLifecycleEventsEnabled","params":{{"enabled":true}}{session}}}"#) + "\0"
      );
    }
  }

  /// A page with the main frame `f1` and what it has been told.
  fn register_test_tracker(
    dispatcher: &CdpDispatcher,
    session_id: &str,
  ) -> (Arc<Navigations>, Arc<std::sync::Mutex<crate::frame_cache::FrameCache>>) {
    let navigations = Arc::new(Navigations::default());
    let frames = Arc::new(std::sync::Mutex::new(crate::frame_cache::FrameCache::new("f1")));
    dispatcher.register_lifecycle_tracker(
      session_id,
      LifecycleTracker {
        navigations: Arc::clone(&navigations),
        frames: Arc::clone(&frames),
        frame_observer: frame_state_observer(Arc::clone(&frames), crate::events::EventEmitter::new()),
      },
    );
    (navigations, frames)
  }

  /// What `navigations` says without waiting.
  fn now(answer: impl Future<Output = Result<Moved>>) -> Option<Moved> {
    futures::FutureExt::now_or_never(answer).map(|moved| moved.expect("no navigation failed"))
  }

  fn document(loader: &str) -> Moved {
    Moved::NewDocument(loader.into())
  }

  #[test]
  fn frame_cache_is_current_when_lifecycle_waiters_are_released() {
    let dispatcher = CdpDispatcher::new();
    let (navigations, cache) = register_test_tracker(&dispatcher, "s1");
    dispatcher.dispatch_message(
      br#"{"method":"Page.frameNavigated","sessionId":"s1","params":{"frame":{"id":"f1","loaderId":"L1","url":"https://example.test/"}}}"#,
    );
    assert_eq!(now(navigations.replaced(Mark::default(), Commit)), Some(document("L1")));
    let shown = navigations.mark();
    assert_eq!(
      lock_or_recover(&cache).record("f1").unwrap().info.url,
      "https://example.test/"
    );
    dispatcher.dispatch_message(
      br#"{"method":"Page.frameNavigated","sessionId":"other","params":{"frame":{"id":"f1","loaderId":"L9","url":"https://wrong.test/"}}}"#,
    );
    assert_eq!(
      lock_or_recover(&cache).record("f1").unwrap().info.url,
      "https://example.test/"
    );
    dispatcher.dispatch_message(
      br#"{"method":"Page.frameAttached","sessionId":"s1","params":{"frameId":"child","parentFrameId":"f1"}}"#,
    );
    dispatcher.dispatch_message(
      br#"{"method":"Page.frameNavigated","sessionId":"s1","params":{"frame":{"id":"child","loaderId":"L3","parentId":"f1","name":"child","url":"https://example.test/frame"}}}"#,
    );
    dispatcher.dispatch_message(
      br#"{"method":"Page.navigatedWithinDocument","sessionId":"s1","params":{"frameId":"child","url":"https://example.test/frame#\u0061"}}"#,
    );
    assert_eq!(
      lock_or_recover(&cache).record("child").unwrap().info.url,
      "https://example.test/frame#a"
    );
    assert_eq!(
      now(navigations.moved(shown, Commit)),
      None,
      "a child's navigations are not the page's"
    );
    dispatcher.dispatch_message(
      br#"{"method":"Page.frameAttached","sessionId":"s1","params":{"frameId":"grandchild","parentFrameId":"child"}}"#,
    );
    dispatcher.dispatch_message(
      br#"{"method":"Page.frameDetached","sessionId":"s1","params":{"frameId":"child","reason":"swap"}}"#,
    );
    assert!(!lock_or_recover(&cache).record("child").unwrap().detached);
    assert!(lock_or_recover(&cache).record("grandchild").unwrap().detached);
    dispatcher.register_lifecycle_tracker(
      "remote",
      LifecycleTracker {
        navigations: Arc::default(),
        frames: Arc::clone(&cache),
        frame_observer: frame_state_observer_for_renderer(
          Arc::clone(&cache),
          crate::events::EventEmitter::new(),
          "child".into(),
          "f1".into(),
        ),
      },
    );
    dispatcher.dispatch_message(
      br#"{"method":"Page.frameNavigated","sessionId":"remote","params":{"frame":{"id":"child","loaderId":"L2","name":"child","url":"https://remote.test/"}}}"#,
    );
    assert_eq!(lock_or_recover(&cache).parent_id("child").as_deref(), Some("f1"));
    assert!(!lock_or_recover(&cache).record("child").unwrap().detached);
    assert_eq!(now(navigations.moved(shown, Commit)), None);
    dispatcher.dispatch_message(br#"{"method":"Page.frameDetached","sessionId":"s1","params":{"frameId":"child"}}"#);
    assert!(lock_or_recover(&cache).record("child").unwrap().detached);
  }

  #[test]
  fn iframe_target_subscriptions_replay_live_sessions_then_follow_wire_order() {
    let dispatcher = CdpDispatcher::new();
    dispatcher.dispatch_message(br#"{"method":"Target.attachedToTarget","sessionId":"parent","params":{"sessionId":"child","targetInfo":{"type":"iframe","targetId":"frame"}}}"#);
    let subscription = dispatcher.tap_iframe_targets();
    let mut events = subscription.events;
    let started = |event: &IframeTargetEvent| match event {
      IframeTargetEvent::Target(message) => attached_session(message).map(str::to_owned),
      _ => panic!("expected target event"),
    };
    assert_eq!(started(&events.try_recv().unwrap()).as_deref(), Some("child"));
    assert!(events.try_recv().is_err());
    dispatcher.dispatch_message(br#"{"method":"Target.attachedToTarget","sessionId":"child","params":{"sessionId":"nested","targetInfo":{"type":"iframe","targetId":"nested-frame"}}}"#);
    assert_eq!(started(&events.try_recv().unwrap()).as_deref(), Some("nested"));
    dispatcher.dispatch_message(
      br#"{"method":"Target.detachedFromTarget","sessionId":"parent","params":{"sessionId":"child"}}"#,
    );
    assert!(matches!(
      events.try_recv(),
      Ok(IframeTargetEvent::Target(message)) if message.method() == "Target.detachedFromTarget"
    ));
    assert!(dispatcher.tap_iframe_targets().events.try_recv().is_err());
    dispatcher.fail_all_pending("test disconnect");
    assert!(matches!(events.try_recv(), Ok(IframeTargetEvent::Closed)));
  }

  #[test]
  fn lifecycle_dispatch_commit_then_load_updates_state() {
    let dispatcher = CdpDispatcher::new();
    let (navigations, _) = register_test_tracker(&dispatcher, "s1");

    dispatcher.dispatch_message(
      br#"{"method":"Page.frameNavigated","sessionId":"s1","params":{"frame":{"id":"f1","loaderId":"L1","url":"https://example.test/"}}}"#,
    );
    assert_eq!(now(navigations.replaced(Mark::default(), Commit)), Some(document("L1")));
    assert_eq!(now(navigations.replaced(Mark::default(), Load)), None);

    dispatcher.dispatch_message(
      br#"{"method":"Page.lifecycleEvent","sessionId":"s1","params":{"frameId":"f1","loaderId":"L1","name":"load"}}"#,
    );
    assert_eq!(now(navigations.replaced(Mark::default(), Load)), Some(document("L1")));
  }

  #[test]
  fn lifecycle_dispatch_subframe_navigation_does_not_clobber_main() {
    let dispatcher = CdpDispatcher::new();
    let (navigations, _) = register_test_tracker(&dispatcher, "s1");

    dispatcher.dispatch_message(
      br#"{"method":"Page.frameNavigated","sessionId":"s1","params":{"frame":{"id":"f1","loaderId":"L1","url":"https://example.test/"}}}"#,
    );
    // Subframe commit carries a parentId; main-frame lifecycle must be untouched.
    dispatcher.dispatch_message(
      br#"{"method":"Page.frameNavigated","sessionId":"s1","params":{"frame":{"id":"f2","parentId":"f1","loaderId":"L2","url":"https://sub.example.test/"}}}"#,
    );
    let shown = navigations.mark();
    assert_eq!(now(navigations.replaced(shown, Commit)), None);
    assert_eq!(now(navigations.replaced(Mark::default(), Commit)), Some(document("L1")));
  }

  #[test]
  fn lifecycle_dispatch_mismatched_loader_id_is_ignored() {
    let dispatcher = CdpDispatcher::new();
    let (navigations, _) = register_test_tracker(&dispatcher, "s1");

    dispatcher.dispatch_message(
      br#"{"method":"Page.frameNavigated","sessionId":"s1","params":{"frame":{"id":"f1","loaderId":"L1","url":"https://example.test/"}}}"#,
    );
    // A subframe lifecycle event carries a different loaderId; it must not set load.
    dispatcher.dispatch_message(
      br#"{"method":"Page.lifecycleEvent","sessionId":"s1","params":{"frameId":"f2","loaderId":"OTHER","name":"load"}}"#,
    );
    assert_eq!(now(navigations.replaced(Mark::default(), Load)), None);
  }

  #[test]
  fn lifecycle_dispatch_target_crashed_sets_flag() {
    let dispatcher = CdpDispatcher::new();
    let (navigations, _) = register_test_tracker(&dispatcher, "s1");

    dispatcher.dispatch_message(br#"{"method":"Inspector.targetCrashed","sessionId":"s1","params":{}}"#);
    let waited = futures::FutureExt::now_or_never(navigations.moved(Mark::default(), Load));
    assert!(
      matches!(waited, Some(Err(crate::error::FerriError::TargetClosed { .. }))),
      "{waited:?}"
    );
  }

  #[test]
  fn tap_is_lossless_and_wire_ordered_across_domains() {
    let dispatcher = CdpDispatcher::new();
    let mut rx = dispatcher.tap_event_domains(&["Runtime", "Page"], Some("s1"));

    for i in 0..5000 {
      let (method, sid) = match i % 3 {
        0 => ("Runtime.executionContextCreated", "s1"),
        1 => ("Page.frameNavigated", "s1"),
        // Other-session traffic must be filtered out.
        _ => ("Runtime.executionContextCreated", "s2"),
      };
      dispatcher
        .dispatch_message(format!(r#"{{"method":"{method}","sessionId":"{sid}","params":{{"seq":{i}}}}}"#).as_bytes());
    }

    let mut seqs = Vec::new();
    while let Ok(msg) = rx.try_recv() {
      assert_eq!(msg.session(), Some("s1"));
      let params: serde_json::Value = serde_json::from_str(msg.params()).unwrap();
      seqs.push(params["seq"].as_i64().unwrap_or(-1));
    }
    let expected: Vec<i64> = (0..5000).filter(|i| i % 3 != 2).collect();
    assert_eq!(
      seqs, expected,
      "every own-session event delivered, in wire order, none dropped"
    );
  }

  #[test]
  fn tap_method_filter_and_browser_scoped_passthrough() {
    let dispatcher = CdpDispatcher::new();
    let mut rx = dispatcher.tap_event_methods(&["Browser.downloadWillBegin"], Some("s1"));

    // Browser-scoped event without sessionId passes a session-scoped tap.
    dispatcher.dispatch_message(br#"{"method":"Browser.downloadWillBegin","params":{"guid":"g1"}}"#);
    // Matching session passes; foreign session and foreign method do not.
    dispatcher.dispatch_message(br#"{"method":"Browser.downloadWillBegin","sessionId":"s1","params":{"guid":"g2"}}"#);
    dispatcher.dispatch_message(br#"{"method":"Browser.downloadWillBegin","sessionId":"s2","params":{"guid":"g3"}}"#);
    dispatcher.dispatch_message(br#"{"method":"Browser.downloadProgress","sessionId":"s1","params":{"guid":"g4"}}"#);

    let mut guids = Vec::new();
    while let Ok(msg) = rx.try_recv() {
      let params: serde_json::Value = serde_json::from_str(msg.params()).unwrap();
      guids.push(params["guid"].as_str().unwrap_or_default().to_string());
    }
    assert_eq!(guids, ["g1", "g2"]);
  }

  #[test]
  fn tap_pruned_after_receiver_drop() {
    let dispatcher = CdpDispatcher::new();
    let rx = dispatcher.tap_event_domains(&["Network"], None);
    drop(rx);
    dispatcher.dispatch_message(br#"{"method":"Network.requestWillBeSent","sessionId":"s1","params":{}}"#);
    let empty = dispatcher.domain_taps.get("Network").is_none_or(|taps| taps.is_empty());
    assert!(empty, "dead tap must be pruned on next dispatch");
  }

  #[test]
  fn a_navigation_dirties_the_network_of_its_session() {
    let dispatcher = CdpDispatcher::new();
    let cmd = Navigate {
      url: "https://example.com/",
      ..Navigate::default()
    };
    let (id, bytes, _rx) = dispatcher.build_command(Some("s1"), Navigate::METHOD, &cmd).unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(bytes.strip_suffix(&[0]).unwrap()).unwrap();
    assert_eq!(parsed["id"], id);
    assert_eq!(parsed["method"], "Page.navigate");
    assert_eq!(parsed["sessionId"], "s1");
    assert_eq!(parsed["params"], serde_json::json!({ "url": "https://example.com/" }));

    let dirty = dispatcher.take_session_dirty("s1");
    assert!(dirty.network, "non-blank Page.navigate must set network dirty bit");
  }
}
