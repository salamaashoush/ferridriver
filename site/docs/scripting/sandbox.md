---
title: Sandbox & Runtime APIs
description: Curated web standards, Node builtins, filesystem behavior, child_process permissions, and intentionally absent APIs in Ferridriver's QuickJS runtime.
---

# Sandbox & Runtime APIs

QuickJS has no Node builtins on its own. Ferridriver adds a curated, sandbox-aware set of web standards and Node modules so modern TypeScript, npm helpers, and test suites work smoothly without requiring Node or Bun at runtime.

## `process`

Always available with real host metadata and a closed-by-default environment:

| Member | Behavior |
|--------|----------|
| `platform`, `arch`, `version`, `versions`, `release` | Real host values. `process.versions` contains `{ ferridriver, ferrijs, quickjs }` (`process.versions.node` is never present). |
| `argv` | `["ferridriver", "script"]` |
| `pid` | Real process ID |
| `nextTick(cb)` | FIFO microtask via `queueMicrotask` |
| `hrtime()` / `hrtime.bigint()` | Returns `[seconds, nanos]` / `bigint` nanoseconds |
| `stdout` / `stderr` | `.write(chunk)` routes to the captured console (`stdout` -> `log`, `stderr` -> `error`), trims one trailing newline, returns `true`; `isTTY` is `false` |
| `cwd()` | Returns the configured `script_root`, never the host's ambient cwd |
| `env` | **Defaults to `{}`.** Only names listed in `[scripting] allowEnv` that exist in the host environment appear (frozen). Setting `allowEnv = ["*"]` exposes the full launcher environment for trusted suites. |

### Absent on purpose

- `process.exit` — throws so a script can never terminate the MCP server or runner.
- `process.binding`, `process.dlopen`, `process.kill`, `process.chdir`, `process.setuid`, and similar ambient-authority hooks.

:::warning Keep `allowEnv` minimal for untrusted inputs
Only set `allowEnv = ["*"]` for trusted local test suites whose specs or child processes expect the full host environment. For MCP servers or shared runners, list only the exact variable names your scripts need.
:::

## `fetch` and WHATWG web APIs

Standard `fetch(input, init?)` is built in alongside constructible `Headers`, `Request`, `Response`, `AbortController`, `AbortSignal`, `Blob`, `FormData`, `ReadableStream`, `WritableStream`, and `TransformStream` (`instanceof` works across all of them).

```ts title="fetch-example.ts"
const r = await fetch("https://api.example.com/x", {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: { hello: "world" }, // plain object -> JSON; string -> sent as-is
  signal: AbortSignal.timeout(5000),
});
if (!r.ok) throw new Error(`HTTP ${r.status}`);
const data = await r.json();
```

### Supported web primitives

- **`Headers`:** case-insensitive, comma-combined, separate `set-cookie` handling with `getSetCookie()`, iterators, and `forEach`.
- **`Request`:** `url`, `method`, `headers`, `redirect`, `credentials`, `signal`, and `bodyUsed`. Abort signals attached via `new Request(url, { signal })` are forwarded to `fetch` (and can also be passed via `fetch(req, { signal })`).
- **`Response`:** `status`, `ok`, `statusText`, `url`, `redirected`, `type`, `bodyUsed`, `headers`, `text()`, `json()`, `arrayBuffer()`, `clone()`, and static `Response.json()` / `error()` / `redirect()`. Calling `clone()` on an unread streamed response tees the underlying stream so both responses can be read independently.
- **`Response.body` & Web Streams:** pulls `Uint8Array` chunks live off the socket without buffering large payloads:
  ```ts title="stream-response.ts"
  for await (const chunk of res.body) {
    // chunk is a Uint8Array
  }
  ```
  Full WHATWG Web Streams are implemented — including custom `ReadableStream` (`start`, `pull`, `cancel`, `tee`, `ReadableStreamBYOBReader`), `WritableStream`, and `TransformStream` (also importable from `node:stream/web`).
- **`AbortController` / `AbortSignal`:** `controller.abort(reason?)`, `signal.aborted`, `signal.reason`, `signal.throwIfAborted()`, `onabort`, `addEventListener("abort", ...)`, `AbortSignal.abort()`, `AbortSignal.timeout(ms)`, and `AbortSignal.any([...])`. Cancels in-flight `fetch` calls immediately.
- **`Blob` & `FormData`:**
  ```ts title="multipart-upload.ts"
  const fd = new FormData();
  fd.append("file", new Blob([bytes], { type: "image/png" }), "logo.png");
  fd.set("name", "ada");
  await fetch(url, { method: "POST", body: fd });
  ```
  `FormData` sends `multipart/form-data`. Its `entries()`, `keys()`, `values()`, and `[Symbol.iterator]()` methods return live iterators.

### Shared HTTP core

