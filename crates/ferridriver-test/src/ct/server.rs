//! `ComponentServer`: embedded HTTP server for component testing.
//!
//! Serves static files (HTML, JS, WASM, CSS) from a directory on a random port.
//! Used by both WASM and Vite paths — the WASM path serves compiled output directly,
//! the Vite path uses this as a fallback or the Vite dev server directly.

use std::net::SocketAddr;
use std::path::Path;

use axum::Router;
use tower_http::services::ServeDir;

/// A lightweight HTTP server for serving component test assets.
pub struct ComponentServer {
  addr: SocketAddr,
  shutdown_tx: tokio::sync::oneshot::Sender<()>,
  handle: tokio::task::JoinHandle<()>,
}

impl ComponentServer {
  /// Start serving files from `root_dir` on a random available port.
  ///
  /// # Errors
  ///
  /// Returns an error if the server fails to bind.
  pub async fn start(root_dir: &Path) -> ferridriver::error::Result<Self> {
    let service = ServeDir::new(root_dir).append_index_html_on_directories(true);

    let app = Router::new().fallback_service(service);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;

    let addr = listener.local_addr()?;

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let handle = tokio::spawn(async move {
      if let Err(e) = axum::serve(listener, app)
        .with_graceful_shutdown(async {
          let _ = shutdown_rx.await;
        })
        .await
      {
        tracing::error!("component test server stopped: {e}");
      }
    });

    Ok(Self {
      addr,
      shutdown_tx,
      handle,
    })
  }

  /// The base URL of the server (e.g. `http://127.0.0.1:39201`).
  #[must_use]
  pub fn url(&self) -> String {
    format!("http://{}", self.addr)
  }

  /// The port the server is listening on.
  #[must_use]
  pub fn port(&self) -> u16 {
    self.addr.port()
  }

  /// Stop the server.
  pub async fn stop(self) {
    let _ = self.shutdown_tx.send(());
    let _ = self.handle.await;
  }
}
