//! Frame-scoped JavaScript evaluation, `waitForFunction`, and script/style tag injection.

use futures::FutureExt as _;

use crate::action::Action;
use crate::error::Result;
use crate::evaluate::PageCall;
use crate::js_handle::JSHandle;
use crate::options::WaitForFunctionOptions;

use super::Frame;

impl Frame {
  // ── Evaluation (frame-scoped) ────────────────────────────────────────

  /// Playwright: `frame.evaluate(pageFunction, arg?): Promise<R>`
  /// (`packages/playwright-core/src/client/frame.ts`). See
  /// [`crate::evaluate`].
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(frame: Frame) -> Result<()> {
  /// let count: u32 = frame.evaluate("() => document.images.length").await?;
  /// let hit: bool = frame.evaluate("sel => !!document.querySelector(sel)").arg("#app").await?;
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// Returns a [`crate::error::FerriError`] on page-side exception or
  /// protocol failure, [`crate::error::FerriError::UnexpectedResult`] when
  /// the result does not fit `T`.
  #[track_caller]
  pub fn evaluate<'a, T: serde::de::DeserializeOwned + 'a>(
    &self,
    fn_source: impl AsRef<str>,
  ) -> Action<'a, PageCall, T> {
    let fn_source = fn_source.as_ref();
    let frame = self.clone();
    let fn_source = fn_source.to_string();
    crate::evaluate::call_for(move |arg, ()| async move { frame.evaluate_serialized(&fn_source, arg, None).await })
  }

  /// [`Self::evaluate`] for callers holding an already serialized argument
  /// and an explicit function-or-expression flag (the bindings).
  ///
  /// Runs `fn_source` in this frame's execution context with `arg`
  /// serialised through the isomorphic wire protocol. Main-frame calls
  /// pass `frame_id = None`; child-frame calls thread `self.id()` so
  /// the utility script resolves the target frame's context.
  ///
  /// # Errors
  ///
  /// Returns a [`crate::error::FerriError`] on page-side exception or
  /// protocol failure.
  pub async fn evaluate_serialized(
    &self,
    fn_source: &str,
    arg: crate::protocol::SerializedArgument,
    is_function: Option<bool>,
  ) -> Result<crate::protocol::SerializedValue> {
    self
      .page
      .traced_as(
        "Frame",
        "evaluate",
        serde_json::json!({ "expression": fn_source }),
        self.evaluate_untraced(fn_source, arg, is_function),
      )
      .await
  }

  /// [`Self::evaluate_serialized`] without a trace action of its own — what a
  /// public method that already opened one calls.
  pub(crate) async fn evaluate_untraced(
    &self,
    fn_source: &str,
    arg: crate::protocol::SerializedArgument,
    is_function: Option<bool>,
  ) -> Result<crate::protocol::SerializedValue> {
    self.page.expose_arg_functions(&arg.functions).await?;
    let frame_id = if self.is_main_frame() { None } else { Some(&*self.id) };
    let empty = matches!(
      arg.value,
      crate::protocol::SerializedValue::Special(crate::protocol::SpecialValue::Undefined)
    ) && arg.handles.is_empty();
    let args_slice: &[crate::protocol::SerializedValue] = if empty { &[] } else { std::slice::from_ref(&arg.value) };
    let result = self
      .page
      .inner()
      .call_utility_evaluate(fn_source, args_slice, &arg.handles, frame_id, is_function, true)
      .await?;
    match result {
      crate::js_handle::EvaluateResult::Value(v) => Ok(v),
      crate::js_handle::EvaluateResult::Handle(..) => Err(crate::error::FerriError::evaluation(
        "Frame::evaluate: backend returned handle but returnByValue=true was requested",
      )),
    }
  }

