//! The servers one run holds up: the config's `webServer` entries and the
//! app servers a harness serves in process.

use crate::app::{AppServer, StartServer};
use crate::config::WebServerConfig;
use crate::model::TestFailure;
use crate::reporter::{EventBus, ReporterEvent};
use crate::server::WebServerManager;

/// How long an app server may take to start, as a `webServer` by default.
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_mins(1);

pub(crate) struct RunServers {
  web: WebServerManager,
  apps: Vec<Watched>,
}

struct Watched {
  server: AppServer,
  watcher: tokio::task::JoinHandle<()>,
}

impl RunServers {
  /// Start everything, or nothing: what came up before a failure is
  /// stopped again.
  ///
  /// # Errors
  ///
  /// The server that did not start, and why.
  pub(crate) async fn start(web: &[WebServerConfig], apps: Vec<StartServer>, bus: &EventBus) -> Result<Self, String> {
    let web = WebServerManager::start(web)
      .await
      .map_err(|error| format!("webServer start failed: {error}"))?;
    let mut servers = Self {
      web,
      apps: Vec::with_capacity(apps.len()),
    };
    for start in apps {
      let failure = match tokio::time::timeout(START_TIMEOUT, start()).await {
        Ok(Ok(server)) => {
          servers.apps.push(Watched::new(server, bus));
          continue;
        },
        Ok(Err(error)) => error,
        Err(_) => format!("not up after {}s", START_TIMEOUT.as_secs()),
      };
      servers.stop().await;
      return Err(format!("app server start failed: {failure}"));
    }
    Ok(servers)
  }

  /// The URL relative pages resolve against when the config names none.
  pub(crate) fn base_url(&self) -> Option<String> {
    match self.apps.first() {
      Some(app) => Some(app.server.base_url().to_string()),
      None => self.web.first_url(),
    }
  }

  /// Stop every server. Returns whether one had stopped by itself, which
  /// its watcher has reported by then.
  pub(crate) async fn stop(self) -> bool {
    let mut died = false;
    for Watched { server, watcher } in self.apps {
      if server.failure().is_some() {
        died = true;
        if let Err(error) = watcher.await {
          tracing::warn!(target: "ferridriver::runner", "app server watcher failed: {error}");
        }
      } else {
        watcher.abort();
      }
      server.shutdown().await;
    }
    self.web.stop().await;
    died
  }
}

impl Watched {
  fn new(server: AppServer, bus: &EventBus) -> Self {
    let died = server.died();
    let bus = bus.clone();
    let watcher = tokio::spawn(async move {
      if let Some(why) = died.await {
        tracing::error!(target: "ferridriver::runner", "{why}");
        bus.emit(ReporterEvent::RunError {
          error: Box::new(TestFailure::msg(why)),
          worker_info: None,
        });
      }
    });
    Self { server, watcher }
  }
}
