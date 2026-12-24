//! The scopes a worker has entered: their `beforeAll` state, and when
//! their `afterAll` hooks run.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::artifacts::{absolutize, artifact_dir_name, run_caught};
use super::context_config::build_suite_effective_context_config;
use super::resources::{TestBrowserResources, build_suite_fixture_defs};
use super::{Worker, hook_title};
use crate::dispatcher::TestAssignment;
use crate::fixture::{FixturePool, FixtureScope};
use crate::model::{ScopeLifetime, StepCategory, SuiteHookFn, SuiteScope, TestFailure, TestId};
use crate::reporter::ReporterEvent;

/// What a worker set up for the tests it runs and has not torn down.
#[derive(Default)]
pub(super) struct ActiveScopes {
  /// Outermost first.
  entered: Vec<ActiveScope>,
  /// How the worker's own `auto` fixtures came up, once they were asked to.
  auto_fixtures: Option<Result<(), TestFailure>>,
}

struct ActiveScope {
  scope: Arc<SuiteScope>,
  repeat_each_index: u32,
  pool: FixturePool,
  resources: Arc<TestBrowserResources>,
  /// Why its tests cannot run.
  error: Option<TestFailure>,
}

/// A test whose scopes did not come up.
pub(super) struct ScopeFailure {
  pub(super) failure: TestFailure,
  /// It failed for this test, not for an earlier one on this worker. Only
  /// then is there a point in trying again.
  pub(super) fresh: bool,
}

/// A `beforeAll` / `afterAll` hook as the step it is reported as.
struct ScopeHookStep {
  test_id: TestId,
  step_id: String,
  title: String,
}

impl Worker {
  /// Set up what `assignment` is declared in, as far as this worker has
  /// not: the worker's `auto` fixtures, then the `beforeAll` hooks of each
  /// scope from the outermost in.
  pub(super) async fn enter_scopes(
    &self,
    browser: &Arc<crate::runner::BrowserHandle>,
    worker_pool: &FixturePool,
    active: &mut ActiveScopes,
    assignment: &TestAssignment,
  ) -> Result<(), ScopeFailure> {
    let known = |failure: &TestFailure| ScopeFailure {
      failure: failure.clone(),
      fresh: false,
    };
    match &active.auto_fixtures {
      Some(Ok(())) => {},
      Some(Err(failure)) => return Err(known(failure)),
      None => {
        let ready = Self::resolve_auto_fixtures(worker_pool).await;
        active.auto_fixtures = Some(ready.clone());
        ready.map_err(|failure| ScopeFailure { failure, fresh: true })?;
      },
    }

    let test_id = &assignment.test.id;
    for scope in SuiteScope::chain_of(&assignment.scope) {
      if scope.hooks.before_all.is_empty() && scope.hooks.after_all.is_empty() {
        continue;
      }
      let entered = active
        .entered
        .iter()
        .find(|entered| entered.scope.key == scope.key && entered.repeat_each_index == test_id.repeat_each_index);
      if let Some(entered) = entered {
        match &entered.error {
          Some(failure) => return Err(known(failure)),
          None => continue,
        }
      }
      let mut entering = self.active_scope(browser, worker_pool, &scope, test_id);
      let hooks = &scope.hooks.before_all;
      for (i, hook) in hooks.iter().enumerate() {
        let step = ScopeHookStep {
          test_id: test_id.clone(),
          step_id: format!("hook:beforeAll:{}:{i}", scope.key),
          title: hook_title("beforeAll", i, hooks.len()),
        };
        if let Err(e) = self.run_scope_hook(hook, &entering.pool, step).await {
          tracing::error!(target: "ferridriver::worker", "beforeAll failed for {}: {e}", scope.key);
          entering.error = Some(e.context(format!("beforeAll failed for suite '{}'", scope.key)));
          break;
        }
      }
      let failure = entering.error.clone();
      active.entered.push(entering);
      if let Some(failure) = failure {
        return Err(ScopeFailure { failure, fresh: true });
      }
    }
    Ok(())
  }

  async fn resolve_auto_fixtures(worker_pool: &FixturePool) -> Result<(), TestFailure> {
    for name in worker_pool.auto_fixture_names_for(FixtureScope::Worker) {
      let pool = worker_pool.clone();
      run_caught(async move { pool.resolve(&name).await.map_err(TestFailure::from) })
        .await
        .inspect_err(|e| tracing::error!(target: "ferridriver::worker", "worker auto fixture failed: {e}"))?;
    }
    Ok(())
  }

  fn active_scope(
    &self,
    browser: &Arc<crate::runner::BrowserHandle>,
    worker_pool: &FixturePool,
    scope: &Arc<SuiteScope>,
    test_id: &TestId,
  ) -> ActiveScope {
    let hook_id = TestId {
      root_path: None,
      repeat_each_index: test_id.repeat_each_index,
      file: scope.key.clone(),
      suite: None,
      name: "suite hooks".to_string(),
      line: None,
      column: None,
    };
    let (file, title) = scope.key.split_once("::").unwrap_or((&scope.key, ""));
    let output_dir = absolutize(self.config.output_dir.join("__suite_hooks__").join(artifact_dir_name(
      file,
      &title.replace("::", " "),
      self.config.name.as_deref().unwrap_or_default(),
    )));
    let test_info = Arc::new(self.test_info(hook_id, output_dir));
    // Its context is not traced: a trace belongs to a test, and a hook has
    // no outcome to attach one to.
    let resources = Arc::new(TestBrowserResources::new(
      Arc::clone(browser),
      build_suite_effective_context_config(&self.config),
      test_info.output_dir.clone(),
      None,
      Arc::clone(&self.pool),
      false,
      self.heal_hook.clone(),
      self.config.resolved_mocks(),
    ));
    // An overlay, so the scope's own browser, context and page stay its own
    // while worker fixtures resolve on the worker's pool and are shared
    // with every test.
    let pool = worker_pool.child_overlay(build_suite_fixture_defs(&resources), FixtureScope::Worker);
    pool.inject("test_info", test_info);
    ActiveScope {
      scope: Arc::clone(scope),
      repeat_each_index: test_id.repeat_each_index,
      pool,
      resources,
      error: None,
    }
  }

