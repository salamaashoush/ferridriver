//! Scripting tool — run `QuickJS` (JS/TS/ESM) against the live session.
//!
//! Each session keeps a persistent `QuickJS` VM (`globalThis` and durable
//! `vars` survive across calls; browser relaunch or timeout/OOM poison
//! rebuilds the VM while preserving `vars`). `fs` is Node's, and a relative
//! `path` resolves against the configured `script_root`.
//!
//! Args are passed as a positional array bound to the `args` global; they
//! are never interpolated into the source string, which prevents prompt-
//! injection paths where a malicious arg value becomes executable code.

use std::time::Duration;

use ferridriver_script::RunOptions;
use rmcp::{
  ErrorData,
  handler::server::wrapper::Parameters,
  model::{CallToolResult, ContentBlock, Resource},
  tool, tool_router,
};
use serde::Deserialize;

use crate::params::SessionParam;
use crate::server::{McpServer, sess};

// ── Parameter types ─────────────────────────────────────────────────────────

/// Output language for echoing performed browser actions as reproducible test code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CodeLanguage {
  #[serde(alias = "typescript")]
  Ts,
  Rust,
  Gherkin,
}

impl CodeLanguage {
  #[must_use]
  fn as_output_language(self) -> ferridriver_codegen::OutputLanguage {
    match self {
      Self::Ts => ferridriver_codegen::OutputLanguage::TypeScript,
      Self::Rust => ferridriver_codegen::OutputLanguage::Rust,
      Self::Gherkin => ferridriver_codegen::OutputLanguage::Gherkin,
    }
  }
}

/// Source language for inline `source`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ScriptLang {
  #[serde(alias = "javascript")]
  Js,
  #[serde(alias = "typescript")]
  Ts,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RunScriptParams {
  #[schemars(
    description = "Inline JS/TS source (mutually exclusive with `path`). Plain JS runs in an async \
    IIFE (`return <val>`); ES modules (`import`/`export`) or `lang: 'ts'` run as bundled modules \
    (`export default <val>`). Pass caller-controlled data via `args`, never interpolated here."
  )]
  pub source: Option<String>,

  #[schemars(description = "Language for inline `source`: 'js' (default) or 'ts' (TypeScript). Ignored for `path`.")]
  #[serde(default)]
  pub lang: Option<ScriptLang>,

  #[schemars(
    description = "Path to a `.js`/`.mjs`/`.ts`/`.tsx`/`.mts`/`.cts` file relative to `script_root` \
    (or absolute in `standard` mode). Mutually exclusive with `source`. TS or ESM files bundle and \
    return `export default <val>`; plain `.js` keeps `return <val>`. Strict sandbox confines paths \
    and imports to `script_root`."
  )]
  pub path: Option<String>,

  #[schemars(
    description = "Positional JSON arguments bound to `args[0]`, `args[1]`, ... (never interpolated). Default: []."
  )]
  pub args: Option<Vec<serde_json::Value>>,

  #[schemars(description = "Per-script wall-clock timeout in ms (clamped to server configured max).")]
  pub timeout_ms: Option<u64>,

  #[schemars(description = "Per-script memory quota in MiB (clamped to server configured max).")]
  pub memory_limit_mb: Option<u64>,

  #[serde(flatten)]
  pub session: SessionParam,

  #[schemars(description = "Echo performed browser actions as test code: 'ts', 'rust', or 'gherkin'. Omit to skip.")]
  pub code_language: Option<CodeLanguage>,
}

// `run_script`'s reply: the engine's result, plus optional generated code,
// post-run page state, and open tabs. Kept distinct from `ScriptResult` so the
// engine shape stays untouched while the tool declares an accurate outputSchema.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct RunScriptOutput {
  #[serde(flatten)]
  pub result: ferridriver_script::ScriptResult,
  // One line per browser action, in call order. Empty unless `code_language` was set.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub code: Vec<String>,
  // Page the session is left on (URL, title, console/page error counts). Absent on pure-compute runs.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub page: Option<PageStateOut>,
  // Session's open tabs when more than one is open; `page(select)` switches by `index`.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tabs: Option<Vec<TabOut>>,
}

// One open tab of the session.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct TabOut {
  pub index: usize,
  pub url: String,
  pub title: String,
  pub current: bool,
}

