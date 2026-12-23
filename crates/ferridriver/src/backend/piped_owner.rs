use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::backend::{async_tempdir::AsyncTempDir, process::ChildGroup};

/// The connection of a browser driven over a pipe, as far as its end goes.
pub(crate) trait PipedConnection: Send + Sync + 'static {
  /// Ask the browser to quit; whether it could be asked.
  fn request_close(&self) -> bool;
  fn start_close(&self);
  fn close(&self) -> impl Future<Output = crate::Result<()>> + Send;
}

#[cfg(feature = "webkit")]
impl PipedConnection for super::webkit::Connection {
  fn request_close(&self) -> bool {
    self.request_browser_close().is_ok()
  }

  fn start_close(&self) {
    Self::start_close(self);
  }

  fn close(&self) -> impl Future<Output = crate::Result<()>> + Send {
    Self::close(self)
  }
}

#[cfg(feature = "firefox")]
impl PipedConnection for super::juggler::Connection {
  fn request_close(&self) -> bool {
    Self::request_close(self).is_ok()
  }

  fn start_close(&self) {
    Self::start_close(self);
  }

  fn close(&self) -> impl Future<Output = crate::Result<()>> + Send {
    Self::close(self)
  }
}

/// A browser's process, its pipe, and the folder that goes when it does.
pub(crate) struct PipedOwner<C: PipedConnection> {
  child: Arc<tokio::sync::Mutex<Option<ChildGroup>>>,
  connection: Arc<Mutex<Option<Arc<C>>>>,
  folder: Arc<AsyncTempDir>,
  closing: AtomicBool,
  observers: std::sync::OnceLock<crate::backend::transport_tasks::TransportTasks>,
  close_mode: Mutex<CloseMode>,
}

impl<C: PipedConnection> ferridriver_driver::allocation_resource::AllocationResource for PipedOwner<C> {
  fn cleanup_complete(&self) -> bool {
    Self::cleanup_complete(self)
  }

  fn close(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::error::Result<()>> + Send + '_>> {
    Box::pin(Self::close(self))
  }
}

enum CloseMode {
  Open,
  Requested(tokio::time::Instant),
  Forced,
}

impl<C: PipedConnection> PipedOwner<C> {
  pub(crate) fn new(child: ChildGroup, folder: tempfile::TempDir) -> Arc<Self> {
    let owner = Arc::new(Self {
      child: Arc::new(tokio::sync::Mutex::new(Some(child))),
      connection: Arc::new(Mutex::new(None)),
      folder: Arc::new(AsyncTempDir::new(folder)),
      closing: AtomicBool::new(false),
      observers: std::sync::OnceLock::new(),
      close_mode: Mutex::new(CloseMode::Open),
    });
    crate::state::allocation::retain_resource(&owner);
    owner
  }

  pub(crate) fn install_connection(&self, connection: Arc<C>) {
    *self
      .connection
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(connection);
  }

  pub(crate) fn is_running(&self) -> bool {
    !self.closing.load(Ordering::Acquire)
      && self
        .child
        .try_lock()
        .map_or(true, |mut child| child.as_mut().is_some_and(ChildGroup::is_running))
  }

  pub(crate) fn install_observers(&self, tasks: crate::backend::transport_tasks::TransportTasks) {
    if self.observers.set(tasks).is_err() {
      tracing::error!("browser observers were installed more than once");
    }
  }

  pub(crate) fn cleanup_complete(&self) -> bool {
    self.child.try_lock().is_ok_and(|child| child.is_none())
      && self
        .connection
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_none()
      && self.folder.cleanup_complete()
  }

  pub(crate) async fn close(&self) -> crate::Result<()> {
    self.closing.store(true, Ordering::Release);
    let deadline = self.request_close();
    let observers = match self.observers.get() {
      Some(tasks) => tasks.close().await,
      None => Ok(()),
    };
    let resources = cleanup(&self.child, &self.connection, &self.folder, deadline).await;
    observers?;
    resources
  }

  fn request_close(&self) -> Option<tokio::time::Instant> {
    let mut mode = self
      .close_mode
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    if matches!(*mode, CloseMode::Open) {
      let requested = self
        .connection
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|conn| conn.request_close());
      *mode = if requested {
        CloseMode::Requested(tokio::time::Instant::now() + std::time::Duration::from_secs(3))
      } else {
        CloseMode::Forced
      };
    }
    match *mode {
      CloseMode::Requested(deadline) => Some(deadline),
      CloseMode::Open | CloseMode::Forced => None,
    }
  }
}

