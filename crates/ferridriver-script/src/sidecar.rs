//! Generic sidecar transport: spawn a long-lived child process and drive it
//! over fd 3 / fd 4 with NUL-delimited JSON — id-correlated request/response
//! plus server-pushed events. This is the runtime behind the `sidecars` JS
//! binding; it is transport-only and knows nothing about any particular
//! child. It mirrors how the WebKit/CDP backends talk
//! to their child processes (fd 3/4, `\0`-delimited JSON), exposed as a
//! reusable primitive for extension authors.
//!
//! Wire contract (the child's side of the deal):
//! - The child reads requests on **fd 3** and writes responses on **fd 4**
//!   (Chrome `--remote-debugging-pipe` convention). No flags are passed —
//!   the fd numbers ARE the contract.
//! - Frames are UTF-8 JSON terminated by a single `0x00` byte.
//! - Request:  `{"id": <u64>, "method": <string>, "params": <json>}`
//! - Response: `{"id": <u64>, "result": <json>}` or
//!   `{"id": <u64>, "error": {"code": <i64>, "message": <string>}}`
//! - A frame WITHOUT an `id` is an event: `{"method": <string>, "params": <json>}`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ferridriver::backend::process::ChildGroup;
use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex, broadcast, oneshot, watch};

/// Our end of fd 3 or fd 4: a socket pair on Unix, a named pipe on
/// Windows, which the child's C runtime inherits as a descriptor.
#[cfg(unix)]
type Wire = tokio::net::UnixStream;
#[cfg(windows)]
type Wire = tokio::net::windows::named_pipe::NamedPipeServer;

/// Max bytes a single inbound frame may reach before the connection is
/// failed — guards against a runaway child writing an unterminated frame.
const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum SidecarError {
  #[error("sidecar spawn failed: {0}")]
  Spawn(String),
  #[error("sidecar closed before responding")]
  Closed,
  #[error("sidecar request timed out after {0}ms")]
  Timeout(u64),
  #[error("sidecar protocol error: {0}")]
  Protocol(String),
  /// A well-formed `{"error": {code, message}}` response from the child.
  #[error("{message}")]
  Remote { code: i64, message: String },
}

/// How to launch a sidecar. The command's `argv[0]` is the program; the rest
/// are its arguments. fd 3/4 are wired by the transport, not via argv.
#[derive(Clone, Debug)]
pub struct SidecarSpec {
  pub name: String,
  pub command: Vec<String>,
  pub env: Vec<(String, String)>,
  pub cwd: Option<String>,
}

type Pending = Arc<Mutex<FxHashMap<u64, oneshot::Sender<Result<Value, SidecarError>>>>>;

/// A live sidecar: owns the child process, the request/response sockets, and
/// the background reader task. Cheap to share behind an `Arc`.
pub struct Sidecar {
  name: String,
  /// Owns the child and whatever it starts: its process group on Unix,
  /// its job on Windows.
  child: Mutex<ChildGroup>,
  writer: Mutex<Wire>,
  next_id: AtomicU64,
  pending: Pending,
  events: broadcast::Sender<(String, Value)>,
  reader: Mutex<Option<tokio::task::JoinHandle<()>>>,
  /// Set when the transport is dead — explicit [`Self::close`] or the
  /// read loop exiting (child died / EOF / oversize frame). Lets a
  /// connection cache detect a corpse and respawn instead of handing
  /// out a transport whose every `send` fails `Closed`.
  closed: watch::Sender<bool>,
}

impl Sidecar {
  pub fn name(&self) -> &str {
    &self.name
  }

  /// Whether the transport can no longer carry requests (closed
  /// explicitly, or the child died and the read loop exited).
  #[must_use]
  pub fn is_closed(&self) -> bool {
    *self.closed.borrow()
  }

  pub async fn wait_closed(&self) {
    let _ = self.closed.subscribe().wait_for(|closed| *closed).await;
  }

