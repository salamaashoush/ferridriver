//! Fixture system: dependency-injected, scoped, auto-teardown.
//!
//! Built-in fixtures: `browser` (worker scope), `context` (test scope), `page` (test scope).
//! Custom fixtures can depend on built-ins and each other, forming a DAG.
//!
//! Uses lock-free `DashMap` for fixture values — zero contention on concurrent reads.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use rustc_hash::{FxHashMap, FxHashSet};

use ferridriver::Browser;
use ferridriver::options::LaunchPlan;
use ferridriver::state::{BrowserState, ConnectMode};

use crate::config::BrowserConfig;

// ── Types ──

pub use ferrijs_test::fixture::FixtureScope;

/// Type-erased fixture value stored in the pool.
type ArcValue = Arc<dyn Any + Send + Sync>;

/// What an erased value is called, for the error a wrong request gets.
/// `Any` keeps a type's id but not its name.
static TYPE_NAMES: std::sync::LazyLock<DashMap<std::any::TypeId, &'static str>> =
  std::sync::LazyLock::new(DashMap::new);

/// Erase a fixture value's type, remembering its name.
#[must_use]
pub fn erase<T: Any + Send + Sync>(value: Arc<T>) -> ArcValue {
  TYPE_NAMES
    .entry(std::any::TypeId::of::<T>())
    .or_insert_with(std::any::type_name::<T>);
  value
}

fn downcast<T: Any + Send + Sync>(name: &str, value: ArcValue) -> ferridriver::error::Result<Arc<T>> {
  value.downcast::<T>().map_err(|value| {
    let requested = std::any::type_name::<T>();
    let actual = TYPE_NAMES.get(&value.as_ref().type_id());
    let actual = actual.as_deref().copied().unwrap_or("another type");
    ferridriver::FerriError::backend(format!(
      "fixture '{name}' is a `{actual}`, but it was requested as a `{requested}`"
    ))
  })
}

/// Async setup function: receives the `FixturePool` (to resolve deps), returns the value.
pub type SetupFn =
  Arc<dyn Fn(FixturePool) -> Pin<Box<dyn Future<Output = ferridriver::error::Result<ArcValue>> + Send>> + Send + Sync>;

/// Async teardown function: receives the Arc value to clean up.
type TeardownFuture = Pin<Box<dyn Future<Output = ferridriver::Result<()>> + Send>>;
pub type TeardownFn = Arc<dyn Fn(ArcValue) -> TeardownFuture + Send + Sync>;

struct Teardown {
  name: String,
  value: ArcValue,
  callback: TeardownFn,
  pending: tokio::sync::Mutex<Option<TeardownFuture>>,
}

/// A fixture value paired with an optional teardown, returned from
/// `#[fixture]` bodies that need cleanup when their scope ends:
///
/// ```ignore
/// #[fixture(scope = "worker")]
/// async fn db(_ctx: TestContext) -> ferridriver_test::Result<Fixture<DbHandle>> {
///     let db = DbHandle::connect().await?;
///     Ok(Fixture::new(db).on_teardown(|db| async move { db.drop_schema().await; }))
/// }
/// ```
///
/// The teardown receives the shared `Arc<T>` when the fixture's scope
/// tears down (reverse setup order, like Playwright fixture cleanup).
pub struct Fixture<T> {
  value: T,
  teardown: Option<FixtureTeardown<T>>,
}

type FixtureTeardown<T> =
  Box<dyn FnOnce(Arc<T>) -> Pin<Box<dyn Future<Output = ferridriver::Result<()>> + Send>> + Send>;

impl<T: Any + Send + Sync> Fixture<T> {
  pub fn new(value: T) -> Self {
    Self { value, teardown: None }
  }

