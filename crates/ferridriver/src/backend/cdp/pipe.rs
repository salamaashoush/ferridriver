//! Pipe transport for CDP — NUL-delimited JSON over Unix socketpair.
//!
//! Chrome's `--remote-debugging-pipe` uses fd 3/4 for CDP communication.
//! We create a Unix socketpair, dup to fd 3/4, and communicate over the parent end.
//! All dispatch logic (responses, nav waiters, lifecycle, broadcast) is in `CdpDispatcher`.

use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;

use ferridriver_transport::pipe::{read_frames, write_frames};

use super::transport::{CdpDispatcher, CdpTransport};
use crate::backend::pipe_child::PipedChild;
use crate::backend::process::OwnedChild;
use crate::error::{FerriError, Result};

/// Pipe transport launcher for CDP (`--remote-debugging-pipe` over fd 3/4).
pub struct PipeTransport;

impl PipeTransport {
  /// Spawn a Chrome process with `--remote-debugging-pipe` and wire up transport.
  ///
  /// # Errors
  ///
  /// Returns an error if the Chrome process fails to launch or pipe setup fails.
  pub fn spawn(
    chromium_path: &str,
    user_data_dir: &Path,
    extra_flags: &[String],
    owns_user_data_dir: bool,
    env: &rustc_hash::FxHashMap<String, String>,
  ) -> Result<(CdpTransport, OwnedChild)> {
    let mut args = vec![
      format!("--user-data-dir={}", user_data_dir.display()),
      "--remote-debugging-pipe".to_string(),
    ];
    args.extend_from_slice(extra_flags);
    args.push("--no-startup-window".into());
    let PipedChild { child, read, write } = spawn(chromium_path, &args, env)
      .map_err(|error| FerriError::io(format!("Failed to launch {chromium_path}"), error))?;
    // Track before the handshake: a process killed between spawn and
    // `ChildGroup` would otherwise leave a browser nothing knows about.
    crate::backend::process::track_spawned(child.id().unwrap_or(0), Some(user_data_dir), owns_user_data_dir);

    let dispatcher = Arc::new(CdpDispatcher::new());
    let (queue, queued) = tokio::sync::mpsc::channel::<Vec<u8>>(256);
    let (shutdown, mut stopping) = tokio::sync::watch::channel(false);
    let writer = tokio::spawn(async move {
      tokio::select! {
        biased;
        _ = stopping.wait_for(|stopping| *stopping) => {},
        () = write_frames(write, queued) => {},
      }
    });
    let reader = {
      let (dispatcher, ended) = (Arc::clone(&dispatcher), shutdown.clone());
      tokio::spawn(async move {
        read_frames(read, |frame| {
          dispatcher.dispatch_message(frame);
          ControlFlow::Continue(())
        })
        .await;
        // Chrome is gone: what waits for an answer hears so now, and not
        // when its time is up.
        dispatcher.fail_all_pending("CDP transport closed (chrome exited)");
        ended.send_replace(true);
      })
    };
    let transport = CdpTransport::from_pipe(
      queue,
      dispatcher,
      crate::backend::transport_tasks::TransportTasks::new(shutdown, vec![reader, writer]),
    );
    Ok((transport, child))
  }
}

/// Start Chrome on the shared pipe. The environment is merged onto the
/// inherited one: an instance may need another proxy or locale than its
/// siblings in this process.
#[cfg(unix)]
fn spawn(
  chromium_path: &str,
  args: &[String],
  env: &rustc_hash::FxHashMap<String, String>,
) -> std::io::Result<PipedChild> {
  let env: Vec<(String, Option<String>)> = env.iter().map(|(k, v)| (k.clone(), Some(v.clone()))).collect();
  let (output, writer) = std::io::pipe()?;
  let child = crate::backend::pipe_child::spawn(Path::new(chromium_path), args, &env, Some(writer))?;
  crate::backend::process::drain_pipe(output)?;
  Ok(child)
}