  /// Subscribe to events the child pushes (frames with no `id`). Each
  /// subscriber gets every event published after it subscribes.
  pub fn subscribe(&self) -> broadcast::Receiver<(String, Value)> {
    self.events.subscribe()
  }

  /// Spawn the child and complete a `ping`/handshake-free startup: the
  /// transport is ready as soon as the sockets are wired. The first
  /// [`Self::send`] proves the child is actually speaking.
  ///
  /// # Errors
  ///
  /// [`SidecarError::Spawn`] when the command is empty, the socket pairs
  /// cannot be made, or the child cannot be spawned.
  pub async fn connect(spec: &SidecarSpec) -> Result<Arc<Self>, SidecarError> {
    if spec.command.is_empty() {
      return Err(SidecarError::Spawn("empty command".into()));
    }
    let (child, parent_in, parent_out) = spawn_child(spec)?;

    // `parent_in` carries requests to the child (fd 3); `parent_out` carries
    // responses back (fd 4). Each is half-duplex in use, so own the whole
    // stream rather than `io::split` (whose half-drops can shut the socket).
    let pending: Pending = Arc::new(Mutex::new(FxHashMap::default()));
    let (events, _) = broadcast::channel(1024);
    let closed = watch::channel(false).0;

    let sidecar = Arc::new(Self {
      name: spec.name.clone(),
      child: Mutex::new(child),
      writer: Mutex::new(parent_in),
      next_id: AtomicU64::new(1),
      pending: Arc::clone(&pending),
      events: events.clone(),
      reader: Mutex::new(None),
      closed: closed.clone(),
    });

    let task = tokio::spawn(read_loop(parent_out, pending, events, closed));
    *sidecar.reader.lock().await = Some(task);
    Ok(sidecar)
  }