  /// Playwright: `frame.evaluateHandle(pageFunction, arg?): Promise<JSHandle>`
  /// (`packages/playwright-core/src/client/frame.ts`): [`Self::evaluate`]
  /// with the result kept in the page, for a
  /// [`crate::js_handle::JSHandle`] to point at.
  ///
  /// # Errors
  ///
  /// Returns a [`crate::error::FerriError`] on page-side exception or
  /// protocol failure.
  #[track_caller]
  pub fn evaluate_handle(&self, fn_source: impl AsRef<str>) -> Action<'static, PageCall, JSHandle> {
    self.evaluate_handle_action(fn_source.as_ref())
  }

  #[track_caller]
  fn evaluate_handle_action(&self, fn_source: &str) -> Action<'static, PageCall, JSHandle> {
    let frame = self.clone();
    let fn_source = fn_source.to_string();
    crate::evaluate::call(move |arg, ()| async move { frame.evaluate_handle_serialized(&fn_source, arg, None).await })
  }

  /// [`Self::evaluate_handle`] for callers holding an already serialized
  /// argument (the bindings).
  ///
  /// # Errors
  ///
  /// See [`Self::evaluate_handle`].
  pub async fn evaluate_handle_serialized(
    &self,
    fn_source: &str,
    arg: crate::protocol::SerializedArgument,
    is_function: Option<bool>,
  ) -> Result<crate::js_handle::JSHandle> {
    self
      .page
      .traced_as(
        "Frame",
        "evaluateHandle",
        serde_json::json!({ "expression": fn_source }),
        self.evaluate_handle_untraced(fn_source, arg, is_function),
      )
      .await
  }

  /// [`Self::evaluate_handle_serialized`] without a trace action of its own — the
  /// selector probes `$eval` / `$$eval` run are part of those calls.
  pub(crate) async fn evaluate_handle_untraced(
    &self,
    fn_source: &str,
    arg: crate::protocol::SerializedArgument,
    is_function: Option<bool>,
  ) -> Result<crate::js_handle::JSHandle> {
    self.page.expose_arg_functions(&arg.functions).await?;
    let frame_id = if self.is_main_frame() { None } else { Some(&*self.id) };
    let empty = matches!(
      arg.value,
      crate::protocol::SerializedValue::Special(crate::protocol::SpecialValue::Undefined)
    ) && arg.handles.is_empty();
    let args_slice: &[crate::protocol::SerializedValue] = if empty { &[] } else { std::slice::from_ref(&arg.value) };
    let result = self
      .page
      .inner()
      .call_utility_evaluate(fn_source, args_slice, &arg.handles, frame_id, is_function, false)
      .await?;
    match result {
      crate::js_handle::EvaluateResult::Handle(backing, is_node) => Ok(crate::js_handle::JSHandle::from_backing(
        self.page.clone(),
        backing,
        is_node,
      )),
      crate::js_handle::EvaluateResult::Value(_) => Err(crate::error::FerriError::evaluation(
        "Frame::evaluate_handle: backend returned value but returnByValue=false was requested",
      )),
    }
  }

  /// Playwright: `frame.waitForFunction(pageFunction, arg?, options?): Promise<JSHandle>`
  /// (`/tmp/playwright/packages/playwright-core/src/client/frame.ts:481`).
  ///
  /// Polls `pageFunction` (with `arg`) in this frame until it returns a
  /// truthy value, then returns that value as a
  /// [`crate::js_handle::JSHandle`]. `options.polling` is `'raf'`
  /// (default) — one poll per animation frame — or a number of
  /// milliseconds between polls. The page polls by itself, so a wait is
  /// one round trip and the function is not called again after its truthy
  /// answer. A navigation starts the poll over in the new document;
  /// page-side exceptions propagate immediately.
  ///
  /// # Errors
  ///
  /// [`crate::error::FerriError::timeout`] when the function never
  /// turns truthy before the deadline; page-side exceptions from the
  /// function itself are forwarded.
  ///
  /// The argument and the options chain as setters: `.arg(3)`,
  /// `.polling(100)`, `.timeout(5_000)`.
  #[track_caller]
  pub fn wait_for_function(
    &self,
    fn_source: impl AsRef<str>,
  ) -> Action<'static, PageCall<WaitForFunctionOptions>, JSHandle> {
    self.wait_for_function_action(fn_source.as_ref())
  }

  #[track_caller]
  fn wait_for_function_action(&self, fn_source: &str) -> Action<'static, PageCall<WaitForFunctionOptions>, JSHandle> {
    let frame = self.clone();
    let fn_source = fn_source.to_string();
    crate::evaluate::call(move |arg, options| async move {
      frame
        .wait_for_function_serialized(&fn_source, arg, None, Some(options))
        .await
    })
  }

  /// [`Self::wait_for_function`] for callers holding an already
  /// serialized argument and an explicit function-or-expression flag
  /// (the bindings).
  ///
  /// # Errors
  ///
  /// See [`Self::wait_for_function`].
  pub async fn wait_for_function_serialized(
    &self,
    fn_source: &str,
    arg: crate::protocol::SerializedArgument,
    is_function: Option<bool>,
    options: Option<crate::options::WaitForFunctionOptions>,
  ) -> Result<crate::js_handle::JSHandle> {
    let opts = options.unwrap_or_default();
    let (interval, pause) = match opts.polling.unwrap_or(crate::options::Polling::Raf) {
      crate::options::Polling::Raf => ("null".to_string(), std::time::Duration::from_millis(16)),
      crate::options::Polling::Interval(ms) => (ms.max(1).to_string(), std::time::Duration::from_millis(ms.max(1))),
    };
    let timeout = opts.timeout.unwrap_or_else(|| self.page.default_timeout());
    // The caller's source is part of the evaluated text, so it is compiled
    // once and a page whose policy forbids `eval` can still run it again.
    let source = crate::js_handle::normalize_evaluation_expression(fn_source, is_function);
    let source = match is_function {
      Some(true) => format!("({source}\n)"),
      Some(false) | None => format!("() => ({source}\n)"),
    };
    let is_function = is_function.map_or("null", |is| if is { "true" } else { "false" });
    let main = self.is_main_frame();
    let mut poll = PageWait::new(self, main);
    let id = poll.id;
    // Classic runs one command of a session at a time: a wait that stayed in
    // the page would hold back what it waits for.
    let one_at_a_time = self.page.inner().kind() == crate::backend::BackendKind::WebDriver;
    let again = if one_at_a_time {
      format!("'{POLL_AGAIN}'")
    } else {
      "null".to_string()
    };
    let poll_js = format!("arg => window.__fd.pollFunction({id}, {interval}, {is_function}, {again}, {source}, arg)");
    let waited = crate::operation_budget::scoped(timeout, || format!("waiting for function: {fn_source}"), async {
      let mut events = self.page.events().subscribe();
      loop {
        let frame = self.live(main);
        let attempt = self.page.traced_as(
          "Frame",
          "evaluateHandle",
          serde_json::json!({ "expression": fn_source }),
          frame.evaluate_handle_untraced(&poll_js, arg.clone(), Some(true)),
        );
        let settled = match frame.settled_in_its_document(main, &mut events, id, attempt).await {
          // A frame can go before the event that says so: the event tells.
          Err(crate::error::FerriError::TargetClosed { .. }) if !main && !self.page.is_closed() => None,
          settled => settled?,
        };
        if let Some(answer) = settled
          && !(one_at_a_time && is_poll_again(&answer))
        {
          return Ok(answer);
        }
        if let Ok(left) = tokio::time::timeout(pause, self.document_left(main, &mut events)).await {
          left?;
        }
      }
    })
    .await;
    match &waited {
      Err(crate::error::FerriError::Timeout { .. } | crate::error::FerriError::Aborted { .. }) => poll.stop().await,
      _ => poll.settled(),
    }
    waited
  }

  /// The answer of `call`, which waits in the page under `id`, or `None`
  /// when the document it was made in went away first.
  ///
  /// `WebKit` never answers a call whose document is gone, so a navigation
  /// seen while it runs has the page asked whether it still waits. The page
  /// answers in order: once it says no, an answer to the call has come or
  /// never will.
  pub(super) async fn settled_in_its_document<T>(
    &self,
    main: bool,
    events: &mut crate::events::EventSubscription<crate::events::PageEvent>,
    id: u64,
    call: impl std::future::Future<Output = Result<T>>,
  ) -> Result<Option<T>> {
    let mut call = std::pin::pin!(call);
    let settled = loop {
      tokio::select! {
        biased;
        settled = &mut call => break Some(settled),
        left = self.document_left(main, events) => left?,
      }
      let waiting = self
        .backend_eval_expr(&format!("!!window.__fd && window.__fd.isWaiting({id})"))
        .await;
      if !matches!(waiting, Ok(Some(serde_json::Value::Bool(true)))) {
        break call.as_mut().now_or_never();
      }
    };
    match settled {
      Some(Err(e)) if self.lost_its_document(&e) => Ok(None),
      settled => settled.transpose(),
    }
  }

  /// Whether an evaluation ended because its document did. What the
  /// function threw is its own error, whatever it says.
  fn lost_its_document(&self, error: &crate::error::FerriError) -> bool {
    use crate::backend::refusal::Refusal;
    match error {
      // The page may have moved to another process, and not be closed.
      crate::error::FerriError::Closed(_) => !self.page.is_closed(),
      crate::error::FerriError::Detached(_) => self.is_main_frame() || !self.is_detached(),
      error => Refusal::of(error).is_some_and(Refusal::is_gone),
    }
  }

  /// Playwright: `frame.$eval(selector, pageFunction, arg?): Promise<R>`
  /// (`/tmp/playwright/packages/playwright-core/src/client/frame.ts:242`).
  /// Resolves the first element matching `selector` through the selector
  /// engine, then calls `fn(element, arg)`. Throws when no element
  /// matches, matching Playwright's `evalOnSelector`.
  ///
  /// # Errors
  ///
  /// [`crate::error::FerriError::Evaluation`] when the selector matches
  /// nothing or the user function throws; selector-parse / backend error.
  #[track_caller]
  pub fn eval_on_selector<'a, T: serde::de::DeserializeOwned + 'a>(
    &self,
    selector: impl AsRef<str>,
    fn_source: impl AsRef<str>,
  ) -> Action<'a, PageCall, T> {
    let selector = selector.as_ref();
    let fn_source = fn_source.as_ref();
    let frame = self.clone();
    let (selector, fn_source) = (selector.to_string(), fn_source.to_string());
    crate::evaluate::call_for(move |arg, ()| async move {
      frame
        .eval_on_selector_serialized(&selector, &fn_source, arg, None)
        .await
    })
  }

  /// [`Self::eval_on_selector`] for callers holding an already serialized
  /// argument (the bindings).
  ///
  /// # Errors
  ///
  /// See [`Self::eval_on_selector`].
  pub async fn eval_on_selector_serialized(
    &self,
    selector: &str,
    fn_source: &str,
    arg: crate::protocol::SerializedArgument,
    is_function: Option<bool>,
  ) -> Result<crate::protocol::SerializedValue> {
    let parsed = crate::selectors::parse(selector)?;
    let parts_json = crate::selectors::build_parts_json(&parsed);
    self.page.inner().ensure_engine_injected().await?;
    let sel_str = serde_json::to_string(selector)
      .map_err(|e| crate::error::FerriError::Backend(format!("$eval selector escape: {e}")))?;
    let probe = format!(
      "() => {{ const r = window.__fd.selOne({parts_json}); \
        if (!r) throw new Error('failed to find element matching selector ' + {sel_str}); \
        return r; }}"
    );
    let match_handle = self
      .evaluate_handle_untraced(&probe, crate::protocol::SerializedArgument::default(), Some(true))
      .await
      .map_err(|error| crate::selectors::thrown_over(selector, error))?;
    let result = match_handle.evaluate_serialized(fn_source, arg, is_function).await;
    let _ = match_handle.dispose().await;
    result
  }

  /// Playwright: `frame.$$eval(selector, pageFunction, arg?): Promise<R>`
  /// (`/tmp/playwright/packages/playwright-core/src/client/frame.ts:248`).
  /// Resolves every element matching `selector` as an array, then calls
  /// `fn(elements, arg)`. Unlike `$eval`, an empty match is not an error
  /// -- the function receives an empty array.
  ///
  /// # Errors
  ///
  /// Returns an error only when the user function throws, or on selector
  /// parse / protocol failure.
  #[track_caller]
  pub fn eval_on_selector_all<'a, T: serde::de::DeserializeOwned + 'a>(
    &self,
    selector: impl AsRef<str>,
    fn_source: impl AsRef<str>,
  ) -> Action<'a, PageCall, T> {
    let selector = selector.as_ref();
    let fn_source = fn_source.as_ref();
    let frame = self.clone();
    let (selector, fn_source) = (selector.to_string(), fn_source.to_string());
    crate::evaluate::call_for(move |arg, ()| async move {
      frame
        .eval_on_selector_all_serialized(&selector, &fn_source, arg, None)
        .await
    })
  }

  /// [`Self::eval_on_selector_all`] for callers holding an already
  /// serialized argument (the bindings).
  ///
  /// # Errors
  ///
  /// See [`Self::eval_on_selector_all`].
  pub async fn eval_on_selector_all_serialized(
    &self,
    selector: &str,
    fn_source: &str,
    arg: crate::protocol::SerializedArgument,
    is_function: Option<bool>,
  ) -> Result<crate::protocol::SerializedValue> {
    let parsed = crate::selectors::parse(selector)?;
    let parts_json = crate::selectors::build_parts_json(&parsed);
    self.page.inner().ensure_engine_injected().await?;
    let probe = format!("() => window.__fd.selAll({parts_json})");
    let array_handle = self
      .evaluate_handle_untraced(&probe, crate::protocol::SerializedArgument::default(), Some(true))
      .await
      .map_err(|error| crate::selectors::thrown_over(selector, error))?;
    let result = array_handle.evaluate_serialized(fn_source, arg, is_function).await;
    let _ = array_handle.dispose().await;
    result
  }

  /// Backend-level expression evaluation used by the frame's internal
  /// plumbing — dispatches to the right backend method (`evaluate` vs
  /// `evaluate_in_frame`) depending on whether this is the main frame.
  /// Not part of the public Playwright API; public callers use
  /// [`Self::evaluate`] with a function literal.
  pub(super) async fn backend_eval_expr(&self, expression: &str) -> Result<Option<serde_json::Value>> {
    if self.is_main_frame() {
      self.page.inner().evaluate(expression).await
    } else {
      self.page.inner().evaluate_in_frame(expression, &self.id).await
    }
  }

  /// Playwright's `frame.addScriptTag(options?: { content?, path?, type?,
  /// url? }): Promise<ElementHandle>`. Adds a `<script>` to this frame's
  /// `<head>` and returns it once the script has loaded or run.
  ///
  /// # Errors
  ///
  /// Returns an error if none of `url`, `path` and `content` is given,
  /// `path` cannot be read, or the script fails to load.
  ///
  /// Options chain as setters: `.content(..)`, `.url(..)`, `.path(..)`.
  #[track_caller]
  pub fn add_script_tag(
    &self,
  ) -> crate::action::Action<'static, crate::options::AddScriptTagOptions, crate::element_handle::ElementHandle> {
    let frame = self.clone();
    crate::action::Action::new(move |opts| Box::pin(async move { frame.add_script_tag_impl(opts).await }))
  }

  async fn add_script_tag_impl(
    &self,
    options: crate::options::AddScriptTagOptions,
  ) -> Result<crate::element_handle::ElementHandle> {
    self
      .page
      .traced_as(
        "Frame",
        "addScriptTag",
        serde_json::json!({ "url": options.url }),
        self.add_script_tag_untraced(options),
      )
      .await
  }

  async fn add_script_tag_untraced(
    &self,
    options: crate::options::AddScriptTagOptions,
  ) -> Result<crate::element_handle::ElementHandle> {
    const ADD_URL: &str = "async params => {        const script = document.createElement('script');        script.src = params.url;        if (params.type) script.type = params.type;        const loaded = new Promise((resolve, reject) => {          script.onload = resolve;          script.onerror = e => reject(typeof e === 'string' ? new Error(e) : new Error(`Failed to load script at ${script.src}`));        });        document.head.appendChild(script);        await loaded;        return script;      }";
    const ADD_CONTENT: &str = "params => {        const script = document.createElement('script');        script.type = params.type || 'text/javascript';        script.text = params.content;        let error = null;        script.onerror = e => error = e;        document.head.appendChild(script);        if (error) throw error;        return script;      }";
    let script_type = options.script_type.unwrap_or_default();
    let (source, params) = if let Some(url) = options.url {
      (ADD_URL, serde_json::json!({ "url": url, "type": script_type }))
    } else {
      let content = match (options.path, options.content) {
        (Some(path), _) => {
          let content = tokio::fs::read_to_string(&path).await?;
          format!(
            "{content}\n//# sourceURL={}",
            path.display().to_string().replace('\n', "")
          )
        },
        (None, Some(content)) => content,
        (None, None) => return Err(missing_tag_source()),
      };
      (
        ADD_CONTENT,
        serde_json::json!({ "content": content, "type": script_type }),
      )
    };
    self.add_tag(source, &params).await
  }

  /// Playwright: `frame.addStyleTag(options?: { content?, path?, url? }):
  /// Promise<ElementHandle>`. Adds a `<link rel="stylesheet">` for `url`,
  /// or a `<style>` otherwise, to this frame's `<head>` and returns it
  /// once the stylesheet has loaded.
  ///
  /// # Errors
  ///
  /// Returns an error if none of `url`, `path` and `content` is given,
  /// `path` cannot be read, or the stylesheet fails to load.
  ///
  /// Options chain as setters: `.content(..)`, `.url(..)`, `.path(..)`.
  #[track_caller]
  pub fn add_style_tag(
    &self,
  ) -> crate::action::Action<'static, crate::options::AddStyleTagOptions, crate::element_handle::ElementHandle> {
    let frame = self.clone();
    crate::action::Action::new(move |opts| Box::pin(async move { frame.add_style_tag_impl(opts).await }))
  }

  async fn add_style_tag_impl(
    &self,
    options: crate::options::AddStyleTagOptions,
  ) -> Result<crate::element_handle::ElementHandle> {
    self
      .page
      .traced_as(
        "Frame",
        "addStyleTag",
        serde_json::json!({ "url": options.url }),
        self.add_style_tag_untraced(options),
      )
      .await
  }

  async fn add_style_tag_untraced(
    &self,
    options: crate::options::AddStyleTagOptions,
  ) -> Result<crate::element_handle::ElementHandle> {
    const ADD_URL: &str = "async params => {        const link = document.createElement('link');        link.rel = 'stylesheet';        link.href = params.url;        const loaded = new Promise((resolve, reject) => {          link.onload = resolve;          link.onerror = () => reject(new Error(`Failed to load stylesheet at ${link.href}`));        });        document.head.appendChild(link);        await loaded;        return link;      }";
    const ADD_CONTENT: &str = "async params => {        const style = document.createElement('style');        style.type = 'text/css';        style.appendChild(document.createTextNode(params.content));        const loaded = new Promise((resolve, reject) => {          style.onload = resolve;          style.onerror = () => reject(new Error('Failed to load the stylesheet'));        });        document.head.appendChild(style);        await loaded;        return style;      }";
    let (source, params) = if let Some(url) = options.url {
      (ADD_URL, serde_json::json!({ "url": url }))
    } else {
      let content = match (options.path, options.content) {
        (Some(path), _) => {
          let content = tokio::fs::read_to_string(&path).await?;
          format!(
            "{content}/*# sourceURL={}*/",
            path.display().to_string().replace('\n', "")
          )
        },
        (None, Some(content)) => content,
        (None, None) => return Err(missing_tag_source()),
      };
      (ADD_CONTENT, serde_json::json!({ "content": content }))
    };
    self.add_tag(source, &params).await
  }

  /// Run `source`, which adds an element and returns it, and hand that
  /// element back.
  async fn add_tag(&self, source: &str, params: &serde_json::Value) -> Result<crate::element_handle::ElementHandle> {
    let handle = self
      .evaluate_handle_untraced(source, crate::protocol::argument_from_serde(params)?, Some(true))
      .await?;
    handle
      .as_element()
      .ok_or_else(|| crate::error::FerriError::evaluation("the added tag did not come back as an element"))
  }
}

