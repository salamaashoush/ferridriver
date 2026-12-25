//! Single BDD execution engine for all consumers (`TestRunner`, MCP, standalone).
//!
//! `ScenarioExecutor` handles step matching, hooks, variable interpolation,
//! timeouts, and result collection.  An optional `StepObserver` allows callers
//! to receive per-step events in real-time (`TestInfo` reporting in the test
//! runner, progress notifications in MCP, etc.).

use std::fmt::Write as _;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::hook::{Hook, HookPoint};
use crate::registry::StepRegistry;
use crate::scenario::{
  FailureOrigin, ScenarioExecution, ScenarioResult, ScenarioStatus, ScenarioStep, StepResult, StepStatus,
};
use crate::step::{MatchError, StepError};
use crate::translate::{ambiguous_step_message, undefined_step_message};
use crate::world::BrowserWorld;

// ── Step observer ───────────────────────────────────────────────────────────

/// Per-step event emitted during scenario execution.
pub struct StepEvent<'a> {
  /// The Gherkin step definition (keyword, original text, line number).
  pub step: &'a ScenarioStep,
  /// The interpolated step text (after `$variable` substitution).
  pub text: &'a str,
  /// The execution result for this step.
  pub result: &'a StepResult,
}

/// Callback for observing step execution in real-time.
///
/// `on_step_start` fires BEFORE an executed step's handler runs (never
/// for steps skipped after a failure), `on_step` after it completes or
/// is skipped. A live observer (the test runner's `TestInfo` bridge)
/// opens its step boundary in `on_step_start` so protocol actions the
/// handler performs nest under the step in trace recordings, and
/// closes it in `on_step`.
pub trait StepObserver: Send + Sync {
  fn on_step_start<'a>(
    &'a self,
    _step: &'a ScenarioStep,
    _text: &'a str,
  ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
    Box::pin(std::future::ready(()))
  }

  fn on_step<'a>(&'a self, event: StepEvent<'a>) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

  /// A hook around the scenario or the run is about to run.
  fn on_hook_start<'a>(&'a self, _hook: &'a Hook) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
    Box::pin(std::future::ready(()))
  }

  /// It has, with what it failed with.
  fn on_hook<'a>(&'a self, _hook: &'a Hook, _error: Option<String>) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
    Box::pin(std::future::ready(()))
  }
}

/// No-op observer used when no step reporting is needed.
pub(crate) struct NoopObserver;

impl StepObserver for NoopObserver {
  fn on_step<'a>(&'a self, _event: StepEvent<'a>) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
    Box::pin(std::future::ready(()))
  }
}

/// Executes BDD scenarios and individual steps without requiring the
/// `TestRunner` or `FixturePool`.
///
/// The caller is responsible for constructing a `BrowserWorld` with the
/// desired `Page` and `BrowserContext`.  The executor handles step matching,
/// hooks, variable interpolation, and result collection.
#[derive(Clone)]
pub struct ScenarioExecutor {
  registry: Arc<StepRegistry>,
  step_timeout: Duration,
  strict: bool,
  screenshot_on_failure: bool,
}

impl ScenarioExecutor {
  /// Create a new executor.
  #[must_use]
  pub fn new(registry: Arc<StepRegistry>, step_timeout: Duration, strict: bool, screenshot_on_failure: bool) -> Self {
    Self {
      registry,
      step_timeout,
      strict,
      screenshot_on_failure,
    }
  }

  /// Run a full scenario with hooks against the given world.
  ///
  /// Equivalent to `run_scenario_observed` with a no-op observer.
  pub async fn run_scenario(&self, world: &mut BrowserWorld, scenario: &ScenarioExecution) -> ScenarioResult {
    self.run_scenario_observed(world, scenario, &NoopObserver).await
  }

