//! A page of Playwright's Firefox, after
//! `packages/playwright-core/src/server/firefox/ffPage.ts`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use super::Session;
use super::documents::{Documents, MAIN, Mark, Moved};
use super::protocol::runtime::{
  CallFunction, CallFunctionArgument, DisposeObject, Evaluate, ExceptionDetails, ObjectSubtype, ObjectType,
  RemoteObject, UnserializableValue,
};
use super::protocol::{Command, heap, page};
use crate::backend::common::{ENGINE_ATTEMPTS, ENGINE_MISSING, UTILITY_EVAL_WRAPPER};
use crate::backend::{FrameInfo, NavLifecycle, SharedPageState};
use crate::error::{FerriError, Result};
use crate::frame_cache::FrameCache;
use crate::js_handle::{EvaluateResult, HandleRemote, JSHandleBacking};
use crate::network::{NavRequestSlot, Response};
use crate::protocol::{HandleId, SerializationContext, SerializedValue, SpecialValue};

/// How long a frame may be between two documents.
pub(super) const CONTEXT_WAIT: Duration = Duration::from_secs(30);

/// What the browser answers a call into a document that is gone, before
/// it ran or while it did.
const GONE: [&str; 2] = ["Failed to find execution context", "Execution context was destroyed"];

/// Cheaply cloneable: every clone is the same page.
#[derive(Clone)]
pub struct JugglerPage(Arc<Inner>);

pub struct Inner {
  pub shared: SharedPageState,
  pub(super) session: Session,
  pub(super) target_id: Arc<str>,
  pub(super) context: super::JugglerContext,
  pub(super) documents: Arc<Documents>,
  pub(super) mouse: Mutex<super::input::Buttons>,
  pub(crate) nav_request_slot: NavRequestSlot,
  pub(super) network: super::network::Network,
  pub(super) logs: arc_swap::ArcSwap<super::events::Logs>,
  pub(super) init_scripts: tokio::sync::Mutex<super::scripts::InitScripts>,
  pub(super) bindings: crate::backend::ExposedBindings,
  pub(super) bindings_installed: tokio::sync::Mutex<bool>,
  pub(super) workers: super::worker::Workers,
  pub(super) world: super::world::OpenWorld,
  /// Whether the page has a size other than its context's.
  pub(super) sized: std::sync::atomic::AtomicBool,
  /// Whether anyone is there to hear what the page tells.
  pub(super) heard: tokio::sync::watch::Sender<bool>,
  pub(crate) screencast_hub: crate::backend::screencast::ScreencastHub,
  pub(crate) network_idle: Arc<crate::network_idle::NetworkIdle>,
}

impl std::ops::Deref for JugglerPage {
  type Target = Inner;

  fn deref(&self) -> &Inner {
    &self.0
  }
}

impl std::ops::Deref for Inner {
  type Target = SharedPageState;

  fn deref(&self) -> &SharedPageState {
    &self.shared
  }
}

/// An object the page keeps for us, and the context it lives in: a
/// command about it has to name both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
  pub context: Arc<str>,
  pub object: Arc<str>,
}

impl JugglerPage {
  /// The page `session` was attached for. It is to be used once it is
  /// [`Self::ready`].
  #[must_use]
  pub fn attach(session: Session, target_id: &str, context: super::JugglerContext) -> Self {
    let frames = Arc::new(Mutex::new(FrameCache::new("")));
    let documents = Arc::new(Documents::new(Arc::clone(&frames)));
    let follow = Arc::clone(&documents);
    session.observe(Arc::new(move |event| follow.observe(event)));
    let events = session.events();
    let page = Self(Arc::new(Inner {
      shared: SharedPageState::with_frame_cache(frames),
      session,
      target_id: target_id.into(),
      network: super::network::Network::with_routes(context.routes()),
      context,
      documents,
      mouse: Mutex::default(),
      nav_request_slot: NavRequestSlot::new(),
      logs: arc_swap::ArcSwap::default(),
      init_scripts: tokio::sync::Mutex::default(),
      bindings: crate::backend::ExposedBindings::default(),
      bindings_installed: tokio::sync::Mutex::default(),
      workers: super::worker::Workers::default(),
      world: super::world::OpenWorld::default(),
      sized: std::sync::atomic::AtomicBool::default(),
      heard: tokio::sync::watch::Sender::default(),
      screencast_hub: crate::backend::screencast::ScreencastHub::default(),
      network_idle: Arc::default(),
    }));
    page.listen(events);
    page.make_utility_world();
    page
  }

