//! The mock routes mounted in each context.

use std::cell::RefCell;
use std::sync::Arc;

use ferridriver::context::BrowserContext;
use ferridriver::mock::MockRouter;
use rquickjs::{Ctx, JsLifetime, Value};

use super::MockRouteHandleJs;
use crate::bindings::convert::{FerriResultCtxExt, json_to_js, throw_named};

struct MountedMock {
  id: u64,
  context: Option<BrowserContext>,
  router: Arc<MockRouter>,
  disposable: Arc<ferridriver::Disposable>,
}

impl MountedMock {
  fn is_in(&self, context: &BrowserContext) -> bool {
    self.context.as_ref().is_none_or(|own| own.is_same_context(context))
  }
}

#[derive(Default)]
struct ActiveMockRoutes {
  next_id: u64,
  mounted: Vec<MountedMock>,
}

/// Per-realm registry of active `MockRouter`s mounted via `context.routeMock`
/// or `page.routeMock`, backing `context.activeMocks()` and
/// `await context.clearMocks()`.
#[derive(JsLifetime)]
struct MockRoutesUd(RefCell<ActiveMockRoutes>);

fn ensure_mock_routes(ctx: &Ctx<'_>) {
  if ctx.userdata::<MockRoutesUd>().is_none() {
    let _ = ctx.store_userdata(MockRoutesUd(RefCell::new(ActiveMockRoutes::default())));
  }
}

/// Track a newly mounted `(router, disposable)` pair in the realm's active mock
/// registry and return its [`MockRouteHandleJs`].
pub(crate) fn register_mounted_mock(
  ctx: &Ctx<'_>,
  context: Option<BrowserContext>,
  router: Arc<MockRouter>,
  disposable: ferridriver::Disposable,
) -> MockRouteHandleJs {
  ensure_mock_routes(ctx);
  let disposable = Arc::new(disposable);
  let id = ctx.userdata::<MockRoutesUd>().map_or(0, |ud| {
    let mut state = ud.0.borrow_mut();
    state
      .mounted
      .retain(|entry| entry.context.as_ref().is_none_or(|context| !context.is_closed()));
    state.next_id = state.next_id.saturating_add(1);
    let id = state.next_id;
    state.mounted.push(MountedMock {
      id,
      context,
      router: Arc::clone(&router),
      disposable: Arc::clone(&disposable),
    });
    id
  });
  MockRouteHandleJs { id, router, disposable }
}

pub(super) fn unregister_mounted_mock(ctx: &Ctx<'_>, id: u64) {
  if id == 0 {
    return;
  }
  if let Some(ud) = ctx.userdata::<MockRoutesUd>() {
    ud.0.borrow_mut().mounted.retain(|entry| entry.id != id);
  }
}

/// Snapshot all active mock routers mounted in `context` for
/// `context.activeMocks()`: returns an array of `{ mockCount, stats, coverage }`.
pub(crate) fn active_mocks_js<'js>(ctx: &Ctx<'js>, context: &BrowserContext) -> rquickjs::Result<Value<'js>> {
  let routers: Vec<Arc<MockRouter>> = ctx.userdata::<MockRoutesUd>().map_or_else(Vec::new, |ud| {
    ud.0
      .borrow()
      .mounted
      .iter()
      .filter(|entry| entry.is_in(context))
      .map(|entry| Arc::clone(&entry.router))
      .collect()
  });
  let items: Vec<serde_json::Value> = routers
    .iter()
    .map(|router| {
      Ok(serde_json::json!({
        "mockCount": router.mock_count(),
        "stats": serde_json::to_value(router.stats())
          .map_err(|e| throw_named(ctx, "Error", format!("serialize mock stats: {e}")))?,
        "coverage": serde_json::to_value(router.coverage())
          .map_err(|e| throw_named(ctx, "Error", format!("serialize mock coverage: {e}")))?,
      }))
    })
    .collect::<rquickjs::Result<Vec<_>>>()?;
  json_to_js(ctx, &serde_json::Value::Array(items))
}

/// Dispose every active mock router mounted in `context` and clear any
/// pending `ferrimock` JS handler registrations, returning the count disposed.
pub(crate) async fn clear_mocks_js(ctx: &Ctx<'_>, context: &BrowserContext) -> rquickjs::Result<usize> {
  let mounted: Vec<MountedMock> = ctx.userdata::<MockRoutesUd>().map_or_else(Vec::new, |ud| {
    ud.0
      .borrow_mut()
      .mounted
      .extract_if(.., |entry| entry.is_in(context))
      .collect()
  });
  ferrimock::scripting::clear_registered_mocks(ctx).map_err(|e| {
    throw_named(
      ctx,
      "Error",
      format!("failed to clear registered ferrimock handlers: {e}"),
    )
  })?;
  let count = mounted.len();
  let mut first_err = None;
  for entry in mounted {
    if let Err(err) = entry.disposable.dispose().await
      && first_err.is_none()
    {
      first_err = Some(err);
    }
  }
  if let Some(err) = first_err {
    return Err(err).into_js_with(ctx);
  }
  Ok(count)
}
