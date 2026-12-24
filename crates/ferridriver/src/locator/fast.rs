//! Single-eval fast paths for `Locator::fill`, `Locator::click`, `Locator::dblclick`,
//! `Locator::hover` and `Locator::set_checked` that avoid main-world `RemoteObjectId` materialization.

use serde::Deserialize;

use crate::actions;
use crate::error::Result;
use crate::selectors;

use super::{LazyCallLog, Locator, action_log_line, retries};

/// What a prepared pointer action does at its point.
#[derive(Clone, Copy)]
enum PointerTarget {
  Click,
  Check(bool),
  Hover,
}

enum PointerPrepVerdict {
  AlreadyDone,
  NotFound,
  Retry(String),
  Ready {
    point: (f64, f64),
    interceptor_installed: bool,
  },
}

#[derive(Default, Deserialize)]
struct FillReply {
  strict: Option<u64>,
  error: Option<String>,
  result: Option<String>,
}

#[derive(Deserialize)]
struct PrepPoint {
  x: f64,
  y: f64,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PointerPrepReply {
  strict: Option<u64>,
  invalid: Option<String>,
  already_done: Option<bool>,
  error: Option<String>,
  actionable: Option<bool>,
  reason: Option<String>,
  point: Option<PrepPoint>,
  hit: Option<String>,
}

#[derive(Default, Deserialize)]
struct HitIntercept {
  #[serde(rename = "hitTargetDescription")]
  hit_target_description: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum HitReply {
  Intercept(HitIntercept),
  Other(serde::de::IgnoredAny),
}

#[derive(Default, Deserialize)]
struct FinalizeCheckReply {
  hit: Option<HitReply>,
  changed: Option<bool>,
  gone: Option<bool>,
}

/// Log a try that found the element and could not act on it.
fn log_retry(call_log: &mut LazyCallLog<'_>, span: Option<&crate::trace::ActionSpan>, line: String) {
  call_log.mark_attempted();
  if call_log.record_retry(&line)
    && let Some(span) = span
  {
    span.log(line);
  }
}

/// Fast-path parser for `window.__fd.resolveAndFill` JSON replies.
///
/// The common hot-path replies (`done`, `needsinput`, `error:notfound`) match
/// statically without invoking `serde_json::from_str`.
fn parse_fill_reply(raw: &str) -> FillReply {
  match raw {
    r#"{"result":"needsinput"}"# => FillReply {
      result: Some("needsinput".to_owned()),
      ..FillReply::default()
    },
    r#"{"result":"done"}"# => FillReply {
      result: Some("done".to_owned()),
      ..FillReply::default()
    },
    r#"{"result":"error:notfound"}"# => FillReply {
      result: Some("error:notfound".to_owned()),
      ..FillReply::default()
    },
    _ => serde_json::from_str(raw).unwrap_or_default(),
  }
}

/// Return the plain CSS selector body when `parsed` is a single standard CSS
/// selector part without Playwright-only pseudo-classes or shadow combinators.
fn plain_css_selector(parsed: &selectors::Selector) -> Option<&str> {
  let [part] = parsed.parts.as_slice() else {
    return None;
  };
  if part.engine != selectors::Engine::Css || part.capture {
    return None;
  }
  let css = part.body.as_str();
  if css.contains(":has-text(")
    || css.contains(":text(")
    || css.contains(":text-is(")
    || css.contains(":text-matches(")
    || css.contains(":visible")
    || css.contains(":nth-match(")
    || css.contains(":light")
    || css.contains(":above(")
    || css.contains(":below(")
    || css.contains(":near(")
    || css.contains(":left-of(")
    || css.contains(":right-of(")
    || css.contains(">>>")
  {
    return None;
  }
  Some(css)
}

