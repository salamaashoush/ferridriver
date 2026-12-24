//! Out-of-band consequential action gating on [`crate::BrowserContext`].
//!
//! Host platforms can attach an [`ActionGate`] to
//! [`crate::options::BrowserContextOptions::action_gate`] to intercept
//! consequential browser actions (mutating HTTP requests, form submissions,
//! consequential `WebMCP` calls) out-of-band without ever echoing an in-band
//! confirmation token back into an untrusted LLM context.

use std::fmt;
use std::fmt::Write as _;
use std::sync::Arc;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use url::Url;

use crate::route::{ContinueOverrides, InterceptedRequest, RegisteredRoute, RouteAction};
use crate::url_matcher::UrlMatcher;

/// Category of consequential action evaluated by an [`ActionGate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
  /// Outbound mutating HTTP request (`POST`, `PUT`, `PATCH`, `DELETE`, …).
  HttpMutation,
  /// Browser HTML form submission (`POST` navigation or form-encoded payload).
  FormSubmit,
  /// Consequential `WebMCP` or 3P developer tool invocation.
  WebMcpCall,
  /// Host-defined consequential action.
  Custom,
}

/// Structured context describing a consequential action awaiting a gate
/// decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionGateRequest {
  /// Action category.
  pub kind: ActionKind,
  /// RFC 6454 origin of the target URL or frame (e.g. `"https://shop.example.com"`).
  pub origin: String,
  /// Target URL associated with the action.
  pub url: String,
  /// Optional HTTP method (`"POST"`, `"DELETE"`, …) or tool name.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub method: Option<String>,
  /// Optional DOM selector associated with the action.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub selector: Option<String>,
  /// Short human-readable summary suitable for out-of-band approval UIs.
  pub summary: String,
  /// Optional deterministic SHA-256 hex digest of the action's payload/input.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub input_hash: Option<String>,
}

/// Decision returned by an [`ActionGate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ActionGateDecision {
  /// Permit the action to proceed immediately.
  Allow,
  /// Reject the action unconditionally with an operator-supplied reason.
  Deny(String),
  /// Pause/block the action and instruct the host to obtain out-of-band human
  /// or policy approval referenced only by `approval_id` (no in-band token
  /// leaked to the agent).
  RequireOutOfBandApproval {
    /// Opaque approval request identifier tracked out-of-band by the host.
    approval_id: String,
    /// Human-readable reason explaining why approval is required.
    reason: String,
  },
}

impl ActionGateDecision {
  /// Returns `true` only when the decision is [`Self::Allow`].
  #[must_use]
  pub const fn is_allowed(&self) -> bool {
    matches!(self, Self::Allow)
  }
}

/// Boxed future returned by [`ActionGate::evaluate`].
pub type ActionGateFuture<'a> = BoxFuture<'a, ActionGateDecision>;

/// Out-of-band policy gate for consequential browser actions.
///
/// Implementations must be `Send + Sync + Debug` so an `Arc<dyn ActionGate>`
/// can be shared across pages, popups, and concurrent request interception
/// tasks within a `BrowserContext`.
pub trait ActionGate: Send + Sync + fmt::Debug {
  /// Evaluate a consequential action before it executes.
  fn evaluate(&self, request: ActionGateRequest) -> ActionGateFuture<'_>;
}

/// Composes two [`ActionGate`]s in strict conjunction: an action is allowed
/// only if BOTH `first` (e.g. browser-level policy) AND `second` (e.g.
/// child-context policy) return [`ActionGateDecision::Allow`].
#[derive(Debug)]
pub struct CompositeActionGate {
  first: Arc<dyn ActionGate>,
  second: Arc<dyn ActionGate>,
}

impl CompositeActionGate {
  /// Combine `first` and `second` so neither gate can be bypassed by the other.
  #[must_use]
  pub fn new(first: Arc<dyn ActionGate>, second: Arc<dyn ActionGate>) -> Self {
    Self { first, second }
  }
}

impl ActionGate for CompositeActionGate {
  fn evaluate(&self, request: ActionGateRequest) -> ActionGateFuture<'_> {
    Box::pin(async move {
      let first_decision = self.first.evaluate(request.clone()).await;
      if !first_decision.is_allowed() {
        return first_decision;
      }
      self.second.evaluate(request).await
    })
  }
}

/// Returns `true` when `method` is a state-mutating HTTP method (anything
/// outside the RFC 9110 safe methods `GET`, `HEAD`, `OPTIONS`, `TRACE`).
#[must_use]
pub fn is_mutating_http_method(method: &str) -> bool {
  let trimmed = method.trim();
  if trimmed.is_empty() {
    return false;
  }
  !matches!(
    trimmed.to_ascii_uppercase().as_str(),
    "GET" | "HEAD" | "OPTIONS" | "TRACE"
  )
}

