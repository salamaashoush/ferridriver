---
title: Named Sessions
description: Keep a browser alive across CLI runs with ferridriver session open and run --session, live tracing, codegen, test debugging, secret redaction, and remote screencasting.
---

# Named Sessions (`run --session`)

A **named session** is a browser that outlives the command that opened it. You launch it once, then run script after script against it from your terminal — every run shares the same pages, cookies, storage, and `globalThis` left behind by earlier runs.

Named sessions are the CLI counterpart to the MCP server: the same QuickJS engine, the same globals, and the same permission model, without requiring an MCP client.

```bash title="terminal"
# Open a browser and publish it under an id
ferridriver session open work https://example.com

# Run scripts against it — the page is already live
ferridriver run --session work --eval "return page.url()"
ferridriver run --session work --eval "await page.click('text=Sign in'); return page.url()"
ferridriver run --session work login.ts -- alice@example.com

# Inspect live sessions, then close when done
ferridriver session list
ferridriver session close work
```

A session stays open until you close it. Supervisors that launch sessions programmatically can bind the session's lifetime to their own pipe with `ferridriver session open --exit-with-stdin`: when standard input closes (including if the supervisor is killed), the host closes the browser and exits cleanly.

## Why scripts instead of subcommands?

Everything you do to a named session goes through one command: `ferridriver run --session <id>`. Rather than duplicating `click`, `fill`, and `snapshot` CLI verbs that drift behind the API, you get the full scripting surface — loops, conditionals, `try`/`catch`, `expect` assertions, `request` HTTP calls, and extension `tools.*`. Even `session attach` is just a script returning `page.snapshotForAI()`.