/// Build the single-eval utility-world `fill` expression.
///
/// Always prefers `window.__fd.resolveAndFill` when the selector engine is
/// already present in `UTILITY_WORLD`. When the engine has not been injected
/// into the utility world yet (e.g. a fresh `about:blank` + `setContent`
/// document where `addScriptToEvaluateOnNewDocument` for `UTILITY_WORLD` has
/// not fired) and `plain_css_lit` is a standard CSS selector, runs a compact
/// conservative inline DOM check + selection directly inside `UTILITY_WORLD` —
/// avoiding the 113 KB engine compilation and extra round trip. Any edge case
/// (missing element, shadow DOM, non-text input, label, contenteditable,
/// disabled/readonly/inert/modal/hidden element, explicit ARIA role, or large
/// DOM) returns `{"result":"inject"}` and falls back to the full engine.
fn build_utility_fill_expr(
  parts: &str,
  plain_css_lit: Option<&str>,
  strict: bool,
  value_lit: &str,
  force: bool,
) -> String {
  if let Some(css_lit) = plain_css_lit {
    format!(
      "(() => {{ \
        var fd = window.__fd; \
        if (fd instanceof Object) return fd.resolveAndFill({parts}, {strict}, {value_lit}, {force}); \
        try {{ \
          var all = document.getElementsByTagName('*'); \
          if (all.length > 256) return '{{\"result\":\"inject\"}}'; \
          for (var i = 0; i < all.length; i++) if (all[i].shadowRoot) return '{{\"result\":\"inject\"}}'; \
          var list = document.querySelectorAll({css_lit}); \
          if (list.length === 0) return '{{\"result\":\"inject\"}}'; \
          if ({strict} && list.length > 1) return JSON.stringify({{ strict: list.length }}); \
          var el = list[0], tag = el.tagName; \
          if (tag !== 'INPUT' && tag !== 'TEXTAREA') return '{{\"result\":\"inject\"}}'; \
          if (tag === 'INPUT') {{ \
            var t = (el.type || 'text').toLowerCase(); \
            if (t !== '' && t !== 'text' && t !== 'search' && t !== 'url' && t !== 'tel' && t !== 'email' && t !== 'password') \
              return '{{\"result\":\"inject\"}}'; \
          }} \
          if (!{force}) {{ \
            if (!el.isConnected) return '{{\"result\":\"error:notconnected\"}}'; \
            if (el.hasAttribute('role') || el.disabled || el.readOnly) return '{{\"result\":\"inject\"}}'; \
            if (el.closest('[inert],[aria-disabled],[aria-readonly],fieldset:disabled') || document.querySelector('dialog:modal')) \
              return '{{\"result\":\"inject\"}}'; \
            var st = getComputedStyle(el); \
            if (st.display === 'contents' || st.visibility !== 'visible') return '{{\"result\":\"inject\"}}'; \
            if (typeof el.checkVisibility === 'function' && !el.checkVisibility()) return '{{\"result\":\"inject\"}}'; \
            var r = el.getBoundingClientRect(); \
            if (!(r.width > 0 && r.height > 0)) return '{{\"result\":\"inject\"}}'; \
          }} \
          if (tag === 'INPUT') {{ el.select(); el.focus(); }} \
          else {{ el.selectionStart = 0; el.selectionEnd = el.value.length; el.focus(); }} \
          return '{{\"result\":\"needsinput\"}}'; \
        }} catch (_) {{ return '{{\"result\":\"inject\"}}'; }} \
      }})()"
    )
  } else {
    format!(
      "(() => {{ var fd = window.__fd; if (!(fd instanceof Object)) return '{{\"result\":\"inject\"}}'; return fd.resolveAndFill({parts}, {strict}, {value_lit}, {force}); }})()"
    )
  }
}

struct CachedSelector {
  raw: String,
  parts: String,
  plain_css_lit: Option<String>,
}

/// Cache parsed selector parts (and optional JSON-quoted plain CSS selector)
/// across retry iterations when `rsel` is unchanged.
fn cached_selector<'a>(cache: &'a mut Option<CachedSelector>, rsel: &str) -> Result<(&'a str, Option<&'a str>)> {
  let needs_rebuild = cache.as_ref().is_none_or(|prev| prev.raw != rsel);
  if needs_rebuild {
    let parsed = selectors::parse(rsel)?;
    let parts = selectors::build_parts_json(&parsed);
    let plain_css_lit = plain_css_selector(&parsed).and_then(|css| serde_json::to_string(css).ok());
    *cache = Some(CachedSelector {
      raw: rsel.to_owned(),
      parts,
      plain_css_lit,
    });
  }
  Ok(match cache.as_ref() {
    Some(entry) => (entry.parts.as_str(), entry.plain_css_lit.as_deref()),
    None => ("[]", None),
  })
}

