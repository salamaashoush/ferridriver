//! Wait-method helpers (`waitForNavigation`, `waitForRequest`,
//! `waitForResponse`, `waitForEvent`) for `PageJs`.

use std::future::Future;
use std::pin::Pin;

use ferridriver::events::{EmitterEvent, EventWait};
use rquickjs::function::Opt;
use rquickjs::promise::Promised;
use rquickjs::{Ctx, Function, IntoJs, Value};

use super::PageJs;
use super::events::{call_predicate_truthy, page_event_to_js};
use super::options::{parse_wait_for_navigation_options, parse_wait_timeout, url_value_to_matcher};
use crate::bindings::CallSite;
use crate::bindings::convert::{FerriResultCtxExt, Null, arm_now, ms_f64_to_u64};
use crate::bindings::identity::{RequestObject, ResponseObject};

/// `optionsOrPredicate` of a `waitForEvent`: a predicate, a
/// `{ predicate?, timeout? }` bag, or a bare timeout in milliseconds.
#[derive(Default)]
pub(crate) struct WaitOptions<'js> {
  timeout: Option<u64>,
  predicate: Option<Function<'js>>,
}

impl<'js> WaitOptions<'js> {
  pub(crate) fn parse(options: Opt<Value<'js>>) -> rquickjs::Result<Self> {
    let Some(value) = options.0 else {
      return Ok(Self::default());
    };
    if let Some(predicate) = value.as_function() {
      return Ok(Self {
        timeout: None,
        predicate: Some(predicate.clone()),
      });
    }
    let Some(bag) = value.as_object() else {
      return Ok(Self {
        timeout: value.as_number().map(ms_f64_to_u64),
        predicate: None,
      });
    };
    let timeout: Value<'js> = bag.get("timeout")?;
    let predicate: Value<'js> = bag.get("predicate")?;
    Ok(Self {
      timeout: timeout.as_number().map(ms_f64_to_u64),
      predicate: predicate.as_function().cloned(),
    })
  }

  /// What `wait` brings, as `object` shows it to the predicate and to the
  /// caller. The predicate runs here, on the VM's own thread.
  pub(crate) fn first<E: EmitterEvent, T: Send + 'static>(
    self,
    ctx: &Ctx<'js>,
    mut wait: EventWait<E, T>,
    object: impl Fn(T) -> rquickjs::Result<Value<'js>>,
  ) -> Pin<Box<impl Future<Output = rquickjs::Result<Value<'js>>>>> {
    Box::pin(async move {
      if let Some(timeout) = self.timeout {
        wait = wait.timeout(timeout);
      }
      let Some(predicate) = self.predicate else {
        return object(wait.await.into_js_with(ctx)?);
      };
      wait
        .first_accepted(async |event| {
          let object = object(event)?;
          let accepted = call_predicate_truthy(&predicate, object.clone(), ctx).await?;
          Ok(accepted.then_some(object))
        })
        .await
        .into_js_with(ctx)?
    })
  }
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
  ) -> Promised<impl Future<Output = rquickjs::Result<Value<'js>>> + use<'js>> {
    let page = self.inner.clone();
    // Listening starts here, before the promise is returned: the caller's
    // next statement may already send the request.
    let armed = arm_now(&ctx, || {
      let options = WaitOptions {
        timeout: parse_wait_timeout(&ctx, options)?,
        predicate: url.as_function().cloned(),
      };
      let wait = match options.predicate {
        Some(_) => page.wait_for_event(ferridriver::event::Request),
        None => page.wait_for_request(url_value_to_matcher(&ctx, url)?),
      };
      Ok((options, wait))
    });
    Promised::from(call_site.scope(async move {
      let (options, wait) = armed.map_err(|deferred| deferred.raise(&ctx))?;
      let object = |request| {
        let page = Some(page.clone());
        RequestObject { request, page }.into_js(&ctx)
      };
      options.first(&ctx, wait, object).await
    }))
  }

  pub(super) fn wait_for_response_impl<'js>(
    &self,
    call_site: CallSite,
    ctx: Ctx<'js>,
    url: &Value<'js>,
    options: Opt<Value<'js>>,
  ) -> Promised<impl Future<Output = rquickjs::Result<Value<'js>>> + use<'js>> {
    let page = self.inner.clone();
    // Listening starts here, before the promise is returned: the caller's
    // next statement may already send the request.
    let armed = arm_now(&ctx, || {
      let options = WaitOptions {
        timeout: parse_wait_timeout(&ctx, options)?,
        predicate: url.as_function().cloned(),
      };
      let wait = match options.predicate {
        Some(_) => page.wait_for_event(ferridriver::event::Response),
        None => page.wait_for_response(url_value_to_matcher(&ctx, url)?),
      };
      Ok((options, wait))
    });
    Promised::from(call_site.scope(async move {
      let (options, wait) = armed.map_err(|deferred| deferred.raise(&ctx))?;
      let object = |response| {
        let page = Some(page.clone());
        ResponseObject { response, page }.into_js(&ctx)
      };
      options.first(&ctx, wait, object).await
    }))
  }

  pub(super) fn wait_for_event_impl<'js>(
    &self,
    call_site: CallSite,
    ctx: Ctx<'js>,
    mut event: String,
    options_or_predicate: Opt<Value<'js>>,
  ) -> Promised<impl Future<Output = rquickjs::Result<Value<'js>>> + use<'js>> {
    let page = self.inner.clone();
    event.make_ascii_lowercase();
    // Listening starts here, not at the promise's first poll: the caller's
    // next statement can fire the event while nothing has polled it yet (a
    // script that ends without awaiting, a run of synchronous code).
    let wait = page.wait_for_event(event);
    let options = arm_now(&ctx, || WaitOptions::parse(options_or_predicate));
    Promised::from(call_site.scope(async move {
      let options = options.map_err(|deferred| deferred.raise(&ctx))?;
      options
        .first(&ctx, wait, |event| page_event_to_js(&ctx, &page, event))
        .await
    }))
  }
}