impl From<(usize, ferridriver::response::TabState)> for TabOut {
  fn from((index, tab): (usize, ferridriver::response::TabState)) -> Self {
    Self {
      index,
      url: tab.url,
      title: tab.title,
      current: tab.current,
    }
  }
}

// Schema-bearing mirror of `ferridriver::response::PageState`.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PageStateOut {
  pub url: String,
  pub title: String,
  pub console_errors: usize,
  pub console_warnings: usize,
  pub page_errors: usize,
}

impl From<ferridriver::response::PageState> for PageStateOut {
  fn from(state: ferridriver::response::PageState) -> Self {
    Self {
      url: state.url,
      title: state.title,
      console_errors: state.console_errors,
      console_warnings: state.console_warnings,
      page_errors: state.page_errors,
    }
  }
}

enum PreparedScript {
  Script(String),
  Module {
    source: String,
    bundle: ferridriver_script::CompiledBundle,
  },
}

impl PreparedScript {
  fn source(&self) -> &str {
    match self {
      Self::Script(src) | Self::Module { source: src, .. } => src,
    }
  }
}

/// The lines of code that repeat what a session does, while it does it.
struct CodeEchoing {
  lines: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
  observer: ferridriver::trace::SessionObserverGuard,
}

impl CodeEchoing {
  fn finish(self) -> Vec<String> {
    // Unregistered first, so that no late action adds to what has been read.
    drop(self.observer);
    std::mem::take(&mut *self.lines.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
  }
}

// ── Steps of a run ──────────────────────────────────────────────────────────

impl McpServer {
  async fn prepare_inline(
    &self,
    script_root: &std::path::Path,
    src: &str,
    is_ts: bool,
  ) -> Result<PreparedScript, ErrorData> {
    let confine_root = self.config.strict_sandbox().then_some(script_root);
    let is_esm = ferridriver_script::source_is_es_module(src);
    if is_ts || is_esm {
      // Non-ESM inline TypeScript (e.g. `const x: number = 1; return x;`)
      // uses classic function-body semantics (`return`, top-level `await`),
      // so wrap it in an async IIFE default export before oxc transpilation.
      let inline_module = if is_ts && !is_esm {
        format!("export default await (async () => {{\n{src}\n}})();\n")
      } else {
        src.to_string()
      };
      let bundle = ferridriver_script::bundle_inline_source(&inline_module, script_root, is_ts, confine_root)
        .await
        .map_err(|e| McpServer::err(format!("run_script bundle inline: {}", e.message)))?;
      Ok(PreparedScript::Module {
        source: src.to_string(),
        bundle,
      })
    } else {
      Ok(PreparedScript::Script(src.to_string()))
    }
  }

  async fn prepare_file(&self, script_root: &std::path::Path, rel: &str) -> Result<PreparedScript, ErrorData> {
    let confine_root = self.config.strict_sandbox().then_some(script_root);
    let resolved = resolve_script_path(script_root, rel, self.config.strict_sandbox())?;
    let src = tokio::fs::read_to_string(&resolved)
      .await
      .map_err(|e| McpServer::err(format!("run_script read '{rel}': {e}")))?;
    if ferridriver_script::is_typescript_path(&resolved) || ferridriver_script::source_is_es_module(&src) {
      let bundle_cwd = resolved
        .parent()
        .map_or_else(|| script_root.to_path_buf(), std::path::Path::to_path_buf);
      let bundle =
        ferridriver_script::bundle_and_compile_confined(std::slice::from_ref(&resolved), &bundle_cwd, confine_root)
          .await
          .map_err(|e| McpServer::err(format!("run_script bundle {}: {}", resolved.display(), e.message)))?;
      Ok(PreparedScript::Module { source: src, bundle })
    } else {
      Ok(PreparedScript::Script(src))
    }
  }

  /// Collect the code of what `session` does from now on. The session's composite key is the one
  /// every action carries, so concurrent sessions never collect each other's lines.
  async fn echo_code(&self, session: &str, language: CodeLanguage) -> CodeEchoing {
    let lines = std::sync::Arc::<std::sync::Mutex<Vec<String>>>::default();
    let sink = std::sync::Arc::clone(&lines);
    let echo = ferridriver_codegen::echo::CodeEcho::new(language.as_output_language(), move |line| {
      if let Ok(mut lines) = sink.lock() {
        lines.push(line);
      }
    })
    .with_secrets(self.secrets.clone());
    let observer = ferridriver::trace::observe_session_actions(
      &self.state.session_key(session).await.to_composite(),
      std::sync::Arc::new(echo),
    );
    CodeEchoing { lines, observer }
  }

