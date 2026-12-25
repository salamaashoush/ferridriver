//! Shared cross-task routing and exposed-binding helpers for `PageJs` and
//! `BrowserContextJs`.

use std::sync::Arc;

use rquickjs::function::Opt;
use rquickjs::{Ctx, Function, Value};

use super::callbacks::{PageCallbacks, RouteOwner, SavedCallback, with_page_callbacks};
use super::events::call_predicate_truthy;
use super::options::{parse_route_times, parse_unroute_behavior, url_value_to_matcher};
use crate::bindings::identity::RequestObject;
use crate::bindings::listeners::Emitter;
use crate::bindings::network::{RouteJs, SharedRoute, take_route};

/// Ask the predicate, if the route has one, and call the handler with the
/// route and its request, as Playwright's `RouteHandler` does.
async fn run_handler<'js>(
  ctx: &Ctx<'js>,
  id: u64,
  has_predicate: bool,
  route: &SharedRoute,
  request: ferridriver::network::Request,
  page: Option<ferridriver::Page>,
) -> rquickjs::Result<()> {
  let registered = with_page_callbacks(ctx, |r| {
    let handler = r.get_route_handler(id)?;
    let predicate = if has_predicate {
      Some(r.get_route_pred(id)?)
    } else {
      None
    };
    Some((handler, predicate))
  })?;
  let Some((handler, predicate)) = registered else {
    // Unrouted while the request was on its way here.
    if let Some(route) = take_route(route) {
      route.reject_as_unmatched();
    }
    return Ok(());
  };
  if let Some(predicate) = predicate {
    let predicate = predicate.restore(ctx)?;
    let url_ctor: rquickjs::function::Constructor<'js> = ctx.globals().get("URL")?;
    let url: Value<'js> = url_ctor.construct((request.url(),))?;
    if !call_predicate_truthy(&predicate, url, ctx).await? {
      if let Some(route) = take_route(route) {
        route.reject_as_unmatched();
      }
      return Ok(());
    }
  }
  let route = RouteJs::new(Arc::clone(route), request.clone(), page.clone());
  let route = rquickjs::Class::instance(ctx.clone(), route)?;
  let _: Value<'js> = handler
    .call_bracketed_async(ctx, (route, RequestObject { request, page }))
    .await?;
  Ok(())
}

/// Prepared core arguments for `page.route` / `context.route`.
pub(crate) struct PreparedRoute {
  pub(crate) matcher: ferridriver::url_matcher::UrlMatcher,
  pub(crate) handler: ferridriver::route::RouteHandler,
  pub(crate) times: Option<u32>,
}

/// A route for the core to take away: its matcher, and which handler of it
/// unless every one goes.
pub(crate) type Unroute = (ferridriver::url_matcher::UrlMatcher, Option<usize>);

/// Snapshot the JS route handler (and optional JS predicate), register them
/// under `owner`, and build the cross-task [`ferridriver::route::RouteHandler`].
///
/// Must run synchronously on the caller's stack before returning the `Promised`
/// future so `SavedCallback::save` captures the registrar's active grants.
pub(crate) fn prepare_route<'js>(
  ctx: &Ctx<'js>,
  vm: ferrijs::VmHandle,
  owner: RouteOwner,
  page: Option<&ferridriver::Page>,
  url: &Value<'js>,
  handler: Function<'js>,
  options: &Opt<Value<'js>>,
) -> rquickjs::Result<PreparedRoute> {
  let times = parse_route_times(options)?;
  let id = with_page_callbacks(ctx, PageCallbacks::next_route_id)?;
  let saved_handler = SavedCallback::save(ctx, handler);

  // A JS predicate is `!Send` and core matches on the backend recv task,
  // so it cannot ride `UrlMatcher::Predicate`. Register an always-true
  // matcher with unique `Arc` identity (lets `unroute(fn)` drop exactly it
  // via `Arc::ptr_eq`); evaluate the predicate in the dispatch bridge and
  // reject as unmatched on falsy.
  let has_predicate = url.as_function().is_some();
  let (matcher, saved_pred) = match url.as_function() {
    Some(pred) => (
      ferridriver::url_matcher::UrlMatcher::predicate(|_| true),
      Some(SavedCallback::save(ctx, pred.clone())),
    ),
    None => (url_value_to_matcher(ctx, url)?, None),
  };

  let handler_page = page.cloned();
  let emitter = match &owner {
    RouteOwner::Page(id) => Emitter::Page(*id),
    RouteOwner::Context(name) => Emitter::Context(name.clone()),
  };
  let rust_handler: ferridriver::route::RouteHandler = Arc::new(move |route| {
    let vm = vm.clone();
    let page = handler_page.clone();
    let emitter = emitter.clone();
    tokio::spawn(async move {
      let _: Result<(), crate::error::ScriptError> = crate::vm_with!(vm => |ctx| {
        let request = route.request();
        let route: SharedRoute = Arc::new(std::sync::Mutex::new(Some(route)));
        if let Err(error) = run_handler(&ctx, id, has_predicate, &route, request, page).await {
          // Playwright leaves the request pending where nobody listens for the
          // error, and aborts it otherwise. It is never let through.
          if let Some(route) = take_route(&route) {
            route.answer(ferridriver::route::AbortReason::Failed);
          }
          crate::bindings::listeners::fail(&ctx, &emitter, "route", &error);
        }
      })
      .await;
    });
  });

  // AFTER the core handler exists: its `Arc` identity is what
  // `unroute(url, handler)` names, so the registry remembers it alongside
  // the JS function the caller passed.
  let handler_id = ferridriver::route::route_handler_id(&rust_handler);
  with_page_callbacks(ctx, |r| {
    r.insert_route(id, owner, saved_handler, handler_id, saved_pred, matcher.clone());
  })?;

  Ok(PreparedRoute {
    matcher,
    handler: rust_handler,
    times,
  })
}

