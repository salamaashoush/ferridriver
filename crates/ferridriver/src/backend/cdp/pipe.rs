//! Pipe transport for CDP — NUL-delimited JSON over Unix socketpair.
//!
//! Chrome's `--remote-debugging-pipe` uses fd 3/4 for CDP communication.
//! We create a Unix socketpair, dup to fd 3/4, and communicate over the parent end.
//! All dispatch logic (responses, nav waiters, lifecycle, broadcast) is in `CdpDispatcher`.

use std::path::Path;
use std::sync::Arc;
#[cfg(windows)]
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::transport::{CdpDispatcher, CdpTransport};
use crate::error::{FerriError, Result};

#[cfg(unix)]
type PipeReader = tokio::net::unix::OwnedReadHalf;
#[cfg(unix)]
type PipeWriter = tokio::net::unix::OwnedWriteHalf;
#[cfg(windows)]
type PipeReader = Box<dyn AsyncRead + Send + Unpin>;
#[cfg(windows)]
type PipeWriter = Box<dyn AsyncWrite + Send + Unpin>;

/// Drain every NUL-terminated CDP message in `rx` without per-frame atomic
/// refcount operations or allocations, compacting only any trailing partial
/// frame after all complete messages have been dispatched.
fn drain_nul_frames(rx: &mut Vec<u8>, scan_from: usize, mut on_frame: impl FnMut(&[u8])) {
  let mut pos = 0usize;
  let mut search_from = scan_from;
  while let Some(rel) = memchr::memchr(0, &rx[search_from..]) {
    let nul_pos = search_from + rel;
    if nul_pos > pos {
      on_frame(&rx[pos..nul_pos]);
    }
    pos = nul_pos + 1;
    search_from = pos;
  }
  if pos == rx.len() {
    rx.clear();
  } else if pos > 0 {
    let remaining = rx.len() - pos;
    rx.copy_within(pos.., 0);
    rx.truncate(remaining);
  }
}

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
  ) -> Result<(CdpTransport, tokio::process::Child)> {
    let mut command = tokio::process::Command::new(chromium_path);
    // Per-instance environment, merged onto the inherited one: an
    // instance may need a different proxy, locale or vendor-specific
    // variable than its siblings in the same process.
    command.envs(env);
    command.arg(format!("--user-data-dir={}", user_data_dir.display()));
    command.arg("--remote-debugging-pipe");
    for flag in extra_flags {
      command.arg(flag);
    }
    command.arg("--no-startup-window");
    command
      .stdin(std::process::Stdio::null())
      .stdout(std::process::Stdio::null())
      .stderr(std::process::Stdio::piped())
      .kill_on_drop(true);

    let (mut child, reader, writer) = spawn_with_pipes(&mut command, chromium_path)?;
    // Track before the handshake: a process killed between spawn and
    // `ChildGroup` would otherwise leave a browser nothing knows about.
    crate::backend::process::track_spawned(child.id().unwrap_or(0), Some(user_data_dir), owns_user_data_dir);
    crate::backend::process::drain_child_stderr(&mut child);

    let dispatcher = Arc::new(CdpDispatcher::new());

    // Writer task: batches queued messages into a single write_all syscall,
    // writing single uncontended frames directly without an extra memcpy.
    let (write_tx, mut write_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(256);
    let (shutdown, mut stopping) = tokio::sync::watch::channel(false);
    let writer_task = tokio::spawn(async move {
      let mut writer: PipeWriter = writer;
      let mut buf = Vec::with_capacity(8192);
      tokio::select! {
        biased;
        _ = stopping.wait_for(|stopping| *stopping) => {},
        () = async {
          while let Some(first) = write_rx.recv().await {
            if let Ok(second) = write_rx.try_recv() {
              buf.clear();
              buf.extend_from_slice(&first);
              buf.extend_from_slice(&second);
              while let Ok(more) = write_rx.try_recv() {
                buf.extend_from_slice(&more);
              }
              if writer.write_all(&buf).await.is_err() {
                break;
              }
            } else if writer.write_all(&first).await.is_err() {
              break;
            }
          }
        } => {},
      }
    });

    // Reader task: reads NUL-delimited messages, dispatches via CdpDispatcher.
    //
    // Uses a reusable `Vec<u8>` + `memchr::memchr` slice scanning:
    //   1. `memchr` uses SIMD (NEON/SSE2) for NUL scanning, starting from
    //      `scan_from` so partial frames are never rescanned.
    //   2. Dispatching borrowed `&rx[pos..nul_pos]` slices avoids per-frame
    //      `BytesMut::split_to` atomic refcount updates and reallocations.
    //   3. When all complete frames are consumed, `rx.clear()` resets in O(1);
    //      only a trailing partial frame is compacted via `copy_within`.
    let dispatcher2 = Arc::clone(&dispatcher);
    let reader_ended = shutdown.clone();
    let reader_task = tokio::spawn(async move {
      let mut reader: PipeReader = reader;
      let mut rx = Vec::with_capacity(64 * 1024);

      loop {
        let scan_from = rx.len();
        rx.reserve(32 * 1024);
        match reader.read_buf(&mut rx).await {
          Ok(0) | Err(_) => {
            // Pipe EOF / error — chrome exited. Drain every pending
            // oneshot so in-flight `send_command` awaits return with
            // `target_closed` instead of stalling until the 30s
            // response timeout. Without this, any close path that
            // SIGKILLs chrome while requests are in flight makes
            // every queued caller wait the full timeout.
            dispatcher2.fail_all_pending("CDP transport closed (chrome exited)");
            reader_ended.send_replace(true);
            return;
          },
          Ok(_) => {},
        }

        drain_nul_frames(&mut rx, scan_from, |frame| dispatcher2.dispatch_message(frame));
      }
    });

    let transport = CdpTransport::from_pipe(
      write_tx,
      dispatcher,
      crate::backend::transport_tasks::TransportTasks::new(shutdown, vec![reader_task, writer_task]),
    );
    Ok((transport, child))
  }
}

