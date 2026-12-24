//! Which sessions are open, which one a call may act on, and closing the ones nobody uses.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use rmcp::ErrorData;

use super::McpServer;

/// When each browser instance was last used, and where the sessions of the ones closed for
/// want of use were.
#[derive(Default)]
pub(crate) struct Usage {
  used: DashMap<String, Instant>,
  closed: DashMap<String, String>,
  watching: std::sync::Once,
}

fn minutes(limit: Duration) -> String {
  match limit.as_secs() {
    secs if secs < 120 => format!("{secs} seconds"),
    secs => format!("{} minutes", secs / 60),
  }
}

impl McpServer {
  /// Refuse a call that acts on a page when its session has none while others do. Opening a blank
  /// page for it, in a window of its own, helps nobody: the caller has the wrong name.
  /// # Errors
  ///
  /// Names the sessions that are open, or says that the session was closed for want of use.
  pub(crate) async fn check_session_open(&self, session: Option<&String>) -> Result<(), ErrorData> {
    let name = &self.session_name(session);
    if self.existing_page(name).await.is_some() {
      return Ok(());
    }
    if let Some((_, url)) = self.usage.closed.remove(name) {
      let limit = self.config.browser_idle_timeout().unwrap_or_default();
      return Err(Self::err(format!(
        "Session '{name}' was closed after {} without use; it was at {url}. Use `navigate` to open it again.",
        minutes(limit)
      )));
    }
    let open = self.open_sessions().await;
    if open.is_empty() || self.may_attach(name).await {
      return Ok(());
    }
    let mut message = format!("Session '{name}' has no open page. Open sessions:\n");
    for (open, url) in open {
      let _ = writeln!(message, "- session: \"{open}\" at {url}");
    }
    let _ = write!(
      message,
      "Repeat the call with one of those as `session`, or `navigate` with session \"{name}\" to open a new one."
    );
    Err(Self::err(message))
  }

  /// Whether first use of the session's browser attaches to one that may have pages already.
  async fn may_attach(&self, session: &str) -> bool {
    let key = self.state.session_key(session);
    let instance = key.instance.to_string();
    if self.state.instance_is_headless(&instance).await.is_some() {
      return false;
    }
    self.state.is_configured(&instance) || self.config.resolve_instance(&instance).is_some()
  }

  async fn open_sessions(&self) -> Vec<(String, String)> {
    let contexts = self.state.list_contexts().await;
    contexts
      .into_iter()
      .filter_map(|context| {
        let page = context
          .pages
          .iter()
          .find(|page| page.active)
          .or_else(|| context.pages.first())?;
        Some((context.name, self.redact_str(&page.url)))
      })
      .collect()
  }

  /// The one name of the session a call is for: see [`super::SharedState::session_name`].
  pub(crate) fn session_name(&self, session: Option<&String>) -> String {
    self.state.session_name(session.map_or("default", String::as_str))
  }

  pub(crate) fn was_closed(&self, session: &str) -> bool {
    self.usage.closed.contains_key(session)
  }

  pub(super) fn forget_closed(&self, session: &str) {
    self.usage.closed.remove(session);
  }

  /// The line that names the sessions beside `session`, for a caller about to lose track of them.
  pub(crate) async fn sessions_section(&self, session: &str) -> String {
    let others: Vec<String> = {
      let state = self.state.read().await;
      let own = state.session_key(session).to_composite();
      state
        .open_session_names()
        .into_iter()
        .filter(|name| state.session_key(name).to_composite() != own)
        .map(|name| format!("\"{name}\""))
        .collect()
    };
    if others.is_empty() {
      return String::new();
    }
    format!(
      "Session: \"{session}\". Also open: {}. Close one you are done with: page(action='close_context', session=...).\n\n",
      others.join(", ")
    )
  }

  /// Note that `session` is in use, and start closing the headless browsers that are not.
  pub(crate) fn mark_used(&self, session: &str) {
    let Some(limit) = self.config.browser_idle_timeout() else {
      return;
    };
    let instance = self.state.session_key(session).instance.to_string();
    self.usage.used.insert(instance, Instant::now());
    self.usage.watching.call_once(|| {
      let usage = Arc::downgrade(&self.usage);
      let server = self.clone();
      tokio::spawn(async move {
        loop {
          tokio::time::sleep((limit / 4).clamp(Duration::from_millis(250), Duration::from_secs(60))).await;
          // The watch holds one handle itself.
          if usage.strong_count() <= 1 {
            return;
          }
          server.close_unused(limit).await;
        }
      });
    });
  }

  /// Close the browsers launched here that nobody has used for `limit` and nobody can be looking
  /// at.
  async fn close_unused(&self, limit: Duration) {
    for info in self.state.list_instances().await {
      let unused = self
        .usage
        .used
        .get(&info.instance)
        .is_some_and(|used| used.elapsed() >= limit);
      if !unused || !info.launched || !info.headless || self.is_instance_annotating(&info.instance).await {
        continue;
      }
      let sessions: Vec<_> = {
        let contexts = self.state.list_contexts().await;
        contexts
          .into_iter()
          .filter(|context| context.instance == info.instance)
          .collect()
      };
      // A call that is still running holds its session.
      let mut guards = Vec::new();
      for session in &sessions {
        let lock = self.state.context_lock(&session.name);
        match lock.try_lock_owned() {
          Ok(guard) => guards.push(guard),
          Err(_) => break,
        }
      }
      if guards.len() < sessions.len() {
        continue;
      }
      tracing::info!(instance = info.instance, "closing a browser nobody has used");
      if let Err(error) = self.close_browser_instance(&info.instance).await {
        tracing::warn!(instance = info.instance, error = %error.message, "could not close an unused browser");
        continue;
      }
      self.usage.used.remove(&info.instance);
      for session in sessions {
        if let Some(page) = session.pages.iter().find(|page| page.active) {
          self.usage.closed.insert(session.name, self.redact_str(&page.url));
        }
      }
    }
  }

  /// Close the browser `instance` and everything held for its sessions. Whether there was one.
  pub(crate) async fn close_browser_instance(&self, instance: &str) -> Result<bool, ErrorData> {
    let closed = self
      .state
      .write()
      .await
      .close_instance(instance)
      .await
      .map_err(Self::err)?;
    self.invalidate_instance(instance);
    // Session names are free-form, so match the way they are routed: everything before ':' (or
    // the whole name for the default instance) selects the browser that just went away. Resolved
    // against the same vocabulary, or a bare key naming an instance would keep a VM bound to the
    // browser that just died.
    self
      .sessions
      .remove_matching(|name| *self.state.session_key(name).instance == *instance)
      .await
      .map_err(Self::err)?;
    Ok(closed)
  }
}
