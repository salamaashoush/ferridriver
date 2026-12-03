---
title: Scripting Overview
description: Embedded QuickJS engine and pure-Rust Oxc (ferrijs-bundle) module-graph compiler powering Ferridriver's five JavaScript and TypeScript surfaces with shared globals, bytecode caching, and permissions.
---

# Scripting Overview

Ferridriver embeds a QuickJS engine (`ferridriver-script`) and exposes it across **five first-class surfaces**. All five share one pure-Rust Oxc (`ferrijs-bundle`) compiler, one bytecode cache, one set of globals, and one permission model.

| Surface | Entry point | What you write |
|---------|-------------|----------------|
| **MCP `run_script`** | Tool call from an MCP client | Sandboxed JS/TS scripts against the live browser session |
| **Native JS / TS test specs** | `ferridriver test` (`@ferridriver/test`) | Playwright-compatible `test(...)`, fixtures, and `expect(...)` specs |
| **BDD JS / TS steps** | `ferridriver bdd --steps 'steps/**/*.{js,ts}'` | `Given` / `When` / `Then` step bodies and hooks for `.feature` files |
| **Extensions** | `extensions = ["@scope/pkg", "./extensions"]` in `ferridriver.toml` | ESM packages or files registering MCP tools, BDD steps, test fixtures, or defaults |
| **Standalone scripts** | `ferridriver run script.ts` | Playwright-style scripts with `chromium()` / `firefox()` / `webkit()` globals (or `--session` against a live browser) |

All five call directly into the Rust core (`Page`, `BrowserContext`, `Locator`, `APIRequestContext`). JavaScript is a thin binding layer — actionability checks, polling, and network I/O stay in Rust.

## Pipeline (compile once, run many)

```mermaid
flowchart TB
  SRC["Source files<br/>.js · .ts · .mjs · .tsx"] --> BUNDLE["Oxc / ferrijs-bundle<br/>TypeScript + node_modules module graph (ESM)"]
  BUNDLE --> BC["QuickJS bytecode<br/>in-memory + ABI-tagged disk cache"]
  BC --> LOAD["Module::load per session VM<br/>no re-parse · imports pre-resolved"]
  LOAD --> REG["Rust host registration<br/>Given() · defineTool() · defineFixtures()"]

  class SRC fdSlate
  class BUNDLE fdCopper
  class BC fdAmber
  class LOAD fdCopper
  class REG fdEmerald
```

- **Full TypeScript and ESM imports.** Relative imports (`import './helpers.ts'`), npm dependencies, `import { defineTool, bdd } from 'ferridriver'`, `@ferridriver/test`, and `@cucumber/cucumber` are resolved and transformed automatically by Oxc (`oxc_parser`, `oxc_transformer`, `oxc_resolver`, `oxc_codegen`).
- **Bytecode caching.** An in-process cache serves repeat runs within one process, and a cross-process disk cache (under your user cache directory or `FERRIDRIVER_CACHE_DIR`) lets unchanged source trees skip both Oxc and QuickJS compilation on fresh starts. Entries live under an ABI-tagged directory (QuickJS version, architecture, endianness, pointer width) so mismatches recompile cleanly. Set `FERRIDRIVER_NO_BYTECODE_CACHE=1` to disable disk caching.
- **Fault isolation.** Compile errors are reported per file and skipped; one bad extension file does not prevent the server from starting.
- **Source-mapped stack traces.** Thrown errors map back to your original `.ts:line:col`.

## Built-in Node modules

QuickJS runs without Node or Bun in the execution path. Instead, Ferridriver provides a curated set of native Node builtins (importable with or without the `node:` prefix and reachable via `require()`):