  /// Attach an async teardown, run when the fixture's scope ends.
  #[must_use]
  pub fn on_teardown<F, Fut>(mut self, teardown: F) -> Self
  where
    F: FnOnce(Arc<T>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
  {
    self.teardown = Some(Box::new(move |value| {
      Box::pin(async move {
        teardown(value).await;
        Ok(())
      })
    }));
    self
  }

  /// Attach a fallible async teardown, run when the fixture's scope ends.
  /// Any returned error fails the test (for test-scoped fixtures) or the
  /// run (for worker/global fixtures) while still allowing deeper fixtures
  /// to tear down in LIFO order.
  #[must_use]
  pub fn on_teardown_result<F, Fut, E>(mut self, teardown: F) -> Self
  where
    F: FnOnce(Arc<T>) -> Fut + Send + 'static,
    Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
  {
    self.teardown = Some(Box::new(move |value| {
      Box::pin(async move {
        teardown(value)
          .await
          .map_err(|err| ferridriver::FerriError::backend(err.to_string()))
      })
    }));
    self
  }

  /// Split into the value and a pool-registrable teardown. Consumed by
  /// the `#[fixture]` macro expansion.
  #[must_use]
  pub fn into_parts(self) -> (T, Option<TeardownFn>) {
    let teardown = self.teardown.map(|f| {
      let cell = std::sync::Mutex::new(Some(f));
      Arc::new(move |value: ArcValue| -> TeardownFuture {
        let f = cell.lock().ok().and_then(|mut guard| guard.take());
        match (f, value.downcast::<T>()) {
          (Some(f), Ok(typed)) => f(typed),
          _ => Box::pin(async {
            Err(ferridriver::FerriError::backend(
              "fixture teardown was consumed or received the wrong value type",
            ))
          }),
        }
      }) as TeardownFn
    });
    (self.value, teardown)
  }
}

impl<T: Any + Send + Sync> From<T> for Fixture<T> {
  fn from(value: T) -> Self {
    Self::new(value)
  }
}

/// Definition of a fixture.
#[derive(Clone)]
pub struct FixtureDef {
  pub name: String,
  pub scope: FixtureScope,
  /// Names of fixtures this one depends on.
  pub dependencies: Vec<String>,
  pub setup: SetupFn,
  pub teardown: Option<TeardownFn>,
  /// Timeout for setup.
  pub timeout: Duration,
  /// Playwright `auto: true` semantic — the fixture must resolve for
  /// every test (and every hook at the matching scope) regardless of
  /// whether the body asks for it. The worker enumerates all auto
  /// fixtures at scope-entry time and resolves them before the test
  /// body runs.
  pub auto: bool,
}

// ── Fixture Pool ──

/// Runtime cache of instantiated fixtures with scoped lifecycle management.
///
/// Uses lock-free `DashMap` for fixture values — concurrent reads never block.
/// Each scope level (global, worker, test) has its own pool instance.
/// Child pools inherit from parent pools for cross-scope fixture access.
#[derive(Clone)]
pub struct FixturePool {
  inner: Arc<FixturePoolInner>,
}

struct FixturePoolInner {
  /// Cached fixture values — lock-free concurrent map.
  values: DashMap<String, ArcValue>,
  /// Per-fixture setup locks so concurrent workers resolving the same
  /// `Global` (or `Worker`) fixture never initialize it twice.
  setup_locks: DashMap<String, Arc<tokio::sync::Mutex<()>>>,
  /// Fixture definitions (shared reference).
  defs: Arc<FxHashMap<String, FixtureDef>>,
  /// Fixture names registered directly on this pool (as opposed to
  /// inherited from `parent`). Used when `delegate_same_scope` is true so
  /// a suite overlay delegates worker fixtures to its parent worker pool
  /// while keeping its own suite-local overrides (`browser`/`context`/`page`).
  local_defs: FxHashSet<String>,
  /// When true, a fixture whose scope equals this pool's scope and is not
  /// in `local_defs` delegates to `parent` when `parent` has the same scope.
  delegate_same_scope: bool,
  /// The same definitions as the workspace's one fixture graph sees
  /// them, so ordering, cycles, auto fixtures and the scope rule are
  /// decided by `fixture_graph` here exactly as they are for a JS
  /// `test.extend` chain or a BDD scenario.
  slots: Arc<[crate::fixture_graph::FixtureSlot]>,
  /// Teardown stack: LIFO order for cleanup. `std::sync::Mutex` — only locked briefly.
  teardown_stack: std::sync::Mutex<Vec<Arc<Teardown>>>,
  teardown_lock: tokio::sync::Mutex<()>,
  /// What failed so far, kept past a [`FixturePool::teardown_all`] that is
  /// cancelled.
  teardown_errors: std::sync::Mutex<Vec<String>>,
  /// Parent pool (for cross-scope access).
  parent: Option<FixturePool>,
  /// This pool's scope.
  scope: FixtureScope,
}

impl FixturePool {
  /// Create a new root fixture pool.
  #[must_use]
  pub fn new(defs: FxHashMap<String, FixtureDef>, scope: FixtureScope) -> Self {
    let slots: Arc<[_]> = slots_of(&defs).into();
    let local_defs: FxHashSet<String> = defs.keys().cloned().collect();
    Self {
      inner: Arc::new(FixturePoolInner {
        values: DashMap::new(),
        setup_locks: DashMap::new(),
        defs: Arc::new(defs),
        local_defs,
        delegate_same_scope: false,
        slots,
        teardown_stack: std::sync::Mutex::new(Vec::new()),
        teardown_lock: tokio::sync::Mutex::new(()),
        teardown_errors: std::sync::Mutex::new(Vec::new()),
        parent: None,
        scope,
      }),
    }
  }

  /// This pool's own lifecycle scope.
  #[must_use]
  pub fn scope(&self) -> FixtureScope {
    self.inner.scope
  }

  /// Create a child pool that inherits parent fixtures for cross-scope access.
  #[must_use]
  pub fn child(&self, scope: FixtureScope) -> Self {
    Self {
      inner: Arc::new(FixturePoolInner {
        values: DashMap::new(),
        setup_locks: DashMap::new(),
        defs: Arc::clone(&self.inner.defs),
        local_defs: FxHashSet::default(),
        delegate_same_scope: false,
        slots: Arc::clone(&self.inner.slots),
        teardown_stack: std::sync::Mutex::new(Vec::new()),
        teardown_lock: tokio::sync::Mutex::new(()),
        teardown_errors: std::sync::Mutex::new(Vec::new()),
        parent: Some(self.clone()),
        scope,
      }),
    }
  }

  /// Register a teardown to run when this pool's scope ends (reverse
  /// registration order). The `#[fixture]` macro calls this for
  /// [`Fixture`]-returning bodies; the teardown retains this exact value
  /// even if its cache entry is replaced before cleanup starts.
  pub fn register_teardown(&self, name: &str, value: ArcValue, teardown: TeardownFn) {
    let mut stack = self
      .inner
      .teardown_stack
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    stack.push(Arc::new(Teardown {
      name: name.to_string(),
      value,
      callback: teardown,
      pending: tokio::sync::Mutex::new(None),
    }));
  }

