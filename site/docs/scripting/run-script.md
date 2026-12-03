---
title: run_script Reference
description: Parameters, return payloads, globals, and configuration for executing multi-step JavaScript and TypeScript in the MCP server's embedded QuickJS runtime.
---

# `run_script` Reference

`run_script` is the primary action tool of the MCP server. It executes sandboxed JavaScript or TypeScript against the live browser session with `page`, `context`, `request`, `browser`, `expect`, and standard web APIs already bound. One tool call can navigate, fill forms, click, assert, and make HTTP requests in a single LLM turn.

## Parameters

```jsonc title="run_script-params.jsonc"
{
  "source": "await page.goto(args[0]); return await page.title();",
  "args": ["https://example.com"],
  "timeout_ms": 30000,       // optional; default 5 minutes (300000 ms)
  "memory_limit_mb": 256,    // optional; default 256 MiB
  "code_language": "ts",     // optional; "ts" | "rust" | "gherkin"
  "session": "default"       // optional; format "instance:context"
}
```

Pass either `source` (inline JavaScript) or `path` (path to a `.js`, `.mjs`, `.ts`, `.tsx`, `.mts`, or `.cts` file — relative to `script_root` or absolute) — never both.

- **Inline `source`** runs inside an async IIFE: top-level `await` works, and `return <value>` sets the script result.
- **Module `path`** (any TypeScript file, or any file with top-level `import` / `export`) is compiled with Oxc (`ferrijs-bundle`) and executed as an ES module whose `default` export is the result. Plain `.js` files without `import` / `export` keep the `return <value>` convention. Relative paths resolve against `script_root`; absolute paths are used as written.
- **`code_language`** optionally records every browser action performed by the script and returns reproducing lines in `"ts"`, `"rust"`, or `"gherkin"` under the response's `code` array.

:::warning Prevent prompt injection with `args`
Never interpolate caller-controlled or page-scraped strings into `source`. Always pass external values through `args` — values are bound directly to the `args` global and never parsed as source code.
:::

## Return shape

`run_script` always returns a structured JSON payload. Thrown errors return `isError: true` (a tool execution error rather than a JSON-RPC protocol error) carrying `status: "error"` inside the structured payload, so callers can inspect failures and console logs cleanly.

### Success

```jsonc title="success-response.jsonc"
{
  "status": "ok",
  "value": "Example Domain",
  "duration_ms": 42,
  "console": [
    { "level": "log", "message": "starting", "ts_ms": 0 },
    { "level": "warn", "message": "retry attempt 2", "ts_ms": 30 }
  ],
  "code": [
    "await page.goto('https://example.com');"
  ],
  "page": {
    "url": "https://example.com/",
    "title": "Example Domain",
    "console_errors": 0,
    "console_warnings": 0,
    "page_errors": 0
  }
}
```

### Failure

```jsonc title="error-response.jsonc"
{
  "status": "error",
  "error": {
    "kind": "runtime",
    // syntax | runtime | timeout | memory_limit | internal
    "message": "Cannot read property 'click' of null",
    "stack": "at <anonymous> (eval_script:14:21)\n...",
    "line": 14,
    "column": 21,
    "source_snippet": "12: ...\n13: ...\n14: >>> await page.click('.foo')\n15: ..."
  },
  "duration_ms": 12,
  "console": []
}
```

### Multi-tab metadata

When the session has more or fewer than one tab, the response includes a `tabs` array indexed the same way as `page(action: "select", page_index)`:

```jsonc title="tabs-response.jsonc"
{
  "tabs": [
    { "index": 0, "url": "https://example.com/", "title": "Shop", "current": true },
    { "index": 1, "url": "https://example.com/help", "title": "Help", "current": false }
  ]
}
```

Tabs opened by the page (popups or `target="_blank"` links) appear in `tabs` but stay unselected until you explicitly switch to them.

## Globals