  /// Run a full scenario with hooks and a per-step observer: everything
  /// [`Self::run_steps`] does, then [`Self::run_after_hooks`].
  pub async fn run_scenario_observed(
    &self,
    world: &mut BrowserWorld,
    scenario: &ScenarioExecution,
    observer: &dyn StepObserver,
  ) -> ScenarioResult {
    let start = Instant::now();
    let mut ran = self.run_steps(world, scenario, observer).await;
    if let Err(message) = self.run_after_hooks(world, scenario, observer).await {
      ran.failed = true;
      append_error(&mut ran.error, message);
    }
    let failure_screenshot = if ran.failed {
      self.failure_screenshot(world).await
    } else {
      None
    };
    ScenarioResult {
      feature_name: scenario.feature_name.clone(),
      feature_path: scenario.feature_path.display().to_string(),
      scenario_name: scenario.name.clone(),
      status: ran.status(),
      steps: ran.steps,
      duration: start.elapsed(),
      attempt: 1,
      tags: scenario.tags.clone(),
      error: ran.error,
      origin: ran.origin,
      failure_screenshot,
    }
  }

  /// Run the `BeforeScenario` hooks, then the steps with their
  /// `BeforeStep`/`AfterStep` hooks. The observer is notified after each step
  /// completes or is skipped, enabling real-time reporting.
  pub async fn run_steps(
    &self,
    world: &mut BrowserWorld,
    scenario: &ScenarioExecution,
    observer: &dyn StepObserver,
  ) -> StepsRun {
    self.prepare_world(world, scenario);
    let mut ran = StepsRun::default();
    let mut stop_reason: Option<&'static str> = None;
    let mut explicitly_skipped = false;

    let before = self
      .registry
      .hooks()
      .run_scenario(HookPoint::BeforeScenario, world, &scenario.tags, observer)
      .await;
    if let Err(e) = before {
      ran.failed = true;
      ran.error = Some(format!("BeforeScenario hook failed: {}", e.display_named()));
      stop_reason = Some("skipped due to BeforeScenario hook failure");
    }

    // Stops after a step that failed, was skipped, or is pending or undefined.
    for step in &scenario.steps {
      if let Some(reason) = stop_reason {
        let sr = self.unreached(step, reason, explicitly_skipped);
        observer
          .on_step(StepEvent {
            step,
            text: &step.text,
            result: &sr,
          })
          .await;
        ran.steps.push(sr);
        continue;
      }

      let sr = self.execute_step(world, scenario, step, observer).await;
      ran.unfinished = matches!(
        sr.status,
        StepStatus::Undefined | StepStatus::Ambiguous | StepStatus::Pending
      );
      let failed = match sr.status {
        StepStatus::Passed => false,
        StepStatus::Failed | StepStatus::Ambiguous => {
          stop_reason = Some("skipped due to previous failure");
          true
        },
        StepStatus::Undefined => {
          stop_reason = Some("skipped due to previous undefined step");
          self.strict
        },
        StepStatus::Pending => {
          stop_reason = Some("skipped due to previous pending step");
          self.strict
        },
        StepStatus::Skipped => {
          stop_reason = Some("skipped due to previous skipped step");
          explicitly_skipped = true;
          false
        },
      };
      if failed {
        ran.failed = true;
        ran.error.clone_from(&sr.error);
        ran.origin.clone_from(&sr.origin);
      }
      ran.steps.push(sr);
    }
    ran
  }

  /// The result of a step that is not run, `reason` saying why. One without
  /// a definition is still told of, unless a step skipped the scenario.
  fn unreached(&self, step: &ScenarioStep, reason: &str, explicitly_skipped: bool) -> StepResult {
    let matched = (!explicitly_skipped).then(|| self.registry.find_match(&step.text));
    let (status, error) = match matched {
      Some(Err(MatchError::Undefined { text, suggestions })) => {
        (StepStatus::Undefined, undefined_step_message(step, &text, &suggestions))
      },
      Some(Err(MatchError::Ambiguous {
        text,
        matches,
        expressions,
      })) => (
        StepStatus::Ambiguous,
        ambiguous_step_message(&text, &matches, &expressions),
      ),
      _ => (StepStatus::Skipped, reason.to_string()),
    };
    StepResult {
      keyword: step.keyword.clone(),
      text: step.text.clone(),
      status,
      duration: Duration::ZERO,
      error: Some(error),
      origin: FailureOrigin::default(),
    }
  }

  /// Run the `AfterScenario` hooks, every one of them even when one fails.
  ///
  /// # Errors
  ///
  /// What the ones that failed said.
  pub async fn run_after_hooks(
    &self,
    world: &mut BrowserWorld,
    scenario: &ScenarioExecution,
    observer: &dyn StepObserver,
  ) -> Result<(), String> {
    self
      .registry
      .hooks()
      .run_scenario(HookPoint::AfterScenario, world, &scenario.tags, observer)
      .await
      .map_err(|e| format!("AfterScenario hook failed: {}", e.display_named()))
  }

