//! Hook system: lifecycle hooks with tag filtering and ordering.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ferridriver::error::Result;

use crate::executor::StepObserver;
use crate::filter::TagExpression;
use crate::step::StepLocation;
use crate::world::BrowserWorld;

// ── Hook points ──

/// When a hook fires in the BDD lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HookPoint {
  BeforeAll,
  AfterAll,
  BeforeFeature,
  AfterFeature,
  BeforeScenario,
  AfterScenario,
  BeforeStep,
  AfterStep,
}

impl Hook {
  /// What the documents of a run call it.
  #[must_use]
  pub fn id(&self) -> String {
    format!("hook {}", self.location)
  }
}

impl HookPoint {
  const COUNT: usize = 8;

  const fn index(self) -> usize {
    match self {
      Self::BeforeAll => 0,
      Self::AfterAll => 1,
      Self::BeforeFeature => 2,
      Self::AfterFeature => 3,
      Self::BeforeScenario => 4,
      Self::AfterScenario => 5,
      Self::BeforeStep => 6,
      Self::AfterStep => 7,
    }
  }

  /// Whether this hook point uses LIFO (teardown) ordering and runs all hooks
  /// even when an earlier teardown hook fails.
  #[must_use]
  pub const fn is_after(self) -> bool {
    matches!(
      self,
      Self::AfterAll | Self::AfterFeature | Self::AfterScenario | Self::AfterStep
    )
  }
}

// ── Hook handler variants ──

/// What every hook returns.
pub type HookFuture<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;
/// A hook with no world context (`BeforeAll`/`AfterAll`).
pub type GlobalHookFn = Arc<dyn Fn() -> HookFuture<'static> + Send + Sync>;
/// A hook that runs against the scenario's world.
pub type ScenarioHookFn = Arc<dyn for<'a> Fn(&'a mut BrowserWorld) -> HookFuture<'a> + Send + Sync>;
/// A hook that runs against the world and the step's text.
pub type StepHookFn = Arc<dyn for<'a> Fn(&'a mut BrowserWorld, &'a str) -> HookFuture<'a> + Send + Sync>;

/// The actual hook function, typed by scope.
pub enum HookHandler {
  /// Global hooks (BeforeAll/AfterAll): no world context.
  Global(GlobalHookFn),
  /// Scenario-scoped hooks (BeforeScenario/AfterScenario, BeforeFeature/AfterFeature).
  Scenario(ScenarioHookFn),
  /// Step-scoped hooks (BeforeStep/AfterStep): receive step text.
  Step(StepHookFn),
}

// ── Hook definition ──

/// A registered hook with metadata.
pub struct Hook {
  /// When this hook fires.
  pub point: HookPoint,
  /// Optional tag filter expression (e.g., "@smoke and not @wip").
  /// If `None`, the hook runs for all scenarios.
  pub tag_filter: Option<TagExpression>,
  /// Execution order (lower runs first). Default: 0.
  pub order: i32,
  /// The handler function.
  pub handler: HookHandler,
  /// Source location for diagnostics.
  pub location: StepLocation,
}

// ── Hook registry ──

/// Collects and dispatches hooks.
///
/// Hooks are partitioned by [`HookPoint`] and kept in execution order at
/// registration time: FIFO by ascending `order` for `Before*` hooks, and LIFO
/// by descending `order` for `After*` hooks.
pub struct HookRegistry {
  by_point: [Vec<Hook>; HookPoint::COUNT],
}

impl HookRegistry {
  #[must_use]
  pub fn new() -> Self {
    Self {
      by_point: std::array::from_fn(|_| Vec::new()),
    }
  }

  /// Register a hook, inserting it directly into its sorted partition.
  pub fn register(&mut self, hook: Hook) {
    let point = hook.point;
    let bucket = &mut self.by_point[point.index()];
    let pos = if point.is_after() {
      // LIFO: higher order runs first; equal order runs last-registered first.
      bucket.partition_point(|h| h.order > hook.order)
    } else {
      // FIFO: lower order runs first; equal order preserves registration order.
      bucket.partition_point(|h| h.order <= hook.order)
    };
    bucket.insert(pos, hook);
  }

  /// Get all hooks for a given point, filtered by tags, in pre-sorted execution order.
  #[must_use]
  pub fn get(&self, point: HookPoint, tags: &[String]) -> Vec<&Hook> {
    self.by_point[point.index()]
      .iter()
      .filter(|h| match &h.tag_filter {
        None => true,
        Some(expr) => expr.matches(tags),
      })
      .collect()
  }

  /// Get global hooks (no tag filtering needed), in pre-sorted execution order.
  #[must_use]
  pub fn get_global(&self, point: HookPoint) -> Vec<&Hook> {
    self.by_point[point.index()].iter().collect()
  }