/// Cache parsed selector parts across retry iterations when `rsel` is unchanged.
fn cached_parts_json<'a>(cache: &'a mut Option<(String, String)>, rsel: &str) -> Result<&'a str> {
  let needs_rebuild = cache.as_ref().is_none_or(|(prev, _)| prev != rsel);
  if needs_rebuild {
    let parts = selectors::build_parts_json(&selectors::parse(rsel)?);
    *cache = Some((rsel.to_owned(), parts));
  }
  Ok(cache.as_ref().map_or("[]", |(_, parts)| parts.as_str()))
}

impl Locator {
  /// Evaluate `expr` in `rframe` (main frame or child frame).
  pub(super) async fn eval_in_resolved_frame(
    rframe: &crate::frame::Frame,
    expr: &str,
  ) -> Result<Option<serde_json::Value>> {
    let page = rframe.page();
    if rframe.is_main_frame() {
      page.inner().evaluate(expr).await
    } else {
      page.inner().evaluate_in_frame(expr, rframe.id()).await
    }
  }

  /// Single-eval `locator.fill()` directly inside `UTILITY_WORLD` on CDP:
  /// 1 `Runtime.evaluate(contextId = utility)` + 1 `Input.insertText` (2 RTTs),
  /// skipping main-world `RemoteObjectId`, `DOM.describeNode`, `DOM.resolveNode`,
  /// and `Runtime.releaseObject`.
  ///
  /// Returns `None` only when a trace recorder is attached to this context
  /// (which needs a live `AnyElement` handle for DOM target highlights and
  /// `input@` snapshots) or the backend has no direct utility-world eval.
  /// Action observers (`ferridriver-test` `pw:api` steps, `run --trace`),
  /// debugger action gates, and pending-call tracking are satisfied directly
  /// via `begin_locator_trace` + `within_action`.
  pub(super) async fn fill_fast(&self, value: &str, opts: &crate::options::FillOptions) -> Option<Result<()>> {
    let page_arc = self.frame.page();
    if !matches!(page_arc.inner(), crate::backend::AnyPage::Cdp(_)) || self.is_recorded() {
      return None;
    }
    let trace_span = if crate::trace::call_origins_wanted() {
      Box::pin(super::begin_locator_trace(
        page_arc,
        &self.selector,
        "fill",
        serde_json::json!({ "value": value }),
      ))
      .await
    } else {
      None
    };
    let res = if trace_span.is_some() {
      crate::trace::within_action(Box::pin(self.fill_fast_inner(value, opts, trace_span.as_ref()))).await
    } else {
      Box::pin(self.fill_fast_inner(value, opts, None)).await
    };
    if let Some(span) = trace_span {
      span.finish(res.as_ref().err());
    }
    page_arc.slow_mo_pause("Locator", "fill").await;
    Some(res)
  }

  /// Sleep for one backoff step (clamped to `deadline`) using `pause_until_change`.
  async fn backoff_pause(&self, idx: usize, deadline: Option<std::time::Instant>) {
    let delay_ms = Self::RETRY_BACKOFFS_MS[idx.min(Self::RETRY_BACKOFFS_MS.len() - 1)];
    if delay_ms > 0 {
      let sleep_ms = deadline.map_or(delay_ms, |d| {
        let left =
          u64::try_from(d.saturating_duration_since(std::time::Instant::now()).as_millis()).unwrap_or(delay_ms);
        delay_ms.min(left)
      });
      if sleep_ms > 0 {
        self
          .frame
          .pause_until_change(std::time::Duration::from_millis(sleep_ms))
          .await;
      }
    }
  }