  /// Send a request and await the matching response. `params` defaults to
  /// `{}` when `None`; `timeout_ms` of 0 waits indefinitely.
  ///
  /// # Errors
  ///
  /// [`SidecarError::Timeout`] after `timeout_ms`, [`SidecarError::Closed`]
  /// if the child dies first, [`SidecarError::Remote`] on an `{error}` reply,
  /// and [`SidecarError::Protocol`] when the request cannot be encoded or
  /// written.
  pub async fn send(&self, method: &str, params: Option<Value>, timeout_ms: u64) -> Result<Value, SidecarError> {
    let id = self.next_id.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = oneshot::channel();
    self.pending.lock().await.insert(id, tx);

    let frame = json!({ "id": id, "method": method, "params": params.unwrap_or_else(|| json!({})) });
    let mut bytes = serde_json::to_vec(&frame).map_err(|e| SidecarError::Protocol(e.to_string()))?;
    bytes.push(0);
    {
      let mut w = self.writer.lock().await;
      if let Err(e) = w.write_all(&bytes).await {
        self.pending.lock().await.remove(&id);
        return Err(SidecarError::Protocol(format!("write: {e}")));
      }
      let _ = w.flush().await;
    }

    let recv = async {
      match rx.await {
        Ok(result) => result,
        Err(_) => Err(SidecarError::Closed),
      }
    };
    if timeout_ms == 0 {
      recv.await
    } else if let Ok(r) = tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), recv).await {
      r
    } else {
      self.pending.lock().await.remove(&id);
      Err(SidecarError::Timeout(timeout_ms))
    }
  }

  /// Send N requests as one batch: all frames are written in a single
  /// `write_all` (one syscall instead of N), all ids registered under one
  /// `pending` lock, then every response is awaited together. Responses are
  /// still id-correlated by `read_loop`, so the child may answer in any
  /// order. Results are returned positionally (`results[i]` is the reply to
  /// `calls[i]`); a per-call `{error}` reply becomes `Err` in that slot
  /// without failing the batch. `timeout_ms` (0 = wait indefinitely) bounds
  /// the whole batch; on expiry every still-unanswered slot is `Timeout`.
  ///
  /// This is the throughput path for issuing many calls from the single JS
  /// interpreter thread: it collapses the per-call promise/future/Promise.all
  /// machinery (and the per-call write syscall) that otherwise dominates the
  /// concurrent ceiling into one call.
  pub async fn send_many(
    &self,
    calls: Vec<(String, Option<Value>)>,
    timeout_ms: u64,
  ) -> Vec<Result<Value, SidecarError>> {
    if calls.is_empty() {
      return Vec::new();
    }
    let n = calls.len();
    // One slot per input, in order: a registered receiver, or an immediate
    // error (encode failure). Keeps `results[i]` aligned to `calls[i]`.
    let mut slots: Vec<Result<oneshot::Receiver<Result<Value, SidecarError>>, SidecarError>> = Vec::with_capacity(n);
    let mut ids = Vec::with_capacity(n);
    let mut buf: Vec<u8> = Vec::with_capacity(n * 64);
    {
      let mut pending = self.pending.lock().await;
      for (method, params) in calls {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let frame = json!({ "id": id, "method": method, "params": params.unwrap_or_else(|| json!({})) });
        let checkpoint = buf.len();
        match serde_json::to_writer(&mut buf, &frame) {
          Ok(()) => {
            buf.push(0);
            let (tx, rx) = oneshot::channel();
            pending.insert(id, tx);
            ids.push(id);
            slots.push(Ok(rx));
          },
          Err(e) => {
            buf.truncate(checkpoint);
            slots.push(Err(SidecarError::Protocol(e.to_string())));
          },
        }
      }
    }

    {
      let mut w = self.writer.lock().await;
      if let Err(e) = w.write_all(&buf).await {
        let mut pending = self.pending.lock().await;
        for id in &ids {
          pending.remove(id);
        }
        return (0..n)
          .map(|_| Err(SidecarError::Protocol(format!("write: {e}"))))
          .collect();
      }
      let _ = w.flush().await;
    }

    let gather = futures::future::join_all(slots.into_iter().map(|slot| async move {
      match slot {
        Ok(rx) => match rx.await {
          Ok(result) => result,
          Err(_) => Err(SidecarError::Closed),
        },
        Err(e) => Err(e),
      }
    }));
    if timeout_ms == 0 {
      gather.await
    } else if let Ok(results) = tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), gather).await {
      results
    } else {
      let mut pending = self.pending.lock().await;
      for id in &ids {
        pending.remove(id);
      }
      (0..n).map(|_| Err(SidecarError::Timeout(timeout_ms))).collect()
    }
  }

  /// Close the request socket and reap the child (and, via the child's
  /// process group, anything it spawned). Idempotent.
  ///
  /// # Errors
  ///
  /// None: a socket that will not shut down or a child that is already gone
  /// is the state `close` is driving towards, so neither is reported.
  pub async fn close(&self) -> Result<(), SidecarError> {
    self.closed.send_replace(true);
    // Dropping the writer's stream closes fd 3 for the child -> it sees EOF
    // and should exit. Then reap.
    {
      let mut w = self.writer.lock().await;
      let _ = w.shutdown().await;
    }
    let reader = self.reader.lock().await.take();
    if let Some(task) = reader {
      task.abort();
    }
    // The group reaches grandchildren too; killing the child alone would
    // orphan anything the sidecar spawned.
    let _ = self.child.lock().await.shutdown().await;
    // Fail any stragglers.
    let mut pending = self.pending.lock().await;
    for (_, tx) in pending.drain() {
      let _ = tx.send(Err(SidecarError::Closed));
    }
    Ok(())
  }
}

