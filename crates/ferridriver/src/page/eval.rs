//! Page locators, handle materialisation (`$` / `$$`), and JavaScript evaluation.

use std::sync::Arc;

use crate::action::Action;
use crate::error::Result;
use crate::evaluate::PageCall;
use crate::locator::Locator;
use crate::options::{RoleOptions, TextOptions};

use super::Page;

impl Page {
  // ── Locators (delegate to mainFrame — Playwright parity) ───────────
  //
  // `Page` is a facade over `mainFrame` for ergonomics. Mirrors
  // `/tmp/playwright/packages/playwright-core/src/client/page.ts:307+`,
  // where every locator-construction and action method does
  // `this._mainFrame.<method>(...)`. The Frame is the unit of execution
  // context; Page never constructs Locators directly.

  #[must_use]
  pub fn locator(&self, selector: &str) -> Locator {
    self.main_frame().locator(selector)
  }

  /// [`Self::locator`] with Playwright's `LocatorOptions` filter bag.
  #[must_use]
  pub fn locator_with(&self, selector: &str, options: &crate::options::FilterOptions) -> Locator {
    self.main_frame().locator_with(selector, options)
  }

  /// Internal accessor for the locator-handler registry. Consumed by the
  /// actionability checkpoint and by the public add/remove methods below.
  pub(crate) fn locator_handlers(&self) -> &crate::locator_handler::LocatorHandlerRegistry {
    &self.shared.locator_handlers
  }

  /// Register a handler that runs when `locator` becomes visible during an
  /// actionability wait. Mirrors Playwright
  /// `page.addLocatorHandler(locator, handler, options?: { times?, noWaitAfter? })`
  /// (`/tmp/playwright/packages/playwright-core/src/client/page.ts:397`).
  ///
  /// The handler must belong to the main frame of this page. `times: Some(0)`
  /// registers nothing. When `times` runs out the handler auto-removes.
  ///
  /// # Errors
  ///
  /// Returns [`crate::error::FerriError`] if `locator` is not bound to this
  /// page's main frame.
  pub fn add_locator_handler(
    &self,
    locator: &Locator,
    handler: crate::locator_handler::LocatorHandlerFn,
    times: Option<u32>,
    no_wait_after: bool,
  ) -> Result<()> {
    if !locator.frame.is_main_frame() {
      return Err(crate::error::FerriError::protocol(
        "addLocatorHandler",
        "Locator must belong to the main frame of this page",
      ));
    }
    self
      .shared
      .locator_handlers
      .register(locator.query_selector()?.into_owned(), handler, times, no_wait_after);
    Ok(())
  }

  /// Remove all handlers registered for `locator`. Mirrors Playwright
  /// `page.removeLocatorHandler(locator)`
  /// (`/tmp/playwright/packages/playwright-core/src/client/page.ts:423`).
  pub fn remove_locator_handler(&self, locator: &Locator) {
    // A selector that does not parse was never registered.
    if let Ok(selector) = locator.query_selector() {
      self.shared.locator_handlers.remove_by_selector(&selector);
    }
  }

  #[must_use]
  pub fn get_by_role(
    &self,
    role: impl Into<crate::options::Role>,
  ) -> crate::locator_builder::LocatorBuilder<RoleOptions> {
    self.main_frame().get_by_role(role)
  }

  #[must_use]
  pub fn get_by_text(
    &self,
    text: impl Into<crate::options::StringOrRegex>,
  ) -> crate::locator_builder::LocatorBuilder<TextOptions> {
    self.main_frame().get_by_text(text)
  }

  #[must_use]
  pub fn get_by_label(
    &self,
    text: impl Into<crate::options::StringOrRegex>,
  ) -> crate::locator_builder::LocatorBuilder<TextOptions> {
    self.main_frame().get_by_label(text)
  }

  #[must_use]
  pub fn get_by_placeholder(
    &self,
    text: impl Into<crate::options::StringOrRegex>,
  ) -> crate::locator_builder::LocatorBuilder<TextOptions> {
    self.main_frame().get_by_placeholder(text)
  }

