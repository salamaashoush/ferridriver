//! MCP resource listing/reading, artifact persistence, and prompt definitions for [`McpServer`].

use super::McpServer;
use base64::Engine;
use rmcp::{
  ErrorData,
  model::{
    CompleteRequestParams, CompleteResult, CompletionInfo, ContentBlock, GetPromptRequestParams, GetPromptResult,
    Prompt, PromptArgument, PromptMessage, ReadResourceRequestParams, ReadResourceResult, Reference, Resource,
    ResourceContents, ResourceTemplate, Role,
  },
};
use tokio::io::AsyncReadExt as _;

/// Maximum size (4 MiB) served by `artifact://` resource reads so a huge
/// trace or recording cannot exhaust server memory.
const MAX_ARTIFACT_READ_BYTES: u64 = 4 * 1024 * 1024;

/// Maximum number of suggestions returned by `completion/complete`.
const MAX_COMPLETION_VALUES: usize = 25;

/// Valid resource kinds under `browser://session/{session}/{kind}` and `browser://{kind}`.
const BROWSER_RESOURCE_KINDS: [&str; 7] = [
  "page-info",
  "console",
  "network",
  "snapshot",
  "screenshot",
  "cookies",
  "annotations",
];

/// Static progressive-discovery documentation topics served at
/// `ferridriver://docs/{topic}` with zero browser launch and zero upfront
/// tool-schema token overhead.
const DOC_TOPICS: [(&str, &str, &str, &str); 4] = [
  (
    "scripting",
    "Ferridriver Scripting Guide",
    "Complete `run_script` reference: page/context/request/browser globals, args, vars, artifacts, blind secrets, extension tools, structured extraction, ESM/TS, and ferrimock.",
    DOC_SCRIPTING,
  ),
  (
    "ferrimock",
    "Ferridriver Ferrimock Guide",
    "In-process HTTP, GraphQL, MCP, AI, and WebSocket mocking via `ferrimock` globals, `context.routeMock` / `page.routeMock`, shared `./mocks` directories, and HAR archives.",
    DOC_FERRIMOCK,
  ),
  (
    "bdd-steps",
    "Ferridriver BDD Step Reference",
    "Guide to `run_bdd` and concise catalog of built-in Gherkin step patterns.",
    DOC_BDD_STEPS,
  ),
  (
    "annotate",
    "Ferridriver Live Visual Annotation Guide",
    "Live visual UI annotation workflow: `annotate` tool, `connect` headed/browser switching, `page(action='instances')`, `inspect(type='annotations')`, and `browser://session/{session}/annotations` subscriptions.",
    DOC_ANNOTATE,
  ),
];

const DOC_SCRIPTING: &str = "\
# Ferridriver Scripting Guide (`run_script`)

`run_script` executes JavaScript or TypeScript inside an embedded QuickJS (`ferrijs`) VM bound to the active MCP browser session.

## Invocation Modes
- **Inline (`source`)**: runs inside an async IIFE — top-level `await` works; use `return <value>` to return structured JSON.
- **File (`path`)**: resolves relative to `script_root` (default `.ferridriver/scripts`). Edit on disk and re-run without resending source.
  - Plain `.js` keeps `return <value>`.
  - `.ts`/`.tsx`/`.mts`/`.cts` or files with top-level `import`/`export` are bundled/transpiled as ES modules — use `export default <value>`.
- **Session persistence**: `globalThis` persists on the session's VM between calls; `vars` persists across VM rebuilds and browser relaunches.
- **Codegen (`code_language`)**: pass `'ts'`, `'rust'`, or `'gherkin'` to return reproducible test code for every browser action performed.

## Built-in Globals
- `page`: live Playwright-shaped Page API (`goto`, `click`, `fill`, `locator`, `getByRole`, `getByText`, `waitForSelector`, `waitForEvent`, `screenshot`, `pdf`, `evaluate`, `consoleMessages`, `pageErrors`, `route`, `routeMock`, `extractStructured`).
- `context`: live BrowserContext (`cookies`, `addCookies`, `clearCookies`, `storageState`, `setGeolocation`, `grantPermissions`, `route`, `unroute`, `unrouteAll`, `routeMock`, `activeMocks`, `clearMocks`).
- `request`: session-scoped HTTP client (`get`, `post`, `put`, `patch`, `delete`, `fetch`) sharing a persistent cookie jar.
- `browser`: handle to the backing Browser instance (`newContext`, `contexts`, `version`).
- `args`: positional array bound from the `args` tool parameter (`args[0]`, `args[1]`, ...). Never interpolate untrusted strings into `source`.
- `vars`: durable session key/value string store (`get(k)`, `set(k, v)`, `has(k)`, `delete(k)`, `keys()`).
- `artifacts`: dedicated output directory rooted at `artifacts_root` (`write`, `writeBytes`, `read`, `readBytes`, `list`, `exists`, `remove`). Outputs are readable via `artifact://<path>`.
- `fs`: Node-compatible `node:fs` (`readFileSync`, `writeFileSync`, `readdirSync`, `existsSync`, plus `fs.promises`), governed by the active sandbox profile.
- `console`: `log`/`info`/`warn`/`error`/`debug` captured into the tool response.
- `secrets`: blind origin-scoped credential injection without revealing values to the script:
  - `await secrets.fill(selector, name)` — fills an input on an allowed origin with the configured secret.
  - `await secrets.fillTotp(selector, name)` — computes and fills the current TOTP code and registers it for redaction.
  - `secrets.list()` — lists configured secret names/origins (never values).
- `tools.<extension>`: invokes tools registered by loaded Ferridriver extensions directly from script code.
- `ferrimock` globals & module (`import { http, graphql, mcp, ai, ws, HttpResponse, McpResponse, AiResponse, fake, delay, passthrough } from 'ferrimock'`): see `ferridriver://docs/ferrimock`.

## Structured Extraction
Use `await page.extractStructured(schema, options?)` to extract typed JSON from the live DOM against a JSON Schema without brittle ad-hoc scraping scripts.

## Example
```ts
const target = args[0] ?? 'https://example.com';
await page.goto(target);
const heading = await page.locator('h1').textContent();
await artifacts.writeBytes('page.png', await page.screenshot());
vars.set('lastHeading', heading ?? '');
return { url: page.url(), heading };
```
";

