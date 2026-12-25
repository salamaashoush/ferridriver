//! A run told as Cucumber Messages: the documents its plans came with, and
//! what became of each hook and step in them.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::{Value, json};

use crate::model::{Attachment, AttachmentBody, StepStatus, TestOutcome, TestStep};
use crate::reporter::api::{PlanDocuments, RunPreamble};
use crate::reporter::{ReporterEvent, RunHookOutcome, RunStatus};

/// The version of the protocol these follow.
const PROTOCOL_VERSION: &str = "35.0.0";

const RUN_ID: &str = "run";

/// The scenarios of one plan.
struct Cases {
  projects: Vec<String>,
  /// By the pickle each is made from.
  by_pickle: FxHashMap<String, Value>,
  /// By the pickle step each is for.
  suggestions: FxHashMap<String, Value>,
}

/// Turns the events of a run into envelopes.
#[derive(Default)]
pub struct Envelopes {
  plans: Vec<Cases>,
  /// The cases already described, and the run hooks told so far.
  described: FxHashSet<String>,
  run_hooks: usize,
  run_hook_failed: bool,
  error: Option<String>,
}

impl Envelopes {
  /// What `event` adds to the stream.
  pub fn of(&mut self, event: &ReporterEvent) -> Vec<Value> {
    match event {
      ReporterEvent::RunStarted {
        preamble, start_time, ..
      } => self.run_started(preamble, *start_time),
      ReporterEvent::TestFinished { outcome } => self.attempt(outcome),
      ReporterEvent::RunHookFinished(hook) => {
        self.run_hook_failed |= hook.error.is_some();
        self.run_hook(hook)
      },
      ReporterEvent::RunError { error, .. } => {
        self.error.get_or_insert_with(|| error.message.clone());
        Vec::new()
      },
      ReporterEvent::RunFinished { status, .. } => {
        let mut finished = json!({
          "testRunStartedId": RUN_ID,
          "success": *status == RunStatus::Passed,
          "timestamp": timestamp(SystemTime::now()),
        });
        if let Some(error) = self.error.take() {
          finished["exception"] = exception(&error);
          finished["message"] = json!(error);
        }
        vec![json!({ "testRunFinished": finished })]
      },
      _ => Vec::new(),
    }
  }

  fn run_started(&mut self, preamble: &RunPreamble, started: SystemTime) -> Vec<Value> {
    let mut out = vec![meta()];
    let mut told = FxHashSet::default();
    for PlanDocuments { projects, messages } in &preamble.documents {
      let mut plan = Cases {
        projects: projects.clone(),
        by_pickle: FxHashMap::default(),
        suggestions: FxHashMap::default(),
      };
      for message in messages {
        if let Some(case) = message.get("testCase") {
          plan.by_pickle.insert(text(case, "pickleId"), case.clone());
        } else if let Some(suggestion) = message.get("suggestion") {
          plan
            .suggestions
            .insert(text(suggestion, "pickleStepId"), suggestion.clone());
        } else if told.insert(message.to_string()) {
          out.push(message.clone());
        }
      }
      self.plans.push(plan);
    }
    out.push(json!({ "testRunStarted": { "id": RUN_ID, "timestamp": timestamp(started) } }));
    out
  }