  /// Create a child pool with additional or overridden fixture definitions.
  ///
  /// This is the core building block for per-test fixture graphs: worker/global
  /// fixtures live in the parent pool, while test-scoped fixtures can be
  /// specialized for a single test execution without mutating shared state.
  #[must_use]
  pub fn child_with_defs(&self, defs: FxHashMap<String, FixtureDef>, scope: FixtureScope) -> Self {
    let local_defs: FxHashSet<String> = defs.keys().cloned().collect();
    let mut merged = (*self.inner.defs).clone();
    merged.extend(defs);
    let slots: Arc<[_]> = slots_of(&merged).into();
    Self {
      inner: Arc::new(FixturePoolInner {
        values: DashMap::new(),
        setup_locks: DashMap::new(),
        defs: Arc::new(merged),
        local_defs,
        delegate_same_scope: false,
        slots,
        teardown_stack: std::sync::Mutex::new(Vec::new()),
        teardown_lock: tokio::sync::Mutex::new(()),
        teardown_errors: std::sync::Mutex::new(Vec::new()),
        parent: Some(self.clone()),
        scope,
      }),
    }
  }

  /// Like [`Self::child_with_defs`], but delegates non-local fixtures of the
  /// same scope to `self`. Used for suite-hook pools (`beforeAll` / `afterAll`)
  /// so suite-local overrides (`browser`/`context`/`page`) stay isolated to the
  /// suite while shared worker fixtures resolve once on the worker pool and are
  /// reused by every test on that worker.
  #[must_use]
  pub(crate) fn child_overlay(&self, defs: FxHashMap<String, FixtureDef>, scope: FixtureScope) -> Self {
    let local_defs: FxHashSet<String> = defs.keys().cloned().collect();
    let mut merged = (*self.inner.defs).clone();
    merged.extend(defs);
    let slots: Arc<[_]> = slots_of(&merged).into();
    Self {
      inner: Arc::new(FixturePoolInner {
        values: DashMap::new(),
        setup_locks: DashMap::new(),
        defs: Arc::new(merged),
        local_defs,
        delegate_same_scope: true,
        slots,
        teardown_stack: std::sync::Mutex::new(Vec::new()),
        teardown_lock: tokio::sync::Mutex::new(()),
        teardown_errors: std::sync::Mutex::new(Vec::new()),
        parent: Some(self.clone()),
        scope,
      }),
    }
  }

  #[must_use]
  pub fn scope_root(&self, scope: FixtureScope) -> Option<Self> {
    let mut current = Some(self);
    let mut owner = None;
    while let Some(pool) = current {
      if pool.inner.scope == scope {
        owner = Some(pool.clone());
      }
      current = pool.inner.parent.as_ref();
    }
    owner
  }

  /// Get or lazily create a fixture by name.
  ///
  /// Returns `Arc<T>` since fixture values are shared and not cloneable.
  /// Dependencies are set up first, in the order `fixture_graph` gives.
  pub fn get<T: Any + Send + Sync>(
    &self,
    name: &str,
  ) -> Pin<Box<dyn Future<Output = ferridriver::error::Result<Arc<T>>> + Send>> {
    let pool = self.clone();
    let name = name.to_string();
    Box::pin(async move {
      use ferridriver::FerriError;
      ensure_resolved(&pool, &name).await?;
      let value = pool
        .cached_value(&name)
        .ok_or_else(|| FerriError::backend(format!("fixture '{name}' not defined")))?;
      downcast(&name, value)
    })
  }

  /// The value of `name` if this pool or any parent has resolved it.
  fn cached_value(&self, name: &str) -> Option<ArcValue> {
    if let Some(val) = self.inner.values.get(name) {
      return Some(Arc::clone(val.value()));
    }
    self.inner.parent.as_ref().and_then(|p| p.cached_value(name))
  }

  /// Whether `name` exists without a registration of its own here — an
  /// injected value, or a definition a parent pool owns. It is what
  /// separates a legitimate override from a self-reference with nothing
  /// underneath it.
  fn is_provided(&self, name: &str) -> bool {
    self.inner.values.contains_key(name)
      || self
        .inner
        .parent
        .as_ref()
        .is_some_and(|p| p.inner.defs.contains_key(name) || p.is_provided(name))
  }

  /// Synchronously get an already-resolved fixture from the cache.
  /// Returns None if the fixture hasn't been resolved yet.
  /// Lock-free `DashMap` read — no async needed.
  /// Used by NAPI lazy fixture getters to avoid redundant async resolution.
  #[must_use]
  pub fn try_get_cached<T: Any + Send + Sync>(&self, name: &str) -> Option<Arc<T>> {
    if let Some(val) = self.inner.values.get(name) {
      Arc::clone(val.value()).downcast::<T>().ok()
    } else if let Some(parent) = &self.inner.parent {
      parent.try_get_cached::<T>(name)
    } else {
      None
    }
  }

  /// Inject a pre-created fixture value into the pool (skips setup).
  /// Lock-free `DashMap` insert — no async needed.
  pub fn inject<T: Any + Send + Sync>(&self, name: &str, value: Arc<T>) {
    self.inner.values.insert(name.to_string(), erase(value));
  }

  /// Inject a type-erased pre-created fixture value into the pool.
  pub(crate) fn inject_any(&self, name: &str, value: ArcValue) {
    self.inner.values.insert(name.to_string(), value);
  }

  /// Whether a fixture named `name` is defined or already cached on this pool
  /// or any of its parent pools.
  #[must_use]
  pub fn has_fixture(&self, name: &str) -> bool {
    self.inner.values.contains_key(name)
      || self.inner.defs.contains_key(name)
      || self
        .inner
        .parent
        .as_ref()
        .is_some_and(|parent| parent.has_fixture(name))
  }

