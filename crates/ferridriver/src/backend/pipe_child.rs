//! Starting a browser that is driven over a pipe: it reads commands from
//! descriptor 3 and writes its messages to descriptor 4, as Playwright's
//! `WebKit` and Firefox builds do.

use std::path::Path;

use crate::backend::process::OwnedChild;
use ferridriver_transport::webkit::Transport;

/// Start `binary` in a session of its own, so that ending its process
/// group takes its helpers with it. What it prints goes to `output`, or
/// where ours goes without one.
#[cfg(unix)]
pub(crate) fn spawn(
  binary: &Path,
  args: &[String],
  env: &[(String, Option<String>)],
  output: Option<std::io::PipeWriter>,
) -> std::io::Result<(OwnedChild, Transport)> {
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
  // The sockets are made under the exclusion too: a browser started by
  // another thread before they are close-on-exec would hold them open,
  // and the end of this browser would then go unseen.
  let (child, read, write) = crate::backend::process::spawn_exclusive(|| {
    let (write, theirs_read) = UnixStream::pair()?;
    let (read, theirs_write) = UnixStream::pair()?;
    hand_over(&mut command, &theirs_read, &theirs_write);
    let child = tokio::process::Command::from(command).kill_on_drop(true).spawn()?;
    Ok::<_, std::io::Error>((child, read, write))
  })?;
  read.set_nonblocking(true)?;
  write.set_nonblocking(true)?;
  let transport = Transport::new(
    tokio::net::UnixStream::from_std(read)?,
    tokio::net::UnixStream::from_std(write)?,
  );
  Ok((child.into(), transport))
}

/// Place `read` on descriptor 3 of the child and `write` on 4.
#[cfg(unix)]
#[expect(
  unsafe_code,
  reason = "placing descriptors by number needs a `pre_exec` hook, which std only offers as unsafe"
)]
fn hand_over(
  command: &mut std::process::Command,
  read: &std::os::unix::net::UnixStream,
  write: &std::os::unix::net::UnixStream,
) {
  use std::os::fd::AsRawFd as _;
  use std::os::unix::process::CommandExt as _;

  let (read, write) = (read.as_raw_fd(), write.as_raw_fd());
  let above_the_targets = |descriptor| {
    // SAFETY: `fcntl` takes plain numbers here and is async-signal-safe.
    // The caller keeps both sockets open until the child has started.
    match unsafe { libc::fcntl(descriptor, libc::F_DUPFD_CLOEXEC, 5) } {
      -1 => Err(std::io::Error::last_os_error()),
      copy => Ok(copy),
    }
  };
  let place = move || {
    rustix::process::setsid()?;
    // Out of the way first: either may already be 3 or 4.
    let (read, write) = (above_the_targets(read)?, above_the_targets(write)?);
    for (from, to) in [(read, 3), (write, 4)] {
      // SAFETY: `dup2` takes plain descriptor numbers and is
      // async-signal-safe; whatever held `to` in the child is replaced,
      // which is the point.
      if unsafe { libc::dup2(from, to) } == -1 {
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
) -> std::io::Result<(OwnedChild, Transport)> {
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
  Ok((child.into(), Transport::new(ours_read, ours_write)))
}

#[cfg(all(test, unix))]
mod tests {
  use super::*;

  #[tokio::test]
  async fn the_child_answers_over_the_pipe_and_its_end_is_seen() {
    let script =
      "read -r -d '' line <&3; printf '{\"heard\":%s,\"env\":\"%s%s\"}\\0' \"$line\" \"$ADDED\" \"${HOME:-none}\" >&4";
    let (mut child, transport) = spawn(
      Path::new("/bin/bash"),
      &["-c".into(), script.into()],
      &[("ADDED".into(), Some("yes-".into())), ("HOME".into(), None)],
      None,
    )
    .expect("spawn");
    let Transport { mut reader, writer, .. } = transport;
    writer.send(&serde_json::json!(7)).expect("send");
    let answer = reader.recv().await.expect("message").expect("json");
    assert_eq!(answer, serde_json::json!({ "heard": 7, "env": "yes-none" }));
    assert!(reader.recv().await.is_none(), "the pipe ends with the child");
    let _ = child.start_kill();
  }
}