  /// A world of ours in every frame, which an init script in it makes the
  /// browser provide.
  fn make_utility_world(&self) {
    let page = self.clone();
    tokio::spawn(async move {
      if let Err(error) = page.add_script_to(Some(super::documents::UTILITY), "").await {
        tracing::debug!(%error, "the page went away before it had a world of ours");
      }
    });
  }

  /// See [`Documents::ready`].
  ///
  /// # Errors
  /// When the page closes first, as one does that turns into a download.
  pub async fn ready(&self) -> Result<()> {
    let mut events = self.events.subscribe();
    if self.is_closed() {
      return Err(FerriError::target_closed(None));
    }
    let closed = async {
      while let Some(event) = events.recv().await {
        if matches!(event, crate::events::PageEvent::Close) {
          return;
        }
      }
    };
    tokio::select! {
      biased;
      ready = self.documents.ready() => ready,
      () = closed => Err(FerriError::target_closed(None)),
    }
  }

  /// Write what the page tells of to the caller's logs from now on.
  pub fn attach_listeners(
    &self,
    console: Arc<tokio::sync::RwLock<Vec<crate::console_message::ConsoleMessage>>>,
    network: Arc<tokio::sync::RwLock<Vec<crate::network::Request>>>,
    dialogs: Arc<tokio::sync::RwLock<Vec<crate::state::DialogEvent>>>,
  ) {
    self.logs.store(Arc::new(super::events::Logs {
      console,
      network,
      dialogs,
    }));
  }

  #[must_use]
  pub fn target_id(&self) -> &str {
    &self.target_id
  }

  #[must_use]
  pub fn context(&self) -> &super::JugglerContext {
    &self.context
  }

  pub(super) async fn send<C: Command>(&self, command: &C) -> Result<C::Response> {
    Ok(self.session.send(command).await?)
  }

  // ── Frames ──

  /// # Errors
  /// Never; the signature is that of the other backends.
  pub fn get_frame_tree(&self) -> std::future::Ready<Result<Vec<FrameInfo>>> {
    let cache = self
      .frame_cache
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::future::ready(Ok(
      cache
        .live_ids()
        .filter_map(|id| cache.record(&id).map(|record| record.info.clone()))
        .collect(),
    ))
  }

  /// The frame an `<iframe>` element holds.
  ///
  /// # Errors
  /// When the element is gone.
  pub async fn content_frame_id(&self, element: &Remote) -> Result<Option<String>> {
    let frame = self.frame_of(element)?;
    let node = self
      .send(&page::DescribeNode {
        frame_id: &frame,
        object_id: &element.object,
      })
      .await?;
    Ok(node.content_frame_id)
  }

  pub(super) fn frame_of(&self, element: &Remote) -> Result<String> {
    self
      .documents
      .frame_of(&element.context)
      .ok_or_else(|| FerriError::backend("Element is not attached to the DOM"))
  }

  /// # Errors
  /// When the page is closed.
  pub async fn bring_to_front(&self) -> Result<()> {
    self.send(&page::BringToFront {}).await?;
    Ok(())
  }

  /// # Errors
  /// When the page is closed.
  pub async fn request_gc(&self) -> Result<()> {
    self.send(&heap::CollectGarbage {}).await?;
    Ok(())
  }

  // ── Scripts ──

  /// Evaluate in `context`, awaiting a promise. The browser does the
  /// awaiting.
  pub(super) async fn evaluate_in(&self, context: &str, expression: &str, by_value: bool) -> Result<RemoteObject> {
    let answer = self
      .send(&Evaluate {
        execution_context_id: context,
        expression,
        return_by_value: Some(by_value),
        user_gesture: Some(true),
      })
      .await?;
    outcome(answer.result, answer.exception_details)
  }

  async fn call(
    &self,
    context: &str,
    function: &str,
    arguments: &[CallFunctionArgument],
    by_value: bool,
  ) -> Result<RemoteObject> {
    let answer = self
      .send(&CallFunction {
        execution_context_id: context,
        function_declaration: function,
        return_by_value: Some(by_value),
        user_gesture: Some(true),
        args: arguments,
      })
      .await?;
    outcome(answer.result, answer.exception_details)
  }

