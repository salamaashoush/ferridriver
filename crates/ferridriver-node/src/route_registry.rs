//! Shared NAPI route registration table for `Page` and `BrowserContext`.
//!
//! Consolidates the `route`, `routeWebSocket`, `unroute`, and `unrouteAll`
//! matcher/predicate/handler-identity bookkeeping so both bindings behave
//! identically and release `FunctionRef` handles on `unrouteAll`.

use std::sync::{Arc, Mutex};

use ferridriver::url_matcher::UrlMatcher;
use napi::Result;
use napi::bindgen_prelude::{Either, Either3, FnArgs, Function, FunctionRef, Promise, Unknown};

use crate::identity::RequestObject;
use crate::page::{JsUrl, MatcherSpec, PredReturn};
use crate::route::Route;

/// The JS handler of a route: `(route, request) => void | Promise<void>`.
pub(crate) type RouteHandlerFn<'a> = Function<'a, FnArgs<(Route, RequestObject)>, Unknown<'static>>;

/// Playwright's `RouteHandler`: ask the predicate, call the handler and wait
/// for it. The error of one that fails is left unhandled, which Node reports,
/// and a request it did not answer is aborted: a handler that blocks requests
/// does not let them through. Resolves to whether the predicate took the URL.
const ADAPTER: &str = "(handler, predicate) => async (route, request, url) => {
  try {
    if (predicate && !(await predicate(url))) return false;
    await handler(route, request);
  } catch (error) {
    await route.abort().catch(() => {});
    Promise.reject(error);
  }
  return true;
}";

type Adapter<'a> = Function<'a, FnArgs<(RouteHandlerFn<'a>, Option<Function<'a, JsUrl, PredReturn>>)>, Adapted<'a>>;
type Adapted<'a> = Function<'a, FnArgs<(Route, RequestObject, JsUrl)>, Promise<bool>>;

/// One `route` registration, for `unroute` to compare with what it is given.
struct RouteReg {
  handler_id: usize,
  handler_ref: FunctionRef<FnArgs<(Route, RequestObject)>, Unknown<'static>>,
  matcher: UrlMatcher,
  /// The predicate behind an always-true matcher.
  pred_ref: Option<FunctionRef<JsUrl, PredReturn>>,
}

/// Prepared arguments for core `route(...)`.
pub(crate) struct PreparedNapiRoute {
  /// A bad glob is for the promise to reject with.
  pub(crate) matcher: Result<UrlMatcher>,
  pub(crate) handler: ferridriver::route::RouteHandler,
  pub(crate) times: Option<u32>,
}

/// A route for the core to take away: its matcher, and which handler of it
/// unless every one goes.
pub(crate) type Unroute = (UrlMatcher, Option<usize>);

/// The routes one `Page` or `BrowserContext` registered from JS.
pub(crate) struct RouteRegistry {
  routes: Mutex<Vec<RouteReg>>,
}

impl RouteRegistry {
  pub(crate) fn new() -> Self {
    Self {
      routes: Mutex::new(Vec::new()),
    }
  }

  fn routes(&self) -> std::sync::MutexGuard<'_, Vec<RouteReg>> {
    self.routes.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  /// Build the matcher and threadsafe route handler, recording handler
  /// and predicate JS references for later `unroute`.
  pub(crate) fn prepare_route(
    &self,
    env: napi::Env,
    page: Option<&ferridriver::Page>,
    url: Either3<String, crate::types::JsRegExpLike, Function<'_, JsUrl, PredReturn>>,
    handler: RouteHandlerFn<'_>,
    options: Option<crate::types::RouteOptions>,
  ) -> Result<PreparedNapiRoute> {
    let handler_ref = handler.create_ref()?;
    let (matcher, predicate) = match url {
      Either3::A(glob) => (MatcherSpec::Glob(glob).build(), None),
      Either3::B(re) => {
        let regex = MatcherSpec::Regex {
          source: re.source,
          flags: re.flags,
        };
        (regex.build(), None)
      },
      Either3::C(predicate) => (Ok(UrlMatcher::predicate(|_| true)), Some(predicate)),
    };
    let pred_ref = predicate.as_ref().map(Function::create_ref).transpose()?;
    let adapt: Adapter<'_> = env.run_script(ADAPTER)?;
    let adapted = adapt.call((handler, predicate).into())?;
    let tsfn = Arc::new(
      adapted
        .build_threadsafe_function()
        .callee_handled::<false>()
        .weak::<true>()
        .max_queue_size::<0>()
        .build()?,
    );
    let page = page.cloned();
    let handler: ferridriver::route::RouteHandler = Arc::new(move |route| {
      let tsfn = Arc::clone(&tsfn);
      let page = page.clone();
      tokio::spawn(async move {
        let request = route.network_request();
        let shared = Arc::new(Mutex::new(Some(route)));
        let args = FnArgs::from((
          Route::new(Arc::clone(&shared), request.clone(), page.clone()),
          RequestObject {
            request: request.clone(),
            page,
          },
          JsUrl::new(request.url().to_string()),
        ));
        let taken = match tsfn.call_async(args).await {
          Ok(taken) => taken.await.unwrap_or(true),
          Err(_) => true,
        };
        if !taken && let Some(route) = crate::route::take(&shared) {
          route.reject_as_unmatched();
        }
      });
    });

    if let Ok(matcher) = &matcher {
      self.routes().push(RouteReg {
        handler_id: ferridriver::route::route_handler_id(&handler),
        handler_ref,
        matcher: matcher.clone(),
        pred_ref,
      });
    }
    Ok(PreparedNapiRoute {
      matcher,
      handler,
      times: options.and_then(|o| o.times_u32()),
    })
  }