  /// Whether any fixture in `requests` (or any of its transitive dependencies
  /// in this pool) is a browser fixture (`page`, `context`, or `browser`).
  #[must_use]
  pub(crate) fn requests_browser_fixture(&self, requests: &[String]) -> bool {
    let mut visited = FxHashSet::default();
    let mut stack: Vec<&str> = requests.iter().map(String::as_str).collect();
    while let Some(name) = stack.pop() {
      if matches!(name, "page" | "context" | "browser") {
        return true;
      }
      if !visited.insert(name) {
        continue;
      }
      if let Some(def) = self.inner.defs.get(name) {
        for dep in &def.dependencies {
          stack.push(dep.as_str());
        }
      }
    }
    false
  }

  /// Resolve a fixture by name without knowing its concrete type.
  ///
  /// # Errors
  ///
  /// Returns an error when no fixture is registered as `name`, when its
  /// dependencies form a cycle or name a missing fixture, or when its
  /// setup or a dependency's fails or times out.
  pub async fn resolve(&self, name: &str) -> ferridriver::error::Result<()> {
    ensure_resolved(self, name).await
  }

  pub(crate) async fn resolve_worker_dependencies(&self, names: &[String]) -> ferridriver::Result<()> {
    let order = crate::fixture_graph::dependency_order(&self.inner.slots, names, &|name| self.is_provided(name))
      .map_err(|error| ferridriver::FerriError::invalid_argument("fixture", error))?;
    for pos in order {
      let slot = &self.inner.slots[pos];
      if slot.scope == FixtureScope::Worker || slot.scope == FixtureScope::Global {
        self.resolve(&slot.name).await?;
      }
    }
    Ok(())
  }

  /// Names of every fixture marked `auto: true` whose scope matches `scope`
  /// exactly (e.g. `Global` auto fixtures only for `Global`, `Worker` only for
  /// `Worker`, `Test` only for `Test`). Walks the parent chain so parent defs
  /// at that scope are included without duplicating names.
  #[must_use]
  pub fn auto_fixture_names_for(&self, scope: FixtureScope) -> Vec<String> {
    let mut names: Vec<String> = self
      .inner
      .slots
      .iter()
      .filter(|slot| slot.auto && slot.scope == scope)
      .map(|slot| slot.name.clone())
      .collect();
    if let Some(parent) = &self.inner.parent {
      for n in parent.auto_fixture_names_for(scope) {
        if !names.contains(&n) {
          names.push(n);
        }
      }
    }
    names
  }

  /// Tear down all fixtures in this pool in reverse registration (LIFO) order.
  ///
  /// Always pops and runs every remaining teardown even if an earlier one
  /// returns an error or panics, so deeper fixtures are never leaked.
  ///
  /// # Errors
  ///
  /// Returns all teardown failures aggregated into a single error if any
  /// fixture teardown failed or panicked.
  pub async fn teardown_all(&self) -> ferridriver::Result<()> {
    let _cleanup = self.inner.teardown_lock.lock().await;
    loop {
      let item = self
        .inner
        .teardown_stack
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last()
        .cloned();
      let Some(item) = item else { break };
      let mut pending = item.pending.lock().await;
      tracing::debug!(target: "ferridriver::fixture", fixture = item.name, "tearing down fixture");
      let future = pending.get_or_insert_with(|| teardown_future(Arc::clone(&item.callback), Arc::clone(&item.value)));
      let result = future.await;
      pending.take();
      if let Err(error) = result {
        self
          .teardown_errors()
          .push(format!("fixture '{}' teardown failed: {error}", item.name));
      }
      self
        .inner
        .values
        .remove_if(&item.name, |_, current| Arc::ptr_eq(current, &item.value));
      self
        .inner
        .teardown_stack
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|entry| !Arc::ptr_eq(entry, &item));
    }
    let errors = std::mem::take(&mut *self.teardown_errors());
    if errors.is_empty() {
      Ok(())
    } else {
      Err(ferridriver::FerriError::backend(errors.join("; ")))
    }
  }
}