  /// `artifact://` links to what was written since `cursor` and still exists. Enforces the
  /// configured byte ceiling first, at the cost of files from earlier calls.
  async fn artifact_links(&self, cursor: usize) -> Vec<ContentBlock> {
    let Some(sandbox) = self.artifacts_dir.as_ref() else {
      return Vec::new();
    };
    let mut links = Vec::new();
    let (mine, _) = sandbox.written_since(cursor);
    if let Some(budget) = self.artifacts_budget {
      let evicted = budget.enforce(sandbox.root(), &mine).await;
      if evicted.files > 0 {
        let _ = sandbox.prune_missing();
        tracing::info!(
          files = evicted.files,
          bytes = evicted.bytes,
          "artifacts budget: evicted least-recently-modified outputs"
        );
      }
    }
    for path in &mine {
      let Ok(meta) = tokio::fs::metadata(path).await else {
        continue;
      };
      if !meta.is_file() {
        continue;
      }
      let Ok(rel) = path.strip_prefix(sandbox.root()) else {
        continue;
      };
      let rel_str = rel.to_string_lossy().replace('\\', "/");
      let uri = format!("artifact://{rel_str}");
      let link = Resource::new(uri, rel_str.clone())
        .with_mime_type(crate::server::resources::mime_for_path(&rel_str))
        .with_size(meta.len());
      links.push(ContentBlock::ResourceLink(link));
    }
    links
  }

  /// The tabs, unless there is only one, and the state of the active page.
  async fn where_script_left(
    &self,
    session: &str,
  ) -> (
    Option<Vec<ferridriver::response::TabState>>,
    Option<ferridriver::response::PageState>,
  ) {
    self.opened_tabs_settled(session).await;
    tokio::join!(self.open_tabs_if_not_single(session), async {
      match Box::pin(self.page(session)).await {
        Ok(page) => Some(ferridriver::response::PageState::capture(&page).await),
        Err(e) => {
          tracing::debug!(error = ?e, "page state unavailable for the response");
          None
        },
      }
    })
  }