async fn cleanup<C: PipedConnection>(
  child: &tokio::sync::Mutex<Option<ChildGroup>>,
  connection: &Mutex<Option<Arc<C>>>,
  folder: &AsyncTempDir,
  deadline: Option<tokio::time::Instant>,
) -> crate::Result<()> {
  let conn = connection
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone();
  let process = async {
    let mut child = child.lock().await;
    if let Some(group) = child.as_mut() {
      if let Some(deadline) = deadline {
        match tokio::time::timeout_at(deadline, group.wait()).await {
          Ok(result) => {
            result?;
          },
          Err(_) => group.shutdown().await?,
        }
      } else {
        group.shutdown().await?;
      }
    }
    *child = None;
    Ok::<(), crate::FerriError>(())
  }
  .await;
  let transport = if let Some(conn) = conn {
    let result = conn.close().await;
    if result.is_ok() {
      connection
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    }
    result
  } else {
    Ok(())
  };
  process?;
  transport?;
  folder.remove_now().await
}

impl<C: PipedConnection> Drop for PipedOwner<C> {
  fn drop(&mut self) {
    if self.cleanup_complete() {
      return;
    }
    if let Some(conn) = self
      .connection
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .as_ref()
    {
      conn.start_close();
    }
    let child = Arc::clone(&self.child);
    let connection = Arc::clone(&self.connection);
    let folder = Arc::clone(&self.folder);
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
      runtime.spawn(async move {
        if let Err(error) = cleanup(&child, &connection, &folder, None).await {
          tracing::warn!(%error, "final browser resource cleanup failed");
        }
      });
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::backend::webkit::Connection;

  fn owner() -> (Arc<PipedOwner<Connection>>, std::path::PathBuf) {
    let downloads = tempfile::tempdir().unwrap();
    let path = downloads.path().to_owned();
    let child = tokio::process::Command::from(crate::backend::process::test_sleeper(30))
      .kill_on_drop(true)
      .spawn()
      .unwrap();
    (PipedOwner::new(ChildGroup::unregistered(child), downloads), path)
  }

  #[tokio::test]
  async fn cancelled_close_retains_the_child_and_downloads_for_retry() {
    let (owner, path) = owner();
    let child = owner.child.lock().await;
    let mut close = Box::pin(owner.close());
    assert!(futures::poll!(&mut close).is_pending());
    drop(close);
    assert!(child.is_some());
    assert!(path.exists());
    drop(child);
    owner.close().await.unwrap();
    assert!(owner.cleanup_complete());
    assert!(!path.exists());
  }

  #[tokio::test]
  async fn failed_download_removal_retains_the_directory_owner_for_retry() {
    let (owner, path) = owner();
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, b"sashoush owned download fixture").unwrap();
    assert!(owner.close().await.is_err());
    assert!(!owner.cleanup_complete());
    assert!(owner.child.lock().await.is_none());
    assert_eq!(std::fs::read(&path).unwrap(), b"sashoush owned download fixture");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    owner.close().await.unwrap();
    assert!(owner.cleanup_complete());
    assert!(!path.exists());
  }

  #[tokio::test]
  async fn cancelled_close_preserves_the_original_graceful_exit_window() {
    use tokio::io::AsyncBufReadExt;
    let (owner, _) = owner();
    let (read, _input) = tokio::io::duplex(1024);
    let (write, output) = tokio::io::duplex(1024);
    let connection = Connection::spawn(ferridriver_transport::pipe::Transport::new(read, write));
    owner.install_connection(connection);
    let mut closing = Box::pin(owner.close());
    assert!(futures::poll!(&mut closing).is_pending());
    drop(closing);
    let mut output = tokio::io::BufReader::new(output);
    let mut frame = Vec::new();
    output.read_until(0, &mut frame).await.unwrap();
    frame.pop();
    let request: serde_json::Value = serde_json::from_slice(&frame).unwrap();
    assert_eq!(request["method"], "Playwright.close");
    assert!(
      tokio::time::timeout(std::time::Duration::from_millis(100), owner.close())
        .await
        .is_err()
    );
    {
      let mut child = owner.child.lock().await;
      let group = child.as_mut().expect("retry must retain the child");
      assert!(
        group.is_running(),
        "retry forced termination before the graceful deadline"
      );
      group.terminate().unwrap();
    }
    owner.close().await.unwrap();
    assert!(owner.cleanup_complete());
  }
}