impl FixturePool {
  fn teardown_errors(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
    let errors = self.inner.teardown_errors.lock();
    errors.unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  /// [`Self::teardown_all`], giving up on a fixture that holds it for longer
  /// than `limit` (zero for no limit) and going on with the ones under it.
  ///
  /// # Errors
  ///
  /// What every fixture that failed or got stuck left to say, joined.
  pub(crate) async fn teardown_within(&self, limit: std::time::Duration) -> Result<(), String> {
    if limit.is_zero() {
      return self.teardown_all().await.map_err(|e| e.to_string());
    }
    let mut errors = Vec::new();
    loop {
      if let Ok(ended) = ferridriver::pause::run_within(limit, self.teardown_all()).await {
        errors.extend(ended.err().map(|e| e.to_string()));
        break;
      }
      let stuck = self.abandon_teardown().unwrap_or_default();
      errors.push(format!(
        "Tearing down fixture '{stuck}' exceeded the timeout of {}ms.",
        limit.as_millis()
      ));
    }
    if errors.is_empty() {
      Ok(())
    } else {
      Err(errors.join("; "))
    }
  }

  /// Give up on the fixture [`Self::teardown_all`] was cancelled in, so
  /// that the next call goes on with the ones under it. Answers its name.
  pub(crate) fn abandon_teardown(&self) -> Option<String> {
    let hung = self
      .inner
      .teardown_stack
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .pop();
    let hung = hung?;
    tracing::warn!(target: "ferridriver::fixture", fixture = hung.name, "gave up tearing down the fixture");
    Some(hung.name.clone())
  }
}

fn teardown_future(callback: TeardownFn, value: ArcValue) -> TeardownFuture {
  use futures::FutureExt;
  Box::pin(async move {
    std::panic::AssertUnwindSafe(async move { callback(value).await })
      .catch_unwind()
      .await
      .unwrap_or_else(|payload| {
        let message = crate::worker::panic_message(payload.as_ref());
        Err(ferridriver::FerriError::backend(format!(
          "fixture teardown panicked: {message}"
        )))
      })
  })
}

/// Whether `pool` should delegate resolution of `name` (with `scope`) to its
/// `parent` pool.
fn should_delegate_to_parent<'a>(pool: &'a FixturePool, name: &str, scope: FixtureScope) -> Option<&'a FixturePool> {
  let parent = pool.inner.parent.as_ref()?;
  if scope.rank() > pool.inner.scope.rank() {
    return Some(parent);
  }
  if pool.inner.delegate_same_scope
    && scope == pool.inner.scope
    && parent.inner.scope == pool.inner.scope
    && !pool.inner.local_defs.contains(name)
    && parent.inner.defs.contains_key(name)
  {
    return Some(parent);
  }
  None
}

/// Ensure a fixture is resolved (trigger creation without needing a
/// concrete type), together with everything it depends on.
///
/// Ordering, cycles, the self-reference rule and the scope rule all come
/// from [`crate::fixture_graph`] — the same code a JS `test.extend`
/// chain and a BDD scenario resolve through.
fn ensure_resolved(
  pool: &FixturePool,
  name: &str,
) -> Pin<Box<dyn Future<Output = ferridriver::error::Result<()>> + Send>> {
  let pool = pool.clone();
  let name = name.to_string();
  Box::pin(async move {
    use ferridriver::FerriError;
    if pool.cached_value(&name).is_some() {
      return Ok(());
    }
    // Not ours: a parent scope owns it (or nobody does).
    let Some(def) = pool.inner.defs.get(name.as_str()) else {
      return match &pool.inner.parent {
        Some(parent) => ensure_resolved(parent, &name).await,
        None => Err(FerriError::backend(format!("fixture '{name}' not defined"))),
      };
    };
    if let Some(parent) = should_delegate_to_parent(&pool, &name, def.scope) {
      return ensure_resolved(parent, &name).await;
    }

    let order =
      crate::fixture_graph::dependency_order(&pool.inner.slots, std::slice::from_ref(&name), &|n| pool.is_provided(n))
        .map_err(|e| FerriError::invalid_argument("fixture", e))?;
    for pos in order {
      let slot = &pool.inner.slots[pos];
      if pool.cached_value(&slot.name).is_some() {
        continue;
      }
      if let Some(parent) = should_delegate_to_parent(&pool, &slot.name, slot.scope) {
        ensure_resolved(parent, &slot.name).await?;
        continue;
      }
      set_up(&pool, &slot.name).await?;
    }
    Ok(())
  })
}

/// Run one fixture's setup in this pool, cache the value and park its
/// teardown. Every path into a fixture goes through here.
async fn set_up(pool: &FixturePool, name: &str) -> ferridriver::error::Result<()> {
  use ferridriver::FerriError;
  let lock = Arc::clone(
    pool
      .inner
      .setup_locks
      .entry(name.to_string())
      .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
      .value(),
  );
  let _setup_guard = lock.lock().await;
  // Double-check after acquiring the per-fixture lock so concurrent workers
  // resolving the same Global (or Worker) fixture never initialize it twice.
  if pool.inner.values.contains_key(name) {
    return Ok(());
  }

  let def = pool
    .inner
    .defs
    .get(name)
    .ok_or_else(|| FerriError::backend(format!("fixture '{name}' not defined")))?;
  let setup = Arc::clone(&def.setup);
  let teardown = def.teardown.as_ref().map(Arc::clone);
  let timeout = def.timeout;
  // A failure names the fixture as specs know it, which an internal key
  // standing in for it does not.
  let known_as = def.name.clone();

  tracing::debug!(target: "ferridriver::fixture", fixture = name, "setting up fixture");
  let result = if timeout.is_zero() {
    setup(pool.clone()).await
  } else {
    ferridriver::pause::run_within(timeout, setup(pool.clone()))
      .await
      .map_err(|_| {
        FerriError::timeout(
          format!("fixture '{known_as}' setup"),
          u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
        )
      })?
  };
  let arc_val = result.map_err(|e| FerriError::backend(format!("fixture '{known_as}' setup failed: {e}")))?;

  if let Some(td) = teardown {
    pool.register_teardown(name, Arc::clone(&arc_val), td);
  }
  pool.inner.values.insert(name.to_string(), arc_val);
  Ok(())
}

/// Lower fixture definitions into the graph's slots. Name order, since a
/// Rust registration table is keyed by name and holds exactly one entry
/// per name — the shadowing chains a `test.extend` builds have no Rust
/// equivalent, and a stable order keeps setup sequences reproducible.
fn slots_of(defs: &FxHashMap<String, FixtureDef>) -> Vec<crate::fixture_graph::FixtureSlot> {
  let mut names: Vec<&String> = defs.keys().collect();
  names.sort_unstable();
  names
    .into_iter()
    .enumerate()
    .map(|(reg, name)| {
      let def = &defs[name];
      crate::fixture_graph::FixtureSlot {
        reg,
        name: name.clone(),
        deps: def.dependencies.clone(),
        auto: def.auto,
        scope: def.scope,
        // A Rust `#[fixture]` has no option form: its value comes from
        // the function, never from a `use` block.
        option: false,
      }
    })
    .collect()
}

