//! Wait-method helpers (`waitForNavigation`, `waitForRequest`,
//! `waitForResponse`, `waitForEvent`) for `PageJs`.

use std::future::Future;
use std::pin::Pin;

use rquickjs::function::Opt;
use rquickjs::promise::Promised;
use rquickjs::{Ctx, Function, Value};

use super::PageJs;
use super::events::{call_predicate_truthy, page_event_to_js, wait_request_predicate, wait_response_predicate};
use super::options::{parse_wait_for_navigation_options, parse_wait_timeout, url_value_to_matcher};
use crate::bindings::CallSite;
use crate::bindings::convert::{FerriResultCtxExt, Null, arm_now, ms_f64_to_u64};
use crate::bindings::identity::{RequestObject, ResponseObject};

type Pending<T> = Pin<Box<dyn Future<Output = ferridriver::Result<T>> + Send>>;

/// A `waitForRequest` / `waitForResponse` armed at the call: a JS
/// predicate over the page's events, or the core wait for a URL.
enum NetworkWait<'js, T> {
  Predicate(
    ferridriver::EventSubscription<ferridriver::events::PageEvent>,
    Function<'js>,
  ),
  Matched(Pending<T>),
}

impl PageJs {
  pub(super) fn wait_for_navigation_impl<'js>(
    &self,
    call_site: CallSite,
    ctx: Ctx<'js>,
    options: &Opt<Value<'js>>,
  ) -> Promised<impl Future<Output = rquickjs::Result<Null<ResponseObject>>> + use<'js>> {
    // Listening from the call: the navigation is usually started before
    // the promise is first awaited.
    let navigation = self.inner.wait_for_navigation();
    let opts = arm_now(&ctx, || parse_wait_for_navigation_options(&ctx, options));
    let page = self.inner.clone();
    Promised::from(call_site.scope(async move {
      let opts = opts.map_err(|deferred| deferred.raise(&ctx))?;
      let response = navigation.options(opts).await.into_js_with(&ctx)?;
      Ok(Null(response.map(|response| ResponseObject {
        response,
        page: Some(page),
      })))
    }))
  }

  pub(super) fn wait_for_request_impl<'js>(
    &self,
    call_site: CallSite,
    ctx: Ctx<'js>,
    url: &Value<'js>,
    options: Opt<Value<'js>>,
  ) -> Promised<impl Future<Output = rquickjs::Result<RequestObject>> + use<'js>> {
    let page = self.inner.clone();
    // Listening starts here, before the promise is returned: the caller's
    // next statement may already send the request.
    let wait = arm_now(&ctx, || {
      let timeout = parse_wait_timeout(&ctx, options)?;
      let wait = if let Some(pred) = url.as_function() {
        NetworkWait::Predicate(page.events().subscribe(), pred.clone())
      } else {
        let wait = page.wait_for_request(url_value_to_matcher(&ctx, url)?);
        NetworkWait::Matched(match timeout {
          Some(timeout) => wait.timeout(timeout).into_future(),
          None => wait.into_future(),
        })
      };
      Ok((timeout, wait))
    });
    Promised::from(call_site.scope(async move {
      let (timeout, wait) = wait.map_err(|deferred| deferred.raise(&ctx))?;
      match wait {
        NetworkWait::Predicate(rx, pred) => {
          let t = timeout.unwrap_or_else(|| page.default_timeout());
          wait_request_predicate(ctx.clone(), page, rx, pred, t).await
        },
        NetworkWait::Matched(request) => Ok(RequestObject {
          request: request.await.into_js_with(&ctx)?,
          page: Some(page),
        }),
      }
    }))
  }

  pub(super) fn wait_for_response_impl<'js>(
    &self,
    call_site: CallSite,
    ctx: Ctx<'js>,
    url: &Value<'js>,
    options: Opt<Value<'js>>,
  ) -> Promised<impl Future<Output = rquickjs::Result<ResponseObject>> + use<'js>> {
    let page = self.inner.clone();
    let wait = arm_now(&ctx, || {
      let timeout = parse_wait_timeout(&ctx, options)?;
      let wait = if let Some(pred) = url.as_function() {
        NetworkWait::Predicate(page.events().subscribe(), pred.clone())
      } else {
        let wait = page.wait_for_response(url_value_to_matcher(&ctx, url)?);
        NetworkWait::Matched(match timeout {
          Some(timeout) => wait.timeout(timeout).into_future(),
          None => wait.into_future(),
        })
      };
      Ok((timeout, wait))
    });
    Promised::from(call_site.scope(async move {
      let (timeout, wait) = wait.map_err(|deferred| deferred.raise(&ctx))?;
      match wait {
        NetworkWait::Predicate(rx, pred) => {
          let t = timeout.unwrap_or_else(|| page.default_timeout());
          wait_response_predicate(ctx.clone(), page, rx, pred, t).await
        },
        NetworkWait::Matched(response) => Ok(ResponseObject {
          response: response.await.into_js_with(&ctx)?,
          page: Some(page),
        }),
      }
    }))
  }

  pub(super) fn wait_for_event_impl<'js>(
    &self,
    call_site: CallSite,
    ctx: Ctx<'js>,
    event: String,
    options_or_predicate: Opt<Value<'js>>,
  ) -> Promised<impl Future<Output = rquickjs::Result<Value<'js>>> + use<'js>> {
    let page = self.inner.clone();
    let mut event = event;
    event.make_ascii_lowercase();
    let options = arm_now(&ctx, || {
      let mut timeout_ms: Option<f64> = None;
      let mut predicate: Option<Function<'js>> = None;
      if let Some(v) = options_or_predicate.0 {
        if let Some(n) = v.as_number() {
          timeout_ms = Some(n);
        } else if let Some(f) = v.as_function() {
          predicate = Some(f.clone());
        } else if let Some(obj) = v.as_object() {
          let t: Value<'js> = obj.get("timeout")?;
          timeout_ms = t.as_number();
          let p: Value<'js> = obj.get("predicate")?;
          predicate = p.as_function().cloned();
        }
      }
      Ok((timeout_ms, predicate))
    });
    // Listening starts here, not at the promise's first poll: the caller's
    // next statement can fire the event while nothing has polled it yet (a
    // script that ends without awaiting, a run of synchronous code).
    let armed = options.map(|(timeout_ms, predicate)| {
      let mut wait = page.wait_for_event(event);
      if let Some(timeout) = timeout_ms {
        wait = wait.timeout(ms_f64_to_u64(timeout));
      }
      (wait, predicate)
    });

    Promised::from(call_site.scope(async move {
      let (wait, predicate) = armed.map_err(|deferred| deferred.raise(&ctx))?;
      let Some(pred) = predicate else {
        return page_event_to_js(&ctx, &page, wait.await.into_js_with(&ctx)?);
      };
      wait
        .first_accepted(async |ev| {
          let arg = page_event_to_js(&ctx, &page, ev)?;
          Ok(call_predicate_truthy(&pred, arg.clone(), &ctx).await?.then_some(arg))
        })
        .await
        .into_js_with(&ctx)?
    }))
  }
}