const DOC_FERRIMOCK: &str = "\
# Ferridriver Ferrimock Guide

Ferridriver embeds `ferrimock` directly in the session QuickJS VM so scripts can stub HTTP, GraphQL, MCP, AI/SSE, and WebSocket traffic in-process with zero external proxy.

## Imports & Globals
Available both as globals and via `import { ... } from 'ferrimock'`:
- **Handlers**: `http` (`http.get`, `http.post`, `http.put`, `http.patch`, `http.delete`, `http.all`), `graphql` (`graphql.query`, `graphql.mutation`), `mcp` (`mcp.tool`, `mcp.resource`, `mcp.prompt`), `ai` (OpenAI/Anthropic/Gemini SSE & JSON streams), `ws` (WebSocket mock handlers).
- **Responses**: `HttpResponse` (`json`, `text`, `html`, `xml`, `arrayBuffer`, `error`, `redirect`), `McpResponse` (`text`, `json`, `error`), `AiResponse` (`text`, `stream`, `toolCall`).
- **Utilities**: `fake` (deterministic synthetic data), `delay(ms)`, `passthrough()`.

## Mounting Mocks (`context.routeMock` / `page.routeMock`)
Mount handlers across every tab in the session (`context.routeMock`) or a single page (`page.routeMock`):

```ts
import { http, HttpResponse, delay } from 'ferrimock';

http.get('https://api.example.com/users/:id', async ({ params }) => {
  await delay(20);
  return HttpResponse.json({ id: params.id, role: 'admin' });
});

const handle = await context.routeMock({
  url: '**/api/**',
  notFound: 'passthrough', // or 'error'
});
```

You can also pass handlers explicitly: `await context.routeMock([handler1, handler2], options?)`.

## Declarative Files, Shared `./mocks` Directories & HAR Archives
Reuse existing declarative YAML/JSON mock suites or recorded `.har` / `.har.zip` archives without duplicating definitions:

```ts
// Load a shared mocks directory or explicit files:
const dirHandle = await context.routeMock({
  dir: './mocks',
  // or files: ['./mocks/auth.yaml', './mocks/catalog.json']
  url: '**/api/**',
  notFound: 'passthrough',
});

// Replay a recorded HAR or HAR.zip archive:
const harHandle = await page.routeMock({
  har: './fixtures/checkout.har.zip',
  harOptions: {
    urlMatching: 'path', // 'exact' | 'path' | 'pattern'
  },
  notFound: 'passthrough',
});
```

### Supported `routeMock` Options
- `dir`: directory of `.yaml`/`.yml`/`.json` mock files.
- `files` / `file` / `path` / `yaml` / `json` / `har`: explicit declarative or HAR mock inputs.
- `url`: glob/regex pre-filter controlling which browser requests enter the mock router.
- `harOptions`: HAR matching options (`urlMatching`, header/query matching, etc.).
- `notFound`: `'passthrough'` (forward unmatched requests to the network) or `'error'`.
- `drainRegistered`: set `false` to skip draining ambient `http.*`/`graphql.*` registrations.
- `trackUnmatched`: record unmatched requests for `handle.unmatched()`.

## Inspecting & Cleaning Up Mocks
- Handle methods: `handle.mockCount()`, `handle.stats()`, `handle.coverage()`, `handle.unmatched()`, `handle.assertMatched(id, expected)`, `await handle.dispose()` (alias `remove()`).
- Context lifecycle: `context.activeMocks()` inspects active mock routes; `await context.clearMocks()` (or `await handle.dispose()`) tears them down cleanly.
";

const DOC_BDD_STEPS: &str = "\
# Ferridriver BDD Step Reference (`run_bdd`)

`run_bdd` runs Gherkin scenarios directly against the live MCP browser session (keeping cookies, storage, and current navigation state).

## Tool Parameters
- `gherkin` (inline feature text) **or** `features` (file/dir globs, defaults to `[test].features`).
- `steps`: optional JS/TS cucumber-js step-definition globs layered on top of the built-in Rust steps.
- `session`: target session key (default `'default'`).
- `tags`: tag filter expression (e.g. `'@smoke and not @wip'`).
- `grep`: case-insensitive scenario name substring filter.
- `dry_run`, `fail_fast`, `strict`, `step_timeout`, `language`, `world_parameters`.

## Built-in Step Patterns

### Navigation
- `Given I navigate to \"{url}\"`
- `Given I go back` / `Given I go forward` / `When I reload the page`
- `Then the URL should be \"{url}\"` / `should contain \"{text}\"` / `should not be \"{url}\"` / `should not contain \"{text}\"`

### Interaction
- `When I click \"{sel}\"` / `double click \"{sel}\"` / `right click \"{sel}\"` / `tap \"{sel}\"`
- `When I click the \"{name}\" button` / `click the \"{name}\" link`
- `When I click the first \"{sel}\"` / `last \"{sel}\"` / `{n}th \"{sel}\"`
- `When I fill \"{sel}\" with \"{val}\"` / `fill the \"{label}\" field with \"{val}\"`
- `When I type \"{text}\" into \"{sel}\"` / `clear \"{sel}\"`
- `When I select \"{option}\" from \"{sel}\"` / `check \"{sel}\"` / `uncheck \"{sel}\"`
- `When I hover over \"{sel}\"` / `focus on \"{sel}\"` / `blur \"{sel}\"`
- `When I scroll down` / `scroll up` / `scroll to \"{sel}\"` / `drag \"{src}\" to \"{dst}\"`

### Assertions
- `Then I should see \"{text}\"` / `I should not see \"{text}\"`
- `Then \"{sel}\" should be visible` / `hidden` / `enabled` / `disabled` / `checked` / `focused` / `empty` / `editable` / `in viewport` / `attached` (and `should not be ...` variants)
- `Then \"{sel}\" should contain text \"{text}\"` / `should have text \"{text}\"` / `should have value \"{val}\"`
- `Then \"{sel}\" should have attribute \"{attr}\" with value \"{val}\"` / `should have CSS \"{prop}\" with value \"{val}\"`
- `Then \"{sel}\" should have role \"{role}\"` / `accessible name \"{name}\"` / `id \"{id}\"`