  /// The main world of `frame`, with `window.__fd` in it when `engine`.
  async fn world(&self, frame: Option<&str>, engine: bool) -> Result<Arc<str>> {
    let mut attempt = 1;
    loop {
      let context = self.documents.context(frame, MAIN, CONTEXT_WAIT).await?;
      if !engine || self.documents.has_engine(&context) {
        return Ok(context);
      }
      match self
        .evaluate_in(&context, &crate::selectors::build_lazy_inject_js(), false)
        .await
      {
        Ok(_) => {
          self.documents.engine_added(&context);
          return Ok(context);
        },
        Err(error) if attempt < ENGINE_ATTEMPTS && document_gone(&error) => attempt += 1,
        Err(error) => return Err(error),
      }
    }
  }

  /// Evaluate in the main world of `frame`. A call the old document
  /// refused, because a navigation came first, is made in the new one; one
  /// that had started is not made twice.
  async fn evaluate_value(&self, frame: Option<&str>, expression: &str) -> Result<Value> {
    let engine = expression.contains("window.__fd");
    let mut attempt = 1;
    loop {
      let context = self.world(frame, engine).await?;
      match self.evaluate_in(&context, expression, true).await {
        Err(error) if attempt < ENGINE_ATTEMPTS && never_ran(&error) => attempt += 1,
        result => return result.map(value_of),
      }
    }
  }

  /// # Errors
  /// When the engine cannot be put into the page.
  pub async fn injected_script(&self) -> Result<String> {
    self.ensure_engine_injected().await?;
    Ok("window.__fd".to_string())
  }

  pub fn forget_engine(&self) {
    self.documents.forget_engines();
  }

  /// # Errors
  /// When the engine cannot be put into the page.
  pub async fn ensure_engine_injected(&self) -> Result<()> {
    self.world(None, true).await.map(|_| ())
  }

  /// # Errors
  /// When the script throws or the page goes away.
  pub async fn evaluate(&self, expression: &str) -> Result<Option<Value>> {
    self.evaluate_value(None, expression).await.map(Some)
  }

  /// # Errors
  /// When the script throws or the frame goes away.
  pub async fn evaluate_in_frame(&self, expression: &str, frame: &str) -> Result<Option<Value>> {
    self.evaluate_value(Some(frame), expression).await.map(Some)
  }

  /// # Errors
  /// When the script throws or does not end in an object.
  pub async fn evaluate_to_element(&self, expression: &str, frame: Option<&str>) -> Result<Remote> {
    let context = self.world(frame, expression.contains("window.__fd")).await?;
    let result = self.evaluate_in(&context, expression, false).await?;
    remote(&context, &result)
      .ok_or_else(|| FerriError::protocol("Runtime.evaluate", "evaluate_to_element: result is not an object"))
  }

  /// # Errors
  /// `InvalidSelector`, or `ElementNotFound` when nothing matches.
  pub async fn find_element(&self, selector: &str) -> Result<Remote> {
    let expression = crate::selectors::build_selone_js(selector, "window.__fd", false)?;
    self
      .evaluate_to_element(&expression, None)
      .await
      .map_err(|_| FerriError::element_not_found(selector))
  }

  /// Run a function of the caller's through the utility script, as every
  /// backend does. The handles of a call live in one world, the one it
  /// runs in.
  ///
  /// # Errors
  /// When the function throws, a handle is not of this backend, or the
  /// frame goes away.
  pub async fn call_utility_evaluate(
    &self,
    source: &str,
    args: &[SerializedValue],
    handles: &[HandleId],
    frame: Option<&str>,
    is_function: Option<bool>,
    by_value: bool,
  ) -> Result<EvaluateResult> {
    let mut arguments = vec![
      by_value_argument(is_function),
      by_value_argument(by_value),
      by_value_argument(source),
      by_value_argument(args.len()),
      by_value_argument(serde_json::to_string(args)?),
    ];
    let mut own = None;
    for handle in handles {
      let HandleId::Juggler { context, object } = handle else {
        return Err(FerriError::invalid_argument(
          "handles",
          "JSHandles can be evaluated only in the context they were created!",
        ));
      };
      if own.get_or_insert(context) != &context {
        return Err(FerriError::invalid_argument(
          "handles",
          "JSHandles can be evaluated only in the context they were created!",
        ));
      }
      arguments.push(object_argument(object));
    }
    let mut attempt = 1;
    loop {
      let context = match own {
        Some(context) => self.with_engine(context).await?,
        None => self.world(frame, true).await?,
      };
      match self.call(&context, UTILITY_EVAL_WRAPPER, &arguments, by_value).await {
        Err(error) if attempt < ENGINE_ATTEMPTS && error.to_string().contains(ENGINE_MISSING) => {
          self.documents.forget_engines();
          attempt += 1;
        },
        Err(error) if attempt < ENGINE_ATTEMPTS && own.is_none() && never_ran(&error) => attempt += 1,
        Err(error) => return Err(error),
        Ok(result) => return decode(&context, &result, by_value),
      }
    }
  }