  fn run_script_summary(&self, result: &ferridriver_script::ScriptResult, sections: String) -> String {
    match &result.outcome {
      ferridriver_script::Outcome::Error { error } => {
        let summary = self.redact_str(&format!(
          "[{}] {} ({}ms)",
          error.kind, error.message, result.duration_ms
        ));
        if sections.is_empty() {
          summary
        } else {
          format!("{summary}\n\n{sections}")
        }
      },
      ferridriver_script::Outcome::Ok { .. } if sections.is_empty() => {
        format!("Script completed ({}ms).", result.duration_ms)
      },
      ferridriver_script::Outcome::Ok { .. } => sections,
    }
  }
}

// ── Response sections ───────────────────────────────────────────────────────

impl McpServer {
  /// Render a finished `run_script` as the titled sections an agent reads.
  ///
  /// The JSON payload travels via `structuredContent`; this is the compact
  /// markdown summary in `content[0]` — what failed, what came back, what
  /// reproduces it, and where the browser now is.
  fn run_script_sections(
    &self,
    result: &ferridriver_script::ScriptResult,
    code: &[String],
    code_language: Option<CodeLanguage>,
    tabs: Option<&[ferridriver::response::TabState]>,
    page: Option<&ferridriver::response::PageState>,
  ) -> String {
    let mut response = ferridriver::response::Response::new().with_secrets(self.secrets.clone());
    match &result.outcome {
      ferridriver_script::Outcome::Error { error } => {
        let name = error.name.clone().unwrap_or_else(|| error.kind.to_string());
        response.error(vec![format!("{name}: {}", error.message)]);
      },
      ferridriver_script::Outcome::Ok { success } => match &success.value {
        serde_json::Value::Null => {},
        serde_json::Value::String(s) => response.result(s.lines().map(str::to_string).collect()),
        value => response.result(
          serde_json::to_string_pretty(value)
            .unwrap_or_else(|_| value.to_string())
            .lines()
            .map(str::to_string)
            .collect(),
        ),
      },
    }
    if let Some(language) = code_language {
      response.code(code.to_vec(), language.as_output_language());
    }
    if let Some(tabs) = tabs {
      response.tabs(tabs);
    }
    if let Some(page) = page {
      response.page(page);
    }
    response.render()
  }
}

// ── Tool implementation ─────────────────────────────────────────────────────

#[tool_router(router = script_router, vis = "pub")]
impl McpServer {
  #[tool(
    name = "run_script",
    title = "Run Browser Script",
    annotations(read_only_hint = false, open_world_hint = true),
    description = "Execute JS or TypeScript in a persistent session QuickJS VM. \
    Provide exactly one of `source` (inline JS/TS/ESM; `return <val>` for plain JS, or \
    `export default <val>` when using `import`/`export` or `lang: 'ts'`) or `path` \
    (`.js`/`.mjs`/`.ts`/`.tsx`/`.mts`/`.cts` file). \
    Globals: `page`, `context`, `browser`, `request`, `args` (bound, prompt-injection safe), \
    `vars` (durable session KV), `artifacts` (output dir; written files return `artifact://` \
    resource links), `fs` (`node:fs`), `console.*`, `secrets` (`fill`, `fillTotp`, `list`), \
    and `tools.<ext>` (loaded extension tools). \
    In-process mocking: `import { http, graphql, mcp, ai, HttpResponse, McpResponse, AiResponse, \
    fake } from 'ferrimock'`, mount via `page.routeMock(...)` / `context.routeMock(...)`, and \
    manage via `context.activeMocks()` / `await context.clearMocks()`. \
    Set `code_language` (`ts`|`rust`|`gherkin`) to echo performed actions as test code. \
    Pure-compute scripts (no browser globals and no open page) skip launching Chrome. \
    Full API guides (MCP Resources): `ferridriver://docs/scripting` and `ferridriver://docs/ferrimock`.",
    output_schema = rmcp::handler::server::tool::schema_for_output::<RunScriptOutput>()
  )]
  async fn run_script(
    &self,
    Parameters(p): Parameters<RunScriptParams>,
    meta: rmcp::model::RequestMetaObject,
    peer: rmcp::service::Peer<rmcp::RoleServer>,
  ) -> Result<CallToolResult, ErrorData> {
    let session = sess(p.session.as_opt()).to_string();
    let token = meta.get_progress_token();

    let Some(script_root) = self.script_root.clone() else {
      return Err(McpServer::err(
        "scripting is disabled: the configured script_root could not be prepared at server startup. \
        Check the server log for the underlying error.",
      ));
    };

    // Resolve, read, and bundle BEFORE acquiring the per-session lock so disk
    // I/O and rolldown transpilation never stall concurrent session work.
    let prepared = match (p.source.as_deref(), p.path.as_deref()) {
      (Some(_), Some(_)) => {
        return Err(McpServer::err("run_script accepts `source` OR `path`, not both"));
      },
      (None, None) => {
        return Err(McpServer::err(
          "run_script requires either `source` (inline JS/TS) or `path` (a JS/TS file)",
        ));
      },
      (Some(src), None) => {
        self
          .prepare_inline(&script_root, src, p.lang == Some(ScriptLang::Ts))
          .await?
      },
      (None, Some(rel)) => self.prepare_file(&script_root, rel).await?,
    };

    let options = clamp_run_options(self.script_engine.config(), p.timeout_ms, p.memory_limit_mb);
    let args = p.args.unwrap_or_default();

    // Serialize per-session: a concurrent run_script / extension / navigation
    // call on the same session must not interleave browser state.
    let guard = self.session_guard(&session).await;
    if script_needs_browser(prepared.source()) && (p.session.as_opt().is_none() || self.was_closed(&session)) {
      self.check_session_open(p.session.as_opt()).await?;
    }
    McpServer::emit_progress(&peer, token.as_ref(), 0.0, Some(1.0), "executing script").await;

    // Monotonic cursor into OutputDir so this call's newly written artifacts
    // are tracked in O(1) without cloning the full historical set.
    let artifacts_cursor = self
      .artifacts_dir
      .as_ref()
      .map_or(0, |sandbox| sandbox.written_cursor());

    // Skip cold-starting Chrome for pure-compute scripts that do not touch
    // browser globals when no page is open yet in this session.
    let has_open_page = self.existing_page(&session).await.is_some();
    let use_browser = has_open_page || script_needs_browser(prepared.source());
    let context = if use_browser {
      self.mcp_run_context(&session).await?
    } else {
      self.mcp_compute_run_context(&session).await?
    };

    let echo = match p.code_language {
      Some(language) => Some(self.echo_code(&session, language).await),
      None => None,
    };

    let result = match &prepared {
      PreparedScript::Module { bundle, .. } => {
        Box::pin(self.run_module_on_session_vm(&session, &guard, bundle, &args, options, context)).await
      },
      PreparedScript::Script(source) => {
        Box::pin(self.run_on_session_vm(&session, &guard, source, &args, options, context)).await
      },
    };

    let code = echo.map_or_default(CodeEchoing::finish);
    let artifact_links = self.artifact_links(artifacts_cursor).await;
    let (tabs, page_state) = if use_browser || self.existing_page(&session).await.is_some() {
      self.where_script_left(&session).await
    } else {
      (None, None)
    };
    let output = RunScriptOutput {
      result,
      code: code.clone(),
      page: page_state.clone().map(PageStateOut::from),
      tabs: tabs
        .as_ref()
        .map(|list| list.iter().cloned().enumerate().map(TabOut::from).collect()),
    };
    let result = &output.result;

    let mut value = serde_json::to_value(&output).map_err(|e| McpServer::err(format!("serialize result: {e}")))?;
    // The engine already redacted console, value, and error; this covers what
    // the tool added around them (page URL, title, tabs, ephemeral TOTP).
    self.redact_json(&mut value);

    // The structured JSON travels only in `structuredContent`, not again as text.
    let sections =
      self.redact_str(&self.run_script_sections(result, &code, p.code_language, tabs.as_deref(), page_state.as_ref()));
    let summary = self.run_script_summary(result, sections);
    let failed = matches!(result.outcome, ferridriver_script::Outcome::Error { .. });

    let mut contents = Vec::with_capacity(1 + artifact_links.len());
    contents.push(ContentBlock::text(summary));
    contents.extend(artifact_links);

    McpServer::emit_progress(&peer, token.as_ref(), 1.0, Some(1.0), "done").await;

    let mut out = if failed {
      CallToolResult::error(contents)
    } else {
      CallToolResult::success(contents)
    };
    out.structured_content = Some(value);
    Ok(out)
  }
}