  /// A picture of the page a scenario failed on, when those are wanted and
  /// it had one.
  pub async fn failure_screenshot(&self, world: &BrowserWorld) -> Option<Vec<u8>> {
    if !self.screenshot_on_failure {
      return None;
    }
    world.page().ok()?.screenshot().await.ok()
  }

  fn prepare_world(&self, world: &mut BrowserWorld, scenario: &ScenarioExecution) {
    if world.registry_arc().as_ref().map(Arc::as_ptr) != Some(Arc::as_ptr(&self.registry)) {
      world.set_registry(Arc::clone(&self.registry));
    }
    if let Some(dir) = scenario.feature_path.parent() {
      world.set_feature_dir(dir.to_path_buf());
    }
    if let Some(values) = &scenario.example_values {
      for (key, val) in values {
        world.set_var(key, val);
      }
    }
  }

  /// Run one step with its `BeforeStep`/`AfterStep` hooks, reporting its
  /// start and result to `observer`.
  async fn execute_step(
    &self,
    world: &mut BrowserWorld,
    scenario: &ScenarioExecution,
    step: &ScenarioStep,
    observer: &dyn StepObserver,
  ) -> StepResult {
    let text = world.interpolate(&step.text);
    let step_start = Instant::now();

    // Live step boundary: the observer opens its step (reporter
    // event + trace span) before the handler runs.
    observer.on_step_start(step, &text).await;

    if self.registry.find_match(&text).is_err() {
      let (status, failure) = self.run_matched_step(world, &text, step).await;
      let result = StepResult {
        keyword: step.keyword.clone(),
        text: text.clone(),
        status,
        duration: step_start.elapsed(),
        error: failure.as_ref().map(ToString::to_string),
        origin: FailureOrigin::of(failure, || {
          format!("at {}:{}:1", scenario.feature_path.display(), step.line)
        }),
      };
      observer
        .on_step(StepEvent {
          step,
          text: &text,
          result: &result,
        })
        .await;
      return result;
    }

    // BeforeStep hooks: failure prevents the step body from running and fails the step.
    let (mut status, failure) = if let Err(e) = self
      .registry
      .hooks()
      .run_step(HookPoint::BeforeStep, world, &text, &scenario.tags)
      .await
    {
      (
        StepStatus::Failed,
        Some(StepError::from(format!(
          "BeforeStep hook failed: {}",
          e.display_named()
        ))),
      )
    } else {
      self.run_matched_step(world, &text, step).await
    };
    let mut error = failure.as_ref().map(ToString::to_string);

    // AfterStep hooks (always run, even when BeforeStep or step body failed).
    if let Err(e) = self
      .registry
      .hooks()
      .run_step(HookPoint::AfterStep, world, &text, &scenario.tags)
      .await
    {
      let hook_msg = format!("AfterStep hook failed: {}", e.display_named());
      status = StepStatus::Failed;
      match &mut error {
        Some(existing) => {
          existing.push('\n');
          existing.push_str(&hook_msg);
        },
        None => error = Some(hook_msg),
      }
    }

    let sr = StepResult {
      keyword: step.keyword.clone(),
      text: text.clone(),
      status,
      duration: step_start.elapsed(),
      error,
      origin: FailureOrigin::of(failure, || {
        format!("at {}:{}:1", scenario.feature_path.display(), step.line)
      }),
    };

    observer
      .on_step(StepEvent {
        step,
        text: &text,
        result: &sr,
      })
      .await;

    sr
  }