  /// Run all scenario hooks for a given point with the given world and tags.
  ///
  /// Supports both world-aware (`HookHandler::Scenario`) and parameterless
  /// (`HookHandler::Global`) hooks. `After*` hooks run to completion even if
  /// one fails.
  ///
  /// # Errors
  ///
  /// The first error for `Before*` hooks, or all errors combined for `After*` hooks.
  pub async fn run_scenario(
    &self,
    point: HookPoint,
    world: &mut BrowserWorld,
    tags: &[String],
    observer: &dyn StepObserver,
  ) -> Result<()> {
    Self::run(point, &self.get(point, tags), world, observer).await
  }

  /// Run `hooks` of `point` in order, as [`Self::run_scenario`] does,
  /// telling `observer` of each.
  ///
  /// # Errors
  ///
  /// The first error for `Before*` hooks, or all errors combined for `After*` hooks.
  pub async fn run(
    point: HookPoint,
    hooks: &[&Hook],
    world: &mut BrowserWorld,
    observer: &dyn StepObserver,
  ) -> Result<()> {
    let run_all = point.is_after();
    let mut errors = Vec::new();
    for hook in hooks {
      observer.on_hook_start(hook).await;
      let res = match &hook.handler {
        HookHandler::Scenario(handler) => handler(world).await,
        HookHandler::Global(handler) => handler().await,
        HookHandler::Step(_) => Ok(()),
      };
      let error = res.as_ref().err().map(ferridriver::FerriError::display_named);
      observer.on_hook(hook, error).await;
      if let Err(e) = res {
        if run_all {
          errors.push(e);
        } else {
          return Err(e);
        }
      }
    }
    combine_hook_errors(errors)
  }

  /// The `BeforeAll` / `AfterAll` hooks that apply to a whole run: a tag
  /// filter ties one to the features it matches.
  #[must_use]
  pub fn of_run(&self, point: HookPoint) -> Vec<&Hook> {
    let hooks = self.by_point[point.index()].iter();
    hooks.filter(|hook| hook.tag_filter.is_none()).collect()
  }

  /// The hooks that run once around a feature with `tags`: its own and
  /// the `BeforeAll` / `AfterAll` ones [`Self::of_run`] leaves out.
  #[must_use]
  pub fn of_feature(&self, point: HookPoint, tags: &[String]) -> Vec<&Hook> {
    let run_wide = matches!(point, HookPoint::BeforeAll | HookPoint::AfterAll);
    let mut hooks = self.get(point, tags);
    hooks.retain(|hook| !run_wide || hook.tag_filter.is_some());
    hooks
  }

  /// Run all step hooks for a given point.
  ///
  /// Supports step-scoped (`HookHandler::Step`), scenario-scoped
  /// (`HookHandler::Scenario`), and parameterless (`HookHandler::Global`) hooks.
  /// `After*` hooks run to completion even if one fails.
  ///
  /// # Errors
  ///
  /// The first error for `Before*` hooks, or all errors combined for `After*` hooks.
  pub async fn run_step(
    &self,
    point: HookPoint,
    world: &mut BrowserWorld,
    step_text: &str,
    tags: &[String],
  ) -> Result<()> {
    let run_all = point.is_after();
    let mut errors = Vec::new();
    for hook in self.get(point, tags) {
      let res = match &hook.handler {
        HookHandler::Step(handler) => handler(world, step_text).await,
        HookHandler::Scenario(handler) => handler(world).await,
        HookHandler::Global(handler) => handler().await,
      };
      if let Err(e) = res {
        if run_all {
          errors.push(e);
        } else {
          return Err(e);
        }
      }
    }
    combine_hook_errors(errors)
  }
}

fn combine_hook_errors(mut errors: Vec<ferridriver::FerriError>) -> Result<()> {
  match errors.len() {
    0 => Ok(()),
    1 => Err(errors.remove(0)),
    _ => {
      let joined = errors
        .iter()
        .map(ferridriver::FerriError::display_named)
        .collect::<Vec<_>>()
        .join("; ");
      Err(ferridriver::FerriError::backend(joined))
    },
  }
}

impl Default for HookRegistry {
  fn default() -> Self {
    Self::new()
  }
}

// ── Inventory registration ──

/// What the `#[before]` / `#[after]` proc macros submit via `inventory::submit!`.
pub struct HookRegistration {
  pub point: HookPoint,
  pub tag_filter: Option<&'static str>,
  pub order: i32,
  pub handler_factory: fn() -> HookHandler,
  pub file: &'static str,
  pub line: u32,
}

inventory::collect!(HookRegistration);

/// Convenience macro for submitting hook registrations from proc macro expansion.
#[macro_export]
macro_rules! submit_hook {
  ($name:ident, $point:expr, $tag_filter:expr, $order:expr, $handler:ident,) => {
    ferridriver_bdd::inventory::submit! {
      ferridriver_bdd::hook::HookRegistration {
        point: $point,
        tag_filter: $tag_filter,
        order: $order,
        handler_factory: $handler,
        file: file!(),
        line: line!(),
      }
    }
  };
}