  /// One attempt at a scenario, `Vec::new()` for a test that is not one.
  fn attempt(&mut self, outcome: &TestOutcome) -> Vec<Value> {
    let pickle = outcome.case_metadata.as_ref().map(|source| text(source, "pickleId"));
    let project = &outcome.project_name;
    let plan = self.plans.iter().find(|plan| plan.projects.contains(project));
    let Some((plan, case)) = plan.and_then(|plan| Some((plan, plan.by_pickle.get(&pickle?)?))) else {
      return Vec::new();
    };

    // The same scenario is a case of its own in each project and repetition.
    let mut case = case.clone();
    let suffix = match outcome.test_id.repeat_each_index {
      0 if project.is_empty() => String::new(),
      0 => format!(" {project}"),
      repetition => format!(" {project} {repetition}"),
    };
    let case_id = text(&case, "id") + &suffix;
    case["id"] = json!(case_id);
    case["testRunStartedId"] = json!(RUN_ID);
    let mut test_steps = Vec::new();
    for step in case["testSteps"].as_array_mut().into_iter().flatten() {
      let id = text(step, "id") + &suffix;
      step["id"] = json!(id);
      test_steps.push((id, text(step, "hookId"), text(step, "pickleStepId")));
    }

    let results = Results::of(outcome, &test_steps);
    // A `BeforeAll` that failed has said why nothing of it could run.
    if self.run_hook_failed && results.steps.iter().all(|result| result.step.is_none()) {
      return Vec::new();
    }

    let mut out = Vec::new();
    if self.described.insert(case_id.clone()) {
      out.push(json!({ "testCase": case }));
    }
    let attempt = outcome.attempt.saturating_sub(1);
    let started = format!("{case_id} attempt {attempt}");
    out.push(json!({ "testCaseStarted": {
      "id": started,
      "testCaseId": case_id,
      "attempt": attempt,
      "workerId": outcome.worker_index.to_string(),
      "timestamp": timestamp(outcome.start_time),
    } }));

    let mut clock = outcome.start_time;
    for (at, (id, _, pickle_step)) in test_steps.iter().enumerate() {
      let result = &results.steps[at];
      clock = result.step.map_or(clock, |step| step.start_time);
      let about = json!({ "testCaseStartedId": started, "testStepId": id });
      out.push(json!({ "testStepStarted": with(&about, "timestamp", timestamp(clock)) }));
      if result.status == "UNDEFINED"
        && let Some(suggestion) = plan.suggestions.get(pickle_step)
      {
        out.push(json!({ "suggestion": suggestion }));
      }
      clock += result.duration;
      let attached = results.attachments.iter().filter(|(owner, _)| *owner == at);
      out.extend(attached.filter_map(|(_, attachment)| attach(attachment, &about, clock)));
      let finished = with(&about, "testStepResult", result.message());
      out.push(json!({ "testStepFinished": with(&finished, "timestamp", timestamp(clock)) }));
    }
    out.push(json!({ "testCaseFinished": {
      "testCaseStartedId": started,
      "timestamp": timestamp(outcome.start_time + outcome.duration),
      "willBeRetried": outcome.status.is_failure() && outcome.attempt < outcome.max_attempts,
    } }));
    out
  }

  fn run_hook(&mut self, hook: &RunHookOutcome) -> Vec<Value> {
    self.run_hooks += 1;
    let id = format!("run hook {}", self.run_hooks);
    let finished = hook.start_time + hook.duration;
    let result = StepResult {
      step: None,
      status: if hook.error.is_some() { "FAILED" } else { "PASSED" },
      duration: hook.duration,
      error: hook.error.as_deref(),
    };
    let about = json!({ "testRunHookStartedId": id });
    let mut out = vec![json!({ "testRunHookStarted": {
      "id": id,
      "testRunStartedId": RUN_ID,
      "hookId": hook.hook_id,
      "workerId": hook.worker_id.to_string(),
      "timestamp": timestamp(hook.start_time),
    } })];
    let attachments = hook.attachments.iter();
    out.extend(attachments.filter_map(|attachment| attach(attachment, &about, finished)));
    let ended = with(&about, "result", result.message());
    out.push(json!({ "testRunHookFinished": with(&ended, "timestamp", timestamp(finished)) }));
    out
  }
}

/// How one hook or step of a scenario went.
struct StepResult<'a> {
  /// `None` where the run never got to it.
  step: Option<&'a TestStep>,
  status: &'static str,
  duration: Duration,
  error: Option<&'a str>,
}

impl StepResult<'_> {
  fn message(&self) -> Value {
    let mut result = json!({ "status": self.status, "duration": seconds(self.duration) });
    if let Some(error) = self.error {
      result["message"] = json!(error);
      if self.status == "FAILED" {
        result["exception"] = exception(error);
      }
    }
    result
  }
}