### Waits
- `When I wait {n} millisecond(s)` / `I wait {n} second(s)`
- `When I wait for \"{sel}\"` / `to be visible` / `to be hidden` / `to contain \"{text}\"`
- `When I wait for the page to load` / `wait for load state \"{state}\"` / `wait for URL to contain \"{text}\"`
- `within {n} seconds, <any step>`

### Cookies, Storage, Emulation, Dialogs, Network & Screenshots
- `When I set cookie \"{name}\" to \"{val}\"` / `delete cookie \"{name}\"` / `clear all cookies`
- `Then cookie \"{name}\" should exist` / `should have value \"{val}\"`
- `When I set local storage \"{k}\" to \"{v}\"` / `clear local storage` / `save the storage state to \"{path}\"`
- `Given I set viewport to {w}x{h}` / `emulate color scheme \"{scheme}\"` / `set timezone to \"{tz}\"` / `set locale to \"{loc}\"`
- `Given I accept the dialog` / `dismiss the dialog` / `type \"{text}\" in the dialog`
- `Given I mock requests to \"{pattern}\" with status {code} and body \"{body}\"` / `with JSON \"{json}\"` / `block requests to \"{pattern}\"`
- `When I take a screenshot` / `take a full page screenshot` / `take a snapshot`
";

const DOC_ANNOTATE: &str = "\
# Ferridriver Live Visual Annotation Guide

Live visual UI annotation lets a human click elements or drag regions on a headed Chromium page, leave notes, and send 3-tier component/CSS/handler provenance plus numbered screenshots directly to an MCP client.

## Availability & Auto-Headed Launch
- In **standard mode**, `annotate` is enabled by default (15 tools). Under **strict sandbox** (`--sandbox strict`) or `--no-annotate` / `[mcp] annotate = false`, `annotate` is disabled (14 tools).
- You can open a headed Chromium window with the HUD active in one call:
  `connect({ headless: false, open_url: \"http://localhost:3000\", annotate: true })`
- Calling `annotate({ action: \"collect\" | \"enable\", url: \"http://localhost:3000\" })` automatically launches or promotes the session to a headed browser (preserving cookies, localStorage, and current URL) unless `launch_headed: false` is passed, or attaches to a loopback window opened via `ferridriver annotate <url>`.
- Inspect live browser instances, engine/headed mode, active HUD state, and pending annotation counts without launching a browser via `page({ action: \"instances\" })`.

## Workflow Modes
1. **Collect (`annotate({ action: \"collect\", url?: \"...\", prompt?: \"...\" })`)**: opens the in-page HUD (or attaches seamlessly to an already-active Mode B HUD without resetting pins, returning any already-pending batch immediately), waits without holding the session lock while emitting progress heartbeats, and returns numbered pins, component/CSS provenance, inline `annotated.png`, and `artifact://` links.
2. **Toggleable Queue (`annotate({ action: \"enable\" | \"disable\", url?: \"...\" })`)**: keeps a floating HUD (`Alt+Shift+A`) active; each submitted batch is queued per session, pushes to Claude Code (`notifications/claude/channel`) and MCP resource subscribers (`browser://session/{session}/annotations`), publishes to the local loopback event bridge for `ferridriver annotate wait --session <session>`, and surfaces a one-line pending hint on `snapshot`.
3. **Closed-Loop Verification (`annotate({ action: \"verify\", batch_id?: \"...\", graduate?: true })`)**: settles the page after code edits, re-locates pins, checks layout/contrast/console guardrails, returns a side-by-side `Before | After` PNG, and optionally graduates runnable `ferridriver-script` + Gherkin checks.
- **Flows** (pins of kind `flow`): the note is about a sequence of steps the person recorded, each with its selector, errors, failed requests and what changed. The steps it takes come with it as a test. After the fix, `verify` does them again in a separate session: `unchanged` means it still goes wrong the same way, and the report names the first step that went differently. Steps that reach beyond this machine and its network are only done again when the person allowed it on the flow.

## Reading & Watching Queued Annotations (Multi-Host)
- **Claude Code**: push wakeups arrive automatically via `notifications/claude/channel` and `browser://session/{session}/annotations`.
- **Background shell hosts (Cursor, Antigravity, Codex, Gemini CLI)**: run `ferridriver annotate wait --session <session>` in the background (0% CPU loopback waiter).
- **MCP-only hosts (e.g. Zed)**: call `annotate({ action: \"collect\", session })` to attach to the live Mode B HUD and unblock on submit without tearing down the HUD.
- **Zero-browser-launch pull**: read `browser://session/{session}/annotations` or call `inspect(type='annotations', id?, limit?, offset?, format?, session?)` without mutating state or launching Chrome.
";

impl McpServer {
  /// Static progressive-discovery documentation resources (`ferridriver://docs/*`).
  pub(super) fn doc_resources() -> Vec<Resource> {
    DOC_TOPICS
      .iter()
      .map(|(topic, title, desc, _)| {
        Resource::new(format!("ferridriver://docs/{topic}"), format!("docs/{topic}"))
          .with_title(*title)
          .with_description(*desc)
          .with_mime_type("text/markdown")
      })
      .collect()
  }

  /// Resource URI templates advertised via `resources/templates/list`.
  pub(super) fn resource_templates() -> Vec<ResourceTemplate> {
    vec![
      ResourceTemplate::new("browser://session/{session}/{kind}", "browser-session-resource")
        .with_title("Browser Session Resource")
        .with_description(
          "Inspect live browser session state (kind: page-info, console, network, snapshot, screenshot, cookies, annotations)",
        )
        .with_mime_type("application/json"),
      ResourceTemplate::new("artifact://{path}", "artifact-file")
        .with_title("Persisted Artifact File")
        .with_description(
          "Read a file persisted under the server's artifacts_root (screenshots, PDFs, traces, script outputs)",
        )
        .with_mime_type("application/octet-stream"),
      ResourceTemplate::new("ferridriver://docs/{topic}", "ferridriver-docs")
        .with_title("Ferridriver Documentation")
        .with_description(
          "On-demand reference guides for scripting, ferrimock, bdd-steps, and annotate (zero browser launch)",
        )
        .with_mime_type("text/markdown"),
    ]
  }