/// Compute a lowercase hex SHA-256 digest of `bytes` for [`ActionGateRequest::input_hash`].
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
  let digest: [u8; 32] = Sha256::digest(bytes).into();
  let mut out = String::with_capacity(64);
  for b in digest {
    let _ = write!(out, "{b:02x}");
  }
  out
}

/// Deterministic SHA-256 hex digest of a JSON value with recursively sorted
/// object keys, so `{ "a": 1, "b": 2 }` and `{ "b": 2, "a": 1 }` hash
/// identically.
#[must_use]
pub fn canonical_input_hash(value: &serde_json::Value) -> String {
  let mut buf = String::new();
  write_canonical_json(value, &mut buf);
  sha256_hex(buf.as_bytes())
}

fn write_canonical_json(value: &serde_json::Value, out: &mut String) {
  match value {
    serde_json::Value::Object(map) => {
      let mut keys: Vec<&String> = map.keys().collect();
      keys.sort();
      out.push('{');
      for (idx, key) in keys.into_iter().enumerate() {
        if idx > 0 {
          out.push(',');
        }
        let escaped = serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_owned());
        out.push_str(&escaped);
        out.push(':');
        if let Some(child) = map.get(key) {
          write_canonical_json(child, out);
        } else {
          out.push_str("null");
        }
      }
      out.push('}');
    },
    serde_json::Value::Array(items) => {
      out.push('[');
      for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
          out.push(',');
        }
        write_canonical_json(item, out);
      }
      out.push(']');
    },
    other => {
      let serialized = serde_json::to_string(other).unwrap_or_else(|_| "null".to_owned());
      out.push_str(&serialized);
    },
  }
}

/// A tool the page offers, about to be called.
pub(crate) struct ToolCall<'a> {
  pub(crate) name: &'a str,
  pub(crate) origin: String,
  pub(crate) url: String,
  /// The page's own word on whether the call has consequences.
  pub(crate) consequential: Option<bool>,
  pub(crate) input_hash: String,
}

/// Ask `gate` about a call of a page's tool. Only
/// [`ActionGateDecision::Allow`] lets the caller go on.
pub(crate) async fn allow_tool_call(gate: &dyn ActionGate, call: ToolCall<'_>) -> crate::error::Result<()> {
  let consequential = match call.consequential {
    Some(true) => "true",
    Some(false) => "false",
    None => "unspecified",
  };
  let action = format!("WebMCP tool \"{}\"", call.name);
  let origin = call.origin.clone();
  let request = ActionGateRequest {
    kind: ActionKind::WebMcpCall,
    origin: call.origin,
    url: call.url,
    method: Some(call.name.to_owned()),
    selector: None,
    summary: format!("WebMCP tool call \"{}\" (consequential={consequential})", call.name),
    input_hash: Some(call.input_hash),
  };
  match gate.evaluate(request).await {
    ActionGateDecision::Allow => Ok(()),
    ActionGateDecision::Deny(reason) => Err(crate::error::FerriError::ActionDenied { action, reason }),
    ActionGateDecision::RequireOutOfBandApproval { approval_id, reason } => Err(
      crate::error::FerriError::ApprovalRequired(Box::new(crate::error::ApprovalRequired {
        action,
        origin,
        approval_id,
        reason,
      })),
    ),
  }
}

/// Extract an RFC 6454 origin string from `url`, falling back to the raw URL
/// when opaque or unparseable.
#[must_use]
pub fn origin_from_url(url: &str) -> String {
  let trimmed = url.trim();
  if let Ok(parsed) = Url::parse(trimmed) {
    let origin = parsed.origin().ascii_serialization();
    if origin != "null" && !origin.is_empty() {
      return origin;
    }
  }
  trimmed.to_owned()
}

/// Classify an intercepted mutating HTTP request as [`ActionKind::FormSubmit`]
/// vs [`ActionKind::HttpMutation`].
#[must_use]
pub fn classify_http_action(request: &InterceptedRequest) -> ActionKind {
  let content_type = request
    .headers
    .iter()
    .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
    .map(|(_, v)| v.to_ascii_lowercase());
  let is_form_ct = content_type
    .as_deref()
    .is_some_and(|ct| ct.starts_with("application/x-www-form-urlencoded") || ct.starts_with("multipart/form-data"));
  let is_doc_post =
    request.resource_type == crate::network::ResourceType::Document && request.method.eq_ignore_ascii_case("post");
  if is_form_ct || is_doc_post {
    ActionKind::FormSubmit
  } else {
    ActionKind::HttpMutation
  }
}