  async fn run_matched_step(
    &self,
    world: &mut BrowserWorld,
    text: &str,
    step: &ScenarioStep,
  ) -> (StepStatus, Option<StepError>) {
    let step_match = match self.registry.find_match(text) {
      Ok(m) => m,
      Err(MatchError::Undefined { text: t, suggestions }) => {
        let msg = undefined_step_message(step, &t, &suggestions);
        return (StepStatus::Undefined, Some(StepError::from(msg)));
      },
      Err(MatchError::Ambiguous {
        text: t,
        matches,
        expressions,
      }) => {
        let msg = ambiguous_step_message(&t, &matches, &expressions);
        return (StepStatus::Ambiguous, Some(StepError::from(msg)));
      },
      Err(e @ MatchError::ParamParse { .. }) => {
        return (StepStatus::Failed, Some(StepError::from(e.to_string())));
      },
    };

    let table_data = step.table.as_ref();
    let docstring = step.docstring.as_ref().map(|docstring| docstring.content.as_str());
    let handler = &step_match.def.handler;
    let params = step_match.params;

    match ferridriver::pause::run_within(self.step_timeout, handler(world, params, table_data, docstring)).await {
      Ok(Ok(())) => (StepStatus::Passed, None),
      Ok(Err(e)) if e.is_skipped() => (StepStatus::Skipped, Some(e)),
      Ok(Err(e)) if e.is_pending() => (StepStatus::Pending, Some(e)),
      Ok(Err(e)) => (StepStatus::Failed, Some(e)),
      Err(_) => (
        StepStatus::Failed,
        Some(StepError::from(format!(
          "step timed out after {}ms",
          self.step_timeout.as_millis()
        ))),
      ),
    }
  }

  /// Execute a single BDD step (for interactive / REPL use).
  ///
  /// Matches the step text against the registry and invokes the handler
  /// directly.  No hooks are executed -- use `run_scenario` for full
  /// lifecycle.
  pub async fn run_step(
    &self,
    world: &mut BrowserWorld,
    text: &str,
    table: Option<&crate::data_table::DataTable>,
    docstring: Option<&str>,
  ) -> StepResult {
    // Ensure registry is set for step composition (skip if already set to same).
    if world.registry_arc().as_ref().map(Arc::as_ptr) != Some(Arc::as_ptr(&self.registry)) {
      world.set_registry(Arc::clone(&self.registry));
    }

    let interpolated = world.interpolate(text);
    let start = Instant::now();

    let (status, error) = match self.registry.find_match(&interpolated) {
      Ok(step_match) => {
        let handler = &step_match.def.handler;
        match ferridriver::pause::run_within(self.step_timeout, handler(world, step_match.params, table, docstring))
          .await
        {
          Ok(Ok(())) => (StepStatus::Passed, None),
          Ok(Err(e)) if e.is_skipped() => (StepStatus::Skipped, Some(e.to_string())),
          Ok(Err(e)) if e.is_pending() => (StepStatus::Pending, Some(e.to_string())),
          Ok(Err(e)) => (StepStatus::Failed, Some(e.to_string())),
          Err(_) => (
            StepStatus::Failed,
            Some(format!("step timed out after {}ms", self.step_timeout.as_millis())),
          ),
        }
      },
      Err(MatchError::Undefined { text: t, suggestions }) => {
        let mut msg = format!("undefined step: \"{t}\"");
        if !suggestions.is_empty() {
          msg.push_str("\n  did you mean:");
          for s in &suggestions {
            let _ = write!(msg, "\n    - {s}");
          }
        }
        (StepStatus::Undefined, Some(msg))
      },
      Err(MatchError::Ambiguous {
        text: t,
        matches,
        expressions,
      }) => {
        let mut msg = format!("ambiguous step: \"{t}\" matched {} definitions:", matches.len());
        for (i, (loc, expr)) in matches.iter().zip(expressions.iter()).enumerate() {
          let _ = write!(msg, "\n  {}. {} ({})", i + 1, expr, loc);
        }
        (StepStatus::Ambiguous, Some(msg))
      },
      Err(e @ MatchError::ParamParse { .. }) => (StepStatus::Failed, Some(e.to_string())),
    };

    StepResult {
      keyword: String::new(),
      text: interpolated,
      status,
      duration: start.elapsed(),
      error,
      origin: FailureOrigin::default(),
    }
  }

  /// Access the step registry.
  #[must_use]
  pub fn registry(&self) -> &StepRegistry {
    &self.registry
  }
}

/// How a scenario went up to its `AfterScenario` hooks.
#[derive(Default)]
pub struct StepsRun {
  pub steps: Vec<StepResult>,
  /// A step or a `BeforeScenario` hook failed, with `error`.
  pub failed: bool,
  pub error: Option<String>,
  pub origin: FailureOrigin,
  /// It failed for want of a definition, which another attempt lacks too.
  pub unfinished: bool,
}