  /// Validate whether `uri` is a known subscribable resource URI without
  /// launching a browser.
  pub(super) fn is_valid_subscription_uri(&self, uri: &str) -> bool {
    let _ = self;
    if let Some(topic) = uri.strip_prefix("ferridriver://docs/") {
      return DOC_TOPICS.iter().any(|(name, _, _, _)| *name == topic);
    }
    if let Some(rel) = uri.strip_prefix("artifact://") {
      return !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.contains('\\')
        && !rel.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..");
    }
    if let Some(rest) = uri.strip_prefix("browser://session/") {
      let mut parts = rest.splitn(2, '/');
      let session = parts.next().unwrap_or("");
      let kind = parts.next().unwrap_or("");
      return !session.is_empty() && BROWSER_RESOURCE_KINDS.contains(&kind);
    }
    if let Some(kind) = uri.strip_prefix("browser://") {
      return BROWSER_RESOURCE_KINDS.contains(&kind);
    }
    false
  }

  /// Read `browser://session/{session}/annotations` directly from the in-memory
  /// per-session [`ferridriver_annotate::AnnotationStore`] with zero browser launch.
  fn read_annotations_resource(&self, context_name: &str, uri: &str) -> ReadResourceResult {
    let store = self.annotation_store(context_name);
    let mut batches = store.list();
    if self.config.remote_artifacts() {
      for batch in &mut batches {
        crate::tools::diagnostics::strip_host_paths_from_batch(batch);
      }
    }
    let mut payload = serde_json::json!({
      "session": context_name,
      "pendingCount": store.pending_count(),
      "batches": batches,
    });
    self.redact_json(&mut payload);
    let text = serde_json::to_string_pretty(&payload).unwrap_or_default();
    ReadResourceResult::new(vec![
      ResourceContents::text(text, uri.to_string()).with_mime_type("application/json"),
    ])
  }

  /// Read one of the static `ferridriver://docs/{topic}` guides without
  /// touching any browser state.
  fn read_doc_resource(topic: &str, uri: &str) -> Result<ReadResourceResult, ErrorData> {
    let Some((_, _, _, body)) = DOC_TOPICS.iter().find(|(name, _, _, _)| *name == topic) else {
      return Err(ErrorData::resource_not_found(
        format!("Unknown documentation resource: {uri}"),
        None,
      ));
    };
    Ok(ReadResourceResult::new(vec![
      ResourceContents::text((*body).to_string(), uri.to_string()).with_mime_type("text/markdown"),
    ]))
  }

  /// Build the JSON snapshot returned by the `network` MCP resource.
  /// Extracted from `read_resource` because async lock + per-request
  /// snapshotting pushed that handler over the line-count threshold.
  async fn read_network_resource(&self, context_name: &str, uri: &str) -> Result<ReadResourceResult, ErrorData> {
    let handles = self
      .state
      .log_handles_for(context_name)
      .await
      .ok_or_else(|| ErrorData::resource_not_found(format!("Context '{context_name}' not found"), None))?;
    let reqs = handles.network.read().await;
    let last: Vec<_> = reqs
      .iter()
      .rev()
      .take(100)
      .cloned()
      .collect::<Vec<_>>()
      .into_iter()
      .rev()
      .collect();
    drop(reqs);
    let mut snapshots = Vec::with_capacity(last.len());
    for r in &last {
      snapshots.push(r.to_diagnostic_json().await);
    }
    let raw = serde_json::to_string_pretty(&snapshots).unwrap_or_default();
    let text = self.redact_str(&raw);
    Ok(ReadResourceResult::new(vec![
      ResourceContents::text(text, uri.to_string()).with_mime_type("application/json"),
    ]))
  }