/// Start the child with fd 3 reading what we write and fd 4 writing what
/// we read: `(child, our fd-3 writer, our fd-4 reader)`.
#[cfg(unix)]
fn spawn_child(spec: &SidecarSpec) -> Result<(ChildGroup, Wire, Wire), SidecarError> {
  use std::os::fd::AsRawFd;

  // sp_in: parent writes requests -> child reads them as fd 3.
  // sp_out: child writes responses as fd 4 -> parent reads them.
  let (parent_in, child_in) = Wire::pair().map_err(|e| SidecarError::Spawn(e.to_string()))?;
  let (parent_out, child_out) = Wire::pair().map_err(|e| SidecarError::Spawn(e.to_string()))?;
  let mut cmd = tokio::process::Command::new(&spec.command[0]);
  cmd.args(&spec.command[1..]);
  for (k, v) in &spec.env {
    cmd.env(k, v);
  }
  if let Some(cwd) = &spec.cwd {
    cmd.current_dir(cwd);
  }
  cmd.kill_on_drop(true);

  hand_fds_to_child(&mut cmd, child_in.as_raw_fd(), child_out.as_raw_fd());
  let child =
    ferridriver::backend::process::spawn_exclusive(|| cmd.spawn()).map_err(|e| SidecarError::Spawn(e.to_string()))?;
  // Parent does not need the child's ends; closing them lets the child see
  // EOF when it exits and vice-versa.
  drop(child_in);
  drop(child_out);
  Ok((ChildGroup::unregistered(child), parent_in, parent_out))
}

/// Make the child a session and process-group leader, so `close` can
/// `kill(-pid)` the whole tree (the same hygiene as `session_procs`), then
/// place its socket ends on fd 3 (read) and fd 4 (write), the descriptors the
/// wire contract names. Mirrors the `WebKit` launcher's `pre_exec_setup_fds`.
#[cfg(unix)]
#[expect(
  unsafe_code,
  reason = "pre_exec has no safe form, and the sidecar contract names the raw descriptor numbers 3 and 4, which no owned-fd API can name"
)]
fn hand_fds_to_child(cmd: &mut tokio::process::Command, read_fd: std::os::fd::RawFd, write_fd: std::os::fd::RawFd) {
  let place_fds = move || -> std::io::Result<()> {
    // EPERM means the child already leads a session, which is benign.
    rustix::process::setsid().ok();
    for (source, target) in [(read_fd, 3), (write_fd, 4)] {
      // SAFETY: `dup2` takes plain descriptor numbers and is
      // async-signal-safe; whatever held `target` in the child is closed and
      // replaced, which is the point.
      if unsafe { libc::dup2(source, target) } == -1 {
        return Err(std::io::Error::last_os_error());
      }
    }
    for target in [3, 4] {
      // SAFETY: the `dup2` above just placed an open descriptor on `target`,
      // and nothing in this closure closes it.
      let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(target) };
      // Survive exec.
      let descriptor_flags = rustix::io::fcntl_getfd(fd)?;
      rustix::io::fcntl_setfd(fd, descriptor_flags.difference(rustix::io::FdFlags::CLOEXEC))?;
      // Hand the child BLOCKING descriptors. The socket inherits the
      // parent's tokio O_NONBLOCK (shared status flags); a child reading
      // fd 3 synchronously would otherwise get spurious EWOULDBLOCK. An
      // async child re-enables non-blocking itself when it adopts the fd.
      let status_flags = rustix::fs::fcntl_getfl(fd)?;
      rustix::fs::fcntl_setfl(fd, status_flags.difference(rustix::fs::OFlags::NONBLOCK))?;
    }
    Ok(())
  };
  // SAFETY: `place_fds` runs between fork and exec, where only
  // async-signal-safe work is sound. It makes only the `setsid`, `dup2` and
  // `fcntl` syscalls and allocates nothing, errors included.
  unsafe {
    cmd.pre_exec(place_fds);
  }
}

