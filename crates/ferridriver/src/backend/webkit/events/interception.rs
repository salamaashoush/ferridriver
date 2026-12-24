//! `WebKit` `Network.requestIntercepted` route matching and execution.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ferridriver_webkit_proto::network::{
  InterceptContinue, InterceptRequestWithError, InterceptRequestWithResponse, InterceptWithRequest, NetworkStage,
  RequestInterceptedEvent, RequestWillBeSentEvent, ResourceErrorType,
};
use ferridriver_webkit_proto::runtime::{CallFunctionOn, RemoteObject};
use rustc_hash::FxHashMap;
use serde_json::Value;

use super::dispatch::Routes;
use super::network::{resource_type, string_headers};
use crate::backend::webkit::ConnectionError;
use crate::backend::webkit::connection::Session;
use crate::network::ResourceType;

/// What the requests of a target asked for, which an interception does not
/// say: each is told of just before it is intercepted.
#[derive(Default)]
pub(super) struct Asked(FxHashMap<String, ResourceType>);

impl Asked {
  pub(super) fn sent(&mut self, event: &RequestWillBeSentEvent) {
    self
      .0
      .insert(event.request_id.clone(), event.r#type.map_or_default(resource_type));
  }

  pub(super) fn ended(&mut self, request_id: &str) {
    self.0.remove(request_id);
  }

  pub(super) fn of(&self, request_id: &str) -> ResourceType {
    self.0.get(request_id).copied().unwrap_or_default()
  }
}

/// Translate `Network.requestIntercepted` into a matched
/// [`crate::route::Route`] dispatch. When no route matches, continue
/// unmodified.
pub(super) fn handle_request_intercepted(
  event: RequestInterceptedEvent,
  kind: ResourceType,
  target: &Session,
  routes: &Routes,
) {
  let target = target.clone();
  let routes = Arc::clone(routes);
  tokio::spawn(async move { dispatch_intercepted(target, routes, event, kind).await });
}

/// An interception that cannot be answered belongs to a page that has gone.
fn answered<T>(answer: Result<T, ConnectionError>) {
  if let Err(error) = answer {
    tracing::debug!(%error, "an intercepted request was not answered");
  }
}

async fn dispatch_intercepted(target: Session, routes: Routes, event: RequestInterceptedEvent, kind: ResourceType) {
  let request_id = event.request_id.clone();
  let intercepted = intercepted(event, kind);
  let has_match = {
    let guard = routes.read().await;
    crate::route::any_matching_route(&guard, &intercepted.url)
  };
  if !has_match {
    intercept_continue(&target, &request_id, crate::route::ContinueOverrides::default()).await;
    return;
  }
  let action = crate::route::run_route_chain(&routes, intercepted).await;
  match action {
    crate::route::RouteAction::Continue(overrides) | crate::route::RouteAction::Fallback(overrides) => {
      intercept_continue(&target, &request_id, overrides).await;
    },
    // Chain-internal marker; never emitted as a terminal action. Fail
    // open like an unhandled route if it ever leaks.
    crate::route::RouteAction::PredicateRejected => {
      intercept_continue(&target, &request_id, crate::route::ContinueOverrides::default()).await;
    },
    crate::route::RouteAction::Fulfill(response) => intercept_fulfill(&target, &request_id, &response).await,
    crate::route::RouteAction::Abort(reason) => {
      // Mirror Playwright's abort-reason → WebKit ResourceErrorType map
      // (`wkInterceptableRequest.ts:28-43`). `Cancellation` reads as a
      // benign user stop — an aborted NAVIGATION then resolves `goto`
      // instead of failing it — so only the reasons Playwright maps to
      // Cancellation get it; everything else (incl. the default
      // `failed`) is `General`.
      let error_type = match reason.to_lowercase().as_str() {
        "aborted" | "blockedbyclient" => ResourceErrorType::Cancellation,
        "accessdenied" => ResourceErrorType::AccessControl,
        "timedout" => ResourceErrorType::Timeout,
        _ => ResourceErrorType::General,
      };
      let error = InterceptRequestWithError {
        request_id: &request_id,
        error_type,
      };
      answered(target.send(&error).await);
    },
  }
}

fn intercepted(event: RequestInterceptedEvent, resource_type: ResourceType) -> crate::route::InterceptedRequest {
  // Base64 on the wire, as on `Network.requestWillBeSent`
  // (`wkInterceptableRequest.ts`).
  let post_data = event.request.post_data.and_then(|data| {
    let bytes = BASE64.decode(data).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
  });
  crate::route::InterceptedRequest {
    request_id: event.request_id,
    url: event.request.url,
    method: event.request.method,
    headers: string_headers(&event.request.headers),
    post_data,
    resource_type,
  }
}

async fn intercept_continue(target: &Session, request_id: &str, overrides: crate::route::ContinueOverrides) {
  if overrides.url.is_none()
    && overrides.method.is_none()
    && overrides.headers.is_none()
    && overrides.post_data.is_none()
  {
    let unchanged = InterceptContinue {
      request_id,
      stage: NetworkStage::Request,
    };
    answered(target.send(&unchanged).await);
    return;
  }
  let post_data = overrides.post_data.map(|body| BASE64.encode(body));
  let changed = InterceptWithRequest {
    request_id,
    url: overrides.url.as_deref(),
    method: overrides.method.as_deref(),
    headers: overrides.headers.map(object),
    post_data: post_data.as_deref(),
  };
  answered(target.send(&changed).await);
}

/// Headers as the protocol has them.
fn object(headers: impl IntoIterator<Item = (String, String)>) -> Value {
  Value::Object(
    headers
      .into_iter()
      .map(|(name, value)| (name, Value::String(value)))
      .collect(),
  )
}

pub(super) fn fulfilled_mime_type(response: &crate::route::FulfillResponse) -> String {
  let named = response.content_type.as_deref().or_else(|| {
    response
      .headers
      .iter()
      .rev()
      .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
      .map(|(_, value)| value.as_str())
  });
  let essence = named.map(|named| named.split_once(';').map_or(named, |(essence, _)| essence).trim());
  match essence {
    Some(essence) if !essence.is_empty() => essence.to_string(),
    _ => crate::route::sniff_content_type(&response.body).to_string(),
  }
}

async fn intercept_fulfill(target: &Session, request_id: &str, response: &crate::route::FulfillResponse) {
  // WebKit's interception never sniffs — the `mimeType` param decides how
  // the document is parsed. When the handler names no content type, run
  // the WHATWG sniffing step ourselves so fulfill renders the same as on
  // CDP/BiDi (where the browser sniffs the header-less response).
  let fulfilled = InterceptRequestWithResponse {
    request_id,
    content: &BASE64.encode(&response.body),
    base64_encoded: true,
    mime_type: &fulfilled_mime_type(response),
    status: response.status.into(),
    status_text: crate::route::status_text(response.status),
    headers: object(response.effective_headers()),
  };
  answered(target.send(&fulfilled).await);
}

/// Translate a `Page.fileChooserOpened` event into a live
/// [`crate::file_chooser::FileChooser`] and dispatch through the
/// page's manager.
pub(super) fn dispatch_file_chooser(
  input: RemoteObject,
  target: &Session,
  page_backref: &crate::backend::PageBackref,
  manager: &crate::file_chooser::FileChooserManager,
) {
  let Some(object_id) = input.object_id else {
    return;
  };
  let Some(page) = page_backref.upgrade() else {
    return;
  };
  let target = target.clone();
  let manager = manager.clone();
  tokio::spawn(async move {
    // Inspect `element.multiple` lazily so the per-event dispatch
    // surfaces an accurate `isMultiple()`. PW `WebKit`'s
    // `fileChooserOpened` payload doesn't carry the field.
    let multiple = target
      .send(&CallFunctionOn {
        object_id: &object_id,
        function_declaration: "function(){return !!this.multiple}",
        arguments: None,
        do_not_pause_on_exceptions_and_mute_console: None,
        return_by_value: Some(true),
        generate_preview: None,
        emulate_user_gesture: None,
        await_promise: None,
      })
      .await;
    let is_multiple = multiple.is_ok_and(|answer| answer.result.value == Some(Value::Bool(true)));
    let element = crate::backend::webkit::element::WebKitElement::new(target, object_id);
    let any_element = crate::backend::AnyElement::WebKit(element);
    crate::backend::shared_page::dispatch_file_chooser_event(page, &manager, any_element, is_multiple).await;
  });
}