  /// Serve an `artifact://<relpath>` resource: raw bytes of a file the
  /// scripting layer wrote under `artifacts_root`. Binary payloads
  /// (screenshots, PDFs, traces) ship as base64 blobs; UTF-8 text ships as
  /// redacted text. Rejects traversal/symlink escapes and enforces
  /// [`MAX_ARTIFACT_READ_BYTES`].
  async fn read_artifact_resource(&self, rel: &str, uri: &str) -> Result<ReadResourceResult, ErrorData> {
    let artifacts = self.artifacts_dir.as_ref().ok_or_else(|| {
      ErrorData::resource_not_found(
        "artifacts are disabled: artifacts_root could not be prepared at startup",
        None,
      )
    })?;
    let resolved = artifacts
      .resolve_read(rel)
      .map_err(|e| ErrorData::resource_not_found(format!("artifact path: {}", e.message), None))?;
    if !resolved.starts_with(artifacts.root()) {
      return Err(ErrorData::resource_not_found(
        "artifact path escapes the artifacts directory",
        None,
      ));
    }
    let file = tokio::fs::File::open(&resolved).await.map_err(|e| {
      if e.kind() == std::io::ErrorKind::NotFound {
        ErrorData::resource_not_found(format!("artifact not found: {rel}"), None)
      } else {
        Self::err(format!("read artifact {rel}: {e}"))
      }
    })?;
    let meta = file
      .metadata()
      .await
      .map_err(|e| Self::err(format!("stat artifact {rel}: {e}")))?;
    if !meta.is_file() {
      return Err(ErrorData::resource_not_found(
        format!("artifact '{rel}' is not a regular file"),
        None,
      ));
    }
    if meta.len() > MAX_ARTIFACT_READ_BYTES {
      return Err(ErrorData::invalid_params(
        format!(
          "artifact '{rel}' exceeds maximum readable size of {MAX_ARTIFACT_READ_BYTES} bytes ({} bytes)",
          meta.len()
        ),
        None,
      ));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file
      .take(MAX_ARTIFACT_READ_BYTES + 1)
      .read_to_end(&mut bytes)
      .await
      .map_err(|e| Self::err(format!("read artifact {rel}: {e}")))?;
    if (bytes.len() as u64) > MAX_ARTIFACT_READ_BYTES {
      return Err(ErrorData::invalid_params(
        format!("artifact '{rel}' exceeds maximum readable size of {MAX_ARTIFACT_READ_BYTES} bytes"),
        None,
      ));
    }
    let mime = mime_for_path(rel);
    let contents = match String::from_utf8(bytes) {
      Ok(text) if mime.starts_with("text/") || mime == "application/json" => {
        ResourceContents::text(self.redact_str(&text), uri.to_string()).with_mime_type(mime)
      },
      Ok(text) => {
        let b64 = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
        ResourceContents::blob(b64, uri.to_string()).with_mime_type(mime)
      },
      Err(e) => {
        let b64 = base64::engine::general_purpose::STANDARD.encode(e.as_bytes());
        ResourceContents::blob(b64, uri.to_string()).with_mime_type(mime)
      },
    };
    Ok(ReadResourceResult::new(vec![contents]))
  }

  /// Write `bytes` to `rel` under `artifacts_root` and return an
  /// `artifact://<rel>` resource link for it. `None` when artifacts are
  /// disabled or the write fails — artifact persistence is best-effort and
  /// never fails the caller's primary result.
  pub(crate) async fn persist_artifact(&self, rel: &str, bytes: &[u8], mime: &str) -> Option<ContentBlock> {
    let artifacts = self.artifacts_dir.as_ref()?;
    let resolved = artifacts.resolve_write(rel).ok()?;
    if let Some(parent) = resolved.parent() {
      tokio::fs::create_dir_all(parent).await.ok()?;
    }
    tokio::fs::write(&resolved, bytes).await.ok()?;
    // Sweep after the write, protecting exactly the file just written: the
    // link handed back below must still resolve when the caller follows it.
    if let Some(budget) = self.artifacts_budget {
      let keep = std::collections::BTreeSet::from([resolved.clone()]);
      let evicted = budget.enforce(artifacts.root(), &keep).await;
      if evicted.files > 0 {
        tracing::info!(
          files = evicted.files,
          bytes = evicted.bytes,
          "artifacts budget: evicted least-recently-modified outputs"
        );
      }
    }
    let uri = format!("artifact://{rel}");
    let link = Resource::new(uri, rel)
      .with_mime_type(mime.to_string())
      .with_size(bytes.len() as u64);
    Some(ContentBlock::ResourceLink(link))
  }

  /// Enumerate files under `artifacts_root` (bounded) as `artifact://`
  /// resources for `resources/list`. Skips directories; caps the count so a
  /// runaway output dir can't blow up the listing. Entries are ordered
  /// newest-first before the cap is applied — `read_dir` order is
  /// arbitrary, and truncating an arbitrary order silently drops the
  /// artifacts a client just created once the directory outgrows the cap.
  pub(super) async fn list_artifact_resources(&self, out: &mut Vec<Resource>) {
    const MAX: usize = 200;
    /// Scan bound: enough to sort recency over years of accumulated
    /// outputs without letting a runaway directory stall the listing.
    const SCAN_MAX: usize = 4096;
    let Some(artifacts) = self.artifacts_dir.as_ref() else {
      return;
    };
    let root = artifacts.root().to_path_buf();
    let mut found: Vec<(std::time::SystemTime, Resource)> = Vec::new();
    let mut stack = vec![root.clone()];
    'walk: while let Some(dir) = stack.pop() {
      let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
        continue;
      };
      while let Ok(Some(entry)) = entries.next_entry().await {
        if found.len() >= SCAN_MAX {
          break 'walk;
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type().await else { continue };
        if ft.is_dir() {
          stack.push(path);
          continue;
        }
        let Ok(rel) = path.strip_prefix(&root) else { continue };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let meta = entry.metadata().await.ok();
        let modified = meta
          .as_ref()
          .and_then(|m| m.modified().ok())
          .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let mut r = Resource::new(format!("artifact://{rel}"), rel.clone()).with_mime_type(mime_for_path(&rel));
        if let Some(size) = meta.map(|m| m.len()) {
          r = r.with_size(size);
        }
        found.push((modified, r));
      }
    }
    found.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    out.extend(found.into_iter().take(MAX).map(|(_, r)| r));
  }

  /// Recent relative artifact paths (newest-first) for `completion/complete`.
  async fn list_artifact_paths(&self) -> Vec<String> {
    let mut resources = Vec::new();
    self.list_artifact_resources(&mut resources).await;
    resources.into_iter().map(|r| r.name).collect()
  }

  /// Autocomplete resource template variables and prompt arguments for
  /// `completion/complete` (prefix-filtered, capped at [`MAX_COMPLETION_VALUES`]).
  pub(crate) async fn complete_argument(&self, request: &CompleteRequestParams) -> CompleteResult {
    let prefix = request.argument.value.as_str();
    let arg_name = request.argument.name.as_str();
    let candidates: Vec<String> = match &request.r#ref {
      Reference::Resource(r) => match (r.uri.as_str(), arg_name) {
        ("ferridriver://docs/{topic}", "topic") => {
          DOC_TOPICS.iter().map(|(topic, _, _, _)| (*topic).to_string()).collect()
        },
        ("browser://session/{session}/{kind}", "session") => {
          let contexts = self.state.list_contexts().await;
          contexts.into_iter().map(|c| c.name).collect()
        },
        ("browser://session/{session}/{kind}", "kind") => {
          BROWSER_RESOURCE_KINDS.iter().map(|kind| (*kind).to_string()).collect()
        },
        ("artifact://{path}", "path") => self.list_artifact_paths().await,
        _ => Vec::new(),
      },
      Reference::Prompt(p) => match (p.name.as_str(), arg_name) {
        ("compare-sessions", "session_a" | "session_b") => {
          let contexts = self.state.list_contexts().await;
          contexts.into_iter().map(|c| c.name).collect()
        },
        _ => Vec::new(),
      },
      _ => Vec::new(),
    };

    let mut matching: Vec<String> = candidates
      .into_iter()
      .filter(|value| value.starts_with(prefix))
      .collect();
    let total = matching.len();
    let has_more = total > MAX_COMPLETION_VALUES;
    matching.truncate(MAX_COMPLETION_VALUES);