/// Build an [`ActionGateRequest`] for an intercepted mutating HTTP request.
#[must_use]
pub fn request_from_intercepted(request: &InterceptedRequest) -> ActionGateRequest {
  let kind = classify_http_action(request);
  let method = request.method.trim().to_ascii_uppercase();
  let origin = origin_from_url(&request.url);
  let summary = match kind {
    ActionKind::FormSubmit => format!("Form submission ({method}) to {}", request.url),
    _ => format!("HTTP {method} request to {}", request.url),
  };
  let input_hash = request.post_data.as_deref().map(sha256_hex);
  ActionGateRequest {
    kind,
    origin,
    url: request.url.clone(),
    method: Some(method),
    selector: None,
    summary,
    input_hash,
  }
}

/// Build an internal pre-route guard ([`crate::route::RouteScope::InternalGuard`]) that
/// enforces `gate` on every outbound mutating HTTP request / form submission.
///
/// Safe HTTP methods (`GET`, `HEAD`, `OPTIONS`, `TRACE`) pass through with zero
/// gate calls. Mutating requests are evaluated asynchronously; any decision
/// other than [`ActionGateDecision::Allow`] aborts the request with
/// `"blockedbyclient"`.
#[must_use]
pub fn build_action_gate_route(gate: Arc<dyn ActionGate>) -> RegisteredRoute {
  let handler: crate::route::RouteHandler = Arc::new(move |route| {
    if !is_mutating_http_method(&route.intercepted().method) {
      route.answer(crate::route::RouteAction::pass());
      return;
    }
    let gate = Arc::clone(&gate);
    let gate_req = request_from_intercepted(route.intercepted());
    match tokio::runtime::Handle::try_current() {
      Ok(handle) => {
        handle.spawn(async move {
          let decision = gate.evaluate(gate_req).await;
          match decision {
            ActionGateDecision::Allow => {
              route.answer(crate::route::RouteAction::pass());
            },
            ActionGateDecision::Deny(reason) => {
              tracing::warn!(target: "ferridriver::action_gate", %reason, "outbound request denied by ActionGate");
              route.answer(crate::route::AbortReason::BlockedByClient);
            },
            ActionGateDecision::RequireOutOfBandApproval { approval_id, reason } => {
              tracing::warn!(
                target: "ferridriver::action_gate",
                %approval_id,
                %reason,
                "outbound request blocked pending out-of-band ActionGate approval"
              );
              route.answer(crate::route::AbortReason::BlockedByClient);
            },
          }
        });
      },
      Err(_) => {
        // Fail closed when no async runtime is available to evaluate the gate.
        route.answer(crate::route::AbortReason::BlockedByClient);
      },
    }
  });
  RegisteredRoute::internal_guard(UrlMatcher::any(), handler)
}

