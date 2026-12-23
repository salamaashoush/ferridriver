//! Dedicated workers as `BiDi` realms (Playwright's
//! `bidiPage._onRealmCreated`). A worker realm names no browsing context,
//! only the realm that owns it, so a page claims the workers its own
//! window realms, or its workers' realms, own.

use std::sync::Arc;

use ferridriver_bidi_proto::BidiEvent;
use ferridriver_bidi_proto::script::{
  CallFunction, Disown, Evaluate, GetRealmsResult, RealmInfo, RemoteValue, ResultOwnership, Target,
};
use rustc_hash::{FxHashMap, FxHashSet};

use super::remote;
use super::session::BidiSession;
use super::session::Script;
use crate::error::{FerriError, Result};

/// One dedicated worker of a `BiDi` page.
#[derive(Clone)]
pub struct BidiWorker {
  session: Arc<BidiSession>,
  realm: Arc<str>,
  bootstrapped: Arc<std::sync::atomic::AtomicBool>,
}

impl crate::worker::WorkerSession for BidiWorker {
  fn call_utility_evaluate<'a>(
    &'a self,
    fn_source: &'a str,
    args: &'a [crate::protocol::SerializedValue],
    handles: &'a [crate::protocol::HandleId],
    is_function: Option<bool>,
    return_by_value: bool,
  ) -> futures::future::BoxFuture<'a, Result<crate::js_handle::EvaluateResult>> {
    Box::pin(self.call_utility_evaluate_impl(fn_source, args, handles, is_function, return_by_value))
  }

  fn release_handle<'a>(
    &'a self,
    remote: &'a crate::js_handle::HandleRemote,
  ) -> futures::future::BoxFuture<'a, Result<()>> {
    Box::pin(self.release_handle_impl(remote))
  }
}

impl BidiWorker {
  async fn run<C: Script>(&self, script: C) -> Result<RemoteValue> {
    self.session.run(script).await.map_err(|error| match error {
      FerriError::TargetClosed { .. } if error.to_string().contains("Realm with id") => FerriError::unsupported(
        "this browser announces a worker's realm over WebDriver BiDi but does not run scripts in it",
      ),
      other => other,
    })
  }

  async fn ensure_bootstrapped(&self) -> Result<()> {
    if self.bootstrapped.load(std::sync::atomic::Ordering::Acquire) {
      return Ok(());
    }
    self
      .run(Evaluate {
        expression: &crate::worker::worker_bootstrap_expression(),
        target: Target::realm(&*self.realm),
        result_ownership: Some(ResultOwnership::None),
        ..Default::default()
      })
      .await?;
    self.bootstrapped.store(true, std::sync::atomic::Ordering::Release);
    Ok(())
  }

  async fn call_utility_evaluate_impl(
    &self,
    fn_source: &str,
    args: &[crate::protocol::SerializedValue],
    handles: &[crate::protocol::HandleId],
    is_function: Option<bool>,
    return_by_value: bool,
  ) -> Result<crate::js_handle::EvaluateResult> {
    self.ensure_bootstrapped().await?;
    let normalized = crate::js_handle::normalize_evaluation_expression(fn_source, is_function);
    let arguments = remote::utility_arguments(is_function, return_by_value, &normalized, args, handles)?;
    let result = self
      .run(CallFunction {
        function_declaration: crate::worker::WORKER_UTILITY_EVAL_WRAPPER,
        arguments: Some(&arguments),
        target: Target::realm(&*self.realm),
        await_promise: true,
        result_ownership: Some(remote::kept(return_by_value)),
        ..Default::default()
      })
      .await?;
    remote::evaluated(&result, return_by_value)
  }

  async fn release_handle_impl(&self, remote: &crate::js_handle::HandleRemote) -> Result<()> {
    let crate::js_handle::HandleRemote::Bidi { handle: Some(h), .. } = remote else {
      return Ok(());
    };
    let _ = self
      .session
      .send(&Disown {
        target: Target::realm(&*self.realm),
        handles: &[h],
      })
      .await;
    Ok(())
  }
}

/// The realm graph one page tracks from `script.realmCreated` and
/// `script.realmDestroyed`.
pub(crate) struct WorkerRealms {
  session: Arc<BidiSession>,
  /// The page's browsing context and its descendants.
  contexts: FxHashSet<String>,
  /// Window realms of those contexts, and the worker realms already claimed.
  owners: FxHashSet<String>,
  workers: FxHashMap<String, crate::worker::Worker>,
}

impl WorkerRealms {
  pub(crate) fn new(session: Arc<BidiSession>, context: &str) -> Self {
    Self {
      session,
      contexts: std::iter::once(context.to_string()).collect(),
      owners: FxHashSet::default(),
      workers: FxHashMap::default(),
    }
  }

  /// Take the window realms `script.getRealms` reports: the page's
  /// current document was created before anything listened.
  pub(crate) fn seed(&mut self, known: GetRealmsResult) {
    for realm in known.realms {
      if let RealmInfo::Window(window) = realm
        && window.sandbox.is_none()
      {
        self.owners.insert(window.realm);
      }
    }
  }

  /// Feed one event; a worker this page now owns is returned for the page
  /// to announce.
  pub(crate) fn observe(&mut self, event: &BidiEvent) -> Option<crate::worker::Worker> {
    match event {
      BidiEvent::BrowsingContextContextCreated(created) => {
        if created
          .parent
          .as_ref()
          .is_some_and(|parent| self.contexts.contains(parent))
        {
          self.contexts.insert(created.context.clone());
        }
        None
      },
      BidiEvent::BrowsingContextContextDestroyed(gone) => {
        self.contexts.remove(&gone.context);
        None
      },
      BidiEvent::ScriptRealmCreated(realm) => self.realm_created(realm),
      BidiEvent::ScriptRealmDestroyed(gone) => {
        self.owners.remove(&gone.realm);
        if let Some(worker) = self.workers.remove(&gone.realm) {
          worker.did_close();
        }
        None
      },
      _ => None,
    }
  }

  fn realm_created(&mut self, realm: &RealmInfo) -> Option<crate::worker::Worker> {
    match realm {
      RealmInfo::Window(window) => {
        if self.contexts.contains(&window.context) && window.sandbox.is_none() {
          self.owners.insert(window.realm.clone());
        }
        None
      },
      RealmInfo::DedicatedWorker(started) => {
        if !self.owners.contains(started.owners.first()?) {
          return None;
        }
        self.owners.insert(started.realm.clone());
        let worker = crate::worker::Worker::new(
          started.realm.clone(),
          started.origin.clone(),
          Arc::new(BidiWorker {
            session: Arc::clone(&self.session),
            realm: Arc::from(started.realm.as_str()),
            bootstrapped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
          }),
        );
        self.workers.insert(started.realm.clone(), worker.clone());
        Some(worker)
      },
      _ => None,
    }
  }

  /// The page closed: every worker it owned is gone.
  pub(crate) fn close_all(&mut self) {
    for (_, worker) in self.workers.drain() {
      worker.did_close();
    }
  }
}
