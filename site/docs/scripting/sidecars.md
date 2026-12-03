---
title: Sidecars
description: Run long-lived external helper processes over private fd 3/4 JSON pipes with request batching, pushed events, and zero per-call spawn overhead.
---

# Sidecars

A **sidecar** is a long-lived child process that Ferridriver launches and communicates with over a private pipe, exposed to scripts through `sidecars.connect(name)`. Use sidecars to delegate work to helpers written in any language — formatters, data generators, local mock services, or domain engines — without shelling out per call or exposing arbitrary process spawning to scripts.

Sidecars use the same transport that Ferridriver's browser backends use internally: the child reads requests on **fd 3** and writes responses on **fd 4**, with each frame encoded as a UTF-8 JSON object terminated by a single NUL byte (`\0`). Ferridriver wires the file descriptors automatically.

## Declaring a sidecar

Declare sidecars at the top level of `ferridriver.toml` (as a sibling of `[mcp]` and `[test]`), where the test runner, CLI scripts, BDD runner, and MCP server all read them:

```toml title="ferridriver.toml"
[[sidecars]]
name = "formatter"
command = ["my-formatter", "--serve"]
cwd = "./tools"

[sidecars.env]
LOG_LEVEL = "info"
```

| Field | Type | Required | Meaning |
|-------|------|----------|---------|
| `name` | `string` | yes | Unique identifier passed to `sidecars.connect(name)`. |
| `command` | `string[]` | yes | Program and arguments (`command[0]` is the executable; must be non-empty). |
| `env` | `table<string, string>` | no | Extra environment variables merged onto the inherited environment. |
| `cwd` | `string` | no | Working directory for the child (defaults to parent cwd). |

Duplicate `name` entries or an empty `command` array fail configuration loading immediately.

:::info Static declaration boundary
Scripts can connect only to sidecars declared in `ferridriver.toml` — `sidecars.connect()` cannot spawn undeclared binaries.
:::

## JavaScript API

`sidecars.connect(name)` spawns the child lazily on first connection and reuses the warm process for subsequent connects in the same session:

```ts title="scripts/use-sidecar.ts"
const sc = await sidecars.connect("formatter");

// Single request / response (with optional per-request timeout)
const result = await sc.send("format", { code, language: "rust" }, { timeoutMs: 10_000 });

// Batched requests in one pipe write (results returned in input order)
const [a, b] = await sc.sendMany([
  { method: "format", params: { code: codeA, language: "rust" } },
  { method: "format", params: { code: codeB, language: "rust" } },
]);

// Subscribe to pushed events (id-less frames from the child)
const off = sc.on("progress", (params) => {
  console.log("progress", params.percent);
});

// Await the next matching event once
const summary = await sc.once("done");

off();              // unsubscribe one listener
sc.off("progress"); // unsubscribe all listeners for an event

await sc.close();   // stop event pump, close pipe, reap child
```

### Methods

- **`send(method, params?, options?) -> Promise<result>`:** Sends `{ id, method, params }` and resolves with the matching response's `result`. Pass optional `options?: { timeoutMs?: number }` to override the default 30 s per-request timeout. Rejects on `{ error }`, timeout, or closed transport. Requests correlate by `id`, so concurrent calls are safe.
- **`sendMany(calls) -> Promise<result[]>`:** Writes a batch of `{ method, params? }` calls in a single pipe write and resolves through one promise with positional results (rejecting on the first error, like `Promise.all`). Prefer `sendMany` for fan-outs — it eliminates per-call promise overhead (measured at ~1.7x faster than `Promise.all` on a trivial echo child and ~2.9x on a real request-serving child).
- **`on(event, cb) -> () => void`:** Registers `cb` for pushed frames whose `method === event` and returns an unsubscribe function. Starts a single background pump per handle on first subscription.
- **`once(event) -> Promise<params>`:** Resolves with the next matching event's `params` and auto-unsubscribes.
- **`off(event, cb?)`:** Removes one listener by identity when `cb` is given, or all listeners for `event` otherwise.
- **`close() -> Promise<void>`:** Stops the event pump, closes the request pipe (sending EOF to the child), and reaps the child process. Safe to call multiple times.

## Wire protocol

Implement a sidecar in any language by reading NUL-delimited JSON frames from **fd 3** and writing NUL-delimited JSON frames to **fd 4**:

```json title="protocol-frames.json"
// Request (Ferridriver -> child on fd 3)
{"id": 1, "method": "format", "params": {"language": "rust"}}

// Success response (child -> Ferridriver on fd 4)
{"id": 1, "result": {"formatted": "..."}}

// Error response (child -> Ferridriver on fd 4)
{"id": 1, "error": {"code": -32000, "message": "syntax error"}}

// Pushed event (child -> Ferridriver on fd 4, no "id")
{"method": "progress", "params": {"percent": 50}}
```

:::warning Best-effort event delivery
The event channel is bounded. If a slow listener falls far enough behind that the buffer wraps, skipped events are dropped and a warning is logged. Treat pushed events as best-effort notifications rather than a guaranteed-delivery queue.
:::