/// Helper for unit tests and host integrations that wrap an async decision
/// callback into a [`RouteAction`].
pub async fn evaluate_http_action(gate: &dyn ActionGate, request: &InterceptedRequest) -> RouteAction {
  if !is_mutating_http_method(&request.method) {
    return RouteAction::Continue(ContinueOverrides::default());
  }
  let gate_req = request_from_intercepted(request);
  match gate.evaluate(gate_req).await {
    ActionGateDecision::Allow => RouteAction::Continue(ContinueOverrides::default()),
    ActionGateDecision::Deny(_) | ActionGateDecision::RequireOutOfBandApproval { .. } => {
      RouteAction::Abort("blockedbyclient".to_owned())
    },
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Mutex;

  use rustc_hash::FxHashMap;
  use tokio::sync::RwLock;

  use super::*;
  use crate::route::run_route_chain;

  #[derive(Debug)]
  struct RecordingGate {
    decision: ActionGateDecision,
    seen: Mutex<Vec<ActionGateRequest>>,
  }

  impl RecordingGate {
    fn new(decision: ActionGateDecision) -> Self {
      Self {
        decision,
        seen: Mutex::new(Vec::new()),
      }
    }

    fn take_seen(&self) -> Vec<ActionGateRequest> {
      self
        .seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
    }
  }

  impl ActionGate for RecordingGate {
    fn evaluate(&self, request: ActionGateRequest) -> ActionGateFuture<'_> {
      let decision = self.decision.clone();
      self
        .seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(request);
      Box::pin(async move { decision })
    }
  }

  fn sample_req(method: &str, url: &str, content_type: Option<&str>, body: Option<&str>) -> InterceptedRequest {
    let mut headers = FxHashMap::default();
    if let Some(ct) = content_type {
      headers.insert("content-type".to_owned(), ct.to_owned());
    }
    InterceptedRequest {
      request_id: "req-1".to_owned(),
      url: url.to_owned(),
      method: method.to_owned(),
      headers,
      post_data: body.map(Into::into),
      resource_type: crate::network::ResourceType::Fetch,
    }
  }

  #[tokio::test]
  async fn action_gate_allows_safe_methods_without_invoking_gate() {
    let gate = Arc::new(RecordingGate::new(ActionGateDecision::Deny("blocked".to_owned())));
    let routes = RwLock::new(vec![build_action_gate_route(Arc::clone(&gate) as Arc<dyn ActionGate>)]);

    let action = run_route_chain(&routes, sample_req("GET", "https://shop.example.com/items", None, None)).await;
    assert!(matches!(action, RouteAction::Continue(_)));
    assert!(gate.take_seen().is_empty(), "safe GET must not invoke ActionGate");
  }

  #[tokio::test]
  async fn action_gate_blocks_mutating_http_and_form_submissions_out_of_band() {
    let gate = Arc::new(RecordingGate::new(ActionGateDecision::RequireOutOfBandApproval {
      approval_id: "apr_01HXYZ".to_owned(),
      reason: "Human approval required for checkout submission".to_owned(),
    }));
    let routes = RwLock::new(vec![build_action_gate_route(Arc::clone(&gate) as Arc<dyn ActionGate>)]);

    let post_req = sample_req(
      "POST",
      "https://shop.example.com/checkout",
      Some("application/x-www-form-urlencoded"),
      Some("item=book&qty=1"),
    );
    let action = run_route_chain(&routes, post_req).await;
    assert!(
      matches!(action, RouteAction::Abort(ref reason) if reason == "blockedbyclient"),
      "expected blockedbyclient abort, got {action:?}"
    );

    let seen = gate.take_seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].kind, ActionKind::FormSubmit);
    assert_eq!(seen[0].origin, "https://shop.example.com");
    assert_eq!(seen[0].method.as_deref(), Some("POST"));
    assert_eq!(seen[0].input_hash, Some(sha256_hex(b"item=book&qty=1")));
  }

  #[tokio::test]
  async fn action_gate_permits_mutating_request_when_decision_is_allow() {
    let gate = Arc::new(RecordingGate::new(ActionGateDecision::Allow));
    let routes = RwLock::new(vec![build_action_gate_route(Arc::clone(&gate) as Arc<dyn ActionGate>)]);

    let del_req = sample_req("DELETE", "https://api.example.com/v1/orders/42", None, None);
    let action = run_route_chain(&routes, del_req).await;
    assert!(matches!(action, RouteAction::Continue(_)));

    let seen = gate.take_seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].kind, ActionKind::HttpMutation);
    assert_eq!(seen[0].method.as_deref(), Some("DELETE"));
  }

  #[tokio::test]
  async fn composite_action_gate_requires_both_gates_to_allow() {
    let req = ActionGateRequest {
      kind: ActionKind::WebMcpCall,
      origin: "https://shop.example.com".to_owned(),
      url: "https://shop.example.com/cart".to_owned(),
      method: Some("checkout".to_owned()),
      selector: None,
      summary: "checkout".to_owned(),
      input_hash: None,
    };

    let parent_deny = Arc::new(RecordingGate::new(ActionGateDecision::Deny("parent denied".to_owned())));
    let child_allow = Arc::new(RecordingGate::new(ActionGateDecision::Allow));
    let composite = CompositeActionGate::new(
      Arc::clone(&parent_deny) as Arc<dyn ActionGate>,
      Arc::clone(&child_allow) as Arc<dyn ActionGate>,
    );
    assert_eq!(
      composite.evaluate(req.clone()).await,
      ActionGateDecision::Deny("parent denied".to_owned())
    );
    assert_eq!(parent_deny.take_seen().len(), 1);
    assert!(child_allow.take_seen().is_empty(), "short-circuit on parent deny");

    let parent_allow = Arc::new(RecordingGate::new(ActionGateDecision::Allow));
    let child_oob = Arc::new(RecordingGate::new(ActionGateDecision::RequireOutOfBandApproval {
      approval_id: "apr_child".to_owned(),
      reason: "child requires approval".to_owned(),
    }));
    let composite2 = CompositeActionGate::new(parent_allow, child_oob);
    assert!(matches!(
      composite2.evaluate(req).await,
      ActionGateDecision::RequireOutOfBandApproval { ref approval_id, .. } if approval_id == "apr_child"
    ));
  }
}