/// [`spawn_child`] on Windows: the child's C runtime inherits the pipes as
/// descriptors 3 and 4, as a Node child's does through libuv.
#[cfg(windows)]
fn spawn_child(spec: &SidecarSpec) -> Result<(ChildGroup, Wire, Wire), SidecarError> {
  use ferridriver::backend::windows_spawn::{Inherited, Kind, pipe_pair, spawn};
  use std::os::windows::io::OwnedHandle;

  let spawn_error = |e: std::io::Error| SidecarError::Spawn(e.to_string());
  let pipes = pipe_pair("sidecar").map_err(spawn_error)?;
  let stdin = OwnedHandle::from(std::fs::File::open("NUL").map_err(spawn_error)?);
  let (output, output_writer) = std::io::pipe().map_err(spawn_error)?;
  let output_writer = OwnedHandle::from(output_writer);
  let args: Vec<std::ffi::OsString> = spec.command[1..].iter().map(Into::into).collect();
  let child = ferridriver::backend::process::spawn_exclusive(|| {
    spawn(
      std::path::Path::new(&spec.command[0]),
      &args,
      &spec.env,
      spec.cwd.as_deref().map(std::path::Path::new),
      &[
        Inherited {
          handle: &stdin,
          kind: Kind::Device,
        },
        Inherited {
          handle: &output_writer,
          kind: Kind::Pipe,
        },
        Inherited {
          handle: &output_writer,
          kind: Kind::Pipe,
        },
        Inherited {
          handle: &pipes.theirs_read,
          kind: Kind::Pipe,
        },
        Inherited {
          handle: &pipes.theirs_write,
          kind: Kind::Pipe,
        },
      ],
    )
  })
  .map_err(spawn_error)?;
  drop(output_writer);
  ferridriver::backend::process::drain_pipe(output).map_err(spawn_error)?;
  let ferridriver::backend::windows_spawn::PipePair {
    ours_read, ours_write, ..
  } = pipes;
  Ok((ChildGroup::unregistered(child), ours_write, ours_read))
}

/// Read NUL-delimited JSON frames from the child, routing `{id,...}` to the
/// pending request and id-less frames to the event channel. Exits on EOF
/// (child gone) or a fatal protocol error, failing all pending requests.
async fn read_loop(
  mut reader: Wire,
  pending: Pending,
  events: broadcast::Sender<(String, Value)>,
  closed: watch::Sender<bool>,
) {
  let mut buf: Vec<u8> = Vec::with_capacity(8192);
  let mut chunk = [0u8; 8192];
  loop {
    let n = match reader.read(&mut chunk).await {
      Ok(0) | Err(_) => break, // EOF (child closed fd 4) or read error
      Ok(n) => n,
    };
    buf.extend_from_slice(&chunk[..n]);
    if buf.len() > MAX_FRAME_BYTES {
      tracing::warn!(
        limit = MAX_FRAME_BYTES,
        buffered = buf.len(),
        "sidecar frame exceeded the size limit; failing the connection"
      );
      break;
    }
    while let Some(pos) = buf.iter().position(|&b| b == 0) {
      let frame: Vec<u8> = buf.drain(..=pos).collect();
      let frame = &frame[..frame.len() - 1]; // strip the trailing NUL
      if frame.is_empty() {
        continue;
      }
      // Skip a malformed frame; never kill the loop over one bad message.
      if let Ok(v) = serde_json::from_slice::<Value>(frame) {
        route_frame(v, &pending, &events).await;
      }
    }
  }
  // Connection gone: mark the transport dead so a connection cache can
  // respawn, then fail every outstanding request.
  closed.send_replace(true);
  let mut p = pending.lock().await;
  for (_, tx) in p.drain() {
    let _ = tx.send(Err(SidecarError::Closed));
  }
}

async fn route_frame(mut v: Value, pending: &Pending, events: &broadcast::Sender<(String, Value)>) {
  if let Some(id) = v.get("id").and_then(Value::as_u64) {
    let Some(tx) = pending.lock().await.remove(&id) else {
      return; // late/unknown id
    };
    if let Some(err) = v.get("error") {
      let code = err.get("code").and_then(Value::as_i64).unwrap_or(-1);
      let message = err
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("sidecar error")
        .to_string();
      let _ = tx.send(Err(SidecarError::Remote { code, message }));
    } else {
      let result = v.get_mut("result").map_or(Value::Null, Value::take);
      let _ = tx.send(Ok(result));
    }
  } else if let Some(method) = v.get("method").and_then(Value::as_str).map(str::to_string) {
    let params = v.get_mut("params").map_or(Value::Null, Value::take);
    let _ = events.send((method, params));
  }
}