  /// Evaluate `resolveAndFill` once in `UTILITY_WORLD`, using the compact
  /// inline CSS fast path when the engine is not yet present in the utility
  /// world, and lazily injecting the full engine only on fallback.
  async fn eval_fill_once(
    &self,
    rframe: &crate::frame::Frame,
    parts: &str,
    plain_css_lit: Option<&str>,
    value_lit: &str,
    force: bool,
  ) -> Option<Result<String>> {
    let frame_id = (!rframe.is_main_frame()).then(|| rframe.id());
    let frame_id_str = frame_id.map(std::ops::Deref::deref);
    let inner = rframe.page().inner();
    let expr = build_utility_fill_expr(parts, plain_css_lit, self.strict, value_lit, force);
    let raw = match inner.evaluate_in_utility(frame_id_str, &expr).await? {
      Ok(v) => v.and_then(|val| val.as_str().map(str::to_owned)).unwrap_or_default(),
      Err(e) => return Some(Err(e)),
    };
    if !raw.contains("\"inject\"") {
      return Some(Ok(raw));
    }
    let inject_and_fill = format!(
      "(() => {{ {}; return window.__fd.resolveAndFill({parts}, {}, {value_lit}, {force}); }})()",
      crate::selectors::lazy_inject_js(),
      self.strict
    );
    match inner.evaluate_in_utility(frame_id_str, &inject_and_fill).await? {
      Ok(v) => Some(Ok(
        v.and_then(|val| val.as_str().map(str::to_owned)).unwrap_or_default(),
      )),
      Err(e) => Some(Err(e)),
    }
  }

  async fn fill_fast_inner(
    &self,
    value: &str,
    opts: &crate::options::FillOptions,
    trace_span: Option<&crate::trace::ActionSpan>,
  ) -> Result<()> {
    let timeout = opts.timeout.unwrap_or_else(|| self.frame.page().default_timeout());
    let deadline = (timeout != 0).then(|| std::time::Instant::now() + std::time::Duration::from_millis(timeout));
    let expired = || deadline.is_some_and(|d| std::time::Instant::now() >= d);
    let value_lit = serde_json::to_string(value)?;
    let force = opts.is_force();
    let mut call_log = LazyCallLog::new(&self.selector, "fill");
    if let Some(span) = trace_span {
      span.log(call_log.waiting_line().to_owned());
    }
    let budget = crate::operation_budget::OperationBudget::operation(timeout)?;
    let attempts = budget.scope(async {
      if let Some(sig) = crate::abort::current()
        && sig.was_refused()
      {
        return Err(sig.error());
      }
      let outcome = Box::pin(crate::abort::guard(async {
        let mut idx = 0usize;
        let mut cached_parts = None;
        loop {
          if expired() {
            return Err(crate::error::FerriError::call_timeout("fill", timeout));
          }
          crate::locator_handler::perform_checkpoint(self.frame.page()).await;
          self.backoff_pause(idx, deadline).await;
          idx = idx.saturating_add(1);
          let (rframe, rsel) = match self.resolved().await {
            Ok(resolved) => resolved,
            Err(e @ crate::error::FerriError::InvalidSelector { .. }) => return Err(e),
            Err(_) => continue,
          };
          let (parts, plain_css_lit) = cached_selector(&mut cached_parts, &rsel)?;
          let raw = match self
            .eval_fill_once(&rframe, parts, plain_css_lit, &value_lit, force)
            .await
          {
            Some(Ok(r)) => r,
            Some(Err(e)) if !expired() && !retries(&e) => return Err(e),
            _ => continue,
          };
          let answer = parse_fill_reply(&raw);
          if let Some(count) = answer.strict {
            return Err(Box::pin(self.strict_violation(count)).await);
          }
          if let Some(error) = answer.error {
            return Err(selectors::thrown_over(
              &self.selector,
              crate::error::FerriError::backend(error),
            ));
          }
          let inner = rframe.page().inner();
          match answer.result.as_deref() {
            Some("done") => return Ok(()),
            Some("needsinput") if value.is_empty() => return inner.press_key("Delete", 0).await,
            Some("needsinput") => return inner.insert_text(value).await,
            Some("error:notfound") | None => {},
            Some(state) => {
              let line = action_log_line(state);
              if call_log.record_retry(&line)
                && let Some(span) = trace_span
              {
                span.log(line);
              }
            },
          }
        }
      }))
      .await;
      match outcome {
        Err(e @ crate::error::FerriError::Aborted { .. }) => {
          call_log.push_aborted(&e);
          Err(e.with_call_log(call_log.into_vec()))
        },
        Err(e @ crate::error::FerriError::Timeout { .. }) => Err(e.with_call_log(call_log.into_vec())),
        other => other,
      }
    });
    self.frame.page().while_open(attempts).await
  }