/// Snapshot the JS WebSocket route handler, register it under `owner`, and
/// build the core matcher + handler pair.
pub(crate) fn prepare_ws_route<'js>(
  ctx: &Ctx<'js>,
  vm: ferrijs::VmHandle,
  owner: RouteOwner,
  url: &Value<'js>,
  handler: Function<'js>,
) -> rquickjs::Result<(
  ferridriver::url_matcher::UrlMatcher,
  ferridriver::web_socket_route::WsHandler,
)> {
  let matcher = url_value_to_matcher(ctx, url)?;
  let handler_id = with_page_callbacks(ctx, PageCallbacks::next_route_id)?;
  let saved = SavedCallback::save(ctx, handler);
  with_page_callbacks(ctx, |r| r.insert_ws_callback(handler_id, owner.clone(), saved))?;
  let rust_handler = crate::bindings::web_socket_route::build_ws_route_handler(vm, handler_id, owner);
  Ok((matcher, rust_handler))
}

/// Forget the routes of `owner` that `unroute(url, handler?)` names, and
/// answer with what the core is to take away: every one whose url and, when
/// given, whose handler are those, as Playwright's `unroute` filters.
pub(crate) fn prepare_unroute<'js>(
  ctx: &Ctx<'js>,
  owner: &RouteOwner,
  url: &Value<'js>,
  handler: &Opt<Value<'js>>,
) -> rquickjs::Result<Vec<Unroute>> {
  let handler = handler.0.as_ref().and_then(Value::as_function);
  let predicate = url.as_function();
  let matcher = match predicate {
    Some(_) => None,
    None => Some(url_value_to_matcher(ctx, url)?),
  };
  let is = |saved: &SavedCallback, given: &Function<'js>| -> rquickjs::Result<bool> {
    Ok(saved.restore(ctx)?.as_value() == given.as_value())
  };
  let mut routes: Vec<Unroute> = Vec::new();
  for route in with_page_callbacks(ctx, |r| r.routes_for_owner(owner))? {
    let of_url = match (&route.pred, predicate) {
      (Some(saved), Some(given)) => is(saved, given)?,
      (None, None) => matcher
        .as_ref()
        .is_some_and(|matcher| route.matcher.equivalent(matcher)),
      _ => false,
    };
    if of_url && handler.map_or(Ok(true), |given| is(&route.handler, given))? {
      with_page_callbacks(ctx, |r| r.remove_route(route.id))?;
      routes.push((route.matcher, Some(route.handler_id)));
    }
  }
  // One nobody registered from script may have the url too.
  if handler.is_none()
    && let Some(matcher) = matcher
  {
    routes.push((matcher, None));
  }
  Ok(routes)
}

/// Parse `{ behavior?: 'wait' | 'ignoreErrors' | 'default' }` for `unrouteAll`.
pub(crate) fn parse_unroute_all_behavior<'js>(
  ctx: &Ctx<'js>,
  options: Opt<Value<'js>>,
) -> rquickjs::Result<Option<ferridriver::options::UnrouteBehavior>> {
  match options.0.and_then(Value::into_object) {
    Some(obj) => match obj.get::<_, Option<String>>("behavior")? {
      Some(b) => Ok(Some(parse_unroute_behavior(ctx, &b)?)),
      None => Ok(None),
    },
    None => Ok(None),
  }
}
