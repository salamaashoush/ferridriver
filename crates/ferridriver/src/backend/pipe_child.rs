//! Starting a browser that is driven over a pipe: it reads commands from
//! descriptor 3 and writes its messages to descriptor 4, as Chromium and
//! Playwright's `WebKit` and Firefox builds do.

use std::path::Path;

use crate::backend::process::OwnedChild;

/// Our ends: what the browser writes, and where it reads.
#[cfg(unix)]
pub(crate) type PipeReader = tokio::net::unix::OwnedReadHalf;
#[cfg(unix)]
pub(crate) type PipeWriter = tokio::net::unix::OwnedWriteHalf;
#[cfg(windows)]
pub(crate) type PipeReader = Box<dyn tokio::io::AsyncRead + Send + Unpin>;
#[cfg(windows)]
pub(crate) type PipeWriter = Box<dyn tokio::io::AsyncWrite + Send + Unpin>;

pub(crate) struct PipedChild {
  pub(crate) child: OwnedChild,
  pub(crate) read: PipeReader,
  pub(crate) write: PipeWriter,
}

/// Start `binary` in a session of its own, so that ending its process
/// group takes its helpers with it. What it prints goes to `output`, or
/// where ours goes without one.
#[cfg(unix)]
pub(crate) fn spawn(
  binary: &Path,
  args: &[String],
  env: &[(String, Option<String>)],
  output: Option<std::io::PipeWriter>,
) -> std::io::Result<PipedChild> {
  use std::os::unix::net::UnixStream;

  let mut command = std::process::Command::new(binary);
  command.args(args);
  for (name, value) in env {
    match value {
      Some(value) => command.env(name, value),
      None => command.env_remove(name),
    };
  }
  if let Some(output) = output {
    command
      .stdin(std::process::Stdio::null())
      .stdout(output.try_clone()?)
      .stderr(output);
  }
  tracing::debug!(target: "ferridriver::browser::launch", binary = %binary.display(), ?args, "spawning");
  // The socket is made under the exclusion too: a browser started by
  // another thread before it is close-on-exec would hold it open,
  // and the end of this browser would then go unseen.
  let (child, ours) = crate::backend::process::spawn_exclusive(|| {
    let (ours, theirs) = UnixStream::pair()?;
    hand_over(&mut command, &theirs);
    let child = tokio::process::Command::from(command).kill_on_drop(true).spawn()?;
    // `theirs` goes here, so that the end of the browser ends the pipe.
    Ok::<_, std::io::Error>((child, ours))
  })?;
  ours.set_nonblocking(true)?;
  let (read, write) = tokio::net::UnixStream::from_std(ours)?.into_split();
  Ok(PipedChild {
    child: child.into(),
    read,
    write,
  })
}

/// Place `socket` on descriptors 3 and 4 of the child. It goes both ways,
/// and serves for both.
#[cfg(unix)]
#[expect(
  unsafe_code,
  reason = "placing descriptors by number needs a `pre_exec` hook, which std only offers as unsafe"
)]
fn hand_over(command: &mut std::process::Command, socket: &std::os::unix::net::UnixStream) {
  use std::os::fd::AsRawFd as _;
  use std::os::unix::process::CommandExt as _;

  let socket = socket.as_raw_fd();
  let place = move || {
    rustix::process::setsid()?;
    // Out of the way first: it may already be 3 or 4, and a descriptor
    // that is copied onto itself stays close-on-exec.
    // SAFETY: `fcntl` takes plain numbers here and is async-signal-safe.
    // The caller keeps the socket open until the child has started.
    let copy = unsafe { libc::fcntl(socket, libc::F_DUPFD_CLOEXEC, 5) };
    if copy == -1 {
      return Err(std::io::Error::last_os_error());
    }
    for target in [3, 4] {
      // SAFETY: `dup2` takes plain descriptor numbers and is
      // async-signal-safe; whatever held `target` in the child is
      // replaced, which is the point.
      if unsafe { libc::dup2(copy, target) } == -1 {
        return Err(std::io::Error::last_os_error());
      }
    }
    Ok(())
  };
  // SAFETY: the hook runs between fork and exec. It makes only the
  // `setsid`, `fcntl` and `dup2` system calls and allocates nothing.
  unsafe {
    command.pre_exec(place);
  }
}

/// Start `binary` with its C runtime descriptors 3 and 4 the ends of the
/// pipe, as Node hands them over for Playwright.
#[cfg(windows)]
pub(crate) fn spawn(
  binary: &Path,
  args: &[String],
  env: &[(String, Option<String>)],
  output: Option<std::io::PipeWriter>,
) -> std::io::Result<PipedChild> {
  use crate::backend::windows_spawn::{Inherited, Kind, PipePair, pipe_pair, spawn as spawn_with_descriptors};
  use std::os::windows::io::OwnedHandle;

  let args: Vec<std::ffi::OsString> = args.iter().map(Into::into).collect();
  let env: Vec<(String, String)> = env
    .iter()
    .map(|(name, value)| (name.clone(), value.clone().unwrap_or_default()))
    .collect();
  let stdin = OwnedHandle::from(std::fs::File::open("NUL")?);
  let output = match output {
    Some(output) => OwnedHandle::from(output),
    None => OwnedHandle::from(std::fs::File::options().write(true).open("NUL")?),
  };
  tracing::debug!(target: "ferridriver::browser::launch", binary = %binary.display(), ?args, "spawning");
  let (child, pipes) = crate::backend::process::spawn_exclusive(|| {
    let pipes = pipe_pair("browser")?;
    let inherited = [
      (&stdin, Kind::Device),
      (&output, Kind::Pipe),
      (&output, Kind::Pipe),
      (&pipes.theirs_read, Kind::Pipe),
      (&pipes.theirs_write, Kind::Pipe),
    ]
    .map(|(handle, kind)| Inherited { handle, kind });
    let child = spawn_with_descriptors(binary, &args, &env, None, &inherited)?;
    Ok::<_, std::io::Error>((child, pipes))
  })?;
  let PipePair {
    ours_read, ours_write, ..
  } = pipes;
  Ok(PipedChild {
    child: child.into(),
    read: Box::new(ours_read),
    write: Box::new(ours_write),
  })
}

#[cfg(all(test, unix))]
mod tests {
  use super::*;
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

  #[tokio::test]
  async fn the_child_answers_over_the_pipe_and_its_end_is_seen() {
    let script =
      "read -r -d '' line <&3; printf '{\"heard\":%s,\"env\":\"%s%s\"}\\0' \"$line\" \"$ADDED\" \"${HOME:-none}\" >&4";
    let PipedChild {
      mut child,
      read,
      mut write,
    } = spawn(
      Path::new("/bin/bash"),
      &["-c".into(), script.into()],
      &[("ADDED".into(), Some("yes-".into())), ("HOME".into(), None)],
      None,
    )
    .expect("spawn");
    write.write_all(b"7\0").await.expect("write");
    let mut answer = String::new();
    let mut read = tokio::io::BufReader::new(read);
    read
      .read_to_string(&mut answer)
      .await
      .expect("the pipe ends with the child");
    assert_eq!(answer, "{\"heard\":7,\"env\":\"yes-none\"}\0");
    let _ = child.start_kill();
  }
}
