//! Dedicated workers as `BiDi` realms (Playwright's
//! `bidiPage._onRealmCreated`). A worker realm names no browsing context,
//! only the realm that owns it, so a page claims the workers its own
//! window realms, or its workers' realms, own.

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::{Value, json};

use super::session::BidiSession;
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
  async fn ensure_bootstrapped(&self) -> Result<()> {
    if self.bootstrapped.load(std::sync::atomic::Ordering::Acquire) {
      return Ok(());
    }
    let reply = self
      .session
      .transport
      .send_command(
        "script.evaluate",
        json!({
          "expression": crate::worker::worker_bootstrap_expression(),
          "target": { "realm": &*self.realm },
          "awaitPromise": false,
          "resultOwnership": "none",
        }),
      )
      .await
      .map_err(|error| match error {
        FerriError::TargetClosed { .. } if error.to_string().contains("Realm with id") => FerriError::unsupported(
          "this browser announces a worker's realm over WebDriver BiDi but does not run scripts in it",
        ),
        other => other,
      })?;
    if reply.get("type").and_then(Value::as_str) == Some("exception") {
      let message = reply
        .pointer("/exceptionDetails/text")
        .and_then(Value::as_str)
        .unwrap_or("worker bootstrap threw");
      return Err(FerriError::evaluation(message));
    }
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
    let serialized_args = serde_json::to_string(args)?;

    let mut bidi_args = Vec::with_capacity(5 + handles.len());
    bidi_args.push(match is_function {
      Some(b) => json!({ "type": "boolean", "value": b }),
      None => json!({ "type": "null" }),
    });
    bidi_args.push(json!({ "type": "boolean", "value": return_by_value }));
    bidi_args.push(json!({ "type": "string", "value": normalized }));
    bidi_args.push(json!({ "type": "number", "value": args.len() }));
    bidi_args.push(json!({ "type": "string", "value": serialized_args }));
    for handle in handles {
      match handle {
        crate::protocol::HandleId::Bidi { handle: Some(h), .. } => {
          bidi_args.push(json!({ "handle": h }));
        },
        crate::protocol::HandleId::Bidi { shared_id, .. } if !shared_id.is_empty() => {
          bidi_args.push(json!({ "sharedId": shared_id }));
        },
        _ => {
          return Err(FerriError::invalid_argument(
            "arg",
            "a handle belongs to its own realm and cannot be passed to a worker",
          ));
        },
      }
    }

    let ownership = if return_by_value { "none" } else { "root" };
    let reply = self
      .session
      .transport
      .send_command(
        "script.callFunction",
        json!({
          "functionDeclaration": crate::worker::WORKER_UTILITY_EVAL_WRAPPER,
          "arguments": bidi_args,
          "target": { "realm": &*self.realm },
          "awaitPromise": true,
          "resultOwnership": ownership,
        }),
      )
      .await
      .map_err(|error| match error {
        FerriError::TargetClosed { .. } if error.to_string().contains("Realm with id") => FerriError::unsupported(
          "this browser announces a worker's realm over WebDriver BiDi but does not run scripts in it",
        ),
        other => other,
      })?;
    if reply.get("type").and_then(Value::as_str) == Some("exception") {
      let message = reply
        .pointer("/exceptionDetails/text")
        .and_then(Value::as_str)
        .unwrap_or("worker evaluation threw");
      return Err(FerriError::evaluation(message));
    }
    let result = reply.get("result").cloned().unwrap_or(Value::Null);
    if return_by_value {
      let raw = match result.get("type").and_then(Value::as_str) {
        Some("string") => result.get("value").cloned().unwrap_or(Value::Null),
        _ => Value::Null,
      };
      Ok(crate::js_handle::EvaluateResult::Value(
        crate::worker::decode_evaluation(raw)?,
      ))
    } else {
      let backing = bidi_worker_remote_to_backing(&result);
      Ok(crate::js_handle::EvaluateResult::Handle(backing, false))
    }
  }

  async fn release_handle_impl(&self, remote: &crate::js_handle::HandleRemote) -> Result<()> {
    let crate::js_handle::HandleRemote::Bidi { handle: Some(h), .. } = remote else {
      return Ok(());
    };
    let _ = self
      .session
      .transport
      .send_command(
        "script.disown",
        json!({
          "target": { "realm": &*self.realm },
          "handles": [h],
        }),
      )
      .await;
    Ok(())
  }
}

