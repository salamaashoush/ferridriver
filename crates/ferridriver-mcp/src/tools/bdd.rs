//! BDD tool -- run Gherkin features (inline text or files) on the SAME
//! live MCP session as `run_script` / `snapshot` / `navigate`.
//!
//! This is NOT the test runner. The core `TestRunner` exists to isolate
//! each scenario in its own browser/context with parallel workers,
//! retries and sharding -- the wrong tool for an interactive session,
//! where the agent has already navigated/logged-in on a live page and
//! wants the scenario to run against THAT page.
//!
//! What is reused is the actual BDD step engine -- the exact primitives
//! the CLI's per-scenario execution calls: feature parsing
//! (`feature::FeatureSet`), scenario expansion + tag filtering
//! (`scenario`/`filter`), the step registry + cucumber-expression
//! matching, hooks, the `BrowserWorld`, and JS/TS step bodies via the
//! rolldown -> `QuickJS` bundle (`js::JsBddSession`). Built-in Rust steps
//! run through `executor::ScenarioExecutor`; JS/TS steps through
//! `js::JsBddSession`. Both drive a single `BrowserWorld` built from the
//! session's live page/context/request/browser, scenario after scenario.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rmcp::{ErrorData, handler::server::wrapper::Parameters, model::CallToolResult, tool, tool_router};
use serde::{Deserialize, Serialize};

use ferridriver_bdd::executor::ScenarioExecutor;
use ferridriver_bdd::feature::FeatureSet;
use ferridriver_bdd::filter::TagExpression;
use ferridriver_bdd::js::{JsScenarioResult, JsStepStatus, discover_step_files, set_bdd_script_caps, set_bdd_sidecars};
use ferridriver_bdd::scenario::{ScenarioExecution, ScenarioResult, ScenarioStatus, expand_feature};
use ferridriver_bdd::world::BrowserWorld;
use ferridriver_test::model::{TestFixtures, TestInfo, TestModifiers};

use crate::bdd_engine::logical_key;
use crate::params::SessionParam;
use crate::server::{McpServer, sess};

// ── Parameter type ────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RunBddParams {
  #[schemars(
    description = "Inline Gherkin feature text (mutually exclusive with `features`). Parsed as a single feature."
  )]
  pub gherkin: Option<String>,

  #[schemars(
    description = "Feature file globs or paths (e.g. ['tests/features/**/*.feature']). Directories expand \
    to '<dir>/**/*.feature'. Mutually exclusive with `gherkin`; defaults to [test].features. Under strict \
    sandbox, confined to `script_root`."
  )]
  pub features: Option<Vec<String>>,

  #[schemars(
    description = "JS/TS step-definition file globs (cucumber-js style) layered on top of the built-in Rust \
    steps. Overrides [test].steps. Under strict sandbox, confined to `script_root`."
  )]
  pub steps: Option<Vec<String>>,

  #[serde(flatten)]
  pub session: SessionParam,

  #[schemars(description = "Tag filter expression, e.g. '@smoke and not @wip'. Omit to run all scenarios.")]
  pub tags: Option<String>,

  #[schemars(description = "Run only scenarios whose name contains this substring (case-insensitive).")]
  pub grep: Option<String>,

  #[schemars(description = "Parse and report scenarios + steps without executing them. Default false.")]
  pub dry_run: Option<bool>,

  #[schemars(description = "Stop after the first failing scenario. Default false.")]
  pub fail_fast: Option<bool>,

  #[schemars(description = "Treat undefined or pending steps as failures. Default false (or the [test] value).")]
  pub strict: Option<bool>,

  #[schemars(description = "Per-step timeout in milliseconds (built-in Rust steps). Defaults to [test].timeout.")]
  pub step_timeout: Option<u64>,

  #[schemars(
    description = "Gherkin keyword language for parsing feature files (e.g. 'en', 'de', 'fr'). \
    Inline gherkin uses `# language: xx`."
  )]
  pub language: Option<String>,

  #[schemars(
    description = "Cucumber world parameters JSON object exposed to JS steps as `this.parameters`. \
    Overrides [test].worldParameters."
  )]
  pub world_parameters: Option<serde_json::Value>,
}