  /// Fast single-eval pointer action (`click` / `dblclick` / `setChecked` /
  /// `hover`) using `window.__fd.resolveAndClickPrep` or `resolveAndCheckPrep`
  /// so no `RemoteObjectId` is created.
  pub(super) async fn click_fast(&self, opts: &crate::options::ClickOptions, op_name: &'static str) -> Result<()> {
    self.pointer_fast(opts, op_name, PointerTarget::Click).await
  }

  pub(super) async fn set_checked_fast(&self, checked: bool, opts: &crate::options::CheckOptions) -> Result<()> {
    let click_opts = opts.clone().into_click_options();
    self
      .pointer_fast(&click_opts, "check", PointerTarget::Check(checked))
      .await
  }

  pub(super) async fn hover_fast(&self, opts: &crate::options::HoverOptions) -> Result<()> {
    let click_opts = crate::options::ClickOptions {
      force: opts.force,
      modifiers: opts.modifiers.clone(),
      position: opts.position,
      timeout: opts.timeout,
      trial: opts.trial,
      scroll: opts.scroll,
      ..Default::default()
    };
    self.pointer_fast(&click_opts, "hover", PointerTarget::Hover).await
  }

  /// Run the pointer action inside the span of whoever watches the action
  /// stream (the runner's `pw:api` steps, a debugger's gate, pending-call
  /// tracking).
  async fn pointer_fast(
    &self,
    opts: &crate::options::ClickOptions,
    op_name: &'static str,
    target: PointerTarget,
  ) -> Result<()> {
    let page_arc = self.frame.page();
    let span = if crate::trace::call_origins_wanted() {
      Box::pin(super::begin_locator_trace(
        page_arc,
        &self.selector,
        op_name,
        serde_json::json!({}),
      ))
      .await
    } else {
      None
    };
    let res = Box::pin(self.pointer_action_fast(opts, op_name, target, span.as_ref())).await;
    if let Some(span) = span {
      span.finish(res.as_ref().err());
    }
    page_arc.slow_mo_pause("Locator", op_name).await;
    res
  }

  /// `hover_with_opts`' dispatch: the bare move, whose failure the retry
  /// loop judges like any other, there being no press to send twice.
  async fn dispatch_prepared_hover(
    rframe: &crate::frame::Frame,
    opts: &crate::options::ClickOptions,
    point: (f64, f64),
    state: (bool, usize),
  ) -> Result<()> {
    let (interceptor_installed, tries) = state;
    let inner = rframe.page().inner();
    let (x, y) = point;
    Box::pin(actions::with_pointer_context(
      tries,
      (!rframe.is_main_frame()).then(|| rframe.clone()),
      async {
        let restore = actions::hold_modifiers(inner, &opts.modifiers).await?;
        let moved = if opts.is_trial() {
          Ok(())
        } else {
          match actions::input_offset(inner).await {
            Ok((dx, dy)) => {
              inner
                .hover_at_with(x + dx, y + dy, &crate::backend::BackendHoverArgs { steps: 1 })
                .await
            },
            Err(error) => Err(error),
          }
        };
        let moved = moved.and(actions::restore_modifiers(inner, restore).await);
        if interceptor_installed {
          let missed = Self::finalize_hit(rframe).await;
          moved?;
          return missed.map_or(Ok(()), |target| Err(actions::intercepted(&target)));
        }
        moved
      },
    ))
    .await
  }

  /// Take the hit-target interceptor down. The description of whatever took
  /// the events instead of the target; `None` also when the document left
  /// before it could say.
  async fn finalize_hit(rframe: &crate::frame::Frame) -> Option<String> {
    let answer = Self::eval_in_resolved_frame(rframe, "JSON.stringify(window.__fd.finalizeHitInterceptor())")
      .await
      .ok()??;
    let raw = answer.as_str()?;
    if raw == "\"done\"" {
      return None;
    }
    serde_json::from_str::<HitIntercept>(raw).ok()?.hit_target_description
  }