/// Fixtures the worker puts into its pools itself rather than through a
/// [`FixtureDef`] in [`builtin_fixtures`], at the scope each lives in, so
/// a `#[fixture]` may depend on them and the scope rule still holds (a
/// worker fixture cannot take `request` or `test_info`).
pub(crate) const INJECTED_FIXTURES: &[(&str, FixtureScope)] =
  &[("request", FixtureScope::Test), ("test_info", FixtureScope::Test)];

/// Validate that fixture definitions form a DAG (no cycles) and that no
/// fixture depends on one that does not outlive it.
///
/// # Errors
///
/// The reason from [`crate::fixture_graph`], which is the same text a JS
/// chain or a BDD scenario would report for the same shape.
#[cfg_attr(
  not(test),
  expect(dead_code, reason = "used by unit tests and callers without seeded globals")
)]
pub(crate) fn validate_dag(defs: &FxHashMap<String, FixtureDef>) -> Result<(), String> {
  validate_dag_with_globals(defs, &[])
}

/// Like [`validate_dag`], also registering programmatically seeded
/// [`FixtureScope::Global`] fixture names (e.g. from [`crate::app::Harness::fixture`]).
///
/// # Errors
///
/// The reason from [`crate::fixture_graph`].
pub(crate) fn validate_dag_with_globals(
  defs: &FxHashMap<String, FixtureDef>,
  seeded_globals: &[String],
) -> Result<(), String> {
  let mut slots = slots_of(defs);
  for (name, scope) in INJECTED_FIXTURES {
    if !defs.contains_key(*name) {
      slots.push(crate::fixture_graph::FixtureSlot {
        reg: slots.len(),
        name: (*name).to_string(),
        deps: Vec::new(),
        auto: false,
        scope: *scope,
        option: false,
      });
    }
  }
  for name in seeded_globals {
    if !defs.contains_key(name) && !slots.iter().any(|s| s.name == *name) {
      slots.push(crate::fixture_graph::FixtureSlot {
        reg: slots.len(),
        name: name.clone(),
        deps: Vec::new(),
        auto: false,
        scope: FixtureScope::Global,
        option: false,
      });
    }
  }
  let names: Vec<String> = slots.iter().map(|s| s.name.clone()).collect();
  crate::fixture_graph::dependency_order(&slots, &names, &|_| false).map(|_| ())
}

/// Built-in fixture definitions for the ferridriver test runner.
/// # Errors
/// Rejects an invalid browser selection before creating fixture definitions.
pub fn builtin_fixtures(browser_config: &BrowserConfig) -> ferridriver::error::Result<FxHashMap<String, FixtureDef>> {
  let mut defs = FxHashMap::default();
  defs.insert("browser".into(), browser_fixture(browser_config)?);

  // context (Test scope, depends on browser)
  defs.insert(
    "context".into(),
    FixtureDef {
      name: "context".into(),
      scope: FixtureScope::Test,
      dependencies: vec!["browser".into()],
      setup: Arc::new(|pool| {
        Box::pin(async move {
          let browser: Arc<Browser> = pool.get("browser").await?;
          let context = browser.new_context().await?;
          Ok(erase(Arc::new(context)))
        })
      }),
      teardown: Some(Arc::new(|val| {
        Box::pin(async move {
          let context = val
            .downcast::<ferridriver::BrowserContext>()
            .map_err(|_| ferridriver::FerriError::backend("context fixture has the wrong value type"))?;
          context.close().await
        })
      })),
      timeout: Duration::from_secs(10),
      auto: false,
    },
  );

  // page (Test scope, depends on context)
  defs.insert(
    "page".into(),
    FixtureDef {
      name: "page".into(),
      scope: FixtureScope::Test,
      dependencies: vec!["context".into()],
      setup: Arc::new(|pool| {
        Box::pin(async move {
          let context: Arc<ferridriver::BrowserContext> = pool.get("context").await?;
          let page = context.new_page().await?;
          Ok(erase(Arc::new(page)))
        })
      }),
      teardown: None,
      timeout: Duration::from_secs(10),
      auto: false,
    },
  );

  Ok(defs)
}

/// The worker-scoped `browser`, launched from `browser_config`.
fn browser_fixture(browser_config: &BrowserConfig) -> ferridriver::error::Result<FixtureDef> {
  let (backend, kind) = browser_config.resolve_kinds()?;
  let headless = browser_config.headless;
  let executable_path = browser_config.executable_path.clone();
  let args = browser_config.args.clone();
  let firefox_user_prefs: Option<FxHashMap<String, serde_json::Value>> =
    (!browser_config.firefox_user_prefs.is_empty())
      .then(|| browser_config.firefox_user_prefs.clone().into_iter().collect());
  let viewport = browser_config
    .viewport
    .as_ref()
    .map_or_else(
      || Some(crate::config::ViewportConfig::default()),
      ferridriver_config::browser::ViewportOverride::size,
    )
    .map(|v| ferridriver::options::ViewportConfig {
      width: v.width,
      height: v.height,
      ..Default::default()
    });

  Ok(FixtureDef {
    name: "browser".into(),
    scope: FixtureScope::Worker,
    dependencies: vec![],
    setup: Arc::new(move |_pool| {
      let exec = executable_path.clone();
      let extra_args = args.clone();
      let vp = viewport.clone();
      let prefs = firefox_user_prefs.clone();
      Box::pin(async move {
        let plan = LaunchPlan {
          backend,
          kind,
          headless,
          executable_path: exec,
          args: extra_args,
          default_viewport: vp,
          firefox_user_prefs: prefs,
          ..Default::default()
        };
        let mut state = BrowserState::with_plan(ConnectMode::Launch, plan);
        Box::pin(state.ensure_browser()).await?;
        let browser = Browser::from_state(state);
        Ok(erase(Arc::new(browser)))
      })
    }),
    teardown: Some(Arc::new(|val| {
      Box::pin(async move {
        let browser = val
          .downcast::<Browser>()
          .map_err(|_| ferridriver::FerriError::backend("browser fixture has the wrong value type"))?;
        browser.close().await
      })
    })),
    timeout: Duration::from_secs(30),
    auto: false,
  })
}