    let info = CompletionInfo::with_pagination(matching, Some(u32::try_from(total).unwrap_or(u32::MAX)), has_more)
      .unwrap_or_default();
    CompleteResult::new(info)
  }

  /// The body of `ServerHandler::read_resource`, kept as an inherent method
  /// so every arm can build a plain [`ReadResourceResult`]; the trait boundary
  /// widens it to the MRTR response enum once.
  pub(super) async fn read_resource_contents(
    &self,
    request: ReadResourceRequestParams,
  ) -> Result<ReadResourceResult, ErrorData> {
    let uri = &request.uri;
    if let Some(topic) = uri.strip_prefix("ferridriver://docs/") {
      return Self::read_doc_resource(topic, uri);
    }
    if let Some(rel) = uri.strip_prefix("artifact://") {
      return self.read_artifact_resource(rel, uri).await;
    }
    let (context_name, resource) = if let Some(rest) = uri.strip_prefix("browser://session/") {
      let mut parts = rest.splitn(2, '/');
      (
        parts.next().unwrap_or("").to_string(),
        parts.next().unwrap_or("").to_string(),
      )
    } else if let Some(stripped) = uri.strip_prefix("browser://") {
      ("default".to_string(), stripped.to_string())
    } else {
      return Err(ErrorData::resource_not_found(
        format!("Unknown resource URI: {uri}"),
        None,
      ));
    };

    // Validate the resource kind (and non-empty session name) BEFORE calling
    // `self.page(&context_name)` so probing an unknown URI never cold-starts
    // Chrome.
    if context_name.is_empty() || !BROWSER_RESOURCE_KINDS.contains(&resource.as_str()) {
      return Err(ErrorData::resource_not_found(format!("Unknown resource: {uri}"), None));
    }

    // Serve `annotations` directly from the in-memory store with ZERO browser launch (MCP-07).
    if resource == "annotations" {
      return Ok(self.read_annotations_resource(&self.session_name(Some(&context_name)), uri));
    }

    self
      .on_page(Some(&context_name), async |page, session| {
        self.read_page_resource(&page, &session, &resource, uri).await
      })
      .await
  }

  async fn read_page_resource(
    &self,
    page: &ferridriver::Page,
    context_name: &str,
    resource: &str,
    uri: &str,
  ) -> Result<ReadResourceResult, ErrorData> {
    match resource {
      "page-info" => {
        let url = page.url();
        let title = page.title().await.unwrap_or_default();
        let raw =
          serde_json::to_string_pretty(&serde_json::json!({"url": url, "title": title, "session": context_name}))
            .unwrap_or_default();
        let json = self.redact_str(&raw);
        Ok(ReadResourceResult::new(vec![
          ResourceContents::text(json, uri).with_mime_type("application/json"),
        ]))
      },
      "console" => {
        let handles = self
          .state
          .log_handles_for(context_name)
          .await
          .ok_or_else(|| ErrorData::resource_not_found(format!("Context '{context_name}' not found"), None))?;
        let msgs = handles.console.read().await;
        let last: Vec<serde_json::Value> = msgs
          .iter()
          .rev()
          .take(100)
          .map(|m| {
            serde_json::json!({
              "type": m.type_str(),
              "text": m.text(),
            })
          })
          .collect::<Vec<_>>()
          .into_iter()
          .rev()
          .collect();
        drop(msgs);
        let raw = serde_json::to_string_pretty(&last).unwrap_or_default();
        let text = self.redact_str(&raw);
        Ok(ReadResourceResult::new(vec![
          ResourceContents::text(text, uri).with_mime_type("application/json"),
        ]))
      },
      "network" => self.read_network_resource(context_name, uri).await,
      "snapshot" => {
        let snap = self.snap(page, context_name).await;
        let text = self.redact_str(&snap);
        Ok(ReadResourceResult::new(vec![
          ResourceContents::text(text, uri).with_mime_type("text/plain"),
        ]))
      },
      "screenshot" => {
        let bytes = page.screenshot().await.map_err(Self::err)?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        Ok(ReadResourceResult::new(vec![
          ResourceContents::blob(b64, uri).with_mime_type("image/png"),
        ]))
      },
      "cookies" => {
        let cookies = page.inner().get_cookies().await.map_err(Self::err)?;
        let list: Vec<serde_json::Value> = cookies
          .iter()
          .map(|c| serde_json::json!({"name": c.name, "value": c.value, "domain": c.domain}))
          .collect();
        let raw = serde_json::to_string_pretty(&list).unwrap_or_default();
        let text = self.redact_str(&raw);
        Ok(ReadResourceResult::new(vec![
          ResourceContents::text(text, uri).with_mime_type("application/json"),
        ]))
      },
      _ => Err(ErrorData::resource_not_found(format!("Unknown resource: {uri}"), None)),
    }
  }

  /// The prompts this server advertises. Compiled in, so the listing is the
  /// same on every call.
  pub(super) fn prompt_definitions() -> Vec<Prompt> {
    vec![
      Prompt::new(
        "debug-page",
        Some("Analyze the page for errors, broken elements, and console issues"),
        Some(vec![
          PromptArgument::new("url")
            .with_description("URL to debug")
            .with_required(false),
        ]),
      ),
      Prompt::new(
        "test-form",
        Some("Fill and submit a form, verify the result"),
        Some(vec![
          PromptArgument::new("url")
            .with_description("Page URL with the form")
            .with_required(true),
          PromptArgument::new("submit_selector")
            .with_description("Submit button selector")
            .with_required(false),
        ]),
      ),
      Prompt::new(
        "audit-accessibility",
        Some("Run axe-core accessibility & page-quality audits with Lighthouse 0-100 scores"),
        Some(vec![
          PromptArgument::new("url")
            .with_description("URL to audit")
            .with_required(true),
        ]),
      ),
      Prompt::new(
        "compare-sessions",
        Some("Compare page state between two browser sessions"),
        Some(vec![
          PromptArgument::new("url")
            .with_description("URL to compare")
            .with_required(true),
          PromptArgument::new("session_a")
            .with_description("First session")
            .with_required(true),
          PromptArgument::new("session_b")
            .with_description("Second session")
            .with_required(true),
        ]),
      ),
    ]
  }

  /// The body of `ServerHandler::get_prompt`: builds the messages for one
  /// named prompt, which the trait boundary widens to the MRTR response enum.
  pub(crate) fn prompt_messages(request: &GetPromptRequestParams) -> Result<GetPromptResult, ErrorData> {
    let args = request.arguments.clone().unwrap_or_default();
    let get_arg = |key: &str| -> String { args.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string() };
    let require_arg = |key: &str| -> Result<String, ErrorData> {
      let value = get_arg(key);
      if value.trim().is_empty() {
        Err(ErrorData::invalid_params(
          format!("Missing required prompt argument: '{key}'"),
          None,
        ))
      } else {
        Ok(value)
      }
    };

    match request.name.as_str() {
      "debug-page" => {
        let url = get_arg("url");
        let nav = if url.is_empty() {
          String::new()
        } else {
          format!("First navigate to {url}.\n")
        };
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
          Role::User,
          format!(
            "{nav}Debug the current page:\n1. Take a snapshot to understand the page structure\n2. Call inspect(type='console', level='error') to inspect console errors and uncaught pageerrors (use console_detail for stack traces)\n3. Call inspect(type='network', summary=true) to find failed requests (4xx/5xx) and inspect them with network_detail\n4. Report all issues found with suggested fixes"
          ),
        )]))
      },
      "test-form" => {
        let url = require_arg("url")?;
        let submit = {
          let s = get_arg("submit_selector");
          if s.is_empty() { "the submit button".into() } else { s }
        };
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
          Role::User,
          format!(
            "Test the form on {url}:\n1. Navigate to the page\n2. Take a snapshot to identify form fields\n3. Fill all required fields with realistic test data\n4. Click {submit}\n5. Verify the form submitted successfully\n6. Report the result"
          ),
        )]))
      },
      "audit-accessibility" => {
        let url = require_arg("url")?;
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
          Role::User,
          format!(
            "Audit the accessibility and page quality of {url}:\n1. Navigate to {url}\n2. Call audit(type='accessibility') to run axe-core and get the Lighthouse 0-100 Accessibility score and worst-first violations\n3. Call audit(type='page_quality') to check SEO, Best Practices, and Security header scores\n4. Report the scores, every violation/failure with its selector and impact, and concrete fixes"
          ),
        )]))
      },
      "compare-sessions" => {
        let url = require_arg("url")?;
        let sa = require_arg("session_a")?;
        let sb = require_arg("session_b")?;
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
          Role::User,
          format!(
            "Compare {url} between two sessions:\n1. Open the page in session='{sa}' and session='{sb}'\n2. Take a snapshot of each\n3. Compare: visible content differences, available navigation, form fields, cookies\n4. Report what differs between the two sessions"
          ),
        )]))
      },
      _ => Err(ErrorData::invalid_params(
        format!("Unknown prompt: {}", request.name),
        None,
      )),
    }
  }
}