  /// Build a core WebSocket route matcher and threadsafe handler.
  pub(crate) fn prepare_ws_route(
    url: Either<String, crate::types::JsRegExpLike>,
    handler: &Function<'_, crate::web_socket_route::WebSocketRouteArg, ()>,
  ) -> Result<(
    ferridriver::url_matcher::UrlMatcher,
    ferridriver::web_socket_route::WsHandler,
  )> {
    let matcher = match url {
      Either::A(glob) => ferridriver::url_matcher::UrlMatcher::glob(glob).map_err(crate::error::to_napi)?,
      Either::B(re) => {
        ferridriver::url_matcher::UrlMatcher::regex_from_source(&re.source, re.flags.as_deref().unwrap_or(""))
          .map_err(crate::error::to_napi)?
      },
    };
    let rust_handler = crate::web_socket_route::build_ws_handler(handler)?;
    Ok((matcher, rust_handler))
  }

  /// Forget the routes `unroute(url, handler?)` names, and answer with what
  /// the core is to take away: every one whose url and, when given, whose
  /// handler are those, as Playwright's `unroute` filters.
  pub(crate) fn prepare_unroute(
    &self,
    env: napi::Env,
    url: Either3<String, crate::types::JsRegExpLike, Function<'_, JsUrl, PredReturn>>,
    handler: Option<&RouteHandlerFn<'_>>,
  ) -> Result<Vec<Unroute>> {
    let (matcher, predicate) = match url {
      Either3::A(glob) => (Some(MatcherSpec::Glob(glob).build()?), None),
      Either3::B(re) => {
        let regex = MatcherSpec::Regex {
          source: re.source,
          flags: re.flags,
        };
        (Some(regex.build()?), None)
      },
      Either3::C(predicate) => (None, Some(predicate.create_ref()?)),
    };
    let handler = handler.map(Function::create_ref).transpose()?;
    let mut routes = Vec::new();
    let mut kept = Vec::new();
    let mut registered = self.routes();
    for route in registered.drain(..) {
      let of_url = match (&route.pred_ref, &predicate) {
        (Some(saved), Some(given)) => env.strict_equals(saved.borrow_back(&env)?, given.borrow_back(&env)?)?,
        (None, None) => matcher
          .as_ref()
          .is_some_and(|matcher| route.matcher.equivalent(matcher)),
        _ => false,
      };
      let of_handler = match &handler {
        Some(given) => env.strict_equals(route.handler_ref.borrow_back(&env)?, given.borrow_back(&env)?)?,
        None => true,
      };
      if of_url && of_handler {
        routes.push((route.matcher, Some(route.handler_id)));
      } else {
        kept.push(route);
      }
    }
    *registered = kept;
    // One nobody registered through this object may have the url too.
    if handler.is_none()
      && let Some(matcher) = matcher
    {
      routes.push((matcher, None));
    }
    Ok(routes)
  }

  /// Drop all tracked handler and predicate `FunctionRef`s (for `unrouteAll`).
  pub(crate) fn clear(&self) {
    self.routes().clear();
  }
}