struct Results<'a> {
  /// In the order of the case's test steps.
  steps: Vec<StepResult<'a>>,
  /// With the test step each belongs to.
  attachments: Vec<(usize, &'a Attachment)>,
}

impl<'a> Results<'a> {
  fn of(outcome: &'a TestOutcome, test_steps: &[(String, String, String)]) -> Self {
    let mut taken = Vec::new();
    find_steps(&outcome.steps, &mut taken);
    let mut steps = Vec::with_capacity(test_steps.len());
    let mut owners: FxHashMap<&str, usize> = FxHashMap::default();
    for (at, (_, hook, pickle_step)) in test_steps.iter().enumerate() {
      let key = if hook.is_empty() { pickle_step } else { hook };
      let step = taken.iter().find(|(id, _)| id == key).map(|(_, step)| *step);
      if let Some(step) = step {
        own(step, at, &mut owners);
      }
      steps.push(StepResult {
        step,
        status: step.map_or("SKIPPED", status),
        duration: step.map_or(Duration::ZERO, |step| step.duration),
        error: step.and_then(|step| step.error.as_deref()),
      });
    }

    let last_run = steps.iter().rposition(|result| result.step.is_some());
    let last_run = last_run.unwrap_or_else(|| steps.len().saturating_sub(1));
    let failed = steps.iter().position(|result| result.status == "FAILED");
    // Something around the steps failed, which only a step can tell of.
    if outcome.status.is_failure()
      && steps.iter().all(|result| matches!(result.status, "PASSED" | "SKIPPED"))
      && let Some(result) = steps.get_mut(last_run)
    {
      result.status = "FAILED";
      result.error = outcome.error.as_ref().map(|error| error.message.as_str());
    }

    let stray = failed.unwrap_or(last_run);
    let owner = |attachment: &Attachment| {
      let step = attachment.step_id.as_deref();
      step.and_then(|id| owners.get(id)).copied().unwrap_or(stray)
    };
    // The prompt that goes with a failure is written for a model to read.
    let attachments = outcome.attachments.iter().filter(|a| a.name != "error-context");
    Self {
      attachments: attachments.map(|attachment| (owner(attachment), attachment)).collect(),
      steps,
    }
  }
}

/// The hooks and steps among `steps`, by what the plan's documents call them.
fn find_steps<'a>(steps: &'a [TestStep], into: &mut Vec<(&'a str, &'a TestStep)>) {
  for step in steps {
    let metadata = step.metadata.as_ref();
    let named = metadata.and_then(|metadata| metadata.get("bdd_step").or_else(|| metadata.get("bdd_hook")));
    match named.and_then(Value::as_str) {
      Some(id) => into.push((id, step)),
      None => find_steps(&step.steps, into),
    }
  }
}

/// `step` and all within it belong to the test step `at`.
fn own<'a>(step: &'a TestStep, at: usize, owners: &mut FxHashMap<&'a str, usize>) {
  owners.insert(&step.step_id, at);
  for inner in &step.steps {
    own(inner, at, owners);
  }
}

/// Cucumber's name for how `step` went, which knows more than ours do.
pub(super) fn status(step: &TestStep) -> &'static str {
  let known = step.metadata.as_ref().and_then(|metadata| metadata.get("bdd_status"));
  match (known.and_then(Value::as_str), &step.status) {
    (Some("UNDEFINED"), _) => "UNDEFINED",
    (Some("AMBIGUOUS"), _) => "AMBIGUOUS",
    (Some("PENDING"), _) | (_, StepStatus::Pending) => "PENDING",
    (_, StepStatus::Passed) => "PASSED",
    (_, StepStatus::Failed) => "FAILED",
    (_, StepStatus::Skipped) => "SKIPPED",
  }
}

