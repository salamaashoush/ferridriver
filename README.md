# ferridriver

[![CI](https://github.com/salamaashoush/ferridriver/actions/workflows/ci.yml/badge.svg)](https://github.com/salamaashoush/ferridriver/actions/workflows/ci.yml)
[![Docs](https://github.com/salamaashoush/ferridriver/actions/workflows/docs.yml/badge.svg)](https://salamaashoush.github.io/ferridriver/)
[![crates.io](https://img.shields.io/crates/v/ferridriver.svg?logo=rust&color=c97b4a)](https://crates.io/crates/ferridriver)
[![docs.rs](https://img.shields.io/docsrs/ferridriver?logo=docs.rs&color=c97b4a)](https://docs.rs/ferridriver)
[![npm](https://img.shields.io/npm/v/@ferridriver/node.svg?logo=npm&color=c97b4a)](https://www.npmjs.com/package/@ferridriver/node)
[![MSRV](https://img.shields.io/badge/MSRV-1.97-c97b4a?logo=rust)](./rust-toolchain.toml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-c97b4a.svg)](./README.md#license)

Browser automation written in Rust with a Playwright-compatible API. Chromium,
Firefox, Playwright WebKit, Safari, Ladybird and Lightpanda, over CDP,
WebDriver BiDi, Classic WebDriver and Playwright's WebKit protocol, behind one
surface. Ships as:

- A Rust library — `ferridriver`
- A test runner — `ferridriver-test` with `#[ferritest]`, fixtures, hooks, expect matchers
- A BDD framework — `ferridriver-bdd` with native Gherkin and step bodies in Rust or JavaScript/TypeScript
- A core browser binding for Node.js / Bun — `@ferridriver/node` (NAPI-RS)
- A CLI binary — `ferridriver` (project scaffolding, MCP server, test runner, BDD runner, script runner, trace viewer, browser installer)

JavaScript / TypeScript BDD step files run **natively** through the single
Rust binary: they are bundled with rolldown, compiled to QuickJS bytecode
once at startup, and executed on the embedded `ferridriver-script` engine.
**No Node or Bun is involved in the run path.**

Status: pre-1.0. The API tracks Playwright closely but is not API-stable —
expect breaking changes between minor versions.

**Documentation:** <https://salamaashoush.github.io/ferridriver/>

## Performance

The same Playwright-authored specs, run unmodified by `ferridriver test` and
by `playwright test` on the same `chrome-headless-shell`, 4 workers,
`fullyParallel` on both sides, median of 5 interleaved runs (macOS, M5 Max,
Playwright 1.64.1):

- A browser-bound suite (96 hermetic DOM tests) finishes **1.6x** faster,
  peaking at ~1.1GB of memory across runner, workers and browsers against
  ~2.6GB.
- The runner's own overhead (96 tests with no fixtures, so no browser work)
  is **27x** lower: a worker is a thread with a QuickJS VM, not a Node process.
- Per-test browser work (context, page, first layout) is at parity, because
  the browser does it either way. Short suites gain the most.

Method, environment, raw samples and the claims these numbers do not
support: [BENCHMARKING.md](./BENCHMARKING.md). Reproduce with
`scripts/bench-vs-playwright.sh <spec-dir>`.

## Project layout

31 workspace crates plus two example crates.

| Crate                          | Purpose |
|--------------------------------|---------|
| `ferridriver`                  | Core: `Browser`, `BrowserContext`, `Page`, `Frame`, `Locator`, `ElementHandle`, network routing, selectors, backends |
| `ferridriver-error`            | Typed `FerriError` / `Result` error hierarchy shared across core and protocol crates |
| `ferridriver-process`          | Cross-platform browser process-group lifecycle and pipe helpers |
| `ferridriver-driver`           | Backend-agnostic primitives: `PageEventSink`, `FrameCache`, `UrlMatcher`, `OperationBudget`, `Disposable`, TOTP |
| `ferridriver-cdp-proto`        | Strongly typed Chrome DevTools Protocol commands and events |
| `ferridriver-bidi-proto`       | Strongly typed WebDriver BiDi commands and events |
| `ferridriver-juggler-proto`    | Strongly typed commands and events of Playwright's Firefox build |
| `ferridriver-webkit-proto`     | Strongly typed Playwright WebKit Inspector commands and events |
| `ferridriver-webdriver-proto`  | Strongly typed W3C Classic WebDriver HTTP commands and responses |
| `ferridriver-transport`        | Protocol wire transports: WebDriver BiDi WebSocket and WebKit NUL-delimited pipe |
| `ferridriver-adb`              | ADB wire protocol client and Android UI Automator driver |
| `ferridriver-audits`           | Audits of live pages: Lighthouse-style performance, SEO, best practices, security, and heap snapshots |
| `ferridriver-annotate`         | Visual annotation: people pin elements on a live page, agents get their source and answer |
| `ferridriver-install`          | Browser binary download, cache, and version management |
| `ferridriver-codegen`          | Interactive browser recorder, Rust / TypeScript / Gherkin emitters, and script code echo |
| `ferridriver-config`           | Unified config schema (`ferridriver.{toml,yaml,json}` — `[mcp]`, `[test]`, `[scripting]`, `[extensions]`) |
| `ferridriver-mcp`              | MCP server library (rmcp-based; stdio + HTTP transports; 13 tools) |
| `ferridriver-cli`              | CLI binary: `init`, `mcp`, `test`, `bdd`, `run`, `codegen`, `session`, `trace`, `install`, `upgrade` and more |
| `ferridriver-script`           | QuickJS engine — backs `run_script`, JS/TS BDD steps, and JS extensions |
| `ferridriver-session`          | Session registry, IPC server and CLI client binding live browsers to named sessions |
| `ferridriver-node`             | NAPI-RS binding shipping the browser API to Node.js / Bun |
| `ferridriver-test`             | Test runner core — parallel workers, fixtures, hooks, retries, reporters, snapshots, traces |
| `ferridriver-testjs`           | TypeScript test-file front-end for the test runner (QuickJS-native) |
| `ferridriver-test-macros`      | `#[ferritest]`, `#[ferritest_each]`, `#[fixture]`, `#[ferritest_suite]`, hook attribute macros |
| `ferridriver-expect`           | Auto-retrying assertion library — locator, page, value, polling matchers |
| `ferridriver-bdd`              | BDD framework — Gherkin parser, step / hook registry, scenario translator, executor |
| `ferridriver-bdd-macros`       | `#[given]`, `#[when]`, `#[then]`, `#[step]`, `#[before]`, `#[after]`, `#[param_type]` |
| `ferridriver-trace`            | Read, summarize and redact Playwright trace archives |
| `ferridriver-viewer`           | Embedded trace viewer, UI mode, recorder and HTML report |
| `ferridriver-perf`             | Chrome trace analysis — Core Web Vitals, the 19 DevTools insights, and the Lantern load simulator |
| `ferridriver-heap`             | V8 heap snapshot analysis: retained sizes, dominators, retaining paths |
| `ferridriver-types`            | TypeScript declarations, device registry, keyboard layout, and output language types |
| `ferridriver-fixtures`         | Local fixture web server for ferridriver's own test suites (not published) |
| `ferridriver-gate`             | Build and test gate orchestrator behind `just ready` (not published) |
| `examples/bdd-example`         | Reference Rust BDD suite (feature files + Rust step bodies) |
| `examples/rust-e2e`            | Reference Rust E2E suite on the ferridriver `TestRunner` |

Everything above the core is a thin translator. The same `Page::click`
implementation is reached by a Rust `#[ferritest]`, a Gherkin `When I click
"..."` step, a JavaScript line in a `run_script` MCP call, and a Node.js
`page.locator(...).click()` over NAPI.

## Install

### One-line install (Linux, macOS)

```bash
curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferridriver/main/install.sh | bash
```

Installs system dependencies (Linux), the `ferridriver` binary, and
Chromium for Testing.

### Manual install

```bash
# From crates.io
cargo install ferridriver-cli

# From GitHub releases (prebuilt binaries)
curl -fsSL https://github.com/salamaashoush/ferridriver/releases/latest/download/ferridriver-VERSION-TARGET.tar.gz | tar xz
```

### Browsers

```bash
ferridriver install chromium                          # default
ferridriver install --with-deps chromium              # Linux: also install system libraries
ferridriver install firefox chromium-headless-shell   # multiple at once
```

The WebKit backend uses Playwright's WebKit binary. `ferridriver install
webkit` downloads it into ferridriver's own cache. Alternatively, set
`FERRIDRIVER_WEBKIT` to a Playwright WebKit checkout containing
`pw_run.sh`, or install Playwright once (`npx playwright install webkit`)
and ferridriver picks up that cache.

### Staying current

```bash
ferridriver upgrade              # newest release on your channel
ferridriver upgrade --check      # report what is available, change nothing
ferridriver upgrade --canary     # follow the rolling build from main
ferridriver upgrade --stable     # move a canary build back onto releases
ferridriver upgrade --tag v0.4.0 # install one exact release
```

`upgrade` replaces the running binary in place, after verifying the
`.sha256` published beside the archive. Two channels:

| Channel | Published | Version |
|---|---|---|
| `stable` | a release per tag, `v0.5.0` | `0.5.0` |
| `canary` | one rolling prerelease, replaced on every push to `main` | `0.5.0-canary.<sha>` |

A build follows its own channel by default, so a canary never silently
moves itself onto stable. `--version` names the artifact:

```
$ ferridriver --version
ferridriver 0.5.0-canary.3945f9357 (3945f9357, canary, aarch64-apple-darwin)
```

Install a canary from scratch with `install.sh --canary`. Set
`GITHUB_TOKEN` (or `GH_TOKEN`) if the unauthenticated API rate limit
bites.

### Scaffold a project

```bash
ferridriver init                     # config + a first spec + the editor's type declarations
ferridriver init --bdd               # also a feature file and a step file
ferridriver init --config-format yaml
ferridriver doctor                   # check config, extensions, sidecars and browsers
```

### Shell completions

```bash
ferridriver completions zsh > ~/.zfunc/_ferridriver
ferridriver completions bash >> ~/.bashrc
ferridriver completions fish > ~/.config/fish/completions/ferridriver.fish
```

### Output conventions

Every command takes the same global flags: `--format json` (or `--json`)
for a machine-readable document — including failures, which are rendered
as JSON too — `--quiet` to drop progress narration, `--color
auto|always|never`, and `-v`/`-vv` for debug and protocol tracing. Colour
is dropped automatically when output is redirected, when `NO_COLOR` is
set, and when a coding agent rather than a person is reading it.

The config flags belong to the commands that read configuration, so they
follow the command rather than preceding it, and the commands that never
open a config file (`install`, `codegen`, `init`, `upgrade`,
`completions`) do not accept them at all:

```bash
ferridriver test --config ./ci.toml --no-inherit
ferridriver session --config ./ci.toml open dev   # or: session open dev --config …
```

### Node.js / Bun (core browser binding only)

```bash
npm install @ferridriver/node
# or
bun add @ferridriver/node
```

Platform binaries are pulled in via `optionalDependencies`
(`@ferridriver/node-{darwin-arm64,linux-x64-gnu,linux-arm64-gnu}`).

## Quick start (Rust)

```rust
use ferridriver::{Browser, browser_type::chromium};
use ferridriver::options::LaunchOptions;
use ferridriver::url_matcher::UrlMatcher;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let browser = chromium().launch(LaunchOptions::default()).await?;
    let page = browser.page().await?;

    page.goto("https://example.com").await?;
    page.locator("#email").fill("test@example.com").await?;
    page.locator("button[type=submit]").click().await?;
    page.wait_for_url(UrlMatcher::glob("**/dashboard")?).await?;

    let png = page.screenshot().await?;
    std::fs::write("home.png", png)?;

    browser.close().await?;
    Ok(())
}
```

`firefox()` and `webkit()` are factories with the same shape, each behind the
cargo feature of its name; `webdriver` adds Safari, stock Firefox and Ladybird,
and `all-browsers` everything. Chromium alone is the default. `chromium()`
defaults to the `CdpPipe` backend; use `BrowserType::chromium_with(&BrowserTypeOptions
{ transport: Some(ChromiumTransport::Ws), .. })` for `CdpRaw`.

## Quick start (Node.js / Bun)

```ts
import { Browser } from '@ferridriver/node';

const browser = await Browser.launch();
const page = await browser.newPageWithUrl('https://example.com');

await page.locator('#email').fill('test@example.com');
await page.locator('button[type=submit]').click();
await page.waitForUrl('/dashboard');

await browser.close();
```

## Tests

Three first-class authoring styles. All run on the same `TestRunner` —
same workers, same retries, same reporters.

### 1. Rust `#[ferritest]`

```rust
use ferridriver_test::prelude::*;

#[ferritest]
async fn loads_homepage(page: Arc<Page>) {
    page.goto("https://example.com").await?;
    expect(&page).to_have_title("Example Domain").await?;
}

#[ferritest(retries = 2, tag = "smoke", timeout = "30s")]
async fn login_flow(page: Arc<Page>) {
    page.goto("https://app.example.com/login").await?;
    page.locator("#email").fill("user@example.com").await?;
    page.locator("button[type=submit]").click().await?;
    expect(&page).to_have_url("/dashboard").await?;
}
```

Wire a binary entry point:

```rust
// tests/harness.rs
mod homepage;
mod login;
ferridriver_test::main!();
```

```toml
# Cargo.toml
[[test]]
name = "e2e"
path = "tests/harness.rs"
harness = false

[dev-dependencies]
ferridriver-test = "0.4"
```

```bash
cargo test --test e2e
cargo test --test e2e -- --headless --backend webkit -j 1
cargo test --test e2e -- -g smoke --retries 2
```

### 2. BDD with Rust step bodies

```rust
use ferridriver_bdd::prelude::*;

#[given("I navigate to {string}")]
async fn navigate(world: &mut BrowserWorld, url: String) {
    world.page().goto(&url).await.unwrap();
}

#[when("I click {string}")]
async fn click(world: &mut BrowserWorld, selector: String) {
    world.page().locator(&selector).click().await.unwrap();
}
```

```rust
// tests/bdd.rs
ferridriver_bdd::bdd_main!();
```

```bash
cargo test --test bdd
# or via the CLI:
ferridriver bdd tests/features/
```

`ferridriver-bdd` ships 145 built-in steps (assertions, interaction,
navigation, network, API, storage, keyboard, mouse, frame, dialog,
emulation, etc.) — write your own only for app-specific vocabulary.

### 3. BDD with JavaScript / TypeScript step bodies

```ts
// steps/login.ts
Given('I navigate to {string}', async function (url: string) {
  await this.page.goto(url);
});

When('I click {string}', async function (selector: string) {
  await this.page.locator(selector).click();
});

Then('the URL should contain {string}', async function (fragment: string) {
  if (!this.page.url().includes(fragment)) {
    throw new Error(`URL ${this.page.url()} does not contain ${fragment}`);
  }
});
```

```bash
ferridriver bdd --steps 'steps/**/*.{js,ts}' tests/features/
```

`Given` / `When` / `Then` / `defineStep` / `Before` / `After` /
`defineParameterType` / `setWorldConstructor` / `setDefaultTimeout` are
global; `this` is the `World` with `page` / `context` / `request` /
`browser` / `parameters` / `attach` / `log` / `skip`. No `package.json`,
no `node_modules`.

### Planning a run: listing, selection, streaming

`ferridriver test` and `ferridriver bdd` can hand a run to something that
plans it elsewhere (a CI matrix, a test grid) and fold the results back.

`--list --format json` prints one document, `{ "schema": 1, "tests":
[...], "errors": [...] }`, without starting a web server or launching a
browser. Each test is one record per project and `repeatEach` index:

```json
{
  "stableId": "faf9e4ed725dbebe0699-6fd9282311e49be5da68",
  "project": "chromium",
  "file": "tests/cart.spec.ts",
  "line": 7,
  "column": null,
  "titlePath": ["tests/cart.spec.ts", "checkout", "payment", "pays"],
  "tags": ["@smoke"],
  "annotations": [{ "type": "issue", "description": "https://example.com/issues/7" }],
  "retries": 2,
  "timeout": 30000,
  "groupKey": "[chromium] tests/cart.spec.ts > checkout",
  "repeatEachIndex": 0
}
```

Paths are relative to the config file's directory, so the same suite lists
the same ids on every machine and from any working directory. `groupKey`
names the serial group (`describe.serial`, `describe.configure({ mode:
'serial' })`, a `@serial` feature) that has to run whole on one worker, or
is `null`. `bdd --list` adds `stepIssues` (undefined and ambiguous steps)
to a scenario and an entry per step to `errors`, and exits 1 when a run
would fail on them; `bdd --dry-run` runs the scenarios that way, matching
every step without executing one.

Selection: `--test-id ID` (repeatable) and `--test-list FILE` (one id per
line, `#` comments) run exactly those tests, and an id that matches nothing
is an error; `tests/cart.spec.ts:12` runs the test declared on that line.
`--shard X/N` keeps serial groups whole, and `--shard-assignment FILE`
places tests explicitly with a JSON object of stable id to shard index:

```json
{ "faf9e4ed725dbebe0699-6fd9282311e49be5da68": 2, "faf9e4ed725dbebe0699-672e1fb5742dbe19438e": 1 }
```

`--reporter stream` writes every event as one line of the blob format,
flushed as it happens, to stdout, `stream=fd:3`, `stream=stderr` or
`stream=<path>`; attachments are written under the output directory and
referenced by path. The first line is a header (the second is abridged):

```json
{"kind":"header","schema":4,"shard_index":null,"shard_total":null}
{"kind":"test-finished","outcome":{"test_id":{"file":"tests/cart.spec.ts","root_path":"tests/cart.spec.ts","name":"pays","line":7},"status":"passed","attempt":1}}
```

`merge-reports` takes blob zips and stream `.jsonl` files alike. A shard's
blob is `report-<N>.zip` with the shard in its header, and attempts of one
test from different inputs fold into one test, so a test that failed on
one machine and passed when re-run on another is reported flaky.

Exit status: `0` passed, `1` tests failed, `2` usage or configuration
error, `3` interrupted by SIGINT or SIGTERM (tests in flight finish and
report first), `4` infrastructure failure (a browser that did not launch,
a worker that crashed, a web server that did not start).

### Interactive UI mode, watch TUI & HTML report

Ferridriver bundles three unified, offline-ready test inspection interfaces
straight inside the CLI binary — sharing Dark / Light themes, `Speedboard`,
parallel worker `Timeline`, visual snapshot comparisons (`Side by side`,
`Slider`, `Diff`, `Onion skin`), a **1:1 pixel zoom & pan lightbox** (with
nearest-neighbor pixelation, 1px pixel grid, and live `(x, y)` + `#hex`
pixel loupe), and one-click **Copy AI Prompt**:

```bash
ferridriver test --ui              # Localhost Web UI workbench (Inspector, Speedboard, Timeline, Traces)
ferridriver rust-test --ui         # Same Web UI workbench streaming live from cargo test
ferridriver test --watch           # Split-pane Ratatui Watch TUI workbench
ferridriver test --reporter html   # Self-contained report.html with 1:1 zoom, Speedboard & Timeline
```

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./site/docs/public/screenshots/webui-dark.png" />
  <source media="(prefers-color-scheme: light)" srcset="./site/docs/public/screenshots/webui-light.png" />
  <img alt="Ferridriver Web UI Mode — Inspector, Errors, Diff, and ARIA Snapshot" src="./site/docs/public/screenshots/webui-dark.png" />
</picture>

<picture>
  <img alt="1:1 Pixel Zoom Lightbox at 400% with 1px Pixel Grid and Live Pixel Loupe" src="./site/docs/public/screenshots/lightbox-pixel-grid.png" />
</picture>

<picture>
  <img alt="Ferridriver Watch TUI — Split-Pane Terminal Workbench" src="./site/docs/public/screenshots/watch-tui.png" />
</picture>

See [UI mode & watch TUI](https://salamaashoush.github.io/ferridriver/test-runner/ui-mode)
and [Reporters](https://salamaashoush.github.io/ferridriver/test-runner/reporters#html)
for keyboard shortcuts, Speedboard, Timeline, and configuration options.

## MCP server

Scripting-focused MCP server for AI agent browser automation. Works with
Claude Code, Claude Desktop, Cursor, or any MCP client.

```bash
# stdio transport (Claude Code, Cursor)
ferridriver mcp

# HTTP transport (remote clients); a token is required off loopback
ferridriver mcp --transport http --port 8080
FERRIDRIVER_MCP_TOKEN=… ferridriver mcp --transport http --host 0.0.0.0

# Backend choice + headless
ferridriver mcp --backend webkit --headless

# Attach to an already-running Chrome
ferridriver mcp --auto-connect chrome
ferridriver mcp --connect ws://localhost:9222/devtools/browser/...
```

**13 tools.** `connect`, `navigate`, `page` (session bootstrap) · `snapshot`,
`screenshot`, `evaluate`, `search_page`, `diagnostics` (observation) ·
`run_script` (action) · `run_bdd` (Gherkin) · `webmcp_tools`, `webmcp_call`
(the page's own WebMCP tools) · `ferridriver_extensions` (introspection).

`run_script` runs sandboxed JavaScript against the live session with full
`Page` / `Locator` / `BrowserContext` / `APIRequestContext` bindings. One script
can navigate, fill forms, click, assert, and make HTTP calls in a single
LLM turn:

```js
await page.goto(args[0]);
await page.getByLabel('Email').fill(args[1]);
await page.getByLabel('Password').fill(args[2]);
await page.getByRole('button', { name: 'Sign in' }).click();
await page.waitForSelector('[data-testid="dashboard"]');
return { title: await page.title(), cookies: await context.cookies() };
```

Globals in a script: `page`, `context`, `request`, `browser`, `args`
(bound, not interpolated — prompt-injection safe), `vars` (session-level
key/value store), `console`, `fs` (scoped to `script_root`), `artifacts`
(dedicated output dir), plus standard `fetch` / `Headers` / `Request` /
`Response` / `AbortController`. Error responses include stack, line,
column, and a source snippet so the model can self-correct.

See [site/docs/mcp/tools.md](./site/docs/mcp/tools.md) and
[docs/extensions.md](./docs/extensions.md) for the full surface and the
plugin/extension contract.

## Named sessions

The same scripting surface from a terminal, against a browser that stays
open between commands. `session open` publishes a browser under an id; every
`run --session` then sees the pages, cookies, storage and `globalThis` the
last one left behind.

```bash
ferridriver session open work https://example.com
ferridriver run --session work --eval "return page.url()"
ferridriver run --session work login.ts -- alice@example.com
ferridriver session list
ferridriver session close work
```

Everything done to a session is one command — run this script — so there is
no verb table to drift behind the scripting API; the only other verbs stream
frames, relay input and record (below). TypeScript and relative
imports work exactly as they do locally: the client bundles (its working
directory is the one imports resolve against) and the host compiles and
runs, so bytecode never crosses between differently-built binaries. Console
output, browser actions (`--trace`) and generated source (`--code`) all
stream back as the script produces them.

Codegen by doing: every action a script performs can be rendered as
TypeScript, Rust `#[ferritest]`, or Gherkin, and `--code-out` writes a file
that runs unchanged both standalone and against the session.

```bash
ferridriver run -s work --code-out login.ts --eval "await page.goto('/login'); await page.locator('#email').fill('a@b.c')"
ferridriver run login.ts
```

`--as-test` wraps the same lines as an `@ferridriver/test` spec instead:

```bash
ferridriver run -s work --as-test --code-out login.spec.ts --eval "await page.goto('/login')"
ferridriver test login.spec.ts
```

### Recording, and driving a session from elsewhere

`codegen` records what a person does into a script or a spec, in a headed
browser of its own or on a live session's page:

```bash
ferridriver codegen https://example.com --target test -o login.spec.ts
ferridriver codegen --attach work --target test -o login.spec.ts
```

While attached, type `visible`, `text` or `value` and click an element to
record an assertion about it; `url` and `title` assert the page; `stop` ends
the recording.

A session also lets a client on another machine watch and drive a headless
browser, as a web app embedding a remote browser does: a `screencast` verb
streams JPEG frames, an `input` verb dispatches mouse, wheel and keyboard
events straight to the browser's input protocol, and `recorder.start` /
`recorder.mode` / `recorder.assert` / `recorder.stop` record the user's
actions as they happen and end with the spec. Listening beyond loopback
requires a token, carried in the endpoint string:

```bash
FERRIDRIVER_SESSION_TOKEN=… ferridriver session open rec --headless --host 0.0.0.0 --port 9300
```

From Rust, `Recorder::attach(&page, sink)` records any page, headless and
remote ones included.

See [site/docs/scripting/named-sessions.md](./site/docs/scripting/named-sessions.md)
for the wire format.

## Browsers

| Browser           | Backends (default first)              | Platforms             | Install                          |
|-------------------|---------------------------------------|-----------------------|----------------------------------|
| Chromium / Chrome | `cdp-pipe`, `cdp-raw`, `bidi`, `webdriver` | Linux, macOS, Windows | `ferridriver install chromium`   |
| Firefox (Playwright's build) | `juggler`                  | Linux, macOS, Windows | `ferridriver install firefox`    |
| Firefox (Mozilla's) | `bidi`, `webdriver`                 | Linux, macOS, Windows | `ferridriver install moz-firefox` |
| Playwright WebKit | `webkit`                              | Linux, macOS, Windows | `ferridriver install webkit`     |
| Safari            | `webdriver`, `bidi`                   | macOS                 | ships with macOS (`safaridriver`) |
| Ladybird          | `bidi`, `webdriver`                   | Linux, macOS          | `ferridriver install ladybird`   |
| Lightpanda        | `cdp-raw`                             | Linux, macOS          | `ferridriver install lightpanda` |

Ladybird and Lightpanda are young engines: they run the same API through
the same backends, and what they have not implemented yet answers with a
typed `Unsupported` error rather than a workaround. Ladybird has one
browsing context per session, so `browser.newContext()` is unavailable
there and each test reuses the default context.

## Backends

| Backend     | Protocol                                       | Browsers                              |
|-------------|------------------------------------------------|---------------------------------------|
| `cdp-pipe`  | CDP over pipes (fd 3/4)                        | Chromium                              |
| `cdp-raw`   | CDP over WebSocket (can attach via `connect`)  | Chromium, Lightpanda                  |
| `webkit`    | Playwright's WebKit Inspector protocol over `pw_run.sh` | Playwright WebKit            |
| `juggler`   | Juggler over pipes (fd 3/4)                    | Playwright's Firefox                  |
| `bidi`      | WebDriver BiDi over WebSocket                  | Firefox, Chromium, Safari, Ladybird   |
| `webdriver` | Classic WebDriver over HTTP                    | Chromium, Firefox, Safari, Ladybird   |

`firefox` is Playwright's build over `juggler`; the channel `moz-firefox` is
Mozilla's over `bidi`, the split Playwright makes. ferridriver also launches
Safari and Ladybird over `bidi`, and Safari and
Ladybird over `webdriver`. Every other pairing connects to a WebDriver server
you run (`chromedriver`, `geckodriver`, a Selenium grid, Appium).

Backends dispatch through a Rust `enum`, not a trait object — monomorphic
calls, no vtable lookup.

WebKit speaks Playwright's WebKit Inspector protocol over a NUL-byte-
delimited JSON pipe to a `pw_run.sh` child process. Same code on every
platform (macOS, Linux, Windows). The binary is shipped by Playwright;
ferridriver locates it via `FERRIDRIVER_WEBKIT`, then the Playwright
cache, then the ferridriver cache. Run `ferridriver install webkit`
(or `npx playwright install webkit`, or set `FERRIDRIVER_WEBKIT`) to
provide it.

## Build and test

The repository uses `just` (`justfile`) and cargo aliases (`.cargo/config.toml`).

| Command | Purpose |
|---------|---------|
| `just check` (alias `just c`) | `cargo check --all-targets` |
| `just test`  (alias `just t`) | Build the binary, run every Rust crate's tests (all 4 backends), then the BDD feature suite |
| `just test-fast` (alias `just tf`) | Same as `test` but with maximum parallelism (one backend per shell) |
| `just test-backend cdp_pipe` | Run a single backend's integration tests (`cdp_pipe`, `cdp_raw`, `webkit`, `bidi`) |
| `just bdd <args>`            | Run BDD features against `tests/features/` |
| `just lint`                  | `cargo clippy --workspace --all-targets -- -D warnings` |
| `just fmt`                   | `cargo fmt --all -- --check` |
| `just fix` (alias `just f`)  | Format then auto-fix lints |
| `just ready` (alias `just r`) | Full CI gate: fmt + lint + test |
| `just build`                 | Release build (full LTO, strip) |
| `just build-fast`            | Release-fast profile (thin LTO, parallel codegen) |
| `just run <args>`            | Run the binary directly |
| `just run-http [port]`       | MCP server on HTTP transport |
| `just release X.Y.Z`         | Bump version, commit, tag, push (triggers release CI) |

The Node binding lives outside the workspace default-members. To build and
test it locally:

```bash
cd crates/ferridriver-node
bun install
bun run build:debug
bun test
```

## Requirements

- Stable Rust (edition 2024). The toolchain is pinned in
  `rust-toolchain.toml`; `rust-version` (MSRV) is 1.97.
- Chrome or Chromium (`ferridriver install chromium`, or set
  `CHROMIUM_PATH` to use an existing install).
- Playwright's Firefox for the `juggler` backend (`ferridriver install
  firefox`, or set `FERRIDRIVER_FIREFOX`), and Mozilla's for the `bidi`
  backend (`ferridriver install moz-firefox`, or set `FIREFOX_PATH`).
- Playwright WebKit binary for the `webkit` backend (`ferridriver install
  webkit`, or set `FERRIDRIVER_WEBKIT`).
- Without an explicit path, a launch takes the newest build (of Playwright's
  Firefox, the one build it speaks to) in ferridriver's own cache (`FERRIDRIVER_BROWSERS_PATH`), then the newest in Playwright's
  (`PLAYWRIGHT_BROWSERS_PATH`), then a browser installed on the system.
- ffmpeg for video recording (optional): `ferridriver install ffmpeg`, or an `ffmpeg` on `PATH`.
- Node.js 16+ or Bun 1.0+ only if you build or consume `@ferridriver/node`.

## Documentation

- Full site: <https://salamaashoush.github.io/ferridriver/>
- Per-crate rustdoc: <https://docs.rs/ferridriver>
- Architecture and internals: [`AGENTS.md`](./AGENTS.md), [`docs/`](./docs/)

## License

Licensed under either of [Apache License, Version 2.0](./LICENSE-APACHE) or
[MIT license](./LICENSE-MIT) at your option.