  /// Leave the scopes `keep` does not want, innermost first: their
  /// `afterAll` hooks, then their fixtures. Every one of them is torn down
  /// whatever the others do, and what failed is returned.
  pub(super) async fn leave_scopes(
    &self,
    active: &mut ActiveScopes,
    keep: impl Fn(&SuiteScope) -> bool,
  ) -> Vec<String> {
    let mut errors = Vec::new();
    let (kept, mut leaving): (Vec<_>, Vec<_>) = std::mem::take(&mut active.entered)
      .into_iter()
      .partition(|entered| keep(&entered.scope));
    active.entered = kept;
    while let Some(entered) = leaving.pop() {
      let ActiveScope {
        scope,
        repeat_each_index,
        pool,
        resources,
        ..
      } = entered;
      let hooks = &scope.hooks.after_all;
      for (i, hook) in hooks.iter().enumerate() {
        let title = hook_title("afterAll", i, hooks.len());
        // No test is running: the step goes under a synthetic one named
        // after the scope.
        let step = ScopeHookStep {
          test_id: TestId {
            root_path: None,
            repeat_each_index,
            file: scope.key.clone(),
            suite: None,
            name: title.clone(),
            line: None,
            column: None,
          },
          step_id: format!("hook:afterAll:{}:{i}", scope.key),
          title,
        };
        if let Err(e) = self.run_scope_hook(hook, &pool, step).await {
          tracing::warn!(target: "ferridriver::worker", "afterAll error: {e}");
          errors.push(format!("afterAll failed for '{}': {e}", scope.key));
        }
      }
      errors.extend(
        self
          .bounded(&format!("fixtures of '{}'", scope.key), pool.teardown_all())
          .await
          .err(),
      );
      let close = async {
        resources.close().await;
        Ok(())
      };
      errors.extend(
        self
          .bounded(&format!("browser context of '{}'", scope.key), close)
          .await
          .err(),
      );
    }
    errors
  }

  /// Leave what `next`, the worker's next test, is not declared in.
  pub(super) async fn leave_scopes_before(
    &self,
    active: &mut ActiveScopes,
    next: Option<&TestAssignment>,
  ) -> Vec<String> {
    self
      .leave_scopes(active, |scope| {
        scope.lifetime == ScopeLifetime::Worker || next.is_some_and(|next| next.scope.is_within(&scope.key))
      })
      .await
  }

  /// What a hook of its own, or one piece of the worker's cleanup, may take.
  pub(super) fn hook_timeout(&self) -> Duration {
    Duration::from_millis(self.config.timeout)
  }

  /// One piece of the worker's cleanup, given up on once it has taken as
  /// long as a hook may, so that a worker that cannot let go still ends.
  pub(super) async fn bounded(
    &self,
    what: &str,
    cleanup: impl Future<Output = ferridriver::Result<()>>,
  ) -> Result<(), String> {
    let limit = self.hook_timeout();
    if limit.is_zero() {
      return cleanup.await.map_err(|e| e.to_string());
    }
    match ferridriver::pause::run_within(limit, cleanup).await {
      Ok(ended) => ended.map_err(|e| e.to_string()),
      Err(_) => Err(format!(
        "Tearing down the {what} exceeded the timeout of {}ms.",
        limit.as_millis()
      )),
    }
  }

  /// Run one `beforeAll` / `afterAll` hook on a budget of its own, reported
  /// as a step of `step.test_id`.
  async fn run_scope_hook(
    &self,
    hook: &SuiteHookFn,
    pool: &FixturePool,
    step: ScopeHookStep,
  ) -> Result<(), TestFailure> {
    if let Some(event_bus) = &self.event_bus {
      event_bus.emit(ReporterEvent::StepStarted(Arc::new(
        crate::reporter::StepStartedEvent {
          project: self.config.name.clone().unwrap_or_default(),
          test_id: step.test_id.clone(),
          step_id: step.step_id.clone(),
          parent_step_id: None,
          title: step.title.clone(),
          category: StepCategory::Hook,
          location: None,
          subtitle: None,
          params: None,
        },
      )));
    }
    let timeout = self.hook_timeout();
    if let Some(info) = pool.try_get_cached::<crate::model::TestInfo>("test_info") {
      info.progress.start_phase(timeout);
    }
    let start = Instant::now();
    let result = if timeout.is_zero() {
      run_caught(hook(pool.clone())).await
    } else {
      match ferridriver::pause::run_within(timeout, run_caught(hook(pool.clone()))).await {
        Ok(res) => res,
        Err(_) => Err(TestFailure::msg(format!(
          "{} timeout of {}ms exceeded.",
          step.title,
          timeout.as_millis()
        ))),
      }
    };
    if let Some(event_bus) = &self.event_bus {
      event_bus.emit(ReporterEvent::StepFinished(Arc::new(
        crate::reporter::StepFinishedEvent {
          project: self.config.name.clone().unwrap_or_default(),
          test_id: step.test_id,
          step_id: step.step_id,
          title: step.title,
          category: StepCategory::Hook,
          duration: start.elapsed(),
          error: result.as_ref().err().map(|failure| failure.message.clone()),
          metadata: None,
          annotations: Vec::new(),
        },
      )));
    }
    result
  }
}