// ── Platform-specific pipe spawning ──

/// Places the child end of the socket pair on fds 3 and 4 of the forked
/// Chrome, where `--remote-debugging-pipe` reads and writes, and puts Chrome
/// in its own session so `kill_process_group` takes down every renderer, GPU
/// and zygote helper with it (see `backend::process`). Any other number the
/// socket has in the child is close-on-exec, as std opens every socket.
#[cfg(unix)]
#[expect(
  unsafe_code,
  reason = "pre_exec has no safe form, and Chrome reads the pipe from the raw descriptor numbers 3 and 4, which no owned-fd API can name"
)]
fn hand_pipe_to_child(command: &mut tokio::process::Command, child_fd: std::os::fd::RawFd) {
  let place_fds = move || -> std::io::Result<()> {
    rustix::process::setsid()?;
    // SAFETY: `child_fd` belongs to the `UnixStream` that `spawn_with_pipes`
    // keeps alive until `spawn` returns, and the forked child runs this on
    // its own copy of the descriptor table, so the descriptor stays open for
    // the whole closure.
    let socket = unsafe { std::os::fd::BorrowedFd::borrow_raw(child_fd) };
    for target in [3, 4] {
      if child_fd == target {
        let flags = rustix::io::fcntl_getfd(socket)?;
        rustix::io::fcntl_setfd(socket, flags.difference(rustix::io::FdFlags::CLOEXEC))?;
      } else {
        // SAFETY: `dup2` takes plain descriptor numbers and is
        // async-signal-safe; whatever held `target` in the child is closed
        // and replaced, which is the point.
        let placed = unsafe { libc::dup2(child_fd, target) };
        if placed == -1 {
          return Err(std::io::Error::last_os_error());
        }
      }
    }
    Ok(())
  };
  // SAFETY: `place_fds` runs between fork and exec, where only
  // async-signal-safe work is sound. It makes only the `setsid`, `fcntl` and
  // `dup2` syscalls and allocates nothing, errors included.
  unsafe {
    command.pre_exec(place_fds);
  }
}