#[cfg(test)]
mod setup_tests {
  use super::*;
  use std::sync::atomic::{AtomicUsize, Ordering};

  #[tokio::test]
  async fn worker_prerequisites_are_lazy_shared_and_outside_the_body_budget() {
    let starts = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&starts);
    let worker = FixtureDef {
      name: "browser".into(),
      scope: FixtureScope::Worker,
      dependencies: vec![],
      setup: Arc::new(move |_| {
        let count = Arc::clone(&count);
        Box::pin(async move {
          tokio::time::sleep(Duration::from_millis(200)).await;
          count.fetch_add(1, Ordering::SeqCst);
          Ok(Arc::new(42_u32) as ArcValue)
        })
      }),
      teardown: None,
      timeout: Duration::ZERO,
      auto: false,
    };
    let page = FixtureDef {
      name: "page".into(),
      scope: FixtureScope::Test,
      dependencies: vec!["browser".into()],
      setup: Arc::new(|_| Box::pin(async { Err(ferridriver::FerriError::backend("test setup must stay lazy")) })),
      teardown: None,
      timeout: Duration::from_secs(1),
      auto: false,
    };
    let parent = FixturePool::new(FxHashMap::from_iter([("browser".into(), worker)]), FixtureScope::Worker);
    let pool = parent.child_with_defs(FxHashMap::from_iter([("page".into(), page)]), FixtureScope::Test);
    pool.resolve_worker_dependencies(&[]).await.unwrap();
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    pool.resolve_worker_dependencies(&["page".into()]).await.unwrap();
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert!(pool.try_get_cached::<u32>("page").is_none());
    pool.resolve_worker_dependencies(&["page".into()]).await.unwrap();
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    // A rerun setup takes 200ms; a cached read fits in 100ms even on a
    // 3-vCPU macOS runner, where a 1ms budget timed out.
    let browser = ferridriver::pause::run_within(Duration::from_millis(100), pool.get::<u32>("browser"))
      .await
      .unwrap()
      .unwrap();
    assert_eq!(*browser, 42);
  }

  fn def(name: &str, scope: FixtureScope, dependencies: &[&str]) -> FixtureDef {
    FixtureDef {
      name: name.into(),
      scope,
      dependencies: dependencies.iter().map(|d| (*d).to_string()).collect(),
      setup: Arc::new(|_| Box::pin(async { Ok(Arc::new(()) as ArcValue) })),
      teardown: None,
      timeout: Duration::ZERO,
      auto: false,
    }
  }

  #[test]
  fn test_fixtures_may_depend_on_request_and_test_info_but_worker_cannot() {
    let defs = FxHashMap::from_iter([
      ("worker_cfg".into(), def("worker_cfg", FixtureScope::Worker, &[])),
      (
        "titled".into(),
        def("titled", FixtureScope::Test, &["request", "test_info", "worker_cfg"]),
      ),
    ]);
    assert_eq!(validate_dag(&defs), Ok(()));

    let bad_worker = FxHashMap::from_iter([("bad_req".into(), def("bad_req", FixtureScope::Worker, &["request"]))]);
    let err = validate_dag(&bad_worker).unwrap_err();
    assert!(err.contains("\"bad_req\"") && err.contains("\"request\""), "{err}");
  }

  #[test]
  fn a_worker_fixture_cannot_take_test_info() {
    let defs = FxHashMap::from_iter([("bad".into(), def("bad", FixtureScope::Worker, &["test_info"]))]);
    let err = validate_dag(&defs).unwrap_err();
    assert!(err.contains("\"bad\"") && err.contains("\"test_info\""), "{err}");
  }

  #[test]
  fn an_unknown_dependency_is_still_named() {
    let defs = FxHashMap::from_iter([("lonely".into(), def("lonely", FixtureScope::Test, &["nobody"]))]);
    assert_eq!(
      validate_dag(&defs).unwrap_err(),
      "Fixture \"lonely\" has unknown parameter \"nobody\"."
    );
  }

  #[tokio::test]
  async fn concurrent_global_fixture_resolution_deduplicates_setup() {
    let starts = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&starts);
    let global_def = FixtureDef {
      name: "shared_app".into(),
      scope: FixtureScope::Global,
      dependencies: vec![],
      setup: Arc::new(move |_| {
        let count = Arc::clone(&count);
        Box::pin(async move {
          tokio::time::sleep(Duration::from_millis(50)).await;
          let n = count.fetch_add(1, Ordering::SeqCst) + 1;
          Ok(Arc::new(n) as ArcValue)
        })
      }),
      teardown: None,
      timeout: Duration::ZERO,
      auto: false,
    };
    let global_pool = FixturePool::new(
      FxHashMap::from_iter([("shared_app".into(), global_def)]),
      FixtureScope::Global,
    );
    let mut handles = Vec::new();
    for _ in 0..8 {
      let worker_pool = global_pool.child(FixtureScope::Worker);
      handles.push(tokio::spawn(async move {
        worker_pool.get::<usize>("shared_app").await.expect("global fixture")
      }));
    }
    let mut values = Vec::new();
    for h in handles {
      values.push(h.await.expect("task"));
    }
    assert_eq!(starts.load(Ordering::SeqCst), 1, "global setup must run once");
    for v in &values[1..] {
      assert!(Arc::ptr_eq(&values[0], v), "all workers must share one Arc");
    }
  }

  #[test]
  fn auto_fixture_names_for_matches_exact_scope_only() {
    let mut g = def("g_auto", FixtureScope::Global, &[]);
    g.auto = true;
    let mut w = def("w_auto", FixtureScope::Worker, &[]);
    w.auto = true;
    let mut t = def("t_auto", FixtureScope::Test, &[]);
    t.auto = true;
    let defs = FxHashMap::from_iter([("g_auto".into(), g), ("w_auto".into(), w), ("t_auto".into(), t)]);
    let global = FixturePool::new(defs, FixtureScope::Global);
    let worker = global.child(FixtureScope::Worker);
    let test = worker.child(FixtureScope::Test);

    assert_eq!(global.auto_fixture_names_for(FixtureScope::Global), vec!["g_auto"]);
    assert_eq!(worker.auto_fixture_names_for(FixtureScope::Worker), vec!["w_auto"]);
    assert_eq!(test.auto_fixture_names_for(FixtureScope::Test), vec!["t_auto"]);
  }

  #[tokio::test]
  async fn suite_overlay_shares_worker_fixtures_with_tests() {
    let starts = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&starts);
    let db_def = FixtureDef {
      name: "db".into(),
      scope: FixtureScope::Worker,
      dependencies: vec![],
      setup: Arc::new(move |_| {
        let count = Arc::clone(&count);
        Box::pin(async move {
          let n = count.fetch_add(1, Ordering::SeqCst) + 1;
          Ok(Arc::new(n) as ArcValue)
        })
      }),
      teardown: None,
      timeout: Duration::ZERO,
      auto: false,
    };
    let worker_pool = FixturePool::new(FxHashMap::from_iter([("db".into(), db_def)]), FixtureScope::Worker);
    let suite_override = FixtureDef {
      name: "page".into(),
      scope: FixtureScope::Worker,
      dependencies: vec![],
      setup: Arc::new(|_| Box::pin(async { Ok(Arc::new("suite-page".to_string()) as ArcValue) })),
      teardown: None,
      timeout: Duration::ZERO,
      auto: false,
    };
    let suite_pool = worker_pool.child_overlay(
      FxHashMap::from_iter([("page".into(), suite_override)]),
      FixtureScope::Worker,
    );
    let test_pool = worker_pool.child(FixtureScope::Test);

    let from_suite = suite_pool.get::<usize>("db").await.expect("suite db");
    let from_test = test_pool.get::<usize>("db").await.expect("test db");
    assert_eq!(
      starts.load(Ordering::SeqCst),
      1,
      "worker fixture must not instantiate twice"
    );
    assert!(Arc::ptr_eq(&from_suite, &from_test));
    assert_eq!(
      *suite_pool.get::<String>("page").await.expect("suite page"),
      "suite-page"
    );
  }

  #[tokio::test]
  async fn on_teardown_result_surfaces_errors_and_drains_lifo() {
    let log = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
    let pool = FixturePool::new(FxHashMap::default(), FixtureScope::Test);

    let log_a = Arc::clone(&log);
    let (val_a, td_a) = Fixture::new("a".to_string())
      .on_teardown(move |_| async move {
        log_a.lock().unwrap().push("a");
      })
      .into_parts();
    let val_a = Arc::new(val_a);
    pool.inject("a", Arc::clone(&val_a));
    pool.register_teardown("a", val_a, td_a.expect("td_a"));

    let log_b = Arc::clone(&log);
    let (val_b, td_b) = Fixture::new("b".to_string())
      .on_teardown_result(move |_| async move {
        log_b.lock().unwrap().push("b");
        Err("boom-b")
      })
      .into_parts();
    let val_b = Arc::new(val_b);
    pool.inject("b", Arc::clone(&val_b));
    pool.register_teardown("b", val_b, td_b.expect("td_b"));

    let log_c = Arc::clone(&log);
    let (val_c, td_c) = Fixture::new("c".to_string())
      .on_teardown(move |_| async move {
        log_c.lock().unwrap().push("c");
        panic!("panic-c");
      })
      .into_parts();
    let val_c = Arc::new(val_c);
    pool.inject("c", Arc::clone(&val_c));
    pool.register_teardown("c", val_c, td_c.expect("td_c"));

    let err = pool.teardown_all().await.expect_err("must aggregate teardown errors");
    let msg = err.to_string();
    assert!(msg.contains("panic-c"), "{msg}");
    assert!(msg.contains("boom-b"), "{msg}");
    assert_eq!(*log.lock().unwrap(), vec!["c", "b", "a"]);
    assert!(pool.teardown_all().await.is_ok(), "stack must be fully drained");
  }
}
