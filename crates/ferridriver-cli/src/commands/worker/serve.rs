//! Takes commands from standard input or a socket and answers them.

use std::net::SocketAddr;
#[cfg(unix)]
use std::path::Path;
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use super::audit::handle_audit;
use super::heap_check::handle_heap_check;
use super::run_script::handle_run_script;
use super::run_test::{handle_finish_suite, handle_run_test};
use super::warm::{InFlightGuard, WorkerState};
use super::wire::{
  AuthArgs, PingPayload, RecycleArgs, VERB_AUDIT, VERB_AUTH, VERB_FINISH_SUITE, VERB_HEAP_CHECK, VERB_PING,
  VERB_RECYCLE, VERB_RUN_SCRIPT, VERB_RUN_TEST, VERB_SHUTDOWN, VERB_STATS, WORKER_PROTOCOL_VERSION, WorkerCommand,
  WorkerErrorCode, WorkerFrame, WorkerResponse, read_frame, write_frame,
};

const EVENT_CHANNEL_CAPACITY: usize = 256;

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
  if a.len() != b.len() {
    return false;
  }
  let mut diff = 0u8;
  for (&x, &y) in a.iter().zip(b.iter()) {
    diff |= x ^ y;
  }
  diff == 0
}

pub(super) async fn dispatch_command(
  state: Arc<WorkerState>,
  cmd: WorkerCommand,
  tx: mpsc::Sender<WorkerFrame>,
) -> WorkerResponse {
  match cmd.verb.as_str() {
    VERB_PING => {
      let payload = PingPayload {
        ok: true,
        version: crate::build_info::VERSION.to_string(),
        pid: std::process::id(),
        protocol: WORKER_PROTOCOL_VERSION,
      };
      match serde_json::to_value(payload) {
        Ok(value) => WorkerResponse::ok(cmd.id, value),
        Err(err) => WorkerResponse::err(cmd.id, WorkerErrorCode::Internal, err.to_string()),
      }
    },
    VERB_STATS => match serde_json::to_value(state.stats_payload()) {
      Ok(value) => WorkerResponse::ok(cmd.id, value),
      Err(err) => WorkerResponse::err(cmd.id, WorkerErrorCode::Internal, err.to_string()),
    },
    VERB_RECYCLE => {
      let parsed: RecycleArgs = if cmd.args.is_null() {
        RecycleArgs::default()
      } else {
        match serde_json::from_value(cmd.args) {
          Ok(args) => args,
          Err(err) => return WorkerResponse::err(cmd.id, WorkerErrorCode::InvalidArgs, err.to_string()),
        }
      };
      let mut recycled = if parsed.idle_only {
        state.pool.recycle_idle().await
      } else {
        state.pool.recycle_all().await
      };
      if !parsed.idle_only {
        let workers: Vec<Arc<tokio::sync::Mutex<ferridriver_test::worker::WarmWorker>>> = {
          let guard = state.warm_workers.lock().await;
          guard.values().cloned().collect()
        };
        for worker_lock in workers {
          let mut warm = worker_lock.lock().await;
          if let Err(err) = warm.recycle_browser().await {
            tracing::warn!(target: "ferridriver::worker", error = %err, "warm test worker recycle error");
          }
          recycled += 1;
        }
      }
      WorkerResponse::ok(cmd.id, serde_json::json!({ "recycled": recycled }))
    },
    VERB_SHUTDOWN => {
      state.begin_shutdown();
      state.wait_for_drain().await;
      state.shutdown_warm_workers().await;
      if let Err(err) = state.pool.shutdown().await {
        tracing::warn!(target: "ferridriver::worker", error = %err, "pool shutdown reported error");
      }
      WorkerResponse::ok(cmd.id, serde_json::json!({ "ok": true }))
    },
    VERB_RUN_SCRIPT => {
      if state.is_draining() {
        return WorkerResponse::err(cmd.id, WorkerErrorCode::Draining, "worker is draining");
      }
      let _guard = InFlightGuard::acquire(&state);
      Box::pin(handle_run_script(state, cmd.id, cmd.args, tx)).await
    },
    VERB_RUN_TEST => {
      if state.is_draining() {
        return WorkerResponse::err(cmd.id, WorkerErrorCode::Draining, "worker is draining");
      }
      let _guard = InFlightGuard::acquire(&state);
      Box::pin(handle_run_test(state, cmd.id, cmd.args)).await
    },
    VERB_FINISH_SUITE => {
      if state.is_draining() {
        return WorkerResponse::err(cmd.id, WorkerErrorCode::Draining, "worker is draining");
      }
      let _guard = InFlightGuard::acquire(&state);
      Box::pin(handle_finish_suite(state, cmd.id, cmd.args)).await
    },
    VERB_AUDIT => {
      if state.is_draining() {
        return WorkerResponse::err(cmd.id, WorkerErrorCode::Draining, "worker is draining");
      }
      let _guard = InFlightGuard::acquire(&state);
      Box::pin(handle_audit(state, cmd.id, cmd.args)).await
    },
    VERB_HEAP_CHECK => {
      if state.is_draining() {
        return WorkerResponse::err(cmd.id, WorkerErrorCode::Draining, "worker is draining");
      }
      let _guard = InFlightGuard::acquire(&state);
      Box::pin(handle_heap_check(state, cmd.id, cmd.args, tx)).await
    },
    other => WorkerResponse::err(cmd.id, WorkerErrorCode::UnknownVerb, format!("unknown verb {other:?}")),
  }
}

