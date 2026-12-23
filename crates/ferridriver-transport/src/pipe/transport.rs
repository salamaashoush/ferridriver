//! The pipe itself: frames, each a JSON message ended by a NUL byte, as
//! `--remote-debugging-pipe`, `--inspector-pipe` and `-juggler-pipe` all
//! have it.

use std::ops::ControlFlow;

use serde::Serialize;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{mpsc, watch};

#[derive(Debug, Error)]
pub enum TransportError {
  #[error("transport closed")]
  Closed,
  #[error("json: {0}")]
  Json(#[from] serde_json::Error),
}

/// The two ends we hold of a browser's pipe.
pub struct Transport {
  pub read: Box<dyn AsyncRead + Unpin + Send>,
  pub write: Box<dyn AsyncWrite + Unpin + Send>,
}

impl Transport {
  pub fn new(read: impl AsyncRead + Unpin + Send + 'static, write: impl AsyncWrite + Unpin + Send + 'static) -> Self {
    Self {
      read: Box::new(read),
      write: Box::new(write),
    }
  }
}

/// Queues messages for [`write_frames`], which a task of its own runs: a
/// browser that stops reading fills the pipe, and must not hold up the
/// caller.
///
/// The queue has no bound. Those who fill it wait for an answer to what
/// they sent, or acknowledge an event, so none can outrun a browser that
/// has stalled.
pub struct WriterHandle {
  frames: mpsc::UnboundedSender<Vec<u8>>,
  stopping: watch::Receiver<bool>,
}

impl WriterHandle {
  pub(crate) fn new(stopping: watch::Receiver<bool>) -> (Self, mpsc::UnboundedReceiver<Vec<u8>>) {
    let (frames, queued) = mpsc::unbounded_channel();
    (Self { frames, stopping }, queued)
  }

  /// Queue `message`, once `check` still allows it: writing a large one as
  /// JSON takes a while, and by then the caller may be out of time.
  ///
  /// # Errors
  /// That of `check`, or when the message has no JSON form or the pipe has
  /// ended.
  pub fn send<E: From<TransportError>>(
    &self,
    message: &impl Serialize,
    check: impl FnOnce() -> Result<(), E>,
  ) -> Result<(), E> {
    let mut frame = serde_json::to_vec(message).map_err(TransportError::from)?;
    frame.push(0);
    check()?;
    if *self.stopping.borrow() {
      return Err(TransportError::Closed.into());
    }
    self.frames.send(frame).map_err(|_| TransportError::Closed.into())
  }
}

/// Where [`write_frames`] takes frames from, their NUL included.
pub trait Queue {
  fn next(&mut self) -> impl Future<Output = Option<Vec<u8>>> + Send;
  fn ready(&mut self) -> Option<Vec<u8>>;
}

impl Queue for mpsc::Receiver<Vec<u8>> {
  fn next(&mut self) -> impl Future<Output = Option<Vec<u8>>> + Send {
    self.recv()
  }

  fn ready(&mut self) -> Option<Vec<u8>> {
    self.try_recv().ok()
  }
}

impl Queue for mpsc::UnboundedReceiver<Vec<u8>> {
  fn next(&mut self) -> impl Future<Output = Option<Vec<u8>>> + Send {
    self.recv()
  }