impl StepsRun {
  #[must_use]
  pub fn status(&self) -> ScenarioStatus {
    let any = |status| self.steps.iter().any(|step| step.status == status);
    if self.failed {
      ScenarioStatus::Failed
    } else if any(StepStatus::Undefined) {
      ScenarioStatus::Undefined
    } else if any(StepStatus::Pending) {
      ScenarioStatus::Pending
    } else if any(StepStatus::Skipped) {
      ScenarioStatus::Skipped
    } else {
      ScenarioStatus::Passed
    }
  }
}

impl FailureOrigin {
  /// What `failure` knows, with `step` for one that names no line.
  fn of(failure: Option<StepError>, step: impl FnOnce() -> String) -> Self {
    failure.map_or_default(|failure| Self {
      location: failure.location.or_else(|| Some(step())),
      error_context: failure.error_context,
    })
  }
}

fn append_error(slot: &mut Option<String>, message: String) {
  match slot {
    Some(existing) => {
      existing.push('\n');
      existing.push_str(&message);
    },
    None => *slot = Some(message),
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Mutex;
  use std::sync::atomic::{AtomicBool, Ordering};

  use super::*;
  use crate::hook::{Hook, HookHandler};
  use crate::step::{StepKind, StepLocation};

  fn make_world() -> BrowserWorld {
    let test_info = Arc::new(ferridriver_test::model::TestInfo::new_anonymous());
    let request = Arc::new(ferridriver::http_client::HttpClient::new(
      ferridriver::http_client::HttpClientOptions::default(),
    ));
    BrowserWorld::without_browser(test_info, request, ferridriver_test::config::BrowserConfig::default())
  }

  fn make_scenario(steps: &[&str]) -> ScenarioExecution {
    ScenarioExecution {
      feature_name: "Test Feature".into(),
      feature_path: std::path::PathBuf::from("test.feature"),
      name: "Test Scenario".into(),
      steps: steps
        .iter()
        .enumerate()
        .map(|(i, text)| ScenarioStep {
          keyword: "Given ".into(),
          text: (*text).to_string(),
          line: i + 2,
          ..Default::default()
        })
        .collect(),
      location: "test.feature:1".into(),
      ..Default::default()
    }
  }

  struct RecordingObserver {
    statuses: Mutex<Vec<(String, StepStatus)>>,
  }

  impl StepObserver for RecordingObserver {
    fn on_step<'a>(&'a self, event: StepEvent<'a>) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
      let entry = (event.text.to_string(), event.result.status);
      Box::pin(async move {
        self.statuses.lock().unwrap().push(entry);
      })
    }
  }

  #[tokio::test]
  async fn a_failed_scenario_keeps_where_its_step_failed() {
    let raised = StepError {
      location: Some("at tests/steps.rs:12:5".into()),
      error_context: Some("- button \"Pay\"".into()),
      ..StepError::from("no receipt")
    };
    let mut reg = StepRegistry::empty();
    for (text, error) in [
      ("a located step", raised),
      ("a built-in step", StepError::from("hidden")),
    ] {
      reg
        .register(
          StepKind::Given,
          text,
          Arc::new(move |_, _, _, _| {
            let error = error.clone();
            Box::pin(async move { Err(error) })
          }),
          StepLocation::new("steps.rs", 1),
        )
        .unwrap();
    }
    let executor = ScenarioExecutor::new(Arc::new(reg), Duration::from_secs(5), true, false);

    let located = executor
      .run_scenario(&mut make_world(), &make_scenario(&["a located step"]))
      .await;
    assert_eq!(located.origin.location.as_deref(), Some("at tests/steps.rs:12:5"));
    assert_eq!(located.origin.error_context.as_deref(), Some("- button \"Pay\""));

    let built_in = executor
      .run_scenario(&mut make_world(), &make_scenario(&["a built-in step"]))
      .await;
    assert_eq!(built_in.origin.location.as_deref(), Some("at test.feature:2:1"));
  }

  #[tokio::test]
  async fn before_scenario_failure_skips_steps_notifies_observer_and_runs_after_scenario() {
    let mut reg = StepRegistry::empty();
    let after_ran = Arc::new(AtomicBool::new(false));
    let after_flag = Arc::clone(&after_ran);

    reg.hooks_mut().register(Hook {
      point: HookPoint::BeforeScenario,
      tag_filter: None,
      order: 0,
      handler: HookHandler::Global(Arc::new(|| {
        Box::pin(async { Err(ferridriver::FerriError::backend("setup failed")) })
      })),
      location: StepLocation::new("test.rs", 1),
    });
    reg.hooks_mut().register(Hook {
      point: HookPoint::AfterScenario,
      tag_filter: None,
      order: 0,
      handler: HookHandler::Global(Arc::new(move || {
        let after_flag = Arc::clone(&after_flag);
        Box::pin(async move {
          after_flag.store(true, Ordering::SeqCst);
          Ok(())
        })
      })),
      location: StepLocation::new("test.rs", 2),
    });
    reg
      .register(
        StepKind::Given,
        "step a",
        Arc::new(|_, _, _, _| Box::pin(async { Ok(()) })),
        StepLocation::new("test.rs", 3),
      )
      .unwrap();

    let executor = ScenarioExecutor::new(Arc::new(reg), Duration::from_secs(5), false, false);
    let observer = RecordingObserver {
      statuses: Mutex::new(Vec::new()),
    };
    let mut world = make_world();
    let scenario = make_scenario(&["step a", "step b"]);

    let res = executor.run_scenario_observed(&mut world, &scenario, &observer).await;
    assert_eq!(res.status, ScenarioStatus::Failed);
    assert!(after_ran.load(Ordering::SeqCst), "AfterScenario must still run");
    assert_eq!(res.steps.len(), 2);
    assert_eq!(
      *observer.statuses.lock().unwrap(),
      vec![
        ("step a".to_string(), StepStatus::Skipped),
        // It has no definition, which is told of whether it is reached or not.
        ("step b".to_string(), StepStatus::Undefined),
      ]
    );
  }

  #[tokio::test]
  async fn before_step_failure_fails_step_skips_body_and_runs_after_step() {
    let mut reg = StepRegistry::empty();
    let body_ran = Arc::new(AtomicBool::new(false));
    let after_step_ran = Arc::new(AtomicBool::new(false));
    let b = Arc::clone(&body_ran);
    let a = Arc::clone(&after_step_ran);
    reg.hooks_mut().register(Hook {
      point: HookPoint::BeforeStep,
      tag_filter: None,
      order: 0,
      handler: HookHandler::Global(Arc::new(|| {
        Box::pin(async { Err(ferridriver::FerriError::backend("before step err")) })
      })),
      location: StepLocation::new("test.rs", 1),
    });
    reg.hooks_mut().register(Hook {
      point: HookPoint::AfterStep,
      tag_filter: None,
      order: 0,
      handler: HookHandler::Global(Arc::new(move || {
        let a = Arc::clone(&a);
        Box::pin(async move {
          a.store(true, Ordering::SeqCst);
          Ok(())
        })
      })),
      location: StepLocation::new("test.rs", 2),
    });
    reg
      .register(
        StepKind::Given,
        "ok step",
        Arc::new(move |_, _, _, _| {
          let b = Arc::clone(&b);
          Box::pin(async move {
            b.store(true, Ordering::SeqCst);
            Ok(())
          })
        }),
        StepLocation::new("test.rs", 3),
      )
      .unwrap();

    let executor = ScenarioExecutor::new(Arc::new(reg), Duration::from_secs(5), false, false);
    let mut world = make_world();
    let res = executor.run_scenario(&mut world, &make_scenario(&["ok step"])).await;
    assert_eq!(res.status, ScenarioStatus::Failed);
    assert!(!body_ran.load(Ordering::SeqCst));
    assert!(after_step_ran.load(Ordering::SeqCst));
  }

  #[tokio::test]
  async fn after_step_and_after_scenario_errors_fail_execution() {
    let mut world = make_world();

    // 1. AfterStep failure fails the step and scenario.
    let mut after_step_reg = StepRegistry::empty();
    after_step_reg
      .register(
        StepKind::Given,
        "ok step",
        Arc::new(|_, _, _, _| Box::pin(async { Ok(()) })),
        StepLocation::new("test.rs", 1),
      )
      .unwrap();
    after_step_reg.hooks_mut().register(Hook {
      point: HookPoint::AfterStep,
      tag_filter: None,
      order: 0,
      handler: HookHandler::Global(Arc::new(|| {
        Box::pin(async { Err(ferridriver::FerriError::backend("after step err")) })
      })),
      location: StepLocation::new("test.rs", 2),
    });
    let after_step_result = ScenarioExecutor::new(Arc::new(after_step_reg), Duration::from_secs(5), false, false)
      .run_scenario(&mut world, &make_scenario(&["ok step", "ok step"]))
      .await;
    assert_eq!(after_step_result.status, ScenarioStatus::Failed);
    assert_eq!(after_step_result.steps[0].status, StepStatus::Failed);
    assert_eq!(after_step_result.steps[1].status, StepStatus::Skipped);

    // 3. AfterScenario failure fails an otherwise passing scenario.
    let mut after_scenario_reg = StepRegistry::empty();
    after_scenario_reg
      .register(
        StepKind::Given,
        "ok step",
        Arc::new(|_, _, _, _| Box::pin(async { Ok(()) })),
        StepLocation::new("test.rs", 1),
      )
      .unwrap();
    after_scenario_reg.hooks_mut().register(Hook {
      point: HookPoint::AfterScenario,
      tag_filter: None,
      order: 0,
      handler: HookHandler::Global(Arc::new(|| {
        Box::pin(async { Err(ferridriver::FerriError::backend("teardown boom")) })
      })),
      location: StepLocation::new("test.rs", 2),
    });
    let after_scenario_result =
      ScenarioExecutor::new(Arc::new(after_scenario_reg), Duration::from_secs(5), false, false)
        .run_scenario(&mut world, &make_scenario(&["ok step"]))
        .await;
    assert_eq!(after_scenario_result.status, ScenarioStatus::Failed);
    assert!(
      after_scenario_result
        .error
        .as_deref()
        .unwrap_or("")
        .contains("teardown boom")
    );
  }

  #[tokio::test]
  async fn distinguishes_undefined_pending_and_skipped_and_stops_subsequent_steps() {
    let mut reg = StepRegistry::empty();
    let second_ran = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&second_ran);
    reg
      .register(
        StepKind::Given,
        "pending step",
        Arc::new(|_, _, _, _| Box::pin(async { Err(StepError::pending("todo")) })),
        StepLocation::new("test.rs", 1),
      )
      .unwrap();
    reg
      .register(
        StepKind::Given,
        "skipped step",
        Arc::new(|_, _, _, _| Box::pin(async { Err(StepError::skipped("not applicable")) })),
        StepLocation::new("test.rs", 2),
      )
      .unwrap();
    reg
      .register(
        StepKind::Then,
        "following step",
        Arc::new(move |_, _, _, _| {
          let flag = Arc::clone(&flag);
          Box::pin(async move {
            flag.store(true, Ordering::SeqCst);
            Ok(())
          })
        }),
        StepLocation::new("test.rs", 3),
      )
      .unwrap();

    let executor = ScenarioExecutor::new(Arc::new(reg), Duration::from_secs(5), false, false);
    let mut world = make_world();

    let undef = executor
      .run_scenario(&mut world, &make_scenario(&["no such step", "following step"]))
      .await;
    assert_eq!(undef.status, ScenarioStatus::Undefined);
    assert_eq!(undef.steps[0].status, StepStatus::Undefined);
    assert_eq!(undef.steps[1].status, StepStatus::Skipped);
    assert!(!second_ran.load(Ordering::SeqCst));

    let pend = executor
      .run_scenario(&mut world, &make_scenario(&["pending step", "following step"]))
      .await;
    assert_eq!(pend.status, ScenarioStatus::Pending);
    assert_eq!(pend.steps[0].status, StepStatus::Pending);
    assert_eq!(pend.steps[1].status, StepStatus::Skipped);
    assert!(!second_ran.load(Ordering::SeqCst));

    let skip = executor
      .run_scenario(&mut world, &make_scenario(&["skipped step", "following step"]))
      .await;
    assert_eq!(skip.status, ScenarioStatus::Skipped);
    assert_eq!(skip.steps[0].status, StepStatus::Skipped);
    assert_eq!(skip.steps[1].status, StepStatus::Skipped);
    assert!(!second_ran.load(Ordering::SeqCst));
  }
}