  async fn dispatch_prepared_pointer(
    rframe: &crate::frame::Frame,
    opts: &crate::options::ClickOptions,
    args: &crate::backend::BackendClickArgs,
    op_name: &'static str,
    target_checked: Option<bool>,
    point: (f64, f64),
    state: (bool, usize),
  ) -> Result<()> {
    let (interceptor_installed, tries) = state;
    let inner = rframe.page().inner();
    let trial = opts.is_trial();
    let (x, y) = point;
    Box::pin(actions::with_pointer_context(
      tries,
      (!rframe.is_main_frame()).then(|| rframe.clone()),
      async {
        let restore = actions::hold_modifiers(inner, &opts.modifiers).await?;
        let dispatch = if trial {
          Ok(())
        } else {
          let (dx, dy) = actions::input_offset(inner).await?;
          inner.click_at_with(x + dx, y + dy, args).await
        };
        let dispatch = dispatch.and(actions::restore_modifiers(inner, restore).await);
        if let Err(e) = dispatch {
          if interceptor_installed {
            let _ = Self::finalize_hit(rframe).await;
          }
          if trial {
            return Err(e);
          }
          return Err(crate::error::FerriError::InputSent {
            action: op_name.into(),
            message: e.to_string(),
          });
        }
        if let Some(checked) = target_checked {
          if trial {
            return Ok(());
          }
          let fin_js = format!("window.__fd.finalizeCheck({checked}, {interceptor_installed})");
          let Ok(fin_val) = Self::eval_in_resolved_frame(rframe, &fin_js).await else {
            return Ok(());
          };
          let fin: FinalizeCheckReply = fin_val
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
          match fin.hit {
            Some(HitReply::Intercept(HitIntercept {
              hit_target_description: Some(desc),
            })) => {
              return Err(actions::intercepted(&desc));
            },
            Some(HitReply::Intercept(_) | HitReply::Other(_)) | None => {},
          }
          if fin.gone == Some(true) {
            return Err(crate::error::FerriError::not_actionable("error:notconnected"));
          }
          if fin.changed != Some(true) {
            return Err(crate::error::FerriError::backend(
              "clicking the checkbox did not change its state",
            ));
          }
          return Ok(());
        }
        if interceptor_installed && opts.no_wait_after == Some(true) {
          // The page may answer only once the navigation has committed.
          let frame = rframe.clone();
          tokio::spawn(async move { Self::finalize_hit(&frame).await });
        } else if interceptor_installed && let Some(target) = Self::finalize_hit(rframe).await {
          return Err(actions::intercepted(&target));
        }
        Ok(())
      },
    ))
    .await
  }

  /// The page found `count` elements where one was asked for.
  pub(crate) async fn strict_violation(&self, count: u64) -> crate::error::FerriError {
    let error = crate::error::FerriError::strict(&self.selector, usize::try_from(count).unwrap_or(usize::MAX));
    let Ok((frame, selector)) = self.resolved().await else {
      return error;
    };
    let frame_id = (!frame.is_main_frame()).then(|| &**frame.id());
    crate::selectors::matches_named(error, frame.page().inner(), &selector, frame_id).await
  }