#[cfg(unix)]
fn spawn_with_pipes(
  command: &mut tokio::process::Command,
  _chromium_path: &str,
) -> Result<(tokio::process::Child, PipeReader, PipeWriter)> {
  use std::os::unix::io::AsRawFd;

  // The socket pair is made under the same exclusion as the spawn: another
  // launch forking while it is not yet close-on-exec would hand its browser
  // this one's pipe, and the reader would never see this Chrome die.
  let (child, parent_sock) = crate::backend::process::spawn_exclusive(|| {
    let (parent_sock, child_sock) =
      std::os::unix::net::UnixStream::pair().map_err(|e| FerriError::Backend(format!("socketpair: {e}")))?;
    // Borrow the raw fd for `pre_exec`; ownership stays with `child_sock`
    // so the parent's copy is CLOSED (via Drop) right after `spawn()`.
    // Holding it open meant the reader could never see EOF when Chrome
    // died — a live in-process fd to the child end kept the socketpair
    // open, `fail_all_pending` never fired, and every in-flight command
    // ate the full 30s timeout instead of failing fast.
    let child_fd = child_sock.as_raw_fd();

    hand_pipe_to_child(command, child_fd);

    let child = command
      .spawn()
      .map_err(|e| FerriError::Backend(format!("Failed to launch Chrome with --remote-debugging-pipe: {e}")))?;
    drop(child_sock);
    Ok::<_, FerriError>((child, parent_sock))
  })?;

  parent_sock
    .set_nonblocking(true)
    .map_err(|e| FerriError::Backend(format!("set_nonblocking: {e}")))?;
  let stream =
    tokio::net::UnixStream::from_std(parent_sock).map_err(|e| FerriError::Backend(format!("tokio stream: {e}")))?;
  // `into_split` avoids the `BiLock` mutex contention of `tokio::io::split`
  // so CDP reads and writes progress concurrently with static dispatch.
  let (reader, writer) = stream.into_split();
  Ok((child, reader, writer))
}