fn attach(attachment: &Attachment, about: &Value, at: SystemTime) -> Option<Value> {
  let read;
  let bytes = match &attachment.body {
    AttachmentBody::Bytes(bytes) => bytes,
    AttachmentBody::Path(path) => {
      read = std::fs::read(path).ok()?;
      &read
    },
  };
  let media_type = attachment.content_type.as_str();
  let textual = media_type.starts_with("text/") || media_type.contains("json") || media_type.contains("xml");
  let (body, encoding) = match std::str::from_utf8(bytes) {
    Ok(body) if textual => (body.to_string(), "IDENTITY"),
    _ => (base64::engine::general_purpose::STANDARD.encode(bytes), "BASE64"),
  };
  let mut message = with(about, "body", json!(body));
  message["contentEncoding"] = json!(encoding);
  message["mediaType"] = json!(media_type);
  // Any other name says what it is, not what to save it as.
  if attachment.name.contains('.') {
    message["fileName"] = json!(attachment.name);
  }
  message["timestamp"] = timestamp(at);
  Some(json!({ "attachment": message }))
}

fn meta() -> Value {
  let mut meta = json!({
    "protocolVersion": PROTOCOL_VERSION,
    "implementation": { "name": "ferridriver", "version": env!("CARGO_PKG_VERSION") },
    "runtime": { "name": "ferridriver", "version": env!("CARGO_PKG_VERSION") },
    "os": { "name": std::env::consts::OS },
    "cpu": { "name": std::env::consts::ARCH },
  });
  if let Some(ci) = ci() {
    meta["ci"] = ci;
  }
  json!({ "meta": meta })
}

/// The build this runs in, where one of the usual servers runs it.
fn ci() -> Option<Value> {
  let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
  let (name, url, number, remote, revision, branch) = if var("GITHUB_ACTIONS").is_some() {
    let repository = format!("{}/{}", var("GITHUB_SERVER_URL")?, var("GITHUB_REPOSITORY")?);
    let run = var("GITHUB_RUN_ID").map(|run| format!("{repository}/actions/runs/{run}"));
    let branch = var("GITHUB_HEAD_REF").or_else(|| var("GITHUB_REF_NAME"));
    let number = var("GITHUB_RUN_NUMBER");
    let revision = var("GITHUB_SHA");
    ("GitHub Actions", run, number, Some(repository), revision, branch)
  } else if var("GITLAB_CI").is_some() {
    let branch = var("CI_COMMIT_REF_NAME");
    let revision = var("CI_COMMIT_SHA");
    let remote = var("CI_PROJECT_URL");
    (
      "GitLab CI",
      var("CI_JOB_URL"),
      var("CI_JOB_ID"),
      remote,
      revision,
      branch,
    )
  } else if var("JENKINS_URL").is_some() {
    let branch = var("GIT_BRANCH");
    let revision = var("GIT_COMMIT");
    (
      "Jenkins",
      var("BUILD_URL"),
      var("BUILD_NUMBER"),
      var("GIT_URL"),
      revision,
      branch,
    )
  } else {
    return None;
  };
  let mut ci = json!({ "name": name });
  if let Some(url) = url {
    ci["url"] = json!(url);
  }
  if let Some(number) = number {
    ci["buildNumber"] = json!(number);
  }
  if let (Some(remote), Some(revision)) = (remote, revision) {
    ci["git"] = json!({ "remote": remote, "revision": revision });
    if let Some(branch) = branch {
      ci["git"]["branch"] = json!(branch);
    }
  }
  Some(ci)
}

fn exception(error: &str) -> Value {
  let first = error.lines().next().unwrap_or_default();
  let (kind, message) = match first.split_once(": ") {
    Some((kind, message)) if kind.ends_with("Error") && !kind.contains(' ') => (kind, message),
    _ => ("Error", first),
  };
  json!({ "type": kind, "message": message, "stackTrace": error })
}

fn with(message: &Value, key: &str, value: Value) -> Value {
  let mut message = message.clone();
  message[key] = value;
  message
}

/// The string at `key`, empty where there is none.
fn text(message: &Value, key: &str) -> String {
  message.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn seconds(duration: Duration) -> Value {
  json!({ "seconds": duration.as_secs(), "nanos": duration.subsec_nanos() })
}

fn timestamp(at: SystemTime) -> Value {
  seconds(at.duration_since(UNIX_EPOCH).unwrap_or_default())
}