fn bidi_worker_remote_to_backing(arg: &Value) -> crate::js_handle::JSHandleBacking {
  use crate::js_handle::{HandleRemote, JSHandleBacking};
  use crate::protocol::{SerializedValue, SpecialValue};
  if let Some(handle) = arg.get("handle").and_then(Value::as_str) {
    let shared_id = arg
      .get("sharedId")
      .and_then(Value::as_str)
      .unwrap_or_default()
      .to_string();
    return JSHandleBacking::Remote(HandleRemote::Bidi {
      shared_id,
      handle: Some(handle.to_string()),
    });
  }
  let serialized = match arg.get("type").and_then(Value::as_str) {
    Some("null") => SerializedValue::Special(SpecialValue::Null),
    Some("boolean") => SerializedValue::Bool(arg.get("value").and_then(Value::as_bool).unwrap_or(false)),
    Some("string") => SerializedValue::Str(arg.get("value").and_then(Value::as_str).unwrap_or_default().to_string()),
    Some("number") => match arg.get("value") {
      Some(Value::Number(n)) => SerializedValue::Number(n.as_f64().unwrap_or(0.0)),
      Some(Value::String(s)) => match s.as_str() {
        "NaN" => SerializedValue::Special(SpecialValue::NaN),
        "Infinity" => SerializedValue::Special(SpecialValue::Infinity),
        "-Infinity" => SerializedValue::Special(SpecialValue::NegInfinity),
        "-0" => SerializedValue::Special(SpecialValue::NegZero),
        _ => SerializedValue::Special(SpecialValue::Undefined),
      },
      _ => SerializedValue::Special(SpecialValue::Undefined),
    },
    Some("bigint") => SerializedValue::BigInt(arg.get("value").and_then(Value::as_str).unwrap_or("0").to_string()),
    _ => SerializedValue::Special(SpecialValue::Undefined),
  };
  JSHandleBacking::Value(serialized)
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
  pub(crate) fn seed(&mut self, reply: &Value) {
    for realm in reply.get("realms").and_then(Value::as_array).into_iter().flatten() {
      if realm.get("type").and_then(Value::as_str) == Some("window")
        && realm.get("sandbox").is_none()
        && let Some(id) = realm.get("realm").and_then(Value::as_str)
      {
        self.owners.insert(id.to_string());
      }
    }
  }

  /// Feed one event; a worker this page now owns is returned for the page
  /// to announce.
  pub(crate) fn observe(&mut self, method: &str, params: &Value) -> Option<crate::worker::Worker> {
    match method {
      "browsingContext.contextCreated" => {
        if let (Some(context), Some(parent)) = (
          params.get("context").and_then(Value::as_str),
          params.get("parent").and_then(Value::as_str),
        ) && self.contexts.contains(parent)
        {
          self.contexts.insert(context.to_string());
        }
        None
      },
      "browsingContext.contextDestroyed" => {
        if let Some(context) = params.get("context").and_then(Value::as_str) {
          self.contexts.remove(context);
        }
        None
      },
      "script.realmCreated" => self.realm_created(params),
      "script.realmDestroyed" => {
        let realm = params.get("realm").and_then(Value::as_str)?;
        self.owners.remove(realm);
        if let Some(worker) = self.workers.remove(realm) {
          worker.did_close();
        }
        None
      },
      _ => None,
    }
  }

  fn realm_created(&mut self, params: &Value) -> Option<crate::worker::Worker> {
    let realm = params.get("realm").and_then(Value::as_str)?;
    match params.get("type").and_then(Value::as_str) {
      Some("window") => {
        let context = params.get("context").and_then(Value::as_str)?;
        if self.contexts.contains(context) && params.get("sandbox").is_none() {
          self.owners.insert(realm.to_string());
        }
        None
      },
      Some("dedicated-worker") => {
        let owner = params.pointer("/owners/0").and_then(Value::as_str)?;
        if !self.owners.contains(owner) {
          return None;
        }
        self.owners.insert(realm.to_string());
        let worker = crate::worker::Worker::new(
          realm.to_string(),
          params
            .get("origin")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
          Arc::new(BidiWorker {
            session: Arc::clone(&self.session),
            realm: Arc::from(realm),
            bootstrapped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
          }),
        );
        self.workers.insert(realm.to_string(), worker.clone());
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