/// Best-effort MIME type from a file extension, for `artifact://` resources.
/// Covers the formats the scripting layer actually emits (screenshots, PDFs,
/// traces, text); everything else falls back to `application/octet-stream`.
pub(crate) fn mime_for_path(path: &str) -> String {
  let ext = std::path::Path::new(path)
    .extension()
    .and_then(|e| e.to_str())
    .unwrap_or("")
    .to_ascii_lowercase();
  match ext.as_str() {
    "png" => "image/png",
    "jpg" | "jpeg" => "image/jpeg",
    "webp" => "image/webp",
    "gif" => "image/gif",
    "svg" => "image/svg+xml",
    "pdf" => "application/pdf",
    "json" | "trace" => "application/json",
    "txt" | "log" => "text/plain",
    "html" | "htm" => "text/html",
    "csv" => "text/csv",
    "zip" => "application/zip",
    _ => "application/octet-stream",
  }
  .to_string()
}

#[cfg(test)]
mod resource_conformance_tests {
  use super::*;
  use crate::server::McpServerConfig;
  use ferridriver::backend::BackendKind;
  use ferridriver::state::ConnectMode;
  use rmcp::model::{ArgumentInfo, ErrorCode};
  use std::path::PathBuf;
  use std::sync::Arc;

  struct TempArtifactsConfig {
    root: PathBuf,
    secrets: ferridriver::response::Secrets,
  }

  impl McpServerConfig for TempArtifactsConfig {
    fn script_root(&self) -> PathBuf {
      self.root.join("scripts")
    }

    fn artifacts_root(&self) -> PathBuf {
      self.root.join("artifacts")
    }

    fn secrets(&self) -> ferridriver::response::Secrets {
      self.secrets.clone()
    }

    fn instance_health(&self, _instance: &str) -> Result<(), String> {
      Err("browser launch must not be triggered during static/invalid resource tests".to_string())
    }
  }

  fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap_or_default()
      .as_nanos();
    let dir = std::env::temp_dir().join(format!("ferridriver-mcp-{label}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
  }

  fn test_server(label: &str, secrets: ferridriver::response::Secrets) -> (McpServer, PathBuf) {
    let dir = unique_temp_dir(label);
    let config: Arc<dyn McpServerConfig> = Arc::new(TempArtifactsConfig {
      root: dir.clone(),
      secrets,
    });
    let server = McpServer::with_options(ConnectMode::Launch, BackendKind::CdpPipe, true, config);
    (server, dir)
  }

  #[tokio::test]
  async fn unknown_resources_return_resource_not_found_without_launching_browser() {
    let (server, dir) = test_server("unknown-res", ferridriver::response::Secrets::default());

    for uri in [
      "ferrimock://nonexistent/resource",
      "browser://session/default/nonexistent",
      "browser://session//page-info",
      "browser://not-a-kind",
      "ferridriver://docs/nonexistent",
      "artifact://does-not-exist.txt",
    ] {
      let err = server
        .read_resource_contents(ReadResourceRequestParams::new(uri))
        .await
        .expect_err(&format!("expected error for {uri}"));
      assert_eq!(
        err.code,
        ErrorCode::RESOURCE_NOT_FOUND,
        "URI `{uri}` returned wrong code {:?}: {}",
        err.code,
        err.message
      );
    }

    let _ = std::fs::remove_dir_all(dir);
  }

  #[tokio::test]
  async fn static_doc_resources_read_cleanly_without_launching_browser() {
    let (server, dir) = test_server("docs", ferridriver::response::Secrets::default());

    let listed = McpServer::doc_resources();
    assert_eq!(listed.len(), 4);

    for (topic, needle) in [
      ("scripting", "secrets.fillTotp"),
      ("ferrimock", "context.routeMock"),
      ("bdd-steps", "Given I navigate to"),
      ("annotate", "browser://session/"),
    ] {
      let uri = format!("ferridriver://docs/{topic}");
      let result = server
        .read_resource_contents(ReadResourceRequestParams::new(uri.clone()))
        .await
        .unwrap();
      assert_eq!(result.contents.len(), 1);
      match &result.contents[0] {
        ResourceContents::TextResourceContents { text, mime_type, .. } => {
          assert_eq!(mime_type.as_deref(), Some("text/markdown"));
          assert!(text.contains(needle), "{uri} missing expected content `{needle}`");
        },
        other => panic!("expected text contents for {uri}, got {other:?}"),
      }
    }

    let _ = std::fs::remove_dir_all(dir);
  }

  #[tokio::test]
  async fn artifact_resource_redacts_text_and_enforces_size_cap() {
    let secrets = ferridriver::response::Secrets::new([("DB_PASS".to_owned(), "hunter2-secret-value".to_owned())]);
    let (server, dir) = test_server("artifact-sec", secrets);

    let _ = server
      .persist_artifact("report.txt", b"token=hunter2-secret-value", "text/plain")
      .await
      .expect("persist small artifact");

    let read = server
      .read_resource_contents(ReadResourceRequestParams::new("artifact://report.txt"))
      .await
      .unwrap();
    match &read.contents[0] {
      ResourceContents::TextResourceContents { text, .. } => {
        assert!(!text.contains("hunter2-secret-value"), "secret leaked: {text}");
        assert!(
          text.contains("<secret>DB_PASS</secret>"),
          "missing redaction marker: {text}"
        );
      },
      other => panic!("expected text contents, got {other:?}"),
    }

    let oversized_path = dir.join("artifacts").join("huge.bin");
    let oversized_len = usize::try_from(MAX_ARTIFACT_READ_BYTES).unwrap() + 1;
    std::fs::write(&oversized_path, vec![0u8; oversized_len]).unwrap();
    let err = server
      .read_resource_contents(ReadResourceRequestParams::new("artifact://huge.bin"))
      .await
      .expect_err("oversized artifact must be rejected");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);

    let _ = std::fs::remove_dir_all(dir);
  }

  #[test]
  fn prompt_validation_returns_invalid_params_for_unknown_and_missing_required_args() {
    let unknown =
      McpServer::prompt_messages(&GetPromptRequestParams::new("__unknown__")).expect_err("unknown prompt must fail");
    assert_eq!(unknown.code, ErrorCode::INVALID_PARAMS);

    let missing_url =
      McpServer::prompt_messages(&GetPromptRequestParams::new("test-form")).expect_err("test-form requires url");
    assert_eq!(missing_url.code, ErrorCode::INVALID_PARAMS);

    let mut empty_args = serde_json::Map::new();
    empty_args.insert("url".into(), serde_json::json!("   "));
    let blank_url =
      McpServer::prompt_messages(&GetPromptRequestParams::new("audit-accessibility").with_arguments(empty_args))
        .expect_err("audit-accessibility requires non-empty url");
    assert_eq!(blank_url.code, ErrorCode::INVALID_PARAMS);

    let mut partial_compare = serde_json::Map::new();
    partial_compare.insert("url".into(), serde_json::json!("https://example.com"));
    partial_compare.insert("session_a".into(), serde_json::json!("admin"));
    let missing_sb =
      McpServer::prompt_messages(&GetPromptRequestParams::new("compare-sessions").with_arguments(partial_compare))
        .expect_err("compare-sessions requires session_b");
    assert_eq!(missing_sb.code, ErrorCode::INVALID_PARAMS);

    // Optional arg on debug-page remains valid when omitted.
    let ok = McpServer::prompt_messages(&GetPromptRequestParams::new("debug-page")).unwrap();
    assert_eq!(ok.messages.len(), 1);
  }

  #[tokio::test]
  async fn resource_templates_and_completions_cover_docs_artifacts_and_sessions() {
    let (server, dir) = test_server("completions", ferridriver::response::Secrets::default());

    let templates = McpServer::resource_templates();
    let uris: Vec<&str> = templates.iter().map(|t| t.uri_template.as_str()).collect();
    assert_eq!(
      uris,
      vec![
        "browser://session/{session}/{kind}",
        "artifact://{path}",
        "ferridriver://docs/{topic}",
      ]
    );
    assert!(
      templates
        .iter()
        .all(|t| t.title.is_some() && t.description.is_some() && t.mime_type.is_some())
    );

    // Topic completion (prefix filtered).
    let topic_res = server
      .complete_argument(&CompleteRequestParams::new(
        Reference::for_resource("ferridriver://docs/{topic}"),
        ArgumentInfo::new("topic", "ferri"),
      ))
      .await;
    assert_eq!(topic_res.completion.values, vec!["ferrimock"]);
    assert_eq!(topic_res.completion.has_more, Some(false));

    // Artifact path completion with cap at 25 values.
    for i in 0..30 {
      let _ = server
        .persist_artifact(&format!("shot-{i:02}.png"), b"png", "image/png")
        .await;
    }
    let path_res = server
      .complete_argument(&CompleteRequestParams::new(
        Reference::for_resource("artifact://{path}"),
        ArgumentInfo::new("path", "shot-"),
      ))
      .await;
    assert_eq!(path_res.completion.values.len(), 25);
    assert_eq!(path_res.completion.total, Some(30));
    assert_eq!(path_res.completion.has_more, Some(true));

    // Session completion for resource template and compare-sessions prompt.
    let sess_res = server
      .complete_argument(&CompleteRequestParams::new(
        Reference::for_prompt("compare-sessions"),
        ArgumentInfo::new("session_a", ""),
      ))
      .await;
    assert_eq!(sess_res.completion.values, Vec::<String>::new());

    let _ = std::fs::remove_dir_all(dir);
  }
}