  async fn eval_pointer_prep(
    &self,
    rframe: &crate::frame::Frame,
    parts: &str,
    opts: &crate::options::ClickOptions,
    target: PointerTarget,
    tries: usize,
  ) -> Result<PointerPrepVerdict> {
    rframe.page().inner().ensure_engine_injected().await?;
    rframe.page().inner().announce_input().await;
    let pos_lit = match opts.position {
      Some(p) => format!("{{x:{},y:{}}}", p.x, p.y),
      None => "null".to_string(),
    };
    let stable = actions::stable_check().state();
    let force = opts.is_force();
    let trial = opts.is_trial();
    let (states, hit_action) = match target {
      PointerTarget::Hover => ("'visible','non-inert'", "'hover'"),
      PointerTarget::Click | PointerTarget::Check(_) => ("'visible','enabled','non-inert'", "'mouse'"),
    };
    let hit_lit = if !force && !trial { hit_action } else { "null" };
    let scroll_lit = if opts.scrolls() {
      actions::scroll_alignment(tries).unwrap_or("null")
    } else {
      "false"
    };
    let prep_js = match target {
      PointerTarget::Check(checked) => format!(
        "window.__fd.resolveAndCheckPrep({parts}, {}, {checked}, {pos_lit}, [{states},'{stable}'], {scroll_lit}, {hit_lit}, {force}, {trial})",
        self.strict
      ),
      PointerTarget::Click | PointerTarget::Hover => format!(
        "window.__fd.resolveAndClickPrep({parts}, {}, {pos_lit}, [{states},'{stable}'], {scroll_lit}, {hit_lit}, {force}, {trial})",
        self.strict
      ),
    };
    let raw_val = Self::eval_in_resolved_frame(rframe, &prep_js).await?;
    let parsed: PointerPrepReply = raw_val
      .as_ref()
      .and_then(serde_json::Value::as_str)
      .and_then(|s| serde_json::from_str(s).ok())
      .unwrap_or_default();
    if let Some(count) = parsed.strict {
      return Err(Box::pin(self.strict_violation(count)).await);
    }
    if let Some(msg) = parsed.invalid {
      return Err(crate::error::FerriError::invalid_argument("element", msg));
    }
    if parsed.already_done == Some(true) {
      return Ok(PointerPrepVerdict::AlreadyDone);
    }
    if let Some(err) = parsed.error {
      return Err(selectors::thrown_over(
        &self.selector,
        crate::error::FerriError::backend(err),
      ));
    }
    if parsed.actionable != Some(true) {
      let reason = parsed.reason.as_deref().unwrap_or("notfound");
      return Ok(if reason == "notfound" {
        PointerPrepVerdict::NotFound
      } else {
        PointerPrepVerdict::Retry(action_log_line(&format!("error:not{reason}")))
      });
    }
    let Some(point) = parsed.point.map(|p| (p.x, p.y)) else {
      return Ok(PointerPrepVerdict::NotFound);
    };
    let interceptor_installed = if force {
      false
    } else {
      match parsed.hit.as_deref() {
        Some("ok") => !trial,
        Some("error:notconnected") => return Ok(PointerPrepVerdict::Retry(action_log_line("error:notconnected"))),
        Some(desc) => return Ok(PointerPrepVerdict::Retry(format!("{desc} intercepts pointer events"))),
        None => false,
      }
    };
    Ok(PointerPrepVerdict::Ready {
      point,
      interceptor_installed,
    })
  }