| Global | What it provides |
|--------|------------------|
| `page` | Playwright-shaped `Page` (`goto`, `click`, `fill`, `hover`, `press`, `type`, `check`, `uncheck`, `selectOption`, `locator`, `getByRole` / `getByText` / `getByLabel` / `getByPlaceholder` / `getByAltText` / `getByTestId`, `waitForSelector`, `textContent`, `innerText`, `innerHTML`, `inputValue`, `getAttribute`, visibility and state predicates, `evaluate`, `title`, `url`, `content`, `setContent`, `markdown`, `screenshot`, `reload`, `goBack`, `goForward`, `close`, `isClosed`) |
| `Locator` | Returned by `page.locator` and `page.getBy*` with full action, chaining (`first`, `last`, `nth`, `locator`), and query methods |
| `context` | `BrowserContext` (`cookies`, `addCookies`, `clearCookies`, `deleteCookie`, `grantPermissions`, `clearPermissions`, `setGeolocation`, `setOffline`, `setExtraHTTPHeaders`, `addInitScript`, `name`, `close`) |
| `request` | Runner-side `APIRequestContext` (`get`, `post`, `put`, `delete`, `patch`, `head`, `fetch`) returning `APIResponse` (`status`, `ok`, `url`, `text`, `json`, `headersArray`, `header`) |
| `browser` | Root browser handle for multi-page operations |
| `args` | Positional arguments passed via the `args` parameter (`args[0]`, `args[1]`, ...) |
| `vars` | Durable session-scoped string store (`get`, `set`, `has`, `delete`, `keys`) that survives VM resets |
| `console` | Captured `log`, `info`, `warn`, `error`, and `debug` (up to 1,000 entries, 1 MiB total, 8 KiB per entry, ANSI-stripped) |
| `fs` | Node's `node:fs` (`readFileSync`, `writeFileSync`, `readdirSync`, `existsSync`, `statSync`, plus `fs.promises`). Paths resolve as in Node; governed by `[scripting.permissions]` |
| `artifacts` | Dedicated output directory helper (`write`, `writeBytes`, `read`, `readBytes`, `list`, `exists`, `remove`) anchored at `artifacts_root` for relative paths |
| `fetch` & web APIs | Standard `fetch`, `Headers`, `Request`, `Response`, `AbortController`, `AbortSignal`, `Blob`, `FormData`, `ReadableStream` — see [Sandbox](/scripting/sandbox) |
| `process` | Sandbox-safe subset (`platform`, `arch`, `versions`, `cwd`, `stdout`, `stderr`). `process.env` is `{}` by default; allow-list keys via `[scripting] allowEnv` |
| `expect` | Auto-retrying matchers from `ferridriver-expect`, callable directly in JS |
| `commands` | Sandboxed command runner from `[scripting.allow.commands]` (`run`, `exec`, `start`, `open`, `write`, `read`, `wait`, `waitForOutput`, `status`, `stop`) |
| `tools` | Callable extension namespace (`acme.login` is available as `tools.acme.login(args)`) |
| `sidecars` | `sidecars.connect(name)` for declared long-lived helper processes — see [Sidecars](/scripting/sidecars) |
| `ferridriver` | Canonical host object exposing `host`, `commands`, `fs`, `vars`, `sidecars`, `artifacts`, `bdd`, `defineTool` (alias `tool`), `tools`, and live browser bindings |

### Module imports

Relative ES module imports (`import './helper.js'`) resolve against `script_root`. Runtime bare specifiers are limited to Ferridriver's built-in shims and native Node builtins:

```ts title="imports.ts"
import { commands, fs, vars, defineTool, tools, bdd } from 'ferridriver';
import { Given, When, Then } from '@cucumber/cucumber';
```

When using `path` with a `.ts` or ESM file on disk, Oxc (`ferrijs-bundle`) resolves and compiles local imports and `node_modules` dependencies before loading the module into QuickJS. Inline `source` strings do not resolve arbitrary `node_modules` at runtime.

## Examples

### Login and extract session state

```js title="login-extract.js"
await page.goto(args[0]);
await page.getByLabel("Email").fill(args[1]);
await page.getByLabel("Password").fill(args[2]);
await page.getByRole("button", { name: "Sign in" }).click();
await page.waitForSelector('[data-testid="dashboard"]');
return {
  title: await page.title(),
  cookies: await context.cookies(),
};
```

Invoke with bound arguments:

```jsonc title="login-call.jsonc"
{
  "source": "...",
  "args": ["https://app.example.com/login", "ada@example.com", "secret"]
}
```

### Persist values across calls with `vars`

```js title="save-token.js"
// First call
vars.set("auth_token", await page.evaluate(() => localStorage.token));
return "saved";
```

```js title="use-token.js"
// Later call in the same session
const token = vars.get("auth_token");
const res = await request.get("https://api.example.com/me", {
  headers: { authorization: `Bearer ${token}` },
});
return await res.json();
```

### Call APIs with `request` or WHATWG `fetch`

```js title="api-fetch.js"
const r = await fetch("https://api.example.com/users", {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: { name: "Ada" }, // plain object is JSON-encoded
});
if (!r.ok) throw new Error(`HTTP ${r.status}`);
return await r.json();
```

`fetch` shares the same HTTP core as `request`, so cookies, sessions, and any `allow.net` restrictions apply equally to both.

:::tip Turn exploratory runs into tests
Pass `"code_language": "ts"` (or `"rust"` / `"gherkin"`) on `run_script` to get back clean Playwright-shaped statements reproducing every browser action your script executed.
:::

## Configuration & filesystem posture

The MCP server sets default execution bounds: a 5-minute timeout, a 256 MiB memory quota, `script_root` at `./.ferridriver/scripts`, and `artifacts_root` at `./.ferridriver/artifacts`. You can override `timeout_ms` and `memory_limit_mb` per call up to the server ceiling.

Understand the distinction between **anchors** and **permissions**:

- `script_root` anchors relative `path` lookups and relative ES module imports (absolute `path` values are used as written).
- `artifacts_root` anchors relative paths passed to `artifacts.*` (absolute paths are used as written).
- `fs` is Node's `node:fs`: relative paths resolve against the process working directory and absolute paths are used as written — `fs` is not path-jailed to `script_root`.
- What confines a script's access is the operator's `[scripting]` configuration in `ferridriver.toml`:

```toml title="ferridriver.toml"
[scripting]
# Environment variables visible via process.env (default: [] -> {})
allowEnv = ["HOME", "TZ"]

# Optional realm permissions (default: unrestricted except allowEnv)
[scripting.permissions]
read = ["./.ferridriver", "./fixtures"]
write = ["./.ferridriver/artifacts"]
run = ["git"]

# First-party declared commands exposed via the `commands` global
[scripting.allow.commands]
headSha = { run = ["git", "rev-parse", "HEAD"], output = "text" }
```

See [Sandbox & Runtime APIs](/scripting/sandbox) for details on `process`, `fs`, `child_process`, and `fetch`, and [State and Sessions](/scripting/state-and-sessions) for `globalThis` versus `vars` lifetimes.