  #[must_use]
  pub fn get_by_alt_text(
    &self,
    text: impl Into<crate::options::StringOrRegex>,
  ) -> crate::locator_builder::LocatorBuilder<TextOptions> {
    self.main_frame().get_by_alt_text(text)
  }

  #[must_use]
  pub fn get_by_title(
    &self,
    text: impl Into<crate::options::StringOrRegex>,
  ) -> crate::locator_builder::LocatorBuilder<TextOptions> {
    self.main_frame().get_by_title(text)
  }

  #[must_use]
  pub fn get_by_test_id(&self, test_id: impl Into<crate::options::StringOrRegex>) -> Locator {
    self.main_frame().get_by_test_id(test_id)
  }

  /// Playwright: `page.frameLocator(selector?: string): FrameLocator`,
  /// [`crate::frame::Frame::frame_locator`] on the main frame.
  #[must_use]
  pub fn frame_locator<'a>(&self, selector: impl Into<Option<&'a str>>) -> crate::locator::FrameLocator {
    self.main_frame().frame_locator(selector)
  }

  /// Playwright: `page.getByRef(ref: string): Locator` — the element an
  /// AI-mode aria snapshot labelled `[ref=<ref>]`.
  #[must_use]
  pub fn get_by_ref(&self, aria_ref: &str) -> Locator {
    self.locator(&format!("aria-ref={aria_ref}"))
  }

  // ── Handle materialisation (Playwright `page.$` / `page.$$`) ─────

  /// Resolve the selector once and return a lifecycle
  /// [`crate::element_handle::ElementHandle`] — or `None` when the
  /// selector matches no element. Playwright: `page.$(selector,
  /// options?: { strict?: boolean })`
  /// (`packages/playwright-core/src/client/page.ts`); without `strict`
  /// the context's `strictSelectors` decides.
  ///
  /// Unlike [`Self::locator`] (lazy, re-resolves on every action), the
  /// returned handle is pinned to the element resolved at call time.
  /// Subsequent DOM mutations that remove the element won't invalidate
  /// the handle itself — actions against a detached element surface a
  /// backend-specific error — but the handle's lifecycle is decoupled
  /// from the page's frame cache. Callers release it via
  /// [`crate::element_handle::ElementHandle::dispose`] or let it
  /// drop when the page closes.
  ///
  /// # Errors
  ///
  /// Returns an error if the selector does not parse, matches more than
  /// one element under strict mode, or the query fails. A selector that
  /// does not match any element returns `Ok(None)`.
  pub async fn query_selector(
    &self,
    selector: &str,
    strict: Option<bool>,
  ) -> Result<Option<crate::element_handle::ElementHandle>> {
    self
      .traced(
        "$",
        serde_json::json!({ "selector": selector }),
        self.main_frame().query_selector_untraced(selector, strict),
      )
      .await
  }

  /// Playwright: `page.querySelectorAll(selector): Promise<ElementHandle[]>`.
  /// Returns one [`crate::element_handle::ElementHandle`] per match in
  /// document order. Each element is pinned individually — disposing
  /// one does not affect the others.
  ///
  /// Implementation uses the selector engine's `query_all` which
  /// tags every match with `data-fd-sel='<i>'`; we then evaluate a
  /// lookup by tag for each index and wrap the result. Tags are
  /// cleaned up on completion.
  ///
  /// # Errors
  ///
  /// Returns an error on selector parse failure, protocol error, or
  /// if a match cannot be resolved (e.g. the DOM changed mid-iteration).
  pub async fn query_selector_all(&self, selector: &str) -> Result<Vec<crate::element_handle::ElementHandle>> {
    let matches = crate::selectors::query_all(&self.shared.inner, selector, None).await?;
    let count = matches.len();
    let mut handles = Vec::with_capacity(count);
    for i in 0..count {
      let tagged = format!("window.__fd.selOne([{{\"engine\":\"css\",\"body\":\"[data-fd-sel='{i}']\"}}])");
      match self.shared.inner.evaluate_to_element(&tagged, None).await {
        Ok(element) => {
          handles.push(crate::element_handle::ElementHandle::from_any_element(self.clone(), element).await?);
        },
        Err(err) => {
          crate::selectors::cleanup_tags(&self.shared.inner).await;
          return Err(err);
        },
      }
    }
    crate::selectors::cleanup_tags(&self.shared.inner).await;
    Ok(handles)
  }

  /// Playwright: `page.$eval(selector, pageFunction, arg?): Promise<R>`
  /// (`/tmp/playwright/packages/playwright-core/src/client/page.ts:342`).
  /// Delegates to the main frame, same as Playwright's `this._mainFrame.$eval(...)`.
  ///
  /// # Errors
  ///
  /// See [`crate::frame::Frame::eval_on_selector`].
  #[track_caller]
  pub fn eval_on_selector<'a, T: serde::de::DeserializeOwned + 'a>(
    &self,
    selector: &str,
    fn_source: &str,
  ) -> Action<'a, PageCall, T> {
    let page = self.clone();
    let (selector, fn_source) = (selector.to_string(), fn_source.to_string());
    crate::evaluate::call_for(move |arg, ()| async move {
      page.eval_on_selector_serialized(&selector, &fn_source, arg, None).await
    })
  }

  /// [`Self::eval_on_selector`] for callers holding an already
  /// serialized argument (the bindings).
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
    self
      .traced(
        "$eval",
        serde_json::json!({ "selector": selector, "expression": fn_source }),
        self
          .main_frame()
          .eval_on_selector_serialized(selector, fn_source, arg, is_function),
      )
      .await
  }

  /// Playwright: `page.$$eval(selector, pageFunction, arg?): Promise<R>`
  /// (`/tmp/playwright/packages/playwright-core/src/client/page.ts:347`).
  /// Delegates to the main frame, same as Playwright's `this._mainFrame.$$eval(...)`.
  ///
  /// # Errors
  ///
  /// See [`crate::frame::Frame::eval_on_selector_all`].
  #[track_caller]
  pub fn eval_on_selector_all<'a, T: serde::de::DeserializeOwned + 'a>(
    &self,
    selector: &str,
    fn_source: &str,
  ) -> Action<'a, PageCall, T> {
    let page = self.clone();
    let (selector, fn_source) = (selector.to_string(), fn_source.to_string());
    crate::evaluate::call_for(move |arg, ()| async move {
      page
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
    self
      .traced(
        "$$eval",
        serde_json::json!({ "selector": selector, "expression": fn_source }),
        self
          .main_frame()
          .eval_on_selector_all_serialized(selector, fn_source, arg, is_function),
      )
      .await
  }

  /// Register the callbacks behind the functions in an `evaluate`
  /// argument. Playwright erases them when the main frame commits a new
  /// document; here the next registration removes those a navigation
  /// retired.
  pub(crate) async fn expose_arg_functions(&self, functions: &[crate::protocol::ArgFunction]) -> Result<()> {
    if functions.is_empty() {
      return Ok(());
    }
    let retired = match self.shared.inner.observed().lock() {
      Ok(mut observed) => observed.track_evaluate_callbacks(functions.iter().map(|f| f.name.clone())),
      Err(poisoned) => poisoned
        .into_inner()
        .track_evaluate_callbacks(functions.iter().map(|f| f.name.clone())),
    };
    for name in retired {
      self.shared.inner.remove_callback(&name).await;
    }
    for function in functions {
      self
        .shared
        .inner
        .expose_callback(&function.name, Arc::clone(&function.binding))
        .await?;
    }
    Ok(())
  }

  // ── evaluate (Playwright parity) ─────────────────────────────────────

  /// Playwright: `page.evaluate(pageFunction, arg?): Promise<R>`
  /// (`packages/playwright-core/src/client/page.ts`), in the main frame.
  /// See [`crate::evaluate`].
  ///
  /// ```ignore
  /// let title: String = page.evaluate("() => document.title").await?;
  /// let hit: bool = page.evaluate("sel => !!document.querySelector(sel)").arg("#app").await?;
  /// ```
  ///
  /// # Errors
  ///
  /// See [`crate::frame::Frame::evaluate`].
  #[track_caller]
  pub fn evaluate<'a, T: serde::de::DeserializeOwned + 'a>(&self, fn_source: &str) -> Action<'a, PageCall, T> {
    let page = self.clone();
    let fn_source = fn_source.to_string();
    crate::evaluate::call_for(move |arg, ()| async move { page.evaluate_serialized(&fn_source, arg, None).await })
  }

  /// [`Self::evaluate`] for callers holding an already serialized argument
  /// and an explicit function-or-expression flag (the bindings).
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
      .traced(
        "evaluate",
        serde_json::json!({ "expression": fn_source }),
        self.main_frame().evaluate_serialized(fn_source, arg, is_function),
      )
      .await
  }

  /// Audit the page for accessibility problems with axe-core.
  ///
  /// Covers what Lighthouse's whole accessibility category covers,
  /// because that category is 67 wrappers around this same engine.
  ///
  /// axe-core is fetched by `ferridriver install axe` rather than
  /// bundled, so the first call on a machine without it fails with a
  /// [`crate::error::FerriError::Unsupported`] saying so.
  ///
  /// # Errors
  ///
  /// [`crate::error::FerriError::Unsupported`] when axe-core is not
  /// installed, and [`crate::error::FerriError::Backend`] when the page
  /// could not run it.
  ///
  /// Options chain as setters: `.include(["main"])`, `.tags(["wcag2a"])`.
  #[track_caller]
  pub fn check_accessibility(
    &self,
  ) -> crate::action::Action<'_, crate::accessibility::AccessibilityOptions, crate::accessibility::AccessibilityReport>
  {
    crate::action::Action::new(move |opts| Box::pin(async move { self.check_accessibility_impl(opts).await }))
  }

  async fn check_accessibility_impl(
    &self,
    options: crate::accessibility::AccessibilityOptions,
  ) -> Result<crate::accessibility::AccessibilityReport> {
    // Prefer an isolated utility world when the backend exposes one (CDP):
    // bypasses strict page CSP (`unsafe-eval`) and avoids polluting main-world
    // `window.axe`, while still reusing an already-injected `window.axe` in
    // that world.
    if let Some(result) = crate::accessibility::run_in_utility_world(&self.shared.inner, options.clone()).await {
      let mut report = result?;
      report.apply_options(&options);
      return Ok(report);
    }

    let has_axe = self
      .evaluate_serialized(
        crate::accessibility::HAS_AXE_SCRIPT,
        crate::protocol::SerializedArgument::default(),
        Some(true),
      )
      .await
      .ok()
      .and_then(|v| v.as_bool())
      .unwrap_or(false);

    let audit_options = crate::accessibility::AuditOptions::from(options.clone());
    let value = if has_axe {
      self
        .evaluate_serialized(
          &crate::accessibility::run_existing_axe_source(),
          crate::protocol::serializers::argument_from_serde(&audit_options)?,
          Some(true),
        )
        .await?
    } else {
      let source = crate::accessibility::load_axe_source_cached().await?;
      let argument = crate::accessibility::AuditArgument {
        source: &source,
        options: audit_options,
      };
      self
        .evaluate_serialized(
          &crate::accessibility::inject_and_run_source(),
          crate::protocol::serializers::argument_from_serde(&argument)?,
          Some(true),
        )
        .await?
    };

    // The page hands back a JSON string, not a structure: axe's own
    // result is large enough that letting each backend re-serialise it
    // through its remote-value format is both slow and lossy.
    let payload = value
      .as_str()
      .ok_or_else(|| crate::error::FerriError::backend("axe-core returned a non-string result"))?;
    crate::accessibility::parse_report_with_options(payload, &options)
  }

  /// The tools this page offers about itself.
  ///
  /// A page answers a `devtoolstooldiscovery` event with groups of
  /// named callables, each with a JSON schema for its input, so an
  /// agent can use the site's own vocabulary instead of its DOM. Empty
  /// where the page exposes none, which is most pages.
  ///
  /// Works on every backend: it is a DOM event, not a protocol.
  ///
  /// # Errors
  ///
  /// Returns [`crate::error::FerriError::Backend`] where the page
  /// answered with something other than the shape the event asks for.
  pub async fn developer_tools(&self) -> Result<Vec<crate::page_tools::PageToolGroup>> {
    let value = self
      .evaluate_serialized(
        crate::page_tools::discover_source(),
        crate::protocol::SerializedArgument::default(),
        Some(true),
      )
      .await?;
    // A JSON string rather than a structure, for the reason the
    // accessibility audit does the same: each backend re-serialises a
    // returned object through its own remote-value format.
    let payload = value
      .as_str()
      .ok_or_else(|| crate::error::FerriError::backend("tool discovery returned a non-string result"))?;
    crate::page_tools::parse_groups(payload)
  }

  /// Call one of the tools [`Page::developer_tools`] found.
  ///
  /// `params` has to satisfy that tool's own `inputSchema`; the page
  /// decides what it means. What comes back is whatever the tool
  /// returned, with the values JSON cannot carry replaced: an element
  /// by a `stashedId` naming its slot in `window.__dtmcp.stashedElements`,
  /// a cycle by `<Circular reference>`, a function by `<Function object>`.
  ///
  /// Passing an element IN is not wired: upstream substitutes elements
  /// for snapshot uids in the parameters, and this has no equivalent
  /// bridge from a `ref=eN` to a page-side element yet.
  ///
  /// # Errors
  ///
  /// Returns [`crate::error::FerriError::Backend`] where the page
  /// exposes no tools, the named tool does not exist, or the tool threw,
  /// and [`crate::error::FerriError::ActionDenied`] or
  /// [`crate::error::FerriError::ApprovalRequired`] where the context's
  /// action gate does not allow the call.
  pub async fn execute_developer_tool(
    &self,
    name: &str,
    params: Option<serde_json::Value>,
  ) -> Result<serde_json::Value> {
    if let Some(gate) = self.action_gate().await {
      // Asked of the page now: the gate is told what the tool says of itself,
      // and one that cannot be found is not called.
      let groups = self.developer_tools().await?;
      let tool = groups
        .iter()
        .flat_map(|group| &group.tools)
        .find(|tool| tool.name == name)
        .ok_or_else(|| {
          crate::error::FerriError::backend(format!("the page offers no developer tool named \"{name}\""))
        })?;
      let url = self.url();
      let no_input = serde_json::json!({});
      let call = crate::action_gate::ToolCall {
        name,
        origin: crate::action_gate::origin_from_url(&url),
        url,
        consequential: tool
          .annotations
          .as_ref()
          .and_then(|hints| hints.get("consequential"))
          .and_then(serde_json::Value::as_bool),
        input_hash: crate::action_gate::canonical_input_hash(params.as_ref().unwrap_or(&no_input)),
      };
      crate::action_gate::allow_tool_call(gate.as_ref(), call).await?;
    }
    let call = serde_json::json!({ "name": name, "params": params });
    let value = self
      .evaluate_serialized(
        crate::page_tools::execute_source(),
        crate::protocol::serializers::argument_from_serde(&call)?,
        Some(true),
      )
      .await?;
    let payload = value
      .as_str()
      .ok_or_else(|| crate::error::FerriError::backend("tool execution returned a non-string result"))?;
    crate::page_tools::parse_result(payload)
  }

  /// Playwright: `page.evaluateHandle(pageFunction, arg?): Promise<JSHandle>`.
  /// Delegates to the main frame.
  ///
  /// # Errors
  ///
  /// See [`crate::frame::Frame::evaluate_handle`].
  #[track_caller]
  pub fn evaluate_handle(&self, fn_source: &str) -> Action<'static, PageCall, crate::js_handle::JSHandle> {
    let page = self.clone();
    let fn_source = fn_source.to_string();
    crate::evaluate::call(move |arg, ()| async move { page.evaluate_handle_serialized(&fn_source, arg, None).await })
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
      .traced(
        "evaluateHandle",
        serde_json::json!({ "expression": fn_source }),
        self
          .main_frame()
          .evaluate_handle_serialized(fn_source, arg, is_function),
      )
      .await
  }
}