`fetch` runs on the same Rust HTTP core as the Playwright-style `request` global. Cookies, sessions, and any [`allow.net`](/scripting/capabilities#allow-net) host allow-list bind both equally with no bypass path.

Note that the bare `Request` and `Response` globals are the WHATWG fetch classes; Playwright page-network request/response objects come only from `page.on(...)`, `route`, and navigation results.

## `fs`

The `fs` global (identical to `import fs from "node:fs"`) exposes Node's synchronous entry points plus `fs.promises`:

```ts title="fs-usage.ts"
const text = await fs.promises.readFile("input.txt", "utf8");
const bytes = await fs.promises.readFile("photo.png");
await fs.promises.writeFile("out.txt", "hello");
const entries = await fs.promises.readdir(".");
const exists = fs.existsSync("config.json");
```

Relative paths resolve against the process working directory and absolute paths are used as written — matching Node's behavior so absolute runner paths like `testInfo.outputPath()`, `testInfo.snapshotPath()`, and `download.path()` work directly. Callback-style methods (`fs.readFile(path, cb)`) and streams are not provided; use `fs.promises` or `*Sync` methods.

To restrict which paths a script may read or write, configure `[scripting.permissions]` (`read` / `write`) in `ferridriver.toml`.

## `child_process`

`node:child_process` provides `spawn`, `exec`, `execFile` (including `util.promisify` support), `spawnSync`, `execSync`, and `execFileSync`.

Each invocation checks the realm's `run` permission against the target executable (or the system shell when using `exec`, `execSync`, or `shell: true`). Child environments come from the `env` option or default to `process.env`, so children inherit only variables permitted by `[scripting] allowEnv`.

:::warning Restrict `child_process` in untrusted environments
A spawned child runs outside QuickJS with Ferridriver's own OS authority. By default, realm permissions mirror the host (unrestricted except `allowEnv`). Narrow allowed programs in `ferridriver.toml`:

```toml title="ferridriver.toml"
[scripting.permissions]
run = ["bun", "git"]
```
:::

## `artifacts`

Dedicated output helper anchored at `artifacts_root` (default `./.ferridriver/artifacts`), intended for screenshots, HTML snapshots, PDFs, and traces returned to callers:

```ts title="artifacts-usage.ts"
await artifacts.write("dashboard.html", "<html>...</html>");
await artifacts.writeBytes("screenshot.png", await page.screenshot());
const items = await artifacts.list();
await artifacts.remove("old.html");
```

Relative paths resolve under `artifacts_root`; absolute paths are used as written.

## MCP strict sandbox profile

By default, `ferridriver mcp` runs in `standard` sandbox mode so local developer workflows keep full host filesystem and `[scripting.permissions]` flexibility. For remote or untrusted agent sessions, start the server with `--sandbox strict` (or set `[mcp] sandbox = "strict"` in `ferridriver.toml`):

- **`run_script` `path` jail:** paths outside `script_root`, `..` traversal components, and symlinks whose canonical target escapes `script_root` are rejected.
- **Locked-down scripting permissions:** the realm's effective permissions are intersected with a strict ceiling — `read` is limited to `[script_root, artifacts_root]`, `write` is limited to `[artifacts_root]`, `run` (`child_process`), `ffi`, and `sys` are disabled, and `allow_env` / `process.env` are forced empty. Any narrower operator `[scripting.permissions]` (such as a `net` allow-list) is preserved.
- **Untrusted page-content framing:** `snapshot`, `search_page`, and `webmcp_call` wrap page-derived outputs in `<untrusted-page-content origin="...">...</untrusted-page-content>` tags by default (controllable independently with `--frame-untrusted` or `[mcp] frameUntrusted`).
- **Remote artifacts:** pair with `--remote-artifacts` (`[mcp] remoteArtifacts = true`) to withhold host filesystem paths from server instructions and require `artifact://` MCP resource URIs.

## `require.resolve`

Resolves modules relative to the calling file — even after Oxc (`ferrijs-bundle`) compilation, by mapping the call site back through source maps:

```ts title="resolve-usage.ts"
require.resolve("./reporter");        // absolute path with extension
require.resolve("@acme/kit/helper");  // walks node_modules upward
require.resolve("fs");                // builtin resolves to itself
```

Throws `Cannot find module '<specifier>' from <dir>` when unresolved. The `{ paths }` option and `require.resolve.paths()` are intentionally absent.

## Absent by design

- `module`, `__dirname`, and `__filename` — no CommonJS runtime (Oxc / `ferrijs-bundle` handles static `require` at compile time; runtime `require` serves native builtins).
- Low-level Node networking and threading modules (`cluster`, `http`, `https`, `net`, `tls`, `dgram`, `dns`, `vm`, `worker_threads`).
- Browser DOM globals (`window`, `document`, `localStorage`) — these live inside `page.evaluate(...)`, not in runner script scope.

## See also

- [Capabilities](/scripting/capabilities) — declarative `allow.commands` and `allow.net` policies
- [State and Sessions](/scripting/state-and-sessions) — `globalThis`, `vars`, and session isolation
- [`run_script` Reference](/scripting/run-script) — MCP scripting globals and return payloads