The few dedicated protocol verbs exist only for streaming work that scripts cannot express well: live screencast frames, individual relayed mouse/keyboard events, and interactive action recording (see [Watching, driving, and recording remotely](#watching-driving-and-recording-remotely)).

## What runs where

| Responsibility | Client (`ferridriver run`) | Host (`ferridriver session open`) |
|----------------|----------------------------|-----------------------------------|
| Module-graph compilation (Oxc / `ferrijs-bundle`, TypeScript) | Yes | — |
| Bytecode compilation | — | Yes |
| Browser, pages, and cookies | — | Yes |
| `scriptRoot` / `artifactsRoot` & `fs` execution | — | Yes |
| Extensions (`tools.*`) | — | Yes |
| Console output rendering | Yes | — |

The split is intentional. The **client bundles** so relative imports and `node_modules` resolve against the directory where you invoked `ferridriver run`. The **host compiles** so QuickJS loads bytecode built by its own binary — only bundled source crosses the wire. On the host, `fs` is standard `node:fs` (not path-jailed to `scriptRoot`, and governed by `[scripting.permissions]`), while `scriptRoot` anchors `path` lookups and relative imports and `artifactsRoot` anchors `artifacts.*`.

```ts title="login.ts"
import { credentials } from "./fixtures/users";

await page.fill("#email", credentials.email);
await page.fill("#password", credentials.password);
await page.click("button[type=submit]");
export default await page.title();
```

```bash title="terminal"
ferridriver run --session work login.ts
```

## Streaming console & live action traces

### Console streams

`console.log` inside a session run streams to your terminal while the script is executing, matching Node's stream split (`log`/`info`/`debug` to stdout, `warn`/`error`/`trace` to stderr). With `--json`, the client still emits a single JSON document with all streamed lines folded into `console`:

```bash title="terminal"
ferridriver run --session work --json --eval "console.log('hi'); return 1"
```

```jsonc title="json-output.jsonc"
{
  "status": "ok",
  "value": 1,
  "duration_ms": 4,
  "console": [{ "level": "log", "message": "hi", "ts_ms": 1 }]
}
```

### Action tracing (`--trace`)

Pass `--trace` to stream every browser action as it happens (start, call log, and duration):

```bash title="terminal"
ferridriver run -s work --trace --eval "await page.locator('button').click()"
```

```text title="trace-output"
› locator.click button
  · waiting for locator('button')
✓ locator.click 39ms
```

The observer is scoped to your session key, so tracing one context never leaks actions from another context, and runs without `--trace` pay zero overhead.

## Turning a session into a test (`--code`)

Pass `--code` to render every browser action your script executed as clean source code:

```bash title="terminal"
ferridriver run -s work --code --eval "await page.goto('/login'); await page.locator('#email').fill('a@b.c')"
```

```ts title="generated.ts"
await page.goto('/login');
await page.locator('#email').fill('a@b.c');
```

Use `--code rust` for `#[ferritest]` statements or `--code gherkin` for `.feature` steps:

```text title="code-formats"
page.locator("#email").fill("a@b.c").await?;
When I fill "#email" with "a@b.c"
```

Write a runnable file directly with `--code-out <file>`:

```bash title="terminal"
ferridriver run -s work --code-out login.ts --eval "..."
ferridriver run login.ts             # launches its own browser
ferridriver run -s work login.ts     # reuses the session's live page
```

Add `--as-test` to wrap the emitted TypeScript as an `@ferridriver/test` spec ready for `ferridriver test`:

```bash title="terminal"
ferridriver run -s work --as-test --code-out login.spec.ts --eval "..."
ferridriver test login.spec.ts
```

## Structured reports (`--report`)

Pass `--report` to print titled sections summarizing the return value, emitted code (when `--code` is set), and live page state left behind after the run:

```bash title="terminal"
ferridriver run -s work --report --code --eval "await page.goto('https://example.com/login')"
```

````markdown title="report-output"
### Result
done

### Ran ferridriver code
```ts
await page.goto('https://example.com/login');
```

### Page
- Page URL: https://example.com/login
- Page Title: Sign in
- Console: 1 errors, 0 warnings
````

Empty sections are omitted automatically. With `--json`, the report fields fold into the single JSON document under `report`. Local `ferridriver run` invocations (without `--session`) include everything except `### Page`, since the script owns and tears down its own browser.

## Debugging tests live (`--debug`)

Normally, a failing test tears down its browser context in `afterEach`, leaving only a screenshot and stack trace. `ferridriver test --debug` pauses execution while the browser is still live and publishes it as a named session so you can inspect the exact fixtures, cookies, and intercepted routes.

```bash title="terminal"
ferridriver test --debug
```

```text title="debug-banner"
─── starting: tests/login.spec.ts > rejects a stale token ───
  at tests/login.spec.ts:42

  Attach with:
    ferridriver run --session tw-tests-login-spec-ts-re --context context-0 --eval "return await page.snapshotForAI()"

  Drive it from a script:
    await testDebug.stepOver()               run one call, stop again
    await testDebug.pauseAt('spec.ts:42')    run up to a line
    await testDebug.resume()                 let the test finish

  stopped before page.goto at tests/login.spec.ts:43
```

Always pass `--context` (as printed in the banner) so your script attaches to the test's live context rather than a blank one:

```bash title="terminal"
ferridriver run -s tw-... --context context-0 --eval "return await page.locator('#error').count()"
ferridriver run -s tw-... --context context-0 --code --eval "await page.locator('#retry').click()"
```

Inside a debug session, the `testDebug` global controls stepping (feature-detect it with `typeof testDebug !== "undefined"`). All six `testDebug` methods (`info`, `stepOver`, `pauseAt`, `resume`, `paused`, `resumed`) are synchronous:

| Call | Behavior |
|------|----------|
| `testDebug.info()` | Returns `{ test, location, error, paused, resumed, action }` (`location` is source-mapped to your `.ts` or `.rs` line) |
| `testDebug.stepOver()` | Execute the paused API call and stop before the next one |
| `testDebug.pauseAt('spec.ts:42')` | Continue until reaching a call at that file suffix and line (omit `:line` to stop on every call in the file) |
| `testDebug.resume()` | Let the test run to completion |
| `testDebug.paused()` | Return whether the test is currently paused |
| `testDebug.resumed()` | Return whether the test has been resumed to run to completion |

:::tip Jump straight to a failure
Use `--debug=fail` when you already know which test breaks. Instead of pausing before every call, the runner executes normally and stops between the failing assertion and teardown with `info().error` populated and the page still live.
:::

### Debugging BDD and Rust tests

The same `--debug` and `--debug=fail` flags work across JS/TS tests, BDD scenarios, and Rust `#[ferritest]` suites:

```bash title="terminal"
ferridriver bdd --debug                         # stops inside the step body
ferridriver rust-test --debug                   # stops inside #[ferritest] (sets FERRITEST_DEBUG=start)
ferridriver rust-test --debug=fail              # stops on first failure before teardown
cargo test --test e2e -- --debug --headless     # also supported directly via cargo test
```

Rust test debugging works out of the box with the default `ferridriver-test` crate — no extra Cargo feature flag is required. Source locations follow the language you wrote (`.ts` for specs and BDD steps, `.rs` for `#[ferritest]`).

`--debug` forces a single worker and stops after the first failure so terminal output and browser state stay predictable. The test timeout pauses while you are stopped at a breakpoint and resumes between steps, so inspecting a page never causes a spurious timeout.

## Secrets redaction

Declare secret values in `ferridriver.toml` so they never appear verbatim in returned values, console logs, page URLs, error messages, or failure code frames:

```toml title="ferridriver.toml"
[secrets]
file = ".env.secrets"    # NAME=value per line, relative to this config
env = ["APP_PASSWORD"]   # or read from the environment by name
```

Every matching value is replaced on the host before crossing the wire with `<secret>NAME</secret>`. Emitted `--code` goes a step further and writes environment variable lookups so generated files are safe to commit:

```bash title="terminal"
ferridriver run -s work --code --eval "await page.locator('#pw').fill(args[0])" -- "$APP_PASSWORD"
```

```ts title="generated-secret.ts"
await page.locator('#pw').fill(process.env['APP_PASSWORD']);
```

`--code rust` emits `std::env::var("APP_PASSWORD")`, and `--code gherkin` emits `<APP_PASSWORD>`. Note that `ferridriver session open` forwards your `--config` and `--no-inherit` flags to the spawned host so config resolution stays consistent.

:::warning Redaction is a convenience, not a security boundary
Only exact declared values are matched. A secret that a page reshapes (re-encodes, splits, or embeds inside a JWT) passes through untouched. Treat redaction as accidental-leak protection, not isolation against untrusted scripts.
:::

## Bounded artifacts directory

Long-lived sessions can accumulate screenshots, PDFs, and traces. Configure a byte ceiling in `ferridriver.toml`:

```toml title="ferridriver.toml"
artifactsRoot = ".ferridriver/artifacts"
artifactsMaxBytes = 536870912  # 512 MiB
```

After any run that writes an artifact, Ferridriver deletes the least-recently-modified files until usage drops below the ceiling — never deleting files created by the run that just finished. Leave `artifactsMaxBytes` unset for no limit.

## State, contexts, and extensions

- **State between runs:** Everything in [State and Sessions](/scripting/state-and-sessions) applies — `globalThis` persists across runs in the session, `vars` survives VM resets, and browser handles re-resolve per run.
- **Isolated contexts:** Pass `--context <name>` to give each persona its own cookies, storage, VM, and `vars`:
  ```bash title="terminal"
  ferridriver run -s work --context admin --eval "return context.cookies()"
  ferridriver run -s work --context guest --eval "return context.cookies()"
  ```
- **Host-owned extensions:** Load extensions once when opening the session so every subsequent run shares `tools.*`:
  ```bash title="terminal"
  ferridriver session open work --extension ./gateway.ts
  ferridriver run -s work --eval "return await tools.gateway.token()"
  ```
  Passing `--extension` to `run --session` is rejected because the client process does not load host extensions.
- **Binding from a script:** Call `await browser.bind("id")` inside a standalone script to publish a browser you launched directly:
  ```ts title="bind-session.ts"
  const browser = await chromium().launch();
  await browser.bind("scripted");
  ```
  Then attach from another terminal with `ferridriver run --session scripted --eval "return await page.snapshotForAI()"`.

## Watching, driving, and recording remotely

A web application can place a headless session's browser in front of a remote user — streaming its screen, relaying mouse and keyboard input, and recording user actions as a test. Open three separate connections (one per stream, since each connection answers commands sequentially and streams hold their connection open).

Start the host on TCP:

```bash title="terminal"
FERRIDRIVER_SESSION_TOKEN="..." ferridriver session open rec https://example.com \
  --headless --host 0.0.0.0 --port 9300
```

The session protocol uses NUL-delimited JSON frames (`\0`). Clients send `{"id": 1, "verb": "...", "args": {...}}` (with an optional `"context"` field); the server replies with zero or more `{"type": "event", "id": 1, "event": "...", ...}` frames followed by one `{"type": "response", "id": 1, "ok": true, "text": "..."}`.

### 1. Authenticate

When the endpoint requires a token, send `session.auth` as the very first command on every connection (`SessionClient::connect` does this automatically):

```json title="auth.json"
{"id": 0, "verb": "session.auth", "args": {"token": "..."}}
```

Any other first command is rejected and closes the connection.

### 2. Watch (`screencast`, `screencast.ack`, `screencast.resize` & `page.select`)

Start a screencast stream to receive `pages` tab-list events and base64 `frame` events for the selected page. Set `adaptive: true` for congestion-based JPEG quality hysteresis (`72` normal / `52` low with 4-frame drop streak, 12-frame recovery streak, and 2 s cooldown) and `settle_png: true` to emit a lossless PNG settle frame 220 ms after motion stops (dropped if larger than 2 MiB):

```json title="screencast-request.json"
{"id": 1, "verb": "screencast", "args": {"quality": 72, "max_width": 1280, "max_height": 720, "adaptive": true, "settle_png": true}}
```

```json title="screencast-events.json"
{"type": "event", "id": 1, "event": "pages", "pages": [{"page": "8E1A...", "url": "https://example.com/", "title": "Shop", "selected": true}]}
{"type": "event", "id": 1, "event": "frame", "data": "<base64 JPEG>", "timestamp_ms": 1730000000500, "viewport_width": 1280, "viewport_height": 720, "seq": 1, "quality_tier": "normal"}
{"type": "event", "id": 1, "event": "frame", "data": "<base64 PNG>", "timestamp_ms": 1730000000720, "viewport_width": 1280, "viewport_height": 720, "seq": 2, "format": "png", "settle": true}
```

Acknowledge flushed frames with `screencast.ack` so the pacer tracks in-flight depth, and update dimensions or pause capture (`0x0` stops encoding while keeping the stream and `pages` events subscribed; active resizes are debounced by 120 ms) with `screencast.resize`:

```json title="screencast-control.json"
{"id": 2, "verb": "screencast.ack", "args": {"seq": 1}}
{"id": 3, "verb": "screencast.resize", "args": {"max_width": 1920, "max_height": 1080, "quality": 72}}
{"id": 4, "verb": "screencast.resize", "args": {"max_width": 0, "max_height": 0}}
```

Images may be scaled down; `viewport_width` x `viewport_height` reports the CSS-pixel coordinate space for input events. Switch the selected tab with `page.select`:

```json title="page-select.json"
{"id": 9, "verb": "page.select", "args": {"page": "9F2B..."}}
```

Popups and `target="_blank"` tabs appear in `pages` without stealing selection; when the selected page closes, the first remaining page becomes selected.

### 3. Drive (`input`)

Dispatch low-latency mouse and keyboard events directly through the browser's input protocol (CDP `Input.*` on Chromium) with no script compilation per event:

```json title="input-events.json"
{"id": 2, "verb": "input", "args": {"type": "mouse_move", "x": 120, "y": 35}}
{"id": 3, "verb": "input", "args": {"type": "mouse_down", "x": 120, "y": 35, "button": "left", "click_count": 1}}
{"id": 4, "verb": "input", "args": {"type": "mouse_up", "x": 120, "y": 35, "button": "left", "click_count": 1}}
{"id": 5, "verb": "input", "args": {"type": "mouse_wheel", "x": 120, "y": 35, "delta_x": 0, "delta_y": 120}}
{"id": 6, "verb": "input", "args": {"type": "key_down", "key": "Enter"}}
{"id": 7, "verb": "input", "args": {"type": "key_up", "key": "Enter"}}
{"id": 8, "verb": "input", "args": {"type": "insert_text", "text": "hello"}}
```

Use `click_count: 1` then `2` for double-clicks, and optionally pass `"page": "<target-id>"` to target a non-selected page.

### 4. Record (`recorder.*`)

`recorder.start` captures actions reaching the page (whether from a headed window or relayed `input`) and streams each recorded action with its generated statement until `recorder.stop`:

```json title="recorder-start.json"
{"id": 1, "verb": "recorder.start", "args": {"language": "ts", "target": "test", "title": "signs in", "url": "https://example.com/login"}}
```

```json title="recorder-events.json"
{"type": "event", "id": 1, "event": "recorded", "action": {"type": "click", "selector": "internal:role=button[name=\"Sign in\"i]", "locator": "getByRole('button', { name: 'Sign in' })"}, "code": "await page.getByRole('button', { name: 'Sign in' }).click();"}
{"type": "event", "id": 1, "event": "recorder_mode", "mode": "recording"}
```

Recorded actions cover `navigate`, `click`, `dblclick`, `fill`, `press`, `select`, `check`, `uncheck`, `upload`, and assertions (`assertVisible`, `assertText`, `assertValue`, `assertChecked`, `assertUrl`, `assertTitle`). Events with `"replaces_previous": true` supersede the preceding action (for example, a click promoted to a double-click). Locators prefer role, label, and test ID over CSS.

Switch into assertion-picking mode (`recording`, `none`, `assertingVisibility`, `assertingText`, `assertingValue`) or assert page properties directly:

```json title="recorder-assertions.json"
{"id": 9, "verb": "recorder.mode", "args": {"mode": "assertingText"}}
{"id": 10, "verb": "recorder.assert", "args": {"kind": "url"}}
{"id": 11, "verb": "recorder.assert", "args": {"kind": "title"}}
```

`recorder.stop` resolves with `{"source": "<generated spec>", "actions": [...]}`. With `"target": "test"` (the TypeScript default), `source` is a complete `@ferridriver/test` file:

```ts title="login.spec.ts"
import { test, expect } from '@ferridriver/test';

test('signs in', async ({ page }) => {
  await page.goto('https://example.com/login');
  await page.getByRole('textbox', { name: 'Email' }).fill('user@example.com');
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page).toHaveURL('https://example.com/home');
});
```

From the terminal, drive the same recorder with `ferridriver codegen --attach rec --target test -o login.spec.ts` (type `visible`, `text`, or `value` + Enter, click an element to record an assertion, and type `stop` or press Ctrl+C when finished).

In Rust, embed the same primitives directly with `ferridriver_codegen::recorder::Recorder::attach(&page, sink)` and `Page::screencast_frames`.

### 5. Emulate (`emulation.set`)

Apply mid-session emulation overrides across all open pages in the context (or a single `"page"` target id) and persist context-wide overrides for newly opened tabs. Supported fields include `device`, `viewport`, `screen`, `deviceScaleFactor`, `isMobile`, `hasTouch`, `userAgent`, `colorScheme`, `reducedMotion`, `locale`, `timezone`, `geolocation`, `clearGeolocation`, and `extraHttpHeaders`. Any override unsupported by the active engine is reported in `unsupported` rather than failing the session, as `isMobile` is here on stock Firefox. On WebKit a new `locale` shows from the next site a page goes to:

```json title="emulation-set.json"
{"id": 12, "verb": "emulation.set", "args": {"device": "iPhone 15", "colorScheme": "dark", "reducedMotion": "reduce", "timezone": "Europe/Berlin"}}
```

```json title="emulation-result.json"
{"applied": ["device", "viewport", "screen", "deviceScaleFactor", "hasTouch", "userAgent", "colorScheme", "reducedMotion", "timezone"], "unsupported": ["isMobile"]}
```

### 6. Native `<select>` Picker & Browser Chrome (`picker.*` & `chrome`)

Because headless browsers draw native `<select>` popups outside the page compositor, remote viewers can inspect and choose options directly across nested iframes (up to 8 levels deep) with `picker.hit_test` and `picker.select`:

```json title="picker.json"
{"id": 13, "verb": "picker.hit_test", "args": {"x": 210, "y": 140}}
{"id": 14, "verb": "picker.select", "args": {"x": 210, "y": 140, "index": 2}}
```

`picker.hit_test` responds with `{"x": ..., "y": ..., "width": ..., "height": ..., "options": [{"label": "...", "selected": true, "disabled": false}]}` or `null` when `(x, y)` does not hit an enabled single-select `<select>`. `picker.select` updates `selectedIndex` and dispatches DOM `input` and `change` events, responding with `{"selected": true}`.

Drive browser chrome navigation and tabs with `chrome` (`navigate`, `back`, `forward`, `reload`, `new_tab`, `close_tab`). `close_tab` refuses to close the last remaining open tab so the live session stays intact:

```json title="chrome.json"
{"id": 15, "verb": "chrome", "args": {"action": "navigate", "url": "https://example.com"}}
{"id": 16, "verb": "chrome", "args": {"action": "new_tab", "url": "https://example.com/docs"}}
{"id": 17, "verb": "chrome", "args": {"action": "close_tab"}}
```

### 7. Evidence stream (`evidence.subscribe`)

Subscribe to a unified stream of `evidence` events covering `console` (page console and uncaught errors), `network` (completed and failed requests), and `navigation` (`opened`, `navigated`, `load`, `closed`) entries. Every outbound string is scrubbed through the host's `Secrets` redactor before crossing the wire:

```json title="evidence-subscribe.json"
{"id": 18, "verb": "evidence.subscribe", "args": {"console": true, "network": true, "navigation": true, "include_headers": false, "max_text_bytes": 4000}}
```

```json title="evidence-event.json"
{"type": "event", "id": 18, "event": "evidence", "entry": {"kind": "console", "page": "8E1A...", "ts_ms": 1730000001000, "source": "console", "level": "error", "text": "request failed"}}
```

## Trust boundary

:::warning Socket and TCP access boundaries
Any client that reaches a session's socket executes code inside the host process:

- **Unix sockets** live inside an owner-only registry directory (`<cache>/ferridriver/sessions`, or `FERRIDRIVER_SESSION_DIR`) — filesystem permissions form the entire boundary.
- **TCP endpoints** (`session open --host/--port` or `browser.bind(id, { host, port })`) have no filesystem ACL. Binding beyond loopback always requires a token (`FERRIDRIVER_SESSION_TOKEN`, `browser.bind`'s `token` option, or an auto-generated token). The endpoint URL carries `?token=...`, and `session list` reveals it only with `--format json`. Loopback TCP endpoints stay open to local processes unless you pass a token. Treat any TCP bind as an explicit decision to widen the trust boundary.
:::

Sessions are keyed to the Ferridriver build that opened them; attaching with a different version reports a version mismatch rather than misinterpreting wire frames. Close and reopen sessions after upgrading.