/// Build [`RunOptions`] clamping caller-supplied `timeout_ms` and
/// `memory_limit_mb` against the engine's configured ceilings without overflow.
fn clamp_run_options(
  cfg: &ferridriver_script::ScriptEngineConfig,
  timeout_ms: Option<u64>,
  memory_limit_mb: Option<u64>,
) -> RunOptions {
  let timeout = timeout_ms.map(|ms| Duration::from_millis(ms).min(cfg.default_timeout));
  let memory = memory_limit_mb.map(|mb| {
    let requested_bytes = mb.saturating_mul(1024 * 1024);
    usize::try_from(requested_bytes)
      .unwrap_or(usize::MAX)
      .min(cfg.default_memory_limit)
  });
  RunOptions {
    timeout,
    memory,
    ..RunOptions::default()
  }
}

/// Fast conservative identifier scan checking whether `src` references any
/// browser-backed global (`page`, `context`, `browser`, `secrets`, or `tools`).
///
/// False positives (e.g. an identifier inside a string/comment) simply launch
/// the browser eagerly; false negatives cannot happen for direct global access.
#[must_use]
pub(crate) fn script_needs_browser(src: &str) -> bool {
  let bytes = src.as_bytes();
  let mut i = 0;
  while i < bytes.len() {
    if is_ident_start(bytes[i]) {
      let start = i;
      i += 1;
      while i < bytes.len() && is_ident_continue(bytes[i]) {
        i += 1;
      }
      if let Some(ident) = src.get(start..i)
        && matches!(ident, "page" | "context" | "browser" | "secrets" | "tools")
      {
        return true;
      }
    } else {
      i += 1;
    }
  }
  false
}

