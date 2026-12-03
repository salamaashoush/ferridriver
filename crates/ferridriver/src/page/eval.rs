//! Page locators, handle materialisation (`$` / `$$`), and JavaScript evaluation.

use super::same_document_url;
use std::sync::Arc;

use crate::error::Result;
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
  pub fn locator(self: &Arc<Self>, selector: &str) -> Locator {
    self.main_frame().locator(selector)
  }

  /// [`Self::locator`] with Playwright's `LocatorOptions` filter bag.
  #[must_use]
  pub fn locator_with(self: &Arc<Self>, selector: &str, options: &crate::options::FilterOptions) -> Locator {
    self.main_frame().locator_with(selector, options)
  }

  /// Internal accessor for the locator-handler registry. Consumed by the
  /// actionability checkpoint and by the public add/remove methods below.
  pub(crate) fn locator_handlers(&self) -> &crate::locator_handler::LocatorHandlerRegistry {
    &self.locator_handlers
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
    self: &Arc<Self>,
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
      .locator_handlers
      .register(locator.selector().to_string(), handler, times, no_wait_after);
    Ok(())
  }

  /// Remove all handlers registered for `locator`. Mirrors Playwright
  /// `page.removeLocatorHandler(locator)`
  /// (`/tmp/playwright/packages/playwright-core/src/client/page.ts:423`).
  pub fn remove_locator_handler(self: &Arc<Self>, locator: &Locator) {
    self.locator_handlers.remove_by_selector(locator.selector());
  }

  #[must_use]
  pub fn get_by_role(
    self: &Arc<Self>,
    role: impl Into<crate::options::Role>,
  ) -> crate::locator_builder::LocatorBuilder<RoleOptions> {
    self.main_frame().get_by_role(role)
  }

  #[must_use]
  pub fn get_by_text(
    self: &Arc<Self>,
    text: impl Into<crate::options::StringOrRegex>,
  ) -> crate::locator_builder::LocatorBuilder<TextOptions> {
    self.main_frame().get_by_text(text)
  }

  #[must_use]
  pub fn get_by_label(
    self: &Arc<Self>,
    text: impl Into<crate::options::StringOrRegex>,
  ) -> crate::locator_builder::LocatorBuilder<TextOptions> {
    self.main_frame().get_by_label(text)
  }

  #[must_use]
  pub fn get_by_placeholder(
    self: &Arc<Self>,
    text: impl Into<crate::options::StringOrRegex>,
  ) -> crate::locator_builder::LocatorBuilder<TextOptions> {
    self.main_frame().get_by_placeholder(text)
  }

  #[must_use]
  pub fn get_by_alt_text(
    self: &Arc<Self>,
    text: impl Into<crate::options::StringOrRegex>,
  ) -> crate::locator_builder::LocatorBuilder<TextOptions> {
    self.main_frame().get_by_alt_text(text)
  }

  #[must_use]
  pub fn get_by_title(
    self: &Arc<Self>,
    text: impl Into<crate::options::StringOrRegex>,
  ) -> crate::locator_builder::LocatorBuilder<TextOptions> {
    self.main_frame().get_by_title(text)
  }

  #[must_use]
  pub fn get_by_test_id(self: &Arc<Self>, test_id: impl Into<crate::options::StringOrRegex>) -> Locator {
    self.main_frame().get_by_test_id(test_id)
  }

  /// Playwright: `page.frameLocator(selector?: string): FrameLocator`,
  /// [`crate::frame::Frame::frame_locator`] on the main frame.
  #[must_use]
  pub fn frame_locator<'a>(self: &Arc<Self>, selector: impl Into<Option<&'a str>>) -> crate::locator::FrameLocator {
    self.main_frame().frame_locator(selector)
  }

  /// Playwright: `page.getByRef(ref: string): Locator` — the element an
  /// AI-mode aria snapshot labelled `[ref=<ref>]`.
  #[must_use]
  pub fn get_by_ref(self: &Arc<Self>, aria_ref: &str) -> Locator {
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
    self: &Arc<Self>,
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
  pub async fn query_selector_all(
    self: &Arc<Self>,
    selector: &str,
  ) -> Result<Vec<crate::element_handle::ElementHandle>> {
    let matches = crate::selectors::query_all(&self.inner, selector, None).await?;
    let count = matches.len();
    let mut handles = Vec::with_capacity(count);
    for i in 0..count {
      let tagged = format!("window.__fd.selOne([{{\"engine\":\"css\",\"body\":\"[data-fd-sel='{i}']\"}}])");
      match self.inner.evaluate_to_element(&tagged, None).await {
        Ok(element) => {
          handles.push(crate::element_handle::ElementHandle::from_any_element(Arc::clone(self), element).await?);
        },
        Err(err) => {
          crate::selectors::cleanup_tags(&self.inner).await;
          return Err(err);
        },
      }
    }
    crate::selectors::cleanup_tags(&self.inner).await;
    Ok(handles)
  }

  /// Playwright: `page.$eval(selector, pageFunction, arg?): Promise<R>`
  /// (`/tmp/playwright/packages/playwright-core/src/client/page.ts:342`).
  /// Delegates to the main frame, same as Playwright's `this._mainFrame.$eval(...)`.
  ///
  /// # Errors
  ///
  /// See [`crate::frame::Frame::eval_on_selector`].
  pub async fn eval_on_selector(
    self: &Arc<Self>,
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
          .eval_on_selector(selector, fn_source, arg, is_function),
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
  pub async fn eval_on_selector_all(
    self: &Arc<Self>,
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
          .eval_on_selector_all(selector, fn_source, arg, is_function),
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
    let retired = match self.inner.observed().lock() {
      Ok(mut observed) => observed.track_evaluate_callbacks(functions.iter().map(|f| f.name.clone())),
      Err(poisoned) => poisoned
        .into_inner()
        .track_evaluate_callbacks(functions.iter().map(|f| f.name.clone())),
    };
    for name in retired {
      self.inner.remove_callback(&name).await;
    }
    for function in functions {
      self
        .inner
        .expose_callback(&function.name, Arc::clone(&function.binding))
        .await?;
    }
    Ok(())
  }

  // ── evaluate (Playwright parity) ─────────────────────────────────────

  /// Playwright: `page.evaluate(pageFunction, arg?): Promise<R>`
  /// (`/tmp/playwright/packages/playwright-core/src/client/page.ts:515`).
  /// Delegates to the main frame, same as Playwright's `this._mainFrame.evaluate(...)`.
  ///
  /// # Errors
  ///
  /// Returns a [`crate::error::FerriError`] on page-side exception or
  /// protocol failure.
  pub async fn evaluate(
    self: &Arc<Self>,
    fn_source: &str,
    arg: crate::protocol::SerializedArgument,
    is_function: Option<bool>,
  ) -> Result<crate::protocol::SerializedValue> {
    self
      .traced(
        "evaluate",
        serde_json::json!({ "expression": fn_source }),
        self.main_frame().evaluate(fn_source, arg.clone(), is_function),
      )
      .await
  }

  /// Typed evaluate: run `fn_source` in the page and deserialize the
  /// result via serde. Ergonomic wrapper over the wire-level
  /// [`Self::evaluate`] for JSON-shaped values:
  ///
  /// ```ignore
  /// let title: String = page.eval("() => document.title").await?;
  /// let ok: bool = page.eval_with("sel => !!document.querySelector(sel)", &"#app").await?;
  /// ```
  ///
  /// # Errors
  ///
  /// See [`Self::evaluate`], plus [`crate::error::FerriError::Json`] /
  /// [`crate::error::FerriError::Evaluation`] when the result does not
  /// decode into `T` (rich JS values need [`Self::evaluate_handle`]).
  pub async fn eval<T: serde::de::DeserializeOwned>(self: &Arc<Self>, fn_source: &str) -> Result<T> {
    self.main_frame().eval(fn_source).await
  }

  /// [`Self::eval`] with a serde-serialized argument, passed to the page
  /// function as its single parameter.
  ///
  /// # Errors
  ///
  /// See [`Self::eval`].
  pub async fn eval_with<T: serde::de::DeserializeOwned>(
    self: &Arc<Self>,
    fn_source: &str,
    arg: &(impl serde::Serialize + ?Sized),
  ) -> Result<T> {
    self.main_frame().eval_with(fn_source, arg).await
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
    self: &Arc<Self>,
  ) -> crate::action::Action<'_, crate::accessibility::AccessibilityOptions, crate::accessibility::AccessibilityReport>
  {
    crate::action::Action::new(move |opts| Box::pin(async move { self.check_accessibility_impl(opts).await }))
  }

  async fn check_accessibility_impl(
    self: &Arc<Self>,
    options: crate::accessibility::AccessibilityOptions,
  ) -> Result<crate::accessibility::AccessibilityReport> {
    // Prefer an isolated utility world when the backend exposes one (CDP):
    // bypasses strict page CSP (`unsafe-eval`) and avoids polluting main-world
    // `window.axe`, while still reusing an already-injected `window.axe` in
    // that world.
    if let Some(result) = crate::accessibility::run_in_utility_world(&self.inner, options.clone()).await {
      let mut report = result?;
      report.apply_options(&options);
      return Ok(report);
    }

    let has_axe = self
      .evaluate(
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
        .evaluate(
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
        .evaluate(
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
  pub async fn developer_tools(self: &Arc<Self>) -> Result<Vec<crate::page_tools::PageToolGroup>> {
    let value = self
      .evaluate(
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
  /// exposes no tools, the named tool does not exist, or the tool threw.
  pub async fn execute_developer_tool(
    self: &Arc<Self>,
    name: &str,
    params: Option<serde_json::Value>,
  ) -> Result<serde_json::Value> {
    let call = serde_json::json!({ "name": name, "params": params });
    let value = self
      .evaluate(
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

  /// Capture a V8 heap snapshot of this page, analysed.
  ///
  /// Garbage is collected first, so what comes back is what the page is
  /// still holding rather than what it has merely not dropped yet.
  ///
  /// Take two of these either side of the thing under suspicion and ask
  /// the second what changed: `heap.diff_since(&before)` names the
  /// classes that grew, and `retaining_paths` on one of their objects
  /// says what is holding it.
  ///
  /// # Errors
  ///
  /// Returns [`crate::error::FerriError::Unsupported`] on the `WebKit`
  /// and `BiDi` backends: the format is V8's, and neither engine writes
  /// anything a reader of it could open.
  pub async fn take_heap_snapshot(self: &Arc<Self>) -> Result<crate::heap::HeapSnapshot> {
    let json = self.inner.take_heap_snapshot().await?;
    crate::heap::HeapSnapshot::parse(json)
  }

  /// Audit the page against the Lighthouse SEO, Best Practices, and Security
  /// header checks over a live DOM snapshot plus observed network & console
  /// artifacts.
  ///
  /// Runs 24 Lighthouse-compatible audits across two scored categories plus
  /// security header advisories:
  ///
  /// - **SEO**: `document-title`, `meta-description`, `image-alt`, `canonical`,
  ///   `hreflang`, `crawlable-anchors`, `link-text`, `http-status-code`,
  ///   `is-crawlable`, `robots-txt`, and `structured-data`.
  /// - **Best Practices & Security**: `doctype`, `charset`, `viewport`,
  ///   `image-aspect-ratio`, `image-size-responsive`, `paste-preventing-inputs`,
  ///   `is-on-https`, `errors-in-console`, plus the five security header
  ///   advisories (`csp-xss`, `has-hsts`, `origin-isolation`,
  ///   `clickjacking-mitigation`, `trusted-types-xss`).
  ///
  /// Header-dependent audits read the main document's own response from the
  /// context's network log (with an SPA `pushState` same-origin fallback and
  /// per-page request buffer fallback), while `is-crawlable` and `robots-txt`
  /// fetch `/robots.txt` concurrently with DOM gathering.
  ///
  /// See [`crate::audits`] for what these are ported from, and for the
  /// one input `crawlable-anchors` cannot see.
  ///
  /// # Errors
  ///
  /// [`crate::error::FerriError::Backend`] when the page could not be
  /// read.
  ///
  /// Options chain as setters: `.only(["image-alt", "is-crawlable"])`,
  /// `.exclude(["robots-txt"])`, `.categories([AuditCategory::Seo])`,
  /// `.include_not_applicable(false)`.
  #[track_caller]
  pub fn check_page_quality(
    self: &Arc<Self>,
  ) -> crate::action::Action<'_, crate::audits::PageQualityOptions, crate::audits::PageQualityReport> {
    crate::action::Action::new(move |opts| Box::pin(async move { self.check_page_quality_impl(opts).await }))
  }

  async fn check_page_quality_impl(
    self: &Arc<Self>,
    options: crate::audits::PageQualityOptions,
  ) -> Result<crate::audits::PageQualityReport> {
    let needs_robots = options.needs_robots_txt();
    let tracked_url = if needs_robots { self.url() } else { String::new() };
    let prefetched_robots_url = if needs_robots {
      crate::audits::robots_txt_url(&tracked_url)
    } else {
      None
    };

    let wants_console_errors = options.wants("errors-in-console");
    let wants_https = options.wants("is-on-https");

    // Snapshot observed console errors, uncaught exceptions, and network
    // requests *before* running our own `/robots.txt` probe so a 404 on
    // `/robots.txt` is never attributed to the page under test.
    let pre_requests = if wants_console_errors || wants_https {
      self.requests()
    } else {
      Vec::new()
    };
    let pre_console_messages = if wants_console_errors {
      self.console_messages(crate::observed::ObservedFilter::SinceNavigation)
    } else {
      Vec::new()
    };
    let pre_page_errors = if wants_console_errors {
      self.page_errors(crate::observed::ObservedFilter::SinceNavigation)
    } else {
      Vec::new()
    };

    // Run `/robots.txt` fetch concurrently with DOM gathering when needed so
    // the extra origin request does not add a serial round-trip.
    let gather_fut = self.evaluate(
      crate::audits::gather_source(),
      crate::protocol::SerializedArgument::default(),
      Some(true),
    );
    let robots_fut = async {
      if prefetched_robots_url.is_some() {
        self.fetch_robots_txt(&tracked_url).await
      } else {
        None
      }
    };
    let (gather_result, mut robots_txt) = tokio::join!(gather_fut, robots_fut);

    let value = gather_result?;
    // A JSON string rather than a structure, for the reason the
    // accessibility audit does the same: each backend re-serialises a
    // returned object through its own remote-value format.
    let payload = value
      .as_str()
      .ok_or_else(|| crate::error::FerriError::backend("page audit gatherer returned a non-string result"))?;
    let mut artifacts = crate::audits::parse_artifacts(payload)?;

    if options.needs_main_document() {
      artifacts.main_document = self.main_document(&artifacts.url).await;
    }
    if needs_robots {
      let actual_robots_url = crate::audits::robots_txt_url(&artifacts.url);
      if actual_robots_url != prefetched_robots_url {
        robots_txt = if actual_robots_url.is_some() {
          self.fetch_robots_txt(&artifacts.url).await
        } else {
          None
        };
      }
      artifacts.robots_txt = robots_txt;
    }

    if wants_console_errors || wants_https {
      let main_frame_id = self.with_frame_cache(crate::frame_cache::FrameCache::main_frame_id);
      let nav_requests = requests_since_navigation(&pre_requests, &main_frame_id, &artifacts.url);
      populate_observed_quality_artifacts(
        &mut artifacts,
        nav_requests,
        &pre_console_messages,
        &pre_page_errors,
        wants_console_errors,
        wants_https,
      )
      .await;
    }

    Ok(crate::audits::run_with_options(&artifacts, &options))
  }

  /// The response that produced the document now at `url`.
  ///
  /// Lighthouse's rule, from `core/computed/main-resource.js`: the LAST
  /// navigation request whose URL matches the document's once fragments
  /// are dropped. Taking the last is what makes `location.reload()`
  /// resolve to the response on screen rather than the evicted first
  /// one, and matching on the FINAL URL is what steps over a redirect
  /// chain, whose hops each carry a different one.
  ///
  /// When an SPA calls `history.pushState` after loading, the current
  /// `document.location.href` no longer equals the initial document request
  /// URL; falling back to the most recent same-origin navigation request for
  /// this page preserves status code and security/SEO headers across client
  /// route transitions.
  ///
  /// `is_navigation_request` stands in for Lighthouse's
  /// `resourceType === 'Document'` filter: `BiDi` infers a resource
  /// type from the initiator and would answer differently there, while
  /// the navigation flag is set from the protocol's own signal on every
  /// backend.
  async fn main_document(self: &Arc<Self>, url: &str) -> Option<crate::audits::MainDocument> {
    let guid = self.inner.page_guid();
    if let Some(ctx) = self.context_ref.as_ref()
      && let Some(log) = ctx.network_log_handle().await
    {
      let requests: Vec<crate::network::Request> = log.read().await.clone();
      if let Some(doc) = main_document_from_requests(&requests, &guid, url, true).await {
        return Some(doc);
      }
    }
    let page_requests = self.requests();
    main_document_from_requests(&page_requests, &guid, url, false).await
  }

  /// Fetch `/robots.txt` for the document's origin, from the page.
  ///
  /// Lighthouse fetches it over `Network.loadNetworkResource`, which is
  /// Chromium-only; the file is always same-origin with the document,
  /// so an in-page `fetch` reaches it on every backend with the same
  /// cookies and the same 2s budget. A body is kept only for a 2xx,
  /// which is what stops a 404 page's HTML being parsed as rules.
  ///
  /// Every failure answers `None`, meaning "no rules", because that is
  /// what a site without a `robots.txt` means and what Lighthouse's own
  /// gatherer returns when the fetch throws.
  async fn fetch_robots_txt(self: &Arc<Self>, document_url: &str) -> Option<crate::audits::RobotsTxt> {
    let robots_url = crate::audits::robots_txt_url(document_url)?;
    let source = format!(
      r"
(async () => {{
  const url = {url};
  const deadline = new Promise(resolve => setTimeout(() => resolve(null), 2000));
  const fetched = (async () => {{
    const response = await fetch(url, {{ cache: 'no-store', credentials: 'include' }});
    const status = response.status;
    const content = status >= 200 && status <= 299 ? await response.text() : null;
    return {{ status, content }};
  }})().catch(() => ({{ status: null, content: null }}));
  return JSON.stringify(await Promise.race([fetched, deadline]) ?? {{ status: null, content: null }});
}})
",
      url = serde_json::to_string(&robots_url).ok()?
    );
    let value = self
      .evaluate(&source, crate::protocol::SerializedArgument::default(), Some(true))
      .await
      .ok()?;
    serde_json::from_str(value.as_str()?).ok()
  }

  /// Playwright: `page.evaluateHandle(pageFunction, arg?): Promise<JSHandle>`.
  /// Delegates to the main frame.
  ///
  /// # Errors
  ///
  /// See [`Self::evaluate`].
  pub async fn evaluate_handle(
    self: &Arc<Self>,
    fn_source: &str,
    arg: crate::protocol::SerializedArgument,
    is_function: Option<bool>,
  ) -> Result<crate::js_handle::JSHandle> {
    self
      .traced(
        "evaluateHandle",
        serde_json::json!({ "expression": fn_source }),
        self.main_frame().evaluate_handle(fn_source, arg.clone(), is_function),
      )
      .await
  }
}

fn same_origin(a: &str, b: &str) -> bool {
  match (reqwest::Url::parse(a), reqwest::Url::parse(b)) {
    (Ok(ua), Ok(ub)) => ua.origin().is_tuple() && ua.origin() == ub.origin(),
    _ => false,
  }
}

async fn main_document_from_requests(
  requests: &[crate::network::Request],
  page_guid: &str,
  url: &str,
  filter_by_guid: bool,
) -> Option<crate::audits::MainDocument> {
  let matches_page = |request: &crate::network::Request| {
    request.is_navigation_request()
      && request.failure().is_none()
      && (!filter_by_guid || request.page_guid() == Some(page_guid))
  };

  // Pass 1: exact document URL match (fragments excluded), newest first.
  for request in requests.iter().rev() {
    if !matches_page(request) || !same_document_url(request.url(), url) {
      continue;
    }
    let Some(response) = request.existing_response().await else {
      continue;
    };
    return Some(crate::audits::MainDocument {
      url: response.url().to_string(),
      status_code: response.status(),
      response_headers: response.headers_array().await,
    });
  }

  // Pass 2: SPA `history.pushState` fallback — match the most recent
  // same-origin navigation request for this page.
  for request in requests.iter().rev() {
    if !matches_page(request) || !same_origin(request.url(), url) {
      continue;
    }
    let Some(response) = request.existing_response().await else {
      continue;
    };
    return Some(crate::audits::MainDocument {
      url: response.url().to_string(),
      status_code: response.status(),
      response_headers: response.headers_array().await,
    });
  }

  None
}

async fn populate_observed_quality_artifacts(
  artifacts: &mut crate::audits::Artifacts,
  nav_requests: &[crate::network::Request],
  console_messages: &[crate::console_message::ConsoleMessage],
  page_errors: &[crate::web_error::WebError],
  wants_console_errors: bool,
  wants_https: bool,
) {
  if wants_console_errors {
    for msg in console_messages {
      if msg.type_str() == "error" {
        artifacts.console_errors.push(crate::audits::ConsoleErrorArtifact {
          message: msg.text().to_string(),
          source: "console-api".into(),
          url: msg.location().url.clone(),
        });
      }
    }
    for err in page_errors {
      let details = err.error();
      let message = match (details.name.is_empty(), details.message.is_empty()) {
        (false, false) => format!("{}: {}", details.name, details.message),
        (true, false) => details.message.clone(),
        (false, true) => details.name.clone(),
        (true, true) => "Uncaught error".to_string(),
      };
      artifacts.console_errors.push(crate::audits::ConsoleErrorArtifact {
        message,
        source: "exception".into(),
        url: err.location().url.clone(),
      });
    }
    for req in nav_requests {
      if let Some(resp) = req.existing_response().await
        && resp.status() >= 400
      {
        let status = resp.status();
        let status_text = resp.status_text();
        let message = if status_text.is_empty() {
          format!("Failed to load resource: the server responded with a status of {status}")
        } else {
          format!("Failed to load resource: the server responded with a status of {status} ({status_text})")
        };
        artifacts.console_errors.push(crate::audits::ConsoleErrorArtifact {
          message,
          source: "network".into(),
          url: resp.url().to_string(),
        });
      }
    }
  }

  if wants_https {
    for req in nav_requests {
      if !req.is_navigation_request() && !req.url().is_empty() {
        artifacts.subresource_urls.push(req.url().to_string());
      }
    }
  }
}

/// Slice `requests` from the most recent main-frame navigation matching the
/// current document (exact URL or same-origin SPA fallback) onwards, so prior
/// navigations on the same tab do not leak stale 4xx/5xx responses or insecure
/// URLs into `errors-in-console` or `is-on-https`.
fn requests_since_navigation<'a>(
  requests: &'a [crate::network::Request],
  main_frame_id: &str,
  document_url: &str,
) -> &'a [crate::network::Request] {
  let start = requests
    .iter()
    .rposition(|req| {
      req.is_navigation_request()
        && req.frame_id().is_none_or(|f| f == main_frame_id)
        && (same_document_url(req.url(), document_url) || same_origin(req.url(), document_url))
    })
    .or_else(|| {
      requests
        .iter()
        .rposition(|req| req.is_navigation_request() && req.frame_id().is_none_or(|f| f == main_frame_id))
    });
  match start {
    Some(idx) => &requests[idx..],
    None => requests,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::network::{Headers, Request, RequestInit, Response, ResponseInit};

  async fn make_request(
    id: &str,
    url: &str,
    is_nav: bool,
    page_guid: Option<&str>,
    frame_id: Option<&str>,
    status: i64,
  ) -> Request {
    let req = Request::new(RequestInit {
      id: id.into(),
      url: url.into(),
      method: "GET".into(),
      resource_type: if is_nav { "Document" } else { "Script" }.into(),
      is_navigation_request: is_nav,
      post_data: None,
      headers: Headers::default(),
      frame_id: frame_id.map(str::to_string),
      page_guid: page_guid.map(str::to_string),
      redirected_from: None,
      timing: None,
      raw_headers_fn: None,
    });
    let resp = Response::new(ResponseInit {
      request: req.clone(),
      url: url.into(),
      status,
      status_text: "OK".into(),
      headers: Headers::default(),
      from_service_worker: false,
      remote_addr: None,
      security_details: None,
      http_version: None,
      body_fn: None,
      raw_headers_fn: None,
    });
    req.set_response(&resp).await;
    req
  }

  #[tokio::test]
  async fn main_document_falls_back_to_same_origin_navigation_for_spa_pushstate() {
    let r1 = make_request("1", "https://other.example/", true, Some("p1"), Some("f1"), 200).await;
    let r2 = make_request("2", "https://app.example/", true, Some("p1"), Some("f1"), 200).await;
    let r3 = make_request("3", "https://app.example/bundle.js", false, Some("p1"), Some("f1"), 200).await;
    let r4 = make_request("4", "https://app.example/other-tab", true, Some("p2"), Some("f2"), 404).await;
    let log = vec![r1, r2, r3, r4];

    // After client-side `history.pushState({}, '', '/dashboard')`, no exact
    // navigation request exists for `/dashboard`, so same-origin fallback
    // recovers `https://app.example/` for page `p1` (ignoring `p2`).
    let doc = main_document_from_requests(&log, "p1", "https://app.example/dashboard", true).await;
    assert!(doc.is_some());
    let Some(doc) = doc else { return };
    assert_eq!(doc.url, "https://app.example/");
    assert_eq!(doc.status_code, 200);

    // Cross-origin URL should not match `app.example`.
    let none_doc = main_document_from_requests(&log, "p1", "https://third.example/page", true).await;
    assert!(none_doc.is_none());
  }

  #[tokio::test]
  async fn requests_since_navigation_slices_to_latest_main_frame_nav() {
    let old_nav = make_request("1", "http://old.example/", true, Some("p1"), Some("f1"), 404).await;
    let old_sub = make_request("2", "http://old.example/a.js", false, Some("p1"), Some("f1"), 500).await;
    let cur_nav = make_request("3", "https://app.example/", true, Some("p1"), Some("f1"), 200).await;
    let cur_sub = make_request("4", "https://app.example/main.js", false, Some("p1"), Some("f1"), 200).await;
    let all = vec![old_nav, old_sub, cur_nav, cur_sub];

    let sliced = requests_since_navigation(&all, "f1", "https://app.example/route");
    assert_eq!(sliced.len(), 2);
    assert_eq!(sliced[0].url(), "https://app.example/");
    assert_eq!(sliced[1].url(), "https://app.example/main.js");
  }
}