// ── Unified result shape (Rust + JS paths map into this) ────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum StepOutcome {
  Passed,
  Failed,
  Skipped,
  Pending,
  Undefined,
}

impl From<ferridriver_bdd::scenario::StepStatus> for StepOutcome {
  fn from(value: ferridriver_bdd::scenario::StepStatus) -> Self {
    use ferridriver_bdd::scenario::StepStatus;
    match value {
      StepStatus::Passed => Self::Passed,
      StepStatus::Failed => Self::Failed,
      StepStatus::Skipped => Self::Skipped,
      StepStatus::Pending => Self::Pending,
      StepStatus::Undefined => Self::Undefined,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum ScenarioOutcome {
  Passed,
  Failed,
  Skipped,
  Undefined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum RunOutcome {
  Passed,
  Failed,
}

#[derive(Serialize, schemars::JsonSchema)]
struct StepJson {
  keyword: String,
  text: String,
  status: StepOutcome,
  duration_ms: u128,
  #[serde(skip_serializing_if = "Option::is_none")]
  error: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct ScenarioJson {
  name: String,
  status: ScenarioOutcome,
  duration_ms: u128,
  tags: Vec<String>,
  steps: Vec<StepJson>,
  #[serde(skip_serializing_if = "Option::is_none")]
  error: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct BddRunResult {
  status: RunOutcome,
  total: usize,
  passed: usize,
  failed: usize,
  skipped: usize,
  duration_ms: u128,
  scenarios: Vec<ScenarioJson>,
}

impl BddRunResult {
  fn empty() -> Self {
    Self {
      status: RunOutcome::Passed,
      total: 0,
      passed: 0,
      failed: 0,
      skipped: 0,
      duration_ms: 0,
      scenarios: Vec::new(),
    }
  }
}

impl From<ScenarioResult> for ScenarioJson {
  fn from(r: ScenarioResult) -> Self {
    let status = match r.status {
      ScenarioStatus::Passed => ScenarioOutcome::Passed,
      ScenarioStatus::Failed => ScenarioOutcome::Failed,
      ScenarioStatus::Skipped => ScenarioOutcome::Skipped,
      ScenarioStatus::Undefined | ScenarioStatus::Pending => ScenarioOutcome::Undefined,
    };
    let steps = r
      .steps
      .into_iter()
      .map(|s| StepJson {
        keyword: s.keyword,
        text: s.text,
        status: s.status.into(),
        duration_ms: s.duration.as_millis(),
        error: s.error,
      })
      .collect();
    ScenarioJson {
      name: r.scenario_name,
      status,
      duration_ms: r.duration.as_millis(),
      tags: r.tags,
      steps,
      error: r.error,
    }
  }
}

impl From<JsScenarioResult> for ScenarioJson {
  fn from(r: JsScenarioResult) -> Self {
    let mut scenario_error = None;
    let steps = r
      .steps
      .into_iter()
      .map(|s| {
        let (status, error) = match s.status {
          JsStepStatus::Passed => (StepOutcome::Passed, None),
          JsStepStatus::Skipped => (StepOutcome::Skipped, None),
          JsStepStatus::Pending => (StepOutcome::Pending, None),
          JsStepStatus::Failed(e) => (StepOutcome::Failed, Some(e)),
          JsStepStatus::Undefined(e) => (StepOutcome::Undefined, Some(e)),
        };
        if let Some(ref e) = error
          && scenario_error.is_none()
        {
          scenario_error = Some(format!("{}{}: {e}", s.keyword, s.text));
        }
        StepJson {
          keyword: s.keyword,
          text: s.text,
          status,
          duration_ms: s.duration.as_millis(),
          error,
        }
      })
      .collect();
    ScenarioJson {
      name: r.name,
      status: if r.passed {
        ScenarioOutcome::Passed
      } else {
        ScenarioOutcome::Failed
      },
      duration_ms: 0,
      tags: r.tags,
      steps,
      error: scenario_error,
    }
  }
}

// ── Tool implementation ─────────────────────────────────────────────────────

#[tool_router(router = bdd_router, vis = "pub")]
impl McpServer {
  #[tool(
    name = "run_bdd",
    title = "Run BDD Tests",
    annotations(read_only_hint = false, open_world_hint = true),
    description = "Run Gherkin scenarios on the CURRENT live browser session (same page, cookies, \
    and state as `run_script` / `snapshot` / `navigate`). Provide `gherkin` (inline) OR `features` \
    (file globs; defaults to `[test].features`). Built-in Rust steps are always available; optional \
    JS/TS `steps` (cucumber-js style) layer on top. Supports `tags`, `grep`, `dry_run`, `fail_fast`, \
    `strict`, `step_timeout`, `language`, and `world_parameters`. \
    Full step catalog (MCP Resource): `ferridriver://docs/bdd-steps`.",
    output_schema = rmcp::handler::server::tool::schema_for_output::<BddRunResult>()
  )]
  async fn run_bdd(
    &self,
    Parameters(p): Parameters<RunBddParams>,
    meta: rmcp::model::RequestMetaObject,
    peer: rmcp::service::Peer<rmcp::RoleServer>,
  ) -> Result<CallToolResult, ErrorData> {
    let progress = meta.get_progress_token();
    let session = sess(p.session.as_opt()).to_string();
    // Serialize with run_script / navigation on the same session so the
    // scenario doesn't interleave with another mutation of the live page.
    let _guard = self.session_guard(&session).await;
    if p.session.as_opt().is_none() || self.was_closed(&session) {
      self.check_session_open(p.session.as_opt()).await?;
    }

    let strict_roots: Option<(PathBuf, PathBuf)> = if self.config.strict_sandbox() {
      let Some(root) = self.script_root.as_ref() else {
        return Err(McpServer::err(
          "run_bdd rejected in strict sandbox: script_root is unavailable",
        ));
      };
      let canonical =
        std::fs::canonicalize(root).map_err(|e| McpServer::err(format!("run_bdd script_root unavailable: {e}")))?;
      Some((root.clone(), canonical))
    } else {
      None
    };

    // ── 1. Parse features (inline text OR file globs). ──
    let feature_set = if let Some(text) = p.gherkin.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
      if p.features.as_ref().is_some_and(|f| !f.is_empty()) {
        return Err(McpServer::err("run_bdd accepts `gherkin` OR `features`, not both"));
      }
      FeatureSet::parse_text(text).map_err(|e| McpServer::err(format!("invalid Gherkin: {e}")))?
    } else {
      let raw_globs = match p.features {
        Some(f) if !f.is_empty() => f,
        _ => self.test_config.features.clone(),
      };
      if raw_globs.is_empty() {
        return Err(McpServer::err(
          "run_bdd needs `gherkin`, `features`, or a configured [test].features list",
        ));
      }
      let globs = if let Some((ref root, ref canonical_root)) = strict_roots {
        confine_bdd_patterns(&raw_globs, root, canonical_root, "features")?
      } else {
        raw_globs
      };
      let files = FeatureSet::discover(&globs, &self.test_config.test_ignore)
        .map_err(|e| McpServer::err(format!("feature discovery: {e}")))?;
      if let Some((_, ref canonical_root)) = strict_roots {
        verify_paths_confined(&files, canonical_root, "features")?;
      }
      if files.is_empty() {
        return Ok(finish(
          self,
          format!("run_bdd: no .feature files matched {globs:?}"),
          &BddRunResult::empty(),
        ));
      }
      FeatureSet::parse_with_language(files, p.language.as_deref())
        .map_err(|e| McpServer::err(format!("feature parse: {e}")))?
    };

    // ── 2. Expand + filter scenarios. ──
    let mut scenarios: Vec<ScenarioExecution> = feature_set.features.iter().flat_map(expand_feature).collect();
    if let Some(g) = p.grep.as_deref() {
      let lower = g.to_lowercase();
      scenarios.retain(|s| s.name.to_lowercase().contains(&lower));
    }
    if let Some(expr) = p.tags.as_deref() {
      let parsed = TagExpression::parse(expr).map_err(|e| McpServer::err(format!("invalid tag expression: {e}")))?;
      scenarios.retain(|s| parsed.matches(&s.tags));
    }
    if scenarios.is_empty() {
      return Ok(finish(
        self,
        "run_bdd: no scenarios matched the given filters".to_string(),
        &BddRunResult::empty(),
      ));
    }

    // ── 3. Dry run: report the plan without executing or touching the browser. ──
    if p.dry_run.unwrap_or(false) {
      let plan: Vec<ScenarioJson> = scenarios
        .iter()
        .map(|s| ScenarioJson {
          name: s.name.clone(),
          status: ScenarioOutcome::Skipped,
          duration_ms: 0,
          tags: s.tags.clone(),
          steps: s
            .steps
            .iter()
            .map(|st| StepJson {
              keyword: st.keyword.clone(),
              text: st.text.clone(),
              status: StepOutcome::Skipped,
              duration_ms: 0,
              error: None,
            })
            .collect(),
          error: None,
        })
        .collect();
      let total = plan.len();
      let result = BddRunResult {
        status: RunOutcome::Passed,
        total,
        passed: 0,
        failed: 0,
        skipped: total,
        duration_ms: 0,
        scenarios: plan,
      };
      return Ok(finish(
        self,
        format!("BDD dry-run: {total} scenario(s) parsed"),
        &result,
      ));
    }

    // ── 4. Build a BrowserWorld from the session's live handles. ──
    let (page, ctx_ref) = Box::pin(self.page_and_context(&session)).await?;
    let request = Arc::new(ferridriver::http_client::HttpClient::new(
      ferridriver::http_client::HttpClientOptions::default(),
    ));
    let browser = self.inherited_browser(&ctx_ref).await;
    let fixtures = TestFixtures {
      browser,
      page,
      context: Arc::new(ctx_ref),
      request,
      test_info: Arc::new(TestInfo::new_anonymous()),
      modifiers: Arc::new(TestModifiers::default()),
      browser_config: self.test_config.browser.clone(),
      bdd_args: None,
      bdd_data_table: None,
      bdd_doc_string: None,
    };
    let mut world = BrowserWorld::new(fixtures);

    let strict = p.strict.unwrap_or(self.test_config.strict);
    let step_timeout = Duration::from_millis(p.step_timeout.unwrap_or(self.test_config.timeout));
    let fail_fast = p.fail_fast.unwrap_or(false);
    let world_params = p
      .world_parameters
      .unwrap_or_else(|| self.test_config.world_parameters.clone());

    // ── 5. Choose the step engine: JS/TS bundle, or built-in Rust steps. ──
    let raw_js_globs = match p.steps {
      Some(s) if !s.is_empty() => s,
      _ => self.test_config.steps.clone(),
    };
    let js_globs = if let Some((ref root, ref canonical_root)) = strict_roots {
      if raw_js_globs.is_empty() {
        raw_js_globs
      } else {
        confine_bdd_patterns(&raw_js_globs, root, canonical_root, "steps")?
      }
    } else {
      raw_js_globs
    };
    let extensions = self.extension_specs.clone();
    let use_js = !js_globs.is_empty() || !extensions.is_empty();

    let mut out: Vec<ScenarioJson> = Vec::with_capacity(scenarios.len());
    let total_scenarios = as_progress(scenarios.len());
    McpServer::emit_progress(
      &peer,
      progress.as_ref(),
      0.0,
      Some(total_scenarios),
      &format!("running {} scenario(s)", scenarios.len()),
    )
    .await;

    if use_js {
      // Thread effective (sandbox-attenuated) scripting caps + declared
      // sidecars into the BDD step VM.
      set_bdd_script_caps(self.effective_script_caps());
      set_bdd_sidecars(self.script_engine.config().sidecars.clone());
      let cwd = if let Some((_, ref canonical_root)) = strict_roots {
        if !js_globs.is_empty() {
          let discovered = discover_step_files(&js_globs, canonical_root);
          verify_paths_confined(&discovered, canonical_root, "steps")?;
        }
        canonical_root.clone()
      } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
      };

      // Lock the single cached engine. The lock is the build+run guard: a
      // single VM (one global world binding) can't run scenarios
      // concurrently, so all run_bdd JS calls serialize here. `ensure`
      // reuses the warm engine when the step-set + sources are unchanged
      // (mtime fast-path) and reloads only on a step-set or source change.
      let key = logical_key(&js_globs, &extensions, &world_params);
      let mut engine = self.bdd_engine.lock().await;
      let session = engine
        .ensure(key, &js_globs, &extensions, world_params, &cwd)
        .await
        .map_err(|e| McpServer::err(format!("step engine: {e}")))?;
      for sc in &scenarios {
        world.reset_scenario_state();
        let r = Box::pin(session.run_scenario(sc, &mut world)).await;
        let failed = !r.passed;
        out.push(r.into());
        McpServer::emit_progress(
          &peer,
          progress.as_ref(),
          as_progress(out.len()),
          Some(total_scenarios),
          &sc.name,
        )
        .await;
        if fail_fast && failed {
          break;
        }
      }
      // Hold `engine` until here: the lock is the run guard.
      drop(engine);
    } else {
      // Built-in Rust steps: reuse the process-wide immutable registry.
      let executor = ScenarioExecutor::new(
        self.builtin_registry(),
        step_timeout,
        strict,
        self.test_config.screenshot_on_failure,
      );
      for sc in &scenarios {
        world.reset_scenario_state();
        let r = executor.run_scenario(&mut world, sc).await;
        let failed = matches!(r.status, ScenarioStatus::Failed | ScenarioStatus::Undefined);
        out.push(r.into());
        McpServer::emit_progress(
          &peer,
          progress.as_ref(),
          as_progress(out.len()),
          Some(total_scenarios),
          &sc.name,
        )
        .await;
        if fail_fast && failed {
          break;
        }
      }
    }

    // ── 6. Aggregate + return. ──
    let passed = out.iter().filter(|s| s.status == ScenarioOutcome::Passed).count();
    let failed = out
      .iter()
      .filter(|s| matches!(s.status, ScenarioOutcome::Failed | ScenarioOutcome::Undefined))
      .count();
    let total = out.len();
    let skipped = total - passed - failed;
    let duration_ms: u128 = out.iter().map(|s| s.duration_ms).sum();
    let result = BddRunResult {
      status: if failed == 0 {
        RunOutcome::Passed
      } else {
        RunOutcome::Failed
      },
      total,
      passed,
      failed,
      skipped,
      duration_ms,
      scenarios: out,
    };
    let summary = bdd_summary(&result);
    Ok(finish(self, summary, &result))
  }
}

/// Validate and confine `run_bdd` `features`/`steps` paths or globs to
/// `script_root` when `--sandbox strict` is active.
///
/// Rejects `..` traversal components and absolute patterns outside
/// `script_root` before touching disk, and anchors relative patterns against
/// `canonical_root` so discovery never searches process `cwd`.
fn confine_bdd_patterns(
  patterns: &[String],
  script_root: &Path,
  canonical_root: &Path,
  kind: &str,
) -> Result<Vec<String>, ErrorData> {
  let mut confined = Vec::with_capacity(patterns.len());
  for raw in patterns {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
      return Err(McpServer::err(format!("run_bdd `{kind}` pattern must not be empty")));
    }
    let path = Path::new(trimmed);
    let has_parent_dir =
      path.components().any(|c| matches!(c, Component::ParentDir)) || trimmed.split(['/', '\\']).any(|seg| seg == "..");
    if has_parent_dir {
      return Err(McpServer::err(format!(
        "run_bdd {kind} pattern '{raw}' rejected in strict sandbox: parent directory ('..') traversal is not allowed"
      )));
    }
    if path.is_absolute() {
      if let Ok(rel) = path.strip_prefix(canonical_root) {
        confined.push(canonical_root.join(rel).to_string_lossy().into_owned());
      } else if let Ok(rel) = path.strip_prefix(script_root) {
        confined.push(canonical_root.join(rel).to_string_lossy().into_owned());
      } else {
        return Err(McpServer::err(format!(
          "run_bdd {kind} pattern '{raw}' rejected in strict sandbox: absolute paths outside script_root are not allowed"
        )));
      }
    } else {
      confined.push(canonical_root.join(trimmed).to_string_lossy().into_owned());
    }
  }
  Ok(confined)
}

/// Verify that every discovered file path resolves strictly inside
/// `canonical_root` (blocking symlink escapes).
fn verify_paths_confined(files: &[PathBuf], canonical_root: &Path, kind: &str) -> Result<(), ErrorData> {
  for file in files {
    let resolved = std::fs::canonicalize(file)
      .map_err(|e| McpServer::err(format!("run_bdd {kind} path '{}': {e}", file.display())))?;
    if !resolved.starts_with(canonical_root) {
      return Err(McpServer::err(format!(
        "run_bdd {kind} path '{}' rejected in strict sandbox: resolved path escapes script_root",
        file.display()
      )));
    }
  }
  Ok(())
}

/// Widen a scenario count to the `f64` the MCP progress field wants. Counts
/// are always small; the saturating conversion just keeps the precision-loss
/// lint honest.
fn as_progress(n: usize) -> f64 {
  f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Build the tool result: redacted markdown summary in `content[0]` and
/// redacted structured JSON in `structuredContent` (no duplicated JSON text
/// block). Sets `isError: true` when any scenario failed.
fn finish(server: &McpServer, summary: String, result: &BddRunResult) -> CallToolResult {
  let mut value =
    serde_json::to_value(result).unwrap_or_else(|e| serde_json::json!({ "error": format!("serialize: {e}") }));
  server.redact_json(&mut value);
  let mut out = if result.failed > 0 {
    CallToolResult::error(vec![server.text(summary)])
  } else {
    CallToolResult::success(vec![server.text(summary)])
  };
  out.structured_content = Some(value);
  out
}

fn bdd_summary(r: &BddRunResult) -> String {
  use std::fmt::Write as _;
  let mut out = format!(
    "BDD {}: {} passed, {} failed, {} skipped of {} ({} ms)",
    if r.failed == 0 { "PASS" } else { "FAIL" },
    r.passed,
    r.failed,
    r.skipped,
    r.total,
    r.duration_ms,
  );
  for s in &r.scenarios {
    if matches!(s.status, ScenarioOutcome::Failed | ScenarioOutcome::Undefined) {
      let err = s.error.as_deref().and_then(|e| e.lines().next()).unwrap_or("");
      let _ = write!(out, "\n  [FAIL] {}: {err}", s.name);
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferridriver::backend::BackendKind;
  use ferridriver::state::ConnectMode;

  fn unique_temp_dir(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("ferridriver-bdd-{label}-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
  }

  #[test]
  fn confine_bdd_patterns_blocks_escapes_and_anchors_relative() {
    let base = unique_temp_dir("patterns");
    let root = base.join("scripts");
    std::fs::create_dir_all(root.join("features")).expect("create features");
    let canon = std::fs::canonicalize(&root).expect("canonicalize root");

    let rel = confine_bdd_patterns(&["features/**/*.feature".to_string()], &root, &canon, "features")
      .expect("contained relative glob");
    assert_eq!(
      rel,
      vec![canon.join("features/**/*.feature").to_string_lossy().into_owned()]
    );

    let abs_inside = root.join("features/*.feature").to_string_lossy().into_owned();
    let abs_ok = confine_bdd_patterns(&[abs_inside], &root, &canon, "features").expect("contained abs glob");
    assert_eq!(
      abs_ok,
      vec![canon.join("features/*.feature").to_string_lossy().into_owned()]
    );

    let err_dotdot =
      confine_bdd_patterns(&["../outside/*.feature".to_string()], &root, &canon, "features").expect_err("reject ..");
    assert!(err_dotdot.message.contains("strict sandbox"), "{}", err_dotdot.message);

    let err_outside = confine_bdd_patterns(
      &[base.join("outside.feature").to_string_lossy().into_owned()],
      &root,
      &canon,
      "steps",
    )
    .expect_err("reject outside absolute");
    assert!(
      err_outside.message.contains("strict sandbox"),
      "{}",
      err_outside.message
    );

    let _ = std::fs::remove_dir_all(&base);
  }

  #[cfg(unix)]
  #[test]
  fn verify_paths_confined_rejects_symlink_escape() {
    let base = unique_temp_dir("symlink");
    let root = base.join("scripts");
    std::fs::create_dir_all(&root).expect("create root");
    let canon = std::fs::canonicalize(&root).expect("canon root");

    let outside = base.join("outside.feature");
    std::fs::write(&outside, "Feature: X\n").expect("write outside");
    let link = root.join("escape.feature");
    std::os::unix::fs::symlink(&outside, &link).expect("symlink");

    let err = verify_paths_confined(&[link], &canon, "features").expect_err("reject symlink escape");
    assert!(err.message.contains("escapes script_root"), "{}", err.message);

    let _ = std::fs::remove_dir_all(&base);
  }

  #[test]
  fn finish_redacts_structured_content_dedups_and_sets_is_error() {
    let server = McpServer::new_headless(ConnectMode::Launch, BackendKind::CdpPipe, true);
    server.scoped_secrets.register_ephemeral_redaction("TOTP", "998877");

    let failed = BddRunResult {
      status: RunOutcome::Failed,
      total: 1,
      passed: 0,
      failed: 1,
      skipped: 0,
      duration_ms: 12,
      scenarios: vec![ScenarioJson {
        name: "Login with 998877".to_string(),
        status: ScenarioOutcome::Failed,
        duration_ms: 12,
        tags: Vec::new(),
        steps: Vec::new(),
        error: Some("unexpected code 998877".to_string()),
      }],
    };
    let summary = bdd_summary(&failed);
    let reply = finish(&server, summary, &failed);

    assert_eq!(reply.is_error, Some(true));
    assert_eq!(reply.content.len(), 1, "must not duplicate JSON into content[1]");
    let rendered_text = format!("{:?}", reply.content);
    assert!(
      !rendered_text.contains("998877"),
      "secret leaked in content: {rendered_text}"
    );
    let structured = reply
      .structured_content
      .expect("structured_content present")
      .to_string();
    assert!(
      !structured.contains("998877"),
      "secret leaked in structured_content: {structured}"
    );
  }

  #[test]
  fn run_bdd_params_flattens_session_param() -> Result<(), serde_json::Error> {
    let p: RunBddParams = serde_json::from_value(serde_json::json!({
      "gherkin": "Feature: T\n  Scenario: S\n    Given I wait 1 millisecond",
      "session": "dev:tester"
    }))?;
    assert_eq!(p.session.as_opt().map(String::as_str), Some("dev:tester"));
    Ok(())
  }
}