  async fn with_engine(&self, context: &str) -> Result<Arc<str>> {
    let context: Arc<str> = context.into();
    if !self.documents.has_engine(&context) {
      self
        .evaluate_in(&context, &crate::selectors::build_lazy_inject_js(), false)
        .await?;
      self.documents.engine_added(&context);
    }
    Ok(context)
  }

  /// # Errors
  /// Never: an object whose document is gone went with it.
  pub async fn release(&self, remote: &Remote) -> Result<()> {
    let released = self
      .session
      .send(&DisposeObject {
        execution_context_id: &remote.context,
        object_id: &remote.object,
      })
      .await;
    if let Err(error) = released {
      tracing::debug!(%error, "an object was not released");
    }
    Ok(())
  }

  /// Call `function` with the element as `this` and as its argument.
  ///
  /// # Errors
  /// When it throws, or the element is gone.
  pub async fn call_on(&self, element: &Remote, function: &str) -> Result<Value> {
    let wrapped = format!("function(element) {{ return ({function}).call(element, element); }}");
    let argument = [object_argument(&element.object)];
    self
      .call(&element.context, &wrapped, &argument, true)
      .await
      .map(value_of)
  }

  /// The same node in the world `to`.
  ///
  /// # Errors
  /// When either is gone.
  pub async fn adopt(&self, element: &Remote, to: &Arc<str>) -> Result<Remote> {
    let frame = self.frame_of(element)?;
    let adopted = self
      .send(&page::AdoptNode {
        frame_id: &frame,
        object_id: Some(&element.object),
        execution_context_id: to,
      })
      .await?;
    adopted
      .remote_object
      .and_then(|node| remote(to, &node))
      .ok_or_else(|| FerriError::backend("Unable to adopt element handle from a different document"))
  }

  /// The element in the document of `parent` that holds the frame `child`.
  ///
  /// # Errors
  /// When the frame is gone.
  pub async fn frame_element(&self, child: &str, parent: &str) -> Result<Remote> {
    let context = self.documents.context(Some(parent), MAIN, CONTEXT_WAIT).await?;
    let adopted = self
      .send(&page::AdoptNode {
        frame_id: child,
        object_id: None,
        execution_context_id: &context,
      })
      .await?;
    adopted
      .remote_object
      .and_then(|element| remote(&context, &element))
      .ok_or_else(|| FerriError::backend("Frame has been detached."))
  }

  // ── Content ──