| Module | Summary |
|--------|---------|
| `fs` | Sync entry points and `fs.promises` (same object as the `fs` global) |
| `fs/promises` | Promise-based filesystem operations (`readFile`, `writeFile`, `readdir`, `stat`, etc.) |
| `child_process` | `spawn`, `exec`, `execFile` (plus `util.promisify` and `*Sync` forms), gated by `[scripting.permissions] run` |
| `path` | Platform path utilities (`join`, `resolve`, `dirname`, `basename`, `extname`, `normalize`, `relative`, `isAbsolute`, `sep`, `delimiter`) |
| `path/posix` | POSIX-flavor path utilities regardless of host platform |
| `path/win32` | Windows-flavor path utilities regardless of host platform |
| `buffer` | `Buffer` (`Uint8Array` subclass) with `from`, `alloc`, `concat`, `toString`, numeric readers/writers, `atob`, `btoa`, and `constants` |
| `crypto` | Cryptographic hashing, HMAC, random bytes/UUIDs, and Web Crypto (`webcrypto`) |
| `zlib` | Sync and async compression/decompression (`gzip`, `gunzip`, `deflate`, `inflate`, `brotli*`, `zstd*`) |
| `string_decoder` | `StringDecoder` for multi-byte UTF-8 and Buffer decoding |
| `stream` | Node streams (`Readable`, `Writable`, `Duplex`, `Transform`, `PassThrough`, `pipeline`, `finished`) |
| `stream/promises` | Promise-based `pipeline` and `finished` stream helpers |
| `stream/web` | WHATWG Web Streams (`ReadableStream`, `WritableStream`, `TransformStream`, readers, and controllers) |
| `os` | Host metadata (`platform`, `arch`, `cpus`, `homedir`, `tmpdir`, `hostname`, `availableParallelism`, `networkInterfaces`, etc.) |
| `util` | `format`, `inspect`, `promisify`, `callbackify`, `deprecate`, `inherits`, `types.*`, `isDeepStrictEqual`, `TextEncoder`, `TextDecoder` |
| `events` | `EventEmitter` shared across `import` and `require()` |
| `diagnostics_channel` | `channel`, `subscribe`, `unsubscribe`, `hasSubscribers`, `tracingChannel`, and `Channel` |
| `perf_hooks` | High-resolution performance timing (`performance`) |
| `tty` | Terminal detection helpers (`isatty`) |
| `assert` | Callable `assert`, `ok`, `strictEqual`, `deepStrictEqual`, `throws`, `rejects`, `match`, `assert.strict`, and `assert/strict` |
| `url` | `URL`, `URLSearchParams`, `fileURLToPath`, `pathToFileURL`, and `format` |
| `process` | Same sandbox-safe object as `globalThis.process` (`process.env` defaults to `{}`) |
| `timers` | `setTimeout`, `setInterval`, `setImmediate`, `clear*`, and `timers/promises` |

Other Node modules (`net`, `http`, `https`, `tls`, `dgram`, `dns`, `cluster`, `vm`, `worker_threads`) are absent by design. See [Sandbox](/scripting/sandbox) for exact semantics and permission controls.

## Picking a surface

- **MCP `run_script`** — agent-driven automation where one tool call runs multi-step browser flows in one LLM turn. See [MCP Tools](/mcp/tools) and [`run_script` Reference](/scripting/run-script).
- **Native JS / TS tests** — full Playwright-style test suites with parallel workers, fixtures, retries, and traces. See [Test Runner Overview](/test-runner/overview).
- **BDD JS / TS steps** — readable `.feature` scenarios backed by TypeScript step definitions. See [BDD Overview](/bdd/overview) and [BDD JS / TS API](/bdd/javascript-api).
- **Extensions** — share reusable MCP tools, BDD steps, test fixtures, and config defaults across hosts from one package. See [Extensions](/scripting/extensions).
- **Standalone scripts & named sessions** — run one-off scripts with `ferridriver run`, or keep a browser alive across CLI runs with `ferridriver run --session <id>`. See [Named Sessions](/scripting/named-sessions).

## Pages in this section

- [`run_script` Reference](/scripting/run-script) — MCP scripting parameters, globals, return shapes, and configuration
- [Named Sessions](/scripting/named-sessions) — persistent CLI browsers, live tracing, codegen, `test --debug`, secrets, and remote screencasting
- [Extensions](/scripting/extensions) — `defineTool`, `exposeAsTool`, `defineFixtures`, `defineDefaults`, and `ferridriver.host`
- [WebMCP](/scripting/webmcp) — discover and call page-registered WebMCP tools across frames and backends
- [Sandbox & Runtime APIs](/scripting/sandbox) — `process`, WHATWG `fetch`, `fs`, `child_process`, `artifacts`, and absent APIs
- [Capabilities](/scripting/capabilities) — default-deny `allow.commands` and `allow.net` manifests
- [Sidecars](/scripting/sidecars) — long-lived external helper processes over private fd 3/4 JSON pipes
- [State and Sessions](/scripting/state-and-sessions) — `globalThis` vs durable `vars`, session isolation, and BDD per-scenario World

See [BDD JS / TS API](/bdd/javascript-api) for the Cucumber-compatible step definition reference.