pub(super) async fn serve_stream<R, W>(
  state: Arc<WorkerState>,
  reader: R,
  mut writer: W,
  required_token: Option<Arc<str>>,
) -> anyhow::Result<()>
where
  R: AsyncRead + Unpin + Send + 'static,
  W: AsyncWrite + Unpin + Send + 'static,
{
  let (tx, mut rx) = mpsc::channel::<WorkerFrame>(EVENT_CHANNEL_CAPACITY);
  let writer_task = tokio::spawn(async move {
    while let Some(frame) = rx.recv().await {
      if let Err(err) = write_frame(&mut writer, &frame).await {
        tracing::debug!(target: "ferridriver::worker", error = %err, "worker frame write closed");
        break;
      }
    }
  });

  let mut buf_reader = BufReader::new(reader);
  let mut authenticated = required_token.is_none();
  let mut jobs = Vec::new();

  loop {
    let raw = match read_frame(&mut buf_reader).await {
      Ok(Some(bytes)) => bytes,
      Ok(None) => break,
      Err(err) => {
        let _ = tx
          .send(WorkerFrame::Response(WorkerResponse::err(
            0,
            WorkerErrorCode::InvalidArgs,
            err.to_string(),
          )))
          .await;
        break;
      },
    };

    let cmd: WorkerCommand = match serde_json::from_slice(&raw) {
      Ok(cmd) => cmd,
      Err(err) => {
        let _ = tx
          .send(WorkerFrame::Response(WorkerResponse::err(
            0,
            WorkerErrorCode::InvalidArgs,
            format!("invalid command JSON: {err}"),
          )))
          .await;
        continue;
      },
    };

    if !authenticated {
      let authorized = if cmd.verb == VERB_AUTH {
        serde_json::from_value::<AuthArgs>(cmd.args.clone()).is_ok_and(|auth| {
          required_token
            .as_deref()
            .is_some_and(|expected| constant_time_eq(auth.token.as_bytes(), expected.as_bytes()))
        })
      } else {
        false
      };
      if authorized {
        authenticated = true;
        let _ = tx
          .send(WorkerFrame::Response(WorkerResponse::ok(
            cmd.id,
            serde_json::json!({ "ok": true }),
          )))
          .await;
        continue;
      }
      let _ = tx
        .send(WorkerFrame::Response(WorkerResponse::err(
          cmd.id,
          WorkerErrorCode::Unauthorized,
          "authentication required via worker.auth",
        )))
        .await;
      break;
    }

    let is_shutdown = cmd.verb == VERB_SHUTDOWN;
    let is_control = matches!(cmd.verb.as_str(), VERB_PING | VERB_STATS | VERB_RECYCLE | VERB_SHUTDOWN);

    if is_control {
      let resp = dispatch_command(Arc::clone(&state), cmd, tx.clone()).await;
      let _ = tx.send(WorkerFrame::Response(resp)).await;
      if is_shutdown {
        break;
      }
    } else {
      let job_state = Arc::clone(&state);
      let job_tx = tx.clone();
      jobs.push(tokio::spawn(async move {
        let resp = dispatch_command(job_state, cmd, job_tx.clone()).await;
        let _ = job_tx.send(WorkerFrame::Response(resp)).await;
      }));
    }
  }

  for handle in jobs {
    let _ = handle.await;
  }
  drop(tx);
  let _ = writer_task.await;
  Ok(())
}