  fn ready(&mut self) -> Option<Vec<u8>> {
    self.try_recv().ok()
  }
}

/// Write frames until the queue or the pipe ends. Those that have piled up
/// go out in one write; one that is alone is not copied for it.
pub async fn write_frames(mut write: impl AsyncWrite + Unpin, mut queue: impl Queue) {
  let mut batch = Vec::with_capacity(8192);
  while let Some(frame) = queue.next().await {
    let written = if let Some(second) = queue.ready() {
      batch.clear();
      batch.extend_from_slice(&frame);
      batch.extend_from_slice(&second);
      while let Some(more) = queue.ready() {
        batch.extend_from_slice(&more);
      }
      write.write_all(&batch).await
    } else {
      write.write_all(&frame).await
    };
    if written.is_err() || write.flush().await.is_err() {
      // The reader sees the end of the pipe too, and says so.
      return;
    }
  }
}

/// Read frames until the pipe ends or `on_frame` has had enough. A frame
/// is only lent: it is gone when `on_frame` returns.
pub async fn read_frames(mut read: impl AsyncRead + Unpin, mut on_frame: impl FnMut(&[u8]) -> ControlFlow<()>) {
  let mut buffer = Vec::with_capacity(64 * 1024);
  loop {
    let scanned = buffer.len();
    buffer.reserve(32 * 1024);
    if !matches!(read.read_buf(&mut buffer).await, Ok(1..)) || drain(&mut buffer, scanned, &mut on_frame).is_break() {
      return;
    }
  }
}

/// Lend out every whole frame in `buffer`, of which the first `scanned`
/// bytes are known to end none, and keep the rest for the next read.
fn drain(buffer: &mut Vec<u8>, scanned: usize, on_frame: &mut impl FnMut(&[u8]) -> ControlFlow<()>) -> ControlFlow<()> {
  let mut start = 0;
  let mut from = scanned;
  while let Some(length) = memchr::memchr(0, &buffer[from..]) {
    let end = from + length;
    if end > start {
      on_frame(&buffer[start..end])?;
    }
    start = end + 1;
    from = start;
  }
  if start == buffer.len() {
    buffer.clear();
  } else if start > 0 {
    let rest = buffer.len() - start;
    buffer.copy_within(start.., 0);
    buffer.truncate(rest);
  }
  ControlFlow::Continue(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn frames_are_found_across_reads_without_growing_the_buffer() {
    let mut buffer = Vec::with_capacity(64);
    let mut seen: Vec<Vec<u8>> = Vec::new();
    let mut read = |bytes: &[u8], buffer: &mut Vec<u8>| {
      let scanned = buffer.len();
      buffer.extend_from_slice(bytes);
      let mut frames = Vec::new();
      let _ = drain(buffer, scanned, &mut |frame| {
        frames.push(frame.to_vec());
        ControlFlow::Continue(())
      });
      seen.extend(frames);
    };
    read(b"\0{\"id\":1}\0\0{\"id\":2}\0{\"id\":", &mut buffer);
    assert_eq!(buffer, b"{\"id\":");
    read(b"3}\0", &mut buffer);
    assert_eq!(buffer, b"");
    read(b"partial", &mut buffer);
    assert_eq!(buffer, b"partial");
    assert_eq!(buffer.capacity(), 64);
    assert_eq!(seen, [&b"{\"id\":1}"[..], b"{\"id\":2}", b"{\"id\":3}"]);
  }

  #[tokio::test]
  async fn frames_that_pile_up_are_written_in_order() {
    let (frames, queued) = mpsc::channel(4);
    for frame in [&b"1\0"[..], b"2\0", b"3\0"] {
      frames.send(frame.to_vec()).await.expect("queued");
    }
    drop(frames);
    let mut written = Vec::new();
    write_frames(&mut written, queued).await;
    assert_eq!(written, b"1\x002\x003\0");
  }

  #[test]
  fn a_message_is_checked_once_it_is_written_out() {
    use std::cell::Cell;
    struct Message<'a>(&'a Cell<bool>);
    impl Serialize for Message<'_> {
      fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.set(true);
        serializer.serialize_str("written")
      }
    }
    let written = Cell::new(false);
    let (_stop, stopping) = watch::channel(false);
    let (writer, mut queued) = WriterHandle::new(stopping);
    let refused = writer.send(&Message(&written), || {
      if written.get() {
        Err(TransportError::Closed)
      } else {
        Ok(())
      }
    });
    assert!(refused.is_err());
    assert!(queued.try_recv().is_err());
  }
}