  /// # Errors
  /// When the page goes away.
  pub async fn content(&self) -> Result<String> {
    let html = self.evaluate_value(None, "document.documentElement.outerHTML").await?;
    Ok(html.as_str().unwrap_or_default().to_string())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn set_content(&self, html: &str) -> Result<()> {
    let html = serde_json::to_string(html)?;
    self
      .evaluate_value(
        None,
        &format!("(() => {{ document.open(); document.write({html}); document.close(); }})()"),
      )
      .await
      .map(|_| ())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn url(&self) -> Result<Option<String>> {
    let url = self.evaluate_value(None, "location.href").await?;
    Ok(url.as_str().map(str::to_string))
  }

  /// # Errors
  /// When the page goes away.
  pub async fn title(&self) -> Result<Option<String>> {
    let title = self.evaluate_value(None, "document.title").await?;
    Ok(title.as_str().map(str::to_string))
  }

  // ── Navigation ──

  /// # Errors
  /// When the address does not load, or `lifecycle` takes longer than
  /// `timeout_ms`.
  pub async fn goto(
    &self,
    url: &str,
    lifecycle: NavLifecycle,
    timeout_ms: u64,
    referer: Option<&str>,
  ) -> Result<Option<Response>> {
    self.nav_request_slot.clear();
    let since = self.documents.mark();
    within(timeout_ms, format!("navigating to {url}"), async {
      let frame = self.documents.main_frame();
      let answer = self
        .send(&page::Navigate {
          frame_id: &frame,
          url,
          referer,
        })
        .await?;
      let Some(navigation) = answer.navigation_id else {
        // A move within the document is told of after the answer, and
        // would pass for the next one if it were not waited for.
        self.documents.moved(since, NavLifecycle::Commit).await?;
        return Ok(None);
      };
      self.documents.reached(&navigation, url, since, lifecycle).await?;
      Ok(self.response_since(since).await)
    })
    .await
  }

  /// The answer the main frame's document came in. One that needed no
  /// request, such as a blank one, has none to wait for.
  async fn response_since(&self, since: Mark) -> Option<Response> {
    if !self.documents.requested_since(since) {
      return None;
    }
    let slot = &self.nav_request_slot;
    slot.final_response(crate::network::NAV_REQUEST_GRACE).await
  }

  async fn after(&self, since: Mark, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    let moved = within(
      timeout_ms,
      format!("waiting for navigation lifecycle {lifecycle:?}"),
      self.documents.moved(since, lifecycle),
    )
    .await?;
    Ok(match moved {
      Moved::WithinDocument => None,
      Moved::NewDocument => self.response_since(since).await,
    })
  }

  /// # Errors
  /// When the document does not load in 30 seconds.
  pub async fn wait_for_navigation(&self) -> Result<()> {
    let since = self.documents.mark();
    self.after(since, NavLifecycle::Load, 30_000).await.map(|_| ())
  }

  /// # Errors
  /// When the document does not load in `timeout_ms`.
  pub async fn reload(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    self.nav_request_slot.clear();
    let since = self.documents.mark();
    self.send(&page::Reload {}).await?;
    self.after(since, lifecycle, timeout_ms).await
  }

  /// # Errors
  /// When the document does not load in `timeout_ms`.
  pub async fn go_back(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    self.nav_request_slot.clear();
    let since = self.documents.mark();
    let frame_id = &self.documents.main_frame();
    if !self.send(&page::GoBack { frame_id }).await?.success {
      return Ok(None);
    }
    self.after(since, lifecycle, timeout_ms).await
  }

  /// # Errors
  /// When the document does not load in `timeout_ms`.
  pub async fn go_forward(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<Response>> {
    self.nav_request_slot.clear();
    let since = self.documents.mark();
    let frame_id = &self.documents.main_frame();
    if !self.send(&page::GoForward { frame_id }).await?.success {
      return Ok(None);
    }
    self.after(since, lifecycle, timeout_ms).await
  }
}

async fn within<T>(timeout_ms: u64, what: String, work: impl Future<Output = Result<T>>) -> Result<T> {
  tokio::time::timeout_at(crate::backend::deadline_for(timeout_ms), work)
    .await
    .map_err(|_| FerriError::timeout(what, timeout_ms))?
}

fn document_gone(error: &FerriError) -> bool {
  let error = error.to_string();
  GONE.iter().any(|gone| error.contains(gone))
}

/// The browser found no such context, so nothing of the call has run.
fn never_ran(error: &FerriError) -> bool {
  error.to_string().contains(GONE[0])
}

pub(super) fn by_value_argument(value: impl Into<Value>) -> CallFunctionArgument {
  CallFunctionArgument {
    object_id: None,
    unserializable_value: None,
    value: Some(value.into()),
  }
}

pub(super) fn object_argument(object: &str) -> CallFunctionArgument {
  CallFunctionArgument {
    object_id: Some(object.to_string()),
    unserializable_value: None,
    value: None,
  }
}

/// What a script ended with: a result, or what it threw.
pub(super) fn outcome(result: Option<RemoteObject>, thrown: Option<ExceptionDetails>) -> Result<RemoteObject> {
  let Some(thrown) = thrown else {
    return Ok(result.unwrap_or_default());
  };
  let message = match (thrown.value, thrown.text) {
    (Some(value), _) => value.to_string(),
    (None, text) => text.unwrap_or_else(|| "evaluation threw".to_string()),
  };
  Err(FerriError::evaluation(match thrown.stack {
    Some(stack) if !stack.is_empty() => format!("{message}\n{stack}"),
    _ => message,
  }))
}

pub(super) fn remote(context: &Arc<str>, result: &RemoteObject) -> Option<Remote> {
  Some(Remote {
    context: Arc::clone(context),
    object: result.object_id.as_deref()?.into(),
  })
}

/// A value as JSON has it: `undefined`, `NaN` and the infinities, which it
/// has no form for, are `null`.
pub(super) fn value_of(result: RemoteObject) -> Value {
  result.value.unwrap_or_default()
}

pub(super) fn decode(context: &Arc<str>, result: &RemoteObject, by_value: bool) -> Result<EvaluateResult> {
  if by_value {
    return Ok(EvaluateResult::Value(match &result.value {
      Some(Value::String(encoded)) => serde_json::from_str(encoded)?,
      _ => SerializedValue::Special(SpecialValue::Undefined),
    }));
  }
  Ok(EvaluateResult::Handle(
    remote_or_value(context, result),
    result.subtype == Some(ObjectSubtype::Node),
  ))
}

pub(super) fn remote_or_value(context: &Arc<str>, result: &RemoteObject) -> JSHandleBacking {
  if let Some(Remote { context, object }) = remote(context, result) {
    return JSHandleBacking::Remote(HandleRemote::Juggler { context, object });
  }
  JSHandleBacking::Value(match (result.unserializable_value, &result.value) {
    (Some(special), _) => SerializedValue::Special(match special {
      UnserializableValue::NaN => SpecialValue::NaN,
      UnserializableValue::Infinity => SpecialValue::Infinity,
      UnserializableValue::NegInfinity => SpecialValue::NegInfinity,
      UnserializableValue::NegZero => SpecialValue::NegZero,
    }),
    (None, None) => SerializedValue::Special(SpecialValue::Undefined),
    (None, Some(Value::Null)) => SerializedValue::Special(SpecialValue::Null),
    (None, Some(value)) => SerializedValue::from_json(value, &mut SerializationContext::default()),
  })
}

/// What a remote object looks like in a message, after
/// `ffExecutionContext.ts::renderPreview`: Firefox sends no description.
pub(super) fn preview(object: &RemoteObject) -> Option<String> {
  // Of `undefined` itself the browser says nothing at all.
  let nothing = object.object_id.is_none() && object.value.is_none() && object.unserializable_value.is_none();
  if nothing || object.r#type == Some(ObjectType::Undefined) {
    return Some("undefined".to_string());
  }
  if let Some(special) = object.unserializable_value {
    let name = match special {
      UnserializableValue::NaN => "NaN",
      UnserializableValue::Infinity => "Infinity",
      UnserializableValue::NegInfinity => "-Infinity",
      UnserializableValue::NegZero => "-0",
    };
    return Some(name.to_string());
  }
  if object.r#type == Some(ObjectType::Symbol) {
    return Some("Symbol()".to_string());
  }
  let subtype = object.subtype.and_then(|subtype| match serde_json::to_value(subtype) {
    Ok(Value::String(name)) => Some(name),
    _ => None,
  });
  match (subtype.as_deref(), &object.value) {
    (Some("regexp"), _) => Some("RegExp".to_string()),
    (Some("weakmap"), _) => Some("WeakMap".to_string()),
    (Some("weakset"), _) => Some("WeakSet".to_string()),
    (Some(name), _) => {
      let (first, rest) = name.split_at_checked(1)?;
      Some(first.to_ascii_uppercase() + rest)
    },
    (None, Some(Value::String(text))) => Some(text.clone()),
    (None, Some(value)) => Some(value.to_string()),
    (None, None) => None,
  }
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn a_script_ends_with_a_value_or_an_error() {
    let thrown = |details: Value| {
      let details = serde_json::from_value(details).expect("details");
      outcome(None, Some(details)).expect_err("threw").to_string()
    };
    assert!(thrown(json!({ "text": "boom", "stack": "at x" })).contains("boom\nat x"));
    assert!(thrown(json!({ "text": "3", "value": 3 })).contains('3'));
    let result: RemoteObject = serde_json::from_value(json!({ "value": 1 })).expect("result");
    assert_eq!(value_of(outcome(Some(result), None).expect("value")), 1);
    assert_eq!(value_of(outcome(None, None).expect("undefined")), Value::Null);
  }
}