#[cfg(windows)]
fn spawn_with_pipes(
  command: &mut tokio::process::Command,
  _chromium_path: &str,
) -> Result<(tokio::process::Child, PipeReader, PipeWriter)> {
  use crate::backend::windows_spawn::{inheritable, pipe_pair};
  use std::os::windows::io::AsRawHandle as _;

  // Made and handed over under the same exclusion as the spawn, so no other
  // launch inherits this browser's ends while they are inheritable.
  let (child, pair) = crate::backend::process::spawn_exclusive(|| {
    let pair = pipe_pair("cdp").map_err(|e| FerriError::Backend(format!("CDP pipes: {e}")))?;
    inheritable(&pair.theirs_read).map_err(|e| FerriError::Backend(format!("CDP pipes: {e}")))?;
    inheritable(&pair.theirs_write).map_err(|e| FerriError::Backend(format!("CDP pipes: {e}")))?;
    // Chromium reads the handle values from this switch on Windows.
    command.arg(format!(
      "--remote-debugging-io-pipes={},{}",
      pair.theirs_read.as_raw_handle() as usize,
      pair.theirs_write.as_raw_handle() as usize,
    ));
    let child = command
      .spawn()
      .map_err(|e| FerriError::Backend(format!("Failed to launch Chrome with --remote-debugging-pipe: {e}")))?;
    Ok::<_, FerriError>((child, pair))
  })?;
  // Our copies of the child's ends close here, so the reader sees EOF once
  // the browser's go.
  let crate::backend::windows_spawn::PipePair {
    ours_read, ours_write, ..
  } = pair;
  Ok((
    child,
    Box::new(ours_read) as PipeReader,
    Box::new(ours_write) as PipeWriter,
  ))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn drain_nul_frames_handles_single_batch_partial_and_empty_frames() {
    let mut rx = Vec::with_capacity(64);
    let initial_cap = rx.capacity();
    let mut seen: Vec<Vec<u8>> = Vec::new();

    // Burst with leading/consecutive NULs + trailing partial frame.
    rx.extend_from_slice(b"\0{\"id\":1}\0\0{\"id\":2}\0{\"id\":");
    drain_nul_frames(&mut rx, 0, |frame| seen.push(frame.to_vec()));
    assert_eq!(seen, vec![b"{\"id\":1}".to_vec(), b"{\"id\":2}".to_vec()]);
    assert_eq!(rx, b"{\"id\":");

    // Second read completes the partial frame; scan starts at previous len.
    let scan_from = rx.len();
    rx.extend_from_slice(b"3}\0");
    drain_nul_frames(&mut rx, scan_from, |frame| seen.push(frame.to_vec()));
    assert_eq!(seen.last().map(Vec::as_slice), Some(b"{\"id\":3}".as_slice()));
    assert_eq!(rx, b"");
    assert_eq!(rx.capacity(), initial_cap);

    // Chunk with no NUL at all preserves bytes for next read.
    rx.extend_from_slice(b"partial");
    drain_nul_frames(&mut rx, 0, |frame| seen.push(frame.to_vec()));
    assert_eq!(rx, b"partial");
    assert_eq!(seen.len(), 3);
  }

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
      transport.register_lifecycle_tracker(
        session,
        Arc::clone(&page.lifecycle),
        Arc::clone(&page.lifecycle_notify),
        page.frame_observer(),
      );
      let created = |session: &str, id| {
        json!({"sessionId":session, "method":"Runtime.executionContextCreated",
        "params":{"context":{"id":id,"auxData":{"frameId":"frame","isDefault":true}}}})
      };
      dispatcher.dispatch_message(&serde_json::to_vec(&created(session, 11)).unwrap());
      tokio::task::yield_now().await;
      assert_eq!(page.resolve_frame_context("frame").await.unwrap(), 11);
      let barrier_params = json!({"expression":"0"});
      let mut barrier = Box::pin(transport.send_command(Some(session), "Runtime.evaluate", &barrier_params));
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
    transport.register_lifecycle_tracker(
      "existing",
      Arc::clone(&page.lifecycle),
      Arc::clone(&page.lifecycle_notify),
      page.frame_observer(),
    );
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
      CdpPage::handle_tracker_event(&event, &contexts, &Arc::default(), &notify, &Arc::from("main"), &sender);
    }
    let call = queued.try_recv().unwrap();
    assert_eq!(call.source.frame, "child");
    assert_eq!(call.source.page, "main");
    assert_eq!(call.ctx_id, Some(11));
    assert_eq!(call.args, vec![json!("sashoush")]);
    assert_eq!(contexts.read().unwrap().get("replacement"), Some(&11));
    assert!(!contexts.read().unwrap().contains_key("child"));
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
      transport,
      Some(Arc::from("session")),
      Arc::new(tokio::sync::RwLock::new(Vec::new())),
      super::super::Credentials {
        server: Arc::new(tokio::sync::RwLock::new(None)),
        proxy: Arc::new(tokio::sync::RwLock::new(None)),
      },
    );
    dispatcher.dispatch_message(&serde_json::to_vec(&serde_json::json!({
      "sessionId": "session", "method": "Fetch.requestPaused",
      "params": { "requestId": "first-request", "request": { "url": "http://example.com/" } }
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
    let navigation = crate::network::NavRequestSlot::new();
    let listener = super::super::CdpPage::spawn_network_listener(
      transport,
      Some(Arc::from("session")),
      Arc::from("page"),
      Arc::clone(&log),
      crate::events::EventEmitter::new(),
      navigation.clone(),
      Arc::new(arc_swap::ArcSwapOption::empty()),
    );
    for event in [
      serde_json::json!({
        "sessionId": "session", "method": "Network.requestWillBeSent",
        "params": {"requestId": "document", "loaderId": "document", "type": "Document", "frameId": "page",
          "request": {"url": "http://example.com/", "method": "GET", "headers": {}}}
      }),
      serde_json::json!({
        "sessionId": "session", "method": "Network.responseReceived",
        "params": {"requestId": "document", "response": {
          "url": "http://example.com/", "status": 200, "statusText": "OK", "headers": {}}}
      }),
      // An iframe's document: a navigation request too, but not the page's.
      serde_json::json!({
        "sessionId": "session", "method": "Network.requestWillBeSent",
        "params": {"requestId": "frame", "loaderId": "frame", "type": "Document", "frameId": "child",
          "request": {"url": "http://example.com/frame", "method": "GET", "headers": {}}}
      }),
    ] {
      dispatcher.dispatch_message(&serde_json::to_vec(&event)?);
    }
    let response = tokio::time::timeout(std::time::Duration::from_secs(1), async {
      let request = navigation.wait(std::time::Duration::from_secs(1)).await?;
      request.response().await.ok().flatten()
    })
    .await;
    listener.abort();
    let response = response?.ok_or("initial navigation was lost before the listener task started")?;
    assert_eq!(response.status(), 200);
    assert_eq!(response.url(), "http://example.com/");
    assert_eq!(log.read().await.len(), 2);
    Ok(())
  }
}