pub(super) async fn run_stdio(state: Arc<WorkerState>) -> anyhow::Result<()> {
  let stdin = tokio::io::stdin();
  let stdout = tokio::io::stdout();
  serve_stream(state, stdin, stdout, None).await
}

pub(super) async fn run_listener(
  state: Arc<WorkerState>,
  listen_addr: &str,
  token: Option<Arc<str>>,
  exit_with_stdin: bool,
) -> anyhow::Result<()> {
  #[cfg(unix)]
  if let Some(path) = listen_addr.strip_prefix("unix://") {
    return Box::pin(run_unix_listener(state, Path::new(path), token, exit_with_stdin)).await;
  }

  let addr: SocketAddr = listen_addr
    .parse()
    .map_err(|e| crate::error::usage(format!("invalid --listen address {listen_addr:?}: {e}")))?;

  if !addr.ip().is_loopback() && token.is_none() {
    return Err(crate::error::usage(
      "binding a non-loopback --listen address requires --token or FERRIDRIVER_WORKER_TOKEN",
    ));
  }

  let listener = TcpListener::bind(addr).await?;
  let bound = listener.local_addr()?;
  tracing::info!(target: "ferridriver::worker", %bound, "ferridriver worker listening");
  serve_connections(state, token, exit_with_stdin, async || {
    listener.accept().await.map(|(stream, _peer)| stream.into_split())
  })
  .await
}

#[cfg(unix)]
async fn run_unix_listener(
  state: Arc<WorkerState>,
  path: &Path,
  token: Option<Arc<str>>,
  exit_with_stdin: bool,
) -> anyhow::Result<()> {
  if path.exists() {
    let _ = tokio::fs::remove_file(path).await;
  }
  if let Some(parent) = path.parent()
    && !parent.as_os_str().is_empty()
  {
    tokio::fs::create_dir_all(parent).await?;
  }
  let listener = tokio::net::UnixListener::bind(path)?;
  tracing::info!(target: "ferridriver::worker", socket = %path.display(), "ferridriver worker listening");
  let served = serve_connections(state, token, exit_with_stdin, async || {
    listener.accept().await.map(|(stream, _peer)| stream.into_split())
  })
  .await;
  let _ = tokio::fs::remove_file(path).await;
  served
}

/// Serve every connection `accept` comes back with until the worker is told to stop: by a client,
/// a signal, or the end of standard input when that is watched.
async fn serve_connections<R, W>(
  state: Arc<WorkerState>,
  token: Option<Arc<str>>,
  exit_with_stdin: bool,
  accept: impl AsyncFn() -> std::io::Result<(R, W)>,
) -> anyhow::Result<()>
where
  R: AsyncRead + Unpin + Send + 'static,
  W: AsyncWrite + Unpin + Send + 'static,
{
  let stdin = if exit_with_stdin {
    futures::future::Either::Left(crate::commands::lifetime::stdin_closed()?)
  } else {
    futures::future::Either::Right(std::future::pending())
  };
  let mut term = crate::commands::lifetime::Termination::new()?;

  tokio::pin!(stdin);
  loop {
    tokio::select! {
      accepted = accept() => {
        let (reader, writer) = accepted?;
        let conn_state = Arc::clone(&state);
        let conn_token = token.clone();
        tokio::spawn(async move {
          if let Err(err) = serve_stream(conn_state, reader, writer, conn_token).await {
            tracing::debug!(target: "ferridriver::worker", error = %err, "worker connection ended with error");
          }
        });
      }
      () = state.shutdown.notified() => break,
      () = &mut stdin => {
        state.begin_shutdown();
        break;
      }
      _ = tokio::signal::ctrl_c() => {
        state.begin_shutdown();
        break;
      }
      () = term.recv() => {
        state.begin_shutdown();
        break;
      }
    }
  }
  Ok(())
}