  async fn pointer_action_fast(
    &self,
    opts: &crate::options::ClickOptions,
    op_name: &'static str,
    target: PointerTarget,
    trace_span: Option<&crate::trace::ActionSpan>,
  ) -> Result<()> {
    let timeout = opts.timeout.unwrap_or_else(|| self.frame.page().default_timeout());
    let deadline = (timeout != 0).then(|| std::time::Instant::now() + std::time::Duration::from_millis(timeout));
    let expired = || deadline.is_some_and(|d| std::time::Instant::now() >= d);
    let args = crate::backend::BackendClickArgs::from_options(opts);
    let mut call_log = LazyCallLog::new(&self.selector, op_name);
    if let Some(span) = trace_span {
      span.log(call_log.waiting_line().to_owned());
    }
    let budget = crate::operation_budget::OperationBudget::operation(timeout)?;
    let attempts = budget.scope(async {
      if let Some(sig) = crate::abort::current()
        && sig.was_refused()
      {
        return Err(sig.error());
      }
      let outcome = Box::pin(crate::abort::guard(async {
        let mut idx = 0usize;
        let mut tries = 0usize;
        let mut cached_parts = None;
        loop {
          if expired() {
            return Err(crate::error::FerriError::call_timeout(op_name, timeout));
          }
          crate::locator_handler::perform_checkpoint(self.frame.page()).await;
          self.backoff_pause(idx, deadline).await;
          idx = idx.saturating_add(1);
          let (rframe, rsel) = match self.resolved().await {
            Ok(resolved) => resolved,
            Err(e @ crate::error::FerriError::InvalidSelector { .. }) => return Err(e),
            Err(_) => continue,
          };
          let parts = cached_parts_json(&mut cached_parts, &rsel)?;
          let (point, interceptor_installed) = match self.eval_pointer_prep(&rframe, parts, opts, target, tries).await {
            Ok(PointerPrepVerdict::AlreadyDone) => return Ok(()),
            Ok(PointerPrepVerdict::Retry(line)) => {
              tries = tries.saturating_add(1);
              log_retry(&mut call_log, trace_span, line);
              continue;
            },
            Ok(PointerPrepVerdict::Ready {
              point,
              interceptor_installed,
            }) => (point, interceptor_installed),
            Err(e) if !expired() && !retries(&e) => return Err(e),
            Ok(PointerPrepVerdict::NotFound) | Err(_) => continue,
          };
          call_log.mark_attempted();
          let state = (interceptor_installed, tries);
          let outcome = match target {
            PointerTarget::Hover => Self::dispatch_prepared_hover(&rframe, opts, point, state).await,
            PointerTarget::Click => {
              let click = Self::dispatch_prepared_pointer(&rframe, opts, &args, op_name, None, point, state);
              if op_name == "click" && !opts.is_trial() && opts.no_wait_after != Some(true) {
                Box::pin(rframe.page().inner().with_navigations_settled(click)).await
              } else {
                click.await
              }
            },
            PointerTarget::Check(checked) => {
              Self::dispatch_prepared_pointer(&rframe, opts, &args, op_name, Some(checked), point, state).await
            },
          };
          tries = tries.saturating_add(1);
          match outcome {
            Ok(()) => return Ok(()),
            Err(e) if retries(&e) => {
              log_retry(&mut call_log, trace_span, action_log_line(&e.to_string()));
            },
            Err(e) if !expired() => return Err(e),
            Err(_) => {},
          }
        }
      }))
      .await;
      match outcome {
        Err(e @ crate::error::FerriError::Aborted { .. }) => {
          call_log.push_aborted(&e);
          Err(e.with_call_log(call_log.into_vec()))
        },
        Err(e @ crate::error::FerriError::Timeout { .. }) => Err(e.with_call_log(call_log.into_vec())),
        other => other,
      }
    });
    self.frame.page().while_open(attempts).await
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parse_fill_reply_fast_paths_and_fallback() {
    assert_eq!(
      parse_fill_reply(r#"{"result":"needsinput"}"#).result.as_deref(),
      Some("needsinput")
    );
    assert_eq!(parse_fill_reply(r#"{"result":"done"}"#).result.as_deref(), Some("done"));
    assert_eq!(
      parse_fill_reply(r#"{"result":"error:notfound"}"#).result.as_deref(),
      Some("error:notfound")
    );
    let strict = parse_fill_reply(r#"{"strict":3}"#);
    assert_eq!(strict.strict, Some(3));
    let err = parse_fill_reply(r#"{"error":"Element is not an <input>"}"#);
    assert_eq!(err.error.as_deref(), Some("Element is not an <input>"));
    let retry = parse_fill_reply(r#"{"result":"error:notnon-inert"}"#);
    assert_eq!(retry.result.as_deref(), Some("error:notnon-inert"));
  }

  #[test]
  fn plain_css_selector_filters_playwright_extensions() {
    for valid in ["#i", "input", "input[name=\"email\"]", "form > input.primary"] {
      let parsed = selectors::parse(valid).expect("valid selector");
      assert_eq!(plain_css_selector(&parsed), Some(valid), "expected plain CSS: {valid}");
    }
    for non_plain in [
      "text=hello",
      "role=textbox",
      "div >> input",
      "input:visible",
      "input:has-text(\"a\")",
      "div >>> input",
    ] {
      let parsed = selectors::parse(non_plain).expect("valid selector");
      assert_eq!(
        plain_css_selector(&parsed),
        None,
        "expected non-plain fallback: {non_plain}"
      );
    }
  }

  #[test]
  fn build_utility_fill_expr_uses_inline_guard_only_for_plain_css() {
    let inline = build_utility_fill_expr(
      r##"[{"engine":"css","body":"#i"}]"##,
      Some("\"#i\""),
      true,
      "\"hi\"",
      false,
    );
    assert!(inline.contains("fd.resolveAndFill("));
    assert!(inline.contains("document.querySelectorAll(\"#i\")"));
    assert!(inline.contains("shadowRoot"));
    assert!(inline.contains("dialog:modal"));
    assert!(inline.contains("[inert]"));
    assert!(inline.contains("checkVisibility"));

    let generic = build_utility_fill_expr(r#"[{"engine":"text","body":"hi"}]"#, None, true, "\"v\"", false);
    assert!(!generic.contains("document.querySelectorAll"));
    assert!(generic.contains("fd.resolveAndFill("));
  }
}