/// What the page answers when a function called once was not truthy yet.
const POLL_AGAIN: &str = "ferridriver:poll-again";

fn is_poll_again(answer: &crate::js_handle::JSHandle) -> bool {
  matches!(answer.value(), Some(crate::protocol::SerializedValue::Str(text)) if text == POLL_AGAIN)
}

/// Names a wait to the page it runs in.
pub(super) fn next_wait_id() -> u64 {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
  NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A `pollFunction` running in a frame. It is told to stop when the wait it
/// belongs to is given up, also by dropping it, so that the caller's function
/// is not called any more.
struct PageWait {
  frame: Frame,
  main: bool,
  id: u64,
  running: bool,
}

impl PageWait {
  /// How long a page that does not answer holds back the error of the wait.
  /// The order to stop is on the wire by then, ahead of whatever comes next.
  const STOP_GRACE: std::time::Duration = std::time::Duration::from_millis(100);

  fn new(frame: &Frame, main: bool) -> Self {
    Self {
      frame: frame.clone(),
      main,
      id: next_wait_id(),
      running: true,
    }
  }

  fn settled(&mut self) {
    self.running = false;
  }

  async fn stop(&mut self) {
    let _ = tokio::time::timeout(Self::STOP_GRACE, stop_waiting(self.frame.live(self.main), self.id)).await;
    self.settled();
  }
}

impl Drop for PageWait {
  fn drop(&mut self) {
    if self.running
      && let Ok(runtime) = tokio::runtime::Handle::try_current()
    {
      runtime.spawn(stop_waiting(self.frame.live(self.main), self.id));
    }
  }
}

async fn stop_waiting(frame: Frame, id: u64) {
  let stop = format!("window.__fd && window.__fd.stopWaiting({id})");
  let _ = frame.backend_eval_expr(&stop).await;
}

fn missing_tag_source() -> crate::error::FerriError {
  crate::error::FerriError::invalid_argument(
    "options",
    "Provide an object with a `url`, `path` or `content` property",
  )
}