/// Chrome does not read descriptors 3 and 4 on Windows. It takes the
/// handles of the pipe by their values, from a switch.
#[cfg(windows)]
fn spawn(
  chromium_path: &str,
  args: &[String],
  env: &rustc_hash::FxHashMap<String, String>,
) -> std::io::Result<PipedChild> {
  use crate::backend::windows_spawn::{PipePair, inheritable, pipe_pair};
  use std::os::windows::io::AsRawHandle as _;

  let mut command = tokio::process::Command::new(chromium_path);
  command
    .envs(env)
    .args(args)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped())
    .kill_on_drop(true);
  // Made and handed over under the same exclusion as the spawn, so no other
  // launch inherits this browser's ends while they are inheritable.
  let (mut child, pair) = crate::backend::process::spawn_exclusive(|| {
    let pair = pipe_pair("cdp")?;
    inheritable(&pair.theirs_read)?;
    inheritable(&pair.theirs_write)?;
    command.arg(format!(
      "--remote-debugging-io-pipes={},{}",
      pair.theirs_read.as_raw_handle() as usize,
      pair.theirs_write.as_raw_handle() as usize,
    ));
    Ok::<_, std::io::Error>((command.spawn()?, pair))
  })?;
  crate::backend::process::drain_child_stderr(&mut child);
  let PipePair {
    ours_read, ours_write, ..
  } = pair;
  Ok(PipedChild {
    child: child.into(),
    read: Box::new(ours_read),
    write: Box::new(ours_write),
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test(start_paused = true)]
  async fn operation_budgets_cover_replies_queueing_and_cancellation() {
    let dispatcher = Arc::new(CdpDispatcher::new());
    let (write_tx, queued) = tokio::sync::mpsc::channel(1);
    let transport = CdpTransport::from_pipe(
      write_tx.clone(),
      Arc::clone(&dispatcher),
      crate::backend::transport_tasks::TransportTasks::new(tokio::sync::watch::channel(false).0, Vec::new()),
    );
    super::super::transport::verify_operation_budgets(transport, dispatcher, write_tx, queued, vec![0]).await;
  }

  fn context_test_page(transport: Arc<CdpTransport>, session: &str) -> super::super::CdpPage {
    use super::super::{AttachTasks, CdpBrowser};
    let browser = CdpBrowser {
      transport,
      child: Arc::default(),
      attached_targets: Arc::default(),
      spares: Arc::default(),
      version: Arc::from("Chrome/fixture"),
      user_agent: Arc::from(""),
      isolated_contexts: true,
      flavor: super::super::CdpFlavor::Chromium,
      headful: false,
      default_overrides: super::super::DefaultOverrides::Apply,
      front_tab: Arc::default(),
      popup_taps: Arc::default(),
      create_ledger: Arc::default(),
      popups: crate::backend::PopupWatch::default(),
      user_data_dir: None,
      flushes_on_close: false,
      connections: None,
      network_registry: Arc::default(),
      downloads_dir: crate::backend::cdp::new_downloads_dir().unwrap(),
      attach_tasks: Arc::new(AttachTasks(Vec::new())),
      webdriver: None,
      android: None,
    };
    browser.adopted_page("frame".into(), Some(session.into()))
  }

  #[tokio::test(flavor = "current_thread")]
  async fn evaluation_uses_context_events_that_precede_its_barrier_response() {
    use serde_json::json;
    for session in ["page-session", "renderer-session"] {
      let dispatcher = Arc::new(CdpDispatcher::new());
      let (write_tx, mut queued) = tokio::sync::mpsc::channel(4);
      let transport = Arc::new(CdpTransport::from_pipe(
        write_tx,
        Arc::clone(&dispatcher),
        crate::backend::transport_tasks::TransportTasks::new(tokio::sync::watch::channel(false).0, Vec::new()),
      ));
      let page = context_test_page(Arc::clone(&transport), session);
      transport.register_lifecycle_tracker(session, page.navigation_tracker());
      let created = |session: &str, id| {
        json!({"sessionId":session, "method":"Runtime.executionContextCreated",
        "params":{"context":{"id":id,"auxData":{"frameId":"frame","isDefault":true}}}})
      };
      dispatcher.dispatch_message(&serde_json::to_vec(&created(session, 11)).unwrap());
      tokio::task::yield_now().await;
      assert_eq!(page.resolve_frame_context("frame").await.unwrap(), 11);
      let barrier_command = ferridriver_cdp_proto::browser::GetVersion {};
      let mut barrier = Box::pin(transport.send(Some(session), &barrier_command));
      assert!(futures::poll!(&mut barrier).is_pending());
      let message = queued.try_recv().unwrap();
      let request: serde_json::Value = serde_json::from_slice(message.strip_suffix(&[0]).unwrap()).unwrap();
      for event in [
        json!({"sessionId":session,"method":"Runtime.executionContextDestroyed","params":{"executionContextId":11}}),
        created(session, 12),
        created("another-session", 99),
        json!({"id":request["id"],"result":{}}),
      ] {
        dispatcher.dispatch_message(&serde_json::to_vec(&event).unwrap());
      }
      assert!(matches!(futures::poll!(&mut barrier), std::task::Poll::Ready(Ok(_))));
      let context = page.resolve_frame_context("frame").await.unwrap();
      let mut evaluation =
        Box::pin(page.call_utility_in_context("() => 42", &[], &[], Some(context), Some(true), true));
      assert!(futures::poll!(&mut evaluation).is_pending());
      let message = queued.try_recv().unwrap();
      let request: serde_json::Value = serde_json::from_slice(message.strip_suffix(&[0]).unwrap()).unwrap();
      page.dispose_local();
      assert_eq!(request["method"], "Runtime.callFunctionOn");
      assert_eq!(request["sessionId"], session);
      assert_eq!(
        request["params"]["executionContextId"], 12,
        "first dispatch used an obsolete context"
      );
    }
  }

  /// A goto costs what its one command does: nothing is asked before it, and
  /// everything it waits for the browser tells unasked.
  #[tokio::test(flavor = "current_thread")]
  async fn a_goto_is_one_round_trip() {
    use serde_json::json;
    let dispatcher = Arc::new(CdpDispatcher::new());
    let (write_tx, mut queued) = tokio::sync::mpsc::channel(8);
    let transport = Arc::new(CdpTransport::from_pipe(
      write_tx,
      Arc::clone(&dispatcher),
      crate::backend::transport_tasks::TransportTasks::new(tokio::sync::watch::channel(false).0, Vec::new()),
    ));
    let page = context_test_page(Arc::clone(&transport), "session");
    transport.register_lifecycle_tracker("session", page.navigation_tracker());
    let url = "http://example.com/";
    let mut goto = Box::pin(page.goto(url, crate::backend::NavLifecycle::Load, 0, None));
    assert!(futures::poll!(&mut goto).is_pending());
    let message = queued.try_recv().unwrap();
    let request: serde_json::Value = serde_json::from_slice(message.strip_suffix(&[0]).unwrap()).unwrap();
    assert_eq!(request["method"], "Page.navigate");
    for event in [
      json!({"id":request["id"],"result":{"frameId":"page","loaderId":"loader"}}),
      json!({"sessionId":"session","method":"Page.frameNavigated",
        "params":{"frame":{"id":"page","loaderId":"loader","url":url}}}),
      json!({"sessionId":"session","method":"Page.lifecycleEvent",
        "params":{"frameId":"page","loaderId":"loader","name":"load","timestamp":1}}),
    ] {
      assert!(futures::poll!(&mut goto).is_pending());
      dispatcher.dispatch_message(&serde_json::to_vec(&event).unwrap());
    }
    assert!(goto.await.unwrap().is_none());
    assert!(queued.try_recv().is_err(), "goto sent more than its navigation");
    page.dispose_local();
  }

  #[tokio::test(flavor = "current_thread")]
  async fn existing_contexts_are_available_when_a_page_observer_attaches_late() {
    use serde_json::json;
    let dispatcher = Arc::new(CdpDispatcher::new());
    let (write_tx, _queued) = tokio::sync::mpsc::channel(4);
    let transport = Arc::new(CdpTransport::from_pipe(
      write_tx,
      Arc::clone(&dispatcher),
      crate::backend::transport_tasks::TransportTasks::new(tokio::sync::watch::channel(false).0, Vec::new()),
    ));
    let created = |session: &str, frame: &str, id, default| {
      json!({"sessionId":session,"method":"Runtime.executionContextCreated",
      "params":{"context":{"id":id,"auxData":{"frameId":frame,"isDefault":default}}}})
    };
    for event in [
      created("existing", "child", 11, true),
      created("existing", "frame", 20, true),
      created("existing", "child", 99, false),
      created("another", "child", 55, true),
      json!({"sessionId":"existing","method":"Runtime.executionContextDestroyed","params":{"executionContextId":11}}),
      created("existing", "child", 12, true),
      created("existing", "child", 77, false),
    ] {
      dispatcher.dispatch_message(&serde_json::to_vec(&event).unwrap());
    }
    let page = context_test_page(Arc::clone(&transport), "existing");
    transport.register_lifecycle_tracker("existing", page.navigation_tracker());
    let child = page.peek_frame_context("child");
    let main = page.peek_frame_context("frame");
    page.dispose_local();
    assert_eq!(
      child,
      Some(12),
      "existing child context was lost before observer registration"
    );
    assert_eq!(main, Some(20));
  }

  #[test]
  fn binding_source_is_captured_before_context_id_reuse() {
    use super::super::CdpPage;
    use serde_json::json;
    let contexts = Arc::new(std::sync::RwLock::new(rustc_hash::FxHashMap::default()));
    let notify = Arc::new(tokio::sync::Notify::new());
    let (sender, mut queued) = tokio::sync::mpsc::unbounded_channel();
    let called = |call| sender.send(call).unwrap();
    let created = |frame| {
      json!({"method":"Runtime.executionContextCreated",
      "params":{"context":{"id":11,"auxData":{"frameId":frame,"isDefault":true}}}})
    };
    for event in [
      created("child"),
      json!({"method":"Runtime.bindingCalled","params":{"name":"__fd_binding__","executionContextId":11,
        "payload":json!({"name":"report","seq":1,"args":["sashoush"]}).to_string()}}),
      json!({"method":"Runtime.executionContextsCleared","params":{}}),
      created("replacement"),
    ] {
      let params = event["params"].to_string();
      let event = <ferridriver_cdp_proto::CdpEvent as ferridriver_cdp_proto::Event>::parse(
        event["method"].as_str().unwrap(),
        params.as_bytes(),
      );
      let event = event.unwrap().unwrap();
      CdpPage::handle_tracker_event(&event, &contexts, &Arc::default(), &notify, &Arc::from("main"), &called);
    }
    let call = queued.try_recv().unwrap();
    assert_eq!(call.source.frame, "child");
    assert_eq!(call.source.page, "main");
    assert_eq!(call.ctx_id, 11);
    let payload: serde_json::Value = serde_json::from_str(&call.payload).unwrap();
    assert_eq!(payload["args"], json!(["sashoush"]));
    assert_eq!(contexts.read().unwrap().get("replacement"), Some(&11));
    assert!(!contexts.read().unwrap().contains_key("child"));
  }

  fn tracker(
    transport: Arc<CdpTransport>,
    navigations: &Arc<crate::backend::navigation::Navigations>,
  ) -> Arc<super::super::NetworkTracker> {
    let page: Arc<str> = Arc::from("page");
    let requests = crate::backend::SharedPageState::new(&page).requests(Arc::clone(&page), navigations);
    Arc::new(super::super::NetworkTracker::new(transport, requests, page))
  }

  #[tokio::test(flavor = "current_thread")]
  async fn fetch_listener_captures_requests_before_its_task_is_polled()
  -> std::result::Result<(), Box<dyn std::error::Error>> {
    let dispatcher = Arc::new(CdpDispatcher::new());
    let (write_tx, mut write_rx) = tokio::sync::mpsc::channel(1);
    let transport = Arc::new(CdpTransport::from_pipe(
      write_tx,
      Arc::clone(&dispatcher),
      crate::backend::transport_tasks::TransportTasks::new(tokio::sync::watch::channel(false).0, Vec::new()),
    ));
    let listener = super::super::CdpPage::spawn_fetch_listener(
      tracker(transport, &Arc::default()),
      Some(Arc::from("session")),
      Arc::new(tokio::sync::RwLock::new(Vec::new())),
      super::super::Credentials {
        server: Arc::new(tokio::sync::RwLock::new(None)),
        proxy: Arc::new(tokio::sync::RwLock::new(None)),
      },
    );
    dispatcher.dispatch_message(&serde_json::to_vec(&serde_json::json!({
      "sessionId": "session", "method": "Fetch.requestPaused",
      "params": { "requestId": "first-request", "frameId": "page", "request": { "url": "http://example.com/" } }
    }))?);
    let command = tokio::time::timeout(std::time::Duration::from_secs(1), write_rx.recv()).await;
    listener.abort();
    let command = command?.ok_or("paused request was lost before the listener task started")?;
    let command: serde_json::Value = serde_json::from_slice(command.strip_suffix(&[0]).unwrap_or(&command))?;
    assert_eq!(command["method"], "Fetch.continueRequest");
    assert_eq!(command["params"]["requestId"], "first-request");
    dispatcher.dispatch_message(&serde_json::to_vec(
      &serde_json::json!({ "id": command["id"], "result": {} }),
    )?);
    Ok(())
  }

  #[tokio::test(flavor = "current_thread")]
  async fn network_listener_captures_events_before_its_task_is_polled()
  -> std::result::Result<(), Box<dyn std::error::Error>> {
    let dispatcher = Arc::new(CdpDispatcher::new());
    let (write_tx, _write_rx) = tokio::sync::mpsc::channel(1);
    let transport = Arc::new(CdpTransport::from_pipe(
      write_tx,
      Arc::clone(&dispatcher),
      crate::backend::transport_tasks::TransportTasks::new(tokio::sync::watch::channel(false).0, Vec::new()),
    ));
    let log = Arc::new(tokio::sync::RwLock::new(Vec::new()));
    let navigation = Arc::new(crate::backend::navigation::Navigations::default());
    let listener = super::super::CdpPage::spawn_network_listener(
      tracker(transport, &navigation),
      Some(Arc::from("session")),
      Arc::clone(&log),
      Arc::clone(&navigation),
      crate::events::EventEmitter::new(),
    );
    for event in [
      serde_json::json!({
        "sessionId": "session", "method": "Network.requestWillBeSent",
        "params": {"requestId": "document", "loaderId": "document", "type": "Document", "frameId": "page",
          "initiator": {"type": "other"},
          "request": {"url": "http://example.com/", "method": "GET", "headers": {}}}
      }),
      serde_json::json!({
        "sessionId": "session", "method": "Network.responseReceived",
        "params": {"requestId": "document", "loaderId": "document", "response": {
          "url": "http://example.com/", "status": 200, "statusText": "OK", "headers": {}}}
      }),
      // An iframe's document: a navigation request too, but not the page's.
      serde_json::json!({
        "sessionId": "session", "method": "Network.requestWillBeSent",
        "params": {"requestId": "frame", "loaderId": "frame", "type": "Document", "frameId": "child",
          "initiator": {"type": "parser"},
          "request": {"url": "http://example.com/frame", "method": "GET", "headers": {}}}
      }),
      serde_json::json!({
        "sessionId": "session", "method": "Page.frameNavigated",
        "params": {"frame": {"id": "page", "loaderId": "document", "url": "http://example.com/"}}
      }),
    ] {
      dispatcher.dispatch_message(&serde_json::to_vec(&event)?);
    }
    let shown = crate::backend::navigation::Moved::NewDocument("document".into());
    let response = tokio::time::timeout(std::time::Duration::from_secs(1), navigation.response(shown)).await;
    listener.abort();
    let response = response?.ok_or("initial navigation was lost before the listener task started")?;
    assert_eq!(response.status(), 200);
    assert_eq!(response.url(), "http://example.com/");
    assert_eq!(log.read().await.len(), 2);
    Ok(())
  }
}