#[cfg(test)]
mod tests {
  use std::sync::Mutex;

  use super::*;
  use crate::executor::NoopObserver;

  fn make_world() -> BrowserWorld {
    let test_info = Arc::new(ferridriver_test::model::TestInfo::new_anonymous());
    let request = Arc::new(ferridriver::http_client::HttpClient::new(
      ferridriver::http_client::HttpClientOptions::default(),
    ));
    BrowserWorld::without_browser(test_info, request, ferridriver_test::config::BrowserConfig::default())
  }

  fn push_global_hook(
    reg: &mut HookRegistry,
    point: HookPoint,
    order: i32,
    log: Arc<Mutex<Vec<String>>>,
    label: &'static str,
    fail: bool,
  ) {
    reg.register(Hook {
      point,
      tag_filter: None,
      order,
      handler: HookHandler::Global(Arc::new(move || {
        let log = Arc::clone(&log);
        Box::pin(async move {
          log.lock().unwrap().push(label.to_string());
          if fail {
            Err(ferridriver::FerriError::backend(format!("{label} boom")))
          } else {
            Ok(())
          }
        })
      })),
      location: StepLocation::new("test.rs", 1),
    });
  }

  #[tokio::test]
  async fn before_runs_fifo_and_after_runs_lifo() {
    let mut reg = HookRegistry::new();
    let log = Arc::new(Mutex::new(Vec::new()));

    push_global_hook(&mut reg, HookPoint::BeforeScenario, 0, Arc::clone(&log), "b1", false);
    push_global_hook(&mut reg, HookPoint::BeforeScenario, 0, Arc::clone(&log), "b2", false);
    push_global_hook(
      &mut reg,
      HookPoint::BeforeScenario,
      -5,
      Arc::clone(&log),
      "b_early",
      false,
    );

    push_global_hook(&mut reg, HookPoint::AfterScenario, 0, Arc::clone(&log), "a1", false);
    push_global_hook(&mut reg, HookPoint::AfterScenario, 0, Arc::clone(&log), "a2", false);
    push_global_hook(
      &mut reg,
      HookPoint::AfterScenario,
      10,
      Arc::clone(&log),
      "a_inner",
      false,
    );
    push_global_hook(
      &mut reg,
      HookPoint::AfterScenario,
      -5,
      Arc::clone(&log),
      "a_outer",
      false,
    );

    let mut world = make_world();
    reg
      .run_scenario(HookPoint::BeforeScenario, &mut world, &[], &NoopObserver)
      .await
      .unwrap();
    reg
      .run_scenario(HookPoint::AfterScenario, &mut world, &[], &NoopObserver)
      .await
      .unwrap();

    assert_eq!(
      *log.lock().unwrap(),
      vec!["b_early", "b1", "b2", "a_inner", "a2", "a1", "a_outer"]
    );
  }

  #[tokio::test]
  async fn after_hooks_run_all_even_when_one_fails_and_return_error() {
    let mut reg = HookRegistry::new();
    let log = Arc::new(Mutex::new(Vec::new()));

    push_global_hook(&mut reg, HookPoint::AfterScenario, 0, Arc::clone(&log), "first", true);
    push_global_hook(&mut reg, HookPoint::AfterScenario, 0, Arc::clone(&log), "second", true);
    push_global_hook(&mut reg, HookPoint::AfterScenario, 0, Arc::clone(&log), "third", false);

    let mut world = make_world();
    let err = reg
      .run_scenario(HookPoint::AfterScenario, &mut world, &[], &NoopObserver)
      .await
      .unwrap_err();
    // All 3 ran (LIFO: third, second, first).
    assert_eq!(*log.lock().unwrap(), vec!["third", "second", "first"]);
    let msg = err.to_string();
    assert!(msg.contains("second boom") && msg.contains("first boom"), "got: {msg}");
  }

  #[tokio::test]
  async fn global_hooks_run_for_step_points() {
    let mut reg = HookRegistry::new();
    let log = Arc::new(Mutex::new(Vec::new()));
    push_global_hook(
      &mut reg,
      HookPoint::BeforeStep,
      0,
      Arc::clone(&log),
      "before_step",
      false,
    );
    push_global_hook(&mut reg, HookPoint::AfterStep, 0, Arc::clone(&log), "after_step", false);

    let mut world = make_world();
    reg
      .run_step(HookPoint::BeforeStep, &mut world, "hello", &[])
      .await
      .unwrap();
    reg
      .run_step(HookPoint::AfterStep, &mut world, "hello", &[])
      .await
      .unwrap();
    assert_eq!(*log.lock().unwrap(), vec!["before_step", "after_step"]);
  }
}