fn is_ident_start(b: u8) -> bool {
  b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_continue(b: u8) -> bool {
  b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// Resolve and validate a `run_script` `path` argument.
///
/// In `standard` mode (`strict == false`), relative paths resolve against
/// `script_root` and absolute paths are accepted as written.
///
/// In `strict` mode (`strict == true`), the target must remain strictly inside
/// `script_root`:
/// - `..` (`Component::ParentDir`) components are rejected before touching disk.
/// - Absolute paths outside `script_root` are rejected before touching disk
///   (preventing file-existence probing outside the jail).
/// - After canonicalization, any symlink target escaping canonical `script_root`
///   is rejected.
pub(crate) fn resolve_script_path(
  script_root: &std::path::Path,
  raw: &str,
  strict: bool,
) -> Result<std::path::PathBuf, ErrorData> {
  if raw.trim().is_empty() {
    return Err(McpServer::err("run_script `path` must not be empty"));
  }
  let raw_path = std::path::Path::new(raw);

  let joined = if strict {
    if raw_path
      .components()
      .any(|c| matches!(c, std::path::Component::ParentDir))
    {
      return Err(McpServer::err(format!(
        "run_script path '{raw}' rejected in strict sandbox: parent directory ('..') traversal is not allowed"
      )));
    }
    let canonical_root = std::fs::canonicalize(script_root)
      .map_err(|e| McpServer::err(format!("run_script script_root unavailable: {e}")))?;
    if raw_path.is_absolute() {
      if !raw_path.starts_with(script_root) && !raw_path.starts_with(&canonical_root) {
        return Err(McpServer::err(format!(
          "run_script path '{raw}' rejected in strict sandbox: absolute paths outside script_root are not allowed"
        )));
      }
      raw_path.to_path_buf()
    } else {
      canonical_root.join(raw_path)
    }
  } else if raw_path.is_absolute() {
    raw_path.to_path_buf()
  } else {
    script_root.join(raw_path)
  };

  let resolved = std::fs::canonicalize(&joined).map_err(|e| McpServer::err(format!("run_script path '{raw}': {e}")))?;

  if strict {
    let canonical_root = std::fs::canonicalize(script_root)
      .map_err(|e| McpServer::err(format!("run_script script_root unavailable: {e}")))?;
    if !resolved.starts_with(&canonical_root) {
      return Err(McpServer::err(format!(
        "run_script path '{raw}' rejected in strict sandbox: resolved path escapes script_root"
      )));
    }
  }

  match resolved.extension().and_then(|e| e.to_str()) {
    Some("js" | "mjs" | "ts" | "tsx" | "mts" | "cts") => Ok(resolved),
    _ => Err(McpServer::err(
      "run_script `path` must point at a .js/.mjs/.ts/.tsx/.mts/.cts file",
    )),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::path::PathBuf;

  fn unique_temp_dir(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
      "ferridriver-script-path-{label}-{}-{stamp}",
      std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
  }

  #[test]
  fn strict_path_jail_accepts_contained_and_rejects_escapes() {
    let base = unique_temp_dir("jail");
    let root = base.join("scripts");
    let nested = root.join("sub");
    std::fs::create_dir_all(&nested).expect("create nested");

    let inside = nested.join("ok.ts");
    std::fs::write(&inside, "export default 1;").expect("write inside");
    let outside = base.join("outside.js");
    std::fs::write(&outside, "return 2;").expect("write outside");

    // Relative path inside script_root succeeds in strict mode.
    let resolved = resolve_script_path(&root, "sub/ok.ts", true).expect("contained relative path");
    assert_eq!(resolved, std::fs::canonicalize(&inside).expect("canon inside"));

    // Absolute path inside script_root succeeds in strict mode.
    let abs_inside = inside.to_string_lossy().into_owned();
    let resolved_abs = resolve_script_path(&root, &abs_inside, true).expect("contained absolute path");
    assert_eq!(resolved_abs, std::fs::canonicalize(&inside).expect("canon inside"));

    // Absolute path outside script_root is rejected in strict mode (both existing and nonexistent).
    let abs_outside = outside.to_string_lossy().into_owned();
    let err = resolve_script_path(&root, &abs_outside, true).expect_err("must reject outside abs path");
    assert!(err.message.contains("strict sandbox"), "{}", err.message);

    let nonexistent_outside = base.join("does-not-exist.js").to_string_lossy().into_owned();
    let err_nonexist =
      resolve_script_path(&root, &nonexistent_outside, true).expect_err("must reject nonexistent outside abs path");
    assert!(
      err_nonexist.message.contains("strict sandbox"),
      "must reject before existence probe: {}",
      err_nonexist.message
    );

    // Parent directory traversal (`..`) is rejected in strict mode.
    let err_dotdot = resolve_script_path(&root, "../outside.js", true).expect_err("must reject ..");
    assert!(err_dotdot.message.contains("'..'"), "{}", err_dotdot.message);

    let err_nested_dotdot = resolve_script_path(&root, "sub/../sub/ok.ts", true).expect_err("must reject nested ..");
    assert!(
      err_nested_dotdot.message.contains("'..'"),
      "{}",
      err_nested_dotdot.message
    );

    // Standard mode preserves backward compatibility for absolute paths outside script_root.
    let std_resolved = resolve_script_path(&root, &abs_outside, false).expect("standard mode allows abs path");
    assert_eq!(std_resolved, std::fs::canonicalize(&outside).expect("canon outside"));

    let _ = std::fs::remove_dir_all(&base);
  }

  #[cfg(unix)]
  #[test]
  fn strict_path_jail_rejects_symlink_escape() {
    let base = unique_temp_dir("symlink");
    let root = base.join("scripts");
    std::fs::create_dir_all(&root).expect("create root");

    let outside = base.join("secret.js");
    std::fs::write(&outside, "return 'escaped';").expect("write outside");

    let link = root.join("escape.js");
    std::os::unix::fs::symlink(&outside, &link).expect("create symlink");

    let err = resolve_script_path(&root, "escape.js", true).expect_err("must reject symlink escape");
    assert!(
      err.message.contains("escapes script_root"),
      "expected escape message, got: {}",
      err.message
    );

    // Standard mode still resolves symlinks.
    let std_resolved = resolve_script_path(&root, "escape.js", false).expect("standard resolves symlink");
    assert_eq!(std_resolved, std::fs::canonicalize(&outside).expect("canon outside"));

    let _ = std::fs::remove_dir_all(&base);
  }

  #[test]
  fn script_needs_browser_detects_globals_conservatively() {
    assert!(!script_needs_browser("return 1 + 2;"));
    assert!(!script_needs_browser("const homepage = 'ok'; return vars.get('k');"));
    assert!(!script_needs_browser(
      "import { fake } from 'ferrimock'; export default fake.uuid();"
    ));
    assert!(script_needs_browser("await page.goto('https://example.com')"));
    assert!(script_needs_browser("await context.routeMock({ dir: './mocks' })"));
    assert!(script_needs_browser("return browser.version()"));
    assert!(script_needs_browser("await secrets.fillTotp('#otp', 'MFA')"));
    assert!(script_needs_browser("return await tools.customOp({})"));
  }

  #[test]
  fn clamp_run_options_caps_timeout_and_memory_without_overflow() {
    let cfg = ferridriver_script::ScriptEngineConfig {
      default_timeout: Duration::from_secs(30),
      default_memory_limit: 128 * 1024 * 1024,
      ..Default::default()
    };
    let opts = clamp_run_options(&cfg, Some(999_999), Some(u64::MAX));
    assert_eq!(opts.timeout, Some(Duration::from_secs(30)));
    assert_eq!(opts.memory, Some(128 * 1024 * 1024));

    let small = clamp_run_options(&cfg, Some(5_000), Some(16));
    assert_eq!(small.timeout, Some(Duration::from_secs(5)));
    assert_eq!(small.memory, Some(16 * 1024 * 1024));
  }

  #[test]
  fn params_deserialize_typed_enums_and_flattened_session() -> Result<(), serde_json::Error> {
    let p: RunScriptParams = serde_json::from_value(serde_json::json!({
      "source": "export default 1;",
      "lang": "ts",
      "code_language": "typescript",
      "session": "staging:admin"
    }))?;
    assert_eq!(p.lang, Some(ScriptLang::Ts));
    assert_eq!(p.code_language, Some(CodeLanguage::Ts));
    assert_eq!(p.session.as_opt().map(String::as_str), Some("staging:admin"));
    Ok(())
  }
}
